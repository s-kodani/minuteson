#pragma once

// Only observations are coalesced. Each report carries the producer's ordered,
// bounded transition history (including droppedThrough), not sampled events.
// Durable journal commits and transient telemetry never block PCM writing.
class MetadataWorker {
  // Non-durable status files are rewritten when their content changes, and
  // otherwise only as a heartbeat. The app judges freshness from the file's
  // mtime (FRESH_MS = 5000), so a heartbeat must stay well inside that.
  static constexpr auto status_heartbeat=std::chrono::milliseconds(500);
  // The producer publishes every 250 ms; accept a report that arrives slightly
  // before its heartbeat is due rather than waiting a whole extra period.
  static constexpr auto arrival_slack=std::chrono::milliseconds(50);
  struct Observation {Json value;std::chrono::milliseconds heartbeat{0};};
  using Clock=std::chrono::steady_clock;
  static Json without_revision(Json value){if(value.is_object())value.erase("revision");return value;}
  fs::path output_;
  std::string owner_;
  std::mutex mutex_;
  std::condition_variable changed_;
  std::map<std::wstring, Observation> pending_;
  std::optional<Json> report_;
  std::optional<Json> manifest_;
  Json persistence_=nullptr;
  std::string error_;
  bool stopping_=false;
  std::thread thread_;
  void run() {
    // Under heavy PC load a commit thread at normal priority waits behind
    // ordinary work; the journal then lags the audio it describes.
    ScopedAudioPriority priority;
    std::uint64_t committed=0,diagnostic_revision=0;
    Json last_committed=nullptr,last_status=nullptr,last_journal=nullptr;
    struct Written {Json content;Clock::time_point at;};
    std::map<std::wstring,Written> written;
    std::optional<Clock::time_point> status_at,journal_at;
    for(;;) {
      std::map<std::wstring,Observation> files;
      std::optional<Json> report;
      std::optional<Json> manifest;
      {
        std::unique_lock lock(mutex_);
        // Sleep until something is published or the next journal heartbeat is
        // due; an idle worker does not wake on a fixed short timer.
        const auto due=journal_at&&!persistence_.is_null()?*journal_at+status_heartbeat:Clock::now()+status_heartbeat;
        changed_.wait_until(lock,due,[&]{return stopping_||report_||manifest_||!pending_.empty();});
        if(!report_&&!manifest_&&pending_.empty()&&stopping_)break;
        files.swap(pending_);report.swap(report_);manifest.swap(manifest_);
      }
      try {
        const auto now=Clock::now();
        if(manifest)atomic_json(output_/L"manifest.json",*manifest);
        if(report) {
          const auto revision=report->at("report").at("revision").get<std::uint64_t>();
          Json content=*report;content["report"]["revision"]=0;
          if(content!=last_committed) {
            bool saved=false;
            try {atomic_json(output_/L"input-events.json",*report);committed=revision;saved=true;last_committed=content;}
            catch(const std::exception& error){std::lock_guard lock(mutex_);error_=error.what();}
            if(committed) {
              Json result={{"requestedRevision",revision},{"committedRevision",committed},{"state",saved?"confirmed":"failed"},{"closed",report->at("sealed")}};
              std::lock_guard lock(mutex_);persistence_=result;if(saved)error_.clear();
            }
          }
          // A report identical to the last one (apart from its revision) only
          // refreshes the file as a heartbeat; the revision still advances.
          const bool sealed=report->at("sealed")==true;
          if(sealed||!status_at||content!=last_status||now+arrival_slack>=*status_at+status_heartbeat) {
            atomic_json(output_/L"input-status.json",report->at("report"),false);
            last_status=content;status_at=now;
          }
        }
        // This heartbeat certifies the last journal commit only. It never
        // refreshes old input levels or old binding/connectivity reports.
        Json result;{std::lock_guard lock(mutex_);result=persistence_;}
        if(!result.is_null()&&(!journal_at||result!=last_journal||now>=*journal_at+status_heartbeat)) {
          atomic_json(output_/L"input-journal-status.json",Json{{"schemaVersion",1},{"ownerId",owner_},{"revision",++diagnostic_revision},{"persistence",result}},false);
          last_journal=result;journal_at=now;
        }
        for(auto& [name,observation]:files) {
          auto content=without_revision(observation.value);
          auto previous=written.find(name);
          const bool due=previous==written.end()||content!=previous->second.content||
            (observation.heartbeat.count()&&now+arrival_slack>=previous->second.at+observation.heartbeat);
          if(!due)continue;
          atomic_json(output_/name,observation.value,false);
          written.insert_or_assign(name,Written{std::move(content),now});
        }
      }catch(const std::exception& error){std::lock_guard lock(mutex_);error_=error.what();}
    }
  }
 public:
  MetadataWorker(fs::path output,std::string owner):output_(std::move(output)),owner_(std::move(owner)),thread_([this]{run();}){}
  MetadataWorker(const MetadataWorker&)=delete;
  ~MetadataWorker(){finish();}
  void publish(Json report,bool sealed){std::lock_guard lock(mutex_);report_=Json{{"schemaVersion",1},{"sealed",sealed},{"report",std::move(report)}};changed_.notify_one();}
  // `heartbeat` of zero writes only when the content (ignoring its revision)
  // changes; otherwise an unchanged value is also refreshed at that interval.
  void observe(std::wstring name,Json value,std::chrono::milliseconds heartbeat=std::chrono::milliseconds(0)){std::lock_guard lock(mutex_);pending_.insert_or_assign(std::move(name),Observation{std::move(value),heartbeat});changed_.notify_one();}
  void manifest(Json value){std::lock_guard lock(mutex_);manifest_=std::move(value);changed_.notify_one();}
  void finish(){ {std::lock_guard lock(mutex_);stopping_=true;changed_.notify_one();}if(thread_.joinable())thread_.join();}
  Json persistence(){std::lock_guard lock(mutex_);return persistence_;}
  std::string error(){std::lock_guard lock(mutex_);return error_;}
};
