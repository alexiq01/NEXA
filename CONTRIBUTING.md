# Contributing to NEXA

## Ground rules

- **Correctness over feature count.** No placeholder functionality presented
  as complete, no hardcoded output, no silently suppressed errors.
- **Tests are part of the change.** Every compiler bug gets a regression
  test. A feature without tests is not done.
- **Diagnostics are user interface.** Errors carry a stable `NXxxxx` code,
  file/line/column, source context and a suggested fix where one exists.
  Published error codes never change meaning.
- **Spec first.** Language changes update `specs/language-spec-v1.md` and
  `specs/grammar.md` in the same change; architectural changes get an ADR
  in `docs/adr/`.

## Workflow

1. Branch from `main`: `feature/<name>`, `fix/<name>` or `docs/<name>`
   (`develop` is the integration branch once releases begin).
2. Implement one coherent change.
3. Run the checks CI runs:

   ```sh
   cargo fmt --all
   cargo clippy --workspace --all-targets -- -D warnings
   cargo test --workspace
   ```

4. Commit with [Conventional Commits](https://www.conventionalcommits.org/):
   `feat(lexer): ...`, `fix(parser): ...`, `docs(spec): ...`,
   `test(vm): ...`, `refactor:`, `perf:`, `build:`, `ci:`.
5. Open a pull request. Merge only after CI passes.

Never commit credentials, tokens, private keys or personal `.env` files.
Never force-push `main`.

## Code style

- Stable Rust, edition 2021, formatted with `rustfmt`, Clippy pedantic
  warnings treated as errors in CI.
- `unsafe` is forbidden in the compiler workspace.
- Small crates with one responsibility each; a crate may only depend on
  earlier pipeline stages (see `docs/architecture.md`).
