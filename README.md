# NEXA

**Next-generation Execution Architecture** — a new systems programming
language with a hybrid execution model and a first-class resource system.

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

Android (Termux): install Termux from F-Droid, then
`pkg update && pkg install rust clang git`, clone, and
`cargo install --path cli` — see the
[Termux section](docs/install.md#android-termux). (Linux-gnu prebuilt
binaries do not run on Android; an `aarch64-linux-android` prebuilt
asset joins the releases from the next one.)

Prebuilt binaries for Linux (x86_64/ARM64), Windows x86_64, and macOS
(Intel/Apple Silicon) are attached to each
[GitHub Release](https://github.com/alexiq01/NEXA/releases) with SHA-256
checksums. Or build from source on any platform:

```sh
git clone https://github.com/alexiq01/NEXA.git
cd NEXA
cargo install --path cli
nexac init hello && cd hello && nexac run
```

Full guide — per-OS prerequisites, checksum verification, PATH setup,
update/uninstall: [docs/install.md](docs/install.md). Note: on Windows
only the VM target is supported for now; `--target native` fails with
a clear `NX0501` diagnostic (the native runtime is POSIX-based).

## Status

NEXA **v0.1.0** is the first release: all ten milestones below are
implemented and tested (300+ tests). It is still a young language —
known limitations are listed in
[docs/release-notes-v0.1.0.md](docs/release-notes-v0.1.0.md) — and
nothing is advertised before it works and is tested.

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
  Linux `setrlimit`; `cpu` declared-not-pinned)
- Errors as values (`Option`/`Result`), no exceptions by default
- Native FFI: call C directly, C++ and Rust through a C ABI bridge,
  with checked ownership annotations (`extern "C"`, `#[repr(C)]`,
  `#[ffi(owned, release = "...")]`) — see
  [specs/ffi-spec.md](specs/ffi-spec.md)
- Diagnostics with file, line, column, stable error codes and source context
- Multi-module programs (`use std::strings;`, sibling files, package
  roots) and a standard library written in NEXA — `core`, `strings`,
  `collections`, `io`, `filesystem`, `math`, `time`, `concurrency`,
  `networking` (blocking TCP) — running on both targets; see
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
