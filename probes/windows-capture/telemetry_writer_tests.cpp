// The input levels leave the helper as JSON Lines on a pipe (they used to be a
// replaced file that the app's reader could collide with). These tests drive
// the real writer over a real anonymous pipe: only whole lines, only the
// latest value, a publisher that never waits, and a shutdown that never waits
// for a reader that has stopped draining.
#include "json.hpp"
#include "audio_priority.h"
#include "../../crates/mon-capture-ffi/include/mon_capture.h"
#include <chrono>
#include <condition_variable>
#include <filesystem>
#include <iostream>
#include <map>
#include <mutex>
#include <optional>
#include <stdexcept>
#include <string>
#include <thread>
#include <vector>
namespace product {
namespace fs=std::filesystem;
using Json=nlohmann::json;
#include "telemetry_writer.h"
}
using namespace product;
static void require(bool value,const char* message){if(!value)throw std::runtime_error(message);}
using Clock=std::chrono::steady_clock;

// A pipe whose buffer is far smaller than one line, so a reader that does not
// read leaves the writer blocked inside WriteFile like a stalled app would.
struct Pipe {
  HANDLE read=nullptr,write=nullptr;
  explicit Pipe(DWORD buffer=1024){if(!CreatePipe(&read,&write,nullptr,buffer))throw std::runtime_error("CreatePipe failed");}
  Pipe(const Pipe&)=delete;
  ~Pipe(){close_write();close_read();}
  void close_write(){if(write){CloseHandle(write);write=nullptr;}}
  void close_read(){if(read){CloseHandle(read);read=nullptr;}}
  DWORD available() const {DWORD bytes=0;if(!PeekNamedPipe(read,nullptr,0,nullptr,&bytes,nullptr))return 0;return bytes;}
  // Everything up to EOF (the write end must be closed first).
  std::string drain() const {
    std::string text;char buffer[4096];DWORD got=0;
    while(ReadFile(read,buffer,sizeof buffer,&got,nullptr)&&got)text.append(buffer,got);
    return text;
  }
};
template<class Predicate>static void wait_until(Predicate predicate,const char* message){
  const auto deadline=Clock::now()+std::chrono::seconds(5);
  while(!predicate()){if(Clock::now()>deadline)throw std::runtime_error(message);std::this_thread::sleep_for(std::chrono::milliseconds(2));}
}
static std::vector<std::string> lines(const std::string& text){
  std::vector<std::string> result;std::size_t start=0;
  for(auto end=text.find('\n');end!=std::string::npos;end=text.find('\n',start)){result.push_back(text.substr(start,end-start));start=end+1;}
  require(start==text.size(),"a partial line was left at the end of the stream");
  return result;
}
// A line big enough that it cannot fit in the pipe buffer (so its write blocks
// until the reader reads) yet inside the reader's line limit.
static Json big(int revision){return Json{{"revision",revision},{"padding",std::string(8000,'p')}};}

static void a_publication_arrives_as_one_whole_line_that_is_a_json_object(){
  Pipe pipe(65536);
  {
    TelemetryWriter writer(pipe.write);
    writer.publish(Json{{"schemaVersion",2},{"revision",1},{"text","改行\nを含む値"}});
    writer.finish();
  }
  pipe.close_write();
  const auto received=lines(pipe.drain());
  require(received.size()==1&&received[0].front()=='{'&&received[0].find('\r')==std::string::npos,"the line was not a single object line");
  const auto value=Json::parse(received[0]);
  require(value["revision"]==1&&value["text"]=="改行\nを含む値","the value changed on the way");
}

static void a_reader_that_does_not_drain_never_stalls_the_publisher_and_only_the_latest_value_follows(){
  Pipe pipe(1024);
  TelemetryWriter writer(pipe.write);
  writer.publish(big(1));
  // Revision 1 is now in flight and blocked: the pipe cannot hold it.
  wait_until([&]{return pipe.available()>0;},"the writer never started writing");
  const auto before=Clock::now();
  for(int revision=2;revision<=101;++revision)writer.publish(big(revision));
  require(Clock::now()-before<std::chrono::milliseconds(250),"a blocked pipe stalled the publisher");
  // The app starts draining again: the line that was in flight is finished
  // whole, then only the newest value is written.
  std::string text;
  std::thread reader([&]{text=pipe.drain();});
  writer.finish();pipe.close_write();reader.join();
  const auto received=lines(text);
  require(received.size()==2,"the backlog was written instead of only the latest value");
  require(Json::parse(received[0])["revision"]==1&&Json::parse(received[1])["revision"]==101,"a superseded value was written or the latest was lost");
}

