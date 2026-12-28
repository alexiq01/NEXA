//! The NPMX version solver: pick one version per package name
//! from the local registry index such that every requirement
//! holds, preferring the highest versions.
//!
//! Requirements come from the root project (and path dependencies
//! whose manifests are readable without cloning) plus the
//! `dependencies` metadata of index entries themselves, so a
//! compatible set is chosen *before* anything is cloned:
//!
//! ```text
//! app requires helper "^1.2"        (helper 1.2.0 and 1.5.0 listed)
//! wrapper 1.0.0 requires helper "<1.3"
//! => helper 1.2.0, not 1.5.0-then-conflict
//! ```
//!
//! The search is plain backtracking, highest version first: if the
//! highest version of a package leads to a dead end (its own
//! dependencies cannot be satisfied together with the rest), the
//! next version is tried. That makes the result the
//! lexicographically highest assignment in requirement-discovery
//! order — deterministic, and biased to the newest versions the
//! constraints allow. One version per package name per project
//! remains the rule; the solver finds that version instead of
//! erroring on the first diamond it meets.
//!
//! Failure is a diagnostic, not a shrug: the deepest dead end is
//! reported with every requirement on the package that could not
//! be satisfied and the versions the index lists (`NX0903`, or
//! `NX0905` when the package is not listed at all).
//!
//! Pre-release versions do not exist in NPMX yet: `1.0.0-alpha`
//! is rejected when a version or index entry is parsed (see
//! [`crate::semver`]), so the solver never has to order them.
//! When pre-releases land, the rule to implement is the usual
//! one — a pre-release only matches a constraint that names a
//! pre-release of the same `major.minor.patch` — and it belongs
//! in [`crate::semver::Constraint::matches`], not here.

use std::collections::BTreeMap;

use crate::registry::Index;
use crate::semver::{Constraint, Version};
use crate::PackageError;

/// One version requirement fed to the solver: `requirer` (a package
/// name, or `name version` for an index entry) needs `name` at a
/// version matching `constraint`.
#[derive(Clone, Debug)]
pub struct Requirement {
    pub requirer: String,
    pub name: String,
    pub constraint: Constraint,
}

impl Requirement {
    #[must_use]
    pub fn new(
        requirer: impl Into<String>,
        name: impl Into<String>,
        constraint: Constraint,
    ) -> Self {
        Self {
            requirer: requirer.into(),
            name: name.into(),
            constraint,
        }
    }
}

/// Solve `requirements` against `index`, returning the chosen
/// version per package name (including transitive index
/// dependencies).
///
/// # Errors
/// `NX0905` when a required package is not listed in the index at
/// all; `NX0903` when no combination of listed versions satisfies
/// every requirement, with the conflicting requirements listed.
pub fn solve(
    index: &Index,
    requirements: &[Requirement],
) -> Result<BTreeMap<String, Version>, PackageError> {
    solve_with_budget(index, requirements, SOLVER_STEP_BUDGET)
}

/// Candidate tries before the solver gives up. Backtracking is
/// exponential in the worst case; a local index is small, but a
/// pathological one must fail with a diagnostic, not hang a build.
const SOLVER_STEP_BUDGET: usize = 100_000;

fn solve_with_budget(
    index: &Index,
    requirements: &[Requirement],
    budget: usize,
) -> Result<BTreeMap<String, Version>, PackageError> {
    let mut search = Search {
        index,
        best_failure: None,
        steps_left: budget,
    };
    let mut assignment: BTreeMap<String, Version> = BTreeMap::new();
    let mut all: Vec<Requirement> = requirements.to_vec();
    if search.run(&mut assignment, &mut all) {
        Ok(assignment)
    } else if search.steps_left == 0 {
        Err(PackageError::new(
            "NX0903",
            format!(
                "version solver gave up after {budget} candidate tries against {}; \
                 the requirement set is too tangled to solve by backtracking — \
                 pin exact versions (=x.y.z) for the conflicting packages",
                index.source
            ),
        ))
    } else {
        Err(search.best_failure.map_or_else(
            || conflict(index, requirements, ""),
            |failure| failure.error,
        ))
    }
}

struct Failure {
    /// How many packages were assigned when this dead end was hit;
    /// the deepest failure is the most specific explanation.
    depth: usize,
    error: PackageError,
}

struct Search<'a> {
    index: &'a Index,
    best_failure: Option<Failure>,
    steps_left: usize,
}

