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
error[E05]: cannot read `xs` while it is being modified
 --> demo.wr:7:18
  |
7 |     copy(mut xs, xs)
  |                  ^^
 --> demo.wr:7:14
  |
7 |     copy(mut xs, xs)
  |              -- exclusive access starts here
  = why: the change could free or move the memory the other use still points to
  = help: compute the value into a variable before this statement or loop
```

Failures are values, and the compiler warns if you ignore one:

```python
def read_port(path: str) -> Result[int]:
    text = read_text(path)?
    return parse_int(text.trim()).context("port")
```

Generic code states what it needs, and is checked against that once. Any type with the right methods fits:

```python
interface Shape:
    def area(self) -> float

struct Square:
    side: float

    def area(self) -> float:
        return self.side * self.side

def total[T: Shape](shapes: List[T]) -> float:
    sum = 0.0
    for s in shapes:
        sum += s.area()
    return sum

def main():
    print(total([Square(1.0), Square(2.0)]))
```

**Status: 0.3, experimental.** Generics with constraints, enums, `match`, error values, hash tables, files, TCP and a
formatter work and are tested. There is no async, package manager, debugger support or TLS, and nobody has
used it in production. [docs/ROADMAP.md](docs/ROADMAP.md) tracks what is missing.

## Use

Needs Rust to build the compiler, and `clang` and `lld` at run time (tested with version 18). CI builds and
tests Linux on x86-64 and ARM64, macOS on ARM64, Windows on x86-64, and WebAssembly as a target;
[details](docs/ROADMAP.md#platforms).

```sh
cargo build --release
export PATH="$PWD/target/release:$PATH"

wanger new hello && cd hello
wanger run
wanger test
wanger fmt
wanger build --release      # optimized; all safety checks stay on
```

`wanger help` lists every option.

[Examples](examples): a word counter, CSV processing, a JSON parser, parallel computation, constrained generics
(`inventory.wr`), and an HTTP server and client.

## Documentation

- [Language guide](docs/LANGUAGE.md)
- [Specification](SPECIFICATION.md): the exact rules, and what is unsupported
- [Generic constraints](docs/CONSTRAINTS.md): why they work the way they do
- [Ownership](docs/OWNERSHIP.md): what the model allows, what it rules out, and why
- [Design and trade-offs](docs/DESIGN.md): memory management, safety checks, what was given up
- [Performance](docs/PERFORMANCE.md): method, results, limits of the evidence
- [Testing](docs/TESTING.md): what is covered, and what is not
- [Roadmap and status](docs/ROADMAP.md)

## Development

```sh
cargo test                        # needs libclang-rt-18-dev for the sanitizer runs
python3 bench/run.py              # cross-language benchmarks, three minutes on an idle machine; --name NAME keeps older results
python3 bench/loop_checks.py      # effect of moving safety checks out of loops
python3 bench/compile_generics.py target/release/wanger   # compile time of generic-heavy programs
python3 bench/regress.py          # performance regression gate
python3 bench/ergonomics.py       # program-size comparison
```

Every program in `tests/run` also runs under AddressSanitizer with leak checking and under
ThreadSanitizer, and random variations of them check the compiler itself.
