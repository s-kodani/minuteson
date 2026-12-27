#pragma once
// Text clean-up of SenseVoice and Haas results. SenseVoice with ITN (inverse text
// normalization) writes punctuation and spaces between words and sentences, also
// inside Japanese, and Haas starts its text with a space; the transcript must not
// have them.
#include <cstdint>
#include <string>

// Decodes one UTF-8 code point at `i`. A malformed byte stands for itself.
inline uint32_t utf8_code_point(const std::string &s, size_t i, size_t &length) {
    const auto byte = [&](size_t k) { return static_cast<unsigned char>(s[k]); };
    const unsigned char lead = byte(i);
    size_t extra = lead >= 0xf0 ? 3 : lead >= 0xe0 ? 2 : lead >= 0xc0 ? 1 : 0;
    if (lead >= 0xf8 || (lead >= 0x80 && lead < 0xc0) || (extra && i + extra >= s.size())) extra = 0;
    uint32_t value = extra == 3 ? lead & 0x07 : extra == 2 ? lead & 0x0f : extra == 1 ? lead & 0x1f : lead;
    for (size_t k = 1; k <= extra; ++k) {
        if ((byte(i + k) & 0xc0) != 0x80) { length = 1; return lead; }
        value = (value << 6) | (byte(i + k) & 0x3f);
    }
    length = extra + 1;
    return value;
}

inline bool is_japanese_character(uint32_t c) {
    return (c >= 0x3000 && c <= 0x30ff)   // CJK symbols, hiragana, katakana
        || (c >= 0x3400 && c <= 0x4dbf)   // CJK extension A
        || (c >= 0x4e00 && c <= 0x9fff)   // CJK unified ideographs
        || (c >= 0xf900 && c <= 0xfaff)   // CJK compatibility ideographs
        || (c >= 0xff00 && c <= 0xffef);  // full-width and half-width forms
}

inline bool is_space(uint32_t c) { return c == ' ' || c == '\t' || c == '\n' || c == '\r' || c == 0xa0 || c == 0x3000; }

// SenseVoice with ITN writes spaces between words and sentences, also inside
// Japanese. Drop a run of white space at either end of the text and between two
// Japanese characters; keep a single space elsewhere (for example between words
// of another language).
inline std::string clean_sense_voice_text(const std::string &text) {
    std::string result;
    uint32_t previous = 0;
    for (size_t i = 0; i < text.size();) {
        size_t length = 0;
        const uint32_t c = utf8_code_point(text, i, length);
        if (!is_space(c)) {
            result.append(text, i, length);
            previous = c;
            i += length;
            continue;
        }
        size_t next = i;
        uint32_t following = 0;
        while (next < text.size()) {
            size_t step = 0;
            const uint32_t d = utf8_code_point(text, next, step);
            if (!is_space(d)) { following = d; break; }
            next += step;
        }
        if (previous != 0 && following != 0 && !(is_japanese_character(previous) && is_japanese_character(following)))
            result.push_back(' ');
        i = next;
    }
    return result;
}
