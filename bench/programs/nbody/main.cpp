#include <cmath>
#include <cstdio>
#include <cstdlib>
#include <vector>
struct Body { double x, y, z, vx, vy, vz, m; };
static void advance(std::vector<Body> &bs, double dt) {
    size_t n = bs.size();
    for (size_t i = 0; i < n; i++)
        for (size_t j = i + 1; j < n; j++) {
            double dx = bs[i].x - bs[j].x, dy = bs[i].y - bs[j].y, dz = bs[i].z - bs[j].z;
            double d2 = dx * dx + dy * dy + dz * dz;
            double mag = dt / (d2 * std::sqrt(d2));
            double mi = bs[i].m * mag, mj = bs[j].m * mag;
            bs[i].vx -= dx * mj; bs[i].vy -= dy * mj; bs[i].vz -= dz * mj;
            bs[j].vx += dx * mi; bs[j].vy += dy * mi; bs[j].vz += dz * mi;
        }
    for (Body &b : bs) { b.x += dt * b.vx; b.y += dt * b.vy; b.z += dt * b.vz; }
}
static double energy(const std::vector<Body> &bs) {
    double e = 0;
    for (size_t i = 0; i < bs.size(); i++) {
        const Body &b = bs[i];
        e += 0.5 * b.m * (b.vx * b.vx + b.vy * b.vy + b.vz * b.vz);
        for (size_t j = i + 1; j < bs.size(); j++) {
            const Body &c = bs[j];
            double dx = b.x - c.x, dy = b.y - c.y, dz = b.z - c.z;
            e -= b.m * c.m / std::sqrt(dx * dx + dy * dy + dz * dz);
        }
    }
    return e;
}
int main(int, char **v) {
    std::vector<Body> bs = {{0, 0, 0, 0, 0, 0, 39.5},
                            {4.8, -1.2, -0.1, 0.6, 2.8, -0.02, 0.037},
                            {8.3, 4.1, -0.4, -1.0, 1.8, 0.008, 0.011},
                            {12.9, -15.1, -0.2, 1.1, 0.9, -0.01, 0.0017},
                            {15.4, -25.9, 0.2, 1.0, 0.6, -0.03, 0.002}};
    for (long i = 0, n = std::atol(v[1]); i < n; i++) advance(bs, 0.01);
    std::printf("%.9f\n", energy(bs));
}
