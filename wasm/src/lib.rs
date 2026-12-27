//! WebAssembly execution engine for NEXA Studio.
//!
//! This crate compiles the real NEXA pipeline — driver (multi-module
//! loading with the embedded standard library), bytecode compiler and
//! VM — to `wasm32-unknown-unknown` so NEXA programs genuinely run in
//! the browser. There is no wasm-bindgen and no external dependency:
//! the boundary is a small hand-written `extern "C"` ABI that
//! `studio/wasm/nexa.js` wraps.
//!
//! # ABI
//!
//! * `memory` — the module's linear memory (exported by rustc).
//! * `nexa_alloc(len) -> ptr` — allocate `len` bytes for the source.
//! * `nexa_free(ptr, len)` — release a buffer from `nexa_alloc`.
//! * `nexa_run(ptr, len) -> ptr` — compile and run the UTF-8 source at
//!   `ptr..ptr+len`; returns a result buffer (below).
//! * `nexa_check(ptr, len) -> ptr` — compile only (front-end +
//!   bytecode), without executing; same result format, empty stdout.
//! * `nexa_run_project(ptr, len) -> ptr` /
//!   `nexa_check_project(ptr, len) -> ptr` — compile and run (or
//!   check) a whole Studio project: a map of filename -> source with
//!   an entry file that may `use` sibling modules. The input is a
//!   binary frame of little-endian `u32` lengths: entry name, file
//!   count, then per file name and source. See [`project`] for how
//!   the project is bundled in memory (the driver itself only loads
//!   sibling modules from disk, which does not exist in a browser).
//! * `nexa_free_result(ptr)` — release a result buffer.
//! * `nexa_last_panic() -> ptr` — result buffer holding the last panic
//!   message as plain text, or null if none. With `panic = "abort"`
//!   (the only stable strategy on `wasm32-unknown-unknown`) a panic
//!   traps into JavaScript; the JS glue reads this before
//!   re-instantiating the module, so the message is not lost.
//!
//! A result buffer is a little-endian `u32` byte length followed by
//! that many bytes of UTF-8 JSON:
//!
//! ```json
//! {"stdout":"...","stderr":"...","diagnostics":[{"code":"NX0001","message":"...","file":"main.nx","line":1,"column":1,"severity":"error"}],"exitCode":0}
//! ```
//!
//! `file` attributes the diagnostic to a project file (or to an
//! embedded stdlib file such as `std/strings.nx`).
//!
//! `exitCode` is the program's exit code on success and `1` when
//! compilation or execution failed (details in `diagnostics`).
//! Runtime errors keep whatever the program printed before failing.
//!
//! # Browser limits (honest stubs, in the VM)
//!
//! Filesystem and TCP intrinsics return clear "not available in the
//! browser" errors, `std::time::now_ms` reads the VM's deterministic
//! virtual clock, stdin is empty (EOF), program arguments are empty,
//! and execution is capped by an instruction limit so an infinite
//! loop cannot hang the tab forever. See the `wasm32` cfgs in
//! `vm/engine/src/lib.rs`. Sibling-file modules work through the
//! project entry points above (bundled in memory by [`project`]);
//! the single-source entry points still resolve only the embedded
//! `std::` library. There is no debugger: the VM exposes no stepping
//! API (`run_module` runs to completion), so Studio cannot honestly
//! offer breakpoints or single-stepping yet.

// Justification for allowing unsafe_code in this crate only: the whole
// point of the crate is a raw-pointer FFI boundary (alloc/free/run
// over linear memory) that cannot be expressed in safe Rust. The
// workspace-wide `forbid` stays in force everywhere else; here every
// unsafe block is a few lines, locally justified, and the safe core
// (`execute`) contains no unsafe at all.
#![allow(unsafe_code)]

use std::alloc::{alloc, dealloc, Layout};
use std::cell::RefCell;
use std::path::Path;
use std::sync::Once;

use nexa_driver::LoadedProgram;
use nexa_source::{Diagnostic, Severity};
use nexa_vm::{VmConfig, VmError};

mod project;

use project::ProjectFile;

/// Instruction budget for one browser run. The VM default is
/// 100,000,000; half of that still runs any reasonable Studio program
/// while bounding how long an accidental infinite loop can block the
/// tab (the run is synchronous on the calling thread).
const MAX_INSTRUCTIONS: u64 = 50_000_000;

/// Call-depth budget, matching the VM default. VM frames are heap
/// allocated, so this is a language-level guard, not a stack guard.
const MAX_CALL_DEPTH: usize = 1024;

