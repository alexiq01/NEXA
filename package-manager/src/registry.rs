//! The NPMX registry: a **local index file** plus git dependencies.
//!
//! This is the local half of the registry story; the hosted
//! half (HTTP publish/search/download) lives in [`crate::hosted`]
//! and is used only when no local index is configured. The index
//! file is a TOML file you keep
//! wherever you like (in your repo, on a shared drive, synced by
//! git) listing packages, the git repository each version lives in,
//! and the SHA-256 checksum its sources must have:
//!
//! ```toml
//! # nexa-index.toml
//! [[package]]
//! name = "mathlib"
//! version = "1.2.0"
//! git = "https://example.com/mathlib.git"
//! rev = "v1.2.0"            # optional commit/tag/branch
//! checksum = "sha256:<64 hex digits>"
//! dependencies = ["helper ^1.2"]  # optional registry deps, for the solver
//! ```
//!
//! The optional `dependencies` array mirrors the package's
//! registry dependencies (`"name constraint"`, or a bare `"name"`
//! for any version) so the version solver ([`crate::solver`]) can
//! pick a compatible set of versions from the index alone, before
//! anything is cloned. `nexac publish` writes it automatically;
//! hand-written entries may omit it, in which case the solver
//! treats that version as dependency-free and the manifest found
//! after checkout remains the ground truth (a registry dependency
//! discovered only there still resolves, to the highest matching
//! version, with conflicts diagnosed as before).
//!
//! A registry dependency (`mathlib = "^1.2"` in `nexa.toml`) is
//! resolved against the index: the highest listed version matching
//! the constraint wins, its repository is cloned with the system
//! `git` into the NPMX cache, the checked-out sources must hash to
//! the index checksum (`NX0911` otherwise), and `nexa.lock` pins
//! the exact commit (`source = "git+<url>#<commit>"`) plus the same
//! checksum, so later tampering with the cache stops the build
//! with `NX0906` like any other changed dependency.
//!
//! The index location is, in order: an explicit option
//! (`nexac add --index <path|file://…>`), the `NEXA_INDEX`
//! environment variable, `[registry] index` in the root project's
//! `nexa.toml`, or a `nexa-index.toml` file in the project root.
//! Only local paths and `file://` URLs are read as index files;
//! an `http(s)://` index location fails with `NX0909` pointing at
//! `--registry`/`[registry] url` for the hosted registry instead.
//! (Git
//! repository URLs themselves may of course be `https://`, `ssh://`
//! etc.; cloning is delegated to the system `git`.)
//!
//! Git dependencies can also be declared directly, without an
//! index: `mathlib = { git = "…", rev = "…", version = "^1.2",
//! checksum = "sha256:…" }` (`rev`/`version`/`checksum` optional).
//! Checkouts live in the cache directory (`NEXA_CACHE_DIR`, else
//! `$XDG_CACHE_HOME/nexa`, else `~/.cache/nexa`, else
//! `<project>/.nexa-cache`), keyed by package name and a hash of
//! URL+rev, so different revisions never share a checkout. A cached
//! checkout is reused as-is: builds do not fetch. If a pinned `rev`
//! is not present in the cache, NPMX fetches once and retries.
//! Moving a branch therefore does not silently change a build —
//! the lockfile records the commit that was actually resolved.

use std::path::{Path, PathBuf};
use std::process::Command;

use crate::manifest::{parse_string, parse_string_array, strip_comment, valid_package_name};
use crate::semver::{Constraint, Version};
use crate::sha256::{to_hex, Sha256};
use crate::PackageError;

/// Knobs for one resolution: where git checkouts are cached and
/// which index file registry dependencies resolve through. `None`
/// fields fall back to the environment / manifest / defaults
/// described in the module docs.
#[derive(Clone, Debug, Default)]
pub struct ResolveOptions {
    pub cache_dir: Option<PathBuf>,
    /// Index location as written by the user: a path (relative to
    /// the root project) or a `file://` URL.
    pub index: Option<String>,
    /// Base URL of a hosted NPMX registry. Registry dependencies
    /// resolve through it when no local index is configured (the
    /// local index keeps priority, for backward compatibility).
    /// `None` falls back to `NEXA_REGISTRY`, then `[registry] url`
    /// in the root manifest.
    pub registry_url: Option<String>,
}

/// One registry dependency declared by an index entry, mirroring
/// the package manifest so the solver can work from the index
/// alone.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IndexDependency {
    pub name: String,
    pub constraint: Constraint,
}

/// One `[[package]]` entry of an index file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IndexEntry {
    pub name: String,
    pub version: Version,
    pub git: String,
    pub rev: Option<String>,
    /// `sha256:<hex>` over the package sources; verified after
    /// checkout, before the package is used.
    pub checksum: String,
    /// Registry dependencies of this version, as declared in the
    /// index (empty when the entry does not declare them).
    pub dependencies: Vec<IndexDependency>,
}

/// A parsed index file.
#[derive(Clone, Debug, Default)]
pub struct Index {
    pub entries: Vec<IndexEntry>,
    /// Where the index was loaded from, for diagnostics.
    pub source: String,
    /// Directory containing the index file; relative local-path
    /// `git` entries resolve against it. Empty when parsed from text.
    pub dir: PathBuf,
    /// Base URL when this index was fetched from a hosted registry
    /// ([`crate::hosted`]); entries then download as bundles
    /// instead of cloning `git`. `None` for a local index file.
    pub hosted_url: Option<String>,
}

