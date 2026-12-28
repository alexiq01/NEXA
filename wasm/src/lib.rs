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
//! * `nexa_debug_project(ptr, len) -> ptr` — debugger advance over a
//!   project frame plus a debug-request trailer (mode, resume point,
//!   breakpoints). The result JSON gains a `debug` object (state,
//!   pause location, call stack with named locals). See
//!   [`execute_project_debug`] for the replay model.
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
//! `std::` library. The debugger is real but replay-based: the VM
//! debug hook (`run_module_debug`) can only continue or abort, and a
//! browser run is one synchronous call, so each advance re-executes
//! the (deterministic: virtual clock, empty stdin/args, stubbed
//! filesystem/TCP) program from the start and aborts at the target
//! pause event, capturing genuine frames/locals/output there. Cost
//! grows with how far execution has progressed; `nexac debug` is
//! the local, non-replay debugger.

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
    /// Present only for `nexa_debug_project` results.
    debug: Option<DebugInfo>,
}

/// Debugger state returned alongside the usual outcome fields.
#[derive(Debug, Clone)]
struct DebugInfo {
    /// "paused" | "exited" | "error"
    state: &'static str,
    /// "entry" | "breakpoint" | "step" | "next" | "exit" | "error"
    reason: &'static str,
    /// Ordinal of the pause event in the canonical event stream
    /// (line transitions; 0 is the entry pause). The JS side hands
    /// it back as the resume point for the next replay.
    event: u64,
    task: usize,
    depth: usize,
    function_index: usize,
    function: String,
    file: String,
    line: u32,
    column: u32,
    frames: Vec<DebugFrameInfo>,
}

