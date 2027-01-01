"""Build and measure the benchmark programs. Standard library only."""
import os
import shutil
import subprocess
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
PROGRAMS = ROOT / "bench" / "programs"
OUT = ROOT / "bench" / "out"
WANGER = Path(os.environ.get("WANGER", ROOT / "target" / "release" / "wanger"))

# Arguments are chosen so native programs run for roughly 0.1-0.4 s.
BENCHES = {
    "hello": [],
    "fib": ["38"],
    "nbody": ["2000000"],
    "sieve": ["20000000"],
    "matmul": ["800"],
    "qsort": ["2000000"],
    "trees": ["17"],
    "mandel": ["2000"],
    "fileio": ["3000000", str(OUT / "data.txt")],
}
# Interpreted Python runs smaller inputs where the full size would take minutes; results are
# reported as measured and marked, never extrapolated.
PYTHON_ARGS = {
    "nbody": ["100000"],
    "fib": ["32"],
    "matmul": ["200"],
    "qsort": ["500000"],
    "trees": ["12"],
    "mandel": ["400"],
}
LANGS = ["wanger", "rust", "rust-checked", "cpp", "go", "java", "js", "python"]
RUSTC = ["rustc", "--edition", "2021", "-C", "opt-level=3", "-C", "lto=fat", "-C", "codegen-units=1", "-C", "strip=symbols"]


def build_cmd(lang, src, out):
    """(command or None, run command, artifact whose size is reported or None)"""
    exe = out / "main"
    return {
        "wanger": ([WANGER, "build", "--release", src / "main.wr", "-o", exe], [exe], exe),
        "rust": (RUSTC + [src / "main.rs", "-o", exe], [exe], exe),
        "rust-checked": (RUSTC + ["-C", "overflow-checks=on", src / "main.rs", "-o", exe], [exe], exe),
        "cpp": (["clang++", "-std=c++17", "-O3", "-flto", "-fuse-ld=lld", "-Wl,-s", "-pthread", src / "main.cpp", "-o", exe], [exe], exe),
        "go": (["go", "build", "-ldflags=-s -w", "-o", exe, src / "main.go"], [exe], exe),
        "java": (["javac", "-d", out, src / "Main.java"], ["java", "-cp", out, "Main"], None),
        "js": (None, ["node", src / "main.js"], None),
        "python": (None, ["python3", src / "main.py"], None),
    }[lang]


def env():
    # Inherited JVM options would change Java's startup and print a banner.
    return {k: v for k, v in os.environ.items() if k not in ("JAVA_TOOL_OPTIONS", "_JAVA_OPTIONS", "WANGER_THREADS")}


def build(bench, lang, compiler=None):
    """`compiler` replaces the Wanger compiler; its output goes to a directory of its own."""
    out = OUT / bench / (lang if compiler is None else "before")
    shutil.rmtree(out, ignore_errors=True)
    out.mkdir(parents=True)
    cmd, run, artifact = build_cmd(lang, PROGRAMS / bench, out)
    secs = None
    if compiler:
        cmd[0] = compiler
    if cmd:
        t = time.perf_counter()
        r = subprocess.run([str(c) for c in cmd], env=env(), capture_output=True, text=True)
        secs = time.perf_counter() - t
        if r.returncode:
            raise SystemExit(f"build failed: {bench}/{lang}\n{r.stdout}{r.stderr}")
    return {"run": [str(c) for c in run], "build_s": secs, "size": artifact.stat().st_size if artifact else None}


def measure(cmd):
    """One run: wall and CPU seconds, peak resident memory (KiB), stdout."""
    launcher, result = OUT / "measure", OUT / "measure.txt"
    if not launcher.exists():
        subprocess.run(["clang", "-O2", str(ROOT / "bench" / "measure.c"), "-o", str(launcher)], check=True)
    r = subprocess.run([str(launcher), str(result)] + cmd, stdout=subprocess.PIPE, env=env(), check=True)
    wall, cpu, rss, status = result.read_text().split()
    if status != "0":
        raise SystemExit(f"{' '.join(cmd)} exited with {status}")
    return {"wall": float(wall), "cpu": float(cpu), "rss_kib": int(rss), "out": r.stdout.decode()}
