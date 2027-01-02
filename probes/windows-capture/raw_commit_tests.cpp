// The segmented raw writer which the product no longer records with. It makes the
// four-hour fixture for measuring the reader of those recordings:
//   mon-windows-raw-commit-tests --raw-four-hour-fixture <new empty absolute directory>
#define wmain unused_capture_entry
#include "main.cpp"
#undef wmain
#include <fstream>
namespace product {
#include "raw_segments.h"
}

void require(bool ok,const char* message){if(!ok)throw std::runtime_error(message);}
struct Temporary {
  fs::path path=fs::temp_directory_path()/(L"mon-raw-commit-"+std::to_wstring(GetCurrentProcessId())+L"-"+std::to_wstring(product::qpc()));
  Temporary(){if(!path.is_absolute()||!fs::create_directory(path))throw std::runtime_error("test directory already exists");}
  ~Temporary(){std::error_code ignored;fs::remove_all(path,ignored);}
};
std::vector<BYTE> bytes(const fs::path& path){std::ifstream file(path,std::ios::binary);return {std::istreambuf_iterator<char>(file),{}};}
product::Json json(const fs::path& path){auto value=bytes(path);return product::Json::parse(value.begin(),value.end());}
constexpr const char* owner="735027d4-a03e-43d3-830a-21e767dfaf88";

void commit_failure(const char* fault){
  using namespace product;
  Temporary directory;auto pending=std::make_shared<StoragePending>();
  auto writer=std::make_shared<RawCommitWorker>(pending,[&](const char* stage,const RawCommitJob& job){
    if(std::string_view(stage)==fault&&job.after.segments==2)throw std::runtime_error(std::string("injected ")+fault);
  });
  RawSegments raw(directory.path,owner,"microphone",1,writer);
  std::vector<float> samples(480,0.25f);
  bool failed=false;
  try{
    for(unsigned packet=0;packet<800;++packet)raw.append(samples.data(),480,100000000ULL+packet*100000,false);
    raw.finish();writer->wait();
  }catch(const std::exception&){failed=true;}
  try{writer->wait();}catch(const std::exception&){failed=true;}
  require(failed,"injected storage failure was hidden");
  const auto tip=json(directory.path/L"raw-microphone.json");
  const auto expected=std::string_view(fault)=="closed_tip"?2:1;
  require(tip["sealedSegments"]==expected&&tip["producerClosed"]==false,"failure advanced or closed an uncommitted raw prefix");
  require(raw.status()["sealedSegments"]==expected&&raw.stored_frames()==expected*64000,"failure snapshot includes queued/planned audio");
  require(fs::exists(directory.path/L"raw-microphone-00000001.caf")&&fs::exists(directory.path/L"raw-microphone-00000001.json"),"failure removed recoverable durable audio");
}

void planned_prefix_limit(){
  using namespace product;
  Temporary directory;auto pending=std::make_shared<StoragePending>();auto writer=std::make_shared<RawCommitWorker>(pending);
  RawSegments raw(directory.path,owner,"microphone",1,writer);
  raw.prefix.segments=static_cast<std::uint32_t>(mon_capture_limit(MonLimitMaxSegments));
  std::vector<float> samples(480,0.25f);bool failed=false;
  try{for(unsigned packet=0;packet<401;++packet)raw.append(samples.data(),480,100000000ULL+packet*100000,false);}catch(const std::exception&){failed=true;}
  writer->wait();
  require(failed&&raw.stored_frames()==0&&json(directory.path/L"raw-microphone.json")["sealedSegments"]==0,"planned capacity failure advanced durable prefix");
  unsigned files=0;for(const auto& file:fs::directory_iterator(directory.path)){(void)file;++files;}
  require(files==1,"prefix preflight wrote audio before rejecting capacity");
}

void four_hour_fixture(const fs::path& directory){
  if(!directory.is_absolute()||!fs::is_directory(directory)||!fs::is_empty(directory))throw std::runtime_error("fixture requires a new empty absolute directory");
  auto pending=std::make_shared<product::StoragePending>();auto writer=std::make_shared<product::RawCommitWorker>(pending);
  product::RawSegments raw(directory,"6ed98cb6-1658-4e35-ab1c-6c98d82abc58","microphone",1,writer);
  std::vector<float> packet(48000,0.125f);std::size_t maximum=0;
  for(std::uint64_t second=0;second<14400;++second){raw.append(packet.data(),48000,90000000000ULL+second*10000000ULL,second%901==0);maximum=std::max(maximum,raw.pcm.capacity());if(second%4==3)writer->wait();}
  raw.finish();writer->wait();if(raw.stored_frames()!=230400000||raw.prefix.segments!=3600||maximum>64000*2+68)throw std::runtime_error("raw fixture exceeded duration or memory contract");
  std::cout<<product::Json{{"frames",raw.prefix.frames},{"segments",raw.prefix.segments},{"maximumPendingPcmBytes",maximum},{"durationSeconds",14400}}.dump()<<std::endl;
}

int wmain(int argc,wchar_t** argv){try{
  if(argc==3&&std::wstring_view(argv[1])==L"--raw-four-hour-fixture"){four_hour_fixture(argv[2]);return 0;}
  require(argc==1,"unknown raw writer test option");
  planned_prefix_limit();
  for(const auto* stage:{"raw_create","raw_write","raw_sync","raw_verify","receipt","tip","closed_tip"})commit_failure(stage);
  std::cout<<"raw writer: planned capacity and durable failure prefixes passed\n";
  return 0;
}catch(const std::exception& error){std::cerr<<error.what()<<'\n';return 1;}}
