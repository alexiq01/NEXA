//! HIR -> MIR lowering: expressions become basic blocks, statements and
//! terminators. Evaluation order is left-to-right; places (including
//! indices) are evaluated once.

use crate::ownership::is_copy;
use crate::{
    AggregateKind, BasicBlock, BlockId, Body, Constant, LocalDecl, LocalId, LocalKind, Operand,
    Place, Program, Projection, Rvalue, Statement, StatementKind, Terminator, TypeDef,
};
use nexa_hir::{
    AggregateKind as HirAggregate, Block as HirBlock, Callee, Expr as HirExpr,
    ExprKind as HirExprKind, Function as HirFunction, ItemKind as HirItemKind, IterProtocol,
    LocalId as HirLocalId, Pattern as HirPattern, PatternKind as HirPatternKind, Place as HirPlace,
    PlaceKind as HirPlaceKind, Program as HirProgram, StmtKind as HirStmtKind,
};
use nexa_parser::ast::{BinaryOp, UnaryOp};
use nexa_semantic::{IntTy, Ty};
use nexa_source::Span;
use std::collections::HashMap;

/// Lower a HIR program to MIR.
#[must_use]
pub fn lower(hir: &HirProgram) -> Program {
    let mut type_defs = HashMap::new();
    let mut constants = Vec::new();
    let mut resources = Vec::new();
    for item in &hir.items {
        match &item.kind {
            HirItemKind::Struct {
                name,
                fields,
                generics,
                repr_c,
                opaque,
            } => {
                type_defs.insert(
                    name.clone(),
                    TypeDef::Struct {
                        fields: fields.clone(),
                        generics: generics.clone(),
                        repr_c: *repr_c,
                        opaque: *opaque,
                    },
                );
            }
            HirItemKind::Enum {
                name,
                variants,
                generics,
            } => {
                type_defs.insert(
                    name.clone(),
                    TypeDef::Enum {
                        variants: variants.clone(),
                        generics: generics.clone(),
                    },
                );
            }
            HirItemKind::Const { name, ty, value } => constants.push(crate::ConstantDef {
                name: name.clone(),
                ty: ty.clone(),
                value: value.clone(),
            }),
            HirItemKind::Resource(resource) => resources.push(resource.clone()),
            HirItemKind::Function(_)
            | HirItemKind::ExternFunction { .. }
            | HirItemKind::Impl { .. }
            | HirItemKind::Trait { .. }
            | HirItemKind::Use { .. } => {}
        }
    }
    // Bodies are lowered after every type definition is collected, so
    // declaration order does not matter.
    let functions = hir
        .items
        .iter()
        .flat_map(|item| match &item.kind {
            HirItemKind::Function(function) => vec![lower_function(function, &type_defs)],
            HirItemKind::Impl { methods, .. } => methods
                .iter()
                .map(|method| lower_function(method, &type_defs))
                .collect(),
            _ => Vec::new(),
        })
        .collect();
    let extern_functions = hir
        .items
        .iter()
        .filter_map(|item| match &item.kind {
            HirItemKind::ExternFunction {
                name,
                link_name,
                link_lib,
                params,
                ret,
                span,
            } => Some(crate::ExternFunction {
                name: name.clone(),
                link_name: link_name.clone(),
                link_lib: link_lib.clone(),
                params: params.clone(),
                ret: ret.clone(),
                span: *span,
            }),
            _ => None,
        })
        .collect();
    Program {
        module: hir.module.clone(),
        functions,
        extern_functions,
        type_defs,
        constants,
        resources,
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Consume,
    Read,
}

struct BlockBuilder {
    statements: Vec<Statement>,
    terminator: Option<Terminator>,
}

struct Builder<'a> {
    locals: Vec<LocalDecl>,
    blocks: Vec<BlockBuilder>,
    current: usize,
    local_map: HashMap<HirLocalId, LocalId>,
    loop_stack: Vec<(BlockId, BlockId, usize)>, // (break, continue, scope depth)
    scopes: Vec<Vec<LocalId>>,
    borrow_next: u32,
    type_defs: &'a HashMap<String, TypeDef>,
    /// Or-pattern alternative-index temps for the match arm being
    /// lowered, keyed by the HIR pattern node's address. The test
    /// chain stores which alternative matched; the binding phase
    /// switches on it to bind from the right places.
    or_temps: HashMap<usize, LocalId>,
}

fn lower_function(function: &HirFunction, type_defs: &HashMap<String, TypeDef>) -> Body {
    let mut builder = Builder {
        locals: vec![LocalDecl {
            name: Some("$return".to_owned()),
            ty: function.ret.clone(),
            mutable: true,
            kind: LocalKind::Return,
            span: function.span,
        }],
        blocks: vec![BlockBuilder {
            statements: Vec::new(),
            terminator: None,
        }],
        current: 0,
        local_map: HashMap::new(),
        loop_stack: Vec::new(),
        scopes: Vec::new(),
        borrow_next: 0,
        type_defs,
        or_temps: HashMap::new(),
    };
    for decl in &function.locals {
        let id = LocalId(u32::try_from(builder.locals.len()).unwrap_or(u32::MAX));
        builder.local_map.insert(decl.id, id);
        builder.locals.push(LocalDecl {
            name: Some(decl.name.clone()),
            ty: decl.ty.clone(),
            mutable: decl.mutable,
            kind: match decl.kind {
                nexa_hir::LocalKind::Param => LocalKind::Param,
                _ => LocalKind::User,
            },
            span: decl.span,
        });
    }
    let params: Vec<LocalId> = function
        .params
        .iter()
        .map(|p| builder.local_map[p])
        .collect();
    for param in &params {
        builder.push_stmt(StatementKind::StorageLive(*param), function.span);
    }
    // Parameters live in the outermost scope: they are owned by the
    // callee and dropped at function exit (or on an early return),
    // unless moved out into the return place or another owner.
    let result = builder.lower_block_inner(&function.body, Mode::Consume, true, params.clone());
    builder.assign(
        Place::local(LocalId(0), function.ret.clone(), function.span),
        Rvalue::Use(result),
        function.span,
    );
    builder.exit_scope(function.span);
    builder.terminate(Terminator::Return);
    let blocks = builder
        .blocks
        .into_iter()
        .map(|block| BasicBlock {
            statements: block.statements,
            terminator: block.terminator.unwrap_or(Terminator::Unreachable),
        })
        .collect();
    Body {
        name: function.qualified_name.clone(),
        is_task: function.is_task || function.is_async,
        generics: function.generics.clone(),
        params,
        locals: builder.locals,
        blocks,
        ret_ty: function.ret.clone(),
        span: function.span,
    }
}