impl Index {
    /// Highest listed version of `name` satisfying `constraint`
    /// (any version when `constraint` is `None`).
    #[must_use]
    pub fn select(&self, name: &str, constraint: Option<&Constraint>) -> Option<&IndexEntry> {
        self.entries
            .iter()
            .filter(|entry| entry.name == name)
            .filter(|entry| constraint.map_or(true, |c| c.matches(entry.version)))
            .max_by_key(|entry| entry.version)
    }

    /// All listed versions of `name`, ascending, for diagnostics.
    #[must_use]
    pub fn versions_of(&self, name: &str) -> Vec<Version> {
        let mut versions: Vec<Version> = self
            .entries
            .iter()
            .filter(|entry| entry.name == name)
            .map(|entry| entry.version)
            .collect();
        versions.sort_unstable();
        versions
    }
}

fn index_error(source: &str, line: usize, message: impl Into<String>) -> PackageError {
    PackageError::new(
        "NX0909",
        format!("invalid registry index {source}:{line}: {}", message.into()),
    )
}

/// Whether `checksum` is `sha256:` followed by 64 lowercase hex digits.
#[must_use]
pub fn valid_checksum(checksum: &str) -> bool {
    checksum.strip_prefix("sha256:").is_some_and(|hex| {
        hex.len() == 64
            && hex
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    })
}

/// Parse index-file text. See the module docs for the format.
///
/// # Errors
/// `NX0909` for anything outside the format: unknown keys, missing
/// fields, invalid names/versions/checksums/git URLs, duplicates.
pub fn parse_index(text: &str, source: &str) -> Result<Index, PackageError> {
    let mut index = Index {
        entries: Vec::new(),
        source: source.to_owned(),
        dir: PathBuf::new(),
        hosted_url: None,
    };
    let mut current: Option<PartialEntry> = None;
    for (offset, raw_line) in text.lines().enumerate() {
        let line_no = offset + 1;
        let line = strip_comment(raw_line).trim();
        if line.is_empty() {
            continue;
        }
        if line == "[[package]]" {
            if let Some(partial) = current.take() {
                index.entries.push(partial.finish(source, line_no)?);
            }
            current = Some(PartialEntry::default());
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            return Err(index_error(
                source,
                line_no,
                format!("expected `[[package]]` or `key = value`, found `{line}`"),
            ));
        };
        let Some(partial) = &mut current else {
            return Err(index_error(
                source,
                line_no,
                format!("key `{}` before the first [[package]]", key.trim()),
            ));
        };
        if key.trim() == "dependencies" {
            if partial.dependencies.is_some() {
                return Err(index_error(source, line_no, "duplicate key `dependencies`"));
            }
            partial.dependencies = Some(
                parse_string_array(value, line_no)
                    .map_err(|e| index_error(source, line_no, e.message))?,
            );
            continue;
        }
        let slot = match key.trim() {
            "name" => &mut partial.name,
            "version" => &mut partial.version,
            "git" => &mut partial.git,
            "rev" => &mut partial.rev,
            "checksum" => &mut partial.checksum,
            other => {
                return Err(index_error(
                    source,
                    line_no,
                    format!(
                        "unknown key `{other}` in [[package]] \
                         (supported: `name`, `version`, `git`, `rev`, `checksum`, \
                         `dependencies`)"
                    ),
                ));
            }
        };
        if slot.is_some() {
            return Err(index_error(
                source,
                line_no,
                format!("duplicate key `{}`", key.trim()),
            ));
        }
        *slot = Some(
            parse_string(value, line_no).map_err(|e| index_error(source, line_no, e.message))?,
        );
    }
    if let Some(partial) = current.take() {
        index
            .entries
            .push(partial.finish(source, text.lines().count())?);
    }
    for (i, entry) in index.entries.iter().enumerate() {
        if index.entries[..i]
            .iter()
            .any(|other| other.name == entry.name && other.version == entry.version)
        {
            return Err(index_error(
                source,
                1,
                format!("duplicate entry for `{}` {}", entry.name, entry.version),
            ));
        }
    }
    Ok(index)
}

#[derive(Default)]
struct PartialEntry {
    name: Option<String>,
    version: Option<String>,
    git: Option<String>,
    rev: Option<String>,
    checksum: Option<String>,
    dependencies: Option<Vec<String>>,
}

impl PartialEntry {
    fn finish(self, source: &str, line: usize) -> Result<IndexEntry, PackageError> {
        let require = |value: Option<String>, field: &str| {
            value.ok_or_else(|| {
                index_error(
                    source,
                    line,
                    format!("[[package]] entry is missing `{field}`"),
                )
            })
        };
        let name = require(self.name, "name")?;
        if !valid_package_name(&name) {
            return Err(index_error(
                source,
                line,
                format!("invalid package name `{name}`"),
            ));
        }
        let version_text = require(self.version, "version")?;
        let version = Version::parse(&version_text).map_err(|message| {
            index_error(
                source,
                line,
                format!("invalid version of `{name}`: {message}"),
            )
        })?;
        let git = require(self.git, "git")?;
        validate_git_url(&git)
            .map_err(|e| index_error(source, line, format!("package `{name}`: {}", e.message)))?;
        if let Some(rev) = &self.rev {
            validate_rev(rev).map_err(|e| {
                index_error(source, line, format!("package `{name}`: {}", e.message))
            })?;
        }
        let checksum = require(self.checksum, "checksum")?;
        if !valid_checksum(&checksum) {
            return Err(index_error(
                source,
                line,
                format!("checksum of `{name}` must be `sha256:` plus 64 lowercase hex digits"),
            ));
        }
        let mut dependencies = Vec::new();
        for text in self.dependencies.unwrap_or_default() {
            let dependency = parse_index_dependency(&text).map_err(|message| {
                index_error(source, line, format!("package `{name}`: {message}"))
            })?;
            if dependency.name == name {
                return Err(index_error(
                    source,
                    line,
                    format!("package `{name}` depends on itself"),
                ));
            }
            if dependencies
                .iter()
                .any(|other: &IndexDependency| other.name == dependency.name)
            {
                return Err(index_error(
                    source,
                    line,
                    format!(
                        "package `{name}` lists dependency `{}` twice",
                        dependency.name
                    ),
                ));
            }
            dependencies.push(dependency);
        }
        Ok(IndexEntry {
            name,
            version,
            git,
            rev: self.rev,
            checksum,
            dependencies,
        })
    }
}

