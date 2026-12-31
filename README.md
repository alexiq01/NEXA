<p align="center"><img src="https://nexa-studio-tau.vercel.app/assets/logo.jpg" alt="NEXA logo" width="420"></p>

# NEXA

**Next-generation Execution Architecture** — a new systems programming
language with a hybrid execution model and a first-class resource system.

Created by **Yassin T. Ibrahim**, inventor of the NEXA programming
language. تأليف: Yassin T. Ibrahim — مخترع لغة NEXA.

NEXA programs compile to **native code through LLVM** or to **bytecode for
the NEXA VM**, with identical semantics on both targets. Programs can
declare the resources they need (`memory`, `cpu`, `timeout`) as checked
contracts in the source itself.

```nexa
module main;

fn main() -> i32 {
    let a: i64 = 100;
    let b: i64 = 200;
    let result = a + b;

    print("NEXA is running!");
    print(result);

    return 0;
}
```

Output (verified on both the native backend and the NEXA VM):

```
NEXA is running!
300
```

## Download & Install

Linux / macOS (one line):

```sh
curl -fsSL https://raw.githubusercontent.com/alexiq01/NEXA/main/install.sh | sh
```

Windows (PowerShell):

```powershell
irm https://raw.githubusercontent.com/alexiq01/NEXA/main/install.ps1 | iex
```

Android (Termux): install Termux from F-Droid, then run the same
one-line installer inside Termux (it detects Termux and installs the
`aarch64-linux-android` asset into `$PREFIX/bin`), or build from
source with `pkg update && pkg install rust clang git` — see the
[Termux section](docs/install.md#android-termux). (Linux-gnu prebuilt
binaries do not run on Android/bionic; do not download those for a
phone.)

