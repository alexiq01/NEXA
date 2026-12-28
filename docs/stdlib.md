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
| `tls_connect(host, port) -> Result<TcpStream, String>` | TLS with certificate verification (WebPKI roots on VM, OS trust store natively) + hostname check |
| `tls_connect_ca(host, port, ca_pem: &String)` | verify against CA certificate(s) in PEM text (private/test CA) |
| `tls_connect_insecure(host, port)` | TLS with NO verification — local testing only |
| `tls_listen(port, cert_pem: &String, key_pem: &String) -> Result<TcpListener, String>` | PEM contents, not paths |
| `tls_accept(&TcpListener)` / `tls_accept_timeout(&TcpListener, milliseconds)` | handshake included; timeout is `Err("timed out")` |
| `accept_timeout(&TcpListener, milliseconds)` | plain accept with bounded wait; timeout is `Err("timed out")` |

Blocking semantics: natively the calling OS thread blocks; on the
VM the whole VM blocks during host IO and the cooperative scheduler
cannot preempt it. Received bytes are decoded as UTF-8 lossily (VM)
and truncated at an embedded NUL (native); the `*_bytes` forms are
binary-safe on both targets. In the browser every networking
operation fails with "networking is not available in the browser".
A TLS stream is a `TcpStream` handle: `send`/`recv`/`send_bytes`/
`recv_bytes`/`set_timeout`/`close` work on it unchanged. Native
TLS loads the system OpenSSL at runtime (no link dependency);
without OpenSSL installed, TLS calls fail with a clear error. A
socket read/write timeout reports the exact error `"timed out"` on
both targets.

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

A small blocking HTTP/HTTPS client. `Response` has
`pub status: i64`, `pub headers: String`, `pub body: String`.

| Function | Meaning |
|---|---|
| `get_url(url: &String) -> Result<Response, String>` | full `http://`/`https://` URL; follows up to 5 redirects |
| `post_url(url, body: &String, content_type: &String)` | empty `content_type` means `text/plain` |
| `request_url(method, url, body, content_type)` | general URL form |
| `parse_url(url) -> Result<Url, String>` | `Url { scheme, host, port, path }`; userinfo rejected |
| `get(host: &String, port: i64, path: &String)` / `post(host, port, path, body, content_type)` / `request(method, host, port, path, body, content_type)` | plain HTTP, host/port form |
| `request_secure(method, host, port, path, body, content_type)` | same over TLS with certificate verification |

HTTPS verifies certificates for real (WebPKI roots on the VM, OS
trust store natively); there is no insecure mode in this module —
use `std::networking::tls_connect_insecure`/`tls_connect_ca`
directly for a local test server. HTTP/1.1 with
`Connection: close`, chunked transfer decoding, byte-accurate
request `Content-Length`, 30 s socket timeout. No compression
(`Accept-Encoding: identity`), no connection reuse, no cookies.
Blocking semantics match `std::networking`.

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

An HTTP/1.1 web framework: routing with `:param` segments and a
trailing `*`, query parsing, JSON responses (via `std::json`),
static text files (via `std::filesystem`), request logging with a
replaceable sink, keep-alive, WebSocket text echo + broadcast
(RFC 6455; SHA-1 from `std::crypto`, which exists only because the
handshake mandates it — never use SHA-1 for security), optional
TLS, and an optional concurrent worker pool. Full example:
`examples/web_app/`.

```nexa
use std::web;

fn build_router() -> web::Router {
    var router = web::router();
    web::get(&mut router, &"/", |req| web::html(&"<h1>hi</h1>"));
    web::get(&mut router, &"/users/:id", |req| {
        let id = web::param(req, &"id");
        return web::text(&f"user {id}");
    });
    web::post(&mut router, &"/api/echo", |req| web::json(&req.body));
    web::static_files(&mut router, &"/static", &"static");
    web::websocket(&mut router, &"/ws", |message| f"echo: {message}");
    return router;
}

web::serve(8080, build_router());              // sequential HTTP
web::serve_concurrent(8080, build_router, 4);  // 4 workers
web::serve_tls(8443, build_router(), &"cert.pem", &"key.pem");
web::serve_tls_concurrent(8443, build_router, 4, &"cert.pem", &"key.pem");
```

