//! Typed, desugared high-level IR (HIR) for NEXA (Milestone 5).
//!
//! HIR is lowered from the AST together with semantic results: every
//! expression carries its resolved [`Ty`] and [`Span`], names are resolved
//! to [`LocalId`]s or qualified item names, and surface syntax is
//! desugared:
//!
//! - `for` loops become [`ExprKind::ForEach`] with an explicit iteration
//!   protocol (range / array / vector / string) for MIR to expand.
//! - Compound assignment `x += e` becomes `x = x + e` with the target
//!   represented once as a [`Place`], so MIR evaluates indices once.
//! - `expr?` becomes a `match` whose error arm returns early.
//! - `f"text {expr}"` becomes `__nexa_str_concat` calls over the
//!   per-type `*_to_string` intrinsics (embedded `String` places are
//!   borrowed, not moved).
//! - `else if` chains are nested `if` expressions.
//! - Literals become typed [`Constant`]s.
//! - Method calls become ordinary calls to `Type::method` with the
//!   receiver as the explicit first argument (borrow-adjusted to the
//!   `self` parameter type where the receiver is a place).
//! - Closures are lifted to synthetic `$closure$<span>` functions
//!   whose hidden first parameter is `&mut (captures...)`; inside the
//!   body a captured name is the place `(*$env).<index>`, so mutable
//!   captures persist across calls and moving a non-`Copy` capture
//!   out is the usual borrowed-content ownership error. The creation
//!   site is [`ExprKind::Closure`] with the capture value expressions
//!   in first-use order.
//!
//! HIR lowering is total: on a program with semantic errors it still
//! produces a best-effort tree with `Ty::Unknown` where types are missing.
//! The pipeline in `nexa-mir` only lowers programs that type-check.

use nexa_parser::ast::{
    AssignOp, BinaryOp, Block as AstBlock, Closure as AstClosure, ClosureBody, Expr as AstExpr,
    ExprKind as AstExprKind, FnDecl, GenericKind, InterpPart, ItemKind as AstItemKind, MatchBody,
    Path, Pattern as AstPattern, PatternKind as AstPatternKind, Program as AstProgram,
    StmtKind as AstStmtKind, Type as AstType, TypeKind as AstTypeKind, UnaryOp,
};
use nexa_semantic::{
    DefinitionInfo, DynCoercionKind, FunctionInfo, SemanticResult, Ty, VariantInfo,
};
use nexa_source::Span;
use std::collections::HashMap;

/// Identity of a local binding within one function.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct LocalId(pub u32);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LocalKind {
    Param,
    User,
    Pattern,
    Synthetic,
}

