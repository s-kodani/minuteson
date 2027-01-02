#pragma once
// Included inside namespace product after the native ownership/durability API.
// The session thread owns DSP; only this worker touches the recording file.
std::string sha256_bytes(const BYTE* bytes,std::size_t size){
  BCRYPT_ALG_HANDLE algorithm=nullptr;BCRYPT_HASH_HANDLE hash=nullptr;
  if(BCryptOpenAlgorithmProvider(&algorithm,BCRYPT_SHA256_ALGORITHM,nullptr,0)<0)throw std::runtime_error("SHA256 provider unavailable");
  struct Cleanup{BCRYPT_ALG_HANDLE a;BCRYPT_HASH_HANDLE* h;~Cleanup(){if(*h)BCryptDestroyHash(*h);BCryptCloseAlgorithmProvider(a,0);}} cleanup{algorithm,&hash};
  if(BCryptCreateHash(algorithm,&hash,nullptr,0,nullptr,0,0)<0)throw std::runtime_error("SHA256 creation failed");
  while(size){auto count=ULONG(std::min<std::size_t>(size,1<<20));if(BCryptHashData(hash,const_cast<BYTE*>(bytes),count,0)<0)throw std::runtime_error("SHA256 failed");bytes+=count;size-=count;}
  BYTE digest[32];if(BCryptFinishHash(hash,digest,32,0)<0)throw std::runtime_error("SHA256 finalization failed");
  constexpr char hex[]="0123456789abcdef";std::string result;for(auto byte:digest){result+=hex[byte>>4];result+=hex[byte&15];}return result;
}
class WavInputError : public std::runtime_error {
 public:
  const MonWavInputCode code;
  explicit WavInputError(MonWavInputCode result)
    :std::runtime_error(result==MonWavCapacity?"録音音声の合成待ちが上限に達しました":
      result==MonWavOrder?"録音音声の入力順序が不正です":"録音音声を合成に渡せません"),code(result){}
};

class WavWriteError : public std::exception {
  std::exception_ptr cause_;
 public:
  explicit WavWriteError(std::exception_ptr cause) noexcept:cause_(std::move(cause)){}
  const char* what()const noexcept override{
    try{std::rethrow_exception(cause_);}
    catch(const std::exception& error){return error.what();}
    catch(...){return "録音WAVを書き込めません";}
  }
};

