//! Control-flow-graph MIR and ownership analysis for NEXA (Milestone 5).
//!
//! MIR is the shared input for both backends: the LLVM backend
//! (Milestone 6) and the bytecode VM (later milestone) consume the same
//! [`Program`], so language semantics cannot drift between targets.
//! A body is a graph of [`BasicBlock`]s over typed [`LocalDecl`]s;
//! `_0` is always the return place.
//!
//! [`mono`] monomorphizes generic functions/structs/enums into
//! concrete clones after ownership analysis, so both backends see
//! the same monomorphic program.
//!
//! [`ownership`] runs a dataflow analysis over the CFG: move/copy
//! tracking at field granularity, borrow exclusivity with
//! last-use (non-lexical) liveness, reinitialization, loop fixpoints
//! and dangling-reference checks. Diagnostics are `NX0301`–`NX0308`.
//!
//! [`check_source`] is the full front-end pipeline for one file: lex,
//! parse, semantic analysis, HIR, MIR and ownership, short-circuiting
//! later stages when an earlier stage reports errors. [`check_program`]
//! is the same pipeline from an already-parsed (possibly merged,
//! multi-module) program, for the driver crate.

mod lower;
pub mod mono;
pub mod ownership;

pub use lower::lower;
pub use nexa_hir::Constant;
use nexa_parser::ast::{BinaryOp, UnaryOp};
use nexa_semantic::{DynCoercionKind, Ty, VariantInfo};
use nexa_source::{Diagnostic, SourceFile, Span};
use std::collections::HashMap;
use std::fmt::Write as _;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct LocalId(pub u32);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct BlockId(pub u32);

