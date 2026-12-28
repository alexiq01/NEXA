# NEXA CLI: `nexac` and `nexa`

Milestone 9, Stages 2–3. `nexac` is the compiler driver command;
`nexa` is the interactive REPL. Both are built from the `cli/`
crate (`nexa-cli`) on top of the `nexa-driver` API, with package
dependencies resolved by NPMX (`nexa-npmx`, see
[docs/npmx.md](npmx.md)) and no external dependencies.

```sh
cargo build --workspace          # produces target/debug/nexac and target/debug/nexa
nexac init demo
cd demo
nexac run                        # Hello from demo!
```

## Projects and file arguments

Most commands take an optional `[file|dir]` argument:

- a `.nx` file — a single-file program (sibling modules next to it
  and `std::...` imports resolve as usual);
- a project directory — a directory containing `nexa.toml` and
  `src/main.nx` (or `src/lib.nx` for a library project, which
  check/doc/test/tree/update accept and build/run/compile/bench
  refuse because there is no `main`);
- omitted — the current directory, which must be a project.

`nexa.toml` is parsed by NPMX's minimal TOML subset parser:
`[package]` `name`, `version` (semver), `edition` (only `"1"` is
understood; anything else warns and continues as `"1"`),
`[dependencies]` entries and `[link] libs`.

**Path dependencies resolve** (transitively, diamonds
deduplicated, cycles and version conflicts diagnosed):
`mathlib = { path = "../mathlib", version = "^1.2" }` makes
`use mathlib::add;` and `use mathlib::extra::mul;` work.
Check/build/run/compile/bench/test generate `nexa.lock` on first
use and verify it exactly afterwards — changed dependency sources
stop the command with `NX0906` until `nexac update` re-locks.
Git dependencies (`foo = { git = "...", rev = "..." }`) are cloned
with the system `git` into the NPMX cache, and registry
dependencies (`foo = "^1.0"`) resolve through a local index file
(`[registry] index`, `NEXA_INDEX`, or `nexac add --index`) — there
is no hosted registry. With no index configured a registry
dependency fails with `NX0905` explaining how to configure one.
Full reference: [docs/npmx.md](npmx.md).

Exit codes for every command: `0` success, `1` compile/runtime/IO
error, `2` usage error (unknown command or flag, missing or invalid
argument). Diagnostics are rendered with file, line, column and
source context. Status messages go to stderr; stdout carries
program output or the command's own output.

## Commands

### `nexac init <name> [--path dir]`

Scaffolds a project (default `./<name>`): `nexa.toml` (with
commented `[dependencies]`/`[link]` examples), `src/main.nx`
(hello via `std::io`), and `.gitignore` (`/target/`, `*.nxbc`;
`nexa.lock` is not ignored — commit it). Refuses to overwrite a
non-empty directory
(exit 1). Names must start with a letter and contain only letters,
digits, `-` and `_`.

### `nexac check [file|dir]`

Loads the program with its modules and runs semantic, HIR, MIR and
ownership checks. No output files.

### `nexac build [--target vm|native] [-o out] [file|dir]`

Default target is `vm`, producing a `.nxbc` bytecode file; `native`
produces an executable via LLVM IR + clang. Default output is
`target/<name>[.nxbc]` in a project, beside the source file
otherwise (`<name>` is the package name or file stem).

### `nexac run [--target vm|native] [file|dir] [-- args...]`

Builds and runs (default `vm`). Arguments after `--` are visible
through `std::io::args`/`arg`; stdin is inherited, so
`std::io::read_line` works on both targets. The program's exit
code becomes `nexac`'s exit code. Limits: on the VM, stdout/stderr
are captured by the host and printed when the program finishes, so
an interactive prompt appears after the input it asked for; native
output streams. Native runs build into `target/<name>` for
projects (a temp file for single files).

### `nexac compile [--emit bytecode|ir] [-o out] [file|dir]`

Emits a `.nxbc` file (default) or LLVM IR text. Default output is
`target/<name>.nxbc` / `.ll` in a project, beside the source
otherwise. `-o -` writes IR to stdout (bytecode is binary and
refuses `-`).

### `nexac test [--filter text] [dir]`

Discovers `tests/*.nx` under the project (default: current
directory; a single `.nx` file argument also works) and runs each
test on the VM with empty stdin. A file either:

- defines `#[test]` functions — no arguments, returning nothing or
  an `i32` exit code; a panic/assert failure or non-zero return
  fails that test, reported by name (`file::test_name`), each test
  in its own run; or
