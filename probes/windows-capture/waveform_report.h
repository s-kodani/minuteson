#pragma once

// Included inside namespace product after Json and the shared capture ABI.
// Publication form of the mixer's finalized waveform bins (input-levels
// schema 2, one JSON line on stdout) and the conditions for reporting PC audio without playback.
inline Json waveform_lane_json(const MonWaveformSnapshot& snapshot,const std::int16_t* values,bool system) {
  Json bins=Json::array();
  for(std::uint32_t index=0;index<snapshot.count;++index) {
    const auto value=values[index];
    if(value>=0||(system&&value==-1))bins.push_back(value);
    else bins.push_back(nullptr);
  }
  return Json{{"firstBin",snapshot.count?snapshot.first_bin:0},{"bins",std::move(bins)}};
}
// `now_ns` and the snapshot use the capture clock of the PCM given to the mixer.
inline Json waveform_json(const MonWaveformSnapshot& snapshot,std::uint64_t now_ns) {
  const auto elapsed=static_cast<std::int64_t>(now_ns)-snapshot.origin_ns;
  return Json{{"binMs",mon_capture_limit(MonLimitWaveformBinMilliseconds)},{"elapsedMs",elapsed>0?elapsed/1000000:0},
    {"microphone",waveform_lane_json(snapshot,snapshot.microphone,false)},
    {"system",waveform_lane_json(snapshot,snapshot.system,true)}};
}
// PC audio is reported quiet only while its acquisition is live, without a
// measurement from the last 500 ms, and while the mixer recorded a quiet range
// reaching into the last second (the shared core holds both times). The shorter measurement age delivers quiet
// before the screen considers the last measurement stale.
inline Json system_level_with_quiet(Json level,const MonWaveformSnapshot* snapshot,std::uint64_t now_ns,bool connected) {
  const std::int64_t window_ns=static_cast<std::int64_t>(mon_capture_limit(MonLimitQuietRangeNanoseconds));
  const std::uint64_t measured_ms=mon_capture_limit(MonLimitQuietMeasurementNanoseconds)/1000000;
  if(!connected||!snapshot||!snapshot->has_quiet
    ||snapshot->quiet_through_ns<static_cast<std::int64_t>(now_ns)-window_ns)return level;
  if(level.at("state")=="measured"&&level.at("ageMs").get<std::uint64_t>()<=measured_ms)return level;
  return Json{{"state","quiet"},{"windowFrames",nullptr},{"ageMs",nullptr},{"rms",nullptr},{"peak",nullptr}};
}
// The complete input-levels publication (one line on stdout). Without a snapshot (the
// five-second test, or before the mixer origin) there is no waveform or quiet.
// `checkpoints` is the number of WAV checkpoints already published (single-wav.json
// replaced); the app verifies new ones when it grows. It is omitted for a
// recording that has no single WAV (the five-second test).
inline Json input_levels_json(const std::string& owner,std::uint64_t revision,Json microphone,Json system,
    bool system_connected,const std::optional<MonWaveformSnapshot>& snapshot,std::uint64_t now_ns,
    std::optional<std::uint32_t> checkpoints=std::nullopt) {
  const auto* bins=snapshot?&*snapshot:nullptr;
  Json line{{"schemaVersion",2},{"ownerId",owner},{"revision",revision},{"microphone",std::move(microphone)},
    {"system",system_level_with_quiet(std::move(system),bins,now_ns,system_connected)},
    {"waveform",bins?waveform_json(*bins,now_ns):Json(nullptr)}};
  if(checkpoints)line["checkpoints"]=*checkpoints;
  return line;
}
// A quiet advance covers everything since the previous frontier. It is claimed
// only when that frontier already saw the same live connection generation, so
// time spent preparing, disconnected or reconnecting is never reported quiet.
class QuietFrontier {
  bool connected_=false;
  std::uint64_t epoch_=0;
 public:
  // Call once per frontier advance. `idle` means this advance verified that no
  // audio is waiting before it moves the time forward.
  bool advance(bool connected,std::uint64_t epoch,bool idle) {
    const bool quiet=idle&&connected&&connected_&&epoch_==epoch;
    connected_=connected;epoch_=epoch;
    return quiet;
  }
};
