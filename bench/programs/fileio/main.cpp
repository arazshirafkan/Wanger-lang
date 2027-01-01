#include <cstdint>
#include <cstdio>
#include <cstdlib>
#include <string>
int main(int, char **v) {
    int64_t n = std::atoll(v[1]), total = 0, cur = 0;
    std::string out;
    for (int64_t i = 0; i < n; i++) {
        out += std::to_string(i * 7);
        out += '\n';
    }
    FILE *f = std::fopen(v[2], "wb");
    if (!f || std::fwrite(out.data(), 1, out.size(), f) != out.size() || std::fclose(f)) return 1;
    f = std::fopen(v[2], "rb");
    std::fseek(f, 0, SEEK_END);
    std::string data(size_t(std::ftell(f)), 0);
    std::rewind(f);
    if (std::fread(&data[0], 1, data.size(), f) != data.size()) return 1;
    std::fclose(f);
    for (unsigned char c : data) {
        if (c == 10) total += cur, cur = 0;
        else cur = cur * 10 + c - 48;
    }
    std::printf("%zu %lld\n", data.size(), (long long)total);
}
