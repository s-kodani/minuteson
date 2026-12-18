#pragma once
#include <deque>
#include <functional>
// Included inside namespace product by system_capture.h.
//
// Which render outputs PC capture must read changes rarely. Device changes
// arrive as IMMNotificationClient callbacks (EndpointChanges); the only thing
// that cannot be notified is whether a non-default output is playing. So the
// device list is cached and re-read only after a notification (plus a slow
// safety rescan), and the playing check reuses each device's session manager.
// One resident thread owns a reused enumerator instead of a new thread, COM
// apartment and enumerator for every query.

// Active, non-system sessions on one render endpoint. nullopt: not knowable.
inline std::optional<bool> render_sessions_playing(ComPtr<IAudioSessionManager2>& manager,IMMDevice* device){
  if(!manager&&FAILED(device->Activate(__uuidof(IAudioSessionManager2),CLSCTX_ALL,nullptr,reinterpret_cast<void**>(manager.GetAddressOf()))))return std::nullopt;
  ComPtr<IAudioSessionEnumerator> sessions;
  if(FAILED(manager->GetSessionEnumerator(&sessions))){manager.Reset();return std::nullopt;}
  int count=0;if(FAILED(sessions->GetCount(&count))||count<0||count>4096)return std::nullopt;
  bool unknown=false;
  for(int i=0;i<count;++i){
    ComPtr<IAudioSessionControl> session;ComPtr<IAudioSessionControl2> control;AudioSessionState state;DWORD pid=0;
    if(FAILED(sessions->GetSession(i,&session))||FAILED(session->GetState(&state))){unknown=true;continue;}
    if(state!=AudioSessionStateActive)continue;
    if(FAILED(session.As(&control))){unknown=true;continue;}
    const auto identity=control->GetProcessId(&pid);
    if(FAILED(identity)){unknown=true;continue;}
    if(render_session_uses_output(true,pid==GetCurrentProcessId(),identity!=S_OK))return true;
  }
  return unknown?std::nullopt:std::optional<bool>(false);
}

using RenderDevices=std::map<std::wstring,ComPtr<IMMDevice>>;

class RenderDeviceCatalog {
  struct Entry {
    ComPtr<IMMDevice> device;
    ComPtr<IAudioSessionManager2> sessions;
    bool is_default=false,checked=false;
    std::optional<bool> playing;
    std::uint64_t checked_at=0;
  };
  ComPtr<IMMDeviceEnumerator> enumerator_;
  std::map<std::wstring,Entry> entries_;
  std::uint64_t scanned_at_=0;
  bool scanned_=false;
  void scan(std::uint64_t now_ms){
    ComPtr<IMMDeviceCollection> devices;acquisition(enumerator_->EnumAudioEndpoints(eRender,DEVICE_STATE_ACTIVE,&devices),"enumerate PC audio outputs");
    UINT count=0;acquisition(devices->GetCount(&count),"count PC audio outputs");
    if(count>128)throw std::runtime_error("too many PC audio output devices");
    std::set<std::wstring> defaults;
    for(auto role:{eConsole,eMultimedia}){ComPtr<IMMDevice> device;if(SUCCEEDED(enumerator_->GetDefaultAudioEndpoint(eRender,role,&device)))defaults.insert(endpoint_id(device.Get()));}
    std::map<std::wstring,Entry> next;
    for(UINT i=0;i<count;++i){
      ComPtr<IMMDevice> device;acquisition(devices->Item(i,&device),"read PC audio output");const auto id=endpoint_id(device.Get());
      // A rescan starts every device over: a re-plugged endpoint with the same ID
      // must not keep a session manager that belonged to the old one.
      Entry entry;entry.device=std::move(device);entry.is_default=defaults.count(id)!=0;
      next.insert_or_assign(id,std::move(entry));
    }
    entries_=std::move(next);scanned_=true;scanned_at_=now_ms;
  }
 public:
  // How often the playing state is re-read: a not-yet-open output is the one
  // whose start must be noticed; an open one only has to be released eventually.
  static constexpr std::uint64_t idle_poll_ms=500,open_poll_ms=1000,safety_rescan_ms=10000;
  // `open`: outputs that currently have a stream. `rescan`: a notification
  // arrived, so the device list and defaults may have changed.
  RenderDevices select(const std::function<ComPtr<IMMDeviceEnumerator>()>& factory,const std::set<std::wstring>& open,bool rescan,std::uint64_t now_ms){
    try{
      if(!enumerator_)enumerator_=factory();
      if(rescan||!scanned_||now_ms-scanned_at_>=safety_rescan_ms)scan(now_ms);
      RenderDevices result;
      for(auto& [id,entry]:entries_){
        const bool is_open=open.count(id)!=0;
        // A default output is always read: its playing state is never consulted.
        if(!entry.is_default&&(!entry.checked||now_ms-entry.checked_at>=(is_open?open_poll_ms:idle_poll_ms))){
          entry.playing=render_sessions_playing(entry.sessions,entry.device.Get());entry.checked=true;entry.checked_at=now_ms;
        }
        if(needs_render_loopback(entry.is_default,entry.playing,is_open))result.emplace(id,entry.device);
      }
      return result;
    }catch(...){
      // Start from a fresh enumerator and device list after any failure.
      enumerator_.Reset();entries_.clear();scanned_=false;throw;
    }
  }
};

