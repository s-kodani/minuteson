#include "json.hpp"
#include "audio_priority.h"
#include <atomic>
#include <condition_variable>
#include <filesystem>
#include <iostream>
#include <map>
#include <mutex>
#include <optional>
#include <thread>
#include <vector>
namespace product {
namespace fs=std::filesystem;
using Json=nlohmann::json;
std::mutex gate;std::condition_variable entered;bool blocked=false,release=false;
std::vector<std::pair<std::string,Json>> writes;
// The worker thread appends while a test reads: both go through this lock.
std::mutex writes_mutex;
std::vector<std::pair<std::string,Json>> written(){std::lock_guard lock(writes_mutex);return writes;}
void atomic_json(const fs::path& path,const Json& value,bool durable=true){
  if(path.filename()=="input-events.json") {
    std::unique_lock lock(gate);blocked=true;entered.notify_one();entered.wait(lock,[]{return release;});
    if(!durable)throw std::runtime_error("journal lost durability");
  } else if(durable&&path.filename()!="manifest.json")throw std::runtime_error("telemetry still forces disk flush");
  if(path.filename()=="manifest.json"&&!durable)throw std::runtime_error("manifest lost durability");
  std::lock_guard lock(writes_mutex);writes.emplace_back(path.filename().string(),value);
}
#include "metadata_worker.h"
}
int main(){try{
  using namespace product;
  MetadataWorker worker(fs::path("unused"),"owner");
  worker.publish(Json{{"revision",1},{"events",Json::array()}},false);
  {std::unique_lock lock(gate);if(!entered.wait_for(lock,std::chrono::seconds(5),[]{return blocked;}))throw std::runtime_error("writer never started");}
  const auto before=std::chrono::steady_clock::now();
  for(int revision=2;revision<=100;++revision){worker.observe(L"input-levels.json",Json{{"revision",revision}});worker.publish(Json{{"revision",revision},{"events",Json::array({"interrupted","recovered"})}},revision==100);}
  worker.manifest(Json{{"state","recording"},{"microphoneDeviceUID","adopted-device"}});
  if(std::chrono::steady_clock::now()-before>std::chrono::milliseconds(250))throw std::runtime_error("blocked journal stalled producer");
  // Simulate storage delay longer than the old false clock-change threshold.
  std::this_thread::sleep_for(std::chrono::milliseconds(3200));
  {std::lock_guard lock(gate);release=true;entered.notify_one();}
  worker.finish();
  if(worker.persistence()["committedRevision"]!=100||worker.persistence()["closed"]!=true||!worker.error().empty())throw std::runtime_error("final seal or commit acknowledgement was lost");
  unsigned journals=0;bool ordered=false;
  for(const auto& [name,value]:writes)if(name=="input-events.json"){++journals;if(value["sealed"]==true)ordered=value["report"]["events"]==Json::array({"interrupted","recovered"});}
  if(journals!=2||!ordered)throw std::runtime_error("coalescing lost ordered transitions or retained unbounded heartbeat backlog");
  bool manifest_saved=false;for(const auto& [name,value]:writes)if(name=="manifest.json")manifest_saved=value["microphoneDeviceUID"]=="adopted-device";
  if(!manifest_saved)throw std::runtime_error("asynchronous adoption manifest was lost");
  writes.clear();
  MetadataWorker heartbeat(fs::path("unused"),"owner");heartbeat.publish(Json{{"revision",1},{"events",Json::array()}},false);
  const auto deadline=std::chrono::steady_clock::now()+std::chrono::seconds(5);
  while(heartbeat.persistence().is_null()&&std::chrono::steady_clock::now()<deadline)std::this_thread::sleep_for(std::chrono::milliseconds(1));
  std::this_thread::sleep_for(std::chrono::milliseconds(1300));heartbeat.finish();
  unsigned commits=0,diagnostics=0,bindings=0;
  for(const auto& [name,value]:writes){commits+=name=="input-events.json";diagnostics+=name=="input-journal-status.json";bindings+=name=="input-status.json";}
  // The journal heartbeat is 500 ms (it was 250 ms): the first write, then one
  // per half second. The app calls a status stale after 5000 ms (FRESH_MS).
  if(commits!=1||diagnostics<3||diagnostics>4||bindings!=1)throw std::runtime_error("journal heartbeat either stalled or freshened stale binding telemetry");
  // An unchanged status report is not rewritten on every 250 ms publication:
  // only on change, and otherwise on the heartbeat. The selection report is
  // written only on change. A new revision alone is not a change, but each
  // written file carries the latest revision.
  writes.clear();
  {
    MetadataWorker quiet(fs::path("unused"),"owner");
    const Json status={{"schemaVersion",3},{"state","connected"}};
    auto at=std::chrono::steady_clock::now();
    auto status_at=[&](std::uint64_t revision,Json value){value["revision"]=revision;return value;};
    for(std::uint64_t turn=1;turn<=9;++turn){
      quiet.publish(status_at(turn,status),false);
      quiet.observe(L"microphone-selection.status.json",status_at(turn,Json{{"source","fixed"}}));
      std::this_thread::sleep_until(at+=std::chrono::milliseconds(250));
    }
    // A real change is written at once, not at the next heartbeat.
    const auto before_change=written().size();
    Json changed=status;changed["state"]="disconnected";
    quiet.publish(status_at(10,changed),false);
    quiet.observe(L"microphone-selection.status.json",status_at(10,Json{{"source","systemDefault"}}));
    const auto change_deadline=std::chrono::steady_clock::now()+std::chrono::milliseconds(200);
    auto saw=[&](const char* name,const char* key,const char* value){for(const auto& [file,content]:written())if(file==name&&content.contains(key)&&content[key]==value)return true;return false;};
    while((!saw("input-status.json","state","disconnected")||!saw("microphone-selection.status.json","source","systemDefault"))&&std::chrono::steady_clock::now()<change_deadline)std::this_thread::sleep_for(std::chrono::milliseconds(5));
    if(written().size()<=before_change||!saw("input-status.json","state","disconnected")||!saw("microphone-selection.status.json","source","systemDefault"))throw std::runtime_error("a changed report waited for the heartbeat");
    quiet.finish();
  }
  unsigned status_writes=0,selection_writes=0;std::uint64_t last_status_revision=0,last_selection_revision=0;bool revisions_advance=true;
  for(const auto& [name,value]:written()){
    if(name=="input-status.json"){++status_writes;revisions_advance&=value["revision"].get<std::uint64_t>()>last_status_revision;last_status_revision=value["revision"];}
    if(name=="microphone-selection.status.json"){++selection_writes;revisions_advance&=value["revision"].get<std::uint64_t>()>last_selection_revision;last_selection_revision=value["revision"];}
  }
  // 9 identical publications over ~2.25 s and a single change: the status is
  // written first, then about once per 500 ms, and on the change; the selection
  // is written only first and on the change.
  if(status_writes>7||status_writes<4||selection_writes!=2||!revisions_advance)throw std::runtime_error("unchanged status files were rewritten, or the status heartbeat stalled");
  // Every change of the selected microphone is written, once: the request, the
  // audio becoming received, the fallback to another source and the device.
  writes.clear();
  {
    MetadataWorker selection(fs::path("unused"),"owner");
    Json value={{"revision",0},{"requestRevision",0},{"mode","fixed"},{"deviceUID","A"},{"source","pending"},{"fallbackReason",nullptr}};
    const std::vector<std::pair<const char*,Json>> changes={{"source","fixed"},{"requestRevision",1},{"mode","automatic"},{"source","systemDefault"},{"fallbackReason","mon_direct_recording"},{"deviceUID","B"}};
    std::size_t expected=1;std::uint64_t turn=0;
    auto observe_until=[&](std::size_t count){
      for(int repeat=0;repeat<2;++repeat){value["revision"]=++turn;selection.observe(L"microphone-selection.status.json",value);}
      const auto deadline=std::chrono::steady_clock::now()+std::chrono::seconds(5);
      while(written().size()<count&&std::chrono::steady_clock::now()<deadline)std::this_thread::sleep_for(std::chrono::milliseconds(1));
    };
    observe_until(expected);
    for(const auto& [key,changed]:changes){value[key]=changed;observe_until(++expected);}
    selection.finish();
    if(written().size()!=expected||written().back().second["deviceUID"]!="B")throw std::runtime_error("a selection change was not written exactly once");
  }
  std::cout<<"metadata worker: independent producer, delayed durable journal, coalesced observations, ordered transitions and final seal passed\n";
  return 0;
}catch(const std::exception& error){std::cerr<<error.what()<<'\n';return 1;}}
