//! NPMX, the NEXA package manager (Milestone 9, Stage 3).
//!
//! NPMX resolves the `[dependencies]` of a project's `nexa.toml`
//! into a flat set of packages the compiler driver can load as
//! module roots, and pins them in a `nexa.lock` lockfile with
//! SHA-256 integrity checksums. See `docs/npmx.md` for the
//! user-facing reference and ADR 0007 for the design.
//!
//! What works today:
//!
//! - **Path dependencies**, transitive: `mathlib = { path =
//!   "../mathlib", version = "^1.2" }`. A dependency is a directory
//!   with `nexa.toml` and `src/lib.nx` (plus optional
//!   `src/<mod>.nx` submodules); `use mathlib::add;` and
//!   `use mathlib::extra::mul;` then resolve through the driver.
//!   A package name with `-` is imported with `_` instead.
//! - **Semver constraints** ([`semver`]): `^`, `~`, `>=`, `<=`,
//!   `>`, `<`, `=`, bare (caret), wildcards and comma ranges,
//!   checked against the dependency's actual `[package] version`.
//! - **Diamond deduplication**: the same package reached through
//!   several paths is one module root. Two different packages (or
//!   versions) claiming one name is an error listing every
//!   requirement — NPMX never picks one silently.
//! - **Cycle detection** with the full dependency chain.
//! - **`nexa.lock`** ([`lock`]): generated on the first
//!   check/build/run/test of a project with dependencies, verified
//!   exactly afterwards; changed sources stop the build with
//!   `NX0906` until `nexac update` re-locks.
//! - **`[link] libs`** native libraries from the root project and
//!   every dependency, collected for the native linker.
//!
//! What does not exist yet, and says so instead of faking it:
//! registry dependencies (`foo = "^1.2"` with no `path`) fail with
//! `NX0905`; there are no workspaces, no git dependencies, no
//! dev-dependencies and no version solver (path dependencies pin
//! exactly one version per name by construction).
//!
//! Diagnostics use the `NX09xx` range: `NX0901` dependency not
//! found, `NX0902` invalid manifest, `NX0903` version conflict or
//! unsatisfied constraint, `NX0904` dependency cycle, `NX0905`
//! registry dependency unsupported, `NX0906` lockfile out of date /
//! integrity mismatch, `NX0907` invalid version or constraint,
//! `NX0908` invalid lockfile.
//!
//! Zero external dependencies, like the rest of the workspace:
//! the TOML-subset parser, semver and SHA-256 are implemented here.

#![forbid(unsafe_code)]

pub mod lock;
pub mod manifest;
pub mod semver;
pub mod sha256;

use std::collections::HashMap;
use std::fmt;
use std::path::{Component, Path, PathBuf};

pub use lock::{ensure_lock, update_lock, LockOutcome, LockedPackage, Lockfile};
pub use manifest::{Dependency, Manifest};
pub use semver::{Constraint, Version};

/// A package-manager failure with a stable `NX09xx` code.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PackageError {
    pub code: &'static str,
    pub message: String,
}

impl PackageError {
    #[must_use]
    pub fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }

    /// Render as a compiler-style diagnostic line block:
    /// `error[NX0901]: ...` (message may span lines).
    #[must_use]
    pub fn render(&self) -> String {
        format!("error[{}]: {}\n", self.code, self.message)
    }
}

impl fmt::Display for PackageError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "error[{}]: {}", self.code, self.message)
    }
}

impl std::error::Error for PackageError {}

/// One resolved dependency package.
#[derive(Clone, Debug)]
pub struct ResolvedPackage {
    pub name: String,
    /// `use`-path segment (`-` in the name becomes `_`).
    pub module_name: String,
    pub version: Version,
    /// Canonical package directory.
    pub dir: PathBuf,
    /// Directory holding `lib.nx` (`<dir>/src`, or `<dir>` in the
    /// fallback layout) — the driver module-root directory.
    pub src_dir: PathBuf,
    /// Package directory relative to the root project,
    /// `/`-separated (as recorded in `nexa.lock`).
    pub source: String,
    /// Names of this package's own dependencies, in manifest order.
    pub dependencies: Vec<String>,
    /// `[link] libs` declared by this package.
    pub link_libs: Vec<String>,
    /// `sha256:<hex>` over the package sources (see [`lock`]).
    pub checksum: String,
    /// Every requirement that pulled this package in:
    /// `(requiring package, constraint as written)`.
    pub requirements: Vec<(String, String)>,
}

