#pragma once
// Included inside namespace product after CaptureApartment and CaptureReader.
// Teams desktop render streams can be silent in process loopback, including
// EXCLUDE_TARGET_PROCESS_TREE. System scope must read the render endpoints.
// Application scope continues to use process loopback, without broadening it.
#include "render_endpoints.h"
#include "render_device_query.h"
class SystemCapture final : public CaptureReader {
  struct Stream {
    std::unique_ptr<AsyncCapture> reader;
    PacketClock clock;
    EndpointCursor cursor;
    // The endpoint's peak meter says whether an idle stretch was silence or only
    // late delivery. Without a readable meter the old observation applies.
    ComPtr<IAudioMeterInformation> meter;
    std::optional<SilenceEvidence> silence;
    // Device period (100 ns); the meter is read at most once per period.
    std::uint64_t period=100000,metered_at=0;
    std::uint64_t admitted_sequence=0;
    ~Stream(){if(reader)reader->stop();}
  };
  using RetirementOperation=InputPreparation<bool,CaptureApartment>;
  struct Retirement {
    std::unique_ptr<Stream> stream;
    std::unique_ptr<RetirementOperation> operation;
    bool queue_ended=false;
  };
  // Signalled by every endpoint reader that queued packets, and by stop();
  // the orchestrating thread waits on it instead of sleeping.
  Handle wake_{CreateEventW(nullptr,FALSE,FALSE,nullptr)};
  std::atomic<bool> stopping_{false};
  // 0 while no output is open, otherwise since when at least one has been open.
  std::atomic<std::uint64_t> capturing_since_{0};
  std::thread thread_;
  std::mutex startup_mutex_;
  std::condition_variable startup_changed_;
  bool startup_finished_=false;
  std::exception_ptr startup_error_;
  std::mutex alignment_mutex_;
  AlignmentDiagnostics alignment_;
  std::atomic<std::uint64_t> silence_overrides_{0};
  void observe_alignment(const EndpointMixer& mixer){std::lock_guard lock(alignment_mutex_);alignment_=mixer.diagnostics();alignment_.playing_overrides=silence_overrides_.load(std::memory_order_relaxed);}
  void startup(std::exception_ptr error=nullptr){std::lock_guard lock(startup_mutex_);if(!startup_finished_){startup_error_=error;startup_finished_=true;startup_changed_.notify_all();}}
  static std::optional<bool> playing(IMMDevice* device){ComPtr<IAudioSessionManager2> manager;return render_sessions_playing(manager,device);}
  template<class Known>
  static std::map<std::wstring,ComPtr<IMMDevice>> endpoints(IMMDeviceEnumerator* e,const Known& streams){
    ComPtr<IMMDeviceCollection> devices;acquisition(e->EnumAudioEndpoints(eRender,DEVICE_STATE_ACTIVE,&devices),"enumerate PC audio outputs");
    UINT count=0;acquisition(devices->GetCount(&count),"count PC audio outputs");
    if(count>128)throw std::runtime_error("too many PC audio output devices");
    std::set<std::wstring> defaults;
    for(auto role:{eConsole,eMultimedia}){ComPtr<IMMDevice> device;if(SUCCEEDED(e->GetDefaultAudioEndpoint(eRender,role,&device)))defaults.insert(endpoint_id(device.Get()));}
    std::map<std::wstring,ComPtr<IMMDevice>> result;
    for(UINT i=0;i<count;++i){
      ComPtr<IMMDevice> device;acquisition(devices->Item(i,&device),"read PC audio output");const auto id=endpoint_id(device.Get());
      if(needs_render_loopback(defaults.count(id)!=0,playing(device.Get()),streams.count(id)!=0))result.emplace(id,std::move(device));
    }
    return result;
  }
  static std::unique_ptr<Stream> open(IMMDevice* device,std::shared_ptr<PacketIngressBudget> ingress,HANDLE wake=nullptr){
    auto stream=std::make_unique<Stream>();
    ComPtr<IAudioClient> client;
    auto activate=[&]{ComPtr<IAudioClient> value;acquisition(device->Activate(__uuidof(IAudioClient),CLSCTX_ALL,nullptr,reinterpret_cast<void**>(value.GetAddressOf())),"activate PC audio output");return value;};
    client=activate();
    WAVEFORMATEX* mix=nullptr;
    const bool matching=SUCCEEDED(client->GetMixFormat(&mix))&&mix&&mix->nSamplesPerSec==48000;
    if(mix)CoTaskMemFree(mix);stream->clock.begin_stream(matching);
    WAVEFORMATEX format{};format.wFormatTag=WAVE_FORMAT_IEEE_FLOAT;format.nChannels=2;format.nSamplesPerSec=48000;
    format.wBitsPerSample=32;format.nBlockAlign=8;format.nAvgBytesPerSec=384000;
    {
      ComPtr<IAudioMeterInformation> meter;
      if(SUCCEEDED(device->Activate(__uuidof(IAudioMeterInformation),CLSCTX_ALL,nullptr,reinterpret_cast<void**>(meter.GetAddressOf()))))stream->meter=std::move(meter);
      REFERENCE_TIME period=0,minimum=0;
      if(FAILED(client->GetDevicePeriod(&period,&minimum))||period<=0)period=100000;
      stream->silence.emplace(qpc(),static_cast<std::uint64_t>(period));stream->period=std::max<std::uint64_t>(period,10000);
    }
    const DWORD flags=AUDCLNT_STREAMFLAGS_LOOPBACK|AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM|AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY;
    Handle event(initialize_with_event(client.Get(),flags,5000000,&format));
    if(!event.value){
      client=activate();
      acquisition(client->Initialize(AUDCLNT_SHAREMODE_SHARED,flags,5000000,0,&format,nullptr),"initialize PC audio output loopback");
    }
    // Every endpoint keeps GetService, buffer calls, Stop and native release
    // on its own owner. One Bluetooth driver cannot stall a healthy peer.
    const auto owned_event=event.value;event.value=nullptr;
    stream->reader=std::make_unique<AsyncCapture>(std::move(client),2,false,std::string{},nullptr,std::move(ingress),owned_event,wake);
    return stream;
  }
  bool drain(Stream& stream,EndpointMixer& mixer,unsigned budget=1){
    for(unsigned drained=0;drained<budget;++drained){
      auto packet=stream.reader->queue.pop();if(!packet)break;
      if(packet->sequence!=stream.admitted_sequence+1)throw InputDataFault("endpoint ingress order changed");
      stream.admitted_sequence=packet->sequence;
      auto flags=packet->flags;const auto mapped=stream.clock.observe(packet->frames,packet->time,packet->position,flags,packet->arrival);
      const auto first=EndpointMixer::frame_at(mapped.start);
      if(mapped.boundary)flags|=AUDCLNT_BUFFERFLAGS_DATA_DISCONTINUITY;
      if(stream.clock.estimated_packets)flags|=AUDCLNT_BUFFERFLAGS_TIMESTAMP_ERROR;
      const auto result=mixer.add(stream.cursor,first,packet->frames,packet->samples.data(),flags,packet->arrival,
        [&](CapturePacket mixed){queue.push_wait(std::move(mixed));});
      if(stream.silence)stream.silence->delivered(mapped.end);
      if(result.adjusted||result.pressure||result.discarded)observe_alignment(mixer);
    }
    return stream.reader->queue.pending_frames()!=0;
  }
 public:
  explicit SystemCapture(std::function<ComPtr<IMMDeviceEnumerator>()> device_enumerator=enumerator){
    thread_=std::thread([this,device_enumerator=std::move(device_enumerator)]{
      try{
        CaptureApartment apartment;
        auto e=device_enumerator();
        EndpointLifetime lifetime(e);auto changes=lifetime.changes;
        std::map<std::wstring,std::unique_ptr<Stream>> streams;
        auto devices=endpoints(e.Get(),streams);
        if(devices.empty())throw InputFailure(AUDCLNT_E_DEVICE_INVALIDATED,"PC audio output unavailable");
        auto ingress=std::make_shared<PacketIngressBudget>();
        DWORD index=0;auto priority_handle=AvSetMmThreadCharacteristicsW(L"Audio",&index);
        // AVRT handles require AvRevertMmThreadCharacteristics, not CloseHandle.
        struct Priority {HANDLE value;~Priority(){if(value)AvRevertMmThreadCharacteristics(value);}} priority_owner{priority_handle};
        if(priority_handle)AvSetMmThreadPriority(priority_handle,AVRT_PRIORITY_HIGH);
        // Output changes arrive as notifications (EndpointChanges). Without one,
        // the only thing still to learn is whether a non-default output has
        // started playing, which the query reads at its own slower cadence.
        EndpointMixer mixer(true);auto next_check=GetTickCount64()+RenderDeviceCatalog::idle_poll_ms;bool announced=false,rescan_pending=false;
        using Devices=RenderDevices;
        RenderDeviceQuery query(device_enumerator);
        using Enumeration=RenderDeviceQuery::Answer;
        using Opening=InputPreparation<std::unique_ptr<Stream>,CaptureApartment>;
        std::unique_ptr<Enumeration> enumeration;
        std::map<std::wstring,std::unique_ptr<Opening>> openings;
        std::map<std::wstring,Retirement> retirements;
        std::map<std::wstring,MonCaptureInputRetry> retries;
        Devices desired=devices;
        std::uint64_t closed_overrides=0;
        auto emit=[&](CapturePacket packet){queue.push_wait(std::move(packet));};
        auto failed=[&](const std::wstring& id,const InputFailure& error){
          mon_capture_input_fault(&retries[id],GetTickCount64()*1000000ULL);
          std::cerr<<"mon_capture_endpoint: "+Json{{"event","retry"},{"uid",utf8(id)},{"hresult",static_cast<std::int64_t>(error.result)},{"attempt",retries[id].failures}}.dump()+"\n";
        };
        auto retire=[&](auto iterator){
          auto id=iterator->first;Retirement retiring;retiring.stream=std::move(iterator->second);streams.erase(iterator);
          if(retiring.stream->silence)closed_overrides+=retiring.stream->silence->overrides();
          // Its last packets are the connection's tail: nothing follows them, so placing them
          // after the passed time (instead of dropping them) cannot shift later audio.
          retiring.stream->cursor.retiring=true;
          auto* source=retiring.stream->reader.get();
          retiring.operation=std::make_unique<RetirementOperation>([source](auto){source->stop();return true;});
          retirements.emplace(std::move(id),std::move(retiring));
        };
        std::exception_ptr failure;
        auto recoverable=[](std::exception_ptr error){
          try{std::rethrow_exception(error);}
          catch(const InputFailure&){return true;}
          catch(const InputDataFault&){return true;}
          catch(...){return false;}
        };
        auto remember_failure=[&](std::exception_ptr error){
          // A storage/capacity failure cannot become an input retry just
          // because a disconnected endpoint failed earlier during shutdown.
          if(error&&(!failure||(recoverable(failure)&&!recoverable(error))))failure=error;
        };
        auto poll_retirements=[&](bool closing){
          bool backlog=false;
          for(auto it=retirements.begin();it!=retirements.end();){
            auto& retiring=it->second;
            auto drain_owned=[&]{
              try{backlog|=drain(*retiring.stream,mixer);}
              catch(const InputFailure&){retiring.queue_ended=true;}
              catch(...){if(!closing)throw;remember_failure(std::current_exception());retiring.queue_ended=true;}
            };
            if(!retiring.queue_ended)drain_owned();
            (void)retiring.operation->take();
            if(!retiring.operation->finished()){++it;continue;}
            if(auto error=retiring.operation->error()){if(!closing)std::rethrow_exception(error);remember_failure(error);}
            if(!retiring.queue_ended&&retiring.stream->reader->queue.pending_frames()){++it;continue;}
            // The final accepted packet is followed by a terminal error, not
            // by another frame. Observe it after native closure before erase.
            if(!retiring.queue_ended)drain_owned();
            // stop() joined the native owner, including release of both COM
            // interfaces. Erase its last reader before allowing the same ID.
            it=retirements.erase(it);
          }
          return backlog;
        };
        auto flush_ready=[&](bool observe){
          const auto now=qpc(),frame=EndpointMixer::frame_at(now);
          auto through=frame>EndpointMixer::latency_frames?frame-EndpointMixer::latency_frames:0;
          auto constrain=[&](Stream& stream){
            // 到着時刻が古くても、通常の排出はこの端点の未処理 PCM を追い越さない。
            // 整列バッファの上限に達した場合の出力は EndpointMixer が扱う。
            if(stream.reader->queue.pending_frames())through=std::min(through,stream.cursor.next.value_or(0));
            else through=stream.cursor.safe_through(now,through);
          };
          // Idle is not silence: with nothing queued, an endpoint whose meter
          // still reports sound is waited for (up to the 5 s override) instead of
          // letting its late audio fall behind the published frontier.
          auto verify=[&](Stream& stream){
            if(!stream.silence||stream.reader->queue.pending_frames())return;
            const auto allowed=stream.silence->allowed(now,EndpointMixer::ticks_at(through));
            through=std::min(through,EndpointMixer::frame_at(allowed));
          };
          for(auto& [id,stream]:streams){constrain(*stream);verify(*stream);}
          for(auto& [id,retiring]:retirements)constrain(*retiring.stream);
          mixer.flush(through,now,emit);
          if(observe)queue.observe(EndpointMixer::ticks_at(mixer.observed_through(through)));
        };
        // A high-resolution periodic timer keeps the meter readings one device
        // period apart even where the system timer runs at its default 15.6 ms.
        Handle period_timer(CreateWaitableTimerExW(nullptr,nullptr,CREATE_WAITABLE_TIMER_HIGH_RESOLUTION,TIMER_ALL_ACCESS));
        if(!period_timer.value)period_timer.value=CreateWaitableTimerExW(nullptr,nullptr,0,TIMER_ALL_ACCESS);
        if(period_timer.value){LARGE_INTEGER first;first.QuadPart=-100000;SetWaitableTimer(period_timer.value,&first,10,nullptr,nullptr,FALSE);}
        auto wait_for_work=[&]{
          HANDLE handles[2]={wake_.value,period_timer.value};
          const DWORD count=period_timer.value?2:1;
          // Never longer than a device period without a turn: the meter, the
          // idle frontier and stop all depend on it.
          if(count==1||WaitForMultipleObjects(count,handles,FALSE,100)==WAIT_FAILED)Sleep(1);
        };
        try{
          while(!stopping_.load(std::memory_order_acquire)){
            const auto now_ms=GetTickCount64();
            const bool notified=changes->changed.exchange(false);
            if(notified||now_ms>=next_check){
              auto revoked=changes->take();next_check=now_ms+RenderDeviceCatalog::idle_poll_ms;
              rescan_pending|=notified||revoked.all||!revoked.endpoints.empty();
              // Revoke native lifetimes immediately. A preparation remains
              // owned until its cancellation really completes, while other
              // endpoints continue draining their acquisition buffers.
              for(auto& [id,pending]:openings)if(revoked.all||revoked.endpoints.count(id))pending->cancel();
              if(revoked.all)desired.clear();else for(const auto& id:revoked.endpoints)desired.erase(id);
              if(enumeration&&(revoked.all||!revoked.endpoints.empty())){enumeration->cancel();next_check=0;}
              for(auto it=streams.begin();it!=streams.end();){
                if(revoked.all||revoked.endpoints.count(it->first)){
                  auto retired=it++;retire(retired);
                }else ++it;
              }
              if(!enumeration){
                std::set<std::wstring> known;for(const auto& [id,stream]:streams)known.insert(id);
                enumeration=query.ask(std::move(known),rescan_pending);rescan_pending=false;
              }
            }
            if(enumeration){
              if(auto current=enumeration->take()){
                enumeration.reset();desired=std::move(*current);
                if(desired.empty())throw InputFailure(AUDCLNT_E_DEVICE_INVALIDATED,"PC audio output unavailable");
                for(auto& [id,pending]:openings)if(!desired.count(id))pending->cancel();
                for(auto it=streams.begin();it!=streams.end();){
                  if(!desired.count(it->first)){
                    auto retired=it++;retire(retired);
                  }else ++it;
                }
              }else if(enumeration->finished()){
                auto error=enumeration->error();enumeration.reset();
                if(error){try{std::rethrow_exception(error);}catch(const InputFailure&){next_check=now_ms+1000;}}
              }
            }
            for(auto it=openings.begin();it!=openings.end();){
              if(auto stream=it->second->take()){
                streams.emplace(it->first,std::move(*stream));it=openings.erase(it);
              }else if(it->second->finished()){
                auto error=it->second->error();auto id=it->first;it=openings.erase(it);
                if(error){try{std::rethrow_exception(error);}catch(const InputFailure& input){failed(id,input);}}
              }else ++it;
            }
            bool backlog=poll_retirements(false);
            for(const auto& [id,device]:desired)if(!streams.count(id)&&!openings.count(id)&&!retirements.count(id)
                &&now_ms*1000000ULL>=retries[id].retry_at&&streams.size()+openings.size()+retirements.size()<128){
              openings.emplace(id,std::make_unique<Opening>([device,ingress,id,wake=wake_.value](auto cancelled){
                if(cancelled())return std::unique_ptr<Stream>{};auto stream=open(device.Get(),ingress,wake);
                if(cancelled())return std::unique_ptr<Stream>{};stream->cursor.endpoint_uid=utf8(id);return stream;
              }));
            }
            for(auto it=streams.begin();it!=streams.end();){
              try{
                const auto previous=it->second->cursor.last_arrival;backlog|=drain(*it->second,mixer);
                if(it->second->cursor.last_arrival!=previous)mon_capture_input_valid(&retries[it->first],now_ms*1000000ULL);
                ++it;
              }catch(const InputFailure& error){failed(it->first,error);auto retired=it++;retire(retired);}
            }
            // Reopening can leave no output at all while this reader stays
            // connected. Publish that before this turn's idle observation.
            if(streams.empty())capturing_since_.store(0,std::memory_order_release);
            else if(!capturing_since_.load(std::memory_order_relaxed))capturing_since_.store(qpc(),std::memory_order_release);
            if(!announced&&!streams.empty()){
              announced=true;std::cerr<<"mon_capture_system: source=render_endpoints count="<<streams.size()<<std::endl;startup();
            }
            if(streams.empty()&&openings.empty()&&retirements.empty()&&!enumeration)throw InputFailure(AUDCLNT_E_DEVICE_INVALIDATED,"PC audio outputs are unavailable");
            for(auto it=retries.begin();it!=retries.end();)if(!desired.count(it->first)&&!streams.count(it->first)&&!openings.count(it->first)&&!retirements.count(it->first))it=retries.erase(it);else ++it;
            // Read each open endpoint's meter at least once per device period; the
            // evidence only counts silence it has observed without a gap.
            {
              const auto now=qpc();std::uint64_t overrides=closed_overrides;
              for(auto& [id,stream]:streams){
                if(!stream->meter||!stream->silence)continue;
                // Once per device period is all the meter holds; waking for
                // another reader's packets in between must not re-read it. Two
                // readings may be up to a period and 2 ms apart without a gap.
                if(stream->metered_at&&now-stream->metered_at<stream->period-SilenceEvidence::read_slack_ticks)continue;
                stream->metered_at=now;
                float peak=0;
                const auto result=stream->meter->GetPeakValue(&peak);
                stream->silence->read(now,SUCCEEDED(result)&&std::isfinite(peak)?std::optional<float>(peak):std::nullopt);
              }
              for(auto& [id,stream]:streams)if(stream->silence)overrides+=stream->silence->overrides();
              silence_overrides_.store(overrides,std::memory_order_relaxed);
            }
            // An empty observation follows every currently queued endpoint
            // packet. A timer must never overtake a backlog on another peer.
            flush_ready(!backlog);
            // Round-robin packets keep endpoints fair, but waiting with a
            // backlog can make a 10 ms stream fall behind. Otherwise sleep until
            // a reader queues packets, or the next meter reading is due.
            if(!backlog)wait_for_work();
          }
        }catch(...){remember_failure(std::current_exception());startup(failure);}
        // Cancellation is not native closure. Own every opening/enumeration
        // and retirement through disposal before stop() may return to its Lane.
        if(enumeration)enumeration->cancel();
        for(auto& [id,pending]:openings)pending->cancel();
        while(!streams.empty())retire(streams.begin());
        while(enumeration||!openings.empty()||!retirements.empty()){
          const auto backlog=poll_retirements(true);
          try{flush_ready(false);}catch(...){remember_failure(std::current_exception());}
          if(enumeration&&enumeration->finished())enumeration.reset();
          for(auto it=openings.begin();it!=openings.end();)if(it->second->finished())it=openings.erase(it);else ++it;
          if(!backlog)wait_for_work();
        }
        try{mixer.flush(std::numeric_limits<std::uint64_t>::max(),qpc(),emit);}catch(...){remember_failure(std::current_exception());}
        observe_alignment(mixer);if(failure)std::rethrow_exception(failure);
      }catch(...){auto error=std::current_exception();queue.fail(error);startup(error);}
    });
    std::unique_lock lock(startup_mutex_);startup_changed_.wait(lock,[&]{return startup_finished_;});
    if(startup_error_){auto error=startup_error_;lock.unlock();queue.discard_waiters();if(thread_.joinable())thread_.join();std::rethrow_exception(error);}
  }
  std::optional<std::uint64_t> capturing_since() override{
    const auto since=capturing_since_.load(std::memory_order_acquire);
    return since?std::optional<std::uint64_t>(since):std::nullopt;
  }
  void stop() override{stopping_.store(true,std::memory_order_release);if(wake_.value)SetEvent(wake_.value);if(thread_.joinable())thread_.join();}
  void discard() override{queue.discard_waiters();stop();}
  AlignmentDiagnostics alignment_diagnostics() override{std::lock_guard lock(alignment_mutex_);return alignment_;}
  ~SystemCapture() override{discard();}
};
