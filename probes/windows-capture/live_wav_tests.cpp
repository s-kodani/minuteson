// Exercise the actual native append-only writer and the Rust mixer without
// requesting microphone/loopback permissions or opening any audio hardware.
#define wmain unused_capture_entry
#include "main.cpp"
#undef wmain
#include <deque>
#include <fstream>

static void require(bool ok,const char* message){if(!ok)throw std::runtime_error(message);}
struct Directory {
  fs::path path;
  bool temporary;
  explicit Directory(const fs::path& parent={},const wchar_t* name=nullptr)
    :path(parent.empty()?fs::temp_directory_path()/(L"mon-live-wav-"+std::to_wstring(GetCurrentProcessId())+L"-"+std::to_wstring(product::qpc())):parent/name),
     temporary(parent.empty()){
    if(!fs::create_directory(path))throw std::runtime_error("test directory exists");
  }
  ~Directory(){if(temporary){std::error_code error;fs::remove_all(path,error);}}
};
static std::vector<BYTE> bytes(const fs::path& path){std::ifstream file(path,std::ios::binary);if(!file)throw std::runtime_error("saved fixture missing");return {std::istreambuf_iterator<char>(file),{}};}
static product::Json json(const fs::path& path){const auto value=bytes(path);return product::Json::parse(value.begin(),value.end());}
static constexpr auto recording_owner="735027d4-a03e-43d3-830a-21e767dfaf88";

static void elapsed_budget_commits_the_gap_at_a_checkpoint_boundary(){
  Directory directory;
  auto pending=std::make_shared<product::StoragePending>();
  const auto started=product::qpc();
  product::LiveWav recording(directory.path,recording_owner,pending,{},started);
  constexpr std::int64_t origin=1000000000LL;
  constexpr std::int64_t mic_end=origin+4000000000LL, through=origin+368935000000000LL;
  std::vector<std::int16_t> pcm(160,10000);
  for(unsigned packet=0;packet<400;++packet){
    const auto start=origin+packet*10000000LL;
    // 時刻の差だけを合成し、実際の入力デバイスは使わない。
    recording.push(0,1,pcm.data(),pcm.size(),start,start+10000000LL,pending->acquire(0,480));
  }
  recording.advance(1,mic_end);
  recording.drain(mic_end);
  recording.advance(0,through);
  recording.advance(1,through);
  recording.drain(through);
  recording.finish();
  const auto tip=recording.status();
  const auto budget=(product::qpc()-started)*100+5000000000ULL;
  const auto frames=tip["frames"].get<std::uint64_t>();
  require(tip["producerClosed"]==true&&tip["hasOmissions"]==true&&frames*62500<=budget,
    "live WAV persisted more PCM than the elapsed budget");
  const auto omission=json(directory.path/L"wav-00000002.json");
  require(omission["frames"]==0&&omission["omittedCapture"]["frame"]==64000
    &&omission["omittedCapture"]["startNanoseconds"]==mic_end
    &&omission["omittedCapture"]["endNanoseconds"].get<std::int64_t>()>through-5000000000LL,
    "checkpoint boundary lost the omitted capture interval");
  require(bytes(directory.path/L"recording.wav").size()==80+frames*2,
    "omission changed the WAV file offset");
}

static void feed(product::LiveWav& recording,const std::shared_ptr<product::StoragePending>& pending,unsigned seconds){
  std::vector<std::int16_t> pcm(160,10000);
  for(unsigned packet=0;packet<seconds*100;++packet){
    const auto start=1000000000LL+packet*10000000LL,end=start+10000000LL;
    for(unsigned lane=0;lane<2;++lane){const auto source_end=pending->acquire(lane,480);recording.push(lane,1,pcm.data(),pcm.size(),start,end,source_end);}
    recording.advance(0,end);recording.advance(1,end);recording.drain(end);
  }
}

// 確定記録を救出側と同じ Rust 検証器で組み直し、ファイルの PCM も個別に照合する。
static product::Json verify_pressure_prefix(const Directory& directory,std::uint64_t frames){
  const auto tip=json(directory.path/L"single-wav.json");
  const auto wav=bytes(directory.path/L"recording.wav");
  const auto header=VoicePCM::wave_header(frames);
  require(tip["producerClosed"]==true&&tip["frames"]==frames&&wav.size()==80+frames*2
    &&std::equal(header.begin(),header.end(),wav.begin()),"pressure changed final WAV geometry");
  auto prefix=mon_wav_prefix_empty();
  product::Json last;
  for(unsigned i=1;i<=tip["checkpoints"].get<unsigned>();++i){
    std::ostringstream name;name<<"wav-"<<std::setw(8)<<std::setfill('0')<<i<<".json";
    const auto receipt=bytes(directory.path/product::wide(name.str()));
    last=product::Json::parse(receipt);
    const auto first=last["frameStart"].get<std::uint64_t>(),count=last["frames"].get<std::uint64_t>();
    require(first<=frames&&count<=frames-first&&last["pcmSHA256"]==product::sha256_bytes(wav.data()+80+first*2,count*2),
      "pressure checkpoint did not hash its WAV interval");
    MonWavPrefix next{};std::uint8_t checked[2048];
    require(mon_wav_prepare_commit(&prefix,receipt.data(),receipt.size(),&next,checked,sizeof(checked))>0,
      "pressure broke checkpoint recovery validation");
    prefix=next;
    if(i==tip["checkpoints"])require(tip["lastEntrySHA256"]==product::sha256_bytes(receipt.data(),receipt.size()),
      "pressure tip did not link the last receipt");
  }
  require(prefix.frames==frames,"replayed prefix disagreed with final WAV");
  return last;
}

static void mixer_capacity_preserves_the_healthy_input(const fs::path& fixtures){
  Directory directory(fixtures,L"mixer");auto pending=std::make_shared<product::StoragePending>();
  product::LiveWav recording(directory.path,recording_owner,pending);
  feed(recording,pending,4);recording.wait();
  constexpr std::int64_t base=5000000000LL,step=10000000LL;
  std::vector<std::int16_t> pcm(160,2000);
  auto push=[&](unsigned lane,std::int64_t start){
    return recording.push(lane,1,pcm.data(),pcm.size(),start,start+step,pending->acquire(lane,480));
  };
  for(unsigned packet=0;packet<4200;++packet)require(push(1,base+packet*step).code==MonWavAccepted,
    "mixer pressure discarded the healthy input");
  require(push(0,base).code==MonWavMixedFrontier,"mixer pressure failed to keep the already emitted prefix");
  const auto resume=base+4200*step;
  require(push(0,resume).code==MonWavAccepted&&push(1,resume).code==MonWavAccepted,
    "both microphone and PC audio failed to resume");
  recording.finish();
  const auto last=verify_pressure_prefix(directory,(400+4200+1)*160);
  require(last["coverageFrames"][0]==160&&last["coverageFrames"][1]==last["frames"]
    &&last["missingRanges"].empty(),"single-input pressure was saved as loss of the healthy input");
}

static void storage_time_pressure_keeps_the_generation_open(const fs::path& fixtures){
  Directory directory(fixtures,L"storage-time");auto pending=std::make_shared<product::StoragePending>();
  std::atomic<bool> released=false;
  product::LiveWav recording(directory.path,recording_owner,pending,[&](const char* stage,std::uint64_t frames){
    if(std::string_view(stage)!="pcm_sync"||frames<=64000)return;
    const auto deadline=GetTickCount64()+10000;
    while(!released&&GetTickCount64()<deadline)Sleep(1);
    if(!released)throw std::runtime_error("storage pressure gate timed out");
  });
  feed(recording,pending,4);recording.wait();
  std::array<product::PacketQueue,2> queues;
  for(unsigned lane=0;lane<2;++lane)queues[lane].attach_storage(pending,lane);
  constexpr std::int64_t base=5000000000LL,step=10000000LL;
  std::vector<std::int16_t> pcm(160,3000);
  auto enqueue=[&](unsigned lane,std::int64_t start){
    product::CapturePacket packet;packet.frames=480;packet.flags=2;packet.time=start/100;packet.arrival=packet.time+100000;
    queues[lane].push(std::move(packet));return queues[lane].pop();
  };
  auto push=[&](unsigned lane,const product::CapturePacket& packet){
    const auto start=static_cast<std::int64_t>(packet.time*100);
    recording.push(lane,1,pcm.data(),pcm.size(),start,start+step,packet.storage_end);
  };
  for(unsigned packet=0;packet<12000;++packet){
    const auto start=base+packet*step;
    for(unsigned lane=0;lane<2;++lane){
      const auto admitted=enqueue(lane,start);require(admitted.has_value(),"storage credit was lost before the limit");push(lane,*admitted);
    }
    recording.drain(start+step);
  }
  const auto gap=base+12000*step;
  require(!enqueue(0,gap)&&!enqueue(1,gap),"120 seconds of unconfirmed audio failed to limit admission");
  require(recording.status()["frames"]==64000,"unconfirmed storage appeared in the durable tip");
  // Unconfirmed storage is not a published checkpoint, so it is not announced.
  require(recording.published_checkpoints()==recording.status()["checkpoints"].get<std::uint32_t>(),"a checkpoint was announced before it was published");
  released=true;recording.wait();
  for(unsigned lane=0;lane<2;++lane){
    const auto resumed=enqueue(lane,gap+step);
    require(resumed&&resumed->follows_storage_gap,"credit did not resume with a clock boundary");push(lane,*resumed);
  }
  recording.finish();
  const auto last=verify_pressure_prefix(directory,124*16000+320);
  require(last["missingRanges"]==product::Json::array({product::Json::array({124*16000,124*16000+160})})
    &&last["coverageFrames"]==product::Json::array({160,160}),"storage pressure compressed the capture timeline");
}

static void storage_reservation_pressure_pauses_output(const fs::path& fixtures,bool job_limit){
  Directory directory(fixtures,job_limit?L"storage-jobs":L"storage-bytes");auto pending=std::make_shared<product::StoragePending>();
  product::LiveWav recording(directory.path,recording_owner,pending);
  feed(recording,pending,4);recording.wait();
  const auto jobs=static_cast<unsigned>(mon_capture_limit(MonLimitMaxStoragePendingJobs))-1;
  const auto active=static_cast<unsigned>(mon_capture_limit(MonLimitMaxStoragePendingBytes)/product::StoragePending::active_bytes);
  if(job_limit){
    pending->active();
    for(unsigned i=0;i<jobs;++i)pending->replace_active(1,true);
  }else for(unsigned i=0;i<active;++i)pending->active();
  constexpr std::int64_t base=5000000000LL,step=10000000LL;
  std::vector<std::int16_t> pcm(160,4000);
  for(unsigned packet=0;packet<400;++packet){
    const auto start=base+packet*step;
    for(unsigned lane=0;lane<2;++lane)recording.push(lane,1,pcm.data(),pcm.size(),start,start+step,pending->acquire(lane,480));
    recording.drain(start+step);
  }
  require(recording.mixed_through()==base&&recording.status()["frames"]==64000,"reservations were bypassed or lost the prefix");
  if(job_limit){
    for(unsigned i=0;i<jobs;++i)pending->committed(0,48000*4,1);
    pending->abandon_active();
  }else for(unsigned i=0;i<active;++i)pending->abandon_active();
  recording.drain(base+400*step);recording.finish();
  const auto last=verify_pressure_prefix(directory,128000);
  require(last["coverageFrames"]==product::Json::array({64000,64000})&&last["missingRanges"].empty(),
    "reservation pressure changed retained PCM");
}

static void acquisition_pressure_preserves_accepted_order_and_leaves_the_gap(const fs::path& fixtures){
  Directory directory(fixtures,L"acquisition");auto pending=std::make_shared<product::StoragePending>();
  product::LiveWav recording(directory.path,recording_owner,pending);
  feed(recording,pending,4);recording.wait();
  constexpr std::int64_t base=5000000000LL,step=62500;
  const auto limit=mon_capture_limit(MonLimitMaxPendingPackets);
  product::PacketQueue first;
  auto push=[](product::PacketQueue& queue,unsigned index){
    product::CapturePacket packet;packet.frames=3;packet.flags=2;packet.position=index*3;
    queue.push(std::move(packet));
  };
  for(unsigned i=0;i<limit;++i)push(first,i);
  bool overload=false;
  try{push(first,static_cast<unsigned>(limit));}
  catch(const product::InputOverload& error){
    overload=std::string_view(error.what()).find("取得待ち")!=std::string_view::npos;
    first.fail(std::current_exception());
  }
  require(overload,"acquisition overload was not reported as an input-specific failure");
  const std::int16_t pcm=6000;
  auto receive=[&](const product::CapturePacket& packet){
    const auto start=base+static_cast<std::int64_t>(packet.position/3)*step;
    recording.push(0,1,&pcm,1,start,start+step,pending->acquire(0,3));
    recording.advance(1,start+step);recording.drain(start+step);
  };
  for(unsigned i=0;i<limit;++i){
    auto packet=first.pop();require(packet&&packet->sequence==i+1,"acquisition overload discarded the accepted FIFO");receive(*packet);
  }
  try{first.pop();require(false,"acquisition discontinuity was lost");}catch(const product::InputOverload&){}
  product::PacketQueue replacement;push(replacement,static_cast<unsigned>(limit+1));receive(*replacement.pop());
  recording.finish();
  const auto last=verify_pressure_prefix(directory,64000+limit+2);
  require(last["missingRanges"]==product::Json::array({product::Json::array({64000+limit,64001+limit})})
    &&last["coverageFrames"]==product::Json::array({limit+1,0}),"reacquisition compressed its missing input");
}

static void pressure_tests(const fs::path& fixtures={}){
  mixer_capacity_preserves_the_healthy_input(fixtures);
  storage_time_pressure_keeps_the_generation_open(fixtures);
  storage_reservation_pressure_pauses_output(fixtures,false);
  storage_reservation_pressure_pauses_output(fixtures,true);
  acquisition_pressure_preserves_accepted_order_and_leaves_the_gap(fixtures);
}

