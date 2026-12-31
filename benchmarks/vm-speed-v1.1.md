# VM speed workstream (v1.1.0, workstream A)

Owner: Yassin T. Ibrahim, inventor of NEXA.

## What shipped

Interpreter dispatch optimization in `vm/engine` only. **This is
not a JIT** — no native code is generated, and the bytecode format
is unchanged:

- **Predecoded threaded code** (`vm/engine/src/prepared.rs`): after
  verification, each function is decoded once per `run_module`
  call into a vector of operations; jump operands become indices
  into that vector, so the dispatch loop never re-decodes
  instruction bytes. Constants are materialized once, so `Const`
  clones a prepared value instead of rebuilding it (a string
  constant no longer allocates a fresh `Rc<str>` per execution).
- **Superinstructions**: common sequences from the
  MIR-to-bytecode compiler's temporary-heavy lowering are fused
  into single dispatch operations — load/const/binary/store,
  load/load/binary/store, call/store (optionally with a trailing
  jump or the return-place tail, delivered via a pending-return
  slot on the caller frame), copy/const stores, branch-on-local
  (including the boolean-test `if`/`match` lowering), and
  return-a-local/const/binary tails. Fused returns still store
  into the original destination and return-place locals, so
  references to them observe the same writes as unfused code.
  Fusion never crosses an instruction targeted by a jump from
  outside the group.
- **Pooled call frames**: returned frames are recycled (bounded
  pool); their locals/stack allocations and uniquely-owned local
  cells are reused instead of allocating per call. A cell still
  referenced from outside the frame is never reused, so pooling
  cannot create aliasing. Direct `Call` moves arguments from the
  caller's operand stack into callee locals without an
  intermediate argument vector.
- **64-bit integer fast path**: binary operations on integer
  types up to 64 bits with operands fitting in `i64`/`u64` are
  computed in 64 bits instead of `i128`/`u128`, with identical
  checked-overflow, division-by-zero, shift and result-range
  semantics (left shifts are computed wide then range-checked,
  matching the generic path). Wider types and out-of-range
  operands fall back to the generic path.

Fusion is disabled — plain 1:1 predecoded code — when a debugger
hook is attached (the hook must observe every original
instruction) and when the module declares a per-task
`cpu: N instructions` budget (accounting stays
instruction-exact). Otherwise a fused group is charged the number
of original instructions it replaces.

## Why not a baseline JIT (Cranelift) in this release

Assessed and rejected for v1.1.0, honestly:

- The workspace forbids `unsafe` (`unsafe_code = "forbid"`).
  Calling JIT-compiled code requires transmuting a code pointer
  to a function pointer, which is `unsafe` and would need a
  workspace policy exception.
- The VM must also compile for `wasm32-unknown-unknown` (NEXA
  Studio in the browser), where Cranelift JIT does not apply; a
  JIT would be a second, native-only execution path to keep
  semantically identical.
- Exact preservation of the cooperative scheduler, debugger
  hook, instruction limits, resource accounting, checked
  overflow and the reference-cell value model across a
  native-code boundary is a much larger change than this
  workstream, with real correctness risk.
- Cranelift is a heavy dependency tree for a project that
  currently builds with a small, audited set.

A future JIT remains possible behind those decisions; nothing
here blocks it (prepared code is a natural place to attach
hot-function profiling).

## Measurement

Program: `benchmarks/nexa/fib.nx` (`fib(25)`, prints `75025`),
compiled once, then repeated in-process `run_module` calls timed
(each timed run includes verification and predecoding, matching
`nexac bench`; process startup and source compilation excluded).
Output verified on every run. Reproduce with:

```sh
cargo run --release -p nexa-vm --example fib_bench -- 15
```

The fib bytecode is temporary-heavy (9 locals, roughly 38
instructions on the recursive path, 242,785 calls), which is why
fusion and frame pooling help it specifically; do not generalize
the ratio to all programs.

Other v1.1.0 workstreams were building in parallel on the same
machine (load average roughly 4–16 during measurement), so
absolute times are inflated and variable. Baseline (pre-change
tree exported from the staged index) and optimized binaries were
therefore run interleaved under the same load, 15 runs each per
round after one warmup, output verified every run:

| round | baseline median | optimized median | baseline min | optimized min |
|-------|----------------:|-----------------:|-------------:|--------------:|
| 1     | 326.3 ms        | 160.3 ms         | 322.3 ms     | 116.9 ms      |
| 2     | 684.1 ms        | 297.7 ms         | 434.9 ms     | 230.4 ms      |
| 3     | 1025.8 ms       | 241.7 ms         | 835.6 ms     | 205.6 ms      |

Round 1 was the least contended: **2.0× on median, 2.8× on
minimum**. Later rounds were more contended and load shifted
between runs, so their larger ratios should not be quoted as
the speedup. Four further interleaved rounds of 9 runs gave
median ratios of 2.4×–3.4×. A fair summary is roughly **2–3×
on this fib benchmark under these conditions**; re-measure on a
quiet machine before publishing a headline number.

## Limits

- Predecoding costs time linear in code size on every
  `run_module` call, like the verification pass that already ran
  there. Very short programs pay it without much dispatch saving.
- With fusion on, the scheduler quantum and the global
  instruction limit are observed at fused-group granularity (a
  group is at most 9 original instructions), and the store/jump
  half of a fused call group is charged when the call is made
  rather than when the callee returns. The per-task cpu budget
  and the debugger keep exact per-instruction behavior by
  disabling fusion.
- Error source locations inside a fused group resolve to the
  group's following instruction, as they did to the following
  instruction before; in practice this is the same source line.
- The frame pool retains at most 1024 frames; a pooled frame
  whose locals contain a reference cycle (recursive closure)
  retains those cells until the frame is reused and they are
  replaced.
- No claim is made about programs dominated by intrinsics,
  allocation of aggregates/strings, or host IO; those paths are
  largely unchanged.