/// The result of resolving a project's dependencies.
#[derive(Clone, Debug)]
pub struct Resolution {
    pub root_name: String,
    pub root_module_name: String,
    pub root_version: Version,
    /// Canonical root project directory.
    pub root_dir: PathBuf,
    /// Root project's direct dependency names, in manifest order.
    pub root_dependencies: Vec<String>,
    /// All resolved packages, sorted by name. The root project is
    /// not included.
    pub packages: Vec<ResolvedPackage>,
    /// `[link] libs` from the root and every dependency,
    /// deduplicated in first-seen order.
    pub link_libs: Vec<String>,
    /// Non-fatal warnings (unknown manifest editions).
    pub warnings: Vec<String>,
}

impl Resolution {
    #[must_use]
    pub fn package(&self, name: &str) -> Option<&ResolvedPackage> {
        self.packages.iter().find(|p| p.name == name)
    }

    /// Render the dependency tree (`nexac tree` output). A package
    /// already shown elsewhere is marked `(*)` and not expanded
    /// again.
    #[must_use]
    pub fn render_tree(&self) -> String {
        use std::fmt::Write as _;
        let mut out = format!("{} {}\n", self.root_name, self.root_version);
        let mut shown: Vec<String> = Vec::new();
        let count = self.root_dependencies.len();
        for (index, name) in self.root_dependencies.iter().enumerate() {
            self.render_node(name, "", index + 1 == count, &mut shown, &mut out);
        }
        if count == 0 {
            let _ = writeln!(out, "(no dependencies)");
        }
        out
    }

    fn render_node(
        &self,
        name: &str,
        prefix: &str,
        last: bool,
        shown: &mut Vec<String>,
        out: &mut String,
    ) {
        use std::fmt::Write as _;
        let branch = if last { "└── " } else { "├── " };
        let Some(package) = self.package(name) else {
            let _ = writeln!(out, "{prefix}{branch}{name} (unresolved)");
            return;
        };
        if shown.contains(&package.name) {
            let _ = writeln!(
                out,
                "{prefix}{branch}{} {} ({}) (*)",
                package.name, package.version, package.source
            );
            return;
        }
        shown.push(package.name.clone());
        let _ = writeln!(
            out,
            "{prefix}{branch}{} {} ({})",
            package.name, package.version, package.source
        );
        let child_prefix = format!("{prefix}{}", if last { "    " } else { "│   " });
        let count = package.dependencies.len();
        for (index, child) in package.dependencies.iter().enumerate() {
            self.render_node(child, &child_prefix, index + 1 == count, shown, out);
        }
    }
}

/// Resolve the dependencies of the project in `root_dir` (which
/// must contain `nexa.toml`).
///
/// # Errors
/// `NX09xx` [`PackageError`] for missing/invalid manifests,
/// missing dependencies, version conflicts, cycles, registry
/// dependencies and invalid versions/constraints.
pub fn resolve_project(root_dir: &Path) -> Result<Resolution, PackageError> {
    let manifest = load_root_manifest(root_dir)?;
    resolve_with_manifest(root_dir, &manifest)
}

/// Load the root project's manifest, with `NX09xx` errors.
///
/// # Errors
/// `NX0901` when `nexa.toml` is missing/unreadable, `NX0902` when
/// it does not parse.
pub fn load_root_manifest(root_dir: &Path) -> Result<Manifest, PackageError> {
    let path = root_dir.join("nexa.toml");
    if !path.is_file() {
        return Err(PackageError::new(
            "NX0901",
            format!(
                "no nexa.toml in {} (not a NEXA project)",
                root_dir.display()
            ),
        ));
    }
    manifest::load_manifest(root_dir).map_err(|message| PackageError::new("NX0902", message))
}

