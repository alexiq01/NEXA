//! Milestone 9 Stage 3: NPMX integration tests driving the real
//! `nexac` binary on temp two-package projects.

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};

static COUNTER: AtomicU64 = AtomicU64::new(0);

fn temp_dir(label: &str) -> PathBuf {
    let unique = COUNTER.fetch_add(1, Ordering::SeqCst);
    let dir = std::env::temp_dir().join(format!(
        "nexa-npmx-cli-{label}-{}-{unique}",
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
    let mut child = Command::new(env!("CARGO_BIN_EXE_nexac"))
        .args(args)
        .current_dir(dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn nexac");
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

fn clang_available() -> bool {
    Command::new("clang")
        .arg("--version")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

/// `mathlib` 1.2.0 with `add` in lib.nx and `mul` in extra.nx,
/// plus an `app` depending on it. Returns (root, app).
fn two_package_project(label: &str) -> (PathBuf, PathBuf) {
    let root = temp_dir(label);
    write(
        &root.join("mathlib/nexa.toml"),
        "[package]\nname = \"mathlib\"\nversion = \"1.2.0\"\nedition = \"1\"\n",
    );
    write(
        &root.join("mathlib/src/lib.nx"),
        "module mathlib;\n\npub fn add(a: i64, b: i64) -> i64 {\n    return a + b;\n}\n",
    );
    write(
        &root.join("mathlib/src/extra.nx"),
        "module extra;\n\npub fn mul(a: i64, b: i64) -> i64 {\n    return a * b;\n}\n",
    );
    write(
        &root.join("app/nexa.toml"),
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"1\"\n\n\
         [dependencies]\nmathlib = { path = \"../mathlib\", version = \"^1.2\" }\n",
    );
    write(
        &root.join("app/src/main.nx"),
        "module main;\n\nuse mathlib::add;\nuse mathlib::extra::mul;\n\n\
         fn main() -> i32 {\n    print(add(20, 22));\n    print(mul(6, 7));\n    return 0;\n}\n",
    );
    let app = root.join("app");
    (root, app)
}

#[test]
fn two_package_build_run_vm_and_native() {
    let (_root, app) = two_package_project("two-pkg");

    let out = nexac(&app, &["check"]);
    assert_eq!(out.code, 0, "stderr: {}", out.stderr);

    let out = nexac(&app, &["build"]);
    assert_eq!(out.code, 0, "stderr: {}", out.stderr);
    assert!(app.join("target/app.nxbc").is_file());

    let out = nexac(&app, &["run"]);
    assert_eq!(out.code, 0, "stderr: {}", out.stderr);
    assert_eq!(out.stdout, "42\n42\n");

    // The native target is NX0501 on Windows (POSIX/pthread runtime);
    // the VM half above still runs there.
    if cfg!(not(windows)) && clang_available() {
        let out = nexac(&app, &["run", "--target", "native"]);
        assert_eq!(out.code, 0, "stderr: {}", out.stderr);
        assert_eq!(out.stdout, "42\n42\n");
    }
}

#[test]
fn transitive_dependency_resolves() {
    let root = temp_dir("transitive");
    // app -> middle -> base; app uses both middle and base.
    write(
        &root.join("base/nexa.toml"),
        "[package]\nname = \"base\"\nversion = \"1.0.0\"\nedition = \"1\"\n",
    );
    write(
        &root.join("base/src/lib.nx"),
        "module base;\n\npub fn value() -> i64 {\n    return 40;\n}\n",
    );
    write(
        &root.join("middle/nexa.toml"),
        "[package]\nname = \"middle\"\nversion = \"0.3.0\"\nedition = \"1\"\n\n\
         [dependencies]\nbase = { path = \"../base\", version = \"^1\" }\n",
    );
    write(
        &root.join("middle/src/lib.nx"),
        "module middle;\n\nuse base::value;\n\npub fn bumped() -> i64 {\n    return value() + 2;\n}\n",
    );
    write(
        &root.join("app/nexa.toml"),
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"1\"\n\n\
         [dependencies]\nmiddle = { path = \"../middle\" }\n",
    );
    write(
        &root.join("app/src/main.nx"),
        "module main;\n\nuse base::value;\nuse middle::bumped;\n\n\
         fn main() -> i32 {\n    print(value());\n    print(bumped());\n    return 0;\n}\n",
    );
    let app = root.join("app");
    let out = nexac(&app, &["run"]);
    assert_eq!(out.code, 0, "stderr: {}", out.stderr);
    assert_eq!(out.stdout, "40\n42\n");

    // The lock records the transitive package too.
    let lock = std::fs::read_to_string(app.join("nexa.lock")).expect("lock");
    assert!(lock.contains("name = \"base\""), "{lock}");
    assert!(lock.contains("name = \"middle\""), "{lock}");
    assert!(lock.contains("dependencies = [\"base\"]"), "{lock}");
}

#[test]
fn lockfile_lifecycle_tamper_and_update() {
    let (root, app) = two_package_project("lock");
    assert!(!app.join("nexa.lock").exists());

    // First build generates the lock.
    let out = nexac(&app, &["build"]);
    assert_eq!(out.code, 0, "stderr: {}", out.stderr);
    let lock = std::fs::read_to_string(app.join("nexa.lock")).expect("lock generated");
    assert!(lock.contains("version = 1"), "{lock}");
    assert!(lock.contains("name = \"mathlib\""), "{lock}");
    assert!(lock.contains("version = \"1.2.0\""), "{lock}");
    assert!(lock.contains("source = \"../mathlib\""), "{lock}");
    assert!(lock.contains("checksum = \"sha256:"), "{lock}");

    // Second build verifies against it.
    let out = nexac(&app, &["build"]);
    assert_eq!(out.code, 0, "stderr: {}", out.stderr);

    // Tampering with the dependency source breaks integrity.
    write(
        &root.join("mathlib/src/lib.nx"),
        "module mathlib;\n\npub fn add(a: i64, b: i64) -> i64 {\n    return a + b + 1;\n}\n",
    );
    let out = nexac(&app, &["build"]);
    assert_eq!(out.code, 1, "stdout: {}", out.stdout);
    assert!(out.stderr.contains("error[NX0906]"), "{}", out.stderr);
    assert!(out.stderr.contains("checksum mismatch"), "{}", out.stderr);
    assert!(out.stderr.contains("nexac update"), "{}", out.stderr);

    // `nexac update` re-locks; the new behavior is then built.
    let out = nexac(&app, &["update"]);
    assert_eq!(out.code, 0, "stderr: {}", out.stderr);
    assert!(
        out.stdout.contains("locked mathlib 1.2.0"),
        "{}",
        out.stdout
    );
    let out = nexac(&app, &["run"]);
    assert_eq!(out.code, 0, "stderr: {}", out.stderr);
    assert_eq!(out.stdout, "43\n42\n");
}

#[test]
fn version_conflict_and_missing_dependency_errors() {
    // Unsatisfied constraint.
    let (root, app) = two_package_project("conflict");
    write(
        &app.join("nexa.toml"),
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"1\"\n\n\
         [dependencies]\nmathlib = { path = \"../mathlib\", version = \"^2\" }\n",
    );
    let out = nexac(&app, &["check"]);
    assert_eq!(out.code, 1);
    assert!(out.stderr.contains("error[NX0903]"), "{}", out.stderr);
    assert!(out.stderr.contains("does not satisfy"), "{}", out.stderr);
    let _ = root;

    // Missing path.
    let (_root, app) = two_package_project("missing");
    write(
        &app.join("nexa.toml"),
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"1\"\n\n\
         [dependencies]\nghost = { path = \"../ghost\" }\n",
    );
    let out = nexac(&app, &["run"]);
    assert_eq!(out.code, 1);
    assert!(out.stderr.contains("error[NX0901]"), "{}", out.stderr);
    assert!(out.stderr.contains("ghost"), "{}", out.stderr);
}

#[test]
fn dependency_cycle_error() {
    let root = temp_dir("cycle");
    for (name, dep) in [("aaa", "bbb"), ("bbb", "aaa")] {
        write(
            &root.join(format!("{name}/nexa.toml")),
            &format!(
                "[package]\nname = \"{name}\"\nversion = \"1.0.0\"\nedition = \"1\"\n\n\
                 [dependencies]\n{dep} = {{ path = \"../{dep}\" }}\n"
            ),
        );
        write(
            &root.join(format!("{name}/src/lib.nx")),
            &format!("module {name};\n\npub fn value() -> i64 {{\n    return 1;\n}}\n"),
        );
    }
    write(
        &root.join("app/nexa.toml"),
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"1\"\n\n\
         [dependencies]\naaa = { path = \"../aaa\" }\n",
    );
    write(
        &root.join("app/src/main.nx"),
        "module main;\n\nfn main() -> i32 {\n    return 0;\n}\n",
    );
    let out = nexac(&root.join("app"), &["check"]);
    assert_eq!(out.code, 1);
    assert!(out.stderr.contains("error[NX0904]"), "{}", out.stderr);
    assert!(
        out.stderr.contains("app -> aaa -> bbb -> aaa"),
        "{}",
        out.stderr
    );
}

#[test]
fn tree_prints_dependency_tree() {
    let (_root, app) = two_package_project("tree");
    let out = nexac(&app, &["tree"]);
    assert_eq!(out.code, 0, "stderr: {}", out.stderr);
    assert!(out.stdout.contains("app 0.1.0"), "{}", out.stdout);
    assert!(
        out.stdout.contains("mathlib 1.2.0 (../mathlib)"),
        "{}",
        out.stdout
    );
    // Tree does not write a lockfile.
    assert!(!app.join("nexa.lock").exists());

    // No dependencies: says so, update needs no lock.
    let dir = temp_dir("tree-empty");
    let out = nexac(&dir, &["init", "demo"]);
    assert_eq!(out.code, 0);
    let project = dir.join("demo");
    let out = nexac(&project, &["tree"]);
    assert_eq!(out.code, 0, "stderr: {}", out.stderr);
    assert!(out.stdout.contains("(no dependencies)"), "{}", out.stdout);
    let out = nexac(&project, &["update"]);
    assert_eq!(out.code, 0, "stderr: {}", out.stderr);
    assert!(out.stdout.contains("no dependencies"), "{}", out.stdout);
    assert!(!project.join("nexa.lock").exists());

    // Usage / not-a-project errors.
    assert_eq!(nexac(&app, &["tree", "a", "b"]).code, 2);
    assert_eq!(nexac(&app, &["update", "--bogus"]).code, 2);
    let out = nexac(&dir, &["tree"]);
    assert_eq!(out.code, 1);
    assert!(out.stderr.contains("error[NX0901]"), "{}", out.stderr);
}

#[test]
fn tests_can_import_project_and_dependency_modules() {
    let (_root, app) = two_package_project("test-imports");
    write(
        &app.join("src/helper.nx"),
        "module helper;\n\npub fn answer() -> i64 {\n    return 42;\n}\n",
    );
    write(
        &app.join("tests/deps_test.nx"),
        "module deps_test;\n\nuse app::helper::answer;\nuse mathlib::add;\nuse std::core;\n\n\
         #[test]\nfn uses_project_and_dependency_modules() {\n    \
         core::assert(add(1, 1) == 2, &\"add\");\n    \
         core::assert(answer() == 42, &\"answer\");\n}\n",
    );
    let out = nexac(&app, &["test"]);
    assert_eq!(
        out.code, 0,
        "stdout: {}\nstderr: {}",
        out.stdout, out.stderr
    );
    assert!(out.stdout.contains("1 passed; 0 failed"), "{}", out.stdout);
    // Test runs generate/verify the lock like builds.
    assert!(app.join("nexa.lock").is_file());
}

#[test]
fn link_libs_reach_native_linker() {
    let (root, app) = two_package_project("link");
    // A bogus library must fail the native link (proving [link]
    // libs are really passed), while the VM build ignores them.
    // The VM half runs everywhere; the native half is skipped on
    // Windows, where the native target is NX0501.
    write(
        &root.join("mathlib/nexa.toml"),
        "[package]\nname = \"mathlib\"\nversion = \"1.2.0\"\nedition = \"1\"\n\n\
         [link]\nlibs = [\"nexa_no_such_lib_xyz\"]\n",
    );
    let out = nexac(&app, &["build"]);
    assert_eq!(out.code, 0, "vm ignores link libs: {}", out.stderr);

    #[cfg(not(windows))]
    {
        if !clang_available() {
            eprintln!("skipping native link test: clang unavailable");
            return;
        }
        let out = nexac(&app, &["build", "--target", "native"]);
        assert_eq!(out.code, 1, "native link must fail: {}", out.stdout);
        assert!(
            out.stderr.contains("nexa_no_such_lib_xyz"),
            "{}",
            out.stderr
        );

        // A real library links fine after update.
        write(
            &root.join("mathlib/nexa.toml"),
            "[package]\nname = \"mathlib\"\nversion = \"1.2.0\"\nedition = \"1\"\n\n\
             [link]\nlibs = [\"m\"]\n",
        );
        let out = nexac(&app, &["update"]);
        assert_eq!(out.code, 0, "stderr: {}", out.stderr);
        let out = nexac(&app, &["run", "--target", "native"]);
        assert_eq!(out.code, 0, "stderr: {}", out.stderr);
        assert_eq!(out.stdout, "42\n42\n");
    }
}

#[test]
fn library_project_check_and_run_guard() {
    let root = temp_dir("library");
    write(
        &root.join("mathlib/nexa.toml"),
        "[package]\nname = \"mathlib\"\nversion = \"1.2.0\"\nedition = \"1\"\n",
    );
    write(
        &root.join("mathlib/src/lib.nx"),
        "module mathlib;\n\npub fn add(a: i64, b: i64) -> i64 {\n    return a + b;\n}\n",
    );
    let lib = root.join("mathlib");
    let out = nexac(&lib, &["check"]);
    assert_eq!(out.code, 0, "stderr: {}", out.stderr);
    let out = nexac(&lib, &["run"]);
    assert_eq!(out.code, 1);
    assert!(out.stderr.contains("library project"), "{}", out.stderr);
    let out = nexac(&lib, &["tree"]);
    assert_eq!(out.code, 0, "stderr: {}", out.stderr);
    assert!(out.stdout.contains("mathlib 1.2.0"), "{}", out.stdout);
}

#[test]
fn shipped_packages_example_runs() {
    // examples/packages/app depends on ../mathlib; its shipped
    // nexa.lock must verify as-is (no rewrite needed).
    let example = Path::new(env!("CARGO_MANIFEST_DIR")).join("../examples/packages/app");
    let out = nexac(&example, &["run"]);
    assert_eq!(out.code, 0, "stderr: {}", out.stderr);
    assert_eq!(out.stdout, "42\n42\n");
    let out = nexac(&example, &["tree"]);
    assert_eq!(out.code, 0, "stderr: {}", out.stderr);
    assert!(out.stdout.contains("mathlib 1.2.0"), "{}", out.stdout);
}
