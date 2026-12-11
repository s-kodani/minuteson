#include "whisper-whole.hpp"
#include "pcm-input.hpp"
#include "whisper.h"
#include "ggml-backend.h"
#include "json.hpp"
#ifdef MON_WHOLE_DEVICE
#include "whisper-device.hpp"
#endif

#include <atomic>
#include <iostream>
#include <memory>
#include <mutex>
#include <set>
#include <string_view>
#include <sys/stat.h>
#include <thread>

#ifdef _WIN32
#include <fcntl.h>
#include <io.h>
#include <share.h>
#else
#include <fcntl.h>
#include <unistd.h>
#endif

namespace {
using Json = nlohmann::json;
constexpr size_t request_limit = 64 * 1024;
constexpr size_t event_limit = 4 * 1024;
constexpr uint64_t max_frames = 2ULL * 3600 * WHISPER_SAMPLE_RATE;
constexpr uint64_t max_output = 16 * 1024 * 1024;
constexpr size_t max_log = 128 * 1024;

enum class Failure { protocol, input, backend, inference, output };
const char * code(Failure failure) {
    switch (failure) {
    case Failure::protocol: return "invalidProtocol";
    case Failure::input: return "invalidInput";
    case Failure::backend: return "backendUnavailable";
    case Failure::inference: return "inferenceFailed";
    case Failure::output: return "invalidOutput";
    }
    return "inferenceFailed";
}

// NDJSONの途中でEOFになった場合は、正常な制御チャネルの終了と区別する。
bool receive(Json & message) {
    std::string line;
    for (int ch; (ch = std::cin.get()) != EOF;) {
        if (ch == '\n') {
            std::vector<std::set<std::string>> keys;
            message = Json::parse(line, [&](int depth, Json::parse_event_t event, Json & value) {
                if (depth > 4) throw Failure::protocol;
                if (event == Json::parse_event_t::object_start) keys.emplace_back();
                if (event == Json::parse_event_t::object_end) keys.pop_back();
                if (event == Json::parse_event_t::key &&
                    !keys.back().insert(value.get<std::string>()).second) throw Failure::protocol;
                return true;
            });
            return true;
        }
        if (line.size() == request_limit) throw Failure::protocol;
        line += static_cast<char>(ch);
    }
    if (!line.empty() || std::cin.bad()) throw Failure::protocol;
    return false;
}

void shape(const Json & message, std::initializer_list<const char *> fields) {
    if (!message.is_object() || message.size() != fields.size()) throw Failure::protocol;
    for (const auto * name : fields) {
        if (!message.contains(name)) throw Failure::protocol;
    }
}

uint64_t number(const Json & value, uint64_t low, uint64_t high) {
    if (!value.is_number_unsigned()) throw Failure::protocol;
    const auto n = value.get<uint64_t>();
    if (n < low || n > high) throw Failure::protocol;
    return n;
}

bool valid_id(std::string_view id) {
    if (id.size() != 36) return false;
    for (size_t i = 0; i < id.size(); ++i) {
        const auto ch = id[i];
        if (i == 8 || i == 13 || i == 18 || i == 23) {
            if (ch != '-') return false;
        } else if (!((ch >= '0' && ch <= '9') || (ch >= 'a' && ch <= 'f'))) return false;
    }
    return true;
}

bool envelope(const Json & message, const std::string & id, const char * op) {
    return message.at("protocol").is_number_unsigned() && message.at("protocol") == 1
        && message.at("attemptId") == id && message.at("op") == op;
}

std::string absolute_path(const Json & value) {
    const auto path = value.get<std::string>();
    if (path.find('\0') != std::string::npos || !std::filesystem::u8path(path).is_absolute())
        throw Failure::protocol;
    return path;
}

struct Request {
    std::string audio, model, backend, vad_model;
    Json expected_device;
    uint64_t frames, bytes;
    int threads;
    bool probe;
    whisper_vad_params vad = whisper_vad_default_params();
};

Request infer_request(const Json & message, const std::string & id, bool identify) {
    Json fields = message;
    Json expected_device;
    if (identify) {
        expected_device = fields.at("expectedDevice");
        fields.erase("expectedDevice");
        if (!expected_device.is_null() && !expected_device.is_object()) throw Failure::protocol;
    }
    shape(fields, {"protocol", "attemptId", "op", "inputPath", "inputFrames", "modelPath",
                    "expectedBackend", "threads", "vad", "maxOutputBytes"});
    if (!envelope(message, id, "infer")) throw Failure::protocol;
    Request req{};
    req.expected_device = std::move(expected_device);
    req.probe = identify && req.expected_device.is_null();
    req.audio = absolute_path(message.at("inputPath"));
    req.model = absolute_path(message.at("modelPath"));
    req.frames = number(message.at("inputFrames"), 1, max_frames);
    if (req.probe && req.frames > 60 * WHISPER_SAMPLE_RATE) throw Failure::protocol;
    req.bytes = number(message.at("maxOutputBytes"), 1, max_output);
    req.threads = int(number(message.at("threads"), 1, 64));
    req.backend = message.at("expectedBackend").get<std::string>();
    if (req.backend != "cpu" && req.backend != "metal" && req.backend != "vulkan") throw Failure::protocol;
    const auto & vad = message.at("vad");
    if (!vad.is_null()) {
        shape(vad, {"modelPath", "thresholdMilli", "minSpeechDurationMs", "minSilenceDurationMs",
                    "maxSpeechDurationS", "speechPadMs", "samplesOverlapMs"});
        req.vad_model = absolute_path(vad.at("modelPath"));
        const auto threshold = number(vad.at("thresholdMilli"), 10, 990);
        const auto overlap = number(vad.at("samplesOverlapMs"), 0, 1000);
        const auto minimum = number(vad.at("minSpeechDurationMs"), 1, 5000);
        const auto maximum = number(vad.at("maxSpeechDurationS"), 1, 120);
        if (threshold % 10 || overlap % 10 || minimum > maximum * 1000) throw Failure::protocol;
        req.vad.threshold = float(threshold) / 1000;
        req.vad.min_speech_duration_ms = int(minimum);
        req.vad.min_silence_duration_ms = int(number(vad.at("minSilenceDurationMs"), 1, 5000));
        req.vad.max_speech_duration_s = float(maximum);
        req.vad.speech_pad_ms = int(number(vad.at("speechPadMs"), 0, 1000));
        req.vad.samples_overlap = float(overlap) / 1000;
    }
    return req;
}

using File = std::unique_ptr<FILE, decltype(&fclose)>;

FILE * protocol_output() {
    // ライブラリの標準出力と、プロトコル用の複製を分離する。
#ifdef _WIN32
    // 診断ログの書き込みも、改行変換なしで親と同じバイト数を数える。
    if (_setmode(0, _O_BINARY) < 0 || _setmode(1, _O_BINARY) < 0
        || _setmode(2, _O_BINARY) < 0) return nullptr;
    const auto fd = _dup(1);
    if (fd < 0) return nullptr;
    if (_dup2(2, 1) == 0) {
        if (auto * out = _fdopen(fd, "wb")) return out;
    }
    _close(fd);
#else
    const auto fd = fcntl(STDOUT_FILENO, F_DUPFD_CLOEXEC, 3);
    if (fd < 0) return nullptr;
    if (dup2(STDERR_FILENO, STDOUT_FILENO) >= 0) {
        if (auto * out = fdopen(fd, "wb")) return out;
    }
    close(fd);
#endif
    return nullptr;
}

struct Attempt {
    FILE * out;
    std::string id;
    bool identify = false;
    std::atomic<bool> stop{false}, bad_control{false}, terminal{false};
    int last_percent = -1;

