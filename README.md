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

NEXA **v0.7.0** (2026-12-27) is the current release; v0.1.0
(2026-12-26) was the first, with all ten milestones below
implemented and tested, and v0.2.0 (2026-12-27) added native
memory freeing, generics monomorphization and the Windows runtime
shim. v0.3.0 adds f-string interpolation (`f"hi {name}"`), match
guards (`Some(x) if x > 10 => ...`), stricter `?` checking (the
function must return the same `Option`/`Result` kind, with the
same error type), stored inclusive ranges that iterate correctly
(`let r = 1..=4; for i in r`), did-you-mean diagnostics,
`std::json` (validate/encode/read members, pure NEXA), a blocking
`std::http` client (HTTP/1.0, no TLS), and
`strings::parse_float`/`bool_to_string`/`char_to_string`/
`uint_to_string`. See `CHANGELOG.md` and
[docs/release-notes-v0.3.0.md](docs/release-notes-v0.3.0.md). v0.4.0 adds closures with captures (`|x| x + 1`), generic `Vector<T>` with `T: Ord`/`T: Eq` bounds, `nexac lsp` + a VS Code extension (`editors/vscode/`), `std::crypto`/`std::base64`/`std::datetime`, and Studio 0.4.0 (terminal, find/replace, Arabic UI choice). See [docs/release-notes-v0.4.0.md](docs/release-notes-v0.4.0.md). v0.5.0 adds traits with static dispatch (`trait`/`impl Trait for Type`/`T: Area` bounds, no `dyn`), structured concurrency (`try_recv`/`recv_timeout`/`await_timeout`, task groups, `select2`), NPMX git/registry dependencies with `nexac add`, a VM debugger (`nexac debug`), native aggregate equality and `const String` fixes, and multi-file Studio projects in the browser. See [docs/release-notes-v0.5.0.md](docs/release-notes-v0.5.0.md). v0.6.0 is an audit/fix release (LSP/NPMX/debugger hardening) with `std::regex`/`csv`/`xml`. v0.7.0 adds the `std::web` server framework (routing, JSON, static files, WebSocket), UDP/DNS networking, `std::gui` localhost UI, `nexac new --template cli|web|android|desktop|apple` app templates (docs/targets.md), and enforced `cpu: N instructions` VM budgets. See [docs/release-notes-v0.7.0.md](docs/release-notes-v0.7.0.md).
It is still a young language, and nothing is advertised before it
works and is tested.

### Known limitations (v0.7.0)

- Native memory is freed at scope exit/drop (strings, vectors,
  nested aggregates, queued channel elements, un-awaited task
  results), but values still live across a panic are not dropped
  (panic unwinds by longjmp/exit, not through destructors).
- Generics are monomorphized per concrete instantiation on both
  targets; type arguments are inferred (no turbofish syntax), and
  expanding recursive instantiation is `NX0501` past 256
  instantiations or type depth 32.
- Windows native target runs through a Win32 runtime shim
  (SRWLOCK/condition variables/CreateThread/Winsock2/job-object
  memory limit). It is syntax-checked against Win32 declarations
  and built/smoke-tested by Windows CI, but has **not yet run on a
  real Windows machine**. `repr(C)` struct-by-value FFI is `NX0501`
  on Windows (Win64 ABI classification not implemented); scalar and
  pointer FFI works there.
- Generic `Vector<T>` works for finite-layout element types on
  both targets; infinite-layout element types are `NX0501`
  natively. No generic owned `get<T>`/borrowed `filter` (would
  duplicate move-type ownership); use indexing or `filter_owned`.
  User traits work as static generic bounds; no `dyn Trait`,
  default methods, associated types, supertraits, or arithmetic
  bounds yet.
- Embedded NUL bytes truncate native string operations (the VM is
  exact).
- Aggregate equality is structural on both targets; aggregates
  containing closures or opaque types are still `NX0501` natively.
- `cpu: N instructions` budgets are enforced per task on the VM;
  `cpu: N cores` and native cpu are declared-only. `timeout` and
  `memory` are enforced. The web/gui servers are sequential
  (one connection at a time) with no TLS; Apple app templates are
  unverified (need macOS/Xcode).
- NPMX resolves path, git, and local-index registry dependencies
  (`nexac add`); there is no hosted public registry, the index is a
  local TOML file, and one version per package name is resolved
  (no version solver).
- The VM target refuses native FFI (`NX0401`) by design. Native
  cancellation is cooperative and native deadlock is not detected
  (a `timeout` contract is the hard bound).
- Closures capture by value; no self-recursive closure binding
  (use a named `fn`), and parameter types need annotation or an
  expected `fn(A) -> B` type (`NX0228`). Match guards may only
  bind copy types (`NX0227`), because a failed guard must leave the
  scrutinee intact for later arms. F-string interpolation formats
  `String`/`bool`/`char`/floats/integers up to 64 bits (`NX0226`
  otherwise; no format specifiers like `{x:.2}` yet).
- `std::json` has no recursive `Json` value type (native
  `Vector<T>` limits make one impossible on both targets today);
  it validates, encodes, and reads top-level object members.
  `std::http` is HTTP/1.0 only: no TLS, redirects, chunked
  decoding, or compression.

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
  `networking` (blocking TCP), `json`, `http` (blocking HTTP/1.0
  client) — running on both targets; see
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

Registry dependencies are not available yet and fail with a clear
diagnostic. See [docs/npmx.md](docs/npmx.md).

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
an examples gallery, Arabic UI toggle, and **real execution** — the
NEXA compiler and VM compiled to WebAssembly run your program in the
page (filesystem/networking are stubbed with clear errors in the
browser). See [docs/studio.md](docs/studio.md). Build the WASM engine
with `bash studio/build-wasm.sh`; deploy `studio/` as a static site
(e.g. Vercel).