/// Parse one `dependencies` array element: `"name constraint"` or
/// a bare `"name"` (any version).
pub(crate) fn parse_index_dependency(text: &str) -> Result<IndexDependency, String> {
    let text = text.trim();
    let (name, constraint_text) = match text.split_once(char::is_whitespace) {
        Some((name, rest)) => (name, rest.trim()),
        None => (text, "*"),
    };
    if !valid_package_name(name) {
        return Err(format!("invalid dependency name `{name}` in `{text}`"));
    }
    let constraint = Constraint::parse(constraint_text)
        .map_err(|message| format!("invalid constraint for dependency `{name}`: {message}"))?;
    Ok(IndexDependency {
        name: name.to_owned(),
        constraint,
    })
}

/// Render one `[[package]]` index entry, as `nexac publish`
/// appends it. The result parses back with [`parse_index`].
#[must_use]
pub fn render_index_entry(entry: &IndexEntry) -> String {
    use std::fmt::Write as _;
    let mut out = String::from("[[package]]\n");
    let _ = writeln!(out, "name = {}", quote(&entry.name));
    let _ = writeln!(out, "version = {}", quote(&entry.version.to_string()));
    let _ = writeln!(out, "git = {}", quote(&entry.git));
    if let Some(rev) = &entry.rev {
        let _ = writeln!(out, "rev = {}", quote(rev));
    }
    let _ = writeln!(out, "checksum = {}", quote(&entry.checksum));
    if !entry.dependencies.is_empty() {
        let deps: Vec<String> = entry
            .dependencies
            .iter()
            .map(|dep| quote(&format!("{} {}", dep.name, dep.constraint.raw)))
            .collect();
        let _ = writeln!(out, "dependencies = [{}]", deps.join(", "));
    }
    out
}

/// Where the index for a project comes from, in priority order:
/// explicit option, `NEXA_INDEX`, `[registry] index` in the root
/// manifest, then `nexa-index.toml` in the project root if present.
#[must_use]
pub fn index_location(
    root_dir: &Path,
    manifest_index: Option<&str>,
    options: &ResolveOptions,
) -> Option<String> {
    if let Some(index) = &options.index {
        return Some(index.clone());
    }
    if let Ok(index) = std::env::var("NEXA_INDEX") {
        if !index.trim().is_empty() {
            return Some(index);
        }
    }
    if let Some(index) = manifest_index {
        return Some(index.to_owned());
    }
    let conventional = root_dir.join("nexa-index.toml");
    conventional
        .is_file()
        .then(|| conventional.display().to_string())
}

/// Load the index at `location` (a path relative to `root_dir`, an
/// absolute path, or a `file://` URL).
///
/// # Errors
/// `NX0909` when the location is an `http(s)://` URL (that is a
/// hosted registry, not an index file), the file cannot be read,
/// or its contents do not parse.
pub fn load_index(location: &str, root_dir: &Path) -> Result<Index, PackageError> {
    let path = index_path(location, root_dir)?;
    let text = std::fs::read_to_string(&path).map_err(|e| {
        PackageError::new(
            "NX0909",
            format!("cannot read registry index {}: {e}", path.display()),
        )
    })?;
    let mut index = parse_index(&text, &path.display().to_string())?;
    index.dir = path.parent().map_or_else(PathBuf::new, Path::to_path_buf);
    Ok(index)
}

/// Resolve a git URL that is a plain local path against `base`
/// (the declaring package's directory for manifest git
/// dependencies, the index file's directory for index entries), so
/// cloning does not depend on the process working directory. URLs
/// with a scheme, scp-style `git@host:path`, absolute paths and
/// Windows drive paths pass through unchanged.
#[must_use]
pub fn resolve_local_git_url(url: &str, base: &Path) -> String {
    let bytes = url.as_bytes();
    let windows_drive = bytes.len() > 2 && bytes[1] == b':' && matches!(bytes[2], b'/' | b'\\');
    let scp_style = !url.contains("://")
        && url
            .split_once(':')
            .is_some_and(|(host, _)| !host.contains('/') && !host.is_empty());
    if url.contains("://") || windows_drive || scp_style || Path::new(url).is_absolute() {
        return url.to_owned();
    }
    let joined = base.join(url);
    std::fs::canonicalize(&joined).map_or_else(
        |_| joined.display().to_string(),
        |path| path.display().to_string(),
    )
}

