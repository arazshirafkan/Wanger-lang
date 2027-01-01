# Language guide (0.3)

Source files end in `.wr` and use spaces for indentation. Execution starts at `def main():`. The test suite
runs every example below that has a `main`. The exact rules are in [SPECIFICATION.md](../SPECIFICATION.md).

## Types

| Type | Meaning | Copied or moved |
|---|---|---|
| `int` | 64-bit signed | copied |
| `float` | 64-bit IEEE | copied |
| `bool`, `byte` | 8 bits | copied |
| `float4` | four-lane SIMD vector | copied |
| `str` | UTF-8 text, indexed by byte | moved |
| `List[T]` | growable array, elements stored inline | moved |
| `Option[T]`, `Result[T]` | maybe a value; a value or an error | as their contents |
| `Dict[K, V]`, `Set[T]` | hash tables, in insertion order until something is removed | moved |
| structs, enums | fields stored inline | copied if every field is, else moved |

Nothing converts implicitly, except that an integer literal may be used where a `float` or `byte` is
expected.

## Declarations

```python
import geometry                 # geometry.wr next to this file; use as geometry.dist(...)

const LIMIT = 100               # literals only

struct Account:
    owner: str
    cents: int

    def show(self) -> str:      # self, mut self or own self
        return f"{self.owner}: {float(self.cents) / 100:.2f}"

    def deposit(mut self, n: int):
        self.cents += n

def total(accounts: List[Account]) -> int:
    t = 0
    for a in accounts:
        t += a.cents
    return t

unsafe extern def cbrt(x: float) -> float    # C function; scalars only
```

In C functions, `int` is `int64_t`, `float` is `double`, `byte` is `uint8_t` and `bool` is `bool`. The
compiler cannot check that the signature is right.

Signatures state their types; everything inside a function is inferred. An empty list needs an
annotation: `xs: List[int] = []`.

## Generics

Functions, structs and enums can have type parameters. Each use is compiled separately for its types, so
there is no boxing and no dynamic dispatch. Type arguments are inferred, or given as `Stack[int]()`.

```python
struct Stack[T]:
    items: List[T] = []

    def push(mut self, own x: T):
        self.items.append(x)

def largest[T](xs: List[T]) -> Option[T]:
    if len(xs) == 0:
        return None
    best = 0
    for i in range(1, len(xs)):
        if xs[best] < xs[i]:
            best = i
    return Some(xs[best].clone())

def main():
    s: Stack[str] = Stack()
    s.push("pear")
    s.push("zebra")
    print(largest(s.items).unwrap(), largest([2.5, 1.5]))
```

### Constraints

`[T: Order + Clone]` states what a type must support. Callers are then checked against the signature, and errors point at
the call instead of into the body. The body is checked once by itself, even if nobody uses it.

| Constraint | Allows | Types |
|---|---|---|
| `Equal` | `==` | all except `float4` |
| `Order` | `<` | numbers, `byte`, `str`, types with `def less(self, other: T) -> bool` (`T` is the type itself) |
| `Hash` | `hash`, keys of `Dict` and `Set` | all without floats inside |
| `Clone` | `.clone()` | all without a `drop` type inside |
| `Copy` | using a value after assigning it | numbers and types made only of them |
| `Number` | `+ - *`, comparisons, `0`, `abs`, `min`, `max` | `int`, `float` |

Declare your own with `interface`. A type satisfies it by having the methods; there is nothing to register.

```python
interface Account:
    def balance(self) -> int
    def deposit(mut self, cents: int)

interface Ranked(Account, Clone): pass      # both, and clonable

struct Savings:
    owner: str
    cents: int

    def balance(self) -> int:
        return self.cents

    def deposit(mut self, cents: int):
        self.cents += cents

def pay_interest[A: Account](mut accounts: List[A], percent: int):
    for mut a in accounts:
        a.deposit(a.balance() * percent // 100)

def richest[A: Ranked](accounts: List[A]) -> Option[A]:
    best: Option[A] = None
    most = -1
    for a in accounts:
        if a.balance() > most:
            most = a.balance()
            best = Some(a.clone())
    return best

def sum_of[T: Number](xs: List[T]) -> T:
    total: T = 0
    for x in xs:
        total += x
    return total

def main():
    accounts = [Savings("Ada", 1000), Savings("Bo", 2500)]
    pay_interest(mut accounts, 10)
    print(richest(accounts), sum_of([1, 2, 3]), sum_of([0.5, 0.25]))
```

