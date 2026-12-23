#include "synthetic_driver.h"
#include "packet_clock.h"
#include <stdexcept>

void require(bool condition){if(!condition)throw std::runtime_error("synthetic driver contract differs");}

int main(){
  using namespace mon::capture;
  constexpr std::uint64_t start=10000000;
  SyntheticDriver recovery({"input-recovery"});
  unsigned mic_losses=0,mic_connections=0,system_losses=0,system_connections=0;
  for(std::uint64_t i=0;i<500;++i){
    require(!recovery.finished());
    const auto packet=recovery.next(start,0);
    require(packet.time==start+i*100000&&packet.position==i*480&&packet.frames==480);
    require(packet.arrival==start+(i+1)*100000);
    require(recovery.nominal_arrival(start)==packet.arrival);
    if(packet.microphone_lost){require(i==25);++mic_losses;}
    if(packet.microphone_connected){require(i==60);++mic_connections;}
    if(packet.system_lost){require(i==80);++system_losses;}
    if(packet.system_connected){require(i==120);++system_connections;}
  }
  require(recovery.finished()&&mic_losses==1&&mic_connections==1&&system_losses==1&&system_connections==1);
  // The strict frame-count scenario must not depend on how long the control thread took.
  SyntheticDriver prompt({"endpoint-continuity"}),slow({"endpoint-continuity"});
  for(std::uint64_t i=0;i<500;++i)
    require(prompt.next(start,0).arrival==slow.next(start,start+600000000ULL).arrival);
  SyntheticDriver switches({"device-switch-stop"});
  unsigned losses=0,connections=0;
  for(std::uint64_t i=0;i<500;++i){
    const auto packet=switches.next(start,0);
    require(packet.microphone_lost==packet.system_lost&&packet.microphone_connected==packet.system_connected);
    if(packet.microphone_lost){require(i==25||i==80);++losses;}
    if(packet.microphone_connected){require(i==60||i==499);++connections;}
  }
  require(switches.finished()&&losses==2&&connections==2);
  SyntheticDriver only({"system-only"});
  require(only.next(start,0).microphone_lost&&!only.next(start,0).microphone_lost);
  SyntheticDriver cases({"",false,true});
  for(unsigned i=0;i<8;++i){const auto packet=cases.next(start,0);
    if(i==1)require(packet.time==start);
    if(i==2)require(packet.time==start-100);
    if(i==3)require(packet.time==0&&(packet.flags&4));
    if(i==4)require(packet.position==0&&(packet.flags&1));
    if(i==7)require(packet.position==2400);
  }
  // The skipped 20 ms must reach the clock as a gap (70-90 ms) however fast the
  // control thread turns: ahead of the cadence (now=0), or one default Windows
  // timer tick (15.625 ms) per turn. It used to depend on the turns (#460).
  for(const std::uint64_t turn:{std::uint64_t(0),std::uint64_t(156250)}){
    SyntheticDriver driver({"",false,true});
    product::PacketClock clock;
    std::uint64_t frame=0;
    for(unsigned i=0;i<8;++i){
      const auto packet=driver.next(start,turn?start+(i+1)*turn:0);
      if(!turn)require(driver.nominal_arrival(start)==packet.arrival);
      const auto mapped=clock.observe(packet.frames,packet.time,packet.position,packet.flags,packet.arrival);
      clock.append(frame,packet.frames,mapped.start,mapped.boundary);frame+=packet.frames;
    }
    const auto& parts=clock.parts;
    require(parts.size()>=2&&parts.back().start==start+900000&&parts[parts.size()-2].last_end==start+700000);
  }
  SyntheticDriver resampling({"",false,false,true});
  resampling.next(start,0);const auto resampled=resampling.next(start,0);
  require(resampled.time==start+75000&&resampled.position==160&&resampled.frames==479);
  SyntheticDriver drift({"",true,false,false,true});
  drift.next(start,0);const auto overlap=drift.next(start,0);
  // The overlap (5 ms, beyond the clock's 2 ms jitter tolerance) and the drift (1 us per packet) add up independently.
  require(overlap.time==start+100000-50000+10&&overlap.flags==1);
}
