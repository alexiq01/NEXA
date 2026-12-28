# NEXA Language Specification v1

Status: **Stable for NEXA 1.0.0** (2026-12-28), by Yassin
T. Ibrahim, inventor of NEXA. This document describes the
language as implemented and tested on both targets; sections
note the release that introduced each feature. The 1.x
compatibility promise is in `docs/stability.md`.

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

## 1a. Modules and standard library (Milestone 9)

Programs are multi-module. `use std::strings;` imports a module under
an alias (`strings::len(..)`), `use std::strings::len;` imports one
item, `use std::strings::len as length;` renames it, and `use std;`
allows `std::strings::len(..)`. `use helper;` / `use helper::item;`
load the sibling file `helper.nx` next to the importing file; its
`module` declaration must match the file name. Package modules are
supplied to the driver programmatically (name → directory with
`lib.nx` plus `<mod>.nx` submodules; `use pkg::item;`,
`use pkg::submod::item;`) until NPMX provides manifests. Only `pub`
items are visible across modules; import cycles are allowed.
Module errors are `NX0801`–`NX0807`. The standard library
(`std::core`, `strings`, `collections`, `io`, `filesystem`, `math`,
`time`, `concurrency`, `networking`, `json`, `http`) is specified in
`docs/stdlib.md`; it is written in NEXA over reserved `__nexa_`
intrinsics (user definitions in that namespace are `NX0225`) and runs
on both targets. Generic functions, structs and enums are
monomorphized per concrete instantiation on both targets (v0.2.0);
type arguments must be inferable from arguments, the destination,
or the expected type (there is no turbofish syntax), and expanding
recursive instantiation is rejected with `NX0501` past 256
instantiations or type depth 32. Library functions still use
concrete types. Struct variants match positionally
(`Shape::Rect(w, h)`); qualified unit variants match as
`Sign::Negative`. String indexing `s[i]` reads the char at a char
index. Reference arguments to calls are reborrows.

## 2. Bindings

```nexa
let name: String = "NEXA";   // immutable
var version: f64 = 1.0;      // mutable
const MAX: i64 = 1024;       // compile-time constant
let inferred = 42;           // type inferred where unambiguous
```

Assigning to a `let` or `const` binding is a compile error. Const
initializers are compile-time expressions (literals, other consts,
arithmetic, string concatenation, comparisons) evaluated identically
on both targets, including `const NAME: String = "...";` globals;
cyclic const definitions are `NX0216`.

## 3. Types

| Category | Types |
|---|---|
| Signed integers | `i8 i16 i32 i64 i128 isize` |
| Unsigned integers | `u8 u16 u32 u64 u128 usize` |
| Floating point | `f32 f64` |
| Other | `bool`, `char`, `String`, `Unit` |
| Compound | `Array<T, N>`, `Vector<T>`, `Option<T>`, `Result<T, E>` |
| References | `&T` (shared), `&mut T` (exclusive) |
| Functions | `fn(A) -> B` (closure value), `extern "C" fn(A) -> B` (C function pointer) |

There are no implicit numeric conversions. Converting between numeric types
requires an explicit `as` cast, which is checked where the value can overflow
at compile time.

Numeric literals: decimal (`42`, `1_000_000`), hex (`0xFF`), binary
(`0b1010`), octal (`0o17`), floats (`1.5`, `1e10`, `1.5e-3`), with optional
type suffixes (`42i64`, `1.5f32`).

String literals support `\n \r \t \0 \\ \" \'` and `\u{...}` escapes.
Interpolated strings `f"text {expr}"` (v0.3.0) embed full
expressions, evaluated left to right; `{{`/`}}` are literal braces
and a lone `}` is `NX0007`. Embedded values must be printable —
`String`, `bool`, `char`, `f32`/`f64`, integers up to 64 bits, or
references to those (embedded `String` places are borrowed, not
moved) — formatted exactly as `print` formats them; anything else
is `NX0226`. There are no format specifiers. `()` is the unit
literal. Range values have types `Range<T>` (`a..b`) and
`RangeInclusive<T>` (`a..=b`); inclusivity is part of the type, so
a stored range iterates like the literal that produced it.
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

