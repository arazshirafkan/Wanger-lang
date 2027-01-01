# The Wanger language specification

Version 0.3. This document describes the language that the compiler in this repository accepts. Where the two
disagree, one of them has a bug; please report it.

How to read it:

- Plain text and tables are **normative**: programs may rely on them, and a change is a change of the language.
- *Implementation note* describes the current compiler. Programs must not rely on it.
- *Experimental* marks normative rules that are likely to change.
- *Unsupported* lists what does not exist. Section 17 collects all of it.

The whole language is experimental: no version so far promises compatibility with the next. The ownership
rules are tested, not proven (see [docs/TESTING.md](docs/TESTING.md)).

The test suite compiles and runs every example that has a `main`. Examples marked as invalid are checked to be
rejected with the error code they name. Terms: a program is *rejected* if the compiler reports an error and
produces nothing. It *panics* if it stops at run time as described in section 11.

## 1. Lexical structure

Source files are UTF-8, smaller than 256 MiB, and by convention end in `.wr`.

**Lines and blocks.** A logical line ends at a line break, except inside `( )` and `[ ]`, where line breaks are
ignored. There is no other continuation and no `;`. Blocks are formed by indentation with spaces; a line that is
indented more than the previous one opens a block, and a later line must return to the exact indentation of an
enclosing block. Tabs in indentation are rejected. Blank lines and lines with only a comment do not count.

**Comments** start with `#` and end with the line.

**Names** match `[A-Za-z_][A-Za-z0-9_]*`. Other letters are only allowed in strings and comments.

**Reserved words**

```text
def struct const import unsafe extern return if elif else while for in parallel
break continue pass assert and or not True False mut own
```

`enum`, `interface`, `where`, `match` and `case` have a meaning only where the grammar expects them, and are
ordinary names elsewhere.

**Literals**

| Kind | Form |
|---|---|
| integer | `42`, `1_000`, `0xff`, `0b101`; at most 2^64 - 1 as written, and must fit the type it gets |
| float | `1.5`, `1e9`, `2.5e-3`; digits are required on both sides of the point |
| string | `"..."` or `'...'` on one line, with the escapes `\n \t \r \0 \\ \" \'` |
| formatted string | `f"..."` or `f'...'`: `{expr}` and, for floats, `{expr:.Nf}` with N up to 60; `{{` and `}}` are braces |
| other | `True`, `False` |

An expression inside an f-string cannot contain the quote character that delimits the string, and a `:` outside
brackets starts the format.

**Operators and punctuation**

```text
+ - * / // % +% -% *% & | ^ << >> == != < <= > >= = -> ( ) [ ] , : . ?
+= -= *= /= //= %= +%= -%= *%= &= |= ^= <<= >>=
```

## 2. Grammar

`{ x }` means any number of times, `[ x ]` optional, `a | b` alternatives. `NL`, `INDENT` and `DEDENT` come from
section 1. Quoted brackets are literal. Every comma-separated list may end with a comma.

