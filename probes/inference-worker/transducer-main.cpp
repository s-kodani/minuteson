#ifdef _WIN32
// Keep Windows min/max macros out of the C++ range calculations below.
#define NOMINMAX
#endif
#include "worker.hpp"
#include "pcm-input.hpp"
#include "sherpa-api.hpp"
#include "sense-voice-text.hpp"
#include "byte-pieces.hpp"
#ifdef _WIN32
// worker.hpp maps the POSIX descriptor API; this file closes a C++ stream.
#undef close
#endif

static const SherpaOnnxOfflineRecognizer *recognizer = nullptr;
static const SherpaOnnxVoiceActivityDetector *vad = nullptr;
static std::string model_key;
// SenseVoice Small has one model file and detects the language itself; the
// transducer needs encoder, decoder and joiner. The rest of the path is shared.
static bool sense_voice = false;
// Haas-ja-v1.5 is a transducer in the NeMo layout: 128 mel bins, and tokens that
// can be single bytes of a character.
static bool nemo = false;

// ReazonSpeech writes its first token at the start of its input, however late
// the speech begins, and conditions every later token on it. When the input
// starts within speech, that first token is often wrong and the sentences before
// the one it belongs to are dropped (#397: 556 of 5263 characters lost on FLEURS
// ja; 114 when the same speech is decoded with silence before it). A recognition
// therefore gets silence in front of and behind its input, and the token times
// are shifted back, so recordings and utterance times do not change. A model
// without this property (SenseVoice, Haas) sets both to 0 where it is created in prepare().
// transducer-test-library.cpp stamps its tokens for the same lead.
struct InputPadding { int lead, tail; };
static InputPadding input_padding{2*16000, 16000/2};

static void prepare(const std::map<std::string,std::string> &o, float vad_buffer_seconds) {
    load(o.at("--library"));
    auto stable=o;
    for (const auto *key : {"wave","--file","--mon-first-frame","--mon-end-frame","--output"}) stable.erase(key);
    const std::string key=mon_json(stable).dump();
    if (recognizer && key!=model_key) throw std::runtime_error("ASR session configuration changed");
    if (!recognizer) {
        SherpaOnnxOfflineRecognizerConfig c{};
        sense_voice=o.count("--sense-voice-itn")!=0;
        nemo=o.count("--transducer-model-type")!=0;
        if (nemo && o.at("--transducer-model-type")!="nemo_transducer") throw std::runtime_error("unsupported transducer model type");
        // Only ReazonSpeech gets the silence (#397). The others decode their input as it is.
        input_padding=sense_voice||nemo?InputPadding{0,0}:InputPadding{2*16000,16000/2};
        if (sense_voice) {
            c.model_config.sense_voice.model=o.at("--model").c_str();
            c.model_config.sense_voice.language=o.at("--sense-voice-language").c_str();
            c.model_config.sense_voice.use_itn=std::stoi(o.at("--sense-voice-itn"));
        } else {
            c.model_config.transducer.encoder=o.at("--model").c_str();
            c.model_config.transducer.decoder=o.at("--decoder").c_str();
            c.model_config.transducer.joiner=o.at("--joiner").c_str();
            if (nemo) c.model_config.model_type="nemo_transducer";
            else c.model_config.modeling_unit="cjkchar";
        }
        c.model_config.tokens=o.at("--tokens").c_str();
        c.model_config.provider="cpu";
        c.model_config.num_threads=std::stoi(o.at("--threads"));
        c.feat_config.sample_rate=16000; c.feat_config.feature_dim=nemo?128:80;
        c.decoding_method="greedy_search";
        c.max_active_paths=4;
        recognizer=API(SherpaOnnxCreateOfflineRecognizer)(&c);
        if (!recognizer) throw std::runtime_error("cannot create ASR recognizer");
        model_key=key;
        if (o.at("--vad-enabled")=="1") {
            SherpaOnnxVadModelConfig v{};
            v.silero_vad.model=o.at("--vad").c_str(); v.silero_vad.window_size=512;
            v.silero_vad.threshold=std::stof(o.at("--vad-threshold"));
            v.silero_vad.min_speech_duration=std::stof(o.at("--vad-min-speech"));
            v.silero_vad.min_silence_duration=std::stof(o.at("--vad-min-silence"));
            v.silero_vad.max_speech_duration=std::stof(o.at("--vad-max-speech"));
            v.sample_rate=16000; v.num_threads=1; v.provider="cpu";
            vad=API(SherpaOnnxCreateVoiceActivityDetector)(&v,vad_buffer_seconds);
            if (!vad) throw std::runtime_error("cannot create ASR VAD");
        }
        fprintf(stderr,"mon_model_load: asr-transducer=1\n");
    }
}

