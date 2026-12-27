//! NPMX resolution + lockfile integration tests on temp package
//! trees (no compiler involved; the CLI tests drive `nexac`).

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use nexa_npmx::{ensure_lock, resolve_project, update_lock, LockOutcome};

static COUNTER: AtomicU64 = AtomicU64::new(0);

fn temp_dir(label: &str) -> PathBuf {
    let unique = COUNTER.fetch_add(1, Ordering::SeqCst);
    let dir =
        std::env::temp_dir().join(format!("nexa-npmx-{label}-{}-{unique}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

fn write(path: &Path, contents: &str) {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).expect("create parent");
    }
    std::fs::write(path, contents).expect("write file");
}

/// A library package `<root>/<name>` with `src/lib.nx`.
fn library(root: &Path, name: &str, version: &str, dependencies: &str) -> PathBuf {
    let dir = root.join(name);
    write(
        &dir.join("nexa.toml"),
        &format!("[package]\nname = \"{name}\"\nversion = \"{version}\"\nedition = \"1\"\n{dependencies}"),
    );
    write(
        &dir.join("src/lib.nx"),
        &format!("module {name};\n\npub fn value() -> i64 {{\n    return 1;\n}}\n"),
    );
    dir
}

/// An app project `<root>/app` with the given `[dependencies]` body.
fn make_app(root: &Path, dependencies: &str) -> PathBuf {
    let dir = root.join("app");
    write(
        &dir.join("nexa.toml"),
        &format!(
            "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"1\"\n\n[dependencies]\n{dependencies}"
        ),
    );
    write(
        &dir.join("src/main.nx"),
        "module main;\n\nfn main() -> i32 {\n    return 0;\n}\n",
    );
    dir
}

#[test]
fn resolves_path_dependency_with_constraint() {
    let root = temp_dir("basic");
    library(&root, "mathlib", "1.2.0", "");
    let app = make_app(
        &root,
        "mathlib = { path = \"../mathlib\", version = \"^1.2\" }\n",
    );
    let resolution = resolve_project(&app).expect("resolves");
    assert_eq!(resolution.packages.len(), 1);
    let package = &resolution.packages[0];
    assert_eq!(package.name, "mathlib");
    assert_eq!(package.version.to_string(), "1.2.0");
    assert_eq!(package.source, "../mathlib");
    assert!(package.src_dir.ends_with("mathlib/src"));
    assert!(package.checksum.starts_with("sha256:"));
    assert_eq!(package.checksum.len(), "sha256:".len() + 64);
    let tree = resolution.render_tree();
    assert!(tree.contains("app 0.1.0"), "{tree}");
    assert!(tree.contains("mathlib 1.2.0 (../mathlib)"), "{tree}");
}

#[test]
fn transitive_and_diamond_dependencies_deduplicate() {
    let root = temp_dir("diamond");
    library(&root, "base", "1.0.0", "");
    library(
        &root,
        "left",
        "1.0.0",
        "\n[dependencies]\nbase = { path = \"../base\", version = \"^1\" }\n",
    );
    library(
        &root,
        "right",
        "1.0.0",
        "\n[dependencies]\nbase = { path = \"../base\" }\n",
    );
    let app = make_app(
        &root,
        "left = { path = \"../left\" }\nright = { path = \"../right\" }\n",
    );
    let resolution = resolve_project(&app).expect("resolves");
    let names: Vec<&str> = resolution
        .packages
        .iter()
        .map(|p| p.name.as_str())
        .collect();
    assert_eq!(names, ["base", "left", "right"]);
    let base = resolution.package("base").expect("base");
    assert_eq!(base.requirements.len(), 2, "both requirers recorded");
    let tree = resolution.render_tree();
    assert!(tree.contains("base 1.0.0 (../base) (*)"), "{tree}");
}

#[test]
fn conflicting_packages_with_same_name_error() {
    let root = temp_dir("conflict");
    library(&root.join("one"), "shared", "1.0.0", "");
    library(&root.join("two"), "shared", "2.0.0", "");
    library(
        &root,
        "wrapper",
        "1.0.0",
        "\n[dependencies]\nshared = { path = \"../two/shared\", version = \"^2\" }\n",
    );
    let app = make_app(
        &root,
        "shared = { path = \"../one/shared\", version = \"^1\" }\nwrapper = { path = \"../wrapper\" }\n",
    );
    let error = resolve_project(&app).expect_err("conflict");
    assert_eq!(error.code, "NX0903");
    assert!(error.message.contains("conflicting versions"), "{error}");
    assert!(error.message.contains("`app` requires shared"), "{error}");
    assert!(
        error.message.contains("`wrapper` requires shared"),
        "{error}"
    );
}

#[test]
fn unsatisfied_constraint_errors() {
    let root = temp_dir("unsatisfied");
    library(&root, "mathlib", "2.0.0", "");
    let app = make_app(
        &root,
        "mathlib = { path = \"../mathlib\", version = \"^1.2\" }\n",
    );
    let error = resolve_project(&app).expect_err("unsatisfied");
    assert_eq!(error.code, "NX0903");
    assert!(error.message.contains("does not satisfy"), "{error}");
    assert!(error.message.contains("2.0.0"), "{error}");
}

#[test]
fn cycle_is_detected_with_chain() {
    let root = temp_dir("cycle");
    library(
        &root,
        "aaa",
        "1.0.0",
        "\n[dependencies]\nbbb = { path = \"../bbb\" }\n",
    );
    library(
        &root,
        "bbb",
        "1.0.0",
        "\n[dependencies]\naaa = { path = \"../aaa\" }\n",
    );
    let app = make_app(&root, "aaa = { path = \"../aaa\" }\n");
    let error = resolve_project(&app).expect_err("cycle");
    assert_eq!(error.code, "NX0904");
    assert!(
        error.message.contains("app -> aaa -> bbb -> aaa"),
        "{error}"
    );
}

#[test]
fn missing_and_mismatched_dependencies_error() {
    let root = temp_dir("missing");
    let app = make_app(&root, "ghost = { path = \"../ghost\" }\n");
    let error = resolve_project(&app).expect_err("missing");
    assert_eq!(error.code, "NX0901");
    assert!(error.message.contains("ghost"), "{error}");

    let root = temp_dir("mismatch");
    library(&root, "actual", "1.0.0", "");
    let app = make_app(&root, "renamed = { path = \"../actual\" }\n");
    let error = resolve_project(&app).expect_err("mismatch");
    assert_eq!(error.code, "NX0902");
    assert!(error.message.contains("name mismatch"), "{error}");
    assert!(error.message.contains("actual"), "{error}");

    // Directory exists but is not a package.
    let root = temp_dir("notpkg");
    std::fs::create_dir_all(root.join("plain")).expect("mkdir");
    let app = make_app(&root, "plain = { path = \"../plain\" }\n");
    let error = resolve_project(&app).expect_err("not a package");
    assert_eq!(error.code, "NX0901");
    assert!(error.message.contains("no nexa.toml"), "{error}");

    // Package without src/lib.nx.
    let root = temp_dir("nolib");
    write(
        &root.join("nolib/nexa.toml"),
        "[package]\nname = \"nolib\"\nversion = \"1.0.0\"\n",
    );
    let app = make_app(&root, "nolib = { path = \"../nolib\" }\n");
    let error = resolve_project(&app).expect_err("no lib");
    assert_eq!(error.code, "NX0901");
    assert!(error.message.contains("src/lib.nx"), "{error}");
}

#[test]
fn registry_dependency_is_a_clear_diagnostic() {
    let root = temp_dir("registry");
    let app = make_app(&root, "serde = \"^1.0\"\n");
    let error = resolve_project(&app).expect_err("no index configured");
    assert_eq!(error.code, "NX0905");
    assert!(
        error.message.contains("no registry index is configured"),
        "{error}"
    );
    assert!(error.message.contains("[registry] index"), "{error}");
}

#[test]
fn invalid_version_and_constraint_error() {
    let root = temp_dir("badver");
    library(&root, "mathlib", "1.2", "");
    let app = make_app(&root, "mathlib = { path = \"../mathlib\" }\n");
    let error = resolve_project(&app).expect_err("partial version");
    assert_eq!(error.code, "NX0907");

    let root = temp_dir("badconstraint");
    library(&root, "mathlib", "1.2.0", "");
    let app = make_app(
        &root,
        "mathlib = { path = \"../mathlib\", version = \"^^1\" }\n",
    );
    let error = resolve_project(&app).expect_err("bad constraint");
    assert_eq!(error.code, "NX0907");
}

#[test]
fn lockfile_generates_verifies_and_detects_tampering() {
    let root = temp_dir("lock");
    let mathlib = library(&root, "mathlib", "1.2.0", "");
    let app = make_app(
        &root,
        "mathlib = { path = \"../mathlib\", version = \"^1.2\" }\n",
    );

    let resolution = resolve_project(&app).expect("resolves");
    assert_eq!(
        ensure_lock(&app, &resolution).expect("generate"),
        LockOutcome::Generated
    );
    let lock_text = std::fs::read_to_string(app.join("nexa.lock")).expect("lock exists");
    assert!(lock_text.contains("name = \"mathlib\""), "{lock_text}");
    assert!(lock_text.contains("source = \"../mathlib\""), "{lock_text}");
    assert!(lock_text.contains("checksum = \"sha256:"), "{lock_text}");

    // Second time: verifies.
    let resolution = resolve_project(&app).expect("resolves again");
    assert_eq!(
        ensure_lock(&app, &resolution).expect("verify"),
        LockOutcome::Verified
    );

    // Tamper with the dependency source: integrity error.
    write(
        &mathlib.join("src/lib.nx"),
        "module mathlib;\n\npub fn value() -> i64 {\n    return 2;\n}\n",
    );
    let resolution = resolve_project(&app).expect("still resolves");
    let error = ensure_lock(&app, &resolution).expect_err("tamper detected");
    assert_eq!(error.code, "NX0906");
    assert!(error.message.contains("checksum mismatch"), "{error}");
    assert!(error.message.contains("nexac update"), "{error}");

    // Update re-locks; verification passes again.
    assert!(update_lock(&app, &resolution).expect("update"));
    let resolution = resolve_project(&app).expect("resolves after update");
    assert_eq!(
        ensure_lock(&app, &resolution).expect("verify after update"),
        LockOutcome::Verified
    );
}

#[test]
fn lockfile_detects_added_and_removed_dependencies() {
    let root = temp_dir("lockdeps");
    library(&root, "mathlib", "1.0.0", "");
    library(&root, "helper", "1.0.0", "");
    let app = make_app(&root, "mathlib = { path = \"../mathlib\" }\n");
    let resolution = resolve_project(&app).expect("resolves");
    ensure_lock(&app, &resolution).expect("generate");

    // Add a dependency without updating the lock.
    write(
        &app.join("nexa.toml"),
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"1\"\n\n[dependencies]\n\
         mathlib = { path = \"../mathlib\" }\nhelper = { path = \"../helper\" }\n",
    );
    let resolution = resolve_project(&app).expect("resolves with helper");
    let error = ensure_lock(&app, &resolution).expect_err("stale lock");
    assert_eq!(error.code, "NX0906");
    assert!(error.message.contains("helper"), "{error}");

    // Remove all dependencies: stale lock is an error, update clears it.
    write(
        &app.join("nexa.toml"),
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"1\"\n",
    );
    let resolution = resolve_project(&app).expect("resolves empty");
    let error = ensure_lock(&app, &resolution).expect_err("stale lock");
    assert_eq!(error.code, "NX0906");
    assert!(!update_lock(&app, &resolution).expect("update clears"));
    assert!(!app.join("nexa.lock").exists());
    assert_eq!(
        ensure_lock(&app, &resolution).expect("no lock needed"),
        LockOutcome::NotNeeded
    );
}

#[test]
fn link_libs_are_collected_and_validated() {
    let root = temp_dir("link");
    let mathlib = library(
        &root,
        "mathlib",
        "1.0.0",
        "\n[link]\nlibs = [\"m\", \"ssl\"]\n",
    );
    let _ = mathlib;
    let app_dir = root.join("app");
    write(
        &app_dir.join("nexa.toml"),
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"1\"\n\n\
         [dependencies]\nmathlib = { path = \"../mathlib\" }\n\n[link]\nlibs = [\"m\", \"z\"]\n",
    );
    write(
        &app_dir.join("src/main.nx"),
        "module main;\n\nfn main() -> i32 {\n    return 0;\n}\n",
    );
    let resolution = resolve_project(&app_dir).expect("resolves");
    assert_eq!(resolution.link_libs, ["m", "z", "ssl"]);

    // Flag-injection-shaped lib names are rejected.
    write(
        &app_dir.join("nexa.toml"),
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\n\n[link]\nlibs = [\"-oProxyCommand\"]\n",
    );
    let error = resolve_project(&app_dir).expect_err("bad lib");
    assert_eq!(error.code, "NX0902");
}

#[test]
fn hyphenated_package_maps_to_underscore_module() {
    let root = temp_dir("hyphen");
    let dir = root.join("math-lib");
    write(
        &dir.join("nexa.toml"),
        "[package]\nname = \"math-lib\"\nversion = \"1.0.0\"\n",
    );
    write(
        &dir.join("src/lib.nx"),
        "module math_lib;\n\npub fn value() -> i64 {\n    return 1;\n}\n",
    );
    let app = make_app(&root, "math-lib = { path = \"../math-lib\" }\n");
    let resolution = resolve_project(&app).expect("resolves");
    assert_eq!(resolution.packages[0].module_name, "math_lib");
}
