#[derive(Clone, Copy)]
struct Body { x: f64, y: f64, z: f64, vx: f64, vy: f64, vz: f64, m: f64 }

fn advance(bs: &mut Vec<Body>, dt: f64) {
    let n = bs.len();
    for i in 0..n {
        for j in i + 1..n {
            let dx = bs[i].x - bs[j].x;
            let dy = bs[i].y - bs[j].y;
            let dz = bs[i].z - bs[j].z;
            let d2 = dx * dx + dy * dy + dz * dz;
            let mag = dt / (d2 * d2.sqrt());
            let mi = bs[i].m * mag;
            let mj = bs[j].m * mag;
            bs[i].vx -= dx * mj;
            bs[i].vy -= dy * mj;
            bs[i].vz -= dz * mj;
            bs[j].vx += dx * mi;
            bs[j].vy += dy * mi;
            bs[j].vz += dz * mi;
        }
    }
    for b in bs {
        b.x += dt * b.vx;
        b.y += dt * b.vy;
        b.z += dt * b.vz;
    }
}

fn energy(bs: &[Body]) -> f64 {
    let mut e = 0.0;
    for i in 0..bs.len() {
        let b = bs[i];
        e += 0.5 * b.m * (b.vx * b.vx + b.vy * b.vy + b.vz * b.vz);
        for c in &bs[i + 1..] {
            let (dx, dy, dz) = (b.x - c.x, b.y - c.y, b.z - c.z);
            e -= b.m * c.m / (dx * dx + dy * dy + dz * dz).sqrt();
        }
    }
    e
}

fn main() {
    let b = |x, y, z, vx, vy, vz, m| Body { x, y, z, vx, vy, vz, m };
    let mut bs = vec![
        b(0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 39.5),
        b(4.8, -1.2, -0.1, 0.6, 2.8, -0.02, 0.037),
        b(8.3, 4.1, -0.4, -1.0, 1.8, 0.008, 0.011),
        b(12.9, -15.1, -0.2, 1.1, 0.9, -0.01, 0.0017),
        b(15.4, -25.9, 0.2, 1.0, 0.6, -0.03, 0.002),
    ];
    let n: usize = std::env::args().nth(1).unwrap().parse().unwrap();
    for _ in 0..n {
        advance(&mut bs, 0.01);
    }
    println!("{:.9}", energy(&bs));
}
