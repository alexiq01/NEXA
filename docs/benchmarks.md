# NEXA Benchmarks (v1.0.0 development snapshot)

Measured 2026-12-28 on the current v1.0.0 development tree (the
the binary still reported `nexac 0.7.0` when these numbers were
taken (the 1.0.0 version bump landed later the same day), and other
v1.0 workstreams were
editing the tree the same day — re-run at the release tag before
quoting them as v1.0.0 release numbers). These are honest numbers
from one shared virtual machine, published with methodology so
anyone can reproduce or refute them. **No performance superiority
is claimed.** Native code is currently unoptimized LLVM IR compiled
by clang at `-O0` (see "Hot spots" — this is the single biggest
known lever); the VM is a straightforward stack interpreter. Both
have large, known headroom.

> Update after measurement: native builds now default to clang
> `-O2` (`nexac build --target native`, override with `-O0`..`-O3`),
> so native numbers below are a lower bound; the manual `-O2`
> figures in "Hot spots" indicate the expected range. Re-run at
> the release tag for final numbers.

Earlier published runs: v0.1.0 (2026-12-26, native fib(25) 1.78 ms
vs C 1.18 ms, VM ~315 ms) and v0.2.0 (2026-12-27, table in git
history). The comparison section below uses the v0.2.0 table.

## Environment

| | |
|---|---|
| CPU | AMD EPYC 9D25 (shared VM, 4 vCPUs visible) |
| OS | Linux x86_64, glibc 2.39 |
| nexac | 0.7.0 version string at measurement time, v1.0.0 dev tree, release build |
| clang | Ubuntu clang 23.1.8 |
| rustc | 1.101.0 (2026-12-22) |
| Load | shared host, load average ~1.7–2.4 during the runs (parallel build work on the same VM) |

A shared VM is noisy; treat differences under ~20% as noise. The
core table below is the second of two full runs taken minutes
apart; the first run's medians agreed within ~10% on every row
except VM fib, which caught a contention spike (704 ms median,
344 ms min) and is why the suite was re-run. Re-run on quiet
hardware before drawing conclusions.

## Methodology

```sh
cargo build --release
python3 benchmarks/run.py --runs 7 --json results.json   # core table
python3 benchmarks/run.py --all --json results.json      # + compile
        # times, sizes, std::web requests/sec
```

- Programs live in `benchmarks/nexa/`, with equivalent C
  (`benchmarks/c/`, clang `-O2`) and Rust (`benchmarks/rust/`,
  `rustc -O`) versions where a fair equivalent exists.
- The runner first verifies every target prints identical output,
  then times 7 runs after 1 warmup and reports the **median**, with
  the min–max spread in brackets.
- **VM times** come from `nexac bench`: compile once, run
  in-process, output suppressed. They exclude process startup and
  compilation.
- **Native/C/Rust times** are whole-process wall time, so they
  include process startup (~0.9 ms here). This asymmetry flatters
  the VM on short benchmarks and is why the startup row is not
  comparable across the two columns.
- Compile times are whole-process wall time, median of 5 after
  1 warmup, warm filesystem caches. Native builds include the
  clang invocation.
- Web numbers are loopback HTTP/1.1 keep-alive `GET /api/ping`
  from a Python `http.client` load generator (so the client is
  part of the measurement), median of 3 trials, request logger
  replaced with a no-op in `benchmarks/nexa/web_server.nx`.

## Results (median ms [min–max], lower is better)