A wrong call is reported where it is made:

```python invalid E09
interface Shape:
    def area(self) -> float

def total[T: Shape](xs: List[T]) -> float:
    t = 0.0
    for x in xs:
        t += x.area()
    return t

def main():
    print(total([1, 2]))
```

`where` puts a constraint on a single method, so that the type can also be used without it:
`def copy_out(self) -> T where T: Clone:`. Interfaces can have type parameters: `T: Into[U]`. A complete program is
[examples/inventory.wr](../examples/inventory.wr).

Without any constraint, a generic body is checked for the types it is used with, as in C++ templates, and errors show
the chain of uses. Prefer constraints for anything others call.

## Enums and `match`

```python
enum Shape:
    Circle(radius: float)
    Rect(w: float, h: float)
    Empty

def area(s: Shape) -> float:
    match s:
        case Circle(r):
            return 3.14159 * r * r
        case Rect(w, h):
            return w * h
        case Empty:
            return 0.0

def main():
    for s in [Shape.Circle(1.0), Shape.Rect(2.0, 3.0), Shape.Empty]:
        print(f"{s} has area {area(s):.2f}")
```

Every variant must be handled, or `case _:` written. `match x` gives read access to the contents,
`match mut x` allows changing them, and `match own x` takes them out.

## Errors

| Kind | Mechanism | Examples |
|---|---|---|
| The outside world did something expected | `Result`, checked at compile time | missing file, refused connection, malformed input |
| The program is wrong | panic: message, location, exit status 101 | index out of range, overflow, failed `assert` |

```python
def read_port(path: str) -> Result[int]:
    text = read_text(path)?                         # on Err, return it from this function
    port = parse_int(text.trim()).context("port")?  # put "port: " in front of the message
    if port < 1 or port > 65535:
        return Err(Error(f"port {port} is out of range", ErrorKind.InvalidInput))
    return Ok(port)

def main():
    match read_port("/no/such/file"):
        case Ok(port):
            print(port)
        case Err(e):
            print("using the default port:", e.kind)
```

- `Result[T]` means `Result[T, Error]`. An `Error` has a `message` and a `kind`. Any other type can be used
  as the second argument.
- `?` works on `Result` and on `Option`, in a function that returns the same kind. It is the only way an
  error leaves a function early, and it is visible at the call.
- Ignoring a `Result` is a warning.
- `.unwrap()` and `.expect("why")` panic on an error. Also: `unwrap_or`, `is_ok`, `is_err`, `ok`, `err`;
  for `Option`: `is_some`, `is_none`, `ok_or("message")`.
- `def main() -> Result[None]:` prints an error to standard error and exits with status 1.
- A `Result` is an ordinary value: no exceptions, no unwinding, no allocation unless there is an error.

## Ownership

```python
a = ["x"]
b = a              # moves; using `a` afterwards is a compile error
c = b.clone()      # deep copy

def read(xs: List[str]): ...        # borrows, cannot modify
def edit(mut xs: List[str]): ...    # call as edit(mut b)
def keep(own xs: List[str]): ...    # keep(b) moves b
```

`xs[a:b]` and `s[a:b]` are views without copying when only read, and copies when stored or returned.

A struct may define `def drop(mut self):`, which runs exactly once when the value's life ends. Such a type
cannot be cloned. [OWNERSHIP.md](OWNERSHIP.md) explains the rules, and `wanger explain E05` one error.

Method calls borrow the receiver without extra syntax: `b.append("y")`.

## Statements

