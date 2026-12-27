#pragma once
// Tokens of a model whose tokenizer falls back to bytes. A character outside the
// vocabulary arrives as one piece per UTF-8 byte, written like "<0xE5>".
#include <string>
#include <vector>

struct TimedPiece { double time; std::string text; };

// The byte that a piece stands for, or -1 for ordinary text.
inline int byte_of_piece(const std::string &text) {
    if (text.size() != 6 || text.compare(0, 3, "<0x") != 0 || text[5] != '>') return -1;
    int value = 0;
    for (const char c : {text[3], text[4]}) {
        const int digit = c >= '0' && c <= '9' ? c - '0' : c >= 'A' && c <= 'F' ? c - 'A' + 10 : -1;
        if (digit < 0) return -1;
        value = value * 16 + digit;
    }
    return value;
}

// Puts the bytes of each character into one piece with the time of its first byte.
// Bytes that do not form a character stay as they are; the caller replaces them.
inline std::vector<TimedPiece> join_byte_pieces(const std::vector<TimedPiece> &pieces) {
    std::vector<TimedPiece> result;
    size_t missing = 0;  // continuation bytes that the last piece still needs
    for (const auto &piece : pieces) {
        const int byte = byte_of_piece(piece.text);
        if (byte < 0) {
            missing = 0;
            result.push_back(piece);
        } else if (missing && (byte & 0xc0) == 0x80) {
            --missing;
            result.back().text.push_back(static_cast<char>(byte));
        } else {
            missing = byte >= 0xf0 ? 3 : byte >= 0xe0 ? 2 : byte >= 0xc0 ? 1 : 0;
            result.push_back({piece.time, std::string(1, static_cast<char>(byte))});
        }
    }
    return result;
}