`if` / `else`, `while`, `for x in iterable` (ranges, arrays,
`Vector<T>`, `String` chars), `loop`, `break`, `continue`, and
`match` with exhaustive pattern checking over `enum`, `Option` and
`Result`. Match arms may carry a guard, `pattern if cond => body`
(v0.3.0): the guard is checked with the pattern bindings in scope,
runs only when the pattern matches, and a false guard falls
through to the next arm. Guarded arms never count toward
exhaustiveness, and guard bindings must be copy types (`NX0227`),
because a failed guard must leave the scrutinee intact. Conditions
must be `bool`; there is no truthiness. Named functions are values
and coerce to closure values where a `fn(A) -> B` type is expected;
closures with captures are section 5a.

## 5a. Closures (v0.4)

```nexa
let add = |x: i64| x + 1;          // expression body
let inc = || { count += 1; count }; // block body, captures `count`
apply(|x| x * 2, 21);               // parameter type inferred
```

- Syntax: `|params| expr` or `|params| { statements }`. Parameters
  may be annotated (`|x: i64|`), mutable (`|var x|`), or inferred
  from the expected `fn(A) -> B` type at the use site. A parameter
  that can be neither annotated nor inferred is `NX0228`. An
  explicit return type requires a block body: `|x| -> i64 { x }`.
  The return type otherwise comes from the expected type or the
  body. The expression body is greedy; parenthesize a closure used
  as an operand.
- A closure value has type `fn(A) -> B`. It can be stored in
  variables, struct fields, enum payloads, arrays and vectors,
  passed to and returned from functions, sent over channels, passed
  to spawned tasks, and called indirectly. A named function (or a
  function-item value) coerces to a closure value with an empty
  environment. Closures are move types, not `Copy`.
- Captures are **by value** at creation: a `Copy` capture is copied
  (the source stays usable and later changes to either side are
  independent); a non-`Copy` capture is **moved** into the closure
  environment, so using the source afterwards is the usual moved
  value error (`NX0301`). Capturing `&T` copies the reference;
  capturing `&mut T` moves it. The borrow checker applies as usual:
  a closure capturing a reference cannot outlive the referent.
- A captured `var` (or mutable parameter) may be assigned inside the
  closure; the environment persists across calls, so a counter
  closure counts up. The outer variable itself is **not** changed —
  capture is by value, not by reference. Assigning to a captured
  `let` is `NX0205`.
- Moving a non-`Copy` capture out of the environment inside the
  closure (including into a nested closure) is rejected (`NX0303`);
  borrow it or copy from it instead. Nested closures may capture
  `Copy` values through an enclosing closure.
- `return` inside a closure returns from the closure. `break` and
  `continue` cannot cross a closure boundary.
- A closure may be **self-recursive** (v1.0) when its type is known
  before the body is checked: either the binding is annotated,
  `let fib: fn(i64) -> i64 = |n| { ... fib(n - 1) ... };`, or the
  closure itself is fully annotated, `let fib = |n: i64| -> i64
  { ... };`. The binding must be `let`, not `var` (`NX0228`):
  reassignment would leave the environment's self-reference stale.
  The closure captures itself by value through its environment.
  On the VM that environment is a reference cycle and is not
  reclaimed when the closure goes out of scope; natively the
  environment drop glue skips the self slot, so other captures are
  freed exactly once and there is no double free.
- A closure is not an `extern "C"` function pointer and cannot be
  used where one is expected (`NX0228`), cannot be compared with
  `==`/`!=` (`NX0228`), cannot be cast to or from a raw pointer or
  C function pointer (`NX0208`), and cannot return a reference
  (`NX0228`). `print(closure)` prints `<fn>` and consumes the
  closure like any moved argument. `spawn` takes a named `task fn`;
  pass a closure to it as an argument instead of spawning the
  closure itself.

## 5b. Generic bounds and `Vector<T>` (v0.4)

A type parameter may declare the builtin bounds `Ord` (ordering
comparisons `< <= > >=`, and equality) and `Eq` (equality), combined
with `+`: `fn min<T: Ord>(a: T, b: T) -> T`. Inside the generic
body, operators on `T` are allowed exactly as the bounds permit;
arithmetic on a bare `T` is still rejected (there is no numeric
bound yet). At each instantiation the concrete type must satisfy
the bound, and a generic caller forwarding its own parameter must
declare the bound itself; violations and unknown bound names are
`NX0229`. Bounds may also name user-defined traits (section 5c),
combined freely with the builtin bounds: `fn show<T: Area + Eq>(...)`.
Orderable types are the integers, floats, `char`, `String` and raw
pointers; equatable types are everything except closures, channels,
ranges and task handles (and aggregates containing closures).
`std::core` provides generic `min`/`max`/`clamp` on this basis.

