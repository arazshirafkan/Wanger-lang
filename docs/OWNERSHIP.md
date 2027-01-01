# Ownership: how restrictive is the model, and why

Wanger has no reference types. A borrow lasts for one call, one loop or one `match`, and cannot be
stored or returned. That is what makes lifetimes unnecessary. This page records what the model rules
out, what 0.2 changed, and what it deliberately did not.

## Evaluation

| Pattern | 0.1 | Assessment | 0.2 |
|---|---|---|---|
| `f(mut xs, len(xs))` | rejected | Too strict: `len(xs)` finishes before `f` starts | accepted |
| `f(mut xs, xs)` | rejected | Necessary: both are in use during the call | rejected |
| `f(mut xs, g(mut xs))` | rejected | Necessary: `g` may reallocate what the first argument points to | rejected |
| pass part of a list | copy | Too strict: `xs[a:b]` for reading is safe for one call or loop | zero-copy view |
| take an enum apart | no enums | needs borrows that last for one case | `match`, `match mut`, `match own` |
| resources that must be released | no | needs user code at end of life | `def drop(mut self)` |
| return a view into an argument | rejected | Would need lifetimes in signatures | rejected |
| store a view in a struct | rejected | Would need lifetimes in types | rejected |
| move out of `xs[i]` | rejected | Leaves a hole. Use `.pop()`, `.remove(i)`, `.swap` or `.clone()` | rejected |
| two `mut` borrows of different elements | rejected | Indices are not compared. Use `.swap(i, j)` | rejected |
| graphs with shared nodes | indices | No shared ownership. Indices into a list are checked and compact | unchanged |

The cost of the remaining restrictions is an occasional `.clone()` or an index instead of a pointer.
The benefit is that no signature ever mentions a lifetime.

## Two-phase argument evaluation

Evaluating `mut xs` only computes an address. The callee is the first code that uses it. So while the
other arguments are evaluated:

- reading `xs` is allowed if nothing of that read remains when the call starts (`len(xs)`, `xs[0]`);
- writing or moving `xs` is not, because it could free the memory the address points to;
- an argument that still borrows `xs` when the call starts (`xs`, `xs[1:]`) is an error.

The check runs after all arguments are known: no exclusive borrow may overlap any other borrow held for
the same call. The callee's `noalias` parameters therefore remain true.

## Views

`xs[a:b]` and `s[a:b]` borrow when they are only read (an argument, a loop, a comparison) and copy when
they must be owned (assigned, stored, returned). Which one applies follows from the position alone. A
view keeps the whole list borrowed for the duration, so the list cannot grow or shrink underneath it. At
run time it is a list header with capacity 0, which every code path treats as "buffer not owned".

## `match`

- `match x:` names refer to the fields of `x`, read-only. `x` stays borrowed while a case body runs if
  any name refers to a field that lives on the heap. Numbers and the like are copied on entry, so
  `match state:` may assign `state` in its cases.
- `match mut x:` names can be modified. `x` itself is inaccessible in the body.
- `match own x:` consumes `x`, and the names own the fields. Fields that are not named are dropped.

## Destructors

A type with `def drop(mut self)` is never copied implicitly, cannot be cloned, cannot be taken apart, and
its `drop` cannot be called by hand, so it runs exactly once. A moved value is not dropped by its old
owner. Panics and `exit` end the process without running destructors.

## Limits of the guarantee

- `unsafe extern def` functions are trusted.
- Recursion that exhausts the stack ends in a guard-page fault, not a panic message.
- The checker is tested, not proven. See [TESTING.md](TESTING.md) for what the tests cover.