impl Search<'_> {
    fn run(
        &mut self,
        assignment: &mut BTreeMap<String, Version>,
        requirements: &mut Vec<Requirement>,
    ) -> bool {
        // First required-but-unassigned package, in discovery order.
        let Some(name) = requirements
            .iter()
            .map(|req| req.name.clone())
            .find(|name| !assignment.contains_key(name))
        else {
            return true; // everything required is assigned and checked
        };
        let listed = self.index.versions_of(&name);
        if listed.is_empty() {
            self.record(
                assignment.len(),
                not_listed(self.index, requirements, &name),
            );
            return false;
        }
        let mut candidates: Vec<Version> = listed
            .into_iter()
            .filter(|version| {
                requirements
                    .iter()
                    .filter(|req| req.name == name)
                    .all(|req| req.constraint.matches(*version))
            })
            .collect();
        candidates.sort_unstable_by(|a, b| b.cmp(a)); // highest first
        if candidates.is_empty() {
            self.record(assignment.len(), conflict(self.index, requirements, &name));
            return false;
        }
        for version in candidates {
            if self.steps_left == 0 {
                return false;
            }
            self.steps_left -= 1;
            let entry = self
                .index
                .entries
                .iter()
                .find(|entry| entry.name == name && entry.version == version)
                .expect("candidate came from the index");
            let added = entry.dependencies.len();
            for dep in &entry.dependencies {
                requirements.push(Requirement::new(
                    format!("{name} {version}"),
                    dep.name.clone(),
                    dep.constraint.clone(),
                ));
            }
            // A new requirement may contradict an earlier pick.
            let consistent = requirements.iter().all(|req| {
                assignment
                    .get(&req.name)
                    .map_or(true, |chosen| req.constraint.matches(*chosen))
            });
            if consistent {
                assignment.insert(name.clone(), version);
                if self.run(assignment, requirements) {
                    return true;
                }
                assignment.remove(&name);
            } else if let Some(clash) = requirements.iter().find(|req| {
                assignment
                    .get(&req.name)
                    .is_some_and(|chosen| !req.constraint.matches(*chosen))
            }) {
                // Report against the already-chosen package: its
                // requirements are the ones that cannot all hold.
                let clash_name = clash.name.clone();
                self.record(
                    assignment.len(),
                    conflict(self.index, requirements, &clash_name),
                );
            }
            requirements.truncate(requirements.len() - added);
        }
        false
    }

    fn record(&mut self, depth: usize, error: PackageError) {
        if self
            .best_failure
            .as_ref()
            .map_or(true, |failure| depth > failure.depth)
        {
            self.best_failure = Some(Failure { depth, error });
        }
    }
}

