//! FFI boundary validation and link metadata for NEXA (Milestone 6).
//!
//! Semantic analysis (`nexa-semantic`) checks that foreign signatures are
//! FFI-safe (`NX0401`/`NX0402`), that ownership annotations are
//! well-formed (`NX0403`) and that extern calls and raw-pointer operations
//! happen inside `unsafe` (`NX0404`). This crate adds the checks that need
//! a whole-function view:
//!
//! - an `#[ffi(owned, release = "f")]` return value must be released by
//!   calling `f`, transferred to another binding, passed to an `owned`
//!   parameter, or returned — otherwise it leaks (`NX0403`);
//! - releasing twice, or releasing with the wrong function, is `NX0403`;
//! - the named release function must itself be declared `extern "C"`
//!   (`NX0405` when it is missing);
//! - discarding an owned return value is `NX0403`.
//!
//! Enforcement level, honestly: this is an intraprocedural, flow-insensitive
//! scan per function body (branches are visited in source order, loops once).
//! It catches the common leak/double-release shapes in straight-line code;
//! it is not a proof for arbitrary control flow. Ownership of the pointer
//! *value* inside NEXA is still tracked by the MIR ownership analyzer
//! (pointers themselves are `Copy`, which is why this boundary check exists).
//!
//! It also extracts [`ExternDecl`] link metadata for the native backend and
//! provides [`check_target`]: native FFI is only supported on the native
//! target; the VM target reports it clearly instead of pretending.

use nexa_parser::ast::{Block, Expr, ExprKind, FnDecl, ItemKind, Program, Stmt, StmtKind};
use nexa_semantic::{DefinitionInfo, FfiOwnership, SemanticResult};
use nexa_source::{Diagnostic, Span};
use std::collections::HashMap;

/// One foreign function as the linker/backend needs it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExternDecl {
    pub name: String,
    pub link_name: String,
    pub link_lib: Option<String>,
    pub span: Span,
}

/// All `extern "C"` declarations in a program, in declaration order.
#[must_use]
pub fn extern_declarations(program: &Program, semantic: &SemanticResult) -> Vec<ExternDecl> {
    let mut out = Vec::new();
    for item in &program.items {
        if let ItemKind::ExternBlock(block) = &item.kind {
            for f in &block.functions {
                if let Some(DefinitionInfo::Function(info)) = semantic.definitions.get(&f.name.name)
                {
                    out.push(ExternDecl {
                        name: info.name.clone(),
                        link_name: info.link_name.clone(),
                        link_lib: info.link_lib.clone(),
                        span: info.span,
                    });
                }
            }
        }
    }
    out
}

/// Libraries named by `#[link(name = "...")]`, deduplicated, in order.
#[must_use]
pub fn link_libraries(program: &Program, semantic: &SemanticResult) -> Vec<String> {
    let mut libs: Vec<String> = Vec::new();
    for decl in extern_declarations(program, semantic) {
        if let Some(lib) = decl.link_lib {
            if !libs.contains(&lib) {
                libs.push(lib);
            }
        }
    }
    libs
}

/// Execution targets known to the toolchain.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Target {
    Native,
    Vm,
}

/// Native FFI cannot run on the VM target (which does not exist yet and,
/// when it does, will not silently load native libraries). Returns a
/// diagnostic when the program uses FFI on an unsupported target.
#[must_use]
pub fn check_target(
    target: Target,
    program: &Program,
    semantic: &SemanticResult,
) -> Vec<Diagnostic> {
    if target == Target::Native {
        return Vec::new();
    }
    extern_declarations(program, semantic)
        .into_iter()
        .map(|decl| {
            Diagnostic::error(
                "NX0401",
                format!(
                    "extern function `{}` cannot be called on the VM target: native FFI requires the native target",
                    decl.name
                ),
                decl.span,
            )
            .with_help("build with --target native, or remove the FFI dependency")
        })
        .collect()
}

struct OwnedReturn {
    release: String,
}

