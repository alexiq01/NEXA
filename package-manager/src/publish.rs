//! `nexac publish`: package a library project into a local
//! registry — copy its sources next to the index file, commit
//! them as a small git repository, and append the index entry
//! (with checksum and solver dependency metadata) that
//! `nexac add` / registry dependencies resolve through.
//!
//! Layout written next to the index file:
//!
//! ```text
//! nexa-index.toml                  <- entry appended here
//! packages/mathlib-1.2.0/          <- git repo: nexa.toml + src/**/*.nx
//! ```
//!
//! The entry's `git` is the relative path `packages/mathlib-1.2.0`
//! and `rev` is the exact commit created, so consumers clone a
//! pinned revision and verify the same checksum `nexac publish`
//! computed. Only the checksum-covered files are copied
//! (`nexa.toml`, `src/**/*.nx`, plus `README.md` when present):
//! what is published is exactly what the checksum describes.
//!
//! Publishing the same name+version twice is refused (`NX0912`)
//! unless forced, because silently replacing a version other
//! projects may already have locked would break the checksum
//! contract. For the hosted-registry counterpart (uploading a
//! bundle over HTTP with a bearer token) see [`crate::hosted`];
//! here the index directory is the registry, and sharing it
//! (git, a file share) is the publisher's choice.

use std::path::{Path, PathBuf};
use std::process::Command;

use crate::lock::package_checksum;
use crate::manifest::{load_manifest, valid_package_name};
use crate::registry::{
    index_location, index_path, parse_index, render_index_entry, IndexDependency, IndexEntry,
    ResolveOptions,
};
use crate::semver::{Constraint, Version};
use crate::PackageError;

/// Knobs for one publish.
#[derive(Clone, Debug, Default)]
pub struct PublishOptions {
    /// Index location as written by the user (path or `file://`
    /// URL); `None` falls back to `NEXA_INDEX`, `[registry] index`
    /// in the package manifest, then `./nexa-index.toml` in the
    /// working directory (created when missing).
    pub index: Option<String>,
    /// Replace an existing entry (and package directory) for the
    /// same name+version instead of refusing.
    pub force: bool,
    /// Compute and report everything, write nothing.
    pub dry_run: bool,
}

/// What a publish did (or, with `dry_run`, would do).
#[derive(Clone, Debug)]
pub struct Published {
    pub name: String,
    pub version: Version,
    pub checksum: String,
    /// The index file the entry was (or would be) appended to.
    pub index_path: PathBuf,
    /// Directory the package sources were (or would be) copied to.
    pub package_dir: PathBuf,
    /// Commit created in `package_dir`; `None` for a dry run.
    pub commit: Option<String>,
    /// The rendered `[[package]]` entry.
    pub entry_text: String,
    /// An existing name+version entry was replaced (`--force`).
    pub replaced: bool,
    pub warnings: Vec<String>,
}

fn publish_error(message: impl Into<String>) -> PackageError {
    PackageError::new("NX0912", message)
}

/// A package that passed publish validation.
pub(crate) struct ValidatedPackage {
    pub(crate) manifest: crate::manifest::Manifest,
    pub(crate) name: String,
    pub(crate) version: Version,
    pub(crate) dependencies: Vec<IndexDependency>,
    pub(crate) warnings: Vec<String>,
}

