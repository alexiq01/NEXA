# NEXA FFI Specification (Milestone 6)

Polyglot native interoperability: NEXA calls **C** directly, and **C++**
and **Rust** through a C ABI bridge. The C ABI is the only stable foreign
boundary — there is no direct C++ ABI support (name mangling, exceptions,
templates and class layout are not a stable interface), and Rust types
cross only as `#[repr(C)]` data behind `extern "C"` functions.

Status: implemented and integration-tested on x86-64 Linux (System V ABI)
with clang. Other platforms/ABIs are not yet verified.

## 1. Syntax

```nexa
module main;

#[link(name = "m")]              // link -lm
extern "C" {
    fn abs(value: i32) -> i32;

    struct Handle;               // opaque foreign type

    #[ffi(owned, release = "handle_free", nullable)]
    fn handle_new() -> *mut Handle;

    fn handle_use(#[ffi(borrowed)] h: *const Handle) -> i32;
    fn handle_free(#[ffi(owned)] h: *mut Handle);

    #[ffi(symbol = "renamed_impl")]   // link symbol differs from name
    fn renamed(x: i32) -> i32;
}

#[repr(C)]                      // C struct layout
struct Point { x: i32, y: i32 }

fn main() -> i32 {
    let p = Point { x: 10, y: 32 };
    print(unsafe { abs(-42) });
    return 0;
}
```

- `extern "C" { ... }` declares foreign functions (no bodies) and opaque
  types (`struct Name;`). Any other ABI string is rejected: `NX0401`
  (unsupported ABI) or `NX0406` for `"C++"`.
- `#[link(name = "...")]` on the block adds `-l<name>` at link time.
  Additional libraries, library directories (with rpath), include
  directories and extra object/archive inputs are driver options
  (`nexa_llvm::CompileOptions`).
- The link symbol is the declared name unless renamed with
  `#[ffi(symbol = "...")]`.
- Pointer types: `*const T`, `*mut T`. Function pointer types:
  `fn(i32) -> i32` (NEXA ABI) and `extern "C" fn(i32) -> i32` (C ABI,
  for callbacks). A NEXA function coerces to a same-signature
  `extern "C" fn` pointer, which is how callbacks are passed to C.
- Casts: `value as *const u8`. Casts bind looser than unary operators, so
  `&mut x as *mut i32` casts the reference.
- `null` is a contextual null-pointer expression; it needs an expected
  pointer type. `is_null(ptr)` returns `bool`. Pointers compare with
  `==`/`!=` against `null` and each other.
- A string literal in a `*const u8` position is a NUL-terminated C string.

## 2. Safety model

Everything that can violate memory safety at the boundary requires an
`unsafe { ... }` block; outside one it is diagnostic `NX0404`:

- calling an `extern` function or a C function pointer,
- dereferencing, indexing or field-accessing through a raw pointer,
- pointer arithmetic (`ptr + n`, `ptr - n`, `ptr - ptr`),
- casts involving raw pointers.

`unsafe` is a promise by the programmer that the foreign contract holds
(valid pointers, correct lengths, thread-safety, …). The compiler checks
everything it can — types, annotations, ownership discharge — but cannot
verify the foreign side. Raw pointers are `Copy`; the ownership analyzer
does not track them like references.

## 3. Ownership annotations

`#[ffi(...)]` on an extern function describes its **return value**; on a
parameter it describes that parameter.

| Annotation | Meaning |
|---|---|
| `borrowed` | The callee may use the pointer during the call only; ownership stays with the caller. |
| `owned` (return) | The caller receives ownership and **must** release it. Requires `release = "free_fn"`. |
| `owned` (parameter) | The callee takes ownership (consumes the pointer). |
| `nullable` | The pointer may be null; check with `is_null` before use. |
| `release = "name"` | The extern function that releases an owned return. It must itself be declared (`NX0405` otherwise). |
| `symbol = "name"` | Link symbol name (return-position attribute only). |
| `throws` | Rejected with `NX0408`: exceptions/panics must be caught in the bridge, never declared as crossing. |

Enforcement (crate `nexa-ffi`, runs in the `check_source` pipeline):
an owned return value bound to a name must be released with its named
release function, transferred to another binding, passed to an `owned`
parameter, or returned — before the binding's scope ends. Discarding an
owned return, assigning over an unreleased owned pointer, releasing
twice, or releasing with the wrong function are `NX0403`.

**Exact enforcement level (honest limits):** the check is
intraprocedural and flow-insensitive — it scans each function body in
source order (branches in order, loops once). It reliably catches the
common straight-line leak/double-release shapes; it is not a proof for
arbitrary control flow (e.g. releasing in only one branch of an `if` is
not distinguished). Passing an owned pointer to a parameter without an
`owned` annotation is treated as borrowing; ownership stays with the
caller. Annotations on non-pointer types are `NX0403`; unknown
annotation keys are `NX0403`; unknown attributes are `NX0407`.

## 4. ABI type compatibility matrix