static void finish_does_not_wait_for_a_reader_that_never_drains(){
  Pipe pipe(1024);
  const auto before=Clock::now();
  {
    TelemetryWriter writer(pipe.write);
    writer.publish(big(1));
    wait_until([&]{return pipe.available()>0;},"the writer never started writing");
    writer.publish(big(2));
    writer.finish();writer.finish();
  }
  require(Clock::now()-before<std::chrono::milliseconds(TelemetryWriter::shutdown_grace_ms+1500),"an app that stopped reading delayed recording shutdown");
}

static void a_closed_reader_disables_the_writer_without_blocking_or_retrying(){
  Pipe pipe(65536);
  pipe.close_read();
  const auto before=Clock::now();
  {
    TelemetryWriter writer(pipe.write);
    writer.publish(Json{{"revision",1}});
    std::this_thread::sleep_for(std::chrono::milliseconds(100));
    for(int revision=2;revision<=1000;++revision)writer.publish(Json{{"revision",revision}});
    writer.finish();
  }
  require(Clock::now()-before<std::chrono::seconds(2),"a closed pipe delayed the publisher or the shutdown");
}

static void a_handle_that_is_not_a_reader_disables_telemetry_quietly(){
  for(HANDLE handle:{HANDLE(nullptr),INVALID_HANDLE_VALUE}){
    TelemetryWriter writer(handle);
    writer.publish(Json{{"revision",1}});
    writer.finish();
  }
}

static void an_oversized_line_is_dropped_and_the_next_line_still_arrives(){
  Pipe pipe(65536);
  {
    TelemetryWriter writer(pipe.write);
    writer.publish(Json{{"revision",1},{"padding",std::string(TelemetryWriter::max_line_bytes,'p')}});
    // Written after the first has been dropped: wait for the writer to drain
    // its slot, which an unwritten value would otherwise replace.
    std::this_thread::sleep_for(std::chrono::milliseconds(100));
    writer.publish(Json{{"revision",2}});
    writer.finish();
  }
  pipe.close_write();
  const auto received=lines(pipe.drain());
  require(received.size()==1&&Json::parse(received[0])["revision"]==2,"an oversized line reached the reader or stopped later lines");
}

static void the_line_limit_counts_the_newline_like_the_reader_does(){
  Pipe pipe(65536);
  Json value{{"revision",1},{"padding",""}};
  // Grow the padding until the serialized line plus its newline is exactly the limit.
  const auto base=value.dump().size();
  value["padding"]=std::string(TelemetryWriter::max_line_bytes-1-base,'p');
  require(value.dump().size()+1==TelemetryWriter::max_line_bytes,"the test line has the wrong size");
  {TelemetryWriter writer(pipe.write);writer.publish(value);writer.finish();}
  pipe.close_write();
  const auto received=lines(pipe.drain());
  require(received.size()==1&&received[0].size()+1==TelemetryWriter::max_line_bytes,"a line exactly at the limit was dropped");
}

int main(){try{
  a_publication_arrives_as_one_whole_line_that_is_a_json_object();
  a_reader_that_does_not_drain_never_stalls_the_publisher_and_only_the_latest_value_follows();
  finish_does_not_wait_for_a_reader_that_never_drains();
  a_closed_reader_disables_the_writer_without_blocking_or_retrying();
  a_handle_that_is_not_a_reader_disables_telemetry_quietly();
  an_oversized_line_is_dropped_and_the_next_line_still_arrives();
  the_line_limit_counts_the_newline_like_the_reader_does();
  std::cout<<"telemetry writer: whole lines, latest value only, non-blocking publisher, bounded shutdown and closed pipe passed\n";
  return 0;
}catch(const std::exception& error){std::cerr<<error.what()<<'\n';return 1;}}
