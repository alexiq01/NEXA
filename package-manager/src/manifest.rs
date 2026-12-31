//! The `nexa.toml` manifest: a deliberately small TOML subset.
//!
//! Supported: `[section]` headers, `key = "string"` pairs, inline
//! tables for dependency entries
//! (`name = { path = "../lib", version = "^1.2" }`), and string
//! arrays for `[link] libs = ["m"]`. Comments (`#`) work outside
//! strings. Anything else (numbers, dotted keys, multi-line
//! strings, nested tables) is a parse error with a line number, not
//! a silent misread.
//!
//! Unknown `[package]` keys and unknown sections are ignored for
//! forward compatibility, but unknown keys inside a dependency entry,
//! `[link]` or `[registry]` are errors: silently ignoring a key would
//! pretend a dependency resolves when it does not.
//!
//! A dependency is one of: a path dependency
//! (`{ path = "../lib", version = "^1.2" }`), a git dependency
//! (`{ git = "https://…/lib.git", rev = "v1.2.0", version = "^1.2",
//! checksum = "sha256:…" }`, cloned with the system `git` into the
//! NPMX cache), or a registry dependency (`foo = "^1.2"`), resolved
//! through the local index file named by `[registry] index` (see
//! [`crate::registry`]).
//!
//! This parser started life in the CLI (Milestone 9 Stage 2) and
//! moved here unchanged in spirit when NPMX landed in Stage 3.

use std::fmt;
use std::path::{Path, PathBuf};

/// The manifest edition this NPMX understands.
pub const SUPPORTED_EDITION: &str = "1";

/// One `[dependencies]` entry.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Dependency {
    pub name: String,
    /// `version = "..."` requirement, if declared. A version with
    /// neither `path` nor `git` is a registry dependency, resolved
    /// through the configured local index file.
    pub version: Option<String>,
    /// `path = "..."` local path, relative to the declaring
    /// package's directory, if declared.
    pub path: Option<String>,
    /// `git = "..."` repository URL (or local path / `file://` URL)
    /// to clone with the system `git`, if declared.
    pub git: Option<String>,
    /// `rev = "..."` commit, tag or branch to check out of the git
    /// repository. Only valid with `git`. `nexac add` pins the exact
    /// commit here.
    pub rev: Option<String>,
    /// `checksum = "sha256:..."` integrity pin over the package
    /// sources (see [`crate::lock::package_checksum`]). Only valid
    /// with `git` or a registry dependency; a mismatch is `NX0911`.
    pub checksum: Option<String>,
}

/// A parsed `nexa.toml`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Manifest {
    pub name: Option<String>,
    pub version: Option<String>,
    pub edition: Option<String>,
    pub dependencies: Vec<Dependency>,
    /// `[link] libs`: native libraries to link (`-l<name>`) when
    /// building this package (or a package depending on it) for the
    /// native target.
    pub link_libs: Vec<String>,
    /// Whether `[link] libs` was present (duplicate detection even
    /// when the first value is an empty array).
    pub link_libs_present: bool,
    /// `[registry] index`: local index file (path relative to this
    /// package, or a `file://` URL) listing registry packages. Only
    /// the root project's value is used. Takes priority over
    /// `[registry] url` when both are set; see [`crate::registry`].
    pub registry_index: Option<String>,
    /// `[registry] url`: base URL of a hosted NPMX registry
    /// (e.g. `https://registry.example.com`), used by
    /// `nexac publish/search/install --registry` and to resolve
    /// registry dependencies when no local index is configured.
    /// See `docs/registry-deploy.md`.
    pub registry_url: Option<String>,
    /// Where the manifest was loaded from, when loaded from disk.
    pub path: Option<PathBuf>,
}

impl Manifest {
    /// Package name, falling back to `fallback` (usually the
    /// directory name) when `[package] name` is absent.
    #[must_use]
    pub fn package_name<'a>(&'a self, fallback: &'a str) -> &'a str {
        self.name.as_deref().unwrap_or(fallback)
    }
}

/// A manifest parse failure, with the 1-based line that caused it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ManifestError {
    pub line: usize,
    pub message: String,
}

impl fmt::Display for ManifestError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "nexa.toml:{}: {}", self.line, self.message)
    }
}

impl std::error::Error for ManifestError {}

fn err(line: usize, message: impl Into<String>) -> ManifestError {
    ManifestError {
        line,
        message: message.into(),
    }
}

