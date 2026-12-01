// Exercise the real log/protocol boundary without loading any model.
#include "worker.hpp"
static int infer(const std::string &, int argc, char **argv) {
    if (argc != 2 || std::filesystem::current_path() != std::filesystem::u8path(argv[1]))
        return 2;
    fprintf(stdout, "test unit completed\n");
    fprintf(stderr, "using device protocol-test\n");
    return 0;
}
int main(int argc, char **argv) { return mon_loop(argc, argv, infer); }
