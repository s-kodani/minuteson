#include "../../crates/mon-capture-ffi/include/mon_capture.h"
#include "packet_clock.h"
#include <algorithm>
#include <cstdint>
#include <iostream>
#include <stdexcept>
#include <vector>

static void require(bool value,const char* message){if(!value)throw std::runtime_error(message);}
struct Output {
  std::int64_t origin=1000000000LL;
  std::vector<std::int16_t> pcm;
  std::vector<std::uint32_t> coverage;
  static bool write(void* context,const std::int16_t* pcm,std::size_t count,std::uint64_t first,std::int64_t origin,std::uint32_t mask){
    auto& output=*static_cast<Output*>(context);
    if(first!=output.pcm.size()||origin!=output.origin)return false;
    output.pcm.insert(output.pcm.end(),pcm,pcm+count);
    output.coverage.insert(output.coverage.end(),count,mask);
    return true;
  }
};

static void disparate_wasapi_clocks_keep_live_wav_progressing(LiveMixer* mixer,unsigned switch_at){
  // マイクの診断値と同じ時刻差・デバイス位置の刻みを使う。
  // PC 音声は QA と同様、全パケットのタイムスタンプにエラーフラグを付ける。
  constexpr std::uint64_t raw_mic=773964608388,arrival=4463315295673,step=100000;
  constexpr std::uint64_t pc_qpc_lag=4463383743008ULL-4463381017084ULL;
  constexpr unsigned packets=4500;
  product::PacketClock mic,pc;
  mic.begin_stream(false);
  pc.begin_stream();
  std::vector<std::int16_t> mic_pcm(160,10000),pc_pcm(160,20000);
  Output output;
  for(unsigned packet=0;packet<packets;++packet){
    const auto observed=arrival+packet*step;
    const auto raw=packet<switch_at?observed-step:raw_mic+(packet==switch_at+1?packet-1:packet)*step;
    const auto mt=mic.observe(480,raw,10584+packet*441,0,observed);
    const auto pt=pc.observe(480,observed-pc_qpc_lag,21424228882ULL+packet*480,4,observed);
    if(!packet)output.origin=static_cast<std::int64_t>(mt.start*100);
    const auto push=[&](unsigned lane,product::PacketTime time,const auto& pcm){
      return mon_wav_mixer_push_recording(mixer,lane,1,packet+1,pcm.data(),pcm.size(),
        static_cast<std::int64_t>(time.start*100),static_cast<std::int64_t>(time.end*100),
        static_cast<std::int64_t>(observed*100));
    };
    const auto a=push(0,mt,mic_pcm),b=push(1,pt,pc_pcm);
    if(a.code==MonWavCapacity||b.code==MonWavCapacity)
      throw std::runtime_error("disparate WASAPI clocks saturated the live WAV span budget");
    require(a.code==MonWavAccepted&&b.code==MonWavAccepted,"live WAV rejected clock-mapped PCM");
    require(mon_wav_mixer_drain(mixer,static_cast<std::int64_t>(observed*100),&output,Output::write),
      "live WAV drain failed with disparate WASAPI clocks");
  }
  require(mon_wav_mixer_finish(mixer,&output,Output::write),"clock-mapped WAV could not finish");
  require(output.origin==static_cast<std::int64_t>((arrival-step)*100)&&output.pcm.size()==packets*160,
    "clock mapping changed WAV duration or host origin");
  require(std::all_of(output.pcm.begin(),output.pcm.end(),[](auto n){return n==15000;})
    &&std::all_of(output.coverage.begin(),output.coverage.end(),[](auto mask){return mask==3;}),
    "clock-mapped WAV lost simultaneous input coverage");
  require(mic.host_rebases==(switch_at==0?1:0)&&pc.timestamp_errors==packets,
    "stream clock reset reapplied a host anchor or lost the PC timestamp errors");
}

