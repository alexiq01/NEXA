# Changelog

All notable changes to NEXA are documented here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and the project
uses [Semantic Versioning](https://semver.org/).

## [Unreleased]

### Added

- Language Specification v1 (draft) and formal EBNF grammar (`specs/`).
- Architecture document and ADR 0001 (hybrid execution, resource model).
- `nexa-source` crate: `SourceFile`, `Span`, and diagnostics with stable
  error codes, line/column resolution and source-context rendering.
- `nexa-lexer` crate (Milestone 2): full tokenizer for `.nx` files —
  keywords, identifiers, lifetimes, integer/float/string/char/bool
  literals, operators, nested block comments — with error recovery and
  diagnostics `NX0001`–`NX0006`.
- `nexa-parser` crate (Milestone 3): AST and recursive-descent parser for
  the full v1 grammar — items, generics, types, statements, expressions
  with grammar precedence, patterns, resource blocks, `spawn`/`await` —
  with error recovery and diagnostics `NX0101`–`NX0108`.
- `nexa-semantic` crate (Milestone 4): symbol table, lexical scopes and
  a strict type checker — inference with literal adoption, literal range
  checks, immutability, operator/call/field/index rules, return and
  control-flow checks, struct literals, enum construction, exhaustive
  match checking for enums/`Option`/`Result`/`bool`, const-expression
  validation, `spawn`/`await` checking, resource-block validation and
  `main` signature checking — diagnostics `NX0201`–`NX0224`, with an
  `Unknown` recovery type so errors do not cascade.
- `nexa-hir` crate (Milestone 5): typed, desugared high-level IR —
  names resolved to locals, every expression typed, `for` loops as an
  explicit iteration protocol, compound assignment and `?` desugared,
  method calls as named calls with explicit `self`, typed constants.
  `nexa-semantic` now also exposes per-expression types and resolved
  definitions/methods for lowering.
- `nexa-mir` crate (Milestone 5): control-flow-graph MIR (basic blocks,
  locals, places, rvalues, call/spawn/await/switch terminators) as the
  shared input for the VM and LLVM backends, a deterministic textual
  dump, and ownership analysis as dataflow over the CFG — move/copy
  tracking at field granularity, possibly-moved joins, loop fixpoints,
  non-lexical borrow liveness, reinitialization and dangling-reference
  checks — diagnostics `NX0301`–`NX0308`. Includes the full front-end
  `check_source` pipeline with stage short-circuiting. See ADR 0002.
- Polyglot native interoperability (Milestone 6, reordered — see
  ADR 0003): `extern "C"` blocks with `#[link]`, opaque types, raw
  pointers, `#[repr(C)]` structs, `extern "C" fn` callbacks, `as`
  casts, contextual `null` and `is_null`; FFI-safe type checking and
  ownership annotations (`borrowed`/`owned`/`nullable`) with diagnostics
  `NX0401`–`NX0408`. C is called directly; C++ and Rust through C ABI
  bridges with exceptions/panics caught at the boundary.
- `nexa-ffi` crate: owned-pointer discharge validation (leak, double
  release, wrong release) and target checks (native FFI on the VM
  target is `NX0401`).
- `nexa-llvm` crate (`backend/llvm`): minimal real native backend —
  MIR to LLVM IR text, clang compile/link driver with library/include
  options, System V struct coercion (`byval`/`sret` for large structs),
  missing-symbol mapping to `NX0405`, and `NX0501` for unsupported
  constructs. `examples/hello.nx` compiles natively and prints
  `NEXA is running!` / `300`.
- FFI integration tests compiling real C, C++ and Rust fixture
  libraries (static and dynamic linking, struct by value/pointer,
  callbacks, ownership transfer, null handling), FFI specification
  with ABI compatibility matrix (`specs/ffi-spec.md`), guides
  (`docs/ffi-c.md`, `docs/ffi-cpp.md`, `docs/ffi-rust.md`), ADR 0003,
  and `examples/ffi/*.nx`. The bytecode VM moves to a later milestone.
- Example program `examples/hello.nx` (the v0.1.0 acceptance program).
- CI workflow definition (`.github/workflows/ci.yml`): build, test,
  rustfmt check and Clippy on Linux, Windows and macOS. Note: pushing it
  needs the GitHub App `workflows` permission, which is not yet granted,
  so it is not live on GitHub yet.