fn requirement_lines(requirements: &[Requirement], name: &str) -> String {
    requirements
        .iter()
        .filter(|req| req.name == name)
        .map(|req| {
            format!(
                "  `{}` requires {name} \"{}\"",
                req.requirer, req.constraint.raw
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn not_listed(index: &Index, requirements: &[Requirement], name: &str) -> PackageError {
    PackageError::new(
        "NX0905",
        format!(
            "registry package `{name}` is not listed in {}\nrequirements:\n{}",
            index.source,
            requirement_lines(requirements, name)
        ),
    )
}

fn conflict(index: &Index, requirements: &[Requirement], name: &str) -> PackageError {
    let listed = index
        .versions_of(name)
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join(", ");
    // One requirer whose constraint matches nothing listed is the
    // classic NX0905 (not in the index, for practical purposes);
    // several requirers that cannot be satisfied together is a
    // version conflict, NX0903.
    let mut requirers: Vec<&str> = requirements
        .iter()
        .filter(|req| req.name == name)
        .map(|req| req.requirer.as_str())
        .collect();
    requirers.sort_unstable();
    requirers.dedup();
    if requirers.len() <= 1 {
        return PackageError::new(
            "NX0905",
            format!(
                "no version of `{name}` in {} matches the requirement:\n{}\n\
                 listed: {listed}",
                index.source,
                requirement_lines(requirements, name)
            ),
        );
    }
    PackageError::new(
        "NX0903",
        format!(
            "version solver found no compatible set of registry packages: \
             no version of `{name}` satisfies all requirements:\n{}\n\
             listed in {}: {listed}\n\
             relax one of the constraints, or publish a version of `{name}` \
             that satisfies all of them",
            requirement_lines(requirements, name),
            index.source
        ),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::registry::parse_index;

    const CHECKSUM: &str =
        "sha256:0000000000000000000000000000000000000000000000000000000000000000";

    fn entry(name: &str, version: &str, deps: &[&str]) -> String {
        let deps = if deps.is_empty() {
            String::new()
        } else {
            format!(
                "dependencies = [{}]\n",
                deps.iter()
                    .map(|dep| format!("\"{dep}\""))
                    .collect::<Vec<_>>()
                    .join(", ")
            )
        };
        format!(
            "[[package]]\nname = \"{name}\"\nversion = \"{version}\"\n\
             git = \"../{name}\"\nchecksum = \"{CHECKSUM}\"\n{deps}\n"
        )
    }

    fn index(entries: &[String]) -> Index {
        parse_index(&entries.concat(), "test-index").expect("index parses")
    }

    fn req(requirer: &str, name: &str, constraint: &str) -> Requirement {
        Requirement::new(
            requirer,
            name,
            Constraint::parse(constraint).expect("constraint"),
        )
    }

    #[test]
    fn picks_highest_satisfying_all_requirements() {
        let index = index(&[
            entry("helper", "1.2.0", &[]),
            entry("helper", "1.5.0", &[]),
            entry("helper", "2.0.0", &[]),
            entry("wrapper", "1.0.0", &["helper <1.3"]),
        ]);
        let solved = solve(
            &index,
            &[req("app", "helper", "^1.2"), req("app", "wrapper", "^1")],
        )
        .expect("solves");
        // Not 1.5.0 (wrapper forbids it), not 2.0.0 (caret forbids it).
        assert_eq!(solved["helper"], Version::new(1, 2, 0));
        assert_eq!(solved["wrapper"], Version::new(1, 0, 0));
    }

    #[test]
    fn backtracks_when_highest_version_dead_ends() {
        // app 2.0.0 needs helper ^2, but the root pins helper ^1;
        // the solver must fall back to app 1.0.0 instead of failing.
        let index = index(&[
            entry("helper", "1.4.0", &[]),
            entry("helper", "2.1.0", &[]),
            entry("app-lib", "2.0.0", &["helper ^2"]),
            entry("app-lib", "1.0.0", &["helper ^1"]),
        ]);
        let solved = solve(
            &index,
            &[req("root", "app-lib", ">=1"), req("root", "helper", "^1")],
        )
        .expect("backtracks");
        assert_eq!(solved["app-lib"], Version::new(1, 0, 0));
        assert_eq!(solved["helper"], Version::new(1, 4, 0));
    }

    #[test]
    fn exact_tilde_and_range_specs() {
        let index = index(&[
            entry("helper", "1.2.0", &[]),
            entry("helper", "1.2.9", &[]),
            entry("helper", "1.3.0", &[]),
        ]);
        let solved = solve(&index, &[req("app", "helper", "=1.2.0")]).expect("exact");
        assert_eq!(solved["helper"], Version::new(1, 2, 0));
        let solved = solve(&index, &[req("app", "helper", "~1.2")]).expect("tilde");
        assert_eq!(solved["helper"], Version::new(1, 2, 9));
        let solved = solve(&index, &[req("app", "helper", ">=1.2, <1.3")]).expect("range");
        assert_eq!(solved["helper"], Version::new(1, 2, 9));
        let solved = solve(&index, &[req("app", "helper", "*")]).expect("any");
        assert_eq!(solved["helper"], Version::new(1, 3, 0));
    }

    #[test]
    fn transitive_requirements_are_solved() {
        let index = index(&[
            entry("leaf", "0.3.0", &[]),
            entry("leaf", "0.4.0", &[]),
            entry("mid", "1.0.0", &["leaf ^0.3"]),
            entry("top", "1.0.0", &["mid ^1"]),
        ]);
        let solved = solve(&index, &[req("app", "top", "^1")]).expect("solves");
        assert_eq!(solved.len(), 3);
        assert_eq!(solved["leaf"], Version::new(0, 3, 0));
    }

    #[test]
    fn conflict_diagnostic_lists_every_requirement() {
        let index = index(&[
            entry("helper", "1.2.0", &[]),
            entry("helper", "1.5.0", &[]),
            entry("wrapper", "1.0.0", &["helper <1.2"]),
        ]);
        let error = solve(
            &index,
            &[req("app", "helper", "^1.2"), req("app", "wrapper", "^1")],
        )
        .expect_err("conflict");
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
        assert!(error.message.contains("1.2.0, 1.5.0"), "{error}");
    }

    #[test]
    fn single_unsatisfiable_requirement_is_nx0905() {
        let index = index(&[entry("helper", "1.2.0", &[])]);
        let error = solve(&index, &[req("app", "helper", "^2")]).expect_err("no match");
        assert_eq!(error.code, "NX0905", "{error}");
        assert!(error.message.contains("1.2.0"), "{error}");
        assert!(error.message.contains("`app` requires helper"), "{error}");
    }

    #[test]
    fn unlisted_package_is_nx0905() {
        let index = index(&[entry("helper", "1.2.0", &[])]);
        let error = solve(&index, &[req("app", "ghost", "^1")]).expect_err("unlisted");
        assert_eq!(error.code, "NX0905", "{error}");
        assert!(error.message.contains("`app` requires ghost"), "{error}");
    }

    #[test]
    fn dependency_cycle_in_index_terminates() {
        // aaa <-> bbb: the solver assigns each once; the resolver's
        // cycle detection (NX0904) reports the loop at visit time.
        let index = index(&[
            entry("aaa", "1.0.0", &["bbb ^1"]),
            entry("bbb", "1.0.0", &["aaa ^1"]),
        ]);
        let solved = solve(&index, &[req("app", "aaa", "^1")]).expect("terminates");
        assert_eq!(solved.len(), 2);
    }

    #[test]
    fn step_budget_bounds_pathological_search() {
        let index = index(&[
            entry("helper", "1.2.0", &[]),
            entry("helper", "1.5.0", &[]),
            entry("wrapper", "1.0.0", &["helper <1.3"]),
        ]);
        let error = solve_with_budget(
            &index,
            &[req("app", "helper", "^1.2"), req("app", "wrapper", "^1")],
            1,
        )
        .expect_err("budget exhausted");
        assert_eq!(error.code, "NX0903", "{error}");
        assert!(error.message.contains("gave up"), "{error}");
    }

    #[test]
    fn empty_requirements_solve_to_nothing() {
        let index = index(&[entry("helper", "1.2.0", &[])]);
        assert!(solve(&index, &[]).expect("solves").is_empty());
    }
}