static void late_pcm_preserves_committed_audio_and_continues(){
  Directory directory;
  auto pending=std::make_shared<product::StoragePending>();
  product::LiveWav recording(directory.path,recording_owner,pending);
  feed(recording,pending,4);
  recording.wait();
  const auto first_receipt=bytes(directory.path/L"wav-00000001.json");
  const auto edge=recording.mixed_through();
  constexpr std::int64_t frame=62500;
  auto push=[&](unsigned lane,std::int64_t start,std::size_t count,std::int16_t value){
    std::vector<std::int16_t> pcm(count,value);
    return recording.push(lane,1,pcm.data(),count,start,start+static_cast<std::int64_t>(count)*frame,
      pending->acquire(lane,count*3));
  };
  const auto full=push(1,edge-16*frame,16,30000);
  require(full.code==MonWavMixedFrontier&&full.discarded==16,"1 ms late PCM poisoned recording");
  const auto partial=push(1,edge-16*frame,24,5000);
  require(partial.discarded==16&&partial.kept_from_ns==edge,"mixed frontier removed uncommitted PCM");
  const auto overlap=push(1,edge+4*frame,12,7000);
  require(overlap.code==MonWavLaneOverlap&&overlap.discarded==4,"lane overlap changed accepted PCM");
  const auto future=push(1,static_cast<std::int64_t>(product::qpc()*100)+120000000000LL,16,30000);
  require(future.code==MonWavFutureTime&&future.discarded==16,"future timestamp moved the mix clock");
  require(push(0,edge,16,1000).code==MonWavAccepted,"peer lane stopped after recoverable PCM");
  recording.drain(edge+16*frame);
  for(unsigned packet=0;packet<4200;++packet){
    const auto start=edge+static_cast<std::int64_t>(20+packet)*frame;
    require(push(0,start,1,1000).code==MonWavAccepted,"single-input backlog grew despite a sequenced observation");
    if(packet==0)recording.advance(1,start+frame);
    else{
      const std::int16_t invalid=30000;
      const auto lost=recording.push(1,1,&invalid,1,start,start,pending->acquire(1,3));
      require(lost.code==MonWavInvalidTime&&lost.through_ns==start+frame,"invalid clock blocked the healthy input");
    }
    recording.drain(start+frame);
  }
  recording.finish();
  const auto pcm=bytes(directory.path/L"recording.wav");
  require(recording.status()["producerClosed"]==true&&pcm.size()==80+(64000+4220)*2,"recovery did not finalize bounded WAV");
  for(std::size_t i=0;i<64000+4220;++i){
    std::int16_t actual;
    std::memcpy(&actual,pcm.data()+80+i*2,2);
    const auto expected=i<64000?10000:i<64008?3000:i<64016?4000:i<64020?0:1000;
    require(actual==expected,"recovery changed PCM outside the discarded input");
  }
  const auto second_receipt=bytes(directory.path/L"wav-00000002.json");
  const auto entry=product::Json::parse(second_receipt);
  require(bytes(directory.path/L"wav-00000001.json")==first_receipt,"late PCM modified a committed receipt");
  require(entry["previousEntrySHA256"]==product::sha256_bytes(first_receipt.data(),first_receipt.size())&&
    entry["pcmSHA256"]==product::sha256_bytes(pcm.data()+80+64000*2,4220*2)&&
    recording.status()["lastEntrySHA256"]==product::sha256_bytes(second_receipt.data(),second_receipt.size()),
    "recovered PCM did not match its checkpoint chain");
  require(entry["missingRanges"]==product::Json::array({product::Json::array({64016,64020})})&&
    entry["coverageFrames"]==product::Json::array({4216,16}),"missing input advertised incorrect coverage");
  const auto left=pending->snapshot();
  require(!left.frames[0]&&!left.frames[1]&&!left.bytes&&!left.jobs,"discarded PCM leaked storage credits");
}

static void endpoint_pressure_preserves_live_wav_checkpoint(){
  Directory directory;auto pending=std::make_shared<product::StoragePending>();
  auto recording=std::make_shared<product::LiveWav>(directory.path,recording_owner,pending);
  feed(*recording,pending,4);recording->wait();
  const auto first_receipt=bytes(directory.path/L"wav-00000001.json");
  const auto prefix=bytes(directory.path/L"recording.wav");
  product::Lane system(directory.path/L"system.wav",2);
  system.wav=std::make_unique<product::WavInput>(system.path,1,2,recording);
  product::EndpointMixer mixer(true);product::EndpointCursor active,delayed;
  delayed.endpoint_uid="synthetic-delayed-output";
  constexpr std::uint64_t first=5*48000,held=product::EndpointMixer::max_blocks+1;
  const auto arrival=product::EndpointMixer::ticks_at(first+held*480);
  std::vector<float> a(960,0.25f),b(960,0.5f);
  auto emit=[&](product::CapturePacket packet){
    system.append(packet.samples.data(),packet.frames,packet.time,packet.position,packet.flags,packet.arrival);
  };
  for(std::uint64_t i=0;i<held;++i)mixer.add(active,first+i*480,480,a.data(),0,arrival,emit);
  const auto late=mixer.add(delayed,first+240,480,b.data(),0,arrival,emit);
  require(late.discarded==240&&late.accepted==240&&!late.adjusted,"endpoint pressure lost the unsealed suffix");
  mixer.flush(first+held*480,arrival,emit);
  system.previous_alignment=mixer.diagnostics();
  const auto alignment=system.alignment_diagnostics();
  require(alignment["pressureFlushes"]==1&&alignment["discardedFrames"]==240&&alignment["ranges"].size()==1,
    "single WAV lost endpoint pressure counters");
  const auto& loss=alignment["ranges"][0];
  require(loss["reason"]=="alignment_pressure_overlap"&&loss["endpointUid"]==delayed.endpoint_uid
    &&loss["startQpc100ns"]==product::EndpointMixer::ticks_at(first+240)&&loss["frames"]==240,
    "single WAV lost the delayed endpoint or exact loss range");
  system.close();recording->advance(0,system.wav->normalized_through());recording->finish();
  const auto saved=bytes(directory.path/L"recording.wav");
  const auto tip=recording->status();
  require(tip["producerClosed"]==true&&tip["frames"]==64000+held*160
    &&saved.size()==80+(64000+held*160)*2&&prefix.size()==80+64000*2,"endpoint pressure changed WAV coverage or closure");
  require(std::equal(prefix.begin()+80,prefix.end(),saved.begin()+80)
    &&bytes(directory.path/L"wav-00000001.json")==first_receipt,"endpoint pressure rewrote the durable prefix");
  // 変換フィルターの過渡区間から離れたサンプルで、遅着の後半だけが混ざったことを確認する。
  for(const auto index:{80u,200u,280u}){
    std::int16_t sample;
    std::memcpy(&sample,saved.data()+80+(64000+index)*2,2);
    require(sample==(index==200?24575:8192),"endpoint pressure changed saved PCM outside the overlap");
  }
}

static void slow_storage_keeps_dsp_independent(){
  Directory directory;auto pending=std::make_shared<product::StoragePending>();
  std::mutex mutex;std::condition_variable changed;bool entered=false,released=false;
  product::LiveWav recording(directory.path,recording_owner,pending,[&](const char* stage,std::uint64_t){
    if(std::string_view(stage)!="pcm_write")return;
    std::unique_lock lock(mutex);if(released)return;entered=true;changed.notify_all();
    if(!changed.wait_for(lock,std::chrono::seconds(30),[&]{return released;}))throw std::runtime_error("test storage gate timed out");
  });
  feed(recording,pending,100);
  {std::unique_lock lock(mutex);require(changed.wait_for(lock,std::chrono::seconds(5),[&]{return entered;}),"WAV IO worker missed gate");}
  const auto snapshot=pending->snapshot();
  require(snapshot.frames[0]==48000*100&&snapshot.frames[1]==48000*100,"dequeued WAV job released unsynced source audio");
  require(snapshot.bytes<=mon_capture_limit(MonLimitMaxStoragePendingBytes)&&snapshot.jobs==25,"slow storage escaped bounded compact queues");
  require(recording.status()["frames"]==0,"unwritten PCM was advertised durable");
  {std::lock_guard lock(mutex);released=true;changed.notify_all();}
  recording.finish();
  const auto done=pending->snapshot();require(!done.frames[0]&&!done.frames[1]&&!done.bytes&&!done.jobs,"durable WAV did not release storage credits");
}

// The session's two lanes and native ingress with a blocked disk: acquisition
// keeps draining, stop is not held back, and nothing is advertised or released
// until the disk has saved it.
static void gated_disk_keeps_lanes_draining(unsigned seconds){
  struct Reader final:product::CaptureReader{void stop()override{}};
  Directory directory;auto pending=std::make_shared<product::StoragePending>();
  std::mutex mutex;std::condition_variable changed;bool entered=false,released=false;
  auto recording=std::make_shared<product::LiveWav>(directory.path,recording_owner,pending,[&](const char* stage,std::uint64_t){
    if(std::string_view(stage)!="pcm_write")return;
    std::unique_lock lock(mutex);if(released)return;entered=true;changed.notify_all();
    if(!changed.wait_for(lock,std::chrono::seconds(30),[&]{return released;}))throw std::runtime_error("test disk gate timed out");
  });
  product::Lane microphone(directory.path/L"microphone.wav",1),system(directory.path/L"system.wav",2);
  microphone.wav=std::make_unique<product::WavInput>(microphone.path,0,1,recording);
  system.wav=std::make_unique<product::WavInput>(system.path,1,2,recording);
  auto adopt=[](product::Lane& lane){product::PreparedInput input;input.reader=std::make_unique<Reader>();input.matching_position_rate=true;lane.adopt(std::move(input));};
  adopt(microphone);adopt(system);
  std::vector<std::int16_t> expected;VoicePCM reference(48000,1);
  std::uint64_t source=0;constexpr std::uint64_t origin=100000000ULL;
  for(unsigned packet=0;packet<seconds*100;++packet){
    const UINT32 count=packet%2?481:479;
    std::vector<float> mono(count),stereo(count*2);
    for(unsigned i=0;i<count;++i){mono[i]=float(std::sin(double(source+i)*0.017)*0.5);stereo[i*2]=stereo[i*2+1]=mono[i];}
    const auto start=origin+source*10000000/48000,end=origin+(source+count)*10000000/48000;
    reference.push(mono.data(),mono.size(),start*100,end*100,[&](const auto* pcm,auto n,auto,auto){expected.insert(expected.end(),pcm,pcm+n);});
    for(auto* lane:{&microphone,&system}){
      product::CapturePacket input;input.frames=count;input.time=start;input.arrival=end;input.position=source;
      input.samples=lane==&microphone?mono:stereo;lane->reader->queue.push(std::move(input));lane->pump();
    }
    const auto through=std::min(microphone.wav->normalized_through(),system.wav->normalized_through());
    recording->advance(0,through);recording->advance(1,through);recording->drain(through);
    source+=count;
  }
  reference.finish([&](const auto* pcm,auto n,auto,auto){expected.insert(expected.end(),pcm,pcm+n);});
  const auto snapshot=pending->snapshot();
  require(snapshot.frames[0]==source&&snapshot.frames[1]==source,"blocked disk released unsaved source audio");
  require(snapshot.bytes<mon_capture_limit(MonLimitMaxStoragePendingBytes)&&snapshot.jobs<=seconds/4+1,"compact jobs or active buffers escaped their memory budget");
  require(microphone.reader->queue.peak()<=481&&system.reader->queue.peak()<=481,"slow disk stopped draining native ingress");
  require(microphone.level()["state"]=="measured"&&system.level()["state"]=="measured","slow disk blocked input observations");
  require(recording->status()["frames"]==0,"unsaved audio advertised as durable");
  const auto before=GetTickCount64();microphone.close();system.close();
  const auto closed=static_cast<std::int64_t>((origin+source*10000000/48000)*100);
  recording->advance(0,closed);recording->advance(1,closed);recording->drain(closed);
  require(GetTickCount64()-before<1000,"disk gate blocked native stop or converter tail drain");
  // Finishing queues the tail and waits for the disk.
  std::exception_ptr failure;
  std::thread finisher([&]{try{recording->finish();}catch(...){failure=std::current_exception();}});
  bool reached=false;
  {std::unique_lock lock(mutex);reached=changed.wait_for(lock,std::chrono::seconds(5),[&]{return entered;});}
  const auto open=recording->status()["producerClosed"]==false;
  {std::lock_guard lock(mutex);released=true;changed.notify_all();}
  finisher.join();if(failure)std::rethrow_exception(failure);
  require(reached,"disk worker never entered gate");
  require(open,"producer closed before queued PCM persisted");
  const auto done=pending->snapshot();require(!done.frames[0]&&!done.frames[1]&&!done.bytes&&!done.jobs,"durable commit failed to release all reservations");
  const auto last=verify_pressure_prefix(directory,expected.size());
  require(last["coverageFrames"].size()==2,"final checkpoint lost per-input coverage");
  std::array<std::uint64_t,2> covered{};
  for(unsigned i=1;i<=recording->published_checkpoints();++i){
    std::ostringstream name;name<<"wav-"<<std::setw(8)<<std::setfill('0')<<i<<".json";
    const auto receipt=json(directory.path/product::wide(name.str()));
    for(unsigned lane=0;lane<2;++lane)covered[lane]+=receipt["coverageFrames"][lane].get<std::uint64_t>();
  }
  require(covered[0]==expected.size()&&covered[1]==expected.size(),"converter output frame count changed");
  // The mixer's alignment filter differs from the converter alone only at the
  // two ends of the recording; every other frame must be the accepted audio.
  constexpr std::size_t edge=32*2;
  const auto saved=bytes(directory.path/L"recording.wav");
  require(saved.size()==80+expected.size()*2
    &&std::equal(saved.begin()+80+edge,saved.end()-edge,reinterpret_cast<const BYTE*>(expected.data())+edge),"queued storage changed accepted PCM");
  require(!fs::exists(microphone.path)&&!fs::exists(system.path),"product recording still writes duplicate per-input audio");
}

static void failed_checkpoint_preserves_prior_prefix(const char* fault){
  Directory directory;auto pending=std::make_shared<product::StoragePending>();bool failed=false;
  {
    product::LiveWav recording(directory.path,recording_owner,pending,[&](const char* stage,std::uint64_t frames){
      if(frames>=128000&&std::string_view(stage)==fault)throw std::runtime_error("injected WAV checkpoint failure");
    });
    try{feed(recording,pending,8);recording.finish();}catch(const std::exception&){failed=true;}
    try{recording.wait();}catch(const std::exception&){failed=true;}
    try{recording.preserve_prefix();}catch(const std::exception&){failed=true;}
  }
  const auto tip=json(directory.path/L"single-wav.json");
  const auto expected=std::string_view(fault)=="close"?128000:64000;
  require(failed&&tip["frames"]==expected&&tip["producerClosed"]==false,"failed WAV write advanced or closed unverified audio");
  require(fs::exists(directory.path/L"single-wav-owner.json")&&fs::exists(directory.path/L"recording.wav")
    &&fs::exists(directory.path/L"wav-00000001.json"),"WAV failure deleted recovery evidence");
}

