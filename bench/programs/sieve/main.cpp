#include <cstdint>
#include <cstdio>
#include <cstdlib>
#include <vector>
int main(int, char **v) {
    int64_t n = std::atoll(v[1]), count = 0;
    std::vector<uint8_t> composite(n + 1);
    for (int64_t i = 2; i <= n; i++)
        if (!composite[i]) {
            count++;
            for (int64_t j = i * i; j <= n; j += i) composite[j] = 1;
        }
    std::printf("%lld\n", (long long)count);
}
