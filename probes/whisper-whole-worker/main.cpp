#include "whisper-whole.hpp"
#include <string_view>

int main(int argc, char ** argv) {
    if (argc != 2 || std::string_view(argv[1]) != mon_whisper_whole_flag) return 2;
    return mon_whisper_whole();
}
