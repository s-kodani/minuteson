#pragma once
#include "packet_queue.h"
#include <array>
#include <cmath>
#include <limits>
#include <map>

namespace product {
// A cursor belongs to one endpoint/epoch. Clock corrections move whole
// packets; they never shorten PCM or reapply an adjustment to every packet.
struct EndpointCursor {
  std::string endpoint_uid;
  std::optional<std::uint64_t> next;
  std::uint64_t correction=0,last_arrival=0;
  bool estimated=false;
  // The connection is being closed and only its tail is still delivered.
  bool retiring=false;
  std::uint64_t safe_through(std::uint64_t now,std::uint64_t through)const {
    // Endpoint capacity (500 ms) plus the alignment window. Idle endpoints do
    // not hold an active output indefinitely; returning PCM is preserved below.
    if(next&&(now<=last_arrival||now-last_arrival<=7500000))return std::min(through,*next);
    return through;
  }
};

class EndpointMixer {
 public:
  explicit EndpointMixer(bool ordered_capture=false):ordered_capture_(ordered_capture){}
  static constexpr std::uint64_t block_frames=480,max_blocks=100;
  static inline const std::uint64_t latency_frames=mon_capture_limit(MonLimitMixLatencyNanoseconds)*48000/1000000000;
  static std::uint64_t frame_at(std::uint64_t ticks){return ticks/10000000*48000+(ticks%10000000*48000+5000000)/10000000;}
  static std::uint64_t ticks_at(std::uint64_t frame){return frame/48000*10000000+(frame%48000*10000000+47999)/48000;}
  struct AddResult {std::uint32_t accepted=0,discarded=0;bool adjusted=false,pressure=false;};
  const AlignmentDiagnostics& diagnostics()const{return diagnostics_;}
  std::size_t pending_blocks()const{return blocks_.size();}
  // flush() can retain a partial block or a peer's buffered audio. Neither an
  // empty output FIFO nor wall time is permission to advance over that PCM.
  std::uint64_t observed_through(std::uint64_t through){
    const auto safe=blocks_.empty()?through:std::min(through,blocks_.begin()->first);
    // The consumer can seal an empty interval after this FIFO observation.
    // A returning endpoint must stay beyond it even when no nonempty block
    // was emitted here, so sealed_ alone is not the complete output frontier.
    published_through_=std::max(published_through_,safe);
    return published_through_;
  }

