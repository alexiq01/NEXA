# Design notes: `dyn Trait`, `async fn`, and CPU budgets

> **Status: SHIPPED in v1.0.0 (2026-12-28).** Borrowed trait
> objects (`&dyn Trait` / `&mut dyn Trait`, vtable dispatch on
> both targets, `NX0231` object-safety, bytecode v7) and eager
> `async fn` + `await` (calling spawns immediately and returns
> `Task<T>`, nested await included) are implemented and tested,
> essentially along the lines this document proposed for `dyn`
> and with the eager semantics it argued for instead of lazy
> futures. Owned `Box<dyn Trait>` remains future work (no box
> type yet), exactly as section "Owned objects later" below
> predicted. User-facing docs: `examples/dyn_trait.nx`,
> `examples/async_await.nx`, `docs/guide-ar.md` (v1.0.0
> sections), `docs/book-ar.md` chapter 19, and
> `docs/release-notes-v1.0.0.md`. The rest of this file is the
> original design record, kept for history; statements below
> about what is "unimplemented" describe the pre-1.0 state.

Historical status (pre-1.0): `cpu` instruction budgets were
implemented in the v0.7 workstream; `dyn Trait` and `async fn`
were then deliberately unimplemented, with explicit diagnostics
instead of silent miscompilation. This document
records what exists today, what users should write instead, and the
concrete work a real implementation would take, so a future
milestone does not start from folklore.

## What exists today

- `dyn Trait` is a parse diagnostic, `NX0104`
  (`compiler/parser/src/lib.rs`, `parse_named_type`), with help
  pointing at generic bounds. Traits are static bounds only:
  `fn show<T: Area>(x: &T)` resolves method calls through the bound
  and monomorphization rewrites them to the concrete `Type::method`
  on both targets. There are no default methods, associated types,
  generic traits, or supertraits.
- `async fn` is a parse diagnostic, `NX0105` (`parse_item`), with
  help pointing at `task fn` + `spawn`/`await`. Concurrency is
  structured tasks: VM cooperative scheduler (deterministic, virtual
  clock), native OS threads, channels, cancellation, timeouts and
  task groups.
- `cpu` resource contracts now have two independent slots that may
  coexist in one block: `cpu: N cores` (declared parallelism, not
  enforced on either target — the VM scheduler is single-threaded
  and native threads are not pinned) and `cpu: N instructions`
  (per-task bytecode instruction budget, enforced by the VM with
  `NX0701`, a spawned task's breach surfacing at `await` as
  `NX0702`; declared-not-enforced natively, where `timeout` is the
  CPU bound). See ADR 0005 and `specs/bytecode.md` (format v6).

## Write this instead today

- Heterogeneous behaviour with a known set of types: an `enum` plus
  `match` (exhaustiveness is checked), or a generic bound when the
  caller picks one concrete type.
- Heterogeneous behaviour with an open set of behaviours: a struct
  of closures. Closures are values of type `fn(A) -> B` with a
  captured environment, which is exactly a hand-rolled vtable entry:
  `struct Handler { on_event: fn(&mut App, &Event) }`. `std::gui`'s
  handler parameter is this pattern.
- Async work: `task fn` + `spawn`, channels for streaming results,
  `await_timeout`/`recv_timeout`/`select2` for deadlines. A task
  that must not run forever gets a `timeout` contract, and on the VM
  a `cpu: N instructions` budget.

## `dyn Trait`: what a real implementation takes

The blocker is not the vtable; it is ownership. NEXA has no heap
box type (`Box<T>` does not exist), so an owned trait object has
nowhere to live, and an unsized value cannot be a struct field,
vector element, or local. The feasible first step is therefore
borrowed trait objects only: `&dyn Trait` and `&mut dyn Trait`.

1. **Parser/AST**: `TypeKind::Dyn { trait_path }` in type position
   (replacing the `NX0104` rejection), only directly under `&`/`&mut`
   at first; bare `dyn Trait` stays a diagnostic explaining why.
