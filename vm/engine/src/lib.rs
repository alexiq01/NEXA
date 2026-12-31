//! Stack-based bytecode virtual machine for NEXA (Milestones 7–9).
//!
//! Milestone 8 adds the runtime: a cooperative task scheduler
//! (FIFO ready queue; yield points are `spawn`, `await` on an
//! unfinished task, `yield_now`, `sleep_ms`, blocking channel
//! operations, and a fixed instruction quantum so compute-bound
//! tasks cannot starve others), channels, cancellation, and
//! resource-contract enforcement (timeout via virtual + wall clock,
//! memory via cumulative heap-allocation accounting; a
//! `cpu: N instructions` contract is enforced as a per-task
//! instruction budget (`NX0701`), while `cpu` cores are reported as
//! declared-not-enforced — see `nexa-runtime`).
//! `sleep_ms` advances a virtual clock instead of sleeping in real
//! time, which keeps scheduling deterministic and tests fast; the
//! native target sleeps in real time.
//!
//! Executes verified [`nexa_bytecode::Module`]s. The value model uses
//! reference-counted heap objects for strings, aggregates and arrays,
//! and references are pointers to local/field/element cells. That
//! sharing is *VM-internal*: language-level ownership and borrowing
//! were already checked statically by `nexa-mir`, and Copy aggregates
//! are deep-cloned by the bytecode compiler, so programs cannot
//! observe aliasing the ownership rules forbid.
//!
//! Native FFI is refused on this target (`NX0401`, via
//! `nexa_ffi::check_target`): the VM does not load or call native
//! libraries and never pretends to.
//!
//! Runtime failures (division by zero, integer overflow, index out of
//! bounds, stack overflow, `panic(message)`, instruction limit) are
//! structured [`RuntimeError`]s with code `NX0604` and source position
//! from the bytecode line table — never host panics.
//!
//! Milestone 9 intrinsics (`Instruction::Intrinsic`, backing the
//! standard library) are implemented here in Rust: strings, vectors,
//! host IO (captured stdout/stderr, configurable stdin lines and
//! program arguments via [`VmConfig`]), filesystem, math/time, and
//! blocking TCP networking via `std::net`. A blocking intrinsic
//! (e.g. `tcp_recv`, `tcp_accept`, real-stdin `read_line`) blocks the
//! whole VM, not just the calling task — the cooperative scheduler
//! cannot preempt host IO. That limit is explicit, not hidden.
//!
//! On `wasm32` (NEXA Studio in the browser) the host-OS intrinsics
//! are stubbed with clear errors instead of pretending to work:
//! filesystem and TCP operations fail with "not available in the
//! browser", `now_ms` reads the deterministic virtual clock, and the
//! wall-clock half of timeout enforcement is disabled (the virtual
//! clock and the instruction limit still apply), because
//! `std::time::Instant`/`SystemTime` panic on
//! `wasm32-unknown-unknown`.
//!
//! Execution uses predecoded threaded code with fused
//! superinstructions and pooled call frames (see the `prepared`
//! module). That is an interpreter dispatch optimization, not a
//! JIT: no native code is generated, and the bytecode format is
//! unchanged.

mod prepared;

use nexa_bytecode::{
    verify, AggregateKind, BinOp, Constant, Instruction, Module, TypeTag, UnOp, VecOp,
};
use nexa_semantic::{FloatTy, IntTy};
use nexa_source::{Diagnostic, SourceFile};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet, VecDeque};
// The TCP/filesystem arms below still compile on wasm32 (std
// provides unsupported stubs); execute_intrinsic intercepts them
// with clear browser errors before they can run.
use nexa_runtime::tls::{self, TlsListener, TlsStream, TlsVerify};
use std::io::{Read as _, Write as _};
use std::net::{TcpListener, TcpStream, ToSocketAddrs as _, UdpSocket};
use std::rc::Rc;
#[cfg(not(target_arch = "wasm32"))]
use std::time::Instant;

/// Wall-clock start for timeout enforcement. On `wasm32` there is no
/// wall clock (`Instant::now` panics on `wasm32-unknown-unknown`), so
/// elapsed time always reads as zero and only the virtual clock and
/// the instruction limit bound execution.
struct WallClock {
    #[cfg(not(target_arch = "wasm32"))]
    started: Instant,
}

impl WallClock {
    fn now() -> Self {
        Self {
            #[cfg(not(target_arch = "wasm32"))]
            started: Instant::now(),
        }
    }

    fn elapsed_ms(&self) -> u64 {
        #[cfg(not(target_arch = "wasm32"))]
        {
            u64::try_from(self.started.elapsed().as_millis()).unwrap_or(u64::MAX)
        }
        #[cfg(target_arch = "wasm32")]
        {
            0
        }
    }
}

#[derive(Debug, Clone)]
pub struct VmConfig {
    /// Maximum call-frame depth before a stack-overflow runtime error.
    pub max_call_depth: usize,
    /// Maximum executed instructions (guards against infinite loops).
    /// Default 100M; long-running VM servers should raise it via the
    /// `NEXA_VM_MAX_INSTRUCTIONS` environment variable (0 = unlimited)
    /// or by setting this field. A `cpu: N instructions` resource
    /// contract still applies per task regardless.
    pub max_instructions: u64,
    /// Program arguments visible through `std::io::args` (excluding the
    /// program name, matching the native target's `argv[1..]`).
    pub args: Vec<String>,
    /// Lines for `std::io::read_line`. `None` reads the real stdin;
    /// `Some(lines)` serves lines from the queue (EOF yields `""`),
    /// which is how tests drive interactive programs.
    pub stdin: Option<Vec<String>>,
}

impl Default for VmConfig {
    fn default() -> Self {
        Self {
            max_call_depth: 1024,
            max_instructions: std::env::var("NEXA_VM_MAX_INSTRUCTIONS")
                .ok()
                .and_then(|v| v.trim().parse::<u64>().ok())
                .map_or(100_000_000, |n| if n == 0 { u64::MAX } else { n }),
            args: Vec::new(),
            stdin: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunOutput {
    pub stdout: String,
    /// Captured `std::io::eprint`/`eprintln` output.
    pub stderr: String,
    pub exit_code: i32,
    /// Declared resource contract and what the VM enforced.
    pub resources: nexa_runtime::ResourceReport,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuntimeError {
    pub code: &'static str,
    pub message: String,
    pub function: String,
    pub line: Option<u32>,
    pub column: Option<u32>,
    /// Stdout captured up to the failure, so callers (CLI, NEXA
    /// Studio) can show what the program printed before it died.
    /// Boxed to keep `RuntimeError` (and every `Result` carrying it)
    /// small.
    pub stdout: Box<str>,
    /// Stderr captured up to the failure.
    pub stderr: Box<str>,
}

impl std::fmt::Display for RuntimeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "error[{}]: {}", self.code, self.message)?;
        if let (Some(line), Some(column)) = (self.line, self.column) {
            write!(f, " (in `{}` at {line}:{column})", self.function)?;
        } else {
            write!(f, " (in `{}`)", self.function)?;
        }
        Ok(())
    }
}

impl std::error::Error for RuntimeError {}

#[derive(Debug)]
pub enum VmError {
    /// Front-end, FFI-target, bytecode-compile or verification errors.
    Diagnostics(Vec<Diagnostic>),
    Runtime(RuntimeError),
}

impl std::fmt::Display for VmError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Diagnostics(diags) => {
                for diag in diags {
                    writeln!(f, "{}[{}]: {}", diag.severity, diag.code, diag.message)?;
                }
                Ok(())
            }
            Self::Runtime(err) => write!(f, "{err}"),
        }
    }
}

impl std::error::Error for VmError {}

/// Debugger hook types (additive; used by `nexac debug` in the CLI
/// crate). The hook runs before every instruction when a module is
/// executed through [`run_module_debug`]; ordinary runs through
/// [`run_module`] pay nothing for it. The location is deliberately
/// cheap to build (no allocation): locals and captured output are
/// only materialized when the hook calls the inspector closure,
/// which a debugger does when it actually pauses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DebugLocation {
    /// Scheduler task index (0 is the main task).
    pub task: usize,
    /// Call-frame depth of the current task (1 = inside `main`).
    pub depth: usize,
    /// Index into `Module::functions` of the frame about to execute.
    pub function_index: usize,
    /// Source line of the next instruction, from the line table.
    /// The line table carries no file identity, so in multi-module
    /// programs lines are per-file numbers (see docs/debugger.md).
    pub line: Option<u32>,
    pub column: Option<u32>,
}

/// One call frame in a [`DebugSnapshot`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DebugFrame {
    pub function_index: usize,
    pub function: String,
    pub line: Option<u32>,
    pub column: Option<u32>,
    /// Local slot values, formatted for display, in slot order
    /// (slot 0 is the return place; names live in MIR, not bytecode,
    /// so callers map slots to names themselves).
    pub locals: Vec<String>,
}

/// Full debugger view of the current task, built on demand.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DebugSnapshot {
    pub task: usize,
    /// Frames of the current task, outermost first.
    pub frames: Vec<DebugFrame>,
    /// Program stdout captured so far.
    pub stdout: String,
    /// Program stderr captured so far.
    pub stderr: String,
}

/// What the VM should do after a debug-hook call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DebugAction {
    Continue,
    /// Stop execution now; `run_module_debug` returns a runtime
    /// error with code `NX0605` ("execution aborted by debugger"),
    /// carrying the output captured so far.
    Abort,
}

/// Debugger hook: called before every instruction with the next
/// location and an inspector that snapshots frames/locals/output.
pub type DebugHook<'a> = dyn FnMut(&DebugLocation, &dyn Fn() -> DebugSnapshot) -> DebugAction + 'a;

/// Compile a `.nx` source file to a bytecode module for the VM target.
///
/// # Errors
/// Front-end diagnostics, `NX0401` when the program uses native FFI,
/// or `NX0601` for constructs the VM does not support yet.
pub fn compile_source_to_bytecode(file: &SourceFile) -> Result<Module, Vec<Diagnostic>> {
    let parsed = nexa_parser::parse(file);
    if parsed
        .diagnostics
        .iter()
        .any(|d| d.severity == nexa_source::Severity::Error)
    {
        return Err(parsed.diagnostics);
    }
    let semantic = nexa_semantic::analyze(&parsed.program);
    if semantic.has_errors() {
        return Err(semantic.diagnostics);
    }
    let target_diagnostics =
        nexa_ffi::check_target(nexa_ffi::Target::Vm, &parsed.program, &semantic);
    if !target_diagnostics.is_empty() {
        return Err(target_diagnostics);
    }
    let pipeline = nexa_mir::check_source(file);
    if pipeline.has_errors() {
        return Err(pipeline.diagnostics);
    }
    let mir = pipeline.mir.ok_or(pipeline.diagnostics)?;
    nexa_bytecode::compile_mir(&mir, file)
}

/// Verify and run a bytecode module, capturing `print` output.
///
/// # Errors
/// Verification diagnostics (`NX0603`) or a runtime error (`NX0604`).
pub fn run_module(module: &Module, config: VmConfig) -> Result<RunOutput, VmError> {
    run_module_inner(module, config, None)
}

/// Verify and run a bytecode module with a debugger hook invoked
/// before every instruction (see [`DebugHook`]). Semantics are
/// otherwise identical to [`run_module`], including the task
/// scheduler: the hook observes whichever task is running.
///
/// # Errors
/// Verification diagnostics (`NX0603`), a runtime error (`NX0604`),
/// or `NX0605` when the hook returns [`DebugAction::Abort`].
pub fn run_module_debug<'a>(
    module: &'a Module,
    config: VmConfig,
    hook: &mut DebugHook<'a>,
) -> Result<RunOutput, VmError> {
    run_module_inner(module, config, Some(hook))
}

fn run_module_inner<'a>(
    module: &'a Module,
    config: VmConfig,
    debug_hook: Option<&mut DebugHook<'a>>,
) -> Result<RunOutput, VmError> {
    verify(module).map_err(VmError::Diagnostics)?;
    let entry = module.entry.ok_or_else(|| {
        VmError::Diagnostics(vec![Diagnostic::error(
            "NX0603",
            "bytecode module has no entry function (`main`)",
            nexa_source::Span::new(0, 0),
        )])
    })?;
    let stdin_lines = config.stdin.clone().map(VecDeque::from);
    let args = config.args.clone();
    // Predecode once per run. Fusion is disabled with a debugger
    // hook (it must observe every original instruction) and with a
    // per-task cpu instruction budget (accounting stays exact).
    let fuse = debug_hook.is_none() && module.resources.cpu_instructions.is_none();
    let prepared = Rc::new(prepared::prepare_module(module, fuse));
    let mut vm = Vm {
        module,
        prepared,
        frame_pool: Vec::new(),
        config,
        output: String::new(),
        stderr: String::new(),
        stdin_lines,
        args,
        tcp_streams: HashMap::new(),
        tcp_listeners: HashMap::new(),
        tls_listeners: HashMap::new(),
        udp_sockets: HashMap::new(),
        ws_registered: Vec::new(),
        shared_i64: HashMap::new(),
        next_tcp_handle: 1,
        databases: HashMap::new(),
        next_db_handle: 1,
        children: HashMap::new(),
        next_child_handle: 1,
        exit_code: None,
        tasks: Vec::new(),
        ready: VecDeque::new(),
        current: 0,
        executed: 0,
        virtual_now_ms: 0,
        started: WallClock::now(),
        heap_bytes: 0,
        next_channel_id: 1,
        accounted_consts: HashSet::new(),
        debug_hook,
    };
    let frame = vm
        .make_frame(entry as usize, Vec::new())
        .map_err(VmError::Runtime)?;
    vm.tasks.push(Task {
        frames: vec![frame],
        state: TaskState::Ready,
        cancel_requested: false,
        resume_push: None,
        pending_deadline: None,
        name: module.functions[entry as usize].name.clone(),
        instructions: 0,
    });
    vm.ready.push_back(0);
    let exit_code = vm.run().map_err(VmError::Runtime)?;
    Ok(RunOutput {
        stdout: vm.output,
        stderr: vm.stderr,
        exit_code,
        resources: nexa_runtime::ResourceReport::vm(module.resources),
    })
}

/// Compile and run a `.nx` source file on the VM.
///
/// # Errors
/// See [`compile_source_to_bytecode`] and [`run_module`].
pub fn run_source(file: &SourceFile, config: VmConfig) -> Result<RunOutput, VmError> {
    let module = compile_source_to_bytecode(file).map_err(VmError::Diagnostics)?;
    run_module(&module, config)
}

// ---------------------------------------------------------------------------
// Values
// ---------------------------------------------------------------------------

type Cell = Rc<RefCell<Value>>;

#[derive(Debug, Clone)]
struct Aggregate {
    name: String,
    kind: AggregateKind,
    variant: i32,
    fields: Vec<Cell>,
}

#[derive(Debug)]
struct ChannelState {
    id: u64,
    queue: VecDeque<Value>,
    capacity: Option<usize>,
    closed: bool,
}

#[derive(Debug, Clone)]
enum Value {
    Unit,
    Bool(bool),
    Int(i128),
    UInt(u128),
    Float(f64),
    Char(char),
    Str(Rc<str>),
    Aggregate(Rc<RefCell<Aggregate>>),
    Array(Rc<RefCell<Vec<Cell>>>),
    /// Growable `Vector<T>` (stdlib intrinsics push/pop/sort it).
    Vector(Rc<RefCell<Vec<Cell>>>),
    Ref(Cell),
    Fn(u32),
    /// Closure value (v0.4): lifted function plus its captured
    /// environment cell (an aggregate of capture cells), or `None`
    /// for a plain function item coerced to a closure.
    Closure {
        func: u32,
        env: Option<Cell>,
    },
    /// Channel handle (shared queue; clone shares).
    Channel(Rc<RefCell<ChannelState>>),
    /// Task handle (scheduler task id).
    Task(u32),
    /// Trait object `&dyn Trait` / `Box<dyn Trait>`: data cell plus
    /// vtable (function table indices in trait declaration order).
    /// For a box the cell is owned by the box value; dropping the
    /// last reference reclaims it.
    Dyn {
        data: Cell,
        vtable: Rc<Vec<u32>>,
    },
    /// Lazy future: a task function plus its captured arguments.
    /// The task does not exist until `Await`/`FutureSpawn` starts
    /// it; dropping the future cancels it unstarted.
    Future {
        func: u32,
        args: Vec<Value>,
    },
}

fn cell(value: Value) -> Cell {
    Rc::new(RefCell::new(value))
}

/// Approximate heap footprint for resource accounting.
fn value_size(value: &Value, depth: usize) -> u64 {
    if depth > 64 {
        return 64;
    }
    match value {
        Value::Str(text) => 32 + text.len() as u64,
        Value::Aggregate(agg) => {
            64 + agg
                .borrow()
                .fields
                .iter()
                .map(|field| 16 + value_size(&field.borrow(), depth + 1))
                .sum::<u64>()
        }
        Value::Array(items) | Value::Vector(items) => {
            32 + items
                .borrow()
                .iter()
                .map(|item| 16 + value_size(&item.borrow(), depth + 1))
                .sum::<u64>()
        }
        Value::Closure { env, .. } => {
            32 + env
                .as_ref()
                .map_or(0, |env| value_size(&env.borrow(), depth + 1))
        }
        Value::Dyn { data, .. } => 32 + value_size(&data.borrow(), depth + 1),
        Value::Future { args, .. } => {
            64 + args
                .iter()
                .map(|arg| value_size(arg, depth + 1))
                .sum::<u64>()
        }
        Value::Channel(_) => 128,
        Value::Task(_) => 64,
        _ => 16,
    }
}

fn deep_clone(value: &Value, depth: usize) -> Result<Value, String> {
    if depth > 512 {
        return Err("value is nested too deeply to copy".to_owned());
    }
    if matches!(value, Value::Closure { .. }) {
        return Err("closure values cannot be copied".to_owned());
    }
    Ok(match value {
        Value::Aggregate(agg) => {
            let agg = agg.borrow();
            let mut fields = Vec::with_capacity(agg.fields.len());
            for field in &agg.fields {
                fields.push(cell(deep_clone(&field.borrow(), depth + 1)?));
            }
            Value::Aggregate(Rc::new(RefCell::new(Aggregate {
                name: agg.name.clone(),
                kind: agg.kind,
                variant: agg.variant,
                fields,
            })))
        }
        Value::Array(items) => {
            let items = items.borrow();
            let mut cloned = Vec::with_capacity(items.len());
            for item in items.iter() {
                cloned.push(cell(deep_clone(&item.borrow(), depth + 1)?));
            }
            Value::Array(Rc::new(RefCell::new(cloned)))
        }
        Value::Vector(items) => {
            let items = items.borrow();
            let mut cloned = Vec::with_capacity(items.len());
            for item in items.iter() {
                cloned.push(cell(deep_clone(&item.borrow(), depth + 1)?));
            }
            Value::Vector(Rc::new(RefCell::new(cloned)))
        }
        other => other.clone(),
    })
}