/// Validate the package manifest for publishing and collect the
/// solver dependency metadata.
pub(crate) fn validate_publishable(package_dir: &Path) -> Result<ValidatedPackage, PackageError> {
    let manifest =
        load_manifest(package_dir).map_err(|message| PackageError::new("NX0902", message))?;
    let name = manifest.name.clone().ok_or_else(|| {
        publish_error(format!(
            "cannot publish {}: [package] name is missing in nexa.toml",
            package_dir.display()
        ))
    })?;
    if !valid_package_name(&name) {
        return Err(publish_error(format!(
            "cannot publish: invalid package name `{name}`"
        )));
    }
    let version_text = manifest.version.clone().ok_or_else(|| {
        publish_error(format!(
            "cannot publish `{name}`: [package] version is missing in nexa.toml"
        ))
    })?;
    let version = Version::parse(&version_text).map_err(|message| {
        PackageError::new(
            "NX0907",
            format!("cannot publish `{name}`: invalid [package] version: {message}"),
        )
    })?;
    if !package_dir.join("src/lib.nx").is_file() {
        return Err(publish_error(format!(
            "cannot publish `{name}`: {} has no src/lib.nx \
             (only library packages can be registry dependencies)",
            package_dir.display()
        )));
    }

    // Dependency metadata for the solver + publishability rules.
    let mut dependencies = Vec::new();
    let mut warnings = Vec::new();
    for dependency in &manifest.dependencies {
        if dependency.path.is_some() {
            return Err(publish_error(format!(
                "cannot publish `{name}`: dependency `{}` is a path dependency, \
                 which would point nowhere for consumers; publish `{}` first and \
                 depend on it as a registry dependency ({} = \"{}\")",
                dependency.name,
                dependency.name,
                dependency.name,
                dependency.version.as_deref().unwrap_or("^0.1")
            )));
        }
        if dependency.git.is_some() {
            warnings.push(format!(
                "warning: dependency `{}` is a git dependency; it stays in the \
                 published manifest (consumers clone it) but is not recorded in \
                 the index solver metadata",
                dependency.name
            ));
            continue;
        }
        let constraint = match &dependency.version {
            Some(text) => Constraint::parse(text).map_err(|message| {
                PackageError::new(
                    "NX0907",
                    format!(
                        "cannot publish `{name}`: invalid constraint for \
                         dependency `{}`: {message}",
                        dependency.name
                    ),
                )
            })?,
            None => Constraint::any(),
        };
        dependencies.push(IndexDependency {
            name: dependency.name.clone(),
            constraint,
        });
    }

    Ok(ValidatedPackage {
        manifest,
        name,
        version,
        dependencies,
        warnings,
    })
}

/// Publish the library package in `package_dir` into the local
/// registry index. `cwd` is the directory relative `--index`
/// paths and the default `./nexa-index.toml` resolve against.
///
/// # Errors
/// `NX0912` for publish-specific refusals (no name/version, not a
/// library, path dependencies, duplicate name+version without
/// `--force`); `NX0909` for an unreadable/invalid existing index;
/// `NX0910` when git is unavailable or the commit fails.
pub fn publish_package(
    package_dir: &Path,
    cwd: &Path,
    options: &PublishOptions,
) -> Result<Published, PackageError> {
    let ValidatedPackage {
        manifest,
        name,
        version,
        dependencies,
        warnings,
    } = validate_publishable(package_dir)?;

    let checksum = package_checksum(package_dir)?;

    let (index_file, existing_text, existing) =
        resolve_publish_index(package_dir, cwd, options, &manifest)?;
    let index_dir = index_file
        .parent()
        .map_or_else(|| PathBuf::from("."), Path::to_path_buf);
    let replaced = existing
        .entries
        .iter()
        .any(|entry| entry.name == name && entry.version == version);
    if replaced && !options.force {
        return Err(publish_error(format!(
            "`{name}` {version} is already listed in {}; bump the version, \
             or pass --force to replace the entry (projects that locked the \
             old sources will then fail checksum verification)",
            index_file.display()
        )));
    }

    let relative_dir = format!("packages/{name}-{version}");
    let package_dest = index_dir.join(&relative_dir);
    let mut entry = IndexEntry {
        name: name.clone(),
        version,
        git: relative_dir,
        rev: None, // filled with the commit below (dry run: omitted)
        checksum: checksum.clone(),
        dependencies,
    };

    if options.dry_run {
        return Ok(Published {
            name,
            version,
            checksum,
            index_path: index_file,
            package_dir: package_dest,
            commit: None,
            entry_text: render_index_entry(&entry),
            replaced,
            warnings,
        });
    }

    // Copy the checksum-covered sources and commit them.
    if package_dest.exists() {
        if !options.force {
            return Err(publish_error(format!(
                "{} already exists; pass --force to replace it",
                package_dest.display()
            )));
        }
        std::fs::remove_dir_all(&package_dest).map_err(|e| {
            publish_error(format!(
                "cannot remove {} for --force republish: {e}",
                package_dest.display()
            ))
        })?;
    }
    copy_package_sources(package_dir, &package_dest)?;
    let copied_checksum = package_checksum(&package_dest)?;
    if copied_checksum != checksum {
        return Err(publish_error(format!(
            "published copy of `{name}` hashes to {copied_checksum}, expected \
             {checksum}; refusing to index it ({} left in place for inspection)",
            package_dest.display()
        )));
    }
    let commit = git_commit_package(&package_dest, &name, version)?;
    entry.rev = Some(commit.clone());
    let entry_text = render_index_entry(&entry);

    write_publish_index(
        &index_file,
        &existing_text,
        &existing,
        &entry,
        &entry_text,
        replaced,
    )?;

    Ok(Published {
        name,
        version,
        checksum,
        index_path: index_file,
        package_dir: package_dest,
        commit: Some(commit),
        entry_text,
        replaced,
        warnings,
    })
}

