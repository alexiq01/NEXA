# NEXA Language Specification v1 (Draft)

Status: **Draft** — this document describes the language NEXA is being built
toward. Sections are marked with the milestone that implements them. Nothing
here is claimed as working until the corresponding milestone lands with tests.

NEXA (Next-generation Execution Architecture) is a statically, strongly typed
systems programming language with a hybrid execution model: the same program
compiles to native code through LLVM or to bytecode for the NEXA VM, with
identical semantics on both targets.

Its distinguishing idea is a **first-class resource model**: a program can
declare the memory, CPU and time it needs, and the toolchain validates those
declarations statically and enforces them at runtime where the operating
system allows. Declared requirements and enforced limits are always reported
separately; NEXA never claims a guarantee it does not enforce.

## 1. Source files

- Source files use the `.nx` extension and UTF-8 encoding.
- A file begins with a module declaration: `module main;`
- `//` starts a line comment. `/* ... */` block comments nest.
- Identifiers start with a letter or `_` and continue with letters, digits
  or `_` (Unicode letters are allowed).

Keywords (reserved, cannot be identifiers):

```
module fn let var const struct enum trait impl pub use as
if else while for in loop break continue return match
task spawn await resource unsafe mut ref move self Self
true false
```

## 2. Bindings

```nexa
let name: String = "NEXA";   // immutable
var version: f64 = 1.0;      // mutable
const MAX: i64 = 1024;       // compile-time constant
let inferred = 42;           // type inferred where unambiguous
```

Assigning to a `let` or `const` binding is a compile error.

## 3. Types

| Category | Types |
|---|---|
| Signed integers | `i8 i16 i32 i64 i128 isize` |
| Unsigned integers | `u8 u16 u32 u64 u128 usize` |
| Floating point | `f32 f64` |
| Other | `bool`, `char`, `String`, `Unit` |
| Compound | `Array<T, N>`, `Vector<T>`, `Option<T>`, `Result<T, E>` |
| References | `&T` (shared), `&mut T` (exclusive) |

There are no implicit numeric conversions. Converting between numeric types
requires an explicit `as` cast, which is checked where the value can overflow
at compile time.

Numeric literals: decimal (`42`, `1_000_000`), hex (`0xFF`), binary
(`0b1010`), octal (`0o17`), floats (`1.5`, `1e10`, `1.5e-3`), with optional
type suffixes (`42i64`, `1.5f32`).

String literals support `\n \r \t \0 \\ \" \'` and `\u{...}` escapes.
Character literals hold exactly one character: `'a'`, `'\n'`.
A `'` followed by an identifier with no closing quote is a lifetime: `'a`.

## 4. Functions

```nexa
fn add(a: i64, b: i64) -> i64 {
    return a + b;
}
```

- Parameters are immutable bindings unless declared `var`.
- Omitting `-> T` means the function returns `Unit`.
- The entry point is `fn main() -> i32`; its return value is the exit code.
- `print(value)` writes a value followed by a newline (standard library,
  Milestone 9; the native backend provides it from Milestone 6 so early
  programs run). `is_null(ptr)` is the other current builtin.

## 5. Control flow

`if` / `else`, `while`, `for x in iterable`, `loop`, `break`, `continue`,
and `match` with exhaustive pattern checking over `enum`, `Option` and
`Result`. Conditions must be `bool`; there is no truthiness.

## 6. Data types

```nexa
struct Point { x: f64, y: f64 }

enum Shape {
    Circle(f64),
    Rect(f64, f64),
    Empty,
}

trait Area {
    fn area(self: &Self) -> f64;
}
```

Modules namespace items; `pub` exports an item, `use` imports one.

## 7. Error handling

Errors are values: `Option<T>` for absence, `Result<T, E>` for failure, and
`?` propagates an error to the caller. `panic(message)` aborts the current
task with a diagnostic. Exceptions are not part of the language.

## 8. Memory model (Milestone 5)

- Every value has exactly one owner. Assignment and argument passing **move**
  non-copyable values; using a moved value is a compile error.
- `&T` borrows immutably (many at once), `&mut T` borrows exclusively (one).
- Lifetimes (`'a`) bound how long a reference may live; the ownership
  analyzer rejects references that can outlive their owner.