The concurrent server takes a router *factory* because handler
closures are move-only and cannot be cloned or shared between
tasks: the factory is called once per worker and each worker owns
its router (workers share only the listener and stop/counter
cells). Natively workers are OS threads; on the VM they are
cooperative tasks and socket polling yields between polls, so a
sleeping handler or slow client does not stall other workers.

| Function | Meaning |
|---|---|
| `router() -> Router` | `router.log: bool` toggles request logging |
| `get/post/put(&mut Router, pattern, fn(&Request) -> Response)`, `route(router, method, pattern, handler)` | first matching route wins; path match with wrong method is 405, no match is 404 JSON |
| `websocket(&mut Router, pattern, fn(&String) -> String)` | text message in, reply text out |
| `broadcast(message: &String) -> i64` | send one text frame to every connected WebSocket client; returns deliveries |
| `static_files(&mut Router, prefix, dir)` | GET text files under a prefix; `..` rejected (403) |
| `param(&Request, name)`, `query_param(&Request, name)`, `header(&Request, name)` | `""` when absent; query values percent/`+` decoded |
| `json_string(&Request, key)`, `json_int(&Request, key)` | fields of a JSON body |
| `text/html/json(&String) -> Response`, `json_object(keys, values)`, `error_json(status, message)`, `not_found()`, `redirect(location)`, `response(status, content_type, body)` | `json` validates and 500s on invalid JSON |
| `with_header(Response, name, value)`, `cors(Response)` | extra headers |
| `serve(port, Router)`, `serve_n(port, Router, n)` | sequential; serve forever / n requests |
| `serve_tls(port, Router, cert_path, key_path)`, `serve_tls_n(.., n)` | sequential HTTPS from PEM files |
| `serve_concurrent(port, factory, workers)`, `serve_concurrent_n(.., n)` | worker pool (clamped 1..64) |
| `serve_tls_concurrent(port, factory, workers, cert_path, key_path)`, `serve_tls_concurrent_n(.., n)` | concurrent HTTPS |
| `listen(port, Router)` / `listen_tls(..)` -> `Result<Server, String>`, `server_port(&Server)`, `serve_server(Server)`, `serve_server_n(Server, n)` | bind first (port 0 = ephemeral), then serve |
| `listen_concurrent(port, factory, workers)` / `listen_tls_concurrent(..)` -> `Result<ConcurrentServer, String>`, `concurrent_server_port(&ConcurrentServer)`, `serve_concurrent_server(..)`, `serve_concurrent_server_n(.., n)` | concurrent bind-first form |
| `set_logger(&mut Router, fn(&String))` | replace the `[web] METHOD path status Nms` log sink |
| `url_decode(text, plus_as_space)`, `websocket_accept_key(key)` | helpers, exposed for tests |

Honest limits: keep-alive is HTTP/1.1 persistence with correct
`Content-Length` (`Connection: close` honored, HTTP/1.0 closes
unless it asks to persist, idle connections close after 5 s, HEAD
answered from the GET route with the body suppressed); no chunked
request bodies (501), no compression, no WebSocket subprotocols
or binary messages (close 1003). `serve_n` counts requests (a
WebSocket session counts as one); the concurrent variant may
finish a few in-flight requests past the limit. Headers are
capped at 64 KiB, bodies/messages at 1 MiB. Static files are
UTF-8 text only, and symlinks inside the served directory are
followed. A panicking handler stops its worker. In the browser
`serve` returns the networking error and `broadcast` delivers to
nobody.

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

## std::db

SQLite databases. The VM bundles SQLite (rusqlite), so it needs
no system library; the native target dlopens the system
libsqlite3 on first use (like OpenSSL for TLS) and `open` fails
with a clear error naming what to install when it is absent. In
the browser (NEXA Studio) `open` fails with "database is not
available in the browser". See `examples/stdlib/db.nx`.