struct Checker<'a> {
    semantic: &'a SemanticResult,
    owned_returns: HashMap<String, OwnedReturn>,
    /// extern fn name -> per-parameter ownership.
    param_ownership: HashMap<String, Vec<FfiOwnership>>,
    diagnostics: Vec<Diagnostic>,
    /// Stack of scopes: binding name -> owned state.
    scopes: Vec<HashMap<String, OwnedState>>,
    /// Names already released in this function (double-release check).
    released: Vec<String>,
}

#[derive(Clone)]
struct OwnedState {
    release: String,
    span: Span,
    discharged: bool,
}

/// Validate the FFI ownership boundary over a whole program.
#[must_use]
pub fn validate(program: &Program, semantic: &SemanticResult) -> Vec<Diagnostic> {
    let mut checker = Checker {
        semantic,
        owned_returns: HashMap::new(),
        param_ownership: HashMap::new(),
        diagnostics: Vec::new(),
        scopes: Vec::new(),
        released: Vec::new(),
    };
    for (name, def) in &semantic.definitions {
        if let DefinitionInfo::Function(info) = def {
            if info.is_extern {
                checker.param_ownership.insert(
                    name.clone(),
                    info.params.iter().map(|p| p.ffi.ownership).collect(),
                );
                if info.ffi_return.ownership == FfiOwnership::Owned {
                    if let Some(release) = &info.ffi_return.release {
                        checker.owned_returns.insert(
                            name.clone(),
                            OwnedReturn {
                                release: release.clone(),
                            },
                        );
                        // The release function must be declared extern.
                        match semantic.definitions.get(release) {
                            Some(DefinitionInfo::Function(release_info))
                                if release_info.is_extern => {}
                            _ => checker.diagnostics.push(
                                Diagnostic::error(
                                    "NX0405",
                                    format!(
                                        "release function `{release}` for owned return of `{name}` is not declared in an extern \"C\" block"
                                    ),
                                    info.span,
                                )
                                .with_help(
                                    "declare the release function next to the allocating function",
                                ),
                            ),
                        }
                    }
                }
            }
        }
    }
    for item in &program.items {
        match &item.kind {
            ItemKind::Fn(decl) => checker.check_fn(decl),
            ItemKind::Impl(decl) => {
                for method in &decl.methods {
                    checker.check_fn(method);
                }
            }
            _ => {}
        }
    }
    checker.diagnostics
}