pub(crate) fn index_path(location: &str, root_dir: &Path) -> Result<PathBuf, PackageError> {
    let location = location.trim();
    if let Some(rest) = location.strip_prefix("file://") {
        // file:///abs/path, file://host/abs/path (host must be empty
        // or localhost), file:relative/path.
        let path = if let Some(after_host) = rest.strip_prefix("localhost/") {
            format!("/{after_host}")
        } else if rest.starts_with('/') {
            rest.to_owned()
        } else {
            return Err(PackageError::new(
                "NX0909",
                format!(
                    "registry index `{location}`: file:// URLs with a host are not \
                     supported; use file:///absolute/path"
                ),
            ));
        };
        return Ok(PathBuf::from(percent_decode(&path)));
    }
    if let Some(rest) = location.strip_prefix("file:") {
        return Ok(root_dir.join(percent_decode(rest)));
    }
    if location.contains("://") {
        return Err(PackageError::new(
            "NX0909",
            format!(
                "registry index `{location}` is a URL, but --index/[registry] index \
                 names a local index file (path or file:// URL); for a hosted \
                 registry use --registry <url> or [registry] url = \"{location}\" \
                 in nexa.toml (see docs/registry-deploy.md)"
            ),
        ));
    }
    let path = Path::new(location);
    Ok(if path.is_absolute() {
        path.to_path_buf()
    } else {
        root_dir.join(path)
    })
}

fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).unwrap_or("");
            if let Ok(value) = u8::from_str_radix(hex, 16) {
                out.push(value);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Reject git URLs that would make the system `git` do something
/// other than clone a repository: option injection (`-…`), remote
/// helpers (`ext::…` runs a command), whitespace/control characters.
///
/// # Errors
/// `NX0910` describing the problem.
pub fn validate_git_url(url: &str) -> Result<(), PackageError> {
    let reject = |why: &str| {
        Err(PackageError::new(
            "NX0910",
            format!("invalid git URL `{url}`: {why}"),
        ))
    };
    if url.trim().is_empty() {
        return reject("empty URL");
    }
    if url.starts_with('-') {
        return reject("URLs starting with `-` look like git options");
    }
    if url.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return reject("whitespace and control characters are not allowed");
    }
    if url.contains("::") {
        return reject("git remote helpers (`ext::…`) are not allowed");
    }
    if let Some((scheme, rest)) = url.split_once("://") {
        if !matches!(scheme, "https" | "http" | "git" | "ssh" | "file") {
            return reject("supported schemes: https, http, git, ssh, file (or a local path)");
        }
        // Embedded credentials would be copied into nexa.lock
        // (`source = "git+<url>#<commit>"`) and error messages.
        // SSH user names are fine; http(s) userinfo is not — use a
        // credential helper or SSH instead.
        if matches!(scheme, "https" | "http") {
            let authority = rest.split('/').next().unwrap_or("");
            if authority.contains('@') {
                return reject(
                    "URLs with embedded credentials are not allowed                      (they would leak into nexa.lock); use SSH or a git credential helper",
                );
            }
        }
    }
    Ok(())
}

/// Reject revisions that look like git options or pathspecs.
///
/// # Errors
/// `NX0910` describing the problem.
pub fn validate_rev(rev: &str) -> Result<(), PackageError> {
    if rev.trim().is_empty()
        || rev.starts_with('-')
        || rev.chars().any(|c| c.is_whitespace() || c.is_control())
    {
        return Err(PackageError::new(
            "NX0910",
            format!("invalid git rev `{rev}`"),
        ));
    }
    Ok(())
}

/// The git checkout cache directory for a project (see module docs).
#[must_use]
pub fn cache_dir(root_dir: &Path, options: &ResolveOptions) -> PathBuf {
    if let Some(dir) = &options.cache_dir {
        return dir.clone();
    }
    if let Ok(dir) = std::env::var("NEXA_CACHE_DIR") {
        if !dir.trim().is_empty() {
            return PathBuf::from(dir);
        }
    }
    if let Ok(dir) = std::env::var("XDG_CACHE_HOME") {
        if !dir.trim().is_empty() {
            return PathBuf::from(dir).join("nexa");
        }
    }
    if let Ok(home) = std::env::var("HOME") {
        if !home.trim().is_empty() {
            return PathBuf::from(home).join(".cache").join("nexa");
        }
    }
    root_dir.join(".nexa-cache")
}

/// A checked-out git dependency in the cache.
#[derive(Clone, Debug)]
pub struct GitCheckout {
    pub dir: PathBuf,
    /// Exact commit `HEAD` points at.
    pub commit: String,
}

fn git_error(context: &str, detail: &str) -> PackageError {
    let detail = detail.trim();
    PackageError::new(
        "NX0910",
        if detail.is_empty() {
            context.to_owned()
        } else {
            format!("{context}: {detail}")
        },
    )
}

fn run_git(args: &[&str], context: &str) -> Result<String, PackageError> {
    // `-c` overrides win over repository config, so a tampered
    // cache checkout cannot turn a later fetch/checkout into
    // command execution via hooks or fsmonitor, or smuggle in an
    // `ext::` transport. Config keys that name commands the user
    // may legitimately set globally (sshCommand, credential
    // helpers) are handled by auditing the cached checkout's
    // *local* config instead (see `audit_cached_config`), so the
    // user's global setup keeps working.
    let output = Command::new("git")
        .args([
            "-c",
            "protocol.ext.allow=never",
            "-c",
            "core.hooksPath=/dev/null",
            "-c",
            "core.fsmonitor=false",
            "-c",
            "core.pager=cat",
        ])
        .args(args)
        .env("GIT_TERMINAL_PROMPT", "0")
        .output()
        .map_err(|e| {
            git_error(
                &format!("{context} (is the system `git` installed?)"),
                &e.to_string(),
            )
        })?;
    if output.status.success() {
        Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
    } else {
        Err(git_error(context, &String::from_utf8_lossy(&output.stderr)))
    }
}