#[derive(Debug, Clone, PartialEq)]
pub struct LocalDecl {
    pub id: LocalId,
    pub name: String,
    pub ty: Ty,
    pub mutable: bool,
    pub kind: LocalKind,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Program {
    pub module: String,
    pub items: Vec<Item>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Item {
    pub public: bool,
    pub kind: ItemKind,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub enum ItemKind {
    Function(Function),
    Struct {
        name: String,
        generics: Vec<String>,
        fields: Vec<(String, Ty)>,
        repr_c: bool,
        opaque: bool,
    },
    ExternFunction {
        name: String,
        link_name: String,
        link_lib: Option<String>,
        params: Vec<(String, Ty)>,
        ret: Ty,
        span: Span,
    },
    Enum {
        name: String,
        generics: Vec<String>,
        variants: Vec<(String, VariantInfo)>,
    },
    Trait {
        name: String,
        generics: Vec<String>,
        methods: Vec<FunctionSignature>,
    },
    Impl {
        trait_name: Option<String>,
        self_ty: Ty,
        methods: Vec<Function>,
    },
    Const {
        name: String,
        ty: Ty,
        value: Expr,
    },
    Use {
        path: String,
        alias: Option<String>,
    },
    Resource(Resource),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Resource {
    pub name: String,
    pub entries: Vec<ResourceEntry>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ResourceEntry {
    pub key: String,
    pub amount: u128,
    pub unit: String,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub struct FunctionSignature {
    pub name: String,
    pub params: Vec<(String, Ty, bool)>,
    pub ret: Ty,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Function {
    /// Source name, e.g. `main` or `area`.
    pub name: String,
    /// Unique name for backends, e.g. `main` or `Point::area`.
    pub qualified_name: String,
    pub is_task: bool,
    pub is_async: bool,
    pub generics: Vec<String>,
    pub params: Vec<LocalId>,
    pub ret: Ty,
    pub locals: Vec<LocalDecl>,
    pub body: Block,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Block {
    pub statements: Vec<Stmt>,
    pub tail: Option<Box<Expr>>,
    pub ty: Ty,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Stmt {
    pub kind: StmtKind,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub enum StmtKind {
    Let {
        local: LocalId,
        mutable: bool,
        value: Expr,
    },
    Return(Option<Expr>),
    Break,
    Continue,
    Expr(Expr),
}

/// A typed constant. Integer magnitude is kept unsigned with an explicit
/// sign so `-128i8` and `u128::MAX` both round-trip.
#[derive(Debug, Clone, PartialEq)]
pub enum Constant {
    Int {
        magnitude: u128,
        negative: bool,
    },
    Float(f64),
    String(String),
    Char(char),
    Bool(bool),
    Unit,
    /// Null raw pointer; the expression type gives the pointee type.
    Null,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Expr {
    pub kind: ExprKind,
    pub ty: Ty,
    pub span: Span,
}

/// An assignable/borrowable location.
#[derive(Debug, Clone, PartialEq)]
pub struct Place {
    pub kind: PlaceKind,
    pub ty: Ty,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub enum PlaceKind {
    Local(LocalId),
    Field {
        base: Box<Place>,
        name: String,
        index: usize,
    },
    Index {
        base: Box<Place>,
        index: Box<Expr>,
    },
    /// `*expr` where `expr` evaluates to a reference.
    Deref(Box<Expr>),
}

#[derive(Debug, Clone, PartialEq)]
pub enum Callee {
    /// Top-level function, method (`Type::method`) or external path.
    Named(String),
    /// `print` / `panic` / runtime builtins (`sleep_ms`, `channel`,
    /// `channel_send`, `task_cancel`, ...) until the standard library
    /// lands. Receiver-taking runtime builtins receive `&receiver` as
    /// their first argument.
    Builtin(String),
    /// Function-typed value.
    Indirect(Box<Expr>),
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
}

/// How a `for` loop iterates; MIR expands the protocol.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IterProtocol {
    Range { inclusive: bool },
    Array,
    Vector,
    Str,
    Unknown,
}

#[derive(Debug, Clone, PartialEq)]
pub enum ExprKind {
    Const(Constant),
    /// Read of a place (copy or move is decided by MIR from the type).
    PlaceRead(Place),
    /// Reference to a function item as a value.
    FunctionRef(String),
    /// Reference to a `const` item.
    ConstRef(String),
    /// Unresolved/external value path, kept for diagnostics completeness.
    NamedValue(String),
    Aggregate {
        kind: AggregateKind,
        fields: Vec<Expr>,
    },
    Call {
        callee: Callee,
        args: Vec<Expr>,
    },
    Index {
        base: Box<Expr>,
        index: Box<Expr>,
    },
    Field {
        base: Box<Expr>,
        name: String,
        index: usize,
    },
    Unary {
        op: UnaryOp,
        operand: Box<Expr>,
    },
    Borrow {
        mutable: bool,
        place: Place,
    },
    /// Borrow of a temporary value, e.g. `&"hi"` or `&Point { .. }`.
    /// MIR materializes the value in a temp local (temporary lifetime
    /// extension: the temp lives as long as the borrow is used).
    BorrowTemp {
        mutable: bool,
        value: Box<Expr>,
    },
    Binary {
        op: BinaryOp,
        lhs: Box<Expr>,
        rhs: Box<Expr>,
    },
    Assign {
        target: Place,
        value: Box<Expr>,
    },
    If {
        condition: Box<Expr>,
        then_block: Block,
        else_block: Option<Box<Expr>>,
    },
    While {
        condition: Box<Expr>,
        body: Block,
    },
    ForEach {
        binding: LocalId,
        protocol: IterProtocol,
        iterable: Box<Expr>,
        body: Block,
    },
    Loop(Block),
    Match {
        scrutinee: Box<Expr>,
        arms: Vec<MatchArm>,
    },
    Block(Block),
    Unsafe(Block),
    Spawn {
        function: String,
        args: Vec<Expr>,
        /// `lazy worker(args)`: build a `Future<T>` without
        /// starting the task; `await`/`.spawn()` starts it.
        lazy: bool,
    },
    SpawnExpr(Box<Expr>),
    Await(Box<Expr>),
    /// Diverging early return (from `?` desugaring).
    Return(Box<Expr>),
    /// Explicit conversion `value as Ty`.
    Cast {
        value: Box<Expr>,
        to: Ty,
    },
    /// Closure creation: the lifted `$closure$<span>` function plus
    /// the captured values (copy or move decided by MIR from each
    /// capture type). The expression type is `fn(A) -> B`.
    Closure {
        function: String,
        captures: Vec<Expr>,
        /// Index of the capture slot holding the closure itself
        /// (recursive closure); backends patch it after creation.
        recursive_capture: Option<usize>,
    },
    /// Trait-object coercion: build the fat pointer
    /// `{ data, vtable }`. `methods` are the concrete
    /// `Type::method` targets in trait declaration order; empty
    /// for reborrows (`&mut dyn` -> `&dyn`, `&Box<dyn>` -> `&dyn`),
    /// where the fat pointer is copied. `kind` distinguishes
    /// borrowing in place, moving into a fresh `Box` allocation,
    /// and borrowing through a box.
    DynCoerce {
        value: Box<Expr>,
        trait_name: String,
        concrete_ty: Ty,
        methods: Vec<String>,
        kind: DynCoercionKind,
    },
    /// Method call through a trait object: dispatch via vtable slot.
    VirtualCall {
        receiver: Box<Expr>,
        trait_name: String,
        slot: usize,
        method: String,
        params: Vec<Ty>,
        ret: Ty,
        args: Vec<Expr>,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub struct MatchArm {
    pub pattern: Pattern,
    pub guard: Option<Expr>,
    pub body: Expr,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Pattern {
    pub kind: PatternKind,
    pub ty: Ty,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub enum PatternKind {
    Wildcard,
    Binding {
        local: LocalId,
        name: String,
    },
    Variant {
        enum_name: String,
        variant: String,
        index: usize,
        fields: Vec<Pattern>,
    },
    /// Struct destructuring: (field index, sub-pattern) pairs.
    Struct {
        fields: Vec<(usize, Pattern)>,
    },
    /// Tuple destructuring, fields in order.
    Tuple {
        fields: Vec<Pattern>,
    },
    /// Or-pattern: matches when any alternative matches. Binding
    /// locals are shared across alternatives (semantic analysis
    /// requires identical binding names/types).
    Or(Vec<Pattern>),
    Const(Constant),
}

// ---------------------------------------------------------------------------
// Lowering
// ---------------------------------------------------------------------------

/// Lower a parsed, semantically analyzed program to HIR.
#[must_use]
pub fn lower(program: &AstProgram, semantic: &SemanticResult) -> Program {
    let mut lowerer = Lowerer {
        semantic,
        scopes: Vec::new(),
        locals: Vec::new(),
        next_local: 0,
        current_return: Ty::Unit,
        pending: Vec::new(),
        current_generics: Vec::new(),
        capture_scopes: Vec::new(),
        pattern_record: Vec::new(),
        pattern_reuse: Vec::new(),
    };
    let mut items = Vec::new();
    for item in &program.items {
        if let AstItemKind::ExternBlock(block) = &item.kind {
            for opaque in &block.opaque_types {
                items.push(Item {
                    public: item.public,
                    kind: ItemKind::Struct {
                        name: opaque.name.clone(),
                        generics: Vec::new(),
                        fields: Vec::new(),
                        repr_c: true,
                        opaque: true,
                    },
                    span: opaque.span,
                });
            }
            for f in &block.functions {
                let info = match lowerer.semantic.definitions.get(&f.name.name) {
                    Some(DefinitionInfo::Function(info)) => Some(info.clone()),
                    _ => None,
                };
                let (link_name, link_lib, params, ret) = match &info {
                    Some(info) => (
                        info.link_name.clone(),
                        info.link_lib.clone(),
                        info.params
                            .iter()
                            .map(|p| (p.name.clone(), p.ty.clone()))
                            .collect(),
                        info.ret.clone(),
                    ),
                    None => (
                        f.name.name.clone(),
                        None,
                        f.params
                            .iter()
                            .map(|p| (p.name.name.clone(), lowerer.annotation_ty(&p.ty)))
                            .collect(),
                        f.return_type
                            .as_ref()
                            .map_or(Ty::Unit, |t| lowerer.annotation_ty(t)),
                    ),
                };
                items.push(Item {
                    public: item.public,
                    kind: ItemKind::ExternFunction {
                        name: f.name.name.clone(),
                        link_name,
                        link_lib,
                        params,
                        ret,
                        span: f.name.span,
                    },
                    span: f.span,
                });
            }
            continue;
        }
        items.push(Item {
            public: item.public,
            kind: lowerer.lower_item(&item.kind),
            span: item.span,
        });
        // Lifted closure functions created while lowering this item.
        items.append(&mut lowerer.pending);
    }
    Program {
        module: program.module.name.clone(),
        items,
        span: program.span,
    }
}

#[derive(Clone)]
struct Binding {
    id: LocalId,
    ty: Ty,
}

/// A captured name inside a lifted closure body: field `index` of
/// the environment tuple behind the `$env` parameter.
#[derive(Clone)]
struct CaptureBinding {
    env_local: LocalId,
    index: usize,
    ty: Ty,
    tuple_ty: Ty,
}

struct Lowerer<'a> {
    semantic: &'a SemanticResult,
    scopes: Vec<HashMap<String, Binding>>,
    locals: Vec<LocalDecl>,
    next_local: u32,
    current_return: Ty,
    /// Lifted closure functions waiting to become top-level items.
    pending: Vec<Item>,
    /// Generic parameters of the function being lowered (inherited
    /// by closures lifted out of it).
    current_generics: Vec<String>,
    /// Capture maps of the lifted closures being lowered, innermost
    /// last. Locals shadow captures of the same name.
    capture_scopes: Vec<HashMap<String, CaptureBinding>>,
    /// Or-pattern binding bookkeeping: while lowering the first
    /// alternative of an or-pattern, created binding locals are
    /// recorded here; later alternatives reuse them via
    /// `pattern_reuse` so the arm body sees one local per name.
    pattern_record: Vec<HashMap<String, LocalId>>,
    pattern_reuse: Vec<HashMap<String, LocalId>>,
}

impl Lowerer<'_> {
    fn expr_ty(&self, expr: &AstExpr) -> Ty {
        self.semantic
            .expr_type(expr.span)
            .cloned()
            .unwrap_or(Ty::Unknown)
    }

    fn annotation_ty(&self, ty: &AstType) -> Ty {
        self.semantic
            .annotation_type(ty.span)
            .cloned()
            .unwrap_or_else(|| type_from_ast(ty))
    }

    fn new_local(
        &mut self,
        name: &str,
        ty: Ty,
        mutable: bool,
        kind: LocalKind,
        span: Span,
    ) -> LocalId {
        let id = LocalId(self.next_local);
        self.next_local += 1;
        self.locals.push(LocalDecl {
            id,
            name: name.to_owned(),
            ty,
            mutable,
            kind,
            span,
        });
        id
    }

    fn bind(&mut self, name: &str, id: LocalId, ty: Ty) {
        if let Some(scope) = self.scopes.last_mut() {
            scope.insert(name.to_owned(), Binding { id, ty });
        }
    }

    fn lookup(&self, name: &str) -> Option<Binding> {
        self.scopes
            .iter()
            .rev()
            .find_map(|scope| scope.get(name).cloned())
    }

    fn lookup_capture(&self, name: &str) -> Option<CaptureBinding> {
        self.capture_scopes
            .iter()
            .rev()
            .find_map(|scope| scope.get(name).cloned())
    }

    /// The place `(*$env).<index>` for a captured name.
    fn capture_place(capture: &CaptureBinding, span: Span) -> Place {
        let env_ty = Ty::Reference {
            mutable: true,
            inner: Box::new(capture.tuple_ty.clone()),
        };
        Place {
            kind: PlaceKind::Field {
                base: Box::new(Place {
                    kind: PlaceKind::Deref(Box::new(Expr {
                        kind: ExprKind::PlaceRead(Place {
                            kind: PlaceKind::Local(capture.env_local),
                            ty: env_ty.clone(),
                            span,
                        }),
                        ty: env_ty,
                        span,
                    })),
                    ty: capture.tuple_ty.clone(),
                    span,
                }),
                name: capture.index.to_string(),
                index: capture.index,
            },
            ty: capture.ty.clone(),
            span,
        }
    }

    #[allow(clippy::too_many_lines)]
    fn lower_item(&mut self, kind: &AstItemKind) -> ItemKind {
        match kind {
            AstItemKind::Fn(decl) => {
                let info = match self.semantic.definitions.get(&decl.name.name) {
                    Some(DefinitionInfo::Function(info)) => Some(info.clone()),
                    _ => None,
                };
                ItemKind::Function(self.lower_function(decl, &decl.name.name, info.as_ref()))
            }
            AstItemKind::Struct(decl) => {
                let (fields, generics, repr_c, opaque) =
                    match self.semantic.definitions.get(&decl.name.name) {
                        Some(DefinitionInfo::Struct {
                            fields,
                            generics,
                            repr_c,
                            opaque,
                            ..
                        }) => (fields.clone(), generics.clone(), *repr_c, *opaque),
                        _ => (
                            decl.fields
                                .iter()
                                .map(|f| (f.name.name.clone(), self.annotation_ty(&f.ty)))
                                .collect(),
                            generic_names(&decl.generics),
                            false,
                            false,
                        ),
                    };
                ItemKind::Struct {
                    name: decl.name.name.clone(),
                    generics,
                    fields,
                    repr_c,
                    opaque,
                }
            }
            AstItemKind::ExternBlock(block) => {
                // One HIR item per declaration is represented by the first
                // function; additional functions are appended by `lower`
                // through `extern_items`. This arm is unreachable because
                // `lower` expands extern blocks before calling lower_item.
                let _ = block;
                ItemKind::Use {
                    path: String::new(),
                    alias: None,
                }
            }
            AstItemKind::Enum(decl) => {
                let (variants, generics) = match self.semantic.definitions.get(&decl.name.name) {
                    Some(DefinitionInfo::Enum {
                        variants, generics, ..
                    }) => (variants.clone(), generics.clone()),
                    _ => (Vec::new(), generic_names(&decl.generics)),
                };
                ItemKind::Enum {
                    name: decl.name.name.clone(),
                    generics,
                    variants,
                }
            }
            AstItemKind::Trait(decl) => {
                let methods = match self.semantic.definitions.get(&decl.name.name) {
                    Some(DefinitionInfo::Trait { methods, .. }) => methods
                        .iter()
                        .map(|m| FunctionSignature {
                            name: m.name.clone(),
                            params: m
                                .params
                                .iter()
                                .map(|p| (p.name.clone(), p.ty.clone(), p.mutable))
                                .collect(),
                            ret: m.ret.clone(),
                            span: m.span,
                        })
                        .collect(),
                    _ => Vec::new(),
                };
                ItemKind::Trait {
                    name: decl.name.name.clone(),
                    generics: generic_names(&decl.generics),
                    methods,
                }
            }
            AstItemKind::Impl(decl) => {
                let self_ty = self.annotation_ty(&decl.self_type);
                let type_name = type_name_of(&self_ty);
                let methods =
                    decl.methods
                        .iter()
                        .map(|method| {
                            let info = self.semantic.methods.get(&type_name).and_then(|ms| {
                                ms.iter().find(|m| m.span == method.name.span).cloned()
                            });
                            let qualified = format!("{type_name}::{}", method.name.name);
                            self.lower_function(method, &qualified, info.as_ref())
                        })
                        .collect();
                ItemKind::Impl {
                    trait_name: decl.trait_path.as_ref().map(|p| p.last().to_owned()),
                    self_ty,
                    methods,
                }
            }
            AstItemKind::Const(decl) => {
                let ty = match self.semantic.definitions.get(&decl.name.name) {
                    Some(DefinitionInfo::Const { ty, .. }) => ty.clone(),
                    _ => self.annotation_ty(&decl.ty),
                };
                self.scopes.push(HashMap::new());
                let saved = std::mem::replace(&mut self.current_return, Ty::Unit);
                let value = self.lower_expr(&decl.value);
                self.current_return = saved;
                self.scopes.pop();
                ItemKind::Const {
                    name: decl.name.name.clone(),
                    ty,
                    value,
                }
            }
            AstItemKind::Use(decl) => ItemKind::Use {
                path: path_string(&decl.path),
                alias: decl.alias.as_ref().map(|a| a.name.clone()),
            },
            AstItemKind::Resource(decl) => ItemKind::Resource(Resource {
                name: decl.name.name.clone(),
                entries: decl
                    .entries
                    .iter()
                    .map(|e| ResourceEntry {
                        key: e.key.name.clone(),
                        amount: parse_int_magnitude(&e.value).unwrap_or(0),
                        unit: e.unit.name.clone(),
                        span: e.span,
                    })
                    .collect(),
            }),
        }
    }

    fn lower_function(
        &mut self,
        decl: &FnDecl,
        qualified_name: &str,
        info: Option<&FunctionInfo>,
    ) -> Function {
        let saved_locals = std::mem::take(&mut self.locals);
        let saved_next = std::mem::replace(&mut self.next_local, 0);
        let ret = info.map_or_else(
            || {
                decl.return_type
                    .as_ref()
                    .map_or(Ty::Unit, |t| self.annotation_ty(t))
            },
            |i| i.ret.clone(),
        );
        let saved_return = std::mem::replace(&mut self.current_return, ret.clone());
        let generics = info.map_or_else(|| generic_names(&decl.generics), |i| i.generics.clone());
        let saved_generics = std::mem::replace(&mut self.current_generics, generics.clone());
        self.scopes.push(HashMap::new());
        let mut params = Vec::new();
        for (index, param) in decl.params.iter().enumerate() {
            let ty = info
                .and_then(|i| i.params.get(index))
                .map_or_else(|| self.annotation_ty(&param.ty), |p| p.ty.clone());
            let id = self.new_local(
                &param.name.name,
                ty.clone(),
                param.mutable,
                LocalKind::Param,
                param.span,
            );
            self.bind(&param.name.name, id, ty);
            params.push(id);
        }
        let mut body = self.lower_block(&decl.body);
        body.ty = ret.clone();
        self.scopes.pop();
        self.current_return = saved_return;
        self.current_generics = saved_generics;
        let locals = std::mem::replace(&mut self.locals, saved_locals);
        self.next_local = saved_next;
        Function {
            name: decl.name.name.clone(),
            qualified_name: qualified_name.to_owned(),
            is_task: decl.is_task,
            is_async: decl.is_async,
            generics,
            params,
            ret,
            locals,
            body,
            span: decl.name.span,
        }
    }

    fn lower_block(&mut self, block: &AstBlock) -> Block {
        self.scopes.push(HashMap::new());
        let statements = block
            .statements
            .iter()
            .map(|stmt| self.lower_stmt(stmt))
            .collect();
        let tail = block.tail.as_ref().map(|t| Box::new(self.lower_expr(t)));
        let ty = tail.as_ref().map_or(Ty::Unit, |t| t.ty.clone());
        self.scopes.pop();
        Block {
            statements,
            tail,
            ty,
            span: block.span,
        }
    }

    fn lower_stmt(&mut self, stmt: &nexa_parser::ast::Stmt) -> Stmt {
        let kind = match &stmt.kind {
            AstStmtKind::Let {
                mutable,
                name,
                ty,
                value,
            } => {
                let value = self.lower_expr(value);
                let bound_ty = ty
                    .as_ref()
                    .map_or_else(|| value.ty.clone(), |t| self.annotation_ty(t));
                let local = self.new_local(
                    &name.name,
                    bound_ty.clone(),
                    *mutable,
                    LocalKind::User,
                    name.span,
                );
                self.bind(&name.name, local, bound_ty);
                StmtKind::Let {
                    local,
                    mutable: *mutable,
                    value,
                }
            }
            AstStmtKind::Return(value) => {
                StmtKind::Return(value.as_ref().map(|v| self.lower_expr(v)))
            }
            AstStmtKind::Break => StmtKind::Break,
            AstStmtKind::Continue => StmtKind::Continue,
            AstStmtKind::Expr(expr) => StmtKind::Expr(self.lower_expr(expr)),
        };
        Stmt {
            kind,
            span: stmt.span,
        }
    }
}

impl Lowerer<'_> {
    fn lower_expr(&mut self, expr: &AstExpr) -> Expr {
        if let Some(info) = self
            .semantic
            .dyn_coercions
            .get(&(expr.span.start, expr.span.end))
            .cloned()
        {
            // Explicit cast `&value as &dyn Trait`: the cast node
            // itself is the coercion; lower only its operand.
            let mut inner = match &expr.kind {
                AstExprKind::Cast { value, .. } => self.lower_expr(value),
                _ => self.lower_expr_inner(expr),
            };
            inner.ty = match info.kind {
                // The owned value moves into the box allocation.
                DynCoercionKind::OwnedBox => info.concrete_ty.clone(),
                DynCoercionKind::Borrow | DynCoercionKind::BorrowBox => Ty::Reference {
                    mutable: info.mutable || matches!(info.concrete_ty, Ty::Dyn(_)),
                    inner: Box::new(info.concrete_ty.clone()),
                },
            };
            let methods = if matches!(info.concrete_ty, Ty::Dyn(_))
                || info.kind == DynCoercionKind::BorrowBox
            {
                Vec::new()
            } else {
                let type_name = type_name_of(&info.concrete_ty);
                match self.semantic.definitions.get(&info.trait_name) {
                    Some(DefinitionInfo::Trait { methods, .. }) => methods
                        .iter()
                        .map(|m| format!("{type_name}::{}", m.name))
                        .collect(),
                    _ => Vec::new(),
                }
            };
            let ty = if info.kind == DynCoercionKind::OwnedBox {
                Ty::Named {
                    name: "Box".to_owned(),
                    args: vec![Ty::Dyn(info.trait_name.clone())],
                }
            } else {
                Ty::Reference {
                    mutable: info.mutable,
                    inner: Box::new(Ty::Dyn(info.trait_name.clone())),
                }
            };
            return Expr {
                ty,
                span: expr.span,
                kind: ExprKind::DynCoerce {
                    value: Box::new(inner),
                    trait_name: info.trait_name,
                    concrete_ty: info.concrete_ty,
                    methods,
                    kind: info.kind,
                },
            };
        }
        self.lower_expr_inner(expr)
    }

    #[allow(clippy::too_many_lines)]
    fn lower_expr_inner(&mut self, expr: &AstExpr) -> Expr {
        let ty = self.expr_ty(expr);
        let span = expr.span;
        let kind = match &expr.kind {
            AstExprKind::IntLiteral(raw) => ExprKind::Const(Constant::Int {
                magnitude: parse_int_magnitude(raw).unwrap_or(0),
                negative: false,
            }),
            AstExprKind::FloatLiteral(raw) => ExprKind::Const(Constant::Float(parse_float(raw))),
            AstExprKind::StringLiteral(value) => ExprKind::Const(Constant::String(value.clone())),
            AstExprKind::InterpolatedString(parts) => {
                return self.lower_interpolated(parts, span);
            }
            AstExprKind::CharLiteral(c) => ExprKind::Const(Constant::Char(*c)),
            AstExprKind::BoolLiteral(b) => ExprKind::Const(Constant::Bool(*b)),
            AstExprKind::UnitLiteral => ExprKind::Const(Constant::Unit),
            AstExprKind::Path(path) => return self.lower_path(path, ty, span),
            AstExprKind::Array(items) => ExprKind::Aggregate {
                kind: AggregateKind::Array,
                fields: items.iter().map(|i| self.lower_expr(i)).collect(),
            },
            AstExprKind::Tuple(items) => ExprKind::Aggregate {
                kind: AggregateKind::Tuple,
                fields: items.iter().map(|i| self.lower_expr(i)).collect(),
            },
            AstExprKind::StructLiteral { path, fields } => {
                return self.lower_struct_literal(path, fields, ty, span);
            }
            AstExprKind::Call { callee, args } => return self.lower_call(callee, args, ty, span),
            AstExprKind::Index { base, index } => ExprKind::Index {
                base: Box::new(self.lower_expr(base)),
                index: Box::new(self.lower_expr(index)),
            },
            AstExprKind::Field { base, name } => {
                let base = self.lower_expr(base);
                let index = self.field_index(&base.ty, &name.name);
                ExprKind::Field {
                    base: Box::new(base),
                    name: name.name.clone(),
                    index,
                }
            }
            AstExprKind::Try(inner) => return self.lower_try(inner, ty, span),
            AstExprKind::Unary { op, operand } => return self.lower_unary(*op, operand, ty, span),
            AstExprKind::Binary { op, lhs, rhs } => ExprKind::Binary {
                op: *op,
                lhs: Box::new(self.lower_expr(lhs)),
                rhs: Box::new(self.lower_expr(rhs)),
            },
            AstExprKind::Assign { op, target, value } => {
                let target = self.lower_place(target);
                let value = self.lower_expr(value);
                let value = match op {
                    AssignOp::Assign => value,
                    AssignOp::AddAssign
                    | AssignOp::SubAssign
                    | AssignOp::MulAssign
                    | AssignOp::DivAssign
                    | AssignOp::RemAssign => {
                        let bin_op = match op {
                            AssignOp::AddAssign => BinaryOp::Add,
                            AssignOp::SubAssign => BinaryOp::Sub,
                            AssignOp::MulAssign => BinaryOp::Mul,
                            AssignOp::DivAssign => BinaryOp::Div,
                            _ => BinaryOp::Rem,
                        };
                        Expr {
                            kind: ExprKind::Binary {
                                op: bin_op,
                                lhs: Box::new(Expr {
                                    kind: ExprKind::PlaceRead(target.clone()),
                                    ty: target.ty.clone(),
                                    span: target.span,
                                }),
                                rhs: Box::new(value),
                            },
                            ty: target.ty.clone(),
                            span,
                        }
                    }
                };
                ExprKind::Assign {
                    target,
                    value: Box::new(value),
                }
            }
            AstExprKind::If {
                condition,
                then_block,
                else_block,
            } => ExprKind::If {
                condition: Box::new(self.lower_expr(condition)),
                then_block: self.lower_block(then_block),
                else_block: else_block.as_ref().map(|e| Box::new(self.lower_expr(e))),
            },
            AstExprKind::While { condition, body } => ExprKind::While {
                condition: Box::new(self.lower_expr(condition)),
                body: self.lower_block(body),
            },
            AstExprKind::For {
                name,
                iterable,
                body,
            } => {
                let iterable = self.lower_expr(iterable);
                let (protocol, elem_ty) = iter_protocol(&iterable.ty);
                self.scopes.push(HashMap::new());
                let binding = self.new_local(
                    &name.name,
                    elem_ty.clone(),
                    false,
                    LocalKind::User,
                    name.span,
                );
                self.bind(&name.name, binding, elem_ty);
                let body = self.lower_block(body);
                self.scopes.pop();
                ExprKind::ForEach {
                    binding,
                    protocol,
                    iterable: Box::new(iterable),
                    body,
                }
            }
            AstExprKind::Loop(body) => ExprKind::Loop(self.lower_block(body)),
            AstExprKind::Match { scrutinee, arms } => {
                let scrutinee = self.lower_expr(scrutinee);
                let scrut_ty = scrutinee.ty.clone();
                let arms = arms
                    .iter()
                    .map(|arm| {
                        self.scopes.push(HashMap::new());
                        let pattern = self.lower_pattern(&arm.pattern, &scrut_ty);
                        let guard = arm.guard.as_ref().map(|g| self.lower_expr(g));
                        let body = match &arm.body {
                            MatchBody::Expr(e) => self.lower_expr(e),
                            MatchBody::Block(b) => {
                                let block = self.lower_block(b);
                                Expr {
                                    ty: block.ty.clone(),
                                    span: block.span,
                                    kind: ExprKind::Block(block),
                                }
                            }
                        };
                        self.scopes.pop();
                        MatchArm {
                            pattern,
                            guard,
                            body,
                            span: arm.span,
                        }
                    })
                    .collect();
                ExprKind::Match {
                    scrutinee: Box::new(scrutinee),
                    arms,
                }
            }
            AstExprKind::Block(block) => ExprKind::Block(self.lower_block(block)),
            AstExprKind::Unsafe(block) => ExprKind::Unsafe(self.lower_block(block)),
            AstExprKind::Cast { value, ty: target } => ExprKind::Cast {
                value: Box::new(self.lower_expr(value)),
                to: self.annotation_ty(target),
            },
            AstExprKind::Spawn(inner) => return self.lower_spawn(inner, ty, span, false),
            AstExprKind::Lazy(inner) => return self.lower_spawn(inner, ty, span, true),
            AstExprKind::Closure(closure) => return self.lower_closure(closure, ty, span),
            AstExprKind::Await(inner) => ExprKind::Await(Box::new(self.lower_expr(inner))),
        };
        Expr { kind, ty, span }
    }

    fn lower_path(&mut self, path: &Path, ty: Ty, span: Span) -> Expr {
        if path.segments.len() == 1 {
            let name = path.last();
            if let Some(binding) = self.lookup(name) {
                return Expr {
                    kind: ExprKind::PlaceRead(Place {
                        kind: PlaceKind::Local(binding.id),
                        ty: binding.ty,
                        span,
                    }),
                    ty,
                    span,
                };
            }
            if let Some(capture) = self.lookup_capture(name) {
                return Expr {
                    kind: ExprKind::PlaceRead(Self::capture_place(&capture, span)),
                    ty,
                    span,
                };
            }
            match self.semantic.definitions.get(name) {
                Some(DefinitionInfo::Const { .. }) => {
                    return Expr {
                        kind: ExprKind::ConstRef(name.to_owned()),
                        ty,
                        span,
                    };
                }
                Some(DefinitionInfo::Function(_)) => {
                    return Expr {
                        kind: ExprKind::FunctionRef(name.to_owned()),
                        ty,
                        span,
                    };
                }
                _ => {}
            }
            if name == "null" && ty.is_pointer() {
                return Expr {
                    kind: ExprKind::Const(Constant::Null),
                    ty,
                    span,
                };
            }
            if name == "None" {
                return Expr {
                    kind: ExprKind::Aggregate {
                        kind: AggregateKind::Variant {
                            enum_name: "Option".to_owned(),
                            variant: "None".to_owned(),
                            index: 1,
                        },
                        fields: Vec::new(),
                    },
                    ty,
                    span,
                };
            }
            if let Some((enum_name, index)) = self.find_unit_variant(name) {
                return Expr {
                    kind: ExprKind::Aggregate {
                        kind: AggregateKind::Variant {
                            enum_name,
                            variant: name.to_owned(),
                            index,
                        },
                        fields: Vec::new(),
                    },
                    ty,
                    span,
                };
            }
            return Expr {
                kind: ExprKind::NamedValue(name.to_owned()),
                ty,
                span,
            };
        }
        let enum_name = path.segments[path.segments.len() - 2].name.clone();
        if let Some(index) = self.variant_index(&enum_name, path.last()) {
            return Expr {
                kind: ExprKind::Aggregate {
                    kind: AggregateKind::Variant {
                        enum_name,
                        variant: path.last().to_owned(),
                        index,
                    },
                    fields: Vec::new(),
                },
                ty,
                span,
            };
        }
        Expr {
            kind: ExprKind::NamedValue(path_string(path)),
            ty,
            span,
        }
    }

    fn lower_struct_literal(
        &mut self,
        path: &Path,
        fields: &[(nexa_parser::ast::Ident, AstExpr)],
        ty: Ty,
        span: Span,
    ) -> Expr {
        // Order fields by declaration where the definition is known so
        // backends see a stable layout.
        let (kind, def_fields): (AggregateKind, Vec<String>) = if path.segments.len() >= 2 {
            let enum_name = path.segments[path.segments.len() - 2].name.clone();
            let index = self.variant_index(&enum_name, path.last()).unwrap_or(0);
            let def = self.variant_fields(&enum_name, path.last());
            (
                AggregateKind::Variant {
                    enum_name,
                    variant: path.last().to_owned(),
                    index,
                },
                def,
            )
        } else {
            let def = match self.semantic.definitions.get(path.last()) {
                Some(DefinitionInfo::Struct { fields, .. }) => {
                    fields.iter().map(|(n, _)| n.clone()).collect()
                }
                _ => Vec::new(),
            };
            (
                AggregateKind::Struct {
                    name: path.last().to_owned(),
                },
                def,
            )
        };
        let mut lowered: Vec<(usize, Expr)> = fields
            .iter()
            .map(|(name, value)| {
                let index = def_fields
                    .iter()
                    .position(|n| n == &name.name)
                    .unwrap_or(usize::MAX);
                (index, self.lower_expr(value))
            })
            .collect();
        lowered.sort_by_key(|(index, _)| *index);
        Expr {
            kind: ExprKind::Aggregate {
                kind,
                fields: lowered.into_iter().map(|(_, e)| e).collect(),
            },
            ty,
            span,
        }
    }

    /// Whether borrowing this expression borrows an existing place
    /// (a local, or a field/index/deref of one) rather than a
    /// temporary value. Variant constructors (`None`, `Sign::Zero`),
    /// constants and function references are values, not places:
    /// `&None` borrows a temporary.
    fn is_place_expr(&self, expr: &AstExpr) -> bool {
        match &expr.kind {
            AstExprKind::Path(path) => {
                path.segments.len() == 1
                    && (self.lookup(path.last()).is_some()
                        || self.lookup_capture(path.last()).is_some())
            }
            AstExprKind::Field { base, .. } | AstExprKind::Index { base, .. } => {
                self.is_place_expr(base)
            }
            AstExprKind::Unary {
                op: UnaryOp::Deref,
                operand,
            } => self.is_place_expr(operand) || matches!(operand.kind, AstExprKind::Path(_)),
            _ => false,
        }
    }

    fn lower_unary(&mut self, op: UnaryOp, operand: &AstExpr, ty: Ty, span: Span) -> Expr {
        match op {
            UnaryOp::Borrow | UnaryOp::BorrowMut => {
                if self.is_place_expr(operand) {
                    Expr {
                        kind: ExprKind::Borrow {
                            mutable: op == UnaryOp::BorrowMut,
                            place: self.lower_place(operand),
                        },
                        ty,
                        span,
                    }
                } else {
                    Expr {
                        kind: ExprKind::BorrowTemp {
                            mutable: op == UnaryOp::BorrowMut,
                            value: Box::new(self.lower_expr(operand)),
                        },
                        ty,
                        span,
                    }
                }
            }
            UnaryOp::Neg => {
                // Fold negated integer literals into typed constants.
                if let AstExprKind::IntLiteral(raw) = &operand.kind {
                    return Expr {
                        kind: ExprKind::Const(Constant::Int {
                            magnitude: parse_int_magnitude(raw).unwrap_or(0),
                            negative: true,
                        }),
                        ty,
                        span,
                    };
                }
                Expr {
                    kind: ExprKind::Unary {
                        op,
                        operand: Box::new(self.lower_expr(operand)),
                    },
                    ty,
                    span,
                }
            }
            _ => Expr {
                kind: ExprKind::Unary {
                    op,
                    operand: Box::new(self.lower_expr(operand)),
                },
                ty,
                span,
            },
        }
    }

    /// Desugar `f"text {expr} ..."` to a left fold of
    /// `__nexa_str_concat` over literal text and per-type
    /// `*_to_string` intrinsic calls. Embedded expressions evaluate
    /// left to right; embedded `String` places are borrowed (the
    /// variable stays usable), other values are copied/formatted.
    fn lower_interpolated(&mut self, parts: &[InterpPart], span: Span) -> Expr {
        let mut acc: Option<Expr> = None;
        for part in parts {
            let piece = match part {
                InterpPart::Text(text) => {
                    if text.is_empty() {
                        continue;
                    }
                    Expr {
                        kind: ExprKind::Const(Constant::String(text.clone())),
                        ty: Ty::Str,
                        span,
                    }
                }
                InterpPart::Expr(embedded) => {
                    let value = self.lower_expr(embedded);
                    Self::format_value(value)
                }
            };
            acc = Some(match acc {
                None => piece,
                Some(left) => Expr {
                    kind: ExprKind::Call {
                        callee: Callee::Builtin("__nexa_str_concat".to_owned()),
                        args: vec![borrow_receiver(left), borrow_receiver(piece)],
                    },
                    ty: Ty::Str,
                    span,
                },
            });
        }
        acc.unwrap_or(Expr {
            kind: ExprKind::Const(Constant::String(String::new())),
            ty: Ty::Str,
            span,
        })
    }

    /// Format one embedded interpolation value as an owned `String`.
    fn format_value(value: Expr) -> Expr {
        let span = value.span;
        // References: `&String` is copied (concat with ""); `&scalar`
        // dereferences (a copy) and formats the pointee.
        if let Ty::Reference { inner, .. } = &value.ty {
            if **inner == Ty::Str {
                let empty = Expr {
                    kind: ExprKind::Const(Constant::String(String::new())),
                    ty: Ty::Str,
                    span,
                };
                return Expr {
                    kind: ExprKind::Call {
                        callee: Callee::Builtin("__nexa_str_concat".to_owned()),
                        args: vec![value, borrow_receiver(empty)],
                    },
                    ty: Ty::Str,
                    span,
                };
            }
            let inner = (**inner).clone();
            let derefed = Expr {
                kind: ExprKind::Unary {
                    op: UnaryOp::Deref,
                    operand: Box::new(value),
                },
                ty: inner,
                span,
            };
            return Self::format_value(derefed);
        }
        let call = |name: &str, arg: Expr| Expr {
            kind: ExprKind::Call {
                callee: Callee::Builtin(name.to_owned()),
                args: vec![arg],
            },
            ty: Ty::Str,
            span,
        };
        match &value.ty {
            Ty::Str => value,
            Ty::Bool => call("__nexa_bool_to_string", value),
            Ty::Char => call("__nexa_char_to_string", value),
            Ty::Int(int) => {
                let signed = int.is_signed();
                let arg = if *int == nexa_semantic::IntTy::I64 {
                    value
                } else {
                    Expr {
                        kind: ExprKind::Cast {
                            value: Box::new(value),
                            to: Ty::Int(nexa_semantic::IntTy::I64),
                        },
                        ty: Ty::Int(nexa_semantic::IntTy::I64),
                        span,
                    }
                };
                call(
                    if signed {
                        "__nexa_int_to_string"
                    } else {
                        "__nexa_uint_to_string"
                    },
                    arg,
                )
            }
            Ty::Float(float) => {
                let arg = if *float == nexa_semantic::FloatTy::F64 {
                    value
                } else {
                    Expr {
                        kind: ExprKind::Cast {
                            value: Box::new(value),
                            to: Ty::Float(nexa_semantic::FloatTy::F64),
                        },
                        ty: Ty::Float(nexa_semantic::FloatTy::F64),
                        span,
                    }
                };
                call("__nexa_float_to_string", arg)
            }
            // Semantic analysis rejects non-printable types (NX0226);
            // keep HIR total on error programs.
            _ => Expr {
                kind: ExprKind::Const(Constant::String(String::new())),
                ty: Ty::Str,
                span,
            },
        }
    }

    /// Desugar `inner?` to a match with an early-return error arm.
    #[allow(clippy::too_many_lines)]
    fn lower_try(&mut self, inner: &AstExpr, ty: Ty, span: Span) -> Expr {
        let scrutinee = self.lower_expr(inner);
        let (enum_name, ok_variant, ok_index, err_variant, err_index, err_ty) = match &scrutinee.ty
        {
            Ty::Named { name, args } if name == "Result" => (
                "Result".to_owned(),
                "Ok".to_owned(),
                0,
                "Err".to_owned(),
                1,
                args.get(1).cloned().unwrap_or(Ty::Unknown),
            ),
            _ => (
                "Option".to_owned(),
                "Some".to_owned(),
                0,
                "None".to_owned(),
                1,
                Ty::Unknown,
            ),
        };
        let ok_local = self.new_local("$try", ty.clone(), false, LocalKind::Synthetic, span);
        let ok_arm = MatchArm {
            guard: None,
            pattern: Pattern {
                kind: PatternKind::Variant {
                    enum_name: enum_name.clone(),
                    variant: ok_variant,
                    index: ok_index,
                    fields: vec![Pattern {
                        kind: PatternKind::Binding {
                            local: ok_local,
                            name: "$try".to_owned(),
                        },
                        ty: ty.clone(),
                        span,
                    }],
                },
                ty: scrutinee.ty.clone(),
                span,
            },
            body: Expr {
                kind: ExprKind::PlaceRead(Place {
                    kind: PlaceKind::Local(ok_local),
                    ty: ty.clone(),
                    span,
                }),
                ty: ty.clone(),
                span,
            },
            span,
        };
        let (err_pattern, err_value) = if enum_name == "Result" {
            let err_local = self.new_local(
                "$try_err",
                err_ty.clone(),
                false,
                LocalKind::Synthetic,
                span,
            );
            (
                Pattern {
                    kind: PatternKind::Variant {
                        enum_name: enum_name.clone(),
                        variant: err_variant.clone(),
                        index: err_index,
                        fields: vec![Pattern {
                            kind: PatternKind::Binding {
                                local: err_local,
                                name: "$try_err".to_owned(),
                            },
                            ty: err_ty.clone(),
                            span,
                        }],
                    },
                    ty: scrutinee.ty.clone(),
                    span,
                },
                Expr {
                    kind: ExprKind::Aggregate {
                        kind: AggregateKind::Variant {
                            enum_name: enum_name.clone(),
                            variant: err_variant,
                            index: err_index,
                        },
                        fields: vec![Expr {
                            kind: ExprKind::PlaceRead(Place {
                                kind: PlaceKind::Local(err_local),
                                ty: err_ty.clone(),
                                span,
                            }),
                            ty: err_ty.clone(),
                            span,
                        }],
                    },
                    ty: self.current_return.clone(),
                    span,
                },
            )
        } else {
            (
                Pattern {
                    kind: PatternKind::Variant {
                        enum_name: enum_name.clone(),
                        variant: err_variant.clone(),
                        index: err_index,
                        fields: Vec::new(),
                    },
                    ty: scrutinee.ty.clone(),
                    span,
                },
                Expr {
                    kind: ExprKind::Aggregate {
                        kind: AggregateKind::Variant {
                            enum_name: enum_name.clone(),
                            variant: err_variant,
                            index: err_index,
                        },
                        fields: Vec::new(),
                    },
                    ty: self.current_return.clone(),
                    span,
                },
            )
        };
        let err_arm = MatchArm {
            guard: None,
            pattern: err_pattern,
            body: Expr {
                kind: ExprKind::Return(Box::new(err_value)),
                ty: ty.clone(),
                span,
            },
            span,
        };
        Expr {
            kind: ExprKind::Match {
                scrutinee: Box::new(scrutinee),
                arms: vec![ok_arm, err_arm],
            },
            ty,
            span,
        }
    }

    /// Lift a closure literal to a synthetic function and return the
    /// creation expression. Capture values are read from the current
    /// locals (or from the enclosing closure's environment when this
    /// closure is nested inside another closure body).
    #[allow(clippy::too_many_lines)]
    fn lower_closure(&mut self, closure: &AstClosure, ty: Ty, span: Span) -> Expr {
        let info = self.semantic.closures.get(&(span.start, span.end)).cloned();
        let recursive_name = info.as_ref().and_then(|i| i.recursive_name.clone());
        let (params, ret, captures) = match &info {
            Some(info) => (info.params.clone(), info.ret.clone(), info.captures.clone()),
            None => (
                closure
                    .params
                    .iter()
                    .map(|p| {
                        (
                            p.name.name.clone(),
                            p.ty.as_ref().map_or(Ty::Unknown, |t| self.annotation_ty(t)),
                            p.mutable,
                        )
                    })
                    .collect(),
                Ty::Unknown,
                Vec::new(),
            ),
        };
        // Capture value expressions, resolved in the enclosing scope.
        let recursive_capture = recursive_name
            .as_ref()
            .and_then(|name| captures.iter().position(|c| &c.name == name));
        let capture_exprs: Vec<Expr> = captures
            .iter()
            .enumerate()
            .map(|(index, capture)| {
                if Some(index) == recursive_capture {
                    // Placeholder; the backend patches this env slot
                    // with the closure value itself after creation.
                    Expr {
                        kind: ExprKind::Const(Constant::Unit),
                        ty: capture.ty.clone(),
                        span,
                    }
                } else if let Some(binding) = self.lookup(&capture.name) {
                    Expr {
                        kind: ExprKind::PlaceRead(Place {
                            kind: PlaceKind::Local(binding.id),
                            ty: capture.ty.clone(),
                            span,
                        }),
                        ty: capture.ty.clone(),
                        span,
                    }
                } else if let Some(outer) = self.lookup_capture(&capture.name) {
                    Expr {
                        kind: ExprKind::PlaceRead(Self::capture_place(&outer, span)),
                        ty: capture.ty.clone(),
                        span,
                    }
                } else {
                    Expr {
                        kind: ExprKind::NamedValue(capture.name.clone()),
                        ty: capture.ty.clone(),
                        span,
                    }
                }
            })
            .collect();

        let function_name = format!("$closure${}", span.start);
        let tuple_ty = Ty::Tuple(captures.iter().map(|c| c.ty.clone()).collect());
        let env_ty = Ty::Reference {
            mutable: true,
            inner: Box::new(tuple_ty.clone()),
        };

        // Lower the body as a fresh function: hidden `$env` parameter
        // first, then the user parameters. Enclosing locals are not
        // visible; captures resolve through the capture map.
        let saved_locals = std::mem::take(&mut self.locals);
        let saved_next = std::mem::replace(&mut self.next_local, 0);
        let saved_scopes = std::mem::take(&mut self.scopes);
        let saved_return = std::mem::replace(&mut self.current_return, ret.clone());
        let env_local = self.new_local("$env", env_ty, true, LocalKind::Param, span);
        let mut param_ids = vec![env_local];
        self.scopes.push(HashMap::new());
        for (name, param_ty, mutable) in &params {
            let id = self.new_local(name, param_ty.clone(), *mutable, LocalKind::Param, span);
            self.bind(name, id, param_ty.clone());
            param_ids.push(id);
        }
        let capture_map: HashMap<String, CaptureBinding> = captures
            .iter()
            .enumerate()
            .map(|(index, capture)| {
                (
                    capture.name.clone(),
                    CaptureBinding {
                        env_local,
                        index,
                        ty: capture.ty.clone(),
                        tuple_ty: tuple_ty.clone(),
                    },
                )
            })
            .collect();
        self.capture_scopes.push(capture_map);
        let mut body = match &closure.body {
            ClosureBody::Expr(expr) => {
                let tail = self.lower_expr(expr);
                Block {
                    statements: Vec::new(),
                    ty: ret.clone(),
                    tail: Some(Box::new(tail)),
                    span: expr.span,
                }
            }
            ClosureBody::Block(block) => self.lower_block(block),
        };
        body.ty = ret.clone();
        self.capture_scopes.pop();
        self.scopes = saved_scopes;
        self.current_return = saved_return;
        let locals = std::mem::replace(&mut self.locals, saved_locals);
        self.next_local = saved_next;
        self.pending.push(Item {
            public: false,
            kind: ItemKind::Function(Function {
                name: function_name.clone(),
                qualified_name: function_name.clone(),
                is_task: false,
                is_async: false,
                generics: self.current_generics.clone(),
                params: param_ids,
                ret,
                locals,
                body,
                span,
            }),
            span,
        });
        Expr {
            kind: ExprKind::Closure {
                function: function_name,
                captures: capture_exprs,
                recursive_capture,
            },
            ty,
            span,
        }
    }

    fn lower_spawn(&mut self, inner: &AstExpr, ty: Ty, span: Span, lazy: bool) -> Expr {
        if let AstExprKind::Call { callee, args } = &inner.kind {
            if let AstExprKind::Path(path) = &callee.kind {
                if path.segments.len() == 1 {
                    if let Some(DefinitionInfo::Function(info)) =
                        self.semantic.definitions.get(path.last())
                    {
                        if info.is_task || info.is_async {
                            return Expr {
                                kind: ExprKind::Spawn {
                                    function: path.last().to_owned(),
                                    args: args.iter().map(|a| self.lower_expr(a)).collect(),
                                    lazy,
                                },
                                ty,
                                span,
                            };
                        }
                    }
                }
            }
        }
        Expr {
            kind: ExprKind::SpawnExpr(Box::new(self.lower_expr(inner))),
            ty,
            span,
        }
    }
}

impl Lowerer<'_> {
    #[allow(clippy::too_many_lines)]
    fn lower_call(&mut self, callee: &AstExpr, args: &[AstExpr], ty: Ty, span: Span) -> Expr {
        // Method call: desugar to `Type::method(receiver, args...)`.
        if let AstExprKind::Field { base, name } = &callee.kind {
            let receiver = self.lower_expr(base);
            let dyn_trait = match deref_ty(&receiver.ty) {
                Ty::Dyn(trait_name) => Some(trait_name),
                ref ty => ty.box_dyn_trait().map(str::to_owned),
            };
            if let Some(trait_name) = dyn_trait {
                let methods = match self.semantic.definitions.get(&trait_name) {
                    Some(DefinitionInfo::Trait { methods, .. }) => methods.clone(),
                    _ => Vec::new(),
                };
                let slot = methods
                    .iter()
                    .position(|m| m.name == name.name)
                    .unwrap_or(0);
                let (params, ret) = methods.get(slot).map_or_else(
                    || (Vec::new(), ty.clone()),
                    |m| {
                        (
                            m.params.iter().skip(1).map(|p| p.ty.clone()).collect(),
                            m.ret.clone(),
                        )
                    },
                );
                // An owned box receiver is borrowed for the call
                // (mutably for `&mut self` methods), so ownership
                // analysis sees the borrow and rejects aliasing.
                let receiver = if receiver.ty.is_box_dyn() {
                    let needs_mut = methods.get(slot).is_some_and(|m| {
                        matches!(
                            m.params.first().map(|p| &p.ty),
                            Some(Ty::Reference { mutable: true, .. })
                        )
                    });
                    match expr_to_place(&receiver) {
                        Some(place) => Expr {
                            ty: Ty::Reference {
                                mutable: needs_mut,
                                inner: Box::new(receiver.ty.clone()),
                            },
                            span: receiver.span,
                            kind: ExprKind::Borrow {
                                mutable: needs_mut,
                                place,
                            },
                        },
                        None => receiver,
                    }
                } else {
                    receiver
                };
                // Normalize `&&dyn` to `&dyn`, and `&Box<dyn>` to
                // the box fat pointer, for dispatch.
                let receiver = if matches!(&receiver.ty, Ty::Reference { inner, .. } if matches!(&**inner, Ty::Reference { .. }) || inner.is_box_dyn())
                {
                    let inner_ty = match &receiver.ty {
                        Ty::Reference { inner, .. } => (**inner).clone(),
                        _ => receiver.ty.clone(),
                    };
                    Expr {
                        ty: inner_ty,
                        span: receiver.span,
                        kind: ExprKind::Unary {
                            op: UnaryOp::Deref,
                            operand: Box::new(receiver),
                        },
                    }
                } else {
                    receiver
                };
                return Expr {
                    kind: ExprKind::VirtualCall {
                        receiver: Box::new(receiver),
                        trait_name,
                        slot,
                        method: name.name.clone(),
                        params,
                        ret,
                        args: args.iter().map(|a| self.lower_expr(a)).collect(),
                    },
                    ty,
                    span,
                };
            }
            // Runtime builtin methods on `Channel<T>` / task handles
            // desugar to builtin calls with a borrowed receiver, so the
            // channel/handle is not moved by each operation.
            let runtime_builtin = match (&deref_ty(&receiver.ty), name.name.as_str()) {
                (
                    Ty::Named {
                        name: type_name, ..
                    },
                    "send",
                ) if type_name == "Channel" => Some("channel_send"),
                (
                    Ty::Named {
                        name: type_name, ..
                    },
                    "recv",
                ) if type_name == "Channel" => Some("channel_recv"),
                (
                    Ty::Named {
                        name: type_name, ..
                    },
                    "close",
                ) if type_name == "Channel" => Some("channel_close"),
                (
                    Ty::Named {
                        name: type_name, ..
                    },
                    "clone",
                ) if type_name == "Channel" => Some("channel_clone"),
                (
                    Ty::Named {
                        name: type_name, ..
                    },
                    "try_recv",
                ) if type_name == "Channel" => Some("channel_try_recv"),
                (
                    Ty::Named {
                        name: type_name, ..
                    },
                    "recv_timeout",
                ) if type_name == "Channel" => Some("channel_recv_timeout"),
                (Ty::TaskHandle(_), "cancel") => Some("task_cancel"),
                (Ty::TaskHandle(_), "is_done") => Some("task_is_done"),
                _ => None,
            };
            if let Some(builtin) = runtime_builtin {
                let mut all_args = vec![borrow_receiver(receiver)];
                all_args.extend(args.iter().map(|a| self.lower_expr(a)));
                return Expr {
                    kind: ExprKind::Call {
                        callee: Callee::Builtin(builtin.to_owned()),
                        args: all_args,
                    },
                    ty,
                    span,
                };
            }
            // `await_timeout` consumes the handle like `await` (on
            // timeout the task is cancelled), so the receiver passes
            // by value, not borrowed.
            if deref_ty(&receiver.ty).is_future() && name.name == "spawn" {
                let mut all_args = vec![receiver];
                all_args.extend(args.iter().map(|a| self.lower_expr(a)));
                return Expr {
                    kind: ExprKind::Call {
                        callee: Callee::Builtin("future_spawn".to_owned()),
                        args: all_args,
                    },
                    ty,
                    span,
                };
            }
            if matches!(deref_ty(&receiver.ty), Ty::TaskHandle(_)) && name.name == "await_timeout" {
                let mut all_args = vec![receiver];
                all_args.extend(args.iter().map(|a| self.lower_expr(a)));
                return Expr {
                    kind: ExprKind::Call {
                        callee: Callee::Builtin("task_await_timeout".to_owned()),
                        args: all_args,
                    },
                    ty,
                    span,
                };
            }
            let receiver_deref = deref_ty(&receiver.ty);
            let type_name = type_name_of(&receiver_deref);
            let method = self
                .semantic
                .methods
                .get(&type_name)
                .and_then(|ms| ms.iter().find(|m| m.name == name.name).cloned())
                .or_else(|| self.trait_method(&name.name, &receiver_deref));
            if let Some(method) = method {
                let receiver = Self::adjust_receiver(receiver, &method);
                let mut all_args = vec![receiver];
                all_args.extend(args.iter().map(|a| self.lower_expr(a)));
                return Expr {
                    kind: ExprKind::Call {
                        callee: Callee::Named(format!("{type_name}::{}", name.name)),
                        args: all_args,
                    },
                    ty,
                    span,
                };
            }
            // Field holding a function value.
            let index = self.field_index(&receiver.ty, &name.name);
            let field = Expr {
                ty: self.expr_ty(callee),
                span: callee.span,
                kind: ExprKind::Field {
                    base: Box::new(receiver),
                    name: name.name.clone(),
                    index,
                },
            };
            return Expr {
                kind: ExprKind::Call {
                    callee: Callee::Indirect(Box::new(field)),
                    args: args.iter().map(|a| self.lower_expr(a)).collect(),
                },
                ty,
                span,
            };
        }
        if let AstExprKind::Path(path) = &callee.kind {
            if path.segments.len() == 1 {
                let name = path.last();
                if self.lookup(name).is_none() && self.lookup_capture(name).is_none() {
                    if (matches!(
                        name,
                        "print"
                            | "panic"
                            | "is_null"
                            | "sleep_ms"
                            | "yield_now"
                            | "channel"
                            | "channel_bounded"
                    ) || nexa_semantic::intrinsics::lookup(name).is_some()
                        || nexa_semantic::intrinsics::generic_vec_op(name).is_some())
                        && !matches!(
                            self.semantic.definitions.get(name),
                            Some(DefinitionInfo::Function(_))
                        )
                    {
                        return Expr {
                            kind: ExprKind::Call {
                                callee: Callee::Builtin(name.to_owned()),
                                args: args.iter().map(|a| self.lower_expr(a)).collect(),
                            },
                            ty,
                            span,
                        };
                    }
                    if let Some((enum_name, variant, index)) = constructor_of(name) {
                        return Expr {
                            kind: ExprKind::Aggregate {
                                kind: AggregateKind::Variant {
                                    enum_name,
                                    variant,
                                    index,
                                },
                                fields: args.iter().map(|a| self.lower_expr(a)).collect(),
                            },
                            ty,
                            span,
                        };
                    }
                    if let Some((enum_name, index)) = self.find_tuple_variant(name) {
                        return Expr {
                            kind: ExprKind::Aggregate {
                                kind: AggregateKind::Variant {
                                    enum_name,
                                    variant: name.to_owned(),
                                    index,
                                },
                                fields: args.iter().map(|a| self.lower_expr(a)).collect(),
                            },
                            ty,
                            span,
                        };
                    }
                }
                if let Some(capture) = self.lookup_capture(name) {
                    if self.lookup(name).is_none() {
                        let callee = Expr {
                            kind: ExprKind::PlaceRead(Self::capture_place(&capture, span)),
                            ty: capture.ty.clone(),
                            span,
                        };
                        return Expr {
                            kind: ExprKind::Call {
                                callee: Callee::Indirect(Box::new(callee)),
                                args: args.iter().map(|a| self.lower_expr(a)).collect(),
                            },
                            ty,
                            span,
                        };
                    }
                }
                if let Some(binding) = self.lookup(name) {
                    // A local function-typed binding: indirect call.
                    let callee = Expr {
                        kind: ExprKind::PlaceRead(Place {
                            kind: PlaceKind::Local(binding.id),
                            ty: binding.ty.clone(),
                            span,
                        }),
                        ty: binding.ty,
                        span,
                    };
                    return Expr {
                        kind: ExprKind::Call {
                            callee: Callee::Indirect(Box::new(callee)),
                            args: args.iter().map(|a| self.lower_expr(a)).collect(),
                        },
                        ty,
                        span,
                    };
                }
                if let Some(DefinitionInfo::Function(info)) = self.semantic.definitions.get(name) {
                    if info.is_async {
                        // Calling an async fn spawns its task eagerly.
                        return Expr {
                            kind: ExprKind::Spawn {
                                function: name.to_owned(),
                                args: args.iter().map(|a| self.lower_expr(a)).collect(),
                                lazy: false,
                            },
                            ty,
                            span,
                        };
                    }
                }
                return Expr {
                    kind: ExprKind::Call {
                        callee: Callee::Named(name.to_owned()),
                        args: args.iter().map(|a| self.lower_expr(a)).collect(),
                    },
                    ty,
                    span,
                };
            }
            let enum_name = path.segments[path.segments.len() - 2].name.clone();
            if let Some(index) = self.variant_index(&enum_name, path.last()) {
                return Expr {
                    kind: ExprKind::Aggregate {
                        kind: AggregateKind::Variant {
                            enum_name,
                            variant: path.last().to_owned(),
                            index,
                        },
                        fields: args.iter().map(|a| self.lower_expr(a)).collect(),
                    },
                    ty,
                    span,
                };
            }
            return Expr {
                kind: ExprKind::Call {
                    callee: Callee::Named(path_string(path)),
                    args: args.iter().map(|a| self.lower_expr(a)).collect(),
                },
                ty,
                span,
            };
        }
        let callee = self.lower_expr(callee);
        Expr {
            kind: ExprKind::Call {
                callee: Callee::Indirect(Box::new(callee)),
                args: args.iter().map(|a| self.lower_expr(a)).collect(),
            },
            ty,
            span,
        }
    }

    /// Trait method signature for a bounded generic receiver
    /// (`x.area()` where `x: &T`, `T: Area`): `Self` in the trait
    /// signature is replaced by the receiver type so receiver
    /// adjustment is typed correctly. The call target stays
    /// `T::area`; monomorphization rewrites it to the concrete
    /// `Type::area` at each instantiation.
    fn trait_method(&self, name: &str, receiver_ty: &Ty) -> Option<FunctionInfo> {
        self.semantic
            .definitions
            .iter()
            .find_map(|(trait_name, def)| match def {
                DefinitionInfo::Trait { methods, .. } => methods
                    .iter()
                    .find(|m| m.name == name)
                    .map(|sig| (trait_name.clone(), sig.clone())),
                _ => None,
            })
            .map(|(trait_name, mut sig)| {
                let mut substitutions: HashMap<String, Ty> = HashMap::new();
                substitutions.insert(trait_name, receiver_ty.clone());
                for param in &mut sig.params {
                    param.ty = param.ty.substitute(&substitutions);
                }
                sig.ret = sig.ret.substitute(&substitutions);
                sig.generics = Vec::new();
                sig
            })
    }

    /// Borrow/deref-adjust a method receiver to the `self` parameter type.
    fn adjust_receiver(receiver: Expr, method: &FunctionInfo) -> Expr {
        let Some(self_param) = method.params.first().filter(|p| p.name == "self") else {
            return receiver;
        };
        match (&self_param.ty, &receiver.ty) {
            (Ty::Reference { mutable, .. }, ty) if !matches!(ty, Ty::Reference { .. }) => {
                if let Some(place) = expr_to_place(&receiver) {
                    return Expr {
                        ty: self_param.ty.clone(),
                        span: receiver.span,
                        kind: ExprKind::Borrow {
                            mutable: *mutable,
                            place,
                        },
                    };
                }
                receiver
            }
            (ty, Ty::Reference { .. }) if !matches!(ty, Ty::Reference { .. }) => Expr {
                ty: self_param.ty.clone(),
                span: receiver.span,
                kind: ExprKind::Unary {
                    op: UnaryOp::Deref,
                    operand: Box::new(receiver),
                },
            },
            _ => receiver,
        }
    }

    fn lower_place(&mut self, expr: &AstExpr) -> Place {
        let ty = self.expr_ty(expr);
        let span = expr.span;
        match &expr.kind {
            AstExprKind::Path(path) if path.segments.len() == 1 => {
                if let Some(binding) = self.lookup(path.last()) {
                    return Place {
                        kind: PlaceKind::Local(binding.id),
                        ty: binding.ty,
                        span,
                    };
                }
                if let Some(capture) = self.lookup_capture(path.last()) {
                    return Self::capture_place(&capture, span);
                }
                let local =
                    self.new_local(path.last(), ty.clone(), false, LocalKind::Synthetic, span);
                Place {
                    kind: PlaceKind::Local(local),
                    ty,
                    span,
                }
            }
            AstExprKind::Field { base, name } => {
                let base_place = self.lower_place(base);
                let index = self.field_index(&base_place.ty, &name.name);
                Place {
                    kind: PlaceKind::Field {
                        base: Box::new(base_place),
                        name: name.name.clone(),
                        index,
                    },
                    ty,
                    span,
                }
            }
            AstExprKind::Index { base, index } => Place {
                kind: PlaceKind::Index {
                    base: Box::new(self.lower_place(base)),
                    index: Box::new(self.lower_expr(index)),
                },
                ty,
                span,
            },
            AstExprKind::Unary {
                op: UnaryOp::Deref,
                operand,
            } => Place {
                kind: PlaceKind::Deref(Box::new(self.lower_expr(operand))),
                ty,
                span,
            },
            _ => {
                // Not a place (semantic error already reported); keep HIR
                // total with a synthetic local.
                let _ = self.lower_expr(expr);
                let local = self.new_local("$place", ty.clone(), true, LocalKind::Synthetic, span);
                Place {
                    kind: PlaceKind::Local(local),
                    ty,
                    span,
                }
            }
        }
    }

    #[allow(clippy::too_many_lines)]
    fn lower_pattern(&mut self, pattern: &AstPattern, scrut_ty: &Ty) -> Pattern {
        let span = pattern.span;
        let kind = match &pattern.kind {
            AstPatternKind::Wildcard => PatternKind::Wildcard,
            AstPatternKind::Name(ident) => {
                if let Ty::Named { name, .. } = scrut_ty {
                    if name == "Option" && ident.name == "None" {
                        return Pattern {
                            kind: PatternKind::Variant {
                                enum_name: "Option".to_owned(),
                                variant: "None".to_owned(),
                                index: 1,
                                fields: Vec::new(),
                            },
                            ty: scrut_ty.clone(),
                            span,
                        };
                    }
                    if let Some(index) = self.variant_index(name, &ident.name) {
                        if matches!(
                            self.variant_info(name, &ident.name),
                            Some(VariantInfo::Unit)
                        ) {
                            return Pattern {
                                kind: PatternKind::Variant {
                                    enum_name: name.clone(),
                                    variant: ident.name.clone(),
                                    index,
                                    fields: Vec::new(),
                                },
                                ty: scrut_ty.clone(),
                                span,
                            };
                        }
                    }
                }
                // Inside an or-pattern's later alternatives, reuse
                // the local created by the first alternative.
                let reused = self
                    .pattern_reuse
                    .iter()
                    .rev()
                    .find_map(|frame| frame.get(&ident.name).copied());
                let local = if let Some(local) = reused {
                    local
                } else {
                    let local = self.new_local(
                        &ident.name,
                        scrut_ty.clone(),
                        false,
                        LocalKind::Pattern,
                        span,
                    );
                    for frame in &mut self.pattern_record {
                        frame.insert(ident.name.clone(), local);
                    }
                    local
                };
                self.bind(&ident.name, local, scrut_ty.clone());
                PatternKind::Binding {
                    local,
                    name: ident.name.clone(),
                }
            }
            AstPatternKind::Tuple { path, fields } => {
                let ctor = path.last().to_owned();
                let (enum_name, index, field_tys) = self.pattern_variant(path, &ctor, scrut_ty);
                let fields = fields
                    .iter()
                    .enumerate()
                    .map(|(i, field)| {
                        let field_ty = field_tys.get(i).cloned().unwrap_or(Ty::Unknown);
                        self.lower_pattern(field, &field_ty)
                    })
                    .collect();
                PatternKind::Variant {
                    enum_name,
                    variant: ctor,
                    index,
                    fields,
                }
            }
            AstPatternKind::Struct { path, fields, .. } => {
                return self.lower_struct_pattern(path, fields, scrut_ty, span);
            }
            AstPatternKind::TupleValue(fields) => {
                let items = match scrut_ty {
                    Ty::Tuple(items) => items.clone(),
                    _ => Vec::new(),
                };
                let fields = fields
                    .iter()
                    .enumerate()
                    .map(|(i, field)| {
                        let field_ty = items.get(i).cloned().unwrap_or(Ty::Unknown);
                        self.lower_pattern(field, &field_ty)
                    })
                    .collect();
                PatternKind::Tuple { fields }
            }
            AstPatternKind::Or(alternatives) => {
                let mut lowered = Vec::new();
                for (index, alternative) in alternatives.iter().enumerate() {
                    if index == 0 {
                        self.pattern_record.push(HashMap::new());
                        lowered.push(self.lower_pattern(alternative, scrut_ty));
                        let frame = self.pattern_record.pop().unwrap_or_default();
                        self.pattern_reuse.push(frame);
                    } else {
                        lowered.push(self.lower_pattern(alternative, scrut_ty));
                    }
                }
                if !alternatives.is_empty() {
                    self.pattern_reuse.pop();
                }
                PatternKind::Or(lowered)
            }
            AstPatternKind::IntLiteral { raw, negative } => PatternKind::Const(Constant::Int {
                magnitude: parse_int_magnitude(raw).unwrap_or(0),
                negative: *negative,
            }),
            AstPatternKind::StringLiteral(value) => {
                PatternKind::Const(Constant::String(value.clone()))
            }
            AstPatternKind::CharLiteral(c) => PatternKind::Const(Constant::Char(*c)),
            AstPatternKind::BoolLiteral(b) => PatternKind::Const(Constant::Bool(*b)),
        };
        Pattern {
            kind,
            ty: scrut_ty.clone(),
            span,
        }
    }

    /// Struct pattern `Point { x, y: p, .. }` and struct-variant
    /// pattern `Shape::Rect { w, .. }` (lowered to a variant pattern
    /// with wildcards for unmentioned fields).
    fn lower_struct_pattern(
        &mut self,
        path: &Path,
        fields: &[nexa_parser::ast::FieldPattern],
        scrut_ty: &Ty,
        span: Span,
    ) -> Pattern {
        let ctor = path.last().to_owned();
        // Plain struct type?
        if let Some(DefinitionInfo::Struct {
            fields: decl,
            generics,
            ..
        }) = self.semantic.definitions.get(&ctor).cloned()
        {
            let substitutions: HashMap<String, Ty> = match scrut_ty {
                Ty::Named { args, .. } => {
                    generics.iter().cloned().zip(args.iter().cloned()).collect()
                }
                _ => HashMap::new(),
            };
            let lowered = fields
                .iter()
                .filter_map(|field| {
                    let index = decl.iter().position(|(n, _)| n == &field.name.name)?;
                    let field_ty = decl[index].1.substitute(&substitutions);
                    Some((index, self.lower_pattern(&field.pattern, &field_ty)))
                })
                .collect();
            return Pattern {
                kind: PatternKind::Struct { fields: lowered },
                ty: scrut_ty.clone(),
                span,
            };
        }
        // Struct variant of an enum.
        let (enum_name, index, field_tys) = self.pattern_variant(path, &ctor, scrut_ty);
        let decl_names: Vec<String> = match self.variant_info(&enum_name, &ctor) {
            Some(VariantInfo::Struct(decl)) => decl.iter().map(|(n, _)| n.clone()).collect(),
            _ => Vec::new(),
        };
        let mut lowered: Vec<Pattern> = decl_names
            .iter()
            .enumerate()
            .map(|(i, _)| Pattern {
                kind: PatternKind::Wildcard,
                ty: field_tys.get(i).cloned().unwrap_or(Ty::Unknown),
                span,
            })
            .collect();
        for field in fields {
            if let Some(index) = decl_names.iter().position(|n| n == &field.name.name) {
                let field_ty = field_tys.get(index).cloned().unwrap_or(Ty::Unknown);
                lowered[index] = self.lower_pattern(&field.pattern, &field_ty);
            }
        }
        Pattern {
            kind: PatternKind::Variant {
                enum_name,
                variant: ctor,
                index,
                fields: lowered,
            },
            ty: scrut_ty.clone(),
            span,
        }
    }

    fn pattern_variant(&self, path: &Path, ctor: &str, scrut_ty: &Ty) -> (String, usize, Vec<Ty>) {
        match ctor {
            "Some" => {
                let elem = match scrut_ty {
                    Ty::Named { args, .. } => args.first().cloned().unwrap_or(Ty::Unknown),
                    _ => Ty::Unknown,
                };
                ("Option".to_owned(), 0, vec![elem])
            }
            "Ok" | "Err" => {
                let idx = usize::from(ctor == "Err");
                let elem = match scrut_ty {
                    Ty::Named { args, .. } => args.get(idx).cloned().unwrap_or(Ty::Unknown),
                    _ => Ty::Unknown,
                };
                ("Result".to_owned(), idx, vec![elem])
            }
            _ => {
                let enum_name = if path.segments.len() >= 2 {
                    path.segments[path.segments.len() - 2].name.clone()
                } else if let Ty::Named { name, .. } = scrut_ty {
                    name.clone()
                } else {
                    String::new()
                };
                let index = self.variant_index(&enum_name, ctor).unwrap_or(0);
                // Substitute the scrutinee's type arguments into the
                // variant field types (`Maybe<String>` matching
                // `Just(s)` binds `s: String`, not `s: T`).
                let substitutions: HashMap<String, Ty> = match scrut_ty {
                    Ty::Named { args, .. } => match self.semantic.definitions.get(&enum_name) {
                        Some(DefinitionInfo::Enum { generics, .. }) => {
                            generics.iter().cloned().zip(args.iter().cloned()).collect()
                        }
                        _ => HashMap::new(),
                    },
                    _ => HashMap::new(),
                };
                let field_tys = match self.variant_info(&enum_name, ctor) {
                    Some(VariantInfo::Tuple(tys)) => {
                        tys.iter().map(|ty| ty.substitute(&substitutions)).collect()
                    }
                    // Struct variants match positionally, in
                    // declaration order.
                    Some(VariantInfo::Struct(fields)) => fields
                        .iter()
                        .map(|(_, ty)| ty.substitute(&substitutions))
                        .collect(),
                    _ => Vec::new(),
                };
                (enum_name, index, field_tys)
            }
        }
    }

    fn variant_info(&self, enum_name: &str, variant: &str) -> Option<&VariantInfo> {
        match self.semantic.definitions.get(enum_name) {
            Some(DefinitionInfo::Enum { variants, .. }) => variants
                .iter()
                .find(|(n, _)| n == variant)
                .map(|(_, info)| info),
            _ => None,
        }
    }

    fn variant_index(&self, enum_name: &str, variant: &str) -> Option<usize> {
        match self.semantic.definitions.get(enum_name) {
            Some(DefinitionInfo::Enum { variants, .. }) => {
                variants.iter().position(|(n, _)| n == variant)
            }
            _ => None,
        }
    }

    fn variant_fields(&self, enum_name: &str, variant: &str) -> Vec<String> {
        match self.variant_info(enum_name, variant) {
            Some(VariantInfo::Struct(fields)) => fields.iter().map(|(n, _)| n.clone()).collect(),
            _ => Vec::new(),
        }
    }

    fn find_unit_variant(&self, name: &str) -> Option<(String, usize)> {
        self.semantic
            .definitions
            .iter()
            .find_map(|(enum_name, def)| match def {
                DefinitionInfo::Enum { variants, .. } => variants
                    .iter()
                    .position(|(n, info)| n == name && matches!(info, VariantInfo::Unit))
                    .map(|index| (enum_name.clone(), index)),
                _ => None,
            })
    }

    fn find_tuple_variant(&self, name: &str) -> Option<(String, usize)> {
        self.semantic
            .definitions
            .iter()
            .find_map(|(enum_name, def)| match def {
                DefinitionInfo::Enum { variants, .. } => variants
                    .iter()
                    .position(|(n, info)| n == name && matches!(info, VariantInfo::Tuple(_)))
                    .map(|index| (enum_name.clone(), index)),
                _ => None,
            })
    }

    fn field_index(&self, base_ty: &Ty, field: &str) -> usize {
        match deref_ty(base_ty) {
            Ty::Named { name, .. } => match self.semantic.definitions.get(&name) {
                Some(DefinitionInfo::Struct { fields, .. }) => {
                    fields.iter().position(|(n, _)| n == field).unwrap_or(0)
                }
                _ => 0,
            },
            Ty::Tuple(_) => field.parse().unwrap_or(0),
            _ => 0,
        }
    }
}

fn constructor_of(name: &str) -> Option<(String, String, usize)> {
    match name {
        "Some" => Some(("Option".to_owned(), "Some".to_owned(), 0)),
        "Ok" => Some(("Result".to_owned(), "Ok".to_owned(), 0)),
        "Err" => Some(("Result".to_owned(), "Err".to_owned(), 1)),
        _ => None,
    }
}

/// Borrow a runtime-builtin receiver (`&channel`, `&handle`) so the
/// operation does not move it. Temporary receivers are materialized
/// by MIR's temporary lifetime extension.
fn borrow_receiver(receiver: Expr) -> Expr {
    // Already a reference (`ch: &Channel<T>` parameter, `&handles[i]`
    // element): pass it through. Borrowing again would hand the
    // runtime a pointer-to-pointer, which the VM tolerates by
    // dereferencing repeatedly but native code does not.
    if matches!(receiver.ty, Ty::Reference { .. }) {
        return receiver;
    }
    let ty = Ty::Reference {
        mutable: false,
        inner: Box::new(receiver.ty.clone()),
    };
    let span = receiver.span;
    match expr_to_place(&receiver) {
        Some(place) => Expr {
            kind: ExprKind::Borrow {
                mutable: false,
                place,
            },
            ty,
            span,
        },
        None => Expr {
            kind: ExprKind::BorrowTemp {
                mutable: false,
                value: Box::new(receiver),
            },
            ty,
            span,
        },
    }
}

fn expr_to_place(expr: &Expr) -> Option<Place> {
    match &expr.kind {
        ExprKind::PlaceRead(place) => Some(place.clone()),
        ExprKind::Field { base, name, index } => Some(Place {
            kind: PlaceKind::Field {
                base: Box::new(expr_to_place(base)?),
                name: name.clone(),
                index: *index,
            },
            ty: expr.ty.clone(),
            span: expr.span,
        }),
        ExprKind::Index { base, index } => Some(Place {
            kind: PlaceKind::Index {
                base: Box::new(expr_to_place(base)?),
                index: index.clone(),
            },
            ty: expr.ty.clone(),
            span: expr.span,
        }),
        ExprKind::Unary {
            op: UnaryOp::Deref,
            operand,
        } => Some(Place {
            kind: PlaceKind::Deref(operand.clone()),
            ty: expr.ty.clone(),
            span: expr.span,
        }),
        _ => None,
    }
}

fn iter_protocol(iterable_ty: &Ty) -> (IterProtocol, Ty) {
    match deref_ty(iterable_ty) {
        Ty::Range { element, inclusive } => (IterProtocol::Range { inclusive }, *element),
        Ty::Array { element, .. } => (IterProtocol::Array, *element),
        Ty::Named { name, args } if name == "Vector" => (
            IterProtocol::Vector,
            args.first().cloned().unwrap_or(Ty::Unknown),
        ),
        Ty::Str => (IterProtocol::Str, Ty::Char),
        _ => (IterProtocol::Unknown, Ty::Unknown),
    }
}

fn deref_ty(ty: &Ty) -> Ty {
    match ty {
        Ty::Reference { inner, .. } | Ty::Pointer { inner, .. } => deref_ty(inner),
        other => other.clone(),
    }
}

fn type_name_of(ty: &Ty) -> String {
    match ty {
        Ty::Named { name, .. } => name.clone(),
        Ty::Str => "String".to_owned(),
        other => other.to_string(),
    }
}

fn path_string(path: &Path) -> String {
    path.segments
        .iter()
        .map(|s| s.name.as_str())
        .collect::<Vec<_>>()
        .join("::")
}

fn generic_names(generics: &[nexa_parser::ast::GenericParam]) -> Vec<String> {
    generics
        .iter()
        .map(|g| match &g.kind {
            GenericKind::Lifetime(name) => format!("'{name}"),
            GenericKind::Type { name, .. } => name.name.clone(),
        })
        .collect()
}

/// Best-effort AST type resolution used only when semantic results have no
/// recorded annotation (error recovery paths).
fn type_from_ast(ty: &AstType) -> Ty {
    match &ty.kind {
        AstTypeKind::Unit => Ty::Unit,
        AstTypeKind::Tuple(items) => {
            if items.is_empty() {
                Ty::Unit
            } else {
                Ty::Tuple(items.iter().map(type_from_ast).collect())
            }
        }
        AstTypeKind::Reference { mutable, inner, .. } => Ty::Reference {
            mutable: *mutable,
            inner: Box::new(type_from_ast(inner)),
        },
        AstTypeKind::Array { element, len } => Ty::Array {
            element: Box::new(type_from_ast(element)),
            len: parse_int_magnitude(len).and_then(|v| u64::try_from(v).ok()),
        },
        AstTypeKind::Pointer { mutable, inner } => Ty::Pointer {
            mutable: *mutable,
            inner: Box::new(type_from_ast(inner)),
        },
        AstTypeKind::FnPointer {
            extern_c,
            params,
            ret,
        } => Ty::FnPointer {
            extern_c: *extern_c,
            params: params.iter().map(type_from_ast).collect(),
            ret: Box::new(type_from_ast(ret)),
        },
        AstTypeKind::Dyn { trait_path } => Ty::Dyn(trait_path.last().to_owned()),
        AstTypeKind::Named { path, args } => {
            let name = path.last();
            if let Some(int) = nexa_semantic::IntTy::from_name(name) {
                return Ty::Int(int);
            }
            if let Some(float) = nexa_semantic::FloatTy::from_name(name) {
                return Ty::Float(float);
            }
            match name {
                "bool" => Ty::Bool,
                "char" => Ty::Char,
                "String" => Ty::Str,
                "Unit" => Ty::Unit,
                _ => Ty::Named {
                    name: name.to_owned(),
                    args: args.iter().map(type_from_ast).collect(),
                },
            }
        }
    }
}

/// Parse an integer literal's magnitude, ignoring suffix and underscores.
fn parse_int_magnitude(raw: &str) -> Option<u128> {
    let digits = strip_numeric_suffix(raw).replace('_', "");
    let (radix, body) = if let Some(rest) = digits
        .strip_prefix("0x")
        .or_else(|| digits.strip_prefix("0X"))
    {
        (16, rest)
    } else if let Some(rest) = digits
        .strip_prefix("0b")
        .or_else(|| digits.strip_prefix("0B"))
    {
        (2, rest)
    } else if let Some(rest) = digits
        .strip_prefix("0o")
        .or_else(|| digits.strip_prefix("0O"))
    {
        (8, rest)
    } else {
        (10, digits.as_str())
    };
    if body.is_empty() {
        return None;
    }
    u128::from_str_radix(body, radix).ok()
}

fn strip_numeric_suffix(raw: &str) -> &str {
    const SUFFIXES: [&str; 14] = [
        "i128", "u128", "isize", "usize", "i16", "i32", "i64", "u16", "u32", "u64", "f32", "f64",
        "i8", "u8",
    ];
    for suffix in SUFFIXES {
        if let Some(body) = raw.strip_suffix(suffix) {
            if body.chars().last().is_some_and(|c| c.is_ascii_digit()) {
                return body;
            }
        }
    }
    raw
}

fn parse_float(raw: &str) -> f64 {
    strip_numeric_suffix(raw)
        .replace('_', "")
        .parse()
        .unwrap_or(0.0)
}
