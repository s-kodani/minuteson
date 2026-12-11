// A stand-in for the sherpa-onnx C API, used only by the CTest of the
// transducer worker. It needs no model and returns synthetic data: two speech
// segments, each recognized as the same token sequence.
#include "c-api.h"
#include <cstdint>
#include <vector>

namespace {
struct Speech { int32_t first, end; };
// Separated by 1.5 s, and each short enough for the 15 s decoder limit.
constexpr Speech speech[] = {{1600, 14 * 16000}, {15 * 16000 + 8000, 29 * 16000}};
int32_t fed = 0, popped = 0, ready = 0;

// "a" is stamped at the start long before the next token, "d" follows a pause of
// 0.8 s, and the tokens from "d" on run for more than 10 s without a pause.
std::vector<float> times;
std::vector<const char *> tokens;
void fill_tokens() {
    if (!times.empty()) return;
    times = {0.0f, 2.0f, 2.2f, 3.0f};
    tokens = {"a", "b", "c", "d"};
    for (int i = 1; i <= 26; ++i) {
        times.push_back(3.0f + 0.4f * i);
        tokens.push_back("e");
    }
}
int placeholder = 0;
template <typename T> const T *handle() { return reinterpret_cast<const T *>(&placeholder); }
}

const char *SherpaOnnxGetVersionStr() { return "1.13.8"; }
const char *SherpaOnnxGetGitSha1() { return "11afbd00"; }

const SherpaOnnxOfflineRecognizer *SherpaOnnxCreateOfflineRecognizer(const SherpaOnnxOfflineRecognizerConfig *) {
    return handle<SherpaOnnxOfflineRecognizer>();
}
void SherpaOnnxDestroyOfflineRecognizer(const SherpaOnnxOfflineRecognizer *) {}
const SherpaOnnxOfflineStream *SherpaOnnxCreateOfflineStream(const SherpaOnnxOfflineRecognizer *) {
    return handle<SherpaOnnxOfflineStream>();
}
void SherpaOnnxDestroyOfflineStream(const SherpaOnnxOfflineStream *) {}
void SherpaOnnxAcceptWaveformOffline(const SherpaOnnxOfflineStream *, int32_t, const float *, int32_t) {}
void SherpaOnnxDecodeOfflineStream(const SherpaOnnxOfflineRecognizer *, const SherpaOnnxOfflineStream *) {}
const SherpaOnnxOfflineRecognizerResult *SherpaOnnxGetOfflineStreamResult(const SherpaOnnxOfflineStream *) {
    fill_tokens();
    auto *result = new SherpaOnnxOfflineRecognizerResult{};
    result->count = static_cast<int32_t>(times.size());
    result->timestamps = times.data();
    result->tokens_arr = tokens.data();
    return result;
}
void SherpaOnnxDestroyOfflineRecognizerResult(const SherpaOnnxOfflineRecognizerResult *result) { delete result; }

const SherpaOnnxVoiceActivityDetector *SherpaOnnxCreateVoiceActivityDetector(const SherpaOnnxVadModelConfig *, float) {
    return handle<SherpaOnnxVoiceActivityDetector>();
}
void SherpaOnnxDestroyVoiceActivityDetector(const SherpaOnnxVoiceActivityDetector *) {}
void SherpaOnnxVoiceActivityDetectorReset(const SherpaOnnxVoiceActivityDetector *) { fed = popped = ready = 0; }
void SherpaOnnxVoiceActivityDetectorAcceptWaveform(const SherpaOnnxVoiceActivityDetector *, const float *, int32_t n) {
    fed += n;
    // Like the real detector, report a segment shortly after its speech ends.
    while (ready < 2 && fed >= speech[ready].end + 16000) ++ready;
}
int32_t SherpaOnnxVoiceActivityDetectorDetected(const SherpaOnnxVoiceActivityDetector *) { return 0; }
void SherpaOnnxVoiceActivityDetectorFlush(const SherpaOnnxVoiceActivityDetector *) {}
int32_t SherpaOnnxVoiceActivityDetectorEmpty(const SherpaOnnxVoiceActivityDetector *) { return popped >= ready; }
const SherpaOnnxSpeechSegment *SherpaOnnxVoiceActivityDetectorFront(const SherpaOnnxVoiceActivityDetector *) {
    auto *segment = new SherpaOnnxSpeechSegment{};
    segment->start = speech[popped].first;
    segment->n = speech[popped].end - speech[popped].first;
    return segment;
}
void SherpaOnnxVoiceActivityDetectorPop(const SherpaOnnxVoiceActivityDetector *) { ++popped; }
void SherpaOnnxDestroySpeechSegment(const SherpaOnnxSpeechSegment *segment) { delete segment; }
