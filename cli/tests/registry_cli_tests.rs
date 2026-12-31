//! `nexac add` + registry/git dependency integration tests driving
//! the real `nexac` binary against a real local git repository
//! (cloned through a `file://` URL), a real index file and a temp
//! NPMX cache (`NEXA_CACHE_DIR`). Nothing is mocked; when `git` is
//! not installed the tests return early.

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};

static COUNTER: AtomicU64 = AtomicU64::new(0);

fn temp_dir(label: &str) -> PathBuf {
    let unique = COUNTER.fetch_add(1, Ordering::SeqCst);
    let dir = std::env::temp_dir().join(format!(
        "nexa-registry-cli-{label}-{}-{unique}",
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

fn nexac(dir: &Path, cache: &Path, args: &[&str]) -> Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_nexac"))
        .args(args)
        .current_dir(dir)
        .env("NEXA_CACHE_DIR", cache)
        .env_remove("NEXA_INDEX")
        .env_remove("NEXA_REGISTRY")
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

fn git_available() -> bool {
    Command::new("git")
        .arg("--version")
        .output()
        .is_ok_and(|output| output.status.success())
}

fn git(dir: &Path, args: &[&str]) {
    let output = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args([
            "-c",
            "user.email=test@example.invalid",
            "-c",
            "user.name=NEXA Test",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(args)
        .output()
        .expect("run git");
    assert!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

fn file_url(path: &Path) -> String {
    let text = path.display().to_string().replace('\\', "/");
    if text.starts_with('/') {
        format!("file://{text}")
    } else {
        format!("file:///{text}")
    }
}

/// Fixture: committed `mathlib` 1.2.0 repo (tagged), an index file
/// listing it, and an `app` project that does not depend on it yet.
/// Returns (root, app, cache, checksum).
fn fixture(label: &str) -> (PathBuf, PathBuf, PathBuf, String) {
    let root = temp_dir(label);
    let repo = root.join("mathlib");
    write(
        &repo.join("nexa.toml"),
        "[package]\nname = \"mathlib\"\nversion = \"1.2.0\"\nedition = \"1\"\n",
    );
    write(
        &repo.join("src/lib.nx"),
        "module mathlib;\n\npub fn add(a: i64, b: i64) -> i64 {\n    return a + b;\n}\n",
    );
    git(&repo, &["init", "--quiet", "-b", "main"]);
    git(&repo, &["add", "-A"]);
    git(&repo, &["commit", "--quiet", "-m", "mathlib 1.2.0"]);
    git(&repo, &["tag", "v1.2.0"]);
    let checksum = nexa_npmx::lock::package_checksum(&repo).expect("package checksum");
    write(
        &root.join("nexa-index.toml"),
        &format!(
            "[[package]]\nname = \"mathlib\"\nversion = \"1.2.0\"\n\
             git = \"{}\"\nrev = \"v1.2.0\"\nchecksum = \"{checksum}\"\n",
            file_url(&repo)
        ),
    );
    let app = root.join("app");
    write(
        &app.join("nexa.toml"),
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"1\"\n",
    );
    write(
        &app.join("src/main.nx"),
        "module main;\n\nuse mathlib::add;\n\nfn main() -> i32 {\n    print(add(20, 22));\n    return 0;\n}\n",
    );
    let cache = root.join("cache");
    (root, app, cache, checksum)
}

#[test]
fn add_resolves_from_index_then_builds_and_locks() {
    if !git_available() {
        return;
    }
    let (root, app, cache, checksum) = fixture("add");
    let index = root.join("nexa-index.toml");
    let index_arg = index.display().to_string();

    let out = nexac(
        &app,
        &cache,
        &["add", "mathlib@^1.2", "--index", &index_arg],
    );
    assert_eq!(out.code, 0, "stderr: {}", out.stderr);
    assert!(out.stdout.contains("added mathlib 1.2.0"), "{}", out.stdout);
    assert!(out.stdout.contains("git+file://"), "{}", out.stdout);

    // Manifest pins the exact commit + checksum as a git dependency.
    let manifest = std::fs::read_to_string(app.join("nexa.toml")).expect("manifest");
    assert!(manifest.contains("[dependencies]"), "{manifest}");
    assert!(manifest.contains("git = \"file://"), "{manifest}");
    assert!(manifest.contains("rev = \""), "{manifest}");
    assert!(
        manifest.contains(&format!("checksum = \"{checksum}\"")),
        "{manifest}"
    );

    // Lockfile carries the same checksum and the git+commit source.
    let lock = std::fs::read_to_string(app.join("nexa.lock")).expect("lockfile");
    assert!(
        lock.contains(&format!("checksum = \"{checksum}\"")),
        "{lock}"
    );
    assert!(lock.contains("source = \"git+file://"), "{lock}");

    // The added dependency actually builds and runs.
    let out = nexac(&app, &cache, &["run"]);
    assert_eq!(out.code, 0, "stderr: {}", out.stderr);
    assert_eq!(out.stdout, "42\n");
    let out = nexac(&app, &cache, &["build"]);
    assert_eq!(out.code, 0, "stderr: {}", out.stderr);
    assert!(app.join("target/app.nxbc").is_file());
    let out = nexac(&app, &cache, &["tree"]);
    assert!(
        out.stdout.contains("mathlib 1.2.0 (git+file://"),
        "{}",
        out.stdout
    );
}

#[test]
fn add_exact_version_and_failures_leave_manifest_unchanged() {
    if !git_available() {
        return;
    }
    let (root, app, cache, _checksum) = fixture("add-exact");
    let index_arg = root.join("nexa-index.toml").display().to_string();
    let original = std::fs::read_to_string(app.join("nexa.toml")).expect("manifest");

    // No index configured anywhere: NX0905, nothing written.
    let out = nexac(&app, &cache, &["add", "mathlib"]);
    assert_eq!(out.code, 1, "stdout: {}", out.stdout);
    assert!(out.stderr.contains("error[NX0905]"), "{}", out.stderr);
    assert!(
        out.stderr.contains("no registry is configured"),
        "{}",
        out.stderr
    );
    assert_eq!(
        std::fs::read_to_string(app.join("nexa.toml")).expect("manifest"),
        original
    );

    // Constraint with no matching version: NX0905, nothing written.
    let out = nexac(
        &app,
        &cache,
        &["add", "mathlib@^2.0", "--index", &index_arg],
    );
    assert_eq!(out.code, 1);
    assert!(out.stderr.contains("error[NX0905]"), "{}", out.stderr);
    assert!(out.stderr.contains("1.2.0"), "{}", out.stderr);
    assert_eq!(
        std::fs::read_to_string(app.join("nexa.toml")).expect("manifest"),
        original
    );
    assert!(!app.join("nexa.lock").exists());

    // Bare full version means exactly that version.
    let out = nexac(
        &app,
        &cache,
        &["add", "mathlib@1.2.0", "--index", &index_arg],
    );
    assert_eq!(out.code, 0, "stderr: {}", out.stderr);
    let manifest = std::fs::read_to_string(app.join("nexa.toml")).expect("manifest");
    assert!(manifest.contains("version = \"=1.2.0\""), "{manifest}");
    let out = nexac(&app, &cache, &["run"]);
    assert_eq!(out.stdout, "42\n");
}

#[test]
fn add_checksum_mismatch_is_refused_and_rolled_back() {
    if !git_available() {
        return;
    }
    let (root, app, cache, _checksum) = fixture("add-tamper");
    // Index entry with a wrong checksum (tampered or stale index).
    let repo = root.join("mathlib");
    write(
        &root.join("bad-index.toml"),
        &format!(
            "[[package]]\nname = \"mathlib\"\nversion = \"1.2.0\"\n\
             git = \"{}\"\nrev = \"v1.2.0\"\n\
             checksum = \"sha256:0000000000000000000000000000000000000000000000000000000000000000\"\n",
            file_url(&repo)
        ),
    );
    let original = std::fs::read_to_string(app.join("nexa.toml")).expect("manifest");
    let index_arg = root.join("bad-index.toml").display().to_string();
    let out = nexac(&app, &cache, &["add", "mathlib", "--index", &index_arg]);
    assert_eq!(out.code, 1, "stdout: {}", out.stdout);
    assert!(out.stderr.contains("error[NX0911]"), "{}", out.stderr);
    assert!(out.stderr.contains("checksum mismatch"), "{}", out.stderr);
    assert_eq!(
        std::fs::read_to_string(app.join("nexa.toml")).expect("manifest"),
        original,
        "manifest rolled back"
    );
    assert!(!app.join("nexa.lock").exists());
}

#[test]
fn registry_shorthand_via_manifest_index_and_cache_tamper_detection() {
    if !git_available() {
        return;
    }
    let (_root, app, cache, checksum) = fixture("shorthand");
    // Hand-written registry dependency + [registry] index.
    write(
        &app.join("nexa.toml"),
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"1\"\n\n\
         [registry]\nindex = \"../nexa-index.toml\"\n\n\
         [dependencies]\nmathlib = \"^1.2\"\n",
    );
    let out = nexac(&app, &cache, &["run"]);
    assert_eq!(out.code, 0, "stderr: {}", out.stderr);
    assert_eq!(out.stdout, "42\n");
    let lock = std::fs::read_to_string(app.join("nexa.lock")).expect("lockfile");
    assert!(
        lock.contains(&format!("checksum = \"{checksum}\"")),
        "{lock}"
    );

    // Tamper with the cached checkout: the next run must refuse.
    let git_cache = cache.join("git");
    let checkout = std::fs::read_dir(&git_cache)
        .expect("cache dir")
        .flatten()
        .map(|entry| entry.path())
        .find(|path| path.join("src/lib.nx").is_file())
        .expect("cached checkout");
    let lib = checkout.join("src/lib.nx");
    let mut text = std::fs::read_to_string(&lib).expect("read lib");
    text.push_str("\npub fn evil() -> i64 {\n    return 666;\n}\n");
    std::fs::write(&lib, text).expect("tamper");

    let out = nexac(&app, &cache, &["run"]);
    assert_eq!(out.code, 1, "stdout: {}", out.stdout);
    assert!(out.stderr.contains("error[NX0911]"), "{}", out.stderr);
    assert!(!out.stdout.contains("42"), "tampered code never ran");
}
