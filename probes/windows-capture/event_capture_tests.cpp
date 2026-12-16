// Event-driven WASAPI acquisition, run against a fake audio engine. No device
// opens and nothing is recorded or played. The engine paces 10 ms buffers and
// signals the event handle the product registers, like shared-mode WASAPI.
#define wmain unused_capture_entry
#include "main.cpp"
#undef wmain
#include <timeapi.h>
#include "fake_audio_engine.h"

void require(bool value,const char* message){if(!value)throw std::runtime_error(message);}
template<class Predicate>void wait_for(Predicate predicate,const char* message,DWORD timeout_ms=5000){
  const auto deadline=GetTickCount64()+timeout_ms;
  while(!predicate()&&GetTickCount64()<deadline)Sleep(1);
  require(predicate(),message);
}
ComPtr<IAudioClient> make_client(const std::shared_ptr<FakeEngine>& engine){
  ComPtr<IAudioClient> client=Microsoft::WRL::Make<FakeEngineClient>(engine);return client;
}
// Receives the endpoint notifications a microphone lifetime registers.
class FakeNotifier final : public Microsoft::WRL::RuntimeClass<Microsoft::WRL::RuntimeClassFlags<Microsoft::WRL::ClassicCom>,IMMDeviceEnumerator> {
  std::mutex mutex_;ComPtr<IMMNotificationClient> callback_;
 public:
  HRESULT STDMETHODCALLTYPE EnumAudioEndpoints(EDataFlow,DWORD,IMMDeviceCollection**)override{return E_NOTIMPL;}
  HRESULT STDMETHODCALLTYPE GetDefaultAudioEndpoint(EDataFlow,ERole,IMMDevice**)override{return E_NOTIMPL;}
  HRESULT STDMETHODCALLTYPE GetDevice(LPCWSTR,IMMDevice**)override{return E_NOTIMPL;}
  HRESULT STDMETHODCALLTYPE RegisterEndpointNotificationCallback(IMMNotificationClient* callback)override{std::lock_guard lock(mutex_);callback_=callback;return S_OK;}
  HRESULT STDMETHODCALLTYPE UnregisterEndpointNotificationCallback(IMMNotificationClient*)override{std::lock_guard lock(mutex_);callback_.Reset();return S_OK;}
  ComPtr<IMMNotificationClient> callback(){std::lock_guard lock(mutex_);return callback_;}
};
std::vector<product::CapturePacket> drain_queue(product::AsyncCapture& reader){
  std::vector<product::CapturePacket> packets;while(auto packet=reader.queue.pop())packets.push_back(std::move(*packet));return packets;
}

// The saved PCM and its clock fields must not depend on how the thread waits.
void event_and_polled_streams_deliver_identical_packets(){
  auto collect=[](bool events){
    auto engine=std::make_shared<FakeEngine>();engine->automatic=false;engine->varied=true;engine->event_capable=events;
    product::AsyncCapture reader(make_client(engine),2,false);
    require(reader.event_driven()==events,"stream mode was not detected from SetEventHandle");
    // One buffer per event, then 600 buffers behind a single event: more than
    // one capped drain (256 packets) has to be cleared without another event.
    for(unsigned i=0;i<100;++i){
      engine->produce(1);engine->signal();
      wait_for([&]{return engine->consumed==i+1;},"event did not deliver its buffer");
    }
    engine->produce(600);engine->signal();
    wait_for([&]{return engine->consumed==700;},"a backlog behind one event was not drained");
    reader.stop();return drain_queue(reader);
  };
  const auto polled=collect(false),events=collect(true);
  require(polled.size()==700&&events.size()==700,"a stream lost or invented packets");
  for(std::size_t i=0;i<polled.size();++i){
    const auto &a=polled[i],&b=events[i];
    require(a.frames==b.frames&&a.flags==b.flags&&a.time==b.time&&a.position==b.position&&a.sequence==b.sequence,"event-driven reading changed a packet's clock fields");
    require(a.samples==b.samples,"event-driven reading changed PCM");
    require(a.samples.empty()==FakeEngineCapture::silent(i)&&(a.flags&AUDCLNT_BUFFERFLAGS_SILENT)==(FakeEngineCapture::silent(i)?AUDCLNT_BUFFERFLAGS_SILENT:0),"silent packets changed");
  }
}