| Benchmark | Workload | NEXA VM | NEXA native | C (-O2) | Rust (-O) |
|---|---|---:|---:|---:|---:|
| fib | recursive fib(25) | 360 [327–443] | 2.00 [1.93–2.41] | 1.34 | 2.02 |
| sieve | primes < 100,000 via Vector flags | 921 [889–958] | 6.82 [6.57–8.65] | 1.31 | 2.21 |
| strings | 2,000 concats to 8,000 chars + 2,000 contains | 13.9 [13.8–14.5] | 57.7 [56.6–67.1] | — | — |
| sort | sort 20,000 pseudo-random i64 | 51.5 [50.7–53.6] | 5.72 [5.58–6.52] | — | — |
| channel | 20,000 messages producer→consumer | 43.3 [43.1–44.3] | 6.32 [5.61–7.14] | — | — |
| ffi | 1,000,000 calls to libc `abs` | n/a (FFI refused on VM) | 6.14 [5.41–6.53] | — | — |
| startup | print one line | 0.004 (in-process) | 1.01 [0.83–1.22] (process) | — | — |
| closure_fib | fib(25) through a recursive closure | 430 [390–497] | 2.54 [2.37–4.40] | — | — |
| dyn_dispatch | 1,000,000 `&dyn Shape` method calls | 1473 [1424–1700] | 5.78 [4.51–6.48] | — | — |
| static_dispatch | 1,000,000 direct trait-method calls | 1444 [1381–1528] | 5.10 [4.93–10.36] | — | — |
| generic_dispatch | 1,000,000 calls via generic wrapper | 2043 [1993–2103] | 6.98 [6.81–7.13] | — | — |
| async_spawn | 2,000 async spawn+await round trips | 6.95 [6.52–7.37] | 79.6 [72.4–226.9] | — | — |
| async_group | 2,000 async tasks spawned, then joined | 15.8 [15.1–17.8] | 146 [108–198] | — | — |

## Reading these numbers

- **fib**: native NEXA is in the same ballpark as C/Rust for plain
  recursive integer code even at clang `-O0`. The VM is ~180x
  slower than native here — typical for an unoptimized interpreter
  without JIT.
- **sieve**: native is ~5.2x slower than C because every flag
  access goes through `Vector<i64>` intrinsics with bounds checks,
  while C uses a raw `char` array. The VM pays the same intrinsic
  cost per element plus interpretation.
- **strings**: the one row where the VM beats native. Native string
  concat allocates and copies through the C runtime on every call;
  VM strings are reference counted. This is a known native-runtime
  weakness, not a VM strength.
- **channel**: native tasks are OS threads with mutex/condvar
  handoff; VM tasks are cooperative. 20k messages cost ~6.3 ms
  native (~320 ns/message) and ~43 ms on the VM.
- **ffi**: ~6 ns per libc call including loop overhead — FFI calls
  are direct calls in generated code, no trampoline.
- **closure_fib**: indirect calls through a stored closure cost
  ~19% (VM) / ~27% (native) over direct recursive calls on the
  same fib(25). A closure cannot name itself in NEXA today; the
  benchmark uses the self-passing struct pattern.
- **dyn vs static vs generic dispatch**: on the VM, vtable
  dispatch is indistinguishable from direct static dispatch
  (1473 vs 1444 ms per 1M calls, inside the noise band), while
  routing the same call through a generic wrapper function costs
  ~40% more (2043 ms) — the extra call layer is the cost, not
  monomorphization. Native shows the same shape (dyn 5.78, static
  5.10, generic 6.98 ms including ~0.9 ms startup): at `-O0`
  nothing is inlined, so the wrapper is a real second call. These
  loops are close to loop-bound; they measure dispatch overhead,
  not useful work per call.
- **async**: VM spawn+await is ~3.5 µs per task (6.95 ms / 2,000)
  and spawning 2,000 live tasks into a group then joining is
  ~7.9 µs per task. Native pays OS-thread creation per task:
  ~40 µs per sequential spawn+await and ~73 µs per grouped task
  in this run (the run minutes earlier measured 67 ms / 94 ms
  totals — thread creation is very load-sensitive on this VM).
  There is no thread pool or work-stealing scheduler yet; programs
  that spawn many short native tasks will feel this.

## std::web requests/sec (loopback)

`benchmarks/nexa/web_server.nx`, `GET /api/ping`, keep-alive,
median of 3 trials, 0 errors in every recorded trial:

| Server | 1 client, 2,000 req | 8 clients, 8,000 req |
|---|---:|---:|
| native, 1 worker | 4,195 rps | 4,451 rps |
| native, 4 workers | 4,651 rps | **1,969 rps** |
| VM, 4 workers | 409 rps (1,000 req) | not measured — see below |

