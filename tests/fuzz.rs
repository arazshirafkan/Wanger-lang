//! Randomized tests with fixed seeds, so every run checks the same inputs.
//!
//! * `front_end_never_crashes`: mutated programs must yield diagnostics or IR, never a compiler crash.
//! * `loop_checks_agree`: generated loop programs must behave the same with loop checks decided up
//!   front (src/ranges.rs) as with every check in place, including what they print before panicking.
//! * `accepted_programs_are_memory_safe`: valid programs are changed in ways that tend to break
//!   ownership (other variables, no `.clone()`, `mut` and `own` added or removed, lines moved). Whatever
//!   the compiler still accepts must run without memory errors or leaks.
//!
//! WANGER_FUZZ, WANGER_FUZZ_LOOPS and WANGER_FUZZ_MEMORY set the number of inputs, and WANGER_FUZZ_SEED
//! the first seed, for longer runs.
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;
use wanger::codegen::Options;
use wanger::diag::SourceMap;

fn setting(name: &str, default: usize) -> usize {
    std::env::var(name).ok().and_then(|s| s.parse().ok()).unwrap_or(default)
}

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
        "..", "-", "9223372036854775807", "0", "def ", "struct ", "enum ", "[T]", "[T: Order]", ": Clone", " + Hash", " where T: ", "interface ", "Self", "return ", "for x in ", "parallel for i in range(3):\n",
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
    let n = setting("WANGER_FUZZ", 20000);
    parallel(n, |i| {
        let text = mutate(&mut Rng((i + setting("WANGER_FUZZ_SEED", 0)) as u64), &all);
        let ok = catch_unwind(AssertUnwindSafe(|| {
            let mut sm = SourceMap::default();
            let read = |p: &Path| if p == Path::new("m.wr") { Ok(text.clone()) } else { Err("no such file".to_string()) };
            let opt = Options { loop_opt: true, ..Options::default() };
            let (_, ds) = wanger::compile(Path::new("m.wr"), &read, &opt, &mut sm);
            ds.iter().for_each(|d| {
                d.render(&sm);
            });
            match wanger::fmt::format(&text) {
                Ok(t) => assert!(wanger::fmt::format(&t).is_ok_and(|u| u == t), "formatting twice differs from once"),
                Err(d) => assert!(!d.msg.contains("would change the program"), "{}", d.msg),
            }
        }));
        if ok.is_err() {
            bad.lock().unwrap().push(format!("--- seed {i}\n{text}"));
        }
    });
    let bad = bad.into_inner().unwrap();
    assert!(bad.is_empty(), "{} inputs crash the compiler\n{}", bad.len(), bad[..bad.len().min(3)].join("\n"));
}

