#include "byte-pieces.hpp"
#include <cassert>

int main() {
    assert(byte_of_piece("<0xE5>") == 0xe5);
    assert(byte_of_piece("<0x0A>") == 0x0a);
    for (const char *text : {"", "a", "<0xG5>", "<0xE5", "<0xE5>>", "<unk>", " <0xE5>"}) assert(byte_of_piece(text) == -1);

    // One character of three bytes, then two characters in a row, each with its own time.
    auto pieces = join_byte_pieces({{0.0, "a"}, {0.1, "<0xE5>"}, {0.2, "<0x8F>"}, {0.9, "<0xB1>"},
                                    {1.0, "<0xC3>"}, {1.1, "<0xA9>"}, {1.2, "<0x41>"}, {1.3, "b"}});
    assert(pieces.size() == 5);
    assert(pieces[0].text == "a" && pieces[0].time == 0.0);
    assert(pieces[1].text == "\xe5\x8f\xb1" && pieces[1].time == 0.1);
    assert(pieces[2].text == "\xc3\xa9" && pieces[2].time == 1.0);
    assert(pieces[3].text == "A" && pieces[3].time == 1.2);
    assert(pieces[4].text == "b" && pieces[4].time == 1.3);

    // A character that never completes does not take the bytes or the text after it.
    pieces = join_byte_pieces({{0.0, "<0xE5>"}, {0.1, "<0xE5>"}, {0.2, "<0x8F>"}, {0.3, "x"}, {0.4, "<0xB1>"}});
    assert(pieces.size() == 4);
    assert(pieces[0].text == "\xe5" && pieces[1].text == "\xe5\x8f" && pieces[2].text == "x" && pieces[3].text == "\xb1");
    assert(join_byte_pieces({}).empty());
}
