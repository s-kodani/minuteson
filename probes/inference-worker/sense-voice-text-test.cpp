#include "sense-voice-text.hpp"
#include <cassert>

int main() {
    // Between two Japanese characters (also punctuation) the spaces go.
    assert(clean_sense_voice_text(u8"カルシウム や カリウム な どの 元素") == u8"カルシウムやカリウムなどの元素");
    assert(clean_sense_voice_text(u8"です 様々な。 次") == u8"です様々な。次");
    assert(clean_sense_voice_text(u8"独立闘争の間に\u3000街で") == u8"独立闘争の間に街で");
    // At either end of the text they go too.
    assert(clean_sense_voice_text(u8"  今日は晴れ。 ") == u8"今日は晴れ。");
    // Next to another script, one space stays; other languages keep their words apart.
    assert(clean_sense_voice_text(u8"今日は  Hello   world 。") == u8"今日は Hello world 。");
    assert(clean_sense_voice_text(u8"조 금만 생각") == u8"조 금만 생각");
    assert(clean_sense_voice_text("The boy\tcalled\nfor") == "The boy called for");
    // Nothing but white space is nothing.
    assert(clean_sense_voice_text("").empty());
    assert(clean_sense_voice_text(" \t\n").empty());
    assert(clean_sense_voice_text(u8"\u3000 \u3000").empty());
    // A malformed or truncated sequence passes through byte by byte and does not read past the end.
    assert(clean_sense_voice_text("a \xe3\x81") == "a \xe3\x81");
    assert(clean_sense_voice_text("\xff \xfe") == "\xff \xfe");
}
