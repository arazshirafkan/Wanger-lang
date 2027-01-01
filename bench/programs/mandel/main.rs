use std::sync::atomic::{AtomicI64, AtomicUsize, Ordering};

fn escape(cr: f64, ci: f64) -> i64 {
    let (mut x, mut y) = (0.0, 0.0);
    for k in 0..200 {
        let (xx, yy) = (x * x, y * y);
        if xx + yy > 4.0 {
            return k;
        }
        y = 2.0 * x * y + ci;
        x = xx - yy + cr;
    }
    200
}

fn main() {
    let n: usize = std::env::args().nth(1).unwrap().parse().unwrap();
    let (next, total) = (AtomicUsize::new(0), AtomicI64::new(0));
    std::thread::scope(|s| {
        for _ in 0..std::thread::available_parallelism().unwrap().get() {
            s.spawn(|| {
                let mut local = 0;
                loop {
                    let row = next.fetch_add(1, Ordering::Relaxed);
                    if row >= n {
                        break;
                    }
                    let ci = 2.0 * row as f64 / n as f64 - 1.0;
                    for col in 0..n {
                        local += escape(3.0 * col as f64 / n as f64 - 2.0, ci);
                    }
                }
                total.fetch_add(local, Ordering::Relaxed);
            });
        }
    });
    println!("{}", total.into_inner());
}
