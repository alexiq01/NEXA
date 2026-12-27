# ADR 0005: Runtime, tasks, and resource enforcement

Status: accepted, implemented in Milestone 8.

## Context

`task fn`/`spawn`/`await` and `resource` blocks parsed and type-checked
since Milestones 3–5, but both backends rejected them (`NX0501`/`NX0601`)
and resource contracts were validated, never enforced. Milestone 8 makes
them real on both targets without claiming guarantees a target cannot
provide.

## Decision

### One semantics, two schedulers

- **VM**: cooperative multitasking inside the interpreter. Each task is
  a resumable execution state (call frames + operand stacks). The ready
  queue is FIFO; a task runs until it awaits an unfinished task, blocks
  on a channel, sleeps, calls `yield_now()`, spawns (the spawner yields
  so the child runs first), or exhausts a 10,000-instruction quantum
  while other tasks are ready. Scheduling is deterministic: the same
  program produces the same interleaving on every run.
- **Native**: tasks are OS threads (pthread) provided by the C runtime
  in `runtime/native/nexa_runtime.c`, compiled and linked by the LLVM
  driver only when a program uses tasks/channels/sleep/yield or declares
  a resource contract. `await` is `pthread_join`. Interleaving is
  OS-scheduled, so only await/channel ordering is deterministic.

### Cancellation and panic are values at the await point

`handle.cancel()` requests cooperative cancellation and returns whether
the task was still running; `handle.is_done()` reports completion. A
cancelled task stops at its next checkpoint (`yield_now`, `sleep_ms`,
channel send/recv, `await`, quantum expiry on the VM). A compute loop
that never reaches a checkpoint cannot be cancelled on either target —
documented, not hidden. Awaiting a cancelled task is `NX0703`;
awaiting a panicked task is `NX0702` carrying the original message (VM:
structured diagnostic; native: stderr + exit 101). A panic never
unwinds into other tasks (VM task state; native `setjmp`/`longjmp`
thread boundary). When `main` returns, pending tasks are abandoned.

### Channels are the synchronization primitive

`Channel<T>` is a builtin type. `channel()` is unbounded,
`channel_bounded(n)` blocks the sender when full; both need a type
annotation (`let ch: Channel<i64> = channel();`) because the element
type cannot be inferred from nothing. `send` returns `false` on a
closed channel; `recv` drains queued values after `close()` and is
`NX0705` on a closed, empty channel. Channels are move types;
`ch.clone()` shares the same queue explicitly. Methods borrow the
channel, so sending does not move it.

### Sleep

`sleep_ms(n)` suspends the current task. On the VM it runs on a
**virtual clock**: when no task is ready, time advances to the next
sleeper, so ordering is exact and tests are instant. Natively it sleeps
in real time (1 ms slices, so cancellation is prompt). The observable
ordering semantics match; wall-clock duration does not — documented in
the spec.

### Resource enforcement, declared vs enforced

The `nexa-runtime` crate owns the contract model: multiple `resource`
blocks compose by strictest limit per key, and every run reports what
was declared and what was actually enforced.

| Contract | VM | Native |
|---|---|---|
| `timeout` | Enforced: virtual sleep clock + wall clock, `NX0701` | Enforced: watchdog thread, `NX0701`, exit 124 |
| `memory` | Enforced: cumulative heap-allocation accounting, `NX0701` | Enforced on Linux via `setrlimit(RLIMIT_AS)`; declared-not-enforced elsewhere (warning) |
| `cpu: N cores` | Declared only: scheduler is single-threaded | Declared only: threads are not pinned |
| `cpu: N instructions` | Enforced: per-task instruction budget (main included), `NX0701`; a spawned task's breach surfaces at `await` as `NX0702` | Declared only: native code has no instruction counter; `timeout` is the native CPU bound |

The instruction budget counts executed bytecode instructions per
task, so it is deterministic and target-independent in meaning, but
it is a VM-only enforcement: the same contract on the native target
is reported as declared-not-enforced, never silently dropped.
`cpu: N cores` and `cpu: N instructions` are independent slots and
may coexist in one `resource` block (bytecode format v6 carries the
budget in the contract trailer).

VM memory accounting is cumulative (never decremented), so it bounds
total allocation over the run, not live heap size — conservative and
deterministic. Deadlock (all remaining tasks blocked, none sleeping)
is detected on the VM as `NX0704` instead of hanging; natively threads
simply block and a `timeout` contract is the bound.

## Consequences

- Bytecode format v2: per-function `is_task` flag, resource contract in
  the module, and opcodes `Spawn`/`Await`/`SleepMs`/`YieldNow`/
  `Channel*`/`TaskCancel`/`TaskIsDone`; the verifier checks spawn
  targets. See `specs/bytecode.md`.
- Runtime diagnostics occupy `NX0701`–`NX0705`.
- Native programs that use none of this link no runtime and keep the
  exact Milestone 6/7 behavior.
- No `unsafe` was added to compiler crates; the only new unsafe surface
  is the C runtime, whose API is documented in `nexa_runtime.h`.
