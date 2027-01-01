#include <cstdint>
#include <cstdio>
#include <cstdlib>
#include <utility>
#include <vector>
static void quicksort(std::vector<int64_t> &xs, int64_t lo, int64_t hi) {
    if (lo >= hi) return;
    int64_t pivot = xs[(lo + hi) / 2], i = lo, j = hi;
    while (i <= j) {
        while (xs[i] < pivot) i++;
        while (xs[j] > pivot) j--;
        if (i <= j) std::swap(xs[i++], xs[j--]);
    }
    quicksort(xs, lo, j);
    quicksort(xs, i, hi);
}
int main(int, char **v) {
    int64_t n = std::atoll(v[1]), x = 42;
    std::vector<int64_t> xs;
    for (int64_t i = 0; i < n; i++) {
        x = (x * 1103515245 + 12345) % 2147483648;
        xs.push_back(x);
    }
    quicksort(xs, 0, n - 1);
    for (int64_t i = 1; i < n; i++)
        if (xs[i - 1] > xs[i]) return 1;
    std::printf("%lld %lld %lld\n", (long long)xs[0], (long long)xs[n / 2], (long long)xs[n - 1]);
}