```text
module     = { item }
item       = "import" NAME NL
           | "const" NAME "=" expr NL
           | function
           | "unsafe" "extern" signature NL
           | "struct" NAME [ tparams ] ":" NL INDENT { field NL | function } DEDENT
           | "enum" NAME [ tparams ] ":" NL INDENT { variant NL | function } DEDENT
           | "interface" NAME [ tparams ] [ "(" bound { "," bound } ")" ] ":" members
members    = "pass" NL | NL INDENT { signature NL | "pass" NL } DEDENT
function   = signature block
signature  = "def" NAME [ tparams ] "(" [ param { "," param } ] ")" [ "->" type ] [ where ]
where      = "where" NAME ":" bounds { "," NAME ":" bounds }
tparams    = "[" tparam { "," tparam } "]"
tparam     = NAME [ ":" bounds ]
bounds     = bound { "+" bound }
bound      = [ NAME "." ] NAME [ targs ]
param      = [ "mut" | "own" ] ( "self" | NAME ":" type )
field      = NAME ":" type [ "=" expr ]
variant    = NAME [ "(" field { "," field } ")" ]
type       = [ NAME "." ] NAME [ targs ]
targs      = "[" type { "," type } "]"

block      = ":" simple NL | ":" NL INDENT statement { statement } DEDENT
statement  = "if" expr block { "elif" expr block } [ "else" block ]
           | "while" expr block
           | "for" [ "mut" ] NAME "in" expr block
           | "parallel" "for" NAME "in" expr block
           | "match" [ "mut" | "own" ] expr ":" NL INDENT { case } DEDENT
           | simple NL
case       = "case" NAME [ "(" NAME { "," NAME } ")" ] block
simple     = "return" [ expr ] | "break" | "continue" | "pass" | "assert" expr
           | expr
           | expr ":" type "=" expr
           | expr ( "=" | "+=" | "-=" | ... ) expr

expr       = or [ "if" or "else" expr ]
or         = and { "or" and }
and        = not { "and" not }
not        = "not" not | binary [ ( "==" | "!=" | "<" | "<=" | ">" | ">=" | "in" | "not" "in" ) binary ]
binary     = unary { operator unary }
unary      = "-" unary | postfix
postfix    = atom { "." NAME | "?" | "[" expr "]" | "[" [ expr ] ":" [ expr ] "]" | [ targs ] "(" [ args ] ")" }
args       = arg { "," arg }
arg        = [ "mut" ] expr | NAME "=" expr
atom       = NAME | literal | "(" expr ")" | "[" [ expr { "," expr } ] "]"
           | "[" expr "for" NAME "in" or [ "if" or ] "]"
```

Binary operators associate to the left and bind, from loosest to tightest:
`|`, then `^`, `&`, `<< >>`, `+ - +% -%`, `* / // % *%`. All bind tighter than comparisons. Comparisons cannot be
chained. After a name, `[...]` directly followed by `(` is a list of type arguments.

Code nested more than 200 levels deep is rejected.

## 3. Modules, names and scopes

A program is the file given to the compiler and, transitively, the modules it imports. `import geometry` reads
`geometry.wr` in the directory of the main file and makes its declarations available as `geometry.name`. Modules
may import each other. An import is visible only in the module that states it.

Top-level names of a module share one name space and must be unique. Order does not matter. A module's own
declarations hide those of the standard library. These built-in functions cannot be redefined: `print`, `len`,
`range`, `str`, `int`, `float`, `byte`, `hash`, `panic`, `args`, `clock`, `abs`, `min`, `max`, `sqrt`, `sin`,
`cos`, `exp`, `log`, `pow`, `floor`, `float4`, `read_file`, `write_file`.

A constant is a literal, optionally negated. Execution starts at `def main()` of the main file. `main` takes no
parameters and returns nothing or a `Result`.

Every block opens a scope. A variable exists from the assignment that creates it to the end of that block, so a
variable always has a value. An assignment to an existing name, also in an enclosing block, changes that variable and
cannot change its type.

Fields and methods of standard library types whose name starts with `_` are not accessible. In other modules the
underscore is only a convention.

## 4. Types

| Type | Values | Copy |
|---|---|---|
| `int` | 64-bit two's complement integers, on every target | yes |
| `float` | IEEE 754 binary64 | yes |
| `bool` | `True`, `False` | yes |
| `byte` | 0 to 255 | yes |
| `float4` | four `float` | yes |
| `str` | a sequence of bytes, normally UTF-8 | no |
| `List[T]` | a growable sequence | no |
| struct | its fields | if all fields are and it has no `drop` |
| enum | one variant with its fields | likewise |

`Option[T]`, `Result[T, E]`, `Dict[K, V]`, `Set[T]`, `Error` and `ErrorKind` are declared in the standard library
([std/prelude.wr](std/prelude.wr)) with the means of the language. `Result[T]` means `Result[T, Error]`.
`None` is the empty `Option` and, as in `Result[None]`, the type of a success without a value.

Types are equal if they have the same name and equal type arguments. There is no subtyping.

