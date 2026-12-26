# NEXA v0.1.0

First release of NEXA (Next-generation Execution Architecture), a
statically, strongly typed systems programming language with hybrid
execution — native code through LLVM or bytecode on the NEXA VM — and
first-class resource contracts.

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

Prints `NEXA is running!` and `300` on both targets.

## Install

From source (Rust stable; clang required only for the native target):

```sh
git clone https://github.com/alexiq01/NEXA.git
cd NEXA
cargo install --path cli    # installs nexac and nexa
nexac init demo && cd demo && nexac run
```

## What's in 0.1.0

- **Language**: `let`/`var`/`const`, integers `i8`–`i128`/`u8`–`u128`,
  `f32`/`f64`, `bool`, `char`, `String`, `Array`, `Vector`, `Option`,
  `Result`, structs, enums, traits, generics, exhaustive `match`,
  errors as values. Static strong typing with inference, no implicit
  numeric conversions.
- **Memory safety**: ownership, move semantics, borrowing and
  non-lexical lifetimes checked as dataflow over MIR; no mandatory
  GC; `unsafe` is the documented boundary for raw pointers and FFI.
- **Two execution targets, one semantics**: LLVM native backend
  (MIR → LLVM IR → clang) and a verified stack-based bytecode VM
  (`.nxbc`), with differential tests asserting identical output.
- **Polyglot FFI**: call C directly; C++ and Rust through C ABI
  bridges with exceptions/panics caught at the boundary.
  `extern "C"`, `#[repr(C)]`, callbacks, ownership annotations
  (`owned`/`borrowed`/`nullable`) with leak and double-release checks.
- **Runtime**: `task fn` / `spawn` / `await`, channels, cooperative
  cancellation, sleep — cooperative scheduler on the VM, OS threads
  natively. Deadlock detection on the VM.
- **Resource contracts**: `resource { memory, cpu, timeout }`
  declared in source, validated by the compiler, enforced by the
  runtime (timeout both targets; memory via VM heap accounting /
  Linux `setrlimit`), with declared-vs-enforced always reported.
- **Standard library** written in NEXA: core, strings, collections,
  io, filesystem, math, time, concurrency, blocking TCP networking.
- **Tooling**: `nexac` CLI (init/check/build/run/compile/test/fmt/
  bench/doc/update/tree/target/version), `nexa` REPL, and NPMX
  package manager (path dependencies, semver constraints, SHA-256
  lockfile integrity).
- **Diagnostics**: stable error codes `NX0001`–`NX0908` with file,
  line, column, source context and suggested fixes.
- 300+ tests, clippy pedantic and rustfmt clean, zero external Rust
  dependencies.

## Performance

Measured numbers and methodology: [docs/benchmarks.md](benchmarks.md).
Headline: native fib(25) 1.78 ms vs C 1.18 ms / Rust 2.00 ms on the
benchmark VM; the interpreter VM is ~180x slower than native on
compute-bound code. No superiority is claimed — the native backend
emits unoptimized IR and the VM has no JIT yet.

## Security

Self-review with fuzz harnesses and two fixed defects (native channel
allocation overflow, NPMX symlink-cycle hang):
[docs/security-review-v0.1.md](security-review-v0.1.md).

## Known limitations

- Native backend supports a subset; unsupported constructs (e.g.
  generic monomorphization) fail with `NX0501`, never miscompile.
  ABI verified on x86-64 Linux (System V) only. On Windows the
  native target is not supported yet (the native runtime is
  POSIX/pthread-based): `nexac build/run --target native` fails with
  a clear `NX0501` diagnostic — use the VM target on Windows.
- Native strings/vectors leak until process exit; embedded NUL bytes
  truncate native string operations (VM is exact).
- VM refuses native FFI (`NX0401`) by design.
- `cpu` resource contracts are declared, not enforced (no pinning).
  Native cancellation is cooperative; native deadlock is not
  detected (timeout contract is the hard bound).
- NPMX has no public registry yet; path dependencies only. Registry
  dependencies fail with a clear diagnostic.
- No JIT, no self-hosting compiler yet, formatter preserves comments
  at line level only, REPL re-runs session history per evaluation.

## License

Apache-2.0.


## Downloads

| System | Asset |
|---|---|
| Linux x86_64 | `nexa-v0.1.0-x86_64-unknown-linux-gnu.tar.gz` |
| Linux ARM64 | `nexa-v0.1.0-aarch64-unknown-linux-gnu.tar.gz` |
| Windows x86_64 | `nexa-v0.1.0-x86_64-pc-windows-msvc.zip` |
| macOS Intel | `nexa-v0.1.0-x86_64-apple-darwin.tar.gz` |
| macOS Apple Silicon | `nexa-v0.1.0-aarch64-apple-darwin.tar.gz` |
| Android/Termux ARM64 | `nexa-v0.1.0-aarch64-linux-android.tar.gz` (added by the updated release workflow; appears from the next release — until then build in Termux from source, see docs/install.md) |
| Checksums | `SHA256SUMS` |

One-line install (Linux/macOS):
`curl -fsSL https://raw.githubusercontent.com/alexiq01/NEXA/main/install.sh | sh`

One-line install (Windows PowerShell):
`irm https://raw.githubusercontent.com/alexiq01/NEXA/main/install.ps1 | iex`

Assets are built and smoke-tested by the release workflow; verify with
`SHA256SUMS` as described in [docs/install.md](install.md).
