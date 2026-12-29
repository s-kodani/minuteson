#pragma once

#include <array>

namespace mon_continuous {
constexpr char capability[] = "continuous_vad_v1";
constexpr uint64_t rate = 16000;
constexpr uint64_t hop = 512;
constexpr uint64_t max_input = ((INT32_MAX - rate) / hop) * hop;
constexpr uint64_t max_output = 64 * 1024 * 1024;
constexpr uint64_t max_record = 1024 * 1024;
// The longest input that the models are made for, with the silence that the worker adds.
// The app asks for less where a model leaves out text of long speech.
constexpr uint64_t model_seconds = 30;
// Sound between two utterances that is no longer than this goes to the later one. The VAD
// can take quiet speech for a pause, and what lies between its segments is not recognized.
constexpr uint64_t max_join = rate / 2;

struct Run { uint64_t first, end; };

class Stage {
    std::ofstream out;
    uint64_t written = 0;
    const std::filesystem::path cancel_path;

public:
    explicit Stage(const std::map<std::string,std::string> &options)
        : out(std::filesystem::u8path(options.at("--output")), std::ios::binary),
          cancel_path(std::filesystem::u8path(options.at("--cancel"))) {
        if (!out) throw std::runtime_error("cannot open staged ASR output");
    }

    bool cancelled() const { return std::filesystem::exists(cancel_path); }

    void append(const mon_json &value) {
        const std::string line = value.dump();
        const uint64_t size = line.size() + 1;
        if (size > max_record || size > max_output - written)
            throw std::runtime_error("continuous ASR output exceeded its limit");
        out << line << '\n' << std::flush;
        if (!out) throw std::runtime_error("cannot write staged ASR output");
        written += size;
    }

    void finish() {
        out.close();
        if (!out) throw std::runtime_error("cannot close staged ASR output");
    }
};

static std::vector<Run> read_runs(const std::string &path, uint64_t frames) {
    std::ifstream file(std::filesystem::u8path(path), std::ios::binary | std::ios::ate);
    const auto size = file.tellg();
    if (size <= 0 || size > 1024 * 1024) throw std::runtime_error("invalid ASR run plan size");
    file.seekg(0);
    const auto plan = mon_json::parse(file);
    if (!plan.is_array() || plan.empty()) throw std::runtime_error("no audio to recognize");
    std::vector<Run> runs;
    uint64_t previous_end = 0;
    for (const auto &entry : plan) {
        if (!entry.is_array() || entry.size() != 2 ||
            !entry[0].is_number_unsigned() || !entry[1].is_number_unsigned())
            throw std::runtime_error("invalid ASR run plan");
        const Run run{entry[0].get<uint64_t>(), entry[1].get<uint64_t>()};
        if (run.first < previous_end || run.first >= run.end || run.end > frames)
            throw std::runtime_error("invalid ASR run range");
        runs.push_back(run);
        previous_end = run.end;
    }
    return runs;
}

class Scan {
    Stage &stage;
    const uint64_t limit, pad, lookahead, preroll;
    std::vector<float> history, pcm;
    uint64_t accepted = 0, finalized = 0, empty_after_cut = 0;
    uint64_t reported = 0;

    void progress() {
        stage.append({{"type","progress"},{"frames",accepted},{"utterances",finalized}});
        reported = accepted;
    }

public:
    Scan(Stage &stage, uint64_t limit, uint64_t pad,
         uint64_t lookahead, uint64_t minimum_speech)
        : stage(stage), limit(limit), pad(pad), lookahead(lookahead),
          preroll(2*(hop+lookahead)+minimum_speech), history(limit+preroll+2*pad+max_join+2*hop) {
        if (limit <= preroll+2*pad+max_join+hop) throw std::runtime_error("invalid ASR decoder limit");
        pcm.reserve(limit);
    }

