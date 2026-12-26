# NEXA Architecture

NEXA is implemented in Rust as a Cargo workspace of small crates, one per
compiler stage. Each crate has one responsibility, a public internal
interface, unit tests, and no dependency on later stages.

## Pipeline

```
.nx source
   │
   ▼
nexa-source     SourceFile, Span, Diagnostic (shared by every stage)
   │
   ▼
nexa-lexer      tokens with spans            [Milestone 2 — done]
   │
   ▼
nexa-parser     AST                          [Milestone 3 — done]
   │
   ▼
nexa-semantic   name resolution, type check  [Milestone 4 — done]
   │
   ▼
nexa-hir        desugared high-level IR      [Milestone 5 — done]
   │
   ▼
nexa-mir        control-flow graph, ownership analysis  [Milestone 5 — done]
   │
   ├──► nexa-bytecode ──► NEXA VM            [Milestone 6]
   └──► nexa-llvm ──────► native executable  [Milestone 7]
```

Supporting crates arrive with their milestones: `nexa-runtime` (memory,
scheduler, resources, I/O — Milestone 8), the standard library
(Milestone 9), `nexac` CLI and NPMX (Milestone 9).

## Rules

1. **One direction.** A crate may only depend on earlier pipeline stages.
2. **Spans everywhere.** Every token, AST node and IR instruction that can
   be blamed for an error carries a `Span` into its `SourceFile`.
3. **Diagnostics, not panics.** User input must never crash the compiler.
   Stages collect `Diagnostic`s with stable `NXxxxx` codes and recover.
4. **No fake features.** A stage or command is only advertised once it is
   implemented and tested. Unimplemented paths say so explicitly.
5. **Same semantics, both targets.** VM and native backends consume the
   same MIR; a behavior difference between targets is a bug.
6. **No `unsafe` in the compiler itself** (`unsafe_code = "forbid"` in the
   workspace lints) unless a future ADR documents an exception.

## Repository layout

```
compiler/
  source/     nexa-source
  lexer/      nexa-lexer
  parser/     nexa-parser
  semantic/   nexa-semantic
  hir/        nexa-hir
  mir/        nexa-mir (includes ownership analysis)
  ...
specs/        language specification and grammar
docs/         architecture and ADRs
examples/     .nx programs that must keep working
tests/        cross-crate integration tests (as stages land)
```

Directories are created when their milestone starts, not as empty
placeholders.
