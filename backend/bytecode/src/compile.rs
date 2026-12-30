//! MIR-to-bytecode compiler.
//!
//! Unsupported constructs (native FFI, raw pointers, unresolved
//! generic types) are `NX0601` diagnostics, never silent
//! miscompilation. Tasks, channels and resource contracts are
//! supported since Milestone 8: `spawn`/`await` compile to scheduler
//! instructions and the merged resource contract is stored in the
//! module for the VM to enforce. Milestone 9 intrinsics
//! (`__nexa_*`, backing the standard library) compile to
//! `Instruction::Intrinsic`.

use crate::{
    compute_max_stack, AggregateKind as BcAggregateKind, BinOp, Constant, Function, Instruction,
    LineEntry, Module, TypeTag, UnOp, VecOp,
};
use nexa_hir::Constant as HirConstant;
use nexa_mir::{
    AggregateKind, BlockId, Body, Operand, Place, Program, Projection, Rvalue, StatementKind,
    Terminator, TypeDef,
};
use nexa_parser::ast::{BinaryOp, UnaryOp};
use nexa_semantic::Ty;
use nexa_source::{Diagnostic, SourceFile, Span};
use std::collections::HashMap;

/// Compile a MIR program to a bytecode module.
///
/// # Errors
/// Returns `NX0601` diagnostics for constructs the VM target does not
/// support yet.
pub fn compile_mir(mir: &Program, file: &SourceFile) -> Result<Module, Vec<Diagnostic>> {
    compile_mir_mapped(mir, &|span| file.line_col(span.start))
}

/// Like [`compile_mir`], but source positions for the line table come
/// from `line_of`. The driver uses this for multi-module programs,
/// whose spans are offset per file, so each instruction still maps to
/// the right line in its own file.
///
/// # Errors
/// Returns `NX0601` diagnostics for constructs the VM target does not
/// support yet.
pub fn compile_mir_mapped(
    mir: &Program,
    line_of: &dyn Fn(Span) -> (u32, u32),
) -> Result<Module, Vec<Diagnostic>> {
    let mut compiler = Compiler {
        mir,
        line_of,
        constants: Vec::new(),
        constant_ids: HashMap::new(),
        function_ids: mir
            .functions
            .iter()
            .enumerate()
            .filter_map(|(index, body)| u32::try_from(index).ok().map(|i| (body.name.clone(), i)))
            .collect(),
        diagnostics: Vec::new(),
    };
    for extern_fn in &mir.extern_functions {
        compiler.unsupported(
            &format!(
                "extern function `{}` (native FFI) cannot run on the VM target",
                extern_fn.name
            ),
            extern_fn.span,
        );
    }
    let mut functions = Vec::new();
    for body in &mir.functions {
        functions.push(compiler.compile_body(body));
    }
    if compiler.diagnostics.is_empty() {
        Ok(Module {
            name: mir.module.clone(),
            constants: compiler.constants,
            functions,
            entry: compiler.function_ids.get("main").copied(),
            resources: nexa_runtime::ResourceContract::from_resources(&mir.resources),
        })
    } else {
        Err(compiler.diagnostics)
    }
}

struct Compiler<'a> {
    mir: &'a Program,
    line_of: &'a dyn Fn(Span) -> (u32, u32),
    constants: Vec<Constant>,
    constant_ids: HashMap<String, u32>,
    function_ids: HashMap<String, u32>,
    diagnostics: Vec<Diagnostic>,
}

struct BodyCompiler<'a, 'b> {
    compiler: &'b mut Compiler<'a>,
    body: &'b Body,
    code: Vec<u8>,
    lines: Vec<LineEntry>,
    fixups: Vec<(usize, BlockId)>,
    block_offsets: HashMap<BlockId, u32>,
}