**No implicit conversion**, with one exception: an integer literal (also negated) takes the type `float` or `byte`, or a
type parameter constrained by `Number`, if that is the type expected. As a `byte` it must fit; as a `float` it is
rounded to the nearest value.

**Recursive types.** A type cannot contain itself directly or through other structs. It can through a `List`.

**Structs** are created by calling the type with a value for each field: either all by position, or all by name in
the order of declaration. Fields with a default may be left out. Defaults are evaluated for every construction.

**Enums** are created as `Shape.Circle(1.0)` or `Shape.Empty`. For `Option` and `Result`, `Some`, `None`, `Ok` and `Err`
can be used without the type.

**Equality and order**

| Operators | Defined for |
|---|---|
| `==` `!=` | every type except `float4` itself; structs, enums and lists compare their contents |
| `<` | `int`, `float`, `byte`, `str`, and types with `def less(self, other: T) -> bool` where `T` is the type itself |
| `<=` `>` `>=` | `int`, `float`, `byte`, `str` |

Strings are compared by bytes, and a prefix is smaller. Floats compare as in IEEE 754, so NaN differs from itself.

## 5. Expressions

Operands are evaluated from left to right, with these exceptions:

- `and`, `or` and `a if c else b` evaluate only what they need. All conditions must be `bool`.
- An assignment evaluates the right side first, then the target.
- A method call evaluates its arguments first, then the receiver.

| Operators | Operands | Result |
|---|---|---|
| `+ - *` | two `int`, `float` or `float4` | the same type |
| `/` | two `float` or `float4` | the same type |
| `//` `%` | two `int` | rounds toward negative infinity; `a == (a // b) * b + a % b` |
| `+% -% *%` | two `int` | wraps modulo 2^64 |
| `& \| ^ << >>` | two `int` | `>>` keeps the sign; `<<` discards bits shifted out |
| `-x` | `int`, `float` | the same type |
| `+` | two `str` | a new string |
| `x in c` | a `List`, `Dict`, `Set`, or a type with a method `contains` | `bool` |
| `[x] * n` | a list with exactly one element, an `int` | `n` clones of the element, none if `n` is negative |

`xs[i]` is an element of a list, a byte of a string, or the value of a key in a `Dict`. Indices count from 0. Negative
constant indices are rejected. `xs[a:b]` and `s[a:b]` are the part from `a` up to but excluding `b`; missing bounds
mean the start and the end. Strings are indexed and sliced by byte, which can cut a character in half.

`[f(x) for x in xs if c]` builds a list. An empty list needs a known type: `xs: List[int] = []`.

`e?` takes the value out of a successful `Option` or `Result`. Otherwise the function returns the failure at once. The
function must return the same kind, with the same error type. It is not allowed inside `parallel for`.

**Calls.** The call repeats `mut` for a parameter declared `mut`: `f(mut xs)`. Method receivers need no mark. Functions
have no default or named arguments. Functions are not values.

**Conversions**

| Call | Meaning |
|---|---|
| `float(int)` | nearest value |
| `int(float)` | toward zero; saturates; NaN becomes 0 |
| `int(byte)`, `int(bool)` | the number, 0 or 1 |
| `byte(int)` | panics outside 0 to 255 |
| `int(str)`, `float(str)` | ignores surrounding white space; panics on anything else that is not a number |
| `str(x)` | the text that `print(x)` shows |

`min` and `max` of a NaN and a number give the number.

**Text form.** `print` accepts any values, writes them separated by spaces, and ends the line. Floats are written with the
fewest digits that read back as the same value and always look like floats (`1.0`, `1e+300`, `inf`, `nan`). Structs are
written `P(x=1)`, enums `Circle(radius=1.0)`, lists `[1, 2]`. Strings inside other values are in quotes, without escapes.

## 6. Statements

