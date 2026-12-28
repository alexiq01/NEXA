//! Runtime contracts for NEXA (Milestone 8).
//!
//! This crate holds the target-independent pieces of the runtime
//! model: the [`ResourceContract`] extracted from `resource` blocks
//! and the [`ResourceReport`] that keeps *declared* requirements and
//! *enforced* limits explicitly separate. The two execution targets
//! implement the contract differently, and both must say so honestly:
//!
//! - **VM** (`nexa-vm`): cooperative scheduler on one thread. Timeout
//!   is enforced against a virtual clock (advanced by `sleep_ms`) and
//!   the wall clock; memory is enforced by cumulative heap-allocation
//!   accounting; a `cpu: N instructions` budget is enforced per task
//!   (each task, main included, may execute at most N bytecode
//!   instructions, `NX0701` past that); `cpu` cores are validated and
//!   reported but cannot be enforced by a single-threaded interpreter.
//! - **Native** (`backend/llvm` + `runtime/native/nexa_runtime.c`):
//!   tasks are OS threads. Timeout is enforced by a watchdog thread,
//!   memory by `setrlimit(RLIMIT_AS)` on Linux (reported as
//!   unenforced elsewhere), `cpu` cores are reported but not pinned
//!   to specific cores, and a `cpu` instruction budget is reported
//!   but not enforced (native code has no instruction counter; a
//!   `timeout` contract is the native CPU bound).
//!
//! Runtime diagnostics use the `NX07xx` range:
//! `NX0701` resource limit exceeded, `NX0702` task panicked (observed
//! at `await`), `NX0703` task cancelled (observed at `await`),
//! `NX0704` deadlock, `NX0705` channel closed / synchronization error.

pub mod db;
pub mod host;
pub mod tls;

use nexa_hir::Resource;

/// A merged resource contract from one or more `resource` blocks.
///
/// When several blocks declare the same key, the strictest (smallest)
/// limit wins: contracts compose by intersection, never by silently
/// dropping a limit.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ResourceContract {
    /// Maximum heap memory in bytes.
    pub memory_bytes: Option<u64>,
    /// Declared CPU cores (parallelism the program wants).
    pub cpu_cores: Option<u64>,
    /// Per-task VM instruction budget (`cpu: N instructions`).
    /// Enforced by the VM (`NX0701`); declared-only natively.
    pub cpu_instructions: Option<u64>,
    /// Maximum execution time in milliseconds.
    pub timeout_ms: Option<u64>,
}

impl ResourceContract {
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.memory_bytes.is_none()
            && self.cpu_cores.is_none()
            && self.cpu_instructions.is_none()
            && self.timeout_ms.is_none()
    }

    /// Extract the contract from validated `resource` declarations.
    /// Semantic analysis has already rejected unknown keys/units and
    /// non-positive amounts (`NX0218`); unknown entries are ignored
    /// here rather than reinterpreted.
    #[must_use]
    pub fn from_resources(resources: &[Resource]) -> Self {
        let mut contract = Self::default();
        for resource in resources {
            for entry in &resource.entries {
                let value = match (entry.key.as_str(), entry.unit.as_str()) {
                    ("memory", "B")
                    | ("cpu", "cores" | "instructions")
                    | ("timeout", "milliseconds") => Some(entry.amount),
                    ("memory", "KiB") => entry.amount.checked_mul(1024),
                    ("memory", "MiB") => entry.amount.checked_mul(1024 * 1024),
                    ("memory", "GiB") => entry.amount.checked_mul(1024 * 1024 * 1024),
                    ("timeout", "seconds") => entry.amount.checked_mul(1_000),
                    ("timeout", "minutes") => entry.amount.checked_mul(60_000),
                    _ => None,
                };
                let Some(value) = value else { continue };
                let value = u64::try_from(value).unwrap_or(u64::MAX);
                let slot = match (entry.key.as_str(), entry.unit.as_str()) {
                    ("memory", _) => &mut contract.memory_bytes,
                    ("cpu", "instructions") => &mut contract.cpu_instructions,
                    ("cpu", _) => &mut contract.cpu_cores,
                    ("timeout", _) => &mut contract.timeout_ms,
                    _ => continue,
                };
                *slot = Some(slot.map_or(value, |existing| existing.min(value)));
            }
        }
        contract
    }
}