/// Whether `name` is a valid package name: starts with a letter,
/// then letters, digits, `-` and `_`. The module name used in
/// `use` declarations replaces `-` with `_` (see
/// [`module_name`]).
#[must_use]
pub fn valid_package_name(name: &str) -> bool {
    let mut chars = name.chars();
    matches!(chars.next(), Some(c) if c.is_ascii_alphabetic())
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// The `use`-path segment for a package: `-` becomes `_`, so
/// package `math-lib` is imported as `use math_lib::add;`.
#[must_use]
pub fn module_name(package_name: &str) -> String {
    package_name.replace('-', "_")
}

/// Strip a `#` comment that is outside any string literal.
pub(crate) fn strip_comment(line: &str) -> &str {
    let mut in_string = false;
    let mut escaped = false;
    for (i, c) in line.char_indices() {
        match c {
            '\\' if in_string => escaped = !escaped,
            '"' if !escaped => in_string = !in_string,
            '#' if !in_string => return line[..i].trim_end(),
            _ => escaped = false,
        }
    }
    line.trim_end()
}

/// Parse a `"..."` string literal occupying the whole input.
pub(crate) fn parse_string(text: &str, line: usize) -> Result<String, ManifestError> {
    let text = text.trim();
    let Some(inner) = text.strip_prefix('"').and_then(|t| t.strip_suffix('"')) else {
        return Err(err(
            line,
            format!("expected a quoted string, found `{text}`"),
        ));
    };
    let mut out = String::new();
    let mut chars = inner.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            match chars.next() {
                Some('n') => out.push('\n'),
                Some('t') => out.push('\t'),
                Some('r') => out.push('\r'),
                Some('\\') => out.push('\\'),
                Some('"') => out.push('"'),
                _ => return Err(err(line, "unsupported escape in string")),
            }
        } else if c == '"' {
            return Err(err(line, "unescaped quote in string"));
        } else {
            out.push(c);
        }
    }
    Ok(out)
}

/// Split `a = "1", b = "2"` on top-level commas (outside strings).
pub(crate) fn split_top_level(text: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut in_string = false;
    let mut escaped = false;
    let mut start = 0;
    for (i, c) in text.char_indices() {
        match c {
            '\\' if in_string => escaped = !escaped,
            '"' if !escaped => in_string = !in_string,
            ',' if !in_string => {
                parts.push(&text[start..i]);
                start = i + 1;
            }
            _ => escaped = false,
        }
    }
    parts.push(&text[start..]);
    parts
}

/// Parse `["a", "b"]` (string array, trailing comma allowed).
pub(crate) fn parse_string_array(text: &str, line: usize) -> Result<Vec<String>, ManifestError> {
    let text = text.trim();
    let Some(inner) = text.strip_prefix('[').and_then(|t| t.strip_suffix(']')) else {
        return Err(err(
            line,
            format!("expected an array of strings, found `{text}`"),
        ));
    };
    let mut values = Vec::new();
    for part in split_top_level(inner) {
        let part = part.trim();
        if part.is_empty() {
            continue;
        }
        values.push(parse_string(part, line)?);
    }
    Ok(values)
}

fn parse_dependency(name: &str, value: &str, line: usize) -> Result<Dependency, ManifestError> {
    let mut dep = Dependency {
        name: name.to_owned(),
        ..Dependency::default()
    };
    let value = value.trim();
    if value.starts_with('"') {
        // `foo = "^1.2"` shorthand: a registry dependency.
        dep.version = Some(parse_string(value, line)?);
        return Ok(dep);
    }
    let Some(inner) = value.strip_prefix('{').and_then(|t| t.strip_suffix('}')) else {
        return Err(err(
            line,
            format!(
                "dependency `{name}` must be a version string or an inline table, found `{value}`"
            ),
        ));
    };
    for part in split_top_level(inner) {
        let part = part.trim();
        if part.is_empty() {
            continue;
        }
        let Some((key, val)) = part.split_once('=') else {
            return Err(err(
                line,
                format!("expected `key = \"value\"`, found `{part}`"),
            ));
        };
        let slot = match key.trim() {
            "version" => &mut dep.version,
            "path" => &mut dep.path,
            "git" => &mut dep.git,
            "rev" => &mut dep.rev,
            "checksum" => &mut dep.checksum,
            other => {
                return Err(err(
                    line,
                    format!(
                        "unknown key `{other}` in dependency `{name}` \
                         (supported: `path`, `git`, `rev`, `version`, `checksum`)"
                    ),
                ));
            }
        };
        if slot.is_some() {
            return Err(err(
                line,
                format!("duplicate key `{}` in dependency `{name}`", key.trim()),
            ));
        }
        *slot = Some(parse_string(val, line)?);
    }
    if dep.path.is_none() && dep.git.is_none() && dep.version.is_none() {
        return Err(err(
            line,
            format!("dependency `{name}` declares none of `path`, `git` or `version`"),
        ));
    }
    if dep.path.is_some() && dep.git.is_some() {
        return Err(err(
            line,
            format!("dependency `{name}` declares both `path` and `git`; pick one"),
        ));
    }
    if dep.rev.is_some() && dep.git.is_none() {
        return Err(err(
            line,
            format!("dependency `{name}` declares `rev` without `git`"),
        ));
    }
    if dep.checksum.is_some() && dep.path.is_some() {
        return Err(err(
            line,
            format!(
                "dependency `{name}` declares `checksum` with `path`; \
                 path dependencies are pinned by nexa.lock instead"
            ),
        ));
    }
    Ok(dep)
}