impl Compiler<'_> {
    fn unsupported(&mut self, what: &str, span: Span) {
        self.diagnostics.push(
            Diagnostic::error(
                "NX0601",
                format!("{what} is not supported on the VM target yet"),
                span,
            )
            .with_help("build with --target native, or remove the construct"),
        );
    }

    fn constant(&mut self, constant: Constant) -> u32 {
        let key = format!("{constant:?}");
        if let Some(id) = self.constant_ids.get(&key) {
            return *id;
        }
        let id = u32::try_from(self.constants.len()).unwrap_or(u32::MAX);
        self.constants.push(constant);
        self.constant_ids.insert(key, id);
        id
    }

    fn compile_body(&mut self, body: &Body) -> Function {
        for local in &body.locals {
            self.check_ty_supported(&local.ty, local.span);
        }
        let mut bc = BodyCompiler {
            compiler: self,
            body,
            code: Vec::new(),
            lines: Vec::new(),
            fixups: Vec::new(),
            block_offsets: HashMap::new(),
        };
        for (index, block) in body.blocks.iter().enumerate() {
            let block_id = BlockId(u32::try_from(index).unwrap_or(u32::MAX));
            bc.block_offsets
                .insert(block_id, u32::try_from(bc.code.len()).unwrap_or(u32::MAX));
            for statement in &block.statements {
                bc.statement(statement);
            }
            bc.terminator(&block.terminator);
        }
        for (pos, target) in &bc.fixups {
            let addr = bc.block_offsets.get(target).copied().unwrap_or(0);
            bc.code[*pos..*pos + 4].copy_from_slice(&addr.to_le_bytes());
        }
        Function {
            name: body.name.clone(),
            is_task: body.is_task,
            arity: u16::try_from(body.params.len()).unwrap_or(u16::MAX),
            locals: u16::try_from(body.locals.len()).unwrap_or(u16::MAX),
            max_stack: compute_max_stack(&bc.code),
            code: bc.code,
            lines: bc.lines,
        }
    }

    fn check_ty_supported(&mut self, ty: &Ty, span: Span) {
        match ty {
            Ty::Pointer { .. } => self.unsupported("raw pointers", span),
            Ty::TaskHandle(inner) => self.check_ty_supported(inner, span),
            Ty::FnPointer { extern_c: true, .. } => {
                self.unsupported("extern \"C\" function pointers", span);
            }
            Ty::Named { name, args } => {
                if !matches!(
                    name.as_str(),
                    "Option" | "Result" | "Vector" | "Channel" | "Future" | "Box"
                ) && !self.mir.type_defs.contains_key(name)
                {
                    self.unsupported(&format!("generic or unresolved type `{name}`"), span);
                }
                for arg in args {
                    self.check_ty_supported(arg, span);
                }
            }
            Ty::Reference { inner, .. }
            | Ty::Array { element: inner, .. }
            | Ty::Range { element: inner, .. } => {
                self.check_ty_supported(inner, span);
            }
            Ty::Tuple(items) => {
                for item in items {
                    self.check_ty_supported(item, span);
                }
            }
            Ty::Fn { params, ret, .. } | Ty::FnPointer { params, ret, .. } => {
                for param in params {
                    self.check_ty_supported(param, span);
                }
                self.check_ty_supported(ret, span);
            }
            _ => {}
        }
    }

    fn is_copy_ty(&self, ty: &Ty, depth: usize) -> bool {
        if depth > 32 {
            return false;
        }
        match ty {
            Ty::Unit
            | Ty::Bool
            | Ty::Char
            | Ty::Int(_)
            | Ty::Float(_)
            | Ty::Reference { .. }
            | Ty::Fn { .. }
            | Ty::Pointer { .. } => true,
            // Closures own their captured environment: move types.
            // Only thin `extern "C"` function pointers are Copy.
            Ty::FnPointer { extern_c, .. } => *extern_c,
            Ty::Str | Ty::TaskHandle(_) | Ty::Unknown | Ty::Dyn(_) => false,
            Ty::Range { element, .. } | Ty::Array { element, .. } => {
                self.is_copy_ty(element, depth + 1)
            }
            Ty::Tuple(items) => items.iter().all(|t| self.is_copy_ty(t, depth + 1)),
            Ty::Named { name, args } => match name.as_str() {
                "Option" | "Result" => args.iter().all(|t| self.is_copy_ty(t, depth + 1)),
                "Vector" | "Channel" | "Future" | "Box" => false,
                _ => match self.mir.type_defs.get(name) {
                    Some(TypeDef::Struct { fields, .. }) => {
                        fields.iter().all(|(_, t)| self.is_copy_ty(t, depth + 1))
                    }
                    Some(TypeDef::Enum { variants, .. }) => {
                        variants.iter().all(|(_, info)| match info {
                            nexa_semantic::VariantInfo::Unit => true,
                            nexa_semantic::VariantInfo::Tuple(tys) => {
                                tys.iter().all(|t| self.is_copy_ty(t, depth + 1))
                            }
                            nexa_semantic::VariantInfo::Struct(fields) => {
                                fields.iter().all(|(_, t)| self.is_copy_ty(t, depth + 1))
                            }
                        })
                    }
                    None => false,
                },
            },
        }
    }
}

fn type_tag(ty: &Ty) -> TypeTag {
    match ty {
        Ty::Unit => TypeTag::Unit,
        Ty::Bool => TypeTag::Bool,
        Ty::Char => TypeTag::Char,
        Ty::Str => TypeTag::Str,
        Ty::Int(int) => TypeTag::Int(*int),
        Ty::Float(float) => TypeTag::Float(*float),
        _ => TypeTag::Other,
    }
}

fn is_aggregate_like(ty: &Ty) -> bool {
    matches!(
        ty,
        Ty::Named { .. } | Ty::Array { .. } | Ty::Tuple(_) | Ty::Range { .. }
    )
}

impl BodyCompiler<'_, '_> {
    fn emit(&mut self, instr: Instruction, span: Span) {
        let offset = u32::try_from(self.code.len()).unwrap_or(u32::MAX);
        let (line, column) = (self.compiler.line_of)(span);
        if self.lines.last().map(|e| (e.line, e.column)) != Some((line, column)) {
            self.lines.push(LineEntry {
                offset,
                line,
                column,
            });
        }
        instr.encode(&mut self.code);
    }

    fn emit_jump(&mut self, make: fn(u32) -> Instruction, target: BlockId, span: Span) {
        let pos = self.code.len() + 1;
        self.emit(make(0), span);
        self.fixups.push((pos, target));
    }

    fn statement(&mut self, statement: &nexa_mir::Statement) {
        match &statement.kind {
            StatementKind::Assign { place, rvalue } => {
                if place.projections.is_empty() {
                    self.rvalue(rvalue, statement.span, Some(&place.ty));
                    self.emit(
                        Instruction::StoreLocal(u16::try_from(place.local.0).unwrap_or(u16::MAX)),
                        statement.span,
                    );
                } else {
                    self.place_address(place);
                    self.rvalue(rvalue, statement.span, Some(&place.ty));
                    self.emit(Instruction::StoreRef, statement.span);
                }
            }
            StatementKind::StorageLive(_)
            | StatementKind::StorageDead(_)
            | StatementKind::Drop(_)
            | StatementKind::Nop => {}
        }
    }