static void fractional_lane_boundaries_keep_every_sample(){
  Directory directory;auto pending=std::make_shared<product::StoragePending>();
  auto recording=std::make_shared<product::LiveWav>(directory.path,recording_owner,pending);
  product::Lane lane(directory.path/L"microphone.wav",1,false);
  lane.wav=std::make_unique<product::WavInput>(lane.path,0,1,recording);
  std::vector<float> packet(479,0.125f);constexpr std::uint64_t origin=10000000;
  for(std::uint64_t index=0;index<500;++index){
    lane.append(packet.data(),479,origin+index*75000,index*160,0,origin+(index+1)*100000);
    const auto through=lane.wav->normalized_through();
    recording->advance(0,through);recording->advance(1,through);recording->drain(through);
  }
  lane.close();const auto end=std::int64_t((origin+500ULL*479*10000000/48000)*100);
  recording->advance(0,end);recording->advance(1,end);recording->drain(end);recording->finish();
  require(lane.wav->frames==79834&&recording->status()["frames"]==79834,"fractional lane lost normalized PCM");
  require(recording->origin()==std::int64_t(origin*100),"fractional lane moved capture origin");
  const auto saved=bytes(directory.path/L"recording.wav");
  require(saved.size()==80+79834*2,"fractional WAV checkpoint/tail geometry changed");
  for(std::size_t i=80;i<saved.size();i+=2){std::int16_t sample;std::memcpy(&sample,saved.data()+i,2);require(sample==4096,"fractional lane reordered or changed PCM");}
  const auto proof=json(directory.path/L"wav-00000002.json");
  require(proof["frameStart"]==64000&&proof["frames"]==15834&&proof["coverageFrames"][0]==15834,"fractional durable coverage lost tail");
  Directory clipped_directory;product::Lane clipped(clipped_directory.path/L"microphone.wav",1,true);
  clipped.wav=std::make_unique<product::WavInput>(clipped.path,0,1);
  clipped.window_start=origin+100;clipped.window_end=origin+49999999;
  for(std::uint64_t index=0;index<502;++index)
    clipped.append(packet.data(),479,origin+index*75000,index*160,0,origin+(index+1)*100000);
  clipped.close();
  require(clipped.first==origin+99791/479,"fractional test window moved the first accepted sample");
  require(clipped.clock.parts.front().start>=clipped.window_start&&clipped.clock.parts.back().last_end<=clipped.window_end,"fractional test window escaped measured packet bounds");
}

static void unproven_stop_commits_the_accepted_tail(){
  Directory directory;auto pending=std::make_shared<product::StoragePending>();
  product::LiveWav recording(directory.path,recording_owner,pending);
  feed(recording,pending,1);recording.preserve_prefix();recording.preserve_prefix();
  const auto tip=json(directory.path/L"single-wav.json");
  require(tip["frames"]==16000&&tip["checkpoints"]==1&&tip["producerClosed"]==false,"partial stop lost the short accepted tail or invented closure");
  // The count announced to the app is the one already in single-wav.json.
  require(recording.published_checkpoints()==tip["checkpoints"].get<std::uint32_t>(),"announced checkpoints differ from the published tip");
  const auto data=bytes(directory.path/L"recording.wav");
  require(data.size()==80+32000,"partial stop changed accepted WAV geometry");
  require(fs::exists(directory.path/L"wav-00000001.json"),"partial stop did not publish a durable receipt");
}

static void auxiliary_clock_capacity_does_not_reject_shared_pcm(){
  Directory directory;auto pending=std::make_shared<product::StoragePending>();
  auto recording=std::make_shared<product::LiveWav>(directory.path,recording_owner,pending);
  product::WavInput input(directory.path/L"microphone.wav",0,1,recording,1);
  std::vector<float> pcm(4800,0.25f);
  input.append(pcm.data(),4800,10000000,11000000,false,0);
  input.append(pcm.data(),4800,12000000,13000000,true,0);
  input.finish();recording->finish();
  require(input.frames==3200&&!input.clock_error().empty(),"auxiliary map capacity discarded valid normalized PCM");
  require(recording->status()["frames"]==4800&&recording->status()["producerClosed"]==true,"auxiliary map failure prevented shared WAV completion");
}

class ManualWavReader final : public product::CaptureReader {
 public:
  std::optional<std::uint64_t> since=0;
  std::optional<std::uint64_t> capturing_since()override{return since;}
  void stop()override{}
};
struct ReconnectWav {
  static constexpr std::uint64_t origin=100000000,packet_ticks=100000;
  Directory directory;
  std::shared_ptr<product::StoragePending> pending=std::make_shared<product::StoragePending>();
  std::shared_ptr<product::LiveWav> recording=std::make_shared<product::LiveWav>(directory.path,recording_owner,pending);
  product::Lane mic{directory.path/L"microphone.wav",1},pc{directory.path/L"system.wav",2};
  std::array<std::uint64_t,2> position{},packets{};
  std::vector<unsigned char> expected;
  ReconnectWav(){
    mic.wav=std::make_unique<product::WavInput>(mic.path,0,1,recording);
    pc.wav=std::make_unique<product::WavInput>(pc.path,1,2,recording);
    bind(mic);bind(pc);
  }
  void bind(product::Lane& lane){
    product::PreparedInput prepared;prepared.matching_position_rate=true;prepared.reader=std::make_unique<ManualWavReader>();
    lane.adopt(std::move(prepared));position[lane.channels==1?0:1]=0;
  }
  void feed(product::Lane& lane,std::uint64_t raw,std::uint64_t arrival,std::uint64_t mapped,DWORD extra_flags=0,bool reset_position=false,bool keep=true){
    const unsigned index=lane.channels==1?0:1;
    if(reset_position)position[index]=0;
    product::CapturePacket packet;packet.frames=480;packet.time=raw;packet.arrival=arrival;packet.position=position[index];
    packet.flags=extra_flags|(index?AUDCLNT_BUFFERFLAGS_SILENT:0);
    if(!index)packet.samples.assign(480,0.25f);
    lane.reader->queue.push(std::move(packet));lane.pump();position[index]+=480;
    lane.reader->queue.observe(mapped+packet_ticks);
    require(lane.recent_json().back()["mappedStart100ns"]==mapped&&lane.recent_json().back()["mappedEnd100ns"]==mapped+packet_ticks,"reconnect changed an expected full-packet map");
    if(!keep)return;
    ++packets[index];
    const auto first=(mapped-origin)/625,last=first+160;
    require(mapped>=origin&&(mapped-origin)%625==0,"test PCM does not lie on normalized sample grid");
    if(expected.size()<last)expected.resize(static_cast<std::size_t>(last));
    for(auto frame=first;frame<last;++frame){require(!(expected[frame]&(1u<<index)),"source PCM overlapped itself");expected[frame]|=1u<<index;}
  }
  void flush(std::uint64_t now){
    recording->advance(0,mic.wav->normalized_through());recording->advance(1,pc.wav->normalized_through());recording->drain(static_cast<std::int64_t>(now*100));
  }
  void idle(product::Lane& lane,std::uint64_t through){
    if(auto frontier=lane.idle_frontier(through)){
      lane.wav->drain_converter();recording->advance(lane.channels==1?0:1,std::max(lane.wav->normalized_through(),static_cast<std::int64_t>(*frontier*100)));
    }
  }
  void retire(product::Lane& lane){
    lane.acquisition_failed("device_disconnected");
    const auto deadline=GetTickCount64()+5000;
    while(lane.retirement&&GetTickCount64()<deadline){lane.poll_retirement();Sleep(1);}
    require(!lane.retirement&&!lane.reader,"native retirement did not release its source");
  }
  void finish(){
    mic.close();pc.close();recording->finish();
    require(mic.wav->frames==packets[0]*160&&pc.wav->frames==packets[1]*160,"Bluetooth cycles lost accepted normalized source samples");
    require(recording->status()["frames"]==expected.size()&&recording->status()["producerClosed"]==true,"Bluetooth cycles changed the finalized WAV length or closure");
    const auto saved=bytes(directory.path/L"recording.wav");require(saved.size()==80+expected.size()*2,"Bluetooth WAV geometry lost PCM");
    std::array<std::uint64_t,2> wanted_coverage{},saved_coverage{};
    for(std::size_t frame=0;frame<expected.size();++frame){
      std::int16_t value;std::memcpy(&value,saved.data()+80+frame*2,2);
      const auto wanted=expected[frame]==1?8192:expected[frame]==3?4096:0;
      require(value==wanted,"Bluetooth cycles changed, dropped or reordered exact mixed PCM");
      for(unsigned lane=0;lane<2;++lane)wanted_coverage[lane]+=(expected[frame]&(1u<<lane))!=0;
    }
    const auto checkpoints=recording->status()["checkpoints"].get<unsigned>();
    for(unsigned checkpoint=1;checkpoint<=checkpoints;++checkpoint){
      std::ostringstream name;name<<"wav-"<<std::setw(8)<<std::setfill('0')<<checkpoint<<".json";
      const auto receipt=json(directory.path/product::wide(name.str()));
      for(unsigned lane=0;lane<2;++lane)saved_coverage[lane]+=receipt["coverageFrames"][lane].get<std::uint64_t>();
    }
    require(saved_coverage==wanted_coverage,"Bluetooth WAV dropped or fabricated silent source coverage");
    const auto left=pending->snapshot();require(!left.frames[0]&&!left.frames[1]&&!left.bytes&&!left.jobs,"Bluetooth WAV recovery leaked storage reservations");
  }
};

static void repeated_microphone_gaps_and_reconnects_preserve_live_wav(){
  ReconnectWav test;std::uint64_t pc_time=ReconnectWav::origin;
  auto pc_tick=[&]{test.feed(test.pc,pc_time,pc_time+100000,pc_time);pc_time+=100000;test.flush(pc_time);};
  for(unsigned cycle=0;cycle<12;++cycle){
    if(cycle)test.bind(test.mic);
    const auto first=pc_time;test.feed(test.mic,first,first+100000,first);pc_tick();
    // A successful but empty microphone for 880 ms must not authorize a timer
    // barrier. The same native stream then returns its delayed next packet.
    for(unsigned packet=0;packet<88;++packet)pc_tick();
    test.mic.reader->queue.observe(pc_time-2500000);
    require(!test.mic.idle_frontier(pc_time-2500000),"empty live microphone advanced over delayed PCM");
    test.idle(test.mic,pc_time-2500000);test.flush(pc_time);
    test.feed(test.mic,first+100000,pc_time,first+100000);test.flush(pc_time);
    test.retire(test.mic);
    // Only actual native closure permits the absent input to advance while
    // healthy PC audio continues. Reopen with a stale but increasing QPC.
    for(unsigned packet=0;packet<50;++packet){pc_tick();test.idle(test.mic,pc_time-2500000);test.flush(pc_time);}
    const auto floor=pc_time-2500000;
    require(test.recording->mixed_through()==static_cast<std::int64_t>(floor*100),"absent-input test failed to emit its expected frontier");
    test.bind(test.mic);
    test.feed(test.mic,first+200000,floor+100000,floor);
    require(test.mic.recent_json().back()["reason"]=="stream_restart_behind_wav_frontier"&&test.mic.recent_json().back()["rawQpc100ns"]==first+200000,"new microphone generation lost its original stale clock diagnostic");
    test.feed(test.mic,first+300000,floor+200000,floor+100000);test.flush(pc_time);
    require(test.pc.binding.state=="connected"&&test.mic.clock.estimated_packets>0,"microphone reacquisition interrupted healthy PC audio or hid estimated timing");
    test.retire(test.mic);
  }
  test.finish();
}

// Intent (changed with the capture clock that keeps holes): PC audio that comes
// back after a gap on the same stream, with a flagged discontinuity and an
// uncorrelated device counter, keeps the time its own QPC gives it. It used to be
// shifted back onto the WAV frontier, which put it 2.4 s earlier than it was
// played and made every later sample of the input early by the same amount.
// The WAV content stays exact: no overlap, no lost PCM, only the gap is silent.
static void repeated_same_stream_system_gaps_preserve_live_wav(){
  ReconnectWav test;std::uint64_t mic_time=ReconnectWav::origin;
  auto mic_tick=[&]{test.feed(test.mic,mic_time,mic_time+100000,mic_time);mic_time+=100000;test.flush(mic_time);};
  test.feed(test.pc,mic_time,mic_time+100000,mic_time);mic_tick();
  test.feed(test.pc,mic_time,mic_time+100000,mic_time,AUDCLNT_BUFFERFLAGS_TIMESTAMP_ERROR);mic_tick();
  auto previous_end=mic_time;
  for(unsigned cycle=0;cycle<12;++cycle){
    for(unsigned packet=0;packet<88;++packet)mic_tick();
    const auto floor=mic_time-2500000;
    test.pc.reader->queue.observe(floor);test.idle(test.pc,floor);test.flush(mic_time);
    require(test.recording->mixed_through()==static_cast<std::int64_t>(floor*100),"system-gap test failed to emit its expected frontier");
    const auto raw=mic_time-100000;
    test.feed(test.pc,raw,mic_time,raw,AUDCLNT_BUFFERFLAGS_DATA_DISCONTINUITY,true);
    const auto diagnostic=test.pc.recent_json().back();
    require(diagnostic["streamEpoch"]==1&&diagnostic["reason"]=="capture_hole_retained"&&diagnostic["source"]=="wasapi_qpc","system recovery hid its same-generation clock fault or erased its hole");
    require(diagnostic["correctionReason"]=="none"&&diagnostic["beforeFrontierStart100ns"]==raw&&diagnostic["frontierAdjustment100ns"]==0&&raw>floor&&previous_end<=floor,"system recovery shifted the resumed PCM instead of keeping its own time");
    require(test.mic.binding.state=="connected"&&test.pc.clock.frontier_rebases==0&&test.pc.clock.hole_count==cycle+1,"system delivery gap restarted the healthy microphone or lost a hole");
    previous_end=raw+100000;test.flush(mic_time);
  }
  test.finish();
}

