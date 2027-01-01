# Status against the requirements

"Done" means implemented and covered by tests in this repository.

| Requirement | Status |
|---|---|
| Native code, no GC, deterministic freeing | Done |
| Memory safety via ownership, no lifetime annotations | Done; not formally proven |
| Inline data layout, no boxing or dynamic dispatch | Done |
| LTO, PGO, CPU-specific builds | Done |
| SIMD | Partial: explicit `float4`; loops whose checks depend linearly on the loop variable are auto-vectorized |
| Recoverable errors, enums, `match` | Done |
| Generics | Done, specialized per use. No way to state requirements on type parameters |
| Multithreading | Partial: data-race-free `parallel for`. No tasks, channels or locks |
| Type inference, diagnostics | Done within functions; signatures are explicit |
| Project tools | Partial: `new`, `run`, `build`, `check`, `test`, `fmt`, `explain`, local imports. No packages |
| Standard library | Partial: lists, strings, `Dict`, `Set`, files, blocking TCP, math |
| Interoperability | Partial: C functions with scalar arguments |
| Async programming | **Not started** |
| Benchmarks against six languages, regression gate | Done |

# Next, in order

1. **Requirements on type parameters**, so that errors in generic code point at the caller, not into the
   standard library.
2. **C interop for strings and buffers** through borrowed pointers that only live for the call.
3. **Structured concurrency and async.** Intended direction: tasks belong to a scope that cannot exit
   before they finish, so second-class borrows can be passed to tasks safely. `async` functions would compile
   to state machines without a heap allocation per call.
4. **Tooling**: debug info, language server, packages with a lock file.
5. **Faster dev builds** with a non-optimizing backend.
6. **TLS**, needed for any real use of HTTP.

# Platforms

Built and tested by CI from a clean checkout for every push:

| Platform | How | Sanitizers |
|---|---|---|
| Linux x86-64 | native, clang 18 | address, leak, thread |
| Linux ARM64 | native, clang 18 | address, leak, thread |
| macOS ARM64 | native, Apple clang | address, thread |
| Windows x86-64 | native, clang, MSVC libraries | none |
| WebAssembly | `wasm32-wasi` on Node; no threads, no sockets | none |

Benchmarks have only been run on Linux x86-64. "Tested" means the test suite passes; nobody has used these
ports for real programs yet.