/// Resolve the index file to publish into and read/parse it when
/// it exists. An explicit `--index` / `NEXA_INDEX` is relative to
/// `cwd`; `[registry] index` is relative to the package; with
/// neither, `./nexa-index.toml` in `cwd`. A missing index file is
/// created: publishing is how a local registry starts.
fn resolve_publish_index(
    package_dir: &Path,
    cwd: &Path,
    options: &PublishOptions,
    manifest: &crate::manifest::Manifest,
) -> Result<(PathBuf, String, crate::registry::Index), PackageError> {
    let resolve_options = ResolveOptions {
        cache_dir: None,
        index: options.index.clone(),
        registry_url: None,
    };
    let index_file = match index_location(cwd, None, &resolve_options) {
        Some(location) => index_path(&location, cwd)?,
        None => match &manifest.registry_index {
            Some(location) => index_path(location, package_dir)?,
            None => cwd.join("nexa-index.toml"),
        },
    };
    // Publishing creates the index when it does not exist yet,
    // wherever it was configured to live; the printed path makes
    // a typo visible instead of silent.
    let existing_text = if index_file.is_file() {
        std::fs::read_to_string(&index_file).map_err(|e| {
            PackageError::new(
                "NX0909",
                format!("cannot read registry index {}: {e}", index_file.display()),
            )
        })?
    } else {
        String::new()
    };
    let existing = parse_index(&existing_text, &index_file.display().to_string())?;
    Ok((index_file, existing_text, existing))
}

/// Append `entry` to the index file, or rewrite the file without
/// the old entry when replacing (`--force`). The result must parse
/// before it replaces the old file.
fn write_publish_index(
    index_file: &Path,
    existing_text: &str,
    existing: &crate::registry::Index,
    entry: &IndexEntry,
    entry_text: &str,
    replaced: bool,
) -> Result<(), PackageError> {
    const HEADER: &str = "# NPMX local registry index. Entries are appended by \
                          `nexac publish`;\n# see docs/npmx.md for the format.\n\n";
    let new_text = if replaced {
        let mut out = String::from(HEADER);
        for old in &existing.entries {
            if old.name == entry.name && old.version == entry.version {
                continue;
            }
            out.push_str(&render_index_entry(old));
            out.push('\n');
        }
        out.push_str(entry_text);
        out
    } else if existing_text.trim().is_empty() {
        format!("{HEADER}{entry_text}")
    } else {
        let mut out = existing_text.to_owned();
        if !out.ends_with('\n') {
            out.push('\n');
        }
        out.push('\n');
        out.push_str(entry_text);
        out
    };
    parse_index(&new_text, &index_file.display().to_string())?;
    if let Some(parent) = index_file.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)
                .map_err(|e| publish_error(format!("cannot create {}: {e}", parent.display())))?;
        }
    }
    std::fs::write(index_file, new_text).map_err(|e| {
        publish_error(format!(
            "cannot write registry index {}: {e}",
            index_file.display()
        ))
    })
}