    void send(const char * op, Json event = Json::object()) const {
        event["protocol"] = 1;
        event["attemptId"] = id;
        event["op"] = op;
        const auto line = event.dump() + "\n";
        if (line.size() > event_limit || fwrite(line.data(), 1, line.size(), out) != line.size()
            || fflush(out) != 0) std::_Exit(2);
    }

    void progress(const char * phase) const { send("progress", {{"phase", phase}}); }
    void control() {
        bool cancelled = false;
        try {
            for (Json message; receive(message);) {
                shape(message, {"protocol", "attemptId", "op"});
                if (cancelled || !envelope(message, id, "cancel")) throw Failure::protocol;
                cancelled = true;
                stop.store(true);
            }
            if (!terminal.load()) stop.store(true);
        } catch (...) {
            bad_control.store(true);
            stop.store(true);
        }
    }
};

struct BackendLog {
    std::mutex mutex;
    size_t written = 0;
    const char * gpu_seen = nullptr;
    bool gpu_failed = false;
    ~BackendLog() {
        whisper_log_set(nullptr, nullptr);
        ggml_log_set(nullptr, nullptr);
    }
    bool ready(std::string_view backend) {
        const std::lock_guard<std::mutex> lock(mutex);
        return !gpu_failed && (gpu_seen ? backend == gpu_seen : backend == "cpu");
    }
    static void write(ggml_log_level, const char * text, void * data) {
        auto & log = *static_cast<BackendLog *>(data);
        const std::string_view line(text);
        std::lock_guard<std::mutex> lock(log.mutex);
        // この通知は初期化に先行するので、失敗通知と初期化の戻り値も照合する。
        if (line.find("whisper_backend_init_gpu: using MTL0 backend") != line.npos) log.gpu_seen = "metal";
        if (line.find("whisper_backend_init_gpu: using Vulkan0 backend") != line.npos) log.gpu_seen = "vulkan";
        if (line.find("whisper_backend_init_gpu: failed to initialize") != line.npos) log.gpu_failed = true;
        const auto n = std::min(line.size(), max_log - log.written);
        log.written += fwrite(text, 1, n, stderr);
    }
};

std::vector<float> read_audio(const Request & req, const Attempt & attempt) {
    attempt.send("progress", {{"phase", "readingAudio"}, {"readFrames", 0}});
    try {
        MonWave wave(req.audio);
        if (wave.frames < req.frames || (!req.probe && wave.frames != req.frames)) throw Failure::input;
        if (attempt.stop.load()) return {};
        std::vector<float> pcm;
        pcm.reserve(size_t(req.frames));
        constexpr uint64_t block = 32768;
        uint64_t notified = 0;
        for (uint64_t first = 0; first < req.frames && !attempt.stop.load();) {
            const auto end = std::min(first + block, req.frames);
            const auto part = wave.read(first, end);
            pcm.insert(pcm.end(), part.begin(), part.end());
            if (end - notified >= WHISPER_SAMPLE_RATE * 5 || end == req.frames) {
                attempt.send("progress", {{"phase", "readingAudio"}, {"readFrames", end}});
                notified = end;
            }
            first = end;
        }
        return pcm;
    } catch (...) {
        throw Failure::input;
    }
}

FILE * create_result() {
    std::error_code error;
    const auto directory = std::filesystem::current_path(error);
    if (error) return nullptr;
#ifdef _WIN32
    auto path = (directory / L"result.json").native();
    if (path.rfind(L"\\\\?\\", 0) != 0) {
        if (path.rfind(L"\\\\", 0) == 0) path = L"\\\\?\\UNC\\" + path.substr(2);
        else path = L"\\\\?\\" + path;
    }
    int fd = -1;
    if (_wsopen_s(&fd, path.c_str(), _O_CREAT | _O_EXCL | _O_WRONLY | _O_BINARY | _O_NOINHERIT,
                 _SH_DENYWR, _S_IREAD | _S_IWRITE) != 0) return nullptr;
    if (auto * out = _fdopen(fd, "wb")) return out;
    _close(fd);
#else
    const auto fd = open((directory / "result.json").c_str(),
                         O_CREAT | O_EXCL | O_NOFOLLOW | O_CLOEXEC | O_WRONLY, 0600);
    if (fd < 0) return nullptr;
    if (auto * out = fdopen(fd, "wb")) return out;
    close(fd);
#endif
    return nullptr;
}

uint64_t write_result(whisper_context * context, const Request & req, const Attempt & attempt) {
    File file(create_result(), fclose);
    if (!file) throw Failure::output;
    uint64_t written = 0;
    auto append = [&](std::string_view text) {
        if (text.size() > req.bytes - written || fwrite(text.data(), 1, text.size(), file.get()) != text.size())
            throw Failure::output;
        written += text.size();
    };
    auto header = Json{{"schemaVersion", 1}, {"attemptId", attempt.id}, {"inputFrames", req.frames},
                       {"backend", req.backend}}.dump();
    header.pop_back();
    append(header);
    append(",\"segments\":[");
    const auto count = whisper_full_n_segments(context);
    if (count < 0 || count > 100000) throw Failure::output;
    for (int i = 0; i < count; ++i) {
        if (attempt.stop.load()) return 0;
        const std::string_view text = whisper_full_get_segment_text(context, i);
        if (text.size() > 80000) throw Failure::output;
        const auto start = whisper_full_get_segment_t0(context, i);
        const auto end = whisper_full_get_segment_t1(context, i);
        if (start < 0 || end < 0 || start > INT64_MAX / 10000 || end > INT64_MAX / 10000)
            throw Failure::output;
        if (i) append(",");
        append(Json{{"startUs", start * 10000}, {"endUs", end * 10000}, {"text", text}}.dump());
    }
    append("]}");
    if (fclose(file.release()) != 0) throw Failure::output;
    return written;
}

#ifdef MON_WHOLE_DEVICE
template <size_t N> std::string hex(const uint8_t (&bytes)[N]) {
    constexpr char digits[] = "0123456789abcdef";
    std::string result;
    for (const auto byte : bytes) {
        result += digits[byte >> 4];
        result += digits[byte & 15];
    }
    return result;
}

Json device_evidence(whisper_context * context, const Request & req) {
    MonWhisperDevice info;
    if (!mon_whisper_device(context, info)) throw Failure::backend;
    Json identity;
    if (req.backend == "metal" && info.registry != 0) {
        identity = {{"kind", "metal"}, {"registryId", std::to_string(info.registry)},
                    {"osBuild", info.os_build}};
    } else if (req.backend == "vulkan" && info.vendor != 0) {
        identity = {{"kind", "vulkan"}, {"vendorId", info.vendor}, {"deviceId", info.device},
                    {"driverId", info.driver}, {"driverVersion", info.driver_version},
                    {"deviceUuid", hex(info.uuid)}, {"driverUuid", hex(info.driver_uuid)}};
    } else {
        throw Failure::backend;
    }
    if (!req.expected_device.is_null() && req.expected_device != identity) throw Failure::backend;
    return {{"backend", req.backend}, {"device", identity}, {"availableBytes", info.available_bytes}};
}
#endif

uint64_t transcribe(const Request & req, Attempt & attempt) {
    BackendLog log;
    whisper_log_set(BackendLog::write, &log);
    // Backends that are DLLs beside the executable register only when loaded.
    ggml_backend_load_all();
    attempt.progress("loadingModel");
    auto context_params = whisper_context_default_params();
    context_params.use_gpu = req.backend != "cpu";
    context_params.gpu_device = 0;
    std::unique_ptr<whisper_context, decltype(&whisper_free)> context(
        whisper_init_from_file_with_params(req.model.c_str(), context_params), whisper_free);
    if (attempt.stop.load()) return 0;
    if (!context || !log.ready(req.backend)) throw Failure::backend;
    if (!whisper_is_multilingual(context.get())) throw Failure::input;
#ifdef MON_WHOLE_DEVICE
    if (attempt.identify) {
        attempt.send("backendReady", device_evidence(context.get(), req));
    } else
#endif
    {
        attempt.send("backendReady", {{"backend", req.backend}});
    }
    auto pcm = read_audio(req, attempt);
    if (attempt.stop.load()) return 0;

    auto params = whisper_full_default_params(WHISPER_SAMPLING_GREEDY);
    // 既存CLI呼出しと同じ探索を使い、文脈と用語ヒントだけを外す。
    params.strategy = WHISPER_SAMPLING_BEAM_SEARCH;
    params.beam_search.beam_size = 5;
    params.language = "ja";
    params.translate = false;
    params.n_threads = req.threads;
    params.n_max_text_ctx = 0;
    params.initial_prompt = nullptr;
    params.prompt_tokens = nullptr;
    params.prompt_n_tokens = 0;
    params.print_progress = params.print_realtime = params.print_timestamps = params.print_special = false;
    params.vad = !req.vad_model.empty();
    params.vad_model_path = params.vad ? req.vad_model.c_str() : nullptr;
    params.vad_params = req.vad;
    params.abort_callback_user_data = &attempt;
    params.abort_callback = [](void * data) { return static_cast<Attempt *>(data)->stop.load(); };
    params.encoder_begin_callback_user_data = &attempt;
    params.encoder_begin_callback = [](whisper_context *, whisper_state *, void * data) {
        return !static_cast<Attempt *>(data)->stop.load();
    };
    params.progress_callback_user_data = &attempt;
    params.progress_callback = [](whisper_context *, whisper_state *, int percent, void * data) {
        auto & a = *static_cast<Attempt *>(data);
        if (percent >= 0 && percent <= 100 && percent > a.last_percent && !a.stop.load()) {
            a.last_percent = percent;
            a.send("progress", {{"phase", "decoding"}, {"percent", percent}});
        }
    };
    attempt.progress("preprocessing");
    const auto status = whisper_full(context.get(), params, pcm.data(), int(pcm.size()));
    if (attempt.stop.load()) return 0;
    if (status != 0) throw Failure::inference;
    return write_result(context.get(), req, attempt);
}

int run(Attempt & attempt, const Request & req) {
    std::thread control([&] { attempt.control(); });
    uint64_t written = 0;
    const char * error = nullptr;
    try {
        written = transcribe(req, attempt);
    } catch (Failure failure) {
        error = code(failure);
    } catch (...) {
        error = code(Failure::inference);
    }
    attempt.terminal.store(true);
    if (attempt.bad_control.load()) error = code(Failure::protocol);
    int status = 0;
    if (attempt.stop.load() && !attempt.bad_control.load()) {
        attempt.send("cancelled");
    } else if (error) {
        status = 2;
        attempt.send("failed", {{"code", error}});
    } else {
        attempt.send("finished", {{"consumedInputFrames", req.frames}, {"outputBytes", written},
                                  {"backend", req.backend}});
    }
    // 親は終端を受け取るとstdinを閉じ、制御スレッドの読取りが終了する。
    control.join();
    return attempt.bad_control.load() ? 2 : status;
}
} // namespace