| NEXA type | C | C++ (via bridge) | Rust (via bridge) | Notes |
|---|---|---|---|---|
| `i8`/`u8` | `int8_t`/`uint8_t`, `char` | same | `i8`/`u8` | Use for C `char`. |
| `i16`/`u16` | `int16_t`/`uint16_t` | same | `i16`/`u16` | |
| `i32`/`u32` | `int32_t`/`uint32_t`, usually `int` | same | `i32`/`u32` | |
| `i64`/`u64` | `int64_t`/`uint64_t`, `long` (LP64) | same | `i64`/`u64` | |
| `isize`/`usize` | `ptrdiff_t`/`size_t` | same | `isize`/`usize` | 64-bit on supported targets. |
| `f32`/`f64` | `float`/`double` | same | `f32`/`f64` | |
| `bool` | `_Bool` | `bool` | `bool` | **1 byte, values 0/1 only.** Any other byte value is UB at the boundary. |
| `*const T` / `*mut T` | `const T*` / `T*` | same | `*const T` / `*mut T` | `*mut` coerces to `*const`; `void*` needs an explicit cast. |
| `*const u8` | `const char*` | same | `*const c_char`/`u8` | C strings; string literals adopt this type. |
| opaque `struct H;` | `struct H*` | class pointer | `*mut H` | Only behind a pointer, never by value. |
| `#[repr(C)] struct` | `struct` | POD struct | `#[repr(C)] struct` | Fields must be FFI-safe; layout is C layout. |
| fixed array field | `T[N]` field | same | `[T; N]` field | Only as a `repr(C)` field, not a parameter/return. |
| `extern "C" fn(A) -> B` | `B (*)(A)` | same | `extern "C" fn(A) -> B` | Callbacks. |
| `Unit` return | `void` | `void` | `()` | Return position only. |

Rejected in foreign signatures with `NX0402`: `String`, `Vector`,
`Option`, `Result` and other generics, non-`repr(C)` structs, opaque
types by value, references (`&T` — convert explicitly with
`&x as *const T`), `i128`/`u128` (no portable C ABI), tuples, enums,
`char` (NEXA `char` is a Unicode scalar/`i32`; use `i8`/`u8` for C
char), arrays as parameters/returns, non-C-ABI function pointers as
callbacks, and `Unit` parameters.

Struct passing follows the x86-64 System V classification: structs of
at most 16 bytes are coerced per eightbyte (integer class → `i8`/`i16`/
`i32`/`i64`, SSE class → `float`/`double`/`<2 x float>`), larger structs
use `byval` parameters and `sret` returns — the same lowering clang
produces for C. Verified by integration tests for integer structs,
float structs, and >16-byte structs against C and Rust.

## 5. Error boundaries

Foreign errors never cross as exceptions or panics:

- **C++**: wrap every entry point in `extern "C"`, catch all exceptions
  inside the bridge, and return an error code or a nullable pointer.
  Declaring `#[ffi(throws)]` is `NX0408`.
- **Rust**: export `#[no_mangle] pub extern "C"` functions; either build
  with `panic = "abort"` or `catch_unwind` at the boundary and return an
  error code. A Rust panic unwinding into NEXA is undefined behavior.
- **Callbacks**: a NEXA function passed to C must not panic across the
  boundary either; return error codes. (NEXA `panic` currently prints
  and exits the process, so it cannot unwind into C.)

## 6. Diagnostics

| Code | Meaning |
|---|---|
| `NX0401` | Unsupported foreign ABI; also native FFI selected on the VM target. |
| `NX0402` | Type is not FFI-safe in a foreign signature / `repr(C)` field. |
| `NX0403` | Invalid ownership annotation, leak, double release, wrong release, discarded owned return. |
| `NX0404` | Unsafe FFI/pointer operation outside `unsafe`; comparing non-pointer with `null`. |
| `NX0405` | Missing external symbol at link time; release function not declared. |
| `NX0406` | Unsupported C++ ABI operation — use a C ABI bridge. |
| `NX0407` | Invalid FFI declaration/attribute (e.g. `#[link]` without a name). |
| `NX0408` | Unhandled foreign error boundary (`throws`). |
| `NX0501` | Native backend does not support this construct yet. |

## 7. Targets and linking

- Native target only. The VM does not exist yet; `nexa_ffi::check_target`
  already rejects native FFI on `Target::Vm` with `NX0401` so the
  diagnostic path is real, not pretend.
- Static (`.a`) and dynamic (`.so`) libraries both work through
  `#[link(name = "...")]` plus driver library directories; dynamic
  library directories are also added as rpath. Extra object files and
  archives can be passed as driver inputs.
- Missing symbols are detected in linker output and mapped back to the
  extern declaration as `NX0405` where detectable.

## 8. Security considerations

- An `extern` declaration is trusted completely: a wrong signature is
  undefined behavior, exactly as in C. Prefer generating declarations
  from headers when tooling exists; review them like unsafe code.
- Treat all foreign return values as untrusted input: check `nullable`
  pointers with `is_null`, validate lengths before indexing, and never
  assume NUL termination of foreign buffers.
- `#[link]` names and driver paths decide what code runs in your
  process; only link libraries you trust, and pin library directories
  in production builds (rpath is a convenience, not a security feature).
- Ownership annotations reduce leaks/double-frees but do not make
  foreign code memory-safe; fuzz and sanitize bridges where possible.
