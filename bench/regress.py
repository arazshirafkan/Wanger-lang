#!/usr/bin/env python3
"""Performance regression gate.

Absolute times differ between machines, so the gate tracks Wanger's time divided by the time of the
equivalent C++ program measured in the same run, and the size of each binary. It fails when either
exceeds the checked-in baseline by more than the tolerance. A failing benchmark is measured a second
time before it is reported.

    python3 bench/regress.py            compare with bench/baseline.json
    python3 bench/regress.py --update   record a new baseline (commit it with the reason)

The ratio still depends on the CPU, so a baseline is only valid on the kind of machine that recorded it.
CI therefore records one on the spot with the previous commit's compiler (WANGER=path selects the
compiler, --baseline the file) and compares the new compiler against that.
"""
import argparse
import json
import statistics
import sys
from pathlib import Path

from common import BENCHES, OUT, ROOT, build, measure

BASELINE = ROOT / "bench" / "baseline.json"


def ratio(built, bench, rounds):
    wall = {lang: [] for lang in built}
    for _ in range(rounds):
        for lang, b in built.items():
            wall[lang].append(measure(b["run"] + BENCHES[bench])["wall"])
    # Medians: one lucky run of either program would skew a best-of-N ratio.
    return statistics.median(wall["wanger"]) / statistics.median(wall["cpp"])


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--update", action="store_true")
    ap.add_argument("--baseline", type=Path, default=BASELINE)
    ap.add_argument("--rounds", type=int, default=7)
    ap.add_argument("--time-tolerance", type=float, default=0.25)
    ap.add_argument("--size-tolerance", type=float, default=0.10)
    a = ap.parse_args()
    OUT.mkdir(parents=True, exist_ok=True)
    base = {} if a.update else json.loads(a.baseline.read_text())
    now, bad = {}, []
    for b in BENCHES:
        built = {l: build(b, l) for l in ("wanger", "cpp")}
        r, size = ratio(built, b, a.rounds), built["wanger"]["size"]
        if not a.update:
            limit = base[b]["ratio"] * (1 + a.time_tolerance)
            if r > limit:
                r = min(r, ratio(built, b, a.rounds * 2))
            if r > limit:
                bad.append(f"{b}: {r:.2f}x C++, baseline {base[b]['ratio']:.2f}x")
            if size > base[b]["size"] * (1 + a.size_tolerance):
                bad.append(f"{b}: binary is {size} bytes, baseline {base[b]['size']}")
        now[b] = {"ratio": round(r, 3), "size": size}
        print(f"{b:8} {r:5.2f}x C++ {size:8} bytes", flush=True)
    if a.update:
        a.baseline.write_text(json.dumps(now, indent=1) + "\n")
    if bad:
        print("\nREGRESSIONS\n" + "\n".join(bad))
        sys.exit(1)


if __name__ == "__main__":
    main()