class LiveWav {
  // One sealed block; shared with macOS.
  static inline const std::size_t checkpoint_frames=static_cast<std::size_t>(mon_capture_limit(MonLimitCheckpointFrames));
 public:
  using Hook=std::function<void(const char*,std::uint64_t)>;
  // Whether the PC source which claimed quiet up to `frontier` is still the one
  // capturing, with no interruption since that frontier.
  using QuietSource=std::function<bool(std::int64_t frontier)>;
 private:
  struct Job {
    std::vector<BYTE> pcm;
    std::string receipt,tip;
    MonWavPrefix after{};
    std::array<std::uint64_t,2> source_ends{};
    std::uint64_t charged_bytes=0,first=0;
    bool final=false;
    std::size_t bytes()const{return sizeof(*this)+pcm.capacity()+receipt.capacity()+tip.capacity();}
  };
  struct Credit {std::int64_t end;std::uint64_t source_end;};
  fs::path directory_;
  std::string owner_;
  std::unique_ptr<LiveMixer,decltype(&mon_wav_mixer_free)> mixer_{nullptr,mon_wav_mixer_free};
  std::shared_ptr<StoragePending> pending_;
  std::array<std::deque<Credit>,2> credits_;
  std::array<std::uint64_t,2> source_ends_{};
  std::array<std::uint64_t,2> seen_source_ends_{};
  std::array<std::uint64_t,2> sequence_{};
  std::array<std::int64_t,2> frontiers_{};
  // Set only while the latest update of PC audio was a quiet advance.
  QuietSource quiet_source_;
  MonWavPrefix planned_=mon_wav_prefix_empty(),durable_=mon_wav_prefix_empty();
  std::vector<BYTE> pcm_;
  std::vector<std::pair<std::uint64_t,std::uint64_t>> missing_;
  std::array<std::uint64_t,2> coverage_frames_{};
  std::int64_t origin_=0;
  std::int64_t omitted_ns_=0;
  const std::optional<std::uint64_t> recording_started_;
  bool has_origin_=false,active_=true,closed_=false;
  std::mutex mutex_;std::condition_variable changed_;
  std::deque<Job> jobs_;
  std::optional<Job> in_flight_;
  Hook hook_;
  bool stopping_=false,working_=false,ready_=false;
  std::exception_ptr error_;
  std::thread worker_;
  std::string tip(const MonWavPrefix& prefix,bool closed)const{
    std::uint8_t bytes[2048];const auto count=mon_wav_prefix_tip(&prefix,
      reinterpret_cast<const std::uint8_t*>(owner_.data()),owner_.size(),closed,bytes,sizeof(bytes));
    if(count<0)throw std::runtime_error("invalid WAV checkpoint identity");
    return std::string(reinterpret_cast<char*>(bytes),count);
  }
  static void seek(HANDLE file,std::uint64_t offset){
    LARGE_INTEGER position;position.QuadPart=static_cast<LONGLONG>(offset);
    if(!SetFilePointerEx(file,position,nullptr,FILE_BEGIN))throw std::runtime_error("WAV recording seek failed");
  }
  void stage(const char* name,const Job& job){if(hook_)hook_(name,job.after.frames);}
  void run(){
    ScopedAudioPriority priority;
    try{
      // Deny directory replacement while path-based atomic metadata writes
      // accompany the pinned audio handle. Reparse points are never followed.
      Handle parent(CreateFileW(directory_.c_str(),FILE_READ_ATTRIBUTES|FILE_TRAVERSE,
        FILE_SHARE_READ|FILE_SHARE_WRITE,nullptr,OPEN_EXISTING,
        FILE_FLAG_BACKUP_SEMANTICS|FILE_FLAG_OPEN_REPARSE_POINT,nullptr));
      BY_HANDLE_FILE_INFORMATION directory_identity{};
      if(parent.value==INVALID_HANDLE_VALUE||!GetFileInformationByHandle(parent.value,&directory_identity)
        ||!(directory_identity.dwFileAttributes&FILE_ATTRIBUTE_DIRECTORY)
        ||(directory_identity.dwFileAttributes&FILE_ATTRIBUTE_REPARSE_POINT))
        throw std::runtime_error("録音先ディレクトリの所有を確認できません");
      Handle file(CreateFileW((directory_/L"recording.wav").c_str(),GENERIC_WRITE,
        FILE_SHARE_READ,nullptr,CREATE_NEW,FILE_ATTRIBUTE_NORMAL,nullptr));
      if(file.value==INVALID_HANDLE_VALUE)throw std::runtime_error("録音WAVを新規作成できません");
      BY_HANDLE_FILE_INFORMATION identity{};
      if(!GetFileInformationByHandle(file.value,&identity)||identity.nNumberOfLinks!=1
        ||(identity.dwFileAttributes&(FILE_ATTRIBUTE_DIRECTORY|FILE_ATTRIBUTE_REPARSE_POINT)))
        throw std::runtime_error("録音WAVの所有を確認できません");
      const auto inode=(std::uint64_t(identity.nFileIndexHigh)<<32)|identity.nFileIndexLow;
      const auto birth=(ticks(identity.ftCreationTime)-EPOCH)*100;
      if(!capture_flush(file.value,"wav_reservation_sync"))throw std::runtime_error("録音WAVの予約を同期できません");
      atomic_json(directory_/L"single-wav-owner.json",Json{{"schemaVersion",1},{"ownerId",owner_},
        {"fileName","recording.wav"},{"device",identity.dwVolumeSerialNumber},{"inode",inode},{"birthNanoseconds",birth}});
      auto header=VoicePCM::wave_header(0);write_all(file.value,header.data(),header.size());
      if(!capture_flush(file.value,"wav_header_sync"))throw std::runtime_error("録音WAVのヘッダーを同期できません");
      atomic_json(directory_/L"single-wav.json",Json::parse(tip(durable_,false)));
      {std::lock_guard lock(mutex_);ready_=true;changed_.notify_all();}
      for(;;){
        {std::unique_lock lock(mutex_);changed_.wait(lock,[&]{return stopping_||!jobs_.empty();});
          if(jobs_.empty()){if(stopping_)return;continue;}in_flight_.emplace(std::move(jobs_.front()));jobs_.pop_front();working_=true;}
        auto& job=*in_flight_;
        if(!job.pcm.empty()){
          ULARGE_INTEGER available{};if(!GetDiskFreeSpaceExW(directory_.c_str(),&available,nullptr,nullptr)||available.QuadPart<16ULL*1024*1024)
            throw std::runtime_error("保存先の空き容量が不足しています。確定済みの音声は保持しています");
          stage("pcm_write",job);seek(file.value,80+job.first*2);write_all(file.value,job.pcm.data(),job.pcm.size());
          stage("pcm_sync",job);
          if(!capture_flush(file.value,"wav_pcm_sync"))throw std::runtime_error("録音WAVを同期できません");
          // The app independently checks each published range against the
          // receipt's PCM hash. Avoid a second, cached read on this IO worker.
        }
        if(!job.receipt.empty()){
          std::ostringstream name;name<<"wav-"<<std::setw(8)<<std::setfill('0')<<job.after.checkpoints<<".json";
          stage("receipt",job);atomic_json(directory_/wide(name.str()),Json::parse(job.receipt));
        }
        if(job.final){
          stage("close",job);auto final_header=VoicePCM::wave_header(job.after.frames);seek(file.value,0);write_all(file.value,final_header.data(),final_header.size());
          if(!capture_flush(file.value,"wav_finalize_sync"))throw std::runtime_error("録音WAVの確定を同期できません");
        }
        BY_HANDLE_FILE_INFORMATION current{};
        if(!GetFileInformationByHandle(file.value,&current)||current.dwVolumeSerialNumber!=identity.dwVolumeSerialNumber
          ||current.nFileIndexHigh!=identity.nFileIndexHigh||current.nFileIndexLow!=identity.nFileIndexLow
          ||current.nNumberOfLinks!=1)throw std::runtime_error("録音WAVの実体が変更されました");
        stage("tip",job);atomic_json(directory_/L"single-wav.json",Json::parse(job.tip));
        pending_->committed_wav(job.source_ends,job.charged_bytes);
        {std::lock_guard lock(mutex_);durable_=job.after;in_flight_.reset();working_=false;changed_.notify_all();}
      }
    }catch(...){
      auto error=std::make_exception_ptr(WavWriteError(std::current_exception()));
      pending_->fail(error);std::lock_guard lock(mutex_);error_=error;ready_=true;working_=false;changed_.notify_all();
    }
  }
  void enqueue(Job job){
    std::lock_guard lock(mutex_);if(error_)std::rethrow_exception(error_);
    if(stopping_)throw std::logic_error("WAV writer already stopped");
    job.charged_bytes=job.bytes();jobs_.push_back(std::move(job));
    try{pending_->replace_active(jobs_.back().charged_bytes,false);}catch(...){jobs_.pop_back();throw;}
    changed_.notify_one();
  }
  void seal(bool final=false,const Json& omission=nullptr){
    if(pcm_.empty()&&!final&&omission.is_null())return;
    Job job;job.first=planned_.frames;job.after=planned_;job.final=final;job.pcm=pcm_;
    if(!pcm_.empty()||!omission.is_null()){
      auto previous=Json::parse(tip(planned_,false))["lastEntrySHA256"];
      Json missing=Json::array();for(const auto& gap:missing_)missing.push_back(Json::array({gap.first,gap.second}));
      Json entry={{"schemaVersion",1},{"ownerId",owner_},{"sequence",planned_.checkpoints+1},
        {"frameStart",planned_.frames},{"frames",pcm_.size()/2},{"captureOriginNanoseconds",origin_},
        {"pcmSHA256",sha256_bytes(pcm_.data(),pcm_.size())},{"previousEntrySHA256",previous},{"missingRanges",missing},
        {"coverageFrames",Json::array({coverage_frames_[0],coverage_frames_[1]})}};
      if(!omission.is_null())entry["omittedCapture"]=omission;
      job.receipt=entry.dump();std::uint8_t bytes[2048];
      const auto count=mon_wav_prepare_commit(&planned_,reinterpret_cast<const std::uint8_t*>(job.receipt.data()),job.receipt.size(),&job.after,bytes,sizeof(bytes));
      if(count<0)throw std::runtime_error("録音WAVの保存範囲が不正です");
    }
    const auto end=mixed_through();
    for(unsigned lane=0;lane<2;++lane)while(!credits_[lane].empty()&&credits_[lane].front().end<=end){source_ends_[lane]=credits_[lane].front().source_end;credits_[lane].pop_front();}
    job.source_ends=source_ends_;job.tip=tip(job.after,final);const auto after=job.after;
    enqueue(std::move(job));planned_=after;pcm_.clear();missing_.clear();coverage_frames_={};active_=false;
  }
  bool reserve_output(){
    if(!active_)active_=pending_->try_active();
    return active_;
  }
  void require_output(){
    if(reserve_output())return;
    // 終了処理は取得停止後にだけここで保存ワーカーを待てる。
    wait();
    pending_->active();
    active_=true;
  }
  struct Sink {LiveWav* self;std::exception_ptr error;
    static std::ptrdiff_t space(void* context)noexcept{
      auto& sink=*static_cast<Sink*>(context);
      try{
        if(sink.self->reserve_output())return checkpoint_frames-sink.self->pcm_.size()/2;
        mon_capture_pressure(2,0,sink.self->mixed_through(),sink.self->mixed_through(),0);
        return 0;
      }catch(...){sink.error=std::current_exception();return -1;}
    }
    static bool write(void* context,const std::int16_t* samples,std::size_t count,std::uint64_t first,std::int64_t origin,std::uint32_t coverage)noexcept{
      auto& sink=*static_cast<Sink*>(context);try{sink.self->mixed(samples,count,first,origin,coverage);return true;}catch(...){sink.error=std::current_exception();return false;}}
    static bool omit(void* context,std::uint64_t frame,std::int64_t start,std::int64_t end)noexcept{
      auto& sink=*static_cast<Sink*>(context);
      try{sink.self->omitted(frame,start,end);return true;}
      catch(...){sink.error=std::current_exception();return false;}
    }
  };
  void omitted(std::uint64_t frame,std::int64_t start,std::int64_t end){
    if(!has_origin_||frame!=planned_.frames+pcm_.size()/2||start!=mixed_through()||end<=start)
      throw std::logic_error("録音WAVの省略範囲が不正です");
    require_output();
    omitted_ns_+=end-start;
    seal(false,Json{{"frame",frame},{"startNanoseconds",start},{"endNanoseconds",end}});
  }
  std::uint64_t elapsed_ns()const{
    if(!recording_started_)return std::numeric_limits<std::uint64_t>::max();
    const auto now=qpc();
    return (now-std::min(now,*recording_started_))*100;
  }
  // Nothing played between a quiet frontier and the PC audio resuming after it:
  // advance quiet to that audio's start before the mixer admits it. The WAV is
  // unchanged, since PC audio has no PCM there either way. The source checks are
  // ours; the clock and position checks are shared with macOS.
  void extend_quiet(std::size_t count,std::int64_t start,std::int64_t end,std::int64_t observed){
    const auto source=std::exchange(quiet_source_,{});
    const auto frontier=frontiers_[1];
    if(!source||static_cast<std::int64_t>(pending_->refused_through(1)*100)>frontier||!source(frontier))return;
    const auto advanced=mon_wav_mixer_extend_quiet(mixer_.get(),sequence_[1],count,start,end,observed);
    if(advanced<0)throw WavInputError(MonWavOrder);
    if(advanced)frontiers_[1]=start;
  }
  bool finish_mixer(Sink& sink){
    return recording_started_?mon_wav_mixer_finish_recording(mixer_.get(),elapsed_ns(),&sink,Sink::write,Sink::omit)
      :mon_wav_mixer_finish(mixer_.get(),&sink,Sink::write);
  }
  void mixed(const std::int16_t* samples,std::size_t count,std::uint64_t first,std::int64_t origin,std::uint32_t coverage){
    if(has_origin_&&origin_!=origin)throw std::logic_error("録音WAVの時刻原点が変更されました");
    origin_=origin;has_origin_=true;
    if(first!=planned_.frames+pcm_.size()/2)throw std::logic_error("録音WAVの音声順序が不正です");
    while(count){require_output();const auto n=std::min<std::size_t>(count,checkpoint_frames-pcm_.size()/2);
      for(unsigned lane=0;lane<2;++lane)if(coverage&(1u<<lane))coverage_frames_[lane]+=n;
      if(!coverage){const auto start=planned_.frames+pcm_.size()/2;if(!missing_.empty()&&missing_.back().second==start)missing_.back().second=start+n;else missing_.emplace_back(start,start+n);}
      const auto* bytes=reinterpret_cast<const BYTE*>(samples);pcm_.insert(pcm_.end(),bytes,bytes+n*2);samples+=n;count-=n;if(pcm_.size()==checkpoint_frames*2)seal();}
  }
 public:
  LiveWav(fs::path directory,std::string owner,std::shared_ptr<StoragePending> pending,Hook hook={},
          std::optional<std::uint64_t> recording_started=std::nullopt)
    :directory_(std::move(directory)),owner_(std::move(owner)),mixer_(mon_wav_mixer_new(),mon_wav_mixer_free),
     pending_(std::move(pending)),recording_started_(recording_started),hook_(std::move(hook)){
    if(!mixer_)throw std::runtime_error("WAV mixer unavailable");pending_->active();pcm_.reserve(checkpoint_frames*2);
    worker_=std::thread([this]{run();});std::unique_lock lock(mutex_);changed_.wait(lock,[&]{return ready_;});
    if(error_){auto error=error_;lock.unlock();stop();if(active_){pending_->abandon_active();active_=false;}mixer_.reset();std::rethrow_exception(error);}
  }
  ~LiveWav(){stop();if(active_)pending_->abandon_active();}
  LiveWav(const LiveWav&)=delete;
  std::shared_ptr<StoragePending> pending()const{return pending_;}
  void check(){std::lock_guard lock(mutex_);if(error_)std::rethrow_exception(error_);}
  MonWavInputResult push(unsigned lane,std::uint64_t epoch,const std::int16_t* pcm,std::size_t count,std::int64_t start,std::int64_t end,std::uint64_t source_end){
    check();const auto sequence=sequence_.at(lane)+1;
    const auto observed=static_cast<std::int64_t>(qpc()*100);
    drain_available(observed,MonWavIncoming{lane,count,start,end});
    if(lane==1)extend_quiet(count,start,end,observed);
    const auto outcome=mon_wav_mixer_push_recording(mixer_.get(),lane,epoch,sequence,pcm,count,start,end,observed);
    if(outcome.code>=MonWavInvalidInput&&outcome.code!=MonWavCapacityDropped)throw WavInputError(outcome.code);
    if(source_end<seen_source_ends_[lane])throw std::logic_error("WAV source credit reversed");
    const auto acquired=source_end-seen_source_ends_[lane];
    const auto discarded=acquired*outcome.discarded/count;
    const auto credited=pending_->wav_source_end(lane,source_end,discarded);
    seen_source_ends_[lane]=source_end;sequence_[lane]=sequence;
    frontiers_[lane]=outcome.through_ns;
    if(outcome.kept_from_ns>=0){
      if(acquired>discarded)credits_[lane].push_back({end,credited});
    }
    return outcome;
  }
  // `quiet` records the advanced range as PC audio without playback. With
  // `source`, that quiet may later reach the start of the next PC audio.
  void advance(unsigned lane,std::int64_t through,bool quiet=false,QuietSource source={}){
    through=std::max(frontiers_.at(lane),through);
    if(!mon_wav_mixer_advance_quiet(mixer_.get(),lane,sequence_.at(lane),through,quiet))throw WavInputError(MonWavOrder);
    frontiers_[lane]=through;
    if(lane==1)quiet_source_=quiet?std::move(source):QuietSource{};
  }
  // Time through which one input has been admitted or advanced.
  std::int64_t frontier(unsigned lane)const{return frontiers_.at(lane);}
  // Reads the DSP-owned mixer: call only from the session thread that feeds it.
  std::optional<MonWaveformSnapshot> waveform()const{
    MonWaveformSnapshot snapshot{};
    if(!mon_wav_mixer_waveform(mixer_.get(),&snapshot)||!snapshot.available)return std::nullopt;
    return snapshot;
  }
  void drain_available(std::int64_t through,MonWavIncoming incoming={}){
    check();Sink sink{this,{}};
    const auto ok=mon_wav_mixer_drain_available(mixer_.get(),through,elapsed_ns(),incoming,&sink,Sink::space,Sink::write,Sink::omit);
    if(sink.error)std::rethrow_exception(sink.error);
    if(!ok)throw std::runtime_error("録音音声の合成に失敗しました");
  }
  void drain(std::int64_t through){drain_available(through);}
  void finish(){if(closed_)return;Sink sink{this,{}};const auto ok=finish_mixer(sink);if(sink.error)std::rethrow_exception(sink.error);if(!ok)throw std::runtime_error("録音音声の合成を終了できません");require_output();seal(true);wait();closed_=true;}
  // Commit accepted mixed PCM after a non-storage failure without advertising
  // acquisition closure. A poisoned mixer may still have a valid active block.
  void preserve_prefix(){
    check();if(closed_)return;Sink sink{this,{}};
    finish_mixer(sink);
    if(sink.error)std::rethrow_exception(sink.error);
    seal();wait();
  }
  void wait(){std::unique_lock lock(mutex_);changed_.wait(lock,[&]{return error_||(!working_&&jobs_.empty());});if(error_)std::rethrow_exception(error_);}
  void stop(){{std::lock_guard lock(mutex_);stopping_=true;changed_.notify_all();}if(worker_.joinable())worker_.join();}
  Json status(){std::lock_guard lock(mutex_);return Json::parse(tip(durable_,closed_));}
  // Checkpoints whose receipt and single-wav.json are already replaced on disk.
  std::uint32_t published_checkpoints(){std::lock_guard lock(mutex_);return durable_.checkpoints;}
  std::int64_t origin()const{return has_origin_?origin_:0;}
  // DSP-owned output includes the active checkpoint, not just durable IO.
  // A new capture generation must never map PCM behind this boundary.
  std::int64_t mixed_through()const{
    if(!has_origin_)return 0;
    const auto frames=planned_.frames+pcm_.size()/2;
    if(frames>std::uint64_t((std::numeric_limits<std::int64_t>::max()-origin_-omitted_ns_)/62500))
      throw std::runtime_error("recording WAV clock overflow");
    return origin_+static_cast<std::int64_t>(frames)*62500+omitted_ns_;
  }
};

