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
  instantiation on both targets (since v0.2.0). Since v0.4 a type
  parameter may declare the builtin bounds `Ord`/`Eq`
  (`fn min<T: Ord>(a: T, b: T) -> T`), `Vector<T>` is generic for
  every element type on both targets, and closures
  (`|x| expr`, `|x| { ... }`) are values of type `fn(A) -> B` that
  capture by value. The concrete `*_i64` / `*_str` helpers remain
  for compatibility. See `examples/closures.nx` and the known
  limitations at the end of this document.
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
| `min<T: Ord>(a, b)`, `max<T: Ord>(a, b)` | generic smaller/larger; both arguments moved in, the loser dropped |
| `clamp<T: Ord>(value, low, high)` | generic clamp into `[low, high]` |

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

Generic `Vector<T>` (v0.4, every element type including move types):
`new<T>()`, `push<T>(&mut, value)`, `pop<T>(&mut) -> Option<T>`,
`len<T>(&)`, `set<T>(&mut, index, value) -> bool` (drops the old
element; out of bounds drops `value` and returns `false`),
`swap<T>(&mut, i, j) -> bool`, `contains<T: Eq>(&, &needle)`,
`reverse<T>(&mut)`, `sort<T: Ord>(&mut)` (ascending insertion sort,
elements swapped never duplicated), and
`sort_by<T>(&mut, less: fn(&T, &T) -> bool)`. There is no generic
owned `get<T>`: it would duplicate a move-type element. Index or
borrow an element instead.

Higher-order functions (v0.4 closures). Borrowed forms pass element
references and leave the source untouched:
`map<T, U>(&Vector<T>, fn(&T) -> U) -> Vector<U>`,
`fold<T, A>(&Vector<T>, init: A, fn(A, &T) -> A) -> A`,
`for_each<T>(&Vector<T>, fn(&T))`, `any<T>`/`all<T>` with
`fn(&T) -> bool`. Consuming forms move each element:
`map_owned<T, U>(Vector<T>, fn(T) -> U)`,
`filter_owned<T>(Vector<T>, fn(&T) -> bool)`,
`fold_owned<T, A>(Vector<T>, init: A, fn(A, T) -> A)`. There is no
borrowed generic `filter` returning `Vector<T>` (it would duplicate
kept elements). Concrete forms pass values:
`map_i64`/`filter_i64`/`fold_i64` with `fn(i64) -> ...` closures,
`map_str(&Vector<String>, fn(String) -> String)` (elements
duplicated), `filter_str` with `fn(&String) -> bool`, and
`fold_str(&Vector<String>, init, fn(String, &String) -> String)`.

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
| `set_timeout(&TcpStream, milliseconds) -> Result<Unit, String>` | bounds blocking reads/writes; 0 clears |
| `send_bytes(&TcpStream, &Vector<i64>) -> Result<Unit, String>` | binary-safe; element outside 0..255 is `Err` |
| `recv_bytes(&TcpStream, max_bytes) -> Result<Vector<i64>, String>` | empty vector when the peer closes |
| `udp_bind(port) -> Result<UdpSocket, String>` | IPv4, all interfaces; port 0 is ephemeral |
| `udp_send_to(&UdpSocket, host, port, &Vector<i64>)` / `udp_send_text(.., &String)` | one datagram; hostnames resolved, each address tried |
| `udp_recv_from(&UdpSocket, max_bytes) -> Result<Datagram, String>` | `Datagram { peer: String, bytes: Vector<i64> }`, peer is `ip:port` |
| `udp_local_port(&UdpSocket) -> i64`, `udp_set_timeout(..)`, `udp_close(..) -> bool` | |
| `dns_lookup(host: &String) -> Result<Vector<String>, String>` | IP addresses, deduplicated in resolver order |

Blocking semantics: natively the calling OS thread blocks; on the
VM the whole VM blocks during host IO and the cooperative scheduler
cannot preempt it. Received bytes are decoded as UTF-8 lossily (VM)
and truncated at an embedded NUL (native); the `*_bytes` forms are
binary-safe on both targets. In the browser every networking
operation fails with "networking is not available in the browser".

