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
//! - **Git dependencies**: `mathlib = { git = "…", rev = "v1.2.0",
//!   version = "^1.2", checksum = "sha256:…" }`, cloned with the
//!   system `git` into the NPMX cache (see [`registry`]).
//! - **Registry dependencies** (`mathlib = "^1.2"`) resolved
//!   through a *local index file* (`[registry] index`, `NEXA_INDEX`
//!   or `nexac add --index`) listing each package version's git
//!   repository and checksum — `nexac add` pins the chosen package
//!   into `nexa.toml` as a git dependency with exact commit and
//!   checksum — or through a *hosted registry* (`[registry] url`,
//!   `NEXA_REGISTRY` or `--registry`, see [`hosted`]) when no local
//!   index is configured.
//! - **A version solver** ([`solver`]): before anything is cloned,
//!   registry requirements from the root project, readable path
//!   dependencies and index `dependencies` metadata are solved
//!   together (backtracking, highest versions first), so a diamond
//!   picks the highest version satisfying *every* constraint
//!   instead of failing on whichever requirement was visited
//!   second. Unsatisfiable sets fail with every conflicting
//!   requirement listed.
//! - **Publishing** ([`publish`], [`hosted`]): `nexac publish`
//!   copies a library package next to the local index file as a
//!   small git repository and appends its index entry (checksum +
//!   solver metadata), or uploads a checksum-verified bundle to a
//!   hosted registry with a bearer token; `nexac search` lists
//!   either, and `nexac install` vendors hosted packages into
//!   `vendor/` so builds work offline.
//!
//! What does not exist yet, and says so instead of faking it:
//! workspaces and dev-dependencies. One version per package name
//! per project remains the rule — the solver's job is finding
//! that version.
//!
//! Diagnostics use the `NX09xx` range: `NX0901` dependency not
//! found, `NX0902` invalid manifest, `NX0903` version conflict or
//! unsatisfied constraint, `NX0904` dependency cycle, `NX0905`
//! registry dependency with no index / not in the index, `NX0906`
//! lockfile out of date / integrity mismatch, `NX0907` invalid
//! version or constraint, `NX0908` invalid lockfile, `NX0909`
//! invalid/unreadable registry index, `NX0910` git clone/checkout
//! failure, `NX0911` checksum mismatch against an index/manifest
//! pin, `NX0912` publish refusal (duplicate version, path
//! dependency, not a library), `NX0913` hosted-registry failure
//! (transport, auth, malformed response, vendor conflict).
//!
//! Zero external dependencies, like the rest of the workspace:
//! the TOML-subset parser, semver and SHA-256 are implemented here.

#![forbid(unsafe_code)]

pub mod hosted;
pub mod lock;
pub mod manifest;
pub mod publish;
pub mod registry;
pub mod semver;
pub mod sha256;
pub mod solver;

use std::collections::HashMap;
use std::fmt;
use std::path::{Component, Path, PathBuf};

pub use hosted::{
    download_bundle, fetch_index as fetch_hosted_index, install_hosted, publish_hosted,
    registry_token, registry_url, search_hosted, Bundle, HostedEntry, HostedPublished, Installed,
    InstalledPackage,
};
pub use lock::{ensure_lock, update_lock, LockOutcome, LockedPackage, Lockfile};
pub use manifest::{Dependency, Manifest};
pub use publish::{publish_package, PublishOptions, Published};
pub use registry::{Index, IndexDependency, IndexEntry, ResolveOptions};
pub use semver::{Constraint, Version};
pub use solver::{solve as solve_versions, Requirement};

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
    /// `/`-separated (as recorded in `nexa.lock`). For git and
    /// registry dependencies this is `git+<url>#<commit>` instead,
    /// pinning the exact commit that was resolved.
    pub source: String,
    /// Git origin for git/registry dependencies, `None` for path
    /// dependencies.
    pub git: Option<GitSource>,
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

/// Where a git/registry dependency was cloned from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GitSource {
    pub url: String,
    /// Exact commit checked out in the cache.
    pub commit: String,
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
    resolve_with_options(root_dir, &ResolveOptions::default())
}

