# NEXA Bytecode Format and VM Semantics (v7)

Status: implemented in Milestone 7, extended in Milestone 8 (format v2:
tasks, channels, resource contract), Milestone 9 Stage 1 (format
v3: intrinsics, vector aggregates), v0.4 (format v4: closures,
generic vector operations) and v0.5 (format v5: structured-
concurrency timeout instructions), v0.7 (format v6: cpu
instruction budget) and v1.0 (format v7: trait objects, recursive
closures) in `backend/bytecode` =
`nexa-bytecode`, `vm/engine` = `nexa-vm`, `runtime` = `nexa-runtime`. This document is the contract both crates and
future tooling (`nexac`) build against.

## 1. File format (`.nxbc`)

All integers are little-endian. Strings are `u32` byte length + UTF-8.

| Field | Encoding |
|---|---|
| Magic | `NXBC` (4 bytes) |
| Version | `u16`, currently `7` |
| Flags | `u16`, currently `0` (reserved) |
| Module name | string |
| Constant pool | `u32` count, then entries (below) |
| Function table | `u32` count, then entries (below) |
| Entry function | `u32` index, or `0xFFFFFFFF` for none |
| Resource contract | memory, cpu cores, timeout, cpu instruction budget as `u64` (`u64::MAX` = none; the budget field is format v6) |

Constant entries start with a tag byte: `1` integer (16-byte magnitude,
`u8` negative flag, `u8` type tag), `2` float (`f64` bits), `3` string,
`4` char (`u32` scalar), `5` bool (`u8`), `6` unit, `7` function
(`u32` function-table index, pushed as a function value), `8` vtable
(v7: `u32` count + that many `u32` function-table indices, in trait
method declaration order; only consumed by `MakeDyn`, never loaded
as a value).

Function entries: name (string), `is_task` (`u8`), arity (`u16`),
local count (`u16`,
including the return place `_0` and parameters `_1..`), maximum
operand-stack depth (`u16`), code (`u32` length + bytes), and a line
table (`u32` count of `{offset u32, line u32, column u32}`) mapping
code offsets to source positions for runtime diagnostics.

Decoding rejects bad magic, unsupported versions, truncated data,
trailing bytes, invalid UTF-8, and implausible counts/sizes with
`NX0602`. Decoding never allocates based on unvalidated counts.

## 2. Instruction set

Stack-based; jump operands are absolute byte offsets in the function.
Arithmetic/print/cast instructions carry a type tag (unit, bool, char,
string, each integer/float type, or `value` for aggregates) so width,
signedness and formatting match the source type exactly.

| Group | Instructions |
|---|---|
| Constants/locals | `Const`, `LoadLocal`, `MoveLocal` (resets to unit), `StoreLocal`, `Pop`, `Dup`, `DeepClone` (Copy aggregates) |
| Places/references | `LocalRef`, `FieldRef`, `IndexRef`, `DerefRef`, `DowncastRef` (variant check), `LoadRef`, `StoreRef`, `GetField`, `IndexValue` |
| Collections | `Len`, `Discriminant`, `IterElement`, `MakeAggregate` (struct/variant/array/tuple/range) |
| Arithmetic | `Binary` (`+ - * / % == != < <= > >= & \| ^ << >>`), `Unary` (`- ! ~`), `Cast` |
| Control | `Jump`, `JumpIfTrue`, `JumpIfFalse`, `Call`, `CallIndirect`, `Return` |
| Builtins/traps | `Print` (value + newline, native-identical formatting incl. `%g` floats), `Panic` (message), `Trap` (unreachable) |
| Runtime (v2) | `Spawn` (function index + argc; spawner yields), `Await`, `SleepMs` (virtual clock), `YieldNow`, `ChannelNew`, `ChannelBounded`, `ChannelSend`, `ChannelRecv`, `ChannelClose`, `ChannelClone`, `TaskCancel`, `TaskIsDone` |
| Intrinsics (v3) | `Intrinsic(id u16, argc u8)` (opcode `0x2D`): reserved `__nexa_` standard-library intrinsics; `id` is the index into the registry in `compiler/semantic/src/intrinsics.rs` (append-only within a bytecode version). `MakeAggregate` also gains the vector aggregate kind. The VM implements strings, vectors, IO (host args/stdin, captured stderr), filesystem, math/time and blocking TCP (`std::net`) intrinsics. |
| Closures/vectors (v4) | `MakeClosure { func u16, captures u16 }` (opcode `0x2E`): pop `captures` values, push a closure value for function-table entry `func` whose environment holds the captures; the lifted function takes the environment reference as its hidden first parameter, which `CallIndirect` prepends. `FnToClosure` (opcode `0x2F`): pop a plain function value, push it as a closure with no environment. `VectorOp(op u8, argc u8)` (opcode `0x30`): generic `Vector<T>` operation (`0` len, `1` push, `2` pop, `3` set, `4` swap) over the borrowed vector argument; the element type is erased. |
| Timeouts (v5) | `ChannelTryRecv` (opcode `0x31`): pop channel reference, push `Option` value without blocking (`None` when empty or closed-and-empty). `ChannelRecvTimeout` (opcode `0x32`): pop timeout ms, pop channel reference, suspend until a value arrives or the deadline passes, push `Option` value (`None` on timeout/closed-and-empty, never `NX0705`). `TaskAwaitTimeout` (opcode `0x33`): pop timeout ms, pop owned task handle, suspend until the task finishes or the deadline passes, push `Option` result; on timeout the task is cancelled and the handle consumed, panic/cancellation surface as `NX0702`/`NX0703`. Deadlines run on the VM virtual clock and advance it like sleepers, so a pending timeout is never a deadlock (`NX0704`). Old v4 files are rejected by the strict version check; recompile from source. |
| CPU budget (v6) | No new opcode: the resource-contract trailer gains a fourth `u64`, the per-task instruction budget from `cpu: N instructions`. The VM counts executed instructions per task (main included) and fails the task with `NX0701` past the budget; a spawned task's failure surfaces at `await` as `NX0702` carrying that message. Old v5 files are rejected by the strict version check; recompile from source. |
| Trait objects / recursive closures (v7) | `MakeDyn { vtable_const u32 }` (opcode `0x34`): pop a data reference, push a trait-object fat value `{ data cell, vtable }` using the vtable constant (tag `8`). `CallVirtual { slot u16, argc u8 }` (opcode `0x35`): stack is receiver trait object below `argc` arguments (`argc` excludes the receiver); pop args and receiver, call vtable entry `slot` with the data reference as the hidden self argument, push the result. `MakeClosure` gains a trailing `u16` recursive-capture index (`0xFFFF` = none): after building the closure, that environment slot is patched with the closure value itself. Old v6 files are rejected by the strict version check; recompile from source. |