fn git_in(dir: &Path, args: &[&str], context: &str) -> Result<String, PackageError> {
    let mut full: Vec<&str> = vec!["-C"];
    let dir_text = dir.display().to_string();
    full.push(&dir_text);
    full.extend_from_slice(args);
    run_git(&full, context)
}

/// Clone (or reuse the cached clone of) `url` at `rev` for package
/// `name`, returning the checkout directory and exact commit.
///
/// # Errors
/// `NX0910` for invalid URLs/revs, a missing `git`, clone/checkout
/// failures, or a cache directory that is not the expected clone.
pub fn ensure_git_checkout(
    name: &str,
    url: &str,
    rev: Option<&str>,
    cache: &Path,
) -> Result<GitCheckout, PackageError> {
    if !valid_package_name(name) {
        return Err(PackageError::new(
            "NX0910",
            format!("invalid package name `{name}` for a git dependency"),
        ));
    }
    validate_git_url(url)?;
    if let Some(rev) = rev {
        validate_rev(rev)?;
    }
    let mut hasher = Sha256::new();
    hasher.update(url.as_bytes());
    hasher.update(&[0]);
    hasher.update(rev.unwrap_or("HEAD").as_bytes());
    let key = &to_hex(&hasher.finalize())[..16];
    let dir = cache.join("git").join(format!("{name}-{key}"));

    if dir.join(".git").exists() {
        audit_cached_config(name, &dir)?;
        // Reuse: it must be a clone of the same repository.
        let origin = git_in(
            &dir,
            &["remote", "get-url", "origin"],
            &format!(
                "cached checkout of `{name}` at {} is not usable",
                dir.display()
            ),
        )?;
        if origin != url {
            return Err(git_error(
                &format!(
                    "cached checkout of `{name}` at {} is a clone of `{origin}`, \
                     not `{url}`; delete that cache directory and retry",
                    dir.display()
                ),
                "",
            ));
        }
        if let Some(rev) = rev {
            checkout_rev(name, &dir, rev)?;
        }
        let commit = head_commit(name, &dir)?;
        return Ok(GitCheckout { dir, commit });
    }
    if dir.exists() {
        return Err(git_error(
            &format!(
                "cache path {} for `{name}` exists but is not a git checkout; \
                 delete it and retry",
                dir.display()
            ),
            "",
        ));
    }
    if let Some(parent) = dir.parent() {
        std::fs::create_dir_all(parent).map_err(|e| {
            git_error(
                &format!("cannot create cache directory {}", parent.display()),
                &e.to_string(),
            )
        })?;
    }
    // Clone beside the target, then rename, so an interrupted clone
    // never leaves a half-checkout at the cache path.
    let tmp = dir.with_extension(format!("tmp-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    let tmp_text = tmp.display().to_string();
    let cloned = run_git(
        &["clone", "--quiet", "--", url, &tmp_text],
        &format!("failed to clone dependency `{name}` from {url}"),
    );
    if let Err(error) = cloned {
        let _ = std::fs::remove_dir_all(&tmp);
        return Err(error);
    }
    if let Some(rev) = rev {
        if let Err(error) = checkout_rev(name, &tmp, rev) {
            let _ = std::fs::remove_dir_all(&tmp);
            return Err(error);
        }
    }
    let commit = head_commit(name, &tmp)?;
    match std::fs::rename(&tmp, &dir) {
        Ok(()) => Ok(GitCheckout { dir, commit }),
        Err(_) if dir.join(".git").exists() => {
            // Another process won the race; use its checkout.
            let _ = std::fs::remove_dir_all(&tmp);
            let commit = head_commit(name, &dir)?;
            Ok(GitCheckout { dir, commit })
        }
        Err(e) => {
            let _ = std::fs::remove_dir_all(&tmp);
            Err(git_error(
                &format!(
                    "cannot move clone of `{name}` into the cache at {}",
                    dir.display()
                ),
                &e.to_string(),
            ))
        }
    }
}

/// Reject a cached checkout whose local `.git/config` contains
/// anything beyond what `git clone` writes. Local config can name
/// commands (`core.sshCommand`, credential helpers, proxies),
/// redirect the worktree (`core.worktree`), rewrite URLs
/// (`url.*.insteadOf`) or include other config files; any of those
/// would make a later fetch/checkout act on a tampered cache.
/// The user's global config is not audited and keeps working.
///
/// The config file is parsed directly, before any `git` command
/// runs in the checkout, so the audit itself cannot be turned
/// into command execution by the config it is checking. A `.git`
/// file (gitdir redirect) or a symlinked config is refused for
/// the same reason: a clone NPMX made always has a real `.git`
/// directory with a real config file.
fn audit_cached_config(name: &str, dir: &Path) -> Result<(), PackageError> {
    let refuse = |detail: String| {
        git_error(
            &format!(
                "cached checkout of `{name}` at {} {detail};                  refusing to use it (delete that cache directory and retry)",
                dir.display()
            ),
            "",
        )
    };
    let git_dir = dir.join(".git");
    if !git_dir.is_dir()
        || git_dir
            .symlink_metadata()
            .is_ok_and(|meta| meta.file_type().is_symlink())
    {
        return Err(refuse("does not have a real .git directory".to_owned()));
    }
    let config_path = git_dir.join("config");
    if config_path
        .symlink_metadata()
        .is_ok_and(|meta| meta.file_type().is_symlink())
    {
        return Err(refuse("has a symlinked .git/config".to_owned()));
    }
    let text = std::fs::read_to_string(&config_path).map_err(|e| {
        git_error(
            &format!(
                "cached checkout of `{name}` at {} is not usable",
                dir.display()
            ),
            &e.to_string(),
        )
    })?;
    let mut section = String::new();
    for raw_line in text.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
            continue;
        }
        if let Some(header) = line.strip_prefix('[') {
            let Some(header) = header.strip_suffix(']') else {
                return Err(refuse("has a malformed .git/config".to_owned()));
            };
            // `[core]`, `[remote "origin"]`, `[branch "main"]`.
            section = match header.split_once(char::is_whitespace) {
                Some((name, rest)) => {
                    let subsection = rest.trim().trim_matches('"');
                    format!("{}.{}", name.trim().to_ascii_lowercase(), subsection)
                }
                None => header.trim().to_ascii_lowercase(),
            };
            continue;
        }
        let key_name = line
            .split(|c: char| c == '=' || c.is_whitespace())
            .next()
            .unwrap_or("")
            .to_ascii_lowercase();
        if section.is_empty()
            || key_name.is_empty()
            || !key_name
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-')
        {
            return Err(refuse("has a malformed .git/config".to_owned()));
        }
        let key = format!("{section}.{key_name}");
        let allowed = matches!(
            key.as_str(),
            "core.repositoryformatversion"
                | "core.filemode"
                | "core.bare"
                | "core.logallrefupdates"
                | "core.symlinks"
                | "core.ignorecase"
                | "core.precomposeunicode"
                | "remote.origin.url"
                | "remote.origin.fetch"
                | "remote.origin.mirror"
                | "user.name"
                | "user.email"
        ) || (key.starts_with("branch.")
            && matches!(key.rsplit('.').next(), Some("remote" | "merge" | "rebase")));
        if !allowed {
            return Err(refuse(format!("has unexpected git config `{key}`")));
        }
    }
    Ok(())
}