/// Like [`resolve_project`], with explicit cache/index options
/// (tests and `nexac add --index` use this).
///
/// # Errors
/// See [`resolve_project`].
pub fn resolve_with_options(
    root_dir: &Path,
    options: &ResolveOptions,
) -> Result<Resolution, PackageError> {
    let manifest = load_root_manifest(root_dir)?;
    resolve_with_manifest_options(root_dir, &manifest, options)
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
    resolve_with_manifest_options(root_dir, root_manifest, &ResolveOptions::default())
}

/// Like [`resolve_with_manifest`], with explicit cache/index options.
///
/// # Errors
/// See [`resolve_project`].
pub fn resolve_with_manifest_options(
    root_dir: &Path,
    root_manifest: &Manifest,
    options: &ResolveOptions,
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
        options: options.clone(),
        manifest_index: root_manifest.registry_index.clone(),
        manifest_registry_url: root_manifest.registry_url.clone(),
        index: None,
        index_tried: false,
        solved: None,
    };
    resolver.presolve(root_manifest, &root_name, &root_dir)?;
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
    options: ResolveOptions,
    manifest_index: Option<String>,
    manifest_registry_url: Option<String>,
    index: Option<Index>,
    index_tried: bool,
    /// Solver-chosen registry versions (see [`solver`]), computed
    /// before visiting when registry requirements and an index are
    /// both present.
    solved: Option<std::collections::BTreeMap<String, Version>>,
}

/// Where one dependency entry points, before its manifest is read.
struct Located {
    dir: PathBuf,
    /// Lockfile `source` override (`git+<url>#<commit>`); `None`
    /// means the relative path from the root project.
    source: Option<String>,
    git: Option<GitSource>,
    /// Checksum pin from the manifest or index entry, if any.
    expected_checksum: Option<String>,
    /// Version the index entry claims, for registry dependencies.
    expected_version: Option<Version>,
}

impl Resolver {
    /// Run the version solver over every registry requirement that
    /// is knowable before cloning: the root project's, those of
    /// path dependencies (manifests readable in place, recursively)
    /// and — inside the solver — the `dependencies` metadata of
    /// index entries. Registry requirements discovered only after
    /// a git checkout are not in this set; they fall back to
    /// highest-matching selection with the usual conflict checks.
    /// Best-effort by design: unreadable path manifests and
    /// unparsable constraints are left for `visit` to diagnose
    /// with full context, and with no index configured the
    /// `NX0905` from `visit` stands.
    fn presolve(
        &mut self,
        root_manifest: &Manifest,
        root_name: &str,
        root_dir: &Path,
    ) -> Result<(), PackageError> {
        let mut requirements = Vec::new();
        let mut visited = std::collections::HashSet::new();
        if !collect_registry_requirements(
            root_manifest,
            root_name,
            root_dir,
            &mut visited,
            &mut requirements,
            0,
        ) || requirements.is_empty()
        {
            return Ok(());
        }
        let Some(index) = self.load_index_once()? else {
            return Ok(());
        };
        self.solved = Some(solver::solve(index, &requirements)?);
        Ok(())
    }

    /// Load the registry index once, when one is configured: the
    /// local index file when one is configured (backward
    /// compatible — it keeps priority), else the hosted registry
    /// URL (`--registry`-equivalent option, `NEXA_REGISTRY`, or
    /// `[registry] url`), fetched over HTTP(S).
    fn load_index_once(&mut self) -> Result<Option<&Index>, PackageError> {
        if !self.index_tried {
            self.index_tried = true;
            if let Some(location) = registry::index_location(
                &self.root_dir,
                self.manifest_index.as_deref(),
                &self.options,
            ) {
                self.index = Some(registry::load_index(&location, &self.root_dir)?);
            } else if let Some(url) = hosted::registry_url(
                self.options.registry_url.as_deref(),
                self.manifest_registry_url.as_deref(),
            ) {
                self.index = Some(hosted::fetch_index(&url)?);
            }
        }
        Ok(self.index.as_ref())
    }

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
        if stack.len() > 128 {
            return Err(PackageError::new(
                "NX0904",
                format!(
                    "dependency chain is too deep (more than 128 packages): {}",
                    stack.join(" -> ")
                ),
            ));
        }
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
        let located = self.locate(dependency, requirer, requirer_dir, constraint.as_ref())?;
        let dir = located.dir.clone();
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
        if self.visit_repeat(dependency, requirer, &located, constraint.as_ref())? {
            return Ok(());
        }