| Function | Meaning |
|---|---|
| `open(&String) -> Result<Db, String>` | open/create a database file; `":memory:"` is a private in-memory database |
| `close(&Db) -> bool` | false when already closed; uncommitted transactions roll back |
| `exec(&Db, &String, &Vector<String>) -> Result<i64, String>` | run one statement with parameters bound to `?` placeholders; returns rows changed |
| `exec0(&Db, &String)` | `exec` with no parameters |
| `query(&Db, &String, &Vector<String>) -> Result<Rows, String>` | run one query |
| `query0(&Db, &String)` | `query` with no parameters |
| `row_count(&Rows)`, `column_count(&Rows)`, `column_name(&Rows, i)` | result shape (`""` out of range) |
| `cell(&Rows, row, col) -> String` | cell text; `""` for SQL NULL and out of range |
| `cell_is_null(&Rows, row, col) -> bool` | distinguishes NULL from `""` |
| `cell_i64` / `cell_f64(&Rows, row, col) -> Option<..>` | parsed cell; `None` for NULL/non-numeric |
| `row(&Rows, i) -> Vector<String>` | one row of cell texts |
| `begin` / `commit` / `rollback(&Db)` | transaction statements |
| `last_insert_rowid(&Db) -> Result<i64, String>` | rowid of the last INSERT on this connection |

Parameters are bound through SQLite's prepared-statement API as
TEXT — never interpolated into the SQL string — so a parameter
containing quotes or `'); DROP TABLE ...` is inert data (no SQL
injection through parameters). Column affinity converts numeric
text for numeric columns (`WHERE id = ?` with `"2"` matches id
2); a bare `typeof(?)` still reports `"text"`. `exec` rejects a
second statement in the string; `query` runs the first statement
only and trailing text never runs. BLOB cells decode as lossy
UTF-8 text; parse numeric cells with `cell_i64`/`cell_f64`
instead of matching their exact text (REAL formatting can differ
in the last digits between targets). One handle must not be used
from several tasks at the same time.

## std::zip

ZIP archives, pure NEXA over byte vectors (`Vector<i64>`, one
byte 0..255 per element) — the same code on the VM, native and
in the browser (the `*_bytes` functions need no filesystem).
See `examples/stdlib/zip.nx`.

| Function | Meaning |
|---|---|
| `new_archive() -> Archive` | empty archive builder |
| `add_bytes(&mut Archive, &String, &Vector<i64>)` | add an entry (data is copied) |
| `add_text(&mut Archive, &String, &String)` | add a UTF-8 text entry |
| `add_dir(&mut Archive, &String)` | add a directory entry |
| `add_file(&mut Archive, &String, &String) -> Result<Unit, String>` | add a file's contents under a name |
| `write(&Archive, &String) -> Result<Unit, String>` | write the archive to a path |
| `write_bytes(&Archive) -> Result<Vector<i64>, String>` | serialize in memory |
| `list(&String)` / `list_bytes(&Vector<i64>) -> Result<Vector<Entry>, String>` | entries: `name`, `size`, `compressed_size`, `method`, `crc32`, `is_dir` |
| `read_entry(&String, &String)` / `read_entry_bytes(&Vector<i64>, &String) -> Result<Vector<i64>, String>` | one entry's bytes, CRC/size verified |
| `read_entry_text(&String, &String) -> Result<String, String>` | one entry as UTF-8 text |
| `extract_all(&String, &String)` / `extract_all_bytes(&Vector<i64>, &String) -> Result<i64, String>` | extract under a directory; returns files written |
| `crc32(&Vector<i64>) -> i64` | ZIP CRC-32 as an unsigned value in an `i64` |

Writing uses the stored method (no compression) with fixed
1980-01-01 timestamps, so output is deterministic and readable
by unzip / Python zipfile / any ZIP tool, just larger than a
deflated archive. Reading supports stored and deflate (method
8) entries. `extract_all` rejects absolute paths, drive
prefixes, backslashes and `..` components before writing that
entry (zip-slip protection); if it fails part-way,
already-extracted files remain.

Limits: no ZIP64 (entries/archives under 4 GiB, at most 65535
entries), no encryption, no multi-disk archives, no compression
when writing, whole archives/entries are held in memory, and
non-UTF-8 entry names from other tools decode
byte-per-codepoint and may look garbled. Compiling `std::zip`
is noticeable in debug builds of the compiler (it is a large
pure-NEXA module); the archive operations themselves are linear
in the data size.