static void valid_late_qpc_keeps_its_original_timing(){
  ReconnectWav test;std::uint64_t mic_time=ReconnectWav::origin;
  auto mic_tick=[&]{test.feed(test.mic,mic_time,mic_time+100000,mic_time);mic_time+=100000;test.flush(mic_time);};
  test.feed(test.pc,mic_time,mic_time+100000,mic_time);mic_tick();
  for(unsigned packet=0;packet<88;++packet)mic_tick();
  const auto floor=mic_time-2500000,raw=ReconnectWav::origin+100000;
  test.pc.reader->queue.observe(floor);test.idle(test.pc,floor);test.flush(mic_time);
  test.feed(test.pc,raw,mic_time,raw,0,false,false);
  const auto delayed=test.pc.recent_json().back();
  require(delayed["streamEpoch"]==1&&delayed["reason"]=="none"&&delayed["source"]=="wasapi_qpc","valid delayed QPC was misreported as a native clock fault");
  require(delayed["rawQpc100ns"]==raw&&delayed["mappedStart100ns"]==raw&&delayed["frontierAdjustment100ns"]==0,"valid-QPC packet was moved behind earlier PCM");
  for(unsigned packet=1;packet<=35;++packet){
    const auto next=floor+packet*100000;
    test.feed(test.pc,next,next+100000,next);test.flush(next+100000);
    require(test.pc.recent_json().back()["reason"]=="none"&&test.pc.recent_json().back()["frontierAdjustment100ns"]==0,"normal packets reapplied a frontier correction");
  }
  const auto diagnostic=test.pc.diagnostics();
  require(diagnostic["wavFrontierRebases"]==0&&diagnostic["timingEstimated"]==false,"valid-QPC timing must not be estimated");
  // Packet diagnostics are kept as plain records and become JSON only here:
  // the last 32 packets, in order, each naming the one before it.
  const auto& recent=diagnostic["recentPackets"];
  require(recent.size()==32&&diagnostic["observedPackets"].get<std::uint64_t>()>32,"recent packets are not a bounded window");
  for(std::size_t index=0;index<recent.size();++index){
    require(recent[index]["packet"].get<std::uint64_t>()==recent[recent.size()-1]["packet"].get<std::uint64_t>()-(recent.size()-1-index),"recent packets lost their order");
    if(index)require(recent[index]["previousRawQpc100ns"]==recent[index-1]["rawQpc100ns"]&&recent[index]["previousDevicePositionFrames"]==recent[index-1]["devicePositionFrames"]
      &&recent[index]["previousMappedEnd100ns"]==recent[index-1]["mappedEnd100ns"],"a recent packet did not report its predecessor");
  }
  for(const auto& key:{"packet","streamEpoch","rawQpc100ns","previousRawQpc100ns","devicePositionFrames","previousDevicePositionFrames","previousMappedEnd100ns","flags","arrivalQpc100ns","packetFrames","minimumMappedStart100ns","beforeFrontierStart100ns","mappedStart100ns","mappedEnd100ns","frontierAdjustment100ns","correctionReason","hostClockAdjustment100ns","beforeHostRebaseStart100ns","hostRebaseGap100ns","source","reason","selectedFrames","skippedFrames"})
    require(recent[0].contains(key),"a packet diagnostic key disappeared");
  require(recent[0].size()==23&&diagnostic["firstAnomalies"].size()<=16,"packet diagnostics gained keys or lost their bound");
  test.finish();
}

static void microphone_preparation_timeout_keeps_system_connected(){
  Directory directory;
  product::Lane mic(directory.path/L"microphone.wav",1),system(directory.path/L"system.wav",2);
  system.binding.connected();
  const auto system_status=system.binding.status(),system_history=system.binding.history();
  struct Gate {std::mutex mutex;std::condition_variable changed;bool open=false;};
  auto gate=std::make_shared<Gate>();
  const auto started=GetTickCount64(),expires=started+product::PreparationSchedule::timeout_ms;
  mic.preparation_schedule.begin(started);
  mic.binding.began();
  mic.preparation=std::make_unique<product::NativePreparation>([gate](auto){
    std::unique_lock lock(gate->mutex);
    gate->changed.wait_for(lock,std::chrono::seconds(5),[&]{return gate->open;});
    return product::PreparedInput{};
  });

  mic.check_preparation_timeout(expires-1);
  require(mic.binding.state=="reconnecting","microphone timed out before its deadline");
  mic.check_preparation_timeout(expires);
  const auto status=mic.binding.status();
  require(status["state"]=="disconnected"&&status["reason"]=="device_disconnected"
    &&status["sourceEpoch"]==1&&status["interruptions"]==1,
    "microphone timeout published an invalid or permanent failure");
  require(mic.binding.events.size()==1&&mic.binding.events[0]["status"]==status,
    "microphone timeout history disagrees with the published state");
  require(mic.preparation_schedule.initial_resolved&&mic.preparation_schedule.cancelled
    &&mic.input_retry.failures==1&&mic.input_retry.retry_at>expires*1000000ULL,
    "microphone timeout did not schedule reacquisition");
  require(!mic.preparation_schedule.may_start(mic.input_retry.retry_at/1000000ULL)
    &&!mic.preparation->finished(),"microphone retry can overlap the outstanding preparation");
  mic.check_preparation_timeout(expires+1);
  require(mic.input_retry.failures==1,"cancelled preparation was counted as another timeout");
  {
    std::lock_guard lock(gate->mutex);
    gate->open=true;
  }
  gate->changed.notify_all();
  const auto deadline=GetTickCount64()+5000;
  while(!mic.preparation->finished()&&GetTickCount64()<deadline)Sleep(1);
  require(mic.preparation->finished()&&!mic.preparation->take(),
    "cancelled microphone preparation remained pending or offered a late result");
  require(system.binding.status()==system_status&&system.binding.history()==system_history,
    "microphone timeout changed the healthy system lane");

  system.preparation_schedule.begin(started);
  system.binding.began();
  system.check_preparation_timeout(expires);
  require(system.binding.state=="unavailable"&&system.binding.reason=="acquisition_timeout",
    "system preparation timeout changed its state or reason");
}

static void stop_waits_for_cancelled_preparation_cleanup(){
  Directory directory;product::Lane lane(directory.path/L"microphone.wav",1);
  struct Counts {std::atomic<unsigned> disposed{0};std::atomic<bool> entered{false};};
  struct Reader final:product::CaptureReader{
    std::shared_ptr<Counts> counts;explicit Reader(std::shared_ptr<Counts> value):counts(std::move(value)){}
    void stop()override{}~Reader(){++counts->disposed;}
  };
  auto counts=std::make_shared<Counts>();
  lane.preparation_schedule.begin(GetTickCount64());
  lane.preparation=std::make_unique<product::NativePreparation>([counts](auto cancelled){
    counts->entered=true;
    const auto deadline=GetTickCount64()+5000;
    while(!cancelled()&&GetTickCount64()<deadline)Sleep(1);
    require(cancelled(),"stop did not cancel the outstanding native preparation");
    Sleep(40);product::PreparedInput ready;ready.reader=std::make_unique<Reader>(counts);return ready;
  });
  const auto deadline=GetTickCount64()+5000;while(!counts->entered&&GetTickCount64()<deadline)Sleep(1);
  require(counts->entered,"native preparation did not enter controlled wait");
  lane.close();
  require(counts->disposed==1&&lane.acquisition_closed()&&!lane.reader&&!lane.started,"stop returned before cancelled native disposal or adopted a late reader");
}

static void explicit_stop_bounds_bluetooth_cleanup_and_preserves_tail(){
  struct Gate {
    std::mutex mutex;std::condition_variable changed;bool entered=false,open=false;
    std::atomic<unsigned> disposed{0};
    void wait(){std::unique_lock lock(mutex);entered=true;changed.notify_all();changed.wait(lock,[&]{return open;});}
    void release(){{std::lock_guard lock(mutex);open=true;}changed.notify_all();}
    bool blocked(){std::lock_guard lock(mutex);return entered&&!open;}
  };
  struct Reader final:product::CaptureReader{
    std::shared_ptr<Gate> gate;explicit Reader(std::shared_ptr<Gate> value):gate(std::move(value)){}
    void stop()override{gate->wait();}~Reader(){++gate->disposed;}
  };
  auto gate=std::make_shared<Gate>();
  std::jthread watchdog([gate]{std::unique_lock lock(gate->mutex);gate->changed.wait_for(lock,std::chrono::seconds(5),[&]{return gate->open;});lock.unlock();gate->release();});
  struct Release {std::shared_ptr<Gate> gate;~Release(){gate->release();}} release{gate};
  ReconnectWav test;test.retire(test.mic);
  product::PreparedInput ready;ready.reader=std::make_unique<Reader>(gate);test.mic.adopt(std::move(ready));
  test.feed(test.mic,ReconnectWav::origin,ReconnectWav::origin+100000,ReconnectWav::origin);
  test.feed(test.pc,ReconnectWav::origin,ReconnectWav::origin+100000,ReconnectWav::origin);
  const auto history=test.mic.binding.history();
  // Session shutdown initiates both owners before waiting on either one.
  test.mic.stop_acquisition();test.pc.stop_acquisition();
  const auto entered_by=GetTickCount64()+3000;while(!gate->blocked()&&GetTickCount64()<entered_by)Sleep(1);
  require(gate->blocked()&&!test.mic.reader&&!test.pc.reader,"explicit stop did not start both owned retirements");
  const auto started=GetTickCount64();bool unproven=false;
  try{test.mic.close(40);}catch(const std::runtime_error&){unproven=true;}
  require(unproven&&GetTickCount64()-started<2000&&!test.mic.acquisition_closed(),"Bluetooth Stop bypassed the bounded closure wait");
  test.pc.close();
  require(test.pc.acquisition_closed()&&gate->blocked(),"blocked Bluetooth Stop prevented the other lane from closing");
  require(test.mic.binding.history()==history,"explicit user stop fabricated an input-disconnection event");
  test.recording->preserve_prefix();
  require(test.recording->status()["frames"]==160&&test.recording->status()["producerClosed"]==false&&test.mic.wav->frames==160,"unproven stop dropped accepted converter tail or advertised closure");
  gate->release();watchdog.join();
  const auto closed_by=GetTickCount64()+5000;
  while(test.mic.retirement&&GetTickCount64()<closed_by){test.mic.poll_retirement();Sleep(1);}
  require(!test.mic.retirement&&gate->disposed==1,"completed Stop retained its reader or disposed it before native cleanup");
  test.finish();

  // A timed-out owner may be destroyed while native Stop is still pending.
  // Its worker holds only the source, and releases it after real completion.
  auto late=std::make_shared<Gate>();
  {
    product::Lane lane(test.directory.path/L"not-opened.wav",1);
    product::PreparedInput input;input.reader=std::make_unique<Reader>(late);lane.adopt(std::move(input));
    lane.stop_acquisition();bool pending=false;
    try{lane.close(10);}catch(const std::runtime_error&){pending=true;}
    require(pending&&!lane.acquisition_closed()&&!late->disposed,"late Stop incorrectly proved native disposal");
  }
  require(!late->disposed,"destroying Lane disposed a source still inside Stop");
  late->release();
  const auto disposed_by=GetTickCount64()+5000;while(!late->disposed&&GetTickCount64()<disposed_by)Sleep(1);
  require(late->disposed==1,"owned Stop worker outlived Lane without safely releasing its source");
}

// The session's own frontier step with a real lane, mixer and waveform: PC audio
// without packets is quiet only between two frontiers of one live connection.
static void pc_quiet_never_covers_preparation_or_an_earlier_connection(){
  Directory directory;auto pending=std::make_shared<product::StoragePending>();
  auto recording=std::make_shared<product::LiveWav>(directory.path,recording_owner,pending);
  product::Lane pc(directory.path/L"system.wav",2);
  pc.wav=std::make_unique<product::WavInput>(pc.path,1,2,recording);
  product::QuietFrontier quiet;
  constexpr std::uint64_t origin=100000000ULL,second=10000000ULL;
  require(!recording->waveform(),"waveform appeared before the capture origin");
  std::vector<std::int16_t> mic(160,10000);
  recording->push(0,1,mic.data(),mic.size(),origin*100,(origin+100000)*100,pending->acquire(0,480));
  const auto turn=[&](unsigned seconds){
    const auto through=origin+seconds*second;
    if(pc.reader)pc.reader->queue.observe(through);
    product::advance_frontier(*recording,pc,1,through+second,through,quiet);
    recording->advance(0,static_cast<std::int64_t>(through*100));
    recording->drain(static_cast<std::int64_t>(through*100));
  };
  const auto bind=[&]{
    product::PreparedInput ready;ready.matching_position_rate=true;ready.reader=std::make_unique<ManualWavReader>();
    pc.adopt(std::move(ready));
  };
  const auto retire=[&]{
    pc.acquisition_failed("stream_stopped");
    const auto deadline=GetTickCount64()+5000;
    while(pc.retirement&&GetTickCount64()<deadline){pc.poll_retirement();Sleep(1);}
    require(!pc.retirement&&!pc.reader,"native retirement did not release the PC source");
  };
  // The session's publication half a second after the quiet frontier.
  const auto published=[&](unsigned seconds){
    return product::input_levels_json("owner",1,pc.level(),pc.level(),product::acquisition_live(pc),
      recording->waveform(),(origin+seconds*second+second/2)*100)["system"]["state"];
  };

  // Preparing: an uncancelled preparation holds the frontier where it is.
  struct Gate {std::mutex mutex;std::condition_variable changed;bool open=false;};
  auto gate=std::make_shared<Gate>();
  pc.preparation_schedule.begin(GetTickCount64());pc.binding.began();
  pc.preparation=std::make_unique<product::NativePreparation>([gate](auto){
    std::unique_lock lock(gate->mutex);
    gate->changed.wait_for(lock,std::chrono::seconds(5),[&]{return gate->open;});
    product::PreparedInput ready;ready.matching_position_rate=true;ready.reader=std::make_unique<ManualWavReader>();
    return ready;
  });
  turn(1);turn(2);
  {std::lock_guard lock(gate->mutex);gate->open=true;}gate->changed.notify_all();
  // Adopt the prepared source exactly as the session's reconnect step does.
  std::optional<product::PreparedInput> prepared;
  const auto prepared_by=GetTickCount64()+5000;
  while(!(prepared=pc.preparation->take())&&GetTickCount64()<prepared_by)Sleep(1);
  require(prepared.has_value(),"gated preparation did not offer its source");
  pc.adopt(std::move(*prepared));pc.preparation.reset();
  turn(2);turn(3);
  // Disconnected: the host timer advances an absent input without quiet.
  retire();turn(4);
  bind();turn(5);turn(6);
  require(published(6)=="quiet","connected PC audio without playback was not published quiet");
  // A new generation without any disconnected frontier turn in between.
  retire();
  require(published(6)=="waiting","disconnected PC audio kept the quiet state of its last range");
  bind();turn(7);turn(8);
  // A stopping source still owns the lane, even while its queue reports idle.
  pc.stop_acquisition();pc.retiring_reader->queue.observe(origin+9*second);
  require(pc.retirement&&pc.binding.state=="connected","stop did not leave an owned retirement");
  require(published(8)=="waiting","retiring PC audio was published quiet");
  product::advance_frontier(*recording,pc,1,origin+10*second,origin+9*second,quiet);
  recording->advance(0,static_cast<std::int64_t>((origin+9*second)*100));
  recording->drain(static_cast<std::int64_t>((origin+9*second)*100));

  const auto snapshot=recording->waveform();
  require(snapshot&&snapshot->origin_ns==static_cast<std::int64_t>(origin*100)
    &&snapshot->first_bin==0&&snapshot->count==36,"frontier turns did not finalize nine seconds of bins");
  for(unsigned bin=0;bin<36;++bin){
    const auto at=bin/4;
    const bool wanted=at==2||at==5||at==7;
    require(snapshot->system[bin]==(wanted?-1:-2),"PC quiet range differs from the connected frontiers");
    require(snapshot->microphone[bin]!=-1,"microphone range was reported quiet");
  }
  require(snapshot->has_quiet&&snapshot->quiet_through_ns==static_cast<std::int64_t>((origin+8*second)*100),
    "latest quiet frontier differs");
}