The concurrent server is currently **slower under concurrent load
than the single-worker server** (1,969 vs 4,451 rps, reproduced in
every trial and in an earlier 1/2/4/8-worker sweep: more workers,
fewer requests/sec). This is a real contention bug, not noise;
see "Hot spots". Until it is fixed, `serve_concurrent` with more
than 1 worker buys connection parallelism (a slow client does not
block others) at a throughput cost, and the docs should not claim
otherwise.

The VM server answers ~409 rps sequentially but cannot serve
indefinitely: the VM's per-process instruction budget
(100,000,000 instructions, `vm/engine/src/lib.rs`) is exhausted
after roughly 2,200 requests of this workload (~45k instructions
per request including parsing), and the process then exits with
`error[NX0604]: instruction limit ... exceeded` from inside
`serve_concurrent_loop`. A long-running server on the VM needs
that budget to be configurable or not apply to serving; today the
VM target is for development and short runs, native is the
serving target.

## Compile times

Median ms [min–max], 5 runs after warmup:

| Command | Median |
|---|---:|
| `nexac check examples/hello.nx` | 2.0 [2.0–2.4] |
| `nexac build` (VM) hello | 2.2 [2.0–2.3] |
| `nexac build --target native` hello | 78.8 [75.9–81.7] |
| `nexac check examples/web_app/main.nx` | 714.8 [682.3–767.5] |
| `nexac build` (VM) web_app | 718.9 [704.5–777.1] |
| `nexac build --target native` web_app | 1354.4 [1320.0–1369.5] |

`check` and VM `build` cost the same on web_app: the front end
dominates, and the imported `std` modules (web_app pulls in
datetime, io, json, strings, time, web and their transitive
imports) are parsed and type-checked from source on every
invocation — there is no incremental cache or precompiled std
artifact yet. Native adds ~0.64 s of clang on web_app and ~77 ms
on hello (which also links the C runtime).

## Binary and WASM sizes

| Artifact | Bytes |
|---|---:|
| `target/release/nexac` | 9,754,400 |
| `target/release/nexa` (REPL) | 7,978,784 |
| `studio/wasm/nexa.wasm` | 1,244,329 |
| `studio/wasm/nexa.js` | 12,238 |
| hello, native executable | 15,968 |
| hello, `.nxbc` bytecode | 438 |
| web_app, native executable | 471,248 |
| web_app, `.nxbc` bytecode | 273,676 |

The Studio WASM on disk was built earlier the same day than the
`nexac` measured here, so its size may not reflect the final
v1.0.0 compiler; re-measure after the Studio rebuild.

## Comparison with v0.2.0 — regressions

Same machine class, v0.2.0 medians (2026-12-27) vs this run:

| Benchmark | VM v0.2.0 → now | Native v0.2.0 → now |
|---|---:|---:|
| fib | 290.9 → 360 (+24%) | 2.09 → 2.00 |
| sieve | 805.3 → 921 (+14%) | 6.31 → 6.82 |
| strings | 12.9 → 13.9 | 56.5 → 57.7 |
| sort | 44.8 → 51.5 (+15%) | 5.35 → 5.72 |
| channel | 35.3 → 43.3 (+23%) | 6.37 → 6.32 |
| ffi | — | 5.93 → 6.14 |
| startup | 0.004 → 0.004 | 1.06 → 1.01 |

C fib/sieve also drifted up in the same period (1.22 → 1.34 ms,
1.12 → 1.31 ms), and this run shared the host with parallel build
work, which hits the long VM rows hardest. So part of the VM
increase is environment, but VM rows rose consistently more
(+14–24%) than native or C rows, and a real per-instruction cost
increase in the VM loop (below) is a plausible contributor. This
is **not** proven to be a code regression and not proven to be
pure noise either; it needs one re-run on a quiet machine at the
release tag to settle. Native numbers show no regression beyond
noise.

## Hot spots found (for the coordinator; not fixed in this wave)

