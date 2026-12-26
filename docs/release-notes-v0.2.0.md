# NEXA v0.2.0

Second release of NEXA (Next-generation Execution Architecture), a
statically, strongly typed systems programming language with hybrid
execution — native code through LLVM or bytecode on the NEXA VM —
and first-class resource contracts. v0.2.0 (2026-12-27) is about
making the native target complete and honest: memory is freed,
generics compile, Windows gets a native runtime, and VM/native
semantics match — verified by 329 tests, clippy (pedantic) and
rustfmt clean, zero external Rust dependencies.

> بالعربي: إصدار 0.2.0 يحرّر الذاكرة بالهدف native، يشغّل الـgenerics
> على الهدفين، يضيف runtime لويندوز وحزمة أندرويد/Termux جاهزة،
> ويصلح مساواة النصوص. شرح سريع بالعربي: `docs/guide-ar.md`.

## Install

Linux / macOS (one line):

```sh
curl -fsSL https://raw.githubusercontent.com/alexiq01/NEXA/main/install.sh | sh
```

Windows (PowerShell):

```powershell
irm https://raw.githubusercontent.com/alexiq01/NEXA/main/install.ps1 | iex
```

Android (Termux): install Termux from F-Droid (the Play Store build
is outdated), then inside Termux:

```sh
pkg install curl
curl -fsSL https://raw.githubusercontent.com/alexiq01/NEXA/main/install.sh | sh
nexac version
```

The installer detects Termux and installs the
`aarch64-linux-android` asset into `$PREFIX/bin`. (Linux-gnu
prebuilt binaries do not run on Android/bionic — do not download
those for a phone. Building from source in Termux also works:
`pkg update && pkg install rust clang git`, clone, then
`cargo install --path cli`.)

From source (Rust stable; clang required only for the native
target):

```sh
git clone https://github.com/alexiq01/NEXA.git
cd NEXA
cargo install --path cli    # installs nexac and nexa
nexac init demo && cd demo && nexac run
```

The installers verify SHA-256 checksums against the published
`SHA256SUMS`. Pin this version with `NEXA_VERSION=v0.2.0`. Full
guide: [docs/install.md](install.md).

## What's new in 0.2.0

- **Native memory freeing.** Strings, vectors and nested aggregates
  (structs/enums/`Option`/`Result`/tuples/arrays containing them),
  queued channel elements and un-awaited task results are freed at
  scope exit/drop on the native target, via MIR `Drop` insertion
  and per-type drop glue — including reassignment, early
  return/break/continue and discarded temporaries. In v0.1.0 these
  leaked until process exit. `NEXA_ALLOC_STATS=1` prints live/total
  registered allocations at native process exit for leak checking;
  the differential test suite requires zero live allocations.
- **Generics monomorphization.** Generic functions, structs, enums
  and `impl` methods now compile on both the VM and native targets
  for each concrete instantiation used (in v0.1.0 they were
  `NX0501` natively). Type arguments are inferred from
  arguments/destination/expected type — there is no turbofish
  syntax. Expanding recursive instantiation is rejected with
  `NX0501` past 256 instantiations or type depth 32.
- **Windows native runtime.** The C runtime has a Win32 platform
  shim (SRWLOCK/CONDITION_VARIABLE mutexes and condition variables,
  CreateThread tasks, SwitchToThread/Sleep,
  GetSystemTimeAsFileTime, Winsock2 TCP, job-object process memory
  limit replacing `setrlimit`), and `--target native` is no longer
  rejected on Windows. Honest status: the shim is syntax-checked
  against faithful Win32/Winsock declarations
  (`scripts/check-windows-runtime.sh`) and built/smoke-tested by
  Windows CI, but it has **not yet run on a real Windows machine**.
  `repr(C)` struct-by-value FFI stays `NX0501` on Windows (Win64
  ABI classification not implemented); scalar and pointer FFI
  works.
- **String/reference equality parity fix.** Native reference
  equality compared addresses, so `&String == &String` was `false`
  for distinct strings with equal contents while the VM compared
  contents. Native reference equality now compares pointees:
  string equality is content-based for owned, borrowed
  (`&String`/`&mut String`, nested references) and literal operands,
  for both `==` and `!=`, with differential VM/native tests.
  Aggregate equality (structs/enums/`Option`/`Result`/`Vector`/
  tuples/arrays, owned or through a reference) remains `NX0501` on
  the native target instead of silently comparing addresses; the
  VM deep-compares aggregates.
- **Standard library additions** (both targets,
  differential-tested, no new intrinsics): `strings::replace`,
  `collections::sort_str` / `reverse_str`,
  `math::min_i64`/`max_i64`/`min_f64`/`max_f64`/`pow_i64`, and
  generic `core::is_some<T>` / `is_none<T>` / `unwrap_or<T>`.