#[derive(Debug, Clone, PartialEq)]
pub struct ExternFunction {
    pub name: String,
    pub link_name: String,
    pub link_lib: Option<String>,
    pub params: Vec<(String, Ty)>,
    pub ret: Ty,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Program {
    pub module: String,
    pub functions: Vec<Body>,
    pub extern_functions: Vec<ExternFunction>,
    /// Struct/enum definitions by name, for layout and Copy analysis.
    pub type_defs: HashMap<String, TypeDef>,
    pub constants: Vec<ConstantDef>,
    pub resources: Vec<nexa_hir::Resource>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum TypeDef {
    Struct {
        fields: Vec<(String, Ty)>,
        generics: Vec<String>,
        repr_c: bool,
        opaque: bool,
    },
    Enum {
        variants: Vec<(String, VariantInfo)>,
        generics: Vec<String>,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub struct ConstantDef {
    pub name: String,
    pub ty: Ty,
    pub value: nexa_hir::Expr,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LocalKind {
    Return,
    Param,
    User,
    Temp,
}

#[derive(Debug, Clone, PartialEq)]
pub struct LocalDecl {
    pub name: Option<String>,
    pub ty: Ty,
    pub mutable: bool,
    pub kind: LocalKind,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Body {
    pub name: String,
    pub is_task: bool,
    /// Generic parameter names; empty for concrete bodies. Generic
    /// bodies are replaced by monomorphic clones (see `mono`) before
    /// either backend sees the program.
    pub generics: Vec<String>,
    pub params: Vec<LocalId>,
    pub locals: Vec<LocalDecl>,
    pub blocks: Vec<BasicBlock>,
    pub ret_ty: Ty,
    pub span: Span,
}

impl Body {
    #[must_use]
    pub fn local_ty(&self, local: LocalId) -> &Ty {
        &self.locals[local.0 as usize].ty
    }

    /// Successor block ids of a terminator, in deterministic order.
    #[must_use]
    pub fn successors(&self, block: BlockId) -> Vec<BlockId> {
        self.blocks[block.0 as usize].terminator.successors()
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct BasicBlock {
    pub statements: Vec<Statement>,
    pub terminator: Terminator,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Statement {
    pub kind: StatementKind,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub enum StatementKind {
    Assign {
        place: Place,
        rvalue: Box<Rvalue>,
    },
    StorageLive(LocalId),
    StorageDead(LocalId),
    /// Drop the value in a place (no-op if already moved).
    Drop(Place),
    Nop,
}

/// A memory location: a local plus projections.
#[derive(Debug, Clone, PartialEq)]
pub struct Place {
    pub local: LocalId,
    pub projections: Vec<Projection>,
    pub ty: Ty,
    pub span: Span,
}

impl Place {
    #[must_use]
    pub fn local(local: LocalId, ty: Ty, span: Span) -> Self {
        Self {
            local,
            projections: Vec::new(),
            ty,
            span,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Projection {
    Field {
        name: String,
        index: usize,
        ty: Ty,
    },
    Index(Operand),
    Deref,
    /// Narrow an enum place to one variant before field projection.
    Downcast {
        variant: String,
        index: usize,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub enum Operand {
    /// Non-moving read (Copy types, or a read of a move type).
    Copy(Place),
    /// Moving read; the place is uninitialized afterwards.
    Move(Place),
    Constant(Constant, Ty),
    Function(String, Ty),
    ConstRef(String, Ty),
}

impl Operand {
    #[must_use]
    pub fn ty(&self) -> &Ty {
        match self {
            Self::Copy(place) | Self::Move(place) => &place.ty,
            Self::Constant(_, ty) | Self::Function(_, ty) | Self::ConstRef(_, ty) => ty,
        }
    }

    #[must_use]
    pub const fn place(&self) -> Option<&Place> {
        match self {
            Self::Copy(place) | Self::Move(place) => Some(place),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum AggregateKind {
    Struct {
        name: String,
    },
    Variant {
        enum_name: String,
        variant: String,
        index: usize,
    },
    Array,
    Tuple,
    Range {
        inclusive: bool,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub enum Rvalue {
    Use(Operand),
    Binary(BinaryOp, Operand, Operand),
    Unary(UnaryOp, Operand),
    Borrow {
        /// Unique within the body; ownership tracks borrows by id.
        id: u32,
        mutable: bool,
        place: Place,
    },
    Aggregate(AggregateKind, Vec<Operand>),
    Cast {
        operand: Operand,
        to: Ty,
    },
    /// Length of an array/vector/string place (iteration protocol).
    Len(Place),
    /// Variant discriminant of an enum/Option/Result/bool place.
    Discriminant(Place),
    /// Consuming iteration step: element `index` of the owned
    /// collection in `collection`. The iterator protocol guarantees
    /// each index is produced once, so ownership does not mark the
    /// collection moved.
    IterElement {
        collection: Place,
        index: Operand,
    },
    /// Closure creation: lifted function name plus captured values.
    /// The destination type is the closure type `fn(A) -> B`; the
    /// lifted function's hidden first parameter is
    /// `&mut (capture types...)`.
    Closure {
        function: String,
        captures: Vec<Operand>,
        recursive_capture: Option<usize>,
    },
    /// Build a trait-object fat pointer `{ data, vtable }`.
    /// `methods` are vtable entries in trait declaration order;
    /// empty for reborrows (`&mut dyn` -> `&dyn`, `&Box<dyn>` ->
    /// `&dyn`), which copy the fat pointer. `kind` distinguishes
    /// borrowing in place, moving into a `Box` heap allocation,
    /// and borrowing through a box.
    DynCoerce {
        operand: Operand,
        trait_name: String,
        concrete_ty: Ty,
        methods: Vec<String>,
        kind: DynCoercionKind,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub enum Terminator {
    Goto(BlockId),
    /// Branch on an integer/bool discriminant.
    SwitchInt {
        discr: Operand,
        targets: Vec<(u128, BlockId)>,
        otherwise: BlockId,
    },
    Call {
        func: Operand,
        args: Vec<Operand>,
        destination: Place,
        target: Option<BlockId>,
        span: Span,
    },
    CallVirtual {
        receiver: Operand,
        trait_name: String,
        slot: usize,
        method: String,
        params: Vec<Ty>,
        ret: Ty,
        args: Vec<Operand>,
        destination: Place,
        target: BlockId,
        span: Span,
    },
    Spawn {
        function: String,
        args: Vec<Operand>,
        destination: Place,
        target: BlockId,
        span: Span,
        /// Build a lazy `Future<T>` (arguments captured, task not
        /// started) instead of spawning eagerly.
        lazy: bool,
    },
    Await {
        handle: Operand,
        destination: Place,
        target: BlockId,
        span: Span,
    },
    Return,
    Unreachable,
    Panic {
        message: Operand,
        span: Span,
    },
}

impl Terminator {
    #[must_use]
    pub fn successors(&self) -> Vec<BlockId> {
        match self {
            Self::Goto(target)
            | Self::Spawn { target, .. }
            | Self::Await { target, .. }
            | Self::CallVirtual { target, .. } => {
                vec![*target]
            }
            Self::SwitchInt {
                targets, otherwise, ..
            } => {
                let mut out: Vec<BlockId> = targets.iter().map(|(_, b)| *b).collect();
                out.push(*otherwise);
                out
            }
            Self::Call { target, .. } => target.iter().copied().collect(),
            Self::Return | Self::Unreachable | Self::Panic { .. } => Vec::new(),
        }
    }
}

/// Result of the full front-end pipeline.
#[derive(Debug)]
pub struct PipelineResult {
    pub diagnostics: Vec<Diagnostic>,
    pub hir: Option<nexa_hir::Program>,
    pub mir: Option<Program>,
}

impl PipelineResult {
    #[must_use]
    pub fn has_errors(&self) -> bool {
        self.diagnostics
            .iter()
            .any(|d| d.severity == nexa_source::Severity::Error)
    }
}

/// Run lex + parse + semantic + HIR + MIR + ownership over a source file.
///
/// Later stages are short-circuited when an earlier stage reports errors:
/// parse errors skip semantic analysis, and semantic errors skip
/// HIR/MIR/ownership (so ownership never reports on ill-typed programs).
/// Diagnostics are merged in source order.
#[must_use]
pub fn check_source(file: &SourceFile) -> PipelineResult {
    let parsed = nexa_parser::parse(file);
    if parsed
        .diagnostics
        .iter()
        .any(|d| d.severity == nexa_source::Severity::Error)
    {
        return PipelineResult {
            diagnostics: parsed.diagnostics,
            hir: None,
            mir: None,
        };
    }
    let mut result = check_program(&parsed.program);
    let mut diagnostics = parsed.diagnostics;
    diagnostics.append(&mut result.diagnostics);
    diagnostics.sort_by_key(|d| d.span.start);
    result.diagnostics = diagnostics;
    result
}

/// Run semantic analysis, FFI validation, HIR, MIR and ownership over an
/// already-parsed program. This is the entry point the driver crate
/// (`nexa-driver`) uses after merging modules into one program; spans
/// are whatever the caller assigned (the driver offsets them per file).
#[must_use]
pub fn check_program(program: &nexa_parser::ast::Program) -> PipelineResult {
    let semantic = nexa_semantic::analyze(program);
    if semantic.has_errors() {
        let mut diagnostics = semantic.diagnostics;
        diagnostics.sort_by_key(|d| d.span.start);
        return PipelineResult {
            diagnostics,
            hir: None,
            mir: None,
        };
    }
    let ffi_diagnostics = nexa_ffi::validate(program, &semantic);
    if ffi_diagnostics
        .iter()
        .any(|d| d.severity == nexa_source::Severity::Error)
    {
        let mut diagnostics = ffi_diagnostics;
        diagnostics.sort_by_key(|d| d.span.start);
        return PipelineResult {
            diagnostics,
            hir: None,
            mir: None,
        };
    }
    let hir = nexa_hir::lower(program, &semantic);
    let mir = lower(&hir);
    let mut diagnostics = ownership::analyze(&mir);
    // Monomorphize after ownership analysis: generic bodies are
    // ownership-checked once in generic form (generic parameters are
    // move types, which is conservative for every instantiation),
    // then replaced by concrete clones for both backends.
    let mir = match mono::monomorphize(mir) {
        Ok(mir) => mir,
        Err(mono_diagnostics) => {
            diagnostics.extend(mono_diagnostics);
            diagnostics.sort_by_key(|d| d.span.start);
            return PipelineResult {
                diagnostics,
                hir: Some(hir),
                mir: None,
            };
        }
    };
    diagnostics.sort_by_key(|d| d.span.start);
    PipelineResult {
        diagnostics,
        hir: Some(hir),
        mir: Some(mir),
    }
}

// ---------------------------------------------------------------------------
// Deterministic textual dump (tests and debugging)
// ---------------------------------------------------------------------------

/// Render a MIR program in a stable textual form.
#[must_use]
pub fn dump(program: &Program) -> String {
    let mut out = String::new();
    for body in &program.functions {
        dump_body(body, &mut out);
    }
    out
}

fn dump_body(body: &Body, out: &mut String) {
    let _ = writeln!(
        out,
        "fn {}({}) -> {} {{",
        body.name,
        body.params
            .iter()
            .map(|p| format!("_{}: {}", p.0, body.local_ty(*p)))
            .collect::<Vec<_>>()
            .join(", "),
        body.ret_ty
    );
    for (index, local) in body.locals.iter().enumerate() {
        let name = local.name.as_deref().unwrap_or("");
        let _ = writeln!(out, "    let _{index}: {}; // {name}", local.ty);
    }
    for (index, block) in body.blocks.iter().enumerate() {
        let _ = writeln!(out, "  bb{index}:");
        for stmt in &block.statements {
            let _ = writeln!(out, "    {}", dump_statement(stmt));
        }
        let _ = writeln!(out, "    {}", dump_terminator(&block.terminator));
    }
    let _ = writeln!(out, "}}");
}

fn dump_statement(stmt: &Statement) -> String {
    match &stmt.kind {
        StatementKind::Assign { place, rvalue } => {
            format!("{} = {};", dump_place(place), dump_rvalue(rvalue))
        }
        StatementKind::StorageLive(local) => format!("StorageLive(_{});", local.0),
        StatementKind::StorageDead(local) => format!("StorageDead(_{});", local.0),
        StatementKind::Drop(place) => format!("drop({});", dump_place(place)),
        StatementKind::Nop => "nop;".to_owned(),
    }
}

fn dump_terminator(term: &Terminator) -> String {
    match term {
        Terminator::Goto(target) => format!("goto bb{};", target.0),
        Terminator::SwitchInt {
            discr,
            targets,
            otherwise,
        } => {
            let arms = targets
                .iter()
                .map(|(value, block)| format!("{value} => bb{}", block.0))
                .collect::<Vec<_>>()
                .join(", ");
            format!(
                "switch {} [{arms}, otherwise => bb{}];",
                dump_operand(discr),
                otherwise.0
            )
        }
        Terminator::Call {
            func,
            args,
            destination,
            target,
            ..
        } => format!(
            "{} = {}({}) -> {};",
            dump_place(destination),
            dump_operand(func),
            args.iter().map(dump_operand).collect::<Vec<_>>().join(", "),
            target.map_or_else(|| "unreachable".to_owned(), |t| format!("bb{}", t.0))
        ),
        Terminator::Spawn {
            function,
            args,
            destination,
            target,
            lazy,
            ..
        } => format!(
            "{} = {} {}({}) -> bb{};",
            dump_place(destination),
            if *lazy { "lazy" } else { "spawn" },
            function,
            args.iter().map(dump_operand).collect::<Vec<_>>().join(", "),
            target.0
        ),
        Terminator::Await {
            handle,
            destination,
            target,
            ..
        } => format!(
            "{} = await {} -> bb{};",
            dump_place(destination),
            dump_operand(handle),
            target.0
        ),
        Terminator::CallVirtual {
            receiver,
            trait_name,
            slot,
            method,
            args,
            destination,
            target,
            ..
        } => format!(
            "{} = {}.{}[{}]({}) dyn {} -> bb{};",
            dump_place(destination),
            dump_operand(receiver),
            method,
            slot,
            args.iter().map(dump_operand).collect::<Vec<_>>().join(", "),
            trait_name,
            target.0
        ),
        Terminator::Return => "return;".to_owned(),
        Terminator::Unreachable => "unreachable;".to_owned(),
        Terminator::Panic { message, .. } => format!("panic({});", dump_operand(message)),
    }
}

fn dump_rvalue(rvalue: &Rvalue) -> String {
    match rvalue {
        Rvalue::Use(operand) => dump_operand(operand),
        Rvalue::Binary(op, lhs, rhs) => {
            format!(
                "{} {} {}",
                dump_operand(lhs),
                binary_op_text(*op),
                dump_operand(rhs)
            )
        }
        Rvalue::Unary(op, operand) => format!("{}{}", unary_op_text(*op), dump_operand(operand)),
        Rvalue::Borrow { mutable, place, .. } => format!(
            "&{}{}",
            if *mutable { "mut " } else { "" },
            dump_place(place)
        ),
        Rvalue::Aggregate(kind, fields) => {
            let name = match kind {
                AggregateKind::Struct { name } => name.clone(),
                AggregateKind::Variant {
                    enum_name, variant, ..
                } => format!("{enum_name}::{variant}"),
                AggregateKind::Array => "Array".to_owned(),
                AggregateKind::Tuple => "Tuple".to_owned(),
                AggregateKind::Range { inclusive } => {
                    if *inclusive {
                        "RangeInclusive".to_owned()
                    } else {
                        "Range".to_owned()
                    }
                }
            };
            format!(
                "{name}({})",
                fields
                    .iter()
                    .map(dump_operand)
                    .collect::<Vec<_>>()
                    .join(", ")
            )
        }
        Rvalue::Cast { operand, to } => format!("{} as {to}", dump_operand(operand)),
        Rvalue::Len(place) => format!("len({})", dump_place(place)),
        Rvalue::Discriminant(place) => format!("discriminant({})", dump_place(place)),
        Rvalue::IterElement { collection, index } => {
            format!(
                "iter_element({}, {})",
                dump_place(collection),
                dump_operand(index)
            )
        }
        Rvalue::Closure {
            function, captures, ..
        } => {
            format!(
                "closure {function}({})",
                captures
                    .iter()
                    .map(dump_operand)
                    .collect::<Vec<_>>()
                    .join(", ")
            )
        }
        Rvalue::DynCoerce {
            operand,
            trait_name,
            methods,
            kind,
            ..
        } => format!(
            "{} as {}dyn {trait_name} [{}]",
            dump_operand(operand),
            match kind {
                DynCoercionKind::OwnedBox => "Box<",
                _ => "&",
            },
            methods.join(", ")
        ),
    }
}

fn dump_operand(operand: &Operand) -> String {
    match operand {
        Operand::Copy(place) => dump_place(place),
        Operand::Move(place) => format!("move {}", dump_place(place)),
        Operand::Constant(constant, _) => dump_constant(constant),
        Operand::Function(name, _) | Operand::ConstRef(name, _) => name.clone(),
    }
}

fn dump_constant(constant: &Constant) -> String {
    match constant {
        Constant::Int {
            magnitude,
            negative,
        } => format!("{}{magnitude}", if *negative { "-" } else { "" }),
        Constant::Float(value) => format!("{value:?}"),
        Constant::String(value) => format!("{value:?}"),
        Constant::Char(c) => format!("{c:?}"),
        Constant::Bool(b) => b.to_string(),
        Constant::Unit => "()".to_owned(),
        Constant::Null => "null".to_owned(),
    }
}

fn dump_place(place: &Place) -> String {
    let mut out = format!("_{}", place.local.0);
    for projection in &place.projections {
        match projection {
            Projection::Field { name, .. } => {
                let _ = write!(out, ".{name}");
            }
            Projection::Index(index) => {
                let _ = write!(out, "[{}]", dump_operand(index));
            }
            Projection::Deref => out = format!("(*{out})"),
            Projection::Downcast { variant, .. } => {
                let _ = write!(out, " as {variant}");
            }
        }
    }
    out
}

fn binary_op_text(op: BinaryOp) -> &'static str {
    match op {
        BinaryOp::Add => "+",
        BinaryOp::Sub => "-",
        BinaryOp::Mul => "*",
        BinaryOp::Div => "/",
        BinaryOp::Rem => "%",
        BinaryOp::Eq => "==",
        BinaryOp::NotEq => "!=",
        BinaryOp::Lt => "<",
        BinaryOp::LtEq => "<=",
        BinaryOp::Gt => ">",
        BinaryOp::GtEq => ">=",
        BinaryOp::And => "&&",
        BinaryOp::Or => "||",
        BinaryOp::BitAnd => "&",
        BinaryOp::BitOr => "|",
        BinaryOp::BitXor => "^",
        BinaryOp::Shl => "<<",
        BinaryOp::Shr => ">>",
        BinaryOp::Range => "..",
        BinaryOp::RangeInclusive => "..=",
    }
}

fn unary_op_text(op: UnaryOp) -> &'static str {
    match op {
        UnaryOp::Neg => "-",
        UnaryOp::Not => "!",
        UnaryOp::BitNot => "~",
        UnaryOp::Borrow => "&",
        UnaryOp::BorrowMut => "&mut ",
        UnaryOp::Deref => "*",
    }
}