## std::json

Pure NEXA (no new intrinsics beyond the string/vector ones), both
targets. There is no recursive `Json` value type; instead:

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
until the server closes. No TLS (https does not work): a real
implementation needs certificate verification against a trust
store, and the language has no subprocess intrinsic, so shelling
out to `curl`/`openssl` is not something a pure-NEXA module can do
today — that would need a new intrinsic on the VM, native and
WASM targets (where spawning processes is impossible), and a
wrapper that silently depended on a system binary being present
would be dishonest. No redirect
following, no chunked transfer decoding, no compression
(`Accept-Encoding: identity`), and no built-in timeout — use a
`resource` timeout contract if the peer might hang. Blocking
semantics match `std::networking` (on the VM, host IO blocks the
whole VM). Request bodies are measured in chars, so send ASCII
bodies (JSON text is fine).

## std::gui

Immediate-mode-ish GUI served over HTTP from NEXA itself, with its
own minimal HTTP handling over the TCP intrinsics (no dependency on
any web framework module). Declare widgets on an `App`, then serve:
`GET /` returns a self-contained HTML/JS page, `GET /state` the
widget tree as JSON, and the page posts actions to `POST /event`
(`{"id", "value", "inputs"}`); text-input values and counter +/-
clicks are synced into the App before the handler closure runs, and
the reply is the new state JSON, which the page re-renders. See
`examples/gui_counter.nx` (counter + name input + list).

| Function | Meaning |
|---|---|
| `new(title: &String) -> App` | |
| `label(app, id, text)`, `button(app, id, text)` | declare (re-declaring an id replaces it) |
| `text_input(app, id, text, initial)` | posts on Enter/blur; every event syncs all inputs |
| `counter(app, id, text, initial: i64)` | -/+ buttons post `"dec"`/`"inc"`, applied before the handler |
| `list(app, id, text)` | items via `set_list`/`add_item`/`clear_list` |
| `set_text`/`set_value`/`set_number(app, id, ...)` -> bool | false for an unknown id |
| `value(app, id) -> String`, `number(app, id) -> i64` | `""`/`0` for an unknown id |
| `state_json(app) -> String`, `page_html(app) -> String` | the exact `/state` and `/` bodies |
| `serve(app, port, handler: fn(&mut App, &Event)) -> Result<Unit, String>` | blocks forever; prints the local URL |
| `serve_n(app, port, max_events, handler)` | returns after that many events (page/state GETs do not count) |

Honest limits: a localhost development UI, not native widgets — no
window, OS controls, layout beyond a vertical stack, or styling API.
Binds all interfaces (the TCP intrinsic has no bind address), no TLS
or authentication, one connection at a time (blocking accept loop;
on the VM host IO blocks the whole VM), no server push or polling,
requests capped at 64 KiB, widget ids are `[A-Za-z0-9_-]+`, and list
items are newline-joined (newlines in an item become spaces). In the
browser/WASM target TCP is a stub error, so `serve` returns `Err`
there instead of pretending.

## std::web

An HTTP/1.1 web framework over the TCP byte intrinsics: routing
with `:param` segments and a trailing `*`, query parsing, JSON
responses (via `std::json`), static text files (via
`std::filesystem`), request logging with a replaceable sink, and
WebSocket text echo (RFC 6455; SHA-1 from `std::crypto`, which
exists only because the handshake mandates it — never use SHA-1
for security). Full example: `examples/web_app/`.

```nexa
use std::web;

var router = web::router();
web::get(&mut router, &"/", |req| web::html(&"<h1>hi</h1>"));
web::get(&mut router, &"/users/:id", |req| {
    let id = web::param(req, &"id");
    return web::text(&f"user {id}");
});
web::post(&mut router, &"/api/echo", |req| web::json(&req.body));
web::static_files(&mut router, &"/static", &"static");
web::websocket(&mut router, &"/ws", |message| f"echo: {message}");
web::serve(8080, router); // Result<Unit, String>
```