Short-circuit `&&`/`||`, `match`, `?`, `for` and compound assignment
are already control flow in MIR, so they need no dedicated opcodes.

## 3. Verifier

Every module is verified before execution (`NX0603` on failure):

- entry index valid and arity 0; arity ≤ locals; line-table offsets in
  range; function-constant indices in range;
- every instruction decodes; constant/local/call indices in range;
  call argument counts match callee arity; aggregate names are string
  constants;
- jump targets land on instruction boundaries;
- `Spawn` targets exist, are `task fn`s, and match the argument count;
- `Intrinsic` ids exist in the registry and argument counts match the
  intrinsic signature;
- `MakeClosure` function indices are in range and its recursive
  index, when present, is below the capture count; `VectorOp`
  argument counts match the operation;
- vtable constant entries are valid function indices; `MakeDyn`
  names an existing vtable constant; `CallVirtual` requires at
  least one vtable constant in the module and a slot below the
  largest vtable length (the exact receiver vtable slot and callee
  arity are checked at VM runtime, since the receiver is a runtime
  value);
- operand-stack depth is consistent at every control-flow join
  (abstract interpretation), never underflows, `Return` has exactly
  one value, control never falls off the end, and the declared
  `max_stack` covers the computed depth.

Unreachable instructions are still decoded and index-checked.
Malformed bytecode is rejected with diagnostics; it cannot panic or
corrupt the host process.

## 4. Runtime semantics

- Values: unit, bool, signed/unsigned integers (exact source width),
  `f32`/`f64`, char, string, aggregates (struct/enum/tuple/range),
  arrays, references to local/field/element cells, function values,
  closure values (function index plus a shared environment cell
  of capture cells, so captured-variable mutation persists across
  calls; a coerced function item has no environment; a recursive
  closure's environment contains itself, forming a reference cycle
  that is not reclaimed), and trait-object values (data cell plus
  vtable; copying one copies the fat value, never the pointee).
  Heap sharing is VM-internal; ownership was checked statically and
  Copy aggregates are deep-cloned, so forbidden aliasing is
  unobservable.
- Integer arithmetic is **checked**: overflow, division/remainder by
  zero, and shifts ≥ the type width are runtime panics (`NX0604`)
  with source position. `as` casts wrap/truncate to the target width
  (float→int saturates), matching Rust `as`. Float division by zero
  follows IEEE 754 (`inf`/`nan`).
- Indexing is bounds-checked (`NX0604` with index and length).
- `panic(message)` aborts with `NX0604` and the message.
- Call depth (default 1024) and executed-instruction count (default
  100M) are limited; exceeding either is `NX0604`, so infinite loops
  and unbounded recursion terminate with a diagnostic.
- `main`'s `i32` return value is the exit code; `print` output is
  captured by the embedding API.
- Tasks (v2): cooperative FIFO scheduler; each task is a resumable
  execution state. Yield points: `Spawn`, `Await` on an unfinished
  task, blocking channel operations, `SleepMs`, `YieldNow`, and a
  10,000-instruction quantum. `SleepMs` uses a virtual clock. A task
  panic/cancellation is reported at `Await` as `NX0702`/`NX0703`;
  all-blocked deadlock is `NX0704`; `recv` on a closed, empty channel
  is `NX0705`. The module resource contract is enforced: timeout
  (virtual + wall clock) and cumulative heap-allocation accounting as
  `NX0701`; `cpu` cores are declared-not-enforced (single-threaded
  scheduler) and reported as such.

Note: the native backend currently emits wrapping LLVM arithmetic, so
overflow behavior differs between targets until native checked
arithmetic lands; division by zero traps natively. Differential tests
cover the shared, non-overflowing subset.

## 5. Supported subset and diagnostics

Supported: everything MIR produces for scalars, strings, structs,
trait objects (`&dyn`/`&mut dyn` dispatch), recursive closures,
enums/`Option`/`Result` (construction, discriminant, match, `?`),
arrays and `for` over arrays/ranges/strings, references and methods,
function values, closures with captures and indirect calls, generic
`Vector<T>` for every element type, casts, constants, recursion.

Not supported yet, each a clear diagnostic, never silent:

- native FFI on the VM target — `NX0401` (the VM does not load native
  libraries);
- raw pointers and `is_null` — `NX0601`. (`spawn`/`await`/channels
  run since Milestone 8; generics are monomorphized in MIR before
  either backend since v0.2.0.)

The native backend supports the complementary subset (FFI, pointers,
callbacks, structs/arrays, enums/`Option`/`Result`, closures as fat
`{ code, env }` values, generic `Vector<T>`) and rejects aggregate
equality with `NX0501`.