/// Resolve dependencies given an already-parsed root manifest (the
/// CLI parses it once during project detection).
///
/// # Errors
/// See [`resolve_project`].
pub fn resolve_with_manifest(
    root_dir: &Path,
    root_manifest: &Manifest,
) -> Result<Resolution, PackageError> {
    let root_dir = canonical(root_dir)?;
    let fallback = root_dir
        .file_name()
        .map_or_else(|| "main".to_owned(), |n| n.to_string_lossy().into_owned());
    let root_name = root_manifest.package_name(&fallback).to_owned();
    validate_package_name(&root_name, "the root project")?;
    let root_version = match &root_manifest.version {
        Some(text) => Version::parse(text).map_err(|message| {
            PackageError::new(
                "NX0907",
                format!(
                    "invalid [package] version in {}: {message}",
                    root_dir.display()
                ),
            )
        })?,
        None => Version::new(0, 0, 0),
    };
    let mut resolver = Resolver {
        root_dir: root_dir.clone(),
        root_name: root_name.clone(),
        packages: HashMap::new(),
        warnings: Vec::new(),
    };
    if let Some(warning) = manifest::edition_warning(root_manifest) {
        resolver.warnings.push(warning);
    }
    validate_link_libs(&root_manifest.link_libs, &root_name)?;
    let mut link_libs = root_manifest.link_libs.clone();
    let root_dependencies: Vec<String> = root_manifest
        .dependencies
        .iter()
        .map(|d| d.name.clone())
        .collect();
    let mut stack = vec![root_name.clone()];
    for dependency in &root_manifest.dependencies {
        resolver.visit(dependency, &root_name, &root_dir, &mut stack)?;
    }
    let mut packages: Vec<ResolvedPackage> = resolver.packages.into_values().collect();
    packages.sort_by(|a, b| a.name.cmp(&b.name));
    // Module-name collisions after `-` -> `_` mapping (and against
    // the root package itself, which tests may import).
    let root_module_name = manifest::module_name(&root_name);
    let mut module_names: HashMap<String, String> = HashMap::new();
    module_names.insert(root_module_name.clone(), root_name.clone());
    for package in &packages {
        if let Some(other) = module_names.insert(package.module_name.clone(), package.name.clone())
        {
            return Err(PackageError::new(
                "NX0903",
                format!(
                    "packages `{other}` and `{}` both map to module name `{}`; rename one of them",
                    package.name, package.module_name
                ),
            ));
        }
        for lib in &package.link_libs {
            if !link_libs.contains(lib) {
                link_libs.push(lib.clone());
            }
        }
    }
    Ok(Resolution {
        root_name,
        root_module_name,
        root_version,
        root_dir,
        root_dependencies,
        packages,
        link_libs,
        warnings: resolver.warnings,
    })
}

struct Resolver {
    root_dir: PathBuf,
    root_name: String,
    packages: HashMap<String, ResolvedPackage>,
    warnings: Vec<String>,
}

impl Resolver {
    /// Resolve one dependency entry declared by `requirer` (whose
    /// package directory is `requirer_dir`). `stack` is the chain
    /// of package names from the root to `requirer`, for cycle
    /// detection.
    fn visit(
        &mut self,
        dependency: &Dependency,
        requirer: &str,
        requirer_dir: &Path,
        stack: &mut Vec<String>,
    ) -> Result<(), PackageError> {
        validate_package_name(&dependency.name, &format!("a dependency of `{requirer}`"))?;
        let constraint = match &dependency.version {
            Some(text) => Some(Constraint::parse(text).map_err(|message| {
                PackageError::new(
                    "NX0907",
                    format!(
                        "invalid version constraint for dependency `{}` of `{requirer}`: {message}",
                        dependency.name
                    ),
                )
            })?),
            None => None,
        };
        let Some(path) = &dependency.path else {
            return Err(PackageError::new(
                "NX0905",
                format!(
                    "dependency `{}` of `{requirer}` is a registry dependency ({}), \
                     but registry dependencies are not available yet; use a path dependency: \
                     {} = {{ path = \"../{}\", version = \"{}\" }}",
                    dependency.name,
                    dependency
                        .version
                        .as_deref()
                        .map_or_else(|| "no version".to_owned(), |v| format!("version \"{v}\"")),
                    dependency.name,
                    dependency.name,
                    dependency.version.as_deref().unwrap_or("*"),
                ),
            ));
        };
        if path.trim().is_empty() {
            return Err(PackageError::new(
                "NX0902",
                format!(
                    "dependency `{}` of `{requirer}` has an empty `path`",
                    dependency.name
                ),
            ));
        }
        let dir = requirer_dir.join(path);
        let dir = canonical(&dir).map_err(|_| {
            PackageError::new(
                "NX0901",
                format!(
                    "dependency `{}` of `{requirer}` not found at {} (path \"{path}\")",
                    dependency.name,
                    dir.display()
                ),
            )
        })?;
        // A dependency with the root project's name: pointing back
        // at the root is a cycle; pointing elsewhere is a name
        // conflict (two packages, one module name).
        if dependency.name == self.root_name {
            if dir == self.root_dir {
                let mut chain = stack.clone();
                chain.push(dependency.name.clone());
                return Err(PackageError::new(
                    "NX0904",
                    format!("dependency cycle: {}", chain.join(" -> ")),
                ));
            }
            return Err(PackageError::new(
                "NX0903",
                format!(
                    "dependency `{}` of `{requirer}` has the same name as the root project                      but points at {}",
                    dependency.name,
                    dir.display()
                ),
            ));
        }
        // Cycle: the dependency is already on the chain from the
        // root (including a package depending on itself).
        if stack.contains(&dependency.name) {
            let mut chain = stack.clone();
            chain.push(dependency.name.clone());
            return Err(PackageError::new(
                "NX0904",
                format!("dependency cycle: {}", chain.join(" -> ")),
            ));
        }
        if self.visit_repeat(dependency, requirer, &dir, constraint.as_ref())? {
            return Ok(());
        }

        self.visit_new(dependency, requirer, &dir, constraint.as_ref(), stack)
    }

