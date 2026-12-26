//! Project detection: a command argument may be a `.nx` file, a
//! project directory (`nexa.toml` + `src/main.nx`, or `src/lib.nx`
//! for a library project), or omitted (the current directory as a
//! project).
//!
//! Manifest parsing and dependency resolution live in `nexa-npmx`;
//! this module only decides what the target is. Warnings and
//! `NX09xx` package errors surface when a command resolves
//! dependencies (`commands::prepare`), not here, so commands that
//! never load the program (`fmt`, `doc`) stay quiet about them.

use std::path::{Path, PathBuf};

use nexa_npmx::manifest::{load_manifest, Manifest};

/// A resolved compilation target.
#[derive(Clone, Debug)]
pub struct Resolved {
    /// Entry source file handed to the driver (`src/main.nx`, or
    /// `src/lib.nx` for a library project).
    pub entry: PathBuf,
    /// Project root when the target is a project, `None` for a
    /// single file.
    pub project_dir: Option<PathBuf>,
    /// Parsed manifest for projects.
    pub manifest: Option<Manifest>,
    /// Name used for default output files (package name for
    /// projects, file stem for single files).
    pub name: String,
    /// Library project (`src/lib.nx` but no `src/main.nx`):
    /// check/doc/test/tree/update work, build/run/compile/bench
    /// have no `main` to build.
    pub library: bool,
}

impl Resolved {
    /// Default build output path for a target: `target/<name>[.nxbc]`
    /// inside a project, beside the source file otherwise.
    #[must_use]
    pub fn default_output(&self, native: bool) -> PathBuf {
        let file_name = if native {
            if cfg!(windows) {
                format!("{}.exe", self.name)
            } else {
                self.name.clone()
            }
        } else {
            format!("{}.nxbc", self.name)
        };
        match &self.project_dir {
            Some(dir) => dir.join("target").join(file_name),
            None => self
                .entry
                .parent()
                .map_or_else(|| PathBuf::from(&file_name), |p| p.join(&file_name)),
        }
    }

    /// Directory sibling modules resolve against (the entry's parent).
    #[must_use]
    pub fn entry_dir(&self) -> PathBuf {
        self.entry
            .parent()
            .map_or_else(|| PathBuf::from("."), Path::to_path_buf)
    }
}

/// Whether `dir` is a NEXA project: `nexa.toml` plus
/// `src/main.nx` (application) or `src/lib.nx` (library).
#[must_use]
pub fn is_project_dir(dir: &Path) -> bool {
    dir.join("nexa.toml").is_file()
        && (dir.join("src").join("main.nx").is_file() || dir.join("src").join("lib.nx").is_file())
}

fn resolve_project(dir: &Path) -> Result<Resolved, String> {
    let manifest = load_manifest(dir)?;
    let fallback = dir
        .file_name()
        .map_or_else(|| "main".to_owned(), |n| n.to_string_lossy().into_owned());
    let name = manifest.package_name(&fallback).to_owned();
    let main_nx = dir.join("src").join("main.nx");
    let (entry, library) = if main_nx.is_file() {
        (main_nx, false)
    } else {
        (dir.join("src").join("lib.nx"), true)
    };
    Ok(Resolved {
        entry,
        project_dir: Some(dir.to_path_buf()),
        manifest: Some(manifest),
        name,
        library,
    })
}

/// Resolve a command's optional file/directory argument against `cwd`.
///
/// # Errors
/// Returns a human-readable message when the path does not exist, is
/// neither a `.nx` file nor a project directory, or the manifest
/// does not parse.
pub fn resolve(arg: Option<&Path>, cwd: &Path) -> Result<Resolved, String> {
    let Some(arg) = arg else {
        if is_project_dir(cwd) {
            return resolve_project(cwd);
        }
        return Err(format!(
            "no project found in {} (expected nexa.toml and src/main.nx or src/lib.nx); \
             pass a .nx file or project directory, or run `nexac init <name>`",
            cwd.display()
        ));
    };
    let path = if arg.is_absolute() {
        arg.to_path_buf()
    } else {
        cwd.join(arg)
    };
    if path.is_file() {
        if path.extension().is_some_and(|ext| ext == "nx") {
            let name = path
                .file_stem()
                .map_or_else(|| "main".to_owned(), |n| n.to_string_lossy().into_owned());
            return Ok(Resolved {
                entry: path,
                project_dir: None,
                manifest: None,
                name,
                library: false,
            });
        }
        return Err(format!("{} is not a .nx file", path.display()));
    }
    if path.is_dir() {
        if is_project_dir(&path) {
            return resolve_project(&path);
        }
        let missing = if path.join("nexa.toml").is_file() {
            "src/main.nx or src/lib.nx"
        } else {
            "nexa.toml"
        };
        return Err(format!(
            "{} is not a NEXA project (missing {missing}); \
             pass a .nx file or run `nexac init <name>`",
            path.display()
        ));
    }
    Err(format!("{} does not exist", path.display()))
}

/// Collect `.nx` files under `dir`, recursively, sorted, skipping
/// `target/` build output.
#[must_use]
pub fn collect_nx_files(dir: &Path) -> Vec<PathBuf> {
    let mut files = Vec::new();
    collect_into(dir, &mut files);
    files.sort();
    files
}

fn collect_into(dir: &Path, files: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            if path.file_name().is_some_and(|n| n == "target") {
                continue;
            }
            collect_into(&path, files);
        } else if path.extension().is_some_and(|ext| ext == "nx") {
            files.push(path);
        }
    }
}
