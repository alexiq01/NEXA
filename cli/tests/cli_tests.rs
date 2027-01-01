//! Milestone 9 Stage 2: integration tests driving the real
//! `nexac` / `nexa` binaries in temp directories.

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};

static COUNTER: AtomicU64 = AtomicU64::new(0);

fn temp_dir(label: &str) -> PathBuf {
    let unique = COUNTER.fetch_add(1, Ordering::SeqCst);
    let dir =
        std::env::temp_dir().join(format!("nexa-cli-{label}-{}-{unique}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

struct Output {
    code: i32,
    stdout: String,
    stderr: String,
}

fn run_bin(bin: &str, dir: &Path, args: &[&str], stdin: &str) -> Output {
    let mut child = Command::new(bin)
        .args(args)
        .current_dir(dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn binary");
    child
        .stdin
        .take()
        .expect("stdin")
        .write_all(stdin.as_bytes())
        .expect("write stdin");
    let output = child.wait_with_output().expect("wait");
    Output {
        code: output.status.code().unwrap_or(-1),
        stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
    }
}

fn nexac(dir: &Path, args: &[&str]) -> Output {
    run_bin(env!("CARGO_BIN_EXE_nexac"), dir, args, "")
}

fn nexac_stdin(dir: &Path, args: &[&str], stdin: &str) -> Output {
    run_bin(env!("CARGO_BIN_EXE_nexac"), dir, args, stdin)
}

fn write(path: &Path, contents: &str) {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).expect("create parent");
    }
    std::fs::write(path, contents).expect("write file");
}

fn clang_available() -> bool {
    Command::new("clang")
        .arg("--version")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

const IO_PROGRAM: &str = "\
module main;

use std::io;

fn main() -> i32 {
    print(io::arg_count());
    print(io::arg(0));
    let name = io::read_line();
    io::println(&(\"hello, \" + name));
    return 0;
}
";

#[test]
fn init_check_build_run_vm() {
    let dir = temp_dir("init");
    let out = nexac(&dir, &["init", "demo"]);
    assert_eq!(out.code, 0, "stderr: {}", out.stderr);
    let project = dir.join("demo");
    assert!(project.join("nexa.toml").is_file());
    assert!(project.join("src/main.nx").is_file());
    assert!(project.join(".gitignore").is_file());
    let manifest = std::fs::read_to_string(project.join("nexa.toml")).expect("manifest");
    assert!(manifest.contains("name = \"demo\""), "{manifest}");
    assert!(manifest.contains("edition = \"1\""), "{manifest}");

    // Refusing to overwrite a non-empty directory.
    let out = nexac(&dir, &["init", "demo", "--path", "demo"]);
    assert_eq!(out.code, 1);
    assert!(out.stderr.contains("not empty"), "{}", out.stderr);

    let out = nexac(&project, &["check"]);
    assert_eq!(out.code, 0, "stderr: {}", out.stderr);

    let out = nexac(&project, &["build"]);
    assert_eq!(out.code, 0, "stderr: {}", out.stderr);
    let bytecode = project.join("target/demo.nxbc");
    assert!(bytecode.is_file(), "default vm output under target/");
    let bytes = std::fs::read(&bytecode).expect("read bytecode");
    assert!(bytes.len() > 8);

    let out = nexac(&project, &["run"]);
    assert_eq!(out.code, 0, "stderr: {}", out.stderr);
    assert_eq!(out.stdout, "Hello from demo!\n");
}

#[test]
#[cfg(not(windows))]
fn build_native_and_run() {
    if !clang_available() {
        eprintln!("skipping native test: clang unavailable");
        return;
    }
    let dir = temp_dir("native");
    write(&dir.join("io_main.nx"), IO_PROGRAM);
    let exe = dir.join("io_main_native");
    let out = nexac(
        &dir,
        &[
            "build",
            "--target",
            "native",
            "-o",
            exe.to_str().expect("utf8 path"),
            "io_main.nx",
        ],
    );
    assert_eq!(out.code, 0, "stderr: {}", out.stderr);
    assert!(exe.is_file());

    let out = run_bin(
        exe.to_str().expect("utf8 path"),
        &dir,
        &["one", "two"],
        "Yassin\n",
    );
    assert_eq!(out.code, 0, "stderr: {}", out.stderr);
    assert_eq!(out.stdout, "2\none\nhello, Yassin\n");

    // `nexac run --target native` builds and forwards args/stdin too.
    let out = nexac_stdin(
        &dir,
        &["run", "--target", "native", "io_main.nx", "--", "x"],
        "Zain\n",
    );
    assert_eq!(out.code, 0, "stderr: {}", out.stderr);
    assert_eq!(out.stdout, "1\nx\nhello, Zain\n");
}

#[test]
#[cfg(windows)]
fn native_target_on_windows_builds_and_runs() {
    // The native runtime has a Win32 shim (SRWLOCK/CONDITION_VARIABLE/
    // CreateThread/Winsock2), so the native target must build and run
    // on Windows instead of reporting NX0501. Skipped only when clang
    // is unavailable, like the POSIX native test.
    if !clang_available() {
        eprintln!("skipping native test: clang unavailable");
        return;
    }
    let dir = temp_dir("native-windows");
    write(&dir.join("io_main.nx"), IO_PROGRAM);
    let exe = dir.join("io_main_native.exe");
    let out = nexac(
        &dir,
        &[
            "build",
            "--target",
            "native",
            "-o",
            exe.to_str().expect("utf8 path"),
            "io_main.nx",
        ],
    );
    assert_eq!(out.code, 0, "stderr: {}", out.stderr);
    assert!(!out.stderr.contains("NX0501"), "stderr: {}", out.stderr);
    assert!(exe.is_file());
    let out = run_bin(
        exe.to_str().expect("utf8 path"),
        &dir,
        &["one", "two"],
        "Yassin\n",
    );
    assert_eq!(out.code, 0, "stderr: {}", out.stderr);
    assert_eq!(out.stdout, "2\none\nhello, Yassin\n");
}

#[test]
fn run_vm_forwards_args_and_stdin() {
    let dir = temp_dir("run-args");
    write(&dir.join("io_main.nx"), IO_PROGRAM);
    let out = nexac_stdin(&dir, &["run", "io_main.nx", "--", "one", "two"], "Yassin\n");
    assert_eq!(out.code, 0, "stderr: {}", out.stderr);
    assert_eq!(out.stdout, "2\none\nhello, Yassin\n");
}

#[test]
fn run_propagates_exit_code() {
    let dir = temp_dir("exit-code");
    write(
        &dir.join("three.nx"),
        "module main;\n\nfn main() -> i32 {\n    return 3;\n}\n",
    );
    let out = nexac(&dir, &["run", "three.nx"]);
    assert_eq!(out.code, 3);
}

#[test]
fn compile_emits_bytecode_and_ir() {
    let dir = temp_dir("compile");
    write(
        &dir.join("hello.nx"),
        "module main;\n\nfn main() -> i32 {\n    print(\"hi\");\n    return 0;\n}\n",
    );
    let out = nexac(&dir, &["compile", "hello.nx"]);
    assert_eq!(out.code, 0, "stderr: {}", out.stderr);
    assert!(dir.join("hello.nxbc").is_file());

    let out = nexac(&dir, &["compile", "--emit", "ir", "-o", "-", "hello.nx"]);
    assert_eq!(out.code, 0, "stderr: {}", out.stderr);
    assert!(out.stdout.contains("define"), "{}", out.stdout);

    let out = nexac(&dir, &["compile", "--emit=ir", "hello.nx"]);
    assert_eq!(out.code, 0, "stderr: {}", out.stderr);
    assert!(dir.join("hello.ll").is_file());
}

#[test]
fn fmt_is_idempotent_and_check_reports() {
    let dir = temp_dir("fmt");
    let file = dir.join("messy.nx");
    write(
        &file,
        "module main;\n// keep me\nfn main()->i32{let x=1+2;print(x);return 0;}\n",
    );
    let out = nexac(&dir, &["fmt", "--check", "messy.nx"]);
    assert_eq!(out.code, 1);
    assert!(out.stdout.contains("messy.nx"), "{}", out.stdout);
    // --check must not write.
    assert!(std::fs::read_to_string(&file)
        .expect("read")
        .contains("fn main()->i32"));

    let out = nexac(&dir, &["fmt", "messy.nx"]);
    assert_eq!(out.code, 0, "stderr: {}", out.stderr);
    let formatted = std::fs::read_to_string(&file).expect("read formatted");
    assert!(formatted.contains("// keep me"), "{formatted}");
    assert!(
        formatted.contains("fn main() -> i32 {\n    let x = 1 + 2;"),
        "{formatted}"
    );

    let out = nexac(&dir, &["fmt", "--check", "messy.nx"]);
    assert_eq!(out.code, 0, "stdout: {}", out.stdout);
    let out = nexac(&dir, &["fmt", "messy.nx"]);
    assert_eq!(out.code, 0);
    assert_eq!(
        std::fs::read_to_string(&file).expect("read again"),
        formatted,
        "formatting formatted output changes nothing"
    );
}

#[test]
fn formatter_handles_shipped_examples_and_stdlib() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("workspace root")
        .to_path_buf();
    let mut files = nexa_cli::project::collect_nx_files(&root.join("examples"));
    files.extend(nexa_cli::project::collect_nx_files(&root.join("std")));
    assert!(files.len() >= 20, "expected shipped .nx files: {files:?}");
    for file in &files {
        let source = std::fs::read_to_string(file).expect("read shipped file");
        let name = file.display().to_string();
        let once = nexa_cli::format::format_source(&name, &source)
            .unwrap_or_else(|d| panic!("{name} does not format: {d:?}"));
        let twice = nexa_cli::format::format_source(&name, &once)
            .unwrap_or_else(|d| panic!("formatted {name} does not parse: {d:?}"));
        assert_eq!(once, twice, "{name} formatting is not idempotent");
        // Every comment line survives (trimmed).
        for line in source.lines() {
            let trimmed = line.trim();
            if trimmed.starts_with("//") {
                assert!(
                    once.lines().any(|l| l.trim() == trimmed),
                    "{name} lost comment {trimmed:?}\n{once}"
                );
            }
        }
    }
}

#[test]
fn test_command_pass_and_fail() {
    let dir = temp_dir("test-cmd");
    let out = nexac(&dir, &["init", "demo"]);
    assert_eq!(out.code, 0, "stderr: {}", out.stderr);
    let project = dir.join("demo");
    write(
        &project.join("tests/math_test.nx"),
        "\
module math_test;

use std::core;

#[test]
fn addition_works() {
    core::assert(1 + 1 == 2, &\"math broke\");
}
",
    );
    write(
        &project.join("tests/main_test.nx"),
        "module main_test;\n\nfn main() -> i32 {\n    return 0;\n}\n",
    );
    let out = nexac(&project, &["test"]);
    assert_eq!(
        out.code, 0,
        "stdout: {}\nstderr: {}",
        out.stdout, out.stderr
    );
    assert!(
        out.stdout.contains("math_test::addition_works ... ok"),
        "{}",
        out.stdout
    );
    assert!(out.stdout.contains("2 passed; 0 failed"), "{}", out.stdout);

    write(
        &project.join("tests/failing_test.nx"),
        "\
module failing_test;

use std::core;

#[test]
fn this_fails() {
    core::assert(1 == 2, &\"one is not two\");
}
",
    );
    let out = nexac(&project, &["test"]);
    assert_eq!(out.code, 1);
    assert!(
        out.stdout.contains("failing_test::this_fails ... FAILED"),
        "{}",
        out.stdout
    );
    assert!(out.stdout.contains("one is not two"), "{}", out.stdout);
    assert!(out.stdout.contains("2 passed; 1 failed"), "{}", out.stdout);
}

#[test]
fn doc_generation_contains_signature_and_doc() {
    let dir = temp_dir("doc");
    write(
        &dir.join("lib.nx"),
        "\
module lib;

/// Adds two numbers together.
/// Returns the sum.
pub fn add(a: i64, b: i64) -> i64 {
    return a + b;
}

fn hidden() -> i64 {
    return 0;
}
",
    );
    let out = nexac(&dir, &["doc", "lib.nx"]);
    assert_eq!(out.code, 0, "stderr: {}", out.stderr);
    assert!(
        out.stdout.contains("Adds two numbers together."),
        "{}",
        out.stdout
    );
    assert!(
        out.stdout.contains("pub fn add(a: i64, b: i64) -> i64;"),
        "{}",
        out.stdout
    );
    assert!(!out.stdout.contains("hidden"), "{}", out.stdout);

    let out = nexac(&dir, &["doc", "-o", "API.md", "lib.nx"]);
    assert_eq!(out.code, 0, "stderr: {}", out.stderr);
    assert!(dir.join("API.md").is_file());
}

#[test]
fn bench_reports_timings_and_suppresses_output() {
    let dir = temp_dir("bench");
    write(
        &dir.join("work.nx"),
        "\
module main;

fn main() -> i32 {
    var total: i64 = 0;
    var i: i64 = 0;
    while i < 1000 {
        total += i;
        i += 1;
    }
    print(total);
    return 0;
}
",
    );
    let out = nexac(&dir, &["bench", "--runs", "3", "work.nx"]);
    assert_eq!(out.code, 0, "stderr: {}", out.stderr);
    assert!(out.stdout.contains("bench work: 3 runs"), "{}", out.stdout);
    assert!(out.stdout.contains("median:"), "{}", out.stdout);
    assert!(
        !out.stdout.contains("499500"),
        "output suppressed: {}",
        out.stdout
    );
}

#[test]
fn target_version_and_help() {
    let dir = temp_dir("meta");
    let out = nexac(&dir, &["--help"]);
    assert_eq!(out.code, 0);
    for command in [
        "init", "check", "build", "run", "compile", "test", "fmt", "bench", "doc", "update",
        "tree", "target", "version",
    ] {
        assert!(out.stdout.contains(command), "help lists {command}");
        let out = nexac(&dir, &[command, "--help"]);
        assert_eq!(out.code, 0, "{command} --help");
        assert!(
            out.stdout.contains("Usage:"),
            "{command} help: {}",
            out.stdout
        );
    }
    let out = nexac(&dir, &["version"]);
    assert_eq!(out.code, 0);
    assert!(out.stdout.starts_with("nexac "), "{}", out.stdout);
    let out = nexac(&dir, &["--version"]);
    assert_eq!(out.code, 0);
    assert!(out.stdout.starts_with("nexac "), "{}", out.stdout);

    let out = nexac(&dir, &["target"]);
    assert_eq!(out.code, 0);
    assert!(out.stdout.contains("vm (default)"), "{}", out.stdout);
    assert!(out.stdout.contains("native"), "{}", out.stdout);
    assert!(out.stdout.contains("NX0401"), "{}", out.stdout);
}

#[test]
fn error_diagnostics_and_exit_codes() {
    let dir = temp_dir("errors");
    write(
        &dir.join("bad.nx"),
        "module bad;\n\nfn main() -> i32 {\n    return \"nope\";\n}\n",
    );
    let out = nexac(&dir, &["check", "bad.nx"]);
    assert_eq!(out.code, 1);
    assert!(out.stderr.contains("error[NX"), "{}", out.stderr);
    assert!(out.stderr.contains("bad.nx:4:"), "{}", out.stderr);

    // Usage errors are exit 2.
    assert_eq!(nexac(&dir, &["bogus"]).code, 2);
    assert_eq!(nexac(&dir, &["check", "--nonsense"]).code, 2);
    assert_eq!(nexac(&dir, &["build", "--target", "wasm"]).code, 2);
    assert_eq!(nexac(&dir, &["init"]).code, 2);
    assert_eq!(nexac(&dir, &["init", "9bad"]).code, 2);
    assert_eq!(nexac(&dir, &[]).code, 2);

    // Missing input is exit 1, not a usage error.
    let out = nexac(&dir, &["check", "missing.nx"]);
    assert_eq!(out.code, 1);
    assert!(out.stderr.contains("does not exist"), "{}", out.stderr);
}

#[test]
fn registry_dependencies_are_a_clear_diagnostic() {
    // Path dependencies resolve (see npmx_tests.rs); a registry
    // dependency with no index configured fails honestly with
    // NX0905, never a silent success (see registry_cli_tests.rs
    // for the index-backed path).
    let dir = temp_dir("deps");
    let out = nexac(&dir, &["init", "demo"]);
    assert_eq!(out.code, 0);
    let project = dir.join("demo");
    let manifest_path = project.join("nexa.toml");
    let mut manifest = std::fs::read_to_string(&manifest_path).expect("manifest");
    manifest.push_str("\n[dependencies]\nfoo = \"^1.0\"\n");
    std::fs::write(&manifest_path, manifest).expect("write manifest");

    let out = nexac(&project, &["check"]);
    assert_eq!(out.code, 1, "stderr: {}", out.stderr);
    assert!(out.stderr.contains("error[NX0905]"), "{}", out.stderr);
    assert!(
        out.stderr.contains("no registry is configured"),
        "{}",
        out.stderr
    );
    assert!(!project.join("nexa.lock").exists(), "no lock on failure");
}

#[test]
fn repl_piped_input_evaluates() {
    let dir = temp_dir("repl");
    let out = run_bin(
        env!("CARGO_BIN_EXE_nexa"),
        &dir,
        &[],
        "let x = 40;\nx + 2\nfn double(n: i64) -> i64 {\n    return n * 2;\n}\ndouble(x)\nnope + 1\n1 + 1\n:quit\n9 + 9\n",
    );
    assert_eq!(out.code, 0, "stderr: {}", out.stderr);
    assert!(out.stdout.contains("42\n"), "{}", out.stdout);
    assert!(out.stdout.contains("80\n"), "{}", out.stdout);
    assert!(out.stdout.contains("error"), "{}", out.stdout);
    assert!(
        out.stdout.contains("2\n"),
        "session survives errors: {}",
        out.stdout
    );
    assert!(!out.stdout.contains("18\n"), ":quit stops: {}", out.stdout);
    // No prompt on piped input.
    assert!(!out.stdout.contains("nexa>"), "{}", out.stdout);
}