// ---------------------------------------------------------------------
// Safe core
// ---------------------------------------------------------------------

#[derive(Debug, Clone)]
pub(crate) struct Diag {
    pub(crate) code: String,
    pub(crate) message: String,
    pub(crate) file: String,
    pub(crate) line: u32,
    pub(crate) column: u32,
    pub(crate) severity: &'static str,
}

#[derive(Debug, Default)]
struct Outcome {
    stdout: String,
    stderr: String,
    diagnostics: Vec<Diag>,
    exit_code: i32,
}

impl Outcome {
    fn failure(code: &str, message: String) -> Self {
        Self {
            diagnostics: vec![Diag {
                code: code.to_owned(),
                message,
                file: "main.nx".to_owned(),
                line: 1,
                column: 1,
                severity: "error",
            }],
            exit_code: 1,
            ..Self::default()
        }
    }
}

fn severity_name(severity: Severity) -> &'static str {
    match severity {
        Severity::Error => "error",
        Severity::Warning => "warning",
        Severity::Note => "note",
    }
}

/// Map a diagnostic's (possibly file-offset) span back to a 1-based
/// line/column in the file it came from, mirroring
/// [`LoadedProgram::render_diagnostic`].
fn map_diag(loaded: &LoadedProgram, diagnostic: &Diagnostic) -> Diag {
    let start = diagnostic.span.start;
    let file = loaded
        .files
        .iter()
        .rev()
        .find(|file| {
            start >= file.base
                && u64::from(start) <= u64::from(file.base) + file.source.text().len() as u64
        })
        .or_else(|| loaded.files.first());
    let (line, column) = file.map_or((1, 1), |file| {
        file.source.line_col(start.saturating_sub(file.base))
    });
    Diag {
        code: diagnostic.code.to_owned(),
        message: diagnostic.message.clone(),
        file: file.map_or_else(|| "main.nx".to_owned(), |file| file.display_name.clone()),
        line,
        column,
        severity: severity_name(diagnostic.severity),
    }
}

fn push_unique(diagnostics: &mut Vec<Diag>, diag: Diag) {
    let duplicate = diagnostics.iter().any(|existing| {
        existing.code == diag.code
            && existing.message == diag.message
            && existing.file == diag.file
            && existing.line == diag.line
            && existing.column == diag.column
    });
    if !duplicate {
        diagnostics.push(diag);
    }
}

/// Compile a single source, and run it on the VM when `run` is true.
fn execute(source: &str, run: bool) -> Outcome {
    // Sibling modules would resolve against "."; there is no
    // filesystem in the browser, so `use helper;` fails with the
    // driver's NX0801 "unknown module" diagnostic while the embedded
    // `std::` modules work normally. Multi-file projects go through
    // `execute_project` instead.
    let loaded = nexa_driver::load_program_str("main.nx", source, Path::new("."), &[]);
    execute_loaded(
        &loaded,
        run,
        &|loaded, diagnostic| map_diag(loaded, diagnostic),
        &|function, line, column| {
            (
                std_file_from_function(function).unwrap_or_else(|| "main.nx".to_owned()),
                line,
                column,
            )
        },
    )
}

/// Compile a whole Studio project (entry file plus sibling modules
/// it imports), and run it on the VM when `run` is true.
///
/// The project is bundled into one merged source by [`project`]
/// (the driver loads siblings from disk only, and a browser has no
/// disk); diagnostics and runtime errors are mapped back to the
/// project file they came from.
fn execute_project(files: &[ProjectFile], entry: &str, run: bool) -> Outcome {
    let bundled = match project::bundle(files, entry) {
        Ok(bundled) => bundled,
        Err(diagnostics) => {
            return Outcome {
                diagnostics,
                exit_code: 1,
                ..Outcome::default()
            };
        }
    };
    let merged_len = u32::try_from(bundled.merged.len()).unwrap_or(u32::MAX);
    let loaded = nexa_driver::load_program_str(entry, &bundled.merged, Path::new("."), &[]);
    execute_loaded(
        &loaded,
        run,
        &|loaded, diagnostic| {
            if diagnostic.span.start < merged_len {
                let (file, line, column) = bundled.map_offset(diagnostic.span.start);
                Diag {
                    code: diagnostic.code.to_owned(),
                    message: diagnostic.message.clone(),
                    file,
                    line,
                    column,
                    severity: severity_name(diagnostic.severity),
                }
            } else {
                // Embedded stdlib file: the driver's own attribution.
                map_diag(loaded, diagnostic)
            }
        },
        &|function, line, column| {
            // Runtime lines are merged-source coordinates, except
            // inside stdlib functions, whose line/column are already
            // file-local (the bytecode debug map resolves the file).
            match std_file_from_function(function) {
                Some(file) => (file, line, column),
                None => bundled.map_line_col(line, column),
            }
        },
    )
}

