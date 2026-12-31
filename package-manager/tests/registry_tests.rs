//! Registry index + git dependency integration tests.
//!
//! Fixtures are real local git repositories (cloned through
//! `file://` URLs by the system `git`), a real index file, and a
//! temp cache directory — nothing is mocked. When `git` is not
//! installed the tests return early (git dependencies cannot work
//! without it, and `ensure_git_checkout` says so with `NX0910`).

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

use nexa_npmx::lock::package_checksum;
use nexa_npmx::{ensure_lock, resolve_with_options, update_lock, LockOutcome, ResolveOptions};

static COUNTER: AtomicU64 = AtomicU64::new(0);

fn temp_dir(label: &str) -> PathBuf {
    let unique = COUNTER.fetch_add(1, Ordering::SeqCst);
    let dir = std::env::temp_dir().join(format!(
        "nexa-npmx-registry-{label}-{}-{unique}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).expect("create temp dir");
    dir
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
        "git {args:?} in {}: {}",
        dir.display(),
        String::from_utf8_lossy(&output.stderr)
    );
}

fn git_stdout(dir: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .expect("run git");
    assert!(output.status.success(), "git {args:?}");
    String::from_utf8_lossy(&output.stdout).trim().to_owned()
}

fn file_url(path: &Path) -> String {
    let text = path.display().to_string().replace('\\', "/");
    if text.starts_with('/') {
        format!("file://{text}")
    } else {
        format!("file:///{text}")
    }
}

/// A committed library repository `<root>/mathlib` at version
/// 1.2.0, tagged `v1.2.0`. Returns (repo dir, commit, checksum).
fn mathlib_repo(root: &Path) -> (PathBuf, String, String) {
    let dir = root.join("mathlib");
    write(
        &dir.join("nexa.toml"),
        "[package]\nname = \"mathlib\"\nversion = \"1.2.0\"\nedition = \"1\"\n",
    );
    write(
        &dir.join("src/lib.nx"),
        "module mathlib;\n\npub fn add(a: i64, b: i64) -> i64 {\n    return a + b;\n}\n",
    );
    git(&dir, &["init", "--quiet", "-b", "main"]);
    git(&dir, &["add", "-A"]);
    git(&dir, &["commit", "--quiet", "-m", "mathlib 1.2.0"]);
    git(&dir, &["tag", "v1.2.0"]);
    let commit = git_stdout(&dir, &["rev-parse", "HEAD"]);
    let checksum = package_checksum(&dir).expect("checksum");
    (dir, commit, checksum)
}

fn write_index(root: &Path, repo: &Path, checksum: &str) -> PathBuf {
    let index = root.join("nexa-index.toml");
    write(
        &index,
        &format!(
            "[[package]]\nname = \"mathlib\"\nversion = \"1.2.0\"\n\
             git = \"{}\"\nrev = \"v1.2.0\"\nchecksum = \"{checksum}\"\n",
            file_url(repo)
        ),
    );
    index
}

fn make_app(root: &Path, dependencies: &str, extra_manifest: &str) -> PathBuf {
    let dir = root.join("app");
    write(
        &dir.join("nexa.toml"),
        &format!(
            "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"1\"\n\
             {extra_manifest}\n[dependencies]\n{dependencies}"
        ),
    );
    write(
        &dir.join("src/main.nx"),
        "module main;\n\nuse mathlib::add;\n\nfn main() -> i32 {\n    print(add(20, 22));\n    return 0;\n}\n",
    );
    dir
}

fn options(root: &Path, index: Option<&Path>) -> ResolveOptions {
    ResolveOptions {
        cache_dir: Some(root.join("cache")),
        index: index.map(file_url),
        ..ResolveOptions::default()
    }
}

#[test]
fn registry_dependency_resolves_via_index_and_locks_checksum() {
    if !git_available() {
        return;
    }
    let root = temp_dir("resolve");
    let (repo, commit, checksum) = mathlib_repo(&root);
    let index = write_index(&root, &repo, &checksum);
    let app = make_app(&root, "mathlib = \"^1.2\"\n", "");

    let resolution = resolve_with_options(&app, &options(&root, Some(&index)))
        .expect("registry dependency resolves");
    assert_eq!(resolution.packages.len(), 1);
    let package = &resolution.packages[0];
    assert_eq!(package.name, "mathlib");
    assert_eq!(package.version.to_string(), "1.2.0");
    assert_eq!(package.checksum, checksum);
    assert_eq!(
        package.source,
        format!("git+{}#{commit}", file_url(&repo)),
        "lock source pins the exact commit"
    );
    let git = package.git.as_ref().expect("git origin recorded");
    assert_eq!(git.commit, commit);
    assert!(package.src_dir.join("lib.nx").is_file());

    // Lockfile carries the checksum; verifying again succeeds.
    assert_eq!(
        ensure_lock(&app, &resolution).expect("lock generated"),
        LockOutcome::Generated
    );
    let lock_text = std::fs::read_to_string(app.join("nexa.lock")).expect("lockfile");
    assert!(
        lock_text.contains(&format!("checksum = \"{checksum}\"")),
        "{lock_text}"
    );
    assert!(
        lock_text.contains(&format!("#{}", &commit[..8])),
        "{lock_text}"
    );
    let again = resolve_with_options(&app, &options(&root, Some(&index)))
        .expect("cached checkout resolves");
    assert_eq!(
        ensure_lock(&app, &again).expect("lock verifies"),
        LockOutcome::Verified
    );
}

#[test]
fn registry_dependency_via_manifest_index_setting() {
    if !git_available() {
        return;
    }
    let root = temp_dir("manifest-index");
    let (repo, _commit, checksum) = mathlib_repo(&root);
    write_index(&root, &repo, &checksum);
    // [registry] index relative to the project; no explicit option.
    let app = make_app(
        &root,
        "mathlib = \"^1.2\"\n",
        "\n[registry]\nindex = \"../nexa-index.toml\"\n",
    );
    let resolution =
        resolve_with_options(&app, &options(&root, None)).expect("manifest index resolves");
    assert_eq!(resolution.packages[0].checksum, checksum);
}

#[test]
fn tampered_cache_checkout_fails_lock_verification() {
    if !git_available() {
        return;
    }
    let root = temp_dir("tamper");
    let (repo, _commit, checksum) = mathlib_repo(&root);
    let index = write_index(&root, &repo, &checksum);
    let app = make_app(&root, "mathlib = \"^1.2\"\n", "");
    let resolution = resolve_with_options(&app, &options(&root, Some(&index))).expect("resolves");
    ensure_lock(&app, &resolution).expect("lock generated");

    // Tamper with the cached checkout's sources.
    let lib = resolution.packages[0].src_dir.join("lib.nx");
    let mut text = std::fs::read_to_string(&lib).expect("read lib");
    text.push_str("\npub fn evil() -> i64 {\n    return 666;\n}\n");
    std::fs::write(&lib, text).expect("tamper");

    // Resolution itself now fails the index checksum pin (NX0911)
    // before the lockfile is even consulted.
    let error =
        resolve_with_options(&app, &options(&root, Some(&index))).expect_err("tampering detected");
    assert_eq!(error.code, "NX0911", "{error}");
    assert!(error.message.contains("checksum mismatch"), "{error}");
}

#[test]
fn wrong_index_checksum_is_refused() {
    if !git_available() {
        return;
    }
    let root = temp_dir("bad-checksum");
    let (repo, _commit, _checksum) = mathlib_repo(&root);
    let index = write_index(
        &root,
        &repo,
        "sha256:0000000000000000000000000000000000000000000000000000000000000000",
    );
    let app = make_app(&root, "mathlib = \"^1.2\"\n", "");
    let error = resolve_with_options(&app, &options(&root, Some(&index)))
        .expect_err("checksum pin enforced");
    assert_eq!(error.code, "NX0911", "{error}");
    assert!(!app.join("nexa.lock").exists(), "no lock on failure");
}

#[test]
fn git_dependency_without_index() {
    if !git_available() {
        return;
    }
    let root = temp_dir("git-dep");
    let (repo, commit, checksum) = mathlib_repo(&root);
    let app = make_app(
        &root,
        &format!(
            "mathlib = {{ git = \"{}\", rev = \"v1.2.0\", version = \"^1.2\", \
             checksum = \"{checksum}\" }}\n",
            file_url(&repo)
        ),
        "",
    );
    let resolution =
        resolve_with_options(&app, &options(&root, None)).expect("git dependency resolves");
    let package = &resolution.packages[0];
    assert_eq!(package.checksum, checksum);
    assert!(
        package.source.ends_with(&format!("#{commit}")),
        "{}",
        package.source
    );
    assert!(update_lock(&app, &resolution).expect("lock written"));
    let lock_text = std::fs::read_to_string(app.join("nexa.lock")).expect("lockfile");
    assert!(lock_text.contains("git+file://"), "{lock_text}");
}

#[test]
fn registry_package_missing_from_index_is_nx0905() {
    if !git_available() {
        return;
    }
    let root = temp_dir("missing");
    let (repo, _commit, checksum) = mathlib_repo(&root);
    let index = write_index(&root, &repo, &checksum);
    let app = make_app(&root, "serde = \"^1.0\"\n", "");
    let error =
        resolve_with_options(&app, &options(&root, Some(&index))).expect_err("not in index");
    assert_eq!(error.code, "NX0905", "{error}");
    assert!(error.message.contains("not listed"), "{error}");

    // Listed, but no version matches the constraint.
    let app = make_app(&root, "mathlib = \"^2.0\"\n", "");
    let error =
        resolve_with_options(&app, &options(&root, Some(&index))).expect_err("no matching version");
    assert_eq!(error.code, "NX0905", "{error}");
    assert!(error.message.contains("1.2.0"), "{error}");
}

#[test]
fn path_dependency_still_resolves_alongside_registry() {
    if !git_available() {
        return;
    }
    let root = temp_dir("mixed");
    let (repo, _commit, checksum) = mathlib_repo(&root);
    let index = write_index(&root, &repo, &checksum);
    // A plain path dependency next to the registry one.
    write(
        &root.join("helper/nexa.toml"),
        "[package]\nname = \"helper\"\nversion = \"0.1.0\"\nedition = \"1\"\n",
    );
    write(
        &root.join("helper/src/lib.nx"),
        "module helper;\n\npub fn one() -> i64 {\n    return 1;\n}\n",
    );
    let app = make_app(
        &root,
        "mathlib = \"^1.2\"\nhelper = { path = \"../helper\" }\n",
        "",
    );
    let resolution = resolve_with_options(&app, &options(&root, Some(&index)))
        .expect("mixed dependencies resolve");
    assert_eq!(resolution.packages.len(), 2);
    assert_eq!(
        resolution.package("helper").expect("helper").source,
        "../helper"
    );
    assert!(resolution
        .package("mathlib")
        .expect("mathlib")
        .source
        .starts_with("git+file://"));
}

#[test]
fn tampered_cache_git_config_is_refused() {
    if !git_available() {
        return;
    }
    let root = temp_dir("tamper-config");
    let (repo, _commit, checksum) = mathlib_repo(&root);
    let index = write_index(&root, &repo, &checksum);
    let app = make_app(&root, "mathlib = \"^1.2\"\n", "");
    let resolution = resolve_with_options(&app, &options(&root, Some(&index))).expect("resolves");

    // Plant a command-naming key in the cached checkout's local
    // config. A later fetch/checkout must refuse the checkout
    // instead of letting git run the command.
    let checkout = resolution.packages[0].dir.clone();
    // Append directly: `git config` itself is not the attacker.
    let config_path = checkout.join(".git").join("config");
    let mut config = std::fs::read_to_string(&config_path).expect("read config");
    config.push_str("[core]\n\tsshCommand = touch /tmp/nexa-pwned\n");
    std::fs::write(&config_path, config).expect("tamper config");
    let error = resolve_with_options(&app, &options(&root, Some(&index)))
        .expect_err("tampered config refused");
    assert_eq!(error.code, "NX0910", "{error}");
    assert!(error.message.contains("unexpected git config"), "{error}");
    assert!(error.message.contains("core.sshcommand"), "{error}");
}
