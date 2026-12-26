# NEXA Standard Library

Milestone 9 Stage 1. The standard library is written in NEXA
(`std/*.nx` in the repository, embedded in the `nexa-driver` crate)
on top of compiler intrinsics, and every function listed here works
on **both** targets — the bytecode VM and the native LLVM backend —
verified by differential tests.

```nexa
module main;

use std::strings;
use std::io::println;

fn main() -> i32 {
    println(&strings::to_upper(&"hello"));
    return 0;
}
```

Import forms: `use std::strings;` then `strings::len(..)`,
`use std::strings::len;` then `len(..)`,
`use std::strings::len as length;`, or `use std;` then
`std::strings::len(..)`. Only `pub` items are visible across modules.

Conventions:

- String/vector parameters are borrowed (`&String`, `&Vector<T>`,
  `&mut Vector<T>`), so calls never move the caller's value.
  Returned `String`/`Vector` values are freshly owned.
- Generic functions/structs/enums are monomorphized per concrete
  instantiation on both targets (since v0.2.0). The Option helpers
  in `std::core` come in generic form (`is_some<T>`, `unwrap_or<T>`);
  comparisons and `Vector` helpers stay concrete (`*_i64` / `*_str`)
  because operators do not apply to a bare type parameter and the
  vector intrinsics are per element type. `Vector<T>` for other
  element types is not supported natively (`NX0501`).
- String length and indices count Unicode scalar values (chars),
  not bytes. Case conversion and trimming are ASCII-only.
- Error strings from filesystem/networking are OS messages; their
  exact text may differ between targets and platforms. Do not match
  on them.

## std::core

| Function | Meaning |
|---|---|
| `min_i64(a, b)`, `max_i64(a, b)` | smaller/larger of two `i64` |
| `clamp_i64(value, low, high)` | clamp into `[low, high]` |
| `min_f64(a, b)`, `max_f64(a, b)` | smaller/larger of two `f64` (NaN propagates from the second argument of `min_f64`/`max_f64` as documented in source) |
| `clamp_f64(value, low, high)` | clamp into `[low, high]` |
| `panic(message: &String)` | abort current task/program with a message |
| `assert(condition: bool, message: &String)` | abort with `message` when false |
| `is_some_i64(&Option<i64>)`, `is_none_i64(&Option<i64>)` | variant tests |
| `unwrap_or_i64(Option<i64>, default)` | value or default |
| `is_some_str(&Option<String>)`, `is_none_str(&Option<String>)` | variant tests |
| `unwrap_or_str(Option<String>, default)` | value or default |
| `is_ok_str(&Result<String, String>)`, `is_err_str(...)` | variant tests |
| `is_some<T>(&Option<T>)`, `is_none<T>(&Option<T>)` | generic variant tests |
| `unwrap_or<T>(Option<T>, default)` | generic unwrap with default |

## std::strings

| Function | Meaning |
|---|---|
| `len(&String) -> i64` | length in chars |
| `is_empty(&String) -> bool` | |
| `concat(&String, &String) -> String` | also `a + b`, `a += b` |
| `equals(&String, &String) -> bool` | also `a == b`; `<` etc. compare lexicographically |
| `contains(&String, &String) -> bool` | substring test (empty needle is true) |
| `starts_with`, `ends_with` | prefix/suffix tests |
| `trim(&String) -> String` | strip ASCII whitespace both ends |
| `to_upper`, `to_lower` | ASCII case conversion |
| `substr(&String, start, length) -> String` | char indices, clamped; negative length is `""` |
| `char_at(&String, index) -> Option<char>` | also `s[index]` (panics out of bounds) |
| `parse_int(&String) -> Option<i64>` | strict: optional sign, digits only, overflow is `None` |
| `to_string(i64) -> String` | |
| `float_to_string(f64) -> String` | C `%g` formatting, like `print` |
| `split(&String, &String) -> Vector<String>` | keeps empty parts incl. trailing; empty separator returns the whole string |
| `repeat(&String, count) -> String` | |
| `join(&Vector<String>, &String) -> String` | |
| `replace(&String, &String, &String) -> String` | replace every non-overlapping occurrence, left to right; empty `from` returns a copy |
| `parse_float(&String) -> Option<f64>` | strict: optional sign, digits/fraction/exponent, no whitespace/`inf`/`nan`/hex; overflow is `None` |
| `bool_to_string(bool) -> String` | `"true"` / `"false"` |
| `char_to_string(char) -> String` | one-char string |
| `uint_to_string(u64) -> String` | full `u64` range |

Native limit: strings are NUL-terminated heap strings, so an
embedded NUL byte truncates native string operations (the VM
handles embedded NUL). Native strings/vectors (including nested
ones, queued channel elements, and un-awaited task results) are
freed at scope exit/drop since v0.2.0; values still live when a
panic unwinds are not dropped.

## std::collections

`Vector<i64>`: `new_i64`, `push_i64(&mut, value)`,
`pop_i64(&mut) -> Option<i64>`, `len_i64(&)`,
`get_i64(&, index) -> Option<i64>`, `set_i64(&mut, index, value) -> bool`,
`sort_i64(&mut)`, `reverse_i64(&mut)`, `contains_i64(&, needle)`,
`sum_i64(&)` (checked arithmetic on the VM).

`Vector<String>`: `new_str`, `push_str(&mut, value)`,
`pop_str(&mut) -> Option<String>`, `len_str(&)`,
`get_str(&, index) -> Option<String>`,
`set_str(&mut, index, value) -> bool`, `contains_str(&, &needle)`,
`sort_str(&mut)` (ascending lexicographic; insertion sort, O(n^2)),
`reverse_str(&mut)`.

