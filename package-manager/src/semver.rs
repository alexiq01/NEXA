//! Semantic versions and version constraints for NPMX.
//!
//! A [`Version`] is a full `major.minor.patch` triple. Pre-release
//! (`1.0.0-alpha`) and build-metadata (`1.0.0+build`) suffixes are
//! rejected with a clear message rather than silently ignored:
//! NPMX has no registry yet, and ordering rules for pre-releases
//! belong with the registry design.
//!
//! A [`Constraint`] is a comma-separated list of comparators, all of
//! which must hold (`>=1.2, <2`). Each comparator is an optional
//! operator plus a possibly partial version:
//!
//! | Written     | Meaning                                  |
//! |-------------|------------------------------------------|
//! | `*` / `x`   | any version                              |
//! | `1.2.*`     | `>=1.2.0, <1.3.0`                       |
//! | `1.*`       | `>=1.0.0, <2.0.0`                       |
//! | `1.2.3`     | caret (same as `^1.2.3`, Cargo-style)    |
//! | `^1.2.3`    | `>=1.2.3, <2.0.0`                       |
//! | `^0.2.3`    | `>=0.2.3, <0.3.0`                       |
//! | `^0.0.3`    | `>=0.0.3, <0.0.4`                       |
//! | `^1.2`      | `>=1.2.0, <2.0.0`                       |
//! | `^0`        | `>=0.0.0, <1.0.0`                       |
//! | `~1.2.3`    | `>=1.2.3, <1.3.0`                       |
//! | `~1.2`      | `>=1.2.0, <1.3.0`                       |
//! | `~1`        | `>=1.0.0, <2.0.0`                       |
//! | `=1.2.3`    | exactly `1.2.3`                          |
//! | `=1.2`      | `>=1.2.0, <1.3.0`                       |
//! | `>=1.2`     | `>=1.2.0`                               |
//! | `>1.2`      | `>=1.3.0` (greater than any `1.2.x`)     |
//! | `<1.2`      | `<1.2.0`                                 |
//! | `<=1.2`     | `<1.3.0` (at most any `1.2.x`)           |
//!
//! Full-version comparators (`>1.2.3` etc.) compare directly.

use std::fmt;

/// A full semantic version `major.minor.patch`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Version {
    pub major: u64,
    pub minor: u64,
    pub patch: u64,
}

impl Version {
    #[must_use]
    pub const fn new(major: u64, minor: u64, patch: u64) -> Self {
        Self {
            major,
            minor,
            patch,
        }
    }

    /// Parse a full `major.minor.patch` version.
    ///
    /// # Errors
    /// Returns a human-readable message for partial versions,
    /// pre-release/build suffixes, leading zeros and non-numeric
    /// components.
    pub fn parse(text: &str) -> Result<Self, String> {
        let text = text.trim();
        reject_suffix(text)?;
        let parts: Vec<&str> = text.split('.').collect();
        if parts.len() != 3 {
            return Err(format!(
                "version `{text}` is not a full semantic version (expected major.minor.patch)"
            ));
        }
        let mut numbers = [0_u64; 3];
        for (slot, part) in numbers.iter_mut().zip(parts) {
            *slot = parse_component(part)
                .ok_or_else(|| format!("version `{text}` has an invalid component `{part}`"))?;
        }
        Ok(Self::new(numbers[0], numbers[1], numbers[2]))
    }
}

impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)
    }
}

fn reject_suffix(text: &str) -> Result<(), String> {
    if text.contains('-') {
        return Err(format!(
            "pre-release versions are not supported yet: `{text}`"
        ));
    }
    if text.contains('+') {
        return Err(format!(
            "build metadata in versions is not supported yet: `{text}`"
        ));
    }
    Ok(())
}

fn parse_component(part: &str) -> Option<u64> {
    if part.is_empty() || !part.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    if part.len() > 1 && part.starts_with('0') {
        return None; // leading zeros are invalid semver
    }
    part.parse().ok()
}