// PCM refused because unsaved storage is full was received but never saved. No
// quiet advance may cover it, even when the idle observation has moved past it.
static void refused_pc_audio_is_never_quiet(){
  Directory directory;auto pending=std::make_shared<product::StoragePending>();
  auto recording=std::make_shared<product::LiveWav>(directory.path,recording_owner,pending);
  product::Lane pc(directory.path/L"system.wav",2);
  pc.wav=std::make_unique<product::WavInput>(pc.path,1,2,recording);
  product::QuietFrontier quiet;
  constexpr std::uint64_t origin=100000000ULL,second=10000000ULL,tenth=second/10;
  std::vector<std::int16_t> mic(160,10000);
  recording->push(0,1,mic.data(),mic.size(),origin*100,(origin+100000)*100,pending->acquire(0,480));
  const auto turn=[&](unsigned seconds){
    const auto through=origin+seconds*second;
    pc.reader->queue.observe(through);
    product::advance_frontier(*recording,pc,1,through+second,through,quiet);
    recording->advance(0,static_cast<std::int64_t>(through*100));
    recording->drain(static_cast<std::int64_t>(through*100));
  };
  const auto packet=[&](std::uint64_t at){
    product::CapturePacket value;value.frames=480;value.time=at-100000;value.arrival=at;
    value.samples.assign(960,0.5f);return value;
  };
  const auto bind=[&](std::optional<std::uint64_t> prepared){
    product::PreparedInput ready;ready.matching_position_rate=true;ready.reader=std::make_unique<ManualWavReader>();
    if(prepared)ready.reader->queue.push(packet(*prepared));
    pc.adopt(std::move(ready));
  };
  bind(std::nullopt);turn(1);turn(2);
  require(pending->try_acquire(1,mon_capture_limit(MonLimitMaxStoragePendingNanoseconds)*48000/1000000000).has_value(),"test could not fill PC audio storage");
  // Refused at the acquisition queue.
  pc.reader->queue.push(packet(origin+25*tenth));
  require(!pc.reader->queue.pending_frames(),"full storage accepted PC audio");
  turn(3);turn(4);
  // The refused packet may be newer than the lagging idle observation.
  pc.reader->queue.push(packet(origin+52*tenth));
  turn(5);turn(6);turn(7);
  // Refused by the converter input when no queue credit was carried.
  const std::vector<float> pcm(960,0.5f);
  pc.wav->append(pcm.data(),480,origin+75*tenth,origin+75*tenth+100000,false,0);
  turn(8);turn(9);
  // Refused while a prepared source hands its buffered audio to the recording.
  pc.acquisition_failed("stream_stopped");
  const auto deadline=GetTickCount64()+5000;
  while(pc.retirement&&GetTickCount64()<deadline){pc.poll_retirement();Sleep(1);}
  require(!pc.retirement&&!pc.reader,"native retirement did not release the PC source");
  bind(origin+102*tenth);
  turn(10);turn(11);turn(12);

  const auto snapshot=recording->waveform();
  require(snapshot&&snapshot->count==48,"refused-audio turns did not finalize twelve seconds of bins");
  for(unsigned bin=0;bin<48;++bin){
    const auto at=bin/4;
    const bool wanted=at==1||at==3||at==6||at==8||at==11;
    require(snapshot->system[bin]==(wanted?-1:-2),"refused PC audio was recorded as quiet, or quiet did not resume");
  }
}

// A connected PC lane whose capture has no open output captures nothing. Its
// frontier still advances, but that time is a gap rather than quiet.
static void pc_audio_without_an_open_output_is_never_quiet(){
  Directory directory;auto pending=std::make_shared<product::StoragePending>();
  auto recording=std::make_shared<product::LiveWav>(directory.path,recording_owner,pending);
  product::Lane pc(directory.path/L"system.wav",2);
  pc.wav=std::make_unique<product::WavInput>(pc.path,1,2,recording);
  product::QuietFrontier quiet;
  constexpr std::uint64_t origin=100000000ULL,second=10000000ULL,tenth=second/10;
  std::vector<std::int16_t> mic(160,10000);
  recording->push(0,1,mic.data(),mic.size(),origin*100,(origin+100000)*100,pending->acquire(0,480));
  const auto turn=[&](unsigned seconds){
    const auto through=origin+seconds*second;
    pc.reader->queue.observe(through);
    product::advance_frontier(*recording,pc,1,through+second,through,quiet);
    require(recording->frontier(1)==static_cast<std::int64_t>(through*100),"output availability changed the PC frontier");
    recording->advance(0,static_cast<std::int64_t>(through*100));
    recording->drain(static_cast<std::int64_t>(through*100));
  };
  const auto published=[&](std::uint64_t at){
    return product::input_levels_json("owner",1,pc.level(),pc.level(),product::acquisition_live(pc),
      recording->waveform(),at*100)["system"]["state"];
  };
  product::PreparedInput ready;ready.matching_position_rate=true;ready.reader=std::make_unique<ManualWavReader>();
  pc.adopt(std::move(ready));
  auto& source=static_cast<ManualWavReader&>(*pc.reader);
  turn(1);turn(2);
  require(published(origin+25*tenth)=="quiet","open PC output without playback was not published quiet");
  source.since=std::nullopt;
  require(published(origin+25*tenth)=="waiting","PC audio without an open output was published quiet");
  turn(3);turn(4);
  source.since=origin+4*second;turn(5);turn(6);
  // Reopened between two turns, neither of which saw the missing output.
  source.since=origin+65*tenth;turn(7);turn(8);
  // The idle observation may still trail the reopening on the first turn after it.
  source.since=std::nullopt;turn(9);
  source.since=origin+102*tenth;turn(10);turn(11);turn(12);

  const auto snapshot=recording->waveform();
  require(snapshot&&snapshot->count==48,"turns without an output did not finalize twelve seconds of bins");
  for(unsigned bin=0;bin<48;++bin){
    const auto at=bin/4;
    const bool wanted=at==1||at==5||at==7||at==11;
    require(snapshot->system[bin]==(wanted?-1:-2),"time without an open PC output was recorded as quiet, or quiet did not resume");
  }
}

// PC audio resuming after quiet: nothing played from the last quiet frontier to
// the first PCM, so that span stays quiet. Times are milliseconds after the origin.
struct QuietEdge {
  static constexpr std::uint64_t origin=100000000ULL,ms=10000;
  Directory directory;
  std::shared_ptr<product::StoragePending> pending=std::make_shared<product::StoragePending>();
  std::shared_ptr<product::LiveWav> recording=std::make_shared<product::LiveWav>(directory.path,recording_owner,pending);
  product::Lane pc{directory.path/L"system.wav",2};
  product::QuietFrontier quiet;
  std::uint64_t mic_sequence=0;
  QuietEdge(){
    pc.wav=std::make_unique<product::WavInput>(pc.path,1,2,recording);
    microphone(0);bind();
  }
  static std::int64_t time(std::uint64_t at){return static_cast<std::int64_t>((origin+at*ms)*100);}
  void bind(){
    product::PreparedInput ready;ready.matching_position_rate=true;ready.reader=std::make_unique<ManualWavReader>();
    pc.adopt(std::move(ready));
  }
  void retire(){
    pc.acquisition_failed("stream_stopped");
    const auto deadline=GetTickCount64()+5000;
    while(pc.retirement&&GetTickCount64()<deadline){pc.poll_retirement();Sleep(1);}
    require(!pc.retirement&&!pc.reader,"native retirement did not release the PC source");
  }
  ManualWavReader& source(){return static_cast<ManualWavReader&>(*pc.reader);}
  void microphone(std::uint64_t at){
    const std::vector<std::int16_t> pcm(160,10000);
    recording->push(0,1,pcm.data(),pcm.size(),time(at),time(at+10),pending->acquire(0,480));
  }
  // One control turn whose PC idle frontier and microphone barrier are `at`.
  void turn(std::uint64_t at){
    const auto through=origin+at*ms;
    if(pc.reader)pc.reader->queue.observe(through);
    product::advance_frontier(*recording,pc,1,through+1000*ms,through,quiet);
    recording->advance(0,time(at));recording->drain(time(at));
  }
  void play(std::uint64_t at){
    const std::vector<float> pcm(960,0.5f);
    pc.wav->append(pcm.data(),480,origin+at*ms,origin+(at+10)*ms,false,0);
  }
  MonWaveformSnapshot bins(){
    const auto snapshot=recording->waveform();
    require(snapshot&&snapshot->first_bin==0,"quiet edge waveform is unavailable");
    return *snapshot;
  }
};

static void pc_audio_resuming_after_quiet_leaves_no_gap(){
  QuietEdge test;
  test.turn(500);test.turn(1000);
  // The quiet frontier at several bin phases, then PCM 300 or 350 ms later.
  const std::array<std::pair<unsigned,unsigned>,7> edges{{{2000,300},{4220,300},{6249,300},{8100,300},{10150,350},{12000,350},{14200,350}}};
  for(const auto& [frontier,gap]:edges){
    test.turn(frontier-500);test.turn(frontier);
    test.play(frontier+gap);
  }
  test.turn(16000);test.turn(16500);
  const auto snapshot=test.bins();
  require(snapshot.count==66,"quiet edge turns did not finalize every bin");
  for(unsigned bin=2;bin<snapshot.count;++bin)require(snapshot.system[bin]!=-2,"playback after quiet left a gap");
  for(const auto& [frontier,gap]:edges){
    require(snapshot.system[(frontier+gap)/250]>0,"resumed PC audio lost its bar");
    for(unsigned bin=(frontier+249)/250;bin<(frontier+gap)/250;++bin)
      require(snapshot.system[bin]==-1,"span before the resumed PC audio is not quiet");
  }
}

// The session's own path: the lane pumps the resumed packet from its queue,
// maps its clock and converts it before the turn's frontier step.
static void pumped_pc_audio_after_quiet_leaves_no_gap(){
  QuietEdge test;
  test.turn(500);test.turn(1000);
  product::CapturePacket packet;packet.frames=480;packet.time=QuietEdge::origin+1350*QuietEdge::ms;
  packet.arrival=packet.time+10*QuietEdge::ms;packet.samples.assign(960,0.5f);
  test.pc.reader->queue.push(std::move(packet));test.pc.pump();
  require(test.pc.recent_json().back()["mappedStart100ns"]==QuietEdge::origin+1350*QuietEdge::ms,"resumed packet moved from its capture time");
  test.turn(2000);
  const auto snapshot=test.bins();
  require(snapshot.count==8&&snapshot.system[4]==-1&&snapshot.system[5]>0,"pumped PC audio after quiet left a gap");
}

// The same inputs with and without the extension: only the waveform differs.
// Receipts carry the WAV's coverage, missing ranges and PCM hashes.
static void extending_quiet_leaves_wav_and_receipts_unchanged(){
  const auto run=[](bool extend){
    QuietEdge test;
    for(std::uint64_t at=10;at<=12000;at+=10){
      // The microphone also stops for a while, leaving ranges without any input.
      if(at<3000||at>=7000)test.microphone(at);else test.recording->advance(0,QuietEdge::time(at));
      if(at%2000==1000){
        test.pc.wav->drain_converter();
        test.recording->advance(1,QuietEdge::time(at),true,
          extend?product::LiveWav::QuietSource([](std::int64_t){return true;}):product::LiveWav::QuietSource{});
      }
      if(at%2000==1350)test.play(at);
      test.recording->drain(QuietEdge::time(at));
    }
    const auto waveform=test.bins();
    test.pc.wav->drain_converter();test.recording->finish();
    auto saved=bytes(test.directory.path/L"recording.wav");
    const auto checkpoints=test.recording->status()["checkpoints"].get<unsigned>();
    require(checkpoints>=3,"comparison recording produced too few receipts");
    for(unsigned i=1;i<=checkpoints;++i){
      std::ostringstream name;name<<"wav-"<<std::setw(8)<<std::setfill('0')<<i<<".json";
      const auto receipt=bytes(test.directory.path/product::wide(name.str()));
      saved.insert(saved.end(),receipt.begin(),receipt.end());
    }
    return std::pair{saved,std::vector<std::int16_t>(waveform.system,waveform.system+waveform.count)};
  };
  const auto extended=run(true),plain=run(false);
  require(extended.first==plain.first,"extending quiet changed the WAV or its receipts");
  require(extended.second!=plain.second,"extending quiet left the waveform unchanged");
}

// Storage that cannot take the audio yet must not delay the waveform. The IO
// worker is held at its first write while 110 s arrive: the bins follow what was
// received, and once storage resumes the WAV and its receipts are exactly those
// of a recording whose storage never stalled.
static void stalled_storage_does_not_hold_back_the_waveform(){
  struct Outcome {std::vector<BYTE> saved;std::uint64_t first_bin;std::uint32_t count;
    std::vector<std::int16_t> microphone,system;std::uint64_t durable_frames;};
  const auto run=[](bool stalled){
    Directory directory;auto pending=std::make_shared<product::StoragePending>();
    std::mutex mutex;std::condition_variable changed;bool entered=false,released=!stalled;
    product::LiveWav recording(directory.path,recording_owner,pending,[&](const char* stage,std::uint64_t){
      if(std::string_view(stage)!="pcm_write")return;
      std::unique_lock lock(mutex);if(released)return;entered=true;changed.notify_all();
      if(!changed.wait_for(lock,std::chrono::seconds(30),[&]{return released;}))throw std::runtime_error("test storage gate timed out");
    });
    constexpr std::int64_t origin=1000000000LL,packet_ns=10000000LL;
    for(unsigned packet=0;packet<11000;++packet){
      const unsigned second=packet/100;const std::int64_t start=origin+packet*packet_ns,end=start+packet_ns;
      const std::vector<std::int16_t> microphone(160,static_cast<std::int16_t>((second%4+1)*4000));
      recording.push(0,1,microphone.data(),microphone.size(),start,end,pending->acquire(0,480));
      // PC audio is silent every seventh second, and plays at another level otherwise.
      if(second%7==5)recording.advance(1,end,true);
      else{
        const std::vector<std::int16_t> system(160,static_cast<std::int16_t>((second%3+1)*2000));
        recording.push(1,1,system.data(),system.size(),start,end,pending->acquire(1,480));
      }
      recording.advance(0,end);recording.advance(1,end);recording.drain(end);
    }
    Outcome outcome{};
    const auto snapshot=recording.waveform();
    require(snapshot&&snapshot->first_bin+snapshot->count==440,"waveform did not follow the received audio");
    outcome.first_bin=snapshot->first_bin;outcome.count=snapshot->count;
    outcome.microphone.assign(snapshot->microphone,snapshot->microphone+snapshot->count);
    outcome.system.assign(snapshot->system,snapshot->system+snapshot->count);
    outcome.durable_frames=recording.status()["frames"].get<std::uint64_t>();
    if(stalled){
      {std::unique_lock lock(mutex);require(changed.wait_for(lock,std::chrono::seconds(5),[&]{return entered;}),"WAV IO worker missed gate");}
      require(outcome.durable_frames==0,"the held WAV advertised unwritten audio");
      {std::lock_guard lock(mutex);released=true;changed.notify_all();}
    }
    recording.finish();
    outcome.saved=bytes(directory.path/L"recording.wav");
    const auto checkpoints=recording.status()["checkpoints"].get<unsigned>();
    require(checkpoints>=3,"stalled storage comparison produced too few receipts");
    for(unsigned i=1;i<=checkpoints;++i){
      std::ostringstream name;name<<"wav-"<<std::setw(8)<<std::setfill('0')<<i<<".json";
      const auto receipt=bytes(directory.path/product::wide(name.str()));
      outcome.saved.insert(outcome.saved.end(),receipt.begin(),receipt.end());
    }
    return outcome;
  };
  const auto plain=run(false),stalled=run(true);
  require(stalled.first_bin==320&&stalled.count==120,"stalled storage changed the bins kept");
  require(stalled.microphone==plain.microphone&&stalled.system==plain.system,
    "stalled storage changed the waveform");
  require(std::count(stalled.system.begin(),stalled.system.end(),std::int16_t(-1))>0
    &&std::count_if(stalled.microphone.begin(),stalled.microphone.end(),[](auto bin){return bin>0;})==120,
    "stalled waveform lost its quiet and audio bins");
  require(stalled.saved==plain.saved,"stalled storage changed the WAV or its receipts");
}