/// Parse manifest text.
///
/// # Errors
/// Returns [`ManifestError`] with the offending line for anything
/// outside the supported TOML subset.
pub fn parse_manifest(text: &str) -> Result<Manifest, ManifestError> {
    let mut manifest = Manifest::default();
    let mut section = String::new();
    for (index, raw_line) in text.lines().enumerate() {
        let line_no = index + 1;
        let line = strip_comment(raw_line).trim();
        if line.is_empty() {
            continue;
        }
        if let Some(header) = line.strip_prefix('[') {
            let Some(name) = header.strip_suffix(']') else {
                return Err(err(line_no, format!("malformed section header `{line}`")));
            };
            name.trim().clone_into(&mut section);
            if section.is_empty() {
                return Err(err(line_no, "empty section header"));
            }
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            return Err(err(
                line_no,
                format!("expected `key = value`, found `{line}`"),
            ));
        };
        let key = key.trim().trim_matches('"');
        if key.is_empty() {
            return Err(err(line_no, "empty key"));
        }
        match section.as_str() {
            "package" => {
                let slot = match key {
                    "name" => &mut manifest.name,
                    "version" => &mut manifest.version,
                    "edition" => &mut manifest.edition,
                    // Unknown [package] keys are ignored (forward compat).
                    _ => continue,
                };
                if slot.is_some() {
                    return Err(err(line_no, format!("duplicate [package] key `{key}`")));
                }
                *slot = Some(parse_string(value, line_no)?);
            }
            "dependencies" => {
                if manifest.dependencies.iter().any(|d| d.name == key) {
                    return Err(err(line_no, format!("duplicate dependency `{key}`")));
                }
                manifest
                    .dependencies
                    .push(parse_dependency(key, value, line_no)?);
            }
            "link" => match key {
                "libs" => {
                    if manifest.link_libs_present {
                        return Err(err(line_no, "duplicate [link] key `libs`"));
                    }
                    manifest.link_libs_present = true;
                    manifest.link_libs = parse_string_array(value, line_no)?;
                }
                other => {
                    return Err(err(
                        line_no,
                        format!("unknown key `{other}` in [link] (supported: `libs`)"),
                    ));
                }
            },
            "registry" => match key {
                "index" => {
                    if manifest.registry_index.is_some() {
                        return Err(err(line_no, "duplicate [registry] key `index`"));
                    }
                    manifest.registry_index = Some(parse_string(value, line_no)?);
                }
                "url" => {
                    if manifest.registry_url.is_some() {
                        return Err(err(line_no, "duplicate [registry] key `url`"));
                    }
                    manifest.registry_url = Some(parse_string(value, line_no)?);
                }
                other => {
                    return Err(err(
                        line_no,
                        format!("unknown key `{other}` in [registry] (supported: `index`, `url`)"),
                    ));
                }
            },
            // Unknown sections are ignored so future manifest fields
            // do not break this NPMX; it will claim the ones it needs.
            _ => {}
        }
    }
    Ok(manifest)
}

/// Load and parse `<dir>/nexa.toml`.
///
/// # Errors
/// Returns a human-readable message when the file cannot be read or
/// does not parse.
pub fn load_manifest(dir: &Path) -> Result<Manifest, String> {
    let path = dir.join("nexa.toml");
    let text = std::fs::read_to_string(&path)
        .map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    let mut manifest = parse_manifest(&text).map_err(|e| format!("{}: {e}", path.display()))?;
    manifest.path = Some(path);
    Ok(manifest)
}