- defines `main` returning `0` for pass.

Mixing `#[test]` functions and `main` in one file is an error.
`--filter text` runs only tests whose name (`file::function`, or
the file stem for `main`-style tests) contains the text; matching
nothing is exit 1. Tests may `use std::...`, sibling modules
inside `tests/`, the project's dependencies, and the project's
own modules (`use <package>::<module>::...`); dependencies and
`nexa.lock` are resolved/verified like a build. Prints per-test
results and `test result: X passed; Y failed; Z total`; exit 1
if any fail, and exit 1 when no tests are found.

Assertion helpers: in `#[test]` files the generated harness
provides these with no import needed (define a function with the
same name in the file to override one):

```nexa
assert_true(condition, &"message")
assert_false(condition, &"message")
assert_eq_i64(actual, expected, &"message")   // "message: expected 5, got 4"
assert_ne_i64(actual, unexpected, &"message")
assert_eq_str(&actual, &expected, &"message")
```

A failed assertion panics with the message plus expected/actual
values. `std::core::assert(condition, &"message")` works too, and
is the option in `main`-style test files (helpers are only
injected into `#[test]` harnesses). These helpers are the stopgap
until a real `std::test` module exists; when it lands it should
provide the same names so test files keep working unchanged.

`#[should_panic]` above a `#[test]` function passes only when the
test panics; `#[should_panic(expected = "text")]` additionally
requires the panic message to contain the text. A compile error
never counts as a panic. Example: `examples/packages/app/tests/`
(`nexac test examples/packages/app`).

### `nexac fmt [--check] [files|dir]`

Formats `.nx` sources in place and lists the files it changed.
With no argument it formats `src/` and `tests/` of the current
project; a project directory argument does the same for that
project; any other directory formats every `.nx` under it
(skipping `target/`). `--check` lists unformatted files and exits
1 without writing. Files with parse errors are reported and never
rewritten.

Formatter scope, honestly: it parses the AST and pretty-prints it
(4-space indent, one statement per line, normalized operator
spacing, blank lines between items with consecutive `use`/`const`
grouped, one blank line preserved between statement groups, single
trailing newline). It does not wrap long lines. Comments are
preserved by scanning the source (the lexer discards them) and
re-emitting each comment on its own line above the next item,
statement, field, variant or match arm — so a trailing comment
(`let x = 1; // note`) and a comment inside an expression move
above the following statement, and block-comment interior
indentation is normalized. `pub` on `impl` methods is dropped (the
parser does not retain it). Formatting is idempotent and
parse-preserving, tested over every file in `examples/` and
`std/`; those files are themselves `fmt --check` clean.

### `nexac bench [--runs N] [file|dir] [-- args...]`

Compiles once, runs the program on the VM `N` times (default 10)
after one warmup run, and reports min/median/mean/max in
milliseconds. Program output is suppressed entirely and stdin is
empty, so benchmarks never block or pollute the report. A run that
errors or exits non-zero fails the benchmark (exit 1). VM only;
there is no native benchmarking yet.

### `nexac doc [-o out.md | --out-dir dir] [file|dir]`

Generates Markdown from `///` doc comments and `pub` item
signatures (functions render without bodies; structs, enums and
traits in full; `impl` blocks list their method signatures).
`//!` lines at the top of a file become the module description.
A project documents every `.nx` file under `src/`. Default output
is one Markdown document on stdout; `-o` writes it to a file;
`--out-dir dir` writes one page per module (`<module>.md`) plus
an `index.md` linking them. Non-`pub` items are omitted.

### `nexac add <pkg>[@constraint] [--index <path|file://...>]`

Resolve a package through the local registry index, clone it with
the system `git`, verify its checksum against the index, pin it in
`nexa.toml` as a git dependency (exact commit + checksum) and
rewrite `nexa.lock`. A bare full version (`mathlib@1.2.0`) means
exactly that version; no constraint adds the highest listed
version. Selection uses the version solver: if the highest
matching version's own registry dependencies (index metadata)
cannot be satisfied, a lower version that works is chosen, and
unsatisfiable sets report every conflicting requirement. Run in a
project directory; on failure `nexa.toml` is left unchanged. See
[docs/npmx.md](npmx.md).

### `nexac publish [--index path] [--force] [--dry-run] [dir]`