- No mandatory garbage collector. Heap allocation is explicit through
  owning types such as `String` and `Vector<T>`.
- `unsafe` blocks are the documented boundary for raw pointers and FFI.
  Safe code cannot perform unrestricted memory operations.
- The analyzer must prevent use-after-free, double-free, invalid ownership
  transfers, and statically detectable data races.

## 9. Resource contracts (Milestone 8)

```nexa
resource system {
    memory: 256 MiB;
    cpu: 2 cores;
    timeout: 10 seconds;
}
```

- Units: `B`, `KiB`, `MiB`, `GiB` for memory; `cores` for CPU;
  `milliseconds`, `seconds`, `minutes` for time.
- The compiler validates contracts statically (unknown keys, bad units and
  contradictory limits are errors).
- The runtime monitors usage and reports violations with diagnostics.
  Enforcement uses OS facilities (e.g. `setrlimit`, job objects) where
  available; where enforcement is impossible the runtime says so instead of
  pretending.

## 10. Concurrency (Milestone 8)

```nexa
task fn worker(id: i32) {
    print(id);
}

fn main() -> i32 {
    let a = spawn worker(1);
    let b = spawn worker(2);
    await a;
    await b;
    return 0;
}
```

`task fn` declares an asynchronous function. `spawn` starts it as a task and
returns a handle; `await` waits for completion and propagates its result or
error. Tasks are cooperatively scheduled by the NEXA runtime; cancellation
is explicit through the task handle. There is no fake asynchrony: a spawned
task runs independently of the spawner.

## 11. Execution targets

| Target | Backend | Milestone |
|---|---|---|
| `native` | LLVM IR → object files → linked executable | 6 |
| `vm` | Custom bytecode + NEXA VM (stack-based, verified) | 7 |

The milestone order was revised in Milestone 6 (see ADR 0003): polyglot
native interoperability (C, C++, Rust through the C ABI) required a native
backend first, so a minimal real LLVM backend landed with the FFI and the
bytecode VM followed in Milestone 7 (see ADR 0004 and
[bytecode.md](bytecode.md)). The native backend supports a documented subset
of the language and reports `NX0501` for the rest; it never silently
miscompiles. Native FFI is not available on the VM target: selecting it
there is diagnostic `NX0401`. JIT compilation is a future feature and is
not advertised until implemented.

## 11a. Foreign function interface (Milestone 6)

NEXA calls C libraries directly, and C++ and Rust libraries through a
C ABI bridge — the C ABI is the only stable foreign boundary. Foreign
functions are declared in `extern "C"` blocks, are callable only inside
`unsafe`, and may only use FFI-safe types (fixed-width integers, floats,
one-byte `bool`, raw pointers, `#[repr(C)]` structs, opaque types behind
pointers, C function pointers, `Unit` as `void`). Ownership across the
boundary is annotated with `#[ffi(borrowed)]`,
`#[ffi(owned, release = "...")]` and `#[ffi(nullable)]` and checked by
the compiler. The full rules, ABI compatibility matrix, error-boundary
requirements and diagnostics `NX0401`–`NX0408` are specified in
[ffi-spec.md](ffi-spec.md).

Integer arithmetic is checked: overflow, division/remainder by zero and
oversized shifts are runtime panics with source position (implemented on
the VM; the native backend still wraps and will be brought in line).
`as` casts wrap/truncate to the target width. Indexing is
bounds-checked.

## 12. Diagnostics

Every compiler error carries: file name, line, column, a stable error code
(`NX0001`, …), a human-readable message, the source line with a caret span,
and a suggested correction where one exists. Error codes never change
meaning once published.

## 13. Toolchain

- `nexac` — compiler driver: `init build run check compile test fmt bench
  doc target version`.
- `nexa` — interactive command (REPL, later milestone).
- `NPMX` — package manager: manifests, dependency resolution, lockfiles,
  integrity verification. No public registry until NPMX itself is stable.

## 14. Versioning

Language versions are `MAJOR.MINOR`. Breaking syntax or semantic changes
require a major version and a migration note in `CHANGELOG.md`.
