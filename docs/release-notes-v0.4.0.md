# NEXA v0.4.0

Fourth release of NEXA, a statically, strongly typed systems
programming language with hybrid execution (LLVM native + bytecode
VM) and first-class resource contracts. v0.4.0 adds closures,
generic vectors, editor tooling and three stdlib modules.

> بالعربي: إصدار 0.4.0 يضيف الدوال المغلقة (closures) مع الالتقاط،
> `Vector<T>` عامة، خادم لغة LSP وإضافة VS Code، ومكتبات
> crypto/base64/datetime. الدليل العربي: `docs/guide-ar.md`.
> بيئة التطوير: https://nexa-studio-tau.vercel.app

## Install

Linux / macOS / Android (Termux), one line:

```sh
curl -fsSL https://raw.githubusercontent.com/alexiq01/NEXA/main/install.sh | sh
```

Windows (PowerShell):

```powershell
irm https://raw.githubusercontent.com/alexiq01/NEXA/main/install.ps1 | iex
```

From source: `git clone https://github.com/alexiq01/NEXA.git &&
cd NEXA && cargo install --path cli`. Full guide:
[docs/install.md](install.md).

## What's new

- **Closures with captures** — `|x| x + 1`, `|x: i64| { ... }`,
  `|| 42`; type `fn(A) -> B`; VM + native parity, leak-free.
  Captures by value (Copy copied, non-Copy moved). Closures are
  values: pass/store/return; named functions coerce. Higher-order
  `collections::map/fold/for_each/any/all` and owned variants.
- **Generic `Vector<T>`** for finite-layout element types on both
  targets; builtin bounds `T: Ord` / `T: Eq`; generic
  `core::min/max/clamp`, `sort`, `contains`.
- **`nexac lsp`** — stdio JSON-RPC language server: diagnostics,
  hover, completion, go-to-definition, document symbols. VS Code
  extension in `editors/vscode/` (dependency-free LSP client).
- **`std::crypto`** SHA-256/HMAC-SHA-256 (pure NEXA, FIPS 180-4 /
  RFC 4231 vectors), **`std::base64`** (RFC 4648 + hex),
  **`std::datetime`** (UTC, ISO-8601).
- **NEXA Studio 0.4.0** — terminal commands, find/replace,
  minimap/wrap toggles, Arabic first-visit choice, closures/json/
  pipeline examples.

## Known limitations

No self-recursive closures; closure parameter types need annotation
or expected type. No generic owned `get<T>`/borrowed `filter`;
bounds are `Ord`/`Eq` only. Aggregate equality is VM-only
(`NX0501` native). `cpu` contracts declared-only. NPMX path deps
only. Studio WASM engine is single-file (multi-file imports get a
clear notice; use `nexac` locally). Windows native CI-verified,
not yet run on a real Windows machine.

Apache-2.0.