    /// Diamond / repeat visit: `Ok(true)` when the package was
    /// already resolved (and this requirement checks out),
    /// `Ok(false)` when it still needs resolving.
    fn visit_repeat(
        &mut self,
        dependency: &Dependency,
        requirer: &str,
        dir: &Path,
        constraint: Option<&Constraint>,
    ) -> Result<bool, PackageError> {
        // Already resolved: it must be the same package directory
        // and satisfy this requirement too.
        let Some(existing) = self.packages.get_mut(&dependency.name) else {
            return Ok(false);
        };
        if existing.dir != dir {
            let mut requirements: Vec<String> = existing
                .requirements
                .iter()
                .map(|(by, req)| format!("`{by}` requires {} \"{req}\"", existing.name))
                .collect();
            requirements.push(format!(
                "`{requirer}` requires {} \"{}\"",
                dependency.name,
                dependency.version.as_deref().unwrap_or("*")
            ));
            return Err(PackageError::new(
                "NX0903",
                format!(
                    "conflicting versions of dependency `{}`: {} resolves to {} {}, \
                         but `{requirer}` points at {}\nrequirements:\n  {}",
                    dependency.name,
                    dependency.name,
                    existing.version,
                    existing.dir.display(),
                    dir.display(),
                    requirements.join("\n  "),
                ),
            ));
        }
        check_constraint(&dependency.name, requirer, constraint, existing.version)?;
        existing.requirements.push((
            requirer.to_owned(),
            dependency.version.clone().unwrap_or_else(|| "*".to_owned()),
        ));
        Ok(true)
    }

    /// Resolve a dependency not seen before: load and validate its
    /// manifest, record the package, then recurse into its own
    /// dependencies.
    fn visit_new(
        &mut self,
        dependency: &Dependency,
        requirer: &str,
        dir: &Path,
        constraint: Option<&Constraint>,
        stack: &mut Vec<String>,
    ) -> Result<(), PackageError> {
        let dir = dir.to_path_buf();
        let manifest = load_dependency_manifest(&dependency.name, requirer, &dir)?;
        let declared_name = manifest.name.clone().ok_or_else(|| {
            PackageError::new(
                "NX0902",
                format!(
                    "dependency `{}` at {} does not declare [package] name in nexa.toml",
                    dependency.name,
                    dir.display()
                ),
            )
        })?;
        if declared_name != dependency.name {
            return Err(PackageError::new(
                "NX0902",
                format!(
                    "dependency name mismatch: `{requirer}` depends on `{}` but {} declares \
                     [package] name = \"{declared_name}\"",
                    dependency.name,
                    dir.display()
                ),
            ));
        }
        let version_text = manifest.version.clone().ok_or_else(|| {
            PackageError::new(
                "NX0902",
                format!(
                    "dependency `{}` at {} does not declare [package] version in nexa.toml",
                    dependency.name,
                    dir.display()
                ),
            )
        })?;
        let version = Version::parse(&version_text).map_err(|message| {
            PackageError::new(
                "NX0907",
                format!(
                    "invalid [package] version of dependency `{}`: {message}",
                    dependency.name
                ),
            )
        })?;
        check_constraint(&dependency.name, requirer, constraint, version)?;
        let src_dir = package_src_dir(&dependency.name, &dir)?;
        validate_link_libs(&manifest.link_libs, &dependency.name)?;
        if let Some(warning) = manifest::edition_warning(&manifest) {
            self.warnings.push(format!(
                "warning: dependency `{}`: {}",
                dependency.name,
                warning.trim_start_matches("warning: ")
            ));
        }
        let checksum = lock::package_checksum(&dir)?;
        let dependencies: Vec<String> = manifest
            .dependencies
            .iter()
            .map(|d| d.name.clone())
            .collect();
        self.packages.insert(
            dependency.name.clone(),
            ResolvedPackage {
                name: dependency.name.clone(),
                module_name: manifest::module_name(&dependency.name),
                version,
                dir: dir.clone(),
                src_dir,
                source: relative_source(&self.root_dir, &dir),
                dependencies,
                link_libs: manifest.link_libs.clone(),
                checksum,
                requirements: vec![(
                    requirer.to_owned(),
                    dependency.version.clone().unwrap_or_else(|| "*".to_owned()),
                )],
            },
        );
        stack.push(dependency.name.clone());
        let result = manifest
            .dependencies
            .iter()
            .try_for_each(|child| self.visit(child, &dependency.name, &dir, stack));
        stack.pop();
        result
    }
}

