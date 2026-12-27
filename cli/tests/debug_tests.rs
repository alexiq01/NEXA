//! `nexac debug` scripted-session tests driving the real binary:
//! breakpoints, step/next, locals/print, list/where, quit/EOF and
//! runtime errors, all through the stdin REPL protocol documented
//! in `docs/debugger.md`.

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};

static COUNTER: AtomicU64 = AtomicU64::new(0);

fn temp_dir(label: &str) -> PathBuf {
    let unique = COUNTER.fetch_add(1, Ordering::SeqCst);
    let dir = std::env::temp_dir().join(format!(
        "nexa-debug-cli-{label}-{}-{unique}",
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

fn nexac_debug(dir: &Path, args: &[&str], script: &str) -> Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_nexac"))
        .arg("debug")
        .args(args)
        .current_dir(dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn nexac debug");
    child
        .stdin
        .take()
        .expect("stdin")
        .write_all(script.as_bytes())
        .expect("write script");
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

const DEMO: &str = "\
module main;

fn add(a: i64, b: i64) -> i64 {
    let sum: i64 = a + b;
    return sum;
}

fn main() -> i32 {
    let x: i64 = 20;
    let y: i64 = 22;
    let total: i64 = add(x, y);
    print(total);
    return 0;
}
";

#[test]
fn scripted_session_break_step_next_inspect() {
    let dir = temp_dir("session");
    write(&dir.join("demo.nx"), DEMO);
    let out = nexac_debug(
        &dir,
        &["demo.nx"],
        "break 11\nrun\nlocals\nprint x\nstep\nlocals\nprint a\nwhere\nlist\nnext\nprint sum\ncontinue\n",
    );
    assert_eq!(out.code, 0, "stderr: {}", out.stderr);
    for expected in [
        "paused at entry: main (demo.nx:8)",
        "breakpoint set at line 11",
        "breakpoint hit: main (demo.nx:11)",
        "x = 20",
        "y = 22",
        "paused: add (demo.nx:4)",
        "a = 20",
        "b = 22",
        "#0 add (demo.nx:4)",
        "#1 main (demo.nx:11)",
        "->    4 |     let sum: i64 = a + b;",
        "paused: add (demo.nx:5)",
        "sum = 42",
        "\n42\n",
    ] {
        assert!(
            out.stdout.contains(expected),
            "missing {expected:?} in:\n{}",
            out.stdout
        );
    }
    // `total` is not yet assigned at the breakpoint: not shown.
    assert!(!out.stdout.contains("total = ()"), "{}", out.stdout);
    // No prompt on piped input.
    assert!(!out.stdout.contains("(nexa-dbg)"), "{}", out.stdout);
}

#[test]
fn next_steps_over_calls() {
    let dir = temp_dir("next");
    write(&dir.join("demo.nx"), DEMO);
    let out = nexac_debug(
        &dir,
        &["demo.nx"],
        "break 11\nrun\nnext\nprint total\ncontinue\n",
    );
    assert_eq!(out.code, 0, "stderr: {}", out.stderr);
    assert!(
        out.stdout.contains("paused: main (demo.nx:12)"),
        "{}",
        out.stdout
    );
    assert!(out.stdout.contains("total = 42"), "{}", out.stdout);
    assert!(
        !out.stdout.contains("paused: add"),
        "next must not enter the call:\n{}",
        out.stdout
    );
}

#[test]
fn loop_breakpoint_hits_each_iteration_and_quit_stops() {
    let dir = temp_dir("loop");
    write(
        &dir.join("loop.nx"),
        "module main;\n\nfn main() -> i32 {\n    var i: i64 = 0;\n    while i < 3 {\n        i = i + 1;\n        print(i);\n    }\n    return 0;\n}\n",
    );
    let out = nexac_debug(
        &dir,
        &["loop.nx"],
        "break 6\nrun\nprint i\ncontinue\nprint i\ncontinue\nprint i\nbogus\nprint nope\nquit\n",
    );
    assert_eq!(out.code, 0, "stderr: {}", out.stderr);
    assert_eq!(
        out.stdout
            .matches("breakpoint hit: main (loop.nx:6)")
            .count(),
        3,
        "{}",
        out.stdout
    );
    for expected in [
        "i = 0",
        "i = 1",
        "i = 2",
        "error: unknown command 'bogus'",
        "error: no local named 'nope' in main",
        "quitting",
    ] {
        assert!(
            out.stdout.contains(expected),
            "missing {expected:?} in:\n{}",
            out.stdout
        );
    }
    // Quit at the third hit: the program printed 1 and 2, never 3.
    assert!(out.stdout.contains("\n1\n"), "{}", out.stdout);
    assert!(!out.stdout.contains("\n3\n"), "{}", out.stdout);
}

#[test]
fn delete_breakpoint_and_eof_quits() {
    let dir = temp_dir("delete");
    write(&dir.join("demo.nx"), DEMO);
    let out = nexac_debug(
        &dir,
        &["demo.nx"],
        "break 11\nbreakpoints\ndelete 11\nrun\n",
    );
    assert_eq!(out.code, 0, "stderr: {}", out.stderr);
    assert!(
        out.stdout.contains("breakpoint at line 11"),
        "{}",
        out.stdout
    );
    assert!(
        out.stdout.contains("deleted breakpoint at line 11"),
        "{}",
        out.stdout
    );
    assert!(!out.stdout.contains("breakpoint hit"), "{}", out.stdout);
    assert!(out.stdout.contains("\n42\n"), "{}", out.stdout);

    // EOF at the entry pause quits without running the program.
    let out = nexac_debug(&dir, &["demo.nx"], "");
    assert_eq!(out.code, 0, "stderr: {}", out.stderr);
    assert!(
        out.stdout.contains("end of input, quitting"),
        "{}",
        out.stdout
    );
    assert!(!out.stdout.contains("\n42\n"), "{}", out.stdout);
}

#[test]
fn breakpoint_in_sibling_module_file() {
    let dir = temp_dir("sibling");
    write(
        &dir.join("main.nx"),
        "module main;\n\nuse helper;\n\nfn main() -> i32 {\n    print(helper::double(21));\n    return 0;\n}\n",
    );
    write(
        &dir.join("helper.nx"),
        "module helper;\n\npub fn double(n: i64) -> i64 {\n    let result: i64 = n * 2;\n    return result;\n}\n",
    );
    let out = nexac_debug(
        &dir,
        &["main.nx"],
        "break helper.nx:4\nrun\nlocals\nlist\ncontinue\n",
    );
    assert_eq!(out.code, 0, "stderr: {}", out.stderr);
    assert!(
        out.stdout
            .contains("breakpoint hit: helper__double (helper.nx:4)"),
        "{}",
        out.stdout
    );
    assert!(out.stdout.contains("n = 21"), "{}", out.stdout);
    assert!(
        out.stdout.contains("let result: i64 = n * 2;"),
        "list shows the helper source:\n{}",
        out.stdout
    );
    assert!(out.stdout.contains("\n42\n"), "{}", out.stdout);
}

#[test]
fn runtime_error_under_debugger() {
    let dir = temp_dir("runtime-error");
    write(
        &dir.join("boom.nx"),
        "module main;\n\nfn main() -> i32 {\n    let zero: i64 = 0;\n    print(10 / zero);\n    return 0;\n}\n",
    );
    let out = nexac_debug(&dir, &["boom.nx"], "run\n");
    assert_eq!(out.code, 1, "stdout: {}", out.stdout);
    assert!(out.stderr.contains("NX0604"), "{}", out.stderr);
}

#[test]
fn debug_help_and_usage_errors() {
    let dir = temp_dir("help");
    let out = nexac_debug(&dir, &["--help"], "");
    assert_eq!(out.code, 0);
    assert!(out.stdout.contains("Usage: nexac debug"), "{}", out.stdout);
    let out = nexac_debug(&dir, &["missing.nx"], "");
    assert_eq!(out.code, 1);
    assert!(out.stderr.contains("does not exist"), "{}", out.stderr);
}

#[test]
fn malformed_commands_report_errors_and_stay_paused() {
    let dir = temp_dir("malformed");
    write(&dir.join("demo.nx"), DEMO);
    let out = nexac_debug(
        &dir,
        &["demo.nx"],
        "break 11 junk\nlist abc\nlist 999\nlist 0\nbreak demo.nx:11\nbreakpoints\n\
         delete demo.nx:11\nbreakpoints\nrun extra\nprint x extra\nquit\n",
    );
    assert_eq!(out.code, 0, "stderr: {}", out.stderr);
    for expected in [
        "error: 'break' takes one argument",
        "error: 'abc' is not a line number",
        "error: line 999 is past the end of demo.nx",
        "error: '0' is not a line number",
        "breakpoint set at demo.nx:11",
        "deleted breakpoint at demo.nx:11",
        "no breakpoints",
        "error: 'run' takes no arguments",
        "error: 'print' takes one argument",
        "quitting",
    ] {
        assert!(
            out.stdout.contains(expected),
            "missing {expected:?} in:\n{}",
            out.stdout
        );
    }
    // Nothing ran: quit happened at the entry pause.
    assert!(!out.stdout.contains("\n42\n"), "{}", out.stdout);
}
