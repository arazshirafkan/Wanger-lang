//! Conformance suite. Each `.wr` file is a case:
//!   tests/run    must print exactly the matching `.out` file (dev, release, ASan+LSan, TSan)
//!   tests/fail   must be rejected, with every `#! text` line present in the diagnostics
//!   tests/panic  must exit with status 101 and the given messages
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

fn wanger(args: &[&str], file: &Path, threads: &str) -> Output {
    Command::new(env!("CARGO_BIN_EXE_wanger"))
        .args(args)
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
    output_matches(&["run", "--sanitize", "address"], "4");
}
#[test]
fn run_thread_sanitizer() {
    output_matches(&["run", "--sanitize", "thread"], "4");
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
#[test]
fn readme_example_runs() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let (file, readme) = (root.join("examples/particles.wr"), std::fs::read_to_string(root.join("README.md")).unwrap());
    assert!(readme.contains(&std::fs::read_to_string(&file).unwrap()), "README and examples/particles.wr differ");
    let o = wanger(&["run"], &file, "4");
    assert_eq!(String::from_utf8_lossy(&o.stdout), "mean position 501.000\n");
}
