//! `nexac publish` + version-solver integration tests: real
//! packages published into a real local index, then resolved as
//! registry dependencies (cloned through the system `git`).
//! Skipped when `git` is not installed, like the registry tests.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

use nexa_npmx::{publish_package, resolve_with_options, PublishOptions, ResolveOptions, Version};

static COUNTER: AtomicU64 = AtomicU64::new(0);

fn temp_dir(label: &str) -> PathBuf {
    let unique = COUNTER.fetch_add(1, Ordering::SeqCst);
    let dir = std::env::temp_dir().join(format!(
        "nexa-npmx-publish-{label}-{}-{unique}",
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

/// A library package directory `<root>/<name>` at `version`, with
/// extra manifest text (e.g. a `[dependencies]` section) and a
/// `value()` returning `value`.
fn library(root: &Path, name: &str, version: &str, extra_manifest: &str, value: i64) -> PathBuf {
    let dir = root.join(name);
    write(
        &dir.join("nexa.toml"),
        &format!(
            "[package]\nname = \"{name}\"\nversion = \"{version}\"\nedition = \"1\"\n{extra_manifest}"
        ),
    );
    write(
        &dir.join("src/lib.nx"),
        &format!("module {name};\n\npub fn value() -> i64 {{\n    return {value};\n}}\n"),
    );
    dir
}

fn publish(dir: &Path, index: &Path) -> nexa_npmx::Published {
    publish_package(
        dir,
        dir,
        &PublishOptions {
            index: Some(index.display().to_string()),
            force: false,
            dry_run: false,
        },
    )
    .expect("publish succeeds")
}

fn app(root: &Path, dependencies: &str, index: &Path) -> PathBuf {
    let dir = root.join("app");
    write(
        &dir.join("nexa.toml"),
        &format!(
            "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"1\"\n\n\
             [dependencies]\n{dependencies}\n\n[registry]\nindex = \"{}\"\n",
            index.display()
        ),
    );
    write(
        &dir.join("src/main.nx"),
        "module main;\n\nfn main() -> i32 {\n    return 0;\n}\n",
    );
    dir
}

fn resolve(dir: &Path, root: &Path) -> Result<nexa_npmx::Resolution, nexa_npmx::PackageError> {
    resolve_with_options(
        dir,
        &ResolveOptions {
            cache_dir: Some(root.join("cache")),
            index: None,
            ..ResolveOptions::default()
        },
    )
}

#[test]
fn publish_then_resolve_registry_dependency() {
    if !git_available() {
        eprintln!("skipping: git unavailable");
        return;
    }
    let root = temp_dir("basic");
    let index = root.join("reg/nexa-index.toml");
    let mathlib = library(&root, "mathlib", "1.2.0", "", 42);
    write(&mathlib.join("README.md"), "# mathlib\n");
    write(&mathlib.join("notes.txt"), "not published\n");

    let published = publish(&mathlib, &index);
    assert_eq!(published.name, "mathlib");
    assert_eq!(published.version, Version::new(1, 2, 0));
    assert!(published.commit.is_some());
    assert!(index.is_file());
    assert!(published.package_dir.join("src/lib.nx").is_file());
    assert!(published.package_dir.join("README.md").is_file());
    assert!(
        !published.package_dir.join("notes.txt").exists(),
        "only checksum-covered sources (+README) are published"
    );
    let index_text = std::fs::read_to_string(&index).expect("read index");
    assert!(
        index_text.contains("git = \"packages/mathlib-1.2.0\""),
        "{index_text}"
    );
    assert!(index_text.contains(&published.checksum), "{index_text}");

    let app = app(&root, "mathlib = \"^1.2\"\n", &index);
    let resolution = resolve(&app, &root).expect("resolves published package");
    let package = resolution.package("mathlib").expect("mathlib resolved");
    assert_eq!(package.version, Version::new(1, 2, 0));
    assert_eq!(package.checksum, published.checksum);
}

#[test]
fn publish_refuses_duplicate_and_dry_run_writes_nothing() {
    if !git_available() {
        eprintln!("skipping: git unavailable");
        return;
    }
    let root = temp_dir("duplicate");
    let index = root.join("reg/nexa-index.toml");
    let mathlib = library(&root, "mathlib", "1.2.0", "", 42);

    let dry = publish_package(
        &mathlib,
        &root,
        &PublishOptions {
            index: Some(index.display().to_string()),
            force: false,
            dry_run: true,
        },
    )
    .expect("dry run");
    assert!(dry.commit.is_none());
    assert!(
        dry.entry_text.contains("name = \"mathlib\""),
        "{}",
        dry.entry_text
    );
    assert!(!index.exists(), "dry run must not create the index");
    assert!(!dry.package_dir.exists(), "dry run must not copy sources");

    publish(&mathlib, &index);
    let error = publish_package(
        &mathlib,
        &root,
        &PublishOptions {
            index: Some(index.display().to_string()),
            force: false,
            dry_run: false,
        },
    )
    .expect_err("duplicate refused");
    assert_eq!(error.code, "NX0912", "{error}");
    assert!(error.message.contains("--force"), "{error}");

    // --force replaces the entry (and only that entry).
    write(
        &mathlib.join("src/lib.nx"),
        "module mathlib;\n\npub fn value() -> i64 {\n    return 43;\n}\n",
    );
    let forced = publish_package(
        &mathlib,
        &root,
        &PublishOptions {
            index: Some(index.display().to_string()),
            force: true,
            dry_run: false,
        },
    )
    .expect("force republish");
    assert!(forced.replaced);
    let index_text = std::fs::read_to_string(&index).expect("read index");
    assert_eq!(index_text.matches("[[package]]").count(), 1, "{index_text}");
    assert!(index_text.contains(&forced.checksum), "{index_text}");
}

#[test]
fn publish_refuses_path_dependencies_and_non_libraries() {
    let root = temp_dir("refusals");
    let index = root.join("reg/nexa-index.toml");

    let with_path_dep = library(
        &root,
        "wrapper",
        "1.0.0",
        "\n[dependencies]\nhelper = { path = \"../helper\", version = \"^1\" }\n",
        1,
    );
    let error = publish_package(
        &with_path_dep,
        &root,
        &PublishOptions {
            index: Some(index.display().to_string()),
            force: false,
            dry_run: false,
        },
    )
    .expect_err("path dep refused");
    assert_eq!(error.code, "NX0912", "{error}");
    assert!(error.message.contains("path dependency"), "{error}");

    let app_only = root.join("tool");
    write(
        &app_only.join("nexa.toml"),
        "[package]\nname = \"tool\"\nversion = \"0.1.0\"\nedition = \"1\"\n",
    );
    write(
        &app_only.join("src/main.nx"),
        "module main;\n\nfn main() -> i32 {\n    return 0;\n}\n",
    );
    let error = publish_package(
        &app_only,
        &root,
        &PublishOptions {
            index: Some(index.display().to_string()),
            force: false,
            dry_run: false,
        },
    )
    .expect_err("non-library refused");
    assert_eq!(error.code, "NX0912", "{error}");
    assert!(error.message.contains("src/lib.nx"), "{error}");
}

/// The solver diamond: app wants helper ^1.2 (highest listed is
/// 1.5.0) and wrapper, which needs helper <1.3. Per-requirement
/// highest-first selection conflicts; the solver picks 1.2.0.
#[test]
fn solver_resolves_registry_diamond() {
    if !git_available() {
        eprintln!("skipping: git unavailable");
        return;
    }
    let root = temp_dir("diamond");
    let index = root.join("reg/nexa-index.toml");

    let helper = library(&root, "helper", "1.2.0", "", 12);
    publish(&helper, &index);
    let helper = library(&root, "helper", "1.5.0", "", 15);
    publish(&helper, &index);
    let wrapper = library(
        &root,
        "wrapper",
        "1.0.0",
        "\n[dependencies]\nhelper = \"<1.3\"\n",
        1,
    );
    let published = publish(&wrapper, &index);
    assert!(
        published
            .entry_text
            .contains("dependencies = [\"helper <1.3\"]"),
        "{}",
        published.entry_text
    );

    // helper is listed first on purpose: visiting it first at the
    // highest version (1.5.0) is what used to conflict.
    let app = app(&root, "helper = \"^1.2\"\nwrapper = \"^1\"\n", &index);
    let resolution = resolve(&app, &root).expect("diamond resolves");
    assert_eq!(
        resolution.package("helper").expect("helper").version,
        Version::new(1, 2, 0)
    );
    assert_eq!(
        resolution.package("wrapper").expect("wrapper").version,
        Version::new(1, 0, 0)
    );
}

#[test]
fn solver_conflict_lists_all_requirements() {
    if !git_available() {
        eprintln!("skipping: git unavailable");
        return;
    }
    let root = temp_dir("conflict");
    let index = root.join("reg/nexa-index.toml");

    let helper = library(&root, "helper", "1.2.0", "", 12);
    publish(&helper, &index);
    let wrapper = library(
        &root,
        "wrapper",
        "1.0.0",
        "\n[dependencies]\nhelper = \"<1.2\"\n",
        1,
    );
    publish(&wrapper, &index);

    let app = app(&root, "helper = \"^1.2\"\nwrapper = \"^1\"\n", &index);
    let error = resolve(&app, &root).expect_err("conflict");
    assert_eq!(error.code, "NX0903", "{error}");
    assert!(
        error.message.contains("`app` requires helper \"^1.2\""),
        "{error}"
    );
    assert!(
        error
            .message
            .contains("`wrapper 1.0.0` requires helper \"<1.2\""),
        "{error}"
    );
}

#[test]
fn publish_creates_manifest_configured_index() {
    if !git_available() {
        eprintln!("skipping: git unavailable");
        return;
    }
    let root = temp_dir("manifest-index");
    let mathlib = library(
        &root,
        "mathlib",
        "1.2.0",
        "\n[registry]\nindex = \"../reg/nexa-index.toml\"\n",
        42,
    );
    let published = publish_package(&mathlib, &root, &PublishOptions::default())
        .expect("publish creates the configured index");
    assert!(published.index_path.ends_with("reg/nexa-index.toml"));
    assert!(published.index_path.is_file());
    assert!(root.join("reg/nexa-index.toml").is_file());
}
