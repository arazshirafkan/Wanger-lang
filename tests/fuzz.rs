//! Randomized tests with fixed seeds, so every run checks the same inputs.
//!
//! * `front_end_never_crashes`: mutated programs must yield diagnostics or IR, never a compiler crash.
//! * `loop_checks_agree`: generated loop programs must behave the same with loop checks decided up
//!   front (src/ranges.rs) as with every check in place, including what they print before panicking.
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;
use wanger::codegen::Options;
use wanger::diag::SourceMap;

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        // splitmix64
        self.0 = self.0.wrapping_add(0x9E3779B97F4A7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58476D1CE4E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D049BB133111EB);
        z ^ (z >> 31)
    }
    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
    fn pick<'a, T>(&mut self, v: &'a [T]) -> &'a T {
        &v[self.below(v.len())]
    }
}

/// Run `f(0..n)` on all cores.
fn parallel(n: usize, f: impl Fn(usize) + Sync) {
    let next = AtomicUsize::new(0);
    std::thread::scope(|s| {
        for _ in 0..std::thread::available_parallelism().map_or(1, |n| n.get()) {
            // The compiler recurses on nested input; the command line tool also runs with a large stack.
            std::thread::Builder::new().stack_size(256 << 20).spawn_scoped(s, || {
                loop {
                    let i = next.fetch_add(1, Ordering::Relaxed);
                    if i >= n {
                        return;
                    }
                    f(i);
                }
            }).unwrap();
        }
    });
}

fn root() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR"))
}

fn sources() -> Vec<String> {
    let mut v = vec![];
    for d in ["tests/run", "tests/fail", "tests/panic", "examples", "std"] {
        for e in std::fs::read_dir(root().join(d)).unwrap() {
            let p = e.unwrap().path();
            if p.extension().is_some_and(|e| e == "wr") {
                v.push((p.clone(), std::fs::read_to_string(p).unwrap()));
            }
        }
    }
    v.sort();
    v.into_iter().map(|x| x.1).collect()
}

fn mutate(r: &mut Rng, all: &[String]) -> String {
    let mut s: Vec<u8> = r.pick(all).clone().into_bytes();
    const BITS: &[&str] = &[
        "(", ")", "[", "]", ":", ",", "\n", "\n    ", "    ", "\"", "f\"{", "}", "mut ", "own ", "match ", "case ", "None", "Some(", "?",
        "..", "-", "9223372036854775807", "0", "def ", "struct ", "enum ", "[T]", "return ", "for x in ", "parallel for i in range(3):\n",
        "\u{e9}", "\0", "\t", "#", "_", "xs", "self", "1e999", " in ", " not ", "List[", "Dict[", "drop", "=", "==", "+=",
    ];
    for _ in 0..1 + r.below(6) {
        let at = r.below(s.len() + 1);
        match r.below(6) {
            0 => {
                // delete a span
                let n = r.below(20).min(s.len() - at);
                s.drain(at..at + n);
            }
            1 | 2 => {
                s.splice(at..at, r.pick(BITS).bytes());
            }
            3 => {
                // swap in a line from another program
                let other = r.pick(all);
                let lines: Vec<&str> = other.lines().collect();
                let l = format!("{}\n", r.pick(&lines));
                let bol = s[..at].iter().rposition(|c| *c == b'\n').map_or(0, |p| p + 1);
                s.splice(bol..bol, l.into_bytes());
            }
            4 => s.truncate(at),
            _ => {
                // duplicate a span
                let n = r.below(40).min(s.len() - at);
                let c = s[at..at + n].to_vec();
                s.splice(at..at, c);
            }
        }
        if s.is_empty() {
            s.push(b'\n');
        }
    }
    String::from_utf8_lossy(&s).into_owned()
}

#[test]
fn front_end_never_crashes() {
    let all = sources();
    let bad = Mutex::new(vec![]);
    let n = std::env::var("WANGER_FUZZ").ok().and_then(|s| s.parse().ok()).unwrap_or(20000);
    parallel(n, |i| {
        let text = mutate(&mut Rng(i as u64), &all);
        let ok = catch_unwind(AssertUnwindSafe(|| {
            let mut sm = SourceMap::default();
            let read = |p: &Path| if p == Path::new("m.wr") { Ok(text.clone()) } else { Err("no such file".to_string()) };
            let opt = Options { loop_opt: true, ..Options::default() };
            let (_, ds) = wanger::compile(Path::new("m.wr"), &read, &opt, &mut sm);
            ds.iter().for_each(|d| {
                d.render(&sm);
            });
        }));
        if ok.is_err() {
            bad.lock().unwrap().push(format!("--- seed {i}\n{text}"));
        }
    });
    let bad = bad.into_inner().unwrap();
    assert!(bad.is_empty(), "{} inputs crash the compiler\n{}", bad.len(), bad[..bad.len().min(3)].join("\n"));
}

