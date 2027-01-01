"""Time the front end (`wanger check`) on programs that stress generics.

    python3 bench/compile_generics.py COMPILER [COMPILER...]

Prints a Markdown table: median time over several runs, alternating between compilers, and peak memory.
Programs with constraints are skipped for compilers that do not know them.
"""
import os
import statistics
import subprocess
import sys
import tempfile
import time


def nested(n):
    """A generic call chain in which each step doubles the written form of the type."""
    s = "struct Pair[A, B]:\n    a: List[A]\n    b: List[B]\n\n"
    for i in range(n):
        s += f"def f{i}[T](x: T) -> int:\n    return f{i + 1}(Pair([x.clone()], [x.clone()]))\n\n"
    return s + f"def f{n}[T](x: T) -> int:\n    return {n}\n\ndef main():\n    print(f0(\"a\"))\n"


def wide(n):
    """Many types, each used with sorting and hash tables."""
    s = ""
    for i in range(n):
        s += f"struct S{i}:\n    v: int\n\n    def less(self, other: S{i}) -> bool:\n        return self.v < other.v\n\n"
    s += "def main():\n"
    for i in range(n):
        s += f"    a{i} = [S{i}(2), S{i}(1)]\n    a{i}.sort()\n    d{i}: Dict[S{i}, int] = Dict()\n"
        s += f"    d{i}[S{i}(1)] = 1\n    print(a{i}, d{i}.get(S{i}(1)))\n"
    return s


def constrained(n):
    """Interfaces that inherit twice from each other, and functions that pass their constraints on."""
    s = "interface I0:\n    def go(self) -> int\n\n"
    for i in range(1, n):
        s += f"interface I{i}(I{i - 1}, I{max(0, i - 2)}): pass\n\n"
    s += "struct Pair[A, B]:\n    a: A\n    b: B\n\n    def go(self) -> int where A: I0, B: I0:\n"
    s += "        return self.a.go() + self.b.go()\n\nstruct Leaf:\n    v: int\n\n    def go(self) -> int:\n        return self.v\n\n"
    for i in range(n):
        s += f"def f{i}[T: I{n - 1 - i} + Clone](x: T) -> int:\n    return {f'f{i + 1}(x)' if i + 1 < n else 'x.go()'}\n\n"
    s += "def main():\n    p0 = Leaf(1)\n"
    for i in range(1, 15):
        s += f"    p{i} = Pair(p{i - 1}.clone(), p{i - 1}.clone())\n    print(f0(p{i}))\n"
    return s


PROGRAMS = {"nested types, depth 22": nested(22), "60 types sorted and hashed": wide(60), "constraints, 40 levels": constrained(40)}


def measure(compiler, path):
    start = time.perf_counter()
    p = subprocess.Popen([compiler, "check", path], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    _, status, usage = os.wait4(p.pid, 0)
    return status, (time.perf_counter() - start) * 1000, usage.ru_maxrss / (1024 * 1024 if sys.platform == "darwin" else 1024)


def main():
    compilers = sys.argv[1:] or sys.exit(__doc__)
    print("| Program | " + " | ".join(compilers) + " |\n|---|" + "---|" * len(compilers))
    with tempfile.TemporaryDirectory() as d:
        for name, text in PROGRAMS.items():
            path = os.path.join(d, "p.wr")
            with open(path, "w") as f:
                f.write(text)
            runs = [[measure(c, path) for c in compilers] for _ in range(11)]
            cells = []
            for r in zip(*runs):
                ok = all(x[0] == 0 for x in r)
                cells.append(f"{statistics.median(x[1] for x in r):.1f} ms, {max(x[2] for x in r):.0f} MB" if ok else "rejected")
            print(f"| {name} | " + " | ".join(cells) + " |")


main()
