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
use crate::templates::{template_files, TEMPLATES};

/// CLI version, from the workspace package version.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

const TOP_HELP: &str = "\
nexac — the NEXA compiler

Usage: nexac <command> [options] [file|dir]

Commands:
    init <name> [--path dir]     Scaffold a new project
    new <name> [--template cli|web|android|desktop|apple]
                                 Scaffold an app from a template
    check [file|dir]             Type/ownership check only
    build [--target vm|native]   Build .nxbc (vm, default) or an executable
          [-o out] [file|dir]
    build apk [-o out.apk]       Package as a signed debug APK (Kotlin
          [--assets dir]         WebView shell + bundled .nx/.nxbc;
          [file|dir]             needs Android SDK + JDK + Kotlin)
    run [--target vm|native]     Build and run; args after -- go to the program
        [file|dir] [-- args...]
    compile [--emit bytecode|ir] Emit bytecode (default) or LLVM IR text
            [-o out] [file|dir]
    test [--filter text] [dir]   Run tests/*.nx (#[test] fns or main) on the VM
    fmt [--check] [files|dir]    Format .nx sources in place
    bench [--runs N] [file|dir]  Time VM runs (default 10, output suppressed)
    debug [file|dir] [-- args]   Debug on the VM (stdin REPL: break/run/step)
    doc [-o out.md|--out-dir dir] [file|dir]
                                 Markdown docs from /// comments + pub items
    add <pkg>[@constraint]       Add a registry package (local index,
          [--index path|file://]  or hosted with --registry <url>)
          [--registry <url>]
    install <pkg>[@constraint]   Install from a hosted registry into
          [--registry <url>]      vendor/ and pin it in nexa.toml
    publish [--index path] [--registry <url>] [--force] [--dry-run] [dir]
                                 Publish a library package (local index
                                 or hosted registry)
    search [query] [--index path] [--registry <url>]
                                 List/search registry packages
    update [dir]                 Re-resolve dependencies, rewrite nexa.lock
    tree [dir]                   Print the dependency tree
    target                       List targets and their capabilities
    lsp [--stdio]                Language server (LSP) over stdio
    version                      Print the nexac version

A file argument is a .nx file; a directory argument is a project
(nexa.toml + src/main.nx, or src/lib.nx for a library). With no
argument, the current directory must be a project. Path, git and
registry dependencies in nexa.toml (local index or hosted
registry) are resolved by NPMX and pinned in nexa.lock
(see docs/npmx.md and docs/registry-deploy.md; debugger:
docs/debugger.md). Run `nexac <command> --help`.
The interactive command is `nexa` (REPL).

Exit codes: 0 ok, 1 compile/runtime error, 2 usage error.
";

#[allow(clippy::too_many_lines)] // one arm per command; splitting hurts readability
fn command_help(command: &str) -> Option<&'static str> {
    Some(match command {
        "new" => {
            "\
Usage: nexac new <name> [--template cli|web|android|desktop|apple] [--path dir]

Scaffold an app from an embedded template (default cli). cli and
web projects run with nexac alone; android/desktop/apple generate
shell projects (Kotlin/WebView, Electron, SwiftUI) whose building
and signing need the platform toolchain — see the generated README
and docs/targets.md. Refuses to overwrite a non-empty directory.
"
        }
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
Usage: nexac build [--target vm|native] [-O0|-O1|-O2|-O3] [-o out] [file|dir]
       nexac build apk [-o out.apk] [--name label] [--package iq.nexa.app]
                       [--assets dir] [--sdk path] [--version-code N]
                       [file|dir]
       (also: nexac build --target apk ...)

Default target is vm, producing a .nxbc bytecode file. The native
target produces an executable via LLVM IR + clang, optimized at
-O2 by default (use -O0 for faster builds/debugging). Default output:
target/<name>[.nxbc] in a project, beside the source file otherwise.

The apk target packages the program as a debug-signed Android APK:
a generated Kotlin WebView shell (offline, no INTERNET permission)
serving a web UI from assets, with the .nx sources and compiled
.nxbc bytecode bundled under assets/app/. --assets <dir> bundles
that directory as the web UI (it must contain index.html; e.g. a
Studio export); without it a generated page shows the bundled
source. Honest limit: the shell does not execute the NEXA VM
on-device yet. Building needs the Android SDK build-tools
(aapt2/d8/zipalign/apksigner) + a platform android.jar, a JDK and
a Kotlin compiler; discovery uses --sdk, ANDROID_HOME,
~/workspace/tools/android-sdk, JAVA_HOME, ~/workspace/tools/jdk17
and NEXA_KOTLIN_LIB / ~/workspace/tools/gradle-*/lib, and the error
lists exactly what is missing. Signing uses the standard Android
debug key (~/.android/debug.keystore, created when absent) — fine
for device testing, not a Play Store release. Default output:
target/<name>.apk in a project, beside the source file otherwise.
Default package id: iq.nexa.<name>.
"
        }
        "run" => {
            "\
Usage: nexac run [--target vm|native] [-O0|-O1|-O2|-O3] [file|dir] [-- args...]

Build and run (default target vm). Arguments after -- are visible
to the program via std::io::args; stdin is inherited, so
std::io::read_line works on both targets. The program's exit code
becomes nexac's exit code. VM output is captured and printed when
the program finishes; native output streams. Long-running VM
servers: set NEXA_VM_MAX_INSTRUCTIONS (0 = unlimited) to raise the
default 100M instruction guard.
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
Usage: nexac test [--filter text] [dir]

Discover tests/*.nx under the project (default: current directory;
a single .nx file also works) and run each test on the VM. Tests
may use std::..., the project's own modules
(use <package>::<module>::...) and its dependencies. A file either
defines #[test] functions (no arguments; return nothing or an i32
exit code) or a main returning 0. --filter runs only tests whose
name (file::function) contains the text.

In #[test] files the harness provides assertion helpers (no import
needed; define your own function with the same name to override):
    assert_true(condition, &\"message\")
    assert_false(condition, &\"message\")
    assert_eq_i64(actual, expected, &\"message\")
    assert_ne_i64(actual, unexpected, &\"message\")
    assert_eq_str(&actual, &expected, &\"message\")
A failed assertion panics with the message plus expected/actual
values. std::core::assert(condition, &\"message\") also works.
#[should_panic] above a #[test] function passes only when the test
panics; #[should_panic(expected = \"text\")] also requires the
panic message to contain the text.

Prints per-test results and a summary; exit 1 if any test fails
or no tests (matching the filter) are found.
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
Usage: nexac doc [-o out.md | --out-dir dir] [file|dir]

Generate Markdown from /// doc comments and pub item signatures
(//! lines at the top of a file become the module description).
A project documents every .nx under src/. Default output is one
Markdown document on stdout; -o writes it to a file; --out-dir
writes one page per module plus an index.md linking them.
"
        }
        "add" => {
            "\
Usage: nexac add <pkg>[@constraint] [--index <path|file://...>]
       nexac add <pkg>[@constraint] --registry <url> [--force]

With --registry (or [registry] url in nexa.toml and no local
index), add behaves like `nexac install`: download from the
hosted registry, vendor into vendor/, pin and lock. Otherwise
resolve <pkg> through the local registry index, clone it with the
system git into the NPMX cache, verify its checksum against the
index, pin it in nexa.toml as a git dependency (exact commit +
checksum) and rewrite nexa.lock. The constraint is a version
constraint (^1.2, >=1.2, <2, …); a bare full version (1.2.0)
means exactly that version; with no constraint the highest listed
version is added. Selection uses the version solver: when the
highest matching version's own registry dependencies (from the
index metadata) cannot be satisfied, a lower version that works
is chosen instead, and unsatisfiable sets report every
conflicting requirement. The index comes from --index, else the
NEXA_INDEX environment variable, else [registry] index in
nexa.toml, else ./nexa-index.toml. The local index is a TOML file
listing each package version's git repository and checksum
(see docs/npmx.md; hosted registries: docs/registry-deploy.md).
Run in a project directory. On any failure nexa.toml is left
unchanged.
"
        }
        "publish" => {
            "\
Usage: nexac publish [--index <path|file://...>] [--registry <url>]
                     [--force] [--dry-run] [dir]

Publish the library package in dir (default: current directory).
With --registry <url> (or [registry] url in the package's
nexa.toml and no [registry] index), upload a checksum-verified
bundle to the hosted registry; the bearer token comes from
NEXA_REGISTRY_TOKEN, never the command line. Otherwise publish
into a local registry index: copy nexa.toml + src/**/*.nx (+
README.md) to packages/<name>-<version>/ beside the index file as
a small git repository, and append the [[package]] entry with the
source checksum and registry-dependency metadata for the solver.
The index comes from --index, else NEXA_INDEX, else [registry]
index in the package's nexa.toml, else ./nexa-index.toml (created
when missing). Publishing the same name+version twice is refused
unless --force replaces the entry, on either registry. Path
dependencies cannot be published; convert them to registry
dependencies first. --dry-run prints what would happen without
writing or uploading anything.
"
        }
        "search" => {
            "\
Usage: nexac search [query] [--index <path|file://...>]
       nexac search [query] --registry <url>

List registry packages, newest version first, optionally
filtered to names containing query (case-insensitive). With
--registry (or [registry] url / NEXA_REGISTRY when no local
index is configured) the hosted registry is searched over
HTTP(S); otherwise the local index comes from --index, else
NEXA_INDEX, else [registry] index in ./nexa.toml, else
./nexa-index.toml. Exit 1 when nothing is configured or
nothing matches.
"
        }
        "install" => {
            "\
Usage: nexac install <pkg>[@constraint] [--registry <url>] [--force]

Install <pkg> from a hosted NPMX registry into this project:
the version solver picks a compatible set (the package plus
its transitive registry dependencies), each bundle is
downloaded and checksum-verified, vendored into vendor/<name>/
(transitive registry dependencies are rewritten to sibling
vendor/ paths, so later builds work offline), pinned in
nexa.toml as a path dependency with the version constraint,
and nexa.lock is rewritten. A bare full version (1.2.0) means
exactly that version; no constraint installs the highest
compatible version. The registry URL comes from --registry,
else NEXA_REGISTRY, else [registry] url in nexa.toml (recorded
there on install when missing). An existing vendor/<name> with
different contents is refused unless --force replaces it.
See docs/registry-deploy.md.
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
        "debug" => {
            "\
Usage: nexac debug [file|dir] [-- args...]

Run the program on the VM under the debugger. Pauses before the
first instruction; commands on stdin: break <line> (or
break <file>:<line>), run/continue, step (into calls), next (over
calls), locals/inspect, print <var>, list, where, breakpoints,
delete <line> (or <file>:<line>), help, quit. Program output appears as it is
produced, at pauses and at exit. Stdin belongs to the debugger,
so the program's read_line sees EOF; arguments after -- go to the
program. See docs/debugger.md for the protocol and limits.
"
        }
        "target" => {
            "\
Usage: nexac target

List the vm and native targets with their capabilities and limits.
"
        }
        "lsp" => {
            "\
Usage: nexac lsp [--stdio]

Run the NEXA language server over stdio (JSON-RPC): diagnostics,
hover, completion, go-to-definition and document symbols for
editors. Point your editor's LSP client at `nexac lsp`; see
editors/vscode/ for the VS Code extension.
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

const COMMANDS: &[&str] = &[
    "init", "new", "check", "build", "run", "compile", "test", "fmt", "bench", "doc", "add",
    "install", "publish", "search", "update", "tree", "target", "lsp", "debug", "version", "help",
];

/// Closest candidate within edit distance 2 (or a prefix of one),
/// for "did you mean" hints on mistyped commands/options.
fn did_you_mean<'a>(input: &str, candidates: &[&'a str]) -> Option<&'a str> {
    let mut best: Option<(&str, usize)> = None;
    for candidate in candidates {
        let distance = edit_distance(input, candidate);
        let close = distance <= 2
            || (input.len() >= 2 && (candidate.starts_with(input) || input.starts_with(candidate)));
        if close && best.map_or(true, |(_, best_distance)| distance < best_distance) {
            best = Some((candidate, distance));
        }
    }
    best.map(|(candidate, _)| candidate)
}