fn head_commit(name: &str, dir: &Path) -> Result<String, PackageError> {
    git_in(
        dir,
        &["rev-parse", "HEAD"],
        &format!("cannot read HEAD of dependency `{name}`"),
    )
}

fn checkout_rev(name: &str, dir: &Path, rev: &str) -> Result<(), PackageError> {
    let target = git_in(
        dir,
        &["rev-parse", "--verify", &format!("{rev}^{{commit}}")],
        "",
    );
    let target = if let Ok(commit) = target {
        commit
    } else {
        // Not present locally (new tag/commit): fetch once.
        git_in(
            dir,
            &["fetch", "--quiet", "origin"],
            &format!("failed to fetch dependency `{name}`"),
        )?;
        git_in(
            dir,
            &["rev-parse", "--verify", &format!("{rev}^{{commit}}")],
            &format!("dependency `{name}` has no rev `{rev}`"),
        )?
    };
    if head_commit(name, dir)? != target {
        git_in(
            dir,
            &["checkout", "--quiet", &target],
            &format!("failed to check out rev `{rev}` of dependency `{name}`"),
        )?;
    }
    Ok(())
}

/// Render one `[dependencies]` line for a git dependency, as
/// `nexac add` writes it.
#[must_use]
pub fn render_git_dependency(
    name: &str,
    git: &str,
    rev: &str,
    version_constraint: &str,
    checksum: &str,
) -> String {
    format!(
        "{name} = {{ git = {}, rev = {}, version = {}, checksum = {} }}",
        quote(git),
        quote(rev),
        quote(version_constraint),
        quote(checksum),
    )
}

fn quote(text: &str) -> String {
    let mut out = String::from("\"");
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            '\r' => out.push_str("\\r"),
            _ => out.push(c),
        }
    }
    out.push('"');
    out
}

/// Insert or replace `name`'s entry in the `[dependencies]` section
/// of manifest text, preserving everything else byte-for-byte.
/// Returns the new text and whether an existing entry was replaced.
#[must_use]
pub fn upsert_dependency(manifest_text: &str, name: &str, entry_line: &str) -> (String, bool) {
    let newline = if manifest_text.contains("\r\n") {
        "\r\n"
    } else {
        "\n"
    };
    let mut lines: Vec<String> = manifest_text.lines().map(str::to_owned).collect();
    let mut section = String::new();
    let mut dependencies_end: Option<usize> = None;
    let mut saw_dependencies = false;
    for (index, line) in lines.iter().enumerate() {
        let trimmed = strip_comment(line).trim();
        if let Some(header) = trimmed
            .strip_prefix('[')
            .and_then(|rest| rest.strip_suffix(']'))
        {
            if section == "dependencies" && dependencies_end.is_none() {
                dependencies_end = Some(index);
            }
            header.trim().clone_into(&mut section);
            if section == "dependencies" {
                saw_dependencies = true;
            }
            continue;
        }
        if section == "dependencies" && !trimmed.is_empty() {
            if let Some((key, _)) = trimmed.split_once('=') {
                if key.trim().trim_matches('"') == name {
                    entry_line.clone_into(&mut lines[index]);
                    return (join_lines(&lines, newline, manifest_text), true);
                }
            }
            dependencies_end = Some(index + 1);
        }
    }
    if dependencies_end.is_none() && saw_dependencies {
        // Empty [dependencies] section at end of file.
        let mut at = lines.len();
        while at > 0 && lines[at - 1].trim().is_empty() {
            at -= 1;
        }
        dependencies_end = Some(at);
    }
    if let Some(at) = dependencies_end {
        lines.insert(at, entry_line.to_owned());
    } else {
        if !lines.is_empty() && !lines.last().is_some_and(|line| line.trim().is_empty()) {
            lines.push(String::new());
        }
        lines.push("[dependencies]".to_owned());
        lines.push(entry_line.to_owned());
    }
    (join_lines(&lines, newline, manifest_text), false)
}