    #[allow(clippy::too_many_lines)]
    fn terminator(&mut self, terminator: &Terminator) {
        match terminator {
            Terminator::Goto(target) => {
                self.emit_jump(Instruction::Jump, *target, self.body.span);
            }
            Terminator::SwitchInt {
                discr,
                targets,
                otherwise,
            } => {
                let span = discr.place().map_or(self.body.span, |p| p.span);
                self.operand(discr);
                for (value, target) in targets {
                    self.emit(Instruction::Dup, span);
                    let constant = self.compiler.constant(Constant::Int {
                        magnitude: *value,
                        negative: false,
                        tag: type_tag(discr.ty()),
                    });
                    self.emit(Instruction::Const(constant), span);
                    self.emit(Instruction::Binary(BinOp::Eq, type_tag(discr.ty())), span);
                    // Skip the taken-arm jump when not equal.
                    let skip_pos = self.code.len() + 1;
                    self.emit(Instruction::JumpIfFalse(0), span);
                    self.emit(Instruction::Pop, span);
                    self.emit_jump(Instruction::Jump, *target, span);
                    let next = u32::try_from(self.code.len()).unwrap_or(u32::MAX);
                    self.code[skip_pos..skip_pos + 4].copy_from_slice(&next.to_le_bytes());
                }
                self.emit(Instruction::Pop, span);
                self.emit_jump(Instruction::Jump, *otherwise, span);
            }
            Terminator::Call {
                func,
                args,
                destination,
                target,
                span,
            } => self.call(func, args, destination, *target, *span),
            Terminator::CallVirtual {
                receiver,
                slot,
                params,
                args,
                destination,
                target,
                span,
                ..
            } => {
                if !destination.projections.is_empty() {
                    self.place_address(destination);
                }
                self.operand(receiver);
                for (arg, param) in args
                    .iter()
                    .zip(params.iter().map(Some).chain(std::iter::repeat(None)))
                {
                    self.operand_as(arg, param, *span);
                }
                self.emit(
                    Instruction::CallVirtual {
                        slot: u16::try_from(*slot).unwrap_or(u16::MAX),
                        argc: u8::try_from(args.len()).unwrap_or(u8::MAX),
                    },
                    *span,
                );
                self.store_destination(destination, *span);
                self.emit_jump(Instruction::Jump, *target, *span);
            }
            Terminator::Spawn {
                function,
                args,
                destination,
                target,
                span,
                lazy,
            } => {
                if !destination.projections.is_empty() {
                    self.place_address(destination);
                }
                if let Some(index) = self.compiler.function_ids.get(function).copied() {
                    {
                        let param_tys: Vec<Ty> = self
                            .compiler
                            .mir
                            .functions
                            .iter()
                            .find(|body| body.name == *function)
                            .map(|body| {
                                body.params
                                    .iter()
                                    .filter_map(|param| body.locals.get(param.0 as usize))
                                    .map(|local| local.ty.clone())
                                    .collect()
                            })
                            .unwrap_or_default();
                        for (arg, param) in args
                            .iter()
                            .zip(param_tys.iter().map(Some).chain(std::iter::repeat(None)))
                        {
                            self.operand_as(arg, param, *span);
                        }
                        let func_index = u16::try_from(index).unwrap_or(u16::MAX);
                        let argc = u8::try_from(args.len()).unwrap_or(u8::MAX);
                        self.emit(
                            if *lazy {
                                Instruction::MakeFuture(func_index, argc)
                            } else {
                                Instruction::Spawn(func_index, argc)
                            },
                            *span,
                        );
                        self.store_destination(destination, *span);
                        self.emit_jump(Instruction::Jump, *target, *span);
                    }
                } else {
                    self.compiler.unsupported(
                        &format!("spawn of unknown task function `{function}`"),
                        *span,
                    );
                    self.emit(Instruction::Trap, *span);
                }
            }
            Terminator::Await {
                handle,
                destination,
                target,
                span,
            } => {
                if !destination.projections.is_empty() {
                    self.place_address(destination);
                }
                self.operand(handle);
                self.emit(Instruction::Await, *span);
                self.store_destination(destination, *span);
                self.emit_jump(Instruction::Jump, *target, *span);
            }
            Terminator::Return => {
                self.emit(Instruction::LoadLocal(0), self.body.span);
                self.emit(Instruction::Return, self.body.span);
            }
            Terminator::Unreachable => {
                self.emit(Instruction::Trap, self.body.span);
            }
            Terminator::Panic { message, span } => {
                self.operand(message);
                self.emit(Instruction::Panic, *span);
            }
        }
    }