/// `std__strings__len` -> `std/strings.nx`, for runtime errors whose
/// line/column are stdlib-file-local.
fn std_file_from_function(function: &str) -> Option<String> {
    let rest = function.strip_prefix("std__")?;
    let (module, _) = rest.split_once("__")?;
    nexa_driver::stdlib_module_names()
        .contains(&module)
        .then(|| format!("std/{module}.nx"))
}

/// Shared check/compile/run over a loaded program. `map` attributes
/// compile diagnostics, `runtime_map` attributes a runtime error
/// given its function name and line/column.
///
/// The front-end runs twice on the success path (`check` for
/// warnings, then `compile_to_bytecode` which re-checks internally):
/// the driver API does not expose warnings from a successful bytecode
/// compile, and Studio programs are small enough that this is cheap.
/// If that ever matters, the fix belongs in the driver, not here.
type DiagMap<'a> = dyn Fn(&LoadedProgram, &Diagnostic) -> Diag + 'a;
type RuntimeMap<'a> = dyn Fn(&str, u32, u32) -> (String, u32, u32) + 'a;

fn execute_loaded(
    loaded: &LoadedProgram,
    run: bool,
    map: &DiagMap<'_>,
    runtime_map: &RuntimeMap<'_>,
) -> Outcome {
    let checked = nexa_driver::check(loaded);
    let mut diagnostics: Vec<Diag> = checked
        .diagnostics
        .iter()
        .map(|diagnostic| map(loaded, diagnostic))
        .collect();
    if checked.has_errors() {
        return Outcome {
            diagnostics,
            exit_code: 1,
            ..Outcome::default()
        };
    }

    let module = match nexa_driver::compile_to_bytecode(loaded) {
        Ok(module) => module,
        Err(errors) => {
            for diagnostic in &errors {
                push_unique(&mut diagnostics, map(loaded, diagnostic));
            }
            return Outcome {
                diagnostics,
                exit_code: 1,
                ..Outcome::default()
            };
        }
    };

    if !run {
        return Outcome {
            diagnostics,
            exit_code: 0,
            ..Outcome::default()
        };
    }

    let config = VmConfig {
        max_call_depth: MAX_CALL_DEPTH,
        max_instructions: MAX_INSTRUCTIONS,
        args: Vec::new(),
        // Empty stdin: read_line sees EOF ("") instead of blocking.
        stdin: Some(Vec::new()),
    };
    match nexa_vm::run_module(&module, config) {
        Ok(output) => Outcome {
            stdout: output.stdout,
            stderr: output.stderr,
            diagnostics,
            exit_code: output.exit_code,
        },
        Err(VmError::Runtime(error)) => {
            let (file, line, column) = runtime_map(
                &error.function,
                error.line.unwrap_or(1),
                error.column.unwrap_or(1),
            );
            diagnostics.push(Diag {
                code: error.code.to_owned(),
                message: error.message,
                file,
                line,
                column,
                severity: "error",
            });
            Outcome {
                // Whatever the program printed before it failed.
                stdout: error.stdout.into(),
                stderr: error.stderr.into(),
                diagnostics,
                exit_code: 1,
            }
        }
        Err(VmError::Diagnostics(errors)) => {
            for diagnostic in &errors {
                push_unique(&mut diagnostics, map(loaded, diagnostic));
            }
            Outcome {
                diagnostics,
                exit_code: 1,
                ..Outcome::default()
            }
        }
    }
}

/// Run [`execute`], converting a panic into a diagnostic where the
/// panic strategy allows it. On `wasm32-unknown-unknown` stable Rust
/// only supports `panic = "abort"`, so a panic traps to JavaScript
/// instead; the hook below records the message first and the JS glue
/// recovers it via `nexa_last_panic` before re-instantiating.
fn execute_guarded(work: impl FnOnce() -> Outcome) -> Outcome {
    install_panic_hook();
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(work)) {
        Ok(outcome) => outcome,
        Err(payload) => Outcome::failure(
            "NX0604",
            format!(
                "internal error: the NEXA compiler/VM panicked: {} (this is a NEXA bug)",
                panic_payload_message(&payload)
            ),
        ),
    }
}

