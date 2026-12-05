#pragma once

// Included inside namespace product after atomic_json.
// Transient telemetry has its own writer so a slow durable journal or manifest
// commit never delays it. Publishing only replaces the latest value per name;
// an unwritten value is retried and never stops the recording.
class TelemetryWriter {
  fs::path output_;
  std::mutex mutex_;
  std::condition_variable changed_;
  std::map<std::wstring, Json> pending_;
  bool stopping_=false;
  std::thread thread_;
  void run() {
    std::map<std::wstring,Json> unwritten;
    std::string reported;
    for(;;) {
      bool stopping;
      {
        std::unique_lock lock(mutex_);
        const auto published=[&]{return stopping_||!pending_.empty();};
        if(unwritten.empty())changed_.wait(lock,published);
        else changed_.wait_for(lock,std::chrono::milliseconds(250),published);
        stopping=stopping_;
        for(auto& [name,value]:pending_)unwritten.insert_or_assign(name,std::move(value));
        pending_.clear();
      }
      for(auto next=unwritten.begin();next!=unwritten.end();) {
        try {atomic_json(output_/next->first,next->second,false);next=unwritten.erase(next);}
        catch(const std::exception& error) {
          if(reported!=error.what()){reported=error.what();std::cerr<<"mon_capture_telemetry: "<<reported<<std::endl;}
          ++next;
        }
      }
      if(unwritten.empty())reported.clear();
      if(stopping)return;
    }
  }
 public:
  explicit TelemetryWriter(fs::path output):output_(std::move(output)),thread_([this]{run();}){}
  TelemetryWriter(const TelemetryWriter&)=delete;
  ~TelemetryWriter(){finish();}
  void publish(std::wstring name,Json value){std::lock_guard lock(mutex_);pending_.insert_or_assign(std::move(name),std::move(value));changed_.notify_one();}
  // Writes the latest values once more and joins; a failing target is dropped.
  void finish(){ {std::lock_guard lock(mutex_);stopping_=true;changed_.notify_one();}if(thread_.joinable())thread_.join();}
};
