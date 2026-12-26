# NEXA Bytecode Format and VM Semantics (v1)

Status: implemented in Milestone 7 (`backend/bytecode` = `nexa-bytecode`,
`vm/engine` = `nexa-vm`). This document is the contract both crates and
future tooling (`nexac`) build against.

## 1. File format (`.nxbc`)

All integers are little-endian. Strings are `u32` byte length + UTF-8.

| Field | Encoding |
|---|---|
| Magic | `NXBC` (4 bytes) |
| Version | `u16`, currently `1` |
| Flags | `u16`, currently `0` (reserved) |
| Module name | string |
| Constant pool | `u32` count, then entries (below) |
| Function table | `u32` count, then entries (below) |
| Entry function | `u32` index, or `0xFFFFFFFF` for none |

Constant entries start with a tag byte: `1` integer (16-byte magnitude,
`u8` negative flag, `u8` type tag), `2` float (`f64` bits), `3` string,
`4` char (`u32` scalar), `5` bool (`u8`), `6` unit, `7` function
(`u32` function-table index, pushed as a function value).

Function entries: name (string), arity (`u16`), local count (`u16`,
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
  arrays, references to local/field/element cells, function values.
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

Note: the native backend currently emits wrapping LLVM arithmetic, so
overflow behavior differs between targets until native checked
arithmetic lands; division by zero traps natively. Differential tests
cover the shared, non-overflowing subset.

## 5. Supported subset and diagnostics

Supported: everything MIR produces for scalars, strings, structs,
enums/`Option`/`Result` (construction, discriminant, match, `?`),
arrays and `for` over arrays/ranges/strings, references and methods,
function values and indirect calls, casts, constants, recursion.

Not supported yet, each a clear diagnostic, never silent:

- native FFI on the VM target — `NX0401` (the VM does not load native
  libraries);
- `spawn`/`await`/task handles (runtime milestone), raw pointers and
  `is_null`, generics without monomorphization — `NX0601`.

The native backend supports the complementary subset (FFI, pointers,
callbacks, structs/arrays) and rejects enum/`Option`/`Result` layout
with `NX0501`; the VM is currently the only target that runs enums.