// With `split`, the result is cut into several segments at a gap of 0.5 s between
// token times and after 10 s. Without it, the whole input is one segment. The
// model stamps the first token at the start of its input, however late the speech
// begins, so the gap after that token is often not a pause.
static void decode(const float *samples, int a, int b,
                   mon_json &segments, mon_json *tokens, bool split) {
    auto stream=API(SherpaOnnxCreateOfflineStream)(recognizer);
    if (!stream) throw std::runtime_error("cannot create ASR stream");
    const auto destroy_stream=[](const SherpaOnnxOfflineStream *s){API(SherpaOnnxDestroyOfflineStream)(s);};
    std::unique_ptr<const SherpaOnnxOfflineStream,decltype(destroy_stream)> owned_stream(stream,destroy_stream);
    const int lead=input_padding.lead, tail=input_padding.tail;
    std::vector<float> padded(size_t(lead)+size_t(b-a)+size_t(tail));
    std::copy_n(samples,b-a,padded.begin()+lead);
    API(SherpaOnnxAcceptWaveformOffline)(stream,16000,padded.data(),int(padded.size()));
    API(SherpaOnnxDecodeOfflineStream)(recognizer,stream);
    auto result=API(SherpaOnnxGetOfflineStreamResult)(stream);
    if (!result) throw std::runtime_error("missing ASR result");
    const auto destroy_result=[](const SherpaOnnxOfflineRecognizerResult *r){API(SherpaOnnxDestroyOfflineRecognizerResult)(r);};
    std::unique_ptr<const SherpaOnnxOfflineRecognizerResult,decltype(destroy_result)> owned_result(result,destroy_result);
    if (result->count<0 || result->count>500000 || (result->count && (!result->timestamps || !result->tokens_arr)))
        throw std::runtime_error("invalid ASR token result");
    for (int i=0;i<result->count;++i) if (!std::isfinite(result->timestamps[i]) || !result->tokens_arr[i])
        throw std::runtime_error("missing ASR timestamps or token");
    // Times in the padded input. A token in the silence before the speech starts at
    // the segment start; one in the silence after it is clamped to the segment end below.
    std::vector<TimedPiece> pieces;
    pieces.reserve(size_t(result->count));
    for (int i=0;i<result->count;++i) pieces.push_back({std::max(0.0,double(result->timestamps[i])-double(lead)/16000),result->tokens_arr[i]});
    if (nemo) {
        // The bytes of one character become one piece, so no segment can end within it.
        pieces=join_byte_pieces(pieces);
        // The model can end within a character. Such bytes become U+FFFD, as in its own tokenizer.
        for (auto &piece:pieces) piece.text=mon_json::parse(mon_json(piece.text).dump(-1,' ',false,mon_json::error_handler_t::replace)).get<std::string>();
    }
    const int count=int(pieces.size());
    const auto time_of=[&](int i){return pieces[size_t(i)].time;};
    int group_start=a; std::string text;
    for (int i=0;i<count;++i) {
        const int start=std::clamp(a+int(std::llround(time_of(i)*16000)),a,b-1);
        const int stop=i+1<count?std::clamp(a+int(std::llround(time_of(i+1)*16000)),start+1,b):b;
        const std::string &token=pieces[size_t(i)].text;
        if (text.empty())group_start=start;
        text+=token;
        if(tokens) tokens->push_back({{"startUs",int64_t(start)*1000000/16000},{"text",token}});
        const bool cut=split && i+1<count &&
            (stop-group_start>=10*16000 || time_of(i+1)-time_of(i)>=0.5);
        if (i+1==count || cut) {
            if (sense_voice || nemo) text=clean_sense_voice_text(text);
            if (!text.empty()) segments.push_back({{"startUs",int64_t(group_start)*1000000/16000},{"endUs",int64_t(stop)*1000000/16000},{"text",text}});
            text.clear();
        }
    }
    if (result->count==0 && result->text && *result->text) throw std::runtime_error("ASR text without timing");
}

#if defined(__APPLE__) || (defined(_WIN32) && defined(_M_X64))
#include "transducer-continuous.hpp"
#endif