// A PC input the mixer discards for its clock must not move the quiet frontier
// to its start: that would change which later audio still reaches the WAV.
static void pc_audio_discarded_for_its_clock_never_extends_quiet(){
  const auto run=[](bool future,bool extend){
    QuietEdge test;
    test.turn(500);test.turn(1000);
    // Without a source, the same quiet frontier can never be extended.
    if(!extend)test.recording->advance(1,QuietEdge::time(1000),true);
    const std::vector<std::int16_t> pcm(160,20000);
    const auto push=[&](std::int64_t start,std::int64_t end){
      return test.recording->push(1,1,pcm.data(),pcm.size(),start,end,test.pending->acquire(1,480));
    };
    auto start=QuietEdge::time(1350),end=start+1000000000LL;
    if(future){end=static_cast<std::int64_t>(product::qpc()*100)+120000000000LL;start=end-10000000LL;}
    const auto discarded=push(start,end);
    require(discarded.code==(future?MonWavFutureTime:MonWavClockRatio)&&discarded.discarded==pcm.size(),
      "test input was not discarded for its clock");
    require(test.recording->frontier(1)==QuietEdge::time(1000),"discarded PC audio moved the quiet frontier");
    test.recording->advance(0,QuietEdge::time(2000));test.recording->drain(QuietEdge::time(2000));
    const auto later=push(QuietEdge::time(1100),QuietEdge::time(1110));
    require(later.code==MonWavAccepted&&!later.discarded,"discarded PC audio displaced later audio");
    test.recording->advance(0,QuietEdge::time(3000));test.recording->advance(1,QuietEdge::time(3000));
    test.recording->drain(QuietEdge::time(3000));test.recording->finish();
    auto saved=bytes(test.directory.path/L"recording.wav");
    const auto receipt=bytes(test.directory.path/L"wav-00000001.json");
    saved.insert(saved.end(),receipt.begin(),receipt.end());
    return saved;
  };
  for(const bool future:{true,false})
    require(run(future,true)==run(future,false),"discarded PC audio changed the WAV or its receipt");
}

// Input pressure can mix past the quiet PC frontier. PC audio wholly behind that
// point is discarded, so it extends nothing.
static void pc_audio_behind_the_mixed_frontier_never_extends_quiet(){
  QuietEdge test;
  test.turn(500);test.turn(1000);
  // Undrained microphone audio fills the mixer's span allowance.
  for(std::uint64_t at=1000;test.recording->mixed_through()<=QuietEdge::time(1030);at+=10){
    require(at<60000,"input pressure never mixed past the PC frontier");
    test.microphone(at);
  }
  const std::vector<std::int16_t> pcm(160,20000);
  const auto outcome=test.recording->push(1,1,pcm.data(),pcm.size(),QuietEdge::time(1020),QuietEdge::time(1030),
    test.pending->acquire(1,480));
  require(outcome.code==MonWavMixedFrontier&&outcome.discarded==pcm.size(),"test input was not wholly behind the mixed frontier");
  require(test.recording->frontier(1)==QuietEdge::time(1000),"PC audio behind the mixed frontier moved the quiet frontier");
}

// The bin [1000,1250) lies wholly between the quiet frontier at 1000 and the PCM at 1350.
template<class Between>static std::int16_t bin_after_quiet(Between between){
  QuietEdge test;
  test.turn(500);test.turn(1000);
  between(test);
  test.play(1350);
  test.turn(2000);
  require(test.bins().count==8,"quiet edge turns did not finalize two seconds");
  require(test.bins().microphone[4]==-2,"microphone gap was reported as audio or quiet");
  return test.bins().system[4];
}

static void pc_quiet_extends_only_from_an_uninterrupted_quiet_frontier(){
  require(bin_after_quiet([](QuietEdge&){})==-1,"uninterrupted quiet did not reach the resumed PC audio");
  // Microphone PCM is delivered between PC turns and changes only its own lane.
  require(bin_after_quiet([](QuietEdge& test){test.microphone(1350);})==-1,"microphone PCM ended the PC quiet frontier");
  require(bin_after_quiet([](QuietEdge& test){test.recording->advance(1,QuietEdge::time(1000));})==-2,
    "an advance without quiet was extended");
  require(bin_after_quiet([](QuietEdge& test){test.pending->refused(1,QuietEdge::origin+1100*QuietEdge::ms);})==-2,
    "refused PC audio was extended over");
  require(bin_after_quiet([](QuietEdge& test){test.retire();test.bind();})==-2,"a new connection generation inherited the quiet frontier");
  require(bin_after_quiet([](QuietEdge& test){test.retire();})==-2,"disconnected PC audio extended the quiet frontier");
  require(bin_after_quiet([](QuietEdge& test){test.source().since=std::nullopt;})==-2,"PC audio without an open output was extended");
  require(bin_after_quiet([](QuietEdge& test){test.source().since=QuietEdge::origin+1100*QuietEdge::ms;})==-2,
    "an output reopened after the quiet frontier was extended over");
}

// The recorder waveform ends one second behind the capture clock, so a frontier
// older than that leaves the newest bars blank. PC audio is emitted a quarter of
// a second after it is captured, and its acquisition holds an idle output for
// 750 ms. Once playback stops, the control step must take the idle frontier as
// soon as that hold ends, not another 750 ms after the last append. The
// microphone keeps going throughout, and `turn_ms` is the control period: a
// loaded machine runs its control thread less often.
struct SilenceLag {
  std::uint64_t worst_ms=0,blank_turns=0,turns=0;
};
static SilenceLag pc_playback_stops(std::uint64_t turn_ms,std::uint64_t publish_ms){
  Directory directory;auto pending=std::make_shared<product::StoragePending>();
  auto recording=std::make_shared<product::LiveWav>(directory.path,recording_owner,pending);
  product::Lane pc(directory.path/L"system.wav",2);
  pc.wav=std::make_unique<product::WavInput>(pc.path,1,2,recording);
  product::PreparedInput ready;ready.matching_position_rate=true;ready.reader=std::make_unique<ManualWavReader>();
  pc.adopt(std::move(ready));
  product::QuietFrontier quiet;
  constexpr std::uint64_t origin=100000000ULL,ms=10000ULL,latency=250,hold=750,playback_ms=5000;
  const auto at=[&](std::uint64_t t){return origin+t*ms;};
  const auto time=[&](std::uint64_t t){return static_cast<std::int64_t>(at(t)*100);};
  const std::vector<std::int16_t> mic(160,10000);const std::vector<float> pcm(960,0.5f);
  std::uint64_t mic_next=0,pc_next=0,next_publish=0;
  // Bins as of each publication, and the one a screen reading 100 ms later shows.
  std::deque<std::pair<std::uint64_t,std::uint64_t>> published;
  SilenceLag result;
  for(std::uint64_t now=0;now<=9000;now+=turn_ms){
    // One microphone packet per 10 ms of capture time, delivered as it is captured.
    while(mic_next+10<=now){
      recording->push(0,1,mic.data(),mic.size(),time(mic_next),time(mic_next+10),pending->acquire(0,480));mic_next+=10;
    }
    // PC audio reaches the control thread 250 ms after capture and stops after 5 s.
    while(pc_next<playback_ms&&pc_next+10+latency<=now){
      pc.wav->append(pcm.data(),480,at(pc_next),at(pc_next+10),false,0);pc_next+=10;
      pc.measured=at(now);
    }
    // The acquisition owner follows the clock a quarter second behind, but keeps
    // an output that just played at the end of its last packet for 750 ms.
    auto observed=at(now>latency?now-latency:0);
    if(pc_next&&now-pc_next<=hold)observed=std::min(observed,at(pc_next));
    pc.reader->queue.observe(observed);
    product::advance_frontier(*recording,pc,1,at(now),at(now>latency?now-latency:0),quiet);
    recording->advance(0,time(mic_next));
    recording->drain(time(now));
    if(now<1000)continue;
    const auto through=std::min(recording->frontier(0),recording->frontier(1));
    const auto lag=(time(now)-through)/1000000;
    result.worst_ms=std::max<std::uint64_t>(result.worst_ms,static_cast<std::uint64_t>(std::max<std::int64_t>(lag,0)));
    if(now>=next_publish){
      next_publish=now+publish_ms;
      const auto snapshot=recording->waveform();
      published.emplace_back(now,snapshot?(snapshot->first_bin+snapshot->count)*250:0);
    }
    // The newest bar the screen draws ends at the last whole bin before head - 1 s.
    std::uint64_t settled=0;
    for(const auto& [at_ms,count]:published)if(at_ms+100<=now)settled=count;
    ++result.turns;
    if(settled<(now-1000)/250*250)++result.blank_turns;
  }
  return result;
}

static void pc_silence_does_not_hold_the_waveform_past_the_display_delay(){
  // The session publishes every 250 ms; a screen reads that 100 ms later.
  const auto steady=pc_playback_stops(16,250);
  const auto loaded=pc_playback_stops(100,250);
  require(steady.blank_turns==0,"the newest waveform bars were blank after PC audio stopped");
  require(steady.worst_ms<=800,"PC silence held the waveform frontier more than 800 ms behind the capture clock");
  require(loaded.blank_turns==0,"a loaded control thread left the newest waveform bars blank after PC audio stopped");
  require(pc_playback_stops(16,100).blank_turns==0,"publishing every 100 ms left the newest waveform bars blank");
}

// A control thread that runs less often must not fall further behind. The
// acquisition threads keep queueing 10 ms packets; every `turn_ms` the session's
// own step pumps the lanes, advances the frontiers and drains the mixer on a
// virtual clock. Returns how far the slower input's frontier trails the capture
// clock in each ten-second window, so growth shows as an increasing series.
struct LoadedTurns {
  std::vector<std::uint64_t> lag_ms;
  // Second at which the acquisition queue overflowed and the input was reacquired; 0 if never.
  std::uint64_t overflow_s=0;
};
static LoadedTurns loaded_control_turns(std::uint64_t turn_ms,std::uint64_t seconds){
  Directory directory;auto pending=std::make_shared<product::StoragePending>();
  auto recording=std::make_shared<product::LiveWav>(directory.path,recording_owner,pending);
  product::Lane mic(directory.path/L"microphone.wav",1),pc(directory.path/L"system.wav",2);
  mic.wav=std::make_unique<product::WavInput>(mic.path,0,1,recording);
  pc.wav=std::make_unique<product::WavInput>(pc.path,1,2,recording);
  for(auto* lane:{&mic,&pc}){
    product::PreparedInput ready;ready.matching_position_rate=true;ready.reader=std::make_unique<ManualWavReader>();
    lane->adopt(std::move(ready));
  }
  product::QuietFrontier quiet;
  constexpr std::uint64_t origin=100000000ULL,ms=10000ULL,latency=250;
  const auto at=[&](std::uint64_t t){return origin+t*ms;};
  std::array<std::uint64_t,2> next{},position{};
  LoadedTurns result;std::uint64_t window_worst=0;
  for(std::uint64_t now=0;now<=seconds*1000;now+=turn_ms){
    // Packets the acquisition side captured by now. PC audio is emitted 250 ms late.
    for(unsigned index=0;index<2;++index){
      auto& lane=index?pc:mic;const auto delay=index?latency:0;
      while(next[index]+10+delay<=now){
        product::CapturePacket packet;packet.frames=480;packet.time=at(next[index]);packet.arrival=at(next[index]+10);
        packet.position=position[index];position[index]+=480;
        packet.samples.assign(480*lane.channels,0.25f);
        try{lane.reader->queue.push(std::move(packet));}
        catch(const product::InputOverload&){result.overflow_s=now/1000;return result;}
        next[index]+=10;
      }
    }
    mic.pump(mic.pump_budget(at(now)));pc.pump(pc.pump_budget(at(now)));
    for(unsigned index=0;index<2;++index)
      product::advance_frontier(*recording,index?pc:mic,index,at(now),at(now>latency?now-latency:0),quiet);
    recording->drain(static_cast<std::int64_t>(at(now)*100));
    const auto through=std::min(recording->frontier(0),recording->frontier(1));
    const auto lag=(static_cast<std::int64_t>(at(now)*100)-through)/1000000;
    window_worst=std::max<std::uint64_t>(window_worst,static_cast<std::uint64_t>(std::max<std::int64_t>(lag,0)));
    if(now/10000!=(now+turn_ms)/10000){result.lag_ms.push_back(window_worst);window_worst=0;}
  }
  return result;
}

static void slow_control_turns_do_not_fall_further_behind(){
  // Turns further than 100 ms apart used to leave audio in the queue every turn,
  // so the lag grew until the queue overflowed and the input was reacquired.
  for(const auto turn_ms:{16,100,120,150,300,1000}){
    const auto result=loaded_control_turns(turn_ms,60);
    require(!result.overflow_s,"a slow control thread overflowed the acquisition queue");
    require(result.lag_ms.size()==6,"control turn simulation ended early");
    // The first window includes the start, before both inputs have audio. PC audio is
    // emitted 250 ms late; nothing may add to that however far apart the turns are.
    for(std::size_t window=1;window<result.lag_ms.size();++window)
      require(result.lag_ms[window]<=300,"the frontier fell behind the capture clock when control turns were slow");
  }
}

