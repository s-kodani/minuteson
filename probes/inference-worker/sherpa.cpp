#include "worker.hpp"
#include "pcm-input.hpp"
#include "sherpa-api.hpp"
#ifdef _WIN32
// worker.hpp maps the POSIX descriptor API; this file closes a C++ stream.
#undef close
#endif
#include "onnxruntime_c_api.h"
static const SherpaOnnxOfflineSpeakerDiarization *diarizer = nullptr;
static const SherpaOnnxSpeakerEmbeddingExtractor *extractor = nullptr;
static std::string diarizer_key, extractor_key;
static int progress(int32_t done,int32_t total,void *) {
    if (total>0) fprintf(stderr,"progress %.2f%%\n",100.0*done/total);
    return 0;
}
static int diarize(std::map<std::string,std::string> &o) {
    load(o.at("--library"));
    // The C ABI treats zero as "use default" for these settings. Echo and
    // freeze the effective configuration, rather than claiming a disabled filter.
    if (std::stof(o.at("--min-duration-on"))==0) o["--min-duration-on"]="0.3";
    if (std::stof(o.at("--min-duration-off"))==0) o["--min-duration-off"]="0.5";
    if (std::stof(o.at("--clustering.cluster-threshold"))==0) o["--clustering.cluster-threshold"]="0.5";
    SherpaOnnxOfflineSpeakerDiarizationConfig c{};
    c.segmentation.pyannote.model=o.at("--segmentation.pyannote-model").c_str();
    c.segmentation.pyannote.window_shift_ratio=std::stof(o.at("--segmentation.pyannote-window-shift-ratio"));
    c.segmentation.num_threads=std::stoi(o.at("--segmentation.num-threads")); c.segmentation.provider="cpu";
    c.embedding.model=o.at("--embedding.model").c_str(); c.embedding.num_threads=std::stoi(o.at("--embedding.num-threads")); c.embedding.provider="cpu";
    c.clustering.num_clusters=std::stoi(o.at("--clustering.num-clusters")); c.clustering.threshold=std::stof(o.at("--clustering.cluster-threshold"));
    c.min_duration_on=std::stof(o.at("--min-duration-on")); c.min_duration_off=std::stof(o.at("--min-duration-off"));
    auto stable=o; stable.erase("wave"); stable.erase("--mon-first-frame"); stable.erase("--mon-end-frame"); stable.erase("--clustering.num-clusters");
    std::string key=mon_json(stable).dump();
    if (!diarizer) {
        diarizer=API(SherpaOnnxCreateOfflineSpeakerDiarization)(&c); if (!diarizer) return 3;
        diarizer_key=key; fprintf(stderr,"mon_model_load: diarizer=1\n");
    } else if (diarizer_key!=key) throw std::runtime_error("diarizer configuration changed");
    API(SherpaOnnxOfflineSpeakerDiarizationSetConfig)(diarizer,&c);
    // Keep the existing strict config-echo parser and saved stdout format.
    printf("OfflineSpeakerDiarizationConfig(segmentation=OfflineSpeakerSegmentationModelConfig(pyannote=OfflineSpeakerSegmentationPyannoteModelConfig(model=\"%s\", window_shift_ratio=%s), num_threads=%s, debug=False, provider=\"cpu\"), embedding=SpeakerEmbeddingExtractorConfig(model=\"%s\", num_threads=%s, debug=False, provider=\"cpu\"), clustering=FastClusteringConfig(num_clusters=%s, threshold=%s, compute_confidence=False), min_duration_on=%s, min_duration_off=%s)\nStarted\n",
        c.segmentation.pyannote.model,o.at("--segmentation.pyannote-window-shift-ratio").c_str(),o.at("--segmentation.num-threads").c_str(),
        c.embedding.model,o.at("--embedding.num-threads").c_str(),o.at("--clustering.num-clusters").c_str(),o.at("--clustering.cluster-threshold").c_str(),
        o.at("--min-duration-on").c_str(),o.at("--min-duration-off").c_str());

    MonWave wave(o.at("wave"));
    const uint64_t first=o.count("--mon-first-frame")?std::stoull(o.at("--mon-first-frame")):0;
    const uint64_t end=o.count("--mon-end-frame")?std::stoull(o.at("--mon-end-frame")):wave.frames;
    auto pcm=wave.read(first,end);
    auto result=std::unique_ptr<const SherpaOnnxOfflineSpeakerDiarizationResult,decltype(API(SherpaOnnxOfflineSpeakerDiarizationDestroyResult))>(API(SherpaOnnxOfflineSpeakerDiarizationProcessWithCallback)(diarizer,pcm.data(),int32_t(pcm.size()),progress,nullptr),API(SherpaOnnxOfflineSpeakerDiarizationDestroyResult));
    if (!result) return 3;
    auto segments=std::unique_ptr<const SherpaOnnxOfflineSpeakerDiarizationSegment,decltype(API(SherpaOnnxOfflineSpeakerDiarizationDestroySegment))>(API(SherpaOnnxOfflineSpeakerDiarizationResultSortByStartTime)(result.get()),API(SherpaOnnxOfflineSpeakerDiarizationDestroySegment));
    auto count=API(SherpaOnnxOfflineSpeakerDiarizationResultGetNumSegments)(result.get());
    for (int i=0;i<count;++i) printf("%.3f -- %.3f speaker_%02d\n",segments.get()[i].start,segments.get()[i].end,segments.get()[i].speaker);
    return 0;
}
// The feature extractor takes its memory from an arena that this worker registers
// with ONNX Runtime, to choose the size of the arena's first block. ONNX
// Runtime's own arena grows in blocks of 1, 2, 4 ... MiB, and a window of another
// length then lands on pages of those blocks that no earlier request touched:
// TitaNet's resident memory grew by about 100 MiB after the first request (#388).
// 256 MiB is the smallest size measured that kept both TitaNet small and ERes2Net
// base stable; with 128, 192 or 384 MiB one of the two still needed at least
// 40 MiB more. Pages of the block that no request touches do not become resident.
static constexpr size_t kExtractorArenaFirstBlockBytes = size_t(256)<<20;
static const OrtApi *ort_api = nullptr;
// Holds the environment, and so the registered arena, until the extractor is gone.
static OrtEnv *ort_env = nullptr;
// Returns why the arena could not be registered, or an empty string.
static std::string register_extractor_arena() {
    #ifdef _WIN32
    // Unlike dlsym, GetProcAddress does not search the dependencies of a library.
    // Loading sherpa-onnx has already loaded the onnxruntime.dll beside it.
    const HMODULE runtime=GetModuleHandleW(L"onnxruntime.dll");
    const auto base=runtime?reinterpret_cast<decltype(&OrtGetApiBase)>(GetProcAddress(runtime,"OrtGetApiBase")):nullptr;
    #else
    const auto base=reinterpret_cast<decltype(&OrtGetApiBase)>(dlsym(library,"OrtGetApiBase"));
    #endif
    if (!base) return "OrtGetApiBase not found";
    ort_api=base()->GetApi(ORT_API_VERSION);
    if (!ort_api) return "ONNX Runtime does not provide API version "+std::to_string(ORT_API_VERSION);
    std::string reason;
    const auto succeeded=[&reason](OrtStatus *status) {
        if (!status) return true;
        reason=ort_api->GetErrorMessage(status); ort_api->ReleaseStatus(status);
        return false;
    };
    OrtMemoryInfo *memory=nullptr; OrtArenaCfg *arena=nullptr;
    const char *keys[]={"initial_chunk_size_bytes"}; const size_t values[]={kExtractorArenaFirstBlockBytes};
    // The environment is one per process: this is the one sherpa-onnx uses too.
    if (succeeded(ort_api->CreateEnv(ORT_LOGGING_LEVEL_ERROR,"mon",&ort_env))
        && succeeded(ort_api->CreateCpuMemoryInfo(OrtArenaAllocator,OrtMemTypeDefault,&memory))
        && succeeded(ort_api->CreateArenaCfgV2(keys,values,1,&arena)))
        succeeded(ort_api->CreateAndRegisterAllocator(ort_env,memory,arena));
    if (arena) ort_api->ReleaseArenaCfg(arena);
    if (memory) ort_api->ReleaseMemoryInfo(memory);
    return reason;
}
// ONNX Runtime's memory pattern takes a second block when an input length repeats
// and keeps it beside the memory of the first run: about 150 MiB more for a 30 s
// window, while results and speed are the same without it (#385). Only a session
// with use_env_allocators takes the registered arena; the diarizer's sessions do
// not set it. The pinned sherpa-onnx accepts these settings only in a file named
// by the provider string, which it reads while creating the session. The worker
// has no temporary directory of its own, so the file lives in the unit directory
// until then.
struct ExtractorSettings {
    std::filesystem::path path=mon_log_path(mon_unit_directory,"extractor-session.config");
    explicit ExtractorSettings(bool registered_arena) {
        std::ofstream file(path,std::ios::binary);
        file << "EnableMemPattern=0\n";
        if (registered_arena) file << "SessionConfig.session.use_env_allocators=1\n";
        file.close();
        if (!file) throw std::runtime_error("cannot write extractor settings");
    }
    ~ExtractorSettings() { std::error_code ignored; std::filesystem::remove(path,ignored); }
    std::string provider() const { const auto text=path.u8string(); return "cpu:"+std::string(text.begin(),text.end()); }
};
static int embedding(std::map<std::string,std::string> &o) {
    load(o.at("--library"));
    const std::string key=o.at("--model")+":"+o.at("--threads");
    if (!extractor) {
        // Without the arena the results are the same, so the job goes on.
        const std::string unavailable=register_extractor_arena();
        if (unavailable.empty()) fprintf(stderr,"mon_extractor_arena: registered first_block_mib=%zu\n",kExtractorArenaFirstBlockBytes>>20);
        else fprintf(stderr,"mon_extractor_arena: unavailable, using the default arena: %s\n",unavailable.c_str());
        const ExtractorSettings settings(unavailable.empty()); const std::string provider=settings.provider();
        SherpaOnnxSpeakerEmbeddingExtractorConfig c{}; c.model=o.at("--model").c_str(); c.num_threads=std::stoi(o.at("--threads")); c.provider=provider.c_str();
        extractor=API(SherpaOnnxCreateSpeakerEmbeddingExtractor)(&c); if (!extractor) return 3;
        extractor_key=key; fprintf(stderr,"mon_model_load: extractor=1\n");
    } else if (key!=extractor_key) throw std::runtime_error("extractor configuration changed");
    const uint64_t first=std::stoull(o.at("--first-frame")), end=std::stoull(o.at("--end-frame"));
    if (end<=first || end-first>480000) return 3;
    // Only read the selected PCM window, rather than loading an entire long
    // recording again for every feature request. Parent validates this WAV.
    MonWave wave(o.at("--wave"));
    auto samples=wave.read(first,end);
    auto stream=std::unique_ptr<const SherpaOnnxOnlineStream,decltype(API(SherpaOnnxDestroyOnlineStream))>(API(SherpaOnnxSpeakerEmbeddingExtractorCreateStream)(extractor),API(SherpaOnnxDestroyOnlineStream));
    if (!stream) return 3;
    API(SherpaOnnxOnlineStreamAcceptWaveform)(stream.get(),16000,samples.data(),samples.size()); API(SherpaOnnxOnlineStreamInputFinished)(stream.get());
    int dimension=API(SherpaOnnxSpeakerEmbeddingExtractorDim)(extractor); if (dimension<1 || dimension>4096) return 3;
    mon_json bits=nullptr, reason="insufficient_audio"; std::string status="unavailable";
    if (API(SherpaOnnxSpeakerEmbeddingExtractorIsReady)(extractor,stream.get())) {
        auto vector=std::unique_ptr<const float,decltype(API(SherpaOnnxSpeakerEmbeddingExtractorDestroyEmbedding))>(API(SherpaOnnxSpeakerEmbeddingExtractorComputeEmbedding)(extractor,stream.get()),API(SherpaOnnxSpeakerEmbeddingExtractorDestroyEmbedding));
        if (!vector) return 3;
        double norm=0; bool finite=true; bits=mon_json::array();
        for (int i=0;i<dimension;++i) { float v=vector.get()[i]; finite &= std::isfinite(v); norm+=double(v)*v; uint32_t raw; std::memcpy(&raw,&v,4); char hex[9]; std::snprintf(hex,sizeof(hex),"%08x",raw); bits.push_back(std::string(hex)); }
        if (!finite) reason="non_finite_embedding";
        else if (!std::isfinite(norm) || std::sqrt(norm)<=1e-12) reason="zero_embedding";
        else { status="ready"; reason=nullptr; }
        if (status!="ready") bits=nullptr;
    }
    std::cout << mon_json{{"schemaVersion",1},{"engine","sherpa-onnx"},{"engineVersion","1.13.8"},{"sampleRate",16000},{"firstFrame",first},{"endFrame",end},{"dimension",dimension},{"status",status},{"reason",reason},{"vectorBits",bits}}.dump();
    return 0;
}
int main(int argc,char **argv) {
    int result=mon_loop(argc,argv,[](const std::string &kind,int n,char **a) { auto o=options(n,a); if (kind=="sherpa") return diarize(o); if (kind=="embedding") return embedding(o); return 2; });
    if (extractor) API(SherpaOnnxDestroySpeakerEmbeddingExtractor)(extractor);
    if (diarizer) API(SherpaOnnxDestroyOfflineSpeakerDiarization)(diarizer);
    if (ort_env) ort_api->ReleaseEnv(ort_env);
    if (library) {
        #ifdef _WIN32
        FreeLibrary(reinterpret_cast<HMODULE>(library));
        #else
        dlclose(library);
        #endif
    }
    return result;
}