impl Builder<'_> {
    fn new_block(&mut self) -> BlockId {
        let id = BlockId(u32::try_from(self.blocks.len()).unwrap_or(u32::MAX));
        self.blocks.push(BlockBuilder {
            statements: Vec::new(),
            terminator: None,
        });
        id
    }

    fn switch_to(&mut self, block: BlockId) {
        self.current = block.0 as usize;
    }

    fn current_terminated(&self) -> bool {
        self.blocks[self.current].terminator.is_some()
    }

    fn ensure_open(&mut self) {
        if self.current_terminated() {
            let block = self.new_block();
            self.switch_to(block);
        }
    }

    fn push_stmt(&mut self, kind: StatementKind, span: Span) {
        self.ensure_open();
        self.blocks[self.current]
            .statements
            .push(Statement { kind, span });
    }

    fn terminate(&mut self, terminator: Terminator) {
        self.ensure_open();
        self.blocks[self.current].terminator = Some(terminator);
    }

    fn goto(&mut self, target: BlockId) {
        if !self.current_terminated() {
            self.terminate(Terminator::Goto(target));
        }
    }

    fn temp(&mut self, ty: Ty, span: Span) -> LocalId {
        let id = LocalId(u32::try_from(self.locals.len()).unwrap_or(u32::MAX));
        let needs_drop = !is_copy(&ty, self.type_defs);
        self.locals.push(LocalDecl {
            name: None,
            ty,
            mutable: true,
            kind: LocalKind::Temp,
            span,
        });
        // A temp holding an owned value is dropped at the end of the
        // lexical scope that created it, unless it was moved out
        // first (the native backend nulls moved-from places, so the
        // drop is then a no-op). This is what frees discarded call
        // results, concat operands, borrow-of-temporary storage and
        // similar transient values. Temps whose value escapes the
        // current scope (block-tail materialization, match/for
        // ownership scopes) are re-registered by their creators.
        if needs_drop {
            self.register_scope_local(id);
        }
        id
    }

    /// Remove `local` from the innermost scope's drop list (its
    /// ownership is managed by an explicit scope or a parent scope).
    fn unregister_scope_local(&mut self, local: LocalId) {
        if let Some(scope) = self.scopes.last_mut() {
            if let Some(pos) = scope.iter().rposition(|l| *l == local) {
                scope.remove(pos);
            }
        }
    }

    fn assign(&mut self, place: Place, rvalue: Rvalue, span: Span) {
        self.push_stmt(
            StatementKind::Assign {
                place,
                rvalue: Box::new(rvalue),
            },
            span,
        );
    }

    fn assign_operand(&mut self, place: Place, operand: Operand, span: Span) {
        self.assign(place, Rvalue::Use(operand), span);
    }

    /// Assign an rvalue to a fresh temp and return it as an operand.
    fn temp_rvalue(&mut self, rvalue: Rvalue, ty: Ty, span: Span, mode: Mode) -> Operand {
        let temp = self.temp(ty.clone(), span);
        self.assign(Place::local(temp, ty, span), rvalue, span);
        self.temp_operand(temp, span, mode)
    }

    fn temp_operand(&self, temp: LocalId, span: Span, mode: Mode) -> Operand {
        let ty = self.locals[temp.0 as usize].ty.clone();
        let place = Place::local(temp, ty.clone(), span);
        if mode == Mode::Consume && !is_copy(&ty, self.type_defs) {
            Operand::Move(place)
        } else {
            Operand::Copy(place)
        }
    }

    fn place_operand(&self, place: Place, mode: Mode) -> Operand {
        if mode == Mode::Consume && !is_copy(&place.ty, self.type_defs) {
            Operand::Move(place)
        } else {
            Operand::Copy(place)
        }
    }

    fn register_scope_local(&mut self, local: LocalId) {
        if let Some(scope) = self.scopes.last_mut() {
            scope.push(local);
        }
    }

    fn exit_scope(&mut self, span: Span) {
        if let Some(scope) = self.scopes.pop() {
            for local in scope.into_iter().rev() {
                let ty = self.locals[local.0 as usize].ty.clone();
                if !is_copy(&ty, self.type_defs) {
                    self.push_stmt(StatementKind::Drop(Place::local(local, ty, span)), span);
                }
                self.push_stmt(StatementKind::StorageDead(local), span);
            }
        }
    }

    /// Emit drops for every local/temp in scopes at or inside
    /// `depth`, innermost first, without popping the scopes. Used on
    /// `return` (depth 0), `break` and `continue` (the loop's scope
    /// depth), where control leaves scopes without reaching their
    /// normal exit. Values already moved out drop as no-ops.
    fn drop_scopes_from(&mut self, depth: usize, span: Span) {
        let locals: Vec<LocalId> = self
            .scopes
            .iter()
            .skip(depth)
            .rev()
            .flat_map(|scope| scope.iter().rev().copied())
            .collect();
        for local in locals {
            let ty = self.locals[local.0 as usize].ty.clone();
            if !is_copy(&ty, self.type_defs) {
                self.push_stmt(StatementKind::Drop(Place::local(local, ty, span)), span);
            }
        }
    }
}