static mon_json transcribe(const std::map<std::string,std::string> &o) {
    prepare(o,130.f);
    MonWave wave(o.at("--file"));
    const uint64_t first=std::stoull(o.at("--mon-first-frame")), end=std::stoull(o.at("--mon-end-frame"));
    if (end<=first || end-first>124ULL*16000) throw std::runtime_error("ASR input range exceeded");
    auto pcm=wave.read(first,end);
    std::vector<std::pair<int,int>> ranges;
    if (vad) {
        API(SherpaOnnxVoiceActivityDetectorReset)(vad);
        const int pad=int(std::stof(o.at("--vad-pad"))*16000);
        for (size_t i=0;i<pcm.size();i+=512) {
            float chunk[512]{}; const size_t n=std::min(size_t(512),pcm.size()-i);
            std::copy_n(pcm.data()+i,n,chunk);
            API(SherpaOnnxVoiceActivityDetectorAcceptWaveform)(vad,chunk,512);
        }
        API(SherpaOnnxVoiceActivityDetectorFlush)(vad);
        while (!API(SherpaOnnxVoiceActivityDetectorEmpty)(vad)) {
            auto segment=API(SherpaOnnxVoiceActivityDetectorFront)(vad);
            if (!segment) throw std::runtime_error("invalid VAD segment");
            const int a=std::max(0,segment->start-pad), b=std::min(int(pcm.size()),segment->start+segment->n+pad);
            if (b>a) {
                if (!ranges.empty() && a<=ranges.back().second) ranges.back().second=std::max(b,ranges.back().second);
                else ranges.emplace_back(a,b);
            }
            API(SherpaOnnxDestroySpeechSegment)(segment);
            API(SherpaOnnxVoiceActivityDetectorPop)(vad);
        }
    } else ranges.emplace_back(0,int(pcm.size()));

    mon_json segments=mon_json::array(), result_tokens=mon_json::array();
    // Chunk without overlap: native ranges have single ownership and tokens are
    // never emitted twice. Outer meeting windows retain the common ownership rule.
    // That rule gives a segment to one window by its midpoint, so segments stay
    // short here to limit what is lost or repeated at a window boundary.
    constexpr int segment_frames=30*16000;
    for (auto range:ranges) for (int a=range.first;a<range.second;a+=segment_frames) {
        const int b=std::min(range.second,a+segment_frames);
        decode(pcm.data()+a,a,b,segments,&result_tokens,true);
    }
    mon_json models={{"model",o.at("--model")}};
    for (auto slot:{"decoder","joiner","library","tokens"})
        if (!sense_voice || std::string(slot)=="library" || std::string(slot)=="tokens") models[slot]=o.at(std::string("--")+slot);
    mon_json output={{"schemaVersion",1},{"backendId",sense_voice?"sherpa-onnx-sense-voice":nemo?"sherpa-onnx-nemo-transducer":"sherpa-onnx-transducer"},{"models",models},
        {"durationUs",int64_t(pcm.size())*1000000/16000},{"segments",segments},{"tokens",result_tokens}};
    return output;
}
static int infer(const std::string &kind,int argc,char **argv) {
    if (kind!="asr-transducer") return 2;
    auto o=options(argc,argv);
#if defined(__APPLE__) || (defined(_WIN32) && defined(_M_X64))
    if (o.count("--mon-continuous-vad-v1")) return transcribe_continuous(o);
#endif
    auto output=transcribe(o);
    std::ofstream file(std::filesystem::u8path(o.at("--output")),std::ios::binary); file<<output.dump(); file.close();
    if(!file)throw std::runtime_error("cannot write ASR output");
    return 0;
}
int main(int argc,char **argv) {
#if defined(_WIN32) && defined(_M_X64)
    if (argc == 2 && std::string(argv[1]) == "--mon-capabilities") {
        return std::puts(mon_continuous::capability) < 0 ? 3 : 0;
    }
#endif
    int result=2;
    try {
        result=(argc==2 && std::string(argv[1])=="--mon-resident-v1")?mon_loop(argc,argv,infer):infer("asr-transducer",argc,argv);
    } catch(const std::exception &e) {fprintf(stderr,"ASR: %s\n",e.what());result=3;}
    if(vad)API(SherpaOnnxDestroyVoiceActivityDetector)(vad);
    if(recognizer)API(SherpaOnnxDestroyOfflineRecognizer)(recognizer);
    return result;
}