fn panic_payload_message(payload: &(dyn std::any::Any + Send)) -> String {
    if let Some(message) = payload.downcast_ref::<&str>() {
        (*message).to_owned()
    } else if let Some(message) = payload.downcast_ref::<String>() {
        message.clone()
    } else {
        "unknown panic".to_owned()
    }
}

thread_local! {
    static LAST_PANIC: RefCell<Option<String>> = const { RefCell::new(None) };
}

fn install_panic_hook() {
    static HOOK: Once = Once::new();
    HOOK.call_once(|| {
        std::panic::set_hook(Box::new(|info| {
            let message = if let Some(text) = info.payload().downcast_ref::<&str>() {
                (*text).to_owned()
            } else if let Some(text) = info.payload().downcast_ref::<String>() {
                text.clone()
            } else {
                "unknown panic".to_owned()
            };
            let message = match info.location() {
                Some(location) => format!(
                    "{message} (at {}:{}:{})",
                    location.file(),
                    location.line(),
                    location.column()
                ),
                None => message,
            };
            LAST_PANIC.with(|slot| *slot.borrow_mut() = Some(message));
        }));
    });
}

// ---------------------------------------------------------------------
// JSON encoding (hand-written; zero dependencies)
// ---------------------------------------------------------------------

fn escape_json_into(out: &mut String, text: &str) {
    for ch in text.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{08}' => out.push_str("\\b"),
            '\u{0c}' => out.push_str("\\f"),
            ch if (ch as u32) < 0x20 => {
                // Control characters must be \u-escaped in JSON.
                use std::fmt::Write as _;
                let _ = write!(out, "\\u{:04x}", ch as u32);
            }
            ch => out.push(ch),
        }
    }
}

fn outcome_json(outcome: &Outcome) -> String {
    use std::fmt::Write as _;
    let mut json = String::with_capacity(outcome.stdout.len() + outcome.stderr.len() + 128);
    json.push_str("{\"stdout\":\"");
    escape_json_into(&mut json, &outcome.stdout);
    json.push_str("\",\"stderr\":\"");
    escape_json_into(&mut json, &outcome.stderr);
    json.push_str("\",\"diagnostics\":[");
    for (index, diag) in outcome.diagnostics.iter().enumerate() {
        if index > 0 {
            json.push(',');
        }
        json.push_str("{\"code\":\"");
        escape_json_into(&mut json, &diag.code);
        json.push_str("\",\"message\":\"");
        escape_json_into(&mut json, &diag.message);
        json.push_str("\",\"file\":\"");
        escape_json_into(&mut json, &diag.file);
        // Writing to a String is infallible.
        let _ = write!(
            json,
            "\",\"line\":{},\"column\":{},\"severity\":\"{}\"}}",
            diag.line, diag.column, diag.severity
        );
    }
    let _ = write!(json, "],\"exitCode\":{}}}", outcome.exit_code);
    json
}

// ---------------------------------------------------------------------
// FFI boundary
// ---------------------------------------------------------------------

/// Every buffer crossing the boundary uses this layout so alloc/free
/// pairs always agree. Alignment 8 keeps the `u32` length prefix of a
/// result buffer aligned; size is at least 1 so a zero-length request
/// still yields a unique non-null pointer.
fn buffer_layout(len: usize) -> Option<Layout> {
    Layout::from_size_align(len.max(1), 8).ok()
}

fn alloc_buffer(len: usize) -> *mut u8 {
    match buffer_layout(len) {
        // SAFETY: layout has non-zero size (see buffer_layout).
        Some(layout) => unsafe { alloc(layout) },
        None => std::ptr::null_mut(),
    }
}

/// # Safety
/// `ptr` must come from [`alloc_buffer`] (directly or via
/// `nexa_alloc`) with the same `len`, and must not be used after.
unsafe fn free_buffer(ptr: *mut u8, len: usize) {
    if ptr.is_null() {
        return;
    }
    if let Some(layout) = buffer_layout(len) {
        // SAFETY: caller guarantees ptr/len match the allocation.
        unsafe { dealloc(ptr, layout) };
    }
}