`Vector<T>` is generic on both targets for every element type with
a finite layout, including move types (`String`, structs, nested
vectors, closures, `Option<T>`, `Unit`). `std::collections`
provides generic `new`/`push`/`pop`/`len`/`set`/`swap`/`contains`
(`T: Eq`)/`reverse`/`sort` (`T: Ord`)/`sort_by`, plus higher-order
`map`/`fold`/`for_each`/`any`/`all` over element references and
consuming `map_owned`/`filter_owned`/`fold_owned`. There is
deliberately no generic owned `get<T>(&Vector<T>, i) -> Option<T>`
and no borrowed generic `filter` returning `Vector<T>`: both would
duplicate ownership of a move-type element. Index (`values[i]`,
bounds-checked) or borrow (`&values[i]`) instead; the concrete
`get_i64` (copies) and `get_str` (duplicates the string) remain.
Known limitations of this feature set:

- Closure parameter inference is local: annotations or an expected
  `fn(A) -> B` type are required, and two closures cannot infer each
  other's parameter types.
- The builtin bounds are only `Ord`/`Eq`; there is no arithmetic or
  `Clone` bound, so generic code cannot add or clone a bare `T`
  unless a user trait provides the operation.
- Aggregate equality (`==`/`!=` on structs, enums, `Option`,
  `Result`, vectors and arrays) is structural on both targets
  (v0.5): fields/elements compare recursively, strings by content,
  floats exactly (NaN is unequal, `-0.0 == 0.0`), channels, task
  handles and function values by identity, references by pointee.
  Ordering comparisons on aggregates remain rejected. There is no
  tuple literal syntax yet, so tuple equality is not reachable from
  source.
- A `Vector<T>` whose element type has no finite layout (a by-value
  recursive type) is `NX0501` natively.
- Captured-variable mutation is visible only through the closure
  itself, never through the outer variable (capture by value).

## 5c. Traits (v0.5)

```nexa
trait Area {
    fn area(self: &Self) -> f64;
}

struct Circle { radius: f64 }

impl Area for Circle {
    fn area(self: &Self) -> f64 { return self.radius * self.radius; }
}

fn show<T: Area>(x: &T) -> f64 { return x.area(); }
```

A trait declares method signatures; every method takes a receiver
(`self: Self`, `self: &Self` or `self: &mut Self`) and may use
`Self` in other parameter/return positions. `impl Trait for Type`
provides the methods; the compiler checks that every trait method
is implemented exactly once with a matching signature (after
`Self` substitution), that no extra methods are present, and that
the trait is implemented at most once per type (`NX0230`).
Implementations are supported for named types (including generic
impls such as `impl<T> Describe for Box<T>`, and `Option`/`Result`/
`Vector`/`Channel`), `String`, and the scalar types (`i64`, `f64`,
`bool`, `char`, ...). Inherent `impl Type { ... }` blocks work as
before; method names must be unique per type across inherent and
trait impls, because there is no qualified-call disambiguation yet.

Dispatch through a trait bound `T: Area` is **static**: the generic
body calls `x.area()`, and monomorphization rewrites the call to the
concrete impl at each instantiation, on both targets.

**Borrowed trait objects (v1.0).** `&dyn Trait` and `&mut dyn Trait`
are fat pointers `{ data, vtable }`; method calls dispatch at
runtime through the vtable, so heterogeneous values share one type:

```nexa
fn describe(shape: &dyn Shape) { print(shape.area()); }
let shapes: Vector<&dyn Shape> = [&square, &rect];
```

- Only the borrowed forms exist. Bare `dyn Trait` is not a value
  type (`NX0104`): there is no owning box type yet, so owned trait
  objects (`Box<dyn Trait>`) are future work.
- A trait is **object-safe** when every method takes `self: &Self`
  or `self: &mut Self` and `Self` appears nowhere else in its
  signatures. Using a non-object-safe trait as `dyn` is `NX0231`.
  An empty trait is vacuously object-safe.
- **Coercion** happens where the expected type is known: annotated
  bindings, function arguments, returns, assignments, struct fields,
  array/vector elements, `Some(...)`, channel sends and explicit
  casts (`&x as &dyn Trait`). The source must already be a
  reference (`&concrete` / `&mut concrete`, or an existing reference
  value); a bare value is not auto-borrowed. `&mut dyn Trait`
  reborrows to `&dyn Trait`; the reverse, and `&concrete` to
  `&mut dyn Trait`, are `NX0231`. A concrete type without the impl
  is `NX0229`. A bounded generic parameter coerces too
  (`fn show<T: Area>(x: &T) { let d: &dyn Area = x; }`), as does a
  generic impl (`impl<T> Area for Box<T>` from `&Box<i64>`).
