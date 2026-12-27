// A stand-in for the sherpa-onnx C API, used only by the CTest of the
// transducer worker. It needs no model and returns synthetic data: two speech
// segments, each recognized as the same token sequence. With the SenseVoice
// configuration, the first segment is recognized as text with ITN spaces and the
// second as nothing but spaces. With the NeMo configuration, the text has byte pieces.
// Audio that is not all zeros is cut by its loudness instead of the two fixed segments.
#include "c-api.h"
#include <algorithm>
#include <cstdint>
#include <string>
#include <vector>

namespace {
struct Speech { int32_t first, end; };
// Separated by 1.5 s, and each short enough for the decoder limit.
constexpr Speech speech[] = {{1600, 14 * 16000}, {15 * 16000 + 8000, 29 * 16000}};
int32_t fed = 0, popped = 0, ready = 0;

// Speech starts with sound and ends after 0.5 s without it, like the default settings.
constexpr int32_t min_silence = 8000;
bool by_loudness = false, talking = false;
int32_t talk_first = 0, talk_end = 0;
std::vector<Speech> heard;
int32_t segments() { return by_loudness ? static_cast<int32_t>(heard.size()) : ready; }

// "a" is stamped at the start long before the next token, "d" follows a pause of
// 0.8 s, and the tokens from "d" on run for more than 10 s without a pause. Like
// the real model, it stamps the first token at the start of its input and the
// rest after the 2 s of silence that the worker puts in front of the speech
// (input_padding in transducer-main.cpp). "x" comes inside that silence and "z"
// inside the 0.5 s of silence behind the speech: the worker keeps both and
// moves them to the start and the end of the input.
constexpr float lead = 2.0f;
int32_t accepted = 0;
std::vector<float> times;
std::vector<const char *> tokens;
void fill_tokens() {
    times = {0.0f, 1.0f, lead + 2.0f, lead + 2.2f, lead + 3.0f};
    tokens = {"a", "x", "b", "c", "d"};
    for (int i = 1; i <= 26; ++i) {
        times.push_back(lead + 3.0f + 0.4f * i);
        tokens.push_back("e");
    }
    times.push_back(static_cast<float>(accepted) / 16000.0f - 0.1f);
    tokens.push_back("z");
}
// What the SenseVoice model of the configuration returns, one result per call.
bool sense_voice = false;
int32_t decoded = 0;
std::vector<float> sense_times = {0.1f, 0.3f, 0.5f, 0.7f, 0.9f, 1.1f, 1.3f, 1.5f, 1.7f, 1.9f, 2.1f, 2.3f};
std::vector<const char *> sense_tokens = {" ", "\xe4\xbb\x8a", " \xe6\x97\xa5", "\xe3\x81\xaf", " ", "\xe6\x99\xb4\xe3\x82\x8c", "\xe3\x80\x82", " ", "Hello", " world", " ", "\xe3\x80\x80"};
std::vector<float> blank_times = {0.1f, 0.4f};
std::vector<const char *> blank_tokens = {" ", "\xe3\x80\x80"};
// What the NeMo model of the configuration returns: a leading space, and a character
// in three byte pieces with a pause of more than 0.5 s inside it. The last character
// has no last byte.
bool nemo = false;
std::vector<float> nemo_times = {0.1f, 0.2f, 0.3f, 0.4f, 1.2f, 1.3f, 1.4f, 1.5f};
std::vector<const char *> nemo_tokens = {" ", "\xe4\xbb\x8a", "<0xE5>", "<0x8F>", "<0xB1>", "\xe3\x80\x82", "<0xE5>", "<0x8F>"};
int placeholder = 0;
template <typename T> const T *handle() { return reinterpret_cast<const T *>(&placeholder); }
}

const char *SherpaOnnxGetVersionStr() { return "1.13.8"; }
const char *SherpaOnnxGetGitSha1() { return "11afbd00"; }