`if`/`elif`/`else`, `while`, `for`, `break`, `continue`, `return`, `pass`, `assert`. A single simple
statement may follow the colon on the same line.

```python
for i in range(10): ...          # range(end), range(start, end), range(start, end, literal_step)
for x in xs: ...                 # x is a read-only view of each element
for mut x in xs: x += 1          # modifies elements in place
for key in d: ...                # the keys of a Dict, or the elements of a Set
for x in it: ...                 # any struct with `def next(mut self) -> Option[T]`
parallel for i in range(n): ...  # see below
```

`parallel for` runs iterations on all cores (`WANGER_THREADS` overrides the count). The body may write only
to `xs[i]` at the loop variable and add to numeric accumulators with `+=`.

## Expressions

| | |
|---|---|
| Arithmetic | `+ - *`, `/` (float), `//` and `%` (int, floor), `-x` |
| Wrapping | `+% -% *%` |
| Bits (int) | `& \| ^ << >>` |
| Logic | `and or not`, comparisons, `a if c else b` |
| Lists | `[1, 2]`, `[0] * n`, `[f(x) for x in xs if x > 0]` |
| Strings | `"..."`, `'...'`, `f"{x:.2f}"`, `+`, `+=`, comparisons |

Operands are evaluated left to right, with two exceptions: assignments evaluate the right side before the
target, and method calls evaluate arguments before the receiver.

## Built-ins

- Conversion: `str`, `int`, `float`, `byte`. `int(float)` truncates and saturates; NaN becomes 0.
  `int("...")` panics on malformed text; use `parse_int` for input.
- Math: `sqrt sin cos exp log pow floor abs min max`
- `len`, `hash(x)` (differs between runs), `panic(message)`, `args() -> List[str]`, `clock() -> float`
- `print` (buffered), `read_file(path) -> str` and `write_file(path, text)`, which panic on errors
- List: `append pop clear swap(i, j) clone`; `List[float]`: `load4(i) store4(i, v)`
- `str`: `slice(start, end) find(text) split(sep) clone`; `s[i]` is a `byte`
- `float4`: `float4(x)`, `float4(a, b, c, d)`, `+ - * /`, `.sum()`

## Standard library

Written in Wanger ([std/prelude.wr](../std/prelude.wr)) and always available. Unused parts are not compiled
into the program.

- Files and console: `read_text write_text append_text remove_file` (all return `Result`),
  `read_line() -> Result[Option[str]]`, `eprint`, `flush`, `exit(code)`, `env(name) -> Option[str]`
- Parsing: `parse_int`, `parse_float`, returning `Result`
- `str`: `push contains starts_with ends_with trim upper lower replace repeat join lines words`.
  `upper` and `lower` change ASCII letters only.
- List: `index contains reverse insert remove extend sort`. `sort` is not stable.
- `Dict[K, V]`: `d[k]`, `d[k] = v`, `k in d`, `len`, `get get_or set remove clear keys values`.
  Reading a missing key with `d[k]` panics; `get` returns an `Option`.
- `Set[T]`: `add remove clear to_list`, `x in s`, `len`
- TCP: `tcp_connect(host, port)`, `tcp_listen(host, port)`, `listener.accept()`, `listener.port()`,
  `conn.read(max)`, `conn.write(text)`, `conn.set_timeout(seconds)`. Blocking, no TLS. `read` returns `""`
  when the other side has closed the connection. WebAssembly has no sockets, so these return errors there.

```python
def main():
    counts: Dict[str, int] = Dict()
    for word in "the cat and the dog".words():
        counts[word.clone()] = counts.get_or(word, 0) + 1
    print(counts["the"], "cat" in counts, len(counts))
```

Hashes use a random seed per process, and strings SipHash-1-3, so that input cannot be crafted to make a
table slow.

Longer programs are in [examples](../examples).

## Tests

`wanger test file.wr` runs every top-level `def test_something():`. It stops at the first failing `assert`.

## Formatting

`wanger fmt` fixes spacing and indentation in place. It keeps line breaks and comments, and never changes
tokens. `wanger fmt --check` only reports.
