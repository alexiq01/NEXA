# ADR 0002: MIR as the shared backend input, ownership as dataflow

Status: Accepted (2026-12-26)

## Context

Milestone 5 adds HIR, MIR and ownership analysis. Two design questions
needed recording: what form MIR takes (it must serve both the bytecode
VM of Milestone 6 and the LLVM backend of Milestone 7), and how
ownership/borrow checking is implemented.

## Decision

1. **HIR is typed and desugared, MIR is a CFG.** HIR keeps expression
   structure but resolves names to locals, annotates every expression
   with its type, and desugars `for`, compound assignment, `?`,
   method calls and literals. MIR lowers HIR to basic blocks with
   explicit locals, places (field/index/deref projections), rvalues
   and terminators (goto, switch, call, spawn, await, return, panic).
   Both backends consume MIR only.
2. **Ownership is a dataflow analysis over MIR**, not a syntactic
   check over the AST. A forward analysis tracks initialization state
   (initialized / moved / partially moved / possibly moved /
   uninitialized) and borrow provenance per place, at field
   granularity, to a fixpoint over loops and branches. A backward
   analysis tracks `(place, borrow)` tokens that will be used later,
   giving non-lexical borrow lifetimes: a borrow conflicts only while
   it will still be used.
3. **Copy is structural.** Scalars, `bool`, `char`, shared references
   and aggregates of `Copy` types copy; `String`, `Vector`, task
   handles, `&mut`, generic parameters and named types containing a
   move type move. There is no user `Copy` trait yet.
4. **Consuming iteration is a protocol.** `for` over an owned
   collection lowers to an `IterElement` rvalue; the protocol
   guarantees each element is produced once, so ownership does not
   treat it as repeated indexed moves.
5. **Temporary borrows get lifetime extension.** `&"hi"` materializes
   the value in a MIR temp that lives as long as the borrow is used;
   returning such a borrow is still rejected as dangling.

## Consequences

- Backends never see surface syntax; semantic differences between the
  VM and native targets can only come from MIR lowering or backend
  bugs, which differential tests can target.
- Ownership errors are reported with stable codes `NX0301`–`NX0308`
  and source spans from MIR places.
- Known limits (documented in `nexa-mir::ownership`): index
  projections are not distinguished, generic parameters are move
  types, interprocedural lifetimes assume returned references borrow
  from reference arguments, and unreachable blocks are not checked.
