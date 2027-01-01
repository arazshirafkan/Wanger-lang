#include <cstdint>
#include <cstdio>
#include <cstdlib>
static int64_t fib(int64_t n) { return n < 2 ? n : fib(n - 1) + fib(n - 2); }
int main(int, char **v) { std::printf("%lld\n", (long long)fib(std::atoll(v[1]))); }
