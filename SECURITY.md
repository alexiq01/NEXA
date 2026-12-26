# Security Policy

## Reporting a vulnerability

Please report security issues privately through GitHub Security Advisories
for this repository ("Report a vulnerability" under the Security tab)
instead of opening a public issue. Include the affected component
(compiler, VM, runtime, standard library), a minimal `.nx` reproducer if
applicable, and the impact you believe it has.

## Scope notes

- The compiler must never execute code from the source it compiles, and
  must not crash on hostile input: malformed source produces diagnostics,
  not panics.
- The NEXA VM verifies bytecode before execution; unverified bytecode is
  never run.
- Resource contracts only guarantee what the runtime actually enforces on
  the current platform; enforcement gaps are documented, not hidden.
- `unsafe` blocks are the documented boundary for raw memory access. Safe
  NEXA code must not be able to cause memory unsafety; a counterexample is
  a security bug.
