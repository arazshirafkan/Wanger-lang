use std::fmt::Write;

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let n: i64 = a[1].parse().unwrap();
    let mut out = String::new();
    for i in 0..n {
        writeln!(out, "{}", i * 7).unwrap();
    }
    std::fs::write(&a[2], out).unwrap();
    let data = std::fs::read(&a[2]).unwrap();
    let (mut total, mut cur) = (0i64, 0i64);
    for &c in &data {
        if c == 10 {
            total += cur;
            cur = 0;
        } else {
            cur = cur * 10 + c as i64 - 48;
        }
    }
    println!("{} {}", data.len(), total);
}