| Function | Meaning |
|---|---|
| `router() -> Router` | `router.log: bool` toggles request logging |
| `get/post/put(&mut Router, pattern, fn(&Request) -> Response)`, `route(router, method, pattern, handler)` | first matching route wins; path match with wrong method is 405, no match is 404 JSON |
| `websocket(&mut Router, pattern, fn(&String) -> String)` | text message in, reply text out |
| `static_files(&mut Router, prefix, dir)` | GET text files under a prefix; `..` rejected (403) |
| `param(&Request, name)`, `query_param(&Request, name)`, `header(&Request, name)` | `""` when absent; query values percent/`+` decoded |
| `json_string(&Request, key)`, `json_int(&Request, key)` | fields of a JSON body |
| `text/html/json(&String) -> Response`, `json_object(keys, values)`, `error_json(status, message)`, `not_found()`, `redirect(location)`, `response(status, content_type, body)` | `json` validates and 500s on invalid JSON |
| `with_header(Response, name, value)`, `cors(Response)` | extra headers |
| `serve(port, Router)`, `serve_n(port, Router, n)` | serve forever / exactly n connections |
| `listen(port, Router) -> Result<Server, String>`, `server_port(&Server)`, `serve_server(Server)`, `serve_server_n(Server, n)` | bind first (port 0 = ephemeral), read the port, then serve |
| `set_logger(&mut Router, fn(&String))` | replace the `[web] METHOD path status Nms` log sink |
| `url_decode(text, plus_as_space)`, `websocket_accept_key(key)` | helpers, exposed for tests |

Honest limits: the server is **sequential** — one connection at a
time. Handler closures are move-only and cannot be cloned or
shared between tasks, so the router cannot honestly be handed to
per-connection tasks (socket handles alone could cross tasks);
on the VM a blocking recv blocks the whole VM anyway. Accepted
sockets time out after 10 s, except upgraded WebSocket
connections, which own the server until they close. Responses
carry `Connection: close` (no keep-alive/pipelining; HEAD is
answered from the GET route with the body suppressed). No TLS,
no chunked request bodies (501), no compression, no WebSocket
subprotocols, binary messages (close 1003) or broadcast. Headers
are capped at 64 KiB, bodies/messages at 1 MiB. Static files are
UTF-8 text only, and symlinks inside the served directory are
followed. In the browser `serve` returns the networking error.

## Known limitations (closures, bounds, generic vectors)

- Closure parameter types must be annotated or inferable from the
  expected `fn(A) -> B` type (`NX0228` otherwise); inference is
  local and two closures cannot infer each other's parameters.
- Captures are by value: a captured `var` mutated inside the closure
  keeps its state between calls, but the outer variable never
  changes. Non-`Copy` captures move into the closure (`NX0301` on
  later use of the source), and moving a non-`Copy` capture out of
  the environment is `NX0303`.
- Closures cannot be `extern "C"` function pointers, cannot be
  compared, cannot be cast to/from raw pointers, cannot return
  references, and are not self-recursive (use a named `fn`).
  `spawn` still takes a named `task fn`; pass closures as arguments.
- Only the builtin generic bounds `Ord` and `Eq` exist (`NX0229`
  for anything else). There is no arithmetic or `Clone` bound, so
  generic code cannot add or clone a bare `T`.
- No generic owned `get<T>` and no borrowed generic `filter`
  returning `Vector<T>`; both would duplicate move-type elements.
- Aggregate equality is VM-only (`NX0501` natively), so
  `contains` with a struct/enum element type does not run natively.
- A `Vector<T>` element type with no finite layout (by-value
  recursive type) is `NX0501` natively.

## crypto / base64 / datetime (v0.4.0)

`std::crypto`: pure-NEXA SHA-256 (`sha256`, `sha256_bytes`) and HMAC-SHA-256 (`hmac_sha256`, `hmac_sha256_bytes`), `secure_equals`; FIPS 180-4 / RFC 4231 vectors in `examples/stdlib/crypto.nx`. Also SHA-1 (`sha1`, `sha1_bytes`) solely for the WebSocket handshake — collision-broken, never for security.

`std::base64`: RFC 4648 encode/decode (strict padding), hex encode/decode, UTF-8 byte helpers; `examples/stdlib/base64.nx`.

