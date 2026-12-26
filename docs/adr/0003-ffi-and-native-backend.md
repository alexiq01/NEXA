# ADR 0003: FFI design, C ABI boundary, and roadmap reorder

Status: accepted (Milestone 6, 2026-12-26)

## Context

The original roadmap put the bytecode VM at Milestone 6 and the LLVM
native backend at Milestone 7. Milestone 6 was then redefined as
polyglot native interoperability (C, C++, Rust). FFI execution requires
a native backend — declarations without a way to call them would be a
placeholder — so the order had to change honestly rather than pretend.

## Decision

1. **Roadmap reorder.** Milestone 6 is FFI plus a minimal real LLVM
   native backend (`backend/llvm`): MIR → LLVM IR text → clang
   compile/link. The bytecode VM moves to a later milestone. Native FFI
   on the VM target is rejected with `NX0401` through
   `nexa_ffi::check_target`, so the boundary is enforced in code before
   the VM exists.
2. **The C ABI is the only foreign boundary.** C is called directly.
   C++ and Rust are called through `extern "C"` bridges. There is no
   direct C++ ABI support (`NX0406`): mangling, exceptions, templates
   and class layout are not stable interfaces, and every serious
   language (Rust included) made the same choice.
3. **Syntax.** `extern "C" { fn ...; struct Opaque; }` blocks,
   `#[link(name = "...")]`, `#[repr(C)]`, `#[ffi(...)]` ownership
   annotations, `*const T` / `*mut T` raw pointers,
   `extern "C" fn(...)` callback types, `as` casts, contextual `null`,
   and the `is_null` builtin. One new keyword: `extern`.
4. **Safety.** Extern calls and raw-pointer operations require `unsafe`
   (`NX0404`). Only FFI-safe types may appear in foreign signatures
   (`NX0402`); `bool` is one byte with values 0/1, matching C `_Bool`.
5. **Ownership annotations are checked, with stated limits.**
   `#[ffi(owned, release = "...")]` returns must be released,
   transferred, consumed by an `owned` parameter, or returned
   (`NX0403`). The checker (`compiler/ffi`) is intraprocedural and
   flow-insensitive; the spec says so instead of overselling it.
6. **Error boundaries.** C++ exceptions and Rust panics are caught in
   the bridge and returned as error codes or nullable pointers.
   Declaring them as crossing (`#[ffi(throws)]`) is `NX0408`.
7. **Backend subset is explicit.** The native backend supports
   scalars, control flow, calls, `print` via `printf`, C strings,
   structs/tuples/arrays, references/raw pointers, function pointers
   and casts, with System V struct coercion (`byval`/`sret` for large
   structs). Unsupported constructs (enums/`Option`/`Result` layout,
   `Vector`, `String` operations beyond literals, tasks, generics,
   resource runtime) produce `NX0501`, never silent miscompilation.

## Consequences

- `examples/hello.nx` compiles natively and prints
  `NEXA is running!` / `300`; C, C++ and Rust integration tests compile
  real fixture libraries and call them from NEXA.
- The VM milestone must later decide how much of this surface it
  implements; FFI stays native-only unless a host-function interface is
  designed explicitly.
- Struct-by-value lowering is verified on x86-64 System V; other ABIs
  (Windows x64, AArch64) need their own classification and tests before
  being claimed.
