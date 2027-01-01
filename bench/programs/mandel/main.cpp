#include <atomic>
#include <cstdint>
#include <cstdio>
#include <cstdlib>
#include <thread>
#include <vector>
static int64_t escape(double cr, double ci) {
    double x = 0, y = 0;
    for (int k = 0; k < 200; k++) {
        double xx = x * x, yy = y * y;
        if (xx + yy > 4) return k;
        y = 2 * x * y + ci;
        x = xx - yy + cr;
    }
    return 200;
}
int main(int, char **v) {
    int64_t n = std::atoll(v[1]);
    std::atomic<int64_t> next{0}, total{0};
    auto work = [&] {
        int64_t local = 0;
        for (int64_t row; (row = next.fetch_add(1, std::memory_order_relaxed)) < n;) {
            double ci = 2.0 * double(row) / double(n) - 1.0;
            for (int64_t col = 0; col < n; col++) local += escape(3.0 * double(col) / double(n) - 2.0, ci);
        }
        total += local;
    };
    std::vector<std::thread> ts;
    for (unsigned i = 0; i < std::thread::hardware_concurrency(); i++) ts.emplace_back(work);
    for (auto &t : ts) t.join();
    std::printf("%lld\n", (long long)total.load());
}