// Per-input converter/clock; its normalized PCM is sent to the shared mixer.
class WavInput {
 public:
  // Longest hole (48 kHz input frames, 16 s) that is bridged by feeding the
  // converter silence. Same value as MAX_SILENCE_FRAMES in voice.rs, which
  // bounds the work of one call. A longer hole is not worth bridging: the
  // converter's memory of the audio before it (a fraction of a millisecond)
  // no longer matters, so it is finished and restarted as before.
  static inline const std::size_t max_silence_fill_frames=static_cast<std::size_t>(mon_capture_limit(MonLimitMaxSilenceNanoseconds)*48000/1000000000);
 private:
  fs::path path_;
  unsigned lane_;
  UINT32 channels_;
  std::shared_ptr<LiveWav> recording_;
  std::unique_ptr<VoicePCM> converter_;
  Handle test_file_;
  std::uint64_t epoch_=0,submitted_=0,source_base_=0,converted_=0;
  std::int64_t last_end_=0,received_end_=0;
  bool boundary_=false;
  bool storage_gap_=false;
  // What the mixer discarded of this input (16 kHz frames), and how often the
  // converter was fed silence or restarted instead of continuing.
  std::uint64_t discarded_frames_=0,discarded_packets_=0,fills_=0,filled_frames_=0,gap_fills_=0,gap_filled_frames_=0,restarts_=0;
  PacketClock clock_;
  std::string clock_error_;
  void converted(const std::int16_t* pcm,std::size_t count,std::int64_t start,std::int64_t end){
    if(!count)return;
    converted_+=count;const auto source_end=std::min(submitted_,source_base_+converted_*3);
    if(recording_){
      const auto outcome=recording_->push(lane_,epoch_,pcm,count,start,end,source_end);
      boundary_|=outcome.discarded!=0;
      if(outcome.discarded){discarded_frames_+=outcome.discarded;++discarded_packets_;}
      count-=outcome.discarded;
      if(!count)return;
      start=outcome.kept_from_ns;
    }
    else{
      if(test_file_.value==INVALID_HANDLE_VALUE){test_file_.value=CreateFileW(path_.c_str(),GENERIC_WRITE,FILE_SHARE_READ,nullptr,CREATE_NEW,FILE_ATTRIBUTE_NORMAL,nullptr);if(test_file_.value==INVALID_HANDLE_VALUE)throw std::runtime_error("テストWAVを新規作成できません");auto h=VoicePCM::wave_header(0);write_all(test_file_.value,h.data(),h.size());}
      write_all(test_file_.value,pcm,count*2);
    }
    // This full normalized-track map is auxiliary to the shared WAV's own
    // ordered sample timeline. Its capacity must not reject accepted PCM.
    if(clock_error_.empty()){
      try{clock_.append(frames,static_cast<std::uint32_t>(count),static_cast<std::uint64_t>(start)/100,boundary_,static_cast<std::uint64_t>(end)/100);}
      catch(const std::exception& error){if(!recording_)throw;clock_error_=error.what();}
    }
    boundary_=false;frames+=count;last_end_=end;
  }
 public:
  std::uint64_t frames=0;
  WavInput(fs::path path,unsigned lane,UINT32 channels,std::shared_ptr<LiveWav> recording={},std::size_t clock_capacity=PacketClock::recording_capacity):path_(std::move(path)),lane_(lane),channels_(channels),recording_(std::move(recording)),clock_(clock_capacity,16000){}
  std::shared_ptr<StoragePending> pending()const{return recording_?recording_->pending():nullptr;}
  unsigned lane_index()const{return lane_;}
  // Feeds the converter `frames` of silence for [received_end_, through) so it
  // continues across that time instead of being finished and restarted (which
  // is what produced a step in the audio after every pause). The silence itself
  // is never sent to the mixer: that time stays missing or quiet exactly as
  // before. Returns false when the converter has to be restarted instead.
  bool fill_to(std::int64_t through,bool hole=false){
    if(!converter_)return false;
    if(through<=received_end_)return true;
    const auto gap=through-received_end_;
    // 16 s is the limit; refuse before the multiplication below could overflow.
    if(gap>20000000000LL)return false;
    const auto rounded=(gap*48000+500000000)/1000000000;
    if(!rounded)return true;
    if(static_cast<std::uint64_t>(rounded)>max_silence_fill_frames)return false;
    converter_->push_silence(static_cast<std::size_t>(rounded),received_end_,through,
      [&](auto samples,auto n,auto start,auto end){converted(samples,n,start,end);});
    received_end_=through;
    // A verified-silent stretch and a hole in a delivered stream are counted apart.
    (hole?gap_fills_:fills_)+=1;(hole?gap_filled_frames_:filled_frames_)+=static_cast<std::uint64_t>(rounded);
    return true;
  }
  // The input is idle until `through` (nothing waiting, verified or observed by
  // the caller): carry the converter across it. A silence too long to bridge
  // finishes the converter, as an idle input always did.
  void fill_silence(std::int64_t through){if(!fill_to(through))drain_converter();}
  bool bridge_hole(std::int64_t start_ns,bool same_stream){return same_stream&&start_ns>=received_end_&&fill_to(start_ns,true);}
  std::uint64_t discarded_frames()const{return discarded_frames_;}
  std::uint64_t discarded_packets()const{return discarded_packets_;}
  std::uint64_t fills()const{return fills_;}
  std::uint64_t filled_frames()const{return filled_frames_;}
  std::uint64_t gap_fills()const{return gap_fills_;}
  std::uint64_t gap_filled_frames()const{return gap_filled_frames_;}
  std::uint64_t restarts()const{return restarts_;}
  void drain_converter(){if(converter_){converter_->finish([&](auto pcm,auto count,auto start,auto end){converted(pcm,count,start,end);});converter_.reset();}}
  // `same_stream`: this packet continues the native stream of the previous one,
  // so a hole before it (`boundary`) is bridged with silence and the converter
  // keeps its state. A new stream, or PCM that begins behind where silence was
  // already fed (it arrived after its time was passed), restarts the converter;
  // the mixer then trims what lies behind its frontier and keeps the rest at its
  // own time.
  void append(const float* pcm,UINT32 count,std::uint64_t time,std::uint64_t end,bool boundary,std::uint64_t source_end,bool same_stream=false){
    if(recording_&&!source_end){
      if(const auto credit=recording_->pending()->try_acquire(lane_,count))source_end=*credit;
      else{
        if(!storage_gap_)drain_converter();
        storage_gap_=true;
        recording_->pending()->refused(lane_,end);
        mon_capture_pressure(1,lane_,static_cast<std::int64_t>(time*100),static_cast<std::int64_t>(end*100),count);
        return;
      }
    }
    boundary|=std::exchange(storage_gap_,false);
    const auto start_ns=static_cast<std::int64_t>(time*100);
    if(boundary||(converter_&&start_ns<received_end_)){
      if(bridge_hole(start_ns,same_stream)){boundary_=true;}
      else{drain_converter();boundary_=true;++epoch_;++restarts_;}
    }
    if(!converter_){converter_=std::make_unique<VoicePCM>(48000,channels_);source_base_=source_end>=count?source_end-count:0;converted_=0;}
    submitted_=source_end;
    received_end_=static_cast<std::int64_t>(end*100);
    // Keep the PacketClock's measured 100 ns boundaries. Reconstructing an
    // exact frame-duration nanosecond end can extend a fractional 48 kHz
    // packet past the next mapped start when a boundary drains the converter.
    converter_->push(pcm,std::size_t(count)*channels_,static_cast<std::int64_t>(time*100),static_cast<std::int64_t>(end*100),
      [&](auto samples,auto n,auto start,auto end){converted(samples,n,start,end);});
  }
  void finish(){drain_converter();if(test_file_.value!=INVALID_HANDLE_VALUE){auto h=VoicePCM::wave_header(frames);LARGE_INTEGER zero{};if(!SetFilePointerEx(test_file_.value,zero,nullptr,FILE_BEGIN))throw std::runtime_error("テストWAVの確定位置が不正です");write_all(test_file_.value,h.data(),h.size());if(!capture_flush(test_file_.value,"test_wav_sync"))throw std::runtime_error("テストWAVを同期できません");CloseHandle(test_file_.value);test_file_.value=INVALID_HANDLE_VALUE;}}
  std::int64_t normalized_through()const{return last_end_;}
  // Where the newest packet handed to this input ends on the capture clock, even
  // while the converter still holds it back (its first output comes after a halo).
  std::int64_t received_through()const{return received_end_;}
  std::uint64_t minimum_start_100ns()const{
    const auto through=std::max(last_end_,recording_?recording_->mixed_through():std::int64_t(0));
    return static_cast<std::uint64_t>(through/100+(through%100!=0));
  }
  const std::string& clock_error()const{return clock_error_;}
  Json timeline(std::uint64_t origin)const{Json result=Json::array();if(!clock_error_.empty())return result;for(const auto& p:clock_.parts)result.push_back(Json{{"sourceFrameStart",p.first},{"sourceFrameEnd",p.first+p.frames},{"timelineStartUs",(p.start-origin)/10},{"timelineEndUs",(p.last_end-origin)/10},{"mappingJson","{\"schema_version\":1,\"method\":\"linear\"}"}});return result;}
};