/// An integer expression over the loop variable, invariants and whatever else is in scope.
fn index(r: &mut Rng, depth: usize) -> String {
    if depth == 0 || r.below(3) == 0 {
        return match r.below(12) {
            0..=5 => "i".into(),
            6 => "k".into(),
            7 => "n".into(),
            8 => "len(a)".into(),
            9 => "4611686018427387904".into(),
            10 => "moving".into(),
            _ => r.below(4).to_string(),
        };
    }
    let op = *r.pick(&["+", "+", "-", "-", "*", "+%", "*%", "-%"]);
    format!("({} {op} {})", index(r, depth - 1), index(r, depth - 1))
}

fn loop_program(seed: u64) -> String {
    let r = &mut Rng(seed);
    let mut s = String::from("def work(mut a: List[int], b: List[int], mut m: List[List[int]], text: str, k: int, n: int) -> int:\n    acc = 0\n    moving = 0\n");
    let (lo, hi) = (*r.pick(&["0", "1", "k", "-1", "n - 3", "len(a)"]), *r.pick(&["n", "len(a)", "len(b) - 1", "k", "3", "n + 1"]));
    s += &format!("    for i in range({lo}, {hi}):\n");
    for _ in 0..1 + r.below(4) {
        let (x, y) = (index(r, 2), index(r, 2));
        // Every fourth program has no lists, so that only overflow decides.
        let line = match if seed % 4 == 0 { *r.pick(&[10, 11, 13, 13]) } else { r.below(16) } {
            0 | 1 => format!("a[{x}] = acc +% 1"),
            2 | 3 => format!("acc = acc *% 31 +% b[{x}]"),
            4 => format!("acc ^= a[{x}] +% b[{y}]"),
            5 => format!("m[{}][{x}] += 1", r.pick(&["k", "0", "1", "i"])),
            6 => format!("acc = acc +% m[k][{x}]"),
            7 => format!("acc = acc +% int(text[{x}])"),
            8 => "moving += 1".into(),
            9 => format!("if i > {}:\n            {}", r.below(6), r.pick(&["break", "continue", "a.append(i)", "acc = acc +% 7", "return acc"])),
            10 => format!("acc = acc +% ({x})"),
            11 => "eprint(f\"{i} {acc}\")".into(),
            12 => format!("row = m[{}].clone()\n        acc = acc +% row[{x}]", r.pick(&["k", "i", "0"])),
            // Overflows, if at all, only in later iterations, and without touching a list.
            13 | 14 => {
                let big = *r.pick(&["4611686018427387904", "3074457345618258603", "9223372036854775807", "(k *% 4611686018427387904)"]);
                format!("acc = acc +% (i {} {big}{})", r.pick(&["*", "+", "-"]), r.pick(&["", " + k", " - i"]))
            }
            _ => format!("if a[{x}] > 3:\n            a[{y}] += 2"),
        };
        s += &format!("        {line}\n");
    }
    s += "    print(\"end\", moving)\n    return acc\n\ndef main():\n";
    let (k, n, la, lb) = (r.below(4) as i64 - 1, r.below(9), 1 + r.below(9), 1 + r.below(9));
    s += &format!(
        "    a = [i * 3 % 5 for i in range({la})]\n    b = [i * i for i in range({lb})]\n    m = [[i, i + 1, i + 2, i + 3] for i in range(3)]\n    r = work(mut a, b, mut m, \"abcdef\", {k}, {n})\n    print(r, a, m)\n"
    );
    s
}

/// Many generated programs are linked into one process each, so keep the count moderate.
#[test]
fn loop_checks_agree() {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR"));
    let bad = Mutex::new(vec![]);
    let (ends, panics) = (AtomicUsize::new(0), AtomicUsize::new(0));
    let n = std::env::var("WANGER_FUZZ_LOOPS").ok().and_then(|s| s.parse().ok()).unwrap_or(120);
    parallel(n, |i| {
        let src = loop_program(i as u64);
        let file = dir.join(format!("loop{i}.wr"));
        std::fs::write(&file, &src).unwrap();
        let run = |extra: &[&str]| {
            let o = Command::new(env!("CARGO_BIN_EXE_wanger")).arg("run").args(extra).arg(&file).output().unwrap();
            (o.status.code(), String::from_utf8_lossy(&o.stdout).into_owned(), String::from_utf8_lossy(&o.stderr).into_owned())
        };
        let (fast, slow) = (run(&["--release"]), run(&["--release", "--no-loop-opt"]));
        match fast.0 {
            Some(0) => ends.fetch_add(1, Ordering::Relaxed),
            Some(101) => panics.fetch_add(1, Ordering::Relaxed),
            _ => 0,
        };
        if fast != slow || !matches!(fast.0, Some(0 | 101)) {
            bad.lock().unwrap().push(format!("--- seed {i}\n{src}\noptimized: {fast:?}\nchecked:   {slow:?}"));
        }
    });
    let bad = bad.into_inner().unwrap();
    assert!(bad.is_empty(), "{} programs differ\n{}", bad.len(), bad[..bad.len().min(3)].join("\n"));
    // The generator must keep producing both outcomes, or the test proves nothing.
    let (e, p) = (ends.into_inner(), panics.into_inner());
    println!("{e} programs finished, {p} panicked");
    assert!(e >= n / 10 && p >= n / 10, "{e} finished, {p} panicked");
}
