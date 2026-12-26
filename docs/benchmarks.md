# NEXA Benchmarks (v0.2.0)

Measured 2026-12-27 (v0.2.0; the v0.1.0 run was 2026-12-26 on the
same shared VM). These are honest numbers from one shared virtual
machine, published with methodology so anyone can reproduce or refute
them. **No performance superiority is claimed.** NEXA native code is
currently unoptimized LLVM IR fed to clang; the VM is a straightforward
stack interpreter. Both have large, known headroom.

## Environment

| | |
|---|---|
| CPU | AMD EPYC 9D25 (shared VM, 4 vCPUs visible) |
| OS | Linux x86_64, glibc 2.39 |
| nexac | 0.2.0 (release build) |
| clang | Ubuntu clang 23.1.8 |
| rustc | 1.101.0 (2026-12-22) |

A shared VM is noisy; treat differences under ~20% as noise. Re-run on
quiet hardware before drawing conclusions.

## Methodology

```sh
cargo build --release
python3 benchmarks/run.py --runs 7 --json results.json
```

- Programs live in `benchmarks/nexa/`, with equivalent C
  (`benchmarks/c/`, clang `-O2`) and Rust (`benchmarks/rust/`,
  `rustc -O`) versions where a fair equivalent exists.
- The runner first verifies every target prints identical output, then
  times 7 runs after 1 warmup and reports the **median** (min in the
  JSON). 
- **VM times** come from `nexac bench`: compile once, run in-process,
  output suppressed. They exclude process startup and compilation.
- **Native/C/Rust times** are whole-process wall time, so they include
  process startup (~0.9 ms here). This asymmetry flatters the VM on
  short benchmarks and is why the startup row is not comparable
  across the two columns.

## Results (median ms, lower is better)

| Benchmark | Workload | NEXA VM | NEXA native | C (-O2) | Rust (-O) |
|---|---|---:|---:|---:|---:|
| fib | recursive fib(25) | 290.9 | 2.09 | 1.22 | 1.71 |
| sieve | primes < 100,000 via Vector flags | 805.3 | 6.31 | 1.12 | 1.49 |
| strings | 2,000 concats to 8,000 chars + 2,000 contains | 12.9 | 56.5 | — | — |
| sort | sort 20,000 pseudo-random i64 | 44.8 | 5.35 | — | — |
| channel | 20,000 messages producer→consumer | 35.3 | 6.37 | — | — |
| ffi | 1,000,000 calls to libc `abs` | n/a (FFI refused on VM) | 5.93 | — | — |
| startup | print one line | 0.004 (in-process) | 1.06 (process) | — | — |

## Reading these numbers

- **fib**: native NEXA is in the same ballpark as C/Rust for plain
  recursive integer code, as expected since clang does the optimizing.
  The VM is ~140x slower than native here — typical for an unoptimized
  interpreter without JIT.
- **sieve**: native is ~5.6x slower than C because every flag access goes
  through `Vector<i64>` intrinsics with bounds checks, while C uses a
  raw `char` array. The VM pays the same intrinsic cost per element
  plus interpretation.
- **strings**: the one row where the VM beats native. Native string
  concat allocates and copies through the C runtime on every call;
  VM strings are reference counted. This is a known native-runtime
  weakness, not a VM strength. Memory-freeing effect: since v0.2.0
  each reassignment (`s = concat(&s, ...)`) frees the previous
  string instead of leaking it until process exit, so native peak
  memory for this benchmark is now bounded by the live string
  (~8 KB) rather than the sum of all intermediates (~8 MB). The
  measured native time, 56.5 ms vs 60.4 ms in v0.1.0, is within
  this VM's noise band — freeing shows no measurable regression
  here, and the allocator reuses the freed blocks.
- **channel**: native tasks are OS threads with mutex/condvar handoff;
  VM tasks are cooperative with a virtual clock. 20k messages cost
  ~6.4 ms native (~320 ns/message) and ~35 ms on the VM.
- **ffi**: ~6 ns per libc call including loop overhead — FFI calls are
  direct calls in generated code, no trampoline.

## Known performance work (post-0.2.0)

1. Native string concat: avoid the full copy per concat (rope or
   capacity-growing builder); allocation freeing landed in v0.2.0.
2. LLVM optimization pipeline options (`-O2` pass pipeline on the IR,
   not just clang's default for the emitted module).
3. VM dispatch: computed-goto style loop / instruction fusion; a JIT
   remains a future milestone and is not advertised.
4. Bounds-check elision where the ownership/index analysis proves safety.