    #[allow(clippy::too_many_lines)]
    fn call(
        &mut self,
        func: &Operand,
        args: &[Operand],
        destination: &Place,
        target: Option<BlockId>,
        span: Span,
    ) {
        if let Operand::Function(name, _) = func {
            match name.as_str() {
                "print" => {
                    if let Some(arg) = args.first() {
                        let tag = type_tag(arg.ty());
                        self.operand(arg);
                        self.emit(Instruction::Print(tag), span);
                    }
                    let unit = self.compiler.constant(Constant::Unit);
                    self.emit(Instruction::Const(unit), span);
                    self.store_destination(destination, span);
                    self.jump_target(target, span);
                    return;
                }
                "panic" => {
                    if let Some(arg) = args.first() {
                        self.operand(arg);
                    } else {
                        let empty = self.compiler.constant(Constant::Str("panic".to_owned()));
                        self.emit(Instruction::Const(empty), span);
                    }
                    self.emit(Instruction::Panic, span);
                    return;
                }
                "is_null" => {
                    self.compiler
                        .unsupported("is_null (raw pointers are native-only)", span);
                    self.emit(Instruction::Trap, span);
                    return;
                }
                "sleep_ms"
                | "yield_now"
                | "channel"
                | "channel_bounded"
                | "channel_send"
                | "channel_recv"
                | "channel_try_recv"
                | "channel_recv_timeout"
                | "channel_close"
                | "channel_clone"
                | "task_cancel"
                | "task_is_done"
                | "future_spawn"
                | "task_await_timeout" => {
                    if !destination.projections.is_empty() {
                        self.place_address(destination);
                    }
                    for arg in args {
                        self.operand(arg);
                    }
                    let instr = match name.as_str() {
                        "sleep_ms" => Instruction::SleepMs,
                        "yield_now" => Instruction::YieldNow,
                        "channel" => Instruction::ChannelNew,
                        "channel_bounded" => Instruction::ChannelBounded,
                        "channel_send" => Instruction::ChannelSend,
                        "channel_recv" => Instruction::ChannelRecv,
                        "channel_try_recv" => Instruction::ChannelTryRecv,
                        "channel_recv_timeout" => Instruction::ChannelRecvTimeout,
                        "channel_close" => Instruction::ChannelClose,
                        "channel_clone" => Instruction::ChannelClone,
                        "task_cancel" => Instruction::TaskCancel,
                        "future_spawn" => Instruction::FutureSpawn,
                        "task_await_timeout" => Instruction::TaskAwaitTimeout,
                        _ => Instruction::TaskIsDone,
                    };
                    self.emit(instr, span);
                    self.store_destination(destination, span);
                    self.jump_target(target, span);
                    return;
                }
                "__nexa_sleep_ms" | "__nexa_yield_now" => {
                    if !destination.projections.is_empty() {
                        self.place_address(destination);
                    }
                    for arg in args {
                        self.operand(arg);
                    }
                    self.emit(
                        if name == "__nexa_sleep_ms" {
                            Instruction::SleepMs
                        } else {
                            Instruction::YieldNow
                        },
                        span,
                    );
                    self.store_destination(destination, span);
                    self.jump_target(target, span);
                    return;
                }
                _ if nexa_semantic::intrinsics::generic_vec_op(name).is_some() => {
                    if !destination.projections.is_empty() {
                        self.place_address(destination);
                    }
                    for arg in args {
                        self.operand(arg);
                    }
                    let op = match nexa_semantic::intrinsics::generic_vec_op(name) {
                        Some(nexa_semantic::intrinsics::GenericVecOp::Len) => VecOp::Len,
                        Some(nexa_semantic::intrinsics::GenericVecOp::Push) => VecOp::Push,
                        Some(nexa_semantic::intrinsics::GenericVecOp::Pop) => VecOp::Pop,
                        Some(nexa_semantic::intrinsics::GenericVecOp::Set) => VecOp::Set,
                        _ => VecOp::Swap,
                    };
                    self.emit(
                        Instruction::VectorOp(op, u8::try_from(args.len()).unwrap_or(u8::MAX)),
                        span,
                    );
                    self.store_destination(destination, span);
                    self.jump_target(target, span);
                    return;
                }
                _ if nexa_semantic::intrinsics::lookup(name).is_some() => {
                    if !destination.projections.is_empty() {
                        self.place_address(destination);
                    }
                    for arg in args {
                        self.operand(arg);
                    }
                    let id = nexa_semantic::intrinsics::index_of(name).unwrap_or(u16::MAX);
                    self.emit(
                        Instruction::Intrinsic(id, u8::try_from(args.len()).unwrap_or(u8::MAX)),
                        span,
                    );
                    self.store_destination(destination, span);
                    self.jump_target(target, span);
                    return;
                }
                _ => {}
            }
        }
        if !destination.projections.is_empty() {
            self.place_address(destination);
        }
        let arg_count = u8::try_from(args.len()).unwrap_or(u8::MAX);
        let param_tys: Vec<Ty> = match func.ty() {
            Ty::Fn { params, .. } | Ty::FnPointer { params, .. } => params.clone(),
            _ => Vec::new(),
        };
        match func {
            Operand::Function(name, _) => {
                if let Some(index) = self.compiler.function_ids.get(name).copied() {
                    for (arg, param) in args
                        .iter()
                        .zip(param_tys.iter().map(Some).chain(std::iter::repeat(None)))
                    {
                        self.operand_as(arg, param, span);
                    }
                    self.emit(
                        Instruction::Call(u16::try_from(index).unwrap_or(u16::MAX), arg_count),
                        span,
                    );
                } else {
                    self.compiler.unsupported(
                        &format!("call to unknown or extern function `{name}`"),
                        span,
                    );
                    self.emit(Instruction::Trap, span);
                    return;
                }
            }
            other => {
                self.operand(other);
                for (arg, param) in args
                    .iter()
                    .zip(param_tys.iter().map(Some).chain(std::iter::repeat(None)))
                {
                    self.operand_as(arg, param, span);
                }
                self.emit(Instruction::CallIndirect(arg_count), span);
            }
        }
        self.store_destination(destination, span);
        self.jump_target(target, span);
    }