| Statement | Rules |
|---|---|
| `x = e` | creates `x` or assigns to it |
| `x: T = e` | creates `x`; `e` is checked against `T` |
| `x op= e` | evaluates the place `x` once; `+=` on strings appends in place |
| `if`, `while` | the condition must be `bool` |
| `for x in xs` | `x` is a read-only view of each element; `xs` cannot be changed in the loop |
| `for mut x in xs` | `x` stands for the element itself |
| `for i in range(a, b, step)` | the bounds are evaluated once; `step` is a nonzero integer literal; `i` cannot be assigned |
| `for k in d` | keys of a `Dict` or elements of a `Set` |
| `for x in it` | calls `def next(mut self) -> Option[T]` until it returns `None`; takes ownership of `it` |
| `return e` | every path of a function with a result type must return |
| `assert e` | panics if `e` is false, in every build mode |

An expression statement must be a call or `?`. Ignoring a `Result` is a warning.

**`match`** selects by the variant of an enum. Every variant must be handled or `case _:` be present (E08), and cases that
can never run are rejected. Names in a case stand for the fields in order; `_` skips one. `match x` gives read access,
`match mut x` write access, `match own x` takes `x` apart. A type with `drop` cannot be taken apart.

*Unsupported*: matching on numbers or strings, nested patterns, guards, `else` after loops.

## 7. Generics

Functions, structs and enums can have type parameters. A generic declaration is compiled once for each distinct set of
type arguments (*specialization*). Values of generic types are not boxed, and calls are direct.

Methods use the type parameters of their type and cannot add their own.

**Inference.** Type arguments can be written: `f[int](x)`. Otherwise they are determined, in this order, by

1. the type arguments of the receiver, for methods;
2. the types of the arguments, from left to right, where a parameter found earlier already guides later arguments.
   Arguments without a type of their own (number literals, `[]`, `None`, `Ok(x)` and the like) first consult item 3;
3. the type expected from the context, such as the annotation of a variable. When constructing a generic struct or enum,
   this comes before the arguments;
4. the constraints: for `T: Into[U]` with `T` known, `U` follows from the methods of `T`.

If a parameter remains unknown, the call is rejected. Inference looks at one call at a time; later uses of a variable do
not influence its type.

**Limits.** Type arguments nested more than 24 levels deep are rejected, which also stops functions that would need
endlessly many specializations.

**What is checked when**

| Declaration | The body is checked |
|---|---|
| states at least one constraint (its own, or the constraints of its type) | once, for unknown types of which only the constraints are known, whether it is used or not |
| states none | for each specialization that is used |

An error in the second kind is reported in the body, followed by the chain of uses that led there.
*Experimental*: a later version may check all generic declarations by themselves.

```python
# No constraint: `+` is checked for each type that `double` is used with.
def double[T](x: T) -> T:
    return x + x

def main():
    print(double(4), double("ab"))
```

## 8. Interfaces and constraints

An interface names a set of types: those that have certain methods.

```python
interface Shape:
    def area(self) -> float

interface Labeled:
    def label(self) -> str

# Everything that satisfies both, and can be cloned.
interface Figure(Shape, Labeled, Clone): pass

struct Square:
    side: float

    def area(self) -> float:
        return self.side * self.side

    def label(self) -> str:
        return "square"

def describe[T: Figure](x: T) -> str:
    return f"{x.label()} {x.area()}"

def largest[T: Shape + Clone](xs: List[T]) -> Option[T]:
    if len(xs) == 0:
        return None
    best = 0
    for i in range(1, len(xs)):
        if xs[best].area() < xs[i].area():
            best = i
    return Some(xs[best].clone())

def main():
    print(largest([Square(1.0), Square(3.0)]))
    print(describe(Square(2.0)))
```

### 8.1 Declaration

- An interface contains method signatures without bodies. Each takes `self`, `mut self` or `own self` first.
- `Self` stands for the type that satisfies the interface. It is available only in interfaces.
- `interface A(B, C[int])` includes `B` and `C[int]`: a type satisfies `A` if it satisfies both and has the methods
  listed in `A`. An interface cannot include itself, directly or indirectly.
- An interface can have type parameters. They cannot have constraints.
- Methods cannot have type parameters or constraints, and `drop` cannot be required.
- An interface is not a type. It cannot be the type of a variable, field or parameter.

### 8.2 Satisfaction

