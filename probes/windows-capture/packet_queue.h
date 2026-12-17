#pragma once
#include <algorithm>
#include <chrono>
#include <condition_variable>
#include <cstdint>
#include <deque>
#include <exception>
#include <mutex>
#include <memory>
#include <optional>
#include <stdexcept>
#include <string>
#include <string_view>
#include <vector>
#include "../../crates/mon-capture-ffi/include/mon_capture.h"
#include "storage_pending.h"

namespace product {
struct InputDataFault : std::runtime_error {
  explicit InputDataFault(const char* reason):std::runtime_error(reason){}
};
// The OS or disk could not keep up with this input. Accepted audio stays
// queued and is never discarded; only this input is reacquired, so the
// recording continues and the unacquired span is stored as a recorded gap.
struct InputOverload : InputDataFault {
  using InputDataFault::InputDataFault;
};
inline void require_input_pcm(const float* samples,std::uint32_t frames,std::uint32_t channels,bool silent=false){
  if(!mon_capture_pcm_geometry(48000,channels,frames))throw InputDataFault("invalid PCM geometry");
  if(!silent&&!mon_capture_pcm_samples(samples,std::size_t(frames)*channels))throw InputDataFault("invalid PCM samples");
}
struct AlignmentLoss {
  std::uint64_t first=0,frames=0;
  const char* reason="late";
  std::uint64_t mapped_first=0;
  std::string endpoint_uid;
};
struct AlignmentDiagnostics {
  std::uint64_t late_packets=0,late_frames=0,discarded_frames=0,capacity_frames=0,reset_frames=0;
  std::uint64_t retimed_packets=0,retimed_frames=0,clock_adjustment_frames=0,pressure_flushes=0;
  // Times PC audio that was not delivered for 5 s was treated as silent although
  // the endpoint's meter still reported playing (SilenceEvidence::override_ticks).
  std::uint64_t playing_overrides=0;
  // PCM of a continuing endpoint connection that arrived after its time had been
  // passed (sealed or advanced over): the overlap is dropped and counted here, the
  // rest keeps its own time. 48 kHz frames.
  std::uint64_t late_overlap_packets=0,late_overlap_frames=0;
  std::vector<AlignmentLoss> losses;
  bool truncated=false;
  void loss(std::uint64_t first,std::uint64_t frames,const char* reason,std::uint64_t mapped_first=0,std::string_view endpoint_uid={}){
    if(!frames)return;
    if(losses.size()<32)losses.push_back({first,frames,reason,mapped_first,std::string(endpoint_uid)});else truncated=true;
  }
  void merge(const AlignmentDiagnostics& other){
    late_packets+=other.late_packets;late_frames+=other.late_frames;discarded_frames+=other.discarded_frames;
    capacity_frames+=other.capacity_frames;reset_frames+=other.reset_frames;
    retimed_packets+=other.retimed_packets;retimed_frames+=other.retimed_frames;
    clock_adjustment_frames+=other.clock_adjustment_frames;pressure_flushes+=other.pressure_flushes;
    playing_overrides+=other.playing_overrides;late_overlap_packets+=other.late_overlap_packets;late_overlap_frames+=other.late_overlap_frames;
    for(const auto& entry:other.losses)loss(entry.first,entry.frames,entry.reason,entry.mapped_first,entry.endpoint_uid);
    truncated|=other.truncated;
  }
};
struct CapturePacket {
  std::vector<float> samples;
  std::uint32_t frames=0,flags=0;
  std::uint64_t time=0,position=0,arrival=0;
  std::uint64_t storage_end=0;
  std::uint64_t sequence=0;
  bool follows_storage_gap=false;
};
// Render endpoints have independent native owners, but share one transient
// ingress allowance. This is not durable-storage credit: a pop releases it.
class PacketIngressBudget {
  std::mutex mutex_;
  std::uint64_t bytes_=0,nanoseconds_=0;
  std::uint32_t packets_=0;
 public:
  void acquire(std::uint64_t bytes,std::uint64_t duration){
    std::lock_guard lock(mutex_);
    if(!mon_capture_permits_pending(bytes_,nanoseconds_,packets_,bytes,duration))
      throw InputOverload("PC音声の取得待ちが上限に達しました。入力を取得し直します。確定済み音声は保持しています");
    bytes_+=bytes;nanoseconds_+=duration;++packets_;
  }
  void release(std::uint64_t bytes,std::uint64_t duration,std::uint32_t packets=1){
    std::lock_guard lock(mutex_);bytes_-=bytes;nanoseconds_-=duration;packets_-=packets;
  }
  std::uint64_t pending_nanoseconds(){std::lock_guard lock(mutex_);return nanoseconds_;}
};
// At most 20 seconds per lane (11 MiB total PCM for mono + stereo).
// Native acquisition never waits or discards old audio to make room.
class PacketQueue {
 public:
  static inline const std::uint64_t max_frames=48000*mon_capture_limit(7)/1000000000;
  ~PacketQueue(){if(ingress_)ingress_->release(bytes_,nanoseconds_,static_cast<std::uint32_t>(packets_.size()));}
  void attach_ingress(std::shared_ptr<PacketIngressBudget> budget){
    std::lock_guard lock(mutex_);
    if(ingress_||!packets_.empty())throw std::logic_error("transient ingress already active");
    ingress_=std::move(budget);
  }
  void push(CapturePacket packet) {push_impl(std::move(packet),false);}
  // Mixed PCM is already accepted by an upstream queue. Keep it owned by
  // the producer while the consumer drains, rather than treating it as a
  // newly rejected native packet. Only disposal of the consumer cancels this.
  void push_wait(CapturePacket packet) {push_impl(std::move(packet),true);}
  void discard_waiters(){
    {std::lock_guard lock(mutex_);discarded_=true;}
    space_.notify_all();
  }
 private:
  void push_impl(CapturePacket packet,bool wait) {
    // Rejection cannot acquire storage credits or contaminate the converter.
    const bool silent=(packet.flags&2)!=0;
    if(!packet.frames||(!silent&&(packet.samples.size()%packet.frames!=0)))throw InputDataFault("invalid queued PCM layout");
    const auto channels=packet.samples.empty()?1u:std::uint32_t(packet.samples.size()/packet.frames);
    require_input_pcm(packet.samples.data(),packet.frames,channels,silent);
    std::unique_lock lock(mutex_);
    const auto bytes=std::uint64_t(packet.samples.size())*sizeof(float);
    const auto duration=(std::uint64_t(packet.frames)*1000000000+47999)/48000;
    auto permits=[&]{return mon_capture_permits_pending(bytes_,nanoseconds_,
      static_cast<std::uint32_t>(packets_.size()),bytes,duration);};
    if(wait){
      if(!mon_capture_permits_pending(0,0,0,bytes,duration))throw std::runtime_error("mixed PCM exceeds output queue capacity");
      while(!discarded_&&!permits()){
        // Durable-storage failures must also wake an otherwise stalled
        // handoff. StoragePending has its own mutex and no queue notifier.
        if(storage_)storage_->check();
        space_.wait_for(lock,std::chrono::milliseconds(50));
      }
      if(discarded_)throw std::runtime_error("capture output consumer was discarded");
    }
    const auto rejected=[&](unsigned reason){
      const auto duration_ticks=duration/100;
      const auto start=packet.time?packet.time:packet.arrival>duration_ticks?packet.arrival-duration_ticks:0;
      mon_capture_pressure(reason,lane_,static_cast<std::int64_t>(start*100),
        static_cast<std::int64_t>(start*100+duration),packet.frames);
    };
    if(!permits()){
      rejected(0);
      throw InputOverload("音声の取得待ちが上限に達しました。入力を取得し直します。確定済み音声は保持しています");
    }
    if(ingress_){
      try{ingress_->acquire(bytes,duration);}
      catch(const InputOverload&){rejected(0);throw;}
    }
    try{
      if(storage_&&recover_storage_){
        if(const auto end=storage_->try_acquire(lane_,packet.frames))packet.storage_end=*end;
        else{
          if(ingress_)ingress_->release(bytes,duration);
          storage_gap_=true;
          storage_->refused(lane_,packet.arrival);
          rejected(1);
          return;
        }
      }else if(storage_)packet.storage_end=storage_->acquire(lane_,packet.frames);
      packet.follows_storage_gap=storage_gap_;
      const auto frames=packet.frames;packet.sequence=sequence_+1;
      packets_.push_back(std::move(packet));++sequence_;storage_gap_=false;
      bytes_+=bytes;nanoseconds_+=duration;frames_+=frames;peak_=std::max(peak_,frames_);
    }catch(...){if(ingress_)ingress_->release(bytes,duration);throw;}
  }
 public:
  // Preparation may be cancelled before adoption, so only product-owned
  // ingress is charged. Stamp the already bounded preparation queue atomically
  // before any of its packets can enter the recording converter.
  void set_lane(unsigned lane){std::lock_guard lock(mutex_);lane_=lane;}
  void attach_storage(std::shared_ptr<StoragePending> storage,unsigned lane,bool recover_storage=false){
    std::lock_guard lock(mutex_);
    if(storage_)throw std::logic_error("recording ingress already adopted");
    const auto end=recover_storage?storage->try_acquire(lane,frames_)
      :std::optional<std::uint64_t>(storage->acquire(lane,frames_));
    if(end){
      auto cursor=*end-frames_;
      for(auto& packet:packets_){cursor+=packet.frames;packet.storage_end=cursor;}
    }else{
      // 準備中に受信した PCM は、保存枠を取得できた先頭分から録音に引き渡す。
      auto first_rejected=packets_.begin();
      for(;first_rejected!=packets_.end();++first_rejected){
        const auto credit=storage->try_acquire(lane,first_rejected->frames);
        if(!credit)break;
        first_rejected->storage_end=*credit;
      }
      if(first_rejected!=packets_.end()){
        sequence_=first_rejected->sequence-1;
        storage_gap_=true;
        for(auto i=first_rejected;i!=packets_.end();++i){
          const auto bytes=std::uint64_t(i->samples.size())*sizeof(float);
          const auto duration=(std::uint64_t(i->frames)*1000000000+47999)/48000;
          frames_-=i->frames;bytes_-=bytes;nanoseconds_-=duration;
          if(ingress_)ingress_->release(bytes,duration);
          storage->refused(lane,i->arrival);
          mon_capture_pressure(1,lane,static_cast<std::int64_t>(i->time*100),
            static_cast<std::int64_t>(i->time*100+duration),i->frames);
        }
        packets_.erase(first_rejected,packets_.end());
        observation_.reset();
        space_.notify_all();
      }
    }
    storage_=std::move(storage);lane_=lane;recover_storage_=recover_storage;
  }
  std::optional<CapturePacket> pop() {
    std::lock_guard lock(mutex_);
    if(packets_.empty()){if(failure_)std::rethrow_exception(failure_);return std::nullopt;}
    auto packet=std::move(packets_.front());packets_.pop_front();const auto bytes=std::uint64_t(packet.samples.size())*sizeof(float),duration=(std::uint64_t(packet.frames)*1000000000+47999)/48000;
    frames_-=packet.frames;bytes_-=bytes;nanoseconds_-=duration;if(ingress_)ingress_->release(bytes,duration);space_.notify_one();return packet;
  }
  // Only the acquisition owner may publish this after draining the native
  // buffers and any adapter-held PCM preceding `through`. It belongs after
  // the exact accepted sequence, rather than a control-thread timer.
  void observe(std::uint64_t through){
    std::lock_guard lock(mutex_);
    observation_=Observation{sequence_,through};
  }
  std::optional<std::uint64_t> observed_through(std::uint64_t consumed){
    std::lock_guard lock(mutex_);
    if(!observation_||!packets_.empty()||observation_->sequence!=consumed)return std::nullopt;
    return observation_->through;
  }
  std::uint64_t pending_frames(){std::lock_guard lock(mutex_);return frames_;}
  void fail(std::exception_ptr error){std::lock_guard lock(mutex_);failure_=error;}
  std::uint64_t peak(){std::lock_guard lock(mutex_);return peak_;}
 private:
  std::mutex mutex_;
  std::condition_variable space_;
  bool discarded_=false;
  std::deque<CapturePacket> packets_;
  std::uint64_t frames_=0,peak_=0,bytes_=0,nanoseconds_=0;
  std::uint64_t sequence_=0;
  struct Observation {std::uint64_t sequence,through;};
  std::optional<Observation> observation_;
  std::exception_ptr failure_;
  std::shared_ptr<StoragePending> storage_;unsigned lane_=0;
  bool recover_storage_=false,storage_gap_=false;
  std::shared_ptr<PacketIngressBudget> ingress_;
};
class CaptureReader {
 public:
  PacketQueue queue;
  virtual AlignmentDiagnostics alignment_diagnostics(){return {};}
  // Capture time (100 ns) from which this reader has had an open source without
  // interruption, or nullopt while it has none. Time before it, or without it,
  // was not captured, even though the idle frontier moves across it.
  virtual std::optional<std::uint64_t> capturing_since(){return 0;}
  virtual void stop()=0;
  // Unadopted/cancelled inputs have no recording consumer to drain them.
  virtual void discard(){stop();}
  virtual ~CaptureReader()=default;
};
} // namespace product
