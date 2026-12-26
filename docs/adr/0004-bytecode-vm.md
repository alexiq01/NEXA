# ADR 0004: Stack-based bytecode VM from MIR

Status: Accepted (2026-12-26, Milestone 7)

## Context

ADR 0001 promised two targets with one semantics, VM first as the
reference. Milestone 6 reordered FFI + the LLVM backend ahead of the
VM (ADR 0003), so MIR already has one consumer; the VM is the second
and must not drift from it. The VM also has to run what native cannot
yet (enums/`Option`/`Result` layout) and refuse what it cannot do
(native FFI) without pretending.

## Decision

1. **Compile MIR, not AST.** `backend/bytecode` lowers the same MIR
   the LLVM backend consumes; `vm/engine` interprets it. Layout
   mirrors the native side (`backend/*` producers, `vm/engine`
   runtime) instead of a single `vm/` tree.
2. **Stack machine, versioned binary format.** `.nxbc` carries a
   constant pool, function table (arity/locals/max-stack/line table)
   and typed instructions. Type tags on arithmetic preserve exact
   integer width/signedness and print formatting per source type.
3. **Verify before executing.** Index bounds, jump boundaries, call
   arity and stack-depth consistency at joins are checked by abstract
   interpretation (`NX0603`). The interpreter still bounds-checks at
   runtime and returns structured `NX0604` errors; malformed bytecode
   can never panic the host.
4. **Checked integer arithmetic.** Overflow, division by zero and
   oversized shifts panic with source position. This is the language
   semantics; the native backend's wrapping arithmetic is a known,
   documented gap to close, not the reference behavior.
5. **References are cells.** Locals, fields and elements are
   reference-counted cells; borrows point at cells, so `&mut` writes
   are visible exactly where ownership allows. Copy aggregates are
   deep-cloned at copy points. Sharing is VM-internal and
   unobservable beyond what static ownership permits.
6. **Honest subset.** `spawn`/`await`, raw pointers and generics are
   `NX0601`; native FFI on the VM is `NX0401`. No fake tasks, no
   silent library loading.

## Consequences

- Differential tests (same program, VM vs native) guard parity on the
  shared subset; enum programs are VM-only until native layout lands.
- `max_stack` and line tables make the format self-describing for
  future tooling (`nexac` disassembly, debuggers).
- The interpreter is a straightforward dispatch loop; JIT remains a
  future feature and is not advertised.
- Resource contracts are still validated, not enforced, on both
  targets; enforcement arrives with the runtime milestone, which will
  also give `spawn`/`await` real VM semantics.