/// Warning for a manifest edition this NPMX does not understand, if
/// any. Resolution continues as edition `"1"` (the Stage 2 CLI
/// behavior), because the edition currently changes nothing.
#[must_use]
pub fn edition_warning(manifest: &Manifest) -> Option<String> {
    manifest.edition.as_ref().and_then(|edition| {
        (edition != SUPPORTED_EDITION).then(|| {
            format!(
                "warning: nexa.toml edition \"{edition}\" is not understood by this nexac \
                 (supported: \"{SUPPORTED_EDITION}\"); continuing as edition \"{SUPPORTED_EDITION}\""
            )
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_package_dependencies_and_link() {
        let manifest = parse_manifest(
            "# comment\n[package]\nname = \"demo\" # trailing\nversion = \"0.2.0\"\nedition = \"1\"\n\n\
             [dependencies]\nfoo = \"^1.0\"\nbar = { path = \"../bar\", version = \"^0.1\" }\nbaz = { path = \"../baz\" }\n\n\
             [link]\nlibs = [\"m\", \"ssl\"]\n",
        )
        .expect("manifest parses");
        assert_eq!(manifest.name.as_deref(), Some("demo"));
        assert_eq!(manifest.version.as_deref(), Some("0.2.0"));
        assert_eq!(manifest.dependencies.len(), 3);
        assert_eq!(manifest.dependencies[0].version.as_deref(), Some("^1.0"));
        assert_eq!(manifest.dependencies[0].path, None);
        assert_eq!(manifest.dependencies[1].path.as_deref(), Some("../bar"));
        assert_eq!(manifest.dependencies[2].version, None);
        assert_eq!(manifest.link_libs, ["m", "ssl"]);
        assert!(edition_warning(&manifest).is_none());
    }

    #[test]
    fn rejects_unsupported_toml_with_line() {
        let error = parse_manifest("[package]\nname = 42\n").expect_err("number rejected");
        assert_eq!(error.line, 2);
    }

    #[test]
    fn parses_git_dependency_and_registry_index() {
        let manifest = parse_manifest(
            "[package]\nname = \"app\"\n\n[registry]\nindex = \"../nexa-index.toml\"\n\n\
             [dependencies]\nfoo = { git = \"https://example.invalid/foo.git\", rev = \"v1.0.0\", \
             version = \"^1.0\", checksum = \"sha256:abc\" }\nbar = \"^2.0\"\n",
        )
        .expect("manifest parses");
        assert_eq!(
            manifest.registry_index.as_deref(),
            Some("../nexa-index.toml")
        );
        let foo = &manifest.dependencies[0];
        assert_eq!(foo.git.as_deref(), Some("https://example.invalid/foo.git"));
        assert_eq!(foo.rev.as_deref(), Some("v1.0.0"));
        assert_eq!(foo.checksum.as_deref(), Some("sha256:abc"));
        assert_eq!(manifest.dependencies[1].version.as_deref(), Some("^2.0"));
    }

    #[test]
    fn rejects_unknown_dependency_and_link_keys() {
        let error = parse_manifest("[dependencies]\nfoo = { branch = \"main\" }\n")
            .expect_err("branch key rejected");
        assert!(error.message.contains("unknown key `branch`"), "{error}");
        let error = parse_manifest("[link]\ndirs = [\"/opt/lib\"]\n").expect_err("dirs rejected");
        assert!(error.message.contains("unknown key `dirs`"), "{error}");
        let parsed = parse_manifest("[registry]\nurl = \"https://example.invalid\"\n")
            .expect("registry url parses");
        assert_eq!(
            parsed.registry_url.as_deref(),
            Some("https://example.invalid")
        );
        let error = parse_manifest("[registry]\nfoo = \"x\"\n").expect_err("unknown registry key");
        assert!(error.message.contains("unknown key `foo`"), "{error}");
        let error =
            parse_manifest("[dependencies]\nfoo = {}\n").expect_err("empty dependency rejected");
        assert!(error.message.contains("none of"), "{error}");
        let error = parse_manifest(
            "[dependencies]\nfoo = { path = \"../foo\", git = \"https://example.invalid\" }\n",
        )
        .expect_err("path+git rejected");
        assert!(error.message.contains("both `path` and `git`"), "{error}");
        let error = parse_manifest("[dependencies]\nfoo = { version = \"^1\", rev = \"v1\" }\n")
            .expect_err("rev without git rejected");
        assert!(error.message.contains("`rev` without `git`"), "{error}");
    }

    #[test]
    fn rejects_duplicates() {
        assert!(parse_manifest("[package]\nname = \"a\"\nname = \"b\"\n").is_err());
        assert!(parse_manifest("[dependencies]\na = \"1\"\na = \"2\"\n").is_err());
        assert!(parse_manifest("[dependencies]\na = { path = \"x\", path = \"y\" }\n").is_err());
    }

    #[test]
    fn package_names_and_module_names() {
        assert!(valid_package_name("mathlib"));
        assert!(valid_package_name("math-lib_2"));
        assert!(!valid_package_name("9lib"));
        assert!(!valid_package_name("math lib"));
        assert!(!valid_package_name(""));
        assert_eq!(module_name("math-lib"), "math_lib");
        assert_eq!(module_name("mathlib"), "mathlib");
    }

    #[test]
    fn edition_warning_for_unknown_edition() {
        let manifest =
            parse_manifest("[package]\nname = \"x\"\nedition = \"2\"\n").expect("parses");
        let warning = edition_warning(&manifest).expect("warns");
        assert!(warning.contains("edition \"2\""), "{warning}");
    }
}