/// Random interfaces and types, with calls for which a small model knows whether the constraints hold.
/// Exactly the calls that violate them must be reported, at the call and nowhere else.
#[test]
fn constraints_agree_with_a_model() {
    let bad = Mutex::new(vec![]);
    parallel(setting("WANGER_FUZZ_CONSTRAINTS", 1500), |i| {
        let r = &mut Rng((i + setting("WANGER_FUZZ_SEED", 0)) as u64 ^ 0x5eed);
        let types = ["int", "str", "float"];
        let value = |t: usize| ["1", "\"a\"", "1.0"][t];
        // Methods `m0..m3`; a set maps each to the index of its result type.
        type Set = [Option<usize>; 4];
        let random = |r: &mut Rng, one_in: usize| -> Set { std::array::from_fn(|k| (r.below(one_in) == 0).then(|| if r.below(8) == 0 { r.below(3) } else { k % 3 })) };
        let (mut src, mut ifaces) = (String::new(), vec![]);
        for k in 0..5 {
            // Inherit first; methods of its own only where that cannot conflict.
            let (mut all, mut parents, mut clash): (Set, Vec<String>, bool) = ([None; 4], vec![], false);
            for p in 0..k {
                let (s, _): &(Set, bool) = &ifaces[p];
                if r.below(3) == 0 {
                    clash |= (0..4).any(|m| all[m].is_some() && s[m].is_some() && all[m] != s[m]);
                    if !clash {
                        (0..4).for_each(|m| all[m] = all[m].or(s[m]));
                        parents.push(format!("I{p}"));
                    }
                    clash = false;
                }
            }
            let order = r.below(4) == 0;
            let order = order || parents.iter().any(|p| ifaces[p[1..].parse::<usize>().unwrap()].1);
            if order {
                parents.push("Order".into());
            }
            let own = random(r, 4);
            src += &format!("interface I{k}{}:\n", if parents.is_empty() { String::new() } else { format!("({})", parents.join(", ")) });
            let mut any = false;
            for m in 0..4 {
                if let (Some(t), None) = (own[m], all[m]) {
                    src += &format!("    def m{m}(self) -> {}\n", types[t]);
                    all[m] = own[m];
                    any = true;
                }
            }
            src += if any { "\n" } else { "    pass\n\n" };
            ifaces.push((all, order));
            // Uses everything the interface promises.
            src += &format!("def f{k}[T: I{k}](x: T) -> int:\n    n = 0\n");
            for m in (0..4).filter(|m| all[*m].is_some()) {
                src += &format!("    print(x.m{m}())\n");
            }
            if order {
                src += "    if x < x:\n        n = 1\n";
            }
            src += &format!("    return n\n\ndef g{k}[U: I{k}](x: U) -> int:\n    return f{k}(x)\n\n");
        }
        let mut structs = vec![];
        for k in 0..4 {
            let (own, less) = (random(r, 1 + k % 2), r.below(2) == 0);
            src += &format!("struct S{k}:\n    v: int\n");
            for m in 0..4 {
                if let Some(t) = own[m] {
                    src += &format!("\n    def m{m}(self) -> {}:\n        return {}\n", types[t], value(t));
                }
            }
            if less {
                src += &format!("\n    def less(self, other: S{k}) -> bool:\n        return self.v < other.v\n");
            }
            src += "\n";
            structs.push((own, less));
        }
        // A wrapper has the methods if its content does.
        src += "struct W[T]:\n    t: T\n";
        for m in 0..4 {
            src += &format!("\n    def m{m}(self) -> {} where T: M{m}:\n        return self.t.m{m}()\n", types[m % 3]);
        }
        src += "\n    def less(self, other: W[T]) -> bool where T: Order:\n        return self.t < other.t\n\n";
        for m in 0..4 {
            src += &format!("interface M{m}:\n    def m{m}(self) -> {}\n\n", types[m % 3]);
        }
        src += "def main():\n";
        let mut want = vec![];
        for _ in 0..8 {
            let (k, s, depth) = (r.below(5), r.below(5), r.below(3));
            let (mut has, mut less) = if s == 4 { ([None; 4], true) } else { structs[s] };
            let mut x = if s == 4 { "3".to_string() } else { format!("S{s}(1)") };
            for _ in 0..depth {
                x = format!("W({x})");
                has = std::array::from_fn(|m| (has[m] == Some(m % 3)).then_some(m % 3));
            }
            less |= s == 4;
            let (need, order) = ifaces[k];
            let ok = (0..4).all(|m| need[m].is_none() || need[m] == has[m]) && (!order || less);
            src += &format!("    print({}{k}({x}))\n", r.pick(&["f", "g"]));
            if !ok {
                want.push(src.lines().count());
            }
        }
        let mut sm = SourceMap::default();
        let (_, ds) = wanger::compile(Path::new("m.wr"), &|_| Ok(src.clone()), &Options::default(), &mut sm);
        let text: String = ds.iter().map(|d| d.render(&sm)).collect();
        let got: Vec<usize> = text.lines().filter_map(|l| l.trim_start().strip_prefix("--> m.wr:")?.split(':').next()?.parse().ok()).filter(|l| src.lines().nth(l - 1).unwrap().starts_with("    print(")
            && *l > src.lines().position(|l| l == "def main():").unwrap()).collect();
        if got != want || ds.len() != want.len() || !ds.iter().all(|d| d.code == Some("E09")) {
            bad.lock().unwrap().push(format!("--- seed {i}: expected errors in lines {want:?}, got {got:?}\n{src}\n{text}"));
        }
    });
    let bad = bad.into_inner().unwrap();
    assert!(bad.is_empty(), "{} programs judged wrongly\n{}", bad.len(), bad[0]);
}