Satisfaction is *structural*: nothing declares that a type satisfies an interface. A struct or enum satisfies an
interface if, for each method required, it has a method of that name with

- the same number of parameters, each with the same mode (read, `mut`, `own`) and the same type,
- the same result type, and
- constraints of its own (`where`) that are met.

Parameter names do not matter. Types must be identical once type parameters and `Self` are replaced.

The built-in types, `List` among them, satisfy only interfaces that require no methods: the built-in interfaces below
and those composed of them.

A type has at most one method of each name. Therefore a type satisfies an interface in at most one way, conflicting
implementations cannot be written, and adding an import never changes the meaning of a program.

### 8.3 Built-in interfaces

These stand for operations of the language. The compiler decides which types satisfy them.

| Interface | Allows | Satisfied by |
|---|---|---|
| `Equal` | `==`, `!=` | all types except `float4` |
| `Order` | `<` | `int`, `float`, `byte`, `str`, types with a proper `less` |
| `Hash` | `hash(x)`, keys of `Dict`, elements of `Set`; includes `Equal` | types that contain no `float` or `float4` |
| `Clone` | `x.clone()` | types that contain no type with `drop`; a method `clone`, if declared, must be `def clone(self) -> T` |
| `Copy` | assigning without moving; includes `Clone` | the types marked "Copy" in section 4 |
| `Number` | `+ - *`, `-x`, all comparisons, `abs`, `min`, `max`, `float(x)`, integer literals; includes `Equal`, `Order`, `Copy` | `int`, `float` |

`Context`, used by `Result.context`, is an ordinary interface of the standard library. A module that declares an interface
with one of these names uses its own.

`Order` does not include `Equal`, and nothing checks that `less` is a consistent order. If it is not, `sort` gives
some permutation of the list or panics; memory safety is not affected.

### 8.4 Constraints

`T: A + B` after a type parameter, or `where T: A + B` at the end of a signature, requires that `T` satisfy `A` and `B`.
Both forms can be combined and mean the same. In a method, `where` can constrain the parameters of the type; the method
then exists only for types that meet the constraint, while the type itself can be used with others:

```python
struct Box[T]:
    value: T

    def copy_out(self) -> T where T: Clone:
        return self.value.clone()

    def less(self, other: Box[T]) -> bool where T: Order:
        return self.value < other.value

def main():
    xs = [Box(3), Box(1)]     # Box[int] satisfies Order because int does
    xs.sort()
    print(xs, xs[0].copy_out())
```

A constraint may mention other type parameters, also its own: `T: Into[U]`, `T: Comparable[T]`.

```python
interface Into[U]:
    def convert(self) -> U

struct Celsius:
    degrees: float

    def convert(self) -> str:
        return f"{self.degrees:.1f} C"

def convert_all[T: Into[U], U](xs: List[T]) -> List[U]:
    return [x.convert() for x in xs]

def main():
    print(convert_all([Celsius(20.0), Celsius(21.5)]))
```

Constraints on one parameter that require methods of the same name with different signatures are rejected where they
are stated, since no type can meet them.

### 8.5 Checking a use

When type arguments are known, every constraint is checked before the function, method or type is specialized. A violation
is error **E09**, located at the use. The message names the type, the interface, and what is missing.

```python invalid E09
struct Point:
    x: int

def main():
    ps = [Point(2), Point(1)]
    ps.sort()
```

For recursive types, a question that arises while it is being answered is assumed to hold. So `Tree[T]` satisfies an
interface if nothing but the recursion itself stands in the way.

### 8.6 Checking a body

In a declaration with constraints, a type parameter `T` is treated as a type of its own, different from every other type:

- Its methods are those of its constraints. Operators work as far as a built-in interface allows them.
- Without `Copy` or `Number`, values of `T` move. Without `Clone`, they cannot be cloned, and slices and `[x] * n` cannot
  copy them.
- Any value can be printed and formatted, moved, and stored in lists and other types.

```python invalid cannot apply `<`
def smaller[T: Equal](a: T, b: T) -> bool:
    return a < b

def main():
    print("rejected although `smaller` is never called")
```

