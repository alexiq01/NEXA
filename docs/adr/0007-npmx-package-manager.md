# ADR 0007: NPMX package manager (path dependencies + lockfile)

Status: accepted, implemented in Milestone 9 Stage 3. Completes
Milestone 9 (stdlib + `nexac` CLI + NPMX).

## Context

Stage 1 built package module roots into the driver
(`ModuleRoot { name, dir }`, `lib.nx` + `<mod>.nx`, pub-only) as
the NPMX plug-in point; Stage 2 parsed `[dependencies]` in
`nexa.toml` and warned they were not resolved. Stage 3 makes them
real without inventing a registry nobody can use yet: there is no
hosting, no accounts and no signing story, so a registry now
would be fake surface. Path dependencies cover the real current
need — splitting a project into libraries inside one tree.

## Decision

- New crate `package-manager/` (`nexa-npmx`), zero external
  dependencies like the rest of the workspace. The Stage 2
  TOML-subset manifest parser moved here and grew `[link] libs`
  string arrays, duplicate detection and unknown-key errors inside
  dependency entries (silently ignoring `git = "..."` would fake
  resolution).
- Path dependencies only, transitive, resolved depth-first with
  the chain kept for cycle diagnostics (`NX0904`). Diamonds
  deduplicate by canonical directory; two directories claiming
  one name is `NX0903` listing every requirement. There is
  deliberately **no version solver**: a name pins exactly one
  package, which is the only honest semantics for path deps.
- Semver implemented in-crate: full `x.y.z` package versions
  (pre-release/build rejected clearly until a registry needs
  their ordering rules), constraints `^ ~ >= <= > < =`, bare =
  caret, wildcards and comma ranges, Cargo-compatible partial
  semantics (`>1.2` means `>=1.3.0`).
- Registry dependencies (`foo = "^1.2"`, no `path`) are a clear
  `NX0905` diagnostic pointing at the path form. Never fake
  success (architecture rule 4).
- `nexa.lock`: generated on first check/build/run/compile/bench/
  test with dependencies, verified exactly afterwards. Entries
  record name, version, source path relative to the root project
  and a SHA-256 checksum over `nexa.toml` + `src/**/*.nx`
  (deterministic order, path-bound). Any drift is `NX0906` until
  `nexac update` re-locks — no silent re-locking, so a changed
  dependency cannot slip into a build unnoticed. SHA-256 is
  implemented in-crate with known-answer tests.
- CLI: `commands::prepare` resolves once per command and hands
  the driver module roots plus `[link] libs` (root + dependencies,
  deduplicated) for the native linker. New `nexac update` and
  `nexac tree` (tree never touches the lock). `nexac test`
  resolves dependencies and adds the project itself as a module
  root, fixing the Stage 2 "cannot import src/" limit. Library
  projects (`src/lib.nx`, no `main.nx`) check/test/tree directly;
  build/run refuse with a clear message.
- Package errors are `NX09xx` (0901 not found, 0902 invalid
  manifest, 0903 conflict/unsatisfied, 0904 cycle, 0905 registry
  unsupported, 0906 lock out of date, 0907 invalid
  version/constraint, 0908 invalid lock), exit 1; usage stays 2.

## Consequences

- Splitting code into libraries works end to end on both targets
  (`examples/packages/`, tested), with integrity pinning.
- A future registry can reuse the manifest, constraint and
  lockfile shapes: `source` gains a registry form, resolution
  gains a solver only when multiple candidate versions exist.
- Until then: no downloading, workspaces, git deps,
  dev-dependencies, features or pre-release versions — all stated
  in `docs/npmx.md` rather than implied.
