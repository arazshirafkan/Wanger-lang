# Status against the requirements

"Done" means implemented and covered by tests in this repository.

| Requirement | Status |
|---|---|
| Native code, no GC, deterministic freeing | Done |
| Memory safety via ownership, no lifetime annotations | Done; not formally proven |
| Inline data layout, no boxing or dynamic dispatch | Done |
| LTO, PGO, CPU-specific builds | Done |
| SIMD | Partial: explicit `float4`. Safety checks block auto-vectorization of most indexed loops |
| Multithreading | Partial: data-race-free `parallel for`. No tasks, channels or locks |
| Type inference, diagnostics | Done within functions; signatures are explicit |
| Project management | Partial: `new`, `run`, `build`, `check`, `test`, local imports. No packages or dependencies |
| Standard library | Partial: lists, strings, math, files, arguments |
| Interoperability | Partial: C functions with scalar arguments |
| Async programming | **Not started** |
| Benchmarks against six languages, regression gate | Done |

# Next, in order

1. **Enums with data and `match`**, giving `Option` and `Result`, so failures such as a missing file can be
   handled instead of panicking. Most later work depends on this.
2. **User-defined generics**, specialized per type like `List[T]`.
3. **`Dict[K, V]` and `Set[T]`**, written in Wanger once generics exist; sorting; more string functions.
4. **C interop for strings and buffers** through borrowed pointers that only live for the call.
5. **Structured concurrency and async.** Intended direction: tasks belong to a scope that cannot exit
   before they finish, so second-class borrows can be passed to tasks safely. `async` functions would compile
   to state machines without a heap allocation per call. Needs `Result` for cancellation.
6. **Tooling**: formatter, language server, debug info, packages with a lock file.
7. **Faster dev builds** with a non-optimizing backend.

Performance work, independent of the above: hoist bounds and overflow checks out of counted loops so that
LLVM can vectorize them, and find out why `nbody` trails Rust.

Platforms: developed and tested on x86-64 Linux with clang 18. The runtime uses pthreads and a few
GNU/Linux calls; other platforms are untested.