- `&mut self` trait methods require a `&mut dyn Trait` receiver;
  calling one through `&dyn Trait` is `NX0231`. Field access and
  dereferencing a trait object as a value are `NX0231`; equality on
  trait objects is rejected (compare a method result instead).
  `&dyn Trait` is `Copy`; `&mut dyn Trait` moves like `&mut T`.
  Trait objects are not C-compatible and cannot appear in `extern`
  signatures.

Also not supported yet, each with a diagnostic: generic traits,
default method bodies, associated types/constants, supertraits, and
receiver-less trait methods. Calling a trait method on a type
without an impl, or on a generic parameter without the bound, is
`NX0212`; instantiating a bounded generic with a type that lacks
the impl is `NX0229`.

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
`?` propagates an error to the caller. `?` requires the enclosing
function to return the same kind (`Option` for `Option`, `Result`
for `Result`) and, for `Result`, the identical error type — there
is no implicit error conversion (`NX0223`). `panic(message)` aborts
the current task with a diagnostic. Exceptions are not part of the
language.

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
  contradictory limits are errors). Multiple `resource` blocks compose:
  the strictest (smallest) limit per key wins.
- The runtime reports what was **declared** and what was actually
  **enforced**; the two are never conflated:
  - `timeout` is enforced on both targets (VM: virtual sleep clock plus
    wall clock; native: watchdog thread, exit code 124) as `NX0701`.
  - `memory` is enforced on the VM by cumulative heap-allocation
    accounting (total allocated over the run, not live heap size) as
    `NX0701`, and natively on Linux via `setrlimit(RLIMIT_AS)`; on other
    platforms it is declared-not-enforced and the runtime warns.
  - `cpu` cores are declared parallelism, not enforced: the VM scheduler
    is single-threaded and native threads are scheduled by the OS without
    pinning.

## 10. Concurrency (Milestone 8)

```nexa
task fn worker(id: i64) -> i64 {
    return id * 14;
}

fn main() -> i32 {
    let a = spawn worker(1);
    let b = spawn worker(2);
    print(await a + await b);
    return 0;
}
```

`task fn` declares a task function. `spawn` starts it as an independent
task and returns a `Task<T>` handle; `await` suspends the current task
until the target completes and yields its result. There is no fake
asynchrony: a spawned task really interleaves with its spawner (tested by
output ordering). Scheduling differs by target, semantics do not:

- **VM**: cooperative, deterministic FIFO ready queue. A task yields at
  `await` on an unfinished task, blocking channel operations, `sleep_ms`,
  `yield_now()`, `spawn` (the child runs before the spawner continues),
  and after a 10,000-instruction quantum while others are ready.
- **Native**: tasks are OS threads; `await` joins. Only await/channel
  ordering is deterministic.

Task failure is reported at the `await` point: awaiting a panicked task
is `NX0702` (carrying the original panic), awaiting a cancelled task is
`NX0703`. A panic never unwinds into other tasks. When `main` returns,
pending tasks are abandoned.

`handle.cancel()` requests cooperative cancellation (returns whether the
task was still running) and `handle.is_done()` reports completion.
Cancellation is observed at checkpoints — `yield_now()`, `sleep_ms`,
channel send/recv, `await`, and VM quantum expiry. A compute loop that
never reaches a checkpoint cannot be cancelled; this limit is explicit.

`sleep_ms(n)` suspends the current task for `n` milliseconds (negative
means zero). On the VM it runs on a virtual clock (time advances to the
next sleeper when nothing is ready, so ordering is exact and instant);
natively it sleeps in real time.

Channels are the synchronization primitive:

```nexa
let ch: Channel<i64> = channel();            // unbounded
let bounded: Channel<i64> = channel_bounded(4); // sender blocks when full
ch.send(1);        // -> bool, false when closed
let value = ch.recv();
ch.close();
let shared = ch.clone(); // same queue, explicitly shared
```

`channel()`/`channel_bounded(n)` need a `Channel<T>` annotation — the
element type is not inferred from nothing. Methods borrow the channel;
the channel itself is a move type. After `close()`, queued values still
drain; `recv` on a closed, empty channel is `NX0705`. If every remaining
task is blocked and none is sleeping, the VM reports deadlock as
`NX0704` instead of hanging; native threads block (a `timeout` contract
bounds them).