    fn store_destination(&mut self, destination: &Place, span: Span) {
        if destination.projections.is_empty() {
            self.emit(
                Instruction::StoreLocal(u16::try_from(destination.local.0).unwrap_or(u16::MAX)),
                span,
            );
        } else {
            self.emit(Instruction::StoreRef, span);
        }
    }

    fn jump_target(&mut self, target: Option<BlockId>, span: Span) {
        match target {
            Some(block) => self.emit_jump(Instruction::Jump, block, span),
            None => self.emit(Instruction::Trap, span),
        }
    }

    #[allow(clippy::too_many_lines)]
    fn rvalue(&mut self, rvalue: &Rvalue, span: Span, expected: Option<&Ty>) {
        match rvalue {
            Rvalue::Use(operand) => self.operand_as(operand, expected, span),
            Rvalue::Binary(op, lhs, rhs) => {
                let Some(binop) = convert_binop(*op) else {
                    self.compiler
                        .unsupported(&format!("operator {op:?} in MIR"), span);
                    let unit = self.compiler.constant(Constant::Unit);
                    self.emit(Instruction::Const(unit), span);
                    return;
                };
                self.operand(lhs);
                self.operand(rhs);
                self.emit(Instruction::Binary(binop, type_tag(lhs.ty())), span);
            }
            Rvalue::Unary(op, operand) => {
                let unop = match op {
                    UnaryOp::Neg => UnOp::Neg,
                    UnaryOp::Not => UnOp::Not,
                    UnaryOp::BitNot => UnOp::BitNot,
                    UnaryOp::Borrow | UnaryOp::BorrowMut | UnaryOp::Deref => {
                        self.compiler
                            .unsupported(&format!("unary operator {op:?} in MIR"), span);
                        let unit = self.compiler.constant(Constant::Unit);
                        self.emit(Instruction::Const(unit), span);
                        return;
                    }
                };
                self.operand(operand);
                self.emit(Instruction::Unary(unop, type_tag(operand.ty())), span);
            }
            Rvalue::Borrow { place, .. } => self.place_address(place),
            Rvalue::Aggregate(kind, fields) => {
                let field_tys = self.aggregate_field_tys(kind, expected, fields.len());
                for (field, field_ty) in fields.iter().zip(field_tys.iter()) {
                    self.operand_as(field, field_ty.as_ref(), span);
                }
                let is_vector_literal = matches!(kind, AggregateKind::Array)
                    && matches!(expected, Some(Ty::Named { name, .. }) if name == "Vector");
                let (bc_kind, name, variant) = match kind {
                    AggregateKind::Struct { name } => (BcAggregateKind::Struct, name.clone(), -1),
                    AggregateKind::Variant {
                        enum_name, index, ..
                    } => (
                        BcAggregateKind::Variant,
                        enum_name.clone(),
                        i32::try_from(*index).unwrap_or(-1),
                    ),
                    AggregateKind::Array if is_vector_literal => {
                        (BcAggregateKind::Vector, String::new(), -1)
                    }
                    AggregateKind::Array => (BcAggregateKind::Array, String::new(), -1),
                    AggregateKind::Tuple => (BcAggregateKind::Tuple, String::new(), -1),
                    AggregateKind::Range { inclusive } => (
                        if *inclusive {
                            BcAggregateKind::RangeInclusive
                        } else {
                            BcAggregateKind::Range
                        },
                        String::new(),
                        -1,
                    ),
                };
                let name_const = self.compiler.constant(Constant::Str(name));
                self.emit(
                    Instruction::MakeAggregate {
                        kind: bc_kind,
                        name_const,
                        variant,
                        count: u16::try_from(fields.len()).unwrap_or(u16::MAX),
                    },
                    span,
                );
            }
            Rvalue::Closure {
                function,
                captures,
                recursive_capture,
            } => {
                for capture in captures {
                    self.operand(capture);
                }
                if let Some(index) = self.compiler.function_ids.get(function).copied() {
                    self.emit(
                        Instruction::MakeClosure {
                            func: u16::try_from(index).unwrap_or(u16::MAX),
                            captures: u16::try_from(captures.len()).unwrap_or(u16::MAX),
                            recursive: recursive_capture
                                .map(|i| u16::try_from(i).unwrap_or(u16::MAX)),
                        },
                        span,
                    );
                } else {
                    self.compiler
                        .unsupported(&format!("closure function `{function}`"), span);
                    let unit = self.compiler.constant(Constant::Unit);
                    self.emit(Instruction::Const(unit), span);
                }
            }
            Rvalue::DynCoerce {
                operand,
                concrete_ty,
                methods,
                kind,
                ..
            } => {
                self.operand(operand);
                match kind {
                    nexa_semantic::DynCoercionKind::BorrowBox => {
                        // `&Box<dyn>` -> `&dyn`: load the fat pointer
                        // out of the borrowed box cell.
                        self.emit(Instruction::LoadRef, span);
                    }
                    nexa_semantic::DynCoercionKind::Borrow if matches!(concrete_ty, Ty::Dyn(_)) => {
                        // Reborrow `&mut dyn` -> `&dyn`: fat copy.
                    }
                    kind => {
                        let mut entries: Vec<u32> = Vec::new();
                        for method in methods {
                            if let Some(index) = self.compiler.function_ids.get(method).copied() {
                                entries.push(index);
                            } else {
                                self.compiler
                                    .unsupported(&format!("vtable method `{method}`"), span);
                                entries.push(0);
                            }
                        }
                        let vtable_const = self.compiler.constant(Constant::VTable(entries));
                        self.emit(
                            if *kind == nexa_semantic::DynCoercionKind::OwnedBox {
                                Instruction::MakeBoxDyn { vtable_const }
                            } else {
                                Instruction::MakeDyn { vtable_const }
                            },
                            span,
                        );
                    }
                }
            }
            Rvalue::Cast { operand, to } => {
                let from = type_tag(operand.ty());
                let target = type_tag(to);
                if from == TypeTag::Other || target == TypeTag::Other {
                    self.compiler
                        .unsupported(&format!("cast from {} to {to}", operand.ty()), span);
                }
                self.operand(operand);
                self.emit(Instruction::Cast(from, target), span);
            }
            Rvalue::Len(place) => {
                self.place_shared(place);
                self.emit(Instruction::Len, span);
            }
            Rvalue::Discriminant(place) => {
                self.place_shared(place);
                self.emit(Instruction::Discriminant, span);
            }
            Rvalue::IterElement { collection, index } => {
                self.place_shared(collection);
                self.operand(index);
                self.emit(Instruction::IterElement, span);
            }
        }
    }