impl Builder<'_> {
    fn lower_block(&mut self, block: &HirBlock, mode: Mode, outermost: bool) -> Operand {
        self.lower_block_inner(block, mode, outermost, Vec::new())
    }

    fn lower_block_inner(
        &mut self,
        block: &HirBlock,
        mode: Mode,
        outermost: bool,
        pre_locals: Vec<LocalId>,
    ) -> Operand {
        self.scopes.push(pre_locals);
        for stmt in &block.statements {
            self.lower_stmt(stmt);
        }
        let result = match &block.tail {
            Some(tail) => {
                let operand = self.lower_expr(tail, mode);
                // Materialize a place tail into a temp before the scope
                // closes, so exit_scope cannot mark its source dead
                // before the caller reads it.
                if !outermost && operand.place().is_some() && !self.current_terminated() {
                    let temp = self.temp(tail.ty.clone(), tail.span);
                    // The materialized value escapes this block, so
                    // its drop belongs to the parent scope, not the
                    // block scope that is about to exit.
                    self.unregister_scope_local(temp);
                    if self.scopes.len() >= 2 && !is_copy(&tail.ty, self.type_defs) {
                        let depth = self.scopes.len() - 2;
                        self.scopes[depth].push(temp);
                    }
                    self.assign_operand(
                        Place::local(temp, tail.ty.clone(), tail.span),
                        operand,
                        tail.span,
                    );
                    self.temp_operand(temp, tail.span, mode)
                } else {
                    operand
                }
            }
            None => Operand::Constant(Constant::Unit, Ty::Unit),
        };
        if !outermost {
            self.exit_scope(block.span);
        }
        // The outermost scope stays on the stack: `lower_function`
        // assigns the tail value to the return place first, then
        // exits the scope (dropping params/locals/temps) and returns.
        result
    }

    fn lower_stmt(&mut self, stmt: &nexa_hir::Stmt) {
        match &stmt.kind {
            HirStmtKind::Let { local, value, .. } => {
                let mir_local = self.local_map[local];
                self.push_stmt(StatementKind::StorageLive(mir_local), stmt.span);
                let operand = self.lower_expr(value, Mode::Consume);
                let ty = self.locals[mir_local.0 as usize].ty.clone();
                self.assign_operand(Place::local(mir_local, ty, stmt.span), operand, stmt.span);
                self.register_scope_local(mir_local);
            }
            HirStmtKind::Return(value) => {
                let operand = match value {
                    Some(value) => self.lower_expr(value, Mode::Consume),
                    None => Operand::Constant(Constant::Unit, Ty::Unit),
                };
                let ret_ty = self.locals[0].ty.clone();
                self.assign_operand(
                    Place::local(LocalId(0), ret_ty, stmt.span),
                    operand,
                    stmt.span,
                );
                // Early return: drop everything still owned (the
                // return value itself was moved into `_0` above).
                self.drop_scopes_from(0, stmt.span);
                self.terminate(Terminator::Return);
            }
            HirStmtKind::Break => {
                if let Some((target, _, depth)) = self.loop_stack.last().copied() {
                    self.drop_scopes_from(depth, stmt.span);
                    self.terminate(Terminator::Goto(target));
                }
            }
            HirStmtKind::Continue => {
                if let Some((_, target, depth)) = self.loop_stack.last().copied() {
                    self.drop_scopes_from(depth, stmt.span);
                    self.terminate(Terminator::Goto(target));
                }
            }
            HirStmtKind::Expr(expr) => {
                self.lower_expr(expr, Mode::Read);
            }
        }
    }

    #[allow(clippy::too_many_lines)]
    fn lower_expr(&mut self, expr: &HirExpr, mode: Mode) -> Operand {
        let span = expr.span;
        match &expr.kind {
            HirExprKind::Const(constant) => Operand::Constant(constant.clone(), expr.ty.clone()),
            HirExprKind::PlaceRead(place) => {
                let place = self.lower_place(place);
                self.place_operand(place, mode)
            }
            HirExprKind::FunctionRef(name) => Operand::Function(name.clone(), expr.ty.clone()),
            HirExprKind::ConstRef(name) | HirExprKind::NamedValue(name) => {
                Operand::ConstRef(name.clone(), expr.ty.clone())
            }
            HirExprKind::Aggregate { kind, fields } => {
                let operands: Vec<Operand> = fields
                    .iter()
                    .map(|f| self.lower_expr(f, Mode::Consume))
                    .collect();
                let kind = match kind {
                    HirAggregate::Struct { name } => AggregateKind::Struct { name: name.clone() },
                    HirAggregate::Variant {
                        enum_name,
                        variant,
                        index,
                    } => AggregateKind::Variant {
                        enum_name: enum_name.clone(),
                        variant: variant.clone(),
                        index: *index,
                    },
                    HirAggregate::Array => AggregateKind::Array,
                    HirAggregate::Tuple => AggregateKind::Tuple,
                };
                self.temp_rvalue(
                    Rvalue::Aggregate(kind, operands),
                    expr.ty.clone(),
                    span,
                    mode,
                )
            }
            HirExprKind::Call { callee, args } => self.lower_call(callee, args, expr, mode),
            HirExprKind::Index { .. } | HirExprKind::Field { .. } => {
                match self.lower_place_expr(expr) {
                    Some(place) => self.place_operand(place, mode),
                    None => Operand::Constant(Constant::Unit, Ty::Unit),
                }
            }
            HirExprKind::Unary { op, operand } => {
                if *op == UnaryOp::Deref {
                    if let Some(place) = self.lower_place_expr(expr) {
                        return self.place_operand(place, mode);
                    }
                }
                let operand = self.lower_expr(operand, Mode::Read);
                self.temp_rvalue(Rvalue::Unary(*op, operand), expr.ty.clone(), span, mode)
            }
            HirExprKind::Borrow { mutable, place } => {
                let place = self.lower_place(place);
                let id = self.borrow_next;
                self.borrow_next += 1;
                self.temp_rvalue(
                    Rvalue::Borrow {
                        id,
                        mutable: *mutable,
                        place,
                    },
                    expr.ty.clone(),
                    span,
                    mode,
                )
            }
            HirExprKind::BorrowTemp { mutable, value } => {
                let operand = self.lower_expr(value, Mode::Consume);
                let temp = self.temp(value.ty.clone(), span);
                self.assign_operand(Place::local(temp, value.ty.clone(), span), operand, span);
                let id = self.borrow_next;
                self.borrow_next += 1;
                self.temp_rvalue(
                    Rvalue::Borrow {
                        id,
                        mutable: *mutable,
                        place: Place::local(temp, value.ty.clone(), span),
                    },
                    expr.ty.clone(),
                    span,
                    mode,
                )
            }
            HirExprKind::Binary { op, lhs, rhs } => self.lower_binary(*op, lhs, rhs, expr, mode),
            HirExprKind::Assign { target, value } => {
                let place = self.lower_place(target);
                let mut operand = self.lower_expr(value, Mode::Consume);
                // Self-assignment (`a = a`, `v[0] = v[1]`, `p = p.a`):
                // materialize the moved value into a temp first, so
                // dropping the old target value cannot invalidate the
                // operand (ownership sees a move out, then a move in).
                if let Operand::Move(source) = &operand {
                    if places_overlap(source, &place) {
                        let temp = self.temp(source.ty.clone(), span);
                        let temp_place = Place::local(temp, source.ty.clone(), span);
                        self.assign_operand(temp_place.clone(), operand, span);
                        operand = Operand::Move(temp_place);
                    }
                }
                // Reassignment frees the old value. The new value is
                // already evaluated (and a self-assignment has moved
                // the old value out, so its drop is a no-op).
                if !is_copy(&place.ty, self.type_defs) {
                    self.push_stmt(StatementKind::Drop(place.clone()), span);
                }
                self.assign_operand(place, operand, span);
                Operand::Constant(Constant::Unit, Ty::Unit)
            }
            HirExprKind::If {
                condition,
                then_block,
                else_block,
            } => self.lower_if(condition, then_block, else_block.as_deref(), expr, mode),
            HirExprKind::While { condition, body } => {
                let header = self.new_block();
                let body_block = self.new_block();
                let exit = self.new_block();
                self.goto(header);
                self.switch_to(header);
                let cond = self.lower_expr(condition, Mode::Read);
                self.terminate(Terminator::SwitchInt {
                    discr: cond,
                    targets: vec![(1, body_block)],
                    otherwise: exit,
                });
                self.switch_to(body_block);
                self.loop_stack.push((exit, header, self.scopes.len()));
                self.lower_block(body, Mode::Read, false);
                self.loop_stack.pop();
                self.goto(header);
                self.switch_to(exit);
                Operand::Constant(Constant::Unit, Ty::Unit)
            }
            HirExprKind::Loop(body) => {
                let header = self.new_block();
                let exit = self.new_block();
                self.goto(header);
                self.switch_to(header);
                self.loop_stack.push((exit, header, self.scopes.len()));
                self.lower_block(body, Mode::Read, false);
                self.loop_stack.pop();
                self.goto(header);
                self.switch_to(exit);
                Operand::Constant(Constant::Unit, Ty::Unit)
            }
            HirExprKind::ForEach {
                binding,
                protocol,
                iterable,
                body,
            } => self.lower_for_each(*binding, *protocol, iterable, body, span),
            HirExprKind::Match { scrutinee, arms } => self.lower_match(scrutinee, arms, expr, mode),
            HirExprKind::Block(block) | HirExprKind::Unsafe(block) => {
                self.lower_block(block, mode, false)
            }
            HirExprKind::Spawn {
                function,
                args,
                lazy,
            } => {
                let operands: Vec<Operand> = args
                    .iter()
                    .map(|a| self.lower_expr(a, Mode::Consume))
                    .collect();
                let destination = self.temp(expr.ty.clone(), span);
                let target = self.new_block();
                self.terminate(Terminator::Spawn {
                    function: function.clone(),
                    args: operands,
                    destination: Place::local(destination, expr.ty.clone(), span),
                    target,
                    span,
                    lazy: *lazy,
                });
                self.switch_to(target);
                self.temp_operand(destination, span, mode)
            }
            HirExprKind::SpawnExpr(inner) => {
                self.lower_expr(inner, Mode::Consume);
                Operand::Constant(Constant::Unit, Ty::Unit)
            }
            HirExprKind::Await(inner) => {
                let handle = self.lower_expr(inner, Mode::Consume);
                let destination = self.temp(expr.ty.clone(), span);
                let target = self.new_block();
                self.terminate(Terminator::Await {
                    handle,
                    destination: Place::local(destination, expr.ty.clone(), span),
                    target,
                    span,
                });
                self.switch_to(target);
                self.temp_operand(destination, span, mode)
            }
            HirExprKind::Cast { value, to } => {
                let operand = self.lower_expr(value, Mode::Read);
                self.temp_rvalue(
                    Rvalue::Cast {
                        operand,
                        to: to.clone(),
                    },
                    expr.ty.clone(),
                    span,
                    mode,
                )
            }
            HirExprKind::Closure {
                function,
                captures,
                recursive_capture,
            } => {
                let operands: Vec<Operand> = captures
                    .iter()
                    .map(|c| self.lower_expr(c, Mode::Consume))
                    .collect();
                self.temp_rvalue(
                    Rvalue::Closure {
                        function: function.clone(),
                        captures: operands,
                        recursive_capture: *recursive_capture,
                    },
                    expr.ty.clone(),
                    span,
                    mode,
                )
            }
            HirExprKind::DynCoerce {
                value,
                trait_name,
                concrete_ty,
                methods,
                kind,
            } => {
                // An owned box moves the concrete value into the
                // allocation; borrows only read the reference.
                let mode = if *kind == nexa_semantic::DynCoercionKind::OwnedBox {
                    Mode::Consume
                } else {
                    Mode::Read
                };
                let operand = self.lower_expr(value, mode);
                self.temp_rvalue(
                    Rvalue::DynCoerce {
                        operand,
                        trait_name: trait_name.clone(),
                        concrete_ty: concrete_ty.clone(),
                        methods: methods.clone(),
                        kind: *kind,
                    },
                    expr.ty.clone(),
                    span,
                    mode,
                )
            }
            HirExprKind::VirtualCall {
                receiver,
                trait_name,
                slot,
                method,
                params,
                ret,
                args,
            } => {
                let receiver_operand = self.lower_expr(receiver, Mode::Read);
                let operands: Vec<Operand> = args
                    .iter()
                    .map(|a| {
                        if matches!(a.ty, Ty::Reference { .. }) {
                            self.lower_expr(a, Mode::Read)
                        } else {
                            self.lower_expr(a, Mode::Consume)
                        }
                    })
                    .collect();
                let destination = self.temp(expr.ty.clone(), span);
                let target = self.new_block();
                self.terminate(Terminator::CallVirtual {
                    receiver: receiver_operand,
                    trait_name: trait_name.clone(),
                    slot: *slot,
                    method: method.clone(),
                    params: params.clone(),
                    ret: ret.clone(),
                    args: operands,
                    destination: Place::local(destination, expr.ty.clone(), span),
                    target,
                    span,
                });
                self.switch_to(target);
                self.temp_operand(destination, span, mode)
            }
            HirExprKind::Return(value) => {
                let operand = self.lower_expr(value, Mode::Consume);
                let ret_ty = self.locals[0].ty.clone();
                self.assign_operand(Place::local(LocalId(0), ret_ty, span), operand, span);
                self.drop_scopes_from(0, span);
                self.terminate(Terminator::Return);
                let next = self.new_block();
                self.switch_to(next);
                Operand::Constant(Constant::Unit, Ty::Unit)
            }
        }
    }

    fn lower_call(
        &mut self,
        callee: &Callee,
        args: &[HirExpr],
        expr: &HirExpr,
        mode: Mode,
    ) -> Operand {
        let span = expr.span;
        if let Callee::Builtin(name) = callee {
            if name == "panic" {
                let message = args.first().map_or_else(
                    || Operand::Constant(Constant::String(String::new()), Ty::Str),
                    |a| self.lower_expr(a, Mode::Consume),
                );
                self.terminate(Terminator::Panic { message, span });
                let next = self.new_block();
                self.switch_to(next);
                return Operand::Constant(Constant::Unit, Ty::Unit);
            }
        }
        let func = match callee {
            Callee::Named(name) | Callee::Builtin(name) => {
                Operand::Function(name.clone(), Ty::Unknown)
            }
            Callee::Indirect(inner) => self.lower_expr(inner, Mode::Read),
        };
        // Reference arguments are reborrows: passing `&mut T` (or
        // `&T`) to a call does not move it, so the caller can keep
        // using it after the call returns. This is what lets stdlib
        // wrappers forward their `&mut Vector` parameters to
        // intrinsics and other wrappers.
        let operands: Vec<Operand> = args
            .iter()
            .map(|a| {
                if matches!(a.ty, Ty::Reference { .. }) {
                    self.lower_expr(a, Mode::Read)
                } else {
                    self.lower_expr(a, Mode::Consume)
                }
            })
            .collect();
        let destination = self.temp(expr.ty.clone(), span);
        let target = self.new_block();
        self.terminate(Terminator::Call {
            func,
            args: operands,
            destination: Place::local(destination, expr.ty.clone(), span),
            target: Some(target),
            span,
        });
        self.switch_to(target);
        self.temp_operand(destination, span, mode)
    }

    fn lower_binary(
        &mut self,
        op: BinaryOp,
        lhs: &HirExpr,
        rhs: &HirExpr,
        expr: &HirExpr,
        mode: Mode,
    ) -> Operand {
        let span = expr.span;
        match op {
            BinaryOp::And | BinaryOp::Or => {
                let result = self.temp(Ty::Bool, span);
                let rhs_block = self.new_block();
                let join = self.new_block();
                let lhs_operand = self.lower_expr(lhs, Mode::Read);
                // And: lhs true -> evaluate rhs, else false.
                // Or: lhs true -> true, else evaluate rhs.
                let (short_value, short_target) = if op == BinaryOp::And {
                    (0, join)
                } else {
                    (1, join)
                };
                self.assign_operand(
                    Place::local(result, Ty::Bool, span),
                    Operand::Constant(Constant::Bool(short_value == 1), Ty::Bool),
                    span,
                );
                self.terminate(Terminator::SwitchInt {
                    discr: lhs_operand,
                    targets: vec![(u128::from(op == BinaryOp::And), rhs_block)],
                    otherwise: short_target,
                });
                self.switch_to(rhs_block);
                let rhs_operand = self.lower_expr(rhs, Mode::Read);
                self.assign_operand(Place::local(result, Ty::Bool, span), rhs_operand, span);
                self.goto(join);
                self.switch_to(join);
                self.temp_operand(result, span, mode)
            }
            BinaryOp::Range | BinaryOp::RangeInclusive => {
                let start = self.lower_expr(lhs, Mode::Read);
                let end = self.lower_expr(rhs, Mode::Read);
                self.temp_rvalue(
                    Rvalue::Aggregate(
                        AggregateKind::Range {
                            inclusive: op == BinaryOp::RangeInclusive,
                        },
                        vec![start, end],
                    ),
                    expr.ty.clone(),
                    span,
                    mode,
                )
            }
            _ => {
                let lhs_operand = self.lower_expr(lhs, Mode::Read);
                let rhs_operand = self.lower_expr(rhs, Mode::Read);
                self.temp_rvalue(
                    Rvalue::Binary(op, lhs_operand, rhs_operand),
                    expr.ty.clone(),
                    span,
                    mode,
                )
            }
        }
    }

    fn lower_if(
        &mut self,
        condition: &HirExpr,
        then_block: &HirBlock,
        else_block: Option<&HirExpr>,
        expr: &HirExpr,
        mode: Mode,
    ) -> Operand {
        let span = expr.span;
        let result = self.temp(expr.ty.clone(), span);
        let then_bb = self.new_block();
        let else_bb = self.new_block();
        let join = self.new_block();
        let cond = self.lower_expr(condition, Mode::Read);
        self.terminate(Terminator::SwitchInt {
            discr: cond,
            targets: vec![(1, then_bb)],
            otherwise: else_bb,
        });
        self.switch_to(then_bb);
        let then_operand = self.lower_block(then_block, Mode::Consume, false);
        if !self.current_terminated() {
            self.assign_operand(
                Place::local(result, expr.ty.clone(), span),
                then_operand,
                span,
            );
            self.goto(join);
        }
        self.switch_to(else_bb);
        let else_operand = match else_block {
            Some(else_expr) => self.lower_expr(else_expr, Mode::Consume),
            None => Operand::Constant(Constant::Unit, Ty::Unit),
        };
        if !self.current_terminated() {
            self.assign_operand(
                Place::local(result, expr.ty.clone(), span),
                else_operand,
                span,
            );
            self.goto(join);
        }
        self.switch_to(join);
        self.temp_operand(result, span, mode)
    }
}

