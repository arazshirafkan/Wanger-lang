# Generic constraints: design and trade-offs

Written before the implementation in 0.3. [SPECIFICATION.md](../SPECIFICATION.md) has the resulting rules.

## The problem in 0.2

A generic body was only checked for the types it was used with, like a C++ template:

- `xs.sort()` on a type without an order produced a list of errors inside the standard library. None of
  them mentioned the line the programmer wrote.
- A generic function that nobody called was not checked at all.
- A signature did not say what it needed, so changing a body could break callers silently.

## Alternatives

| Mechanism | For | Against | Decision |
|---|---|---|---|
| Nominal traits with `impl` blocks (Rust) | explicit conformance; can extend foreign types | coherence and orphan rules, overlapping implementations, a second way to define methods | rejected |
| Type classes with implicit instances (Haskell, Scala) | most expressive | resolution by search, ambiguity, hard errors | rejected |
| Arbitrary expressions as requirements (C++ concepts) | fits templates exactly | the body still cannot be checked on its own | rejected |
| **Structural interfaces** (Go, Python's `Protocol`) | no new relation between types and interfaces, so nothing can conflict; Wanger already works this way for `less`, `len`, `next`, `contains` | a type may satisfy an interface by accident; foreign types cannot be extended | **chosen** |

A struct has at most one method of a given name, so the question "how does `T` implement `I`?" has at most
one answer. There is no coherence problem to solve and no overload resolution.

## Decisions

1. **`interface` lists method signatures.** A struct or enum satisfies it if it has those methods, with
   exactly the same parameter kinds (`mut`, `own`), types and result.
2. **Operators of built-in types need built-in constraints**: `Equal`, `Order`, `Hash`, `Clone`, `Copy`,
   `Number`. `int` has no methods, and giving it some just for this purpose would add a second spelling for
   `<` and `+`. The set is closed, and the compiler knows which types belong to each.
3. **Interfaces compose by listing others**: `interface Key(Hash, Order): pass`. Composition is a conjunction
   only. There is no "or" and no negation, which keeps checking linear.
4. **Interfaces can have type parameters**: `T: Into[U]` relates two type parameters. `U` is inferred from
   the method of `T` if nothing else determines it.
5. **Constrained code is checked at its definition.** If a declaration states any constraint, its body is
   checked once with every type parameter unknown except for its constraints. Callers then only need their
   types checked against the constraints, so errors are reported at the call.
6. **Unconstrained generics stay as they were**, checked per use. Requiring constraints everywhere would
   have broken existing programs. The cost is two regimes; errors in unconstrained code now show the whole
   chain of uses up to the program.
7. **`where` on methods** states a requirement only that method has. `Dict[K, V]` can hold connections,
   which cannot be cloned; only `get` needs `V: Clone`.
8. **No interface values.** An interface is not a type, so there is no dynamic dispatch and no boxing.
   Constraints disappear in code generation; the specialized code is the same as without them.

## Consequences accepted

- Accidental conformance. Method names with a clear meaning and exact signatures make it unlikely.
- A type from another module that lacks a method must be wrapped in a struct.
- Built-in types satisfy only interfaces without methods of their own.
- `Number` covers `int` and `float` with `+ - *`, comparisons and integer literals. Division is missing
  because it means different things for the two.
- With unknown `T`, values are assumed not to be copyable unless `Copy` or `Number` is stated, so some
  bodies that would work for `int` need `.clone()` and `T: Clone`.

## Left for later

Default methods, constraints on the parameters of an interface itself, associated types, methods with type
parameters of their own, and interface methods for built-in types.
