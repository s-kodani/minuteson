#pragma once
// A fake Windows audio engine behind IAudioClient / IAudioCaptureClient. It
// stands in for one capture stream without opening any device: it makes a
// 10 ms buffer available per period and, when the stream is event driven,
// signals the handle given to SetEventHandle, as shared-mode WASAPI does.
// Include after main.cpp (the product code under test).
#include <deque>
#include <thread>

struct FakeEngine {
  // Stream configuration (before Start).
  std::atomic<bool> event_capable{true};   // opened with AUDCLNT_STREAMFLAGS_EVENTCALLBACK
  std::atomic<bool> playing{true};         // the engine produces a buffer every period
  std::atomic<bool> idle_signals{true};    // events also in periods without a buffer
  std::atomic<bool> automatic{true};       // a thread paces the engine; otherwise drive produce()
  std::atomic<bool> varied{false};         // silent buffers and changing PCM, for exact comparison
  std::atomic<DWORD> period_ms{10};
  // Failure injection.
  std::atomic<bool> invalidated{false};    // GetNextPacketSize fails: device removed, no event
  // Observation.
  std::atomic<std::uint64_t> produced{0},consumed{0},polls{0},packets{0},signalled{0};
  std::atomic<unsigned> starts{0},stops{0},initializes{0},activations{0};
  std::atomic<HANDLE> handle{nullptr};
  std::mutex mutex;
  std::deque<HRESULT> initialize_results;  // consumed by Initialize, S_OK when empty
  std::vector<DWORD> initialize_flags;

  void produce(std::uint64_t count){produced+=count;}
  void signal(){if(auto event=handle.load()){SetEvent(event);++signalled;}}
};

class FakeEngineCapture final : public Microsoft::WRL::RuntimeClass<Microsoft::WRL::RuntimeClassFlags<Microsoft::WRL::ClassicCom>,IAudioCaptureClient> {
  std::shared_ptr<FakeEngine> engine_;
  std::vector<float> samples_=std::vector<float>(960);
 public:
  static constexpr std::uint64_t first_time=100000000;
  explicit FakeEngineCapture(std::shared_ptr<FakeEngine> engine):engine_(std::move(engine)){}
  static bool silent(std::uint64_t index){return index%7==3;}
  static float sample(std::uint64_t index,unsigned frame,unsigned channel){return 0.0009765625f*float((index*31+frame*7+channel*3)%200);}
  HRESULT STDMETHODCALLTYPE GetNextPacketSize(UINT32* frames)override{
    ++engine_->polls;
    if(engine_->invalidated)return AUDCLNT_E_DEVICE_INVALIDATED;
    *frames=engine_->produced>engine_->consumed?480:0;return S_OK;
  }
  HRESULT STDMETHODCALLTYPE GetBuffer(BYTE** data,UINT32* frames,DWORD* flags,UINT64* position,UINT64* time)override{
    const auto index=engine_->consumed.load();
    *frames=480;*position=index*480;*time=first_time+index*100000;*flags=0;*data=nullptr;
    if(engine_->varied&&silent(index)){*flags=AUDCLNT_BUFFERFLAGS_SILENT;return S_OK;}
    for(unsigned frame=0;frame<480;++frame)for(unsigned channel=0;channel<2;++channel)
      samples_[frame*2+channel]=engine_->varied?sample(index,frame,channel):0.25f;
    *data=reinterpret_cast<BYTE*>(samples_.data());return S_OK;
  }
  HRESULT STDMETHODCALLTYPE ReleaseBuffer(UINT32)override{++engine_->packets;++engine_->consumed;return S_OK;}
};

class FakeEngineClient final : public Microsoft::WRL::RuntimeClass<Microsoft::WRL::RuntimeClassFlags<Microsoft::WRL::ClassicCom>,IAudioClient> {
  std::shared_ptr<FakeEngine> engine_;
  ComPtr<IAudioCaptureClient> capture_;
  std::thread pace_;
  std::atomic<bool> quit_{false};
  void join(){quit_=true;if(pace_.joinable())pace_.join();}
 public:
  explicit FakeEngineClient(std::shared_ptr<FakeEngine> engine):engine_(std::move(engine)){
    ++engine_->activations;capture_=Microsoft::WRL::Make<FakeEngineCapture>(engine_);
  }
  ~FakeEngineClient(){join();}
  HRESULT STDMETHODCALLTYPE Initialize(AUDCLNT_SHAREMODE,DWORD flags,REFERENCE_TIME,REFERENCE_TIME,const WAVEFORMATEX*,LPCGUID)override{
    std::lock_guard lock(engine_->mutex);++engine_->initializes;engine_->initialize_flags.push_back(flags);
    if(!engine_->initialize_results.empty()){const auto result=engine_->initialize_results.front();engine_->initialize_results.pop_front();if(FAILED(result))return result;}
    engine_->event_capable=(flags&AUDCLNT_STREAMFLAGS_EVENTCALLBACK)!=0;return S_OK;
  }
  HRESULT STDMETHODCALLTYPE GetBufferSize(UINT32*)override{return E_NOTIMPL;}
  HRESULT STDMETHODCALLTYPE GetStreamLatency(REFERENCE_TIME*)override{return E_NOTIMPL;}
  HRESULT STDMETHODCALLTYPE GetCurrentPadding(UINT32*)override{return E_NOTIMPL;}
  HRESULT STDMETHODCALLTYPE IsFormatSupported(AUDCLNT_SHAREMODE,const WAVEFORMATEX*,WAVEFORMATEX**)override{return E_NOTIMPL;}
  HRESULT STDMETHODCALLTYPE GetMixFormat(WAVEFORMATEX**)override{return E_NOTIMPL;}
  HRESULT STDMETHODCALLTYPE GetDevicePeriod(REFERENCE_TIME*,REFERENCE_TIME*)override{return E_NOTIMPL;}
  HRESULT STDMETHODCALLTYPE Start()override{
    ++engine_->starts;
    if(engine_->automatic)pace_=std::thread([this]{
      while(!quit_){
        Sleep(engine_->period_ms);
        if(engine_->playing)engine_->produce(1);
        if(engine_->playing||engine_->idle_signals)engine_->signal();
      }
    });
    return S_OK;
  }
  HRESULT STDMETHODCALLTYPE Stop()override{join();++engine_->stops;return S_OK;}
  HRESULT STDMETHODCALLTYPE Reset()override{return E_NOTIMPL;}
  HRESULT STDMETHODCALLTYPE SetEventHandle(HANDLE event)override{
    if(!engine_->event_capable)return AUDCLNT_E_EVENTHANDLE_NOT_EXPECTED;
    engine_->handle=event;return S_OK;
  }
  HRESULT STDMETHODCALLTYPE GetService(REFIID iid,void** result)override{
    if(iid!=__uuidof(IAudioCaptureClient)){*result=nullptr;return E_NOINTERFACE;}
    capture_->AddRef();*result=capture_.Get();return S_OK;
  }
};