impl Checker<'_> {
    fn error(&mut self, code: &'static str, message: String, span: Span, help: &str) {
        self.diagnostics
            .push(Diagnostic::error(code, message, span).with_help(help.to_owned()));
    }

    fn check_fn(&mut self, decl: &FnDecl) {
        self.released.clear();
        self.scopes.push(HashMap::new());
        self.check_block(&decl.body);
        self.exit_scope();
    }

    fn exit_scope(&mut self) {
        if let Some(scope) = self.scopes.pop() {
            for (name, state) in scope {
                if !state.discharged {
                    self.error(
                        "NX0403",
                        format!(
                            "owned FFI pointer `{name}` is never released; it must be passed to `{}`",
                            state.release
                        ),
                        state.span,
                        "call the release function, transfer ownership, or return the pointer",
                    );
                }
            }
        }
    }

    fn lookup_owned(&mut self, name: &str) -> Option<OwnedState> {
        self.scopes
            .iter()
            .rev()
            .find_map(|scope| scope.get(name).cloned())
    }

    fn discharge(&mut self, name: &str) {
        for scope in self.scopes.iter_mut().rev() {
            if let Some(state) = scope.get_mut(name) {
                state.discharged = true;
                return;
            }
        }
    }

    fn register(&mut self, name: &str, release: String, span: Span) {
        if let Some(scope) = self.scopes.last_mut() {
            scope.insert(
                name.to_owned(),
                OwnedState {
                    release,
                    span,
                    discharged: false,
                },
            );
        }
    }

    /// If `expr` is (possibly inside `unsafe`) a call returning an owned
    /// pointer, return its release function name.
    fn owned_call_release(&self, expr: &Expr) -> Option<String> {
        match &expr.kind {
            ExprKind::Unsafe(block) => block
                .tail
                .as_ref()
                .and_then(|tail| self.owned_call_release(tail)),
            ExprKind::Block(block) => block
                .tail
                .as_ref()
                .and_then(|tail| self.owned_call_release(tail)),
            ExprKind::Call { callee, .. } => {
                if let ExprKind::Path(path) = &callee.kind {
                    if path.segments.len() == 1 {
                        return self
                            .owned_returns
                            .get(path.last())
                            .map(|owned| owned.release.clone());
                    }
                }
                None
            }
            _ => None,
        }
    }

    fn check_block(&mut self, block: &Block) {
        self.scopes.push(HashMap::new());
        for stmt in &block.statements {
            self.check_stmt(stmt);
        }
        if let Some(tail) = &block.tail {
            self.check_expr(tail);
        }
        self.exit_scope();
    }

    fn check_stmt(&mut self, stmt: &Stmt) {
        match &stmt.kind {
            StmtKind::Let { name, value, .. } => {
                if let Some(release) = self.owned_call_release(value) {
                    self.check_expr(value);
                    self.register(&name.name, release, name.span);
                    return;
                }
                // Transfer: `let q = p;` where p is owned.
                if let ExprKind::Path(path) = &value.kind {
                    if path.segments.len() == 1 {
                        if let Some(state) = self.lookup_owned(path.last()) {
                            if !state.discharged {
                                self.discharge(path.last());
                                self.register(&name.name, state.release, name.span);
                                return;
                            }
                        }
                    }
                }
                self.check_expr(value);
            }
            StmtKind::Return(value) => {
                if let Some(value) = value {
                    // Returning an owned pointer transfers ownership out.
                    if let ExprKind::Path(path) = &value.kind {
                        if path.segments.len() == 1 && self.lookup_owned(path.last()).is_some() {
                            self.discharge(path.last());
                        }
                    }
                    self.check_expr(value);
                }
            }
            StmtKind::Expr(expr) => {
                if let Some(release) = self.owned_call_release(expr) {
                    self.error(
                        "NX0403",
                        format!(
                            "owned FFI pointer returned here is discarded; bind it and release it with `{release}`"
                        ),
                        expr.span,
                    "bind the result, use it, then call the release function",
                    );
                }
                self.check_expr(expr);
            }
            StmtKind::Break | StmtKind::Continue => {}
        }
    }

    fn check_call_expr(&mut self, callee: &Expr, args: &[Expr]) {
        if let ExprKind::Path(path) = &callee.kind {
            if path.segments.len() == 1 {
                let callee_name = path.last().to_owned();
                for (index, arg) in args.iter().enumerate() {
                    if let ExprKind::Path(arg_path) = &arg.kind {
                        if arg_path.segments.len() == 1 {
                            self.check_owned_argument(
                                &callee_name,
                                index,
                                arg_path.last(),
                                arg.span,
                            );
                        }
                    }
                    self.check_expr(arg);
                }
                return;
            }
        }
        self.check_expr(callee);
        for arg in args {
            self.check_expr(arg);
        }
    }

    fn check_assign_expr(&mut self, target: &Expr, value: &Expr) {
        if let Some(release) = self.owned_call_release(value) {
            if let ExprKind::Path(path) = &target.kind {
                if path.segments.len() == 1 {
                    let name = path.last().to_owned();
                    if let Some(state) = self.lookup_owned(&name) {
                        if !state.discharged {
                            self.error(
                                    "NX0403",
                                    format!(
                                        "assigning over owned FFI pointer `{name}` leaks it; release it with `{}` first",
                                        state.release
                                    ),
                                    target.span,
                                    "call the release function before reassigning",
                                );
                        }
                    }
                    self.check_expr(value);
                    self.register(&name, release, target.span);
                    return;
                }
            }
        }
        self.check_expr(target);
        self.check_expr(value);
    }

    fn check_expr(&mut self, expr: &Expr) {
        match &expr.kind {
            ExprKind::Call { callee, args } => self.check_call_expr(callee, args),
            ExprKind::Assign { target, value, .. } => {
                self.check_assign_expr(target, value);
            }
            ExprKind::Block(block) | ExprKind::Unsafe(block) => self.check_block(block),
            ExprKind::If {
                condition,
                then_block,
                else_block,
            } => {
                self.check_expr(condition);
                self.check_block(then_block);
                if let Some(else_expr) = else_block {
                    self.check_expr(else_expr);
                }
            }
            ExprKind::While { condition, body } => {
                self.check_expr(condition);
                self.check_block(body);
            }
            ExprKind::For { iterable, body, .. } => {
                self.check_expr(iterable);
                self.check_block(body);
            }
            ExprKind::Loop(body) => self.check_block(body),
            ExprKind::Match { scrutinee, arms } => {
                self.check_expr(scrutinee);
                for arm in arms {
                    if let Some(guard) = &arm.guard {
                        self.check_expr(guard);
                    }
                    match &arm.body {
                        nexa_parser::ast::MatchBody::Expr(e) => self.check_expr(e),
                        nexa_parser::ast::MatchBody::Block(b) => self.check_block(b),
                    }
                }
            }
            ExprKind::Binary { lhs, rhs, .. } => {
                self.check_expr(lhs);
                self.check_expr(rhs);
            }
            ExprKind::Unary { operand, .. }
            | ExprKind::Try(operand)
            | ExprKind::Spawn(operand)
            | ExprKind::Await(operand) => self.check_expr(operand),
            ExprKind::Cast { value, .. } => self.check_expr(value),
            ExprKind::Index { base, index } => {
                self.check_expr(base);
                self.check_expr(index);
            }
            ExprKind::Field { base, .. } => self.check_expr(base),
            ExprKind::Array(items) => {
                for item in items {
                    self.check_expr(item);
                }
            }
            ExprKind::StructLiteral { fields, .. } => {
                for (_, value) in fields {
                    self.check_expr(value);
                }
            }
            ExprKind::InterpolatedString(parts) => {
                for part in parts {
                    if let nexa_parser::ast::InterpPart::Expr(embedded) = part {
                        self.check_expr(embedded);
                    }
                }
            }
            _ => {}
        }
        let _ = self.semantic;
    }

    fn check_owned_argument(
        &mut self,
        callee_name: &str,
        index: usize,
        arg_name: &str,
        span: Span,
    ) {
        let Some(state) = self.lookup_owned(arg_name) else {
            // Not a tracked owned binding: still catch double release of a
            // name we released earlier in this function.
            if self.released.iter().any(|n| n == arg_name)
                && self
                    .owned_returns
                    .values()
                    .any(|owned| owned.release == callee_name)
            {
                self.error(
                    "NX0403",
                    format!("owned FFI pointer `{arg_name}` is released twice"),
                    span,
                    "release each owned pointer exactly once",
                );
            }
            return;
        };
        if state.discharged {
            if callee_name == state.release {
                self.error(
                    "NX0403",
                    format!("owned FFI pointer `{arg_name}` is released twice"),
                    span,
                    "release each owned pointer exactly once",
                );
            }
            return;
        }
        if callee_name == state.release {
            self.discharge(arg_name);
            self.released.push(arg_name.to_owned());
            return;
        }
        // Passing to an `owned` parameter transfers ownership.
        if let Some(ownerships) = self.param_ownership.get(callee_name) {
            if ownerships.get(index) == Some(&FfiOwnership::Owned) {
                self.discharge(arg_name);
                return;
            }
        }
        // Any other call borrows the pointer; ownership stays here. But a
        // call to a *different* release-looking function is suspicious only
        // if it is some other owned type's release function.
        if self
            .owned_returns
            .values()
            .any(|owned| owned.release == callee_name)
        {
            self.error(
                "NX0403",
                format!(
                    "owned FFI pointer `{arg_name}` must be released with `{}`, not `{callee_name}`",
                    state.release
                ),
                span,
                "use the release function named in the ffi annotation",
            );
        }
    }
}