fn check_constraint(
    name: &str,
    requirer: &str,
    constraint: Option<&Constraint>,
    version: Version,
) -> Result<(), PackageError> {
    if let Some(constraint) = constraint {
        if !constraint.matches(version) {
            return Err(PackageError::new(
                "NX0903",
                format!(
                    "dependency `{name}` is version {version}, which does not satisfy \
                     \"{constraint}\" required by `{requirer}`"
                ),
            ));
        }
    }
    Ok(())
}

fn load_dependency_manifest(
    name: &str,
    requirer: &str,
    dir: &Path,
) -> Result<Manifest, PackageError> {
    if !dir.join("nexa.toml").is_file() {
        return Err(PackageError::new(
            "NX0901",
            format!(
                "dependency `{name}` of `{requirer}` at {} has no nexa.toml \
                 (not a NEXA package)",
                dir.display()
            ),
        ));
    }
    manifest::load_manifest(dir).map_err(|message| PackageError::new("NX0902", message))
}

/// Directory holding `lib.nx`: `<dir>/src` normally, `<dir>` itself
/// in the fallback layout.
fn package_src_dir(name: &str, dir: &Path) -> Result<PathBuf, PackageError> {
    let src = dir.join("src");
    if src.join("lib.nx").is_file() {
        return Ok(src);
    }
    if dir.join("lib.nx").is_file() {
        return Ok(dir.to_path_buf());
    }
    Err(PackageError::new(
        "NX0901",
        format!(
            "dependency `{name}` at {} has no src/lib.nx (a library package needs \
             src/lib.nx; submodules live beside it as src/<mod>.nx)",
            dir.display()
        ),
    ))
}

fn validate_package_name(name: &str, what: &str) -> Result<(), PackageError> {
    if manifest::valid_package_name(name) {
        Ok(())
    } else {
        Err(PackageError::new(
            "NX0902",
            format!(
                "invalid package name `{name}` for {what} \
                 (letters, digits, '-' and '_', starting with a letter)"
            ),
        ))
    }
}

fn validate_link_libs(libs: &[String], package: &str) -> Result<(), PackageError> {
    for lib in libs {
        let valid = !lib.is_empty()
            && !lib.starts_with('-')
            && !lib.starts_with('.')
            && lib
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '+'));
        if !valid {
            return Err(PackageError::new(
                "NX0902",
                format!(
                    "invalid [link] lib `{lib}` in package `{package}` \
                     (library names only, e.g. libs = [\"m\"])"
                ),
            ));
        }
    }
    Ok(())
}

fn canonical(dir: &Path) -> Result<PathBuf, PackageError> {
    std::fs::canonicalize(dir)
        .map_err(|e| PackageError::new("NX0901", format!("cannot access {}: {e}", dir.display())))
}

/// `dir` relative to `root` with `/` separators (`../mathlib`,
/// `vendor/lib`, `.` for the root itself). Both paths are expected
/// canonical, so this is a lexical computation.
#[must_use]
pub fn relative_source(root: &Path, dir: &Path) -> String {
    let root_parts: Vec<String> = root
        .components()
        .filter_map(|c| match c {
            Component::Normal(part) => Some(part.to_string_lossy().into_owned()),
            _ => None,
        })
        .collect();
    let dir_parts: Vec<String> = dir
        .components()
        .filter_map(|c| match c {
            Component::Normal(part) => Some(part.to_string_lossy().into_owned()),
            _ => None,
        })
        .collect();
    let common = root_parts
        .iter()
        .zip(&dir_parts)
        .take_while(|(a, b)| a == b)
        .count();
    let mut parts: Vec<String> = vec!["..".to_owned(); root_parts.len() - common];
    parts.extend(dir_parts[common..].iter().cloned());
    if parts.is_empty() {
        ".".to_owned()
    } else {
        parts.join("/")
    }
}