### Structured concurrency: timeouts, groups, select (v0.5)

**`async fn` (v1.0)** is sugar over the same task machinery:
`async fn f(args) -> T { ... }` declares a task body, and calling
`f(args)` spawns it **eagerly** and returns a `Task<T>` handle, so
`await f(args)` and `let h = f(args); await h;` work, as does
`spawn f(args)` (equivalent to the direct call). `await` inside an
`async fn` awaits other task/async handles. This is deliberately
not a lazy Rust-style future: there is no poll protocol and no
state-machine transform; work starts at the call, exactly like
`spawn`, and cancellation/timeout/panic semantics are the task
semantics above. `async fn` is for free functions only (impl
methods and `main` are rejected), an async function cannot be used
as a value (`NX0217`; call it and await the handle), and
`async task fn` / `task async fn` are `NX0105` — pick one spelling.
The following primitives compose tasks without orphaning them. All timeouts are
integer milliseconds; negative values behave as zero. On the VM
they run on the virtual clock (a deadline advances time exactly
like a sleeper, so timeouts are deterministic and never deadlock);
natively they use real time.

- `ch.try_recv() -> Option<T>` never blocks: `Some(v)` if a value
  was queued, `None` if empty (including closed-and-empty; queued
  values still drain after close). Taking a value wakes a sender
  blocked on a bounded channel.
- `ch.recv_timeout(ms) -> Option<T>` blocks up to `ms` for a value:
  `Some(v)`, or `None` on timeout or closed-and-empty. It never
  raises `NX0705`.
- `handle.await_timeout(ms) -> Option<T>` consumes the handle like
  `await` (calling it on a borrowed handle is `NX0217`):
  `Some(result)` if the task finished in time, `None` on timeout.
  On timeout the task is cancelled cooperatively and the handle is
  gone — it cannot be retried. A panicked/cancelled task surfaces
  as `NX0702`/`NX0703`, exactly like `await`.
- `std::concurrency` task groups: `group_new()`, `group_add`,
  `group_len`, `group_cancel_all` (returns how many tasks were
  newly cancelled) and `group_join` (consumes the group, awaits in
  spawn order, returns results in spawn order). Dropping a group
  without joining detaches its tasks; it does not cancel them.
- `std::concurrency::select2(&a, &b, timeout_ms)` waits on two
  channels and returns `Select2::First(v)`, `Select2::Second(v)`
  or `Select2::Timeout`. It is implemented by polling `try_recv`
  (first channel first, 1 ms sleeps between rounds): if both are
  ready at the same poll the first wins, and the native timeout is
  approximate. A closed, empty channel never becomes ready.

`Task<T>` is a writable type (e.g. `Vector<Task<i64>>`), matching
the type `spawn` produces. Known limit (precise): native
cancellation and task panic are implemented by `longjmp` from the
runtime checkpoint/panic path, which bypasses the MIR drop
statements in the abandoned stack frames. Owning locals and
compiler temps live across a checkpoint — `String`, `Vector`,
`Channel`, task handles, closures, and aggregates containing them,
plus spill slots such as a channel-send value — may therefore leak
when a native task is cancelled or panics. The task result/argument
block itself is cleaned up, and the VM drops task frames and does
not leak (except reference cycles such as a recursive closure's
environment). A proper native fix needs runtime cooperation: a
thread-local cleanup stack that generated code registers owning
locals on and unregisters at frame exit, run by the checkpoint path
before `longjmp`. Drop glue is already idempotent (heap leaves are
nulled), but moved values, reassignment, nested calls and channel
send slots need care, so this is documented rather than half-fixed.
This predates the timeout primitives and applies to `cancel()`,
`await_timeout` cancellation and task panic alike.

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

- `nexac` — compiler driver: `init new check build run compile test fmt
  bench debug doc add publish search update tree target lsp version`.
- `nexa` — interactive command (REPL).
- `NPMX` — package manager: manifests, backtracking semver resolution,
  lockfiles, integrity verification, publish/search against a local
  index. No hosted public registry yet.

## 14. Versioning

Language versions are `MAJOR.MINOR`. Breaking syntax or semantic changes
require a major version and a migration note in `CHANGELOG.md`. The full
1.x stability, deprecation and bytecode-versioning policy (bytecode
format v7 in 1.0.0; `.nxbc` files are recompiled from source, not a
distribution format) is in `docs/stability.md`.