1. **Native builds use clang `-O0`.** `CompileOptions::opt_level`
   (`backend/llvm/src/lib.rs:118`) defaults to `0`, the CLI passes
   `..CompileOptions::default()` (`cli/src/commands.rs:871`), the
   backend emits `-O{opt_level}` (`backend/llvm/src/lib.rs:561`),
   and there is no CLI flag to change it. Manually recompiling the
   emitted IR at `-O2` (same machine, indicative ratios) gave:
   fib 2.45 → 1.47 ms, dyn_dispatch 5.82 → 1.56, static_dispatch
   5.08 → 1.15, generic_dispatch 8.84 → 1.32, closure_fib
   2.68 → 1.78, sieve 9.13 → 5.08. Defaulting native builds to
   `-O2` (plus an `--opt` flag) is worth roughly 1.7–6.7x on
   these rows and also compiles the C runtime optimized. Watch
   compile time and debuggability trade-offs; nothing here was
   measured with debug info.
2. **Web concurrency contention.** Every native allocation and
   free takes one global mutex protecting the allocation registry
   hash table (`runtime/native/nexa_runtime.c:348`, `nexa_alloc`
   at :433, `nexa_free_owned` at :452), and request handling in
   `std/web.nx` allocates many strings/vectors per request
   (splitting, substrings, clones, response building, plus a
   formatted log line at `std/web.nx:1229` even when the logger
   is a no-op — `set_logger` at :465 does not clear `router.log`).
   Shared stop/counter cells take another global mutex on every
   get/add (`nexa_runtime.c:2636`, `:2648`; counter incremented
   per request at `std/web.nx:1225`, `stop_requested` at :634).
   Accept is a 10 ms poll + 1 ms sleep (`std/web.nx:1378`) and
   reads use a 5 ms recv timeout + 1 ms sleep (`std/web.nx:1400`,
   read loop at :685). Likely fixes, in order: make shared cells
   atomic instead of mutex-guarded; shard or make the allocation
   registry thread-local (or compile it out in release); skip log
   formatting when logging is off; then re-measure before touching
   the poll loops.
3. **VM per-instruction overhead.** The dispatch loop
   (`vm/engine/src/lib.rs:1125` onwards) maintains three counters
   per instruction, checks the resource cpu budget, the global
   instruction limit, a `% 1024` timeout check, the task quantum,
   re-indexes `tasks[current].frames` to fetch the frame, and
   tests the debug hook — all before decoding the instruction.
   Hoisting frame state into locals, checking limits every N
   instructions instead of every one, and specializing the
   no-budget/no-debug path are the obvious levers, and may explain
   part of the VM drift vs v0.2.0.
4. **Native task = OS thread.** ~40 µs spawn+await per async task
   (async_spawn row) is thread creation cost. A bounded thread
   pool or green threads would change this row by an order of
   magnitude; until then, docs should steer users to channels /
   fewer, longer tasks on native.
5. **Compile time is front-end + std re-parse.** web_app `check`
   ≈ VM `build` ≈ 0.72 s; a cached/precompiled std or incremental
   checking is the lever, not codegen.
6. **Native string concat** still allocates and copies per concat
   (strings row, VM 4x faster than native). A rope or
   capacity-growing builder remains open from v0.2.0.

## Known performance work

1. Default native builds to clang `-O2` with an `--opt` override.
2. Fix web worker contention (atomic shared cells, allocation
   registry) and re-run the rps table.
3. Make the VM instruction budget configurable / inapplicable to
   long-running servers, or document the VM serving limit loudly.
4. VM dispatch: hoist frame state, batch limit checks, instruction
   fusion; a JIT remains a future milestone and is not advertised.
5. Native task scheduling: thread pool instead of thread-per-task.
6. Incremental compile / cached std; native string builder;
   bounds-check elision where analysis proves safety.

## v1.1.0 VM interpreter optimization

Interpreter dispatch optimization (predecoded threaded code,
superinstructions, pooled frames, i64 fast path) — **not a
JIT**. fib(25) on the VM: ~326 ms median before, ~160 ms after
in the least-contended interleaved round (median of 15, output
verified; shared host, parallel workstreams running). Extra
interleaved rounds gave 2.4-3.4x medians. Method, tables, and
caveats: `benchmarks/vm-speed-v1.1.md`. Re-measure on a quiet
machine before quoting a headline ratio.