/// Wrap `bytes` in a length-prefixed result buffer for the caller.
/// Returns null only on allocation failure.
fn result_buffer(bytes: &[u8]) -> *mut u8 {
    let Ok(len) = u32::try_from(bytes.len()) else {
        return std::ptr::null_mut();
    };
    let total = bytes.len() + 4;
    let ptr = alloc_buffer(total);
    if ptr.is_null() {
        return ptr;
    }
    // SAFETY: ptr owns `total` bytes; the prefix and payload fit.
    unsafe {
        std::ptr::copy_nonoverlapping(len.to_le_bytes().as_ptr(), ptr, 4);
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), ptr.add(4), bytes.len());
    }
    ptr
}

fn run_at(ptr: *const u8, len: u32, run: bool) -> *mut u8 {
    let outcome = if ptr.is_null() && len > 0 {
        Outcome::failure(
            "NX0604",
            "internal error: null source pointer passed to the NEXA WASM engine".to_owned(),
        )
    } else {
        // SAFETY: the caller (nexa.js) guarantees ptr..ptr+len is a
        // readable buffer it allocated with nexa_alloc and filled
        // with the source bytes; len == 0 reads nothing.
        let bytes = unsafe { std::slice::from_raw_parts(ptr, len as usize) };
        match std::str::from_utf8(bytes) {
            Ok(source) => execute_guarded(|| execute(source, run)),
            Err(_) => Outcome::failure("NX0001", "source is not valid UTF-8".to_owned()),
        }
    };
    result_buffer(outcome_json(&outcome).as_bytes())
}

/// Allocate `len` bytes the caller can write the source into.
/// Returns null on allocation failure.
///
/// # Safety
/// The returned buffer must be released with `nexa_free(ptr, len)`
/// using the same `len`, exactly once.
#[no_mangle]
pub extern "C" fn nexa_alloc(len: u32) -> *mut u8 {
    alloc_buffer(len as usize)
}

/// Release a buffer from [`nexa_alloc`].
///
/// # Safety
/// `ptr`/`len` must match a live `nexa_alloc` allocation, freed once.
#[no_mangle]
pub unsafe extern "C" fn nexa_free(ptr: *mut u8, len: u32) {
    // SAFETY: forwarded caller guarantee, see above.
    unsafe { free_buffer(ptr, len as usize) };
}

/// Compile and run the UTF-8 NEXA source at `ptr..ptr+len`.
/// Returns a length-prefixed JSON result buffer (see crate docs), or
/// null on allocation failure.
///
/// # Safety
/// `ptr..ptr+len` must be readable for the duration of the call. The
/// result must be released with [`nexa_free_result`], exactly once.
#[no_mangle]
pub unsafe extern "C" fn nexa_run(ptr: *const u8, len: u32) -> *mut u8 {
    run_at(ptr, len, true)
}

/// Compile-only variant of [`nexa_run`]: full front-end and bytecode
/// compilation, no execution, empty stdout.
///
/// # Safety
/// Same contract as [`nexa_run`].
#[no_mangle]
pub unsafe extern "C" fn nexa_check(ptr: *const u8, len: u32) -> *mut u8 {
    run_at(ptr, len, false)
}

/// Decode a project frame: little-endian `u32` entry-name length +
/// entry name, `u32` file count, then per file `u32` name length +
/// name and `u32` source length + source. All text is UTF-8.
fn decode_project_frame(bytes: &[u8]) -> Result<(Vec<ProjectFile>, String), Outcome> {
    fn take<'a>(bytes: &mut &'a [u8], len: usize) -> Option<&'a [u8]> {
        if bytes.len() < len {
            return None;
        }
        let (head, rest) = bytes.split_at(len);
        *bytes = rest;
        Some(head)
    }
    fn take_u32(bytes: &mut &[u8]) -> Option<u32> {
        let head = take(bytes, 4)?;
        Some(u32::from_le_bytes([head[0], head[1], head[2], head[3]]))
    }
    fn take_text(bytes: &mut &[u8]) -> Option<String> {
        let len = take_u32(bytes)? as usize;
        let head = take(bytes, len)?;
        std::str::from_utf8(head).ok().map(str::to_owned)
    }

    let malformed = || {
        Outcome::failure(
            "NX0604",
            "internal error: malformed project frame passed to the NEXA WASM engine".to_owned(),
        )
    };
    let mut rest = bytes;
    let entry = take_text(&mut rest).ok_or_else(malformed)?;
    let count = take_u32(&mut rest).ok_or_else(malformed)?;
    // Bound the allocation a corrupt frame can request.
    if count > 4096 {
        return Err(malformed());
    }
    let mut files = Vec::with_capacity(count as usize);
    for _ in 0..count {
        let name = take_text(&mut rest).ok_or_else(malformed)?;
        let source = take_text(&mut rest).ok_or_else(malformed)?;
        files.push(ProjectFile { name, source });
    }
    if !rest.is_empty() {
        return Err(malformed());
    }
    Ok((files, entry))
}