    /// Push an operand, coercing a plain function item to a closure
    /// value when the destination type is a closure type.
    fn operand_as(&mut self, operand: &Operand, expected: Option<&Ty>, span: Span) {
        self.operand(operand);
        if matches!(operand.ty(), Ty::Fn { .. })
            && matches!(
                expected,
                Some(Ty::FnPointer {
                    extern_c: false,
                    ..
                })
            )
        {
            self.emit(Instruction::FnToClosure, span);
        }
    }

    fn aggregate_field_tys(
        &self,
        kind: &AggregateKind,
        expected: Option<&Ty>,
        count: usize,
    ) -> Vec<Option<Ty>> {
        let tys: Vec<Ty> = match kind {
            AggregateKind::Struct { name } => match self.compiler.mir.type_defs.get(name) {
                Some(TypeDef::Struct { fields, .. }) => {
                    fields.iter().map(|(_, ty)| ty.clone()).collect()
                }
                _ => Vec::new(),
            },
            AggregateKind::Variant {
                enum_name, index, ..
            } => match self.compiler.mir.type_defs.get(enum_name) {
                Some(TypeDef::Enum { variants, .. }) => variants
                    .get(*index)
                    .map(|(_, info)| match info {
                        nexa_semantic::VariantInfo::Unit => Vec::new(),
                        nexa_semantic::VariantInfo::Tuple(tys) => tys.clone(),
                        nexa_semantic::VariantInfo::Struct(fields) => {
                            fields.iter().map(|(_, ty)| ty.clone()).collect()
                        }
                    })
                    .unwrap_or_default(),
                _ => Vec::new(),
            },
            AggregateKind::Tuple => match expected {
                Some(Ty::Tuple(items)) => items.clone(),
                _ => Vec::new(),
            },
            AggregateKind::Array => {
                let element = match expected {
                    Some(Ty::Array { element, .. }) => Some((**element).clone()),
                    Some(Ty::Named { name, args }) if name == "Vector" => args.first().cloned(),
                    _ => None,
                };
                return vec![element; count];
            }
            AggregateKind::Range { .. } => match expected {
                Some(Ty::Range { element, .. }) => vec![(**element).clone(); count],
                _ => Vec::new(),
            },
        };
        (0..count).map(|i| tys.get(i).cloned()).collect()
    }

    fn operand(&mut self, operand: &Operand) {
        match operand {
            Operand::Copy(place) => self.place_read(place, false),
            Operand::Move(place) => self.place_read(place, true),
            Operand::Constant(constant, ty) => {
                let span = self.body.span;
                if let Some(value) = convert_constant(constant, ty) {
                    let id = self.compiler.constant(value);
                    self.emit(Instruction::Const(id), span);
                } else {
                    self.compiler.unsupported("null raw pointer constant", span);
                    let unit = self.compiler.constant(Constant::Unit);
                    self.emit(Instruction::Const(unit), span);
                }
            }
            Operand::Function(name, _) => {
                let span = self.body.span;
                if let Some(index) = self.compiler.function_ids.get(name).copied() {
                    let id = self.compiler.constant(Constant::Function(index));
                    self.emit(Instruction::Const(id), span);
                } else {
                    self.compiler.unsupported(
                        &format!("function value `{name}` (extern or unknown)"),
                        span,
                    );
                    let unit = self.compiler.constant(Constant::Unit);
                    self.emit(Instruction::Const(unit), span);
                }
            }
            Operand::ConstRef(name, ty) => {
                let span = self.body.span;
                if let Some(value) = self.eval_const_ref(name, ty, 0) {
                    let id = self.compiler.constant(value);
                    self.emit(Instruction::Const(id), span);
                } else {
                    self.compiler.unsupported(
                        &format!("constant `{name}` with a non-constant initializer"),
                        span,
                    );
                    let unit = self.compiler.constant(Constant::Unit);
                    self.emit(Instruction::Const(unit), span);
                }
            }
        }
    }

    fn eval_const_ref(&mut self, name: &str, ty: &Ty, depth: usize) -> Option<Constant> {
        if depth > 16 {
            return None;
        }
        let def = self
            .compiler
            .mir
            .constants
            .iter()
            .find(|c| c.name == name)?;
        let expr = def.value.clone();
        let _ = ty;
        self.eval_const_expr(&expr, depth)
    }

