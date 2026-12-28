//! Tooling integration tests (v1.0.0 workstream T): `nexac test`
//! harness helpers / `#[should_panic]` / `--filter`, `nexac doc
//! --out-dir` and module docs, formatter semantic preservation,
//! and the `publish` -> `search` -> `add` local-registry flow
//! through the real binary.

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};

static COUNTER: AtomicU64 = AtomicU64::new(0);

fn temp_dir(label: &str) -> PathBuf {
    let unique = COUNTER.fetch_add(1, Ordering::SeqCst);
    let dir = std::env::temp_dir().join(format!(
        "nexa-cli-tooling-{label}-{}-{unique}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

struct Output {
    code: i32,
    stdout: String,
    stderr: String,
}

fn nexac(dir: &Path, args: &[&str]) -> Output {
    nexac_env(dir, args, &[])
}

fn nexac_env(dir: &Path, args: &[&str], env: &[(&str, &Path)]) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_nexac"));
    command
        .args(args)
        .current_dir(dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    for (key, value) in env {
        command.env(key, value);
    }
    let mut child = command.spawn().expect("spawn nexac");
    child
        .stdin
        .take()
        .expect("stdin")
        .write_all(b"")
        .expect("close stdin");
    let output = child.wait_with_output().expect("wait");
    Output {
        code: output.status.code().unwrap_or(-1),
        stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
    }
}

fn write(path: &Path, contents: &str) {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).expect("create parent");
    }
    std::fs::write(path, contents).expect("write file");
}

fn project(dir: &Path, name: &str) {
    write(
        &dir.join("nexa.toml"),
        &format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"1\"\n"),
    );
    write(
        &dir.join("src/main.nx"),
        "module main;\n\nfn main() -> i32 {\n    return 0;\n}\n",
    );
}