#[derive(Debug, Clone)]
struct DebugFrameInfo {
    function: String,
    file: String,
    line: u32,
    column: u32,
    /// (name, formatted value, `is_parameter`). Names come from `MIR`;
    /// frames without `MIR` info fall back to `slot N` names.
    locals: Vec<(String, String, bool)>,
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

/// VM configuration for browser runs: empty stdin (`read_line` sees
/// EOF instead of blocking), no arguments, instruction/depth caps.
fn browser_vm_config() -> VmConfig {
    VmConfig {
        max_call_depth: MAX_CALL_DEPTH,
        max_instructions: MAX_INSTRUCTIONS,
        args: Vec::new(),
        stdin: Some(Vec::new()),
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
        &|loaded, diagnostic| project_diag(loaded, &bundled, merged_len, diagnostic),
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

/// Attribute a compile diagnostic from a bundled project: spans
/// inside the merged source map back to their project file; spans
/// beyond it are embedded stdlib (driver attribution).
fn project_diag(
    loaded: &LoadedProgram,
    bundled: &project::Bundled,
    merged_len: u32,
    diagnostic: &Diagnostic,
) -> Diag {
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
        map_diag(loaded, diagnostic)
    }
}

// ---------------------------------------------------------------------
// Debugger (replay-based; see crate docs)
// ---------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DebugMode {
    Entry,
    Continue,
    Step,
    Next,
}

#[derive(Debug, Clone)]
struct DebugRequest {
    mode: DebugMode,
    /// Event ordinal execution is currently paused at (ignored for
    /// Entry). The replay stops at the first target event after it.
    from_event: u64,
    from_task: usize,
    from_depth: usize,
    from_function_index: usize,
    from_file: String,
    from_line: u32,
    /// True when resuming from a breakpoint pause: returning to that
    /// same line from a deeper call does not re-hit it (mirrors the
    /// CLI debugger's suppression rule).
    from_breakpoint: bool,
    breakpoints: Vec<(String, u32)>,
}

/// Per-bytecode-function debug info from MIR (bodies are in bytecode
/// order and local slots match the VM's, as in `nexac debug`).
struct FnInfo {
    name: String,
    file: String,
    /// Mapped (project-file) line minus raw bytecode line. User
    /// functions' bytecode lines are merged-source lines, so this
    /// shifts them back into their own file; stdlib lines are
    /// already file-local (delta 0).
    line_delta: i64,
    /// Raw bytecode line of the `fn` declaration (prologue noise),
    /// 0 when unknown.
    decl_line_raw: u32,
    locals: Vec<Option<(String, u32, bool)>>,
}

impl FnInfo {
    fn mapped_line(&self, raw: u32) -> u32 {
        u32::try_from(i64::from(raw) + self.line_delta)
            .unwrap_or(1)
            .max(1)
    }
}

fn debug_fn_infos(
    loaded: &LoadedProgram,
    function_names: &[String],
    mir: Option<&nexa_mir::Program>,
    bundled: &project::Bundled,
    merged_len: u32,
    entry: &str,
) -> Vec<FnInfo> {
    // Span -> (file, mapped line, raw line). Spans inside the merged
    // project source map back to their project file; raw line is the
    // merged-source line the bytecode line table uses. Spans beyond
    // it are embedded stdlib, whose bytecode lines are file-local.
    let map_span = |start: u32| -> (String, u32, u32) {
        if start < merged_len {
            let (file, line, _) = bundled.map_offset(start);
            let raw = u32::try_from(
                bundled.merged[..start as usize]
                    .bytes()
                    .filter(|byte| *byte == b'\n')
                    .count(),
            )
            .unwrap_or(u32::MAX)
            .saturating_add(1);
            (file, line, raw)
        } else {
            let file = loaded
                .files
                .iter()
                .rev()
                .find(|file| {
                    start >= file.base
                        && u64::from(start)
                            <= u64::from(file.base) + file.source.text().len() as u64
                })
                .or_else(|| loaded.files.first());
            match file {
                Some(file) => {
                    let (line, _) = file.source.line_col(start.saturating_sub(file.base));
                    (file.display_name.clone(), line, line)
                }
                None => (entry.to_owned(), 1, 1),
            }
        }
    };
    function_names
        .iter()
        .enumerate()
        .map(|(index, name)| {
            let body = mir.and_then(|mir| mir.functions.get(index));
            match body {
                Some(body) if body.name == *name => {
                    let (file, decl_mapped, decl_raw) = map_span(body.span.start);
                    let locals = body
                        .locals
                        .iter()
                        .map(|local| {
                            let local_name = local.name.as_ref()?;
                            if local_name.starts_with('$') {
                                return None;
                            }
                            let (_, line, _) = map_span(local.span.start);
                            Some((
                                local_name.clone(),
                                line,
                                local.kind == nexa_mir::LocalKind::Param,
                            ))
                        })
                        .collect();
                    FnInfo {
                        name: name.clone(),
                        file,
                        line_delta: i64::from(decl_mapped) - i64::from(decl_raw),
                        decl_line_raw: decl_raw,
                        locals,
                    }
                }
                _ => FnInfo {
                    name: name.clone(),
                    file: std_file_from_function(name).unwrap_or_else(|| entry.to_owned()),
                    line_delta: 0,
                    decl_line_raw: 0,
                    locals: Vec::new(),
                },
            }
        })
        .collect()
}

/// Advance the debugger by one user action via deterministic replay:
/// re-execute from the start, counting canonical pause events (the
/// entry location, then every line transition, skipping `fn`-decl
/// prologue noise unless a breakpoint sits there — the CLI
/// debugger's rules), and abort at the first target event for the
/// requested mode, capturing the VM snapshot there. If execution
/// finishes or fails first, that real outcome is returned with
/// state "exited"/"error".
/// Compile to bytecode for a debug replay, folding any errors into
/// the diagnostics and a terminal debug outcome.
#[allow(clippy::result_large_err)] // see decode_project_frame
fn compile_for_debug(
    loaded: &LoadedProgram,
    diagnostics: &mut Vec<Diag>,
    map: &dyn Fn(&Diagnostic) -> Diag,
    entry: &str,
) -> Result<nexa_bytecode::Module, Outcome> {
    nexa_driver::compile_to_bytecode(loaded).map_err(|errors| {
        for diagnostic in &errors {
            push_unique(diagnostics, map(diagnostic));
        }
        debug_failure(std::mem::take(diagnostics), entry)
    })
}

fn execute_project_debug(files: &[ProjectFile], entry: &str, request: &DebugRequest) -> Outcome {
    let bundled = match project::bundle(files, entry) {
        Ok(bundled) => bundled,
        Err(diagnostics) => return debug_failure(diagnostics, entry),
    };
    let merged_len = u32::try_from(bundled.merged.len()).unwrap_or(u32::MAX);
    let loaded = nexa_driver::load_program_str(entry, &bundled.merged, Path::new("."), &[]);
    let map = |diagnostic: &Diagnostic| project_diag(&loaded, &bundled, merged_len, diagnostic);
    let checked = nexa_driver::check(&loaded);
    let mut diagnostics: Vec<Diag> = checked.diagnostics.iter().map(&map).collect();
    if checked.has_errors() {
        return debug_failure(diagnostics, entry);
    }
    let module = match compile_for_debug(&loaded, &mut diagnostics, &map, entry) {
        Ok(module) => module,
        Err(outcome) => return outcome,
    };
    let infos = debug_fn_infos(
        &loaded,
        &module
            .functions
            .iter()
            .map(|f| f.name.clone())
            .collect::<Vec<_>>(),
        checked.mir.as_ref(),
        &bundled,
        merged_len,
        entry,
    );
    // Replay state: previous place, event ordinal, entry seen,
    // breakpoint suppression, captured pause.
    let (mut previous, mut event, mut seen_first, mut suppress, mut captured) =
        (None, 0_u64, false, request.from_breakpoint, None);

    let mut hook = |location: &nexa_vm::DebugLocation,
                    inspect: &dyn Fn() -> nexa_vm::DebugSnapshot|
     -> nexa_vm::DebugAction {
        let place = (
            location.task,
            location.function_index,
            location.line,
            location.depth,
        );
        let info = infos.get(location.function_index);
        let mapped = location.line.map(|raw| {
            let file = info.map_or_else(|| entry.to_owned(), |info| info.file.clone());
            let line = info.map_or(raw, |info| info.mapped_line(raw));
            (file, line)
        });
        let at_breakpoint = mapped.as_ref().is_some_and(|(file, line)| {
            request
                .breakpoints
                .iter()
                .any(|(bp_file, bp_line)| bp_file == file && bp_line == line)
        });
        // Prologue/epilogue noise on the fn-decl line: not an event,
        // and `previous` is left alone (CLI rule), unless a
        // breakpoint is set there.
        if seen_first
            && location.line.is_some()
            && location.line == info.map(|info| info.decl_line_raw)
            && info.is_some_and(|info| info.decl_line_raw != 0)
            && !at_breakpoint
        {
            return nexa_vm::DebugAction::Continue;
        }
        let is_event = if !seen_first {
            seen_first = true;
            true
        } else if previous != Some(place) && location.line.is_some() {
            event += 1;
            true
        } else {
            false
        };
        previous = Some(place);
        if !is_event {
            return nexa_vm::DebugAction::Continue;
        }
        let reason = pause_reason(
            request,
            event,
            location,
            mapped.as_ref(),
            at_breakpoint,
            &mut suppress,
        );
        let Some(reason) = reason else {
            return nexa_vm::DebugAction::Continue;
        };
        captured = Some(capture_pause(
            &inspect(),
            &infos,
            entry,
            location,
            mapped,
            reason,
            event,
        ));
        nexa_vm::DebugAction::Abort
    };
    let result = nexa_vm::run_module_debug(&module, browser_vm_config(), &mut hook);

    debug_run_outcome(result, captured, event, diagnostics, &bundled, &map, entry)
}

/// Turn a finished replay into an outcome: the captured pause if the
/// target event was reached, otherwise the real exit/runtime error.
fn debug_run_outcome(
    result: Result<nexa_vm::RunOutput, VmError>,
    captured: Option<(DebugInfo, String, String)>,
    event: u64,
    mut diagnostics: Vec<Diag>,
    bundled: &project::Bundled,
    map: &dyn Fn(&Diagnostic) -> Diag,
    entry: &str,
) -> Outcome {
    if let Some((debug, stdout, stderr)) = captured {
        return Outcome {
            stdout,
            stderr,
            diagnostics,
            exit_code: 0,
            debug: Some(debug),
        };
    }
    match result {
        Ok(output) => Outcome {
            stdout: output.stdout,
            stderr: output.stderr,
            diagnostics,
            exit_code: output.exit_code,
            debug: Some(debug_terminal("exited", "exit", event, entry)),
        },
        Err(VmError::Runtime(error)) => {
            let (file, line, column) = match std_file_from_function(&error.function) {
                Some(file) => (file, error.line.unwrap_or(1), error.column.unwrap_or(1)),
                None => bundled.map_line_col(error.line.unwrap_or(1), error.column.unwrap_or(1)),
            };
            diagnostics.push(Diag {
                code: error.code.to_owned(),
                message: error.message,
                file: file.clone(),
                line,
                column,
                severity: "error",
            });
            let mut debug = debug_terminal("error", "error", event, entry);
            debug.file = file;
            debug.line = line;
            debug.column = column;
            debug.function = error.function;
            Outcome {
                stdout: error.stdout.into(),
                stderr: error.stderr.into(),
                diagnostics,
                exit_code: 1,
                debug: Some(debug),
            }
        }
        Err(VmError::Diagnostics(errors)) => {
            for diagnostic in &errors {
                push_unique(&mut diagnostics, map(diagnostic));
            }
            Outcome {
                diagnostics,
                exit_code: 1,
                debug: Some(debug_terminal("error", "error", event, entry)),
                ..Outcome::default()
            }
        }
    }
}

/// Build the paused-state report from a VM snapshot at the target
/// event: location, call stack with named locals, output so far.
fn capture_pause(
    snapshot: &nexa_vm::DebugSnapshot,
    infos: &[FnInfo],
    entry: &str,
    location: &nexa_vm::DebugLocation,
    mapped: Option<(String, u32)>,
    reason: &'static str,
    event: u64,
) -> (DebugInfo, String, String) {
    let frames = snapshot
        .frames
        .iter()
        .map(|frame| frame_info(frame, infos, entry))
        .collect();
    let (file, line) = mapped.unwrap_or_else(|| (entry.to_owned(), 1));
    let debug = DebugInfo {
        state: "paused",
        reason,
        event,
        task: location.task,
        depth: location.depth,
        function_index: location.function_index,
        function: infos
            .get(location.function_index)
            .map_or_else(|| "<unknown>".to_owned(), |info| info.name.clone()),
        file,
        line,
        column: location.column.unwrap_or(1),
        frames,
    };
    (debug, snapshot.stdout.clone(), snapshot.stderr.clone())
}

/// Whether this pause event is the target of the requested advance,
/// and why. Updates breakpoint suppression: it re-arms once
/// execution visits a different line at or above the resume depth
/// (CLI debugger rule, so loops re-hit every iteration but
/// returning from a deeper call to the same line does not).
fn pause_reason(
    request: &DebugRequest,
    event: u64,
    location: &nexa_vm::DebugLocation,
    mapped: Option<&(String, u32)>,
    at_breakpoint: bool,
    suppress: &mut bool,
) -> Option<&'static str> {
    let same_line =
        mapped.is_some_and(|(file, line)| file == &request.from_file && *line == request.from_line);
    if *suppress && location.depth <= request.from_depth && mapped.is_some() && !same_line {
        *suppress = false;
    }
    let same_place = location.task == request.from_task
        && location.function_index == request.from_function_index
        && location.depth == request.from_depth
        && same_line;
    match request.mode {
        DebugMode::Entry if event == 0 => Some("entry"),
        DebugMode::Step if event > request.from_event => Some("step"),
        DebugMode::Next
            if event > request.from_event
                && location.depth <= request.from_depth
                && !same_place =>
        {
            Some("next")
        }
        DebugMode::Continue
            if event > request.from_event && at_breakpoint && !(*suppress && same_place) =>
        {
            Some("breakpoint")
        }
        _ => None,
    }
}