// Exact float equality is the language semantics for `==`.
#[allow(clippy::float_cmp, clippy::cast_sign_loss)]
fn values_equal(a: &Value, b: &Value, depth: usize) -> bool {
    if depth > 512 {
        return false;
    }
    match (a, b) {
        (Value::Unit, Value::Unit) => true,
        (Value::Bool(x), Value::Bool(y)) => x == y,
        (Value::Int(x), Value::Int(y)) => x == y,
        (Value::UInt(x), Value::UInt(y)) => x == y,
        (Value::Int(x), Value::UInt(y)) => *x >= 0 && (*x as u128) == *y,
        (Value::UInt(x), Value::Int(y)) => *y >= 0 && *x == (*y as u128),
        (Value::Float(x), Value::Float(y)) => x == y,
        (Value::Char(x), Value::Char(y)) => x == y,
        (Value::Str(x), Value::Str(y)) => x == y,
        (Value::Aggregate(left), Value::Aggregate(right)) => {
            let (left, right) = (left.borrow(), right.borrow());
            left.name == right.name
                && left.variant == right.variant
                && left.fields.len() == right.fields.len()
                && left
                    .fields
                    .iter()
                    .zip(right.fields.iter())
                    .all(|(f, g)| values_equal(&f.borrow(), &g.borrow(), depth + 1))
        }
        (Value::Array(left), Value::Array(right)) | (Value::Vector(left), Value::Vector(right)) => {
            let (left, right) = (left.borrow(), right.borrow());
            left.len() == right.len()
                && left
                    .iter()
                    .zip(right.iter())
                    .all(|(f, g)| values_equal(&f.borrow(), &g.borrow(), depth + 1))
        }
        (Value::Ref(left), Value::Ref(right)) => {
            Rc::ptr_eq(left, right) || values_equal(&left.borrow(), &right.borrow(), depth + 1)
        }
        (Value::Fn(x), Value::Fn(y)) | (Value::Task(x), Value::Task(y)) => x == y,
        (Value::Channel(x), Value::Channel(y)) => Rc::ptr_eq(x, y),
        _ => false,
    }
}

/// Format a float like C's `%g` (what the native backend's `print`
/// uses), so both targets print identical text.
#[allow(clippy::cast_possible_truncation)]
fn format_float_g(value: f64) -> String {
    if value.is_nan() {
        return "nan".to_owned();
    }
    if value.is_infinite() {
        return if value > 0.0 { "inf" } else { "-inf" }.to_owned();
    }
    if value == 0.0 {
        return if value.is_sign_negative() {
            "-0".to_owned()
        } else {
            "0".to_owned()
        };
    }
    let exponent = value.abs().log10().floor() as i32;
    if (-4..6).contains(&exponent) {
        let decimals = usize::try_from(5 - exponent).unwrap_or(0);
        let text = format!("{value:.decimals$}");
        trim_zeros(&text)
    } else {
        let text = format!("{value:.5e}");
        let (mantissa, exp) = text.split_once('e').unwrap_or((&text, "0"));
        let exp: i32 = exp.parse().unwrap_or(0);
        format!("{}e{exp:+03}", trim_zeros(mantissa))
    }
}

fn trim_zeros(text: &str) -> String {
    if text.contains('.') {
        text.trim_end_matches('0').trim_end_matches('.').to_owned()
    } else {
        text.to_owned()
    }
}

