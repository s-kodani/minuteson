#pragma once

// Included inside namespace product after Json and audio_priority.h.
// Input levels go to the parent app as one JSON line per publication on the
// helper's stdout pipe (JSON Lines). They used to be a file replaced with
// MoveFileExW, which collided with the app's reader (opened with
// FILE_SHARE_READ only) while this thread was starved under heavy PC load, so
// the levels and the waveform stopped. A pipe has nothing to replace, and the
// app ages every line from its own arrival, so a late line is simply late.
//
// The publisher never waits: it only replaces the one latest value. The writer
// thread writes that value as a whole line. If the app stops draining, only
// this thread blocks; the recording is never delayed, and a value that was
// superseded while it waited is never written.
class TelemetryWriter {
 public:
  // The reader accepts a line of at most this many bytes including the
  // newline (LINE_LIMIT in crates/mon-media/src/input_levels.rs). A line this
  // long is a bug of the publisher, so it is dropped rather than truncated.
  static inline const std::size_t max_line_bytes=static_cast<std::size_t>(mon_capture_limit(MonLimitMaxLevelLineBytes));
  // How long finish() lets a write that the reader is not draining continue
  // before the blocked write is cancelled and the value dropped.
  static constexpr DWORD shutdown_grace_ms=1000;
 private:
  HANDLE output_;
  std::mutex mutex_;
  std::condition_variable changed_,done_changed_;
  std::optional<Json> pending_;
  bool stopping_=false,done_=false,disabled_=false,reported_oversize_=false;
  std::thread thread_;
  // A console would print a line every 250 ms; only a pipe or a redirected
  // file is a reader.
  static bool is_reader(HANDLE handle){
    if(!handle||handle==INVALID_HANDLE_VALUE)return false;
    const auto type=GetFileType(handle);
    return type==FILE_TYPE_PIPE||type==FILE_TYPE_DISK;
  }
  bool write_line(const Json& value){
    std::string line=value.dump(-1,' ',false,Json::error_handler_t::replace);line+='\n';
    if(line.size()>max_line_bytes){
      if(!reported_oversize_){reported_oversize_=true;std::cerr<<"mon_capture_telemetry: dropped a line of "<<line.size()<<" bytes"<<std::endl;}
      return true;
    }
    const char* data=line.data();std::size_t remaining=line.size();
    while(remaining){
      DWORD written=0;
      if(!WriteFile(output_,data,DWORD(remaining),&written,nullptr)||!written){
        const auto error=GetLastError();
        // The app closed its end or the shutdown cancelled the blocked write.
        if(error!=ERROR_OPERATION_ABORTED)std::cerr<<"mon_capture_telemetry: the levels pipe is unavailable (Windows error "<<error<<")"<<std::endl;
        return false;
      }
      data+=written;remaining-=written;
    }
    return true;
  }
  void run() {
    ScopedAudioPriority priority;
    for(;;) {
      std::optional<Json> next;bool stopping;
      {
        std::unique_lock lock(mutex_);
        changed_.wait(lock,[&]{return stopping_||pending_;});
        stopping=stopping_;next=std::move(pending_);pending_.reset();
      }
      if(next&&!write_line(*next)){std::lock_guard lock(mutex_);disabled_=true;break;}
      if(stopping)break;
    }
    {std::lock_guard lock(mutex_);done_=true;}
    done_changed_.notify_all();
  }
 public:
  explicit TelemetryWriter(HANDLE output):output_(output){
    if(!is_reader(output)){disabled_=done_=true;return;}
    thread_=std::thread([this]{run();});
  }
  TelemetryWriter(const TelemetryWriter&)=delete;
  TelemetryWriter& operator=(const TelemetryWriter&)=delete;
  ~TelemetryWriter(){finish();}
  // Replaces the value that has not been written yet; never blocks.
  void publish(Json value){
    std::lock_guard lock(mutex_);
    if(disabled_||stopping_)return;
    pending_=std::move(value);changed_.notify_one();
  }
  // Writes the latest value once more and joins. A reader that does not drain
  // for shutdown_grace_ms loses that value; the recording never waits longer.
  void finish(){
    {std::lock_guard lock(mutex_);stopping_=true;changed_.notify_one();}
    if(!thread_.joinable())return;
    std::unique_lock lock(mutex_);
    if(!done_changed_.wait_for(lock,std::chrono::milliseconds(shutdown_grace_ms),[&]{return done_;})){
      // CancelSynchronousIo only reaches a call that is already blocked, so
      // repeat it until the thread has really left.
      while(!done_){
        lock.unlock();CancelSynchronousIo(thread_.native_handle());lock.lock();
        done_changed_.wait_for(lock,std::chrono::milliseconds(20),[&]{return done_;});
      }
    }
    lock.unlock();thread_.join();
  }
};