Prebuilt binaries for Linux (x86_64/ARM64), Windows x86_64, macOS
(Intel/Apple Silicon), and Android/Termux ARM64 are attached to each
[GitHub Release](https://github.com/alexiq01/NEXA/releases) with SHA-256
checksums. Or build from source on any platform:

```sh
git clone https://github.com/alexiq01/NEXA.git
cd NEXA
cargo install --path cli
nexac init hello && cd hello && nexac run
```

Full guide — per-OS prerequisites, checksum verification, PATH setup,
update/uninstall: [docs/install.md](docs/install.md). Arabic quickstart:
[docs/guide-ar.md](docs/guide-ar.md). Bilingual beginner book (Arabic–English,
كتاب NEXA): [docs/book-ar.md](docs/book-ar.md). Note: the native target on Windows
uses a Win32 runtime shim (SRWLOCK/condition variables/CreateThread/
Winsock2) that is syntax-checked but not yet verified on a real Windows
machine; `repr(C)` struct-by-value FFI is `NX0501` there until Win64
ABI classification lands.

## Status

NEXA **v1.1.0** (2026-12-30) is the current release; v1.0.0
(2026-12-28) was the first stable one — see [docs/stability.md](docs/stability.md) for what
the 1.x series promises and
[docs/release-notes-v1.1.0.md](docs/release-notes-v1.1.0.md) for
the full notes. v1.1.0 adds `Box<dyn Trait>`, `macro_rules!`
macros, or-patterns, lazy futures, a hosted NPMX registry
(server written in NEXA, `nexac install --registry <url>`),
`std::image`/`std::audio`/`std::mail`, `nexac build apk`
(debug-signed), expanded `std::gui`, a ~2x faster VM
interpreter (dispatch optimization, not a JIT; bytecode v8),
and the native cancel/panic leak fix. v1.0.0 added borrowed trait objects
(`&dyn Trait` / `&mut dyn Trait`, vtable dispatch on both
targets, `NX0231` object-safety, bytecode v7), eager
`async fn` + `await` (calling spawns immediately and returns
`Task<T>`; nested await works), recursive closures, real HTTPS
(`std::http` over verified TLS — rustls/WebPKI on the VM, system
OpenSSL natively — with redirects and chunked decoding), a
concurrent TLS web server (`web::serve_concurrent`,
`web::serve_tls`, keep-alive HTTP/1.1, WebSocket broadcast),
`std::db` (SQLite), `std::zip`, `std::env`, `std::process`
(argv, no shell), `std::test`, `nexac fmt`/`test`/`doc`
upgrades, an NPMX backtracking semver solver with
`nexac publish`/`search` (local index, `NX0912`), and NEXA
Studio 1.1.0 with a replay-based debugger panel.

Earlier releases: v0.1.0 (2026-12-26) was the first, with all
ten milestones below implemented and tested; v0.2.0 added
native memory freeing, generics monomorphization and the Windows
runtime shim; v0.3.0 f-strings, match guards, `std::json` and a
plain-HTTP client; v0.4.0 closures, generic `Vector<T>`,
`nexac lsp`, `std::crypto`/`base64`/`datetime`; v0.5.0 traits
with static dispatch, structured concurrency, NPMX
git/registry dependencies and a VM debugger; v0.6.0 an
audit/fix release with `std::regex`/`csv`/`xml`; v0.7.0 the
`std::web` framework, UDP/DNS, `std::gui`, app templates and
enforced `cpu: N instructions` VM budgets. Per-release notes
live in `docs/release-notes-v*.md`; see also `CHANGELOG.md`.
Nothing is advertised before it works and is tested, and
benchmarks are published honestly in
[docs/benchmarks.md](docs/benchmarks.md) — no performance
superiority is claimed (`&dyn` dispatch ≈ static dispatch;
native fib 2.0 ms vs C 1.34 ms; native web ≈4.2–4.6k req/s on
loopback; an unresolved VM regression vs v0.2 on the shared
measurement host is reported there as-is).

### Known limitations (v1.1.0)

- Bare `dyn Trait` is a diagnostic (use `&dyn`, `&mut dyn`, or
  `Box<dyn Trait>`). No default trait methods,
  associated types, supertraits, or arithmetic bounds yet.
- `async fn` is eager (calling spawns immediately); lazy
  futures (`let f = lazy worker(21);`) are deferred tasks, not
  poll/state-machine futures — no combinators or IO reactor.
- Native TLS loads the system OpenSSL at runtime and native
  `std::db` loads system `libsqlite3`; without them those calls
  fail with a clear error naming what to install. The VM bundles
  both (rustls/WebPKI roots, rusqlite). A public-CA HTTPS
  positive test could not run in the development sandbox
  (proxy); verification is proven by certificate-rejection
  tests and the CA-PEM mode.
- Zip writing is stored-only (no compression; reading supports
  stored + deflate). Database parameters bind as TEXT (column
  affinity converts). `std::http` has no compression, cookies,
  connection reuse, or client certificates.
- Native cancel/panic drops owning locals via a cleanup stack
  (v1.1.0); values handed to an `extern "C"` callee remain the
  callee's responsibility. On the VM, a recursive closure's
  environment cycle is not reclaimed.
- `nexac build apk` produces debug-signed APKs whose shell
  bundles source/bytecode + web UI; it does not yet execute
  the NEXA VM on-device. The hosted registry is a small-team
  sequential server (one publish token, 900 KB bundles) and
  needs a container host, not Vercel/serverless. `std::mail`
  has implicit TLS only (no STARTTLS).
- Generics are monomorphized per concrete instantiation on both
  targets; type arguments are inferred (no turbofish), and
  expanding recursive instantiation is `NX0501` past 256
  instantiations or type depth 32. Generic `Vector<T>` needs a
  finite-layout element type natively.
- Windows native code (Win32 runtime shim) is built and
  smoke-tested by Windows CI but has **not yet run on a real
  Windows machine**; `repr(C)` struct-by-value FFI is `NX0501`
  there. The Apple app template is unverified (needs
  macOS/Xcode), and the Studio apps are not device-tested.
  See [docs/targets.md](docs/targets.md).
- NPMX resolves path, git, and local-index registry
  dependencies with a backtracking semver solver; there is no
  hosted public registry — publish/search work against a local
  index.
- `cpu: N instructions` budgets are enforced per task on the
  VM (including web-server workers); `cpu: N cores` and native
  cpu are declared-only. `timeout` and `memory` are enforced.
- Embedded NUL bytes truncate native string operations (the VM
  is exact). Aggregate equality is structural on both targets;
  aggregates containing closures or opaque types are `NX0501`
  natively. The VM refuses native FFI (`NX0401`) by design.
- Closures capture by value; parameter types need annotation or
  an expected `fn(A) -> B` type (`NX0228`), and a recursive
  closure needs its `fn` type written out. Match guards may only
  bind copy types (`NX0227`). F-string interpolation has no
  format specifiers like `{x:.2}` yet (`NX0226`).
- `std::json` has no recursive `Json` value type; it validates,
  encodes, and reads top-level object members.

| Milestone | Component | Status |
|---|---|---|
| 1 | Language specification v1, grammar, architecture, ADRs | ✅ Done |
| 2 | Lexer (`nexa-lexer`) + source/diagnostics (`nexa-source`) | ✅ Done |
| 3 | Parser + AST (`nexa-parser`) | ✅ Done |
| 4 | Semantic analysis + type checker (`nexa-semantic`) | ✅ Done |
| 5 | HIR, MIR, ownership analysis (`nexa-hir`, `nexa-mir`) | ✅ Done |
| 6 | Polyglot FFI (C, C++, Rust) + minimal LLVM native backend | ✅ Done |
| 7 | Bytecode + NEXA VM (verified, stack-based) | ✅ Done |
| 8 | Runtime, tasks, resource enforcement | ✅ Done |
| 9 | Standard library, `nexac` CLI, NPMX package manager | ✅ Done |
| 10 | Benchmarks, security review, v0.1.0 release preparation | ✅ Done |

## Language at a glance

- Static, strong typing with inference where unambiguous
- `let` (immutable), `var` (mutable), `const` (compile-time)
- Integers `i8`–`i128` / `u8`–`u128`, `f32`/`f64`, `bool`, `char`,
  `String`, `Array`, `Vector`, `Option`, `Result`
- Ownership, move semantics, borrowing and lifetimes — no mandatory GC
- `task fn`, `spawn`, `await` with a real runtime scheduler (cooperative
  FIFO on the VM, OS threads natively), `Channel<T>`, `sleep_ms`,
  cooperative cancellation — see `examples/runtime/`
- Traits two ways: static dispatch through generic bounds
  (`fn show<T: Area>(x: &T)`) and borrowed trait objects
  (`&dyn Area` / `&mut dyn Area`, vtable dispatch, both targets)
- `async fn` (eager: calling spawns and returns `Task<T>`),
  closures with captures including recursive closures
- `resource` contracts validated by the compiler and enforced by the
  runtime (timeout both targets; memory via VM heap accounting /
  Linux `setrlimit` / Windows job object; `cpu` declared-not-pinned)
- Errors as values (`Option`/`Result`) with `?` propagation, no
  exceptions by default
- String interpolation `f"text {expr}"` (`{{`/`}}` for literal
  braces), match guards `pattern if cond =>`, `for` over ranges
  (`0..n`, `0..=n`, also stored in variables), arrays,
  `Vector<T>` and `String` chars
- Native FFI: call C directly, C++ and Rust through a C ABI bridge,
  with checked ownership annotations (`extern "C"`, `#[repr(C)]`,
  `#[ffi(owned, release = "...")]`) — see
  [specs/ffi-spec.md](specs/ffi-spec.md)
- Diagnostics with file, line, column, stable error codes, source
  context, and did-you-mean suggestions for mistyped names/fields
- Multi-module programs (`use std::strings;`, sibling files, package
  roots) and a standard library written in NEXA — `core`, `strings`,
  `collections`, `io`, `filesystem`, `math`, `time`, `concurrency`,
  `networking` (TCP/UDP/DNS/TLS), `json`, `http` (HTTP/HTTPS
  client), `web` (concurrent TLS server + WebSocket), `gui`,
  `crypto`, `base64`, `datetime`, `regex`, `csv`, `xml`, `db`
  (SQLite), `zip`, `env`, `process`, `test` — running on both
  targets; see
  [docs/stdlib.md](docs/stdlib.md) and `examples/stdlib/`

See [specs/language-spec-v1.md](specs/language-spec-v1.md) and
[specs/grammar.md](specs/grammar.md).

## Quickstart

Install from source (Rust stable; clang needed only for the native
target):

```sh
cargo install --path cli       # installs nexac and nexa
# or, without installing:
cargo build --release          # target/release/nexac and target/release/nexa
./target/release/nexac init demo
cd demo
../target/release/nexac run      # Hello from demo!
../target/release/nexac test     # tests/*.nx on the VM
../target/release/nexac fmt      # format sources
../target/release/nexa           # interactive REPL
```

`nexac` also works on single files (`nexac run examples/hello.nx`,
`nexac build --target native examples/hello.nx`). See
[docs/cli.md](docs/cli.md) for every command.

### New in v1.0.0 (all snippets verified with `nexac`)

Trait objects — one collection, different concrete types
(prints `19` on VM and native):

```nexa
module main;

trait Shape {
    fn area(self: &Self) -> i64;
}

struct Square {
    side: i64,
}

struct Rect {
    w: i64,
    h: i64,
}

impl Shape for Square {
    fn area(self: &Self) -> i64 {
        return self.side * self.side;
    }
}

impl Shape for Rect {
    fn area(self: &Self) -> i64 {
        return self.w * self.h;
    }
}

fn main() -> i32 {
    let square = Square { side: 3 };
    let rect = Rect { w: 2, h: 5 };
    let shapes: Vector<&dyn Shape> = [&square, &rect];
    var total: i64 = 0;
    for shape in shapes {
        total += shape.area();
    }
    print(total);
    return 0;
}
```

`async fn` — eager: the call spawns, `await` collects
(prints `42` then `40`, VM and native):

```nexa
module main;

async fn double(x: i64) -> i64 {
    sleep_ms(1);
    return x * 2;
}

async fn quadruple(x: i64) -> i64 {
    let doubled = await double(x);
    return doubled * 2;
}

fn main() -> i32 {
    print(await double(21));
    print(await quadruple(10));
    return 0;
}
```

HTTPS client + concurrent web server with WebSocket broadcast
(verified with `nexac check`; it is a server, so it runs until
stopped):

```nexa
module main;

use std::http;
use std::web;

fn build_router() -> web::Router {
    var router = web::router();
    web::get(&mut router, &"/", |req| web::html(&"<h1>hi</h1>"));
    web::websocket(&mut router, &"/ws", |message| {
        web::broadcast(message);
        return f"{message}";
    });
    return router;
}

fn fetch() -> Result<i64, String> {
    let response = http::get_url(&"https://example.com/")?;
    return Ok(response.status);
}

fn main() -> i32 {
    match web::serve_concurrent(8080, build_router, 4) {
        Ok(_) => {
            return 0;
        }
        Err(message) => {
            print(message);
            return 1;
        }
    }
}
```

For HTTPS serving use `web::serve_tls(port, router, &"cert.pem",
&"key.pem")` (or `serve_tls_concurrent` with a factory). More:
`examples/dyn_trait.nx`, `examples/async_await.nx`,
`examples/web_app/`.


Projects can depend on other packages by path, resolved by NPMX
and pinned in `nexa.lock` with SHA-256 checksums:

```toml
[dependencies]
mathlib = { path = "../mathlib", version = "^1.2" }
```

```sh
./target/release/nexac run examples/packages/app   # 42, 42
./target/release/nexac tree examples/packages/app
```

Registry dependencies resolve from a local NPMX index with a
backtracking semver solver; `nexac publish` and `nexac search`
manage that index (there is no hosted public registry yet).
See [docs/npmx.md](docs/npmx.md).

## Building

The compiler is written in Rust (stable, edition 2021).

```sh
cargo test --workspace
cargo clippy --workspace --all-targets
cargo fmt --all --check
```

## Repository layout

```
compiler/source/   SourceFile, Span, Diagnostic
compiler/lexer/    Tokenizer for .nx files
compiler/parser/   Recursive-descent parser and AST
compiler/semantic/ Name resolution and type checking
compiler/hir/      Typed, desugared high-level IR
compiler/mir/      Control-flow-graph MIR and ownership analysis
compiler/ffi/      FFI ownership validation and target checks
compiler/driver/   Multi-module loading, stdlib embedding, pipeline driver
package-manager/   NPMX: manifests, semver, path-dependency resolution, lockfiles
cli/               nexac CLI + nexa REPL (init/check/build/run/test/fmt/bench/doc/update/tree)
std/               Standard library sources (.nx, embedded in the driver)
backend/llvm/      LLVM IR backend + clang driver (native executables)
backend/bytecode/  Bytecode format, MIR compiler and verifier
vm/engine/         NEXA VM interpreter (cooperative task scheduler)
runtime/           nexa-runtime contract model + native C runtime
specs/             Language specification, grammar, FFI + bytecode specs
docs/              Architecture, ADRs, CLI + stdlib references, FFI guides
examples/          Example .nx programs (ffi/, vm/, runtime/, stdlib/, packages/)
```

## Contributing

See [CONTRIBUTING.md](CONTRIBUTING.md). Commits follow
[Conventional Commits](https://www.conventionalcommits.org/).

## License

Apache-2.0 — see [LICENSE](LICENSE).

## NEXA Studio (IDE)

Write and run NEXA in the browser or on your phone: **NEXA Studio**
([`studio/`](studio/)) is a VSCode-like IDE with Monaco editing, NEXA
syntax highlighting and completion, multi-file projects saved locally,
an examples gallery (including dyn/async/recursive closures), a
templates section, a replay-based debugger panel (breakpoints,
step, locals, call stack), Arabic UI toggle, and **real execution** — the
NEXA compiler and VM compiled to WebAssembly run your program in the
page (filesystem/networking are stubbed with clear errors in the
browser). See [docs/studio.md](docs/studio.md). Build the WASM engine
with `bash studio/build-wasm.sh`; deploy `studio/` as a static site
(e.g. Vercel).

