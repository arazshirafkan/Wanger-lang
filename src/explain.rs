//! Longer descriptions of the errors that carry a code, for `wanger explain`.

pub fn text(code: &str) -> Option<&'static str> {
    Some(match code.to_uppercase().as_str() {
        "E01" => "\
E01: use after move

Every value has one owner. Passing a list, string or other heap value to an
`own` parameter, storing it, or returning it gives it to a new owner, who frees
it when done. The old variable can no longer be used.

    names = [\"a\"]
    consume(names)      # def consume(own xs: List[str])
    print(names)        # error: may already be freed

Fix: pass `names.clone()` if both need it, or take the parameter without `own`
if the function only reads.",
        "E02" => "\
E02: moved in a previous iteration

    for i in range(3):
        consume(names)  # the first iteration gives `names` away

Fix: move after the loop, pass `names.clone()`, or assign a new value to the
variable before the iteration ends.",
        "E03" => "\
E03: moving something borrowed

A parameter without `own`, a loop variable over a list, and a name bound by
`match` refer to a value owned by someone else, who will free it.

Fix: declare the parameter `own`, use `match own`, or `.clone()` the value.",
        "E04" => "\
E04: moving out of a list or struct

    first = names[0]    # error: names would be left with a hole

Fix: `names[0].clone()` to copy, `names.remove(0)` or `names.pop()` to take the
element out, or `names.swap(i, j)` to exchange two.",
        "E05" => "\
E05: conflicting access

While something is being modified nobody else may use it, and while it is
borrowed for reading nobody may modify it. Otherwise the change could free
memory that is still in use.

    for x in xs:
        xs.append(x)    # may reallocate the list being iterated

Fix: finish one use before starting the other, for example by computing a value
into a variable first. Arguments such as `f(mut xs, len(xs))` are fine, because
the read is over before the call starts.",
        "E06" => "\
E06: data race in `parallel for`

Iterations run at the same time. They may read shared variables freely, but may
only write `xs[i]`, where `i` is the loop variable, or accumulate a number with
`total += ...`.

Fix: write results to `out[i]` and combine them after the loop.",
        "E07" => "\
E07: cloning a resource

A type with a `drop` method stands for something that must be released exactly
once, such as a connection. Two copies would release it twice.

Fix: move the value, or pass it by reference (a parameter without `own`).",
        "E08" => "\
E08: `match` is not exhaustive

Every variant must be handled, so that adding a variant points out all places
that need to change.

Fix: add the missing cases, or `case _:` for everything else.",
        "E09" => "\
E09: a type does not satisfy a constraint

    def largest[T: Order + Clone](xs: List[T]) -> T

can only be used with types that have an order and can be cloned. The message
says what the type is missing. Types satisfy interfaces by having the methods,
with exactly the same signatures; there is nothing else to declare.

Fix: add the method to the type, or use another type. Inside a generic function,
add the constraint to its own type parameter.",
        _ => return None,
    })
}
