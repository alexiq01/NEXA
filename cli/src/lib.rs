//! `nexa-cli`: the `nexac` compiler CLI and the `nexa` interactive
//! command (Milestone 9, Stages 2–3).
//!
//! Everything sits on the `nexa-driver` API from Stage 1: the CLI
//! resolves a file/project argument, loads the program (stdlib and
//! sibling modules included), and drives check/bytecode/native/VM
//! entry points. Project dependencies are resolved by NPMX
//! (`nexa-npmx`, Stage 3) into driver module roots at
//! `commands::prepare`, with `nexa.lock` generated/verified on
//! check/build/run/test and `nexac update`/`nexac tree` managing
//! it explicitly. Tooling commands: `fmt` (AST formatter,
//! idempotent, `--check`), `test` (`#[test]` functions with
//! harness assertion helpers, `#[should_panic]`, `--filter`),
//! `doc` (Markdown from `///`/`//!`, single file or `--out-dir`
//! pages), and the local-registry trio `add`/`publish`/`search`
//! on top of the NPMX version solver.
//!
//! See `docs/cli.md` for the user-facing command reference and
//! `docs/npmx.md` for packages.

#![forbid(unsafe_code)]

pub mod apk;
pub mod commands;
pub mod debug;
pub mod format;
pub mod lsp;
pub mod project;
pub mod repl;
pub mod templates;

pub use commands::{run as run_nexac, VERSION};
pub use repl::run_repl;