Publishes the library package in `dir` (default: current
directory) into a local registry index: copies `nexa.toml` +
`src/**/*.nx` (+ `README.md`) to `packages/<name>-<version>/`
beside the index file as a small git repository, and appends the
`[[package]]` entry with the source checksum and
registry-dependency metadata for the solver. The index comes from
`--index`, else `NEXA_INDEX`, else `[registry] index` in the
package's `nexa.toml`, else `./nexa-index.toml` (created when
missing). Republishing the same name+version is refused (`NX0912`)
unless `--force` replaces the entry; path dependencies cannot be
published. `--dry-run` prints the entry and writes nothing. See
[docs/npmx.md](npmx.md).

### `nexac search [query] [--index path]`

Lists packages in the local registry index, newest version first
(`(latest)` marked, solver dependencies shown), optionally
filtered to names containing `query` (case-insensitive). Index
resolution is `--index`, else `NEXA_INDEX`, else `[registry]
index` in `./nexa.toml`, else `./nexa-index.toml`. Exit 1 when no
index is configured or nothing matches.

### `nexac debug [file|dir] [-- args...]`

Run on the VM under the debugger: pauses before the first
instruction, then on breakpoints (`break <line>` /
`break <file>:<line>`), `step` (into calls) and `next` (over
calls), with `locals`/`inspect`, `print <var>`, `list`, `where`
and `quit` on stdin. Program output appears at pauses and exit;
stdin belongs to the debugger, so the program's `read_line` sees
EOF. Protocol and limits: [docs/debugger.md](debugger.md).

### `nexac update [dir]`

Re-resolves the project's dependencies and rewrites
`nexa.lock`, printing each locked package. Run it after changing
`[dependencies]` or a dependency's sources (builds stop with
`NX0906` while the lock is stale). With no dependencies, an
existing `nexa.lock` is removed.

### `nexac tree [dir]`

Prints the resolved dependency tree with versions and sources
(relative paths, or `git+<url>#<commit>`; `(*)` marks a package
already shown). Resolves but never reads or writes `nexa.lock`.

### `nexac target`

Lists the `vm` and `native` targets with their capabilities and
limits (FFI is native-only and rejected on the VM with `NX0401`;
enums/`Option`/`Result` and the full stdlib run on both; integer
overflow is checked on the VM and wraps natively; generics are
monomorphized per concrete instantiation on both targets since
v0.2.0; stdlib comparisons/Vector helpers stay concrete, core
Option helpers are generic). The native target also runs on
Windows via the Win32 runtime shim (syntax-checked, not yet
verified on a real Windows machine; struct-by-value FFI is
NX0501 there).

### `nexac version` / `--version`, `nexac --help`, `nexac <command> --help`

Print the version or usage. Every command has `--help`.

## `nexa` REPL

```text
$ nexa
nexa> let x = 40;
nexa> x + 2
42
nexa> fn double(n: i64) -> i64 { return n * 2; }
nexa> double(x)
80
nexa> :quit
```

Input is read line by line; a chunk is complete when its braces
balance, so multi-line declarations work (continuation prompt
`...>`). Each chunk is a declaration (`fn`/`task fn`/`pub ...`/
`struct`/`enum`/`trait`/`impl`/`const`/`use`/`resource`/`extern`,
checked then added to the session prelude), a statement
(`let`/`var`, assignment, a call ending in `;`, `if`/`while`/
`for`/`match` blocks — executed and kept in history), or an
expression (evaluated by wrapping it in `print(...)` on the VM;
`Unit` expressions fall back to running as a statement). Commands:
`:help`, `:quit`/`:exit`, `:reset` (forget everything). Errors are
shown and the session continues. Piped stdin works with no prompt,
and the exit code is 0 on `:quit`/EOF even if some lines errored.
There are no auto-imports; `use std::strings;` works as a
declaration.

REPL limits, honestly: there is no persistent VM session yet, so
every evaluation re-runs the prelude plus the whole statement
history from the start. Output already shown is suppressed by
diffing against the previous run's stdout, but external side
effects of earlier statements (file writes, network sends) really
do repeat. A statement that fails is not added to history, so one
bad line cannot poison later evaluations. stdin inside evaluated
code is empty (`read_line` returns `""`).

## `nexac lsp` (v0.4.0)

Stdio JSON-RPC language server: diagnostics, hover, completion, go-to-definition, document symbols. VS Code extension in `editors/vscode/`; any LSP client can spawn `nexac lsp`.
