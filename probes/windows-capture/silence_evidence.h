#pragma once
#include "../../crates/mon-capture-ffi/include/mon_capture.h"
#include <algorithm>
#include <cstdint>
#include <optional>

namespace product {
// Whether a render endpoint was really silent while no PC audio was delivered.
//
// Loopback capture emits no packets when nothing is playing, and also none
// while the capture thread is starved. An empty queue therefore cannot tell
// silence from delay, and treating delay as silence moves the recording's
// frontier past audio that is still to arrive. The endpoint's peak meter
// (IAudioMeterInformation) can: for a render endpoint it reports the largest
// sample value of the stream before endpoint attenuation, recorded once per
// device period and available when the next period starts. A reading of zero
// at time t therefore says that period was silent; readings taken at most one
// period apart say that all the time between them was.
// https://learn.microsoft.com/windows/win32/coreaudio/peak-meters
//
// Pure logic on 100 ns QPC times, so it is tested in virtual time.
class SilenceEvidence {
 public:
  // 2 ms: how much later than one device period the next reading may come
  // before the time between two readings counts as unobserved.
  static constexpr std::uint64_t read_slack_ticks=20000;
  // 5 s, the same limit as PacketClock::max_host_lag_ticks: audio that has not
  // been delivered for this long while the meter still reports sound is
  // treated as silence anyway. A meter that is stuck or noisy must not stall
  // the recording; the cost is that audio delayed this long is dropped
  // (counted in overrides()).
  static inline const std::uint64_t override_ticks=mon_capture_limit(MonLimitPlayingOverrideNanoseconds)/100;

  // `opened_at`: from when this endpoint's capture was running; nothing before
  // it was captured, so there is nothing to wait for.
  SilenceEvidence(std::uint64_t opened_at,std::uint64_t period_ticks=100000)
    :period_(std::max<std::uint64_t>(period_ticks,10000)),open_(opened_at) {}

  // One meter reading at `now`. nullopt: the meter could not be read.
  void read(std::uint64_t now,std::optional<float> peak) {
    if(!peak){readable_=false;run_=false;return;}
    readable_=true;
    if(*peak>0.0f){run_=false;last_read_=now;return;}
    if(run_&&since(now,last_read_)<=period_+read_slack_ticks)to_=std::max(to_,now);
    else{run_=true;from_=now>period_?now-period_:0;to_=now;}
    last_read_=now;
  }
  // PC audio was delivered; capture data covers up to `end` (QPC 100 ns).
  void delivered(std::uint64_t end){delivered_end_=std::max(delivered_end_,end);overridden_=false;}

  // How far an observation that nothing is waiting may advance, given that
  // audio is known to be delivered up to `delivered_end` and `proposed` is how
  // far the caller would like to go. Never below `delivered_end`.
  std::uint64_t allowed(std::uint64_t now,std::uint64_t proposed) {
    const auto base=std::max(delivered_end_,open_);
    if(proposed<=base)return proposed;
    // A meter that cannot be read (or has not been read yet) says nothing: keep
    // the observation as it was.
    if(!readable_)return proposed;
    // Silence verified without a gap from where the delivered audio ended.
    if(run_&&from_<=base+period_+read_slack_ticks&&since(now,last_read_)<=period_+read_slack_ticks)
      return std::min(proposed,std::max(base,to_));
    if(since(now,base)>=override_ticks){
      if(!overridden_){overridden_=true;++overrides_;}
      return proposed;
    }
    return base;
  }
  std::uint64_t overrides()const{return overrides_;}
  bool readable()const{return readable_;}

 private:
  static std::uint64_t since(std::uint64_t now,std::uint64_t then){return now>=then?now-then:0;}
  std::uint64_t period_,open_,delivered_end_=0,from_=0,to_=0,last_read_=0,overrides_=0;
  bool readable_=false,run_=false,overridden_=false;
};
} // namespace product
