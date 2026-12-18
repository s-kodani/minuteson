// Virtual-time tests of how PacketClock treats the drift of a device's QPC in the
// normal (not estimated) mode, and of the way back from estimated mode. The packets
// are synthetic: no device, no real time. (How the jitter sounds after conversion is
// tested in live_wav_tests.cpp, through the converter and the mix.)
#include "packet_clock.h"
#include <iostream>
#include <string>

void require(bool condition,const std::string& message){if(!condition)throw std::runtime_error(message);}

namespace {
constexpr std::uint64_t origin=100000000,packet_ticks=100000,tolerance=product::PacketClock::jitter_tolerance_ticks;
// A small deterministic generator, so a failure reproduces exactly.
struct Random {
  std::uint64_t state=0x9E3779B97F4A7C15ULL;
  std::uint64_t next(){state^=state<<13;state^=state>>7;state^=state<<17;return state;}
  // Uniform in [-limit, +limit].
  std::int64_t within(std::int64_t limit){return limit?std::int64_t(next()%std::uint64_t(2*limit+1))-limit:0;}
};

// One 10 ms packet of a device whose QPC is `raw`. Nothing on the host side is late.
product::PacketTime observe(product::PacketClock& clock,std::uint64_t index,std::uint64_t raw,std::uint32_t flags=0){
  return clock.observe(480,raw,index*480,flags,origin+(index+1)*packet_ticks+10000);
}

// Intent: a real device's sample clock differs from QPC by a steady amount (100 ppm
// here, both ways, with jitter on top). The clock follows it with the slow correction,
// so the packets stay within the tolerance of the QPC for as long as the recording
// runs (an hour), and the position of this input relative to another one that is
// exactly on the QPC stays within a few milliseconds.
void drift_is_followed_and_never_accumulates(){
  for(const std::int64_t ppm:{100,-100,300}){
    for(const std::int64_t jitter:{0,10000}){
      product::PacketClock clock(product::PacketClock::recording_capacity);
      Random random;
      constexpr std::uint64_t packets=360000;
      std::uint64_t worst=0;
      // The QPC runs `ppm` faster than the sample count: the device delivers 480 frames
      // per 10 ms * (1 + ppm / 1e6) of QPC time.
      for(std::uint64_t index=0;index<packets;++index){
        const auto ideal=std::int64_t(origin)+std::int64_t(index)*std::int64_t(packet_ticks)
          +std::int64_t(index)*std::int64_t(packet_ticks)*ppm/1000000;
        const auto raw=std::uint64_t(ideal+random.within(jitter));
        const auto mapped=clock.observe(480,raw,index*480,0,raw+packet_ticks+10000);
        if(index<1000)continue;
        const auto difference=mapped.start>raw?mapped.start-raw:raw-mapped.start;
        worst=std::max(worst,difference);
      }
      const auto label="drift "+std::to_string(ppm)+" ppm, jitter +-"+std::to_string(jitter/10)+" us: ";
      require(clock.estimated_packets==0,label+"the clock went to estimated mode");
      require(worst<=3*tolerance/2,label+"the packet time was "+std::to_string(worst/10)+" us from the QPC after an hour at worst");
      require(clock.max_slew_ticks<=packet_ticks/1000,label+"a correction exceeded 1000 ppm of a packet");
      require(clock.slewed_packets>0,label+"the drift was never followed");
    }
  }
}

// Intent: a device whose QPC jitters (here +-1 ms, with a 5 ms late outlier now and then)
// must be able to leave estimated mode. The old rule needed 100 packets in a row within
// 2 ms, so the outliers kept it estimated for good; now the middle of the offsets and
// their lower side decide.
void estimated_mode_is_left_when_the_qpc_is_trustworthy(bool outliers){
  product::PacketClock clock(product::PacketClock::recording_capacity);
  Random random;
  std::uint64_t index=0;
  for(;index<5;++index)observe(clock,index,origin+index*packet_ticks);
  // An equal timestamp is unusable and puts the clock into estimated mode.
  observe(clock,index,origin+(index-1)*packet_ticks);++index;
  require(clock.estimated_packets>0,"the fault did not make the clock estimated");
  for(unsigned n=0;n<400;++n,++index){
    auto offset=random.within(10000);
    if(outliers&&n%30==15)offset=50000;
    observe(clock,index,std::uint64_t(std::int64_t(origin+index*packet_ticks)+offset));
  }
  const auto estimated_before=clock.estimated_packets;
  for(unsigned n=0;n<50;++n,++index)observe(clock,index,origin+index*packet_ticks+std::uint64_t(random.within(10000)+10000));
  require(clock.requalified_to_raw==1,"the clock did not return to the QPC");
  require(clock.estimated_packets==estimated_before,"the clock became estimated again");
}

// Intent: a QPC that is behind the samples by more than the tolerance would make every
// next packet an overlap. Returning to it then would only bounce the clock back into
// estimated mode, so a lower envelope beyond the tolerance keeps it estimated.
void estimated_mode_is_kept_while_the_qpc_overlaps(){
  product::PacketClock clock(product::PacketClock::recording_capacity);
  Random random;
  std::uint64_t index=0;
  for(;index<5;++index)observe(clock,index,origin+index*packet_ticks);
  observe(clock,index,origin+(index-1)*packet_ticks);++index;
  for(unsigned n=0;n<600;++n,++index)observe(clock,index,std::uint64_t(std::int64_t(origin+index*packet_ticks)+random.within(40000)));
  require(clock.requalified_to_raw==0,"a QPC that overlaps by up to 4 ms was trusted");
}

// The statistics that tell how much a real device jitters.
void offset_statistics_count_what_was_measured(){
  // The QPC ahead by 0.5 ms, behind by 1 ms (both within the tolerance), then ahead by
  // 5 ms (beyond it): offsets are measured against the previous packet's end.
  product::PacketClock measured(product::PacketClock::recording_capacity);
  const auto first=measured.observe(480,origin,0,0,origin+packet_ticks);
  auto end=first.end;
  std::uint64_t position=480;
  for(const std::int64_t offset:{5000,-10000,50000}){
    const auto raw=std::uint64_t(std::int64_t(end)+offset);
    const auto mapped=measured.observe(480,raw,position,0,raw+packet_ticks+10000);position+=480;end=mapped.end;
  }
  require(measured.offset_samples==3,"measured packets: "+std::to_string(measured.offset_samples));
  require(measured.offset_abs_max==50000,"largest offset: "+std::to_string(measured.offset_abs_max));
  require(measured.offset_abs_sum==65000,"summed offsets: "+std::to_string(measured.offset_abs_sum));
  require(measured.offset_beyond_tolerance==1,"offsets beyond the tolerance: "+std::to_string(measured.offset_beyond_tolerance));
}
} // namespace

int main(){
  try{
    drift_is_followed_and_never_accumulates();
    estimated_mode_is_left_when_the_qpc_is_trustworthy(false);
    estimated_mode_is_left_when_the_qpc_is_trustworthy(true);
    estimated_mode_is_kept_while_the_qpc_overlaps();
    offset_statistics_count_what_was_measured();
    std::cout<<"packet clock jitter: drift is followed for an hour, estimated mode is left and kept as intended\n";
    return 0;
  }catch(const std::exception& error){std::cerr<<error.what()<<'\n';return 1;}
}