fn debug_failure(diagnostics: Vec<Diag>, entry: &str) -> Outcome {
    Outcome {
        diagnostics,
        exit_code: 1,
        debug: Some(debug_terminal("error", "error", 0, entry)),
        ..Outcome::default()
    }
}

fn debug_terminal(state: &'static str, reason: &'static str, event: u64, entry: &str) -> DebugInfo {
    DebugInfo {
        state,
        reason,
        event,
        task: 0,
        depth: 0,
        function_index: 0,
        function: String::new(),
        file: entry.to_owned(),
        line: 1,
        column: 1,
        frames: Vec::new(),
    }
}

/// One snapshot frame with named, in-scope locals (CLI visibility
/// rule: parameters always, others once execution passes their
/// declaration line; shadowed names resolve to the innermost).
/// Frames without MIR names show raw slots, honestly labeled.
fn frame_info(frame: &nexa_vm::DebugFrame, infos: &[FnInfo], entry: &str) -> DebugFrameInfo {
    let info = infos.get(frame.function_index);
    let file = info.map_or_else(|| entry.to_owned(), |info| info.file.clone());
    let line = frame
        .line
        .map_or(1, |raw| info.map_or(raw, |info| info.mapped_line(raw)));
    let mut locals: Vec<(String, String, bool)> = Vec::new();
    if let Some(info) = info.filter(|info| !info.locals.is_empty()) {
        for (slot, value) in frame.locals.iter().enumerate() {
            let Some(Some((name, declared_line, is_param))) = info.locals.get(slot) else {
                continue;
            };
            if !is_param && *declared_line >= line {
                continue;
            }
            if let Some(existing) = locals.iter_mut().find(|(n, _, _)| n == name) {
                existing.1.clone_from(value);
                existing.2 = *is_param;
            } else {
                locals.push((name.clone(), value.clone(), *is_param));
            }
        }
    } else {
        locals = frame
            .locals
            .iter()
            .enumerate()
            .skip(1) // slot 0 is the return place
            .map(|(slot, value)| (format!("slot {slot}"), value.clone(), false))
            .collect();
    }
    DebugFrameInfo {
        function: frame.function.clone(),
        file,
        line,
        column: frame.column.unwrap_or(1),
        locals,
    }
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

    match nexa_vm::run_module(&module, browser_vm_config()) {
        Ok(output) => Outcome {
            stdout: output.stdout,
            stderr: output.stderr,
            diagnostics,
            exit_code: output.exit_code,
            debug: None,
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
                debug: None,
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
    let _ = write!(json, "],\"exitCode\":{}", outcome.exit_code);
    if let Some(debug) = &outcome.debug {
        json.push_str(",\"debug\":");
        debug_json_into(&mut json, debug);
    }
    json.push('}');
    json
}

fn debug_json_into(json: &mut String, debug: &DebugInfo) {
    use std::fmt::Write as _;
    let _ = write!(
        json,
        "{{\"state\":\"{}\",\"reason\":\"{}\",\"event\":{},\"task\":{},\"depth\":{},\"functionIndex\":{},\"function\":\"",
        debug.state, debug.reason, debug.event, debug.task, debug.depth,
        debug.function_index
    );
    escape_json_into(json, &debug.function);
    json.push_str("\",\"file\":\"");
    escape_json_into(json, &debug.file);
    let _ = write!(
        json,
        "\",\"line\":{},\"column\":{},\"frames\":[",
        debug.line, debug.column
    );
    for (index, frame) in debug.frames.iter().enumerate() {
        if index > 0 {
            json.push(',');
        }
        json.push_str("{\"function\":\"");
        escape_json_into(json, &frame.function);
        json.push_str("\",\"file\":\"");
        escape_json_into(json, &frame.file);
        let _ = write!(
            json,
            "\",\"line\":{},\"column\":{},\"locals\":[",
            frame.line, frame.column
        );
        for (slot, (name, value, is_param)) in frame.locals.iter().enumerate() {
            if slot > 0 {
                json.push(',');
            }
            json.push_str("{\"name\":\"");
            escape_json_into(json, name);
            json.push_str("\",\"value\":\"");
            escape_json_into(json, value);
            let _ = write!(json, "\",\"param\":{is_param}}}");
        }
        json.push_str("]}");
    }
    json.push_str("]}");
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

fn malformed_frame() -> Outcome {
    Outcome::failure(
        "NX0604",
        "internal error: malformed project frame passed to the NEXA WASM engine".to_owned(),
    )
}

/// Decode a project frame: little-endian `u32` entry-name length +
/// entry name, `u32` file count, then per file `u32` name length +
/// name and `u32` source length + source. All text is UTF-8.
/// Returns the files, entry name, and the unconsumed trailer (empty
/// for run/check frames; the debug request for debug frames).
// Outcome is the FFI result type; boxing it for the error path
// would complicate every caller for a cold malformed-frame case.
#[allow(clippy::result_large_err)]
fn decode_project_frame(bytes: &[u8]) -> Result<(Vec<ProjectFile>, String, &[u8]), Outcome> {
    let mut rest = bytes;
    let entry = take_text(&mut rest).ok_or_else(malformed_frame)?;
    let count = take_u32(&mut rest).ok_or_else(malformed_frame)?;
    // Bound the allocation a corrupt frame can request.
    if count > 4096 {
        return Err(malformed_frame());
    }
    let mut files = Vec::with_capacity(count as usize);
    for _ in 0..count {
        let name = take_text(&mut rest).ok_or_else(malformed_frame)?;
        let source = take_text(&mut rest).ok_or_else(malformed_frame)?;
        files.push(ProjectFile { name, source });
    }
    Ok((files, entry, rest))
}

/// Decode the debug-request trailer after a project frame:
/// `u32` mode (0 entry, 1 continue, 2 step, 3 next), `u32`
/// from-event, from-task, from-depth, from-function-index,
/// from-line, from-breakpoint flag, from-file text, `u32`
/// breakpoint count, then per breakpoint file text + `u32` line.
#[allow(clippy::result_large_err)] // see decode_project_frame
fn decode_debug_request(bytes: &[u8]) -> Result<DebugRequest, Outcome> {
    let mut rest = bytes;
    let mode = match take_u32(&mut rest).ok_or_else(malformed_frame)? {
        0 => DebugMode::Entry,
        1 => DebugMode::Continue,
        2 => DebugMode::Step,
        3 => DebugMode::Next,
        _ => return Err(malformed_frame()),
    };
    let from_event = u64::from(take_u32(&mut rest).ok_or_else(malformed_frame)?);
    let from_task = take_u32(&mut rest).ok_or_else(malformed_frame)? as usize;
    let from_depth = take_u32(&mut rest).ok_or_else(malformed_frame)? as usize;
    let from_function_index = take_u32(&mut rest).ok_or_else(malformed_frame)? as usize;
    let from_line = take_u32(&mut rest).ok_or_else(malformed_frame)?;
    let from_breakpoint = take_u32(&mut rest).ok_or_else(malformed_frame)? != 0;
    let from_file = take_text(&mut rest).ok_or_else(malformed_frame)?;
    let count = take_u32(&mut rest).ok_or_else(malformed_frame)?;
    if count > 4096 {
        return Err(malformed_frame());
    }
    let mut breakpoints = Vec::with_capacity(count as usize);
    for _ in 0..count {
        let file = take_text(&mut rest).ok_or_else(malformed_frame)?;
        let line = take_u32(&mut rest).ok_or_else(malformed_frame)?;
        breakpoints.push((file, line));
    }
    if !rest.is_empty() {
        return Err(malformed_frame());
    }
    Ok(DebugRequest {
        mode,
        from_event,
        from_task,
        from_depth,
        from_function_index,
        from_file,
        from_line,
        from_breakpoint,
        breakpoints,
    })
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
            Ok((files, entry, [])) => execute_guarded(|| execute_project(&files, &entry, run)),
            Ok(_) => malformed_frame(),
            Err(outcome) => outcome,
        }
    };
    result_buffer(outcome_json(&outcome).as_bytes())
}

fn debug_project_at(ptr: *const u8, len: u32) -> *mut u8 {
    let outcome = if ptr.is_null() && len > 0 {
        Outcome::failure(
            "NX0604",
            "internal error: null project pointer passed to the NEXA WASM engine".to_owned(),
        )
    } else {
        // SAFETY: same caller guarantee as run_at.
        let bytes = unsafe { std::slice::from_raw_parts(ptr, len as usize) };
        match decode_project_frame(bytes) {
            Ok((files, entry, trailer)) => match decode_debug_request(trailer) {
                Ok(request) => execute_guarded(|| execute_project_debug(&files, &entry, &request)),
                Err(outcome) => outcome,
            },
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

/// Debugger advance over a project frame plus debug-request trailer
/// (see [`decode_debug_request`]). Replay-based: re-executes the
/// deterministic program and aborts at the target pause event. The
/// result JSON carries a `debug` object with the pause state,
/// location and call stack (named locals).
///
/// # Safety
/// Same contract as [`nexa_run_project`].
#[no_mangle]
pub unsafe extern "C" fn nexa_debug_project(ptr: *const u8, len: u32) -> *mut u8 {
    debug_project_at(ptr, len)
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
        let (files, entry, trailer) = decode_project_frame(&bytes).expect("valid frame");
        assert_eq!(entry, "main.nx");
        assert_eq!(files.len(), 2);
        assert_eq!(files[1].name, "a.nx");
        assert_eq!(trailer, []);
        assert!(decode_project_frame(&bytes[..bytes.len() - 1]).is_err());
        assert!(decode_project_frame(&[]).is_err());
        assert!(decode_project_frame(&[0xff; 64]).is_err());
        assert!(decode_debug_request(&[]).is_err());
        assert!(decode_debug_request(&[0xff; 64]).is_err());
    }

    fn debug_request(mode: DebugMode) -> DebugRequest {
        DebugRequest {
            mode,
            from_event: 0,
            from_task: 0,
            from_depth: 0,
            from_function_index: 0,
            from_file: "main.nx".to_owned(),
            from_line: 0,
            from_breakpoint: false,
            breakpoints: Vec::new(),
        }
    }

    fn resume_from(outcome: &Outcome, mode: DebugMode) -> DebugRequest {
        let debug = outcome.debug.as_ref().expect("debug info");
        DebugRequest {
            mode,
            from_event: debug.event,
            from_task: debug.task,
            from_depth: debug.depth,
            from_function_index: debug.function_index,
            from_file: debug.file.clone(),
            from_line: debug.line,
            from_breakpoint: debug.reason == "breakpoint",
            breakpoints: Vec::new(),
        }
    }

    const DEBUG_PROGRAM: &str = "module main;\n\
        fn add(a: i64, b: i64) -> i64 {\n\
        \x20   let sum = a + b;\n\
        \x20   return sum;\n\
        }\n\
        fn main() -> i32 {\n\
        \x20   var total: i64 = 0;\n\
        \x20   var i: i64 = 0;\n\
        \x20   while i < 3 {\n\
        \x20       total = add(total, i);\n\
        \x20       i += 1;\n\
        \x20   }\n\
        \x20   print(total);\n\
        \x20   return 0;\n\
        }\n";

    #[test]
    fn debug_entry_step_breakpoint_locals_and_exit() {
        let files = project(&[("main.nx", DEBUG_PROGRAM)]);

        // Entry pauses inside main before the first statement runs.
        let entry = execute_project_debug(&files, "main.nx", &debug_request(DebugMode::Entry));
        let debug = entry.debug.as_ref().expect("debug info");
        assert_eq!(debug.state, "paused", "{:?}", entry.diagnostics);
        assert_eq!(debug.reason, "entry");
        assert_eq!(debug.file, "main.nx");
        assert_eq!(debug.function, "main");

        // Step into: lands on a later line in main.
        let stepped =
            execute_project_debug(&files, "main.nx", &resume_from(&entry, DebugMode::Step));
        let debug = stepped.debug.as_ref().expect("debug info");
        assert_eq!(debug.state, "paused");
        assert!(debug.event > entry.debug.as_ref().unwrap().event);

        // Continue to a breakpoint inside add(): named locals a/b
        // (params) and the call stack show main below add.
        let mut request = resume_from(&entry, DebugMode::Continue);
        request.breakpoints = vec![("main.nx".to_owned(), 4)];
        let hit = execute_project_debug(&files, "main.nx", &request);
        let debug = hit.debug.as_ref().expect("debug info");
        assert_eq!(debug.state, "paused", "{:?}", hit.diagnostics);
        assert_eq!(debug.reason, "breakpoint");
        assert_eq!(debug.line, 4);
        assert_eq!(debug.function, "add");
        assert_eq!(debug.frames.len(), 2, "{:?}", debug.frames);
        let top = debug.frames.last().unwrap();
        assert!(
            top.locals
                .iter()
                .any(|(n, v, p)| n == "a" && v == "0" && *p),
            "{:?}",
            top.locals
        );
        assert!(
            top.locals.iter().any(|(n, v, _)| n == "sum" && v == "0"),
            "{:?}",
            top.locals
        );

        // Continue again: the loop hits the breakpoint a second time
        // (suppression must not swallow the next iteration).
        let mut request = resume_from(&hit, DebugMode::Continue);
        request.breakpoints = vec![("main.nx".to_owned(), 4)];
        let hit2 = execute_project_debug(&files, "main.nx", &request);
        let debug2 = hit2.debug.as_ref().expect("debug info");
        assert_eq!(debug2.reason, "breakpoint");
        assert!(debug2.event > debug.event);
        let top2 = debug2.frames.last().unwrap();
        assert!(
            top2.locals.iter().any(|(n, v, _)| n == "b" && v == "1"),
            "{:?}",
            top2.locals
        );

        // Step over from the breakpoint: back in main, not inside a
        // deeper call.
        let over = execute_project_debug(&files, "main.nx", &resume_from(&hit2, DebugMode::Next));
        let debug_over = over.debug.as_ref().expect("debug info");
        assert_eq!(debug_over.state, "paused");
        assert!(debug_over.depth <= debug2.depth);

        // Continue with no breakpoints runs to the real exit.
        let done =
            execute_project_debug(&files, "main.nx", &resume_from(&over, DebugMode::Continue));
        let debug_done = done.debug.as_ref().expect("debug info");
        assert_eq!(debug_done.state, "exited");
        assert_eq!(done.stdout, "3\n");
        assert_eq!(done.exit_code, 0);
    }

    #[test]
    fn debug_compile_error_and_runtime_error_states() {
        let files = project(&[(
            "main.nx",
            "module main;\nfn main() -> i32 { return nope; }\n",
        )]);
        let outcome = execute_project_debug(&files, "main.nx", &debug_request(DebugMode::Entry));
        assert_eq!(outcome.debug.as_ref().unwrap().state, "error");
        assert!(!outcome.diagnostics.is_empty());

        let files = project(&[(
            "main.nx",
            "module main;\nfn main() -> i32 {\n    print(\"before\");\n    let zero: i64 = 0;\n    print(1 / zero);\n    return 0;\n}\n",
        )]);
        let mut request = debug_request(DebugMode::Continue);
        request.from_event = 0;
        let outcome = execute_project_debug(&files, "main.nx", &request);
        let debug = outcome.debug.as_ref().unwrap();
        assert_eq!(debug.state, "error");
        assert_eq!(debug.file, "main.nx");
        assert!(outcome.stdout.contains("before"), "{}", outcome.stdout);
    }

    #[test]
    fn debug_multi_file_breakpoint_attribution() {
        let files = project(&[
            (
                "main.nx",
                "module main;\nuse helper;\nfn main() -> i32 {\n    print(helper::value());\n    return 0;\n}\n",
            ),
            (
                "helper.nx",
                "module helper;\n\npub fn value() -> i64 {\n    let base: i64 = 40;\n    return base + 2;\n}\n",
            ),
        ]);
        let entry = execute_project_debug(&files, "main.nx", &debug_request(DebugMode::Entry));
        let mut request = resume_from(&entry, DebugMode::Continue);
        request.breakpoints = vec![("helper.nx".to_owned(), 5)];
        let hit = execute_project_debug(&files, "main.nx", &request);
        let debug = hit.debug.as_ref().expect("debug info");
        assert_eq!(debug.state, "paused", "{:?}", hit.diagnostics);
        assert_eq!(debug.file, "helper.nx");
        assert_eq!(debug.line, 5);
        let top = debug.frames.last().unwrap();
        assert_eq!(top.file, "helper.nx");
        assert!(
            top.locals.iter().any(|(n, v, _)| n == "base" && v == "40"),
            "{:?}",
            top.locals
        );
    }
}