fn edit_distance(a: &str, b: &str) -> usize {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    let mut previous: Vec<usize> = (0..=b.len()).collect();
    let mut current = vec![0; b.len() + 1];
    for i in 1..=a.len() {
        current[0] = i;
        for j in 1..=b.len() {
            let substitution = previous[j - 1] + usize::from(a[i - 1] != b[j - 1]);
            current[j] = substitution.min(previous[j] + 1).min(current[j - 1] + 1);
        }
        std::mem::swap(&mut previous, &mut current);
    }
    previous[b.len()]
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
        "init" | "new" | "check" | "build" | "run" | "compile" | "test" | "fmt" | "bench"
        | "doc" | "add" | "install" | "publish" | "search" | "update" | "tree" | "target"
        | "lsp" | "debug" => {
            if wants_help(rest) {
                if let Some(help) = command_help(command) {
                    print!("{help}");
                }
                return 0;
            }
            match command.as_str() {
                "init" => cmd_init(rest),
                "new" => cmd_new(rest),
                "check" => cmd_check(rest),
                "build" => cmd_build(rest),
                "run" => cmd_run(rest),
                "compile" => cmd_compile(rest),
                "test" => cmd_test(rest),
                "fmt" => cmd_fmt(rest),
                "bench" => cmd_bench(rest),
                "doc" => cmd_doc(rest),
                "add" => cmd_add(rest),
                "install" => cmd_install(rest),
                "publish" => cmd_publish(rest),
                "search" => cmd_search(rest),
                "update" => cmd_update(rest),
                "tree" => cmd_tree(rest),
                "debug" => cmd_debug(rest),
                "lsp" => cmd_lsp(rest),
                _ => cmd_target(rest),
            }
        }
        other => {
            eprintln!("error: unknown command `{other}`");
            if let Some(suggestion) = did_you_mean(other, COMMANDS) {
                eprintln!("help: did you mean `nexac {suggestion}`?");
            }
            eprintln!();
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
    Apk,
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
    index: Option<String>,
    registry: Option<String>,
    template: Option<String>,
    filter: Option<String>,
    out_dir: Option<PathBuf>,
    force: bool,
    dry_run: bool,
    name: Option<String>,
    package: Option<String>,
    sdk: Option<PathBuf>,
    assets: Option<PathBuf>,
    version_code: Option<u32>,
    opt_level: Option<u8>,
    program_args: Vec<String>,
}

/// Parse options; `allowed` names the flags this command accepts
/// ("target", "output", "emit", "runs", "check", "path", "index",
/// "template", "filter", "out-dir", "force", "dry-run", "opt-level").
/// Errors are usage errors (exit 2 at the call site).
fn parse_opt_level(value: &str) -> Result<u8, String> {
    match value {
        "0" | "1" | "2" | "3" => Ok(value.parse().expect("single digit")),
        other => Err(format!(
            "unknown optimization level `{other}` (expected 0, 1, 2 or 3)"
        )),
    }
}

#[allow(clippy::too_many_lines)] // one arm per flag; splitting hurts readability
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
            Some((flag, value)) if flag.starts_with('-') && flag.len() > 1 => {
                (flag, Some(value.to_owned()))
            }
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
                    "apk" => Target::Apk,
                    other => {
                        return Err(format!(
                            "unknown target `{other}` (expected vm, native or apk)"
                        ))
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
            "--check" if allowed.contains(&"check") => {
                if inline_value.is_some() {
                    return Err("--check takes no value (write `nexac fmt --check`)".to_owned());
                }
                opts.check = true;
            }
            "--path" if allowed.contains(&"path") => {
                opts.path = Some(PathBuf::from(take_value("--path")?));
            }
            "--index" if allowed.contains(&"index") => {
                opts.index = Some(take_value("--index")?);
            }
            "--registry" if allowed.contains(&"registry") => {
                opts.registry = Some(take_value("--registry")?);
            }
            "--template" if allowed.contains(&"template") => {
                opts.template = Some(take_value("--template")?);
            }
            "--filter" if allowed.contains(&"filter") => {
                opts.filter = Some(take_value("--filter")?);
            }
            "--out-dir" if allowed.contains(&"out-dir") => {
                opts.out_dir = Some(PathBuf::from(take_value("--out-dir")?));
            }
            "--force" if allowed.contains(&"force") => {
                if inline_value.is_some() {
                    return Err("--force takes no value".to_owned());
                }
                opts.force = true;
            }
            "-O" | "--opt-level" if allowed.contains(&"opt-level") => {
                let value = take_value("--opt-level")?;
                opts.opt_level = Some(parse_opt_level(&value)?);
            }
            _ if allowed.contains(&"opt-level")
                && flag.starts_with("-O")
                && flag.len() == 3
                && inline_value.is_none() =>
            {
                opts.opt_level = Some(parse_opt_level(&flag[2..])?);
            }
            "--name" if allowed.contains(&"name") => {
                opts.name = Some(take_value("--name")?);
            }
            "--package" if allowed.contains(&"package") => {
                opts.package = Some(take_value("--package")?);
            }
            "--sdk" if allowed.contains(&"sdk") => {
                opts.sdk = Some(PathBuf::from(take_value("--sdk")?));
            }
            "--assets" if allowed.contains(&"assets") => {
                opts.assets = Some(PathBuf::from(take_value("--assets")?));
            }
            "--version-code" if allowed.contains(&"version-code") => {
                let value = take_value("--version-code")?;
                let code: u32 = value.parse().map_err(|_| {
                    format!("--version-code expects a positive integer, found `{value}`")
                })?;
                if code == 0 {
                    return Err("--version-code must be at least 1".to_owned());
                }
                opts.version_code = Some(code);
            }
            "--dry-run" if allowed.contains(&"dry-run") => {
                if inline_value.is_some() {
                    return Err("--dry-run takes no value".to_owned());
                }
                opts.dry_run = true;
            }
            _ if flag.starts_with('-') && flag != "-" => {
                let spellings: Vec<&str> = allowed
                    .iter()
                    .map(|name| match *name {
                        "target" => "--target",
                        "output" => "--output",
                        "emit" => "--emit",
                        "runs" => "--runs",
                        "check" => "--check",
                        "path" => "--path",
                        "index" => "--index",
                        "registry" => "--registry",
                        "template" => "--template",
                        "filter" => "--filter",
                        "out-dir" => "--out-dir",
                        "force" => "--force",
                        "dry-run" => "--dry-run",
                        "name" => "--name",
                        "package" => "--package",
                        "sdk" => "--sdk",
                        "assets" => "--assets",
                        "version-code" => "--version-code",
                        "opt-level" => "--opt-level",
                        _ => "--help",
                    })
                    .chain(["--help"])
                    .collect();
                return Err(match did_you_mean(flag, &spellings) {
                    Some(suggestion) => {
                        format!("unknown option `{flag}` (did you mean `{suggestion}`?)")
                    }
                    None if spellings.len() > 1 => format!(
                        "unknown option `{flag}` (supported: {})",
                        spellings.join(", ")
                    ),
                    None => format!("unknown option `{flag}`"),
                });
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
         \n# Dependencies (see docs/npmx.md): path, git, or registry via a\n\
         # local index (`nexac add mathlib@^1.2 --index <index.toml>`):\n\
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

fn cmd_new(args: &[String]) -> i32 {
    let opts = match parse_opts(args, &["path", "template"]) {
        Ok(opts) => opts,
        Err(message) => return usage_error("new", &message),
    };
    if opts.positional.len() != 1 {
        return usage_error("new", "expected exactly one project name");
    }
    let name = &opts.positional[0];
    if !valid_package_name(name) {
        return usage_error(
            "new",
            &format!(
                "invalid package name `{name}` (letters, digits, '-' and '_', starting with a letter)"
            ),
        );
    }
    let kind = opts.template.as_deref().unwrap_or("cli");
    let Some(files) = template_files(kind, name, SUPPORTED_EDITION) else {
        return usage_error(
            "new",
            &format!(
                "unknown template `{kind}` (expected {})",
                TEMPLATES.join("|")
            ),
        );
    };
    let dir = match &opts.path {
        Some(path) if path.is_absolute() => path.clone(),
        Some(path) => cwd().join(path),
        None => cwd().join(name),
    };
    if dir.is_file() {
        eprintln!("error: {} exists and is a file", dir.display());
        return 1;
    }
    if dir.is_dir() && std::fs::read_dir(&dir).is_ok_and(|mut entries| entries.next().is_some()) {
        eprintln!(
            "error: {} already exists and is not empty; refusing to overwrite",
            dir.display()
        );
        return 1;
    }
    for (relative, contents) in &files {
        let path = dir.join(relative);
        if let Some(parent) = path.parent() {
            if let Err(e) = std::fs::create_dir_all(parent) {
                eprintln!("error: cannot create {}: {e}", parent.display());
                return 1;
            }
        }
        if let Err(e) = std::fs::write(&path, contents) {
            eprintln!("error: cannot write {}: {e}", path.display());
            return 1;
        }
    }
    println!("created {kind} app `{name}` in {}", dir.display());
    println!("next: cd {} && nexac run   (see README.md)", dir.display());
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

/// Build to `output`; reports errors and returns the exit code on failure.
fn build_to(
    resolved: &Resolved,
    prepared: &Prepared,
    target: Target,
    output: &Path,
    opt_level: Option<u8>,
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
            let options = CompileOptions {
                output: output.to_path_buf(),
                // [link] libs from the project and its dependencies.
                libraries: prepared.link_libs.clone(),
                opt_level: opt_level.unwrap_or(2),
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
        // APK packaging has its own pipeline (cmd_build_apk); build_to
        // is never called with it.
        Target::Apk => Err(1),
    }
}

fn cmd_build(args: &[String]) -> i32 {
    // `nexac build apk ...` is the APK target; `--target apk` also works.
    let (apk_subcommand, args) = match args.first() {
        Some(first) if first == "apk" => (true, &args[1..]),
        _ => (false, args),
    };
    let opts = match parse_opts(
        args,
        &[
            "target",
            "output",
            "opt-level",
            "name",
            "package",
            "sdk",
            "assets",
            "version-code",
        ],
    ) {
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
    let target = if apk_subcommand {
        Target::Apk
    } else {
        opts.target.unwrap_or(Target::Vm)
    };
    if target == Target::Apk {
        return cmd_build_apk(&opts, &resolved, &prepared);
    }
    if opts.name.is_some()
        || opts.package.is_some()
        || opts.sdk.is_some()
        || opts.assets.is_some()
        || opts.version_code.is_some()
    {
        return usage_error(
            "build",
            "--name/--package/--sdk/--assets/--version-code only apply to \
             `nexac build apk`",
        );
    }
    let output = opts
        .output
        .clone()
        .unwrap_or_else(|| resolved.default_output(target == Target::Native));
    match build_to(&resolved, &prepared, target, &output, opts.opt_level) {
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

/// `nexac build apk`: compile the program to bytecode (proving the
/// bundled core checks), then package shell + sources + bytecode
/// into a debug-signed APK via `crate::apk`.
fn cmd_build_apk(opts: &Opts, resolved: &Resolved, prepared: &Prepared) -> i32 {
    let loaded = load(resolved, prepared);
    let bytecode = match nexa_driver::compile_to_bytecode(&loaded) {
        Ok(module) => module.encode(),
        Err(diagnostics) => {
            print_diagnostics(&loaded, &diagnostics);
            return 1;
        }
    };
    // Bundle every project source (relative to src/) plus nexa.toml,
    // so the APK carries the whole core, not just the entry file.
    let mut extra_files: Vec<(String, PathBuf)> = Vec::new();
    if let Some(dir) = &resolved.project_dir {
        let src = dir.join("src");
        for path in collect_nx_files(&src) {
            if path != resolved.entry {
                if let Ok(relative) = path.strip_prefix(&src) {
                    extra_files.push((relative.display().to_string(), path));
                }
            }
        }
        let manifest = dir.join("nexa.toml");
        if manifest.is_file() {
            extra_files.push(("nexa.toml".to_owned(), manifest));
        }
    }
    let output = opts
        .output
        .clone()
        .unwrap_or_else(|| match &resolved.project_dir {
            Some(dir) => dir.join("target").join(format!("{}.apk", resolved.name)),
            None => resolved.entry.parent().map_or_else(
                || PathBuf::from(format!("{}.apk", resolved.name)),
                |parent| parent.join(format!("{}.apk", resolved.name)),
            ),
        });
    let options = crate::apk::ApkOptions {
        label: opts.name.clone().unwrap_or_else(|| resolved.name.clone()),
        package: opts
            .package
            .clone()
            .unwrap_or_else(|| crate::apk::default_package_id(&resolved.name)),
        version_name: resolved
            .manifest
            .as_ref()
            .and_then(|manifest| manifest.version.clone())
            .unwrap_or_else(|| "0.1.0".to_owned()),
        version_code: opts.version_code.unwrap_or(1),
        entry: resolved.entry.clone(),
        extra_files,
        bytecode,
        assets_dir: opts.assets.clone(),
        sdk: opts.sdk.clone(),
        output,
    };
    match crate::apk::build_apk(&options) {
        Ok(summary) => {
            eprintln!("{summary}");
            0
        }
        Err(message) => {
            eprintln!("error: {message}");
            1
        }
    }
}

fn cmd_run(args: &[String]) -> i32 {
    let opts = match parse_opts(args, &["target", "opt-level"]) {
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
    if opts.target == Some(Target::Apk) {
        return usage_error(
            "run",
            "the apk target cannot be run here; use `nexac build apk` and \
             install the APK on a device",
        );
    }
    match opts.target.unwrap_or(Target::Vm) {
        Target::Apk => unreachable!("rejected above"),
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
            if let Err(code) = build_to(
                &resolved,
                &prepared,
                Target::Native,
                &output,
                opts.opt_level,
            ) {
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
        return match build_to(&resolved, &prepared, Target::Vm, &output, None) {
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

/// Outcome of one VM test run, distinguishing compile errors
/// from runtime panics (`#[should_panic]` cares).
enum TestRun {
    Exited { stdout: String, code: i32 },
    CompileError(String),
    RuntimeError(String),
}

fn run_test_source(
    display_name: &str,
    source: &str,
    entry_dir: &Path,
    roots: &[ModuleRoot],
) -> TestRun {
    let loaded = nexa_driver::load_program_str(display_name, source, entry_dir, roots);
    let config = VmConfig {
        args: Vec::new(),
        stdin: Some(Vec::new()),
        ..VmConfig::default()
    };
    match nexa_driver::run_vm(&loaded, config) {
        Ok(output) => TestRun::Exited {
            stdout: output.stdout,
            code: output.exit_code,
        },
        Err(VmError::Diagnostics(diagnostics)) => TestRun::CompileError(
            diagnostics
                .iter()
                .map(|d| loaded.render_diagnostic(d))
                .collect::<String>(),
        ),
        Err(VmError::Runtime(error)) => TestRun::RuntimeError(format!("{error}\n")),
    }
}

/// Assertion helpers injected into every `#[test]` file's harness
/// (std-independent from the test author's point of view: no
/// import needed, messages carry expected/actual values). A helper
/// the file already defines is not injected, so a project can
/// override any of them. This is the stopgap until a real
/// `std::test` module exists; see docs/cli.md.
const TEST_HELPERS: &[(&str, &str)] = &[
    (
        "assert_true",
        "fn assert_true(condition: bool, message: &String) {\n    \
         if !condition { __nexa_test_core::panic(message); }\n}\n",
    ),
    (
        "assert_false",
        "fn assert_false(condition: bool, message: &String) {\n    \
         if condition { __nexa_test_core::panic(message); }\n}\n",
    ),
    (
        "assert_eq_i64",
        "fn assert_eq_i64(actual: i64, expected: i64, message: &String) {\n    \
         if actual != expected {\n        \
         let detail = __nexa_test_strings::concat(message, &\": expected \");\n        \
         let detail = __nexa_test_strings::concat(&detail, &__nexa_test_strings::to_string(expected));\n        \
         let detail = __nexa_test_strings::concat(&detail, &\", got \");\n        \
         let detail = __nexa_test_strings::concat(&detail, &__nexa_test_strings::to_string(actual));\n        \
         __nexa_test_core::panic(&detail);\n    }\n}\n",
    ),
    (
        "assert_ne_i64",
        "fn assert_ne_i64(actual: i64, unexpected: i64, message: &String) {\n    \
         if actual == unexpected {\n        \
         let detail = __nexa_test_strings::concat(message, &\": both are \");\n        \
         let detail = __nexa_test_strings::concat(&detail, &__nexa_test_strings::to_string(actual));\n        \
         __nexa_test_core::panic(&detail);\n    }\n}\n",
    ),
    (
        "assert_eq_str",
        "fn assert_eq_str(actual: &String, expected: &String, message: &String) {\n    \
         if *actual != *expected {\n        \
         let detail = __nexa_test_strings::concat(message, &\": expected \\\"\");\n        \
         let detail = __nexa_test_strings::concat(&detail, expected);\n        \
         let detail = __nexa_test_strings::concat(&detail, &\"\\\", got \\\"\");\n        \
         let detail = __nexa_test_strings::concat(&detail, actual);\n        \
         let detail = __nexa_test_strings::concat(&detail, &\"\\\"\");\n        \
         __nexa_test_core::panic(&detail);\n    }\n}\n",
    ),
];

/// Harness source for one `#[test]` function: the file, aliased
/// std imports for the helpers (aliases cannot collide with the
/// file's own imports), the helpers the file does not define, and
/// a generated `main` calling the test.
fn test_harness(
    source: &str,
    defined_fns: &[String],
    test_name: &str,
    returns_code: bool,
) -> String {
    let mut harness = String::from(source);
    harness.push_str(
        "\nuse std::core as __nexa_test_core;\nuse std::strings as __nexa_test_strings;\n",
    );
    for (name, body) in TEST_HELPERS {
        if !defined_fns.iter().any(|defined| defined == name) {
            harness.push_str(body);
        }
    }
    if returns_code {
        let _ = write!(
            harness,
            "fn main() -> i32 {{\n    return {test_name}();\n}}\n"
        );
    } else {
        let _ = write!(
            harness,
            "fn main() -> i32 {{\n    {test_name}();\n    return 0;\n}}\n"
        );
    }
    harness
}

fn test_file_outcomes(path: &Path, roots: &[ModuleRoot], filter: Option<&str>) -> Vec<TestOutcome> {
    let stem = path
        .file_stem()
        .map_or_else(|| "test".to_owned(), |n| n.to_string_lossy().into_owned());
    let fail = |name: String, detail: String| TestOutcome {
        name,
        failure: Some(detail),
    };
    let matches_filter = |name: &str| filter.map_or(true, |filter| name.contains(filter));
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
    let mut defined_fns = Vec::new();
    let mut has_main = false;
    for item in &parsed.program.items {
        if let nexa_parser::ast::ItemKind::Fn(decl) = &item.kind {
            defined_fns.push(decl.name.name.clone());
            if decl.name.name == "main" {
                has_main = true;
            }
            if item.attributes.iter().any(|attr| attr.name.name == "test") {
                test_fns.push((decl, item));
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
        if !matches_filter(&stem) {
            return Vec::new();
        }
        return vec![match run_test_source(&display, &source, entry_dir, roots) {
            TestRun::Exited { code: 0, .. } => TestOutcome {
                name: stem,
                failure: None,
            },
            TestRun::Exited { stdout, code } => fail(
                stem,
                format!("main exited with code {code}\nstdout:\n{stdout}"),
            ),
            TestRun::CompileError(detail) | TestRun::RuntimeError(detail) => fail(stem, detail),
        }];
    }
    test_fns
        .iter()
        .filter(|(decl, _)| matches_filter(&format!("{stem}::{}", decl.name.name)))
        .map(|(decl, item)| {
            run_one_test_fn(
                &format!("{stem}::{}", decl.name.name),
                decl,
                item,
                &source,
                &defined_fns,
                &display,
                entry_dir,
                roots,
            )
        })
        .collect()
}

/// Run one `#[test]` function in its generated harness and judge
/// the outcome, honoring `#[should_panic]` / `expected = "..."`.
#[allow(clippy::too_many_arguments)] // one test's full context, no natural grouping
fn run_one_test_fn(
    name: &str,
    decl: &nexa_parser::ast::FnDecl,
    item: &nexa_parser::ast::Item,
    source: &str,
    defined_fns: &[String],
    display: &str,
    entry_dir: &Path,
    roots: &[ModuleRoot],
) -> TestOutcome {
    let name = name.to_owned();
    let fail = |name: String, detail: String| TestOutcome {
        name,
        failure: Some(detail),
    };
    if !decl.params.is_empty() {
        return fail(name, "#[test] functions must take no arguments".to_owned());
    }
    let should_panic = item
        .attributes
        .iter()
        .find(|attr| attr.name.name == "should_panic");
    let expected = should_panic.and_then(|attr| attr.value_of("expected"));
    let harness = test_harness(
        source,
        defined_fns,
        &decl.name.name,
        decl.return_type.is_some(),
    );
    match run_test_source(display, &harness, entry_dir, roots) {
        TestRun::Exited { code: 0, .. } if should_panic.is_some() => fail(
            name,
            "test did not panic, but #[should_panic] requires a panic".to_owned(),
        ),
        TestRun::Exited { code: 0, .. } => TestOutcome {
            name,
            failure: None,
        },
        TestRun::Exited { stdout, code } => {
            fail(name, format!("exited with code {code}\nstdout:\n{stdout}"))
        }
        TestRun::RuntimeError(detail) if should_panic.is_some() => match expected {
            Some(text) if !detail.contains(text) => fail(
                name,
                format!(
                    "panicked, but the message does not contain \
                     #[should_panic(expected = \"{text}\")]:\n{detail}"
                ),
            ),
            _ => TestOutcome {
                name,
                failure: None,
            },
        },
        TestRun::CompileError(detail) | TestRun::RuntimeError(detail) => fail(name, detail),
    }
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
    let opts = match parse_opts(args, &["filter"]) {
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
        for outcome in test_file_outcomes(file, &roots, opts.filter.as_deref()) {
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
    if passed == 0 && failures.is_empty() {
        match &opts.filter {
            Some(filter) => eprintln!("error: no tests matched --filter \"{filter}\""),
            None => eprintln!("error: no tests found"),
        }
        return 1;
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
// publish / search / install (NPMX local index + hosted registry)
// ---------------------------------------------------------------------

/// The hosted registry URL for publish/search/add, when the
/// command should talk to a hosted registry instead of the local
/// index: `--registry` wins; else `[registry] url` in the manifest
/// when no `[registry] index` is configured. (`install` and
/// `search` additionally accept `NEXA_REGISTRY` on its own.)
fn hosted_url_for(opts: &Opts, manifest: Option<&nexa_npmx::Manifest>) -> Option<String> {
    if opts.index.is_some() {
        return None;
    }
    if opts.registry.is_some() {
        return nexa_npmx::registry_url(
            opts.registry.as_deref(),
            manifest.and_then(|m| m.registry_url.as_deref()),
        );
    }
    let manifest = manifest?;
    if manifest.registry_url.is_some() && manifest.registry_index.is_none() {
        return nexa_npmx::registry_url(None, manifest.registry_url.as_deref());
    }
    None
}

/// `nexac publish --registry <url>`: upload to the hosted registry.
fn publish_hosted_cli(dir: &Path, url: &str, opts: &Opts) -> i32 {
    let token = nexa_npmx::registry_token();
    match nexa_npmx::publish_hosted(dir, url, token.as_deref(), opts.force, opts.dry_run) {
        Ok(published) => {
            for warning in &published.warnings {
                eprintln!("{warning}");
            }
            if published.dry_run {
                println!(
                    "dry run: would publish {} {} to {}",
                    published.name, published.version, published.registry_url
                );
            } else {
                println!(
                    "{} {} {} to {}",
                    if published.replaced {
                        "republished"
                    } else {
                        "published"
                    },
                    published.name,
                    published.version,
                    published.registry_url
                );
            }
            println!("checksum: {}", published.checksum);
            0
        }
        Err(error) => package_error(&error),
    }
}

fn cmd_publish(args: &[String]) -> i32 {
    let opts = match parse_opts(args, &["index", "registry", "force", "dry-run"]) {
        Ok(opts) => opts,
        Err(message) => return usage_error("publish", &message),
    };
    if opts.positional.len() > 1 {
        return usage_error("publish", "expected at most one package directory");
    }
    if opts.index.is_some() && opts.registry.is_some() {
        return usage_error(
            "publish",
            "--index (local registry) and --registry (hosted registry) are mutually exclusive",
        );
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
    if !dir.is_dir() {
        eprintln!("error: {} does not exist", dir.display());
        return 1;
    }
    let manifest = nexa_npmx::load_root_manifest(&dir).ok();
    if let Some(url) = hosted_url_for(&opts, manifest.as_ref()) {
        return publish_hosted_cli(&dir, &url, &opts);
    }
    let options = nexa_npmx::PublishOptions {
        index: opts.index.clone(),
        force: opts.force,
        dry_run: opts.dry_run,
    };
    match nexa_npmx::publish_package(&dir, &cwd(), &options) {
        Ok(published) => {
            for warning in &published.warnings {
                eprintln!("{warning}");
            }
            if opts.dry_run {
                println!(
                    "dry run: would publish {} {} to {}",
                    published.name,
                    published.version,
                    published.index_path.display()
                );
                println!(
                    "package sources would be copied to {}",
                    published.package_dir.display()
                );
                print!("{}", published.entry_text);
            } else {
                println!(
                    "{} {} {} to {}",
                    if published.replaced {
                        "republished"
                    } else {
                        "published"
                    },
                    published.name,
                    published.version,
                    published.index_path.display()
                );
                println!("package: {}", published.package_dir.display());
                if let Some(commit) = &published.commit {
                    println!("commit: {commit}");
                }
                println!("checksum: {}", published.checksum);
            }
            0
        }
        Err(error) => package_error(&error),
    }
}

/// `nexac search --registry <url>`: same listing shape as the
/// local index search.
fn search_hosted(url: &str, query: Option<&str>) -> i32 {
    let entries = match nexa_npmx::search_hosted(url, query.unwrap_or("")) {
        Ok(entries) => entries,
        Err(error) => return package_error(&error),
    };
    if entries.is_empty() {
        match query {
            Some(query) => eprintln!("no packages matching \"{query}\" in {url}"),
            None => eprintln!("no packages listed in {url}"),
        }
        return 1;
    }
    let mut by_name: std::collections::BTreeMap<&str, Vec<&nexa_npmx::HostedEntry>> =
        std::collections::BTreeMap::new();
    for entry in &entries {
        by_name.entry(&entry.name).or_default().push(entry);
    }
    for (name, mut versions) in by_name {
        versions.sort_by_key(|entry| std::cmp::Reverse(entry.version));
        println!("{name}");
        for (position, entry) in versions.iter().enumerate() {
            let latest = if position == 0 { " (latest)" } else { "" };
            let deps = if entry.dependencies.is_empty() {
                String::new()
            } else {
                format!(
                    " — depends on {}",
                    entry
                        .dependencies
                        .iter()
                        .map(|dep| format!("{} {}", dep.name, dep.constraint.raw))
                        .collect::<Vec<_>>()
                        .join(", ")
                )
            };
            println!("  {}{latest}{deps}", entry.version);
            println!("    checksum: {}", entry.checksum);
        }
    }
    0
}

fn cmd_search(args: &[String]) -> i32 {
    let opts = match parse_opts(args, &["index", "registry"]) {
        Ok(opts) => opts,
        Err(message) => return usage_error("search", &message),
    };
    if opts.positional.len() > 1 {
        return usage_error("search", "expected at most one query");
    }
    if opts.index.is_some() && opts.registry.is_some() {
        return usage_error(
            "search",
            "--index (local registry) and --registry (hosted registry) are mutually exclusive",
        );
    }
    let dir = cwd();
    let manifest = nexa_npmx::load_root_manifest(&dir).ok();
    let manifest_index = manifest
        .as_ref()
        .and_then(|manifest| manifest.registry_index.clone());
    let options = nexa_npmx::ResolveOptions {
        index: opts.index.clone(),
        ..nexa_npmx::ResolveOptions::default()
    };
    let location = nexa_npmx::registry::index_location(&dir, manifest_index.as_deref(), &options);
    // Hosted when --registry/[registry] url says so, or when no
    // local index is configured but NEXA_REGISTRY is.
    let hosted = hosted_url_for(&opts, manifest.as_ref()).or_else(|| {
        if location.is_none() && opts.index.is_none() {
            nexa_npmx::registry_url(
                None,
                manifest
                    .as_ref()
                    .and_then(|manifest| manifest.registry_url.as_deref()),
            )
        } else {
            None
        }
    });
    if let Some(url) = hosted {
        return search_hosted(&url, opts.positional.first().map(String::as_str));
    }
    let Some(location) = location else {
        eprintln!(
            "error[NX0905]: no registry is configured — pass --registry <url> for a \
             hosted registry (or set NEXA_REGISTRY, or add [registry] url to \
             nexa.toml), or --index <path|file://...> for a local index (or set \
             NEXA_INDEX, add [registry] index = \"nexa-index.toml\", or place a \
             nexa-index.toml in the current directory; see docs/npmx.md and \
             docs/registry-deploy.md)"
        );
        return 1;
    };
    let index = match nexa_npmx::registry::load_index(&location, &dir) {
        Ok(index) => index,
        Err(error) => return package_error(&error),
    };
    let query = opts.positional.first().map(|q| q.to_lowercase());
    let mut by_name: std::collections::BTreeMap<&str, Vec<&nexa_npmx::IndexEntry>> =
        std::collections::BTreeMap::new();
    for entry in &index.entries {
        if query
            .as_ref()
            .map_or(true, |query| entry.name.to_lowercase().contains(query))
        {
            by_name.entry(&entry.name).or_default().push(entry);
        }
    }
    if by_name.is_empty() {
        match &opts.positional.first() {
            Some(query) => {
                eprintln!("no packages matching \"{query}\" in {}", index.source);
            }
            None => eprintln!("no packages listed in {}", index.source),
        }
        return 1;
    }
    for (name, mut entries) in by_name {
        entries.sort_by_key(|entry| std::cmp::Reverse(entry.version));
        println!("{name}");
        for (position, entry) in entries.iter().enumerate() {
            let latest = if position == 0 { " (latest)" } else { "" };
            let deps = if entry.dependencies.is_empty() {
                String::new()
            } else {
                format!(
                    " — depends on {}",
                    entry
                        .dependencies
                        .iter()
                        .map(|dep| format!("{} {}", dep.name, dep.constraint.raw))
                        .collect::<Vec<_>>()
                        .join(", ")
                )
            };
            println!("  {}{latest}{deps}", entry.version);
        }
    }
    0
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

/// Parse `pkg[@constraint]` for `nexac add`: package name, the
/// constraint as written, the parsed constraint, and the constraint
/// text to pin in `nexa.toml`. A bare full version means exactly
/// that version; anything else is a constraint as written.
struct AddSpec {
    name: String,
    constraint_text: Option<String>,
    constraint: Option<nexa_npmx::Constraint>,
    written_constraint: Option<String>,
}

fn parse_add_spec(spec: &str) -> Result<AddSpec, String> {
    let (name, constraint_text) = match spec.rsplit_once('@') {
        Some((name, constraint)) if !name.is_empty() && !constraint.is_empty() => {
            (name.to_owned(), Some(constraint.to_owned()))
        }
        _ => (spec.to_owned(), None),
    };
    if !valid_package_name(&name) {
        return Err(format!(
            "invalid package name `{name}` (letters, digits, '-' and '_', starting with a letter)"
        ));
    }
    let (constraint, written) = match &constraint_text {
        Some(text) if nexa_npmx::Version::parse(text).is_ok() => {
            let constraint = nexa_npmx::Constraint::parse(&format!("={text}"))?;
            (Some(constraint), Some(format!("={text}")))
        }
        Some(text) => {
            let constraint = nexa_npmx::Constraint::parse(text)
                .map_err(|message| format!("invalid version constraint `{text}`: {message}"))?;
            (Some(constraint), Some(text.clone()))
        }
        None => (None, None),
    };
    Ok(AddSpec {
        name,
        constraint_text,
        constraint,
        written_constraint: written,
    })
}

/// Locate and load the registry index and select the entry for
/// `name`/`constraint`. Errors are reported and returned as an exit
/// code.
fn add_select_entry(
    dir: &Path,
    options: &nexa_npmx::ResolveOptions,
    manifest_index: Option<&str>,
    name: &str,
    constraint: Option<&nexa_npmx::Constraint>,
    constraint_text: Option<&str>,
) -> Result<(nexa_npmx::Index, nexa_npmx::IndexEntry), i32> {
    let Some(location) = nexa_npmx::registry::index_location(dir, manifest_index, options) else {
        eprintln!(
            "error[NX0905]: no registry is configured — pass --registry <url> \
             for a hosted registry (or set [registry] url in nexa.toml), or \
             --index <path|file://...> for a local index (or set NEXA_INDEX, \
             add [registry] index = \"nexa-index.toml\", or place a \
             nexa-index.toml in the project root; see docs/npmx.md)"
        );
        return Err(1);
    };
    let index =
        nexa_npmx::registry::load_index(&location, dir).map_err(|error| package_error(&error))?;
    // The solver picks the version: highest matching the
    // constraint whose own registry dependencies (index metadata)
    // can also be satisfied. `select` first, only to keep the
    // precise NX0905 diagnostics for unlisted/no-match packages.
    if index.select(name, constraint).is_some() {
        let requirement = nexa_npmx::Requirement::new(
            "nexac add",
            name,
            constraint
                .cloned()
                .unwrap_or_else(nexa_npmx::Constraint::any),
        );
        match nexa_npmx::solve_versions(&index, &[requirement]) {
            Ok(solved) => {
                let version = solved[name];
                let entry = index
                    .entries
                    .iter()
                    .find(|entry| entry.name == name && entry.version == version)
                    .expect("solver picked a listed version")
                    .clone();
                return Ok((index, entry));
            }
            Err(error) => return Err(package_error(&error)),
        }
    }
    let Some(entry) = index.select(name, constraint).cloned() else {
        let available = index.versions_of(name);
        if available.is_empty() {
            eprintln!(
                "error[NX0905]: package `{name}` is not listed in {}",
                index.source
            );
        } else {
            eprintln!(
                "error[NX0905]: no version of `{name}` in {} matches \"{}\" (listed: {})",
                index.source,
                constraint_text.unwrap_or("*"),
                available
                    .iter()
                    .map(ToString::to_string)
                    .collect::<Vec<_>>()
                    .join(", ")
            );
        }
        return Err(1);
    };
    Ok((index, entry))
}

/// Clone the selected index entry into the cache and verify it:
/// sources must hash to the index checksum and the package must
/// declare the name/version the index claims. Errors are reported
/// and returned as an exit code; `nexa.toml` is not touched.
fn add_checkout_and_verify(
    dir: &Path,
    options: &nexa_npmx::ResolveOptions,
    index: &nexa_npmx::Index,
    name: &str,
    entry: &nexa_npmx::IndexEntry,
    clone_url: &str,
) -> Result<nexa_npmx::registry::GitCheckout, i32> {
    let cache = nexa_npmx::registry::cache_dir(dir, options);
    let checkout =
        nexa_npmx::registry::ensure_git_checkout(name, clone_url, entry.rev.as_deref(), &cache)
            .map_err(|error| package_error(&error))?;
    match nexa_npmx::lock::package_checksum(&checkout.dir) {
        Ok(checksum) if checksum == entry.checksum => {}
        Ok(checksum) => {
            eprintln!(
                "error[NX0911]: checksum mismatch for `{name}` {}: index {} records \
                 {} but the checked-out sources hash to {checksum}; refusing to add",
                entry.version, index.source, entry.checksum
            );
            return Err(1);
        }
        Err(error) => return Err(package_error(&error)),
    }
    match nexa_npmx::manifest::load_manifest(&checkout.dir) {
        Ok(package_manifest)
            if package_manifest.name.as_deref() == Some(name)
                && package_manifest.version.as_deref()
                    == Some(entry.version.to_string().as_str()) =>
        {
            Ok(checkout)
        }
        Ok(package_manifest) => {
            eprintln!(
                "error[NX0909]: registry index lists `{name}` {} but {} declares \
                 name {:?} version {:?}; the index entry is stale or points at \
                 the wrong revision",
                entry.version, entry.git, package_manifest.name, package_manifest.version
            );
            Err(1)
        }
        Err(message) => {
            eprintln!("error[NX0902]: {message}");
            Err(1)
        }
    }
}

/// `nexac add <pkg>[@constraint] [--index <path|file://...>]`: resolve
/// a package through the local registry index, clone + verify it,
/// pin it in `nexa.toml` as a git dependency with exact commit and
/// checksum, then resolve the whole project and rewrite `nexa.lock`.
/// Any failure after the manifest edit rolls `nexa.toml` back.
/// The constraint written to `nexa.toml` when the user gave none:
/// caret on the highest non-zero version component.
fn default_written_constraint(version: nexa_npmx::Version) -> String {
    if version.major > 0 {
        format!("^{}.{}", version.major, version.minor)
    } else if version.minor > 0 {
        format!("^0.{}", version.minor)
    } else {
        format!("^{version}")
    }
}

/// Shared by `nexac install` and `nexac add --registry <url>`.
fn run_install(dir: &Path, spec: &AddSpec, url: &str, force: bool) -> i32 {
    match nexa_npmx::install_hosted(
        dir,
        &spec.name,
        spec.constraint.as_ref(),
        spec.written_constraint.as_deref(),
        url,
        force,
    ) {
        Ok(installed) => {
            for warning in &installed.warnings {
                eprintln!("{warning}");
            }
            for (position, package) in installed.packages.iter().enumerate() {
                println!(
                    "{} {} {} from {}",
                    if position == 0 {
                        "installed"
                    } else {
                        "installed (dependency)"
                    },
                    package.name,
                    package.version,
                    installed.registry_url
                );
                println!("  vendor: {}", package.dir.display());
                println!("  checksum: {}", package.checksum);
                if package.rewritten {
                    println!(
                        "  note: its registry dependencies were rewritten to \
                         sibling vendor/ paths, so the lockfile checksum \
                         differs from the published one above"
                    );
                }
            }
            if installed.registry_url_recorded {
                println!(
                    "recorded [registry] url = \"{}\" in nexa.toml",
                    installed.registry_url
                );
            }
            println!("wrote {}", dir.join("nexa.lock").display());
            0
        }
        Err(error) => package_error(&error),
    }
}

/// `nexac install <pkg>[@constraint] [--registry <url>] [--force]`:
/// install from a hosted registry into `vendor/` (see
/// `nexa_npmx::install_hosted`).
fn cmd_install(args: &[String]) -> i32 {
    let opts = match parse_opts(args, &["registry", "force"]) {
        Ok(opts) => opts,
        Err(message) => return usage_error("install", &message),
    };
    if opts.positional.len() != 1 {
        return usage_error(
            "install",
            "expected exactly one package, e.g. `nexac install mathlib@^1.2`",
        );
    }
    let spec = match parse_add_spec(&opts.positional[0]) {
        Ok(parsed) => parsed,
        Err(message) => return usage_error("install", &message),
    };
    let dir = cwd();
    let manifest = match nexa_npmx::load_root_manifest(&dir) {
        Ok(manifest) => manifest,
        Err(error) => return package_error(&error),
    };
    let Some(url) =
        nexa_npmx::registry_url(opts.registry.as_deref(), manifest.registry_url.as_deref())
    else {
        eprintln!(
            "error[NX0905]: no hosted registry is configured — pass \
             --registry <url>, set NEXA_REGISTRY, or add [registry] \
             url = \"https://registry.example.com\" to nexa.toml \
             (for a local index, use `nexac add --index <path>`; \
             see docs/registry-deploy.md)"
        );
        return 1;
    };
    run_install(&dir, &spec, &url, opts.force)
}

#[allow(clippy::too_many_lines)] // local-index add: select, clone, pin, lock
fn cmd_add(args: &[String]) -> i32 {
    let opts = match parse_opts(args, &["index", "registry", "force"]) {
        Ok(opts) => opts,
        Err(message) => return usage_error("add", &message),
    };
    if opts.positional.len() != 1 {
        return usage_error(
            "add",
            "expected exactly one package, e.g. `nexac add mathlib@^1.2`",
        );
    }
    if opts.index.is_some() && opts.registry.is_some() {
        return usage_error(
            "add",
            "--index (local registry) and --registry (hosted registry) are mutually exclusive",
        );
    }
    let spec = match parse_add_spec(&opts.positional[0]) {
        Ok(parsed) => parsed,
        Err(message) => return usage_error("add", &message),
    };
    let AddSpec {
        name,
        constraint_text,
        constraint,
        written_constraint,
    } = &spec;

    let dir = cwd();
    let manifest = match nexa_npmx::load_root_manifest(&dir) {
        Ok(manifest) => manifest,
        Err(error) => return package_error(&error),
    };
    // Hosted registry: `add --registry <url>`, or [registry] url
    // with no local index configured, installs like `nexac install`.
    if let Some(url) = hosted_url_for(&opts, Some(&manifest)) {
        return run_install(&dir, &spec, &url, opts.force);
    }
    if opts.force {
        return usage_error(
            "add",
            "--force only applies with --registry (hosted install);              local-index add always replaces the pinned entry",
        );
    }
    let options = nexa_npmx::ResolveOptions {
        index: opts.index.clone(),
        ..nexa_npmx::ResolveOptions::default()
    };
    let (index, entry) = match add_select_entry(
        &dir,
        &options,
        manifest.registry_index.as_deref(),
        name,
        constraint.as_ref(),
        constraint_text.as_deref(),
    ) {
        Ok(pair) => pair,
        Err(code) => return code,
    };

    // Clone and verify before touching nexa.toml. A relative
    // local-path git entry resolves against the index directory,
    // and the resolved URL is what gets pinned in nexa.toml.
    let clone_url = nexa_npmx::registry::resolve_local_git_url(
        &entry.git,
        if index.dir.as_os_str().is_empty() {
            &dir
        } else {
            &index.dir
        },
    );
    let checkout = match add_checkout_and_verify(&dir, &options, &index, name, &entry, &clone_url) {
        Ok(checkout) => checkout,
        Err(code) => return code,
    };

    let written_constraint = written_constraint
        .clone()
        .unwrap_or_else(|| default_written_constraint(entry.version));
    let entry_line = nexa_npmx::registry::render_git_dependency(
        name,
        &clone_url,
        &checkout.commit,
        &written_constraint,
        &entry.checksum,
    );
    let manifest_path = dir.join("nexa.toml");
    let original = match std::fs::read_to_string(&manifest_path) {
        Ok(text) => text,
        Err(e) => {
            eprintln!("error: cannot read {}: {e}", manifest_path.display());
            return 1;
        }
    };
    let (updated, replaced) = nexa_npmx::registry::upsert_dependency(&original, name, &entry_line);
    if let Err(e) = std::fs::write(&manifest_path, &updated) {
        eprintln!("error: cannot write {}: {e}", manifest_path.display());
        return 1;
    }
    // Resolve the whole project (transitive deps included) and
    // re-lock; roll the manifest back on any failure.
    let resolved = nexa_npmx::load_root_manifest(&dir)
        .and_then(|manifest| nexa_npmx::resolve_with_manifest_options(&dir, &manifest, &options));
    let resolution = match resolved {
        Ok(resolution) => resolution,
        Err(error) => {
            let _ = std::fs::write(&manifest_path, &original);
            return package_error(&error);
        }
    };
    for warning in &resolution.warnings {
        eprintln!("{warning}");
    }
    if let Err(error) = nexa_npmx::update_lock(&dir, &resolution) {
        let _ = std::fs::write(&manifest_path, &original);
        return package_error(&error);
    }
    println!(
        "{} {name} {} (git+{}#{})",
        if replaced { "updated" } else { "added" },
        entry.version,
        clone_url,
        checkout.commit
    );
    println!("wrote {}", dir.join("nexa.lock").display());
    0
}

// ---------------------------------------------------------------------
// debug
// ---------------------------------------------------------------------

/// Per-bytecode-function debug info (names, source, local names)
/// from MIR, whose bodies are in the same order as the bytecode
/// functions and whose local slots match the VM's. Falls back to
/// nameless info when MIR is unavailable or shapes disagree.
fn debug_function_infos(
    loaded: &LoadedProgram,
    module: &nexa_bytecode::Module,
    mir: Option<&nexa_mir::Program>,
) -> Vec<crate::debug::FunctionInfo> {
    let entry_source = loaded
        .files
        .first()
        .map_or_else(String::new, |file| file.source.text().to_owned());
    let file_for_span = |span_start: u32| {
        loaded
            .files
            .iter()
            .rev()
            .find(|file| {
                span_start >= file.base
                    && u64::from(span_start)
                        <= u64::from(file.base) + file.source.text().len() as u64
            })
            .or_else(|| loaded.files.first())
    };
    let basename = |display: &str| {
        display
            .rsplit(['/', '\\'])
            .next()
            .unwrap_or(display)
            .to_owned()
    };
    module
        .functions
        .iter()
        .enumerate()
        .map(|(index, function)| {
            let body = mir.and_then(|mir| mir.functions.get(index));
            match body {
                Some(body) if body.name == function.name => {
                    let file = file_for_span(body.span.start);
                    let locals = body
                        .locals
                        .iter()
                        .map(|local| {
                            let name = local.name.as_ref()?;
                            if name.starts_with('$') {
                                return None;
                            }
                            let line = file_for_span(local.span.start).map_or(1, |file| {
                                file.source
                                    .line_col(local.span.start.saturating_sub(file.base))
                                    .0
                            });
                            Some((name.clone(), line, local.kind == nexa_mir::LocalKind::Param))
                        })
                        .collect();
                    crate::debug::FunctionInfo {
                        name: function.name.clone(),
                        file: file.map_or_else(
                            || "main.nx".to_owned(),
                            |file| basename(&file.display_name),
                        ),
                        source: file.map_or_else(
                            || entry_source.clone(),
                            |file| file.source.text().to_owned(),
                        ),
                        decl_line: file.map_or(0, |file| {
                            file.source
                                .line_col(body.span.start.saturating_sub(file.base))
                                .0
                        }),
                        locals,
                    }
                }
                _ => crate::debug::FunctionInfo {
                    name: function.name.clone(),
                    file: "main.nx".to_owned(),
                    source: entry_source.clone(),
                    decl_line: 0,
                    locals: Vec::new(),
                },
            }
        })
        .collect()
}

fn cmd_debug(args: &[String]) -> i32 {
    let opts = match parse_opts(args, &[]) {
        Ok(opts) => opts,
        Err(message) => return usage_error("debug", &message),
    };
    let resolved = match resolve_positional("debug", &opts) {
        Ok(resolved) => resolved,
        Err(code) => return code,
    };
    if let Err(code) = reject_library(&resolved, "debug") {
        return code;
    }
    let prepared = match prepare(&resolved) {
        Ok(prepared) => prepared,
        Err(code) => return code,
    };
    let loaded = load(&resolved, &prepared);
    let check = nexa_driver::check(&loaded);
    if check.has_errors() {
        print_diagnostics(&loaded, &check.diagnostics);
        return 1;
    }
    let module = match nexa_driver::compile_to_bytecode(&loaded) {
        Ok(module) => module,
        Err(diagnostics) => {
            print_diagnostics(&loaded, &diagnostics);
            return 1;
        }
    };
    let infos = debug_function_infos(&loaded, &module, check.mir.as_ref());
    let stdin = std::io::stdin();
    let interactive = std::io::IsTerminal::is_terminal(&stdin);
    let mut debugger =
        crate::debug::Debugger::new(infos, stdin.lock(), std::io::stdout(), interactive);
    let config = VmConfig {
        args: opts.program_args.clone(),
        // Stdin belongs to the debugger REPL; the program sees EOF.
        stdin: Some(Vec::new()),
        ..VmConfig::default()
    };
    let result = {
        let mut hook = |location: &nexa_vm::DebugLocation,
                        inspect: &dyn Fn() -> nexa_vm::DebugSnapshot| {
            debugger.on_instruction(location, inspect)
        };
        nexa_vm::run_module_debug(&module, config, &mut hook)
    };
    let printed_stdout = debugger.printed_stdout();
    let printed_stderr = debugger.printed_stderr();
    let quit = debugger.quit();
    drop(debugger);
    let print_rest = |stdout: &str, stderr: &str| {
        if stdout.len() > printed_stdout {
            print!("{}", &stdout[printed_stdout..]);
        }
        if stderr.len() > printed_stderr {
            eprint!("{}", &stderr[printed_stderr..]);
        }
        let _ = std::io::stdout().flush();
    };
    match result {
        Ok(output) => {
            print_rest(&output.stdout, &output.stderr);
            output.exit_code
        }
        Err(VmError::Runtime(error)) if quit && error.code == "NX0605" => {
            print_rest(&error.stdout, &error.stderr);
            0
        }
        Err(VmError::Runtime(error)) => {
            print_rest(&error.stdout, &error.stderr);
            eprintln!("{error}");
            1
        }
        Err(VmError::Diagnostics(diagnostics)) => {
            print_diagnostics(&loaded, &diagnostics);
            1
        }
    }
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

/// `//!` module documentation lines at the top of a file (before
/// the `module` declaration).
fn module_doc_lines(source: &str) -> Vec<String> {
    let mut docs = Vec::new();
    for line in source.lines() {
        let trimmed = line.trim_start();
        if let Some(rest) = trimmed.strip_prefix("//!") {
            docs.push(rest.strip_prefix(' ').unwrap_or(rest).to_owned());
        } else if trimmed.starts_with("module ")
            || trimmed.starts_with("module\t")
            || (!trimmed.is_empty() && !docs.is_empty())
        {
            // The module declaration, or the first real item after
            // the module docs: stop, so a stray //! later in the
            // file is not module documentation.
            break;
        }
    }
    docs
}

/// Markdown section for one file, plus its module name (for
/// `--out-dir` page naming/linking).
fn doc_for_file(path: &Path) -> Result<(String, String), String> {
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
    let module_docs = module_doc_lines(&source);
    if !module_docs.is_empty() {
        for line in &module_docs {
            out.push_str(line);
            out.push('\n');
        }
        out.push('\n');
    }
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
    Ok((parsed.program.module.name.clone(), out))
}

fn cmd_doc(args: &[String]) -> i32 {
    let opts = match parse_opts(args, &["output", "out-dir"]) {
        Ok(opts) => opts,
        Err(message) => return usage_error("doc", &message),
    };
    if opts.output.is_some() && opts.out_dir.is_some() {
        return usage_error("doc", "-o and --out-dir are mutually exclusive");
    }
    let resolved = match resolve_positional("doc", &opts) {
        Ok(resolved) => resolved,
        Err(code) => return code,
    };
    let files = match &resolved.project_dir {
        Some(dir) => collect_nx_files(&dir.join("src")),
        None => vec![resolved.entry.clone()],
    };
    let mut sections: Vec<(String, String)> = Vec::new();
    for file in &files {
        match doc_for_file(file) {
            Ok(section) => sections.push(section),
            Err(detail) => {
                eprint!("{detail}");
                return 1;
            }
        }
    }
    if let Some(out_dir) = &opts.out_dir {
        return write_doc_dir(&resolved.name, &sections, out_dir);
    }
    let mut markdown = format!("# {} documentation\n\n", resolved.name);
    let _ = writeln!(
        markdown,
        "Generated by `nexac doc` (nexac {VERSION}) from `///` comments and public signatures.\n"
    );
    for (_, section) in &sections {
        markdown.push_str(section);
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

/// `--out-dir`: one page per module (`<module>.md`, deduplicated
/// with a numeric suffix) plus `index.md` linking them.
fn write_doc_dir(name: &str, sections: &[(String, String)], out_dir: &Path) -> i32 {
    if let Err(e) = std::fs::create_dir_all(out_dir) {
        eprintln!("error: cannot create {}: {e}", out_dir.display());
        return 1;
    }
    let mut used: Vec<String> = vec!["index".to_owned()];
    let mut index = format!("# {name} documentation\n\n");
    let _ = writeln!(
        index,
        "Generated by `nexac doc` (nexac {VERSION}) from `///` comments and public signatures.\n"
    );
    for (module, section) in sections {
        let mut page = module.clone();
        let mut suffix = 2;
        while used.contains(&page) {
            page = format!("{module}-{suffix}");
            suffix += 1;
        }
        used.push(page.clone());
        let _ = writeln!(index, "- [module {module}]({page}.md)");
        let path = out_dir.join(format!("{page}.md"));
        let text = format!("# {name} documentation\n\n{section}");
        if let Err(e) = std::fs::write(&path, text) {
            eprintln!("error: cannot write {}: {e}", path.display());
            return 1;
        }
        eprintln!("wrote {}", path.display());
    }
    let index_path = out_dir.join("index.md");
    match std::fs::write(&index_path, index) {
        Ok(()) => {
            eprintln!("wrote {}", index_path.display());
            0
        }
        Err(e) => {
            eprintln!("error: cannot write {}: {e}", index_path.display());
            1
        }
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
    rejected with NX0401. Blocking std::io/std::networking/std::http calls
    block the whole VM.

native
    LLVM IR compiled and linked with clang into an executable.
    Windows uses the Win32 runtime shim (SRWLOCK/condition
    variables/CreateThread/Winsock2); it is syntax-checked but
    not yet verified on a real Windows machine, and repr(C)
    struct-by-value FFI is NX0501 there (Win64 ABI classification
    not implemented; scalar/pointer FFI works).
    FFI to C directly and to C++/Rust through C ABI bridges, OS
    threads for tasks, real stdin/stdout/argv. Resource contracts:
    timeout watchdog; memory via setrlimit (Linux) or a job-object
    process memory limit (Windows); cpu declared but not pinned. Integer overflow wraps; strings are
    NUL-terminated (embedded NUL truncates); native strings and
    vectors (including nested aggregates, queued channel elements
    and un-awaited task results) are freed at scope exit/drop, but
    values live across a panic are not dropped. Aggregate (struct/enum/
    vector/tuple/array) equality is NX0501; match instead.

both
    Enums, Option/Result and `?`, the full stdlib (std::core,
    strings, collections, io, filesystem, math, time, concurrency,
    networking, json, http, crypto, datetime, base64, regex, csv,
    xml, web, gui), multi-module programs, ownership
    checking. f-string interpolation and match guards run on both.
    Generics are monomorphized per concrete instantiation on both
    targets; stdlib comparisons/Vector helpers use concrete types
    (Vector<i64>, ...; core Option helpers are generic), and native
    Vector<T> supports only
    i64/String elements (NX0501 otherwise).
"
    );
    0
}

fn cmd_lsp(args: &[String]) -> i32 {
    for arg in args {
        if arg != "--stdio" {
            let message = match did_you_mean(arg, &["--stdio", "--help"]) {
                Some(suggestion) => {
                    format!("unknown option `{arg}` (did you mean `{suggestion}`?)")
                }
                None => format!("unknown option `{arg}` (supported: --stdio)"),
            };
            return usage_error("lsp", &message);
        }
    }
    crate::lsp::run_stdio()
}
