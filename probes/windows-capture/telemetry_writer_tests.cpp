#include "json.hpp"
#include <chrono>
#include <condition_variable>
#include <filesystem>
#include <iostream>
#include <map>
#include <mutex>
#include <stdexcept>
#include <string>
#include <thread>
#include <vector>
namespace product {
namespace fs=std::filesystem;
using Json=nlohmann::json;
struct Write {std::string name;Json value;bool durable;};
std::mutex gate;std::condition_variable changed;
bool hold=false,held=false;unsigned failures=0,attempts=0;
std::vector<Write> writes;
void atomic_json(const fs::path& path,const Json& value,bool durable=true){
  std::unique_lock lock(gate);++attempts;held=true;changed.notify_all();
  changed.wait(lock,[]{return !hold;});
  if(failures){--failures;changed.notify_all();throw std::runtime_error("injected telemetry failure");}
  writes.push_back({path.filename().string(),value,durable});changed.notify_all();
}
#include "telemetry_writer.h"
}
using namespace product;
static void require(bool value,const char* message){if(!value)throw std::runtime_error(message);}
template<class Predicate>static void wait_for(Predicate predicate,const char* message){
  std::unique_lock lock(gate);
  if(!changed.wait_for(lock,std::chrono::seconds(5),predicate))throw std::runtime_error(message);
}
static void reset(bool blocked,unsigned failing){
  std::lock_guard lock(gate);hold=blocked;held=false;failures=failing;attempts=0;writes.clear();
}
static void release(){{std::lock_guard lock(gate);hold=false;}changed.notify_all();}

static void blocked_storage_never_stalls_the_publisher_and_keeps_only_the_latest(){
  reset(true,0);
  TelemetryWriter writer(fs::path("unused"));
  writer.publish(L"input-levels.json",Json{{"revision",1}});
  wait_for([]{return held;},"telemetry writer never started");
  const auto before=std::chrono::steady_clock::now();
  for(int revision=2;revision<=101;++revision)writer.publish(L"input-levels.json",Json{{"revision",revision}});
  require(std::chrono::steady_clock::now()-before<std::chrono::milliseconds(250),"blocked telemetry write stalled the publisher");
  release();writer.finish();
  require(writes.size()==2&&writes[0].value["revision"]==1&&writes[1].value["revision"]==101,
    "telemetry backlog was written instead of only the latest value");
  require(writes[1].name=="input-levels.json","telemetry changed the published name");
  require(!writes[0].durable&&!writes[1].durable,"transient telemetry forced a disk flush");
}

static void names_keep_independent_latest_values(){
  reset(true,0);
  TelemetryWriter writer(fs::path("unused"));
  writer.publish(L"first.json",Json{{"revision",1}});
  wait_for([]{return held;},"telemetry writer never started");
  writer.publish(L"first.json",Json{{"revision",2}});writer.publish(L"second.json",Json{{"revision",3}});
  writer.publish(L"first.json",Json{{"revision",4}});
  release();writer.finish();
  std::map<std::string,Json> latest;for(const auto& write:writes)latest[write.name]=write.value;
  require(writes.size()==3&&latest["first.json"]["revision"]==4&&latest["second.json"]["revision"]==3,
    "one name displaced another telemetry value");
}

static void a_failed_write_is_retried_without_a_new_publication(){
  reset(false,2);
  TelemetryWriter writer(fs::path("unused"));
  writer.publish(L"input-levels.json",Json{{"revision",7}});
  wait_for([]{return !writes.empty();},"failed telemetry write was never retried");
  require(attempts==3&&writes.size()==1&&writes[0].value["revision"]==7,"retry lost or repeated the telemetry value");
  writer.publish(L"input-levels.json",Json{{"revision",8}});
  wait_for([]{return writes.size()==2;},"telemetry writer stopped after a failure");
  writer.finish();
  require(writes.size()==2&&writes[1].value["revision"]==8,"retried telemetry reappeared after a newer value");
}

static void a_newer_value_replaces_a_failed_one(){
  reset(true,1);
  TelemetryWriter writer(fs::path("unused"));
  writer.publish(L"input-levels.json",Json{{"revision",1}});
  wait_for([]{return held;},"telemetry writer never started");
  writer.publish(L"input-levels.json",Json{{"revision",2}});
  release();writer.finish();
  require(writes.size()==1&&writes[0].value["revision"]==2,"a failed older telemetry value overwrote the newer one");
}

static void persistent_failure_never_blocks_finish(){
  reset(false,1000000);
  const auto before=std::chrono::steady_clock::now();
  {
    TelemetryWriter writer(fs::path("unused"));
    writer.publish(L"input-levels.json",Json{{"revision",1}});
    wait_for([]{return attempts>0;},"telemetry writer never started");
    writer.finish();writer.finish();
  }
  require(std::chrono::steady_clock::now()-before<std::chrono::seconds(2),"unwritable telemetry delayed recording shutdown");
  require(writes.empty()&&attempts<10,"unwritable telemetry was retried in a busy loop");
}

int main(){try{
  blocked_storage_never_stalls_the_publisher_and_keeps_only_the_latest();
  names_keep_independent_latest_values();
  a_failed_write_is_retried_without_a_new_publication();
  a_newer_value_replaces_a_failed_one();
  persistent_failure_never_blocks_finish();
  std::cout<<"telemetry writer: independent publisher, latest value per name, retry and bounded shutdown passed\n";
  return 0;
}catch(const std::exception& error){std::cerr<<error.what()<<'\n';release();return 1;}}