/// A possibly partial version as written in a constraint:
/// `1`, `1.2` or `1.2.3`, where trailing components may be
/// wildcards (`*`/`x`), which simply lower the precision.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Partial {
    parts: [u64; 3],
    /// How many leading components were given numerically (0..=3).
    precision: usize,
}

impl Partial {
    fn parse(text: &str) -> Result<Self, String> {
        let text = text.trim();
        if text.is_empty() {
            return Err("missing version in constraint".to_owned());
        }
        reject_suffix(text)?;
        let mut parts = [0_u64; 3];
        let mut precision = 0_usize;
        let mut seen_wildcard = false;
        let segments: Vec<&str> = text.split('.').collect();
        if segments.len() > 3 {
            return Err(format!("version `{text}` has too many components"));
        }
        for (index, segment) in segments.iter().enumerate() {
            if matches!(*segment, "*" | "x" | "X") {
                seen_wildcard = true;
                continue;
            }
            if seen_wildcard {
                return Err(format!("version `{text}` has a number after a wildcard"));
            }
            parts[index] = parse_component(segment)
                .ok_or_else(|| format!("version `{text}` has an invalid component `{segment}`"))?;
            precision = index + 1;
        }
        Ok(Self { parts, precision })
    }

    /// The version with missing components filled with zeros.
    fn floor(self) -> Version {
        Version::new(self.parts[0], self.parts[1], self.parts[2])
    }

    /// Exclusive upper bound of the partial range, if any:
    /// `1` -> `<2.0.0`, `1.2` -> `<1.3.0`, `1.2.3`/wildcards at
    /// precision 0 -> no bound / handled by the caller.
    fn ceiling(self) -> Option<Version> {
        match self.precision {
            1 => Some(Version::new(self.parts[0].saturating_add(1), 0, 0)),
            2 => Some(Version::new(
                self.parts[0],
                self.parts[1].saturating_add(1),
                0,
            )),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Op {
    Caret,
    Tilde,
    Exact,
    Greater,
    GreaterEq,
    Less,
    LessEq,
    Wildcard,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Comparator {
    op: Op,
    version: Partial,
}

impl Comparator {
    fn matches(&self, version: Version) -> bool {
        let floor = self.version.floor();
        match self.op {
            Op::Wildcard => match self.version.precision {
                0 => true,
                _ => version >= floor && self.version.ceiling().map_or(true, |c| version < c),
            },
            Op::Exact => {
                if self.version.precision == 3 {
                    version == floor
                } else {
                    version >= floor && self.version.ceiling().map_or(true, |c| version < c)
                }
            }
            Op::Caret => {
                if version < floor {
                    return false;
                }
                // The leftmost non-zero component (among those given)
                // is the one that may not increase.
                let upper = if self.version.parts[0] > 0 || self.version.precision == 1 {
                    Version::new(self.version.parts[0].saturating_add(1), 0, 0)
                } else if self.version.parts[1] > 0 || self.version.precision == 2 {
                    Version::new(0, self.version.parts[1].saturating_add(1), 0)
                } else {
                    Version::new(0, 0, self.version.parts[2].saturating_add(1))
                };
                version < upper
            }
            Op::Tilde => {
                if version < floor {
                    return false;
                }
                let upper = if self.version.precision <= 1 {
                    Version::new(self.version.parts[0].saturating_add(1), 0, 0)
                } else {
                    Version::new(
                        self.version.parts[0],
                        self.version.parts[1].saturating_add(1),
                        0,
                    )
                };
                version < upper
            }
            Op::GreaterEq => version >= floor,
            Op::Less => version < floor,
            Op::Greater => {
                if self.version.precision == 3 {
                    version > floor
                } else {
                    // `>1.2` means greater than every 1.2.x.
                    self.version.ceiling().map_or(true, |c| version >= c)
                }
            }
            Op::LessEq => {
                if self.version.precision == 3 {
                    version <= floor
                } else {
                    // `<=1.2` means at most any 1.2.x.
                    self.version.ceiling().map_or(true, |c| version < c)
                }
            }
        }
    }
}

/// A parsed version constraint: every comparator must hold.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Constraint {
    comparators: Vec<Comparator>,
    /// The constraint exactly as written, for diagnostics.
    pub raw: String,
}

impl Constraint {
    /// The `*` constraint: any version.
    #[must_use]
    pub fn any() -> Self {
        Self {
            comparators: vec![Comparator {
                op: Op::Wildcard,
                version: Partial {
                    parts: [0, 0, 0],
                    precision: 0,
                },
            }],
            raw: "*".to_owned(),
        }
    }

    /// Parse a constraint such as `^1.2`, `>=1.2, <2` or `*`.
    ///
    /// # Errors
    /// Returns a human-readable message for empty constraints,
    /// unknown operators and invalid versions.
    pub fn parse(text: &str) -> Result<Self, String> {
        let raw = text.trim().to_owned();
        if raw.is_empty() {
            return Err("empty version constraint".to_owned());
        }
        let mut comparators = Vec::new();
        for piece in raw.split(',') {
            let piece = piece.trim();
            if piece.is_empty() {
                return Err(format!("empty comparator in constraint `{raw}`"));
            }
            comparators.push(parse_comparator(piece)?);
        }
        Ok(Self { comparators, raw })
    }

    /// Whether `version` satisfies every comparator.
    #[must_use]
    pub fn matches(&self, version: Version) -> bool {
        self.comparators.iter().all(|c| c.matches(version))
    }
}

impl fmt::Display for Constraint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.raw)
    }
}