    bool run(MonWave &wave, Run run) {
        API(SherpaOnnxVoiceActivityDetectorReset)(vad);
        wave.seek(run.first);
        const uint64_t length = run.end - run.first;
        uint64_t fed = 0, tail = 0, owned_end = 0, core_end = 0;
        uint64_t detected_at = 0, forced_end = 0;
        unsigned quiet = 0;
        double loudness = 0;  // energy of the utterance so far, over `heard` hops
        uint64_t heard = 0;
        bool active = false;
        const auto drain = [&](bool flush, bool eof) {
            while (!API(SherpaOnnxVoiceActivityDetectorEmpty)(vad)) {
                if (stage.cancelled()) return false;
                const auto destroy = [](const SherpaOnnxSpeechSegment *s) { API(SherpaOnnxDestroySpeechSegment)(s); };
                std::unique_ptr<const SherpaOnnxSpeechSegment,decltype(destroy)> segment(
                    API(SherpaOnnxVoiceActivityDetectorFront)(vad), destroy);
                API(SherpaOnnxVoiceActivityDetectorPop)(vad);
                if (!segment || segment->start < 0 || segment->n < 0)
                    throw std::runtime_error("invalid continuous VAD segment");
                const auto start = uint64_t(segment->start);
                const auto end = start + uint64_t(segment->n);
                // sherpa-onnx 11afbd00 では自然終了が直前の強制確定端より前になると、
                // 強制確定端を先頭とする空区間が返る。更新時に例外と警告を再検証する。
                if (!segment->n && forced_end && start == forced_end && !flush) {
                    ++empty_after_cut;
                    forced_end = 0;
                    continue;
                }
                if (!segment->n || start < core_end || owned_end > start || end > tail ||
                    (flush && !eof && end != tail))
                    throw std::runtime_error("invalid continuous VAD frame range");
                core_end = end;
                forced_end = flush && !eof ? end : 0;
                if (start >= length) continue; // 末尾で VAD だけに渡したゼロ補完
                auto first = std::max(owned_end,start > pad ? start-pad : 0);
                if (owned_end && first-owned_end <= max_join) first = owned_end;
                // 次の区間が開始位置を早戻しできる範囲を避けて後パッドを取る。
                // 強制端には後パッドを付けない。
                const auto safe_end = eof ? length : std::max(end, tail > preroll ? tail-preroll : 0);
                const auto last = std::min({length, flush && !eof ? end : end+pad, safe_end});
                if (last <= first || last-first > limit || fed-first > history.size())
                    throw std::runtime_error("continuous ASR PCM span exceeded its limit");
                pcm.clear();
                for (auto i = first; i < last; ++i) pcm.push_back(history[i % history.size()]);
                auto segments = mon_json::array(), tokens = mon_json::array();
                // One utterance per VAD segment: it ends at a silence or at the decoder limit.
                decode(pcm.data(),0,static_cast<int>(pcm.size()),segments,&tokens,false);
                if (stage.cancelled()) return false;
                stage.append({{"type","utterance"},{"index",finalized},{"first",run.first+first},
                              {"end",run.first+last},{"segments",std::move(segments)},
                              {"tokens",std::move(tokens)}});
                owned_end = last;
                ++finalized;
            }
            return true;
        };
        const auto padded = ((length+hop-1)/hop)*hop + lookahead;
        while (fed < padded) {
            if (stage.cancelled()) return false;
            std::array<float,hop> samples{};
            const auto count = std::min(hop,padded-fed);
            const auto real = std::min(count,length-std::min(fed,length));
            if (real) wave.read_next(samples.data(),real);
            for (uint64_t i = 0; i < real; ++i) history[(fed+i) % history.size()] = samples[i];
            const auto previous_tail = tail;
            fed += count;
            tail = fed >= lookahead ? ((fed-lookahead)/hop)*hop : 0;
            accepted += std::min(tail,length)-std::min(previous_tail,length);
            API(SherpaOnnxVoiceActivityDetectorAcceptWaveform)(vad,samples.data(),static_cast<int>(count));
            const auto previous_finalized = finalized;
            if (!drain(false,false)) return false;
            const bool detected = API(SherpaOnnxVoiceActivityDetectorDetected)(vad);
            if (tail != previous_tail && detected) {
                if (!active) {
                    const auto earliest = tail > preroll ? tail-preroll : 0;
                    detected_at = std::max(core_end,earliest);
                    loudness = 0;
                    heard = 0;
                }
                // v5 の先読み分を除き、VAD が判定した hop の音量を使う。
                float energy = 0;
                for (auto i = tail-hop; i < std::min(tail,length); ++i) {
                    const auto sample = history[i % history.size()];
                    energy += sample*sample;
                }
                loudness += energy;
                ++heard;
                // A pause is 13 dB below the utterance, so it is found in quiet recordings too.
                quiet = energy*20 <= loudness/heard ? quiet+1 : 0;
                const auto budget = limit-2*pad-max_join;
                const auto age = tail-detected_at;
                const bool at_limit = age+hop > budget;
                // Near the limit, end the utterance at a pause for breath (0.25 s). A stop
                // consonant is as quiet for 0.1 s, and a cut there splits a word: the model
                // then completes it on both sides. That is only for the last 2 s.
                const bool breath = age+budget/3 >= budget && quiet >= 8;
                const bool last_chance = age+2*rate >= budget && quiet >= 3;
                if (at_limit || breath || last_chance) {
                    API(SherpaOnnxVoiceActivityDetectorFlush)(vad);
                    if (!drain(true,false)) return false;
                    detected_at = tail;
                    quiet = 0;
                    loudness = 0;
                    heard = 0;
                }
                active = true;
            } else if (!detected) {
                active = false;
                quiet = 0;
            }
            if (finalized != previous_finalized || accepted-reported >= rate) progress();
        }
        if (stage.cancelled()) return false;
        API(SherpaOnnxVoiceActivityDetectorFlush)(vad);
        if (!drain(true,true)) return false;
        progress();
        return true;
    }