fn run_project_at(ptr: *const u8, len: u32, run: bool) -> *mut u8 {
    let outcome = if ptr.is_null() && len > 0 {
        Outcome::failure(
            "NX0604",
            "internal error: null project pointer passed to the NEXA WASM engine".to_owned(),
        )
    } else {
        // SAFETY: same caller guarantee as run_at.
        let bytes = unsafe { std::slice::from_raw_parts(ptr, len as usize) };
        match decode_project_frame(bytes) {
            Ok((files, entry)) => execute_guarded(|| execute_project(&files, &entry, run)),
            Err(outcome) => outcome,
        }
    };
    result_buffer(outcome_json(&outcome).as_bytes())
}

/// Compile and run a whole project (see [`decode_project_frame`] for
/// the input frame and [`project`] for multi-file semantics).
/// Returns a length-prefixed JSON result buffer, or null on
/// allocation failure.
///
/// # Safety
/// `ptr..ptr+len` must be readable for the duration of the call. The
/// result must be released with [`nexa_free_result`], exactly once.
#[no_mangle]
pub unsafe extern "C" fn nexa_run_project(ptr: *const u8, len: u32) -> *mut u8 {
    run_project_at(ptr, len, true)
}

/// Compile-only variant of [`nexa_run_project`].
///
/// # Safety
/// Same contract as [`nexa_run_project`].
#[no_mangle]
pub unsafe extern "C" fn nexa_check_project(ptr: *const u8, len: u32) -> *mut u8 {
    run_project_at(ptr, len, false)
}

/// Release a result buffer from [`nexa_run`], [`nexa_check`] or
/// [`nexa_last_panic`].
///
/// # Safety
/// `ptr` must be a live result buffer, freed exactly once. Null is
/// accepted and ignored.
#[no_mangle]
pub unsafe extern "C" fn nexa_free_result(ptr: *mut u8) {
    if ptr.is_null() {
        return;
    }
    // SAFETY: a result buffer starts with its u32 payload length and
    // was allocated with buffer_layout(4 + payload_len).
    let payload_len = unsafe {
        let mut prefix = [0u8; 4];
        std::ptr::copy_nonoverlapping(ptr, prefix.as_mut_ptr(), 4);
        u32::from_le_bytes(prefix) as usize
    };
    // SAFETY: matches the allocation described above.
    unsafe { free_buffer(ptr, payload_len + 4) };
}