static void waveform_snapshot_through_ffi(){
  auto* mixer=mon_wav_mixer_new();require(mixer,"waveform mixer unavailable");
  struct Free {LiveMixer* value;~Free(){mon_wav_mixer_free(value);}} free{mixer};
  MonWaveformSnapshot snapshot{};
  require(!mon_wav_mixer_waveform(nullptr,&snapshot)&&!mon_wav_mixer_waveform(mixer,nullptr),
    "waveform snapshot accepted NULL");
  require(mon_wav_mixer_waveform(mixer,&snapshot)&&!snapshot.available&&snapshot.count==0&&!snapshot.has_quiet,
    "waveform appeared before the capture origin");
  constexpr std::int64_t start=1000000000LL,end=start+500000000LL;
  const std::vector<std::int16_t> mic(1600,16384);
  for(std::uint64_t packet=0;packet<5;++packet){
    const auto from=start+static_cast<std::int64_t>(packet)*100000000LL;
    require(mon_wav_mixer_push(mixer,0,1,packet+1,mic.data(),mic.size(),from,from+100000000LL),"waveform PCM rejected");
  }
  require(mon_wav_mixer_advance_quiet(mixer,1,0,end,true),"quiet barrier rejected");
  Output output;
  require(mon_wav_mixer_drain(mixer,end,&output,Output::write)&&output.pcm.size()==8000,"waveform drain failed");
  require(mon_wav_mixer_waveform(mixer,&snapshot),"waveform snapshot failed");
  require(snapshot.available&&snapshot.origin_ns==start&&snapshot.first_bin==0&&snapshot.count==2,
    "waveform origin or bin range differs");
  require(snapshot.microphone[0]==500&&snapshot.microphone[1]==500&&snapshot.system[0]==-1&&snapshot.system[1]==-1,
    "waveform values differ from the saved audio");
  require(snapshot.has_quiet&&snapshot.quiet_through_ns==end,"quiet frontier missing");
  require(!mon_wav_mixer_advance_quiet(mixer,0,5,end,true)&&!mon_wav_mixer_advance_quiet(nullptr,1,0,end,true),
    "quiet barrier accepted the microphone or NULL");
}

int main(){try{
  auto* mixer=mon_wav_mixer_new();require(mixer,"mixer unavailable");
  struct Free {LiveMixer* value;~Free(){mon_wav_mixer_free(value);}} free{mixer};
  std::vector<std::int16_t> mic(320,10000),pc(160,20000);
  require(mon_wav_mixer_push(mixer,0,1,1,mic.data(),mic.size(),1000000000LL,1020000000LL),"microphone rejected");
  Output output;
  require(mon_wav_mixer_drain(mixer,1020000000LL,&output,Output::write)&&output.pcm.empty(),
    "microphone overtook unprocessed PC input");
  require(mon_wav_mixer_push(mixer,1,1,1,pc.data(),pc.size(),1010000000LL,1020000000LL),"PC input rejected");
  require(mon_wav_mixer_advance(mixer,0,1,1030000000LL)&&mon_wav_mixer_advance(mixer,1,1,1030000000LL),"ordered barrier rejected");
  require(mon_wav_mixer_drain(mixer,1030000000LL,&output,Output::write),"mix failed");
  require(mon_wav_mixer_finish(mixer,&output,Output::write),"mix close failed");
  require(output.pcm.size()==480,"actual closure padding missing");
  require(std::all_of(output.pcm.begin(),output.pcm.begin()+160,[](auto n){return n==10000;}),"single-input volume changed");
  require(std::all_of(output.pcm.begin()+160,output.pcm.begin()+320,[](auto n){return n==15000;}),"two-input interval average changed");
  require(std::all_of(output.pcm.begin()+320,output.pcm.end(),[](auto n){return n==0;}),"unreceived gap was squeezed out");
  require(output.coverage[0]==1&&output.coverage[160]==3&&output.coverage[320]==0,"silence/gap provenance missing");
  require(!mon_wav_mixer_push(mixer,0,1,2,mic.data(),1,1030000000LL,1030062500LL),"closed mixer accepted PCM");
  for(unsigned switch_at:{0U,100U}){
    Free clock_mixer{mon_wav_mixer_new()};
    require(clock_mixer.value,"clock mixer unavailable");
    disparate_wasapi_clocks_keep_live_wav_progressing(clock_mixer.value,switch_at);
  }
  waveform_snapshot_through_ffi();
  std::cout<<"live WAV C ABI: ordered barriers, interval gain, gap provenance and closure passed\n";
  return 0;
}catch(const std::exception& error){std::cerr<<error.what()<<'\n';return 1;}}
