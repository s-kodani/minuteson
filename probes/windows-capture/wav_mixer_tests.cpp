#include "../../crates/mon-capture-ffi/include/mon_capture.h"
#include "packet_clock.h"
#include <algorithm>
#include <array>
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

// Everything the mixer hands to the WAV: samples, coverage and omissions.
struct Saved {
  std::vector<std::int16_t> pcm;
  std::vector<std::uint32_t> coverage;
  std::vector<std::array<std::int64_t,3>> omissions;
  static bool write(void* context,const std::int16_t* pcm,std::size_t count,std::uint64_t first,std::int64_t,std::uint32_t mask){
    auto& saved=*static_cast<Saved*>(context);
    if(first!=saved.pcm.size())return false;
    saved.pcm.insert(saved.pcm.end(),pcm,pcm+count);saved.coverage.insert(saved.coverage.end(),count,mask);
    return true;
  }
  static bool omit(void* context,std::uint64_t frame,std::int64_t start,std::int64_t end){
    static_cast<Saved*>(context)->omissions.push_back({static_cast<std::int64_t>(frame),start,end});return true;
  }
};

// Advancing PC audio quiet to the start of resumed PCM, immediately before the
// PCM is pushed, changes the waveform and nothing that reaches the WAV.
static void quiet_extension_to_resumed_audio_keeps_the_wav(){
  constexpr std::int64_t origin=1000000000LL,ms=1000000LL;
  for(const std::int64_t phase:{0,100,220,249})for(const std::int64_t gap:{300,350})for(const std::uint64_t elapsed:{0ULL,100000000000ULL}){
    const auto run=[&](bool extend,MonWaveformSnapshot& waveform){
      auto* mixer=mon_wav_mixer_new();require(mixer,"extension mixer unavailable");
      struct Free {LiveMixer* value;~Free(){mon_wav_mixer_free(value);}} free{mixer};
      Saved saved;
      const std::vector<std::int16_t> mic(160,10000),pc(160,20000);
      const auto frontier=origin+(1000+phase)*ms,start=frontier+gap*ms,end=start+60000*ms;
      const auto drain=[&](std::int64_t through){
        require(mon_wav_mixer_drain_recording(mixer,through,elapsed,&saved,Saved::write,Saved::omit),"extension drain failed");
      };
      require(mon_wav_mixer_push(mixer,0,1,1,mic.data(),mic.size(),origin,origin+10*ms),"extension microphone rejected");
      require(mon_wav_mixer_advance_quiet(mixer,1,0,frontier,true)&&mon_wav_mixer_advance(mixer,0,1,start+10*ms),
        "extension barriers rejected");
      drain(start+10*ms);
      if(extend)require(mon_wav_mixer_advance_quiet(mixer,1,0,start,true),"extension to resumed audio rejected");
      const auto outcome=mon_wav_mixer_push_recording(mixer,1,1,1,pc.data(),pc.size(),start,start+10*ms,start+20*ms);
      require(outcome.code==MonWavAccepted&&!outcome.discarded&&outcome.through_ns==start+10*ms,"resumed PC audio was changed");
      drain(start+10*ms);
      require(mon_wav_mixer_waveform(mixer,&waveform),"extension waveform failed");
      require(mon_wav_mixer_advance(mixer,0,1,end)&&mon_wav_mixer_advance(mixer,1,1,end),"extension closure rejected");
      drain(end);
      require(mon_wav_mixer_finish_recording(mixer,elapsed,&saved,Saved::write,Saved::omit),"extension finish failed");
      return saved;
    };
    MonWaveformSnapshot with{},without{};
    const auto extended=run(true,with),plain=run(false,without);
    require(extended.pcm==plain.pcm&&extended.coverage==plain.coverage&&extended.omissions==plain.omissions,
      "extending quiet changed the saved WAV");
    require(elapsed?plain.omissions.empty():!plain.omissions.empty(),"extension comparison missed its omission case");
    // Only a bin wholly between the frontier and the resumed audio differs: its
    // neighbours already hold the earlier quiet or the audio itself.
    require(with.count==without.count&&with.count==static_cast<std::uint32_t>((1000+phase+gap+10)/250),
      "extension changed the finalized bins");
    for(std::uint32_t bin=0;bin<with.count;++bin){
      const bool inside=bin*250>=1000+phase&&(bin+1)*250<=1000+phase+gap;
      require(inside?with.system[bin]==-1&&without.system[bin]==-2:with.system[bin]==without.system[bin],
        "extension did not fill exactly the bins between quiet and resumed audio");
    }
  }
}

// A full input allowance also discards resumed PC audio, which cannot be known
// before the push. Either way the lane ends at that audio's end, so extending
// quiet first leaves the WAV unchanged.
static void quiet_extension_before_a_capacity_drop_keeps_the_wav(){
  constexpr std::int64_t origin=1000000000LL,ms=1000000LL,frontier=origin+1000*ms,start=frontier+350*ms;
  const auto run=[&](bool extend){
    auto* mixer=mon_wav_mixer_new();require(mixer,"capacity mixer unavailable");
    struct Free {LiveMixer* value;~Free(){mon_wav_mixer_free(value);}} free{mixer};
    Saved saved;
    const std::vector<std::int16_t> mic(160,10000),pc(160,20000);
    require(mon_wav_mixer_advance_quiet(mixer,1,0,frontier,true),"capacity frontier rejected");
    std::uint64_t packets=0;std::int64_t at=origin;
    for(;;at+=10*ms){
      const auto outcome=mon_wav_mixer_push_recording(mixer,0,1,++packets,mic.data(),mic.size(),at,at+10*ms,at+20*ms);
      if(outcome.code==MonWavCapacityDropped)break;
      require(outcome.code==MonWavAccepted&&packets<100000,"capacity was not reached by microphone audio");
    }
    if(extend)require(mon_wav_mixer_advance_quiet(mixer,1,0,start,true),"capacity extension rejected");
    const auto outcome=mon_wav_mixer_push_recording(mixer,1,1,1,pc.data(),pc.size(),start,start+10*ms,at);
    require(outcome.code==MonWavCapacityDropped&&outcome.through_ns==start+10*ms,"PC audio was not dropped for capacity");
    require(mon_wav_mixer_advance(mixer,0,packets,at+10*ms)&&mon_wav_mixer_advance(mixer,1,1,at+10*ms),"capacity closure rejected");
    require(mon_wav_mixer_drain(mixer,at+10*ms,&saved,Saved::write)&&mon_wav_mixer_finish(mixer,&saved,Saved::write),
      "capacity drain failed");
    return saved;
  };
  const auto extended=run(true),plain=run(false);
  require(!plain.pcm.empty()&&extended.pcm==plain.pcm&&extended.coverage==plain.coverage,
    "extending quiet before a capacity drop changed the saved WAV");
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
  quiet_extension_to_resumed_audio_keeps_the_wav();
  quiet_extension_before_a_capacity_drop_keeps_the_wav();
  std::cout<<"live WAV C ABI: ordered barriers, interval gain, gap provenance and closure passed\n";
  return 0;
}catch(const std::exception& error){std::cerr<<error.what()<<'\n';return 1;}}