/// The last panic message as a length-prefixed plain-text result
/// buffer, or null if no panic has been recorded. Used by the JS glue
/// after a trap (panic = "abort") to recover the message.
///
/// # Safety
/// The result, when non-null, must be released with
/// [`nexa_free_result`], exactly once.
#[no_mangle]
pub extern "C" fn nexa_last_panic() -> *mut u8 {
    install_panic_hook();
    let message = LAST_PANIC.with(|slot| slot.borrow().clone());
    match message {
        Some(message) => result_buffer(message.as_bytes()),
        None => std::ptr::null_mut(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hello_program_runs() {
        let outcome = execute(
            "module main;\nfn main() -> i32 {\n    print(\"NEXA is running!\");\n    print(100 + 200);\n    return 0;\n}\n",
            true,
        );
        assert_eq!(outcome.exit_code, 0, "{:?}", outcome.diagnostics);
        assert!(
            outcome.stdout.contains("NEXA is running!"),
            "{}",
            outcome.stdout
        );
        assert!(outcome.stdout.contains("300"), "{}", outcome.stdout);
    }

    #[test]
    fn invalid_program_reports_diagnostics() {
        let outcome = execute("module main;\nfn main() -> i32 { return nope; }\n", true);
        assert_eq!(outcome.exit_code, 1);
        assert!(!outcome.diagnostics.is_empty());
        assert!(outcome.diagnostics[0].code.starts_with("NX"));
        assert!(outcome.diagnostics[0].line >= 1);
    }

    #[test]
    fn check_does_not_execute() {
        let outcome = execute(
            "module main;\nfn main() -> i32 { print(\"hi\"); return 0; }\n",
            false,
        );
        assert_eq!(outcome.exit_code, 0, "{:?}", outcome.diagnostics);
        assert_eq!(outcome.stdout, "");
    }

    #[test]
    fn runtime_error_keeps_partial_stdout() {
        let outcome = execute(
            "module main;\nfn main() -> i32 {\n    print(\"before\");\n    let zero: i64 = 0;\n    print(1 / zero);\n    return 0;\n}\n",
            true,
        );
        assert_eq!(outcome.exit_code, 1);
        assert!(outcome.stdout.contains("before"), "{}", outcome.stdout);
        assert!(!outcome.diagnostics.is_empty());
    }

    #[test]
    fn json_escapes_strings() {
        let outcome = Outcome {
            stdout: "a\"b\\c\nd\u{01}é".to_owned(),
            exit_code: 0,
            ..Outcome::default()
        };
        let json = outcome_json(&outcome);
        assert!(json.contains(r#""stdout":"a\"b\\c\nd\u0001é""#), "{json}");
        assert!(json.contains(r#""exitCode":0"#), "{json}");
    }

    fn project(files: &[(&str, &str)]) -> Vec<ProjectFile> {
        files
            .iter()
            .map(|(name, source)| ProjectFile {
                name: (*name).to_owned(),
                source: (*source).to_owned(),
            })
            .collect()
    }

    #[test]
    fn multi_file_project_runs() {
        // The driver test-suite scenario: struct + impl, enum,
        // private helper, module and item imports.
        let files = project(&[
            (
                "main.nx",
                "module main;\nuse helper;\nuse helper::reveal;\n\
                 fn main() -> i32 {\n\
                     let counter = helper::Counter { value: 21 };\n\
                     print(counter.doubled());\n\
                     print(reveal());\n\
                     match helper::classify(-3) {\n\
                         helper::Sign::Negative => print(\"neg\"),\n\
                         helper::Sign::Zero => print(\"zero\"),\n\
                         helper::Sign::Positive => print(\"pos\"),\n\
                     }\n\
                     return 0;\n}\n",
            ),
            (
                "helper.nx",
                "module helper;\n\
                 pub struct Counter { pub value: i64 }\n\
                 impl Counter { pub fn doubled(self: &Self) -> i64 { return self.value * 2; } }\n\
                 pub enum Sign { Negative, Zero, Positive }\n\
                 pub fn classify(value: i64) -> Sign {\n\
                     if value < 0 { return Sign::Negative; }\n\
                     if value == 0 { return Zero; }\n\
                     return Positive;\n}\n\
                 fn secret() -> i64 { return 99; }\n\
                 pub fn reveal() -> i64 { return secret(); }\n",
            ),
        ]);
        let outcome = execute_project(&files, "main.nx", true);
        assert_eq!(outcome.exit_code, 0, "{:?}", outcome.diagnostics);
        assert_eq!(outcome.stdout, "42\n99\nneg\n");
    }

    #[test]
    fn project_diagnostics_name_the_file() {
        let files = project(&[
            (
                "main.nx",
                "module main;\nuse helper;\nfn main() -> i32 { print(helper::value()); return 0; }\n",
            ),
            (
                "helper.nx",
                "module helper;\n\npub fn value() -> i64 {\n    return missing_name;\n}\n",
            ),
        ]);
        let outcome = execute_project(&files, "main.nx", true);
        assert_eq!(outcome.exit_code, 1);
        let diag = &outcome.diagnostics[0];
        assert_eq!(diag.file, "helper.nx", "{:?}", outcome.diagnostics);
        assert_eq!(diag.line, 4, "{diag:?}");
    }

    #[test]
    fn project_private_and_unknown_module() {
        let files = project(&[
            (
                "main.nx",
                "module main;\nuse helper::secret;\nfn main() -> i32 { print(secret()); return 0; }\n",
            ),
            (
                "helper.nx",
                "module helper;\nfn secret() -> i64 { return 1; }\n",
            ),
        ]);
        let outcome = execute_project(&files, "main.nx", true);
        assert_eq!(
            outcome.diagnostics[0].code, "NX0803",
            "{:?}",
            outcome.diagnostics
        );
        assert_eq!(outcome.diagnostics[0].file, "main.nx");

        let files = project(&[(
            "main.nx",
            "module main;\nuse nope;\nfn main() -> i32 { return 0; }\n",
        )]);
        let outcome = execute_project(&files, "main.nx", true);
        assert_eq!(
            outcome.diagnostics[0].code, "NX0801",
            "{:?}",
            outcome.diagnostics
        );
    }

    #[test]
    fn project_std_imports_and_shadowing() {
        // Both files import std::strings under the same alias, the
        // sibling shadows its own item with a local, and an alias
        // import renames an item.
        let files = project(&[
            (
                "main.nx",
                "module main;\nuse std::strings;\nuse helper::shout as yell;\n\
                 fn main() -> i32 {\n\
                     print(strings::trim(&\"  main  \"));\n\
                     print(yell(&\"hi\"));\n\
                     return 0;\n}\n",
            ),
            (
                "helper.nx",
                "module helper;\nuse std::strings;\n\
                 pub fn shout(text: &String) -> String {\n\
                     let shout = strings::to_upper(text);\n\
                     return shout + \"!\";\n}\n",
            ),
        ]);
        let outcome = execute_project(&files, "main.nx", true);
        assert_eq!(outcome.exit_code, 0, "{:?}", outcome.diagnostics);
        assert_eq!(outcome.stdout, "main\nHI!\n");
    }

    #[test]
    fn project_import_cycle_and_runtime_attribution() {
        let files = project(&[
            (
                "main.nx",
                "module main;\nuse a;\nfn main() -> i32 { print(a::value()); return 0; }\n",
            ),
            (
                "a.nx",
                "module a;\nuse b;\npub fn value() -> i64 { return b::value() + 1; }\n",
            ),
            (
                "b.nx",
                "module b;\nuse a;\npub fn value() -> i64 { return 41; }\n\
                 pub fn via_a() -> i64 { return a::value(); }\n",
            ),
        ]);
        let outcome = execute_project(&files, "main.nx", true);
        assert_eq!(outcome.exit_code, 0, "{:?}", outcome.diagnostics);
        assert_eq!(outcome.stdout, "42\n");

        let files = project(&[
            (
                "main.nx",
                "module main;\nuse helper;\nfn main() -> i32 { print(helper::boom()); return 0; }\n",
            ),
            (
                "helper.nx",
                "module helper;\n\npub fn boom() -> i64 {\n    let zero: i64 = 0;\n    return 1 / zero;\n}\n",
            ),
        ]);
        let outcome = execute_project(&files, "main.nx", true);
        assert_eq!(outcome.exit_code, 1);
        let diag = outcome.diagnostics.last().expect("runtime diagnostic");
        assert_eq!(diag.file, "helper.nx", "{:?}", outcome.diagnostics);
        assert_eq!(diag.line, 5, "{diag:?}");
    }

    #[test]
    fn ambiguous_bare_variant_is_diagnosed_not_arbitrary() {
        let files = project(&[(
            "main.nx",
            "module main;\nenum A { Same, OnlyA }\nenum B { Same, OnlyB }\nfn main() -> i32 { let x = Same; return 0; }\n",
        )]);
        let outcome = execute_project(&files, "main.nx", true);
        assert_eq!(outcome.exit_code, 1, "{:?}", outcome.diagnostics);
        assert!(
            outcome
                .diagnostics
                .iter()
                .any(|d| d.code == "NX0803" && d.message.contains("ambiguous")),
            "{:?}",
            outcome.diagnostics
        );
    }

    #[test]
    fn project_frame_round_trip_and_rejects_garbage() {
        fn frame(entry: &str, files: &[(&str, &str)]) -> Vec<u8> {
            let mut out = Vec::new();
            let push_text = |out: &mut Vec<u8>, text: &str| {
                out.extend_from_slice(&u32::try_from(text.len()).unwrap().to_le_bytes());
                out.extend_from_slice(text.as_bytes());
            };
            push_text(&mut out, entry);
            out.extend_from_slice(&u32::try_from(files.len()).unwrap().to_le_bytes());
            for (name, source) in files {
                push_text(&mut out, name);
                push_text(&mut out, source);
            }
            out
        }
        let bytes = frame(
            "main.nx",
            &[("main.nx", "module main;"), ("a.nx", "module a;")],
        );
        let (files, entry) = decode_project_frame(&bytes).expect("valid frame");
        assert_eq!(entry, "main.nx");
        assert_eq!(files.len(), 2);
        assert_eq!(files[1].name, "a.nx");
        assert!(decode_project_frame(&bytes[..bytes.len() - 1]).is_err());
        assert!(decode_project_frame(&[]).is_err());
        assert!(decode_project_frame(&[0xff; 64]).is_err());
    }
}
