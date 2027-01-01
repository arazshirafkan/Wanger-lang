# Design and trade-offs

Priorities, in order: correctness and memory safety, reliable performance, readability. Where they
conflict, the earlier one wins, and the cost is written down here.

## Memory management

Options evaluated:

| Technique | Safety | Runtime cost | Burden on the programmer | Decision |
|---|---|---|---|---|
| Tracing GC | yes | pauses, 2x or more heap, write barriers | none | rejected: no mandatory GC |
| Reference counting everywhere | yes, but cycles leak | count updates (atomic if shared), worse locality | low | rejected as the default; possible later as an opt-in library type |
| Manual `malloc`/`free` | no | none | high | rejected |
| Arenas / regions | yes, with region types | very low | must design around lifetimes | not now; fits as a library type |
| Ownership + borrowed references with lifetimes (Rust) | yes | none | lifetime annotations, hardest part to learn | rejected: conflicts with the readability goal |
| **Ownership + second-class borrows** | yes | none | occasional `.clone()` or `mut`/`own` | **chosen** |

Wanger values have one owner and are freed at the end of its scope. Assigning or returning a list,
string or non-copyable struct moves it. Functions borrow their arguments by default:

| Parameter | Meaning | C++ analogue |
|---|---|---|
| `x: T` | read-only borrow for the duration of the call | `const T&` |
| `mut x: T` | exclusive, writable borrow | `T& __restrict` |
| `own x: T` | takes ownership | `T&&` |

Borrows are *second-class*: there is no reference type, so a borrow cannot be stored in a struct or
returned. It therefore cannot outlive the call or loop that created it, and no lifetime annotations
exist. `src/borrowck.rs` enforces two rules: a moved value is not used, and a value under exclusive
access is not touched through another path. This is also why LLVM may be told `noalias` for every
`mut` parameter.

What this costs:

- You cannot return a view into a container; return an index or a clone.
- Graphs and cyclic structures use indices into a list.
- The checker is conservative: `xs[i]` and `xs[j]` are assumed to overlap.
- A struct is copyable exactly when all its fields are. Adding a `str` field to a struct can make
  existing code need `.clone()`.

## Safety checks that remain at run time

| Check | On failure | Why it is not optional |
|---|---|---|
| List, string and SIMD indexing | panic | out-of-bounds access is memory corruption |
| `int` overflow, division by zero, shift range | panic | silent wrong results are worse than a stop |
| `byte(...)`, `int("...")` conversions | panic | same |

The checks are identical in dev and `--release` builds, and there is no flag to disable them. Where
wrap-around is intended, or where overflow checks block vectorization of an integer loop, use `+%`,
`-%`, `*%`. The `rust` and `rust-checked` benchmark columns show what overflow checking costs in Rust;
see [PERFORMANCE.md](PERFORMANCE.md) for what it costs here.

A panic prints a message and source location, flushes stdout and exits with status 101. It does not
unwind, so destructors do not run and a panic cannot be caught. That keeps binaries small and avoids
landing pads; a recoverable error type is on the roadmap.

Runaway recursion hits the guard page (functions use stack probes) and the process is killed. It is not
memory-unsafe, but there is no friendly message yet.

Outside the guarantee: `unsafe extern def`. The compiler trusts the signature, and trusts that the C
function is thread-safe if it is called from `parallel for`.

## Code generation

`source -> AST -> typed HIR -> ownership check -> LLVM IR -> clang`

- Generics over element types (`List[T]`) are specialized per type. There is no boxing, no dynamic
  dispatch and no run-time type information.
- Structs are stored inline in lists. `List[T]` and `str` are `{ptr, len, cap}`.
- Alias metadata tells LLVM that writing elements cannot change a list's length or data pointer, so both
  stay in registers inside loops. Loops containing safety checks are still usually not auto-vectorized
  (see [PERFORMANCE.md](PERFORMANCE.md)).
- `--release` links the runtime with LTO. `--pgo-gen` / `--pgo-use` drive LLVM's profile-guided
  optimization. `--native` enables the CPU's full instruction set.
- Floating point is strict IEEE 754: no fast-math, so sums are not auto-vectorized. Use `float4` to
  request a different summation order explicitly.

Trade-off: using `clang` as the backend gives mature optimization, LTO and PGO, but it is a
dependency and dominates build time. A faster non-optimizing backend would improve dev builds.

## Parallelism

`parallel for` is data-race free by construction (`src/parallel.rs`). The body may read anything, write
`xs[i]` only at the loop variable, and accumulate numbers with `+=`. Chunk boundaries do not depend on the
number of threads and reductions are combined in order, so **results are bit-identical for any thread
count**, including floating-point sums (which may differ from the sequential loop's).

Costs: the rules reject some race-free programs (for example writing `xs[2 * i]`), threads are created per
loop rather than pooled, so very short loops should stay sequential, and a nested `parallel for` runs
sequentially.

## Readability versus implicitness

Python's surface is kept where it costs nothing: indentation, `and`/`or`/`not`, f-strings,
comprehensions, `range`, floor division and modulo with Python's sign rules. Deliberate differences:

| Python | Wanger | Reason |
|---|---|---|
| `7 / 2 == 3.5` | `/` on `int` is an error that suggests `//` or `float()` | hidden conversions cost precision and speed |
| `if xs:` | `if len(xs) > 0:` | no implicit truthiness |
| `xs[-1]` | `xs[len(xs) - 1]` | would add a branch to every index |
| big integers | 64-bit, overflow panics | no allocation in arithmetic |
| `b = a` aliases a list | moves it | aliasing plus mutation is what ownership rules out |
| variables leak out of blocks | block scope | a variable always has a value |

`x = ...` both declares and assigns. A misspelled assignment would silently create a new variable, so the
compiler warns about variables that are never read.
