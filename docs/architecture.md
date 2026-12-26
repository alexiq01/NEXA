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
   │            (+ nexa-ffi ownership/target validation, Milestone 6)
   ├──► nexa-llvm ──────► native executable  [Milestone 6 — done]
   └──► nexa-bytecode ──► nexa-vm (NEXA VM)  [Milestone 7 — done]

nexa-runtime       resource-contract model + declared-vs-enforced
                   reporting [Milestone 8 — done]; runtime/native/
                   holds the C runtime (pthread tasks, channels,
                   watchdog timeout, Linux setrlimit) the LLVM driver
                   links when a program needs it. The VM scheduler is
                   cooperative and deterministic (FIFO, virtual sleep
                   clock, deadlock diagnostic NX0704).
```

Milestone 9 Stage 1 adds `compiler/driver` (`nexa-driver`) above the
pipeline: it loads an entry file plus modules reached through `use`
(standard library modules embedded from `std/*.nx`, sibling files,
and programmatic package roots), merges the ASTs with name mangling
and per-file span offsets, and exposes check/bytecode/native/VM
entry points. The standard library is written in NEXA on reserved
`__nexa_` intrinsics implemented on both targets (bytecode v3
`Intrinsic` instruction; native C runtime functions). Stage 2 adds
the `nexac` CLI and `nexa` REPL (`cli/`) on the driver API. Stage 3
adds NPMX (`package-manager/`, `nexa-npmx`): path-dependency
resolution (transitive, diamond-deduplicated, cycle/conflict
diagnostics `NX09xx`), semver constraints, and a `nexa.lock`
lockfile with SHA-256 integrity checksums, wired into the CLI as
driver module roots plus `nexac update`/`nexac tree`. Registry
dependencies are an explicit not-yet (`NX0905`). See ADR 0006,
ADR 0007, `docs/stdlib.md`, `docs/cli.md` and `docs/npmx.md`.

Milestone 6 was reordered (ADR 0003): polyglot native interoperability
needed a native backend first, so `backend/llvm` (MIR → LLVM IR text →
clang compile/link, with System V struct coercion and `NX0501` for
unsupported constructs) and `compiler/ffi` (ownership-annotation
validation, VM-target rejection) landed before the bytecode VM.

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
package-manager/ nexa-npmx: manifests, semver, resolution, lockfiles [Milestone 9 Stage 3]
cli/          nexa-cli: nexac command + nexa REPL [Milestone 9 Stage 2]
compiler/
  source/     nexa-source
  lexer/      nexa-lexer
  parser/     nexa-parser
  semantic/   nexa-semantic
  hir/        nexa-hir
  mir/        nexa-mir (includes ownership analysis)
  ffi/        nexa-ffi (FFI ownership validation, target checks)
  driver/     nexa-driver (multi-module loading, stdlib, pipeline driver)
std/          standard library sources (.nx, embedded in nexa-driver)
backend/
  llvm/       nexa-llvm (LLVM IR backend and clang driver)
  bytecode/   nexa-bytecode (format, MIR compiler, verifier)
vm/
  engine/     nexa-vm (stack interpreter + task scheduler)
runtime/      nexa-runtime + native/ C runtime
specs/        language specification and grammar
docs/         architecture and ADRs
examples/     .nx programs that must keep working
tests/        cross-crate integration tests (as stages land)
```

Directories are created when their milestone starts, not as empty
placeholders.
