//! Conformance suite. Each `.wr` file is a case:
//!   tests/run    must print exactly the matching `.out` file (dev, release, ASan+LSan, TSan)
//!   tests/fail   must be rejected, with every `#! text` line present in the diagnostics
//!   tests/panic  must exit with status 101 and the given messages
//!
//! WANGER_TEST_TARGET=<triple> runs the cases for another target, started with WANGER_RUNNER.
//! Checks that need to start a program directly, or a sanitizer, are then skipped.
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;

fn cases(dir: &str) -> Vec<PathBuf> {
    let d = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests").join(dir);
    let mut v: Vec<_> = std::fs::read_dir(d).unwrap().map(|e| e.unwrap().path()).filter(|p| p.extension().is_some_and(|e| e == "wr")).collect();
    v.sort();
    assert!(!v.is_empty());
    v
}

fn cross() -> Option<String> {
    std::env::var("WANGER_TEST_TARGET").ok()
}
fn sanitizers() -> bool {
    let yes = cross().is_none() && !cfg!(windows);
    if !yes {
        eprintln!("skipped: no sanitizers for this target");
    }
    yes
}

fn wanger(args: &[&str], file: &Path, threads: &str) -> Output {
    Command::new(env!("CARGO_BIN_EXE_wanger"))
        .args(args)
        .args(cross().iter().flat_map(|t| ["--target", t]))
        // A panic ends the process without freeing anything, by design.
        .env("ASAN_OPTIONS", if file.parent().is_some_and(|d| d.ends_with("panic")) { "detect_leaks=0" } else { "" })
        .arg(file)
        .env("WANGER_THREADS", threads)
        .output()
        .unwrap()
}

/// Run `f` on every case, one worker per core, and report all failures together.
fn each(dir: &str, f: impl Fn(&Path) -> Result<(), String> + Sync) {
    let (cs, next, errs) = (cases(dir), AtomicUsize::new(0), Mutex::new(vec![]));
    let n = std::thread::available_parallelism().map_or(1, |n| n.get());
    std::thread::scope(|s| {
        for _ in 0..n {
            s.spawn(|| {
                while let Some(c) = cs.get(next.fetch_add(1, Ordering::Relaxed)) {
                    if let Err(e) = f(c) {
                        errs.lock().unwrap().push(format!("--- {}\n{e}", c.display()));
                    }
                }
            });
        }
    });
    let errs = errs.into_inner().unwrap();
    assert!(errs.is_empty(), "{} failures\n{}", errs.len(), errs.join("\n"));
}

fn output_matches(args: &[&str], threads: &str) {
    each("run", |c| {
        let o = wanger(args, c, threads);
        let want = std::fs::read_to_string(c.with_extension("out")).unwrap();
        let got = String::from_utf8_lossy(&o.stdout);
        if o.status.success() && got == want {
            return Ok(());
        }
        Err(format!("status {:?}\nexpected:\n{want}\ngot:\n{got}\nstderr:\n{}", o.status.code(), String::from_utf8_lossy(&o.stderr)))
    });
}

fn messages(c: &Path, o: &Output, code: i32) -> Result<(), String> {
    let (src, err) = (std::fs::read_to_string(c).unwrap(), String::from_utf8_lossy(&o.stderr).to_string());
    let want: Vec<_> = src.lines().filter_map(|l| l.strip_prefix("#! ")).collect();
    assert!(!want.is_empty(), "{} has no expectations", c.display());
    let missing: Vec<_> = want.iter().filter(|w| !err.contains(**w)).collect();
    if o.status.code() == Some(code) && missing.is_empty() {
        return Ok(());
    }
    Err(format!("status {:?}, missing {missing:?} in:\n{err}", o.status.code()))
}

