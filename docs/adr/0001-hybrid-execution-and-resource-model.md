# ADR 0001: Hybrid execution and a first-class resource model

Status: Accepted (2026-12-26)

## Context

NEXA aims at systems programming — low-level control, memory and resource
management, concurrency, networking, OS interaction — with portable
execution. Existing languages force a choice between native-only (fast,
platform-specific builds) and VM-only (portable, runtime-dependent), and
none makes a program's resource requirements a checked part of the source.

## Decision

1. **Two official targets, one semantics.** `nexac build --target native`
   compiles through LLVM to a native executable; `--target vm` compiles to
   NEXA bytecode for the custom NEXA VM. Both consume the same MIR, so
   language semantics cannot drift between targets.
2. **VM first.** The bytecode VM (Milestone 6) lands before the LLVM
   backend (Milestone 7) because it is the fastest path to a runnable,
   testable language and defines the reference semantics.
3. **Resource contracts are language syntax.** `resource` blocks declare
   memory/CPU/time requirements. The compiler validates them; the runtime
   enforces what the OS allows and reports the rest honestly. Declared and
   enforced limits are never conflated.
4. **Ownership without a GC.** Move semantics, borrowing and lifetimes are
   checked statically (Milestone 5). `unsafe` is the only escape hatch.
5. **Implementation in Rust**, as a workspace of single-responsibility
   crates, with `unsafe` forbidden in the compiler itself.

## Consequences

- Every language feature must be implementable on both backends; features
  that only make sense natively (raw pointers) live behind `unsafe` and are
  rejected for the VM target with a clear diagnostic.
- The VM defines reference behavior; native-backend bugs are found by
  differential tests against the VM.
- Resource enforcement quality varies by OS; diagnostics must state what
  is enforced on the current platform.