## std::env

Host environment. On the VM these read/write the host process
environment (arguments come from the host config, like
`std::io`); natively they are the real process environment. In
the browser, `get` returns `None`, `cwd`/`set_cwd`/`home_dir`
fail with a clear error, `set`/`remove` are no-ops, `os`/`arch`
report `"wasm"`/`"wasm32"`, and arguments still work. See
`examples/stdlib/env.nx`.

| Function | Meaning |
|---|---|
| `args() -> Vector<String>`, `arg_count()`, `arg(i)` | program arguments (excluding program name) |
| `get(&String) -> Option<String>` | variable value, `None` when unset or not UTF-8 |
| `get_or(&String, &String) -> String` | value or fallback |
| `set(&String, &String)`, `remove(&String)` | this process and children spawned afterwards; nothing persists |
| `cwd() -> Result<String, String>`, `set_cwd(&String) -> Result<Unit, String>` | working directory |
| `home_dir() -> Result<String, String>` | `$HOME`, or `%USERPROFILE%` on Windows |
| `os() -> String` | `"linux"`, `"macos"`, `"windows"`, `"android"`, `"ios"`, `"wasm"` or `"unknown"` |
| `arch() -> String` | `"x86_64"`, `"aarch64"`, `"x86"`, `"arm"`, `"wasm32"` or `"unknown"` |
| `is_windows()` / `is_linux()` / `is_macos()` | |

## std::process

Child processes. **There is no shell**: the argument vector is
an argv array executed directly (`execvp` / `CreateProcess`),
so shell metacharacters inside an argument — `;`, `|`,
`$(...)`, quotes — are inert data passed to the program, never
syntax. To use a shell, ask for one explicitly (a
`Vector<String>` of `["sh", "-c", script]`) and own the quoting.
The child's stdin is closed; stdout/stderr are captured as
lossy UTF-8. Output is drained while waiting, so a child that
fills a pipe buffer cannot deadlock against its parent. On the
VM, `run`/`wait` block the whole VM (like blocking networking);
in the browser they fail with "processes are not available in
the browser". See `examples/stdlib/process.nx`.

| Function | Meaning |
|---|---|
| `run(&Vector<String>) -> Result<Output, String>` | run argv[0] with argv[1..], wait, capture `exit_code`/`stdout`/`stderr`; a program that cannot start is `Err`, never a fake exit code |
| `spawn_child(&Vector<String>) -> Result<Child, String>` | start without waiting (named `spawn_child` because `spawn` is a keyword) |
| `wait(&Child) -> Result<Output, String>` | collect output; the handle is consumed, waiting twice is `Err` |
| `kill(&Child) -> bool` | SIGKILL / TerminateProcess; still wait afterwards (`exit_code` -1 after a signal death on POSIX, 1 on Windows) |
| `exit(i64)` | end the whole program with this code; never returns (on the VM it ends the run, not the host process) |

## std::test

Assertion helpers with the same names, signatures and failure
messages as the helpers `nexac test` injects into `#[test]`
files, so assertions work unqualified in test files (injected),
qualified as `test::assert_eq_i64(..)` anywhere, and in normal
programs via `use std::test;`. In a `#[test]` file, importing
one helper by name (`use std::test::assert_true;`) collides
with the injected helper — use the unqualified or qualified
form there. A failure panics with the message plus
expected/actual values. Pure NEXA: VM, native and browser. See
`examples/stdlib/test.nx`.

| Function | Meaning |
|---|---|
| `assert_true(bool, &String)`, `assert_false(bool, &String)` | |
| `assert_eq_i64(actual, expected, &String)`, `assert_ne_i64(actual, unexpected, &String)` | failure: `message: expected X, got Y` |
| `assert_eq_str(&String, &String, &String)`, `assert_ne_str(..)` | |
| `assert_eq_f64(actual, expected, epsilon, &String)` | absolute epsilon; NaN never passes |
| `assert_some(&Option<T>, &String)`, `assert_none(&Option<T>, &String)` | |
| `assert_ok(&Result<T, E>, &String)`, `assert_err(&Result<T, E>, &String)` | |