Vector literals work where a `Vector<T>` is expected:
`var values: Vector<i64> = [10, 20, 30];` Indexing `values[i]` is
bounds-checked on both targets (panic with index/length).

## std::io

| Function | Meaning |
|---|---|
| `print(&String)` | stdout, no newline |
| `println(&String)` | stdout with newline |
| `eprint(&String)`, `eprintln(&String)` | stderr |
| `read_line() -> String` | one stdin line without the newline; EOF is `""` |
| `arg_count() -> i64` | program arguments, excluding program name |
| `arg(index) -> String` | argument or `""` when out of range |
| `args() -> Vector<String>` | all arguments |

On the VM, output is captured by the host and stdin/args come from
the host config (`VmConfig`); natively these are the real
stdout/stderr/stdin/`argv[1..]`. The builtin `print(value)` still
prints any printable value with a newline.

## std::filesystem

| Function | Meaning |
|---|---|
| `read_file(&String) -> Result<String, String>` | whole file as text |
| `write_file(&String, &String) -> Result<Unit, String>` | create/truncate and write |
| `exists(&String) -> bool` | |

## std::math

Constants `PI`, `E` (`f64`). Functions: `abs_i64` (panics on the
`i64` minimum), `abs_f64`, `min_i64`/`max_i64`, `min_f64`/`max_f64`
(same semantics as `std::core`), `sqrt`, `pow`, `pow_i64` (integer
power; panics on a negative exponent), `floor`, `ceil`, `is_nan`.

## std::time

`now_ms() -> i64` is wall-clock Unix epoch milliseconds on both
targets. `sleep_ms(milliseconds)` suspends the current task: virtual
clock on the VM, real sleep natively.

## std::concurrency

`yield_now()` yields to the scheduler (a cancellation checkpoint).
Tasks and channels are language builtins, documented in the module
source and spec section 10: `task fn`, `spawn`, `await`,
`channel()` / `channel_bounded(n)`, `send`/`recv`/`close`/`clone`,
`handle.cancel()`/`is_done()`.

## std::networking

Blocking TCP. Types `TcpStream` and `TcpListener` (each wraps a
`pub handle: i64`).

| Function | Meaning |
|---|---|
| `connect(host: &String, port) -> Result<TcpStream, String>` | |
| `send(&TcpStream, &String) -> Result<Unit, String>` | sends all bytes |
| `recv(&TcpStream, max_bytes) -> Result<String, String>` | blocks; `Ok("")` when the peer closes |
| `close(&TcpStream) -> bool` | false when already closed |
| `listen(port) -> Result<TcpListener, String>` | all interfaces; port 0 is ephemeral |
| `accept(&TcpListener) -> Result<TcpStream, String>` | blocks |
| `local_port(&TcpListener) -> i64` | bound port (for ephemeral listeners) |
| `close_listener(&TcpListener) -> bool` | |

Blocking semantics: natively the calling OS thread blocks; on the
VM the whole VM blocks during host IO and the cooperative scheduler
cannot preempt it. Received bytes are decoded as UTF-8 lossily (VM)
and truncated at an embedded NUL (native).

## std::json

Pure NEXA (no new intrinsics beyond the string/vector ones), both
targets. There is no recursive `Json` value type — native
`Vector<T>` supports only `i64`/`String` elements, so a tree type
could not run on both targets — instead:

| Function | Meaning |
|---|---|
| `validate(&String) -> Result<Unit, String>` | whole-document check; error names the character position; nesting depth at most 128; `\uXXXX` surrogate pairs checked, lone surrogates rejected |
| `is_valid(&String) -> bool` | |
| `quote(&String) -> String` | JSON string literal including quotes; control characters escaped |
| `encode_bool(bool)`, `encode_int(i64)`, `encode_float(f64)` | scalar JSON text; non-finite floats encode as `null` |
| `encode_array_i64(&Vector<i64>)`, `encode_array_str(&Vector<String>)` | JSON array text |
| `encode_object_str(&Vector<String>, &Vector<String>)`, `encode_object_i64(&Vector<String>, &Vector<i64>)` | JSON object from parallel key/value vectors; shorter vector wins |
| `get_string(&String, &String) -> Option<String>` | member of a top-level object; first matching key wins |
| `get_int(...) -> Option<i64>`, `get_float(...) -> Option<f64>`, `get_bool(...) -> Option<bool>`, `has_key(...) -> bool` | same; `None` for missing key, wrong type, or invalid JSON in the scanned prefix |
| `parse_string_array(&String) -> Option<Vector<String>>`, `parse_int_array(&String) -> Option<Vector<i64>>` | whole top-level array of one element type; trailing characters are `None` |

`get_*` scans only up to the requested value; call `validate`
first if the whole document must be checked. Duplicate keys are
accepted by `validate`; `get_*` returns the first. Error positions
count chars, like `std::strings` indexing. See
`examples/stdlib/json.nx`.

## std::http

A small blocking HTTP client over the TCP intrinsics. `Response`
has `pub status: i64`, `pub headers: String`, `pub body: String`.

| Function | Meaning |
|---|---|
| `get(host: &String, port: i64, path: &String) -> Result<Response, String>` | `path` must start with `/` |
| `post(host, port, path, body: &String, content_type: &String)` | empty `content_type` means `text/plain` |
| `request(method, host, port, path, body, content_type)` | general form; empty body sends no `Content-Length` |

Honest limits: HTTP/1.0 with `Connection: close`, response read
until the server closes. No TLS (https does not work), no redirect
following, no chunked transfer decoding, no compression
(`Accept-Encoding: identity`), and no built-in timeout — use a
`resource` timeout contract if the peer might hang. Blocking
semantics match `std::networking` (on the VM, host IO blocks the
whole VM). Request bodies are measured in chars, so send ASCII
bodies (JSON text is fine).