impl Builder<'_> {
    fn lower_place(&mut self, place: &HirPlace) -> Place {
        match &place.kind {
            HirPlaceKind::Local(id) => {
                Place::local(self.local_map[id], place.ty.clone(), place.span)
            }
            HirPlaceKind::Field { base, name, index } => {
                let mut base = self.lower_place(base);
                base.projections.push(Projection::Field {
                    name: name.clone(),
                    index: *index,
                    ty: place.ty.clone(),
                });
                base.ty = place.ty.clone();
                base.span = place.span;
                base
            }
            HirPlaceKind::Index { base, index } => {
                let mut base = self.lower_place(base);
                let index_operand = self.lower_expr(index, Mode::Read);
                base.projections.push(Projection::Index(index_operand));
                base.ty = place.ty.clone();
                base.span = place.span;
                base
            }
            HirPlaceKind::Deref(inner) => self
                .lower_place_expr(&HirExpr {
                    kind: HirExprKind::Unary {
                        op: UnaryOp::Deref,
                        operand: Box::new(inner.as_ref().clone()),
                    },
                    ty: place.ty.clone(),
                    span: place.span,
                })
                .unwrap_or_else(|| {
                    let temp = self.temp(place.ty.clone(), place.span);
                    Place::local(temp, place.ty.clone(), place.span)
                }),
        }
    }

    /// Lower an expression that denotes a place, if it does.
    fn lower_place_expr(&mut self, expr: &HirExpr) -> Option<Place> {
        match &expr.kind {
            HirExprKind::PlaceRead(place) => Some(self.lower_place(place)),
            HirExprKind::Field { base, name, index } => {
                let mut place = self.base_place(base);
                place.projections.push(Projection::Field {
                    name: name.clone(),
                    index: *index,
                    ty: expr.ty.clone(),
                });
                place.ty = expr.ty.clone();
                place.span = expr.span;
                Some(place)
            }
            HirExprKind::Index { base, index } => {
                let mut place = self.base_place(base);
                let index_operand = self.lower_expr(index, Mode::Read);
                place.projections.push(Projection::Index(index_operand));
                place.ty = expr.ty.clone();
                place.span = expr.span;
                Some(place)
            }
            HirExprKind::Unary {
                op: UnaryOp::Deref,
                operand,
            } => {
                if let HirExprKind::Borrow { place, .. } = &operand.kind {
                    return Some(self.lower_place(place));
                }
                let reference = self.lower_expr(operand, Mode::Read);
                let mut place = match reference {
                    Operand::Copy(place) | Operand::Move(place) => place,
                    other => {
                        let ty = other.ty().clone();
                        let temp = self.temp(ty.clone(), expr.span);
                        self.assign_operand(
                            Place::local(temp, ty.clone(), expr.span),
                            other,
                            expr.span,
                        );
                        Place::local(temp, ty, expr.span)
                    }
                };
                place.projections.push(Projection::Deref);
                place.ty = expr.ty.clone();
                place.span = expr.span;
                Some(place)
            }
            _ => None,
        }
    }

    /// Place for a field/index base: the place itself if it is one,
    /// otherwise a temp holding the evaluated base value.
    fn base_place(&mut self, base: &HirExpr) -> Place {
        if let Some(place) = self.lower_place_expr(base) {
            return place;
        }
        let operand = self.lower_expr(base, Mode::Consume);
        let temp = self.temp(base.ty.clone(), base.span);
        self.assign_operand(
            Place::local(temp, base.ty.clone(), base.span),
            operand,
            base.span,
        );
        Place::local(temp, base.ty.clone(), base.span)
    }

    fn lower_match(
        &mut self,
        scrutinee: &HirExpr,
        arms: &[nexa_hir::MatchArm],
        expr: &HirExpr,
        mode: Mode,
    ) -> Operand {
        let span = expr.span;
        // Scrutinee place: reuse a place scrutinee, else own it in a temp.
        let (scrut_place, scrut_temp) = if let Some(place) = self.lower_place_expr(scrutinee) {
            (place, None)
        } else {
            let operand = self.lower_expr(scrutinee, Mode::Consume);
            let temp = self.temp(scrutinee.ty.clone(), span);
            self.push_stmt(StatementKind::StorageLive(temp), span);
            self.assign_operand(
                Place::local(temp, scrutinee.ty.clone(), span),
                operand,
                span,
            );
            (Place::local(temp, scrutinee.ty.clone(), span), Some(temp))
        };
        // The result temp escapes the match, so it is registered in
        // the enclosing scope; the scrutinee temp is owned by the
        // scrutinee scope pushed below.
        let result = self.temp(expr.ty.clone(), span);
        if let Some(scrut_temp) = scrut_temp {
            self.unregister_scope_local(scrut_temp);
        }
        self.scopes.push(scrut_temp.into_iter().collect());
        let join = self.new_block();
        for arm in arms {
            let arm_bb = self.new_block();
            let next_test = self.new_block();
            self.or_temps.clear();
            self.collect_or_temps(&arm.pattern);
            self.lower_pattern_test(&arm.pattern, &scrut_place, arm_bb, next_test);
            self.switch_to(arm_bb);
            self.scopes.push(Vec::new());
            let after_bind = self.new_block();
            self.bind_pattern_flow(&arm.pattern, &scrut_place, after_bind);
            self.switch_to(after_bind);
            if let Some(guard) = &arm.guard {
                // Guard bindings are copy types (NX0227), so binding
                // them here does not consume the scrutinee: on guard
                // failure control falls to the next arm with the
                // scrutinee intact. Guard temporaries drop before
                // the branch; the body re-binds the pattern.
                let cond = self.lower_expr(guard, Mode::Read);
                if !self.current_terminated() {
                    let body_bb = self.new_block();
                    self.exit_scope(arm.span);
                    self.terminate(Terminator::SwitchInt {
                        discr: cond,
                        targets: vec![(1, body_bb)],
                        otherwise: next_test,
                    });
                    self.switch_to(body_bb);
                    self.scopes.push(Vec::new());
                    let after_rebind = self.new_block();
                    self.bind_pattern_flow(&arm.pattern, &scrut_place, after_rebind);
                    self.switch_to(after_rebind);
                }
            }
            let body_operand = self.lower_expr(&arm.body, Mode::Consume);
            // Assign the result before closing the arm scope: the body
            // operand may read a pattern binding that exit_scope marks
            // dead (this is what `?` desugars to).
            if !self.current_terminated() {
                self.assign_operand(
                    Place::local(result, expr.ty.clone(), span),
                    body_operand,
                    span,
                );
            }
            self.exit_scope(arm.span);
            if !self.current_terminated() {
                self.goto(join);
            }
            self.switch_to(next_test);
        }
        self.terminate(Terminator::Unreachable);
        self.switch_to(join);
        // A place scrutinee of move type is consumed by the match.
        if scrut_temp.is_none() && !is_copy(&scrut_place.ty, self.type_defs) {
            self.push_stmt(StatementKind::Drop(scrut_place), span);
        }
        self.exit_scope(span);
        self.temp_operand(result, span, mode)
    }

    /// Emit the test chain for one match arm: discriminant/constant
    /// tests for the pattern and, recursively, its nested field
    /// patterns (`Some(Err(message))` tests both variants). Control
    /// reaches `arm_bb` only when every test passes; any failure goes
    /// to `next_test`.
    #[allow(clippy::too_many_lines)]
    fn lower_pattern_test(
        &mut self,
        pattern: &HirPattern,
        scrut_place: &Place,
        arm_bb: BlockId,
        next_test: BlockId,
    ) {
        match &pattern.kind {
            HirPatternKind::Wildcard | HirPatternKind::Binding { .. } => {
                self.goto(arm_bb);
            }
            HirPatternKind::Variant {
                variant,
                index,
                fields,
                ..
            } => {
                let discr = self.temp_rvalue(
                    Rvalue::Discriminant(scrut_place.clone()),
                    Ty::Int(IntTy::Usize),
                    pattern.span,
                    Mode::Read,
                );
                let cond = self.temp_rvalue(
                    Rvalue::Binary(
                        BinaryOp::Eq,
                        discr,
                        Operand::Constant(
                            Constant::Int {
                                magnitude: *index as u128,
                                negative: false,
                            },
                            Ty::Int(IntTy::Usize),
                        ),
                    ),
                    Ty::Bool,
                    pattern.span,
                    Mode::Read,
                );
                let fields_bb = self.new_block();
                self.terminate(Terminator::SwitchInt {
                    discr: cond,
                    targets: vec![(1, fields_bb)],
                    otherwise: next_test,
                });
                self.switch_to(fields_bb);
                // Test nested field patterns in order, chaining
                // through fresh blocks; the last one lands in arm_bb.
                let testable: Vec<(usize, &HirPattern)> = fields
                    .iter()
                    .enumerate()
                    .filter(|(_, field)| {
                        !matches!(
                            field.kind,
                            HirPatternKind::Wildcard | HirPatternKind::Binding { .. }
                        )
                    })
                    .collect();
                if testable.is_empty() {
                    self.goto(arm_bb);
                    return;
                }
                let last = testable.len() - 1;
                for (position, (field_index, field)) in testable.into_iter().enumerate() {
                    let mut field_place = scrut_place.clone();
                    field_place.projections.push(Projection::Downcast {
                        variant: variant.clone(),
                        index: *index,
                    });
                    field_place.projections.push(Projection::Field {
                        name: field_index.to_string(),
                        index: field_index,
                        ty: field.ty.clone(),
                    });
                    field_place.ty = field.ty.clone();
                    field_place.span = field.span;
                    let target = if position == last {
                        arm_bb
                    } else {
                        self.new_block()
                    };
                    self.lower_pattern_test(field, &field_place, target, next_test);
                    if position != last {
                        self.switch_to(target);
                    }
                }
            }
            HirPatternKind::Or(alternatives) => {
                // Test each alternative in turn; on success record
                // which one matched (for the binding phase) and
                // continue to the success target. The last
                // alternative's failure goes to `next_test`.
                let temp = self.or_temps.get(&pattern_key(pattern)).copied();
                let last = alternatives.len().saturating_sub(1);
                for (index, alternative) in alternatives.iter().enumerate() {
                    let success = self.new_block();
                    let failure = if index == last {
                        next_test
                    } else {
                        self.new_block()
                    };
                    self.lower_pattern_test(alternative, scrut_place, success, failure);
                    self.switch_to(success);
                    if let Some(temp) = temp {
                        self.assign_operand(
                            Place::local(temp, Ty::Int(IntTy::I64), pattern.span),
                            Operand::Constant(
                                Constant::Int {
                                    magnitude: index as u128,
                                    negative: false,
                                },
                                Ty::Int(IntTy::I64),
                            ),
                            pattern.span,
                        );
                    }
                    self.goto(arm_bb);
                    if index != last {
                        self.switch_to(failure);
                    }
                }
                if alternatives.is_empty() {
                    self.goto(next_test);
                }
            }
            HirPatternKind::Struct { fields } => {
                self.lower_field_pattern_tests(fields, scrut_place, arm_bb, next_test, false);
            }
            HirPatternKind::Tuple { fields } => {
                let indexed: Vec<(usize, HirPattern)> = fields
                    .iter()
                    .enumerate()
                    .map(|(i, f)| (i, f.clone()))
                    .collect();
                self.lower_field_pattern_tests(&indexed, scrut_place, arm_bb, next_test, false);
            }
            HirPatternKind::Const(constant) => {
                let cond = self.temp_rvalue(
                    Rvalue::Binary(
                        BinaryOp::Eq,
                        Operand::Copy(scrut_place.clone()),
                        Operand::Constant(constant.clone(), pattern.ty.clone()),
                    ),
                    Ty::Bool,
                    pattern.span,
                    Mode::Read,
                );
                self.terminate(Terminator::SwitchInt {
                    discr: cond,
                    targets: vec![(1, arm_bb)],
                    otherwise: next_test,
                });
            }
        }
    }

    fn bind_pattern(&mut self, pattern: &HirPattern, place: &Place) {
        match &pattern.kind {
            HirPatternKind::Wildcard | HirPatternKind::Const(_) | HirPatternKind::Or(_) => {}
            HirPatternKind::Binding { local, .. } => {
                let mir_local = self.local_map[local];
                self.push_stmt(StatementKind::StorageLive(mir_local), pattern.span);
                let operand = self.place_operand(place.clone(), Mode::Consume);
                let ty = self.locals[mir_local.0 as usize].ty.clone();
                self.assign_operand(
                    Place::local(mir_local, ty, pattern.span),
                    operand,
                    pattern.span,
                );
                // Or-pattern alternatives bind the same local from
                // different blocks; register it for dropping once.
                if !self
                    .scopes
                    .last()
                    .is_some_and(|scope| scope.contains(&mir_local))
                {
                    self.register_scope_local(mir_local);
                }
            }
            HirPatternKind::Variant {
                variant,
                index,
                fields,
                ..
            } => {
                for (field_index, field) in fields.iter().enumerate() {
                    let mut field_place = place.clone();
                    field_place.projections.push(Projection::Downcast {
                        variant: variant.clone(),
                        index: *index,
                    });
                    field_place.projections.push(Projection::Field {
                        name: field_index.to_string(),
                        index: field_index,
                        ty: field.ty.clone(),
                    });
                    field_place.ty = field.ty.clone();
                    field_place.span = field.span;
                    self.bind_pattern(field, &field_place);
                }
            }
            // Or/struct/tuple patterns bind through
            // `bind_pattern_flow` (they may need control flow);
            // reaching here means a nested position the flow
            // walker already decomposed, so bind what is static.
            HirPatternKind::Struct { fields } => {
                for (field_index, field) in fields {
                    let mut field_place = place.clone();
                    field_place.projections.push(Projection::Field {
                        name: field_index.to_string(),
                        index: *field_index,
                        ty: field.ty.clone(),
                    });
                    field_place.ty = field.ty.clone();
                    field_place.span = field.span;
                    self.bind_pattern(field, &field_place);
                }
            }
            HirPatternKind::Tuple { fields } => {
                for (field_index, field) in fields.iter().enumerate() {
                    let mut field_place = place.clone();
                    field_place.projections.push(Projection::Field {
                        name: field_index.to_string(),
                        index: field_index,
                        ty: field.ty.clone(),
                    });
                    field_place.ty = field.ty.clone();
                    field_place.span = field.span;
                    self.bind_pattern(field, &field_place);
                }
            }
        }
    }

    /// Allocate an alternative-index temp for every or-pattern node
    /// in `pattern`.
    fn collect_or_temps(&mut self, pattern: &HirPattern) {
        match &pattern.kind {
            HirPatternKind::Or(alternatives) => {
                let temp = self.temp(Ty::Int(IntTy::I64), pattern.span);
                self.or_temps.insert(pattern_key(pattern), temp);
                for alternative in alternatives {
                    self.collect_or_temps(alternative);
                }
            }
            HirPatternKind::Variant { fields, .. } | HirPatternKind::Tuple { fields } => {
                for field in fields {
                    self.collect_or_temps(field);
                }
            }
            HirPatternKind::Struct { fields } => {
                for (_, field) in fields {
                    self.collect_or_temps(field);
                }
            }
            _ => {}
        }
    }

    /// Test the sub-patterns of a struct/tuple pattern in order,
    /// chaining through fresh blocks; the last lands in `arm_bb`.
    fn lower_field_pattern_tests(
        &mut self,
        fields: &[(usize, HirPattern)],
        scrut_place: &Place,
        arm_bb: BlockId,
        next_test: BlockId,
        _variant: bool,
    ) {
        let testable: Vec<&(usize, HirPattern)> = fields
            .iter()
            .filter(|(_, field)| {
                !matches!(
                    field.kind,
                    HirPatternKind::Wildcard | HirPatternKind::Binding { .. }
                )
            })
            .collect();
        if testable.is_empty() {
            self.goto(arm_bb);
            return;
        }
        let last = testable.len() - 1;
        for (position, (field_index, field)) in testable.into_iter().enumerate() {
            let mut field_place = scrut_place.clone();
            field_place.projections.push(Projection::Field {
                name: field_index.to_string(),
                index: *field_index,
                ty: field.ty.clone(),
            });
            field_place.ty = field.ty.clone();
            field_place.span = field.span;
            let target = if position == last {
                arm_bb
            } else {
                self.new_block()
            };
            self.lower_pattern_test(field, &field_place, target, next_test);
            if position != last {
                self.switch_to(target);
            }
        }
    }

    /// Bind a pattern, generating control flow when an or-pattern
    /// is involved: switch on the recorded alternative index and
    /// bind from that alternative's places, then continue to
    /// `done`. Patterns without or-patterns bind directly.
    fn bind_pattern_flow(&mut self, pattern: &HirPattern, place: &Place, done: BlockId) {
        match &pattern.kind {
            HirPatternKind::Or(alternatives) => {
                let Some(temp) = self.or_temps.get(&pattern_key(pattern)).copied() else {
                    self.goto(done);
                    return;
                };
                let alt_blocks: Vec<BlockId> =
                    alternatives.iter().map(|_| self.new_block()).collect();
                let targets: Vec<(u128, BlockId)> = alt_blocks
                    .iter()
                    .enumerate()
                    .map(|(i, b)| (i as u128, *b))
                    .collect();
                // The test chain only reaches here after recording
                // a matched alternative, so `otherwise` is dead.
                // Routing it to `done` would make the bindings look
                // possibly-uninitialized to ownership analysis.
                let otherwise = self.new_block();
                self.terminate(Terminator::SwitchInt {
                    discr: Operand::Copy(Place::local(temp, Ty::Int(IntTy::I64), pattern.span)),
                    targets,
                    otherwise,
                });
                for (alternative, block) in alternatives.iter().zip(alt_blocks) {
                    self.switch_to(block);
                    self.bind_pattern_flow(alternative, place, done);
                }
                self.switch_to(otherwise);
                self.terminate(Terminator::Unreachable);
            }
            HirPatternKind::Variant {
                variant,
                index,
                fields,
                ..
            } if pattern_contains_or(pattern) => {
                let places: Vec<(HirPattern, Place)> = fields
                    .iter()
                    .enumerate()
                    .map(|(field_index, field)| {
                        let mut field_place = place.clone();
                        field_place.projections.push(Projection::Downcast {
                            variant: variant.clone(),
                            index: *index,
                        });
                        field_place.projections.push(Projection::Field {
                            name: field_index.to_string(),
                            index: field_index,
                            ty: field.ty.clone(),
                        });
                        field_place.ty = field.ty.clone();
                        field_place.span = field.span;
                        (field.clone(), field_place)
                    })
                    .collect();
                self.bind_fields_flow(&places, done);
            }
            HirPatternKind::Struct { fields } if pattern_contains_or(pattern) => {
                let places: Vec<(HirPattern, Place)> = fields
                    .iter()
                    .map(|(field_index, field)| {
                        let mut field_place = place.clone();
                        field_place.projections.push(Projection::Field {
                            name: field_index.to_string(),
                            index: *field_index,
                            ty: field.ty.clone(),
                        });
                        field_place.ty = field.ty.clone();
                        field_place.span = field.span;
                        (field.clone(), field_place)
                    })
                    .collect();
                self.bind_fields_flow(&places, done);
            }
            HirPatternKind::Tuple { fields } if pattern_contains_or(pattern) => {
                let places: Vec<(HirPattern, Place)> = fields
                    .iter()
                    .enumerate()
                    .map(|(field_index, field)| {
                        let mut field_place = place.clone();
                        field_place.projections.push(Projection::Field {
                            name: field_index.to_string(),
                            index: field_index,
                            ty: field.ty.clone(),
                        });
                        field_place.ty = field.ty.clone();
                        field_place.span = field.span;
                        (field.clone(), field_place)
                    })
                    .collect();
                self.bind_fields_flow(&places, done);
            }
            _ => {
                self.bind_pattern(pattern, place);
                self.goto(done);
            }
        }
    }

    fn bind_fields_flow(&mut self, fields: &[(HirPattern, Place)], done: BlockId) {
        let Some(((first_pattern, first_place), rest)) = fields.split_first() else {
            self.goto(done);
            return;
        };
        if rest.is_empty() {
            self.bind_pattern_flow(first_pattern, first_place, done);
            return;
        }
        let next = self.new_block();
        self.bind_pattern_flow(first_pattern, first_place, next);
        self.switch_to(next);
        self.bind_fields_flow(rest, done);
    }
}