  template<class Emit>AddResult add(EndpointCursor& source,std::uint64_t first,
      std::uint32_t frames,const float* samples,std::uint32_t flags,std::uint64_t arrival,Emit emit){
    AddResult result;
    if(!frames)return result;
    if(frames>48000||first>std::numeric_limits<std::uint64_t>::max()-frames)
      throw InputDataFault("invalid endpoint packet geometry");
    const bool silent=(flags&2)!=0;
    require_input_pcm(samples,frames,2,silent);
    auto mapped=checked_add(first,source.correction);
    if(source.next){
      const auto distance=mapped>*source.next?mapped-*source.next:*source.next-mapped;
      if(distance<=1)mapped=*source.next;
    }
    bool late_noted=false,overlap_noted=false;
    auto note_late=[&](std::uint64_t count){
      if(!late_noted)++diagnostics_.late_packets;
      diagnostics_.late_frames+=count;
      late_noted=true;
    };
    auto advance=[&](std::uint64_t floor,std::uint32_t consumed){
      const auto current=checked_add(mapped,consumed);
      if(current>=floor)return;
      const auto adjustment=floor-current;
      const auto published=std::max(sealed_,published_through_);
      if(current<published)note_late(std::min<std::uint64_t>(frames-consumed,published-current));
      // Rebase the complete newly received packet; never rewrite committed
      // output or discard its late prefix. Retain the correction for this
      // native connection so subsequent packets keep their relative clock.
      mapped=checked_add(mapped,adjustment);
      source.correction=checked_add(source.correction,adjustment);source.estimated=true;
      diagnostics_.clock_adjustment_frames+=adjustment;
      diagnostics_.loss(checked_add(first,consumed),frames-consumed,"clock_rebased",floor);
      result.adjusted=true;
    };
    while(result.accepted+result.discarded<frames){
      auto consumed=result.accepted+result.discarded;
      const auto current=checked_add(mapped,consumed);
      // 圧迫で確定した範囲に重なる分だけを切り、後続 PCM の時刻を保つ。
      if(current<pressure_through_){
        const auto skipped=static_cast<std::uint32_t>(std::min<std::uint64_t>(frames-consumed,pressure_through_-current));
        note_late(skipped);
        diagnostics_.discarded_frames+=skipped;
        diagnostics_.loss(checked_add(first,consumed),skipped,"alignment_pressure_overlap",current,source.endpoint_uid);
        result.discarded+=skipped;
        consumed+=skipped;
        if(consumed==frames)break;
      }
      // A packet of a connection that already delivered PCM, arriving after its time
      // was sealed or advanced over (a stalled capture thread, an unreadable meter, a
      // silence the endpoint's playback later contradicted): what overlaps the passed
      // time is dropped and counted, and the rest keeps its own time. Moving the whole
      // packet later would put real audio, and every later packet of the connection,
      // at a time it never had. A new connection (no cursor position yet) still has its
      // clock placed after the frontier by advance() below, and so has the tail of a
      // connection that is being closed (nothing follows it, so a shift cannot spread).
      if(source.next&&!source.retiring){
        const auto passed=std::max(sealed_,published_through_);
        if(const auto now_at=checked_add(mapped,consumed);now_at<passed){
          const auto skipped=static_cast<std::uint32_t>(std::min<std::uint64_t>(frames-consumed,passed-now_at));
          if(!overlap_noted)++diagnostics_.late_overlap_packets;
          overlap_noted=true;
          note_late(skipped);
          diagnostics_.late_overlap_frames+=skipped;
          diagnostics_.loss(checked_add(first,consumed),skipped,"late_overlap",now_at,source.endpoint_uid);
          result.discarded+=skipped;
          consumed+=skipped;
          if(consumed==frames)break;
        }
      }
      advance(std::max({sealed_,published_through_,source.next.value_or(0)}),consumed);
      checked_add(mapped,frames);
      const auto frame=checked_add(mapped,consumed),base=frame/block_frames*block_frames;
      if(!blocks_.count(base)&&blocks_.size()>=max_blocks){
        // 上限では、保留中の最古ブロックを既存の出力キューへ送る。
        diagnostics_.capacity_frames+=frames-consumed;
        ++diagnostics_.pressure_flushes;result.pressure=true;
        emit_first(arrival,emit);
        if(ordered_capture_)pressure_through_=sealed_;
        continue;
      }
      auto& block=blocks_[base];block.flags|=(flags&~2u)|(source.estimated?4u:0u);
      const auto index=frame-base,count=std::min<std::uint64_t>(frames-consumed,block_frames-index);
      for(std::uint64_t i=0;i<count;++i){
        block.covered[index+i]=true;
        if(!silent)for(unsigned channel=0;channel<2;++channel)
          block.samples[(index+i)*2+channel]+=samples[(consumed+i)*2+channel];
      }
      result.accepted+=static_cast<std::uint32_t>(count);
    }
    source.next=std::max(source.next.value_or(0),checked_add(mapped,frames));source.last_arrival=arrival;
    if(result.adjusted){++diagnostics_.retimed_packets;diagnostics_.retimed_frames+=result.accepted;}
    return result;
  }
  template<class Emit>void flush(std::uint64_t through,std::uint64_t arrival,Emit emit){
    while(!blocks_.empty()&&blocks_.begin()->first+block_frames<=through)emit_first(arrival,emit);
  }
 private:
  struct Block {std::array<float,block_frames*2> samples{};std::array<bool,block_frames> covered{};std::uint32_t flags=0;};
  std::map<std::uint64_t,Block> blocks_;
  std::uint64_t sealed_=0;
  std::uint64_t published_through_=0;
  std::uint64_t pressure_through_=0;
  AlignmentDiagnostics diagnostics_;
  bool ordered_capture_=false;
  static std::uint64_t checked_add(std::uint64_t a,std::uint64_t b){
    if(b>std::numeric_limits<std::uint64_t>::max()-a)throw std::runtime_error("endpoint clock overflow");
    return a+b;
  }
  template<class Emit>void emit_first(std::uint64_t arrival,Emit emit){
    auto it=blocks_.begin();const auto base=it->first;auto& block=it->second;
    for(std::uint32_t first=0;first<block_frames;){
      if(!block.covered[first]){++first;continue;}
      auto end=first+1;while(end<block_frames&&block.covered[end])++end;
      CapturePacket packet;packet.frames=end-first;packet.time=ticks_at(base+first);
      packet.position=base+first;packet.arrival=arrival;packet.flags=block.flags;
      bool silent=true;packet.samples.reserve(packet.frames*2);
      for(auto i=first*2;i<end*2;++i){
        const auto sample=std::clamp(block.samples[i],-1.0f,1.0f);
        packet.samples.push_back(sample);silent&=sample==0;
      }
      if(silent){packet.flags|=2;packet.samples.clear();}
      emit(std::move(packet));first=end;
    }
    sealed_=checked_add(base,block_frames);blocks_.erase(it);
  }
};
} // namespace product
