//! `nexac` command implementations.
//!
//! Exit codes everywhere: `0` success, `1` compile/runtime/IO error,
//! `2` usage error (unknown command/flag, missing argument). Status
//! messages go to stderr; stdout is reserved for program output and
//! for commands whose output is the point (`doc`, `bench`, `test`,
//! `fmt --check`, `target`, `version`, `--help`).

use std::fmt::Write as _;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Instant;

use nexa_driver::{LoadedProgram, ModuleRoot};
use nexa_llvm::{CompileError, CompileOptions};
use nexa_npmx::manifest::SUPPORTED_EDITION;
use nexa_npmx::{PackageError, Resolution};
use nexa_source::{Diagnostic, SourceFile};
use nexa_vm::{VmConfig, VmError};

use crate::format::{format_source, item_signature, method_signature_text};
use crate::project::{collect_nx_files, is_project_dir, resolve, Resolved};

/// CLI version, from the workspace package version.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

const TOP_HELP: &str = "\
nexac — the NEXA compiler

Usage: nexac <command> [options] [file|dir]

Commands:
    init <name> [--path dir]     Scaffold a new project
    check [file|dir]             Type/ownership check only
    build [--target vm|native]   Build .nxbc (vm, default) or an executable
          [-o out] [file|dir]
    run [--target vm|native]     Build and run; args after -- go to the program
        [file|dir] [-- args...]
    compile [--emit bytecode|ir] Emit bytecode (default) or LLVM IR text
            [-o out] [file|dir]
    test [dir]                   Run tests/*.nx (#[test] fns or main) on the VM
    fmt [--check] [files|dir]    Format .nx sources in place
    bench [--runs N] [file|dir]  Time VM runs (default 10, output suppressed)
    doc [-o out.md] [file|dir]   Markdown docs from /// comments + pub items
    update [dir]                 Re-resolve dependencies, rewrite nexa.lock
    tree [dir]                   Print the dependency tree
    target                       List targets and their capabilities
    version                      Print the nexac version

A file argument is a .nx file; a directory argument is a project
(nexa.toml + src/main.nx, or src/lib.nx for a library). With no
argument, the current directory must be a project. Path
dependencies in nexa.toml are resolved by NPMX and pinned in
nexa.lock (see docs/npmx.md). Run `nexac <command> --help`.
The interactive command is `nexa` (REPL).

Exit codes: 0 ok, 1 compile/runtime error, 2 usage error.
";

fn command_help(command: &str) -> Option<&'static str> {
    Some(match command {
        "init" => {
            "\
Usage: nexac init <name> [--path dir]

Scaffold a project: nexa.toml, src/main.nx (hello via std::io) and
.gitignore. Default location is ./<name>. Refuses to overwrite a
non-empty directory.
"
        }
        "check" => {
            "\
Usage: nexac check [file|dir]

Load the program (with stdlib/sibling modules) and run semantic,
HIR, MIR and ownership checks without producing output.
"
        }
        "build" => {
            "\
Usage: nexac build [--target vm|native] [-o out] [file|dir]

Default target is vm, producing a .nxbc bytecode file. The native
target produces an executable via LLVM IR + clang. Default output:
target/<name>[.nxbc] in a project, beside the source file otherwise.
"
        }
        "run" => {
            "\
Usage: nexac run [--target vm|native] [file|dir] [-- args...]

Build and run (default target vm). Arguments after -- are visible
to the program via std::io::args; stdin is inherited, so
std::io::read_line works on both targets. The program's exit code
becomes nexac's exit code. VM output is captured and printed when
the program finishes; native output streams.
"
        }
        "compile" => {
            "\
Usage: nexac compile [--emit bytecode|ir] [-o out] [file|dir]

Emit a .nxbc bytecode file (default) or LLVM IR text. `-o -` writes
IR to stdout. Default output: target/<name>.nxbc / .ll in a
project, beside the source file otherwise.
"
        }
        "test" => {
            "\
Usage: nexac test [dir]

Discover tests/*.nx under the project (default: current directory)
and run each file on the VM. Tests may use std::..., the project's
own modules (use <package>::<module>::...) and its dependencies.
A file either defines #[test]
functions (no arguments; return nothing or an i32 exit code;
assert/panic fails the test) or a main returning 0. Prints per-test
results and a summary; exit 1 if any test fails.
"
        }
        "fmt" => {
            "\
Usage: nexac fmt [--check] [files|dir]

Format .nx sources in place (4-space indent, normalized spacing;
comments preserved). With no argument, formats src/ and tests/ of
the current project; a directory argument formats every .nx under
it (src/ + tests/ for a project). --check lists unformatted files
and exits 1 without writing. Files with parse errors are refused.
"
        }
        "bench" => {
            "\
Usage: nexac bench [--runs N] [file|dir] [-- args...]

Compile once, run on the VM N times (default 10) after one warmup
run, and report min/median/mean/max milliseconds. Program output
is suppressed and stdin is empty, so benchmarks never block.
"
        }
        "doc" => {
            "\
Usage: nexac doc [-o out.md] [file|dir]

Generate Markdown from /// doc comments and pub item signatures.
A project documents every .nx under src/. Default output is stdout.
"
        }
        "update" => {
            "\
Usage: nexac update [dir]

Re-resolve the project's path dependencies and rewrite nexa.lock
(default: current directory). Run this after changing
[dependencies] or after a dependency's sources change; builds
stop with NX0906 while the lockfile is out of date. With no
dependencies, an existing nexa.lock is removed.
"
        }
        "tree" => {
            "\
Usage: nexac tree [dir]

Print the resolved dependency tree with versions and source paths
(default: current directory). Does not read or write nexa.lock.
"
        }
        "target" => {
            "\
Usage: nexac target

List the vm and native targets with their capabilities and limits.
"
        }
        "version" => {
            "\
Usage: nexac version

Print the nexac version (also --version / -V).
"
        }
        _ => return None,
    })
}

/// Run `nexac` with arguments excluding the program name.
/// Returns the process exit code.
#[must_use]
pub fn run(args: &[String]) -> i32 {
    let Some(command) = args.first() else {
        eprint!("{TOP_HELP}");
        return 2;
    };
    let rest = &args[1..];
    match command.as_str() {
        "--help" | "-h" | "help" => {
            print!("{TOP_HELP}");
            0
        }
        "version" if wants_help(rest) => {
            if let Some(help) = command_help("version") {
                print!("{help}");
            }
            0
        }
        "--version" | "-V" | "version" => {
            println!("nexac {VERSION}");
            0
        }
        "init" | "check" | "build" | "run" | "compile" | "test" | "fmt" | "bench" | "doc"
        | "update" | "tree" | "target" => {
            if wants_help(rest) {
                if let Some(help) = command_help(command) {
                    print!("{help}");
                }
                return 0;
            }
            match command.as_str() {
                "init" => cmd_init(rest),
                "check" => cmd_check(rest),
                "build" => cmd_build(rest),
                "run" => cmd_run(rest),
                "compile" => cmd_compile(rest),
                "test" => cmd_test(rest),
                "fmt" => cmd_fmt(rest),
                "bench" => cmd_bench(rest),
                "doc" => cmd_doc(rest),
                "update" => cmd_update(rest),
                "tree" => cmd_tree(rest),
                _ => cmd_target(rest),
            }
        }
        other => {
            eprintln!("error: unknown command `{other}`\n");
            eprint!("{TOP_HELP}");
            2
        }
    }
}

/// `--help`/`-h` before any `--` separator.
fn wants_help(args: &[String]) -> bool {
    args.iter()
        .take_while(|arg| arg.as_str() != "--")
        .any(|arg| arg == "--help" || arg == "-h")
}

// ---------------------------------------------------------------------
// Argument parsing
// ---------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq)]
enum Target {
    Vm,
    Native,
}

#[derive(Default)]
struct Opts {
    positional: Vec<String>,
    target: Option<Target>,
    output: Option<PathBuf>,
    emit: Option<String>,
    runs: Option<usize>,
    check: bool,
    path: Option<PathBuf>,
    program_args: Vec<String>,
}

/// Parse options; `allowed` names the flags this command accepts
/// ("target", "output", "emit", "runs", "check", "path").
/// Errors are usage errors (exit 2 at the call site).
fn parse_opts(args: &[String], allowed: &[&str]) -> Result<Opts, String> {
    let mut opts = Opts::default();
    let mut i = 0;
    while i < args.len() {
        let arg = &args[i];
        if arg == "--" {
            opts.program_args.extend_from_slice(&args[i + 1..]);
            break;
        }
        let (flag, inline_value) = match arg.split_once('=') {
            Some((flag, value)) if flag.starts_with("--") => (flag, Some(value.to_owned())),
            _ => (arg.as_str(), None),
        };
        let mut take_value = |opts_name: &str| -> Result<String, String> {
            if let Some(value) = &inline_value {
                return Ok(value.clone());
            }
            i += 1;
            args.get(i)
                .cloned()
                .ok_or_else(|| format!("{opts_name} requires a value"))
        };
        match flag {
            "--target" if allowed.contains(&"target") => {
                let value = take_value("--target")?;
                opts.target = Some(match value.as_str() {
                    "vm" => Target::Vm,
                    "native" => Target::Native,
                    other => {
                        return Err(format!("unknown target `{other}` (expected vm or native)"))
                    }
                });
            }
            "-o" | "--output" if allowed.contains(&"output") => {
                opts.output = Some(PathBuf::from(take_value("--output")?));
            }
            "--emit" if allowed.contains(&"emit") => {
                let value = take_value("--emit")?;
                if value != "bytecode" && value != "ir" {
                    return Err(format!(
                        "unknown --emit value `{value}` (expected bytecode or ir)"
                    ));
                }
                opts.emit = Some(value);
            }
            "--runs" if allowed.contains(&"runs") => {
                let value = take_value("--runs")?;
                let runs: usize = value
                    .parse()
                    .map_err(|_| format!("--runs expects a positive integer, found `{value}`"))?;
                if runs == 0 {
                    return Err("--runs must be at least 1".to_owned());
                }
                opts.runs = Some(runs);
            }
            "--check" if allowed.contains(&"check") => opts.check = true,
            "--path" if allowed.contains(&"path") => {
                opts.path = Some(PathBuf::from(take_value("--path")?));
            }
            _ if flag.starts_with('-') && flag != "-" => {
                return Err(format!("unknown option `{flag}`"));
            }
            _ => opts.positional.push(arg.clone()),
        }
        i += 1;
    }
    Ok(opts)
}

fn usage_error(command: &str, message: &str) -> i32 {
    eprintln!("error: {message}");
    if let Some(help) = command_help(command) {
        eprint!("\n{help}");
    }
    2
}

fn cwd() -> PathBuf {
    std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
}

/// Resolve the single optional file/dir positional, or report.
fn resolve_positional(command: &str, opts: &Opts) -> Result<Resolved, i32> {
    if opts.positional.len() > 1 {
        return Err(usage_error(
            command,
            &format!(
                "expected at most one file or directory, found {}",
                opts.positional.len()
            ),
        ));
    }
    let arg = opts.positional.first().map(Path::new);
    resolve(arg, &cwd()).map_err(|message| {
        eprintln!("error: {message}");
        1
    })
}

/// Dependency resolution for one command invocation: driver module
/// roots plus native link libraries. Empty for single files.
struct Prepared {
    roots: Vec<ModuleRoot>,
    link_libs: Vec<String>,
}

impl Prepared {
    fn empty() -> Self {
        Self {
            roots: Vec::new(),
            link_libs: Vec::new(),
        }
    }
}

fn package_error(error: &PackageError) -> i32 {
    eprint!("{}", error.render());
    1
}

fn roots_of(resolution: &Resolution) -> Vec<ModuleRoot> {
    resolution
        .packages
        .iter()
        .map(|package| ModuleRoot::new(package.module_name.clone(), package.src_dir.clone()))
        .collect()
}

/// Resolve a project's dependencies with NPMX and ensure
/// `nexa.lock` (generated on first use, verified exactly after;
/// `NX0906` when out of date). Single files need no preparation.
fn prepare(resolved: &Resolved) -> Result<Prepared, i32> {
    let (Some(dir), Some(manifest)) = (&resolved.project_dir, &resolved.manifest) else {
        return Ok(Prepared::empty());
    };
    let resolution =
        nexa_npmx::resolve_with_manifest(dir, manifest).map_err(|e| package_error(&e))?;
    for warning in &resolution.warnings {
        eprintln!("{warning}");
    }
    nexa_npmx::ensure_lock(dir, &resolution).map_err(|e| package_error(&e))?;
    Ok(Prepared {
        roots: roots_of(&resolution),
        link_libs: resolution.link_libs.clone(),
    })
}

fn load(resolved: &Resolved, prepared: &Prepared) -> LoadedProgram {
    nexa_driver::load_program(&resolved.entry, &prepared.roots)
}

/// Library projects have no `main` to build/run/bench.
fn reject_library(resolved: &Resolved, command: &str) -> Result<(), i32> {
    if resolved.library {
        eprintln!(
            "error: {} is a library project (src/lib.nx, no src/main.nx);              `nexac {command}` needs an application — use `nexac check`, `nexac test`              or depend on it from another project",
            resolved.name
        );
        return Err(1);
    }
    Ok(())
}

fn print_diagnostics(loaded: &LoadedProgram, diagnostics: &[Diagnostic]) {
    for diagnostic in diagnostics {
        eprint!("{}", loaded.render_diagnostic(diagnostic));
    }
}

// ---------------------------------------------------------------------
// init
// ---------------------------------------------------------------------

fn valid_package_name(name: &str) -> bool {
    let mut chars = name.chars();
    matches!(chars.next(), Some(c) if c.is_ascii_alphabetic())
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

fn cmd_init(args: &[String]) -> i32 {
    let opts = match parse_opts(args, &["path"]) {
        Ok(opts) => opts,
        Err(message) => return usage_error("init", &message),
    };
    if opts.positional.len() != 1 {
        return usage_error("init", "expected exactly one project name");
    }
    let name = &opts.positional[0];
    if !valid_package_name(name) {
        return usage_error(
            "init",
            &format!(
                "invalid package name `{name}` (letters, digits, '-' and '_', starting with a letter)"
            ),
        );
    }
    let dir = match &opts.path {
        Some(path) if path.is_absolute() => path.clone(),
        Some(path) => cwd().join(path),
        None => cwd().join(name),
    };
    if dir.is_file() {
        eprintln!("error: {} exists and is a file", dir.display());
        return 1;
    }
    if dir.is_dir() {
        let non_empty = std::fs::read_dir(&dir).is_ok_and(|mut entries| entries.next().is_some());
        if non_empty {
            eprintln!(
                "error: {} already exists and is not empty; refusing to overwrite",
                dir.display()
            );
            return 1;
        }
    }
    let manifest = format!(
        "[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"{SUPPORTED_EDITION}\"\n\
         \n# Path dependencies (see docs/npmx.md):\n\
         # [dependencies]\n# mathlib = {{ path = \"../mathlib\", version = \"^1.2\" }}\n\
         # Native libraries for the native target:\n# [link]\n# libs = [\"m\"]\n"
    );
    let main_nx = format!(
        "module main;\n\nuse std::io;\n\nfn main() -> i32 {{\n    io::println(&\"Hello from {name}!\");\n    return 0;\n}}\n"
    );
    let files = [
        (dir.join("nexa.toml"), manifest),
        (dir.join("src").join("main.nx"), main_nx),
        (dir.join(".gitignore"), "/target/\n*.nxbc\n".to_owned()),
    ];
    for (path, contents) in &files {
        if let Some(parent) = path.parent() {
            if let Err(e) = std::fs::create_dir_all(parent) {
                eprintln!("error: cannot create {}: {e}", parent.display());
                return 1;
            }
        }
        if let Err(e) = std::fs::write(path, contents) {
            eprintln!("error: cannot write {}: {e}", path.display());
            return 1;
        }
    }
    println!("created project `{name}` in {}", dir.display());
    println!("next: cd {} && nexac run", dir.display());
    0
}

// ---------------------------------------------------------------------
// check / build / run / compile
// ---------------------------------------------------------------------

fn cmd_check(args: &[String]) -> i32 {
    let opts = match parse_opts(args, &[]) {
        Ok(opts) => opts,
        Err(message) => return usage_error("check", &message),
    };
    let resolved = match resolve_positional("check", &opts) {
        Ok(resolved) => resolved,
        Err(code) => return code,
    };
    let prepared = match prepare(&resolved) {
        Ok(prepared) => prepared,
        Err(code) => return code,
    };
    let loaded = load(&resolved, &prepared);
    let result = nexa_driver::check(&loaded);
    print_diagnostics(&loaded, &result.diagnostics);
    if result.has_errors() {
        return 1;
    }
    eprintln!("checked {}: ok", resolved.entry.display());
    0
}

/// Why the native target cannot build on this host OS, if it cannot.
/// The native runtime (`runtime/native/nexa_runtime.c`) is POSIX
/// (pthread/unistd), so on Windows the native target is honestly
/// unsupported for now instead of failing inside clang with a raw
/// `pthread.h` error. Parameterized by OS name for unit tests.
fn native_unsupported_reason(os: &str) -> Option<&'static str> {
    if os == "windows" {
        Some(
            "native target is not supported on Windows yet; use --target vm \
             (the native runtime is POSIX/pthread-based)",
        )
    } else {
        None
    }
}

/// Build to `output`; reports errors and returns the exit code on failure.
fn build_to(
    resolved: &Resolved,
    prepared: &Prepared,
    target: Target,
    output: &Path,
) -> Result<(), i32> {
    let loaded = load(resolved, prepared);
    if let Some(parent) = output.parent() {
        if !parent.as_os_str().is_empty() {
            if let Err(e) = std::fs::create_dir_all(parent) {
                eprintln!("error: cannot create {}: {e}", parent.display());
                return Err(1);
            }
        }
    }
    match target {
        Target::Vm => match nexa_driver::compile_to_bytecode(&loaded) {
            Ok(module) => std::fs::write(output, module.encode()).map_err(|e| {
                eprintln!("error: cannot write {}: {e}", output.display());
                1
            }),
            Err(diagnostics) => {
                print_diagnostics(&loaded, &diagnostics);
                Err(1)
            }
        },
        Target::Native => {
            if let Some(reason) = native_unsupported_reason(std::env::consts::OS) {
                eprintln!("error[NX0501]: {reason}");
                return Err(1);
            }
            let options = CompileOptions {
                output: output.to_path_buf(),
                // [link] libs from the project and its dependencies.
                libraries: prepared.link_libs.clone(),
                ..CompileOptions::default()
            };
            match nexa_driver::compile_native(&loaded, &options) {
                Ok(_) => Ok(()),
                Err(CompileError::Diagnostics(diagnostics)) => {
                    print_diagnostics(&loaded, &diagnostics);
                    Err(1)
                }
                Err(CompileError::Io(e)) => {
                    eprintln!("error: native build failed: {e}");
                    Err(1)
                }
                Err(CompileError::Link {
                    stderr,
                    diagnostics,
                }) => {
                    print_diagnostics(&loaded, &diagnostics);
                    eprintln!("error: linking failed:\n{stderr}");
                    Err(1)
                }
            }
        }
    }
}

fn cmd_build(args: &[String]) -> i32 {
    let opts = match parse_opts(args, &["target", "output"]) {
        Ok(opts) => opts,
        Err(message) => return usage_error("build", &message),
    };
    let resolved = match resolve_positional("build", &opts) {
        Ok(resolved) => resolved,
        Err(code) => return code,
    };
    if let Err(code) = reject_library(&resolved, "build") {
        return code;
    }
    let prepared = match prepare(&resolved) {
        Ok(prepared) => prepared,
        Err(code) => return code,
    };
    let target = opts.target.unwrap_or(Target::Vm);
    let output = opts
        .output
        .clone()
        .unwrap_or_else(|| resolved.default_output(target == Target::Native));
    match build_to(&resolved, &prepared, target, &output) {
        Ok(()) => {
            eprintln!(
                "built {} ({})",
                output.display(),
                if target == Target::Native {
                    "native"
                } else {
                    "vm"
                }
            );
            0
        }
        Err(code) => code,
    }
}

fn cmd_run(args: &[String]) -> i32 {
    let opts = match parse_opts(args, &["target"]) {
        Ok(opts) => opts,
        Err(message) => return usage_error("run", &message),
    };
    let resolved = match resolve_positional("run", &opts) {
        Ok(resolved) => resolved,
        Err(code) => return code,
    };
    if let Err(code) = reject_library(&resolved, "run") {
        return code;
    }
    let prepared = match prepare(&resolved) {
        Ok(prepared) => prepared,
        Err(code) => return code,
    };
    match opts.target.unwrap_or(Target::Vm) {
        Target::Vm => {
            let loaded = load(&resolved, &prepared);
            let config = VmConfig {
                args: opts.program_args.clone(),
                stdin: None, // inherit real stdin: read_line works
                ..VmConfig::default()
            };
            match nexa_driver::run_vm(&loaded, config) {
                Ok(output) => {
                    print!("{}", output.stdout);
                    let _ = std::io::stdout().flush();
                    eprint!("{}", output.stderr);
                    output.exit_code
                }
                Err(VmError::Diagnostics(diagnostics)) => {
                    print_diagnostics(&loaded, &diagnostics);
                    1
                }
                Err(VmError::Runtime(error)) => {
                    eprintln!("{error}");
                    1
                }
            }
        }
        Target::Native => {
            let output = if resolved.project_dir.is_some() {
                resolved.default_output(true)
            } else {
                std::env::temp_dir().join(format!(
                    "nexa-run-{}-{}",
                    std::process::id(),
                    resolved.name
                ))
            };
            if let Err(code) = build_to(&resolved, &prepared, Target::Native, &output) {
                return code;
            }
            match Command::new(&output).args(&opts.program_args).status() {
                Ok(status) => status.code().unwrap_or(1),
                Err(e) => {
                    eprintln!("error: cannot run {}: {e}", output.display());
                    1
                }
            }
        }
    }
}

fn cmd_compile(args: &[String]) -> i32 {
    let opts = match parse_opts(args, &["emit", "output"]) {
        Ok(opts) => opts,
        Err(message) => return usage_error("compile", &message),
    };
    let resolved = match resolve_positional("compile", &opts) {
        Ok(resolved) => resolved,
        Err(code) => return code,
    };
    if let Err(code) = reject_library(&resolved, "compile") {
        return code;
    }
    let prepared = match prepare(&resolved) {
        Ok(prepared) => prepared,
        Err(code) => return code,
    };
    let emit_ir = opts.emit.as_deref() == Some("ir");
    if !emit_ir {
        let output = opts
            .output
            .clone()
            .unwrap_or_else(|| resolved.default_output(false));
        if output.as_os_str() == "-" {
            eprintln!("error: bytecode is binary; pass -o <file> (only --emit ir supports -o -)");
            return 1;
        }
        return match build_to(&resolved, &prepared, Target::Vm, &output) {
            Ok(()) => {
                eprintln!("built {} (vm)", output.display());
                0
            }
            Err(code) => code,
        };
    }
    let loaded = load(&resolved, &prepared);
    let result = nexa_driver::check(&loaded);
    if result.has_errors() {
        print_diagnostics(&loaded, &result.diagnostics);
        return 1;
    }
    let Some(mir) = result.mir else {
        print_diagnostics(&loaded, &result.diagnostics);
        return 1;
    };
    let output = opts.output.clone().unwrap_or_else(|| {
        let mut path = resolved.default_output(false);
        path.set_extension("ll");
        path
    });
    match nexa_llvm::emit_ir(&mir) {
        Ok(ir) => match &output {
            path if path.as_os_str() != "-" => {
                if let Some(parent) = path.parent() {
                    if !parent.as_os_str().is_empty() {
                        let _ = std::fs::create_dir_all(parent);
                    }
                }
                match std::fs::write(path, ir) {
                    Ok(()) => {
                        eprintln!("wrote {}", path.display());
                        0
                    }
                    Err(e) => {
                        eprintln!("error: cannot write {}: {e}", path.display());
                        1
                    }
                }
            }
            _ => {
                print!("{ir}");
                0
            }
        },
        Err(diagnostics) => {
            print_diagnostics(&loaded, &diagnostics);
            1
        }
    }
}

// ---------------------------------------------------------------------
// test
// ---------------------------------------------------------------------

struct TestOutcome {
    name: String,
    failure: Option<String>,
}

fn run_test_source(
    display_name: &str,
    source: &str,
    entry_dir: &Path,
    roots: &[ModuleRoot],
) -> Result<(String, i32), String> {
    let loaded = nexa_driver::load_program_str(display_name, source, entry_dir, roots);
    let config = VmConfig {
        args: Vec::new(),
        stdin: Some(Vec::new()),
        ..VmConfig::default()
    };
    match nexa_driver::run_vm(&loaded, config) {
        Ok(output) => Ok((output.stdout, output.exit_code)),
        Err(VmError::Diagnostics(diagnostics)) => Err(diagnostics
            .iter()
            .map(|d| loaded.render_diagnostic(d))
            .collect::<String>()),
        Err(VmError::Runtime(error)) => Err(format!("{error}\n")),
    }
}

fn test_file_outcomes(path: &Path, roots: &[ModuleRoot]) -> Vec<TestOutcome> {
    let stem = path
        .file_stem()
        .map_or_else(|| "test".to_owned(), |n| n.to_string_lossy().into_owned());
    let fail = |name: String, detail: String| TestOutcome {
        name,
        failure: Some(detail),
    };
    let source = match std::fs::read_to_string(path) {
        Ok(source) => source,
        Err(e) => return vec![fail(stem, format!("cannot read {}: {e}", path.display()))],
    };
    let display = path.display().to_string();
    let file = SourceFile::new(&display, &source);
    let parsed = nexa_parser::parse(&file);
    if parsed.has_errors() {
        let detail = parsed
            .diagnostics
            .iter()
            .map(|d| d.render(&file))
            .collect::<String>();
        return vec![fail(stem, detail)];
    }
    let entry_dir = path.parent().unwrap_or_else(|| Path::new("."));
    let mut test_fns = Vec::new();
    let mut has_main = false;
    for item in &parsed.program.items {
        if let nexa_parser::ast::ItemKind::Fn(decl) = &item.kind {
            if decl.name.name == "main" {
                has_main = true;
            }
            if item.attributes.iter().any(|attr| attr.name.name == "test") {
                test_fns.push(decl);
            }
        }
    }
    if !test_fns.is_empty() && has_main {
        return vec![fail(
            stem,
            "file defines both #[test] functions and main; use one or the other".to_owned(),
        )];
    }
    if test_fns.is_empty() {
        if !has_main {
            return vec![fail(
                stem,
                "no #[test] functions and no main in this file".to_owned(),
            )];
        }
        return vec![match run_test_source(&display, &source, entry_dir, roots) {
            Ok((_, 0)) => TestOutcome {
                name: stem,
                failure: None,
            },
            Ok((stdout, code)) => fail(
                stem,
                format!("main exited with code {code}\nstdout:\n{stdout}"),
            ),
            Err(detail) => fail(stem, detail),
        }];
    }
    test_fns
        .iter()
        .map(|decl| {
            let name = format!("{stem}::{}", decl.name.name);
            if !decl.params.is_empty() {
                return fail(name, "#[test] functions must take no arguments".to_owned());
            }
            let harness = if decl.return_type.is_some() {
                format!(
                    "{source}\nfn main() -> i32 {{\n    return {}();\n}}\n",
                    decl.name.name
                )
            } else {
                format!(
                    "{source}\nfn main() -> i32 {{\n    {}();\n    return 0;\n}}\n",
                    decl.name.name
                )
            };
            match run_test_source(&display, &harness, entry_dir, roots) {
                Ok((_, 0)) => TestOutcome {
                    name,
                    failure: None,
                },
                Ok((stdout, code)) => {
                    fail(name, format!("exited with code {code}\nstdout:\n{stdout}"))
                }
                Err(detail) => fail(name, detail),
            }
        })
        .collect()
}

/// Module roots for project tests: every dependency plus the
/// project itself (`use <package>::<module>::...`), resolving
/// dependencies and the lockfile exactly like a build. Empty for
/// single-file tests and directories without a manifest.
fn test_roots(root: &Path, single_file: bool) -> Result<Vec<ModuleRoot>, i32> {
    if single_file || !root.join("nexa.toml").is_file() {
        return Ok(Vec::new());
    }
    let manifest = nexa_npmx::load_root_manifest(root).map_err(|e| package_error(&e))?;
    let resolution =
        nexa_npmx::resolve_with_manifest(root, &manifest).map_err(|e| package_error(&e))?;
    for warning in &resolution.warnings {
        eprintln!("{warning}");
    }
    nexa_npmx::ensure_lock(root, &resolution).map_err(|e| package_error(&e))?;
    let mut roots = roots_of(&resolution);
    roots.push(ModuleRoot::new(
        resolution.root_module_name.clone(),
        root.join("src"),
    ));
    Ok(roots)
}

fn cmd_test(args: &[String]) -> i32 {
    let opts = match parse_opts(args, &[]) {
        Ok(opts) => opts,
        Err(message) => return usage_error("test", &message),
    };
    if opts.positional.len() > 1 {
        return usage_error("test", "expected at most one directory");
    }
    let root = match opts.positional.first() {
        Some(arg) => {
            let path = Path::new(arg);
            if path.is_absolute() {
                path.to_path_buf()
            } else {
                cwd().join(path)
            }
        }
        None => cwd(),
    };
    let single_file = root.is_file() && root.extension().is_some_and(|e| e == "nx");
    let files: Vec<PathBuf> = if single_file {
        vec![root.clone()]
    } else if root.is_dir() {
        let tests_dir = root.join("tests");
        let mut files: Vec<PathBuf> = std::fs::read_dir(&tests_dir)
            .map(|entries| {
                entries
                    .flatten()
                    .map(|entry| entry.path())
                    .filter(|path| path.extension().is_some_and(|e| e == "nx"))
                    .collect()
            })
            .unwrap_or_default();
        files.sort();
        files
    } else {
        eprintln!("error: {} does not exist", root.display());
        return 1;
    };
    if files.is_empty() {
        eprintln!(
            "error: no tests found (expected .nx files in {})",
            root.join("tests").display()
        );
        return 1;
    }
    let roots = match test_roots(&root, single_file) {
        Ok(roots) => roots,
        Err(code) => return code,
    };
    let mut passed = 0_usize;
    let mut failures: Vec<TestOutcome> = Vec::new();
    for file in &files {
        for outcome in test_file_outcomes(file, &roots) {
            if outcome.failure.is_none() {
                passed += 1;
                println!("test {} ... ok", outcome.name);
            } else {
                println!("test {} ... FAILED", outcome.name);
                failures.push(outcome);
            }
        }
    }
    if !failures.is_empty() {
        println!("\nfailures:");
        for failure in &failures {
            println!("\n---- {} ----", failure.name);
            if let Some(detail) = &failure.failure {
                print!("{detail}");
                if !detail.ends_with('\n') {
                    println!();
                }
            }
        }
    }
    println!(
        "\ntest result: {} passed; {} failed; {} total",
        passed,
        failures.len(),
        passed + failures.len()
    );
    i32::from(!failures.is_empty())
}

// ---------------------------------------------------------------------
// update / tree (NPMX)
// ---------------------------------------------------------------------

/// Resolve the optional project-directory argument of
/// `update`/`tree` (default: current directory).
fn project_dir_arg(command: &str, opts: &Opts) -> Result<PathBuf, i32> {
    if opts.positional.len() > 1 {
        return Err(usage_error(
            command,
            "expected at most one project directory",
        ));
    }
    let dir = match opts.positional.first() {
        Some(arg) => {
            let path = Path::new(arg);
            if path.is_absolute() {
                path.to_path_buf()
            } else {
                cwd().join(path)
            }
        }
        None => cwd(),
    };
    if dir.is_file() {
        eprintln!(
            "error: {} is a file; `nexac {command}` takes a project directory",
            dir.display()
        );
        return Err(1);
    }
    if !dir.is_dir() {
        eprintln!("error: {} does not exist", dir.display());
        return Err(1);
    }
    Ok(dir)
}

fn resolve_for_npmx(command: &str, args: &[String]) -> Result<(PathBuf, Resolution), i32> {
    let opts = match parse_opts(args, &[]) {
        Ok(opts) => opts,
        Err(message) => return Err(usage_error(command, &message)),
    };
    let dir = project_dir_arg(command, &opts)?;
    let manifest = nexa_npmx::load_root_manifest(&dir).map_err(|e| package_error(&e))?;
    let resolution =
        nexa_npmx::resolve_with_manifest(&dir, &manifest).map_err(|e| package_error(&e))?;
    for warning in &resolution.warnings {
        eprintln!("{warning}");
    }
    Ok((dir, resolution))
}

fn cmd_update(args: &[String]) -> i32 {
    let (dir, resolution) = match resolve_for_npmx("update", args) {
        Ok(pair) => pair,
        Err(code) => return code,
    };
    match nexa_npmx::update_lock(&dir, &resolution) {
        Ok(true) => {
            for package in &resolution.packages {
                println!(
                    "locked {} {} ({})",
                    package.name, package.version, package.source
                );
            }
            println!("wrote {}", dir.join("nexa.lock").display());
            0
        }
        Ok(false) => {
            println!("no dependencies; no nexa.lock needed");
            0
        }
        Err(error) => package_error(&error),
    }
}

fn cmd_tree(args: &[String]) -> i32 {
    let (_, resolution) = match resolve_for_npmx("tree", args) {
        Ok(pair) => pair,
        Err(code) => return code,
    };
    print!("{}", resolution.render_tree());
    0
}

// ---------------------------------------------------------------------
// fmt
// ---------------------------------------------------------------------

fn fmt_files(opts: &Opts) -> Result<Vec<PathBuf>, String> {
    let mut files = Vec::new();
    if opts.positional.is_empty() {
        let root = cwd();
        if is_project_dir(&root) {
            files.extend(collect_nx_files(&root.join("src")));
            files.extend(collect_nx_files(&root.join("tests")));
            return Ok(files);
        }
        return Err(
            "no files given and the current directory is not a project; \
             pass .nx files or a directory"
                .to_owned(),
        );
    }
    for arg in &opts.positional {
        let path = Path::new(arg);
        let path = if path.is_absolute() {
            path.to_path_buf()
        } else {
            cwd().join(path)
        };
        if path.is_file() {
            if path.extension().is_some_and(|e| e == "nx") {
                files.push(path);
            } else {
                return Err(format!("{} is not a .nx file", path.display()));
            }
        } else if path.is_dir() {
            if is_project_dir(&path) {
                files.extend(collect_nx_files(&path.join("src")));
                files.extend(collect_nx_files(&path.join("tests")));
            } else {
                files.extend(collect_nx_files(&path));
            }
        } else {
            return Err(format!("{} does not exist", path.display()));
        }
    }
    files.sort();
    files.dedup();
    Ok(files)
}

fn cmd_fmt(args: &[String]) -> i32 {
    let opts = match parse_opts(args, &["check"]) {
        Ok(opts) => opts,
        Err(message) => return usage_error("fmt", &message),
    };
    let files = match fmt_files(&opts) {
        Ok(files) => files,
        Err(message) => {
            eprintln!("error: {message}");
            return 1;
        }
    };
    if files.is_empty() {
        eprintln!("error: no .nx files found to format");
        return 1;
    }
    let mut failed = false;
    let mut unformatted = Vec::new();
    for path in &files {
        let display = path.display().to_string();
        let source = match std::fs::read_to_string(path) {
            Ok(source) => source,
            Err(e) => {
                eprintln!("error: cannot read {display}: {e}");
                failed = true;
                continue;
            }
        };
        match format_source(&display, &source) {
            Ok(formatted) => {
                if formatted != source {
                    if opts.check {
                        unformatted.push(display);
                    } else if let Err(e) = std::fs::write(path, &formatted) {
                        eprintln!("error: cannot write {display}: {e}");
                        failed = true;
                    } else {
                        println!("{display}");
                    }
                }
            }
            Err(diagnostics) => {
                let file = SourceFile::new(&display, &source);
                for diagnostic in &diagnostics {
                    eprint!("{}", diagnostic.render(&file));
                }
                eprintln!("error: {display} does not parse; not formatted");
                failed = true;
            }
        }
    }
    if opts.check {
        for path in &unformatted {
            println!("{path}");
        }
        if !unformatted.is_empty() {
            eprintln!(
                "{} file(s) need formatting (run `nexac fmt`)",
                unformatted.len()
            );
        }
        return i32::from(failed || !unformatted.is_empty());
    }
    i32::from(failed)
}

// ---------------------------------------------------------------------
// bench
// ---------------------------------------------------------------------

fn cmd_bench(args: &[String]) -> i32 {
    let opts = match parse_opts(args, &["runs"]) {
        Ok(opts) => opts,
        Err(message) => return usage_error("bench", &message),
    };
    let resolved = match resolve_positional("bench", &opts) {
        Ok(resolved) => resolved,
        Err(code) => return code,
    };
    if let Err(code) = reject_library(&resolved, "bench") {
        return code;
    }
    let prepared = match prepare(&resolved) {
        Ok(prepared) => prepared,
        Err(code) => return code,
    };
    let runs = opts.runs.unwrap_or(10);
    let loaded = load(&resolved, &prepared);
    let module = match nexa_driver::compile_to_bytecode(&loaded) {
        Ok(module) => module,
        Err(diagnostics) => {
            print_diagnostics(&loaded, &diagnostics);
            return 1;
        }
    };
    let config = VmConfig {
        args: opts.program_args.clone(),
        stdin: Some(Vec::new()),
        ..VmConfig::default()
    };
    let run_once = |config: &VmConfig| -> Result<(), String> {
        match nexa_vm::run_module(&module, config.clone()) {
            Ok(output) if output.exit_code == 0 => Ok(()),
            Ok(output) => Err(format!("program exited with code {}", output.exit_code)),
            Err(VmError::Runtime(error)) => Err(format!("{error}")),
            Err(VmError::Diagnostics(diagnostics)) => Err(diagnostics
                .iter()
                .map(|d| loaded.render_diagnostic(d))
                .collect::<String>()),
        }
    };
    if let Err(message) = run_once(&config) {
        eprintln!("error: benchmark run failed: {message}");
        return 1;
    }
    let mut times_ms: Vec<f64> = Vec::with_capacity(runs);
    for _ in 0..runs {
        let start = Instant::now();
        let result = run_once(&config);
        times_ms.push(start.elapsed().as_secs_f64() * 1000.0);
        if let Err(message) = result {
            eprintln!("error: benchmark run failed: {message}");
            return 1;
        }
    }
    times_ms.sort_by(f64::total_cmp);
    let min = times_ms.first().copied().unwrap_or(0.0);
    let max = times_ms.last().copied().unwrap_or(0.0);
    let median = if runs % 2 == 1 {
        times_ms[runs / 2]
    } else {
        (times_ms[runs / 2 - 1] + times_ms[runs / 2]) / 2.0
    };
    let mean = times_ms.iter().sum::<f64>() / f64::from(u32::try_from(runs).unwrap_or(u32::MAX));
    println!(
        "bench {}: {runs} runs (VM, 1 warmup, output suppressed)",
        resolved.name
    );
    println!("  min:    {min:.3} ms");
    println!("  median: {median:.3} ms");
    println!("  mean:   {mean:.3} ms");
    println!("  max:    {max:.3} ms");
    0
}

// ---------------------------------------------------------------------
// doc
// ---------------------------------------------------------------------

/// `///` lines immediately above the item starting at 1-based
/// `item_line`, allowing attribute lines in between.
fn doc_comment_above(lines: &[&str], item_line: u32) -> Vec<String> {
    let mut index = item_line.saturating_sub(2) as usize;
    if item_line < 2 {
        return Vec::new();
    }
    while lines
        .get(index)
        .is_some_and(|line| line.trim_start().starts_with("#["))
    {
        if index == 0 {
            return Vec::new();
        }
        index -= 1;
    }
    let mut docs = Vec::new();
    while let Some(rest) = lines
        .get(index)
        .and_then(|line| line.trim_start().strip_prefix("///"))
    {
        docs.push(rest.strip_prefix(' ').unwrap_or(rest).to_owned());
        if index == 0 {
            break;
        }
        index -= 1;
    }
    docs.reverse();
    docs
}

fn item_heading(item: &nexa_parser::ast::Item) -> String {
    use nexa_parser::ast::ItemKind;
    match &item.kind {
        ItemKind::Fn(decl) => format!("fn {}", decl.name.name),
        ItemKind::Struct(decl) => format!("struct {}", decl.name.name),
        ItemKind::Enum(decl) => format!("enum {}", decl.name.name),
        ItemKind::Trait(decl) => format!("trait {}", decl.name.name),
        ItemKind::Const(decl) => format!("const {}", decl.name.name),
        ItemKind::Resource(decl) => format!("resource {}", decl.name.name),
        ItemKind::Use(decl) => format!(
            "use {}",
            decl.path
                .segments
                .iter()
                .map(|s| s.name.as_str())
                .collect::<Vec<_>>()
                .join("::")
        ),
        ItemKind::Impl(_) => item_signature(item).trim_end().to_owned(),
        ItemKind::ExternBlock(block) => format!("extern {:?}", block.abi),
    }
}

fn doc_for_file(path: &Path) -> Result<String, String> {
    let display = path.display().to_string();
    let source =
        std::fs::read_to_string(path).map_err(|e| format!("cannot read {display}: {e}"))?;
    let file = SourceFile::new(&display, &source);
    let parsed = nexa_parser::parse(&file);
    if parsed.has_errors() {
        let detail = parsed
            .diagnostics
            .iter()
            .map(|d| d.render(&file))
            .collect::<String>();
        return Err(detail);
    }
    let lines: Vec<&str> = source.lines().collect();
    let mut out = format!(
        "## module {} (`{}`)\n\n",
        parsed.program.module.name,
        path.file_name()
            .map_or_else(|| display.clone(), |n| n.to_string_lossy().into_owned())
    );
    let mut documented = 0_usize;
    for item in &parsed.program.items {
        let is_impl = matches!(item.kind, nexa_parser::ast::ItemKind::Impl(_));
        if !item.public && !is_impl {
            continue;
        }
        documented += 1;
        let (item_line, _) = file.line_col(item.span.start);
        let _ = writeln!(out, "### {}\n", item_heading(item));
        for line in doc_comment_above(&lines, item_line) {
            out.push_str(&line);
            out.push('\n');
        }
        if !doc_comment_above(&lines, item_line).is_empty() {
            out.push('\n');
        }
        out.push_str("```nexa\n");
        out.push_str(item_signature(item).trim_end());
        out.push_str("\n```\n\n");
        if let nexa_parser::ast::ItemKind::Impl(decl) = &item.kind {
            for method in &decl.methods {
                let (method_line, _) = file.line_col(method.name.span.start);
                for line in doc_comment_above(&lines, method_line) {
                    out.push_str(&line);
                    out.push('\n');
                }
                let _ = writeln!(out, "- `{}`", method_signature_text(method));
            }
            if !decl.methods.is_empty() {
                out.push('\n');
            }
        }
    }
    if documented == 0 {
        out.push_str("_No public items._\n\n");
    }
    Ok(out)
}

fn cmd_doc(args: &[String]) -> i32 {
    let opts = match parse_opts(args, &["output"]) {
        Ok(opts) => opts,
        Err(message) => return usage_error("doc", &message),
    };
    let resolved = match resolve_positional("doc", &opts) {
        Ok(resolved) => resolved,
        Err(code) => return code,
    };
    let files = match &resolved.project_dir {
        Some(dir) => collect_nx_files(&dir.join("src")),
        None => vec![resolved.entry.clone()],
    };
    let mut markdown = format!("# {} documentation\n\n", resolved.name);
    let _ = writeln!(
        markdown,
        "Generated by `nexac doc` (nexac {VERSION}) from `///` comments and public signatures.\n"
    );
    for file in &files {
        match doc_for_file(file) {
            Ok(section) => markdown.push_str(&section),
            Err(detail) => {
                eprint!("{detail}");
                return 1;
            }
        }
    }
    if let Some(path) = &opts.output {
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                let _ = std::fs::create_dir_all(parent);
            }
        }
        match std::fs::write(path, markdown) {
            Ok(()) => {
                eprintln!("wrote {}", path.display());
                0
            }
            Err(e) => {
                eprintln!("error: cannot write {}: {e}", path.display());
                1
            }
        }
    } else {
        print!("{markdown}");
        0
    }
}

// ---------------------------------------------------------------------
// target
// ---------------------------------------------------------------------

fn cmd_target(args: &[String]) -> i32 {
    let opts = match parse_opts(args, &[]) {
        Ok(opts) => opts,
        Err(message) => return usage_error("target", &message),
    };
    if !opts.positional.is_empty() {
        return usage_error("target", "target takes no arguments");
    }
    print!(
        "\
Targets (same language semantics; differences are listed honestly):

vm (default)
    Bytecode (.nxbc v3) for the verified stack VM. Cooperative task
    scheduler with a deterministic virtual sleep clock, channels,
    checked integer arithmetic, embedded NUL bytes in strings.
    Resource contracts: timeout and memory enforced, cpu declared
    but not pinned. Host captures stdout/stderr; stdin and program
    arguments are supplied by the host. No FFI: extern blocks are
    rejected with NX0401. Blocking std::io/std::networking calls
    block the whole VM.

native
    LLVM IR compiled and linked with clang into an executable.
    Not supported on Windows yet (the native runtime is
    POSIX/pthread-based; NX0501 there — use the vm target).
    FFI to C directly and to C++/Rust through C ABI bridges, OS
    threads for tasks, real stdin/stdout/argv. Resource contracts:
    timeout watchdog and memory via setrlimit (Linux), cpu declared
    but not pinned. Integer overflow wraps; strings are
    NUL-terminated (embedded NUL truncates) and native strings and
    vectors are leaked until process exit. Aggregate (struct/enum/
    vector/tuple/array) equality is NX0501; match instead.

both
    Enums, Option/Result and `?`, the full stdlib (std::core,
    strings, collections, io, filesystem, math, time, concurrency,
    networking), multi-module programs, ownership checking.
    Generics have no monomorphization yet on either target, so the
    stdlib uses concrete types (Vector<i64>, Option<String>, ...).
"
    );
    0
}

#[cfg(test)]
mod tests {
    use super::native_unsupported_reason;

    #[test]
    fn native_target_unsupported_on_windows_only() {
        let reason = native_unsupported_reason("windows").expect("windows unsupported");
        assert!(reason.contains("not supported on Windows"));
        assert!(reason.contains("--target vm"));
        assert!(native_unsupported_reason("linux").is_none());
        assert!(native_unsupported_reason("macos").is_none());
        assert!(native_unsupported_reason("android").is_none());
    }
}
