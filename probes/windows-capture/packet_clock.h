#pragma once
#include <algorithm>
#include <array>
#include <cstdint>
#include <optional>
#include <stdexcept>
#include <limits>
#include <string_view>
#include <vector>

namespace product {
struct ClockPart { std::uint64_t first, frames, start, last_end; };
struct PacketTime {
  std::uint64_t start, end;
  const char* source;
  const char* reason;
  bool boundary;
  std::uint64_t frontier_adjustment=0;
  std::uint64_t before_frontier=0;
  const char* correction="none";
  std::uint64_t host_adjustment=0;
  std::uint64_t before_host_rebase=0;
  std::uint64_t host_rebase_gap=0;
  // The packet starts after a hole that the capture clock kept (not erased).
  bool hole=false;
  // Signed 100 ns this packet's end was moved toward the reference so a
  // device clock that drifts against QPC never accumulates (<= 1000 ppm).
  std::int64_t slew=0;
};

// How late each packet arrives relative to the sample clock, as a lower
// envelope over the last 10 x 100 packets (about 10 s). Delivery delays are
// one-sided (a packet is never early), so the minimum is the steady delivery
// latency and a delayed burst does not move it. It is the only host-time
// evidence for the size of a hole when the device's own QPC is unusable.
class LagEnvelope {
 public:
  static constexpr unsigned buckets=10,bucket_packets=100,minimum_packets=10;
  void reset(){head_=filled_=in_bucket_=0;total_=0;}
  void add(std::int64_t lag){
    if(!filled_){minimum_[0]=lag;filled_=1;in_bucket_=1;head_=0;}
    else if(in_bucket_==bucket_packets){head_=(head_+1)%buckets;minimum_[head_]=lag;filled_=std::min(filled_+1,buckets);in_bucket_=1;}
    else{minimum_[head_]=std::min(minimum_[head_],lag);++in_bucket_;}
    if(total_<minimum_packets)++total_;
  }
  std::optional<std::int64_t> floor()const{
    if(total_<minimum_packets)return std::nullopt;
    auto result=minimum_[0];for(unsigned i=1;i<filled_;++i)result=std::min(result,minimum_[i]);
    return result;
  }
 private:
  std::array<std::int64_t,buckets> minimum_{};
  unsigned head_=0,filled_=0,in_bucket_=0,total_=0;
};

// GetBuffer reports the first frame's QPC timestamp in 100 ns units. A
// discontinuity invalidates correlation of device positions, not necessarily
// the order of these timestamps. Conversion can also produce overlapping
// nominal packet intervals. Recover a monotone sample map before raw commits;
// retain the original observations separately for diagnosis.
// https://learn.microsoft.com/windows/win32/api/audioclient/nf-audioclient-iaudiocaptureclient-getbuffer
class PacketClock {
 public:
  static constexpr std::size_t bounded_capacity=1024,recording_capacity=65536;
  // Thresholds. They come from synthetic tests, not from a real device, so
  // each says what it separates; docs/spec/recording.md lists them.
  //
  // 2 ms: QPC timestamps of converted packets jitter by a few hundred
  // microseconds. A disagreement below this is not a fault and must not push
  // the clock into estimated mode (a 0.3 ms overlap used to).
  static constexpr std::uint64_t jitter_tolerance_ticks=20000;
  // 20 ms: no hardware clock drifts this far from QPC between two packets, and
  // WAV splits its own clock map at the same distance. A usable QPC that is this
  // far ahead of where the sample clock says the packet starts is a hole in the
  // capture, not drift. It is also the widest disagreement drift correction
  // will follow.
  static constexpr std::uint64_t hole_evidence_ticks=200000;
  // 1000 ppm (1 ms per second): crystal clocks differ from QPC by tens to a few
  // hundred ppm. Correcting at most this much per packet follows any real
  // device without a step in the audio, and a wrong reference moves the end of
  // a packet by at most 10 us per 10 ms.
  static constexpr std::uint64_t max_slew_ppm=1000;
  // 100 packets (about 1 s at 10 ms): how many packets are judged together before a
  // raw QPC is trusted again, and how long it must stay within 20 ms before the
  // sample clock is pulled toward it.
  static constexpr unsigned requalify_packets=100;
  // The slew follows an average of the QPC's offset, not the offset of one packet:
  // a packet's QPC jitters by up to a few ms around where the samples say it is, and
  // following that would turn the jitter into a time-stretch of the audio (3 kHz at
  // +-1 ms: 18 dB signal-to-noise instead of 90). An average over 32 packets (about
  // 0.3 s) is 8 times less noisy than a packet and still faster than any drift.
  static constexpr unsigned offset_average_packets=32;
  // The average must leave +-0.5 ms (a quarter of the jitter tolerance) before the
  // clock starts to follow the QPC, and is followed until it is back within 0.25 ms.
  // Jitter alone, even at the full +-2 ms tolerance, averages to well below that, so
  // it never moves the clock; a drift of 100 ppm is 1 us per packet and crosses it
  // after 5 s, and is then followed at up to 1000 ppm.
  static constexpr std::int64_t slew_start_ticks=jitter_tolerance_ticks/4,slew_stop_ticks=jitter_tolerance_ticks/8;
  explicit PacketClock(std::size_t capacity=bounded_capacity,std::uint32_t rate=48000):capacity_(capacity),rate_(rate) {
    if(!capacity_||capacity_>recording_capacity||rate_<8000||rate_>384000)throw std::invalid_argument("invalid recording clock capacity");
  }
  std::vector<ClockPart> parts;
  std::uint64_t boundary_adjustments=0, max_boundary_adjustment_ticks=0;
  std::uint64_t equal_timestamps=0, reversed_timestamps=0, timestamp_errors=0,
    device_fallbacks=0, frame_fallbacks=0, estimated_packets=0, stream_epoch=0;
  std::uint64_t frontier_rebases=0,max_frontier_adjustment_ticks=0;
  std::uint64_t host_rebases=0,max_host_adjustment_ticks=0;
  // Holes the clock kept instead of closing them with the sample count, how
  // many of them were sized from arrival times, and how often a raw QPC that
  // had been distrusted was trusted again.
  std::uint64_t hole_count=0,hole_ticks=0,envelope_holes=0,requalified_to_raw=0;
  // Largest single correction (100 ns) a packet's end took toward the reference.
  std::uint64_t max_slew_ticks=0,slewed_packets=0,slew_total_ticks=0;
  // What decided the latest packet's time: the device's QPC, host arrival
  // times, or only the sample count.
  const char* reference_source="none";
  // How far the device's QPC was from where the sample count put the packet
  // (|QPC - end of the previous packet|, 100 ns), over packets with a usable QPC
  // and neither a discontinuity nor a hole: the largest, the sum for a mean, and how
  // often it exceeded the 2 ms jitter tolerance. It tells how much a real device
  // jitters, which the thresholds above were chosen without.
  std::uint64_t offset_samples=0,offset_abs_sum=0,offset_abs_max=0,offset_beyond_tolerance=0;