If a definition is accepted, all its specializations with types that satisfy the constraints are accepted.
*Implementation note*: this property is tested with random definitions, not proven.

*Unsupported*: interface values and dynamic dispatch, default methods, associated types, methods for built-in or foreign
types, alternatives ("`A` or `B`") and negative constraints.

## 9. Ownership and borrowing

Every value has one owner: a variable, a field, an element, or the expression that produced it.

**Moves.** Assigning, returning, storing or passing a value to an `own` parameter moves it, unless its type is copied. A
moved variable cannot be used (E01) until it is assigned again. If a move happens on only some paths, the variable counts as
moved afterwards. Values cannot be moved out of variables that are borrowed (E03), nor out of lists or of structs reached
through a borrow (E04). `x.clone()` makes a deep copy.

**Parameters**

| Declared | Caller | Callee |
|---|---|---|
| `x: T` | keeps the value | may read |
| `mut x: T` | passes a variable, field or element with `mut` | may read and modify |
| `own x: T` | gives the value up | owns it and may modify it |

**Borrows** are not values. They exist for the duration of a call, a loop over a list, or a `match`, and cannot be stored or
returned. While a borrow exists:

- what is borrowed for reading cannot be modified, moved or borrowed for writing (E05);
- what is borrowed for writing cannot be accessed any other way (E05).

Two borrows overlap if one place contains the other. Different fields of a struct do not overlap. Different elements of a
list do, whatever the indices.

While the arguments of a call are evaluated, a place passed as `mut` can still be read by the others, if nothing of that
read remains when the call begins. So `f(mut xs, len(xs))` is valid and `f(mut xs, xs)` is not.

**Views.** `xs[a:b]` and `s[a:b]` borrow the original without copying if they are only read, and are copies if they are
stored, returned or passed to `own`.

```python
def rename(mut names: List[str], own name: str):
    names[0] = name

def main():
    a = ["x", "y"]
    b = a.clone()
    rename(mut a, "z")
    c = a                # moves
    print(b, c, len(c[1:]))
```

```python invalid E01
def main():
    a = ["x"]
    b = a
    print(a, b)
```

[docs/OWNERSHIP.md](docs/OWNERSHIP.md) gives reasons and examples.

## 10. Memory management

Memory is released at fixed points; there is no garbage collector. A value is dropped

- at the end of the block of its variable, variables in reverse order of creation;
- when its variable, field or element is assigned a new value;
- at the end of the statement, if it was never stored. Arguments are dropped last to first.

A moved value is dropped by its new owner only. Fields and elements are dropped in order, after the `drop` method of the
struct itself.

`def drop(mut self):` in a struct or enum runs exactly once for each value, when it is dropped. It cannot be called, and the
type can be neither copied nor cloned. A panic or `exit` ends the process without dropping anything.

If memory is exhausted, the program panics. *Implementation note*: lists and strings grow geometrically. Whether the
operating system reports exhaustion at all depends on its configuration.

## 11. Errors and panics

Expected failures are `Result` values, handled with `match`, `?` and the methods of `Result`. There are no exceptions.

A **panic** writes `panic: message` and the source position to standard error, flushes standard output, and ends the process
with status 101. It cannot be caught. `.unwrap()` and `.expect("text")` panic on a failure.

If `main` returns an `Err`, the error goes to standard error and the status is 1.

The following are checked in every build mode, with no way to turn them off:

| Situation | Result |
|---|---|
| `+ - *`, `-x`, `abs` or `//` exceeds `int` | panic |
| `//` or `%` by zero | panic |
| shift by less than 0 or more than 63 | panic |
| index or slice outside a list or string | panic |
| `pop` from an empty list, missing key in `d[k]` | panic |
| `+% -% *%` exceeds `int` | wraps |
| `float` overflow or division by zero | infinity or NaN, as in IEEE 754 |

*Implementation note*: checks in loops may be made before the loop. A program cannot observe this except by its speed.
A failing check never makes a program panic earlier or later than written.

