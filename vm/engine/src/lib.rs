//! Stack-based bytecode virtual machine for NEXA (Milestone 7).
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

use nexa_bytecode::{verify, AggregateKind, BinOp, Constant, Instruction, Module, TypeTag, UnOp};
use nexa_semantic::{FloatTy, IntTy};
use nexa_source::{Diagnostic, SourceFile};
use std::cell::RefCell;
use std::rc::Rc;

#[derive(Debug, Clone, Copy)]
pub struct VmConfig {
    /// Maximum call-frame depth before a stack-overflow runtime error.
    pub max_call_depth: usize,
    /// Maximum executed instructions (guards against infinite loops).
    pub max_instructions: u64,
}

impl Default for VmConfig {
    fn default() -> Self {
        Self {
            max_call_depth: 1024,
            max_instructions: 100_000_000,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunOutput {
    pub stdout: String,
    pub exit_code: i32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuntimeError {
    pub code: &'static str,
    pub message: String,
    pub function: String,
    pub line: Option<u32>,
    pub column: Option<u32>,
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
    verify(module).map_err(VmError::Diagnostics)?;
    let entry = module.entry.ok_or_else(|| {
        VmError::Diagnostics(vec![Diagnostic::error(
            "NX0603",
            "bytecode module has no entry function (`main`)",
            nexa_source::Span::new(0, 0),
        )])
    })?;
    let mut vm = Vm {
        module,
        config,
        output: String::new(),
        frames: Vec::new(),
        executed: 0,
    };
    vm.push_frame(entry as usize, Vec::new())
        .map_err(VmError::Runtime)?;
    let exit_code = vm.run().map_err(VmError::Runtime)?;
    Ok(RunOutput {
        stdout: vm.output,
        exit_code,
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
    Ref(Cell),
    Fn(u32),
}

fn cell(value: Value) -> Cell {
    Rc::new(RefCell::new(value))
}

fn deep_clone(value: &Value, depth: usize) -> Result<Value, String> {
    if depth > 512 {
        return Err("value is nested too deeply to copy".to_owned());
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
        (Value::Array(left), Value::Array(right)) => {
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
        (Value::Fn(x), Value::Fn(y)) => x == y,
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
        Value::Fn(_) => "<fn>".to_owned(),
        Value::Array(items) => {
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
    pc: usize,
    locals: Vec<Cell>,
    stack: Vec<Value>,
}

struct Vm<'a> {
    module: &'a Module,
    config: VmConfig,
    output: String,
    frames: Vec<Frame>,
    executed: u64,
}

impl Vm<'_> {
    fn error(&self, message: impl Into<String>) -> RuntimeError {
        let (function, line, column) = self.frames.last().map_or_else(
            || ("<vm>".to_owned(), None, None),
            |frame| {
                let func = &self.module.functions[frame.function];
                let (line, column) = func
                    .line_at(u32::try_from(frame.pc).unwrap_or(u32::MAX))
                    .map_or((None, None), |(l, c)| (Some(l), Some(c)));
                (func.name.clone(), line, column)
            },
        );
        RuntimeError {
            code: "NX0604",
            message: message.into(),
            function,
            line,
            column,
        }
    }

    fn push_frame(&mut self, function: usize, args: Vec<Value>) -> Result<(), RuntimeError> {
        if self.frames.len() >= self.config.max_call_depth {
            return Err(self.error(format!(
                "stack overflow: call depth limit {} exceeded",
                self.config.max_call_depth
            )));
        }
        let func = self
            .module
            .functions
            .get(function)
            .ok_or_else(|| self.error(format!("call to unknown function index {function}")))?;
        if args.len() != usize::from(func.arity) {
            return Err(self.error(format!(
                "function `{}` takes {} argument(s), got {}",
                func.name,
                func.arity,
                args.len()
            )));
        }
        let mut locals: Vec<Cell> = (0..func.locals).map(|_| cell(Value::Unit)).collect();
        for (index, arg) in args.into_iter().enumerate() {
            if let Some(slot) = locals.get_mut(index + 1) {
                *slot = cell(arg);
            }
        }
        self.frames.push(Frame {
            function,
            pc: 0,
            locals,
            stack: Vec::new(),
        });
        Ok(())
    }

    fn pop(&mut self) -> Result<Value, RuntimeError> {
        self.frames
            .last_mut()
            .and_then(|frame| frame.stack.pop())
            .ok_or_else(|| self.error("operand stack underflow"))
    }

    fn push(&mut self, value: Value) {
        if let Some(frame) = self.frames.last_mut() {
            frame.stack.push(value);
        }
    }

    #[allow(clippy::too_many_lines)]
    fn run(&mut self) -> Result<i32, RuntimeError> {
        loop {
            self.executed += 1;
            if self.executed > self.config.max_instructions {
                return Err(self.error(format!(
                    "instruction limit {} exceeded (possible infinite loop)",
                    self.config.max_instructions
                )));
            }
            let (function_index, pc) = {
                let frame = self
                    .frames
                    .last()
                    .ok_or_else(|| self.error("no call frame"))?;
                (frame.function, frame.pc)
            };
            let code = &self.module.functions[function_index].code;
            let (instr, len) = Instruction::decode(code, pc)
                .map_err(|diag| self.error(format!("invalid instruction: {}", diag.message)))?;
            if let Some(frame) = self.frames.last_mut() {
                frame.pc = pc + len;
            }
            match instr {
                Instruction::Const(index) => {
                    let value = self.constant_value(index)?;
                    self.push(value);
                }
                Instruction::LoadLocal(local) => {
                    let value = self.local_cell(local)?.borrow().clone();
                    self.push(value);
                }
                Instruction::MoveLocal(local) => {
                    let cell = self.local_cell(local)?;
                    let value = cell.replace(Value::Unit);
                    self.push(value);
                }
                Instruction::StoreLocal(local) => {
                    let value = self.pop()?;
                    *self.local_cell(local)?.borrow_mut() = value;
                }
                Instruction::Pop => {
                    self.pop()?;
                }
                Instruction::Dup => {
                    let value = self
                        .frames
                        .last()
                        .and_then(|frame| frame.stack.last().cloned())
                        .ok_or_else(|| self.error("operand stack underflow"))?;
                    self.push(value);
                }
                Instruction::DeepClone => {
                    let value = self.pop()?;
                    let cloned = deep_clone(&value, 0).map_err(|e| self.error(e))?;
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
                    let value = self.binary(op, tag, &lhs, &rhs)?;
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
                    let args = self.pop_args(arg_count)?;
                    self.push_frame(usize::from(function), args)?;
                }
                Instruction::CallIndirect(arg_count) => {
                    let args = self.pop_args(arg_count)?;
                    let callee = self.pop()?;
                    match callee {
                        Value::Fn(function) => self.push_frame(function as usize, args)?,
                        _ => return Err(self.error("call of a non-function value")),
                    }
                }
                Instruction::Return => {
                    let value = self.pop()?;
                    self.frames.pop();
                    if self.frames.is_empty() {
                        return Ok(match value {
                            Value::Int(v) => i32::try_from(v).unwrap_or(0),
                            Value::UInt(v) => i32::try_from(v).unwrap_or(0),
                            _ => 0,
                        });
                    }
                    self.push(value);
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
                    let value = if kind == AggregateKind::Array {
                        Value::Array(Rc::new(RefCell::new(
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
            }
        }
    }

    fn set_pc(&mut self, target: u32) -> Result<(), RuntimeError> {
        let Some(frame) = self.frames.last_mut() else {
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
        self.frames
            .last()
            .and_then(|frame| frame.locals.get(usize::from(local)).cloned())
            .ok_or_else(|| self.error(format!("local index {local} is out of range")))
    }

    fn constant_value(&self, index: u32) -> Result<Value, RuntimeError> {
        match self.module.constants.get(index as usize) {
            Some(Constant::Int {
                magnitude,
                negative,
                tag,
            }) => Ok(match tag {
                TypeTag::Bool => Value::Bool(*magnitude != 0),
                TypeTag::Char => Value::Char(
                    u32::try_from(*magnitude)
                        .ok()
                        .and_then(char::from_u32)
                        .unwrap_or('\0'),
                ),
                TypeTag::Int(int) if !int.is_signed() => Value::UInt(*magnitude),
                _ => {
                    let value = i128::try_from(*magnitude).unwrap_or(i128::MAX);
                    Value::Int(if *negative {
                        value.checked_neg().unwrap_or(i128::MIN)
                    } else {
                        value
                    })
                }
            }),
            Some(Constant::Float(value)) => Ok(Value::Float(*value)),
            Some(Constant::Str(value)) => Ok(Value::Str(Rc::from(value.as_str()))),
            Some(Constant::Char(c)) => Ok(Value::Char(*c)),
            Some(Constant::Bool(value)) => Ok(Value::Bool(*value)),
            Some(Constant::Unit) => Ok(Value::Unit),
            Some(Constant::Function(function)) => Ok(Value::Fn(*function)),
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
            Value::Array(items) => {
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
            Value::Array(items) => {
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
            Value::Array(items) => Ok(items.borrow().len()),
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
