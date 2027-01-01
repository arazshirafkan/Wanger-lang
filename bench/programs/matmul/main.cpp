#include <cstdint>
#include <cstdio>
#include <cstdlib>
#include <vector>
int main(int, char **v) {
    int64_t n = std::atoll(v[1]);
    std::vector<double> a(n * n), b(n * n), c(n * n);
    for (int64_t i = 0; i < n * n; i++) a[i] = double(i % 7), b[i] = double(i % 5);
    for (int64_t i = 0; i < n; i++)
        for (int64_t k = 0; k < n; k++) {
            double x = a[i * n + k];
            for (int64_t j = 0; j < n; j++) c[i * n + j] += x * b[k * n + j];
        }
    double t = 0;
    for (double x : c) t += x;
    std::printf("%.1f\n", t);
}