  // Device positions are correlated only within one uninterrupted stream.
  // A raw QPC that breaks the order puts the clock into estimated mode: the
  // sample count carries it, and holes are still kept from usable evidence.
  // Estimated mode ends when the QPC agrees again, or at the next reopen.
  void begin_stream(bool matching_position_rate=true){
    have_observation_=false;estimated_=false;host_rebased_=false;remainder_=0;matching_position_rate_=matching_position_rate;
    reset_offset_filter();envelope_.reset();++stream_epoch;
  }
  void resume_after_loss(){begin_stream(matching_position_rate_);}
  PacketTime observe(std::uint32_t frames,std::uint64_t raw,
                     std::uint64_t position,std::uint32_t flags,std::uint64_t arrival,
                     std::uint64_t minimum_start=0,bool preserve_late_time=false) {
    const bool discontinuity=(flags&1)!=0, timestamp_error=(flags&4)!=0;
    const bool equal=have_observation_&&raw==previous_raw_;
    const bool reversed=have_observation_&&raw<previous_raw_;
    equal_timestamps+=equal;reversed_timestamps+=reversed;timestamp_errors+=timestamp_error;
    // Converted WASAPI packets may overlap even while their starts increase.
    // A raw segment can be sealed in the middle of such a packet, so later
    // timestamps must never move behind its already committed fragment. Within
    // the jitter tolerance the packet simply continues from the previous end.
    const bool overlap=have_observation_&&raw+jitter_tolerance_ticks<previous_end_;
    // A reopened endpoint can retain a monotone timestamp from before its
    // disconnection. It cannot place new PCM behind an already emitted WAV.
    // Establish one estimated clock for the new stream, retaining every frame.
    const bool behind_frontier=!have_observation_&&raw<minimum_start;
    // GetBuffer 直後の到着時刻で比較する。DSP キューでの待ち時間は含まれない。
    // パケット長と通常の取得遅延を許容し、大幅に古い別の時計を検出する。
    const auto duration=std::uint64_t(frames)*10000000/rate_;
    const auto host_start=arrival>=duration?arrival-duration:0;
    const bool future=raw>arrival;
    // A QPC from another clock base is older than the host by far on every
    // packet and disagrees with the samples already saved. One that continues
    // where the samples end is only delivered late, however late (PC audio held
    // up for more than 5 s by a starved capture thread): its time is right and
    // must not be replaced by the arrival time.
    const bool stale=raw&&!timestamp_error&&raw<host_start&&host_start-raw>max_host_lag_ticks
      &&(!have_observation_||(raw>previous_end_?raw-previous_end_:previous_end_-raw)>hole_evidence_ticks);
    const bool overlaps_saved=!have_observation_&&!parts.empty()&&raw<parts.back().last_end;
    const bool unusable=timestamp_error||!raw||equal||reversed||overlap||future||behind_frontier
      ||stale||overlaps_saved;
    const char* reason=timestamp_error?"timestamp_error":!raw?"zero_timestamp":equal?"equal_timestamp":reversed?"reversed_timestamp":
      future?"future_timestamp":!host_rebased_&&stale?"stale_timestamp":overlap?"overlapping_timestamp":
      behind_frontier?"stream_restart_behind_wav_frontier":overlaps_saved?"stream_restart_overlap":"none";
    const bool entering=unusable&&!estimated_;estimated_|=unusable;
    // A QPC that is in order and plausible, whatever the sample clock says.
    const bool raw_ok=have_observation_&&!timestamp_error&&raw&&!future&&!stale&&!equal&&!reversed;
    // Where the QPC puts this packet relative to where the sample clock does.
    const std::int64_t offset=raw_ok?std::int64_t(raw)-std::int64_t(previous_end_):0;
    std::uint64_t time=raw;
    bool recovered_gap=false,hole=false;
    const char* source="wasapi_qpc";
    if(estimated_) {
      ++estimated_packets;
      if(have_observation_) {
        time=previous_end_;
        const bool raw_hole=raw_ok&&offset>std::int64_t(jitter_tolerance_ticks)
          &&(discontinuity||offset>=std::int64_t(hole_evidence_ticks));
        if(raw_hole) {
          // The device clock says capture resumed later than the samples run.
          // Keep that time: closing the hole would shift every later sample of
          // this input earlier than the other input's.
          time=raw;hole=true;recovered_gap=true;
          if(std::string_view(reason)=="none")reason="capture_hole_retained";
        } else if(matching_position_rate_&&!discontinuity&&position>=previous_position_
          &&position-previous_position_>=previous_frames_) {
          const auto missing=position-previous_position_-previous_frames_;
          // A corrupted device counter must not generate an unbounded gap.
          // Larger/unknown gaps remain explicitly estimated in diagnostics.
          if(missing<=std::uint64_t(rate_)*60
            &&missing*10000000/rate_<=std::max(arrival,previous_end_)-previous_end_) {
            time=add(time,frame_ticks(missing));recovered_gap=missing!=0;source="device_position";
          } else {source="sample_count";reason="device_position_jump";}
        } else {
          source="sample_count";if(std::string_view(reason)=="none")reason="device_position_uncorrelated";
          // No usable QPC and no device position: only host arrival times tell
          // how long capture was interrupted. A packet is never early, so the
          // steady delivery latency is the lowest lag of the last ~10 s.
          const auto floor=envelope_.floor();
          if(discontinuity&&!raw_ok&&floor) {
            const auto lag=std::int64_t(host_start)-std::int64_t(previous_end_);
            const auto extra=lag-*floor;
            if(extra>std::int64_t(jitter_tolerance_ticks)) {
              time=add(previous_end_,std::uint64_t(extra));hole=true;recovered_gap=true;source="arrival_envelope";
              ++envelope_holes;envelope_.reset();
              if(std::string_view(reason)=="device_position_uncorrelated")reason="capture_hole_from_arrival";
            }
          }
        }
      } else {
        time=host_start;
        if(!parts.empty())time=std::max(time,parts.back().last_end);
        source="host_arrival";
      }
    } else if(have_observation_) {
      // The QPC is in order and plausible (an overlap beyond the tolerance would have
      // made it unusable above). Within the tolerance, on either side, the packet
      // continues from the previous end as the sample count says: the QPC's few
      // hundred microseconds of jitter must not become a time-stretch of the audio
      // (the converter treats a start that differs from the previous end as one). A
      // QPC further ahead is a hole when the device says so (a discontinuity, or 20 ms)
      // and keeps its own time; otherwise it is followed slowly by the slew below.
      const bool raw_hole=offset>std::int64_t(jitter_tolerance_ticks)
        &&(discontinuity||offset>=std::int64_t(hole_evidence_ticks));
      if(!raw_hole)time=previous_end_;
    }
    if(hole){++hole_count;hole_ticks+=time-previous_end_;}
    // 既存のサンプル時計がホストと揃っていれば、壊れた生 QPC を無視するだけでよい。
    // 基準も遅れている場合は一度だけ合わせ、以降はパケット到着の揺れを取り込まない。
    const auto before_host_rebase=have_observation_?time:raw;
    const auto host_adjustment=stale&&!host_rebased_&&before_host_rebase<host_start
      &&host_start-before_host_rebase>max_host_lag_ticks?host_start-before_host_rebase:0;
    const auto host_rebase_gap=host_adjustment&&have_observation_?host_start-previous_end_:0;
    if(host_adjustment){
      time=std::max(time,host_start);
      remainder_=0;host_rebased_=true;source="host_arrival";
      ++host_rebases;max_host_adjustment_ticks=std::max(max_host_adjustment_ticks,host_adjustment);
    }else if(estimated_&&have_observation_){
      device_fallbacks+=std::string_view(source)=="device_position";
      frame_fallbacks+=std::string_view(source)=="sample_count";
    }
    // A Bluetooth profile can resume on the same native stream after silence
    // with a discontinuity and an unusable device counter. The sample-clock
    // fallback then lags WAV output from the other lane. Rebase this complete
    // packet once, and carry the corrected end into subsequent observations.
    const auto before_frontier=time;
    // 信頼できる WASAPI 時刻を残し、ミキサーで出力済みの範囲だけを除く。
    // A live WAV (preserve_late_time) never shifts a packet: PCM that arrives
    // after its time was already passed is trimmed where it overlaps and the
    // rest stays at its own time, so one late packet cannot move every later
    // sample of the input.
    const auto frontier_adjustment=time<minimum_start&&!preserve_late_time?minimum_start-time:0;
    if(frontier_adjustment){
      if(!estimated_)++estimated_packets;
      estimated_=true;time=minimum_start;++frontier_rebases;
      max_frontier_adjustment_ticks=std::max(max_frontier_adjustment_ticks,frontier_adjustment);
    }
    // Follow the QPC slowly, by its average offset, whether the clock is estimated or
    // not, and judge in estimated mode whether it can be trusted again.
    std::int64_t slew=0;
    if(have_observation_&&raw_ok&&!hole&&!discontinuity&&!frontier_adjustment&&!host_adjustment&&time==previous_end_) {
      const auto distance=offset<0?std::uint64_t(-offset):std::uint64_t(offset);
      if(distance<hole_evidence_ticks) {
        ++offset_samples;offset_abs_sum+=distance;offset_abs_max=std::max(offset_abs_max,distance);
        offset_beyond_tolerance+=distance>jitter_tolerance_ticks;
      }
      if(!mean_valid_){mean_offset_=offset;mean_valid_=true;}
      else mean_offset_+=(offset-mean_offset_)/std::int64_t(offset_average_packets);
      window_[window_next_]=offset;window_next_=(window_next_+1)%requalify_packets;
      window_count_=std::min<unsigned>(window_count_+1,requalify_packets);
      drift_run_=distance<=hole_evidence_ticks?drift_run_+1:0;
      if(drift_run_>=requalify_packets) {
        const auto average=mean_offset_<0?-mean_offset_:mean_offset_;
        if(average>slew_start_ticks)slewing_=true;
        else if(average<=slew_stop_ticks)slewing_=false;
        if(slewing_) {
          const auto cap=std::int64_t(std::max<std::uint64_t>(1,duration*max_slew_ppm/1000000));
          slew=std::clamp(mean_offset_,-cap,cap);
        }
      } else slewing_=false;
    } else reset_offset_filter();
    auto end=add(time,frame_ticks(frames));
    if(slew>0)end=add(end,std::uint64_t(slew));
    else if(slew<0&&end-time>std::uint64_t(-slew))end-=std::uint64_t(-slew);
    else slew=0;
    if(slew){const auto amount=std::uint64_t(slew<0?-slew:slew);++slewed_packets;slew_total_ticks+=amount;max_slew_ticks=std::max(max_slew_ticks,amount);}
    if(estimated_&&trustworthy()) {
      estimated_=false;++requalified_to_raw;reset_offset_filter();
    }
    if(!discontinuity&&!host_adjustment&&!frontier_adjustment&&time<=host_start)envelope_.add(std::int64_t(host_start)-std::int64_t(time));
    reference_source=source;
    previous_raw_=raw;previous_position_=position;previous_frames_=frames;
    previous_end_=end;have_observation_=true;
    return {time,end,source,reason,entering||recovered_gap||host_adjustment!=0||frontier_adjustment!=0||(!estimated_&&discontinuity),
      frontier_adjustment,before_frontier,host_adjustment?"host_clock_rebased":frontier_adjustment?"wav_frontier_rebased":"none",
      host_adjustment,before_host_rebase,host_rebase_gap,hole,slew};
  }