struct Measurement {std::uint64_t wakeups=0,packets=0,signalled=0;double milliseconds=0,megacycles=0;};
Measurement measure(bool events,bool playing,bool microphone,DWORD milliseconds){
  auto engine=std::make_shared<FakeEngine>();engine->event_capable=events;engine->playing=playing;engine->idle_signals=false;
  product::AsyncCapture reader(make_client(engine),2,microphone,"measured");
  Sleep(100);
  const auto packets=engine->packets.load(),signalled=engine->signalled.load(),wakeups=reader.wakeups();
  ULONG64 cycles_before=0,cycles_after=0;QueryProcessCycleTime(GetCurrentProcess(),&cycles_before);
  const auto started=product::qpc();
  while(product::qpc()-started<std::uint64_t(milliseconds)*10000){drain_queue(reader);Sleep(5);}
  QueryProcessCycleTime(GetCurrentProcess(),&cycles_after);
  Measurement result;
  result.milliseconds=double(product::qpc()-started)/10000;
  result.packets=engine->packets-packets;result.signalled=engine->signalled-signalled;
  result.wakeups=reader.wakeups()-wakeups;
  result.megacycles=double(cycles_after-cycles_before)/1e6;
  reader.stop();return result;
}
// Compares waking per buffer event with the former 1 ms poll, in a process
// that keeps the 1 ms system timer (as a running meeting application does).
void event_driven_acquisition_wakes_only_for_events(){
  struct Scenario {const char* name;bool playing,microphone;};
  for(const auto scenario:{Scenario{"microphone, audio flowing",true,true},Scenario{"PC audio output, playing",true,false},Scenario{"PC audio output, idle (no events)",false,false}}){
    const auto polled=measure(false,scenario.playing,scenario.microphone,1000),events=measure(true,scenario.playing,scenario.microphone,1000);
    const auto per_second=[](const Measurement& m){return std::uint64_t(double(m.wakeups)*1000/m.milliseconds+0.5);};
    std::cout<<"wake-ups per second, "<<scenario.name<<": 1 ms poll "<<per_second(polled)<<", event-driven "<<per_second(events)
      <<" (events signalled "<<std::uint64_t(double(events.signalled)*1000/events.milliseconds+0.5)<<"/s); process CPU megacycles per second "
      <<std::uint64_t(polled.megacycles*1000/polled.milliseconds*10+0.5)/10.0<<" -> "<<std::uint64_t(events.megacycles*1000/events.milliseconds*10+0.5)/10.0<<"\n";
    // Every pass is ended by an event or by a bounded timeout. Allow a timeout
    // to end up to 5 ms early, as Windows can when a timer tick has passed.
    const auto timeouts=std::uint64_t(events.milliseconds)/(product::AsyncCapture::idle_wait_ms-5)+2;
    require(events.wakeups<=events.signalled+timeouts,"event-driven acquisition woke without an event or a timeout");
    require(!scenario.playing||events.packets>=std::uint64_t(events.milliseconds)/20,"event-driven acquisition lost buffers while audio flowed");
    require(scenario.playing||events.wakeups<=timeouts,"an idle stream woke more often than its timeout allows");
  }
}
void polling_remains_for_a_stream_without_events(){
  auto engine=std::make_shared<FakeEngine>();engine->event_capable=false;
  product::AsyncCapture reader(make_client(engine),2,false);
  require(!reader.event_driven(),"a stream refusing SetEventHandle was treated as event driven");
  wait_for([&]{return engine->packets>=10;},"a polled stream did not deliver audio");
  reader.stop();require(engine->stops==1,"a polled stream was not stopped");
}
void stop_wakes_a_waiting_acquisition_thread(){
  for(const bool events:{false,true}){
    auto engine=std::make_shared<FakeEngine>();engine->event_capable=events;engine->playing=false;engine->idle_signals=false;
    product::AsyncCapture reader(make_client(engine),2,false);
    Sleep(50);
    const auto started=GetTickCount64();reader.stop();
    require(GetTickCount64()-started<1000&&engine->stops==1,"stopping an idle stream waited for a device event");
    while(reader.queue.pop()){}
  }
}
// The engine signals nothing when a device is removed. The wait timeout must
// still surface the disconnection so the recording can reacquire the input.
void removal_is_noticed_without_an_event(){
  auto engine=std::make_shared<FakeEngine>();engine->playing=false;engine->idle_signals=false;
  product::AsyncCapture reader(make_client(engine),2,false);
  Sleep(50);const auto removed=GetTickCount64();engine->invalidated=true;
  wait_for([&]{return engine->stops>0;},"removed device was not stopped",2000);
  require(GetTickCount64()-removed<1000,"removal waited for an event that never comes");
  bool invalidated=false;try{reader.queue.pop();}catch(const product::InputFailure& error){invalidated=error.result==AUDCLNT_E_DEVICE_INVALIDATED;}
  require(invalidated,"removal was not reported as an invalidated device");
  reader.stop();
}
void endpoint_change_is_noticed_without_an_event(){
  auto engine=std::make_shared<FakeEngine>();engine->playing=false;engine->idle_signals=false;
  auto notifier=Microsoft::WRL::Make<FakeNotifier>();ComPtr<IMMDeviceEnumerator> devices;notifier.As(&devices);
  auto lifetime=std::make_shared<product::EndpointLifetime>(devices,L"watched-endpoint");
  product::AsyncCapture reader(make_client(engine),2,false,"watched",lifetime);
  Sleep(50);auto notifications=notifier->callback();require(notifications.Get()!=nullptr,"lifetime did not register for notifications");
  notifications->OnDeviceStateChanged(L"another-endpoint",DEVICE_STATE_UNPLUGGED);
  Sleep(100);require(!engine->stops,"another endpoint's change stopped this stream");
  notifications->OnDeviceStateChanged(L"watched-endpoint",DEVICE_STATE_UNPLUGGED);
  wait_for([&]{return engine->stops>0;},"revoked endpoint was not released",2000);
  bool invalidated=false;try{reader.queue.pop();}catch(const product::InputFailure& error){invalidated=error.result==AUDCLNT_E_DEVICE_INVALIDATED;}
  require(invalidated,"endpoint change was not reported as an invalidated device");
  reader.stop();lifetime.reset();
}
// Events keep arriving from a Bluetooth engine that delivers no audio. They
// must not hold off the three-second microphone watchdog.
void microphone_watchdog_runs_while_events_or_silence_arrive(){
  std::array<bool,2> detected{};
  std::array<std::thread,2> streams;
  for(unsigned i=0;i<2;++i)streams[i]=std::thread([&detected,i]{
    // Each thread owns a COM apartment for its fake stream, like the product's workers.
    product::CaptureApartment apartment;
    auto engine=std::make_shared<FakeEngine>();engine->playing=false;engine->idle_signals=i==0;
    const auto started=GetTickCount64();bool timed_out=false;
    try{product::AsyncCapture reader(make_client(engine),2,true,"silent-microphone");}
    catch(const product::InputFailure& error){timed_out=error.result==HRESULT_FROM_WIN32(ERROR_TIMEOUT);}
    const auto elapsed=GetTickCount64()-started;
    detected[i]=timed_out&&elapsed>=product::MicrophoneFlow::timeout_ms-50&&elapsed<product::MicrophoneFlow::timeout_ms+1000&&engine->stops==1;
  });
  for(auto& stream:streams)stream.join();
  require(detected[0],"microphone with events but no packets was not detected on time");
  require(detected[1],"microphone with neither events nor packets was not detected on time");
}
// The idle frontier of a quiet output has to keep moving with no event at all.
void idle_output_frontier_advances_without_events(){
  auto engine=std::make_shared<FakeEngine>();engine->playing=false;engine->idle_signals=false;
  product::AsyncCapture reader(make_client(engine),2,false);
  std::optional<std::uint64_t> first;
  wait_for([&]{return (first=reader.queue.observed_through(0)).has_value();},"an idle output published no frontier");
  wait_for([&]{const auto next=reader.queue.observed_through(0);return next&&*next>*first;},"an idle output stopped moving its frontier");
  reader.stop();
}
void refused_event_callback_falls_back_to_a_polled_stream(){
  WAVEFORMATEX format{WAVE_FORMAT_IEEE_FLOAT,2,48000,384000,8,32,0};
  constexpr DWORD base=AUDCLNT_STREAMFLAGS_LOOPBACK|AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM;
  {
    auto engine=std::make_shared<FakeEngine>();auto client=make_client(engine);const auto first=client.Get();
    product::initialize_capture_client(client,[&]{return make_client(engine);},base,format,"initialize");
    require(engine->initializes==1&&engine->activations==1&&client.Get()==first&&(engine->initialize_flags[0]&AUDCLNT_STREAMFLAGS_EVENTCALLBACK)&&(engine->initialize_flags[0]&base)==base,"event-driven initialization was not requested first");
  }
  {
    auto engine=std::make_shared<FakeEngine>();engine->initialize_results={E_INVALIDARG};
    auto client=make_client(engine);const auto first=client.Get();
    product::initialize_capture_client(client,[&]{return make_client(engine);},base,format,"initialize");
    require(engine->initializes==2&&engine->activations==2&&client.Get()!=first,"a refused event-driven stream was not activated again");
    require(!(engine->initialize_flags[1]&AUDCLNT_STREAMFLAGS_EVENTCALLBACK)&&(engine->initialize_flags[1]&base)==base,"the fallback kept the event flag or lost its other flags");
    product::AsyncCapture reader(std::move(client),2,false);
    require(!reader.event_driven(),"the fallback stream was waited on as event driven");
    wait_for([&]{return engine->packets>=5;},"the fallback stream delivered no audio");
    reader.stop();
  }
  {
    auto engine=std::make_shared<FakeEngine>();engine->initialize_results={E_INVALIDARG,AUDCLNT_E_DEVICE_INVALIDATED};
    auto client=make_client(engine);bool reported=false;
    try{product::initialize_capture_client(client,[&]{return make_client(engine);},base,format,"initialize");}
    catch(const product::InputFailure& error){reported=error.result==AUDCLNT_E_DEVICE_INVALIDATED;}
    require(reported&&engine->initializes==2,"the failure of the fallback was hidden");
  }
}
int main(int argc,char** argv){
  try{
    // Meeting software holds the system timer at 1 ms. Measure under that
    // condition by default, which is what makes a 1 ms poll wake hundreds of
    // times a second. "--default-timer" keeps the idle 15.6 ms system timer.
    const bool default_timer=argc>1&&std::string(argv[1])=="--default-timer";
    if(!default_timer)timeBeginPeriod(1);
    struct Resolution {bool held;~Resolution(){if(held)timeEndPeriod(1);}} resolution{!default_timer};
    product::CaptureApartment apartment;
    event_and_polled_streams_deliver_identical_packets();
    polling_remains_for_a_stream_without_events();
    stop_wakes_a_waiting_acquisition_thread();
    removal_is_noticed_without_an_event();
    endpoint_change_is_noticed_without_an_event();
    idle_output_frontier_advances_without_events();
    refused_event_callback_falls_back_to_a_polled_stream();
    microphone_watchdog_runs_while_events_or_silence_arrive();
    event_driven_acquisition_wakes_only_for_events();
    std::cout<<"event-driven acquisition: identical packets, polled fallback, prompt stop, removal and endpoint changes without events, microphone watchdog, idle frontier and wake-up bounds passed\n";
    return 0;
  }catch(const std::exception& error){std::cerr<<error.what()<<'\n';return 1;}
}
