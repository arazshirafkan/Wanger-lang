# Language reference (0.1)

Source files end in `.wr` and use spaces for indentation. Execution starts at `def main():`.

## Types

| Type | Meaning | Copied or moved |
|---|---|---|
| `int` | 64-bit signed | copied |
| `float` | 64-bit IEEE | copied |
| `bool`, `byte` | 8 bits | copied |
| `float4` | four-lane SIMD vector | copied |
| `str` | UTF-8 text, indexed by byte | moved |
| `List[T]` | growable array, elements stored inline | moved |
| structs | fields stored inline | copied if every field is, else moved |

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

Signatures state their types; everything inside a function is inferred. An empty list needs an
annotation: `xs: List[int] = []`.

## Ownership

```python
a = ["x"]
b = a              # moves; using `a` afterwards is a compile error
c = b.clone()      # deep copy

def read(xs: List[str]): ...        # borrows, cannot modify
def edit(mut xs: List[str]): ...    # call as edit(mut b)
def keep(own xs: List[str]): ...    # keep(b) moves b
```

Method calls borrow the receiver without extra syntax: `b.append("y")`.

## Statements

`if`/`elif`/`else`, `while`, `for`, `break`, `continue`, `return`, `pass`, `assert`. A single simple
statement may follow the colon on the same line.

```python
for i in range(10): ...          # range(end), range(start, end), range(start, end, literal_step)
for x in xs: ...                 # x is a read-only view of each element
for mut x in xs: x += 1          # modifies elements in place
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
- Math: `sqrt sin cos exp log pow floor abs min max`
- I/O: `print`, `read_file(path) -> str`, `write_file(path, text)`, `args() -> List[str]`, `clock() -> float`
- `len(list or str)`
- List: `append pop clear swap(i, j) clone`; `List[float]`: `load4(i) store4(i, v)`
- `str`: `slice(start, end) find(text) split(sep) clone`; `s[i]` is a `byte`
- `float4`: `float4(x)`, `float4(a, b, c, d)`, `+ - * /`, `.sum()`

I/O errors panic in 0.1.

## Tests

`wanger test file.wr` runs every top-level `def test_something():`. It stops at the first failing `assert`.