// A recording's first PC packets sit in the converter before it hands anything
// over, so the input has no normalized end yet. That is not idleness since the
// epoch: flushing the converter after the first packet restarts it and writes
// one frame more than the same packets yield without the flush.
static std::uint64_t pc_frames_after_first_packets(bool control_turn_after_first){
  Directory directory;auto pending=std::make_shared<product::StoragePending>();
  auto recording=std::make_shared<product::LiveWav>(directory.path,recording_owner,pending);
  product::Lane pc(directory.path/L"system.wav",2);
  pc.wav=std::make_unique<product::WavInput>(pc.path,1,2,recording);
  product::PreparedInput ready;ready.matching_position_rate=true;ready.reader=std::make_unique<ManualWavReader>();
  pc.adopt(std::move(ready));
  product::QuietFrontier quiet;
  constexpr std::uint64_t origin=100000000ULL;
  // A first packet shorter than the converter's filter half-width, then 10 ms ones.
  // Whole 16 kHz frames per packet differ, so a restart shows in the total.
  constexpr std::uint32_t first_frames=31;
  const std::vector<float> pcm(481*2,0.5f);
  auto end=origin;
  for(unsigned packet=0;packet<30;++packet){
    const std::uint32_t count=packet==0?first_frames:packet==29?481:480;
    const auto start=end;end=start+std::uint64_t(count)*10000000/48000;
    pc.wav->append(pcm.data(),count,start,end,false,0);
    pc.measured=end;
    if(packet==0)require(pc.wav->normalized_through()==0,"the first packet already produced PCM");
    // The queue is empty and its acquisition has seen the capture clock past the packet.
    pc.reader->queue.observe(end);
    if(control_turn_after_first&&packet==0)
      product::advance_frontier(*recording,pc,1,end,end,quiet);
  }
  pc.wav->finish();
  return pc.wav->frames;
}

static void first_pc_packets_are_not_flushed_as_idle_audio(){
  const auto without=pc_frames_after_first_packets(false);
  const auto with=pc_frames_after_first_packets(true);
  require(without>0,"the control run produced no PC audio");
  require(with==without,"a control turn after the first PC packet flushed and restarted the converter");
}

// ---- Time stays true under load (click-position tests) -------------------------
// Each input records a click every 100 ms: the microphone at 0 ms, PC audio at
// 40 ms within every 100 ms. The saved recording.wav is read back and every
// click's position is compared with where it was captured, so a shift of one
// input against the other shows directly (the reported symptom was the
// microphone ahead of PC audio, worse later in the meeting).
struct ClickSession {
  static constexpr std::uint64_t origin=100000000ULL,ms=10000,packet_ticks=100000;
  Directory directory;
  std::shared_ptr<product::StoragePending> pending=std::make_shared<product::StoragePending>();
  std::shared_ptr<product::LiveWav> recording=std::make_shared<product::LiveWav>(directory.path,recording_owner,pending);
  product::Lane mic{directory.path/L"microphone.wav",1},pc{directory.path/L"system.wav",2};
  product::QuietFrontier quiet;
  std::array<std::uint64_t,2> position{};
  ClickSession(){
    mic.wav=std::make_unique<product::WavInput>(mic.path,0,1,recording);
    pc.wav=std::make_unique<product::WavInput>(pc.path,1,2,recording);
    bind(mic);bind(pc);
  }
  void bind(product::Lane& lane){
    product::PreparedInput prepared;prepared.matching_position_rate=true;prepared.reader=std::make_unique<ManualWavReader>();
    lane.adopt(std::move(prepared));position[lane.channels==1?0:1]=0;
  }
  static std::uint64_t at(std::uint64_t milliseconds){return origin+milliseconds*ms;}
  // One 10 ms packet captured at `capture` (QPC) and delivered at `arrival`.
  void feed(product::Lane& lane,std::uint64_t capture,std::uint64_t arrival,DWORD flags=0,std::uint64_t raw=0,bool jump_position=false,bool quiet=false){
    const unsigned index=lane.channels==1?0:1;
    const auto offset=(capture-origin)/ms%100;
    product::CapturePacket packet;packet.frames=480;packet.time=raw?raw:capture;packet.arrival=arrival;
    if(jump_position)position[index]+=96000;
    packet.position=position[index];packet.flags=flags;
    packet.samples.assign(std::size_t(480)*lane.channels,0.0f);
    if(!quiet&&offset==(index?40u:0u))for(UINT32 channel=0;channel<lane.channels;++channel)packet.samples[channel]=index?0.4f:0.8f;
    lane.reader->queue.push(std::move(packet));lane.pump();position[index]+=480;
    lane.reader->queue.observe(capture+packet_ticks);
  }
  void flush(std::uint64_t now){
    recording->advance(0,mic.wav->normalized_through());recording->advance(1,pc.wav->normalized_through());recording->drain(static_cast<std::int64_t>(now*100));
  }
  // The frontier step with PC audio idle: `idle_through` is what the capture
  // side vouches for (here: the meter's verdict).
  void idle_pc(std::uint64_t now,std::uint64_t idle_through){
    pc.reader->queue.observe(idle_through);
    product::advance_frontier(*recording,pc,1,now,idle_through,quiet);
    recording->advance(0,mic.wav->normalized_through());recording->drain(static_cast<std::int64_t>(now*100));
  }
  // A 10 ms packet of a sine (`frequency` Hz, 48 kHz, continuing from `first_frame`) of the
  // microphone whose QPC is `raw`, captured around `capture` and delivered at `arrival`.
  void feed_tone(std::uint64_t raw,std::uint64_t capture,std::uint64_t arrival,double frequency,std::uint64_t first_frame){
    product::CapturePacket packet;packet.frames=480;packet.time=raw;packet.arrival=arrival;packet.position=position[0];
    packet.samples.resize(480);
    for(std::size_t i=0;i<480;++i)packet.samples[i]=float(0.5*std::sin(2*3.14159265358979323846*frequency*double(first_frame+i)/48000.0));
    mic.reader->queue.push(std::move(packet));mic.pump();position[0]+=480;
    mic.reader->queue.observe(capture+packet_ticks);
  }
  // The saved recording's samples (16 kHz).
  std::vector<std::int16_t> saved_pcm(){
    mic.close();pc.close();recording->finish();
    const auto saved=bytes(directory.path/L"recording.wav");
    std::vector<std::int16_t> pcm((saved.size()-80)/2);std::memcpy(pcm.data(),saved.data()+80,pcm.size()*2);
    return pcm;
  }
  // Positions (ms from the recording's origin) of every click in the saved WAV.
  std::vector<double> clicks(){
    mic.close();pc.close();recording->finish();
    const auto saved=bytes(directory.path/L"recording.wav");
    const auto frames=(saved.size()-80)/2;
    std::vector<std::int16_t> pcm(frames);std::memcpy(pcm.data(),saved.data()+80,frames*2);
    std::vector<double> found;
    for(std::size_t frame=0;frame<frames;++frame){
      if(std::abs(int(pcm[frame]))<800)continue;
      bool peak=true;
      for(std::size_t other=frame>32?frame-32:0;other<std::min(frames,frame+33)&&peak;++other)
        if(std::abs(int(pcm[other]))>std::abs(int(pcm[frame]))||(std::abs(int(pcm[other]))==std::abs(int(pcm[frame]))&&other<frame))peak=false;
      if(peak)found.push_back(double(frame)/16.0);
    }
    return found;
  }
};
// Every click must be one of the expected ones (within 5 ms), and every expected
// click of PC audio in [from_ms, to_ms) must be there.
static void require_clicks(const std::vector<double>& found,std::uint64_t from_ms,std::uint64_t to_ms,std::uint64_t pc_from_ms,const char* message){
  auto close_to=[&](double position,std::uint64_t phase){
    const double k=std::round((position-double(phase))/100.0);return std::abs(position-(k*100.0+double(phase)))<=5.0;
  };
  for(const auto position:found)
    if(!close_to(position,0)&&!close_to(position,40))throw std::runtime_error(std::string(message)+": a click is off every expected position (shifted input)");
  (void)from_ms;
  for(std::uint64_t at=(pc_from_ms/100)*100+40;at<to_ms;at+=100){
    if(at<pc_from_ms)continue;
    bool present=false;for(const auto position:found)present|=std::abs(position-double(at))<=5.0;
    if(!present){
      std::string seen;for(const auto position:found)if(position>double(at)-400&&position<double(at)+3000)seen+=std::to_string(int(position))+" ";
      throw std::runtime_error(std::string(message)+": PC click at "+std::to_string(at)+" ms is missing or displaced; nearby clicks: "+seen);
    }
  }
}

// Signal-to-noise ratio (dB) of 16000 samples (whole cycles of `frequency`) against the
// best-fitting sine of that frequency.
static double tone_snr_db(const std::vector<std::int16_t>& samples,std::size_t from,double frequency){
  constexpr std::size_t count=16000;
  const double pi=3.14159265358979323846;
  double sine=0,cosine=0,mean=0;
  for(std::size_t i=0;i<count;++i){
    const double phase=2*pi*frequency*double(i)/16000.0,value=samples[from+i];
    sine+=value*std::sin(phase);cosine+=value*std::cos(phase);mean+=value;
  }
  sine*=2.0/count;cosine*=2.0/count;mean/=count;
  double signal=0,noise=0;
  for(std::size_t i=0;i<count;++i){
    const double phase=2*pi*frequency*double(i)/16000.0;
    const double fit=sine*std::sin(phase)+cosine*std::cos(phase)+mean,value=samples[from+i];
    signal+=fit*fit;noise+=(value-fit)*(value-fit);
  }
  return 10*std::log10(signal/std::max(noise,1e-9));
}

// Intent: the QPC of a converted packet jitters by a few hundred microseconds, and the
// mix places the converter's output by the packets' start and end times, so a packet
// that starts anywhere but at the previous end is heard as a stretch of the audio. A
// packet within the 2 ms tolerance of the sample-count time must continue from it,
// whichever side the QPC is on. The old rule continued only when the QPC was behind
// and took the QPC when it was ahead: a 3 kHz tone came out at 18 dB signal-to-noise
// at +-1 ms of jitter.
static void jitter_within_the_tolerance_does_not_distort_a_tone(){
  for(const double frequency:{1000.0,3000.0}){
    double reference=0;
    for(const std::int64_t jitter:{0,3000,10000}){
      ClickSession session;
      std::uint64_t random=0x9E3779B97F4A7C15ULL;
      auto next=[&]{random^=random<<13;random^=random>>7;random^=random<<17;return random;};
      constexpr std::uint64_t seconds=6;
      for(std::uint64_t t=0;t<seconds*1000;t+=10){
        const auto capture=ClickSession::at(t),now=capture+ClickSession::packet_ticks;
        // The first packet defines where the clock starts, so it is exact; the others jitter
        // around the line it sets. (A first packet that is itself off by a millisecond makes
        // the clock follow the QPC for a second at up to 1000 ppm, which is not what is
        // measured here.)
        const auto raw=t&&jitter?std::uint64_t(std::int64_t(capture)+std::int64_t(next()%std::uint64_t(2*jitter+1))-jitter):capture;
        session.feed_tone(raw,capture,now,frequency,t/10*480);
        session.feed(session.pc,capture,now,0,0,false,true);
        session.flush(now);
      }
      const auto pcm=session.saved_pcm();
      double worst=1000;
      for(std::size_t second=1;second+2<=seconds&&(second+1)*16000<=pcm.size();++second)
        worst=std::min(worst,tone_snr_db(pcm,second*16000,frequency));
      if(!jitter){reference=worst;require(reference>=60,"the reference tone is not clean");}
      if(worst<60)throw std::runtime_error("jitter of +-"+std::to_string(jitter/10)+" us gave a "+std::to_string(int(frequency))+" Hz tone of "+std::to_string(worst)+" dB (without jitter "+std::to_string(reference)+" dB)");
      require(session.mic.clock.estimated_packets==0,"jitter inside the tolerance made the clock estimated");
    }
  }
}

// Intent: PC audio that is delivered after the recording already moved past its
// time (through advanced because the endpoint's meter said silence, or because
// the 5 s override fired) is not shifted forward. The part behind the frontier
// is discarded and counted; the rest stays at its capture time, and every later
// PC click stays where it was played. It used to be moved to the frontier, and
// the whole input stayed late by that amount from then on.
static void late_pc_audio_behind_the_frontier_is_trimmed_and_later_clicks_stay(bool override_after_five_seconds){
  ClickSession session;
  const std::uint64_t stall_from=2000,resume_at=override_after_five_seconds?7200:2900,end_at=resume_at+3000;
  product::SilenceEvidence evidence(ClickSession::at(0));
  for(std::uint64_t t=0;t<resume_at;t+=10){
    const auto capture=ClickSession::at(t),now=capture+ClickSession::packet_ticks;
    session.feed(session.mic,capture,now);
    if(t<stall_from){
      session.feed(session.pc,capture,now);evidence.delivered(now);session.flush(now);continue;
    }
    // PC audio is withheld from the capture thread. The meter either reports
    // silence (the frontier may follow it) or keeps reporting sound (it waits for
    // the 5 s override).
    evidence.read(now,override_after_five_seconds?0.4f:0.0f);
    const auto proposed=now>2500000?now-2500000:0;
    session.idle_pc(now,evidence.allowed(now,proposed));
  }
  if(override_after_five_seconds)require(evidence.overrides()==1,"the 5 s override was not used");
  // The withheld packets arrive together, then PC audio is on time again.
  const auto delivered=ClickSession::at(resume_at);
  for(std::uint64_t t=stall_from;t<resume_at;t+=10)session.feed(session.pc,ClickSession::at(t),delivered);
  session.flush(delivered);
  for(std::uint64_t t=resume_at;t<end_at;t+=10){
    const auto capture=ClickSession::at(t),now=capture+ClickSession::packet_ticks;
    session.feed(session.mic,capture,now);session.feed(session.pc,capture,now);session.flush(now);
  }
  const auto diagnostics=session.pc.diagnostics();
  require(session.pc.clock.frontier_rebases==0&&session.pc.clock.host_rebases==0,"late PC audio was moved to the frontier or to its arrival");
  require(diagnostics["lateOverlapFrames"].get<std::uint64_t>()>0,"the overlap with the passed frontier was not discarded and counted");
  const auto found=session.clicks();
  require_clicks(found,0,end_at,resume_at+100,override_after_five_seconds?"5 s override":"verified silence");
}

