//! `wanger`: command-line driver.
use wanger::codegen::Options;
use wanger::diag::{Level, SourceMap};
use wanger::target::Target;
use std::path::{Path, PathBuf};
use std::process::{exit, Command};

const RUNTIME: &str = include_str!("../runtime/runtime.c");

const USAGE: &str = "\
Wanger compiler

usage: wanger <command> [options] [file.wr] [-- program args]

commands:
  new NAME     create a project
  run          build and run
  build        build an executable
  check        report errors without generating code
  test         run every `def test_*():` in the file
  emit-ir      print LLVM IR
  fmt          format files in place; with --check, only report the ones that would change
  explain CODE describe an error such as E05

Without a file, commands use src/main.wr in the current directory.

options:
  --release          optimize (-O3, link-time optimization); all safety checks stay on
  --native           use all instructions of this CPU (binary may not run elsewhere)
  -o PATH            output path
  --link LIB         link a C library (for `unsafe extern def`); repeatable
  --pgo-gen DIR      instrument; running the program writes profiles to DIR
  --pgo-use FILE     optimize with a profile merged by llvm-profdata
  --target TRIPLE    compile for another platform (needs its C library and headers)
  --no-loop-opt      keep every safety check inside loops, even if proven redundant
  --sanitize KIND    `address`, `thread` or `undefined` (runtime library only), for testing the compiler
";

#[derive(Default)]
struct Opts {
    file: Option<String>,
    release: bool,
    native: bool,
    out: Option<String>,
    links: Vec<String>,
    pgo_gen: Option<String>,
    pgo_use: Option<String>,
    sanitize: Option<String>,
    target: Option<String>,
    no_loop_opt: bool,
    args: Vec<String>,
}

fn fail(msg: impl AsRef<str>) -> ! {
    eprintln!("error: {}", msg.as_ref());
    exit(2)
}

fn main() {
    // Deeply nested sources recurse; give the compiler a generous stack.
    let t = std::thread::Builder::new().stack_size(512 << 20).spawn(real_main).unwrap();
    exit(t.join().unwrap_or(70));
}

fn parse_opts(mut it: impl Iterator<Item = String>) -> Opts {
    let mut o = Opts::default();
    while let Some(a) = it.next() {
        let mut val = || it.next().unwrap_or_else(|| fail(format!("`{a}` needs a value")));
        match a.as_str() {
            "--release" => o.release = true,
            "--native" => o.native = true,
            "--no-loop-opt" => o.no_loop_opt = true,
            "--target" => o.target = Some(val()),
            "-o" => o.out = Some(val()),
            "--link" => o.links.push(val()),
            "--pgo-gen" => o.pgo_gen = Some(val()),
            "--pgo-use" => o.pgo_use = Some(val()),
            "--sanitize" => {
                let k = val();
                if !["address", "thread", "undefined"].contains(&k.as_str()) {
                    fail("--sanitize takes `address`, `thread` or `undefined`");
                }
                o.sanitize = Some(k);
            }
            "--" => {
                o.args = it.collect();
                break;
            }
            _ if a.starts_with('-') => fail(format!("unknown option `{a}`")),
            _ if o.file.is_some() => fail(format!("unexpected argument `{a}` (program arguments go after `--`)")),
            _ => o.file = Some(a),
        }
    }
    o
}

fn real_main() -> i32 {
    let mut args = std::env::args().skip(1);
    let cmd = args.next().unwrap_or_default();
    match cmd.as_str() {
        "new" => return new_project(&args.next().unwrap_or_else(|| fail("usage: wanger new NAME"))),
        "fmt" => return format_files(args.collect()),
        "explain" => {
            let code = args.next().unwrap_or_default();
            let Some(text) = wanger::explain::text(&code) else {
                fail(format!("no explanation for `{code}`; codes look like E05"));
            };
            println!("{text}");
            return 0;
        }
        "run" | "build" | "check" | "test" | "emit-ir" => {}
        "--version" => {
            println!("wanger {}", env!("CARGO_PKG_VERSION"));
            return 0;
        }
        "" | "help" | "-h" | "--help" => {
            print!("{USAGE}");
            return 0;
        }
        _ => {
            eprint!("unknown command `{cmd}`\n\n{USAGE}");
            return 2;
        }
    }
    let o = parse_opts(args);
    let file = PathBuf::from(o.file.clone().unwrap_or_else(|| {
        if !Path::new("src/main.wr").exists() {
            fail("no file given and no src/main.wr here; create a project with `wanger new NAME`");
        }
        "src/main.wr".into()
    }));
    let target = o.target.as_ref().map_or_else(Target::host, |t| Target::parse(t).unwrap_or_else(|e| fail(e)));
    let opt = Options {
        check_std: false,
        sanitize: o.sanitize.clone(),
        tests: cmd == "test",
        loop_opt: o.release && !o.no_loop_opt,
        stack_probes: target.stack_probes(),
    };
    let mut sm = SourceMap::default();
    let (ir, diags) = wanger::compile(&file, &|p| std::fs::read_to_string(p).map_err(|e| e.to_string()), &opt, &mut sm);
    for d in &diags {
        eprintln!("{}", d.render(&sm));
    }
    let n = diags.iter().filter(|d| d.level == Level::Error).count();
    if n > 0 {
        eprintln!("{n} error{} found", if n == 1 { "" } else { "s" });
    }
    let Some(ir) = ir else { return 1 };
    match cmd.as_str() {
        "check" => return 0,
        "emit-ir" => {
            print!("{ir}");
            return 0;
        }
        _ => {}
    }
    let tmp = std::env::temp_dir().join(format!("wanger-{}", std::process::id()));
    std::fs::create_dir_all(&tmp).unwrap_or_else(|e| fail(format!("cannot create {}: {e}", tmp.display())));
    let out = match (&o.out, cmd.as_str()) {
        (Some(p), _) => PathBuf::from(p),
        (None, "build") => default_output(&file, target.exe_suffix()),
        _ => tmp.join(format!("program{}", target.exe_suffix())),
    };
    let built = link(&ir, &tmp, &out, &o, &target);
    let code = match built {
        Err(e) => {
            eprintln!("error: {e}");
            1
        }
        Ok(()) if cmd == "build" => 0,
        Ok(()) => {
            let exe = std::fs::canonicalize(&out).unwrap_or(out);
            // For programs this machine cannot run directly, e.g. WANGER_RUNNER="qemu-aarch64 -L /sysroot".
            let runner = std::env::var("WANGER_RUNNER").ok().filter(|_| target.triple.is_some()).unwrap_or_default();
            let mut words = runner.split_whitespace();
            let mut c = match words.next() {
                Some(r) => {
                    let mut c = Command::new(r);
                    c.args(words).arg(&exe);
                    c
                }
                None => Command::new(&exe),
            };
            match c.args(&o.args).status() {
                Ok(s) => s.code().unwrap_or_else(|| {
                    eprintln!("error: program terminated by a signal ({s})");
                    101
                }),
                Err(e) => {
                    eprintln!("error: cannot run {}: {e}", exe.display());
                    1
                }
            }
        }
    };
    let _ = std::fs::remove_dir_all(&tmp);
    code
}