        self.visit_new(dependency, requirer, &located, constraint.as_ref(), stack)
    }

    /// Find the package directory for one dependency entry:
    /// a path on disk, a git checkout in the cache, or a registry
    /// package selected from the local index and then cloned.
    fn locate(
        &mut self,
        dependency: &Dependency,
        requirer: &str,
        requirer_dir: &Path,
        constraint: Option<&Constraint>,
    ) -> Result<Located, PackageError> {
        if let Some(checksum) = &dependency.checksum {
            if !registry::valid_checksum(checksum) {
                return Err(PackageError::new(
                    "NX0902",
                    format!(
                        "dependency `{}` of `{requirer}` has an invalid `checksum`                          (expected `sha256:` plus 64 lowercase hex digits)",
                        dependency.name
                    ),
                ));
            }
        }
        if let Some(path) = &dependency.path {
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
            return Ok(Located {
                dir,
                source: None,
                git: None,
                // The manifest parser rejects `checksum` with
                // `path` today, but honor the pin if one is ever
                // constructed programmatically instead of silently
                // ignoring it.
                expected_checksum: dependency.checksum.clone(),
                expected_version: None,
            });
        }
        if let Some(url) = &dependency.git {
            let cache = registry::cache_dir(&self.root_dir, &self.options);
            let clone_url = registry::resolve_local_git_url(url, requirer_dir);
            let checkout = registry::ensure_git_checkout(
                &dependency.name,
                &clone_url,
                dependency.rev.as_deref(),
                &cache,
            )?;
            return Ok(Located {
                dir: canonical(&checkout.dir)?,
                source: Some(format!("git+{url}#{}", checkout.commit)),
                git: Some(GitSource {
                    url: url.clone(),
                    commit: checkout.commit,
                }),
                expected_checksum: dependency.checksum.clone(),
                expected_version: None,
            });
        }
        // Registry dependency: version only, resolved via the index.
        let (entry, index_dir) = self.select_from_index(dependency, requirer, constraint)?;
        let expected_checksum = match &dependency.checksum {
            Some(pin) if *pin != entry.checksum => {
                return Err(PackageError::new(
                    "NX0911",
                    format!(
                        "dependency `{}` of `{requirer}` pins checksum {pin} but the                          registry index entry for {} {} records {}; refusing to resolve",
                        dependency.name, entry.name, entry.version, entry.checksum
                    ),
                ));
            }
            _ => Some(entry.checksum.clone()),
        };
        let cache = registry::cache_dir(&self.root_dir, &self.options);
        // Hosted registry: download the bundle into the cache
        // (checksum-verified) instead of cloning a git repository.
        if let Some(url) = self
            .index
            .as_ref()
            .and_then(|index| index.hosted_url.clone())
        {
            return Self::locate_hosted(&url, &entry, &cache, expected_checksum);
        }
        let clone_url = registry::resolve_local_git_url(&entry.git, &index_dir);
        let checkout = registry::ensure_git_checkout(
            &dependency.name,
            &clone_url,
            entry.rev.as_deref(),
            &cache,
        )?;
        Ok(Located {
            dir: canonical(&checkout.dir)?,
            source: Some(format!("git+{}#{}", entry.git, checkout.commit)),
            git: Some(GitSource {
                url: entry.git.clone(),
                commit: checkout.commit,
            }),
            expected_checksum,
            expected_version: Some(entry.version),
        })
    }

    /// Locate a hosted-registry package: download its bundle into
    /// the cache (checksum-verified) and pin
    /// `registry+<url>#<name>@<version>` as the lockfile source.
    fn locate_hosted(
        url: &str,
        entry: &IndexEntry,
        cache: &Path,
        expected_checksum: Option<String>,
    ) -> Result<Located, PackageError> {
        let dir = hosted::ensure_hosted_package(url, entry, cache)?;
        Ok(Located {
            dir: canonical(&dir)?,
            source: Some(format!("registry+{url}#{}@{}", entry.name, entry.version)),
            git: None,
            expected_checksum,
            expected_version: Some(entry.version),
        })
    }

    /// Load the registry index (once) and select the entry for a
    /// registry dependency.
    fn select_from_index(
        &mut self,
        dependency: &Dependency,
        requirer: &str,
        constraint: Option<&Constraint>,
    ) -> Result<(IndexEntry, PathBuf), PackageError> {
        self.load_index_once()?;
        let Some(index) = &self.index else {
            return Err(PackageError::new(
                "NX0905",
                format!(
                    "dependency `{}` of `{requirer}` is a registry dependency ({}), \
                     but no registry is configured; point NPMX at a hosted registry \
                     with [registry] url = \"https://registry.example.com\" in nexa.toml \
                     (or the NEXA_REGISTRY environment variable), or at a local index \
                     file with [registry] index = \"nexa-index.toml\" (or NEXA_INDEX), \
                     or use a path or git dependency",
                    dependency.name,
                    dependency
                        .version
                        .as_deref()
                        .map_or_else(|| "no version".to_owned(), |v| format!("version \"{v}\"")),
                ),
            ));
        };
        let index_dir = if index.dir.as_os_str().is_empty() {
            self.root_dir.clone()
        } else {
            index.dir.clone()
        };
        // Solver-chosen version wins over per-requirement highest:
        // it is the one version satisfying every requirement the
        // solver could see. A requirement discovered only now
        // (e.g. from a git dependency's manifest) that contradicts
        // the pick is a conflict with a precise explanation.
        if let Some(chosen) = self
            .solved
            .as_ref()
            .and_then(|solved| solved.get(&dependency.name))
            .copied()
        {
            if let Some(constraint) = constraint {
                if !constraint.matches(chosen) {
                    return Err(PackageError::new(
                        "NX0903",
                        format!(
                            "registry dependency `{}` of `{requirer}` requires \
                             \"{constraint}\", but the version solver selected {} \
                             {chosen} from the requirements visible in the index \
                             metadata; this requirement was not among them (it may \
                             come from a git dependency, or the index entry for \
                             `{requirer}` is missing its `dependencies` metadata). \
                             Relax the constraint or fix the index metadata",
                            dependency.name, dependency.name
                        ),
                    ));
                }
            }
            if let Some(entry) = index
                .entries
                .iter()
                .find(|entry| entry.name == dependency.name && entry.version == chosen)
            {
                return Ok((entry.clone(), index_dir));
            }
        }
        index
            .select(&dependency.name, constraint)
            .cloned()
            .map(|entry| (entry, index_dir))
            .ok_or_else(|| {
                let available = index.versions_of(&dependency.name);
                let detail = if available.is_empty() {
                    format!("`{}` is not listed in {}", dependency.name, index.source)
                } else {
                    format!(
                        "no version of `{}` in {} matches \"{}\" (listed: {})",
                        dependency.name,
                        index.source,
                        dependency.version.as_deref().unwrap_or("*"),
                        available
                            .iter()
                            .map(ToString::to_string)
                            .collect::<Vec<_>>()
                            .join(", ")
                    )
                };
                PackageError::new(
                    "NX0905",
                    format!(
                        "registry dependency `{}` of `{requirer}` cannot be resolved: {detail}",
                        dependency.name
                    ),
                )
            })
    }

    /// Diamond / repeat visit: `Ok(true)` when the package was
    /// already resolved (and this requirement checks out),
    /// `Ok(false)` when it still needs resolving.
    fn visit_repeat(
        &mut self,
        dependency: &Dependency,
        requirer: &str,
        located: &Located,
        constraint: Option<&Constraint>,
    ) -> Result<bool, PackageError> {
        let dir = &located.dir;
        // Already resolved: it must be the same package directory
        // and satisfy this requirement too.
        let Some(existing) = self.packages.get_mut(&dependency.name) else {
            return Ok(false);
        };
        if existing.dir != *dir {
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
        if let Some(pin) = &located.expected_checksum {
            if *pin != existing.checksum {
                return Err(PackageError::new(
                    "NX0911",
                    format!(
                        "checksum mismatch for dependency `{}` required by `{requirer}`: \
                         pinned {pin} but the resolved sources hash to {}; refusing to use them",
                        dependency.name, existing.checksum
                    ),
                ));
            }
        }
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
        located: &Located,
        constraint: Option<&Constraint>,
        stack: &mut Vec<String>,
    ) -> Result<(), PackageError> {
        let dir = located.dir.clone();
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
        verify_expected_version(dependency, located, version)?;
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
        verify_expected_checksum(dependency, requirer, located, &checksum)?;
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
                source: located
                    .source
                    .clone()
                    .unwrap_or_else(|| relative_source(&self.root_dir, &dir)),
                git: located.git.clone(),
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

/// Collect registry requirements from `manifest` and, recursively,
/// from path dependencies whose manifests can be read in place.
/// Returns `false` when a constraint does not parse (the caller
/// then skips solving; `visit` reports the `NX0907` properly).
fn collect_registry_requirements(
    manifest: &Manifest,
    requirer: &str,
    dir: &Path,
    visited: &mut std::collections::HashSet<PathBuf>,
    out: &mut Vec<solver::Requirement>,
    depth: usize,
) -> bool {
    if depth > 32 {
        return true;
    }
    for dependency in &manifest.dependencies {
        if let Some(path) = &dependency.path {
            let child_dir = dir.join(path);
            let Ok(canonical_dir) = std::fs::canonicalize(&child_dir) else {
                continue; // visit() reports NX0901 with context
            };
            if !visited.insert(canonical_dir.clone()) {
                continue;
            }
            if let Ok(child) = manifest::load_manifest(&canonical_dir) {
                if !collect_registry_requirements(
                    &child,
                    &dependency.name,
                    &canonical_dir,
                    visited,
                    out,
                    depth + 1,
                ) {
                    return false;
                }
            }
        } else if dependency.git.is_none() {
            let constraint = match &dependency.version {
                Some(text) => match Constraint::parse(text) {
                    Ok(constraint) => constraint,
                    Err(_) => return false,
                },
                None => Constraint::any(),
            };
            out.push(solver::Requirement::new(
                requirer,
                dependency.name.clone(),
                constraint,
            ));
        }
    }
    true
}

/// Registry dependencies: the checked-out package must declare the
/// version the index entry claims.
fn verify_expected_version(
    dependency: &Dependency,
    located: &Located,
    version: Version,
) -> Result<(), PackageError> {
    if let Some(expected) = located.expected_version {
        if expected != version {
            return Err(PackageError::new(
                "NX0909",
                format!(
                    "registry index lists `{}` {expected} but the checked-out \
                     package declares version {version}; the index entry is stale \
                     or points at the wrong revision",
                    dependency.name
                ),
            ));
        }
    }
    Ok(())
}

/// Git/registry dependencies: the checked-out sources must hash to
/// the checksum pinned in the manifest or index entry.
fn verify_expected_checksum(
    dependency: &Dependency,
    requirer: &str,
    located: &Located,
    checksum: &str,
) -> Result<(), PackageError> {
    if let Some(pin) = &located.expected_checksum {
        if pin != checksum {
            return Err(PackageError::new(
                "NX0911",
                format!(
                    "checksum mismatch for dependency `{}` required by `{requirer}`: \
                     pinned {pin} but the checked-out sources hash to {checksum}; \
                     refusing to use them (the repository or index entry may have \
                     been tampered with, or the pin is stale)",
                    dependency.name
                ),
            ));
        }
    }
    Ok(())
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
    // Different prefixes (e.g. Windows drive letters) have no
    // relative path between them; record the absolute directory.
    let prefix_of = |path: &Path| {
        path.components()
            .next()
            .and_then(|component| match component {
                Component::Prefix(prefix) => {
                    Some(prefix.as_os_str().to_string_lossy().into_owned())
                }
                _ => None,
            })
    };
    if prefix_of(root) != prefix_of(dir) {
        return dir.display().to_string().replace('\\', "/");
    }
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
