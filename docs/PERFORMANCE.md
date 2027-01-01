# Performance

Full tables: [0.2](../bench/results/0.2.md), [0.1](../bench/results/0.1-baseline.md), each with raw data as
`.json` next to it. Nothing in this repository claims more than those tables show.

## What the measurements say

Whole-process wall time, geometric mean over eight workloads, relative to C++ (`clang++ -O3 -flto`), on one
4-core Xeon VM. Lower is better.

| | Rust | C++ | **Wanger** | Rust, overflow checks on | Go | Java | JavaScript |
|---|---|---|---|---|---|---|---|
| 0.2 | 0.97 | 1.00 | **1.01** | 1.07 | 1.36 | 1.66 | 2.64 |
| 0.1 | 0.96 | 1.00 | **1.10** | 1.05 | 1.35 | 1.65 | 2.63 |

- **On these eight small programs Wanger is now about level with C++ and slightly behind Rust.** The means
  of unchanged languages moved by 1 to 2% between the two runs, and single results vary by up to 15%, so
  differences of a few percent mean nothing. Eight programs by one author do not show that the language is
  as fast as C++ or Rust in general.
- Clearly behind C++: `fib` (1.46x), because of overflow checks, and `matmul` (1.22x in this run, 1.03x in
  the 0.1 run; both noisy).
- Behind Rust on `nbody` (1.17x).
- Ahead of C++ on `trees` (0.78x) and `fileio` (0.87x). These compare particular library paths
  (`std::vector` allocation; stream output), not the languages.
- Peak memory is in line with Rust and C++, except `fileio`, where it matches C++ and uses about twice as
  much as Rust.

Python ran reduced inputs on most workloads, so it has no mean.

## Before and after

Both compilers, interleaved, 15 rounds, same machine. Median ± standard deviation in ms.

| | 0.1 | 0.2 | 0.2 with PGO | |
|---|---|---|---|---|
| nbody | 123.2 ± 1.4 | 102.3 ± 8.9 | 99.8 ± 9.0 | improved |
| fileio | 121.7 ± 7.7 | 80.2 ± 3.2 | 79.8 ± 6.3 | improved |
| fib | 213.5 ± 22.2 | 176.9 ± 22.1 | 214.3 ± 22.5 | no evidence of a change |
| matmul | 239.9 ± 19.0 | 233.4 ± 19.3 | 230.0 ± 21.3 | no evidence of a change here |
| sieve, qsort, trees, mandel | | | | unchanged within 3% |

- **`nbody`**: the field accesses `bodies[j]` are now checked before the inner loop.
- **`fileio`**: `s += f"..."` formats directly into `s` instead of building a temporary string.
- **`matmul`**: the inner loop is now vectorized (LLVM reports 3 vectorized loops instead of 1). On this
  machine the time is dominated by memory access at this size, so it does not show. On a GitHub Actions
  runner, `bench/regress.py` measured 1.72x C++ with the old compiler and 1.00x with the new one in the same
  job.
- **PGO** works but makes no measurable difference on these programs, so it stays optional.
- Binaries: `matmul` grew from 10.0 to 11.2 kB because of the second copy of the loop, `fileio` from 11.5 to
  12.4 kB; `nbody` shrank from 12.6 to 11.1 kB.

Single loops, from `python3 bench/loop_checks.py` (milliseconds, median of 11 ± standard deviation):

| kernel | checks in the loop | checks up front | speedup |
|---|---|---|---|
| row_add: `c[i*n+j] += x * b[k*n+j]` | 0.72 ± 0.13 | 0.56 ± 0.21 | 1.28x |
| short_loops: many loops of 8 iterations | 3.84 ± 0.11 | 2.90 ± 0.63 | 1.32x |
| axpy, stencil, dot, xor_bytes, gather | | | 1.0x |
| sum_int: checked sum | 3.88 ± 1.20 | 5.33 ± 0.81 | **0.73x** |

LLVM already handled plain `a[i]` loops by itself, so most simple loops gain nothing. `sum_int` got slower
although the instructions in the loop are identical; the difference disappears with `--native`, which
points to code placement, but that is not proven.

## Known costs

- **Overflow checks** explain `fib`: Rust with the same checks is equally slow, and in 0.1 replacing `+`/`-`
  by `+%`/`-%` cut the time from 205 ms to 88 ms (best of 7).
- **Checked integer sums cannot be vectorized**, because the exact iteration that overflows must panic. Use
  `+%` where wrapping is acceptable.
- **Floating-point sums** are not vectorized either, since that would change the result. Use `float4`.
- **`nbody` against Rust** is not explained. rustc bundles a newer LLVM than the clang 18 used here.

## Method

```sh
cargo build --release
python3 bench/run.py
```

- Programs in `bench/programs/` use the same algorithm in every language, written plainly, without SIMD
  intrinsics or unsafe code. The runner rejects a run if outputs differ for equal inputs.
- Seven rounds, interleaved across languages; the median is reported with the min-max spread and
  the standard deviation.
- Times include startup and JIT warm-up. This penalizes Java and JavaScript on short runs; long-running
  servers would look different.
- `measure.c` launches each program, so memory figures do not include the harness.

Limits: one machine, a shared VM without CPU pinning, small programs, and all versions written by the same
author. File I/O goes through the page cache, so it measures the software path, not the disk. Network and
async I/O are not measured.

## Compiler

Constraints cost nothing at run time: the 0.3 compiler generates the same code for every benchmark as 0.2. Checking
ordinary programs takes about 2% longer, and up to 12% where nearly all code specializes constrained parts of the library. Generic types nested 22 levels deep, each level using the previous one twice, needed
time and memory proportional to 2^22 and no longer do. [Numbers](../bench/results/0.3-compile.md).

## Regression gate

`python3 bench/regress.py` compares Wanger's time relative to C++, and binary size, with `bench/baseline.json`
and fails on more than 25% or 10% growth. The checked-in baseline is from 0.1 and belongs to the machine
described in `latest.md`; `matmul` exceeds its size limit by one percentage point since 0.2, as explained above. CI instead builds the previous commit's compiler and alternates between the programs of both
on the same runner (`--before`). Gradual
slowdowns below 25% per commit pass CI, so rerun the full benchmarks before a release.

Ergonomics are measured separately by `bench/ergonomics.py`
([results](../bench/results/ergonomics.md)): the nine programs take 1418 tokens in Wanger, 1442 in Python
and 1828 to 2296 in the others. Diagnostics are tested by `tests/fail`. Neither measures how easy the
language is to learn, which needs studies with people.
