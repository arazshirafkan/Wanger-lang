# Performance

Full tables: [bench/results/latest.md](../bench/results/latest.md) (raw data in `latest.json`).
Nothing in this repository claims more than those tables show.

## What the measurements say

Whole-process wall time, geometric mean over eight workloads, relative to C++ (`clang++ -O3 -flto`), on one
4-core Xeon VM. Lower is better.

| Rust | C++ | Rust, overflow checks on | **Wanger** | Go | Java | JavaScript |
|---|---|---|---|---|---|---|
| 0.95 | 1.00 | 1.06 | **1.10** | 1.35 | 1.68 | 2.63 |

- **On average Wanger is slower than both Rust and C++** here, by about 10% against C++ and 16% against
  Rust.
- It is close to C++ (within about 7%) on `sieve`, `matmul`, `qsort` and `mandel`. With spreads of 10-30%
  between runs, differences that small are not meaningful.
- **Ratios depend on the CPU.** On a GitHub Actions runner `matmul` was 1.70x and `fib` 1.86x C++, worse than
  in the table above.
- It is clearly behind on `fib` (1.62x), `fileio` (1.27x) and `nbody` (1.19x).
- It is ahead on `trees` (0.75x). That compares one allocation pattern through `std::vector`; it is not
  evidence of a general advantage.
- Peak memory is in line with Rust and C++, except `fileio`, where it matches C++ and uses about twice as
  much as Rust.
- Optimized builds take about as long as C++ for these small files. Large projects are not measured.

Python ran reduced inputs on most workloads, so it has no mean. On the two with equal input it took 12x
(`sieve`) and 13x (`fileio`) as long as Wanger.

## Known costs

- **Overflow checks** explain `fib`: Rust with the same checks is equally slow, and replacing `+`/`-` by
  `+%`/`-%` in `bench/programs/fib/main.wr` cut Wanger's time from 205 ms to 88 ms (best of 7).
- **Checks block auto-vectorization.** LLVM vectorizes the inner loop of `matmul` for C++ but not for
  Wanger, because bounds and overflow checks can leave the loop early. Using wrapping index arithmetic
  alone does not help. How much this costs depends on the machine, as above. Proving or hoisting these
  checks is the most valuable optimization to do next; until then, `float4` gives explicit SIMD.
- **`nbody`** is not explained by overflow checks, since Rust's time does not change with them. Likely
  causes are bounds checks that LLVM 18 does not remove and the older LLVM (rustc bundles a newer one);
  this has not been investigated.

## Method

```sh
cargo build --release
python3 bench/run.py
```

- Programs in `bench/programs/` use the same algorithm in every language, written plainly, without SIMD
  intrinsics or unsafe code. The runner rejects a run if outputs differ for equal inputs.
- Seven rounds, interleaved across languages; the median is reported with the min-max spread.
- Times include startup and JIT warm-up. This penalizes Java and JavaScript on short runs; long-running
  servers would look different.
- `measure.c` launches each program, so memory figures do not include the harness.

Limits: one machine, a shared VM without CPU pinning, small programs, and all versions written by the same
author. File I/O goes through the page cache, so it measures the software path, not the disk. Network and
async I/O are not measured.

## Regression gate

`python3 bench/regress.py` compares Wanger's time relative to C++, and binary size, with `bench/baseline.json`
and fails on more than 25% or 10% growth. The checked-in baseline belongs to the machine described in
`latest.md`. CI instead builds the previous commit's compiler and compares both on the same runner. Gradual
slowdowns below 25% per commit pass CI, so rerun the full benchmarks before a release.

Ergonomics are measured separately by `bench/ergonomics.py`
([results](../bench/results/ergonomics.md)): the nine programs take 1418 tokens in Wanger, 1442 in Python
and 1828 to 2296 in the others. Diagnostics are tested by `tests/fail`. Neither measures how easy the
language is to learn, which needs studies with people.