fn format_files(args: Vec<String>) -> i32 {
    let check = args.iter().any(|a| a == "--check");
    let mut files: Vec<PathBuf> = args.iter().filter(|a| *a != "--check").map(PathBuf::from).collect();
    if files.is_empty() {
        let dir = std::fs::read_dir("src").unwrap_or_else(|_| fail("no files given and no src directory here"));
        files = dir.flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|e| e == "wr")).collect();
        files.sort();
    }
    let mut code = 0;
    for f in files {
        let text = std::fs::read_to_string(&f).unwrap_or_else(|e| fail(format!("cannot read {}: {e}", f.display())));
        let mut sm = SourceMap::default();
        sm.add(f.display().to_string(), text.clone());
        match wanger::fmt::format(&text) {
            Err(d) => {
                eprintln!("{}", d.render(&sm));
                code = 1;
            }
            Ok(t) if t == text => {}
            Ok(_) if check => {
                println!("{} is not formatted", f.display());
                code = 1;
            }
            Ok(t) => std::fs::write(&f, t).unwrap_or_else(|e| fail(format!("cannot write {}: {e}", f.display()))),
        }
    }
    code
}

fn default_output(file: &Path, suffix: &str) -> PathBuf {
    if file == Path::new("src/main.wr") {
        // Project build: build/<directory name>
        let name = std::env::current_dir().ok().and_then(|d| d.file_name().map(|n| n.to_owned())).unwrap_or("program".into());
        let name = format!("{}{suffix}", name.to_string_lossy());
        let _ = std::fs::create_dir_all("build");
        return Path::new("build").join(name);
    }
    let mut f = file.with_extension("").into_os_string();
    f.push(suffix);
    f.into()
}

fn link(ir: &str, tmp: &Path, out: &Path, o: &Opts, target: &Target) -> Result<(), String> {
    let cc = std::env::var("WANGER_CLANG").unwrap_or_else(|_| "clang".into());
    let (ll, rt) = (tmp.join("program.ll"), tmp.join("runtime.c"));
    let w = |p: &Path, s: &str| std::fs::write(p, s).map_err(|e| format!("cannot write {}: {e}", p.display()));
    w(&ll, ir)?;
    w(&rt, RUNTIME)?;
    let mut flags: Vec<String> = vec!["-Wno-override-module".into()];
    flags.push(if o.release { "-O3" } else { "-O1" }.into());
    flags.extend(target.flags(o.release));
    if o.native {
        flags.push("-march=native".into());
    }
    if let Some(s) = &o.sanitize {
        flags.push(format!("-fsanitize={s}"));
        if s == "undefined" {
            flags.extend(["-fsanitize=float-cast-overflow", "-fno-sanitize-recover=all"].map(String::from));
        }
    }
    if let Some(d) = &o.pgo_gen {
        flags.push(format!("-fprofile-generate={d}"));
    }
    if let Some(f) = &o.pgo_use {
        flags.push(format!("-fprofile-use={f}"));
    }
    let mut c = Command::new(&cc);
    c.args(&flags).arg(&ll).arg(&rt).arg("-o").arg(out).args(target.libs());
    c.args(o.links.iter().map(|l| format!("-l{l}")));
    let r = c.output().map_err(|e| format!("cannot run `{cc}`: {e}; install clang and lld (tested with version 18), or set WANGER_CLANG"))?;
    if !r.status.success() {
        return Err(format!("the LLVM backend failed\n{}", String::from_utf8_lossy(&r.stderr)));
    }
    Ok(())
}

fn new_project(name: &str) -> i32 {
    let root = Path::new(name);
    if root.exists() {
        fail(format!("`{name}` already exists"));
    }
    let main = "def greet(name: str) -> str:\n    return f\"Hello, {name}!\"\n\ndef main():\n    print(greet(\"world\"))\n\ndef test_greet():\n    assert greet(\"Ada\") == \"Hello, Ada!\"\n";
    let r = std::fs::create_dir_all(root.join("src"))
        .and_then(|_| std::fs::write(root.join("src/main.wr"), main))
        .and_then(|_| std::fs::write(root.join(".gitignore"), "/build/\n"));
    if let Err(e) = r {
        fail(format!("cannot create project: {e}"));
    }
    println!("created {name}/\n\n  cd {name}\n  wanger run\n  wanger test");
    0
}
