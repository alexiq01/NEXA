//! `nexac build apk` CLI tests: help, usage/package validation and
//! missing-toolchain reporting run anywhere; the full signed-APK
//! build is opt-in (`NEXA_TEST_APK=1`) because it needs the Android
//! SDK + JDK + Kotlin compiler and takes ~a minute.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

static COUNTER: AtomicU64 = AtomicU64::new(0);

fn temp_dir(label: &str) -> PathBuf {
    let unique = COUNTER.fetch_add(1, Ordering::SeqCst);
    let dir =
        std::env::temp_dir().join(format!("nexa-apk-{label}-{}-{unique}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

struct Output {
    code: i32,
    stdout: String,
    stderr: String,
}

fn nexac(dir: &Path, args: &[&str]) -> Output {
    let output = Command::new(env!("CARGO_BIN_EXE_nexac"))
        .args(args)
        .current_dir(dir)
        .output()
        .expect("spawn nexac");
    Output {
        code: output.status.code().unwrap_or(-1),
        stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
    }
}

fn write_hello(dir: &Path) -> PathBuf {
    let entry = dir.join("hello.nx");
    std::fs::write(
        &entry,
        "module main;\n\nfn main() -> i32 {\n    print(\"hello\");\n    return 0;\n}\n",
    )
    .expect("write hello.nx");
    entry
}

#[test]
fn build_help_documents_apk_target() {
    let dir = temp_dir("help");
    let output = nexac(&dir, &["build", "--help"]);
    assert_eq!(output.code, 0, "{}", output.stderr);
    assert!(output.stdout.contains("build apk"), "{}", output.stdout);
    assert!(output.stdout.contains("--assets"), "{}", output.stdout);
    assert!(
        output.stdout.contains("does not execute the NEXA VM"),
        "{}",
        output.stdout
    );
    let top = nexac(&dir, &["--help"]);
    assert!(top.stdout.contains("build apk"), "{}", top.stdout);
}

#[test]
fn invalid_package_id_is_rejected_before_toolchain() {
    let dir = temp_dir("package");
    let entry = write_hello(&dir);
    let output = nexac(
        &dir,
        &[
            "build",
            "apk",
            "--package",
            "not a package",
            entry.to_str().expect("utf8 path"),
        ],
    );
    assert_eq!(output.code, 1, "{}", output.stderr);
    assert!(
        output.stderr.contains("invalid Android package id"),
        "{}",
        output.stderr
    );
}

#[test]
fn missing_sdk_is_named_exactly() {
    let dir = temp_dir("sdk");
    let entry = write_hello(&dir);
    let output = nexac(
        &dir,
        &[
            "build",
            "apk",
            "--sdk",
            "/nonexistent/android-sdk",
            entry.to_str().expect("utf8 path"),
        ],
    );
    assert_eq!(output.code, 1, "{}", output.stderr);
    assert!(
        output.stderr.contains("Android SDK not found"),
        "{}",
        output.stderr
    );
    assert!(
        output.stderr.contains("/nonexistent/android-sdk"),
        "{}",
        output.stderr
    );
    assert!(!dir.join("hello.apk").exists());
}

#[test]
fn apk_flags_rejected_for_vm_target() {
    let dir = temp_dir("flags");
    let entry = write_hello(&dir);
    let output = nexac(
        &dir,
        &[
            "build",
            "--assets",
            "www",
            entry.to_str().expect("utf8 path"),
        ],
    );
    assert_eq!(output.code, 2, "{}", output.stderr);
    assert!(output.stderr.contains("only apply"), "{}", output.stderr);
}

#[test]
fn full_apk_build_when_toolchain_present() {
    if std::env::var_os("NEXA_TEST_APK").is_none() {
        eprintln!("skipping full APK build (set NEXA_TEST_APK=1 with SDK+JDK+Kotlin)");
        return;
    }
    let dir = temp_dir("full");
    let entry = write_hello(&dir);
    let apk = dir.join("hello.apk");
    let output = nexac(
        &dir,
        &[
            "build",
            "apk",
            "-o",
            apk.to_str().expect("utf8 path"),
            entry.to_str().expect("utf8 path"),
        ],
    );
    assert_eq!(output.code, 0, "{}", output.stderr);
    assert!(output.stderr.contains("debug-signed"), "{}", output.stderr);
    assert!(
        output.stderr.contains("package: name='iq.nexa.hello'"),
        "{}",
        output.stderr
    );
    assert!(
        output.stderr.contains("launchable-activity:"),
        "{}",
        output.stderr
    );
    let bytes = std::fs::read(&apk).expect("read apk");
    assert!(bytes.len() > 100_000, "apk suspiciously small");
    for name in [
        "classes.dex",
        "assets/app/main.nx",
        "assets/app/app.nxbc",
        "assets/www/index.html",
        "AndroidManifest.xml",
    ] {
        assert!(
            bytes
                .windows(name.len())
                .any(|window| window == name.as_bytes()),
            "apk is missing {name}"
        );
    }
}