/// Insert or replace `[registry] url` in manifest text, preserving
/// everything else. Used by `nexac install` so later commands find
/// the hosted registry without flags. Returns the new text and
/// whether an existing `url` entry was replaced.
#[must_use]
pub fn upsert_registry_url(manifest_text: &str, url: &str) -> (String, bool) {
    let newline = if manifest_text.contains("\r\n") {
        "\r\n"
    } else {
        "\n"
    };
    let entry_line = format!("url = {}", quote(url));
    let mut lines: Vec<String> = manifest_text.lines().map(str::to_owned).collect();
    let mut section = String::new();
    let mut registry_end: Option<usize> = None;
    let mut saw_registry = false;
    for (index, line) in lines.iter().enumerate() {
        let trimmed = strip_comment(line).trim();
        if let Some(header) = trimmed
            .strip_prefix('[')
            .and_then(|rest| rest.strip_suffix(']'))
        {
            if section == "registry" && registry_end.is_none() {
                registry_end = Some(index);
            }
            header.trim().clone_into(&mut section);
            if section == "registry" {
                saw_registry = true;
            }
            continue;
        }
        if section == "registry" && !trimmed.is_empty() {
            if let Some((key, _)) = trimmed.split_once('=') {
                if key.trim().trim_matches('"') == "url" {
                    entry_line.clone_into(&mut lines[index]);
                    return (join_lines(&lines, newline, manifest_text), true);
                }
            }
            registry_end = Some(index + 1);
        }
    }
    if registry_end.is_none() && saw_registry {
        let mut at = lines.len();
        while at > 0 && lines[at - 1].trim().is_empty() {
            at -= 1;
        }
        registry_end = Some(at);
    }
    if let Some(at) = registry_end {
        lines.insert(at, entry_line);
    } else {
        if !lines.is_empty() && !lines.last().is_some_and(|line| line.trim().is_empty()) {
            lines.push(String::new());
        }
        lines.push("[registry]".to_owned());
        lines.push(entry_line);
    }
    (join_lines(&lines, newline, manifest_text), false)
}

