#pragma once
#include "../../crates/mon-capture-ffi/include/mon_capture.h"
#include <algorithm>
#include <array>
#include <cstdint>
#include <exception>
#include <mutex>
#include <optional>
#include <stdexcept>

namespace product {
// Source frames are charged before acceptance, including the native ingress
// queue and converter halo. Only a durable segment tip releases this charge.
// Compact bytes/jobs include both assemblers and the in-flight disk job.
class StoragePending {
  mutable std::mutex mutex_;
  std::array<std::uint64_t,2> acquired_{},committed_{},discarded_{},refused_through_{};
  std::uint64_t bytes_=0;
  std::uint32_t jobs_=0;
  std::exception_ptr error_;
  void check_locked() const {if(error_)std::rethrow_exception(error_);}
 public:
  static constexpr std::uint64_t active_bytes=256*1024;
  std::optional<std::uint64_t> try_acquire(unsigned lane,std::uint64_t frames){
    std::lock_guard lock(mutex_);check_locked();
    const auto pending=acquired_.at(lane)-discarded_.at(lane)-committed_.at(lane);
    const auto limit=mon_capture_limit(MonLimitMaxStoragePendingNanoseconds)*48000/1000000000;
    if(frames>limit||pending>limit-frames)
      return std::nullopt;
    acquired_[lane]+=frames;return acquired_[lane];
  }
  // Capture time (100 ns) through which received PCM was refused for lack of
  // unsaved storage. That span is a gap, never audio that did not arrive.
  void refused(unsigned lane,std::uint64_t through){
    std::lock_guard lock(mutex_);refused_through_.at(lane)=std::max(refused_through_.at(lane),through);
  }
  std::uint64_t refused_through(unsigned lane)const{std::lock_guard lock(mutex_);return refused_through_.at(lane);}
  std::uint64_t acquire(unsigned lane,std::uint64_t frames){
    if(const auto end=try_acquire(lane,frames))return *end;
    throw std::runtime_error("保存先への書込みが遅れ、未保存音声が120秒の上限に達しました。確定済み音声を保持しています");
  }
  bool try_active(){
    std::lock_guard lock(mutex_);check_locked();
    if(!mon_capture_permits_storage_pending(bytes_,0,jobs_,active_bytes,0))
      return false;
    bytes_+=active_bytes;++jobs_;return true;
  }
  void active(){
    if(!try_active())throw std::runtime_error("未保存音声のメモリ上限に達しました。確定済み音声を保持しています");
  }
  void replace_active(std::uint64_t job_bytes,bool next_active){
    std::lock_guard lock(mutex_);check_locked();
    if(bytes_<active_bytes||!jobs_)throw std::logic_error("missing active recording buffer");
    const auto base=bytes_-active_bytes;const auto jobs=jobs_-1;
    if(!mon_capture_permits_storage_pending(base,0,jobs,job_bytes,0)
      ||(next_active&&!mon_capture_permits_storage_pending(base+job_bytes,0,jobs+1,active_bytes,0)))
      throw std::runtime_error("未保存音声のメモリ上限に達しました。確定済み音声を保持しています");
    bytes_=base+job_bytes+(next_active?active_bytes:0);jobs_=jobs+1+(next_active?1:0);
  }
  void abandon_active(){std::lock_guard lock(mutex_);bytes_-=active_bytes;--jobs_;}
  std::uint64_t wav_source_end(unsigned lane,std::uint64_t end,std::uint64_t discarded){
    std::lock_guard lock(mutex_);
    // 保存済みジョブの累積番号は維持し、欠落した入力分だけ今後の番号から除く。
    if(end>acquired_.at(lane)||end<discarded_.at(lane)||discarded>end-discarded_[lane]
      ||end-discarded_[lane]-discarded<committed_[lane])
      throw std::logic_error("invalid WAV input accounting");
    discarded_[lane]+=discarded;
    return end-discarded_[lane];
  }
  void committed_wav(const std::array<std::uint64_t,2>& source_ends,std::uint64_t job_bytes){
    std::lock_guard lock(mutex_);
    for(unsigned lane=0;lane<2;++lane)
      if(source_ends[lane]<committed_[lane]||source_ends[lane]>acquired_[lane]-discarded_[lane])
        throw std::logic_error("invalid WAV recording acknowledgement");
    if(job_bytes>bytes_||!jobs_)throw std::logic_error("invalid WAV recording reservation");
    committed_=source_ends;bytes_-=job_bytes;--jobs_;
  }
  void committed(unsigned lane,std::uint64_t source_end,std::uint64_t job_bytes){
    std::lock_guard lock(mutex_);
    if(source_end<committed_.at(lane)||source_end>acquired_.at(lane)||job_bytes>bytes_||!jobs_)
      throw std::logic_error("invalid durable recording acknowledgement");
    committed_[lane]=source_end;bytes_-=job_bytes;--jobs_;
  }
  void fail(std::exception_ptr error){std::lock_guard lock(mutex_);if(!error_)error_=error;}
  void check()const{std::lock_guard lock(mutex_);check_locked();}
  struct Snapshot {std::array<std::uint64_t,2> frames;std::uint64_t bytes;std::uint32_t jobs;};
  Snapshot snapshot()const{std::lock_guard lock(mutex_);return {{{acquired_[0]-discarded_[0]-committed_[0],acquired_[1]-discarded_[1]-committed_[1]}},bytes_,jobs_};}
};
} // namespace product
