# Testing

```sh
cargo test                  # everything, one to two minutes
cargo test --test suite     # conformance and examples
cargo test --test fuzz      # random programs
```

| What | How | Where |
|---|---|---|
| Valid programs | exact output; dev build, release build on one thread, AddressSanitizer with leak check, ThreadSanitizer, UndefinedBehaviorSanitizer on the runtime | `tests/run` |
| Programs that must be rejected | expected message and line | `tests/fail` |
| Run-time panics | message, location and exit status 101; dev, release, AddressSanitizer, UndefinedBehaviorSanitizer | `tests/panic` |
| Examples | their own tests and real runs under AddressSanitizer, including an HTTP server with misbehaving clients | `examples` |
| Documentation | every complete example runs | `docs/*.md` |
| Lexer, parser, checker, formatter | 20,000 damaged programs; no crash allowed, and formatting must be stable | `front_end_never_crashes` |
| Loop check removal | generated loops behave the same with and without it, up to the output before a panic | `loop_checks_agree` |
| Ownership checker | programs made of 12 random changes the compiler accepts run under AddressSanitizer | `accepted_programs_are_memory_safe` |

`WANGER_FUZZ`, `WANGER_FUZZ_LOOPS`, `WANGER_FUZZ_MEMORY` (number of programs) and `WANGER_FUZZ_SEED` allow
longer runs with new programs.

## Do the tests find bugs?

These bugs were planted on purpose, one at a time. Each made the tests fail:

- bounds checked only for the first iteration of a loop;
- a list that grows inside the loop treated as having a fixed length;
- overflow ignored when an index is computed ahead of the loop;
- overlapping arguments not checked;
- a view not keeping its list borrowed;
- moves not recorded; borrows ignored;
- signed overflow in the C runtime.

ThreadSanitizer and LeakSanitizer were confirmed to report deliberate errors in C programs in the same
environment.

## Limits

- None of this is a proof. The ownership rules have no formal model.
- Only Linux runs the sanitizers.
- The fuzzers change existing programs, so a feature no test program uses is not fuzzed either.
- Network tests use the loopback interface only.

## Other platforms

`WANGER_TEST_TARGET=<triple>` builds the cases for another target, and `WANGER_RUNNER` names the program that
starts them. For WebAssembly (Debian/Ubuntu packages `wasi-libc` and `libclang-rt-18-dev-wasm32`):

```sh
WANGER_TEST_TARGET=wasm32-wasi WANGER_RUNNER="node --no-warnings $PWD/tests/wasi.mjs" cargo test --test suite
```