#[test]
fn run_dev() {
    output_matches(&["run"], "4");
}
#[test]
fn run_release_single_thread() {
    output_matches(&["run", "--release"], "1");
}
#[test]
fn run_address_sanitizer() {
    if sanitizers() {
        output_matches(&["run", "--sanitize", "address"], "4");
    }
}
#[test]
fn run_thread_sanitizer() {
    if sanitizers() {
        output_matches(&["run", "--sanitize", "thread"], "4");
    }
}
#[test]
fn rejects() {
    each("fail", |c| messages(c, &wanger(&["check"], c, "1"), 1));
}
#[test]
fn panics_dev() {
    each("panic", |c| messages(c, &wanger(&["run"], c, "4"), 101));
}
#[test]
fn panics_release() {
    each("panic", |c| messages(c, &wanger(&["run", "--release"], c, "4"), 101));
}
/// Reporting a panic must itself be free of memory errors and undefined behavior.
#[test]
fn panics_sanitized() {
    if sanitizers() {
        each("panic", |c| messages(c, &wanger(&["run", "--sanitize", "undefined"], c, "4"), 101));
        each("panic", |c| messages(c, &wanger(&["run", "--sanitize", "address"], c, "4"), 101));
    }
}
/// The runtime library is C; its undefined behavior would be ours.
#[test]
fn run_undefined_sanitizer() {
    if sanitizers() {
        output_matches(&["run", "--sanitize", "undefined"], "4");
    }
}
#[test]
fn readme_example_runs() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let (file, readme) = (root.join("examples/particles.wr"), std::fs::read_to_string(root.join("README.md")).unwrap());
    assert!(readme.contains(&std::fs::read_to_string(&file).unwrap()), "README and examples/particles.wr differ");
    let o = wanger(&["run"], &file, "4");
    assert_eq!(String::from_utf8_lossy(&o.stdout), "mean position 501.000\n");
}

fn example(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("examples").join(name)
}

/// Build with AddressSanitizer where possible, so that examples are also checked for leaks.
fn build_example(name: &str) -> PathBuf {
    let flags: &[&str] = if sanitizers() { &["build", "--sanitize", "address"] } else { &["build"] };
    let exe = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name).with_extension(std::env::consts::EXE_EXTENSION);
    let o = Command::new(env!("CARGO_BIN_EXE_wanger")).args(flags).arg("-o").arg(&exe).arg(example(name)).output().unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    exe
}

fn run(exe: &Path, args: &[&str], input: &str) -> (Option<i32>, String, String) {
    use std::io::Write;
    use std::process::Stdio;
    let mut c = Command::new(exe).args(args).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
    c.stdin.take().unwrap().write_all(input.as_bytes()).unwrap();
    let o = c.wait_with_output().unwrap();
    (o.status.code(), String::from_utf8_lossy(&o.stdout).into(), String::from_utf8_lossy(&o.stderr).into())
}

#[test]
fn examples_pass_their_own_tests() {
    for e in ["wordcount.wr", "sales.wr", "json.wr", "primes.wr", "http.wr", "inventory.wr"] {
        let o = wanger(if sanitizers() { &["test", "--sanitize", "address"] } else { &["test"] }, &example(e), "4");
        assert!(o.status.success(), "{e}: {}\n{}{}", o.status, String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
        assert!(String::from_utf8_lossy(&o.stdout).contains("... ok"), "{e} has no tests");
    }
}
#[test]
fn example_inventory() {
    let (code, out, err) = run(&build_example("inventory.wr"), &[], "");
    assert_eq!((code, err.as_str()), (Some(0), ""));
    assert!(out.contains("  total 94.99\n") && out.ends_with("most valuable: Zen\ninitials: 3\n"), "{out}");
}
#[test]
fn example_wordcount() {
    if cross().is_some() {
        return;
    }
    let exe = build_example("wordcount.wr");
    assert_eq!(run(&exe, &["-n", "2"], "a b a\nc B\n"), (Some(0), "2 a\n2 b\n".into(), "".into()));
    let (code, _, err) = run(&exe, &["/no/such/file"], "");
    assert_eq!(code, Some(1));
    assert!(err.starts_with("error: cannot read \"/no/such/file\": "), "{err}");
}
#[test]
fn example_sales() {
    if cross().is_some() {
        return;
    }
    let out = Path::new(env!("CARGO_TARGET_TMPDIR")).join("summary.csv");
    let (code, text, err) = run(&build_example("sales.wr"), &[example("sales.csv").to_str().unwrap(), out.to_str().unwrap()], "");
    assert_eq!((code, text.as_str()), (Some(0), "3 regions, 2 bad lines\n"), "{err}");
    assert!(err.contains("line 4: units: not a valid int: \"five\"") && err.contains("line 7: expected 3 fields, found 1"), "{err}");
    assert_eq!(std::fs::read_to_string(out).unwrap(), "region,units,revenue\nnorth,10,25.00\nsouth,10,97.00\neast,1,99.99\n");
}
#[test]
fn example_json() {
    if cross().is_some() {
        return;
    }
    let (code, text, err) = run(&build_example("json.wr"), &[], "");
    assert_eq!(text, "{\"name\":\"Wanger\",\"tags\":[\"fast\",\"small\"],\"version\":0.2,\"stable\":false}\n2 tags\n", "{err}");
    assert_eq!(code, Some(0), "{err}");
}
#[test]
fn example_primes() {
    if cross().is_some() {
        return;
    }
    let (code, text, err) = run(&build_example("primes.wr"), &["100000"], "");
    assert_eq!((code, text.lines().next()), (Some(0), Some("9592 primes below 100000")), "{err}");
}
#[test]
fn example_http() {
    if cross().is_some() {
        return;
    }
    use std::io::{BufRead, BufReader, Read, Write};
    let exe = build_example("http.wr");
    let mut server = Command::new(&exe).args(["serve", "0", "5"]).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped()).spawn().unwrap();
    let mut line = String::new();
    BufReader::new(server.stdout.take().unwrap()).read_line(&mut line).unwrap();
    let port = line.trim().rsplit(':').next().unwrap().to_string();
    let get = |path: &str| run(&exe, &["get", "127.0.0.1", &port, path], "");
    assert_eq!(get("/hello/Ada"), (Some(0), "200 Hello, Ada!\n".into(), "".into()));
    assert_eq!(get("/missing").1, "404 no such page: /missing\n");
    // Clients that misbehave get an error, and the server carries on.
    drop(std::net::TcpStream::connect(format!("127.0.0.1:{port}")).unwrap());
    let mut raw = std::net::TcpStream::connect(format!("127.0.0.1:{port}")).unwrap();
    raw.write_all(b"garbage\r\n\r\n").unwrap();
    let mut reply = String::new();
    raw.read_to_string(&mut reply).unwrap();
    assert!(reply.starts_with("HTTP/1.1 400 "), "{reply}");
    assert_eq!(get("/").1, "200 Wanger says hi\n");
    let o = server.wait_with_output().unwrap();
    let err = String::from_utf8_lossy(&o.stderr);
    assert!(o.status.success() && err.contains("connection closed before the end of the headers"), "{err}");
    // Nobody is listening any more: an error, not a crash.
    let (code, _, err) = run(&exe, &["get", "127.0.0.1", &port, "/"], "");
    assert_eq!(code, Some(1));
    assert!(err.starts_with("error: request failed: cannot connect to 127.0.0.1"), "{err}");
}