2. **Semantic**: `Ty::Dyn(trait_id)`; object-safety check at the
   trait declaration or first `dyn` use (`NX023x`): every method
   takes `&Self` or `&mut Self`, no generic methods, no associated
   types (none exist yet), no `Self` in argument/return position.
   Coercion sites are explicit: `&value` where `&dyn Trait` is
   expected, checked against the impl table (`NX0229` when missing).
   Method calls on `&dyn Trait` resolve to a vtable slot index
   recorded for MIR, like closure signatures are recorded today.
3. **MIR**: a fat pointer aggregate `{ data: ptr, vtable: ptr }`,
   deliberately the same two-word shape as a closure value
   (`{ fn, env }`), so locals, arguments and returns reuse existing
   layout code. Coercion materializes a per-(type, trait) vtable
   constant: one function pointer per method, in declaration order.
   No drop entry is needed while only borrowed objects exist.
4. **Bytecode/VM** (format v7): `CallVirtual { slot, argc }` pops the
   fat pointer, looks up the function index in the vtable constant,
   and calls it with the data pointer as the hidden self argument —
   the same calling convention `CallIndirect` already uses for
   closures. The verifier checks slot/argc against the vtable.
5. **LLVM**: `{ ptr, ptr }` value, vtable as a private constant
   array of function pointers, indirect call through the loaded
   slot. No runtime support needed.
6. **Owned objects later**: only after a `Box<T>` (or equivalent
   owning pointer with drop glue) exists; the vtable then gains
   `drop` and `size`/`align` entries, and `Vector<Box<dyn Trait>>`
   becomes the heterogeneous-collection story. Doing owned `dyn`
   before `Box` would mean inventing both at once.

Estimated surface: parser + semantic (object safety, coercion),
MIR lowering, one bytecode opcode + verifier rule, LLVM indirect
call, differential tests per target. No scheduler or runtime change.

## `async fn`: why it is not just syntax

`task fn` already is the asynchronous unit, and it is *eager*: spawn
starts work, `await` collects. An `async fn` in the Rust sense is a
lazy future value, which needs machinery NEXA does not have:

1. A `Future<T>` type with a poll protocol, plus an executor that
   drives futures — on the VM that means integrating with the
   cooperative scheduler and virtual clock; natively it means either
   a thread per future (which is just `spawn`) or a real reactor for
   IO readiness, which the blocking TCP/file intrinsics cannot feed.
2. A state-machine transform in MIR: locals live across suspension
   points become fields of a generated struct. NEXA's ownership and
   borrow checking run over MIR, so borrows held across an `await`
   point would need the self-referential-struct rules that make
   Rust's async borrow errors what they are — a large semantic
   surface for a language whose tasks currently move owned values
   into `spawn` and sidestep the whole problem.
3. Cancellation and panic semantics for dropped futures, defined
   against the existing `NX0702`/`NX0703` task model.

Until there is a non-blocking IO story (readiness-based sockets and
files on both targets), `async fn` would be syntax over threads:
the honest move is to keep `NX0105` pointing at `task fn`, and to
spend the effort on the task primitives (timeouts, groups, select)
that already compose. If non-blocking IO lands, revisit with the
future type designed around the VM scheduler first, because its
determinism is the feature native threads cannot offer.

## CPU enforcement: what was done and what was not

Done: `cpu: N instructions` per-task VM budget (above). It is
deterministic, testable, and bounds compute-bound tasks that never
reach a yield or timeout check — the gap `timeout` (wall/virtual
clock) and the global instruction limit (whole program, host-set)
did not cover per task.

Not done, on purpose: native instruction counting (would need
compiler-inserted counters on every back-edge — measurable overhead
and still not comparable to VM bytecode counts), core pinning
(`sched_setaffinity` is Linux-only and `cpu: N cores` is a
parallelism declaration, not an affinity request), and CPU-time
rlimits (`RLIMIT_CPU` is whole-process seconds; presenting it as
the instruction budget would be a fake equivalence). Native runs
report the budget as declared-not-enforced and point at `timeout`.