/// A definition that is accepted for an unknown `T` must be accepted for every type that satisfies its
/// constraints. Otherwise errors would appear inside generic code after all.
#[test]
fn definitions_hold_for_all_types() {
    const STATEMENTS: &[&str] = &[
        "n += int(a == b)", "n += int(a < b)", "n += int(xs == ys)", "n += int(a != xs[0])", "print(a, xs)", "s = f\"{a}{b}\"\n    print(s)",
        "ys.append(a.clone())", "ys.append(a)", "ys.append(c)", "ys[0] = xs[0].clone()", "ys[0] = xs[0]", "ys.sort()", "n += hash(a)",
        "d: Dict[T, int] = Dict()\n    d[a.clone()] = 1\n    print(d.get(b), d.keys())", "e: Set[T] = Set()\n    print(e.add(c))",
        "n += int(xs.contains(a))", "print(xs.index(b))", "ys.extend(xs)", "ys.reverse()", "ys.swap(0, 0)", "ys.insert(0, a.clone())",
        "u = a\n    print(u)", "u = [a, a]\n    print(u)", "u = [a] * 2\n    print(u)", "u = xs[0:1]\n    print(u)", "u = xs.clone()\n    print(u)",
        "ys[0] = a + b", "ys[0] = a * 2 - b", "ys[0] = -a", "ys[0] += a", "z: T = 0\n    print(z)", "print(max(a, b), min(a, 1), abs(b), float(a))",
        "t: T = 0\n    parallel for i in range(len(xs)):\n        t += xs[i]\n    print(t)", "parallel for i in range(len(ys)):\n        ys[i] = a.clone()",
        "parallel for i in range(len(ys)):\n        ys[i] = a", "for x in xs:\n        n += int(x == a)", "for mut y in ys:\n        y = a.clone()",
        "o = Some(a)\n    print(o)", "o = Some(c)\n    print(o.unwrap())", "o = Some(a.clone())\n    print(o.is_some(), o.clone())",
        "w = W(c)\n    print(w.v)", "w = W(a.clone())\n    w.v = b.clone()\n    print(w)", "w = W(a)\n    print(w == w)", "w = W([a.clone()])\n    print(w.clone().v)",
        "print([x.clone() for x in xs if x < a])", "print([x for x in xs])", "n += a.size()", "ys[0].grow()", "print(a.make())", "ys.append(a.make())",
        "a = b", "ys = [a.clone()]", "print(len(a))", "print(a[0])", "print(a.v)", "print(a / b)", "print(a // b)", "print(a <= b)", "print(a + 1)",
        "print(W(a.clone()) < W(b.clone()))", "print(ys.pop())", "n += int(a in xs)", "print(a if a == b else b)", "print(a * 9007199254740993)",
        "match xs.index(a):\n        case Some(k):\n            n += k\n        case None:\n            pass", "ys.append(use(c))", "ys.append(same(a))",
    ];
    const LIMITS: &[&str] = &["Equal", "Order", "Hash", "Clone", "Copy", "Number", "Size", "Grow", "Make"];
    // Values of types that satisfy different sets of constraints.
    const VALUES: &[&str] = &["1", "1.5", "\"s\"", "True", "byte(1)", "[1]", "[1.5]", "P(1)", "Q(\"q\")", "R(1)", "K(1)", "E.B(2)", "Some(1)", "W(1)", "W(\"x\")", "W(R(1))", "float4(1.0)", "[float4(1.0)]", "C(1)"];
    const TYPES: &str = "interface Size:\n    def size(self) -> int\n\ninterface Grow:\n    def grow(mut self)\n\ninterface Make:\n    def make(self) -> Self\n\n\
        struct W[T]:\n    v: T\n\n    def less(self, other: W[T]) -> bool where T: Order:\n        return self.v < other.v\n\n\
        struct P:\n    x: int\n\n    def size(self) -> int:\n        return 1\n\n    def grow(mut self):\n        self.x += 1\n\n    def make(self) -> P:\n        return P(1)\n\n\
        struct Q:\n    s: str\n\n    def less(self, other: Q) -> bool:\n        return self.s < other.s\n\n    def make(self) -> Q:\n        return Q(\"m\")\n\n    def size(self) -> int:\n        return 2\n\n\
        struct R:\n    x: int\n\n    def drop(mut self):\n        pass\n\n    def size(self) -> int:\n        return 3\n\n    def grow(mut self):\n        pass\n\n    def make(self) -> R:\n        return R(1)\n\n    def less(self, other: R) -> bool:\n        return False\n\n\
        struct K:\n    x: float\n\n    def less(self, other: K) -> int:\n        return 1\n\n    def grow(self):\n        pass\n\n\
        struct C:\n    x: int\n\n    def clone(self) -> int:\n        return self.x\n\n\
        enum E:\n    A\n    B(x: int)\n\n    def less(self, other: E) -> bool:\n        return False\n\n\
        def use[T](own x: T) -> T:\n    return x\n\ndef same[T: Clone](x: T) -> T:\n    return x.clone()\n\n";
    let (bad, accepted, uses) = (Mutex::new(vec![]), AtomicUsize::new(0), AtomicUsize::new(0));
    parallel(setting("WANGER_FUZZ_DEFINITIONS", 1500), |i| {
        let r = &mut Rng((i + setting("WANGER_FUZZ_SEED", 0)) as u64 ^ 0xdef5);
        let mut limits = vec![];
        (0..1 + r.below(3)).for_each(|_| limits.push(*r.pick(LIMITS)));
        let body: String = (0..1 + r.below(3)).map(|_| format!("    {}\n", r.pick(STATEMENTS))).collect();
        let def = format!("{TYPES}def f[T: {}](a: T, b: T, own c: T, xs: List[T], mut ys: List[T]) -> int:\n    n = 0\n{body}    return n\n\n", limits.join(" + "));
        let compile = |text: String| {
            let mut sm = SourceMap::default();
            let (ir, ds) = wanger::compile(Path::new("m.wr"), &|_| Ok(text.clone()), &Options::default(), &mut sm);
            (ir.is_some(), ds.iter().filter(|d| d.code != Some("E09")).map(|d| d.render(&sm)).collect::<String>(), ds.len())
        };
        if !compile(format!("{def}def main():\n    pass\n")).0 {
            return;
        }
        accepted.fetch_add(1, Ordering::Relaxed);
        for v in VALUES {
            let text = format!("{def}def main():\n    ys = [{v}]\n    print(f({v}, {v}, {v}, [{v}], mut ys))\n");
            let (ok, others, n) = compile(text.clone());
            uses.fetch_add(ok as usize, Ordering::Relaxed);
            // Either it is fine, or the constraint is not met, and nothing else is wrong.
            if !ok && (others.contains("error") || n == 0) {
                bad.lock().unwrap().push(format!("--- seed {i}\n{text}\n{others}").replace(TYPES, ""));
            }
        }
    });
    let bad = bad.into_inner().unwrap();
    assert!(bad.is_empty(), "{} uses of accepted definitions are rejected\n{}", bad.len(), bad[..bad.len().min(6)].join("\n"));
    let (a, u) = (accepted.into_inner(), uses.into_inner());
    assert!(a > 100 && u > 300, "too few accepted: {a} definitions, {u} uses");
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
    let n = setting("WANGER_FUZZ_LOOPS", 120);
    parallel(n, |i| {
        let src = loop_program((i + setting("WANGER_FUZZ_SEED", 0)) as u64);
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

/// Identifier tokens of `s` as (start, end).
fn identifiers(s: &str) -> Vec<(usize, usize)> {
    let toks = wanger::lexer::lex(s, 0, 0, s.len(), false).unwrap_or_default();
    toks.iter().filter(|t| matches!(t.0, wanger::lexer::Tok::Ident(_))).map(|t| (t.1.lo as usize, t.1.hi as usize)).collect()
}

fn disturb_ownership(r: &mut Rng, src: &str) -> String {
    let mut s = src.to_string();
    for _ in 0..1 + r.below(2) {
        let ids = identifiers(&s);
        if ids.is_empty() {
            return s;
        }
        let (lo, hi) = *r.pick(&ids);
        // Variables in scope are usually mentioned nearby.
        let near: Vec<_> = ids.iter().filter(|i| i.0.abs_diff(lo) < 250).collect();
        let (a, b) = **r.pick(&near);
        let other = s[a..b].to_string();
        let hit = |s: &str, what: &str, r: &mut Rng| {
            let at: Vec<usize> = s.match_indices(what).map(|m| m.0).collect();
            if at.is_empty() { None } else { Some(*r.pick(&at)) }
        };
        match r.below(10) {
            0..=2 => s.replace_range(lo..hi, &other),
            3 | 4 => {
                if let Some(at) = hit(&s, ".clone()", r) {
                    s.replace_range(at..at + 8, "");
                }
            }
            5 => {
                let word = *r.pick(&["mut ", "own "]);
                if let Some(at) = hit(&s, word, r) {
                    s.replace_range(at..at + 4, if r.below(2) == 0 { "" } else { *r.pick(&["mut ", "own "]) });
                }
            }
            6 => s.insert_str(lo, *r.pick(&["mut ", "own "])),
            7 => s.insert_str(hi, *r.pick(&["[1:]", "[0]", "[:1]", ".clone()", "?"])),
            _ => {
                // copy or move a line, keeping its indentation
                let mut lines: Vec<&str> = s.lines().collect();
                let from = r.below(lines.len());
                let l = if r.below(2) == 0 { lines[from] } else { lines.remove(from) };
                let near = (from + r.below(9)).saturating_sub(4).min(lines.len());
                lines.insert(near, l);
                s = lines.join("\n") + "\n";
            }
        }
    }
    s
}

#[test]
#[cfg(not(windows))]
fn accepted_programs_are_memory_safe() {
    use std::process::Stdio;
    use std::time::{Duration, Instant};
    // Programs that touch neither files nor the network. Failed assertions would end them early.
    let all: Vec<String> = ["borrows", "borrows", "views", "collections", "enums", "generics", "destructors", "ownership", "strings"]
        .iter()
        .map(|n| std::fs::read_to_string(root().join(format!("tests/run/{n}.wr"))).unwrap())
        .map(|t| {
            let quiet = |l: &str| match l.trim_start().strip_prefix("assert ") {
                Some(e) => format!("{}print({e})\n", &l[..l.len() - l.trim_start().len()]),
                None => format!("{l}\n"),
            };
            t.replace("range(20000)", "range(300)").lines().map(quiet).collect()
        })
        .collect();
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR"));
    let bad = Mutex::new(vec![]);
    let (tried, ran) = (AtomicUsize::new(0), AtomicUsize::new(0));
    let (n, first) = (setting("WANGER_FUZZ_MEMORY", 80), setting("WANGER_FUZZ_SEED", 0));
    parallel(n, |i| {
        // Pile up changes, keeping each one that still compiles.
        let mut r = Rng((first + i) as u64 ^ 0xA11CE);
        let mut text = r.pick(&all).clone();
        let mut kept = 0;
        while kept < 12 {
            tried.fetch_add(1, Ordering::Relaxed);
            let next = disturb_ownership(&mut r, &text);
            let mut sm = SourceMap::default();
            let read = |p: &Path| if p == Path::new("m.wr") { Ok(next.clone()) } else { Err("no such file".to_string()) };
            if next != text && wanger::compile(Path::new("m.wr"), &read, &Options::default(), &mut sm).0.is_some() {
                text = next;
                kept += 1;
            }
        }
        let (file, exe) = (dir.join(format!("memory{i}.wr")), dir.join(format!("memory{i}")));
        std::fs::write(&file, &text).unwrap();
        let b = Command::new(env!("CARGO_BIN_EXE_wanger")).args(["build", "--sanitize", "address", "-o"]).arg(&exe).arg(&file).output().unwrap();
        if !b.status.success() {
            bad.lock().unwrap().push(format!("--- {}: accepted, but does not build\n{}", file.display(), String::from_utf8_lossy(&b.stderr)));
            return;
        }
        // Endless loops and runaway lists are legal; stop them.
        let log = dir.join(format!("memory{i}.log"));
        let mut c = Command::new(&exe)
            .env("ASAN_OPTIONS", "hard_rss_limit_mb=500")
            .stdout(Stdio::null())
            .stderr(std::fs::File::create(&log).unwrap())
            .spawn()
            .unwrap();
        let start = Instant::now();
        while c.try_wait().unwrap().is_none() {
            if start.elapsed() > Duration::from_secs(5) {
                c.kill().unwrap();
                c.wait().unwrap();
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        ran.fetch_add(1, Ordering::Relaxed);
        let err = String::from_utf8_lossy(&std::fs::read(&log).unwrap()).into_owned();
        // Exhausting the stack is not prevented (docs/OWNERSHIP.md).
        let allowed = err.contains("hard rss limit") || err.contains("stack-overflow");
        if err.contains("Sanitizer") && !allowed {
            bad.lock().unwrap().push(format!("--- {}\n{}", file.display(), err.lines().take(25).collect::<Vec<_>>().join("\n")));
        }
        let _ = std::fs::remove_file(&exe);
    });
    let bad = bad.into_inner().unwrap();
    println!("{} changes tried, {} programs with 12 accepted changes each run", tried.into_inner(), ran.into_inner());
    assert!(bad.is_empty(), "{} accepted programs misbehave\n{}", bad.len(), bad[..bad.len().min(4)].join("\n"));
}
