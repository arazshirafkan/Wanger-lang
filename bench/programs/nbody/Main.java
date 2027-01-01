class Main {
    static final class Body {
        double x, y, z, vx, vy, vz, m;
        Body(double x, double y, double z, double vx, double vy, double vz, double m) {
            this.x = x; this.y = y; this.z = z;
            this.vx = vx; this.vy = vy; this.vz = vz;
            this.m = m;
        }
    }
    static void advance(Body[] bs, double dt) {
        for (int i = 0; i < bs.length; i++) {
            Body a = bs[i];
            for (int j = i + 1; j < bs.length; j++) {
                Body b = bs[j];
                double dx = a.x - b.x, dy = a.y - b.y, dz = a.z - b.z;
                double d2 = dx * dx + dy * dy + dz * dz;
                double mag = dt / (d2 * Math.sqrt(d2));
                double mi = a.m * mag, mj = b.m * mag;
                a.vx -= dx * mj; a.vy -= dy * mj; a.vz -= dz * mj;
                b.vx += dx * mi; b.vy += dy * mi; b.vz += dz * mi;
            }
        }
        for (Body b : bs) { b.x += dt * b.vx; b.y += dt * b.vy; b.z += dt * b.vz; }
    }
    static double energy(Body[] bs) {
        double e = 0;
        for (int i = 0; i < bs.length; i++) {
            Body b = bs[i];
            e += 0.5 * b.m * (b.vx * b.vx + b.vy * b.vy + b.vz * b.vz);
            for (int j = i + 1; j < bs.length; j++) {
                Body c = bs[j];
                double dx = b.x - c.x, dy = b.y - c.y, dz = b.z - c.z;
                e -= b.m * c.m / Math.sqrt(dx * dx + dy * dy + dz * dz);
            }
        }
        return e;
    }
    public static void main(String[] s) {
        Body[] bs = {
            new Body(0, 0, 0, 0, 0, 0, 39.5),
            new Body(4.8, -1.2, -0.1, 0.6, 2.8, -0.02, 0.037),
            new Body(8.3, 4.1, -0.4, -1.0, 1.8, 0.008, 0.011),
            new Body(12.9, -15.1, -0.2, 1.1, 0.9, -0.01, 0.0017),
            new Body(15.4, -25.9, 0.2, 1.0, 0.6, -0.03, 0.002),
        };
        for (int i = 0, n = Integer.parseInt(s[0]); i < n; i++) advance(bs, 0.01);
        System.out.printf("%.9f%n", energy(bs));
    }
}