// Intent: the same late delivery as above, but through the PC endpoint mixer that
// sits in front of the PC lane in the product (endpoint clock -> EndpointMixer ->
// lane). The mixer used to move a late packet of a running connection to its
// published frontier and keep that offset for every later packet, which put all PC
// audio after a stall later by the amount of the stall. Now the overlap with the
// passed time is dropped and counted and later PC clicks stay at 0 +- 5 ms. The
// three ways the frontier gets ahead of real delivery are covered: the meter reports
// silence, the meter cannot be read (legacy observation), and the 5 s override.
enum class FrontierBasis {verified_silence,meter_unreadable,five_second_override};
static void late_pc_audio_through_the_endpoint_mixer_is_trimmed_and_later_clicks_stay(FrontierBasis basis){
  ClickSession session;
  product::PacketClock endpoint_clock(product::PacketClock::recording_capacity);
  product::EndpointMixer mixer(true);
  product::EndpointCursor cursor;
  product::SilenceEvidence evidence(ClickSession::at(0));
  std::uint64_t pc_position=0;
  auto emit=[&](product::CapturePacket mixed){session.pc.reader->queue.push(std::move(mixed));};
  // One 10 ms PC packet captured at `capture` and delivered at `arrival`, as
  // SystemCapture::drain hands it to the endpoint mixer.
  auto deliver=[&](std::uint64_t capture,std::uint64_t arrival){
    product::CapturePacket packet;packet.frames=480;packet.time=capture;packet.arrival=arrival;packet.position=pc_position;
    packet.samples.assign(std::size_t(480)*2,0.0f);
    if((capture-ClickSession::origin)/ClickSession::ms%100==40)for(unsigned channel=0;channel<2;++channel)packet.samples[channel]=0.4f;
    DWORD flags=0;
    const auto mapped=endpoint_clock.observe(480,packet.time,packet.position,flags,arrival);
    if(mapped.boundary)flags|=AUDCLNT_BUFFERFLAGS_DATA_DISCONTINUITY;
    mixer.add(cursor,product::EndpointMixer::frame_at(mapped.start),480,packet.samples.data(),flags,arrival,emit);
    evidence.delivered(mapped.end);pc_position+=480;
    session.pc.pump();
  };
  // SystemCapture::flush_ready: the mixer follows the clock a latency behind, limited
  // by the connection's own queue and by what the meter vouches for.
  auto flush_ready=[&](std::uint64_t now){
    const auto frame=product::EndpointMixer::frame_at(now);
    auto through=frame>product::EndpointMixer::latency_frames?frame-product::EndpointMixer::latency_frames:0;
    through=cursor.safe_through(now,through);
    through=std::min(through,product::EndpointMixer::frame_at(evidence.allowed(now,product::EndpointMixer::ticks_at(through))));
    mixer.flush(through,now,emit);
    const auto observed=product::EndpointMixer::ticks_at(mixer.observed_through(through));
    session.pc.reader->queue.observe(observed);session.pc.pump();
    return observed;
  };
  const std::uint64_t stall_from=2000,resume_at=basis==FrontierBasis::five_second_override?7200:2900,end_at=resume_at+3000;
  for(std::uint64_t t=0;t<resume_at;t+=10){
    const auto capture=ClickSession::at(t),now=capture+ClickSession::packet_ticks;
    session.feed(session.mic,capture,now);
    if(t<stall_from)deliver(capture,now);
    else if(basis!=FrontierBasis::meter_unreadable)evidence.read(now,basis==FrontierBasis::five_second_override?0.4f:0.0f);
    const auto observed=flush_ready(now);
    if(t>=stall_from)session.idle_pc(now,observed);else session.flush(now);
  }
  if(basis==FrontierBasis::five_second_override)require(evidence.overrides()==1,"the 5 s override was not used");
  // The withheld packets reach the mixer together, then PC audio is on time again.
  const auto delivered_at=ClickSession::at(resume_at);
  for(std::uint64_t t=stall_from;t<resume_at;t+=10)deliver(ClickSession::at(t),delivered_at);
  flush_ready(delivered_at);session.flush(delivered_at);
  for(std::uint64_t t=resume_at;t<end_at;t+=10){
    const auto capture=ClickSession::at(t),now=capture+ClickSession::packet_ticks;
    session.feed(session.mic,capture,now);deliver(capture,now);flush_ready(now);session.flush(now);
  }
  // Stopping flushes what the mixer still holds back for alignment.
  mixer.flush(std::numeric_limits<std::uint64_t>::max(),ClickSession::at(end_at),emit);
  session.pc.reader->queue.observe(ClickSession::at(end_at));session.pc.pump();session.flush(ClickSession::at(end_at));
  const auto& alignment=mixer.diagnostics();
  require(alignment.late_overlap_frames>0&&alignment.late_overlap_packets>0,"the late overlap was not discarded and counted by the mixer");
  require(alignment.retimed_packets==0&&alignment.clock_adjustment_frames==0,"late PC audio was moved to the mixer's frontier");
  require_clicks(session.clicks(),0,end_at,resume_at+100,"late PC audio through the endpoint mixer");
}

// Intent: a hole in capture (a flagged discontinuity with the device's QPC ahead
// of the samples) is kept as a hole for both inputs, even after an earlier
// anomaly put the clock into estimated mode. The old clock latched estimated mode
// and closed the hole with the sample count, so the input that had the hole was
// early by its length for the rest of the recording.
static void a_capture_hole_keeps_both_inputs_in_step(bool earlier_anomaly){
  ClickSession session;
  const std::uint64_t hole_from=3000,hole_to=hole_from+2000,end_at=9000;
  for(std::uint64_t t=0;t<end_at;t+=10){
    const auto capture=ClickSession::at(t),now=capture+ClickSession::packet_ticks;
    if(t>=hole_from&&t<hole_to){                                // 2 s of nothing captured by the microphone
      session.feed(session.pc,capture,now);session.flush(now);continue;
    }
    DWORD flags=0;
    if(earlier_anomaly&&t==hole_from-10)flags=AUDCLNT_BUFFERFLAGS_TIMESTAMP_ERROR;    // estimated mode when the hole comes
    if(t==hole_to)flags=AUDCLNT_BUFFERFLAGS_DATA_DISCONTINUITY;
    session.feed(session.mic,capture,now,flags,0,t==hole_to);
    session.feed(session.pc,capture,now);
    session.flush(now);
  }
  const auto found=session.clicks();
  require_clicks(found,0,end_at,100,earlier_anomaly?"hole after an anomaly":"hole");
  // The microphone's clicks after the hole are where they were captured.
  for(std::uint64_t at=hole_to;at<end_at-100;at+=100){
    bool present=false;for(const auto position:found)present|=std::abs(position-double(at))<=5.0;
    require(present,"a microphone click after the capture hole is displaced");
  }
  // With a usable QPC the hole is simply the QPC's time; after a fault the clock
  // was estimated and had to keep the hole on purpose.
  require(earlier_anomaly?session.mic.clock.hole_count==1&&session.mic.clock.estimated_packets>0
    :session.mic.clock.estimated_packets==0,"the capture hole was not kept");
  require(session.mic.wav->gap_fills()==1&&session.mic.wav->fills()==0&&session.mic.wav->restarts()==1,"the microphone converter was restarted for a hole in the same stream");
}

// Intent: PC audio idle for seconds (the meter verified silence) no longer ends
// the converter: it is carried across with silence, so resuming is not a restart.
static void a_verified_silent_stretch_does_not_restart_the_converter(){
  ClickSession session;
  const std::uint64_t stall_from=1000,resume_at=6000,end_at=8000;
  product::SilenceEvidence evidence(ClickSession::at(0));
  for(std::uint64_t t=0;t<resume_at;t+=10){
    const auto capture=ClickSession::at(t),now=capture+ClickSession::packet_ticks;
    session.feed(session.mic,capture,now);
    if(t<stall_from){session.feed(session.pc,capture,now);evidence.delivered(now);session.flush(now);continue;}
    evidence.read(now,0.0f);
    session.idle_pc(now,evidence.allowed(now,now>2500000?now-2500000:0));
  }
  const auto restarts_before=session.pc.wav->restarts();
  for(std::uint64_t t=resume_at;t<end_at;t+=10){
    const auto capture=ClickSession::at(t),now=capture+ClickSession::packet_ticks;
    session.feed(session.mic,capture,now);session.feed(session.pc,capture,now);session.flush(now);
  }
  require(session.pc.wav->fills()>0&&session.pc.wav->restarts()==restarts_before,"resuming PC audio after verified silence restarted the converter");
  require_clicks(session.clicks(),0,end_at,resume_at+100,"verified silence");
}

int wmain(int argc,wchar_t** argv){try{
  if(argc==3&&std::wstring_view(argv[1])==L"--pressure-fixtures"){
    const fs::path fixtures=argv[2];
    require(fixtures.is_absolute()&&fs::is_directory(fixtures)&&fs::is_empty(fixtures),
      "pressure fixtures require an empty absolute directory");
    pressure_tests(fixtures);
    return 0;
  }
  require(argc==1,"unknown WAV test option");
  late_pcm_preserves_committed_audio_and_continues();
  elapsed_budget_commits_the_gap_at_a_checkpoint_boundary();
  pressure_tests();
  using namespace product;constexpr auto owner="735027d4-a03e-43d3-830a-21e767dfaf88";
  Directory directory;auto pending=std::make_shared<StoragePending>();
  auto recording=std::make_shared<LiveWav>(directory.path,owner,pending);
  auto mic=std::make_unique<WavInput>(directory.path/L"microphone.wav",0,1,recording);
  auto pc=std::make_unique<WavInput>(directory.path/L"system.wav",1,2,recording);
  std::vector<float> microphone(480,0.25f),system(960,0.75f);
  constexpr std::uint64_t origin=100000000ULL;
  for(unsigned packet=0;packet<800;++packet){
    const auto time=origin+packet*100000ULL;
    mic->append(microphone.data(),480,time,time+100000,false,0);pc->append(system.data(),480,time,time+100000,false,0);
    const auto through=std::min(mic->normalized_through(),pc->normalized_through());
    recording->advance(0,through);recording->advance(1,through);recording->drain(through);
  }
  mic->finish();pc->finish();
  const auto close=static_cast<std::int64_t>((origin+800*100000ULL)*100);
  recording->advance(0,close);recording->advance(1,close);recording->drain(close);recording->finish();
  require(recording->status()["producerClosed"]==true,"WAV closure was not durable");
  require(mic->frames==128000&&pc->frames==128000,"normalized source tail missing");
  const auto budget=pending->snapshot();
  require(!budget.frames[0]&&!budget.frames[1]&&!budget.bytes&&!budget.jobs,"durable WAV left source reservations");
  mic.reset();pc.reset();recording.reset();
  const auto saved=bytes(directory.path/L"recording.wav"),header=VoicePCM::wave_header(128000);
  require(saved.size()==80+128000*2&&std::equal(header.begin(),header.end(),saved.begin()),"single WAV geometry invalid");
  for(std::size_t i=80;i<saved.size();i+=2){std::int16_t sample;std::memcpy(&sample,saved.data()+i,2);require(sample==16384,"live average changed PCM");}
  const auto tip=json(directory.path/L"single-wav.json");
  require(tip["frames"]==128000&&tip["checkpoints"]==2&&tip["producerClosed"]==true,"checkpoint prefix inconsistent");
  std::string previous;
  for(unsigned sequence=1;sequence<=2;++sequence){
    std::ostringstream name;name<<"wav-"<<std::setw(8)<<std::setfill('0')<<sequence<<".json";
    const auto encoded=bytes(directory.path/wide(name.str()));const auto proof=Json::parse(encoded.begin(),encoded.end());
    require(proof["sequence"]==sequence&&proof["frameStart"]==(sequence-1)*64000&&proof["frames"]==64000,"checkpoint order changed");
    require(proof["pcmSHA256"]==sha256_bytes(saved.data()+80+(sequence-1)*128000,128000),"checkpoint PCM hash mismatch");
    require(sequence==1?proof["previousEntrySHA256"].is_null():proof["previousEntrySHA256"]==previous,"checkpoint chain changed");
    previous=sha256_bytes(encoded.data(),encoded.size());
  }
  require(tip["lastEntrySHA256"]==previous,"durable tip did not reference exact receipt bytes");
  const auto reservation=json(directory.path/L"single-wav-owner.json");require(reservation["ownerId"]==owner&&reservation["fileName"]=="recording.wav","WAV owner reservation missing");
  for(const auto& item:fs::directory_iterator(directory.path))require(item.path().extension()!=L".caf"&&item.path().extension()!=L".flac","normal capture produced intermediate audio");
  Directory test_directory;
  WavInput test(test_directory.path/L"microphone.wav",0,1);test.append(microphone.data(),480,origin,origin+100000,false,0);test.finish();
  const auto test_audio=bytes(test_directory.path/L"microphone.wav");require(test_audio.size()==80+160*2&&test_audio[0]=='R',"five-second lane did not write compact WAV");
  slow_storage_keeps_dsp_independent();
  for(unsigned seconds:{4,20,100})gated_disk_keeps_lanes_draining(seconds);
  unproven_stop_commits_the_accepted_tail();
  auxiliary_clock_capacity_does_not_reject_shared_pcm();
  endpoint_pressure_preserves_live_wav_checkpoint();
  fractional_lane_boundaries_keep_every_sample();
  repeated_microphone_gaps_and_reconnects_preserve_live_wav();
  repeated_same_stream_system_gaps_preserve_live_wav();
  valid_late_qpc_keeps_its_original_timing();
  microphone_preparation_timeout_keeps_system_connected();
  stop_waits_for_cancelled_preparation_cleanup();
  explicit_stop_bounds_bluetooth_cleanup_and_preserves_tail();
  pc_quiet_never_covers_preparation_or_an_earlier_connection();
  refused_pc_audio_is_never_quiet();
  pc_audio_without_an_open_output_is_never_quiet();
  pc_quiet_extends_only_from_an_uninterrupted_quiet_frontier();
  pc_audio_resuming_after_quiet_leaves_no_gap();
  pumped_pc_audio_after_quiet_leaves_no_gap();
  extending_quiet_leaves_wav_and_receipts_unchanged();
  stalled_storage_does_not_hold_back_the_waveform();
  pc_silence_does_not_hold_the_waveform_past_the_display_delay();
  first_pc_packets_are_not_flushed_as_idle_audio();
  jitter_within_the_tolerance_does_not_distort_a_tone();
  late_pc_audio_behind_the_frontier_is_trimmed_and_later_clicks_stay(false);
  late_pc_audio_behind_the_frontier_is_trimmed_and_later_clicks_stay(true);
  for(const auto basis:{FrontierBasis::verified_silence,FrontierBasis::meter_unreadable,FrontierBasis::five_second_override})
    late_pc_audio_through_the_endpoint_mixer_is_trimmed_and_later_clicks_stay(basis);
  a_capture_hole_keeps_both_inputs_in_step(false);
  a_capture_hole_keeps_both_inputs_in_step(true);
  a_verified_silent_stretch_does_not_restart_the_converter();
  slow_control_turns_do_not_fall_further_behind();
  pc_audio_discarded_for_its_clock_never_extends_quiet();
  pc_audio_behind_the_mixed_frontier_never_extends_quiet();
  for(const auto* stage:{"pcm_write","pcm_sync","receipt","tip","close"})failed_checkpoint_preserves_prior_prefix(stage);
  std::cout<<"live WAV native: exact PCM, single file, reservations, checkpoint failures, 100-second gated storage, closure and test WAV passed\n";
  return 0;
}catch(const std::exception& error){std::cerr<<error.what()<<'\n';return 1;}}