  void append(std::uint64_t first_frame, std::uint32_t frames,
              std::uint64_t time, bool discontinuity, std::uint64_t measured_end=0) {
    if(!frames)return;
    if(have_packet_ && time<=last_packet_start_)
      throw std::runtime_error("recording packet start timestamp reversed");
    const auto end=measured_end?measured_end:time+std::uint64_t(frames)*10000000/rate_;
    if(end<=time)throw std::runtime_error("recording clock overflow");
    const bool boundary=parts.empty()||discontinuity||time>parts.back().last_end+200000;
    if(boundary) {
      if(parts.size()>=capacity_)throw std::runtime_error("too many recording clock discontinuities");
      if(!parts.empty()&&time<parts.back().last_end) {
        // Close the preceding affine map at the newly observed first frame.
        // This retains every captured sample, introduces no overlap or invented
        // silence, and leaves positive gaps intact. Reject an implausible fit.
        const auto& previous=parts.back();
        const auto duration=time-previous.start;
        const auto nominal=static_cast<long double>(previous.frames)*10000000/rate_;
        if(!duration||nominal>static_cast<long double>(duration)*64
          ||static_cast<long double>(duration)>nominal*64)
          throw std::runtime_error("recording clock boundary cannot map captured frames");
        const auto adjustment=previous.last_end-time;
        ++boundary_adjustments;
        max_boundary_adjustment_ticks=std::max(max_boundary_adjustment_ticks,adjustment);
        parts.back().last_end=time;
      }
      parts.push_back({first_frame,0,time,end});
    }
    parts.back().frames+=frames;
    parts.back().last_end=end;
    last_packet_start_=time;
    have_packet_=true;
  }
 private:
  static constexpr std::uint64_t max_host_lag_ticks=5*10000000ULL;
  std::size_t capacity_;
  std::uint32_t rate_;
  bool have_packet_=false;
  std::uint64_t last_packet_start_=0;
  bool have_observation_=false,estimated_=false,host_rebased_=false,matching_position_rate_=true;
  std::uint64_t previous_raw_=0,previous_position_=0,previous_frames_=0,previous_end_=0,remainder_=0;
  unsigned drift_run_=0,window_next_=0,window_count_=0;
  bool slewing_=false,mean_valid_=false;
  std::int64_t mean_offset_=0;
  std::array<std::int64_t,requalify_packets> window_{};
  LagEnvelope envelope_;
  void reset_offset_filter(){drift_run_=window_count_=window_next_=0;slewing_=mean_valid_=false;mean_offset_=0;}
  // Whether the raw QPC can be trusted again, judged on the last 100 packets that
  // had one. The old rule (all 100 within 2 ms of the sample clock) was never met by a
  // device whose QPC jitters by more than that on even one packet in a hundred, and a
  // single outlier restarts the count, so such a device stayed estimated for good. What
  // matters is (a) the middle of the offsets is within the tolerance: the QPC and the
  // sample clock agree on where the packets are, jitter aside; and (b) the lower
  // envelope is not beyond it: a QPC that is behind the samples by more than the
  // tolerance makes the packet an overlap, which would send the clock back to
  // estimated mode on the next packet. Late-side outliers cannot do that (they are
  // followed slowly or are holes), so they do not count against it.
  bool trustworthy()const{
    if(window_count_<requalify_packets)return false;
    auto sorted=window_;
    const auto tolerance=std::int64_t(jitter_tolerance_ticks);
    std::nth_element(sorted.begin(),sorted.begin()+requalify_packets/2,sorted.end());
    const auto median=sorted[requalify_packets/2];
    const auto lowest=*std::min_element(window_.begin(),window_.end());
    return median>=-tolerance&&median<=tolerance&&lowest>=-tolerance;
  }
  static std::uint64_t add(std::uint64_t a,std::uint64_t b) {
    if(b>std::numeric_limits<std::uint64_t>::max()-a)throw std::runtime_error("recording clock overflow");
    return a+b;
  }
  std::uint64_t frame_ticks(std::uint64_t frames) {
    if(frames>(std::numeric_limits<std::uint64_t>::max()-remainder_)/10000000)
      throw std::runtime_error("recording frame clock overflow");
    const auto numerator=frames*10000000+remainder_;
    remainder_=numerator%rate_;return numerator/rate_;
  }
};
} // namespace product