/// Copy `nexa.toml`, `src/**/*.nx` and `README.md` (when present)
/// from `from` to `to`, creating directories. Symlinked sources
/// were already rejected by [`package_checksum`]; anything else in
/// the package directory is not published.
fn copy_package_sources(from: &Path, to: &Path) -> Result<(), PackageError> {
    let mut files = vec![PathBuf::from("nexa.toml")];
    collect_nx_relative(&from.join("src"), Path::new("src"), &mut files, 0)?;
    if from.join("README.md").is_file() {
        files.push(PathBuf::from("README.md"));
    }
    for relative in files {
        let dest = to.join(&relative);
        if let Some(parent) = dest.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| publish_error(format!("cannot create {}: {e}", parent.display())))?;
        }
        std::fs::copy(from.join(&relative), &dest).map_err(|e| {
            publish_error(format!(
                "cannot copy {} to {}: {e}",
                from.join(&relative).display(),
                dest.display()
            ))
        })?;
    }
    Ok(())
}

pub(crate) fn collect_nx_relative(
    dir: &Path,
    relative: &Path,
    out: &mut Vec<PathBuf>,
    depth: usize,
) -> Result<(), PackageError> {
    if depth > 32 {
        return Err(publish_error(format!(
            "package sources under {} are nested too deeply to publish",
            dir.display()
        )));
    }
    let entries = std::fs::read_dir(dir)
        .map_err(|e| publish_error(format!("cannot read {}: {e}", dir.display())))?;
    let mut paths: Vec<PathBuf> = entries.flatten().map(|entry| entry.path()).collect();
    paths.sort();
    for path in paths {
        let Some(file_name) = path.file_name() else {
            continue;
        };
        let child_relative = relative.join(file_name);
        if path.is_dir() {
            collect_nx_relative(&path, &child_relative, out, depth + 1)?;
        } else if path.extension().is_some_and(|ext| ext == "nx") {
            out.push(child_relative);
        }
    }
    Ok(())
}

/// `git init` + commit the published copy; returns the commit.
/// Identity is pinned with `-c` so publishing never depends on
/// (or leaks) the user's git configuration.
fn git_commit_package(dir: &Path, name: &str, version: Version) -> Result<String, PackageError> {
    let run = |args: &[&str]| -> Result<String, PackageError> {
        let output = Command::new("git")
            .arg("-C")
            .arg(dir)
            .args([
                "-c",
                "user.name=NPMX",
                "-c",
                "user.email=npmx@localhost",
                "-c",
                "commit.gpgsign=false",
            ])
            .args(args)
            .env("GIT_TERMINAL_PROMPT", "0")
            .output()
            .map_err(|e| {
                PackageError::new(
                    "NX0910",
                    format!("cannot run git to publish `{name}` (is git installed?): {e}"),
                )
            })?;
        if output.status.success() {
            Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
        } else {
            Err(PackageError::new(
                "NX0910",
                format!(
                    "git {} failed while publishing `{name}`: {}",
                    args.first().unwrap_or(&""),
                    String::from_utf8_lossy(&output.stderr).trim()
                ),
            ))
        }
    };
    run(&["init", "--quiet", "-b", "main"])?;
    run(&["add", "-A"])?;
    run(&["commit", "--quiet", "-m", &format!("{name} {version}")])?;
    run(&["rev-parse", "HEAD"])
}