/// The formatter keeps our own sources as they are and repairs disturbed spacing.
#[test]
fn formatter() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut n = 0;
    for d in ["std", "examples", "tests/run", "tests/panic", "bench"] {
        for f in std::fs::read_dir(root.join(d)).unwrap().map(|e| e.unwrap().path()).filter(|p| p.extension().is_some_and(|e| e == "wr")) {
            let text = std::fs::read_to_string(&f).unwrap();
            let once = wanger::fmt::format(&text).unwrap_or_else(|d| panic!("{}: {}", f.display(), d.msg));
            assert!(once == text, "{} is not formatted; run `wanger fmt`", f.display());
            n += 1;
        }
    }
    assert!(n > 10);
    let messy = "def  f( a:int,b :int=-1 )->int :\n\n\n\n  # note\n  return -a*( b-1 )#end\n  # tail\ndef g():\n     xs=[ 1,\n 2 ]\n     h( xs [ 1 : ],k = 2 )\n";
    let neat = "def f(a: int, b: int = -1) -> int:\n\n    # note\n    return -a * (b - 1)  #end\n    # tail\ndef g():\n    xs = [1,\n        2]\n    h(xs[1:], k=2)\n";
    assert_eq!(wanger::fmt::format(messy).ok().unwrap(), neat);
    assert_eq!(wanger::fmt::format(neat).ok().unwrap(), neat);
    // Spaces that keep two tokens apart stay, even where no program could be valid.
    for odd in ["f(x= =1)\n", "f(x= ==1)\n", "x = 0 . 5\n", "x = 0.\t5\n", "x = (- > 1)\n"] {
        assert!(wanger::fmt::format(odd).is_ok(), "{odd}");
    }
}
#[test]
fn every_error_code_is_explained() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut codes = vec![];
    for f in ["borrowck.rs", "parallel.rs", "check/mod.rs", "check/call.rs", "check/decl.rs", "check/constraint.rs"] {
        let text = std::fs::read_to_string(root.join(f)).unwrap();
        codes.extend(text.split(".code(\"").skip(1).map(|s| s[..3].to_string()));
    }
    assert!(codes.len() >= 9, "{codes:?}");
    codes.iter().for_each(|c| assert!(wanger::explain::text(c).is_some(), "{c}"));
}

