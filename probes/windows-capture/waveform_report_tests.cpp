#include "../../crates/mon-capture-ffi/include/mon_capture.h"
#include "json.hpp"
#include <algorithm>
#include <cstdint>
#include <iostream>
#include <optional>
#include <stdexcept>
#include <string>
namespace product {
using Json=nlohmann::json;
#include "waveform_report.h"
}
using product::Json;
static void require(bool value,const char* message){if(!value)throw std::runtime_error(message);}
static constexpr std::int64_t origin=5000000000LL;
static constexpr std::uint64_t now=origin+60000000000ULL;

static MonWaveformSnapshot snapshot(){
  MonWaveformSnapshot value{};
  value.available=true;value.origin_ns=origin;value.first_bin=120;value.count=4;
  const std::int16_t microphone[]={312,0,-2,1000},system[]={-1,-1,840,-2};
  std::copy(microphone,microphone+4,value.microphone);std::copy(system,system+4,value.system);
  return value;
}

static void bins_are_published_with_gaps_as_null_and_quiet_only_for_pc_audio(){
  auto value=snapshot();
  const auto report=product::waveform_json(value,origin+61234999999ULL);
  require(report==Json::parse(R"({"binMs":250,"elapsedMs":61234,
    "microphone":{"firstBin":120,"bins":[312,0,null,1000]},
    "system":{"firstBin":120,"bins":[-1,-1,840,null]}})"),"waveform publication differs from the contract");
  // The microphone has no quiet state, even for an unexpected snapshot value.
  value.microphone[0]=-1;
  require(product::waveform_json(value,now)["microphone"]["bins"][0].is_null(),"microphone bin was published as quiet");
}

static void elapsed_time_follows_the_mixer_origin_and_never_goes_negative(){
  const auto value=snapshot();
  require(product::waveform_json(value,origin)["elapsedMs"]==0,"elapsed time at the origin is not zero");
  require(product::waveform_json(value,origin+999999ULL)["elapsedMs"]==0,"elapsed time rounded up");
  require(product::waveform_json(value,origin+1000000ULL)["elapsedMs"]==1,"elapsed time lost a millisecond");
  require(product::waveform_json(value,origin-3000000000LL)["elapsedMs"]==0,"elapsed time went negative");
  require(product::waveform_json(value,0)["elapsedMs"]==0,"elapsed time wrapped below zero");
}

static void an_empty_snapshot_has_empty_lanes_and_a_full_one_stays_bounded(){
  auto value=snapshot();value.count=0;value.first_bin=9;
  const auto empty=product::waveform_json(value,now);
  const auto lane=Json{{"firstBin",0},{"bins",Json::array()}};
  require(empty["microphone"]==lane&&empty["system"]==lane,"empty waveform lane differs from the contract");
  value.count=120;value.first_bin=9007199254740991ULL-120;
  std::fill(value.microphone,value.microphone+120,std::int16_t(1000));
  std::fill(value.system,value.system+120,std::int16_t(-2));
  const auto full=product::waveform_json(value,now);
  require(full["microphone"]["bins"].size()==120&&full["system"]["bins"].size()==120
    &&full["system"]["firstBin"]==value.first_bin,"full waveform lost bins");
  require(full.dump().size()<8*1024,"full waveform cannot fit the 16 KiB publication");
}

static const Json waiting={{"state","waiting"},{"windowFrames",nullptr},{"ageMs",nullptr},{"rms",nullptr},{"peak",nullptr}};
static const Json quiet={{"state","quiet"},{"windowFrames",nullptr},{"ageMs",nullptr},{"rms",nullptr},{"peak",nullptr}};
static Json measured(std::uint64_t age){return Json{{"state","measured"},{"windowFrames",480},{"ageMs",age},{"rms",0.25},{"peak",0.5}};}

static void pc_audio_is_quiet_only_without_packets_and_with_a_recent_quiet_frontier(){
  auto recent=snapshot();recent.has_quiet=true;recent.quiet_through_ns=static_cast<std::int64_t>(now-1000000000ULL);
  auto old=recent;old.quiet_through_ns-=1;
  // No packet within the last 500 ms, and a quiet frontier within the last second.
  require(product::system_level_with_quiet(waiting,&recent,now,true)==quiet,"waiting PC audio without playback is not quiet");
  for(const auto age:{501ULL,750ULL,1000ULL,1001ULL})
    require(product::system_level_with_quiet(measured(age),&recent,now,true)==quiet,"stale PC measurement without playback is not quiet");
  require(product::system_level_with_quiet(measured(501),&old,now,true)==measured(501),"stale PC measurement was reported quiet without a recent frontier");
  const Json unavailable={{"state","unavailable"},{"windowFrames",nullptr},{"ageMs",nullptr},{"rms",nullptr},{"peak",nullptr}};
  require(product::system_level_with_quiet(unavailable,&recent,now,true)==quiet,"unavailable PC measurement without playback is not quiet");
  require(product::system_level_with_quiet(unavailable,&old,now,true)==unavailable
    &&product::system_level_with_quiet(unavailable,nullptr,now,true)==unavailable,"unavailable PC measurement was reported quiet without a recent frontier");
  // Packets within the last 500 ms.
  for(const auto age:{0ULL,499ULL,500ULL})
    require(product::system_level_with_quiet(measured(age),&recent,now,true)==measured(age),"recent PC packet was hidden as quiet");
  require(product::system_level_with_quiet(measured(0),&old,now,true)==measured(0),"live PC packet changed without a quiet frontier");
  // No recent quiet frontier: stalled, disconnected or not yet claimed.
  require(product::system_level_with_quiet(waiting,&old,now,true)==waiting,"old quiet frontier still reports quiet");
  require(product::system_level_with_quiet(measured(5000),&old,now,true)==measured(5000),"stalled PC audio was reported quiet");
  auto never=recent;never.has_quiet=false;
  require(product::system_level_with_quiet(waiting,&never,now,true)==waiting,"quiet appeared without any quiet range");
  // The five-second test and the time before the mixer origin have no waveform.
  require(product::system_level_with_quiet(waiting,nullptr,now,true)==waiting
    &&product::system_level_with_quiet(measured(5000),nullptr,now,true)==measured(5000),"quiet appeared without a waveform");
  require(product::system_level_with_quiet(waiting,&recent,500000000ULL,true)==quiet,"quiet window underflowed near zero");
  // Disconnected, reconnecting or retiring right after a quiet range.
  for(const auto& level:{waiting,measured(5000),unavailable})
    require(product::system_level_with_quiet(level,&recent,now,false)==level,"PC audio without a live connection was reported quiet");
}

