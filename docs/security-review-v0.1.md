# NEXA Security Review — v0.1.0

Date: 2026-12-26. Scope: compiler pipeline, bytecode verifier, VM,
FFI boundary, native C runtime, NPMX, CLI. Method: code audit of the
trust boundaries plus new deterministic fuzz harnesses. This is a
self-review by the project, not an external audit.

## Summary

Two real defects were found and fixed with regression tests. No
secrets were found in the repository. The compiler has **zero external
Rust dependencies** (Cargo.lock contains only the 14 workspace crates),
so there is no third-party supply chain to audit; `cargo audit` is not
installed in this environment, and with no dependencies it would have
nothing to check.

## Findings

### Fixed

1. **High — heap corruption via huge bounded channel (native).**
   `nexa_channel_new` computed `capacity * elem_size` in `size_t`
   before allocation; `channel_bounded(2^62)` wrapped the product,
   under-allocated the slot buffer, and the first `send` wrote out of
   bounds. The same unchecked pattern existed in channel growth,
   vector growth and the TCP handle table.
   Fix: `nexa_alloc_array(count, elem_size)` with checked
   multiplication and a size cap, exiting with `NX0701` (code 124)
   instead of corrupting memory.
   Regression test:
   `huge_bounded_channel_fails_cleanly_not_heap_corruption`
   (backend/llvm/tests/runtime_integration.rs).

2. **Medium — NPMX checksum hang via symlink cycle.**
   `collect_nx` followed symlinked directories while hashing package
   sources; a `src/loop -> ..` symlink made `package_checksum`
   recurse forever, hanging any build that verifies the lockfile.
   Fix: symlinks are never followed during checksum collection and
   recursion depth is capped at 32; hashed content must live inside
   the package tree.
   Regression test: `checksum_ignores_symlink_cycles`
   (package-manager/src/lock.rs).

### Reviewed, no defect found

- **Hostile source**: new deterministic fuzz harness
  (compiler/driver/tests/fuzz_tests.rs) runs 600 seeded mutations and
  300 token-soup programs through load → check → bytecode → VM with
  tight limits, plus nesting depths up to 5,000. No panics, no hangs;
  the parser depth cap and stage short-circuiting hold.
- **Bytecode verifier**: 800 seeded corruptions and 200 random-garbage
  inputs (vm/engine/tests/fuzz_tests.rs) — decode/verify/run produce
  structured errors only. Verifier checks index bounds, jump targets
  on instruction boundaries and stack-depth consistency before any
  execution.
- **VM limits**: call depth, instruction budget, checked arithmetic,
  bounds-checked indexing, cumulative heap accounting under a
  `resource` memory contract, timeout on virtual + wall clock.
- **FFI boundary**: extern calls and raw-pointer operations require
  `unsafe`; owned pointers must be discharged (leak/double-release/
  wrong-release are `NX0403`); nullability is explicit; C++ exceptions
  and Rust panics are caught at the bridge and returned as errors.
  Residual risk is inherent: `unsafe` code and foreign libraries are
  trusted, as documented in specs/ffi-spec.md.
- **NPMX**: lockfile SHA-256 over manifest + sources, tamper detected
  (`NX0906`), no silent re-locking; registry/git dependencies are
  rejected with a diagnostic rather than fetched. Path dependencies
  may legitimately point outside the project (`../mathlib`), so no
  traversal restriction is applied to the dependency root itself —
  that is the documented local-path model, equivalent to Cargo path
  deps. Note the checksum covers `.nx` sources and `nexa.toml`, not
  native libraries named in `[link]`; treat linked binaries as trusted
  build inputs.
- **CLI**: `nexac init` refuses to overwrite a non-empty directory;
  build output paths are taken from the user's own flags (no
  untrusted input reaches them in normal use); invalid UTF-8 source
  files produce `NX0806`, not a crash.
- **Native C runtime**: audited allocation sites (finding 1), channel
  mutex/condvar logic, TCP handle table (bounds-checked handles,
  capped recv size), filesystem read growth, watchdog and
  `setrlimit` paths. No `strcpy`/`sprintf`/`gets` anywhere.
- **Secrets**: repository scanned for keys/tokens/passwords — clean.
  CI workflow file exists locally but is not pushed (GitHub App lacks
  the `workflows` permission), so no CI secrets surface exists yet.

### Accepted risks / known limitations

- Native strings/vectors leak until process exit (documented, ADR
  0006); long-running native programs that allocate in a loop will
  grow memory. A `resource` memory contract bounds this on Linux.
- Embedded NUL bytes truncate native string operations (VM is exact).
- FFI ownership validation is intraprocedural and flow-insensitive;
  it catches straight-line leaks/double-releases, not arbitrary
  control flow. `unsafe` remains a trust boundary.
- Native cancellation is cooperative: a task in a pure compute loop
  without checkpoints cannot be cancelled; the `timeout` contract is
  the hard bound. Native deadlock is not detected (VM detects it,
  `NX0704`).
- `cpu` resource contracts are declared, not enforced (no thread
  pinning) on either target; reports say so explicitly.
- No sandboxing of compiled programs: NEXA programs run with the
  user's privileges, like C/Rust programs. The VM limits are resource
  guards, not a security sandbox for hostile bytecode beyond verifier
  + limit enforcement.

## Recommendations after 0.1.0

1. External review of the C runtime and LLVM codegen before 1.0.
2. Coverage-guided fuzzing (cargo-fuzz) for parser and verifier in CI
   once the workflow file can be pushed.
3. Free/arena allocation for native strings and vectors.
4. Sign release artifacts and publish checksums with the GitHub
   release.