    fn eval_const_expr(&mut self, expr: &nexa_hir::Expr, depth: usize) -> Option<Constant> {
        use nexa_hir::ExprKind;
        match &expr.kind {
            ExprKind::Const(constant) => convert_constant(constant, &expr.ty),
            ExprKind::ConstRef(name) => self.eval_const_ref(name, &expr.ty, depth + 1),
            ExprKind::Unary { op, operand } => {
                let value = self.eval_const_expr(operand, depth + 1)?;
                match (op, value) {
                    (
                        UnaryOp::Neg,
                        Constant::Int {
                            magnitude,
                            negative,
                            tag,
                        },
                    ) => Some(Constant::Int {
                        magnitude,
                        negative: !negative && magnitude != 0,
                        tag,
                    }),
                    (UnaryOp::Neg, Constant::Float(v)) => Some(Constant::Float(-v)),
                    (UnaryOp::Not, Constant::Bool(v)) => Some(Constant::Bool(!v)),
                    (
                        UnaryOp::BitNot,
                        Constant::Int {
                            magnitude,
                            negative,
                            tag,
                        },
                    ) => {
                        let int = const_int_value(&Constant::Int {
                            magnitude,
                            negative,
                            tag,
                        })?;
                        let value = !int;
                        Some(Constant::Int {
                            magnitude: value.unsigned_abs(),
                            negative: value < 0,
                            tag,
                        })
                    }
                    _ => None,
                }
            }
            ExprKind::Binary { op, lhs, rhs } => {
                let left = self.eval_const_expr(lhs, depth + 1)?;
                let right = self.eval_const_expr(rhs, depth + 1)?;
                eval_const_binary(*op, &left, &right)
            }
            _ => None,
        }
    }

    /// Push the place's value. `moving` resets a plain local; Copy
    /// aggregates are deep-cloned so later mutation cannot alias.
    fn place_read(&mut self, place: &Place, moving: bool) {
        if place.projections.is_empty() {
            let local = u16::try_from(place.local.0).unwrap_or(u16::MAX);
            self.emit(
                if moving {
                    Instruction::MoveLocal(local)
                } else {
                    Instruction::LoadLocal(local)
                },
                place.span,
            );
        } else if let Some((base, index)) = string_index(place) {
            self.place_shared(&base);
            self.operand(&index);
            self.emit(Instruction::IndexValue, place.span);
            return;
        } else {
            self.place_address(place);
            self.emit(Instruction::LoadRef, place.span);
        }
        if !moving && is_aggregate_like(&place.ty) && self.compiler.is_copy_ty(&place.ty, 0) {
            self.emit(Instruction::DeepClone, place.span);
        }
    }

    /// Push the place's value sharing aggregates (for len/discriminant/
    /// iteration, which only read).
    fn place_shared(&mut self, place: &Place) {
        if place.projections.is_empty() {
            self.emit(
                Instruction::LoadLocal(u16::try_from(place.local.0).unwrap_or(u16::MAX)),
                place.span,
            );
        } else if let Some((base, index)) = string_index(place) {
            self.place_shared(&base);
            self.operand(&index);
            self.emit(Instruction::IndexValue, place.span);
        } else {
            self.place_address(place);
            self.emit(Instruction::LoadRef, place.span);
        }
    }

    /// Push a reference to the place's cell.
    fn place_address(&mut self, place: &Place) {
        self.emit(
            Instruction::LocalRef(u16::try_from(place.local.0).unwrap_or(u16::MAX)),
            place.span,
        );
        for projection in &place.projections {
            match projection {
                Projection::Field { index, .. } => {
                    self.emit(
                        Instruction::FieldRef(u16::try_from(*index).unwrap_or(u16::MAX)),
                        place.span,
                    );
                }
                Projection::Index(index) => {
                    self.operand(index);
                    self.emit(Instruction::IndexRef, place.span);
                }
                Projection::Deref => self.emit(Instruction::DerefRef, place.span),
                Projection::Downcast { index, .. } => {
                    self.emit(
                        Instruction::DowncastRef(u16::try_from(*index).unwrap_or(u16::MAX)),
                        place.span,
                    );
                }
            }
        }
    }
}

/// `place` is `string[index]` (char access has no cell to reference).
fn string_index(place: &Place) -> Option<(Place, Operand)> {
    let (last, rest) = place.projections.split_last()?;
    if let Projection::Index(index) = last {
        // The base type is not stored on the place; char result from an
        // index projection is string indexing in this language version
        // (arrays of char also produce char, and IndexValue handles
        // both, so this path is correct either way).
        if matches!(place.ty, Ty::Char) {
            let base = Place {
                local: place.local,
                projections: rest.to_vec(),
                ty: Ty::Str,
                span: place.span,
            };
            return Some((base, index.clone()));
        }
    }
    None
}