    void finish() {
        stage.append({{"type","finished"},{"frames",accepted},{"utterances",finalized},
                      {"emptyAfterCut",empty_after_cut}});
        stage.finish();
    }
};
}

static int transcribe_continuous(const std::map<std::string,std::string> &options) {
    using namespace mon_continuous;
    if (options.at("--mon-continuous-vad-v1") != "1" || options.at("--vad-enabled") != "1")
        throw std::runtime_error("continuous ASR requires a Silero VAD model");
    const auto seconds = std::stoull(options.at("--decode-seconds"));
    const auto lookahead = std::stoull(options.at("--vad-lookahead"));
    const double padding = std::stod(options.at("--vad-pad"));
    const double minimum = std::stod(options.at("--vad-min-speech"));
    if (seconds < 10 || seconds > model_seconds ||
        (lookahead != 0 && lookahead != 64) ||
        !(padding >= 0 && padding <= 5) || !(minimum >= 0 && minimum <= 5))
        throw std::runtime_error("invalid continuous ASR options");
    MonWave wave(options.at("--file"));
    if (!wave.frames || wave.frames > max_input) throw std::runtime_error("continuous ASR input too long");
    const auto runs = read_runs(options.at("--runs"),wave.frames);
    Stage stage(options);
    if (stage.cancelled()) return 4;
    // sherpa-onnx takes 0.1 s of quiet for the end of an utterance that is longer than its
    // own maximum. The limit here replaces it, so keep that maximum out of reach.
    auto detector = options;
    detector["--vad-max-speech"] = std::to_string(2*model_seconds);
    prepare(detector,static_cast<float>(seconds+4));
    if (std::string(API(SherpaOnnxGetGitSha1)()) != "11afbd00")
        throw std::runtime_error("unsupported continuous VAD runtime");
    stage.append({{"type","started"},{"capability",capability},
                  {"attemptId",options.at("--attempt-id")}});
    const auto added = uint64_t(input_padding.lead+input_padding.tail);
    Scan scan(stage,std::min(seconds*rate,model_seconds*rate-added),uint64_t(padding*rate),lookahead,uint64_t(minimum*rate));
    for (const auto &run : runs) {
        if (!scan.run(wave,run)) return 4;
    }
    if (stage.cancelled()) return 4;
    scan.finish();
    return 0;
}