const SherpaOnnxOfflineRecognizer *SherpaOnnxCreateOfflineRecognizer(const SherpaOnnxOfflineRecognizerConfig *config) {
    const auto &model = config->model_config.sense_voice;
    sense_voice = model.model != nullptr && model.language != nullptr && std::string(model.language) == "auto" &&
                  model.use_itn == 1 && config->model_config.transducer.encoder == nullptr;
    const char *type = config->model_config.model_type;
    nemo = type != nullptr && std::string(type) == "nemo_transducer" && config->feat_config.feature_dim == 128 &&
           config->model_config.modeling_unit == nullptr && config->model_config.transducer.encoder != nullptr;
    return handle<SherpaOnnxOfflineRecognizer>();
}
void SherpaOnnxDestroyOfflineRecognizer(const SherpaOnnxOfflineRecognizer *) {}
const SherpaOnnxOfflineStream *SherpaOnnxCreateOfflineStream(const SherpaOnnxOfflineRecognizer *) {
    return handle<SherpaOnnxOfflineStream>();
}
void SherpaOnnxDestroyOfflineStream(const SherpaOnnxOfflineStream *) {}
void SherpaOnnxAcceptWaveformOffline(const SherpaOnnxOfflineStream *, int32_t, const float *, int32_t n) { accepted = n; }
void SherpaOnnxDecodeOfflineStream(const SherpaOnnxOfflineRecognizer *, const SherpaOnnxOfflineStream *) {}
const SherpaOnnxOfflineRecognizerResult *SherpaOnnxGetOfflineStreamResult(const SherpaOnnxOfflineStream *) {
    fill_tokens();
    auto *result = new SherpaOnnxOfflineRecognizerResult{};
    const bool blank = sense_voice && decoded++ % 2 == 1;
    auto &t = nemo ? nemo_times : sense_voice ? (blank ? blank_times : sense_times) : times;
    auto &k = nemo ? nemo_tokens : sense_voice ? (blank ? blank_tokens : sense_tokens) : tokens;
    result->count = static_cast<int32_t>(t.size());
    result->timestamps = t.data();
    result->tokens_arr = k.data();
    return result;
}
void SherpaOnnxDestroyOfflineRecognizerResult(const SherpaOnnxOfflineRecognizerResult *result) { delete result; }

const SherpaOnnxVoiceActivityDetector *SherpaOnnxCreateVoiceActivityDetector(const SherpaOnnxVadModelConfig *, float) {
    return handle<SherpaOnnxVoiceActivityDetector>();
}
void SherpaOnnxDestroyVoiceActivityDetector(const SherpaOnnxVoiceActivityDetector *) {}
void SherpaOnnxVoiceActivityDetectorReset(const SherpaOnnxVoiceActivityDetector *) {
    fed = popped = ready = 0;
    by_loudness = talking = false;
    heard.clear();
}
void SherpaOnnxVoiceActivityDetectorAcceptWaveform(const SherpaOnnxVoiceActivityDetector *, const float *samples, int32_t n) {
    const bool sound = std::any_of(samples, samples + n, [](float sample) { return sample != 0; });
    if (sound && !talking) talk_first = fed;
    fed += n;
    if (sound) {
        by_loudness = talking = true;
        talk_end = fed;
    } else if (talking && fed - talk_end >= min_silence) {
        heard.push_back({talk_first, talk_end});
        talking = false;
    }
    // Like the real detector, report a segment shortly after its speech ends.
    while (ready < 2 && fed >= speech[ready].end + 16000) ++ready;
}
int32_t SherpaOnnxVoiceActivityDetectorDetected(const SherpaOnnxVoiceActivityDetector *) { return talking; }
void SherpaOnnxVoiceActivityDetectorFlush(const SherpaOnnxVoiceActivityDetector *) {
    if (talking) heard.push_back({talk_first, fed});
    talking = false;
}
int32_t SherpaOnnxVoiceActivityDetectorEmpty(const SherpaOnnxVoiceActivityDetector *) { return popped >= segments(); }
const SherpaOnnxSpeechSegment *SherpaOnnxVoiceActivityDetectorFront(const SherpaOnnxVoiceActivityDetector *) {
    auto *segment = new SherpaOnnxSpeechSegment{};
    const Speech &next = by_loudness ? heard[popped] : speech[popped];
    segment->start = next.first;
    segment->n = next.end - next.first;
    return segment;
}
void SherpaOnnxVoiceActivityDetectorPop(const SherpaOnnxVoiceActivityDetector *) { ++popped; }
void SherpaOnnxDestroySpeechSegment(const SherpaOnnxSpeechSegment *segment) { delete segment; }