fn parse_comparator(piece: &str) -> Result<Comparator, String> {
    let (op, rest) = if let Some(rest) = piece.strip_prefix(">=") {
        (Op::GreaterEq, rest)
    } else if let Some(rest) = piece.strip_prefix("<=") {
        (Op::LessEq, rest)
    } else if let Some(rest) = piece.strip_prefix('>') {
        (Op::Greater, rest)
    } else if let Some(rest) = piece.strip_prefix('<') {
        (Op::Less, rest)
    } else if let Some(rest) = piece.strip_prefix('=') {
        (Op::Exact, rest)
    } else if let Some(rest) = piece.strip_prefix('^') {
        (Op::Caret, rest)
    } else if let Some(rest) = piece.strip_prefix('~') {
        (Op::Tilde, rest)
    } else if piece.contains('*') || piece.split('.').any(|s| matches!(s, "x" | "X")) {
        (Op::Wildcard, piece)
    } else {
        // Bare versions are caret constraints, as in Cargo.
        (Op::Caret, piece)
    };
    let version = Partial::parse(rest.trim())?;
    if op != Op::Wildcard && version.precision == 0 {
        return Err(format!("constraint `{piece}` needs a version number"));
    }
    Ok(Comparator { op, version })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(text: &str) -> Version {
        Version::parse(text).expect("valid version")
    }

    fn matches(constraint: &str, version: &str) -> bool {
        Constraint::parse(constraint)
            .expect("valid constraint")
            .matches(v(version))
    }

    #[test]
    fn parses_full_versions() {
        assert_eq!(v("1.2.3"), Version::new(1, 2, 3));
        assert_eq!(v("0.0.0").to_string(), "0.0.0");
        assert!(v("1.10.0") > v("1.9.9"));
    }

    #[test]
    fn rejects_partial_prerelease_and_leading_zeros() {
        for bad in ["1.2", "1", "", "1.2.3.4", "01.2.3", "1.2.x", "a.b.c"] {
            assert!(Version::parse(bad).is_err(), "{bad}");
        }
        let err = Version::parse("1.0.0-alpha").expect_err("prerelease rejected");
        assert!(err.contains("pre-release"), "{err}");
        let err = Version::parse("1.0.0+build").expect_err("build rejected");
        assert!(err.contains("build metadata"), "{err}");
    }

    #[test]
    fn caret_semantics() {
        assert!(matches("^1.2.3", "1.2.3"));
        assert!(matches("^1.2.3", "1.9.9"));
        assert!(!matches("^1.2.3", "2.0.0"));
        assert!(!matches("^1.2.3", "1.2.2"));
        assert!(matches("^0.2.3", "0.2.9"));
        assert!(!matches("^0.2.3", "0.3.0"));
        assert!(matches("^0.0.3", "0.0.3"));
        assert!(!matches("^0.0.3", "0.0.4"));
        assert!(matches("^1.2", "1.2.0"));
        assert!(matches("^1.2", "1.99.0"));
        assert!(!matches("^1.2", "2.0.0"));
        assert!(matches("^0.0", "0.0.9"));
        assert!(!matches("^0.0", "0.1.0"));
        assert!(matches("^0", "0.9.9"));
        assert!(!matches("^0", "1.0.0"));
        // Bare is caret.
        assert!(matches("1.2.3", "1.5.0"));
        assert!(!matches("1.2.3", "2.0.0"));
    }

    #[test]
    fn tilde_semantics() {
        assert!(matches("~1.2.3", "1.2.9"));
        assert!(!matches("~1.2.3", "1.3.0"));
        assert!(!matches("~1.2.3", "1.2.2"));
        assert!(matches("~1.2", "1.2.0"));
        assert!(!matches("~1.2", "1.3.0"));
        assert!(matches("~1", "1.9.0"));
        assert!(!matches("~1", "2.0.0"));
        assert!(matches("~0.2", "0.2.7"));
        assert!(!matches("~0.2", "0.3.0"));
    }

    #[test]
    fn exact_and_wildcard_semantics() {
        assert!(matches("=1.2.3", "1.2.3"));
        assert!(!matches("=1.2.3", "1.2.4"));
        assert!(matches("=1.2", "1.2.9"));
        assert!(!matches("=1.2", "1.3.0"));
        assert!(matches("=1", "1.9.9"));
        assert!(!matches("=1", "2.0.0"));
        assert!(matches("*", "9.9.9"));
        assert!(matches("x", "0.0.1"));
        assert!(matches("1.2.*", "1.2.9"));
        assert!(!matches("1.2.*", "1.3.0"));
        assert!(matches("1.x", "1.9.0"));
        assert!(!matches("1.x", "2.0.0"));
    }

    #[test]
    fn comparison_semantics() {
        assert!(matches(">=1.2.3", "1.2.3"));
        assert!(matches(">=1.2", "1.2.0"));
        assert!(!matches(">=1.2", "1.1.9"));
        assert!(matches(">1.2.3", "1.2.4"));
        assert!(!matches(">1.2.3", "1.2.3"));
        assert!(matches(">1.2", "1.3.0"));
        assert!(!matches(">1.2", "1.2.9"));
        assert!(matches("<2", "1.9.9"));
        assert!(!matches("<2", "2.0.0"));
        assert!(matches("<1.2", "1.1.9"));
        assert!(!matches("<1.2", "1.2.0"));
        assert!(matches("<=1.2.3", "1.2.3"));
        assert!(!matches("<=1.2.3", "1.2.4"));
        assert!(matches("<=1.2", "1.2.9"));
        assert!(!matches("<=1.2", "1.3.0"));
    }

    #[test]
    fn combined_ranges() {
        assert!(matches(">=1.2, <2", "1.5.0"));
        assert!(!matches(">=1.2, <2", "2.0.0"));
        assert!(!matches(">=1.2, <2", "1.1.0"));
        assert!(matches(" >= 1.2 , < 1.5 ", "1.4.9"));
        assert!(!matches(">=1.2, <1.5", "1.5.0"));
    }

    #[test]
    fn rejects_bad_constraints() {
        for bad in [
            "",
            " ",
            "^",
            ">=",
            ">=*",
            "1.2.3.4",
            "=>1.2",
            "1..2",
            ">=1,,<2",
            "^1.0-alpha",
        ] {
            assert!(Constraint::parse(bad).is_err(), "{bad:?}");
        }
    }
}
