#pragma once
#include <algorithm>
#include <cstdint>
#include <string>
#include <utility>

namespace mon::capture {
// A driver produces the same packet metadata and loss/recovery events as an OS
// adapter. CaptureSession retains ownership of Lane, sinks and publication.
struct SyntheticOptions {
  std::string scenario;
  bool overlap=false, cases=false, resampling=false, drift=false;
};
struct SyntheticPacket {
  std::uint64_t time=0, position=0, arrival=0;
  std::uint32_t frames=480, flags=0;
  bool microphone_lost=false, microphone_connected=false;
  bool system_lost=false, system_connected=false;
};
class SyntheticDriver {
  SyntheticOptions options_;
  std::uint64_t packets_=0;
  // The clock cases skip 960 device frames (20 ms at 48 kHz) before packet 7.
  // A device that lost them delivers every later packet that much later; the
  // clock keeps a device-position gap only when the arrivals leave room for it.
  std::uint64_t skipped_ticks(std::uint64_t index)const{return options_.cases&&index>=7?200000:0;}
  std::uint64_t cadence(std::uint64_t start,std::uint64_t index)const{return start+(index+1)*100000+skipped_ticks(index);}
public:
  explicit SyntheticDriver(SyntheticOptions options):options_(std::move(options)){}
  bool finished()const{return packets_>=500;}
  // Where the 100 ms packet cadence stands after the packets issued so far. The
  // control thread's wall clock runs slower than this (a turn takes one timer
  // tick or more, not 100 ms / 10), and the capture timeline of a resampled or
  // overlapping scenario ends earlier than the cadence. Waits that compare the
  // wall clock with the timeline would then see a live input as silent.
  std::uint64_t nominal_arrival(std::uint64_t start)const{return packets_?cadence(start,packets_-1):start;}
  SyntheticPacket next(std::uint64_t start,std::uint64_t now){
    const auto index=packets_++;
    SyntheticPacket packet;
    packet.microphone_lost=(index==0&&options_.scenario=="system-only")
      ||(index==25&&options_.scenario=="input-recovery");
    packet.microphone_connected=index==60&&options_.scenario=="input-recovery";
    packet.system_lost=index==80&&options_.scenario=="input-recovery";
    packet.system_connected=index==120&&options_.scenario=="input-recovery";
    if(options_.scenario=="device-switch-stop"){
      packet.microphone_lost=packet.system_lost=index==25||index==80;
      packet.microphone_connected=packet.system_connected=index==60||index==499;
    }
    // The overlapping scenario starts every packet after the first earlier than
    // the previous one ended. The overlap must exceed the clock's jitter
    // tolerance (2 ms) to count as an anomaly rather than as conversion jitter.
    constexpr std::uint64_t overlap_ticks=50000;
    packet.time=start+index*100000-(options_.overlap&&index?overlap_ticks:0);
    if(options_.drift)packet.time+=std::min<std::uint64_t>(index,399)*10;
    packet.position=index*480;
    packet.flags=options_.overlap&&index==1?1:0;
    if(options_.resampling){packet.time=start+index*75000;packet.position=index*160;packet.frames=479;}
    if(options_.cases){
      if(index==1)packet.time=start;
      if(index==2)packet.time=start-100;
      if(index==3){packet.time=0;packet.flags|=4;}
      if(index>=4)packet.position=(index-4)*480;
      if(index==4)packet.flags|=1;
      if(index>=7)packet.position+=960;
    }
    // Synthetic clocks advance independently of scheduler latency.
    packet.arrival=std::max(now,cadence(start,index));
    if(options_.scenario=="endpoint-continuity"){
      // This scenario counts every frame, so its arrivals follow the cadence alone.
      // A control thread slower than twice the cadence would otherwise outrun the
      // timeline by more than the host's stale limit and rebase the clock, which
      // restarts the converter and adds a frame.
      packet.arrival=start+(index+1)*100000;
      // The observed 127-frame phase and a delayed/batched host read. A wall
      // clock-only flush used to cut 127 frames out of every 480-frame packet.
      packet.time+=std::uint64_t(353)*10000000/48000;
      packet.arrival=std::max(packet.arrival,packet.time+100000+2500000+std::uint64_t(127)*10000000/48000);
    }
    return packet;
  }
};
}