#[test]
fn test_harness_helpers_should_panic_and_filter() {
    let dir = temp_dir("test-harness");
    project(&dir, "demo");
    write(
        &dir.join("tests/helpers_test.nx"),
        "\
module helpers_test;

use std::core;

#[test]
fn helpers_pass() {
    assert_true(1 < 2, &\"lt\");
    assert_false(1 > 2, &\"gt\");
    assert_eq_i64(2 + 2, 4, &\"sum\");
    assert_ne_i64(2, 3, &\"ne\");
    assert_eq_str(&\"nexa\", &\"nexa\", &\"name\");
    core::assert(true, &\"core assert still works\");
}

#[test]
#[should_panic(expected = \"boom\")]
fn panics_as_expected() {
    core::panic(&\"boom goes here\");
}

#[test]
#[should_panic]
fn panics_without_expected_text() {
    assert_eq_i64(1, 2, &\"one is not two\");
}
",
    );
    let out = nexac(&dir, &["test"]);
    assert_eq!(
        out.code, 0,
        "stdout: {}\nstderr: {}",
        out.stdout, out.stderr
    );
    assert!(out.stdout.contains("3 passed; 0 failed"), "{}", out.stdout);

    // --filter runs only matching tests.
    let out = nexac(&dir, &["test", "--filter", "helpers_pass"]);
    assert_eq!(out.code, 0, "stdout: {}", out.stdout);
    assert!(
        out.stdout.contains("1 passed; 0 failed; 1 total"),
        "{}",
        out.stdout
    );
    let out = nexac(&dir, &["test", "--filter", "no-such-test"]);
    assert_eq!(out.code, 1);
    assert!(out.stderr.contains("no tests matched"), "{}", out.stderr);

    // A failing helper reports expected and actual values.
    write(
        &dir.join("tests/failing_test.nx"),
        "\
module failing_test;

#[test]
fn eq_fails_with_values() {
    assert_eq_i64(2 + 2, 5, &\"sum\");
}

#[test]
#[should_panic]
fn does_not_panic() {
    assert_true(true, &\"fine\");
}
",
    );
    let out = nexac(&dir, &["test", "--filter", "failing_test"]);
    assert_eq!(out.code, 1, "stdout: {}", out.stdout);
    assert!(
        out.stdout.contains("sum: expected 5, got 4"),
        "{}",
        out.stdout
    );
    assert!(out.stdout.contains("did not panic"), "{}", out.stdout);
    assert!(out.stdout.contains("0 passed; 2 failed"), "{}", out.stdout);
}

#[test]
fn doc_out_dir_and_module_docs() {
    let dir = temp_dir("doc-out-dir");
    write(
        &dir.join("nexa.toml"),
        "[package]\nname = \"mathlib\"\nversion = \"1.2.0\"\nedition = \"1\"\n",
    );
    write(
        &dir.join("src/lib.nx"),
        "\
//! Small math helpers for tests.

module mathlib;

/// Adds two numbers.
pub fn add(a: i64, b: i64) -> i64 {
    return a + b;
}

fn hidden() -> i64 {
    return 0;
}
",
    );
    write(
        &dir.join("src/extra.nx"),
        "\
module extra;

/// Multiplies two numbers.
pub fn mul(a: i64, b: i64) -> i64 {
    return a * b;
}
",
    );
    let out = nexac(&dir, &["doc", "--out-dir", "docs"]);
    assert_eq!(out.code, 0, "stderr: {}", out.stderr);
    let index = std::fs::read_to_string(dir.join("docs/index.md")).expect("index page");
    assert!(index.contains("[module mathlib](mathlib.md)"), "{index}");
    assert!(index.contains("[module extra](extra.md)"), "{index}");
    let page = std::fs::read_to_string(dir.join("docs/mathlib.md")).expect("module page");
    assert!(page.contains("Small math helpers for tests."), "{page}");
    assert!(page.contains("Adds two numbers."), "{page}");
    assert!(
        page.contains("pub fn add(a: i64, b: i64) -> i64;"),
        "{page}"
    );
    assert!(!page.contains("hidden"), "{page}");

    // -o and --out-dir together are a usage error.
    let out = nexac(&dir, &["doc", "-o", "x.md", "--out-dir", "docs"]);
    assert_eq!(out.code, 2, "stdout: {}", out.stdout);
}

#[test]
fn doc_stdlib_file() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("workspace root")
        .to_path_buf();
    let dir = temp_dir("doc-std");
    let core = root.join("std/core.nx");
    let out = nexac(&dir, &["doc", core.to_str().expect("utf8 path")]);
    assert_eq!(out.code, 0, "stderr: {}", out.stderr);
    assert!(
        out.stdout
            .contains("pub fn assert(condition: bool, message: &String);"),
        "{}",
        out.stdout
    );
    assert!(out.stdout.contains("## module core"), "{}", out.stdout);
}

#[test]
fn fmt_preserves_program_semantics() {
    let dir = temp_dir("fmt-semantics");
    write(
        &dir.join("messy.nx"),
        "module main;\n// keep me\nfn main()->i32{let x=6*7;print(x);print((1+2)*3);return 0;}\n",
    );
    let before = nexac(&dir, &["run", "messy.nx"]);
    assert_eq!(before.code, 0, "stderr: {}", before.stderr);
    let out = nexac(&dir, &["fmt", "messy.nx"]);
    assert_eq!(out.code, 0, "stderr: {}", out.stderr);
    let after = nexac(&dir, &["run", "messy.nx"]);
    assert_eq!(after.code, 0, "stderr: {}", after.stderr);
    assert_eq!(before.stdout, after.stdout);
    assert_eq!(after.stdout, "42\n9\n");
    // Formatted output is --check clean (idempotent at CLI level).
    let out = nexac(&dir, &["fmt", "--check", "messy.nx"]);
    assert_eq!(out.code, 0, "stdout: {}", out.stdout);
}

#[test]
fn publish_search_add_flow() {
    if Command::new("git")
        .arg("--version")
        .output()
        .map_or(true, |output| !output.status.success())
    {
        eprintln!("skipping: git unavailable");
        return;
    }
    let dir = temp_dir("publish-flow");
    let cache = dir.join("cache");
    let env = [("NEXA_CACHE_DIR", cache.as_path())];

    // A library package to publish.
    let mathlib = dir.join("mathlib");
    write(
        &mathlib.join("nexa.toml"),
        "[package]\nname = \"mathlib\"\nversion = \"1.2.0\"\nedition = \"1\"\n",
    );
    write(
        &mathlib.join("src/lib.nx"),
        "module mathlib;\n\npub fn add(a: i64, b: i64) -> i64 {\n    return a + b;\n}\n",
    );
    let index = dir.join("reg/nexa-index.toml");
    let index_arg = index.display().to_string();

    let out = nexac_env(
        &dir,
        &["publish", "--dry-run", "--index", &index_arg, "mathlib"],
        &env,
    );
    assert_eq!(out.code, 0, "stderr: {}", out.stderr);
    assert!(out.stdout.contains("dry run"), "{}", out.stdout);
    assert!(!index.exists(), "dry run wrote the index");

    let out = nexac_env(&dir, &["publish", "--index", &index_arg, "mathlib"], &env);
    assert_eq!(out.code, 0, "stderr: {}", out.stderr);
    assert!(
        out.stdout.contains("published mathlib 1.2.0"),
        "{}",
        out.stdout
    );
    assert!(index.is_file());

    // Duplicate publish is refused with NX0912.
    let out = nexac_env(&dir, &["publish", "--index", &index_arg, "mathlib"], &env);
    assert_eq!(out.code, 1);
    assert!(out.stderr.contains("NX0912"), "{}", out.stderr);

    let out = nexac_env(&dir, &["search", "--index", &index_arg], &env);
    assert_eq!(out.code, 0, "stderr: {}", out.stderr);
    assert!(out.stdout.contains("mathlib"), "{}", out.stdout);
    assert!(out.stdout.contains("1.2.0 (latest)"), "{}", out.stdout);
    let out = nexac_env(&dir, &["search", "zzz", "--index", &index_arg], &env);
    assert_eq!(out.code, 1);

    // An app adds the published package and runs against it.
    let app = dir.join("app");
    write(
        &app.join("nexa.toml"),
        &format!(
            "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"1\"\n\n\
             [registry]\nindex = \"{index_arg}\"\n"
        ),
    );
    write(
        &app.join("src/main.nx"),
        "module main;\n\nuse mathlib::add;\n\nfn main() -> i32 {\n    print(add(20, 22));\n    return 0;\n}\n",
    );
    let out = nexac_env(&app, &["add", "mathlib@^1.2"], &env);
    assert_eq!(
        out.code, 0,
        "stdout: {}\nstderr: {}",
        out.stdout, out.stderr
    );
    assert!(out.stdout.contains("added mathlib 1.2.0"), "{}", out.stdout);
    let out = nexac_env(&app, &["run"], &env);
    assert_eq!(out.code, 0, "stderr: {}", out.stderr);
    assert_eq!(out.stdout, "42\n");
}

#[test]
fn help_lists_tooling_commands() {
    let dir = temp_dir("help");
    let out = nexac(&dir, &["--help"]);
    assert_eq!(out.code, 0);
    for command in ["publish", "search", "test [--filter", "doc [-o"] {
        assert!(
            out.stdout.contains(command),
            "missing {command}:\n{}",
            out.stdout
        );
    }
    for command in ["publish", "search", "test", "doc"] {
        let out = nexac(&dir, &[command, "--help"]);
        assert_eq!(out.code, 0, "{command} --help");
        assert!(
            out.stdout.contains("Usage:"),
            "{command} help:\n{}",
            out.stdout
        );
    }
}