/// Identity of a HIR pattern node within one match arm.
fn pattern_key(pattern: &HirPattern) -> usize {
    pattern as *const HirPattern as usize
}

fn pattern_contains_or(pattern: &HirPattern) -> bool {
    match &pattern.kind {
        HirPatternKind::Or(_) => true,
        HirPatternKind::Variant { fields, .. } | HirPatternKind::Tuple { fields } => {
            fields.iter().any(pattern_contains_or)
        }
        HirPatternKind::Struct { fields } => {
            fields.iter().any(|(_, field)| pattern_contains_or(field))
        }
        _ => false,
    }
}

impl Builder<'_> {
    fn lower_for_each(
        &mut self,
        binding: HirLocalId,
        protocol: IterProtocol,
        iterable: &HirExpr,
        body: &HirBlock,
        span: Span,
    ) -> Operand {
        let mir_binding = self.local_map[&binding];
        let binding_ty = self.locals[mir_binding.0 as usize].ty.clone();
        match protocol {
            IterProtocol::Range { inclusive } => {
                self.lower_for_range(mir_binding, binding_ty, iterable, body, inclusive, span)
            }
            IterProtocol::Array | IterProtocol::Vector | IterProtocol::Str => {
                self.lower_for_indexed(mir_binding, &binding_ty, protocol, iterable, body, span)
            }
            IterProtocol::Unknown => {
                self.lower_expr(iterable, Mode::Read);
                self.lower_block(body, Mode::Read, false);
                Operand::Constant(Constant::Unit, Ty::Unit)
            }
        }
    }

    fn lower_for_range(
        &mut self,
        binding: LocalId,
        binding_ty: Ty,
        iterable: &HirExpr,
        body: &HirBlock,
        inclusive: bool,
        span: Span,
    ) -> Operand {
        let (start_expr, end_expr, inclusive) = match &iterable.kind {
            HirExprKind::Binary { op, lhs, rhs }
                if matches!(op, BinaryOp::Range | BinaryOp::RangeInclusive) =>
            {
                (
                    lhs.as_ref().clone(),
                    rhs.as_ref().clone(),
                    *op == BinaryOp::RangeInclusive,
                )
            }
            _ => {
                // Range value in a variable: read its bounds.
                let place = if let Some(place) = self.lower_place_expr(iterable) {
                    place
                } else {
                    let operand = self.lower_expr(iterable, Mode::Consume);
                    let temp = self.temp(iterable.ty.clone(), span);
                    self.assign_operand(
                        Place::local(temp, iterable.ty.clone(), span),
                        operand,
                        span,
                    );
                    Place::local(temp, iterable.ty.clone(), span)
                };
                let mut start_place = place.clone();
                start_place.projections.push(Projection::Field {
                    name: "start".to_owned(),
                    index: 0,
                    ty: binding_ty.clone(),
                });
                start_place.ty = binding_ty.clone();
                let mut end_place = place;
                end_place.projections.push(Projection::Field {
                    name: "end".to_owned(),
                    index: 1,
                    ty: binding_ty.clone(),
                });
                end_place.ty = binding_ty.clone();
                let start = self.temp(binding_ty.clone(), span);
                self.assign_operand(
                    Place::local(start, binding_ty.clone(), span),
                    Operand::Copy(start_place),
                    span,
                );
                let end = self.temp(binding_ty.clone(), span);
                self.assign_operand(
                    Place::local(end, binding_ty.clone(), span),
                    Operand::Copy(end_place),
                    span,
                );
                return self.range_loop(binding, binding_ty, start, end, inclusive, body, span);
            }
        };
        let start_operand = self.lower_expr(&start_expr, Mode::Read);
        let current = self.temp(binding_ty.clone(), span);
        self.assign_operand(
            Place::local(current, binding_ty.clone(), span),
            start_operand,
            span,
        );
        let end_operand = self.lower_expr(&end_expr, Mode::Read);
        let end = self.temp(binding_ty.clone(), span);
        self.assign_operand(
            Place::local(end, binding_ty.clone(), span),
            end_operand,
            span,
        );
        self.range_loop(binding, binding_ty, current, end, inclusive, body, span)
    }

    #[allow(clippy::too_many_arguments)]
    fn range_loop(
        &mut self,
        binding: LocalId,
        binding_ty: Ty,
        current: LocalId,
        end: LocalId,
        inclusive: bool,
        body: &HirBlock,
        span: Span,
    ) -> Operand {
        let header = self.new_block();
        let body_bb = self.new_block();
        let increment = self.new_block();
        let exit = self.new_block();
        self.goto(header);
        self.switch_to(header);
        let cond = self.temp_rvalue(
            Rvalue::Binary(
                if inclusive {
                    BinaryOp::LtEq
                } else {
                    BinaryOp::Lt
                },
                Operand::Copy(Place::local(current, binding_ty.clone(), span)),
                Operand::Copy(Place::local(end, binding_ty.clone(), span)),
            ),
            Ty::Bool,
            span,
            Mode::Read,
        );
        self.terminate(Terminator::SwitchInt {
            discr: cond,
            targets: vec![(1, body_bb)],
            otherwise: exit,
        });
        self.switch_to(body_bb);
        self.push_stmt(StatementKind::StorageLive(binding), span);
        self.assign_operand(
            Place::local(binding, binding_ty.clone(), span),
            Operand::Copy(Place::local(current, binding_ty.clone(), span)),
            span,
        );
        self.loop_stack.push((exit, increment, self.scopes.len()));
        self.lower_block_inner(body, Mode::Read, false, vec![binding]);
        self.loop_stack.pop();
        self.goto(increment);
        self.switch_to(increment);
        if inclusive {
            // Avoid overflowing past the final value.
            let done = self.temp_rvalue(
                Rvalue::Binary(
                    BinaryOp::Eq,
                    Operand::Copy(Place::local(current, binding_ty.clone(), span)),
                    Operand::Copy(Place::local(end, binding_ty.clone(), span)),
                ),
                Ty::Bool,
                span,
                Mode::Read,
            );
            let step = self.new_block();
            self.terminate(Terminator::SwitchInt {
                discr: done,
                targets: vec![(1, exit)],
                otherwise: step,
            });
            self.switch_to(step);
        }
        let next = self.temp_rvalue(
            Rvalue::Binary(
                BinaryOp::Add,
                Operand::Copy(Place::local(current, binding_ty.clone(), span)),
                Operand::Constant(
                    Constant::Int {
                        magnitude: 1,
                        negative: false,
                    },
                    binding_ty.clone(),
                ),
            ),
            binding_ty.clone(),
            span,
            Mode::Read,
        );
        self.assign_operand(Place::local(current, binding_ty, span), next, span);
        self.goto(header);
        self.switch_to(exit);
        Operand::Constant(Constant::Unit, Ty::Unit)
    }

    #[allow(clippy::too_many_lines)]
    fn lower_for_indexed(
        &mut self,
        binding: LocalId,
        binding_ty: &Ty,
        protocol: IterProtocol,
        iterable: &HirExpr,
        body: &HirBlock,
        span: Span,
    ) -> Operand {
        let collection_operand = self.lower_expr(iterable, Mode::Consume);
        let collection = self.temp(iterable.ty.clone(), span);
        self.push_stmt(StatementKind::StorageLive(collection), span);
        self.assign_operand(
            Place::local(collection, iterable.ty.clone(), span),
            collection_operand,
            span,
        );
        self.unregister_scope_local(collection);
        self.scopes.push(vec![collection]);
        let index_ty = Ty::Int(IntTy::Usize);
        let index = self.temp(index_ty.clone(), span);
        self.assign_operand(
            Place::local(index, index_ty.clone(), span),
            Operand::Constant(
                Constant::Int {
                    magnitude: 0,
                    negative: false,
                },
                index_ty.clone(),
            ),
            span,
        );
        let header = self.new_block();
        let body_bb = self.new_block();
        let increment = self.new_block();
        let exit = self.new_block();
        self.goto(header);
        self.switch_to(header);
        let len = self.temp_rvalue(
            Rvalue::Len(Place::local(collection, iterable.ty.clone(), span)),
            index_ty.clone(),
            span,
            Mode::Read,
        );
        let cond = self.temp_rvalue(
            Rvalue::Binary(
                BinaryOp::Lt,
                Operand::Copy(Place::local(index, index_ty.clone(), span)),
                len,
            ),
            Ty::Bool,
            span,
            Mode::Read,
        );
        self.terminate(Terminator::SwitchInt {
            discr: cond,
            targets: vec![(1, body_bb)],
            otherwise: exit,
        });
        self.switch_to(body_bb);
        self.push_stmt(StatementKind::StorageLive(binding), span);
        if protocol == IterProtocol::Str {
            let mut char_place = Place::local(collection, iterable.ty.clone(), span);
            char_place
                .projections
                .push(Projection::Index(Operand::Copy(Place::local(
                    index,
                    index_ty.clone(),
                    span,
                ))));
            char_place.ty = binding_ty.clone();
            self.assign_operand(
                Place::local(binding, binding_ty.clone(), span),
                Operand::Copy(char_place),
                span,
            );
        } else {
            self.assign(
                Place::local(binding, binding_ty.clone(), span),
                Rvalue::IterElement {
                    collection: Place::local(collection, iterable.ty.clone(), span),
                    index: Operand::Copy(Place::local(index, index_ty.clone(), span)),
                },
                span,
            );
        }
        self.loop_stack.push((exit, increment, self.scopes.len()));
        self.lower_block_inner(body, Mode::Read, false, vec![binding]);
        self.loop_stack.pop();
        self.goto(increment);
        self.switch_to(increment);
        let next = self.temp_rvalue(
            Rvalue::Binary(
                BinaryOp::Add,
                Operand::Copy(Place::local(index, index_ty.clone(), span)),
                Operand::Constant(
                    Constant::Int {
                        magnitude: 1,
                        negative: false,
                    },
                    index_ty.clone(),
                ),
            ),
            index_ty.clone(),
            span,
            Mode::Read,
        );
        self.assign_operand(Place::local(index, index_ty, span), next, span);
        self.goto(header);
        self.switch_to(exit);
        self.exit_scope(span);
        Operand::Constant(Constant::Unit, Ty::Unit)
    }
}

/// Whether two places may refer to overlapping storage: same local
/// and one projection path is a prefix of the other (index
/// projections compare by position only, conservatively).
fn places_overlap(a: &Place, b: &Place) -> bool {
    if a.local != b.local {
        return false;
    }
    let shared = a.projections.len().min(b.projections.len());
    a.projections[..shared]
        .iter()
        .zip(&b.projections[..shared])
        .all(|(x, y)| match (x, y) {
            (Projection::Field { index: i, .. }, Projection::Field { index: j, .. }) => i == j,
            (Projection::Index(_), Projection::Index(_))
            | (Projection::Deref, Projection::Deref) => true,
            (Projection::Downcast { index: i, .. }, Projection::Downcast { index: j, .. }) => {
                i == j
            }
            _ => false,
        })
}