fn format_value(value: &Value, depth: usize) -> String {
    if depth > 64 {
        return "...".to_owned();
    }
    match value {
        Value::Unit => "()".to_owned(),
        Value::Bool(v) => v.to_string(),
        Value::Int(v) => v.to_string(),
        Value::UInt(v) => v.to_string(),
        Value::Float(v) => format_float_g(*v),
        Value::Char(c) => c.to_string(),
        Value::Str(s) => s.to_string(),
        Value::Ref(inner) => format_value(&inner.borrow(), depth + 1),
        Value::Fn(_) | Value::Closure { .. } => "<fn>".to_owned(),
        Value::Dyn { .. } => "<dyn>".to_owned(),
        Value::Future { .. } => "<future>".to_owned(),
        Value::Channel(_) => "<channel>".to_owned(),
        Value::Task(id) => format!("<task {id}>"),
        Value::Array(items) | Value::Vector(items) => {
            let items = items.borrow();
            let parts: Vec<String> = items
                .iter()
                .map(|item| format_value(&item.borrow(), depth + 1))
                .collect();
            format!("[{}]", parts.join(", "))
        }
        Value::Aggregate(agg) => {
            let agg = agg.borrow();
            let parts: Vec<String> = agg
                .fields
                .iter()
                .map(|field| format_value(&field.borrow(), depth + 1))
                .collect();
            match agg.kind {
                AggregateKind::Variant => {
                    format!("{}#{}({})", agg.name, agg.variant, parts.join(", "))
                }
                AggregateKind::Range => format!("{}..{}", parts[0], parts[1]),
                AggregateKind::RangeInclusive => format!("{}..={}", parts[0], parts[1]),
                _ if agg.name.is_empty() => format!("({})", parts.join(", ")),
                _ => format!("{}({})", agg.name, parts.join(", ")),
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Interpreter
// ---------------------------------------------------------------------------

struct Frame {
    function: usize,
    /// Index into the function's prepared code (see `prepared`),
    /// not a byte offset; `Vm::byte_pc_of` translates for the line
    /// table.
    pc: usize,
    locals: Vec<Cell>,
    stack: Vec<Value>,
    /// Fused-call return handling for this frame as a caller (see
    /// `prepared::PendingReturn`); `None` for ordinary calls.
    pending_return: Option<prepared::PendingReturn>,
}

/// Instructions a task may run before the scheduler preempts it at a
/// quantum boundary (only when other tasks are ready).
const TASK_QUANTUM: u64 = 10_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BlockReason {
    Await(usize),
    Recv(u64),
    Send(u64),
    Sleep(u64),
    /// `recv_timeout`: channel id and virtual-clock deadline (ms).
    RecvTimeout(u64, u64),
    /// `await_timeout`: task id and virtual-clock deadline (ms).
    AwaitTimeout(usize, u64),
}

enum TaskState {
    Ready,
    Blocked(BlockReason),
    Done(Value),
    Panicked(RuntimeError),
    Cancelled,
}

struct Task {
    frames: Vec<Frame>,
    state: TaskState,
    cancel_requested: bool,
    /// Value pushed onto the operand stack when the task resumes
    /// (sleep/yield completion).
    resume_push: Option<Value>,
    /// Deadline of the timeout instruction this task is blocked in
    /// (`recv_timeout`/`await_timeout`), remembered across wakeups
    /// so re-executing the instruction does not restart the clock.
    pending_deadline: Option<u64>,
    name: String,
    /// Bytecode instructions this task has executed, for the
    /// `cpu: N instructions` per-task budget.
    instructions: u64,
}

enum SliceOutcome {
    /// Task suspended (state already set) or finished.
    Suspended,
    /// Main task returned; program is done.
    MainDone(i32),
}

/// One connected stream handle: plain TCP or TLS over TCP. The
/// `tcp_*` IO intrinsics dispatch on this, so std code does not
/// care which kind a handle is.
enum Conn {
    Plain(TcpStream),
    Tls(Box<TlsStream>),
}

impl Conn {
    fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
        match self {
            Self::Plain(stream) => stream.read(buffer),
            Self::Tls(stream) => stream.read(buffer),
        }
    }

    fn write_all(&mut self, data: &[u8]) -> std::io::Result<()> {
        match self {
            Self::Plain(stream) => stream.write_all(data).and_then(|()| stream.flush()),
            Self::Tls(stream) => stream.write_all(data).and_then(|()| stream.flush()),
        }
    }

    fn set_timeout(&self, timeout: Option<std::time::Duration>) -> std::io::Result<()> {
        match self {
            Self::Plain(stream) => stream
                .set_read_timeout(timeout)
                .and_then(|()| stream.set_write_timeout(timeout)),
            Self::Tls(stream) => stream.set_timeout(timeout),
        }
    }

    fn shutdown(&mut self) {
        match self {
            Self::Plain(stream) => {
                let _ = stream.shutdown(std::net::Shutdown::Both);
            }
            Self::Tls(stream) => stream.shutdown(),
        }
    }
}

/// Intrinsic error text for a socket IO failure. A read/write
/// timeout is exactly `"timed out"` on both targets (the contract
/// polling callers match on); other failures keep the OS message.
fn io_error_message(error: &std::io::Error) -> String {
    match error.kind() {
        std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock => "timed out".to_owned(),
        _ => error.to_string(),
    }
}

struct Vm<'a, 'h> {
    module: &'a Module,
    config: VmConfig,
    output: String,
    stderr: String,
    stdin_lines: Option<VecDeque<String>>,
    args: Vec<String>,
    tcp_streams: HashMap<i64, Conn>,
    tcp_listeners: HashMap<i64, TcpListener>,
    tls_listeners: HashMap<i64, TlsListener>,
    udp_sockets: HashMap<i64, UdpSocket>,
    /// Stream handles registered for WebSocket broadcast, in
    /// registration order.
    ws_registered: Vec<i64>,
    /// Shared atomic i64 cells by handle (see the
    /// `__nexa_shared_i64_*` intrinsics). The VM is single-threaded,
    /// so a plain map is the atomic; the native target uses a
    /// mutex-guarded table with the same semantics.
    shared_i64: HashMap<i64, i64>,
    next_tcp_handle: i64,
    /// Open SQLite databases by handle (`std::db`); the connection
    /// itself lives in `nexa_runtime::db` (bundled rusqlite, or a
    /// clear-error stub on wasm32).
    databases: HashMap<i64, nexa_runtime::db::Database>,
    next_db_handle: i64,
    /// Spawned child processes by handle (`std::process`).
    children: HashMap<i64, nexa_runtime::host::ChildProcess>,
    next_child_handle: i64,
    /// Set by `__nexa_process_exit`: the program ends with this
    /// code. The intrinsic unwinds with a sentinel runtime error
    /// that `run` converts back into a normal exit, so `exit`
    /// works from any task, not just main.
    exit_code: Option<i32>,
    tasks: Vec<Task>,
    ready: VecDeque<usize>,
    current: usize,
    executed: u64,
    virtual_now_ms: u64,
    started: WallClock,
    heap_bytes: u64,
    next_channel_id: u64,
    accounted_consts: HashSet<u32>,
    debug_hook: Option<&'h mut DebugHook<'a>>,
    /// Predecoded threaded code for this run (see `prepared`).
    prepared: Rc<prepared::PreparedModule>,
    /// Recycled call frames. A pooled frame's local cells are only
    /// reused when uniquely owned, so a reference that escaped the
    /// frame can never observe a later call's locals.
    frame_pool: Vec<Frame>,
}

impl Vm<'_, '_> {
    fn frames(&self) -> &[Frame] {
        &self.tasks[self.current].frames
    }

    fn frames_mut(&mut self) -> &mut Vec<Frame> {
        &mut self.tasks[self.current].frames
    }

    /// Original bytecode offset for a frame's prepared-code pc, for
    /// line-table lookups. One past the last operation maps to the
    /// code length, matching the pre-prepared interpreter, whose pc
    /// advanced past the executing instruction before its handler
    /// ran (so error locations are unchanged).
    fn byte_pc_of(&self, frame: &Frame) -> u32 {
        self.prepared
            .functions
            .get(frame.function)
            .map_or(0, |func| {
                func.code
                    .get(frame.pc)
                    .map_or(func.byte_len, |decoded| decoded.byte_pc)
            })
    }

    /// Snapshot for the debugger hook (see [`DebugSnapshot`]).
    fn debug_snapshot(&self) -> DebugSnapshot {
        let frames = self
            .frames()
            .iter()
            .map(|frame| {
                let func = &self.module.functions[frame.function];
                let (line, column) = func
                    .line_at(self.byte_pc_of(frame))
                    .map_or((None, None), |(l, c)| (Some(l), Some(c)));
                DebugFrame {
                    function_index: frame.function,
                    function: func.name.clone(),
                    line,
                    column,
                    locals: frame
                        .locals
                        .iter()
                        .map(|local| format_value(&local.borrow(), 0))
                        .collect(),
                }
            })
            .collect();
        DebugSnapshot {
            task: self.current,
            frames,
            stdout: self.output.clone(),
            stderr: self.stderr.clone(),
        }
    }

    fn error(&self, message: impl Into<String>) -> RuntimeError {
        self.error_code("NX0604", message)
    }

    fn error_code(&self, code: &'static str, message: impl Into<String>) -> RuntimeError {
        let (function, line, column) = self.frames().last().map_or_else(
            || ("<vm>".to_owned(), None, None),
            |frame| {
                let func = &self.module.functions[frame.function];
                // The pc advanced past the executing group before
                // its handler ran; attribute the error to that
                // group's last instruction, not the next group
                // (a fused group may span source lines).
                let byte_pc = frame
                    .pc
                    .checked_sub(1)
                    .and_then(|prev| {
                        self.prepared
                            .functions
                            .get(frame.function)
                            .and_then(|prepared| prepared.code.get(prev))
                            .map(|decoded| decoded.last_byte_pc)
                    })
                    .unwrap_or_else(|| self.byte_pc_of(frame));
                let (line, column) = func
                    .line_at(byte_pc)
                    .map_or((None, None), |(l, c)| (Some(l), Some(c)));
                (func.name.clone(), line, column)
            },
        );
        RuntimeError {
            code,
            message: message.into(),
            function,
            line,
            column,
            stdout: self.output.clone().into_boxed_str(),
            stderr: self.stderr.clone().into_boxed_str(),
        }
    }

    /// A frame for `function` expecting `argc` arguments, with
    /// locals reset to `Unit` (slot 0 is the reserved return place,
    /// arguments follow). Reuses a pooled frame when available: its
    /// locals/stack allocations and any uniquely-owned local cells
    /// are recycled instead of allocating per call. A cell that is
    /// still referenced from outside the frame (an escaped
    /// reference or closure capture) is never reused, so pooling
    /// cannot create aliasing the unfused interpreter would not.
    fn blank_frame(&mut self, function: usize, argc: usize) -> Result<Frame, RuntimeError> {
        let func = self
            .module
            .functions
            .get(function)
            .ok_or_else(|| self.error(format!("call to unknown function index {function}")))?;
        if argc != usize::from(func.arity) {
            return Err(self.error(format!(
                "function `{}` takes {} argument(s), got {}",
                func.name, func.arity, argc
            )));
        }
        let locals_count = usize::from(func.locals);
        let stack_want = usize::from(func.max_stack).min(16);
        let mut frame = self.frame_pool.pop().unwrap_or(Frame {
            function,
            pc: 0,
            locals: Vec::new(),
            stack: Vec::new(),
            pending_return: None,
        });
        frame.function = function;
        frame.pc = 0;
        frame.pending_return = None;
        frame.stack.clear();
        if frame.stack.capacity() < stack_want {
            frame.stack.reserve(stack_want - frame.stack.capacity());
        }
        frame.locals.truncate(locals_count);
        for slot in &mut frame.locals {
            let reusable = Rc::strong_count(slot) == 1
                && slot.try_borrow_mut().is_ok_and(|mut value| {
                    *value = Value::Unit;
                    true
                });
            if !reusable {
                *slot = cell(Value::Unit);
            }
        }
        while frame.locals.len() < locals_count {
            frame.locals.push(cell(Value::Unit));
        }
        Ok(frame)
    }

    /// Return a finished frame to the pool (bounded, so a deep or
    /// wide program cannot retain unbounded memory). Values left in
    /// uniquely-owned locals and on the operand stack are dropped
    /// here, as they were when the frame itself was dropped.
    fn recycle_frame(&mut self, mut frame: Frame) {
        const MAX_POOLED_FRAMES: usize = 1024;
        if self.frame_pool.len() >= MAX_POOLED_FRAMES
            || frame.stack.capacity() > 8192
            || frame.locals.capacity() > 8192
        {
            return;
        }
        frame.stack.clear();
        frame.pending_return = None;
        for slot in &frame.locals {
            if Rc::strong_count(slot) == 1 {
                if let Ok(mut value) = slot.try_borrow_mut() {
                    *value = Value::Unit;
                }
            }
        }
        self.frame_pool.push(frame);
    }

    fn make_frame(&mut self, function: usize, args: Vec<Value>) -> Result<Frame, RuntimeError> {
        let mut frame = self.blank_frame(function, args.len())?;
        for (slot, arg) in frame.locals.iter_mut().skip(1).zip(args) {
            *slot.borrow_mut() = arg;
        }
        Ok(frame)
    }

    fn check_call_depth(&self) -> Result<(), RuntimeError> {
        if self.frames().len() >= self.config.max_call_depth {
            return Err(self.error(format!(
                "stack overflow: call depth limit {} exceeded",
                self.config.max_call_depth
            )));
        }
        Ok(())
    }

    fn push_frame(&mut self, function: usize, args: Vec<Value>) -> Result<(), RuntimeError> {
        self.check_call_depth()?;
        let frame = self.make_frame(function, args)?;
        self.frames_mut().push(frame);
        Ok(())
    }

    /// Direct `Call`: arguments are the top `argc` values of the
    /// caller's operand stack, moved into the callee's locals
    /// without an intermediate argument vector.
    fn push_call_frame(&mut self, function: usize, argc: usize) -> Result<(), RuntimeError> {
        let available = self.frames().last().map_or(0, |frame| frame.stack.len());
        if available < argc {
            return Err(self.error("operand stack underflow"));
        }
        self.check_call_depth()?;
        let mut frame = self.blank_frame(function, argc)?;
        if let Some(caller) = self.frames_mut().last_mut() {
            let split = caller.stack.len() - argc;
            for (slot, arg) in frame
                .locals
                .iter_mut()
                .skip(1)
                .zip(caller.stack.drain(split..))
            {
                *slot.borrow_mut() = arg;
            }
        }
        self.frames_mut().push(frame);
        Ok(())
    }

    /// Clone a local's value without cloning its cell.
    fn load_local_value(&self, local: u16) -> Result<Value, RuntimeError> {
        self.frames()
            .last()
            .and_then(|frame| frame.locals.get(usize::from(local)))
            .map(|slot| slot.borrow().clone())
            .ok_or_else(|| self.error(format!("local index {local} is out of range")))
    }

    /// Store into a local through its cell, so existing references
    /// to the local observe the write, as `StoreLocal` requires.
    fn store_local_value(&mut self, local: u16, value: Value) -> Result<(), RuntimeError> {
        let slot = self
            .frames()
            .last()
            .and_then(|frame| frame.locals.get(usize::from(local)).cloned())
            .ok_or_else(|| self.error(format!("local index {local} is out of range")))?;
        *slot.borrow_mut() = value;
        Ok(())
    }

    /// Return `value` from the current frame, honoring fused-call
    /// pending returns in caller frames (store-and-continue, or
    /// return again). Returns `Some(outcome)` when the task or
    /// program finished, `None` when execution continues in a
    /// caller.
    fn do_return(&mut self, value: Value) -> Option<SliceOutcome> {
        loop {
            let frame = self.frames_mut().pop()?;
            self.recycle_frame(frame);
            if self.frames().is_empty() {
                if self.current == 0 {
                    return Some(SliceOutcome::MainDone(match value {
                        Value::Int(v) => i32::try_from(v).unwrap_or(0),
                        Value::UInt(v) => i32::try_from(v).unwrap_or(0),
                        _ => 0,
                    }));
                }
                let current = self.current;
                self.finish_task(current, TaskState::Done(value));
                return Some(SliceOutcome::Suspended);
            }
            match self
                .frames_mut()
                .last_mut()
                .and_then(|caller| caller.pending_return.take())
            {
                Some(prepared::PendingReturn::Store { dst, jump }) => {
                    // The destination was verified in range; if it
                    // somehow is not, push instead of losing the
                    // value.
                    let in_range = self
                        .frames()
                        .last()
                        .is_some_and(|caller| usize::from(dst) < caller.locals.len());
                    if !in_range {
                        self.push(value);
                        return None;
                    }
                    let _ = self.store_local_value(dst, value);
                    if let Some(target) = jump {
                        if let Some(caller) = self.frames_mut().last_mut() {
                            caller.pc = target as usize;
                        }
                    }
                    return None;
                }
                Some(prepared::PendingReturn::Return { dst, return_place }) => {
                    // Store into the caller's destination and
                    // return-place locals before returning again,
                    // as the unfused tail would.
                    if let Some(dst) = dst {
                        let _ = self.store_local_value(dst, value.clone());
                    }
                    if let Some(return_place) = return_place {
                        let _ = self.store_local_value(return_place, value.clone());
                    }
                }
                None => {
                    self.push(value);
                    return None;
                }
            }
        }
    }

    /// Return `value`, first storing it into the fused group's
    /// destination and return-place locals (when present) so
    /// references to them observe the same writes as unfused code.
    fn return_storing(
        &mut self,
        value: Value,
        dst: Option<u16>,
        return_place: Option<u16>,
    ) -> Option<SliceOutcome> {
        if let Some(dst) = dst {
            let _ = self.store_local_value(dst, value.clone());
        }
        if let Some(return_place) = return_place {
            let _ = self.store_local_value(return_place, value.clone());
        }
        self.do_return(value)
    }

    fn pop(&mut self) -> Result<Value, RuntimeError> {
        self.frames_mut()
            .last_mut()
            .and_then(|frame| frame.stack.pop())
            .ok_or_else(|| self.error("operand stack underflow"))
    }

    fn peek(&self) -> Result<Value, RuntimeError> {
        self.frames()
            .last()
            .and_then(|frame| frame.stack.last().cloned())
            .ok_or_else(|| self.error("operand stack underflow"))
    }

    /// The top two operand-stack values as (second, top), without
    /// popping: timeout instructions peek both operands so a blocked
    /// task can re-execute unchanged when woken.
    fn peek_pair(&self) -> Result<(Value, Value), RuntimeError> {
        let frame = self
            .frames()
            .last()
            .ok_or_else(|| self.error("no call frame"))?;
        let top = frame
            .stack
            .last()
            .cloned()
            .ok_or_else(|| self.error("operand stack underflow"))?;
        let second = frame
            .stack
            .get(frame.stack.len().wrapping_sub(2))
            .cloned()
            .ok_or_else(|| self.error("operand stack underflow"))?;
        Ok((second, top))
    }

    /// Deadline for a timeout instruction: the remembered one when
    /// re-executing after a wakeup, otherwise `now + ms` (stored so
    /// later wakeups do not restart the timeout).
    fn pending_deadline(&mut self, ms_value: &Value, what: &str) -> Result<u64, RuntimeError> {
        if let Some(deadline) = self.tasks[self.current].pending_deadline {
            return Ok(deadline);
        }
        let ms =
            timeout_ms(ms_value).ok_or_else(|| self.error(format!("{what} expects an integer")))?;
        let deadline = self.virtual_now_ms.saturating_add(ms);
        self.tasks[self.current].pending_deadline = Some(deadline);
        Ok(deadline)
    }

    fn push(&mut self, value: Value) {
        if let Some(frame) = self.frames_mut().last_mut() {
            frame.stack.push(value);
        }
    }

    // -- resource enforcement -------------------------------------------

    fn account_heap(&mut self, bytes: u64) -> Result<(), RuntimeError> {
        self.heap_bytes = self.heap_bytes.saturating_add(bytes);
        if let Some(limit) = self.module.resources.memory_bytes {
            if self.heap_bytes > limit {
                return Err(self.error_code(
                    "NX0701",
                    format!(
                        "resource limit exceeded: memory {} bytes allocated, limit is {limit} bytes (declared in `resource` contract, enforced by VM heap accounting)",
                        self.heap_bytes
                    ),
                ));
            }
        }
        Ok(())
    }

    fn check_timeout(&self) -> Result<(), RuntimeError> {
        if let Some(limit) = self.module.resources.timeout_ms {
            let wall_ms = self.started.elapsed_ms();
            if self.virtual_now_ms > limit || wall_ms > limit {
                return Err(self.error_code(
                    "NX0701",
                    format!(
                        "resource limit exceeded: timeout {limit} ms (virtual clock {} ms, wall clock {wall_ms} ms; declared in `resource` contract, enforced by the VM)",
                        self.virtual_now_ms
                    ),
                ));
            }
        }
        Ok(())
    }

    // -- scheduler --------------------------------------------------------

    fn wake_where(&mut self, mut pred: impl FnMut(BlockReason) -> bool) {
        for index in 0..self.tasks.len() {
            if let TaskState::Blocked(reason) = self.tasks[index].state {
                if pred(reason) {
                    self.tasks[index].state = TaskState::Ready;
                    self.ready.push_back(index);
                }
            }
        }
    }

    fn finish_task(&mut self, index: usize, state: TaskState) {
        self.tasks[index].state = state;
        let frames = std::mem::take(&mut self.tasks[index].frames);
        for frame in frames {
            self.recycle_frame(frame);
        }
        self.wake_where(|reason| {
            reason == BlockReason::Await(index)
                || matches!(reason, BlockReason::AwaitTimeout(id, _) if id == index)
        });
    }

    /// Scheduler loop: FIFO ready queue, cooperative suspension at
    /// yield points and quantum boundaries.
    fn run(&mut self) -> Result<i32, RuntimeError> {
        loop {
            if self.ready.is_empty() {
                // Advance the virtual clock to the next sleeper, or
                // report deadlock instead of hanging.
                let next_wake = self
                    .tasks
                    .iter()
                    .filter_map(|task| match task.state {
                        TaskState::Blocked(
                            BlockReason::Sleep(wake)
                            | BlockReason::RecvTimeout(_, wake)
                            | BlockReason::AwaitTimeout(_, wake),
                        ) => Some(wake),
                        _ => None,
                    })
                    .min();
                if let Some(wake) = next_wake {
                    {
                        self.virtual_now_ms = self.virtual_now_ms.max(wake);
                        self.check_timeout()?;
                        let now = self.virtual_now_ms;
                        self.wake_where(|reason| {
                            matches!(
                                reason,
                                BlockReason::Sleep(at)
                                    | BlockReason::RecvTimeout(_, at)
                                    | BlockReason::AwaitTimeout(_, at)
                                    if at <= now
                            )
                        });
                    }
                } else {
                    {
                        let blocked: Vec<String> = self
                            .tasks
                            .iter()
                            .enumerate()
                            .filter_map(|(index, task)| match task.state {
                                TaskState::Blocked(reason) => Some(format!(
                                    "task {index} (`{}`) blocked on {}",
                                    task.name,
                                    match reason {
                                        BlockReason::Await(id) => format!("await of task {id}"),
                                        BlockReason::Recv(_) => "channel recv".to_owned(),
                                        BlockReason::Send(_) => "channel send (full)".to_owned(),
                                        BlockReason::Sleep(_) => "sleep".to_owned(),
                                        BlockReason::RecvTimeout(..) => {
                                            "channel recv_timeout".to_owned()
                                        }
                                        BlockReason::AwaitTimeout(id, _) => {
                                            format!("await_timeout of task {id}")
                                        }
                                    }
                                )),
                                _ => None,
                            })
                            .collect();
                        return Err(self.error_code(
                            "NX0704",
                            format!(
                                "deadlock: no task can make progress ({})",
                                blocked.join("; ")
                            ),
                        ));
                    }
                }
            }
            let Some(current) = self.ready.pop_front() else {
                continue;
            };
            self.current = current;
            if self.tasks[current].cancel_requested && current != 0 {
                self.finish_task(current, TaskState::Cancelled);
                continue;
            }
            if let Some(value) = self.tasks[current].resume_push.take() {
                self.push(value);
            }
            match self.run_slice() {
                Ok(SliceOutcome::MainDone(code)) => return Ok(code),
                Ok(SliceOutcome::Suspended) => {
                    if matches!(self.tasks[current].state, TaskState::Ready) {
                        self.ready.push_back(current);
                    }
                }
                Err(err) => {
                    if let Some(code) = self.exit_code {
                        return Ok(code);
                    }
                    if current == 0 {
                        return Err(err);
                    }
                    // Task panic/error: stored for the awaiter (NX0702
                    // at the await point), other tasks keep running.
                    self.finish_task(current, TaskState::Panicked(err));
                }
            }
        }
    }

    #[allow(clippy::too_many_lines)]
    fn run_slice(&mut self) -> Result<SliceOutcome, RuntimeError> {
        // Clone the Rc so prepared operations can be borrowed while
        // handlers mutate the VM.
        let prepared = self.prepared.clone();
        let mut slice_instructions = 0u64;
        loop {
            let (function_index, pc) = {
                let frame = self
                    .frames()
                    .last()
                    .ok_or_else(|| self.error("no call frame"))?;
                (frame.function, frame.pc)
            };
            let decoded = prepared
                .functions
                .get(function_index)
                .and_then(|func| func.code.get(pc));
            // Charge the original instructions this operation
            // replaces (1 when unfused, which is always the case
            // under a debugger hook or a cpu instruction budget).
            let count = decoded.map_or(1, |decoded| u64::from(decoded.count));
            let previous_executed = self.executed;
            self.executed += count;
            slice_instructions += count;
            self.tasks[self.current].instructions += count;
            if let Some(budget) = self.module.resources.cpu_instructions {
                let used = self.tasks[self.current].instructions;
                if used > budget {
                    return Err(self.error_code(
                        "NX0701",
                        format!(
                            "resource limit exceeded: cpu instruction budget {budget} per task (task {} (`{}`) executed {used} instructions; declared in `resource` contract, enforced by the VM)",
                            self.current, self.tasks[self.current].name
                        ),
                    ));
                }
            }
            if self.executed > self.config.max_instructions {
                return Err(self.error(format!(
                    "instruction limit {} exceeded (possible infinite loop)",
                    self.config.max_instructions
                )));
            }
            if previous_executed / 1024 != self.executed / 1024 {
                self.check_timeout()?;
            }
            if slice_instructions >= TASK_QUANTUM && !self.ready.is_empty() {
                // Quantum expiry is a yield point (and a cancellation
                // observation point).
                if self.tasks[self.current].cancel_requested && self.current != 0 {
                    let current = self.current;
                    self.finish_task(current, TaskState::Cancelled);
                } else {
                    self.tasks[self.current].state = TaskState::Ready;
                }
                return Ok(SliceOutcome::Suspended);
            }
            let Some(decoded) = decoded else {
                return Err(self.error("program counter out of bounds"));
            };
            if self.debug_hook.is_some() {
                let (line, column) = self.module.functions[function_index]
                    .line_at(decoded.byte_pc)
                    .map_or((None, None), |(l, c)| (Some(l), Some(c)));
                let location = DebugLocation {
                    task: self.current,
                    depth: self.frames().len(),
                    function_index,
                    line,
                    column,
                };
                // Take the hook out so the inspector can borrow the
                // VM immutably while the hook runs.
                if let Some(hook) = self.debug_hook.take() {
                    let action = hook(&location, &|| self.debug_snapshot());
                    self.debug_hook = Some(hook);
                    if action == DebugAction::Abort {
                        return Err(self.error_code("NX0605", "execution aborted by debugger"));
                    }
                }
            }
            if let Some(frame) = self.frames_mut().last_mut() {
                frame.pc = pc + 1;
            }
            if let prepared::Op::Super(super_op) = &decoded.op {
                if let Some(outcome) = self.execute_super(super_op)? {
                    return Ok(outcome);
                }
                continue;
            }
            let prepared::Op::Instr(instr) = &decoded.op else {
                continue;
            };
            match *instr {
                Instruction::Const(index) => {
                    let value = self.constant_value(index)?;
                    if let Value::Str(text) = &value {
                        if self.accounted_consts.insert(index) {
                            self.account_heap(32 + text.len() as u64)?;
                        }
                    }
                    self.push(value);
                }
                Instruction::LoadLocal(local) => {
                    let value = self.load_local_value(local)?;
                    self.push(value);
                }
                Instruction::MoveLocal(local) => {
                    let cell = self.local_cell(local)?;
                    let value = cell.replace(Value::Unit);
                    self.push(value);
                }
                Instruction::StoreLocal(local) => {
                    let value = self.pop()?;
                    self.store_local_value(local, value)?;
                }
                Instruction::Pop => {
                    self.pop()?;
                }
                Instruction::Dup => {
                    let value = self
                        .frames()
                        .last()
                        .and_then(|frame| frame.stack.last().cloned())
                        .ok_or_else(|| self.error("operand stack underflow"))?;
                    self.push(value);
                }
                Instruction::DeepClone => {
                    let value = self.pop()?;
                    let cloned = deep_clone(&value, 0).map_err(|e| self.error(e))?;
                    self.account_heap(value_size(&cloned, 0))?;
                    self.push(cloned);
                }
                Instruction::LocalRef(local) => {
                    let cell = self.local_cell(local)?;
                    self.push(Value::Ref(cell));
                }
                Instruction::FieldRef(index) => {
                    let base = self.pop()?;
                    let field = self.field_cell(&base, index)?;
                    self.push(Value::Ref(field));
                }
                Instruction::GetField(index) => {
                    let base = self.pop()?;
                    let field = self.field_cell(&base, index)?;
                    let value = field.borrow().clone();
                    self.push(value);
                }
                Instruction::IndexRef => {
                    let index = self.pop()?;
                    let base = self.pop()?;
                    let element = self.element_cell(&base, &index)?;
                    self.push(Value::Ref(element));
                }
                Instruction::IndexValue | Instruction::IterElement => {
                    let index = self.pop()?;
                    let base = self.pop()?;
                    let value = self.index_value(&base, &index)?;
                    self.push(value);
                }
                Instruction::DerefRef => {
                    let value = self.pop()?;
                    let resolved = match &value {
                        Value::Ref(cell) => {
                            let inner = cell.borrow().clone();
                            if matches!(inner, Value::Ref(_)) {
                                inner
                            } else {
                                value.clone()
                            }
                        }
                        _ => return Err(self.error("dereference of a non-reference value")),
                    };
                    self.push(resolved);
                }
                Instruction::DowncastRef(variant) => {
                    let value = self.pop()?;
                    let actual = self.discriminant_of(&value)?;
                    if actual != u128::from(variant) {
                        return Err(self.error(format!(
                            "variant mismatch: expected variant {variant}, found {actual}"
                        )));
                    }
                    self.push(value);
                }
                Instruction::LoadRef => {
                    let value = self.pop()?;
                    match value {
                        Value::Ref(cell) => {
                            let inner = cell.borrow().clone();
                            self.push(inner);
                        }
                        _ => return Err(self.error("load through a non-reference value")),
                    }
                }
                Instruction::StoreRef => {
                    let value = self.pop()?;
                    let target = self.pop()?;
                    match target {
                        Value::Ref(cell) => *cell.borrow_mut() = value,
                        _ => return Err(self.error("store through a non-reference value")),
                    }
                }
                Instruction::Len => {
                    let value = self.pop()?;
                    let len = self.length_of(&value)?;
                    self.push(Value::UInt(len as u128));
                }
                Instruction::Discriminant => {
                    let value = self.pop()?;
                    let discr = self.discriminant_of(&value)?;
                    self.push(Value::UInt(discr));
                }
                Instruction::Binary(op, tag) => {
                    let rhs = self.pop()?;
                    let lhs = self.pop()?;
                    let value = self.binary_accounted(op, tag, &lhs, &rhs)?;
                    self.push(value);
                }
                Instruction::Unary(op, tag) => {
                    let operand = self.pop()?;
                    let value = self.unary(op, tag, &operand)?;
                    self.push(value);
                }
                Instruction::Cast(from, to) => {
                    let operand = self.pop()?;
                    let value = self.cast(from, to, &operand)?;
                    self.push(value);
                }
                Instruction::Jump(target) => self.set_pc(target)?,
                Instruction::JumpIfTrue(target) => {
                    if self.pop_bool()? {
                        self.set_pc(target)?;
                    }
                }
                Instruction::JumpIfFalse(target) => {
                    if !self.pop_bool()? {
                        self.set_pc(target)?;
                    }
                }
                Instruction::Call(function, arg_count) => {
                    self.push_call_frame(usize::from(function), usize::from(arg_count))?;
                }
                Instruction::CallIndirect(arg_count) => {
                    let args = self.pop_args(arg_count)?;
                    let callee = self.pop()?;
                    match callee {
                        Value::Fn(function) => self.push_frame(function as usize, args)?,
                        Value::Closure { func, env } => {
                            let mut full_args = Vec::with_capacity(args.len() + 1);
                            if let Some(env) = env {
                                full_args.push(Value::Ref(env));
                            }
                            full_args.extend(args);
                            self.push_frame(func as usize, full_args)?;
                        }
                        _ => return Err(self.error("call of a non-function value")),
                    }
                }
                Instruction::Return => {
                    let value = self.pop()?;
                    if let Some(outcome) = self.do_return(value) {
                        return Ok(outcome);
                    }
                }
                Instruction::MakeAggregate {
                    kind,
                    name_const,
                    variant,
                    count,
                } => {
                    let mut fields = Vec::with_capacity(usize::from(count));
                    for _ in 0..count {
                        fields.push(self.pop()?);
                    }
                    fields.reverse();
                    self.account_heap(64 + (fields.len() as u64) * 16)?;
                    let value = if kind == AggregateKind::Array {
                        Value::Array(Rc::new(RefCell::new(
                            fields.into_iter().map(cell).collect(),
                        )))
                    } else if kind == AggregateKind::Vector {
                        Value::Vector(Rc::new(RefCell::new(
                            fields.into_iter().map(cell).collect(),
                        )))
                    } else {
                        let name = match self.module.constants.get(name_const as usize) {
                            Some(Constant::Str(name)) => name.clone(),
                            _ => String::new(),
                        };
                        Value::Aggregate(Rc::new(RefCell::new(Aggregate {
                            name,
                            kind,
                            variant,
                            fields: fields.into_iter().map(cell).collect(),
                        })))
                    };
                    self.push(value);
                }
                Instruction::Print(tag) => {
                    let value = self.pop()?;
                    let _ = tag;
                    let text = format_value(&value, 0);
                    self.output.push_str(&text);
                    self.output.push('\n');
                }
                Instruction::Panic => {
                    let value = self.pop()?;
                    let message = format_value(&value, 0);
                    return Err(self.error(format!("panic: {message}")));
                }
                Instruction::Trap => {
                    return Err(self.error("unreachable code reached"));
                }
                Instruction::Spawn(function, arg_count) => {
                    let args = self.pop_args(arg_count)?;
                    let id = self.start_task(usize::from(function), args)?;
                    self.push(Value::Task(u32::try_from(id).unwrap_or(u32::MAX)));
                    // Spawn is a yield point: the child runs before the
                    // spawner continues (deterministic FIFO order).
                    self.tasks[self.current].state = TaskState::Ready;
                    return Ok(SliceOutcome::Suspended);
                }
                Instruction::Await => {
                    // Awaiting a lazy future starts it now: replace
                    // it with the task handle and re-execute this
                    // await, blocking on the new task.
                    if let Value::Future { .. } = self.deref_value(&self.peek()?)? {
                        let future = self.pop()?;
                        let Value::Future { func, args } = self.deref_value(&future)? else {
                            return Err(self.error("await of a non-future value"));
                        };
                        let id = self.start_task(func as usize, args)?;
                        self.push(Value::Task(u32::try_from(id).unwrap_or(u32::MAX)));
                        if let Some(frame) = self.frames_mut().last_mut() {
                            frame.pc = pc;
                        }
                        self.tasks[self.current].state = TaskState::Blocked(BlockReason::Await(id));
                        return Ok(SliceOutcome::Suspended);
                    }
                    let handle = self.peek()?;
                    let id = self.task_id_of(&handle)?;
                    match &self.tasks[id].state {
                        TaskState::Done(value) => {
                            let value = value.clone();
                            self.pop()?;
                            self.push(value);
                        }
                        TaskState::Panicked(err) => {
                            let (code, message) = (err.code, err.message.clone());
                            let name = self.tasks[id].name.clone();
                            return Err(self.error_code(
                                "NX0702",
                                format!("task {id} (`{name}`) panicked: [{code}] {message}"),
                            ));
                        }
                        TaskState::Cancelled => {
                            let name = self.tasks[id].name.clone();
                            return Err(self.error_code(
                                "NX0703",
                                format!("task {id} (`{name}`) was cancelled"),
                            ));
                        }
                        TaskState::Ready | TaskState::Blocked(_) => {
                            // Re-execute the await when woken; the
                            // handle stays on the operand stack.
                            if let Some(frame) = self.frames_mut().last_mut() {
                                frame.pc = pc;
                            }
                            self.tasks[self.current].state =
                                TaskState::Blocked(BlockReason::Await(id));
                            return Ok(SliceOutcome::Suspended);
                        }
                    }
                }
                Instruction::SleepMs => {
                    let value = self.pop()?;
                    let ms = match value {
                        Value::Int(v) => u64::try_from(v.max(0)).unwrap_or(0),
                        Value::UInt(v) => u64::try_from(v).unwrap_or(u64::MAX),
                        _ => return Err(self.error("sleep_ms expects an integer")),
                    };
                    let wake = self.virtual_now_ms.saturating_add(ms);
                    self.tasks[self.current].state = TaskState::Blocked(BlockReason::Sleep(wake));
                    self.tasks[self.current].resume_push = Some(Value::Unit);
                    return Ok(SliceOutcome::Suspended);
                }
                Instruction::YieldNow => {
                    self.tasks[self.current].state = TaskState::Ready;
                    self.tasks[self.current].resume_push = Some(Value::Unit);
                    return Ok(SliceOutcome::Suspended);
                }
                Instruction::ChannelNew | Instruction::ChannelBounded => {
                    let capacity = if *instr == Instruction::ChannelBounded {
                        let value = self.pop()?;
                        let cap = match value {
                            Value::Int(v) => usize::try_from(v.max(1)).unwrap_or(1),
                            Value::UInt(v) => usize::try_from(v.max(1)).unwrap_or(usize::MAX),
                            _ => return Err(self.error("channel capacity must be an integer")),
                        };
                        Some(cap)
                    } else {
                        None
                    };
                    self.account_heap(128)?;
                    let id = self.next_channel_id;
                    self.next_channel_id += 1;
                    self.push(Value::Channel(Rc::new(RefCell::new(ChannelState {
                        id,
                        queue: VecDeque::new(),
                        capacity,
                        closed: false,
                    }))));
                }
                Instruction::ChannelSend => {
                    // Stack: [..., channel_ref, value]; peek both so a
                    // blocked send can re-execute unchanged.
                    let frame = self
                        .frames()
                        .last()
                        .ok_or_else(|| self.error("no call frame"))?;
                    let value = frame
                        .stack
                        .last()
                        .cloned()
                        .ok_or_else(|| self.error("operand stack underflow"))?;
                    let channel_value = frame
                        .stack
                        .get(frame.stack.len().wrapping_sub(2))
                        .cloned()
                        .ok_or_else(|| self.error("operand stack underflow"))?;
                    let channel = self.channel_of(&channel_value)?;
                    let (channel_id, closed, full) = {
                        let state = channel.borrow();
                        (
                            state.id,
                            state.closed,
                            state.capacity.is_some_and(|cap| state.queue.len() >= cap),
                        )
                    };
                    if closed {
                        self.pop()?;
                        self.pop()?;
                        self.push(Value::Bool(false));
                    } else if full {
                        if let Some(frame) = self.frames_mut().last_mut() {
                            frame.pc = pc;
                        }
                        self.tasks[self.current].state =
                            TaskState::Blocked(BlockReason::Send(channel_id));
                        return Ok(SliceOutcome::Suspended);
                    } else {
                        self.pop()?;
                        self.pop()?;
                        channel.borrow_mut().queue.push_back(value);
                        self.push(Value::Bool(true));
                        self.wake_where(|reason| {
                            reason == BlockReason::Recv(channel_id)
                                || matches!(reason, BlockReason::RecvTimeout(id, _) if id == channel_id)
                        });
                    }
                }
                Instruction::ChannelRecv => {
                    let channel_value = self.peek()?;
                    let channel = self.channel_of(&channel_value)?;
                    let (channel_id, closed, next) = {
                        let mut state = channel.borrow_mut();
                        (state.id, state.closed, state.queue.pop_front())
                    };
                    match next {
                        Some(value) => {
                            self.pop()?;
                            self.push(value);
                            self.wake_where(|reason| reason == BlockReason::Send(channel_id));
                        }
                        None if closed => {
                            return Err(
                                self.error_code("NX0705", "recv on a closed, empty channel")
                            );
                        }
                        None => {
                            if let Some(frame) = self.frames_mut().last_mut() {
                                frame.pc = pc;
                            }
                            self.tasks[self.current].state =
                                TaskState::Blocked(BlockReason::Recv(channel_id));
                            return Ok(SliceOutcome::Suspended);
                        }
                    }
                }
                Instruction::ChannelClose => {
                    let channel_value = self.pop()?;
                    let channel = self.channel_of(&channel_value)?;
                    let channel_id = {
                        let mut state = channel.borrow_mut();
                        state.closed = true;
                        state.id
                    };
                    self.push(Value::Unit);
                    self.wake_where(|reason| {
                        reason == BlockReason::Recv(channel_id)
                            || reason == BlockReason::Send(channel_id)
                            || matches!(reason, BlockReason::RecvTimeout(id, _) if id == channel_id)
                    });
                }
                Instruction::ChannelClone => {
                    let channel_value = self.pop()?;
                    let channel = self.channel_of(&channel_value)?;
                    self.push(Value::Channel(channel));
                }
                Instruction::TaskCancel => {
                    let handle = self.pop()?;
                    let id = self.task_id_of(&handle)?;
                    let unfinished = matches!(
                        self.tasks[id].state,
                        TaskState::Ready | TaskState::Blocked(_)
                    );
                    if unfinished {
                        self.tasks[id].cancel_requested = true;
                        // Wake a blocked task so it observes the
                        // cancellation instead of sleeping on.
                        if matches!(self.tasks[id].state, TaskState::Blocked(_)) {
                            self.tasks[id].state = TaskState::Ready;
                            self.ready.push_back(id);
                        }
                    }
                    self.push(Value::Bool(unfinished));
                }
                Instruction::TaskIsDone => {
                    let handle = self.pop()?;
                    let id = self.task_id_of(&handle)?;
                    let done = matches!(
                        self.tasks[id].state,
                        TaskState::Done(_) | TaskState::Panicked(_) | TaskState::Cancelled
                    );
                    self.push(Value::Bool(done));
                }
                Instruction::ChannelTryRecv => {
                    let channel_value = self.pop()?;
                    let channel = self.channel_of(&channel_value)?;
                    let (channel_id, next) = {
                        let mut state = channel.borrow_mut();
                        (state.id, state.queue.pop_front())
                    };
                    match next {
                        Some(value) => {
                            self.push(make_some(value));
                            self.wake_where(|reason| reason == BlockReason::Send(channel_id));
                        }
                        None => self.push(make_none()),
                    }
                }
                Instruction::ChannelRecvTimeout => {
                    // Stack: [..., channel_ref, timeout_ms]; peek
                    // both so a blocked recv re-executes unchanged.
                    // The deadline is remembered on the task so
                    // wakeups do not restart the timeout.
                    let (channel_value, ms_value) = self.peek_pair()?;
                    let channel = self.channel_of(&channel_value)?;
                    let deadline = self.pending_deadline(&ms_value, "recv_timeout")?;
                    let (channel_id, closed, next) = {
                        let mut state = channel.borrow_mut();
                        (state.id, state.closed, state.queue.pop_front())
                    };
                    if let Some(value) = next {
                        self.tasks[self.current].pending_deadline = None;
                        self.pop()?;
                        self.pop()?;
                        self.push(make_some(value));
                        self.wake_where(|reason| reason == BlockReason::Send(channel_id));
                    } else if closed || self.virtual_now_ms >= deadline {
                        self.tasks[self.current].pending_deadline = None;
                        self.pop()?;
                        self.pop()?;
                        self.push(make_none());
                    } else {
                        if let Some(frame) = self.frames_mut().last_mut() {
                            frame.pc = pc;
                        }
                        self.tasks[self.current].state =
                            TaskState::Blocked(BlockReason::RecvTimeout(channel_id, deadline));
                        return Ok(SliceOutcome::Suspended);
                    }
                }
                Instruction::TaskAwaitTimeout => {
                    // Stack: [..., handle, timeout_ms]. On timeout
                    // the task is cancelled and the handle consumed
                    // (structured concurrency: no orphaned task).
                    let (handle, ms_value) = self.peek_pair()?;
                    let id = self.task_id_of(&handle)?;
                    let deadline = self.pending_deadline(&ms_value, "await_timeout")?;
                    match &self.tasks[id].state {
                        TaskState::Done(value) => {
                            let value = value.clone();
                            self.tasks[self.current].pending_deadline = None;
                            self.pop()?;
                            self.pop()?;
                            self.push(make_some(value));
                        }
                        TaskState::Panicked(err) => {
                            let (code, message) = (err.code, err.message.clone());
                            let name = self.tasks[id].name.clone();
                            return Err(self.error_code(
                                "NX0702",
                                format!("task {id} (`{name}`) panicked: [{code}] {message}"),
                            ));
                        }
                        TaskState::Cancelled => {
                            let name = self.tasks[id].name.clone();
                            return Err(self.error_code(
                                "NX0703",
                                format!("task {id} (`{name}`) was cancelled"),
                            ));
                        }
                        TaskState::Ready | TaskState::Blocked(_) => {
                            if self.virtual_now_ms >= deadline {
                                self.tasks[self.current].pending_deadline = None;
                                self.tasks[id].cancel_requested = true;
                                if matches!(self.tasks[id].state, TaskState::Blocked(_)) {
                                    self.tasks[id].state = TaskState::Ready;
                                    self.ready.push_back(id);
                                }
                                self.pop()?;
                                self.pop()?;
                                self.push(make_none());
                            } else {
                                if let Some(frame) = self.frames_mut().last_mut() {
                                    frame.pc = pc;
                                }
                                self.tasks[self.current].state =
                                    TaskState::Blocked(BlockReason::AwaitTimeout(id, deadline));
                                return Ok(SliceOutcome::Suspended);
                            }
                        }
                    }
                }
                Instruction::Intrinsic(id, arg_count) => {
                    let args = self.pop_args(arg_count)?;
                    let value = self.execute_intrinsic(id, &args)?;
                    self.account_heap(value_size(&value, 0))?;
                    self.push(value);
                }
                Instruction::MakeClosure {
                    func,
                    captures,
                    recursive,
                } => {
                    let mut fields = Vec::with_capacity(usize::from(captures));
                    for _ in 0..captures {
                        fields.push(self.pop()?);
                    }
                    fields.reverse();
                    self.account_heap(64 + (fields.len() as u64) * 16)?;
                    let env = cell(Value::Aggregate(Rc::new(RefCell::new(Aggregate {
                        name: String::new(),
                        kind: AggregateKind::Tuple,
                        variant: -1,
                        fields: fields.into_iter().map(cell).collect(),
                    }))));
                    let closure = Value::Closure {
                        func: u32::from(func),
                        env: Some(env.clone()),
                    };
                    if let Some(index) = recursive {
                        // Patch the self-capture slot with the closure
                        // itself. This creates an Rc cycle, so a
                        // recursive closure's environment is not
                        // reclaimed when it goes out of scope (known
                        // VM limitation; depth guards keep accounting
                        // and formatting finite).
                        let slot = match &*env.borrow() {
                            Value::Aggregate(agg) => {
                                agg.borrow().fields.get(usize::from(index)).cloned()
                            }
                            _ => None,
                        };
                        match slot {
                            Some(slot) => *slot.borrow_mut() = closure.clone(),
                            None => {
                                return Err(self.error("recursive capture index is out of range"));
                            }
                        }
                    }
                    self.push(closure);
                }
                Instruction::MakeDyn { vtable_const } => {
                    let data = self.pop()?;
                    let Some(Constant::VTable(entries)) =
                        self.module.constants.get(vtable_const as usize)
                    else {
                        return Err(self.error("MakeDyn constant is not a vtable"));
                    };
                    let entries = entries.clone();
                    let Value::Ref(data_cell) = data else {
                        return Err(self.error("trait object data is not a reference"));
                    };
                    self.push(Value::Dyn {
                        data: data_cell,
                        vtable: Rc::new(entries),
                    });
                }
                Instruction::MakeBoxDyn { vtable_const } => {
                    let value = self.pop()?;
                    let Some(Constant::VTable(entries)) =
                        self.module.constants.get(vtable_const as usize)
                    else {
                        return Err(self.error("MakeBoxDyn constant is not a vtable"));
                    };
                    let entries = entries.clone();
                    self.account_heap(64)?;
                    self.push(Value::Dyn {
                        data: cell(value),
                        vtable: Rc::new(entries),
                    });
                }
                Instruction::MakeFuture(function, arg_count) => {
                    // Capture arguments only; no task is created and
                    // the body does not run until await/spawn.
                    let args = self.pop_args(arg_count)?;
                    self.account_heap(64)?;
                    self.push(Value::Future {
                        func: u32::from(function),
                        args,
                    });
                }
                Instruction::FutureSpawn => {
                    let future = self.pop()?;
                    let Value::Future { func, args } = self.deref_value(&future)? else {
                        return Err(self.error("spawn() on a non-future value"));
                    };
                    let id = self.start_task(func as usize, args)?;
                    self.push(Value::Task(u32::try_from(id).unwrap_or(u32::MAX)));
                    self.tasks[self.current].state = TaskState::Ready;
                    return Ok(SliceOutcome::Suspended);
                }
                Instruction::CallVirtual { slot, argc } => {
                    let args = self.pop_args(argc)?;
                    let receiver = self.pop()?;
                    // Receiver may arrive behind a reference (e.g.
                    // stored in a struct field and borrowed).
                    let receiver = self.deref_value(&receiver)?;
                    match receiver {
                        Value::Dyn { data, vtable } => {
                            let function =
                                vtable.get(usize::from(slot)).copied().ok_or_else(|| {
                                    self.error(format!("vtable slot {slot} is out of range"))
                                })?;
                            let arity = self
                                .module
                                .functions
                                .get(function as usize)
                                .map(|f| f.arity);
                            if arity != Some(u16::from(argc) + 1) {
                                return Err(self.error(format!(
                                    "virtual call passes {} argument(s) but the method takes {}",
                                    argc,
                                    arity.map_or(0, |a| a.saturating_sub(1))
                                )));
                            }
                            let mut full_args = Vec::with_capacity(args.len() + 1);
                            full_args.push(Value::Ref(data));
                            full_args.extend(args);
                            self.push_frame(function as usize, full_args)?;
                        }
                        _ => {
                            return Err(self.error("virtual call on a non-trait-object value"));
                        }
                    }
                }
                Instruction::FnToClosure => {
                    let value = self.pop()?;
                    match value {
                        Value::Fn(func) => self.push(Value::Closure { func, env: None }),
                        _ => return Err(self.error("closure coercion of a non-function value")),
                    }
                }
                Instruction::VectorOp(op, arg_count) => {
                    let args = self.pop_args(arg_count)?;
                    let value = self.vector_op(op, &args)?;
                    self.push(value);
                }
            }
        }
    }

    /// Execute one fused superinstruction (see `prepared`).
    /// Returns `Some(outcome)` when the task/program finished
    /// through a fused return, `None` to keep dispatching.
    #[allow(clippy::too_many_lines)]
    fn execute_super(
        &mut self,
        super_op: &prepared::Super,
    ) -> Result<Option<SliceOutcome>, RuntimeError> {
        use prepared::{PendingReturn, Super};
        // After a store-form group, apply its optional trailing jump.
        macro_rules! finish_store {
            ($jump:expr) => {
                if let Some(target) = $jump {
                    self.set_pc(*target)?;
                }
            };
        }
        match super_op {
            Super::CopyLocal { src, dst, jump } => {
                let value = self.load_local_value(*src)?;
                self.store_local_value(*dst, value)?;
                finish_store!(jump);
            }
            Super::ConstStore { value, dst, jump } => {
                self.store_local_value(*dst, value.clone())?;
                finish_store!(jump);
            }
            Super::LocalConstBinaryStore {
                src,
                constant,
                op,
                tag,
                dst,
                jump,
            } => {
                let lhs = self.load_local_value(*src)?;
                let value = self.binary_accounted(*op, *tag, &lhs, constant)?;
                self.store_local_value(*dst, value)?;
                finish_store!(jump);
            }
            Super::LocalLocalBinaryStore {
                lhs,
                rhs,
                op,
                tag,
                dst,
                jump,
            } => {
                let lhs = self.load_local_value(*lhs)?;
                let rhs = self.load_local_value(*rhs)?;
                let value = self.binary_accounted(*op, *tag, &lhs, &rhs)?;
                self.store_local_value(*dst, value)?;
                finish_store!(jump);
            }
            Super::LocalConstBinary {
                src,
                constant,
                op,
                tag,
            } => {
                let lhs = self.load_local_value(*src)?;
                let value = self.binary_accounted(*op, *tag, &lhs, constant)?;
                self.push(value);
            }
            Super::LocalLocalBinary { lhs, rhs, op, tag } => {
                let lhs = self.load_local_value(*lhs)?;
                let rhs = self.load_local_value(*rhs)?;
                let value = self.binary_accounted(*op, *tag, &lhs, &rhs)?;
                self.push(value);
            }
            Super::BinaryStore { op, tag, dst, jump } => {
                let rhs = self.pop()?;
                let lhs = self.pop()?;
                let value = self.binary_accounted(*op, *tag, &lhs, &rhs)?;
                self.store_local_value(*dst, value)?;
                finish_store!(jump);
            }
            Super::CallStore {
                function,
                argc,
                dst,
                jump,
            } => {
                self.set_pending_return(PendingReturn::Store {
                    dst: *dst,
                    jump: *jump,
                })?;
                self.push_call_frame(usize::from(*function), usize::from(*argc))?;
            }
            Super::LoadCallStore {
                src,
                function,
                dst,
                jump,
            } => {
                let arg = self.load_local_value(*src)?;
                self.set_pending_return(PendingReturn::Store {
                    dst: *dst,
                    jump: *jump,
                })?;
                self.push(arg);
                self.push_call_frame(usize::from(*function), 1)?;
            }
            Super::ReturnLocal {
                src,
                dst,
                return_place,
            } => {
                let value = self.load_local_value(*src)?;
                return Ok(self.return_storing(value, *dst, *return_place));
            }
            Super::ReturnConst {
                value,
                dst,
                return_place,
            } => {
                return Ok(self.return_storing(value.clone(), *dst, *return_place));
            }
            Super::LocalLocalBinaryReturn {
                lhs,
                rhs,
                op,
                tag,
                dst,
                return_place,
            } => {
                let lhs = self.load_local_value(*lhs)?;
                let rhs = self.load_local_value(*rhs)?;
                let value = self.binary_accounted(*op, *tag, &lhs, &rhs)?;
                return Ok(self.return_storing(value, *dst, *return_place));
            }
            Super::LocalConstBinaryReturn {
                src,
                constant,
                op,
                tag,
                dst,
                return_place,
            } => {
                let lhs = self.load_local_value(*src)?;
                let value = self.binary_accounted(*op, *tag, &lhs, constant)?;
                return Ok(self.return_storing(value, *dst, *return_place));
            }
            Super::BinaryReturn {
                op,
                tag,
                dst,
                return_place,
            } => {
                let rhs = self.pop()?;
                let lhs = self.pop()?;
                let value = self.binary_accounted(*op, *tag, &lhs, &rhs)?;
                return Ok(self.return_storing(value, *dst, *return_place));
            }
            Super::CallReturn {
                function,
                argc,
                dst,
                return_place,
            } => {
                self.set_pending_return(PendingReturn::Return {
                    dst: *dst,
                    return_place: *return_place,
                })?;
                self.push_call_frame(usize::from(*function), usize::from(*argc))?;
            }
            Super::LoadCallReturn {
                src,
                function,
                dst,
                return_place,
            } => {
                let arg = self.load_local_value(*src)?;
                self.set_pending_return(PendingReturn::Return {
                    dst: *dst,
                    return_place: *return_place,
                })?;
                self.push(arg);
                self.push_call_frame(usize::from(*function), 1)?;
            }
            Super::BranchLocalEqConst {
                src,
                constant,
                eq_target,
                ne_target,
            } => {
                let value = self.load_local_value(*src)?;
                let equal = match (&value, constant) {
                    (Value::Bool(a), Value::Bool(b)) => a == b,
                    _ => return Err(self.error("boolean operation on non-boolean values")),
                };
                self.set_pc(if equal { *eq_target } else { *ne_target })?;
            }
            Super::BranchLocalConst {
                src,
                constant,
                op,
                tag,
                target,
                jump_if_true,
            } => {
                let lhs = self.load_local_value(*src)?;
                let value = self.binary_accounted(*op, *tag, &lhs, constant)?;
                let condition = match value {
                    Value::Bool(value) => value,
                    Value::Int(value) => value != 0,
                    Value::UInt(value) => value != 0,
                    _ => return Err(self.error("branch condition is not a boolean")),
                };
                if condition == *jump_if_true {
                    self.set_pc(*target)?;
                }
            }
        }
        Ok(None)
    }

    /// Record how the current frame wants a fused call's result
    /// delivered. The frame's pc already points past the fused
    /// group, so the store/jump/return tail runs exactly once, when
    /// the callee returns.
    fn set_pending_return(&mut self, pending: prepared::PendingReturn) -> Result<(), RuntimeError> {
        if self.frames().is_empty() {
            return Err(self.error("no call frame"));
        }
        if let Some(frame) = self.frames_mut().last_mut() {
            frame.pending_return = Some(pending);
        }
        Ok(())
    }

    /// `binary` plus the string-result heap accounting the plain
    /// `Binary` instruction performs.
    fn binary_accounted(
        &mut self,
        op: BinOp,
        tag: TypeTag,
        lhs: &Value,
        rhs: &Value,
    ) -> Result<Value, RuntimeError> {
        let value = match self.binary_fast(op, tag, lhs, rhs) {
            Some(result) => result?,
            None => self.binary(op, tag, lhs, rhs)?,
        };
        if let Value::Str(text) = &value {
            self.account_heap(32 + text.len() as u64)?;
        }
        Ok(value)
    }

    /// Fast path for integer binary operations whose operands fit
    /// in 64 bits: computed in `i64`/`u64` instead of `i128`/`u128`,
    /// with the same checked-overflow, division-by-zero, shift and
    /// result-range semantics as `binary_int`. Returns `None` when
    /// the generic path must decide (wider types, operands outside
    /// 64 bits, or non-integer values).
    #[allow(clippy::too_many_lines)]
    fn binary_fast(
        &self,
        op: BinOp,
        tag: TypeTag,
        lhs: &Value,
        rhs: &Value,
    ) -> Option<Result<Value, RuntimeError>> {
        let TypeTag::Int(int) = tag else {
            return None;
        };
        if int.bits() > 64 {
            return None;
        }
        if int.is_signed() {
            let (Value::Int(a), Value::Int(b)) = (lhs, rhs) else {
                return None;
            };
            let (Ok(a), Ok(b)) = (i64::try_from(*a), i64::try_from(*b)) else {
                return None;
            };
            let result = match op {
                BinOp::Add => a.checked_add(b),
                BinOp::Sub => a.checked_sub(b),
                BinOp::Mul => a.checked_mul(b),
                BinOp::Div => {
                    if b == 0 {
                        return Some(Err(self.error("division by zero")));
                    }
                    a.checked_div(b)
                }
                BinOp::Rem => {
                    if b == 0 {
                        return Some(Err(self.error("division by zero")));
                    }
                    a.checked_rem(b)
                }
                BinOp::Eq => return Some(Ok(Value::Bool(a == b))),
                BinOp::NotEq => return Some(Ok(Value::Bool(a != b))),
                BinOp::Lt => return Some(Ok(Value::Bool(a < b))),
                BinOp::LtEq => return Some(Ok(Value::Bool(a <= b))),
                BinOp::Gt => return Some(Ok(Value::Bool(a > b))),
                BinOp::GtEq => return Some(Ok(Value::Bool(a >= b))),
                BinOp::BitAnd => Some(a & b),
                BinOp::BitOr => Some(a | b),
                BinOp::BitXor => Some(a ^ b),
                BinOp::Shl | BinOp::Shr => {
                    let Ok(shift) = u32::try_from(b) else {
                        return Some(Err(self.error("shift overflow")));
                    };
                    if shift >= int.bits() {
                        return Some(Err(self.error("shift overflow")));
                    }
                    if op == BinOp::Shl {
                        // Wide shift then range-check, matching the
                        // generic path: an i64 shift would wrap bits
                        // the generic path reports as overflow.
                        return Some(
                            check_signed_range(int, i128::from(a) << shift)
                                .map(Value::Int)
                                .ok_or_else(|| self.error("integer overflow")),
                        );
                    }
                    Some(a >> shift)
                }
            };
            Some(match result {
                Some(value) => check_signed_range(int, i128::from(value))
                    .map(Value::Int)
                    .ok_or_else(|| self.error("integer overflow")),
                None => Err(self.error("integer overflow")),
            })
        } else {
            let (Value::UInt(a), Value::UInt(b)) = (lhs, rhs) else {
                return None;
            };
            let (Ok(a), Ok(b)) = (u64::try_from(*a), u64::try_from(*b)) else {
                return None;
            };
            let result = match op {
                BinOp::Add => a.checked_add(b),
                BinOp::Sub => a.checked_sub(b),
                BinOp::Mul => a.checked_mul(b),
                BinOp::Div => {
                    if b == 0 {
                        return Some(Err(self.error("division by zero")));
                    }
                    a.checked_div(b)
                }
                BinOp::Rem => {
                    if b == 0 {
                        return Some(Err(self.error("division by zero")));
                    }
                    a.checked_rem(b)
                }
                BinOp::Eq => return Some(Ok(Value::Bool(a == b))),
                BinOp::NotEq => return Some(Ok(Value::Bool(a != b))),
                BinOp::Lt => return Some(Ok(Value::Bool(a < b))),
                BinOp::LtEq => return Some(Ok(Value::Bool(a <= b))),
                BinOp::Gt => return Some(Ok(Value::Bool(a > b))),
                BinOp::GtEq => return Some(Ok(Value::Bool(a >= b))),
                BinOp::BitAnd => Some(a & b),
                BinOp::BitOr => Some(a | b),
                BinOp::BitXor => Some(a ^ b),
                BinOp::Shl | BinOp::Shr => {
                    let Ok(shift) = u32::try_from(b) else {
                        return Some(Err(self.error("shift overflow")));
                    };
                    if shift >= int.bits() {
                        return Some(Err(self.error("shift overflow")));
                    }
                    if op == BinOp::Shl {
                        return Some(
                            check_unsigned_range(int, u128::from(a) << shift)
                                .map(Value::UInt)
                                .ok_or_else(|| self.error("integer overflow")),
                        );
                    }
                    Some(a >> shift)
                }
            };
            Some(match result {
                Some(value) => check_unsigned_range(int, u128::from(value))
                    .map(Value::UInt)
                    .ok_or_else(|| self.error("integer overflow")),
                None => Err(self.error("integer overflow")),
            })
        }
    }

    /// Generic `Vector<T>` operation (v0.4): element type erased.
    /// The first argument is a reference to the vector.
    fn vector_op(&self, op: VecOp, args: &[Value]) -> Result<Value, RuntimeError> {
        let Some(Value::Vector(items)) =
            args.first().map(|arg| self.deref_value(arg)).transpose()?
        else {
            return Err(self.error("vector operation on a non-vector value"));
        };
        match op {
            VecOp::Len => Ok(Value::Int(
                i128::try_from(items.borrow().len()).unwrap_or(i128::MAX),
            )),
            VecOp::Push => {
                let value = args
                    .get(1)
                    .cloned()
                    .ok_or_else(|| self.error("vector push is missing its value"))?;
                items.borrow_mut().push(cell(value));
                Ok(Value::Unit)
            }
            VecOp::Pop => {
                let popped = items.borrow_mut().pop();
                match popped {
                    Some(element) => Ok(element.replace(Value::Unit)),
                    None => Err(self.error("pop from an empty vector")),
                }
            }
            VecOp::Set => {
                let index = self.index_usize(
                    args.get(1)
                        .ok_or_else(|| self.error("vector set is missing its index"))?,
                )?;
                let value = args
                    .get(2)
                    .cloned()
                    .ok_or_else(|| self.error("vector set is missing its value"))?;
                let element = items
                    .borrow()
                    .get(index)
                    .cloned()
                    .ok_or_else(|| self.error(format!("index out of bounds: index {index}")))?;
                *element.borrow_mut() = value;
                Ok(Value::Unit)
            }
            VecOp::Swap => {
                let i = self.index_usize(
                    args.get(1)
                        .ok_or_else(|| self.error("vector swap is missing its first index"))?,
                )?;
                let j = self.index_usize(
                    args.get(2)
                        .ok_or_else(|| self.error("vector swap is missing its second index"))?,
                )?;
                let mut items = items.borrow_mut();
                if i >= items.len() || j >= items.len() {
                    return Err(self.error(format!(
                        "index out of bounds: swap {i} and {j}, length {}",
                        items.len()
                    )));
                }
                items.swap(i, j);
                Ok(Value::Unit)
            }
        }
    }

    fn channel_of(&self, value: &Value) -> Result<Rc<RefCell<ChannelState>>, RuntimeError> {
        match self.deref_value(value)? {
            Value::Channel(channel) => Ok(channel),
            _ => Err(self.error("operation on a non-channel value")),
        }
    }

    /// Create a scheduler task for `function` with `args`, queue it
    /// ready, and return its id. Shared by `Spawn`, `FutureSpawn`
    /// and awaiting a lazy future.
    fn start_task(&mut self, function: usize, args: Vec<Value>) -> Result<usize, RuntimeError> {
        let frame = self.make_frame(function, args)?;
        self.account_heap(1024)?;
        let name = self.module.functions[function].name.clone();
        let id = self.tasks.len();
        self.tasks.push(Task {
            frames: vec![frame],
            state: TaskState::Ready,
            cancel_requested: false,
            resume_push: None,
            pending_deadline: None,
            name,
            instructions: 0,
        });
        self.ready.push_back(id);
        Ok(id)
    }

    fn task_id_of(&self, value: &Value) -> Result<usize, RuntimeError> {
        match self.deref_value(value)? {
            Value::Task(id) => {
                let id = id as usize;
                if id < self.tasks.len() {
                    Ok(id)
                } else {
                    Err(self.error(format!("unknown task handle {id}")))
                }
            }
            _ => Err(self.error("operation on a non-task value")),
        }
    }

    fn set_pc(&mut self, target: u32) -> Result<(), RuntimeError> {
        let Some(frame) = self.frames_mut().last_mut() else {
            return Err(self.error("no call frame"));
        };
        frame.pc = target as usize;
        Ok(())
    }

    fn pop_bool(&mut self) -> Result<bool, RuntimeError> {
        match self.pop()? {
            Value::Bool(value) => Ok(value),
            Value::Int(value) => Ok(value != 0),
            Value::UInt(value) => Ok(value != 0),
            _ => Err(self.error("branch condition is not a boolean")),
        }
    }

    fn pop_args(&mut self, arg_count: u8) -> Result<Vec<Value>, RuntimeError> {
        let mut args = Vec::with_capacity(usize::from(arg_count));
        for _ in 0..arg_count {
            args.push(self.pop()?);
        }
        args.reverse();
        Ok(args)
    }

    fn local_cell(&self, local: u16) -> Result<Cell, RuntimeError> {
        self.frames()
            .last()
            .and_then(|frame| frame.locals.get(usize::from(local)).cloned())
            .ok_or_else(|| self.error(format!("local index {local} is out of range")))
    }

    fn constant_value(&self, index: u32) -> Result<Value, RuntimeError> {
        // Constants were materialized once when the module was
        // prepared; executing `Const` clones the prepared value.
        match self.prepared.constants.get(index as usize) {
            Some(Some(value)) => Ok(value.clone()),
            Some(None) => Err(self.error("vtable constant cannot be loaded as a value")),
            None => Err(self.error(format!("constant index {index} is out of range"))),
        }
    }

    /// Resolve references until an aggregate/array/string is found.
    fn deref_value(&self, value: &Value) -> Result<Value, RuntimeError> {
        let mut current = value.clone();
        for _ in 0..64 {
            match current {
                Value::Ref(cell) => current = cell.borrow().clone(),
                other => return Ok(other),
            }
        }
        Err(self.error("reference chain is too deep"))
    }

    fn field_cell(&self, base: &Value, index: u16) -> Result<Cell, RuntimeError> {
        match self.deref_value(base)? {
            Value::Aggregate(agg) => agg
                .borrow()
                .fields
                .get(usize::from(index))
                .cloned()
                .ok_or_else(|| self.error(format!("field index {index} is out of range"))),
            _ => Err(self.error("field access on a non-aggregate value")),
        }
    }

    fn index_usize(&self, index: &Value) -> Result<usize, RuntimeError> {
        match index {
            Value::UInt(value) => {
                usize::try_from(*value).map_err(|_| self.error("index is too large"))
            }
            Value::Int(value) if *value >= 0 => {
                usize::try_from(*value).map_err(|_| self.error("index is too large"))
            }
            _ => Err(self.error("index is not a non-negative integer")),
        }
    }

    fn element_cell(&self, base: &Value, index: &Value) -> Result<Cell, RuntimeError> {
        let index = self.index_usize(index)?;
        match self.deref_value(base)? {
            Value::Array(items) | Value::Vector(items) => {
                let items = items.borrow();
                items.get(index).cloned().ok_or_else(|| {
                    self.error(format!(
                        "index out of bounds: index {index}, length {}",
                        items.len()
                    ))
                })
            }
            _ => Err(self.error("indexing a non-array value")),
        }
    }

    fn index_value(&self, base: &Value, index: &Value) -> Result<Value, RuntimeError> {
        let index = self.index_usize(index)?;
        match self.deref_value(base)? {
            Value::Array(items) | Value::Vector(items) => {
                let items = items.borrow();
                items
                    .get(index)
                    .map(|item| item.borrow().clone())
                    .ok_or_else(|| {
                        self.error(format!(
                            "index out of bounds: index {index}, length {}",
                            items.len()
                        ))
                    })
            }
            Value::Str(text) => text.chars().nth(index).map(Value::Char).ok_or_else(|| {
                self.error(format!(
                    "index out of bounds: index {index}, length {}",
                    text.chars().count()
                ))
            }),
            _ => Err(self.error("indexing a non-indexable value")),
        }
    }

    fn length_of(&self, value: &Value) -> Result<usize, RuntimeError> {
        match self.deref_value(value)? {
            Value::Array(items) | Value::Vector(items) => Ok(items.borrow().len()),
            Value::Str(text) => Ok(text.chars().count()),
            _ => Err(self.error("length of a non-collection value")),
        }
    }

    fn discriminant_of(&self, value: &Value) -> Result<u128, RuntimeError> {
        match self.deref_value(value)? {
            Value::Aggregate(agg) => Ok(u128::try_from(agg.borrow().variant.max(0)).unwrap_or(0)),
            Value::Bool(value) => Ok(u128::from(value)),
            _ => Err(self.error("discriminant of a non-enum value")),
        }
    }

    fn binary(
        &self,
        op: BinOp,
        tag: TypeTag,
        lhs: &Value,
        rhs: &Value,
    ) -> Result<Value, RuntimeError> {
        match tag {
            TypeTag::Int(int) => self.binary_int(op, int, lhs, rhs),
            TypeTag::Float(float) => Ok(binary_float(op, float, lhs, rhs)),
            TypeTag::Bool => match (lhs, rhs) {
                (Value::Bool(a), Value::Bool(b)) => Ok(Value::Bool(match op {
                    BinOp::Eq => a == b,
                    BinOp::NotEq => a != b,
                    BinOp::BitAnd => *a && *b,
                    BinOp::BitOr => *a || *b,
                    BinOp::BitXor => *a ^ *b,
                    _ => return Err(self.error("invalid boolean operation")),
                })),
                _ => Err(self.error("boolean operation on non-boolean values")),
            },
            TypeTag::Char => match (lhs, rhs) {
                (Value::Char(a), Value::Char(b)) => Ok(Value::Bool(compare(op, a, b))),
                _ => Err(self.error("char operation on non-char values")),
            },
            TypeTag::Str => match (lhs, rhs) {
                (Value::Str(a), Value::Str(b)) => Ok(match op {
                    BinOp::Add => Value::Str(Rc::from(format!("{a}{b}").as_str())),
                    _ => Value::Bool(compare(op, a.as_ref(), b.as_ref())),
                }),
                _ => Err(self.error("string operation on non-string values")),
            },
            TypeTag::Unit | TypeTag::Other => match op {
                BinOp::Eq => Ok(Value::Bool(values_equal(lhs, rhs, 0))),
                BinOp::NotEq => Ok(Value::Bool(!values_equal(lhs, rhs, 0))),
                _ => Err(self.error("operation is not supported for this type on the VM")),
            },
        }
    }

    fn binary_int(
        &self,
        op: BinOp,
        int: IntTy,
        lhs: &Value,
        rhs: &Value,
    ) -> Result<Value, RuntimeError> {
        if int.is_signed() {
            let a = as_i128(lhs).ok_or_else(|| self.error("integer operation on non-integer"))?;
            let b = as_i128(rhs).ok_or_else(|| self.error("integer operation on non-integer"))?;
            let result = match op {
                BinOp::Add => a.checked_add(b),
                BinOp::Sub => a.checked_sub(b),
                BinOp::Mul => a.checked_mul(b),
                BinOp::Div => {
                    if b == 0 {
                        return Err(self.error("division by zero"));
                    }
                    a.checked_div(b)
                }
                BinOp::Rem => {
                    if b == 0 {
                        return Err(self.error("division by zero"));
                    }
                    a.checked_rem(b)
                }
                BinOp::Eq => return Ok(Value::Bool(a == b)),
                BinOp::NotEq => return Ok(Value::Bool(a != b)),
                BinOp::Lt => return Ok(Value::Bool(a < b)),
                BinOp::LtEq => return Ok(Value::Bool(a <= b)),
                BinOp::Gt => return Ok(Value::Bool(a > b)),
                BinOp::GtEq => return Ok(Value::Bool(a >= b)),
                BinOp::BitAnd => Some(a & b),
                BinOp::BitOr => Some(a | b),
                BinOp::BitXor => Some(a ^ b),
                BinOp::Shl | BinOp::Shr => {
                    let shift = u32::try_from(b)
                        .ok()
                        .filter(|s| *s < int.bits())
                        .ok_or_else(|| self.error("shift overflow"))?;
                    Some(if op == BinOp::Shl {
                        a << shift
                    } else {
                        a >> shift
                    })
                }
            };
            let value = result.ok_or_else(|| self.error("integer overflow"))?;
            check_signed_range(int, value)
                .map(Value::Int)
                .ok_or_else(|| self.error("integer overflow"))
        } else {
            let a = as_u128(lhs).ok_or_else(|| self.error("integer operation on non-integer"))?;
            let b = as_u128(rhs).ok_or_else(|| self.error("integer operation on non-integer"))?;
            let result = match op {
                BinOp::Add => a.checked_add(b),
                BinOp::Sub => a.checked_sub(b),
                BinOp::Mul => a.checked_mul(b),
                BinOp::Div => {
                    if b == 0 {
                        return Err(self.error("division by zero"));
                    }
                    a.checked_div(b)
                }
                BinOp::Rem => {
                    if b == 0 {
                        return Err(self.error("division by zero"));
                    }
                    a.checked_rem(b)
                }
                BinOp::Eq => return Ok(Value::Bool(a == b)),
                BinOp::NotEq => return Ok(Value::Bool(a != b)),
                BinOp::Lt => return Ok(Value::Bool(a < b)),
                BinOp::LtEq => return Ok(Value::Bool(a <= b)),
                BinOp::Gt => return Ok(Value::Bool(a > b)),
                BinOp::GtEq => return Ok(Value::Bool(a >= b)),
                BinOp::BitAnd => Some(a & b),
                BinOp::BitOr => Some(a | b),
                BinOp::BitXor => Some(a ^ b),
                BinOp::Shl | BinOp::Shr => {
                    let shift = u32::try_from(b)
                        .ok()
                        .filter(|s| *s < int.bits())
                        .ok_or_else(|| self.error("shift overflow"))?;
                    Some(if op == BinOp::Shl {
                        a << shift
                    } else {
                        a >> shift
                    })
                }
            };
            let value = result.ok_or_else(|| self.error("integer overflow"))?;
            check_unsigned_range(int, value)
                .map(Value::UInt)
                .ok_or_else(|| self.error("integer overflow"))
        }
    }

    fn unary(&self, op: UnOp, tag: TypeTag, operand: &Value) -> Result<Value, RuntimeError> {
        match (op, tag) {
            (UnOp::Not, TypeTag::Bool) => match operand {
                Value::Bool(value) => Ok(Value::Bool(!value)),
                _ => Err(self.error("`!` on a non-boolean value")),
            },
            (UnOp::Neg, TypeTag::Float(_)) => match operand {
                Value::Float(value) => Ok(Value::Float(-value)),
                _ => Err(self.error("negation of a non-float value")),
            },
            (UnOp::Neg, TypeTag::Int(int)) => {
                let value =
                    as_i128(operand).ok_or_else(|| self.error("negation of a non-integer"))?;
                let negated = value
                    .checked_neg()
                    .ok_or_else(|| self.error("integer overflow"))?;
                if int.is_signed() {
                    check_signed_range(int, negated)
                        .map(Value::Int)
                        .ok_or_else(|| self.error("integer overflow"))
                } else if negated == 0 {
                    Ok(Value::UInt(0))
                } else {
                    Err(self.error("integer overflow"))
                }
            }
            (UnOp::BitNot, TypeTag::Int(int)) => {
                if int.is_signed() {
                    let value = as_i128(operand)
                        .ok_or_else(|| self.error("bitwise not on a non-integer"))?;
                    check_signed_range(int, !value)
                        .map(Value::Int)
                        .ok_or_else(|| self.error("integer overflow"))
                } else {
                    let value = as_u128(operand)
                        .ok_or_else(|| self.error("bitwise not on a non-integer"))?;
                    let mask = if int.bits() >= 128 {
                        u128::MAX
                    } else {
                        (1u128 << int.bits()) - 1
                    };
                    Ok(Value::UInt(!value & mask))
                }
            }
            _ => Err(self.error("unary operation is not supported for this type on the VM")),
        }
    }

    // `as` casts wrap/truncate/saturate by definition.
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        clippy::cast_precision_loss
    )]
    fn cast(&self, _from: TypeTag, to: TypeTag, operand: &Value) -> Result<Value, RuntimeError> {
        match to {
            TypeTag::Int(int) => {
                if int.is_signed() {
                    let value = match operand {
                        Value::Float(v) => *v as i128,
                        Value::Char(c) => i128::from(*c as u32),
                        Value::Bool(b) => i128::from(*b),
                        _ => as_i128(operand)
                            .ok_or_else(|| self.error("cast of a non-numeric value"))?,
                    };
                    // `as` casts wrap/truncate to the target width.
                    Ok(Value::Int(wrap_signed(int, value)))
                } else {
                    let value = match operand {
                        Value::Float(v) => *v as u128,
                        Value::Char(c) => u128::from(*c as u32),
                        Value::Bool(b) => u128::from(*b),
                        _ => as_u128(operand)
                            .ok_or_else(|| self.error("cast of a non-numeric value"))?,
                    };
                    Ok(Value::UInt(wrap_unsigned(int, value)))
                }
            }
            TypeTag::Float(float) => {
                let value = match operand {
                    Value::Float(v) => *v,
                    Value::Int(v) => *v as f64,
                    Value::UInt(v) => *v as f64,
                    Value::Char(c) => f64::from(*c as u32),
                    _ => return Err(self.error("cast of a non-numeric value")),
                };
                Ok(Value::Float(match float {
                    FloatTy::F32 => f64::from(value as f32),
                    FloatTy::F64 => value,
                }))
            }
            TypeTag::Char => {
                let value = as_u128(operand)
                    .and_then(|v| u32::try_from(v).ok())
                    .and_then(char::from_u32)
                    .ok_or_else(|| self.error("cast to char is not a valid Unicode scalar"))?;
                Ok(Value::Char(value))
            }
            TypeTag::Bool => match operand {
                Value::Bool(v) => Ok(Value::Bool(*v)),
                Value::Int(v) => Ok(Value::Bool(*v != 0)),
                Value::UInt(v) => Ok(Value::Bool(*v != 0)),
                _ => Err(self.error("cast to bool of a non-numeric value")),
            },
            _ => Err(self.error("cast is not supported for this type on the VM")),
        }
    }
}

// ---------------------------------------------------------------------------
// Intrinsics (Milestone 9): the Rust implementation behind
// `Instruction::Intrinsic`. Semantics must match the C runtime
// (`runtime/native/nexa_runtime.c`) exactly; the differential tests in
// the driver crate compare the two targets.
// ---------------------------------------------------------------------------

fn make_variant(name: &str, variant: i32, fields: Vec<Value>) -> Value {
    Value::Aggregate(Rc::new(RefCell::new(Aggregate {
        name: name.to_owned(),
        kind: AggregateKind::Variant,
        variant,
        fields: fields.into_iter().map(cell).collect(),
    })))
}

/// Timeout argument in milliseconds; negative values behave as
/// zero, matching `sleep_ms`.
fn timeout_ms(value: &Value) -> Option<u64> {
    match value {
        Value::Int(v) => Some(u64::try_from((*v).max(0)).unwrap_or(0)),
        Value::UInt(v) => Some(u64::try_from(*v).unwrap_or(u64::MAX)),
        _ => None,
    }
}

fn make_some(value: Value) -> Value {
    make_variant("Option", 0, vec![value])
}

fn make_none() -> Value {
    make_variant("Option", 1, Vec::new())
}

fn make_ok(value: Value) -> Value {
    make_variant("Result", 0, vec![value])
}

fn make_err(message: &str) -> Value {
    make_variant("Result", 1, vec![Value::Str(Rc::from(message))])
}

fn make_string(value: &str) -> Value {
    Value::Str(Rc::from(value))
}

impl Vm<'_, '_> {
    fn intrinsic_str(&self, value: &Value) -> Result<String, RuntimeError> {
        match self.deref_value(value)? {
            Value::Str(text) => Ok(text.to_string()),
            _ => Err(self.error("intrinsic expected a String argument")),
        }
    }

    fn intrinsic_i64(&self, value: &Value) -> Result<i64, RuntimeError> {
        match self.deref_value(value)? {
            Value::Int(v) => i64::try_from(v).map_err(|_| self.error("integer out of i64 range")),
            Value::UInt(v) => i64::try_from(v).map_err(|_| self.error("integer out of i64 range")),
            _ => Err(self.error("intrinsic expected an i64 argument")),
        }
    }

    fn intrinsic_f64(&self, value: &Value) -> Result<f64, RuntimeError> {
        match self.deref_value(value)? {
            Value::Float(v) => Ok(v),
            _ => Err(self.error("intrinsic expected an f64 argument")),
        }
    }

    fn intrinsic_vector(&self, value: &Value) -> Result<Rc<RefCell<Vec<Cell>>>, RuntimeError> {
        match self.deref_value(value)? {
            Value::Vector(items) | Value::Array(items) => Ok(items),
            _ => Err(self.error("intrinsic expected a Vector argument")),
        }
    }

    /// A `&Vector<String>` argument as owned strings (db
    /// parameters, process argv).
    fn intrinsic_str_vec(&self, value: &Value) -> Result<Vec<String>, RuntimeError> {
        let items = self.intrinsic_vector(value)?;
        let mut values = Vec::new();
        for item in items.borrow().iter() {
            values.push(self.intrinsic_str(&item.borrow())?);
        }
        Ok(values)
    }

    fn tcp_handle(&mut self) -> i64 {
        let handle = self.next_tcp_handle;
        self.next_tcp_handle += 1;
        handle
    }

    #[allow(clippy::too_many_lines)]
    fn execute_intrinsic(&mut self, id: u16, args: &[Value]) -> Result<Value, RuntimeError> {
        let intrinsic = nexa_semantic::intrinsics::INTRINSICS
            .get(usize::from(id))
            .ok_or_else(|| self.error(format!("unknown intrinsic id {id}")))?;
        let arg = |index: usize| -> Result<&Value, RuntimeError> {
            args.get(index)
                .ok_or_else(|| self.error("intrinsic argument missing"))
        };
        // Browser stubs (NEXA Studio): no filesystem, no sockets, no
        // wall clock on wasm32-unknown-unknown. Fail clearly through
        // the intrinsic's normal error channel instead of panicking
        // in std or silently pretending. `now_ms` reads the
        // deterministic virtual clock (advanced by `sleep_ms`), so
        // time-based programs still behave reproducibly.
        #[cfg(target_arch = "wasm32")]
        {
            let stub = match intrinsic.name {
                "__nexa_fs_read_file"
                | "__nexa_fs_write_file"
                | "__nexa_fs_read_bytes"
                | "__nexa_fs_write_bytes"
                | "__nexa_fs_mkdir_all" => {
                    Some(make_err("filesystem is not available in the browser"))
                }
                "__nexa_db_open" | "__nexa_db_exec" | "__nexa_db_query" => {
                    Some(make_err("database is not available in the browser"))
                }
                "__nexa_db_close" | "__nexa_process_kill" => Some(Value::Bool(false)),
                "__nexa_env_get" | "__nexa_env_cwd" | "__nexa_env_set_cwd" | "__nexa_env_home" => {
                    Some(make_err("environment is not available in the browser"))
                }
                // Setting/removing is a no-op (there is no
                // environment); env_get still reports unset.
                "__nexa_env_set" | "__nexa_env_remove" => Some(Value::Unit),
                "__nexa_process_run" | "__nexa_process_spawn" | "__nexa_process_wait" => {
                    Some(make_err("processes are not available in the browser"))
                }
                // env_os/env_arch and process_exit work in the
                // browser too (os/arch report wasm/wasm32; exit
                // ends the Studio run with the given code).
                "__nexa_fs_exists" => {
                    return Err(self.error(
                        "filesystem is not available in the browser (std::filesystem::exists)",
                    ));
                }
                "__nexa_tcp_connect"
                | "__nexa_tcp_send"
                | "__nexa_tcp_recv"
                | "__nexa_tcp_listen"
                | "__nexa_tcp_accept"
                | "__nexa_tcp_set_timeout"
                | "__nexa_tcp_send_bytes"
                | "__nexa_tcp_recv_bytes"
                | "__nexa_udp_bind"
                | "__nexa_udp_send_to"
                | "__nexa_udp_recv_from"
                | "__nexa_udp_set_timeout"
                | "__nexa_dns_lookup"
                | "__nexa_tls_connect"
                | "__nexa_tls_listen"
                | "__nexa_tcp_accept_timeout"
                | "__nexa_tls_accept_timeout"
                | "__nexa_ws_send_frame" => {
                    Some(make_err("networking is not available in the browser"))
                }
                // Handles can never exist in the browser (connect and
                // listen always fail above), so these keep their
                // invalid-handle answers.
                "__nexa_tcp_close" | "__nexa_udp_close" => Some(Value::Bool(false)),
                "__nexa_tcp_local_port" | "__nexa_udp_local_port" => Some(Value::Int(-1)),
                // No WebSocket can exist in the browser, so the
                // broadcast registry stays empty; shared i64 cells
                // are pure VM state and work normally below.
                "__nexa_ws_register" | "__nexa_ws_unregister" => Some(Value::Bool(false)),
                "__nexa_ws_broadcast" => Some(Value::Int(0)),
                "__nexa_now_ms" => Some(Value::Int(i128::from(self.virtual_now_ms))),
                _ => None,
            };
            if let Some(value) = stub {
                return Ok(value);
            }
        }
        let value = match intrinsic.name {
            // -- strings -------------------------------------------------
            "__nexa_str_len" => {
                let text = self.intrinsic_str(arg(0)?)?;
                Value::Int(i128::try_from(text.chars().count()).unwrap_or(i128::MAX))
            }
            "__nexa_str_concat" => {
                let left = self.intrinsic_str(arg(0)?)?;
                let right = self.intrinsic_str(arg(1)?)?;
                make_string(&format!("{left}{right}"))
            }
            "__nexa_str_eq" => {
                Value::Bool(self.intrinsic_str(arg(0)?)? == self.intrinsic_str(arg(1)?)?)
            }
            "__nexa_str_contains" => {
                let text = self.intrinsic_str(arg(0)?)?;
                let needle = self.intrinsic_str(arg(1)?)?;
                Value::Bool(text.contains(&needle))
            }
            "__nexa_str_starts_with" => {
                let text = self.intrinsic_str(arg(0)?)?;
                let prefix = self.intrinsic_str(arg(1)?)?;
                Value::Bool(text.starts_with(&prefix))
            }
            "__nexa_str_ends_with" => {
                let text = self.intrinsic_str(arg(0)?)?;
                let suffix = self.intrinsic_str(arg(1)?)?;
                Value::Bool(text.ends_with(&suffix))
            }
            "__nexa_str_trim" => {
                let text = self.intrinsic_str(arg(0)?)?;
                make_string(text.trim_matches(|c: char| c.is_ascii_whitespace()))
            }
            "__nexa_str_upper" => make_string(&self.intrinsic_str(arg(0)?)?.to_ascii_uppercase()),
            "__nexa_str_lower" => make_string(&self.intrinsic_str(arg(0)?)?.to_ascii_lowercase()),
            "__nexa_str_substr" => {
                let text = self.intrinsic_str(arg(0)?)?;
                let start = self.intrinsic_i64(arg(1)?)?;
                let len = self.intrinsic_i64(arg(2)?)?;
                let start = usize::try_from(start.max(0)).unwrap_or(usize::MAX);
                let len = usize::try_from(len.max(0)).unwrap_or(usize::MAX);
                make_string(&text.chars().skip(start).take(len).collect::<String>())
            }
            "__nexa_str_char_at" => {
                let text = self.intrinsic_str(arg(0)?)?;
                let index = self.intrinsic_i64(arg(1)?)?;
                let codepoint = usize::try_from(index)
                    .ok()
                    .and_then(|i| text.chars().nth(i))
                    .map_or(-1, |c| i128::from(c as u32));
                Value::Int(codepoint)
            }
            "__nexa_str_parse_int" => {
                let text = self.intrinsic_str(arg(0)?)?;
                match parse_int_strict(&text) {
                    Some(value) => make_some(Value::Int(i128::from(value))),
                    None => make_none(),
                }
            }
            "__nexa_int_to_string" => make_string(&self.intrinsic_i64(arg(0)?)?.to_string()),
            "__nexa_bool_to_string" => match self.deref_value(arg(0)?)? {
                Value::Bool(value) => make_string(if value { "true" } else { "false" }),
                _ => return Err(self.error("intrinsic expected a bool argument")),
            },
            "__nexa_char_to_string" => match self.deref_value(arg(0)?)? {
                Value::Char(value) => make_string(&value.to_string()),
                _ => return Err(self.error("intrinsic expected a char argument")),
            },
            // The u64 bit pattern arrives in an i64 slot: a cast from
            // u64 may have produced a negative Int, or a UInt when the
            // value still fits.
            "__nexa_uint_to_string" => match self.deref_value(arg(0)?)? {
                Value::UInt(value) => make_string(&value.to_string()),
                Value::Int(value) => {
                    let bits =
                        u64::from_le_bytes(value.to_le_bytes()[..8].try_into().unwrap_or_default());
                    make_string(&bits.to_string())
                }
                _ => return Err(self.error("intrinsic expected an integer argument")),
            },
            "__nexa_str_parse_float" => {
                let text = self.intrinsic_str(arg(0)?)?;
                match parse_float_strict(&text) {
                    Some(value) => make_some(Value::Float(value)),
                    None => make_none(),
                }
            }
            "__nexa_float_to_string" => make_string(&format_float_g(self.intrinsic_f64(arg(0)?)?)),
            "__nexa_str_split" => {
                let text = self.intrinsic_str(arg(0)?)?;
                let separator = self.intrinsic_str(arg(1)?)?;
                let parts: Vec<Value> = if separator.is_empty() {
                    vec![make_string(&text)]
                } else {
                    text.split(&separator).map(make_string).collect()
                };
                Value::Vector(Rc::new(RefCell::new(parts.into_iter().map(cell).collect())))
            }
            // -- vectors -------------------------------------------------
            "__nexa_vec_new_i64" | "__nexa_vec_new_str" => {
                Value::Vector(Rc::new(RefCell::new(Vec::new())))
            }
            "__nexa_vec_push_i64" => {
                let items = self.intrinsic_vector(arg(0)?)?;
                let value = self.intrinsic_i64(arg(1)?)?;
                items.borrow_mut().push(cell(Value::Int(i128::from(value))));
                Value::Unit
            }
            "__nexa_vec_push_str" => {
                let items = self.intrinsic_vector(arg(0)?)?;
                let value = self.intrinsic_str(arg(1)?)?;
                items.borrow_mut().push(cell(make_string(&value)));
                Value::Unit
            }
            "__nexa_vec_len_i64" | "__nexa_vec_len_str" => {
                let items = self.intrinsic_vector(arg(0)?)?;
                let len = items.borrow().len();
                Value::Int(i128::try_from(len).unwrap_or(i128::MAX))
            }
            "__nexa_vec_get_i64" | "__nexa_vec_get_str" => {
                let items = self.intrinsic_vector(arg(0)?)?;
                let index = self.intrinsic_i64(arg(1)?)?;
                let items = items.borrow();
                let index = usize::try_from(index)
                    .ok()
                    .filter(|i| *i < items.len())
                    .ok_or_else(|| {
                        self.error(format!(
                            "index out of bounds: index {index}, length {}",
                            items.len()
                        ))
                    })?;
                let value = items[index].borrow().clone();
                value
            }
            "__nexa_vec_set_i64" => {
                let items = self.intrinsic_vector(arg(0)?)?;
                let index = self.intrinsic_i64(arg(1)?)?;
                let value = self.intrinsic_i64(arg(2)?)?;
                self.vector_set(&items, index, Value::Int(i128::from(value)))?;
                Value::Unit
            }
            "__nexa_vec_set_str" => {
                let items = self.intrinsic_vector(arg(0)?)?;
                let index = self.intrinsic_i64(arg(1)?)?;
                let value = self.intrinsic_str(arg(2)?)?;
                self.vector_set(&items, index, make_string(&value))?;
                Value::Unit
            }
            "__nexa_vec_pop_i64" | "__nexa_vec_pop_str" => {
                let items = self.intrinsic_vector(arg(0)?)?;
                let popped = items.borrow_mut().pop();
                match popped {
                    Some(value) => value.borrow().clone(),
                    None => return Err(self.error("pop from an empty vector")),
                }
            }
            "__nexa_vec_sort_i64" => {
                let items = self.intrinsic_vector(arg(0)?)?;
                let mut values: Vec<i64> = Vec::new();
                for item in items.borrow().iter() {
                    values.push(self.intrinsic_i64(&item.borrow())?);
                }
                values.sort_unstable();
                let mut items = items.borrow_mut();
                for (slot, value) in items.iter_mut().zip(values) {
                    *slot.borrow_mut() = Value::Int(i128::from(value));
                }
                Value::Unit
            }
            // -- IO ------------------------------------------------------
            "__nexa_print_str" => {
                let text = self.intrinsic_str(arg(0)?)?;
                self.output.push_str(&text);
                Value::Unit
            }
            "__nexa_eprint_str" => {
                let text = self.intrinsic_str(arg(0)?)?;
                self.stderr.push_str(&text);
                Value::Unit
            }
            "__nexa_read_line" => {
                let line = if let Some(lines) = &mut self.stdin_lines {
                    lines.pop_front().unwrap_or_default()
                } else {
                    let mut buffer = String::new();
                    let _ = std::io::stdin().read_line(&mut buffer);
                    buffer
                };
                make_string(line.trim_end_matches('\n').trim_end_matches('\r'))
            }
            "__nexa_arg_count" => Value::Int(i128::try_from(self.args.len()).unwrap_or(i128::MAX)),
            "__nexa_arg" => {
                let index = self.intrinsic_i64(arg(0)?)?;
                let value = usize::try_from(index)
                    .ok()
                    .and_then(|i| self.args.get(i).cloned())
                    .unwrap_or_default();
                make_string(&value)
            }
            "__nexa_panic_str" => {
                let message = self.intrinsic_str(arg(0)?)?;
                return Err(self.error(format!("panic: {message}")));
            }
            // -- filesystem ----------------------------------------------
            "__nexa_fs_read_file" => {
                let path = self.intrinsic_str(arg(0)?)?;
                match std::fs::read_to_string(&path) {
                    Ok(content) => make_ok(make_string(&content)),
                    Err(error) => make_err(&error.to_string()),
                }
            }
            "__nexa_fs_write_file" => {
                let path = self.intrinsic_str(arg(0)?)?;
                let content = self.intrinsic_str(arg(1)?)?;
                match std::fs::write(&path, content) {
                    Ok(()) => make_ok(Value::Unit),
                    Err(error) => make_err(&error.to_string()),
                }
            }
            "__nexa_fs_exists" => {
                let path = self.intrinsic_str(arg(0)?)?;
                Value::Bool(std::path::Path::new(&path).exists())
            }
            // -- math / time ---------------------------------------------
            "__nexa_math_sqrt" => Value::Float(self.intrinsic_f64(arg(0)?)?.sqrt()),
            "__nexa_math_pow" => Value::Float(
                self.intrinsic_f64(arg(0)?)?
                    .powf(self.intrinsic_f64(arg(1)?)?),
            ),
            "__nexa_math_floor" => Value::Float(self.intrinsic_f64(arg(0)?)?.floor()),
            "__nexa_math_ceil" => Value::Float(self.intrinsic_f64(arg(0)?)?.ceil()),
            "__nexa_now_ms" => {
                let millis = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map_or(0, |duration| {
                        i128::try_from(duration.as_millis()).unwrap_or(i128::MAX)
                    });
                Value::Int(millis)
            }
            // -- networking (blocking) -----------------------------------
            "__nexa_tcp_connect" => {
                let host = self.intrinsic_str(arg(0)?)?;
                let port = self.intrinsic_i64(arg(1)?)?;
                match tcp_connect(&host, port) {
                    Ok(stream) => {
                        let handle = self.tcp_handle();
                        self.tcp_streams.insert(handle, Conn::Plain(stream));
                        make_ok(Value::Int(i128::from(handle)))
                    }
                    Err(message) => make_err(&message),
                }
            }
            "__nexa_tcp_send" => {
                let handle = self.intrinsic_i64(arg(0)?)?;
                let data = self.intrinsic_str(arg(1)?)?;
                match self.conn_mut(handle) {
                    Ok(conn) => match conn.write_all(data.as_bytes()) {
                        Ok(()) => make_ok(Value::Unit),
                        Err(error) => make_err(&io_error_message(&error)),
                    },
                    Err(message) => make_err(&message),
                }
            }
            "__nexa_tcp_recv" => {
                let handle = self.intrinsic_i64(arg(0)?)?;
                let max = self.intrinsic_i64(arg(1)?)?;
                match self.conn_mut(handle) {
                    Ok(conn) => {
                        let capacity = usize::try_from(max.clamp(0, 16 * 1024 * 1024)).unwrap_or(0);
                        let mut buffer = vec![0u8; capacity];
                        match conn.read(&mut buffer) {
                            Ok(read) => {
                                buffer.truncate(read);
                                make_ok(make_string(&String::from_utf8_lossy(&buffer)))
                            }
                            Err(error) => make_err(&io_error_message(&error)),
                        }
                    }
                    Err(message) => make_err(&message),
                }
            }
            "__nexa_tcp_close" => {
                let handle = self.intrinsic_i64(arg(0)?)?;
                self.ws_registered
                    .retain(|registered| *registered != handle);
                if let Some(mut conn) = self.tcp_streams.remove(&handle) {
                    conn.shutdown();
                    Value::Bool(true)
                } else if self.tcp_listeners.remove(&handle).is_some()
                    || self.tls_listeners.remove(&handle).is_some()
                {
                    Value::Bool(true)
                } else {
                    Value::Bool(false)
                }
            }
            "__nexa_tcp_listen" => {
                let port = self.intrinsic_i64(arg(0)?)?;
                match u16::try_from(port)
                    .map_err(|_| format!("invalid port {port}"))
                    .and_then(|port| {
                        TcpListener::bind(("0.0.0.0", port)).map_err(|e| e.to_string())
                    }) {
                    Ok(listener) => {
                        let handle = self.tcp_handle();
                        self.tcp_listeners.insert(handle, listener);
                        make_ok(Value::Int(i128::from(handle)))
                    }
                    Err(message) => make_err(&message),
                }
            }
            "__nexa_tcp_accept" => {
                let handle = self.intrinsic_i64(arg(0)?)?;
                let listener = match self.tcp_listeners.get(&handle) {
                    Some(listener) => listener.try_clone(),
                    None => {
                        return Ok(make_err(&format!("invalid listener handle {handle}")));
                    }
                };
                // A previous accept_timeout may have left the
                // listener nonblocking; plain accept blocks.
                let accepted = listener.and_then(|listener| {
                    listener.set_nonblocking(false)?;
                    listener.accept()
                });
                match accepted {
                    Ok((stream, _peer)) => {
                        let stream_handle = self.tcp_handle();
                        self.tcp_streams.insert(stream_handle, Conn::Plain(stream));
                        make_ok(Value::Int(i128::from(stream_handle)))
                    }
                    Err(error) => make_err(&io_error_message(&error)),
                }
            }
            "__nexa_tcp_accept_timeout" => {
                let handle = self.intrinsic_i64(arg(0)?)?;
                let millis = self.intrinsic_i64(arg(1)?)?;
                let listener = match self.tcp_listeners.get(&handle) {
                    Some(listener) => listener.try_clone(),
                    None => {
                        return Ok(make_err(&format!("invalid listener handle {handle}")));
                    }
                };
                let accepted = listener
                    .map_err(|error| error.to_string())
                    .and_then(|listener| {
                        listener
                            .set_nonblocking(true)
                            .map_err(|error| error.to_string())?;
                        tls::accept_tcp_timeout(&listener, millis)
                    });
                match accepted {
                    Ok(stream) => {
                        let stream_handle = self.tcp_handle();
                        self.tcp_streams.insert(stream_handle, Conn::Plain(stream));
                        make_ok(Value::Int(i128::from(stream_handle)))
                    }
                    Err(message) => make_err(&message),
                }
            }
            "__nexa_tcp_local_port" => {
                let handle = self.intrinsic_i64(arg(0)?)?;
                let port = if let Some(listener) = self.tcp_listeners.get(&handle) {
                    listener
                        .local_addr()
                        .map_or(-1, |addr| i128::from(addr.port()))
                } else if let Some(listener) = self.tls_listeners.get(&handle) {
                    i128::from(listener.local_port())
                } else {
                    -1
                };
                Value::Int(port)
            }
            "__nexa_tcp_set_timeout" => {
                let handle = self.intrinsic_i64(arg(0)?)?;
                let millis = self.intrinsic_i64(arg(1)?)?;
                match socket_timeout(millis) {
                    Err(message) => make_err(&message),
                    Ok(timeout) => match self.conn_mut(handle) {
                        Ok(conn) => match conn.set_timeout(timeout) {
                            Ok(()) => make_ok(Value::Unit),
                            Err(error) => make_err(&io_error_message(&error)),
                        },
                        Err(message) => make_err(&message),
                    },
                }
            }
            "__nexa_tcp_send_bytes" => {
                let handle = self.intrinsic_i64(arg(0)?)?;
                let bytes = match self.intrinsic_bytes(arg(1)?) {
                    Ok(bytes) => bytes,
                    Err(message) => return Ok(make_err(&message)),
                };
                match self.conn_mut(handle) {
                    Ok(conn) => match conn.write_all(&bytes) {
                        Ok(()) => make_ok(Value::Unit),
                        Err(error) => make_err(&io_error_message(&error)),
                    },
                    Err(message) => make_err(&message),
                }
            }
            "__nexa_tcp_recv_bytes" => {
                let handle = self.intrinsic_i64(arg(0)?)?;
                let max = self.intrinsic_i64(arg(1)?)?;
                match self.conn_mut(handle) {
                    Ok(conn) => {
                        let capacity = usize::try_from(max.clamp(0, 16 * 1024 * 1024)).unwrap_or(0);
                        let mut buffer = vec![0u8; capacity];
                        match conn.read(&mut buffer) {
                            Ok(read) => {
                                buffer.truncate(read);
                                make_ok(make_byte_vector(&buffer))
                            }
                            Err(error) => make_err(&io_error_message(&error)),
                        }
                    }
                    Err(message) => make_err(&message),
                }
            }
            // -- TLS (blocking; handles share the TCP space) -----------
            "__nexa_tls_connect" => {
                let host = self.intrinsic_str(arg(0)?)?;
                let port = self.intrinsic_i64(arg(1)?)?;
                let mode = self.intrinsic_i64(arg(2)?)?;
                let ca_pem = self.intrinsic_str(arg(3)?)?;
                let connected = TlsVerify::from_mode(mode)
                    .and_then(|verify| tls::tls_connect(&host, port, verify, &ca_pem));
                match connected {
                    Ok(stream) => {
                        let handle = self.tcp_handle();
                        self.tcp_streams.insert(handle, Conn::Tls(Box::new(stream)));
                        make_ok(Value::Int(i128::from(handle)))
                    }
                    Err(message) => make_err(&message),
                }
            }
            "__nexa_tls_listen" => {
                let port = self.intrinsic_i64(arg(0)?)?;
                let cert_pem = self.intrinsic_str(arg(1)?)?;
                let key_pem = self.intrinsic_str(arg(2)?)?;
                match tls::tls_listen(port, &cert_pem, &key_pem) {
                    Ok(listener) => {
                        let handle = self.tcp_handle();
                        self.tls_listeners.insert(handle, listener);
                        make_ok(Value::Int(i128::from(handle)))
                    }
                    Err(message) => make_err(&message),
                }
            }
            "__nexa_tls_accept_timeout" => {
                let handle = self.intrinsic_i64(arg(0)?)?;
                let millis = self.intrinsic_i64(arg(1)?)?;
                let accepted = match self.tls_listeners.get(&handle) {
                    Some(listener) => listener.accept_timeout(millis),
                    None => Err(format!("invalid TLS listener handle {handle}")),
                };
                match accepted {
                    Ok(stream) => {
                        let stream_handle = self.tcp_handle();
                        self.tcp_streams
                            .insert(stream_handle, Conn::Tls(Box::new(stream)));
                        make_ok(Value::Int(i128::from(stream_handle)))
                    }
                    Err(message) => make_err(&message),
                }
            }
            // -- WebSocket broadcast registry --------------------------
            "__nexa_ws_register" => {
                let handle = self.intrinsic_i64(arg(0)?)?;
                if self.tcp_streams.contains_key(&handle) {
                    if !self.ws_registered.contains(&handle) {
                        self.ws_registered.push(handle);
                    }
                    Value::Bool(true)
                } else {
                    Value::Bool(false)
                }
            }
            "__nexa_ws_unregister" => {
                let handle = self.intrinsic_i64(arg(0)?)?;
                let before = self.ws_registered.len();
                self.ws_registered
                    .retain(|registered| *registered != handle);
                Value::Bool(self.ws_registered.len() != before)
            }
            "__nexa_ws_broadcast" => {
                let text = self.intrinsic_str(arg(0)?)?;
                let frame = tls::encode_ws_frame(1, text.as_bytes());
                let mut delivered: i128 = 0;
                let mut dead: Vec<i64> = Vec::new();
                for handle in self.ws_registered.clone() {
                    let sent = match self.tcp_streams.get_mut(&handle) {
                        Some(conn) => conn.write_all(&frame).is_ok(),
                        None => false,
                    };
                    if sent {
                        delivered += 1;
                    } else {
                        dead.push(handle);
                    }
                }
                self.ws_registered
                    .retain(|registered| !dead.contains(registered));
                Value::Int(delivered)
            }
            "__nexa_ws_send_frame" => {
                let handle = self.intrinsic_i64(arg(0)?)?;
                let opcode = self.intrinsic_i64(arg(1)?)?;
                let payload = match self.intrinsic_bytes(arg(2)?) {
                    Ok(bytes) => bytes,
                    Err(message) => return Ok(make_err(&message)),
                };
                if !(0..=15).contains(&opcode) {
                    return Ok(make_err(&format!("invalid websocket opcode {opcode}")));
                }
                #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                let frame = tls::encode_ws_frame(opcode as u8, &payload);
                match self.conn_mut(handle) {
                    Ok(conn) => match conn.write_all(&frame) {
                        Ok(()) => make_ok(Value::Unit),
                        Err(error) => make_err(&io_error_message(&error)),
                    },
                    Err(message) => make_err(&message),
                }
            }
            // -- Shared atomic i64 cells -------------------------------
            "__nexa_shared_i64_new" => {
                let initial = self.intrinsic_i64(arg(0)?)?;
                let handle = self.tcp_handle();
                self.shared_i64.insert(handle, initial);
                Value::Int(i128::from(handle))
            }
            "__nexa_shared_i64_add" => {
                let handle = self.intrinsic_i64(arg(0)?)?;
                let delta = self.intrinsic_i64(arg(1)?)?;
                match self.shared_i64.get_mut(&handle) {
                    Some(cell) => {
                        *cell = cell.wrapping_add(delta);
                        Value::Int(i128::from(*cell))
                    }
                    None => Value::Int(0),
                }
            }
            "__nexa_shared_i64_get" => {
                let handle = self.intrinsic_i64(arg(0)?)?;
                Value::Int(i128::from(
                    self.shared_i64.get(&handle).copied().unwrap_or(0),
                ))
            }
            // -- UDP / DNS (blocking) ------------------------------------
            "__nexa_udp_bind" => {
                let port = self.intrinsic_i64(arg(0)?)?;
                match u16::try_from(port)
                    .map_err(|_| format!("invalid port {port}"))
                    .and_then(|port| UdpSocket::bind(("0.0.0.0", port)).map_err(|e| e.to_string()))
                {
                    Ok(socket) => {
                        let handle = self.tcp_handle();
                        self.udp_sockets.insert(handle, socket);
                        make_ok(Value::Int(i128::from(handle)))
                    }
                    Err(message) => make_err(&message),
                }
            }
            "__nexa_udp_send_to" => {
                let handle = self.intrinsic_i64(arg(0)?)?;
                let host = self.intrinsic_str(arg(1)?)?;
                let port = self.intrinsic_i64(arg(2)?)?;
                let bytes = match self.intrinsic_bytes(arg(3)?) {
                    Ok(bytes) => bytes,
                    Err(message) => return Ok(make_err(&message)),
                };
                match self.udp_socket_clone(handle) {
                    Ok(socket) => match resolve_peers(&host, port).and_then(|peers| {
                        let mut last_error = "send failed".to_owned();
                        for peer in peers {
                            match socket.send_to(&bytes, peer) {
                                Ok(sent) => return Ok(sent),
                                Err(error) => last_error = error.to_string(),
                            }
                        }
                        Err(last_error)
                    }) {
                        Ok(_) => make_ok(Value::Unit),
                        Err(message) => make_err(&message),
                    },
                    Err(message) => make_err(&message),
                }
            }
            "__nexa_udp_recv_from" => {
                let handle = self.intrinsic_i64(arg(0)?)?;
                let max = self.intrinsic_i64(arg(1)?)?;
                let out = self.intrinsic_vector(arg(2)?)?;
                match self.udp_socket_clone(handle) {
                    Ok(socket) => {
                        let capacity = usize::try_from(max.clamp(0, 16 * 1024 * 1024)).unwrap_or(0);
                        let mut buffer = vec![0u8; capacity];
                        match socket.recv_from(&mut buffer) {
                            Ok((read, peer)) => {
                                buffer.truncate(read);
                                let mut items = out.borrow_mut();
                                items.clear();
                                items.extend(
                                    buffer
                                        .iter()
                                        .map(|byte| cell(Value::Int(i128::from(*byte)))),
                                );
                                make_ok(make_string(&peer.to_string()))
                            }
                            Err(error) => make_err(&error.to_string()),
                        }
                    }
                    Err(message) => make_err(&message),
                }
            }
            "__nexa_udp_close" => {
                let handle = self.intrinsic_i64(arg(0)?)?;
                Value::Bool(self.udp_sockets.remove(&handle).is_some())
            }
            "__nexa_udp_local_port" => {
                let handle = self.intrinsic_i64(arg(0)?)?;
                let port = self
                    .udp_sockets
                    .get(&handle)
                    .and_then(|socket| socket.local_addr().ok())
                    .map_or(-1, |addr| i128::from(addr.port()));
                Value::Int(port)
            }
            "__nexa_udp_set_timeout" => {
                let handle = self.intrinsic_i64(arg(0)?)?;
                let millis = self.intrinsic_i64(arg(1)?)?;
                match socket_timeout(millis) {
                    Err(message) => make_err(&message),
                    Ok(timeout) => match self.udp_socket_clone(handle) {
                        Ok(socket) => match socket
                            .set_read_timeout(timeout)
                            .and_then(|()| socket.set_write_timeout(timeout))
                        {
                            Ok(()) => make_ok(Value::Unit),
                            Err(error) => make_err(&error.to_string()),
                        },
                        Err(message) => make_err(&message),
                    },
                }
            }
            "__nexa_dns_lookup" => {
                let host = self.intrinsic_str(arg(0)?)?;
                match (host.as_str(), 0).to_socket_addrs() {
                    Ok(addresses) => {
                        let mut seen: Vec<String> = Vec::new();
                        for address in addresses {
                            let ip = address.ip().to_string();
                            if !seen.contains(&ip) {
                                seen.push(ip);
                            }
                        }
                        if seen.is_empty() {
                            make_err(&format!("could not resolve {host}"))
                        } else {
                            let items = seen
                                .iter()
                                .map(|ip| cell(make_string(ip)))
                                .collect::<Vec<_>>();
                            make_ok(Value::Vector(Rc::new(RefCell::new(items))))
                        }
                    }
                    Err(error) => make_err(&error.to_string()),
                }
            }
            // -- binary filesystem (std::zip backing) ------------------
            "__nexa_fs_read_bytes" => {
                let path = self.intrinsic_str(arg(0)?)?;
                match std::fs::read(&path) {
                    Ok(bytes) => make_ok(make_byte_vector(&bytes)),
                    Err(error) => make_err(&error.to_string()),
                }
            }
            "__nexa_fs_write_bytes" => {
                let path = self.intrinsic_str(arg(0)?)?;
                match self.intrinsic_bytes(arg(1)?) {
                    Ok(bytes) => match std::fs::write(&path, bytes) {
                        Ok(()) => make_ok(Value::Unit),
                        Err(error) => make_err(&error.to_string()),
                    },
                    Err(message) => make_err(&message),
                }
            }
            "__nexa_fs_mkdir_all" => {
                let path = self.intrinsic_str(arg(0)?)?;
                match std::fs::create_dir_all(&path) {
                    Ok(()) => make_ok(Value::Unit),
                    Err(error) => make_err(&error.to_string()),
                }
            }
            // -- SQLite (std::db) --------------------------------------
            "__nexa_db_open" => {
                let path = self.intrinsic_str(arg(0)?)?;
                match nexa_runtime::db::Database::open(&path) {
                    Ok(database) => {
                        let handle = self.next_db_handle;
                        self.next_db_handle += 1;
                        self.databases.insert(handle, database);
                        make_ok(Value::Int(i128::from(handle)))
                    }
                    Err(message) => make_err(&message),
                }
            }
            "__nexa_db_close" => {
                let handle = self.intrinsic_i64(arg(0)?)?;
                Value::Bool(self.databases.remove(&handle).is_some())
            }
            "__nexa_db_exec" => {
                let handle = self.intrinsic_i64(arg(0)?)?;
                let sql = self.intrinsic_str(arg(1)?)?;
                let params = self.intrinsic_str_vec(arg(2)?)?;
                match self.databases.get(&handle) {
                    Some(database) => match database.exec(&sql, &params) {
                        Ok(changed) => make_ok(Value::Int(i128::from(changed))),
                        Err(message) => make_err(&message),
                    },
                    None => make_err(&format!("invalid database handle {handle}")),
                }
            }
            "__nexa_db_query" => {
                let handle = self.intrinsic_i64(arg(0)?)?;
                let sql = self.intrinsic_str(arg(1)?)?;
                let params = self.intrinsic_str_vec(arg(2)?)?;
                match self.databases.get(&handle) {
                    Some(database) => match database.query(&sql, &params) {
                        Ok(encoded) => make_ok(make_str_vector(&encoded)),
                        Err(message) => make_err(&message),
                    },
                    None => make_err(&format!("invalid database handle {handle}")),
                }
            }
            // -- environment (std::env) --------------------------------
            "__nexa_env_get" => {
                let name = self.intrinsic_str(arg(0)?)?;
                match nexa_runtime::host::env_get(&name) {
                    Ok(value) => make_ok(make_string(&value)),
                    Err(message) => make_err(&message),
                }
            }
            "__nexa_env_set" => {
                let name = self.intrinsic_str(arg(0)?)?;
                let value = self.intrinsic_str(arg(1)?)?;
                nexa_runtime::host::env_set(&name, &value);
                Value::Unit
            }
            "__nexa_env_remove" => {
                let name = self.intrinsic_str(arg(0)?)?;
                nexa_runtime::host::env_remove(&name);
                Value::Unit
            }
            "__nexa_env_cwd" => match nexa_runtime::host::cwd() {
                Ok(path) => make_ok(make_string(&path)),
                Err(message) => make_err(&message),
            },
            "__nexa_env_set_cwd" => {
                let path = self.intrinsic_str(arg(0)?)?;
                match nexa_runtime::host::set_cwd(&path) {
                    Ok(()) => make_ok(Value::Unit),
                    Err(message) => make_err(&message),
                }
            }
            "__nexa_env_home" => match nexa_runtime::host::home_dir() {
                Ok(path) => make_ok(make_string(&path)),
                Err(message) => make_err(&message),
            },
            "__nexa_env_os" => make_string(nexa_runtime::host::os_name()),
            "__nexa_env_arch" => make_string(nexa_runtime::host::arch_name()),
            // -- child processes (std::process) ------------------------
            "__nexa_process_run" => {
                let command = self.intrinsic_str_vec(arg(0)?)?;
                match nexa_runtime::host::run(&command) {
                    Ok(encoded) => make_ok(make_str_vector(&encoded)),
                    Err(message) => make_err(&message),
                }
            }
            "__nexa_process_spawn" => {
                let command = self.intrinsic_str_vec(arg(0)?)?;
                match nexa_runtime::host::spawn(&command) {
                    Ok(child) => {
                        let handle = self.next_child_handle;
                        self.next_child_handle += 1;
                        self.children.insert(handle, child);
                        make_ok(Value::Int(i128::from(handle)))
                    }
                    Err(message) => make_err(&message),
                }
            }
            "__nexa_process_wait" => {
                let handle = self.intrinsic_i64(arg(0)?)?;
                match self.children.remove(&handle) {
                    Some(child) => match child.wait() {
                        Ok(encoded) => make_ok(make_str_vector(&encoded)),
                        Err(message) => make_err(&message),
                    },
                    None => make_err(&format!("invalid process handle {handle}")),
                }
            }
            "__nexa_process_kill" => {
                let handle = self.intrinsic_i64(arg(0)?)?;
                match self.children.get_mut(&handle) {
                    Some(child) => Value::Bool(child.kill()),
                    None => Value::Bool(false),
                }
            }
            "__nexa_process_exit" => {
                let code = self.intrinsic_i64(arg(0)?)?;
                self.exit_code = Some(i32::try_from(code).unwrap_or(1));
                // Sentinel: run() converts this into a normal exit
                // with the requested code (NX0606 never surfaces).
                return Err(self.error_code("NX0606", "process exit"));
            }
            // Compiled to SleepMs/YieldNow instructions, never here.
            "__nexa_sleep_ms" | "__nexa_yield_now" => {
                return Err(self.error("internal: sleep/yield intrinsic reached the VM"));
            }
            other => {
                return Err(self.error(format!("unimplemented intrinsic `{other}`")));
            }
        };
        Ok(value)
    }

    fn vector_set(
        &self,
        items: &Rc<RefCell<Vec<Cell>>>,
        index: i64,
        value: Value,
    ) -> Result<(), RuntimeError> {
        let items = items.borrow();
        let index = usize::try_from(index)
            .ok()
            .filter(|i| *i < items.len())
            .ok_or_else(|| {
                self.error(format!(
                    "index out of bounds: index {index}, length {}",
                    items.len()
                ))
            })?;
        *items[index].borrow_mut() = value;
        Ok(())
    }

    fn conn_mut(&mut self, handle: i64) -> Result<&mut Conn, String> {
        self.tcp_streams
            .get_mut(&handle)
            .ok_or_else(|| format!("invalid stream handle {handle}"))
    }

    fn udp_socket_clone(&self, handle: i64) -> Result<UdpSocket, String> {
        match self.udp_sockets.get(&handle) {
            Some(socket) => socket.try_clone().map_err(|e| e.to_string()),
            None => Err(format!("invalid UDP socket handle {handle}")),
        }
    }

    /// A `&Vector<i64>` byte vector as raw bytes; an element outside
    /// 0..255 is an error message for the intrinsic's `Err` channel.
    fn intrinsic_bytes(&self, value: &Value) -> Result<Vec<u8>, String> {
        let items = self
            .intrinsic_vector(value)
            .map_err(|error| error.message.clone())?;
        let mut bytes = Vec::new();
        for item in items.borrow().iter() {
            let byte = self
                .intrinsic_i64(&item.borrow())
                .map_err(|error| error.message.clone())?;
            bytes.push(
                u8::try_from(byte).map_err(|_| format!("byte value {byte} out of range 0..255"))?,
            );
        }
        Ok(bytes)
    }
}

fn make_str_vector(values: &[String]) -> Value {
    let items = values
        .iter()
        .map(|value| cell(make_string(value)))
        .collect::<Vec<_>>();
    Value::Vector(Rc::new(RefCell::new(items)))
}

fn make_byte_vector(bytes: &[u8]) -> Value {
    let items = bytes
        .iter()
        .map(|byte| cell(Value::Int(i128::from(*byte))))
        .collect::<Vec<_>>();
    Value::Vector(Rc::new(RefCell::new(items)))
}

/// Timeout argument shared by the TCP/UDP set-timeout intrinsics:
/// 0 clears the timeout, negative is an error.
fn socket_timeout(millis: i64) -> Result<Option<std::time::Duration>, String> {
    if millis < 0 {
        return Err(format!("invalid timeout {millis}"));
    }
    if millis == 0 {
        return Ok(None);
    }
    Ok(Some(std::time::Duration::from_millis(
        u64::try_from(millis).unwrap_or(u64::MAX),
    )))
}

fn resolve_peers(host: &str, port: i64) -> Result<Vec<std::net::SocketAddr>, String> {
    let port = u16::try_from(port).map_err(|_| format!("invalid port {port}"))?;
    let peers: Vec<std::net::SocketAddr> = (host, port)
        .to_socket_addrs()
        .map_err(|error| error.to_string())?
        .collect();
    if peers.is_empty() {
        return Err(format!("could not resolve {host}:{port}"));
    }
    Ok(peers)
}

/// Strict integer parse for `std::strings::parse_int`: optional sign,
/// ASCII digits only, no whitespace, overflow is `None`. Matches the
/// C runtime implementation.
fn parse_int_strict(text: &str) -> Option<i64> {
    let digits = text
        .strip_prefix('+')
        .or_else(|| text.strip_prefix('-'))
        .unwrap_or(text);
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    text.parse::<i64>().ok()
}

/// Strict float parse, identical grammar on both targets: optional
/// sign, digits with an optional fraction (or a leading `.digits`),
/// optional exponent. No whitespace, `inf`/`nan`, hex, or
/// underscores; overflow to infinity is `None`.
fn parse_float_strict(text: &str) -> Option<f64> {
    let bytes = text.as_bytes();
    let mut i = 0;
    if matches!(bytes.first(), Some(b'+' | b'-')) {
        i += 1;
    }
    let int_start = i;
    while bytes.get(i).is_some_and(u8::is_ascii_digit) {
        i += 1;
    }
    let int_digits = i - int_start;
    let mut frac_digits = 0;
    if bytes.get(i) == Some(&b'.') {
        i += 1;
        let frac_start = i;
        while bytes.get(i).is_some_and(u8::is_ascii_digit) {
            i += 1;
        }
        frac_digits = i - frac_start;
    }
    if int_digits == 0 && frac_digits == 0 {
        return None;
    }
    if matches!(bytes.get(i), Some(b'e' | b'E')) {
        i += 1;
        if matches!(bytes.get(i), Some(b'+' | b'-')) {
            i += 1;
        }
        let exp_start = i;
        while bytes.get(i).is_some_and(u8::is_ascii_digit) {
            i += 1;
        }
        if i == exp_start {
            return None;
        }
    }
    if i != bytes.len() {
        return None;
    }
    text.parse::<f64>().ok().filter(|v| v.is_finite())
}

fn tcp_connect(host: &str, port: i64) -> Result<TcpStream, String> {
    let port = u16::try_from(port).map_err(|_| format!("invalid port {port}"))?;
    let mut last_error = format!("could not resolve {host}:{port}");
    let addresses = (host, port)
        .to_socket_addrs()
        .map_err(|error| error.to_string())?;
    for address in addresses {
        match TcpStream::connect(address) {
            Ok(stream) => return Ok(stream),
            Err(error) => last_error = error.to_string(),
        }
    }
    Err(last_error)
}

fn compare<T: PartialOrd + ?Sized>(op: BinOp, a: &T, b: &T) -> bool {
    match op {
        BinOp::Eq => a == b,
        BinOp::NotEq => a != b,
        BinOp::Lt => a < b,
        BinOp::LtEq => a <= b,
        BinOp::Gt => a > b,
        BinOp::GtEq => a >= b,
        _ => false,
    }
}

// Exact float equality is the language semantics for `==`; f32
// rounding is the defined f32 arithmetic.
#[allow(clippy::float_cmp, clippy::cast_possible_truncation)]
fn binary_float(op: BinOp, float: FloatTy, lhs: &Value, rhs: &Value) -> Value {
    let (a, b) = match (lhs, rhs) {
        (Value::Float(a), Value::Float(b)) => (*a, *b),
        _ => return Value::Unit,
    };
    let round = |v: f64| match float {
        FloatTy::F32 => f64::from(v as f32),
        FloatTy::F64 => v,
    };
    match op {
        BinOp::Add => Value::Float(round(a + b)),
        BinOp::Sub => Value::Float(round(a - b)),
        BinOp::Mul => Value::Float(round(a * b)),
        BinOp::Div => Value::Float(round(a / b)),
        BinOp::Rem => Value::Float(round(a % b)),
        BinOp::Eq => Value::Bool(a == b),
        BinOp::NotEq => Value::Bool(a != b),
        BinOp::Lt => Value::Bool(a < b),
        BinOp::LtEq => Value::Bool(a <= b),
        BinOp::Gt => Value::Bool(a > b),
        BinOp::GtEq => Value::Bool(a >= b),
        _ => Value::Unit,
    }
}

fn as_i128(value: &Value) -> Option<i128> {
    match value {
        Value::Int(v) => Some(*v),
        Value::UInt(v) => i128::try_from(*v).ok(),
        Value::Bool(v) => Some(i128::from(*v)),
        Value::Char(c) => Some(i128::from(*c as u32)),
        _ => None,
    }
}

fn as_u128(value: &Value) -> Option<u128> {
    match value {
        Value::UInt(v) => Some(*v),
        Value::Int(v) => u128::try_from(*v).ok(),
        Value::Bool(v) => Some(u128::from(*v)),
        Value::Char(c) => Some(u128::from(*c as u32)),
        _ => None,
    }
}

fn check_signed_range(int: IntTy, value: i128) -> Option<i128> {
    let bits = int.bits();
    if bits >= 128 {
        return Some(value);
    }
    let min = -(1i128 << (bits - 1));
    let max = (1i128 << (bits - 1)) - 1;
    (min..=max).contains(&value).then_some(value)
}

fn check_unsigned_range(int: IntTy, value: u128) -> Option<u128> {
    let bits = int.bits();
    if bits >= 128 {
        return Some(value);
    }
    (value < (1u128 << bits)).then_some(value)
}

fn wrap_signed(int: IntTy, value: i128) -> i128 {
    let bits = int.bits();
    if bits >= 128 {
        return value;
    }
    let shift = 128 - bits;
    (value << shift) >> shift
}

fn wrap_unsigned(int: IntTy, value: u128) -> u128 {
    let bits = int.bits();
    if bits >= 128 {
        value
    } else {
        value & ((1u128 << bits) - 1)
    }
}