static void quiet_needs_the_previous_frontier_in_the_same_live_connection(){
  product::QuietFrontier start;
  require(!start.advance(true,1,true),"recording start claimed quiet without a previous frontier");
  require(start.advance(true,1,true),"connected idle PC audio was not quiet");

  product::QuietFrontier prepared;
  require(!prepared.advance(false,1,true)&&!prepared.advance(false,1,false),"preparing PC audio claimed quiet");
  require(!prepared.advance(true,1,true),"first idle frontier after connecting covered the preparation");
  require(prepared.advance(true,1,true)&&prepared.advance(true,1,true),"quiet did not resume after connecting");
  require(!prepared.advance(false,1,true),"disconnected PC audio claimed quiet");
  require(!prepared.advance(true,2,true),"first idle frontier after reconnecting covered the interruption");
  require(prepared.advance(true,2,true),"quiet did not resume after reconnecting");
  // A generation change is enough even when no disconnected turn was seen.
  require(!prepared.advance(true,3,true),"new connection generation inherited the previous frontier");
  require(prepared.advance(true,3,true),"quiet did not resume in the new generation");

  product::QuietFrontier packets;
  require(!packets.advance(true,4,false),"a frontier without a checked empty queue claimed quiet");
  require(packets.advance(true,4,true),"idle frontier after packets of the same generation was not quiet");
  require(!packets.advance(true,4,false),"waiting for packets claimed quiet");
}

static void a_publication_without_a_snapshot_has_a_null_waveform_and_no_quiet(){
  const auto absent=product::input_levels_json("owner",7,measured(5000),waiting,true,std::nullopt,now);
  require(absent==Json{{"schemaVersion",2},{"ownerId","owner"},{"revision",7},
    {"microphone",measured(5000)},{"system",waiting},{"waveform",nullptr}},"publication without a waveform differs");
  auto value=snapshot();value.has_quiet=true;value.quiet_through_ns=static_cast<std::int64_t>(now);
  const auto present=product::input_levels_json("owner",8,waiting,waiting,true,value,now);
  require(present==Json{{"schemaVersion",2},{"ownerId","owner"},{"revision",8},
    {"microphone",waiting},{"system",quiet},{"waveform",product::waveform_json(value,now)}},
    "publication with a waveform differs or reported the microphone quiet");
  require(product::input_levels_json("owner",9,waiting,waiting,false,value,now)["system"]==waiting,
    "publication reported disconnected PC audio quiet");
}

// The published-checkpoint count is the only addition to the line; schemaVersion
// stays 2 so an older reader still accepts the line. Without it (no single WAV)
// the key is absent, never null.
static void checkpoints_are_one_optional_key_of_the_publication(){
  const auto base=product::input_levels_json("owner",7,measured(5000),waiting,true,std::nullopt,now);
  for(const std::uint32_t count:{0u,1u,23u}){
    auto line=product::input_levels_json("owner",7,measured(5000),waiting,true,std::nullopt,now,count);
    require(line["schemaVersion"]==2&&line["checkpoints"]==count,"checkpoint count was not published");
    line.erase("checkpoints");
    require(line==base,"checkpoints changed another key of the publication");
  }
  require(!base.contains("checkpoints"),"a recording without a single WAV published a checkpoint count");
}

int main(){try{
  bins_are_published_with_gaps_as_null_and_quiet_only_for_pc_audio();
  elapsed_time_follows_the_mixer_origin_and_never_goes_negative();
  an_empty_snapshot_has_empty_lanes_and_a_full_one_stays_bounded();
  pc_audio_is_quiet_only_without_packets_and_with_a_recent_quiet_frontier();
  quiet_needs_the_previous_frontier_in_the_same_live_connection();
  a_publication_without_a_snapshot_has_a_null_waveform_and_no_quiet();
  checkpoints_are_one_optional_key_of_the_publication();
  std::cout<<"waveform report: publication form, elapsed time, bounded size and quiet conditions passed\n";
  return 0;
}catch(const std::exception& error){std::cerr<<error.what()<<'\n';return 1;}}