/// Every complete example in the documentation compiles, runs and is formatted.
#[test]
fn documentation_examples_run() {
    let mut n = 0;
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut docs = vec![root.join("README.md"), root.join("SPECIFICATION.md")];
    docs.extend(std::fs::read_dir(root.join("docs")).unwrap().map(|e| e.unwrap().path()));
    for doc in docs.iter().filter(|d| d.extension().is_some_and(|e| e == "md")) {
        let text = std::fs::read_to_string(doc).unwrap().replace("\r\n", "\n");
        let doc = doc.display();
        // ```python invalid E09: must be rejected with that text in the message.
        for block in text.split("```python invalid ").skip(1).filter_map(|b| b.split("```").next()) {
            n += 1;
            let (want, code) = block.split_once('\n').unwrap();
            let f = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("doc{n}.wr"));
            std::fs::write(&f, code).unwrap();
            let o = wanger(&["check"], &f, "4");
            let err = String::from_utf8_lossy(&o.stderr);
            assert!(o.status.code() == Some(1) && err.contains(want), "{doc}: {block}\n{err}");
            assert_eq!(wanger::fmt::format(code).ok().unwrap(), code);
        }
        for block in text.split("```python\n").skip(1).filter_map(|b| b.split("```").next()).filter(|b| b.contains("def main()")) {
            n += 1;
            let f = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("doc{n}.wr"));
            std::fs::write(&f, block).unwrap();
            let o = wanger(&["run"], &f, "4");
            assert!(o.status.success(), "{doc}: {block}\n{}", String::from_utf8_lossy(&o.stderr));
            assert_eq!(wanger::fmt::format(block).ok().unwrap(), block);
        }
    }
    assert!(n >= 16, "{n}");
}

/// Mistakes on the command line give a message, not a crash.
#[test]
fn unusable_input_is_reported() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"));
    std::fs::write(dir.join("empty.wr"), "").unwrap();
    std::fs::write(dir.join("latin1.wr"), b"def main():\n    print(\"\xe9\")\n").unwrap();
    for (file, msg) in [("missing.wr", "cannot read"), ("empty.wr", "main"), ("latin1.wr", "cannot read"), ("", "cannot read")] {
        let o = Command::new(env!("CARGO_BIN_EXE_wanger")).arg("run").arg(dir.join(file)).output().unwrap();
        let err = String::from_utf8_lossy(&o.stderr);
        assert!(o.status.code() == Some(1) && err.starts_with("error: ") && err.contains(msg), "{file}: {}\n{err}", o.status);
    }
}

/// The constraints stated in the standard library are all its bodies rely on.
#[test]
fn standard_library_definitions() {
    let opt = wanger::codegen::Options { check_std: true, ..Default::default() };
    let mut sm = wanger::diag::SourceMap::default();
    let (ir, ds) = wanger::compile(Path::new("m.wr"), &|_| Ok("def main(): pass\n".into()), &opt, &mut sm);
    assert!(ir.is_some(), "{}", ds.iter().map(|d| d.render(&sm)).collect::<String>());
}

/// Work and output grow with the size of the program, not with the number of paths through its types or
/// interfaces. The old compiler needed 2^22 steps for the first program.
#[test]
fn generic_programs_compile_in_linear_time() {
    let nested = |n: usize| {
        let mut s = "struct Pair[A, B]:\n    a: List[A]\n    b: List[B]\n\n".to_string();
        for i in 0..n {
            s += &format!("def f{i}[T](x: T) -> int:\n    return f{}(Pair([x.clone()], [x.clone()]))\n\n", i + 1);
        }
        s + &format!("def f{n}[T](x: T) -> int:\n    return 1\n\ndef main():\n    print(f0(1))\n")
    };
    let diamonds = |n: usize| {
        let mut s = "interface I0:\n    def go(self) -> int\n\ninterface I1(I0): pass\n\n".to_string();
        for i in 2..n {
            s += &format!("interface I{i}(I{}, I{}): pass\n\n", i - 1, i - 2);
        }
        s + &format!("struct W[T]:\n    a: List[T]\n\n    def go(self) -> int where T: I{0}:\n        return self.a[0].go()\n\n\
            struct L:\n    v: int\n\n    def go(self) -> int:\n        return 1\n\n\
            def f[T: I{0}](x: T) -> int:\n    return x.go()\n\ndef main():\n    print(f(W([W([W([L(1)])])])))\n", n - 1)
    };
    let size = |text: String| {
        let mut sm = wanger::diag::SourceMap::default();
        let (ir, ds) = wanger::compile(Path::new("m.wr"), &|_| Ok(text.clone()), &Default::default(), &mut sm);
        ir.unwrap_or_else(|| panic!("{}", ds[0].render(&sm))).len()
    };
    let start = std::time::Instant::now();
    let (small, large) = (size(nested(11)), size(nested(22)));
    assert!(large < 3 * small, "{small} {large}");
    size(diamonds(60));
    assert!(start.elapsed().as_secs() < 10, "{:?}", start.elapsed());
}
