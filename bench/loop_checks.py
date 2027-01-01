#!/usr/bin/env python3
"""What does deciding loop safety checks up front (src/ranges.rs) buy?

Runs bench/kernels.wr built with and without the optimization, interleaved, and prints a table.
  --old PATH   also measure another compiler, e.g. a previous release
"""
import argparse
import statistics as st
import subprocess
import tempfile
from pathlib import Path

from common import ROOT, WANGER

ap = argparse.ArgumentParser(description=__doc__)
ap.add_argument("--rounds", type=int, default=11)
ap.add_argument("--old")
ap.add_argument("--native", action="store_true", help="allow all instructions of this CPU")
a = ap.parse_args()

src = ROOT / "bench" / "kernels.wr"
native = ["--native"] if a.native else []
builds = {"checks in loop": [WANGER, "build", "--release", "--no-loop-opt", *native], "checks up front": [WANGER, "build", "--release", *native]}
if a.old:
    builds = {"old compiler": [a.old, "build", "--release", *native], **builds}
with tempfile.TemporaryDirectory() as d:
    times = {}
    for k, (name, cmd) in enumerate(builds.items()):
        subprocess.run([*cmd, src, "-o", Path(d) / str(k)], check=True)
    for _ in range(a.rounds):
        for k, name in enumerate(builds):
            out = subprocess.run([Path(d) / str(k)], check=True, capture_output=True, text=True).stdout
            for line in out.splitlines():
                kernel, ms = line.split()
                times.setdefault(kernel, {}).setdefault(name, []).append(float(ms))
names = list(builds)
print("| kernel | " + " | ".join(f"{n} (ms)" for n in names) + " | speedup |\n|---|" + "---|" * (len(names) + 1))
for kernel, t in times.items():
    cells = [f"{st.median(t[n]):.2f} ± {st.pstdev(t[n]):.2f}" for n in names]
    print(f"| {kernel} | " + " | ".join(cells) + f" | {st.median(t[names[-2]]) / st.median(t[names[-1]]):.2f}x |")