fn convert_binop(op: BinaryOp) -> Option<BinOp> {
    Some(match op {
        BinaryOp::Add => BinOp::Add,
        BinaryOp::Sub => BinOp::Sub,
        BinaryOp::Mul => BinOp::Mul,
        BinaryOp::Div => BinOp::Div,
        BinaryOp::Rem => BinOp::Rem,
        BinaryOp::Eq => BinOp::Eq,
        BinaryOp::NotEq => BinOp::NotEq,
        BinaryOp::Lt => BinOp::Lt,
        BinaryOp::LtEq => BinOp::LtEq,
        BinaryOp::Gt => BinOp::Gt,
        BinaryOp::GtEq => BinOp::GtEq,
        BinaryOp::BitAnd => BinOp::BitAnd,
        BinaryOp::BitOr => BinOp::BitOr,
        BinaryOp::BitXor => BinOp::BitXor,
        BinaryOp::Shl => BinOp::Shl,
        BinaryOp::Shr => BinOp::Shr,
        BinaryOp::And | BinaryOp::Or | BinaryOp::Range | BinaryOp::RangeInclusive => return None,
    })
}

fn convert_constant(constant: &HirConstant, ty: &Ty) -> Option<Constant> {
    Some(match constant {
        HirConstant::Int {
            magnitude,
            negative,
        } => Constant::Int {
            magnitude: *magnitude,
            negative: *negative,
            tag: type_tag(ty),
        },
        HirConstant::Float(value) => Constant::Float(*value),
        HirConstant::String(value) => Constant::Str(value.clone()),
        HirConstant::Char(c) => Constant::Char(*c),
        HirConstant::Bool(value) => Constant::Bool(*value),
        HirConstant::Unit => Constant::Unit,
        HirConstant::Null => return None,
    })
}

fn const_int_value(constant: &Constant) -> Option<i128> {
    match constant {
        Constant::Int {
            magnitude,
            negative,
            ..
        } => {
            let value = i128::try_from(*magnitude).ok()?;
            Some(if *negative { -value } else { value })
        }
        _ => None,
    }
}

/// Constant folding for `const` initializers. Mirrors the native
/// backend's evaluator so both targets accept exactly the same
/// constant expressions (literals, other consts, integer/float
/// arithmetic, string concatenation, comparisons/logical operators).
#[allow(clippy::float_cmp)]
fn eval_const_binary(op: BinaryOp, left: &Constant, right: &Constant) -> Option<Constant> {
    use BinaryOp as B;
    match (left, right) {
        (Constant::Str(a), Constant::Str(b)) => {
            return match op {
                B::Add => Some(Constant::Str(format!("{a}{b}"))),
                B::Eq => Some(Constant::Bool(a == b)),
                B::NotEq => Some(Constant::Bool(a != b)),
                B::Lt => Some(Constant::Bool(a < b)),
                B::LtEq => Some(Constant::Bool(a <= b)),
                B::Gt => Some(Constant::Bool(a > b)),
                B::GtEq => Some(Constant::Bool(a >= b)),
                _ => None,
            };
        }
        (Constant::Bool(a), Constant::Bool(b)) => {
            return match op {
                B::And => Some(Constant::Bool(*a && *b)),
                B::Or => Some(Constant::Bool(*a || *b)),
                B::Eq => Some(Constant::Bool(a == b)),
                B::NotEq => Some(Constant::Bool(a != b)),
                _ => None,
            };
        }
        (Constant::Char(a), Constant::Char(b)) => {
            return match op {
                B::Eq => Some(Constant::Bool(a == b)),
                B::NotEq => Some(Constant::Bool(a != b)),
                B::Lt => Some(Constant::Bool(a < b)),
                B::LtEq => Some(Constant::Bool(a <= b)),
                B::Gt => Some(Constant::Bool(a > b)),
                B::GtEq => Some(Constant::Bool(a >= b)),
                _ => None,
            };
        }
        (Constant::Float(a), Constant::Float(b)) => {
            return match op {
                B::Add => Some(Constant::Float(a + b)),
                B::Sub => Some(Constant::Float(a - b)),
                B::Mul => Some(Constant::Float(a * b)),
                B::Div => Some(Constant::Float(a / b)),
                B::Rem => Some(Constant::Float(a % b)),
                B::Eq => Some(Constant::Bool(a == b)),
                B::NotEq => Some(Constant::Bool(a != b)),
                B::Lt => Some(Constant::Bool(a < b)),
                B::LtEq => Some(Constant::Bool(a <= b)),
                B::Gt => Some(Constant::Bool(a > b)),
                B::GtEq => Some(Constant::Bool(a >= b)),
                _ => None,
            };
        }
        _ => {}
    }
    let a = const_int_value(left)?;
    let b = const_int_value(right)?;
    match op {
        B::Eq => return Some(Constant::Bool(a == b)),
        B::NotEq => return Some(Constant::Bool(a != b)),
        B::Lt => return Some(Constant::Bool(a < b)),
        B::LtEq => return Some(Constant::Bool(a <= b)),
        B::Gt => return Some(Constant::Bool(a > b)),
        B::GtEq => return Some(Constant::Bool(a >= b)),
        _ => {}
    }
    let tag = match left {
        Constant::Int { tag, .. } => *tag,
        _ => TypeTag::Other,
    };
    let value = match op {
        B::Add => a.checked_add(b)?,
        B::Sub => a.checked_sub(b)?,
        B::Mul => a.checked_mul(b)?,
        B::Div => a.checked_div(b)?,
        B::Rem => a.checked_rem(b)?,
        B::BitAnd => a & b,
        B::BitOr => a | b,
        B::BitXor => a ^ b,
        B::Shl => a.checked_shl(u32::try_from(b).ok()?)?,
        B::Shr => a.checked_shr(u32::try_from(b).ok()?)?,
        _ => return None,
    };
    Some(Constant::Int {
        magnitude: value.unsigned_abs(),
        negative: value < 0,
        tag,
    })
}
