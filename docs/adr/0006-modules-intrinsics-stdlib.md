# ADR 0006: Modules, intrinsics, and the standard library

Status: accepted, implemented in Milestone 9 Stage 1. The `nexac` CLI
and NPMX package manager are later stages of Milestone 9 and are
designed for, but not built, here.

## Context

Through Milestone 8 a program was one `.nx` file. Cross-module paths
(`std::strings::len`) parsed but resolved to the semantic `Unknown`
recovery type, so multi-file programs silently did nothing useful.
The native backend rejected enums/`Option`/`Result`, `Vector`, and
most `String` operations with `NX0501`, so even a standard library
written in NEXA could not have run natively. Milestone 9 Stage 1
closes those gaps: a module system, a standard library written in
NEXA (`std/*.nx`), and the compiler intrinsics it is built on, on
both targets with differential tests.

## Decision

### Driver crate and AST merge with name mangling

`compiler/driver` (`nexa-driver`) loads a program from an entry file
plus every module reachable through `use` declarations, and merges
the parsed ASTs into one `Program` for the existing
semantic/HIR/MIR pipeline (`nexa_mir::check_program`, extracted from
`check_source`).

- Module forms: `use std::strings;` (alias, call `strings::len(..)`),
  `use std::strings::len;` (item import), `use std::strings::len as
  length;`, `use std;` (then `std::strings::len(..)`), sibling files
  (`use helper;` loads `helper.nx` next to the importing file; the
  `module` declaration must match the file name), and package roots
  supplied programmatically as `ModuleRoot { name, dir }` where `dir`
  holds `lib.nx` plus optional `<mod>.nx` submodules
  (`use pkg::item;`, `use pkg::submod::item;`). Package roots are the
  plug-in point NPMX path dependencies will use; the future CLI
  supplies the entry path and roots to `load_program`.
- Non-entry items are renamed with a module-path prefix
  (`std::strings::len` → `std__strings__len`) and every reference is
  rewritten: bare own-module names, import aliases, `alias::item`
  paths, type paths, struct literals, enum variant paths and
  patterns, `impl` self types and trait paths. Local bindings shadow
  module items and are never rewritten (the rewriter tracks scopes).
  Entry-module items are not mangled, so `main` stays `main`.
  `extern fn` and opaque FFI types keep their names because those are
  link/ABI names.
- Only `pub` items are importable or referenceable from another
  module. Import cycles are allowed (each module loads once).
  A sibling file shadows a package root of the same name. When a
  package submodule file and a `lib.nx` item share a name, the
  submodule wins for `use pkg::name;`. Referencing a package (or
  `std`) loads all of its submodules so `pkg::submod::item` paths
  resolve.
- Spans are offset per file before merging, so span-keyed semantic
  maps cannot collide across files. `LoadedProgram` keeps each
  file's `SourceFile`; `render_diagnostic` renders a diagnostic
  against the file it came from, and bytecode line tables use the
  per-file line of each instruction.
- Driver/module errors are `NX08xx`: `NX0801` unknown module,
  `NX0802` unknown item, `NX0803` item not public (or variant not in
  scope), `NX0804` module declaration mismatch, `NX0805` conflicting
  import alias, `NX0806` file could not be read, `NX0807` invalid
  module root configuration (including a root named `std`).

Known limits of the merge approach: field visibility is not enforced
across modules (semantic analysis does not check field `pub` yet);
bare variant names resolve against the scrutinee type, so a variant
from a non-imported module used bare is diagnosed (`NX0803`) only
when it matches a loaded module's variant; the entry file is not
itself importable; packages nest one submodule level deep. A future
per-module compilation model can replace the merge behind the same
driver API.

### Intrinsics: one registry, both targets

`compiler/semantic/src/intrinsics.rs` is the single source of truth:
51 monomorphic intrinsics in the reserved `__nexa_` namespace
(user definitions there are `NX0225`), each with a semantic
signature. They type-check like builtin calls, lower through
HIR/MIR as calls, and are implemented on both targets:

- VM: bytecode format v3 adds `Instruction::Intrinsic(id, argc)`
  (opcode `0x2D`; the registry index is the operand, so the table is
  append-only within a bytecode version) and
  `AggregateKind::Vector`. The verifier checks intrinsic id and
  arity against the registry. `nexa-vm` implements every intrinsic
  in Rust (`std::net` for TCP, host-provided args/stdin lines via
  `VmConfig`, captured stdout/stderr).
- Native: the LLVM backend lowers each intrinsic to a C runtime
  function in `runtime/native/nexa_runtime.c` (POSIX sockets for
  TCP, `getline` for stdin, `argc`/`argv` captured by the generated
  `main` wrapper). Fallible intrinsics return `Option`/`Result`
  aggregates directly; the C side uses out-parameters for the error
  string and the backend builds the aggregate.

String/vector parameters are borrowed (`&String`, `&Vector<T>`,
`&mut Vector<T>`); returned strings/vectors are freshly owned.
Reference arguments to calls are reborrows in MIR lowering, so
wrappers can forward `&mut` parameters without moving them.

### Native enum/`Option`/`Result` layout

Enums are `{ i64 tag, [K x i64] payload }` in LLVM IR: tag first,
payload at byte offset 8, sized for the largest variant, variant
fields at natural-alignment (capped at 8) byte offsets inside the
payload. Construction, discriminant reads, downcast field access,
match (including nested patterns), and `?` all work natively;
`NX0501` no longer applies to enums. Aggregate equality/comparison
(structs, enums, vectors, tuples, arrays) is still `NX0501`
natively — match instead. (Update, v0.2.0: generics are now
monomorphized in MIR per concrete instantiation on both targets;
the standard library API remains concrete — `Vector<i64>`,
`Vector<String>`, `Option<i64>`, … — and says so.)

### Standard library in NEXA

`std/*.nx` ships in the repository and is embedded in the driver
with `include_str!`: `core`, `strings`, `collections`, `io`,
`filesystem`, `math`, `time`, `concurrency`, `networking`. Wrappers
are thin; logic that can be written in NEXA (repeat, join, reverse,
contains, sum, bounds-checked get/pop/set) is. `docs/stdlib.md`
lists exactly what is implemented. Only functions that work on both
targets are exposed.

### Honest limits

- Native strings are NUL-terminated heap strings. (Update,
  v0.2.0: native strings/vectors are freed at scope exit/drop via
  MIR `Drop` and per-type drop glue; values live across a panic are
  not dropped.) Embedded NUL bytes truncate native string
  operations; the VM handles them. Received TCP bytes are decoded
  lossily as UTF-8 on the VM and truncated at NUL natively.
- String length/indices count Unicode scalar values; case
  conversion and trimming are ASCII-only on both targets.
- TCP operations block. Natively the calling OS thread blocks; on
  the VM the whole VM blocks during host IO — the cooperative
  scheduler cannot preempt it. Filesystem/TCP error strings are OS
  messages and may differ between targets.
- VM integer arithmetic is checked; native still wraps on overflow
  (pre-existing, documented in the spec).
- `print(char)` prints UTF-8 on both targets; string indexing
  `s[i]` reads the char at a char index and is not assignable.
  Struct variants match positionally: `Shape::Rect(w, h)`.

## Consequences

Multi-module programs and the standard library run identically on
the VM and natively for the shared subset, verified by differential
tests (strings, collections, core/math, io args/read-line,
filesystem with temp files, TCP loopback echo, native
enum/`Option`/`Result`). The driver API (`load_program`,
`load_program_str`, `check`, `compile_to_bytecode`,
`compile_native`, `run_vm`, `ModuleRoot`) is the surface the CLI
and NPMX stages will build on without changing the pipeline.