- **Examples and docs.** `examples/calculator.nx`,
  `examples/guessing_game.nx` (deterministic seed) and
  `examples/word_count.nx`, all verified identical on VM and
  native. Arabic quickstart [docs/guide-ar.md](guide-ar.md) (every
  snippet verified on both targets).
- **REPL.** Multi-line input now continues on unbalanced `()`/`[]`
  and trailing operators, and braces inside
  strings/char literals/comments no longer trigger continuation.
- **Installation for every platform.** `install.sh` (Linux/macOS/
  Termux) and `install.ps1` (Windows) one-line installers with
  SHA-256 verification, packaging scripts producing
  `nexa-v<version>-<target>.tar.gz`/`.zip` assets plus
  `SHA256SUMS`, and a tag-triggered release workflow building six
  platform assets, now including Android/Termux ARM64
  cross-compiled with the Android NDK (build-verified in CI,
  device-verified in Termux).

## Performance

Measured numbers and methodology: [docs/benchmarks.md](benchmarks.md)
(re-run for v0.2.0 on 2026-12-27, same shared VM as v0.1.0).
Headline: native fib(25) 2.09 ms vs C 1.22 ms / Rust 1.71 ms;
native strings 56.5 ms vs 60.4 ms in v0.1.0 — memory freeing shows
no measurable regression (within noise) while bounding peak memory
by live data instead of all intermediates. No superiority is
claimed — the native backend emits unoptimized IR and the VM has
no JIT yet.

## Upgrade notes (from v0.1.0)

- No source changes are required: v0.1.0 programs compile and run
  unchanged on both targets. Re-run the one-line installer (or
  `git pull && cargo install --path cli`) to upgrade; `nexac
  version` should print `nexac 0.2.0`.
- Behavior fix: `&String == &String` (and other reference
  equality) now compares contents/pointees natively, matching the
  VM. Programs that accidentally relied on the old address
  comparison will see different (correct) results.
- Native aggregate equality through a reference (`&struct ==
  &struct`, etc.) is now a clear `NX0501` compile error instead of
  silently comparing addresses; compare fields explicitly, or use
  the VM target, which deep-compares aggregates.
- Native programs now free memory at scope exit/drop, so
  long-running native programs should use substantially less
  memory. Values still live across a panic are not dropped.
- Generic code that was `NX0501` on the native target in v0.1.0
  now compiles there; no turbofish syntax was added, type
  arguments are inferred.
- On Windows, `--target native` is now attempted through the Win32
  shim instead of failing with `NX0501` (except `repr(C)`
  struct-by-value FFI, still `NX0501`). It is CI-smoke-tested, not
  yet verified on a real Windows machine — please report results.
- The installers' fallback version (when the latest release cannot
  be determined) is now `v0.2.0`.

## Known limitations

- Values live across a panic are not dropped natively (panic
  unwinds by longjmp/exit, not through destructors).
- Generics: no turbofish; expanding recursive instantiation is
  `NX0501` past 256 instantiations or type depth 32.
- Windows native runtime (Win32 shim) has not yet run on a real
  Windows machine; CI smoke tests only. `repr(C)` struct-by-value
  FFI is `NX0501` on Windows.
- Native `Vector<T>` supports `i64` and `String` elements only.
- Embedded NUL bytes truncate native string operations (the VM is
  exact).
- Aggregate equality is `NX0501` on the native target (the VM
  deep-compares aggregates).
- `cpu` resource contracts are declared-only (validated, not
  pinned/enforced); `timeout` and `memory` are enforced. Native
  cancellation is cooperative; native deadlock is not detected (a
  `timeout` contract is the hard bound).
- NPMX resolves path dependencies only; no public registry yet.
  Registry dependencies fail with a clear diagnostic.
- The VM target refuses native FFI (`NX0401`) by design. No JIT
  and no self-hosting compiler yet.

## Downloads

| System | Asset |
|---|---|
| Linux x86_64 | `nexa-v0.2.0-x86_64-unknown-linux-gnu.tar.gz` |
| Linux ARM64 | `nexa-v0.2.0-aarch64-unknown-linux-gnu.tar.gz` |
| Windows x86_64 | `nexa-v0.2.0-x86_64-pc-windows-msvc.zip` |
| macOS Intel | `nexa-v0.2.0-x86_64-apple-darwin.tar.gz` |
| macOS Apple Silicon | `nexa-v0.2.0-aarch64-apple-darwin.tar.gz` |
| Android/Termux ARM64 | `nexa-v0.2.0-aarch64-linux-android.tar.gz` |
| Checksums | `SHA256SUMS` |

Each archive contains `nexac`, `nexa`, `README.md`, `LICENSE`, and
`examples/hello.nx`. Assets are built and smoke-tested by the
release workflow (the Android asset is build-verified in CI and
device-verified in Termux); verify with `SHA256SUMS` as described
in [docs/install.md](install.md).

## License

Apache-2.0.
