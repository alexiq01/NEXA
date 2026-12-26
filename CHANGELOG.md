# Changelog

All notable changes to NEXA are documented here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and the project
uses [Semantic Versioning](https://semver.org/).

## [Unreleased]

### Added

- Language Specification v1 (draft) and formal EBNF grammar (`specs/`).
- Architecture document and ADR 0001 (hybrid execution, resource model).
- `nexa-source` crate: `SourceFile`, `Span`, and diagnostics with stable
  error codes, line/column resolution and source-context rendering.
- `nexa-lexer` crate (Milestone 2): full tokenizer for `.nx` files —
  keywords, identifiers, lifetimes, integer/float/string/char/bool
  literals, operators, nested block comments — with error recovery and
  diagnostics `NX0001`–`NX0006`.
- `nexa-parser` crate (Milestone 3): AST and recursive-descent parser for
  the full v1 grammar — items, generics, types, statements, expressions
  with grammar precedence, patterns, resource blocks, `spawn`/`await` —
  with error recovery and diagnostics `NX0101`–`NX0108`.
- Example program `examples/hello.nx` (the v0.1.0 acceptance program).
- CI workflow definition (`.github/workflows/ci.yml`): build, test,
  rustfmt check and Clippy on Linux, Windows and macOS. Note: pushing it
  needs the GitHub App `workflows` permission, which is not yet granted,
  so it is not live on GitHub yet.