`std::datetime`: UTC `DateTime`, unix conversions, ISO-8601 parse/format, `strftime`-style `format`; no timezone database; `examples/stdlib/datetime.nx`.

## std::regex

Pure NEXA, both targets. The pattern compiles to a Thompson NFA
run with a Pike VM simulation, so matching is proportional to
(text length x pattern size) with no backtracking blowup
(`(a+)+$` on a long non-match is fine).

| Function | Meaning |
|---|---|
| `validate(&String) -> Result<Unit, String>` | subset check; error names the pattern position |
| `is_valid(&String) -> bool` | |
| `find(pattern, text) -> Result<Option<Match>, String>` | leftmost match; `Match` has `start`/`end` (char indices, end exclusive) and `text` |
| `is_match(pattern, text) -> Result<bool, String>` | |
| `find_all(pattern, text) -> Result<Vector<Match>, String>` | non-overlapping; an empty match advances one char |
| `replace_all(pattern, text, replacement) -> Result<String, String>` | replacement is literal (no `$1`) |
| `split(pattern, text) -> Result<Vector<String>, String>` | empty pieces kept, including at the ends |

Supported: literals, `.` (not newline), `^`/`$` anchors (no
multiline; `$` also matches before a final newline), greedy and
lazy `* + ? {n} {n,} {n,m}` (bounds at most 1000), classes
`[...]`/`[^...]` with ranges, `\d \D \w \W \s \S` (ASCII
definitions), `\n \r \t \f \v \0`, escaped punctuation, `(...)` /
`(?:...)` grouping and `|` alternation with the usual preference
order. Not supported, and rejected by `validate` with a position:
capture extraction, backreferences, lookaround, flags (`(?i)`),
`\b`, `\D`/`\W`/`\S` inside `[...]`, quantifiers after anchors.
Patterns over 10000 NFA instructions or 128 nested groups are
rejected. See `examples/stdlib/regex.nx`.

## std::csv

Pure NEXA RFC 4180-shaped CSV, both targets.

| Function | Meaning |
|---|---|
| `parse(&String) -> Result<Vector<Vector<String>>, String>` | whole document; CRLF/LF/CR separators, quoted fields with `""` escapes and embedded commas/newlines, one leading BOM skipped; errors name the character position |
| `parse_record(&String) -> Result<Vector<String>, String>` | one record (trailing separator accepted) |
| `format_field(&String) -> String` | quoted exactly when it contains `,`, `"`, CR or LF |
| `format_record(&Vector<String>) -> String` | one record, no separator; a single empty field is `""` |
| `format(&Vector<Vector<String>>) -> String` | LF separators with a trailing LF; no rows is `""` |

Spaces are never trimmed. A quote inside an unquoted field,
characters after a closing quote, and unterminated quoted fields
are errors. `parse(format(rows))` returns `rows`. See
`examples/stdlib/csv.nx`.

## std::xml

Pure NEXA XML basics, both targets — not a full parser (no DOM,
no namespaces, no DTD/external entities).

| Function | Meaning |
|---|---|
| `escape_text(&String) -> String` | `&`/`<`/`>` to entities |
| `escape_attr(&String) -> String` | plus `"` and tab/LF/CR as character references |
| `unescape(&String) -> Result<String, String>` | five predefined entities + numeric references; unknown entities, bare `&`, surrogates and forbidden controls are errors |
| `is_valid_name(&String) -> bool` | element/attribute name check |
| `validate(&String) -> Result<Unit, String>` | well-formedness subset: one root, matched tags, quoted non-duplicate attributes, comments/CDATA/PIs/DOCTYPE (no internal subset), depth at most 256 |
| `is_valid(&String) -> bool` | |
| `text_of(xml, tag) -> Option<String>` | character content of the first `<tag>`: nested tags removed, CDATA literal, entities decoded |
| `attr_of(xml, tag, attr) -> Option<String>` | decoded attribute value on the first `<tag>` |

Tag names match exactly (colon included). `text_of`/`attr_of`
return `None` for a missing element/attribute or malformed markup
around it; run `validate` first when the whole document must be
checked. See `examples/stdlib/xml.nx`.
