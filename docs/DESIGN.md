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

- You cannot return or store a view into a container; return an index or a clone.
- Graphs and cyclic structures use indices into a list.
- The checker is conservative: `xs[i]` and `xs[j]` are assumed to overlap.
- A struct is copyable exactly when all its fields are. Adding a `str` field to a struct can make
  existing code need `.clone()`.

[OWNERSHIP.md](OWNERSHIP.md) evaluates each restriction.

## Safety checks that remain at run time

| Check | On failure | Why it is not optional |
|---|---|---|
| List, string and SIMD indexing | panic | out-of-bounds access is memory corruption |
| `int` overflow, division by zero, shift range | panic | silent wrong results are worse than a stop |
| `byte(...)`, `int("...")` conversions | panic | same |

The checks behave identically in dev and `--release` builds, and there is no flag to disable them. In
release builds, checks in some loops are decided before the loop starts (see below). Where
wrap-around is intended, or where overflow checks block vectorization of an integer loop, use `+%`,
`-%`, `*%`. The `rust` and `rust-checked` benchmark columns show what overflow checking costs in Rust;
see [PERFORMANCE.md](PERFORMANCE.md) for what it costs here.

A panic prints a message and source location, flushes stdout and exits with status 101. It does not
unwind, so destructors do not run and a panic cannot be caught. That keeps binaries small and avoids
landing pads. Failures a program should handle are `Result` values instead.

Runaway recursion hits the guard page (functions use stack probes) and the process is killed. It is not
memory-unsafe, but there is no friendly message yet.

Outside the guarantee: `unsafe extern def`. The compiler trusts the signature, and trusts that the C
function is thread-safe if it is called from `parallel for`.

## Code generation

`source -> AST -> typed HIR -> race check -> ownership check -> loop analysis -> LLVM IR -> clang`

| Module | Task |
|---|---|
| `lexer`, `parser`, `ast` | syntax |
| `check` | names and types; creates one copy of each generic function and type per set of type arguments |
| `check/constraint` | interfaces, constraints, and checking constrained definitions by themselves |
| `parallel`, `borrowck` | data races, ownership |
| `ranges` | which safety checks of a loop can be decided before it |
| `codegen` | LLVM IR as text |
| `target` | everything that depends on the platform, with the first section of `runtime.c` |
| `diag`, `explain`, `fmt` | messages, `wanger explain`, `wanger fmt` |
| `std/prelude.wr` | standard library in Wanger, compiled along with every program; only used parts are emitted |

- Generics are specialized per type. There is no boxing, no dynamic
  dispatch and no run-time type information.
- Structs are stored inline in lists. `List[T]` and `str` are `{ptr, len, cap}`.
- Alias metadata tells LLVM that writing elements cannot change a list's length or data pointer, so both
  stay in registers inside loops.
- `--release` links the runtime with LTO. `--pgo-gen` / `--pgo-use` drive LLVM's profile-guided
  optimization. `--native` enables the CPU's full instruction set.
- Floating point is strict IEEE 754: no fast-math, so sums are not auto-vectorized. Use `float4` to
  request a different summation order explicitly.

Trade-off: using `clang` as the backend gives mature optimization, LTO and PGO, but it is a
dependency and dominates build time. A faster non-optimizing backend would improve dev builds.

### Safety checks in loops

A check that may leave a loop early prevents LLVM from vectorizing it. For an innermost
`for i in range(...)` loop, `src/ranges.rs` looks for checks that depend on `i` only linearly, such as
`a[r * n + i]` with `r`, `n` and `a`'s length unchanged in the loop. The compiler then emits two copies of
the loop and decides before the loop which one runs:

1. Evaluate each such expression for the first and the last value of `i`, with overflow detection.
2. If nothing overflows and every index is in bounds at both ends, run the copy without these checks.
3. Otherwise run the original loop, with every check in place.

Why this is sound: a linear function takes its smallest and largest value at the ends of the range, so
what holds there holds in between. That applies to every intermediate result too, since each is itself
linear in `i`. Whether a variable is unchanged in the loop follows from the ownership rules: nothing
else can modify it. Checks on anything else (accumulators, indices read from memory) stay in both copies.

Why it preserves behavior: failing step 2 does not panic. The original loop runs and panics at the right
iteration, after the same side effects, or not at all if the loop ends earlier.

Costs: larger code (11% for `matmul`) and a few instructions per loop entry. Loops with more than 24
distinct checks, and loops containing other loops, are left alone. `--no-loop-opt` turns it off.

## Generic constraints

Interfaces are structural, so there are no implementations that could conflict, and they disappear before code
generation. [CONSTRAINTS.md](CONSTRAINTS.md) compares the alternatives. In the compiler:

- A constrained definition is checked with an opaque type per type parameter, in a pass of its own whose output is
  discarded. Each definition is checked once, however often it is used.
- At a use, `satisfies(type, interface)` answers from a cache. A question met again while it is being answered counts as
  yes; if it ends in no, the answers that may have relied on it are discarded.
- Constraints of types are checked only after all layouts are known, since they may depend on them.
- Names of deeply nested specializations are abbreviated. Written out, they double in length with every level.

The definitions of the standard library are checked by the test suite, not on every run of the compiler.

## Hash tables

`Dict` keeps entries in dense lists in insertion order, with a separate table of positions (linear
probing). Iteration is as fast as over a list, and there is no allocation per entry. Strings use
SipHash-1-3 with a random key per process, which costs more than a plain hash but prevents collision attacks.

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