// One outstanding query at a time, answered by a resident thread. A query that
// blocks in native code never stalls the caller; like InputPreparation, the
// thread may outlive its owner and then only finishes the call it is in.
class RenderDeviceQuery {
  struct Ticket {
    std::mutex mutex;
    std::optional<RenderDevices> value;
    std::exception_ptr error;
    std::atomic<bool> cancelled{false},finished{false};
  };
  struct Request {std::shared_ptr<Ticket> ticket;std::set<std::wstring> open;bool rescan=false;};
  struct State {
    std::mutex mutex;
    std::condition_variable changed;
    std::deque<Request> requests;
    bool stopping=false;
  };
  std::shared_ptr<State> state_;
 public:
  class Answer {
    std::shared_ptr<Ticket> ticket_;
   public:
    explicit Answer(std::shared_ptr<Ticket> ticket):ticket_(std::move(ticket)){}
    void cancel(){ticket_->cancelled.store(true,std::memory_order_release);}
    bool finished()const{return ticket_->finished.load(std::memory_order_acquire);}
    std::exception_ptr error()const{std::lock_guard lock(ticket_->mutex);return ticket_->error;}
    std::optional<RenderDevices> take(){
      std::lock_guard lock(ticket_->mutex);
      if(!ticket_->value||ticket_->cancelled.load(std::memory_order_acquire))return std::nullopt;
      auto value=std::move(ticket_->value);ticket_->value.reset();return value;
    }
  };
  explicit RenderDeviceQuery(std::function<ComPtr<IMMDeviceEnumerator>()> factory):state_(std::make_shared<State>()){
    std::thread([state=state_,factory=std::move(factory)]{
      std::exception_ptr startup;std::optional<CaptureApartment> apartment;
      try{apartment.emplace();}catch(...){startup=std::current_exception();}
      RenderDeviceCatalog catalog;
      for(;;){
        Request request;
        {
          std::unique_lock lock(state->mutex);
          state->changed.wait(lock,[&]{return state->stopping||!state->requests.empty();});
          if(state->stopping)return;
          request=std::move(state->requests.front());state->requests.pop_front();
        }
        auto& ticket=*request.ticket;
        if(!ticket.cancelled.load(std::memory_order_acquire)){
          try{
            if(startup)std::rethrow_exception(startup);
            auto devices=catalog.select(factory,request.open,request.rescan,GetTickCount64());
            std::lock_guard lock(ticket.mutex);if(!ticket.cancelled.load(std::memory_order_acquire))ticket.value.emplace(std::move(devices));
          }catch(...){std::lock_guard lock(ticket.mutex);ticket.error=std::current_exception();}
        }
        ticket.finished.store(true,std::memory_order_release);
      }
    }).detach();
  }
  RenderDeviceQuery(const RenderDeviceQuery&)=delete;
  RenderDeviceQuery& operator=(const RenderDeviceQuery&)=delete;
  ~RenderDeviceQuery(){{std::lock_guard lock(state_->mutex);state_->stopping=true;}state_->changed.notify_all();}
  std::unique_ptr<Answer> ask(std::set<std::wstring> open,bool rescan){
    auto ticket=std::make_shared<Ticket>();
    {std::lock_guard lock(state_->mutex);state_->requests.push_back(Request{ticket,std::move(open),rescan});}
    state_->changed.notify_one();
    return std::make_unique<Answer>(std::move(ticket));
  }
};
