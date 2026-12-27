# NEXA v0.5.0

Fifth release of NEXA (Next-generation Execution Architecture), a
statically, strongly typed systems programming language with hybrid
execution — native code through LLVM or bytecode on the NEXA VM —
and first-class resource contracts. v0.5.0 (2026-12-27) closes the
known VM/native parity gaps, adds traits and structured concurrency,
gives NPMX git/registry dependencies, ships a VM debugger, and makes
Studio projects multi-file in the browser. Verified by 405 tests,
clippy and rustfmt clean, zero external Rust dependencies.

> بالعربي: إصدار 0.5.0 يضيف الـtraits، تزامن منظّم (timeouts ومجموعات
> مهام)، حزم git/registry بـNPMX ويا `nexac add`، مصحّح `nexac debug`،
> مشاريع متعددة الملفات بـNEXA Studio، ويصلح مساواة الـaggregates
> و`const String` على الهدف native. الدليل العربي: `docs/guide-ar.md`.

## Install

Linux / macOS / Android (Termux), one line:

```sh
curl -fsSL https://raw.githubusercontent.com/alexiq01/NEXA/main/install.sh | sh
```

Windows (PowerShell):

```powershell
irm https://raw.githubusercontent.com/alexiq01/NEXA/main/install.ps1 | iex
```

From source (Rust stable; clang only for the native target):

```sh
git clone https://github.com/alexiq01/NEXA.git
cd NEXA
cargo install --path cli    # installs nexac and nexa
nexac init demo && cd demo && nexac run
```

Or write and run NEXA in the browser at
<https://nexa-studio-tau.vercel.app> (NEXA Studio, real VM compiled
to WebAssembly). Full guide: [docs/install.md](install.md).

## What's new in 0.5.0

- **Traits (static dispatch)** — `trait Area { fn area(self: &Self) -> f64; }`,
  `impl Area for Circle { ... }`, generic bounds `fn show<T: Area>(x: &T)`
  combining with `+` and builtin `Ord`/`Eq`. Monomorphized on both
  targets, cross-module included. No vtable: `dyn Trait` is `NX0104`
  pointing at bounds; trait/impl errors are `NX0230`. No default
  methods, associated types/consts, supertraits, or generic traits yet.
- **Structured concurrency** — `ch.try_recv()`, `ch.recv_timeout(ms)`,
  `handle.await_timeout(ms)` (consumes the handle, cancels the task on
  timeout), `std::concurrency` task groups and `select2`. `async fn`
  is `NX0105` pointing at `task fn` + `spawn`/`await`. Bytecode format
  is now **v5**; old `.nxbc` files are rejected.
- **NPMX registry + git dependencies** — a local TOML index (no hosted
  registry is claimed), `nexac add <pkg>[@constraint] [--index <path>]`,
  git dependencies cloned via system git into a cache, SHA-256 checksum
  pins verified on every resolution, lockfile records the exact commit.
  Path dependencies work as before. See [docs/npmx.md](npmx.md).
- **`nexac debug`** — VM debugger REPL over stdin: breakpoints
  (`break [file:]<line>`), `step`/`next`, `locals`/`print`, `list`,
  `where`. VM-only, line granularity, no expression evaluation. See
  [docs/debugger.md](debugger.md).
- **NEXA Studio 0.5.0** — multi-file projects run in the browser with
  diagnostics attributed to the right file and line, multi-file /
  traits / crypto examples, terminal tab completion and history. No
  debugger panel yet (needs a VM stepping API exposed to WASM).

## Fixed

- Native `const String` globals link correctly; const evaluation
  matches the VM (concat, logic, comparisons, alias chains); cyclic
  consts are `NX0216`.
- Aggregate equality (`==`/`!=` on structs/enums/`Option`/`Result`/
  `Vector`/arrays/ranges, nested, owned or through references) compiles
  natively with exact VM semantics (NaN, `-0.0`, ownership) instead of
  `NX0501`. Aggregates containing closures/opaque types remain `NX0501`
  natively.

## Known limitations

Values live across a panic are not dropped natively; embedded NUL
truncates native strings; `cpu` contracts are declared, not enforced;
no `dyn Trait`/`async fn` (diagnostics point at the supported form);
NPMX has no hosted registry and resolves one version per package name;
Studio has no debugger panel and no NPMX package roots in the browser;
Windows native is CI-verified, not yet run on a real Windows machine;
cancelling a native task may leak owned locals at the cancellation
point (pre-existing, VM unaffected).

Apache-2.0.