/// What a target actually enforces for a declared contract. The
/// strings are user-facing: a limit that is only declared must read
/// as declared, never as enforced.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResourceReport {
    pub declared: ResourceContract,
    /// Human-readable enforcement status per limit, e.g.
    /// `"timeout: enforced (virtual + wall clock, limit 10000 ms)"`.
    pub enforcement: Vec<String>,
}

impl ResourceReport {
    /// Enforcement description for the VM target.
    #[must_use]
    pub fn vm(declared: ResourceContract) -> Self {
        let mut enforcement = Vec::new();
        if let Some(ms) = declared.timeout_ms {
            enforcement.push(format!(
                "timeout: enforced (virtual sleep clock + wall clock, limit {ms} ms)"
            ));
        }
        if let Some(bytes) = declared.memory_bytes {
            enforcement.push(format!(
                "memory: enforced (cumulative heap-allocation accounting, limit {bytes} bytes)"
            ));
        }
        if let Some(cores) = declared.cpu_cores {
            enforcement.push(format!(
                "cpu: declared {cores} core(s), not enforced (VM scheduler is single-threaded)"
            ));
        }
        if let Some(budget) = declared.cpu_instructions {
            enforcement.push(format!(
                "cpu: enforced (per-task instruction budget, limit {budget} instructions per task)"
            ));
        }
        Self {
            declared,
            enforcement,
        }
    }

    /// Enforcement description for the native target on this platform.
    #[must_use]
    pub fn native(declared: ResourceContract) -> Self {
        let mut enforcement = Vec::new();
        if let Some(ms) = declared.timeout_ms {
            enforcement.push(format!(
                "timeout: enforced (watchdog thread, limit {ms} ms)"
            ));
        }
        if let Some(bytes) = declared.memory_bytes {
            if cfg!(target_os = "linux") {
                enforcement.push(format!(
                    "memory: enforced (setrlimit RLIMIT_AS, limit {bytes} bytes)"
                ));
            } else {
                enforcement.push(format!(
                    "memory: declared {bytes} bytes, not enforced on this platform"
                ));
            }
        }
        if let Some(cores) = declared.cpu_cores {
            enforcement.push(format!(
                "cpu: declared {cores} core(s), not pinned (tasks are OS threads scheduled by the OS)"
            ));
        }
        if let Some(budget) = declared.cpu_instructions {
            enforcement.push(format!(
                "cpu: declared {budget} instructions per task, not enforced natively (no instruction counter; use a timeout contract as the native CPU bound)"
            ));
        }
        Self {
            declared,
            enforcement,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nexa_hir::ResourceEntry;
    use nexa_source::Span;

    fn resource(entries: Vec<(&str, u128, &str)>) -> Resource {
        Resource {
            name: "system".to_owned(),
            entries: entries
                .into_iter()
                .map(|(key, amount, unit)| ResourceEntry {
                    key: key.to_owned(),
                    amount,
                    unit: unit.to_owned(),
                    span: Span::new(0, 0),
                })
                .collect(),
        }
    }

    #[test]
    fn units_convert() {
        let contract = ResourceContract::from_resources(&[resource(vec![
            ("memory", 256, "MiB"),
            ("cpu", 2, "cores"),
            ("timeout", 10, "seconds"),
        ])]);
        assert_eq!(contract.memory_bytes, Some(256 * 1024 * 1024));
        assert_eq!(contract.cpu_cores, Some(2));
        assert_eq!(contract.timeout_ms, Some(10_000));
    }

    #[test]
    fn strictest_limit_wins() {
        let contract = ResourceContract::from_resources(&[
            resource(vec![("timeout", 10, "seconds"), ("memory", 1, "GiB")]),
            resource(vec![
                ("timeout", 500, "milliseconds"),
                ("memory", 512, "MiB"),
            ]),
        ]);
        assert_eq!(contract.timeout_ms, Some(500));
        assert_eq!(contract.memory_bytes, Some(512 * 1024 * 1024));
    }

    #[test]
    fn report_distinguishes_declared_from_enforced() {
        let declared = ResourceContract {
            memory_bytes: Some(1024),
            cpu_cores: Some(4),
            cpu_instructions: Some(1_000_000),
            timeout_ms: Some(1000),
        };
        let report = ResourceReport::vm(declared);
        assert!(report.enforcement[0].contains("enforced"));
        assert!(report.enforcement[1].contains("enforced"));
        assert!(report.enforcement[2].contains("not enforced"));
        assert!(report.enforcement[3].contains("per-task instruction budget"));
    }
}
