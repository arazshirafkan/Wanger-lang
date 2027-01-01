# Wanger

A compiled language that reads like Python, runs as native code, and is memory-safe without a garbage
collector.

```python
struct Particle:
    pos: float
    vel: float

def step(mut ps: List[Particle], dt: float):
    for mut p in ps:
        p.pos += p.vel * dt

def main():
    ps = [Particle(float(i), 1.5) for i in range(1000)]
    for i in range(100):
        step(mut ps, 0.01)

    total = 0.0
    parallel for i in range(len(ps)):
        total += ps[i].pos
    print(f"mean position {total / float(len(ps)):.3f}")
```

Ownership is checked at compile time, with no lifetime annotations:

```
error: cannot read `xs` while it is being modified
  --> demo.wr:7:18
  |
7 |     copy(mut xs, xs)
  |                  ^^
  --> demo.wr:7:14
  |
7 |     copy(mut xs, xs)
  |              -- exclusive access starts here
  = help: compute the value into a variable before this statement or loop
```

**Status: 0.1, experimental.** The compiler, runtime, tests and benchmarks work. Error values, user
generics, maps and async do not exist yet; [docs/ROADMAP.md](docs/ROADMAP.md) tracks every requirement.

## Use

Needs Rust to build the compiler, and `clang` and `lld` at run time (tested with version 18 on x86-64 Linux).

```sh
cargo build --release
export PATH="$PWD/target/release:$PATH"

wanger new hello && cd hello
wanger run
wanger test
wanger build --release      # optimized; all safety checks stay on
```

`wanger help` lists every option.

## Documentation

- [Language reference](docs/LANGUAGE.md)
- [Design and trade-offs](docs/DESIGN.md): memory management, safety checks, what was given up
- [Performance](docs/PERFORMANCE.md): method, results, limits of the evidence
- [Roadmap and status](docs/ROADMAP.md)

## Development

```sh
cargo test                        # needs libclang-rt-18-dev for the sanitizer runs
python3 bench/run.py              # cross-language benchmarks, two to three minutes on an idle machine
python3 bench/regress.py          # performance regression gate
python3 bench/ergonomics.py       # program-size comparison
```

Every program in `tests/run` also runs under AddressSanitizer with leak checking and under
ThreadSanitizer.