## 12. Collections

| Type | Properties |
|---|---|
| `List[T]` | elements inline and contiguous; `append` and `pop` at the end in amortized constant time |
| `Dict[K: Hash, V]` | average constant time; iterates in insertion order until something is removed; removing moves the last entry into the gap |
| `Set[T: Hash]` | like the keys of a `Dict` |

`List.sort` needs `T: Order`, takes O(n log n) in the worst case and is not stable. `index` and `contains` need `T: Equal`, and
`extend` needs `T: Clone`. `Dict.get`, `get_or` and `values` need `V: Clone`; `keys` needs `K: Clone`.

`hash(x)` is equal for equal values within one run and differs between runs.

All methods are listed in [docs/LANGUAGE.md](docs/LANGUAGE.md#standard-library).

## 13. Parallel execution

`parallel for i in range(a, b)` runs the iterations on several threads, in no particular order, and waits for all. The body
may read variables declared outside. It may change them in two ways only (E06):

- `xs[i] = e`, or a field of `xs[i]`, where `i` is the loop variable itself. The body can then access `xs` only at `[i]`.
- `t += e` on an `int` or `float`, if the body uses `t` in no other way.

Outer values cannot be moved, and the body cannot contain `break`, `return` or `?` that leaves the loop.

The result does not depend on the number of threads. For `float`, this includes the rounding of sums, which can differ from
that of an ordinary loop. A nested `parallel for` runs on the thread of its iteration. If several iterations panic, one of the
messages is shown.

The environment variable `WANGER_THREADS` sets the number of threads. The default is the number of processors.

*Unsupported*: threads, tasks, locks, atomics, channels, `async`.

## 14. Runtime behavior

- `print` is buffered. Output is written when the buffer is full, by `flush()`, and at the end of the process, panics included.
- `args()` gives the command-line arguments without the program name.
- Recursion is limited by the stack. Exhausting it ends the process with a signal; it does not corrupt memory.
- Files read as `str` are not checked to be UTF-8.

## 15. Foreign functions

`unsafe extern def name(...) -> T` declares a function with the C calling convention. It cannot be generic.

| Wanger | C |
|---|---|
| `int` | `int64_t` |
| `float` | `double` |
| `byte` | `uint8_t` |
| `bool` | `bool` |
| `str` (reading only) | pointer to the runtime's string structure. *Experimental*: layout not guaranteed |

Results are `int`, `float`, `byte`, `bool` or nothing. The compiler trusts the declaration. The behavior is **undefined** if it
does not match the C function, or if that function breaks the rules of C, writes to memory it was passed, or is not
thread-safe and is called in `parallel for`. Pass `--link` to name a library.

*Unsupported*: callbacks, structs, lists, pointers, variadic functions, exporting functions to C.

```python
unsafe extern def cbrt(x: float) -> float

def main():
    print(cbrt(27.0))
```

## 16. Targets

Tested by CI: Linux x86-64 and ARM64, macOS ARM64, Windows x86-64, and WebAssembly (`wasm32-wasi`). Language rules are the same
everywhere. Differences:

| | |
|---|---|
| WebAssembly | `parallel for` runs on one thread with the same results; the TCP functions return errors |
| Math functions | `sin`, `exp`, `pow` and others come from the C library and can differ in the last digit |
| Error texts | messages from the operating system differ; `ErrorKind` does not |
| `--native` | the program may not start on another processor |

Floating-point arithmetic is never reordered or fused into different results. Other targets may work but are not supported.

## 17. Undefined and unsupported

**Undefined behavior** can arise only from `unsafe extern def` (section 15). Any other program that compiles and then corrupts
memory or has a data race shows a bug in the compiler.

**Unspecified**: the order of parallel iterations; the value of `hash`; the order of equal elements after `sort`; the text of
messages.

**Unsupported**, besides what the sections above name: functions as values, closures, generators, tuples, exceptions, classes
with inheritance, default and named arguments of functions, global variables, operator overloading other than `less`, `in`
and `len`, other integer and float sizes, reflection, macros, debug information, packages.