fn join_lines(lines: &[String], newline: &str, original: &str) -> String {
    let mut out = lines.join(newline);
    if original.ends_with('\n') || !out.is_empty() {
        out.push_str(newline);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const CHECKSUM: &str =
        "sha256:0000000000000000000000000000000000000000000000000000000000000000";

    #[test]
    fn parses_and_selects_index_entries() {
        let text = format!(
            "# index\n[[package]]\nname = \"mathlib\"\nversion = \"1.2.0\"\n\
             git = \"https://example.invalid/mathlib.git\"\nrev = \"v1.2.0\"\n\
             checksum = \"{CHECKSUM}\"\n\n[[package]]\nname = \"mathlib\"\n\
             version = \"1.3.0\"\ngit = \"file:///srv/mathlib.git\"\n\
             checksum = \"{CHECKSUM}\"\n\n[[package]]\nname = \"mathlib\"\n\
             version = \"2.0.0\"\ngit = \"../mathlib\"\nchecksum = \"{CHECKSUM}\"\n"
        );
        let index = parse_index(&text, "test-index").expect("parses");
        assert_eq!(index.entries.len(), 3);
        let caret = Constraint::parse("^1.2").expect("constraint");
        assert_eq!(
            index.select("mathlib", Some(&caret)).map(|e| e.version),
            Some(Version::new(1, 3, 0))
        );
        assert_eq!(
            index.select("mathlib", None).map(|e| e.version),
            Some(Version::new(2, 0, 0))
        );
        assert!(index.select("nope", None).is_none());
        assert_eq!(index.versions_of("mathlib").len(), 3);
    }

    #[test]
    fn rejects_bad_index_entries() {
        for bad in [
            "[[package]]\nname = \"x\"\nversion = \"1.0.0\"\ngit = \"../x\"\n",
            "[[package]]\nname = \"x\"\nversion = \"1.0\"\ngit = \"../x\"\nchecksum = \"sha256:zz\"\n",
            "[[package]]\nname = \"9x\"\nversion = \"1.0.0\"\ngit = \"../x\"\nchecksum = \"sha256:0000000000000000000000000000000000000000000000000000000000000000\"\n",
            "name = \"x\"\n",
            "[[package]]\nname = \"x\"\nname = \"y\"\n",
            "[[package]]\nname = \"x\"\nversion = \"1.0.0\"\ngit = \"ext::sh -c evil\"\nchecksum = \"sha256:0000000000000000000000000000000000000000000000000000000000000000\"\n",
        ] {
            let error = parse_index(bad, "test-index").expect_err("rejected");
            assert_eq!(error.code, "NX0909", "{bad:?}: {error}");
        }
    }

    #[test]
    fn parses_entry_dependencies_and_renders_roundtrip() {
        let text = format!(
            "[[package]]\nname = \"wrapper\"\nversion = \"1.0.0\"\n\
             git = \"../wrapper\"\nchecksum = \"{CHECKSUM}\"\n\
             dependencies = [\"helper ^1.2\", \"other >=1, <2\", \"any\"]\n"
        );
        let index = parse_index(&text, "test-index").expect("parses");
        let entry = &index.entries[0];
        assert_eq!(entry.dependencies.len(), 3);
        assert_eq!(entry.dependencies[0].name, "helper");
        assert!(entry.dependencies[0]
            .constraint
            .matches(Version::new(1, 5, 0)));
        assert!(!entry.dependencies[0]
            .constraint
            .matches(Version::new(2, 0, 0)));
        assert!(entry.dependencies[2]
            .constraint
            .matches(Version::new(9, 9, 9)));
        let rendered = render_index_entry(entry);
        let reparsed = parse_index(&rendered, "roundtrip").expect("rendered parses");
        assert_eq!(reparsed.entries[0], *entry);
    }

    #[test]
    fn rejects_bad_entry_dependencies() {
        for deps in [
            "[\"9bad ^1\"]",
            "[\"helper ^\"]",
            "[\"helper ^1\", \"helper ^2\"]",
            "[\"wrapper ^1\"]",
            "\"helper ^1\"",
        ] {
            let text = format!(
                "[[package]]\nname = \"wrapper\"\nversion = \"1.0.0\"\n\
                 git = \"../wrapper\"\nchecksum = \"{CHECKSUM}\"\n\
                 dependencies = {deps}\n"
            );
            let error = parse_index(&text, "test-index").expect_err("rejected");
            assert_eq!(error.code, "NX0909", "{deps}: {error}");
        }
        // Pre-release versions are rejected, never silently ordered.
        let text = format!(
            "[[package]]\nname = \"wrapper\"\nversion = \"1.0.0-alpha\"\n\
             git = \"../wrapper\"\nchecksum = \"{CHECKSUM}\"\n"
        );
        let error = parse_index(&text, "test-index").expect_err("prerelease rejected");
        assert!(error.message.contains("pre-release"), "{error}");
    }

    #[test]
    fn git_url_validation_blocks_injection() {
        for bad in [
            "-oProxyCommand=evil",
            "ext::sh -c evil",
            "https://x y",
            "",
            // Embedded credentials would leak into nexa.lock.
            "https://user:secret@example.invalid/x.git",
            "https://token@example.invalid/x.git",
        ] {
            assert!(validate_git_url(bad).is_err(), "{bad:?}");
        }
        for good in [
            "https://example.invalid/x.git",
            "git@example.invalid:x.git",
            "file:///srv/x.git",
            "../x",
            "/srv/x",
        ] {
            assert!(validate_git_url(good).is_ok(), "{good:?}");
        }
        assert!(validate_rev("--upload-pack=evil").is_err());
        assert!(validate_rev("v1.2.0").is_ok());
    }

    #[test]
    fn git_checkout_rejects_traversal_package_names() {
        // The name becomes a cache directory component.
        let cache = Path::new("/nonexistent-nexa-cache");
        for bad in ["../evil", "a/b", "..", ""] {
            let error = ensure_git_checkout(bad, "https://example.invalid/x.git", None, cache)
                .expect_err("rejected before touching the cache");
            assert_eq!(error.code, "NX0910", "{bad:?}: {error}");
        }
    }

    #[test]
    fn index_locations_are_local_only() {
        let root = Path::new("/proj");
        assert_eq!(
            index_path("idx.toml", root).expect("relative"),
            PathBuf::from("/proj/idx.toml")
        );
        assert_eq!(
            index_path("file:///srv/idx.toml", root).expect("file url"),
            PathBuf::from("/srv/idx.toml")
        );
        assert_eq!(
            index_path("file://localhost/srv/idx.toml", root).expect("localhost"),
            PathBuf::from("/srv/idx.toml")
        );
        let error =
            index_path("https://example.invalid/idx.toml", root).expect_err("hosted index refused");
        assert_eq!(error.code, "NX0909");
        assert!(error.message.contains("--registry"), "{error}");
    }

    #[test]
    fn local_git_urls_resolve_against_base() {
        let base = Path::new("/proj/app");
        assert_eq!(
            resolve_local_git_url("../mathlib", base),
            "/proj/app/../mathlib"
        );
        for url in [
            "https://example.invalid/x.git",
            "file:///srv/x.git",
            "git@example.invalid:x.git",
            "/srv/x",
        ] {
            assert_eq!(resolve_local_git_url(url, base), url, "{url}");
        }
    }

    #[test]
    fn upsert_dependency_preserves_manifest() {
        let manifest = "[package]\nname = \"app\"\n\n[dependencies]\nfoo = \"^1.0\"\n\n[link]\nlibs = [\"m\"]\n";
        let (text, replaced) = upsert_dependency(manifest, "bar", "bar = \"^2.0\"");
        assert!(!replaced);
        assert!(
            text.contains("foo = \"^1.0\"\nbar = \"^2.0\"\n\n[link]"),
            "{text}"
        );
        let (text, replaced) = upsert_dependency(&text, "foo", "foo = \"^1.1\"");
        assert!(replaced);
        assert!(text.contains("foo = \"^1.1\""), "{text}");
        assert!(text.contains("libs = [\"m\"]"), "{text}");

        let (text, replaced) =
            upsert_dependency("[package]\nname = \"app\"\n", "foo", "foo = \"^1.0\"");
        assert!(!replaced);
        assert!(text.ends_with("[dependencies]\nfoo = \"^1.0\"\n"), "{text}");
    }
}