int mon_whisper_whole() {
    File out(protocol_output(), fclose);
    if (!out) return 2;
    Attempt attempt{out.get(), {}};
    try {
        Json init;
        if (!receive(init)) return 2;
        const auto id = init.at("attemptId").get<std::string>();
        if (!valid_id(id)) return 2;
        attempt.id = id;
        shape(init, {"protocol", "attemptId", "op", "mode"});
        if (!envelope(init, id, "init")) throw Failure::protocol;
#ifdef MON_WHOLE_DEVICE
        attempt.identify = init.at("mode") == "whisperWholeInputDevice";
#endif
        if (!attempt.identify && init.at("mode") != "whisperWholeInput") throw Failure::protocol;
        attempt.send("ready", {{"capability", attempt.identify ? "whisper_whole_input_device_v1"
                                                              : "whisper_whole_input_v1"},
                               {"resultSchemaVersion", 1}});
        Json infer;
        if (!receive(infer)) return 2;
        // 親はreadyの直後にも取り消せる。
        if (infer.is_object() && infer.size() == 3 && envelope(infer, id, "cancel")) {
            attempt.send("cancelled");
            return 0;
        }
        return run(attempt, infer_request(infer, id, attempt.identify));
    } catch (...) {
        if (!attempt.id.empty()) attempt.send("failed", {{"code", code(Failure::protocol)}});
        return 2;
    }
}
