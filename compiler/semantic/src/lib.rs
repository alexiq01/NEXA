//! Semantic analysis and type checking for NEXA (Milestone 4).
//!
//! Two passes over the AST: collect top-level items into a symbol table,
//! then check every function body with lexical scopes. The checker is
//! strictly typed with no implicit conversions; integer/float literals
//! adopt an expected type where one is known and default to `i64`/`f64`.
//!
//! Error codes:
//! - `NX0201` undefined name
//! - `NX0202` undefined type
//! - `NX0203` duplicate definition
//! - `NX0204` type mismatch
//! - `NX0205` assignment to an immutable binding
//! - `NX0206` wrong number of arguments
//! - `NX0207` literal out of range for its type
//! - `NX0208` invalid operands for an operator
//! - `NX0209` condition is not `bool`
//! - `NX0210` `break`/`continue` outside a loop
//! - `NX0211` return type mismatch or missing return
//! - `NX0212` unknown field or method
//! - `NX0213` value is not callable
//! - `NX0214` value is not indexable, or index is not an integer
//! - `NX0215` struct literal field error (missing, duplicate, unknown)
//! - `NX0216` `const` initializer is not a constant expression
//! - `NX0217` `spawn`/`await` misuse
//! - `NX0218` invalid `resource` block
//! - `NX0219` invalid `main` signature
//! - `NX0220` match pattern error or non-exhaustive match
//! - `NX0221` value is not iterable
//! - `NX0222` borrow/dereference misuse
//! - `NX0223` `?` used on a non-`Option`/`Result` value or in a function
//!   that does not return `Option`/`Result`
//! - `NX0224` wrong number of generic arguments
//! - `NX0225` definition in the reserved `__nexa_` intrinsic namespace
//! - `NX0226` value interpolated into an `f"..."` string is not a
//!   printable type
//! - `NX0227` match guard binds a non-copy pattern value (the binding
//!   would be moved before the guard decides)
//! - `NX0228` closure misuse: parameter type cannot be inferred, a
//!   closure used where an `extern "C"` function pointer is expected,
//!   closure equality/casts, or a closure returning a reference
//! - `NX0229` unknown or unsatisfied generic bound (`Ord`/`Eq` are the
//!   builtin bounds; user traits are bounds too, `T: MyTrait`)
//! - `NX0230` trait definition/implementation error (missing, extra or
//!   mismatched impl method, duplicate impl, unsupported trait shape)
//! - `NX0231` trait is not object-safe, or invalid `&dyn Trait` use
//!   (by-value `Self`, `Self` in a signature, `&mut self` method
//!   through `&dyn`, dereferencing a trait object)
//! - `NX0401` unsupported foreign ABI (only `extern "C"`)
//! - `NX0402` type is not FFI-safe in a foreign signature / `repr(C)` struct
//! - `NX0403` invalid FFI ownership annotation
//! - `NX0404` unsafe FFI/pointer operation outside an `unsafe` block
//! - `NX0405` missing external symbol (link-time, reported by the backend)
//! - `NX0406` unsupported C++ ABI operation (use a C ABI bridge)
//! - `NX0407` invalid FFI declaration or attribute
//! - `NX0408` unhandled foreign error boundary
//!
//! Documented limits of this milestone:
//! - `print`, `panic`, `is_null`, `sleep_ms`, `yield_now`, `channel`
//!   and `channel_bounded` are builtins; a user function with the same
//!   name shadows them. `Channel<T>` is a builtin type with
//!   `send`/`recv`/`close`/`clone` methods, and task handles have
//!   `cancel`/`is_done`. The reserved `__nexa_` intrinsics
//!   ([`intrinsics`]) back the standard library (Milestone 9) and
//!   cannot be defined or shadowed by user code.
//! - Types and values from other modules (`use` imports, multi-segment
//!   paths) resolve to `Unknown` without error in a single file:
//!   cross-module checking is the driver crate's job (`nexa-driver`),
//!   which merges modules before analysis.
//! - Generic inference is local (from argument types at a call site);
//!   there is no whole-program inference. The builtin bounds `Ord`
//!   and `Eq` are checked (operators on `T: Ord`/`T: Eq`, and every
//!   instantiation). User-defined traits are static bounds
//!   (`fn show<T: Area>(x: &T)`): method calls on `T` resolve through
//!   the bound, every instantiation must have an `impl Area for Type`,
//!   and monomorphization rewrites the call to the concrete
//!   `Type::method`. Borrowed trait objects (`&dyn Trait` /
//!   `&mut dyn Trait`) dispatch through a vtable when the trait is
//!   object-safe (`NX0231`); bare/owned `dyn Trait` needs a future
//!   box type. There are no default methods, no associated types and
//!   no generic traits; impls are validated against the trait
//!   (`NX0230`). `async fn` is an eager task function: calling it
//!   spawns a task and returns `Task<T>`, collected with `await`.
//! - Closures (`|x| expr`, `|x| { stmts }`) capture by value: `Copy`
//!   captures are copied, other captures are moved into the closure
//!   environment, and reference captures capture the reference. A
//!   closure's type is `fn(A) -> B`; it is a move type and cannot be
//!   compared, cast to a pointer, or return a reference. Captures and
//!   the resolved signature are recorded in
//!   [`SemanticResult::closures`] for HIR lowering.
//! - Match exhaustiveness is checked for enums, `Option`, `Result` and
//!   `bool`; other scrutinee types require a wildcard or binding arm.
//! - Ownership, moves and lifetimes are checked later over MIR
//!   (Milestone 5); borrowing here only checks reference types and
//!   mutability of the borrowed place.
//!
//! Later stages consume [`SemanticResult::expr_types`] (resolved type of
//! every checked expression, keyed by `(span.start, span.end)`),
//! [`SemanticResult::type_types`] (resolved type annotations) and
//! [`SemanticResult::definitions`] / [`SemanticResult::methods`].

pub mod intrinsics;
mod types;

pub use types::{FloatTy, IntTy, Ty};

use nexa_parser::ast::{
    AssignOp, AttrArg, Attribute, BinaryOp, Block, Closure, ClosureBody, ConstDecl, EnumDecl, Expr,
    ExprKind, ExternBlock, ExternFn, FnDecl, GenericKind, Ident, ImplDecl, InterpPart, Item,
    ItemKind, MatchBody, Param, Path, Pattern, PatternKind, Program, ResourceDecl, Stmt, StmtKind,
    StructDecl, TraitDecl, Type, TypeKind, UnaryOp, VariantKind,
};
use nexa_source::{Diagnostic, SourceFile, Span};
use std::collections::HashMap;

/// Summary of one top-level item, kept for later stages (HIR).
#[derive(Debug, Clone)]
pub struct SymbolInfo {
    pub kind: &'static str,
    pub span: Span,
    /// Function type for functions, declared type for consts.
    pub ty: Option<Ty>,
}

/// Ownership annotation on an FFI parameter or return value.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum FfiOwnership {
    #[default]
    Unspecified,
    /// Callee/caller borrows the pointer; ownership does not transfer.
    Borrowed,
    /// Ownership transfers; the receiver must call the release function.
    Owned,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct FfiAnnotation {
    pub ownership: FfiOwnership,
    pub release: Option<String>,
    pub nullable: bool,
}

/// One function/method parameter as resolved by semantic analysis.
#[derive(Debug, Clone)]
pub struct ParamInfo {
    pub name: String,
    pub ty: Ty,
    pub mutable: bool,
    pub ffi: FfiAnnotation,
}

/// A resolved function or method signature.
#[derive(Debug, Clone)]
pub struct FunctionInfo {
    pub name: String,
    pub params: Vec<ParamInfo>,
    pub ret: Ty,
    pub is_task: bool,
    pub is_async: bool,
    pub generics: Vec<String>,
    pub span: Span,
    /// Declared in an `extern "C"` block (no NEXA body).
    pub is_extern: bool,
    /// Symbol name at link time (rename via `#[ffi(symbol = "...")]`).
    pub link_name: String,
    /// Library from `#[link(name = "...")]` on the extern block, if any.
    pub link_lib: Option<String>,
    pub ffi_return: FfiAnnotation,
}

/// A resolved enum variant definition.
#[derive(Debug, Clone, PartialEq)]
pub enum VariantInfo {
    Unit,
    Tuple(Vec<Ty>),
    Struct(Vec<(String, Ty)>),
}

/// A resolved top-level definition, for HIR lowering and layout.
#[derive(Debug, Clone)]
pub enum DefinitionInfo {
    Function(FunctionInfo),
    Struct {
        fields: Vec<(String, Ty)>,
        generics: Vec<String>,
        span: Span,
        repr_c: bool,
        opaque: bool,
    },
    Enum {
        variants: Vec<(String, VariantInfo)>,
        generics: Vec<String>,
        span: Span,
    },
    Trait {
        methods: Vec<FunctionInfo>,
        span: Span,
    },
    Const {
        ty: Ty,
        span: Span,
    },
    Resource {
        span: Span,
    },
    Import {
        span: Span,
    },
}

/// One variable captured by a closure, in first-use order.
#[derive(Debug, Clone)]
pub struct CaptureInfo {
    pub name: String,
    pub ty: Ty,
    pub mutable: bool,
}

/// Resolved closure signature and captures, for HIR lowering. The
/// closure body is lifted to a synthetic function whose hidden first
/// parameter is `&mut (capture types...)`.
#[derive(Debug, Clone)]
pub struct ClosureInfo {
    pub params: Vec<(String, Ty, bool)>, // name, type, mutable
    pub ret: Ty,
    pub captures: Vec<CaptureInfo>,
    /// For a recursive closure (`let fib: fn(i64) -> i64 = |n| ... fib ...`),
    /// the binding name captured from its own environment slot.
    pub recursive_name: Option<String>,
}

/// How a trait-object coercion builds its fat pointer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DynCoercionKind {
    /// `&Concrete` -> `&dyn Trait` (or a `&mut dyn` reborrow):
    /// borrow the concrete value in place.
    Borrow,
    /// `Concrete` -> `Box<dyn Trait>`: move the value into a fresh
    /// heap allocation owned by the box.
    OwnedBox,
    /// `&Box<dyn Trait>` -> `&dyn Trait`: borrow through the box
    /// (the fat pointer is copied; ownership stays with the box).
    BorrowBox,
}

/// A recorded trait-object coercion at an expected-type site, for
/// HIR lowering (fat-pointer construction).
#[derive(Debug, Clone)]
pub struct DynCoercionInfo {
    pub trait_name: String,
    /// Concrete type behind the fat pointer (`Circle`, `dyn Trait`
    /// for a `&mut dyn` -> `&dyn` reborrow, or `Box<dyn Trait>` for
    /// a borrow through a box).
    pub concrete_ty: Ty,
    pub mutable: bool,
    pub kind: DynCoercionKind,
}

#[derive(Debug, Default)]
pub struct SemanticResult {
    pub diagnostics: Vec<Diagnostic>,
    pub symbols: HashMap<String, SymbolInfo>,
    /// Resolved type of every checked expression, keyed by span bounds.
    pub expr_types: HashMap<(u32, u32), Ty>,
    /// Resolved type of every type annotation, keyed by span bounds.
    pub type_types: HashMap<(u32, u32), Ty>,
    /// Resolved top-level definitions by name.
    pub definitions: HashMap<String, DefinitionInfo>,
    /// Inherent + trait-implementation methods by receiver type name.
    pub methods: HashMap<String, Vec<FunctionInfo>>,
    /// Resolved closure signatures/captures keyed by closure span.
    pub closures: HashMap<(u32, u32), ClosureInfo>,
    /// `&dyn Trait` coercions keyed by the coerced expression span.
    pub dyn_coercions: HashMap<(u32, u32), DynCoercionInfo>,
}

impl SemanticResult {
    /// Resolved type of the expression at `span`, if it was checked.
    #[must_use]
    pub fn expr_type(&self, span: Span) -> Option<&Ty> {
        self.expr_types.get(&(span.start, span.end))
    }

    /// Resolved type of the type annotation at `span`, if recorded.
    #[must_use]
    pub fn annotation_type(&self, span: Span) -> Option<&Ty> {
        self.type_types.get(&(span.start, span.end))
    }
}

impl SemanticResult {
    #[must_use]
    pub fn has_errors(&self) -> bool {
        self.diagnostics
            .iter()
            .any(|d| d.severity == nexa_source::Severity::Error)
    }
}

/// Analyze a parsed program.
#[must_use]
pub fn analyze(program: &Program) -> SemanticResult {
    let mut analyzer = Analyzer::default();
    analyzer.collect(program);
    analyzer.check_items(program);
    let symbols = analyzer.symbol_infos();
    let definitions = analyzer.definition_infos();
    let methods = analyzer
        .methods
        .iter()
        .map(|(name, sigs)| {
            (
                name.clone(),
                sigs.iter().map(FunctionInfo::from_sig).collect(),
            )
        })
        .collect();
    SemanticResult {
        diagnostics: analyzer.diagnostics,
        symbols,
        expr_types: analyzer.expr_types,
        type_types: analyzer.type_types,
        definitions,
        methods,
        closures: analyzer.closures,
        dyn_coercions: analyzer.dyn_coercions,
    }
}

/// Lex, parse and analyze a source file, merging all diagnostics in
/// source order.
#[must_use]
pub fn check_source(file: &SourceFile) -> SemanticResult {
    let parsed = nexa_parser::parse(file);
    let mut result = analyze(&parsed.program);
    let mut diagnostics = parsed.diagnostics;
    diagnostics.extend(result.diagnostics);
    diagnostics.sort_by_key(|d| d.span.start);
    result.diagnostics = diagnostics;
    result
}

// ---------------------------------------------------------------------------
// Symbol table
// ---------------------------------------------------------------------------

/// A generic bound: the builtin `Ord` (ordering comparisons and
/// equality) and `Eq` (equality), or a user-defined trait
/// (`T: Area`), satisfied by an `impl Area for Type` and dispatched
/// statically through monomorphization. Anything else in bound
/// position is `NX0229`.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Bound {
    Ord,
    Eq,
    Trait(String),
}

impl Bound {
    fn name(&self) -> &str {
        match self {
            Self::Ord => "Ord",
            Self::Eq => "Eq",
            Self::Trait(name) => name,
        }
    }
}

#[derive(Debug, Clone)]
struct FnSig {
    name: String,
    params: Vec<(String, Ty, bool)>, // name, type, mutable
    ret: Ty,
    is_task: bool,
    is_async: bool,
    generics: Vec<String>,
    /// Bounds per generic parameter (`Ord`/`Eq`/user traits).
    bounds: Vec<(String, Vec<Bound>)>,
    span: Span,
    is_extern: bool,
    link_name: String,
    link_lib: Option<String>,
    ffi_params: Vec<FfiAnnotation>,
    ffi_return: FfiAnnotation,
}

impl FnSig {
    fn plain(
        name: String,
        params: Vec<(String, Ty, bool)>,
        ret: Ty,
        is_task: bool,
        generics: Vec<String>,
        span: Span,
    ) -> Self {
        Self {
            link_name: name.clone(),
            name,
            params,
            ret,
            is_task,
            is_async: false,
            generics,
            bounds: Vec::new(),
            span,
            is_extern: false,
            link_lib: None,
            ffi_params: Vec::new(),
            ffi_return: FfiAnnotation::default(),
        }
    }
}

impl FnSig {
    fn ty(&self) -> Ty {
        Ty::Fn {
            params: self.params.iter().map(|(_, t, _)| t.clone()).collect(),
            ret: Box::new(self.ret.clone()),
            is_task: self.is_task,
        }
    }
}

impl FunctionInfo {
    fn from_sig(sig: &FnSig) -> Self {
        Self {
            name: sig.name.clone(),
            params: sig
                .params
                .iter()
                .enumerate()
                .map(|(i, (name, ty, mutable))| ParamInfo {
                    name: name.clone(),
                    ty: ty.clone(),
                    mutable: *mutable,
                    ffi: sig.ffi_params.get(i).cloned().unwrap_or_default(),
                })
                .collect(),
            ret: sig.ret.clone(),
            is_task: sig.is_task,
            is_async: sig.is_async,
            generics: sig.generics.clone(),
            span: sig.span,
            is_extern: sig.is_extern,
            link_name: sig.link_name.clone(),
            link_lib: sig.link_lib.clone(),
            ffi_return: sig.ffi_return.clone(),
        }
    }
}

#[derive(Debug, Clone)]
enum VariantDef {
    Unit,
    Tuple(Vec<Ty>),
    Struct(Vec<(String, Ty)>),
}

#[derive(Debug, Clone)]
enum Symbol {
    Fn(FnSig),
    Struct {
        fields: Vec<(String, Ty)>,
        generics: Vec<String>,
        bounds: Vec<(String, Vec<Bound>)>,
        span: Span,
        repr_c: bool,
        opaque: bool,
    },
    Enum {
        variants: Vec<(String, VariantDef)>,
        generics: Vec<String>,
        bounds: Vec<(String, Vec<Bound>)>,
        span: Span,
    },
    Trait {
        methods: Vec<FnSig>,
        span: Span,
    },
    Const {
        ty: Ty,
        span: Span,
    },
    Resource {
        span: Span,
    },
    Import {
        span: Span,
    },
}

impl Symbol {
    fn span(&self) -> Span {
        match self {
            Self::Fn(sig) => sig.span,
            Self::Struct { span, .. }
            | Self::Enum { span, .. }
            | Self::Trait { span, .. }
            | Self::Const { span, .. }
            | Self::Resource { span }
            | Self::Import { span } => *span,
        }
    }

    fn kind(&self) -> &'static str {
        match self {
            Self::Fn(sig) if sig.is_task => "task function",
            Self::Fn(sig) if sig.is_async => "async function",
            Self::Fn(_) => "function",
            Self::Struct { .. } => "struct",
            Self::Enum { .. } => "enum",
            Self::Trait { .. } => "trait",
            Self::Const { .. } => "const",
            Self::Resource { .. } => "resource",
            Self::Import { .. } => "import",
        }
    }
}

#[derive(Debug, Clone)]
struct Binding {
    ty: Ty,
    mutable: bool,
}

/// A closure body currently being checked: bindings resolved from a
/// scope shallower than `base_depth` are captures.
struct ClosureContext {
    base_depth: usize,
    captures: Vec<CaptureInfo>,
    /// `return` value types seen in this closure (span, type).
    returns: Vec<(Span, Ty)>,
}

#[derive(Default)]
struct Analyzer {
    diagnostics: Vec<Diagnostic>,
    symbols: HashMap<String, Symbol>,
    /// Inherent + trait methods by type name.
    methods: HashMap<String, Vec<FnSig>>,
    /// Trait implementations: (trait name, self type, impl generic
    /// parameter names, span). Consulted for trait-bound satisfaction.
    trait_impls: Vec<(String, Ty, Vec<String>, Span)>,
    scopes: Vec<HashMap<String, Binding>>,
    generic_params: Vec<String>,
    generic_bounds: Vec<(String, Vec<Bound>)>,
    closures: HashMap<(u32, u32), ClosureInfo>,
    closure_contexts: Vec<ClosureContext>,
    self_type: Option<Ty>,
    current_return: Option<Ty>,
    loop_depth: usize,
    unsafe_depth: usize,
    expr_types: HashMap<(u32, u32), Ty>,
    type_types: HashMap<(u32, u32), Ty>,
    dyn_coercions: HashMap<(u32, u32), DynCoercionInfo>,
    /// `dyn Trait` uses recorded during collection, validated for
    /// object safety once every trait definition is filled.
    dyn_uses: Vec<(String, Span)>,
    dyn_validated: Vec<String>,
    traits_filled: bool,
    /// Name of the recursive-closure binding currently being checked.
    recursive_closure_name: Option<String>,
}

impl Analyzer {
    fn error(&mut self, code: &'static str, message: impl Into<String>, span: Span) {
        self.diagnostics
            .push(Diagnostic::error(code, message, span));
    }

    fn error_help(
        &mut self,
        code: &'static str,
        message: impl Into<String>,
        span: Span,
        help: impl Into<String>,
    ) {
        self.diagnostics
            .push(Diagnostic::error(code, message, span).with_help(help));
    }

    /// Error with a `did you mean ...?` help when a candidate name is
    /// within a small edit distance of `name`.
    fn error_suggest<'a>(
        &mut self,
        code: &'static str,
        message: String,
        span: Span,
        name: &str,
        candidates: impl IntoIterator<Item = &'a str>,
        fallback_help: &str,
    ) {
        match did_you_mean(name, candidates) {
            Some(suggestion) => {
                self.error_help(code, message, span, format!("did you mean `{suggestion}`?"));
            }
            None => self.error_help(code, message, span, fallback_help.to_owned()),
        }
    }

    /// Names visible as values here: locals in every scope, top-level
    /// items, unit variants, and the printable builtins.
    fn value_name_candidates(&self) -> Vec<String> {
        let mut names: Vec<String> = Vec::new();
        for scope in &self.scopes {
            names.extend(scope.keys().cloned());
        }
        names.extend(self.symbols.keys().cloned());
        for symbol in self.symbols.values() {
            if let Symbol::Enum { variants, .. } = symbol {
                names.extend(
                    variants
                        .iter()
                        .filter(|(_, def)| matches!(def, VariantDef::Unit))
                        .map(|(name, _)| name.clone()),
                );
            }
        }
        names.extend(
            ["print", "panic", "sleep_ms", "yield_now", "channel", "None"]
                .iter()
                .map(|s| (*s).to_owned()),
        );
        names
    }

    fn symbol_infos(&self) -> HashMap<String, SymbolInfo> {
        self.symbols
            .iter()
            .map(|(name, sym)| {
                let ty = match sym {
                    Symbol::Fn(sig) => Some(sig.ty()),
                    Symbol::Const { ty, .. } => Some(ty.clone()),
                    _ => None,
                };
                (
                    name.clone(),
                    SymbolInfo {
                        kind: sym.kind(),
                        span: sym.span(),
                        ty,
                    },
                )
            })
            .collect()
    }

    fn definition_infos(&self) -> HashMap<String, DefinitionInfo> {
        self.symbols
            .iter()
            .map(|(name, sym)| {
                let def = match sym {
                    Symbol::Fn(sig) => DefinitionInfo::Function(FunctionInfo::from_sig(sig)),
                    Symbol::Struct {
                        fields,
                        generics,
                        span,
                        repr_c,
                        opaque,
                        ..
                    } => DefinitionInfo::Struct {
                        fields: fields.clone(),
                        generics: generics.clone(),
                        span: *span,
                        repr_c: *repr_c,
                        opaque: *opaque,
                    },
                    Symbol::Enum {
                        variants,
                        generics,
                        span,
                        ..
                    } => DefinitionInfo::Enum {
                        variants: variants
                            .iter()
                            .map(|(n, d)| {
                                let info = match d {
                                    VariantDef::Unit => VariantInfo::Unit,
                                    VariantDef::Tuple(tys) => VariantInfo::Tuple(tys.clone()),
                                    VariantDef::Struct(fields) => {
                                        VariantInfo::Struct(fields.clone())
                                    }
                                };
                                (n.clone(), info)
                            })
                            .collect(),
                        generics: generics.clone(),
                        span: *span,
                    },
                    Symbol::Trait { methods, span } => DefinitionInfo::Trait {
                        methods: methods.iter().map(FunctionInfo::from_sig).collect(),
                        span: *span,
                    },
                    Symbol::Const { ty, span } => DefinitionInfo::Const {
                        ty: ty.clone(),
                        span: *span,
                    },
                    Symbol::Resource { span } => DefinitionInfo::Resource { span: *span },
                    Symbol::Import { span } => DefinitionInfo::Import { span: *span },
                };
                (name.clone(), def)
            })
            .collect()
    }

    // -- pass 1: collect ---------------------------------------------------

    /// Phase A of collection: register one item's name so items can
    /// reference each other regardless of order.
    fn register_item_name(&mut self, item: &Item) {
        let (name, symbol): (Option<&Ident>, Option<Symbol>) = match &item.kind {
            ItemKind::Fn(decl) => (
                Some(&decl.name),
                Some(Symbol::Fn(FnSig::plain(
                    decl.name.name.clone(),
                    Vec::new(),
                    Ty::Unknown,
                    decl.is_task,
                    generic_names(&decl.generics),
                    decl.name.span,
                ))),
            ),
            ItemKind::Struct(decl) => (
                Some(&decl.name),
                Some(Symbol::Struct {
                    fields: Vec::new(),
                    generics: generic_names(&decl.generics),
                    bounds: parse_bounds(&decl.generics),
                    span: decl.name.span,
                    repr_c: is_repr_c(&item.attributes),
                    opaque: false,
                }),
            ),
            ItemKind::Enum(decl) => (
                Some(&decl.name),
                Some(Symbol::Enum {
                    variants: Vec::new(),
                    generics: generic_names(&decl.generics),
                    bounds: parse_bounds(&decl.generics),
                    span: decl.name.span,
                }),
            ),
            ItemKind::Trait(decl) => (
                Some(&decl.name),
                Some(Symbol::Trait {
                    methods: Vec::new(),
                    span: decl.name.span,
                }),
            ),
            ItemKind::Const(decl) => (
                Some(&decl.name),
                Some(Symbol::Const {
                    ty: Ty::Unknown,
                    span: decl.name.span,
                }),
            ),
            ItemKind::Resource(decl) => (
                Some(&decl.name),
                Some(Symbol::Resource {
                    span: decl.name.span,
                }),
            ),
            ItemKind::Use(decl) => {
                let bound = decl
                    .alias
                    .as_ref()
                    .map_or_else(|| decl.path.segments.last().cloned(), |a| Some(a.clone()));
                if let Some(ident) = bound {
                    self.insert_symbol(&ident, Symbol::Import { span: ident.span });
                }
                (None, None)
            }
            ItemKind::Impl(_) => (None, None),
            ItemKind::ExternBlock(block) => {
                for opaque in &block.opaque_types {
                    self.insert_symbol(
                        opaque,
                        Symbol::Struct {
                            fields: Vec::new(),
                            generics: Vec::new(),
                            bounds: Vec::new(),
                            span: opaque.span,
                            repr_c: true,
                            opaque: true,
                        },
                    );
                }
                for f in &block.functions {
                    let mut sig = FnSig::plain(
                        f.name.name.clone(),
                        Vec::new(),
                        Ty::Unknown,
                        false,
                        Vec::new(),
                        f.name.span,
                    );
                    sig.is_extern = true;
                    self.insert_symbol(&f.name, Symbol::Fn(sig));
                }
                (None, None)
            }
        };
        if let (Some(ident), Some(symbol)) = (name, symbol) {
            self.insert_symbol(ident, symbol);
        }
    }

    fn collect(&mut self, program: &Program) {
        for item in &program.items {
            self.register_item_name(item);
        }
        // Bounds are validated once, here, after every item name is
        // registered (a trait may be declared after its use), so
        // unknown bounds are diagnosed instead of silently ignored.
        for item in &program.items {
            match &item.kind {
                ItemKind::Fn(decl) => self.validate_bounds(&decl.generics),
                ItemKind::Struct(decl) => self.validate_bounds(&decl.generics),
                ItemKind::Enum(decl) => self.validate_bounds(&decl.generics),
                ItemKind::Trait(decl) => self.validate_bounds(&decl.generics),
                ItemKind::Impl(decl) => {
                    self.validate_bounds(&decl.generics);
                    for method in &decl.methods {
                        self.validate_bounds(&method.generics);
                    }
                }
                _ => {}
            }
        }

        // Phase B: resolve signatures and fields. Impls come last so
        // trait definitions are complete when an impl is validated
        // against its trait, wherever the impl appears in the file.
        for item in &program.items {
            match &item.kind {
                ItemKind::Fn(decl) => {
                    let sig = self.fn_sig(decl);
                    if let Some(Symbol::Fn(slot)) = self.symbols.get_mut(&decl.name.name) {
                        *slot = sig;
                    }
                }
                ItemKind::Struct(decl) => self.fill_struct(decl),
                ItemKind::Enum(decl) => self.fill_enum(decl),
                ItemKind::Trait(decl) => self.fill_trait(decl),
                ItemKind::Const(decl) => {
                    let ty = self.resolve_type(&decl.ty);
                    if let Some(Symbol::Const { ty: slot, .. }) =
                        self.symbols.get_mut(&decl.name.name)
                    {
                        *slot = ty;
                    }
                }
                ItemKind::ExternBlock(block) => self.collect_extern(item, block),
                ItemKind::Impl(_) | ItemKind::Use(_) | ItemKind::Resource(_) => {}
            }
        }
        for item in &program.items {
            if let ItemKind::Impl(decl) = &item.kind {
                self.collect_impl(decl);
            }
        }
        self.validate_repr_c_structs();
        self.traits_filled = true;
        let uses = std::mem::take(&mut self.dyn_uses);
        for (name, span) in uses {
            self.validate_object_safety(&name, span);
        }
    }

    /// Object safety for `&dyn Trait`: every method takes
    /// `self: &Self` / `self: &mut Self`, and `Self` appears nowhere
    /// else in the signature. Reported once per trait as `NX0231`.
    fn validate_object_safety(&mut self, trait_name: &str, span: Span) {
        fn mentions_self(ty: &Ty, trait_name: &str) -> bool {
            match ty {
                Ty::Named { name, args } => {
                    name == trait_name || args.iter().any(|a| mentions_self(a, trait_name))
                }
                Ty::Reference { inner, .. }
                | Ty::Pointer { inner, .. }
                | Ty::Array { element: inner, .. }
                | Ty::Range { element: inner, .. }
                | Ty::TaskHandle(inner) => mentions_self(inner, trait_name),
                Ty::Tuple(items) => items.iter().any(|t| mentions_self(t, trait_name)),
                Ty::Fn { params, ret, .. } | Ty::FnPointer { params, ret, .. } => {
                    params.iter().any(|t| mentions_self(t, trait_name))
                        || mentions_self(ret, trait_name)
                }
                _ => false,
            }
        }
        if self.dyn_validated.iter().any(|n| n == trait_name) {
            return;
        }
        let Some(Symbol::Trait { methods, .. }) = self.symbols.get(trait_name).cloned() else {
            return; // import / unknown: diagnosed at resolve time
        };
        self.dyn_validated.push(trait_name.to_owned());
        for method in &methods {
            let receiver_ok = method.params.first().is_some_and(|(name, ty, _)| {
                name == "self"
                    && matches!(ty, Ty::Reference { inner, .. }
                        if matches!(&**inner, Ty::Named { name, args }
                            if name == trait_name && args.is_empty()))
            });
            if !receiver_ok {
                self.error_help(
                    "NX0231",
                    format!(
                        "trait `{trait_name}` is not object-safe: method `{}` does not take `self: &Self` or `self: &mut Self`",
                        method.name
                    ),
                    span,
                    "a trait object cannot be passed by value; use a generic bound `T: Trait` for by-value receivers, or change the receiver to `&Self`",
                );
                return;
            }
            let bad = method.params[1..]
                .iter()
                .any(|(_, ty, _)| mentions_self(ty, trait_name))
                || mentions_self(&method.ret, trait_name);
            if bad {
                self.error_help(
                    "NX0231",
                    format!(
                        "trait `{trait_name}` is not object-safe: method `{}` mentions `Self` outside its receiver",
                        method.name
                    ),
                    span,
                    "vtable dispatch cannot name the concrete type; use a generic bound `T: Trait` instead",
                );
                return;
            }
        }
    }

    // -- FFI (Milestone 6) --------------------------------------------------

    fn collect_extern(&mut self, item: &Item, block: &ExternBlock) {
        if block.abi != "C" {
            let code = if block.abi.starts_with("C++") || block.abi == "cpp" {
                "NX0406"
            } else {
                "NX0401"
            };
            self.error_help(
                code,
                format!("unsupported foreign ABI `extern \"{}\"`", block.abi),
                block.abi_span,
                "only extern \"C\" is supported; C++ and Rust libraries are called through a C ABI bridge",
            );
        }
        let link_lib = self.link_lib_of(item);
        for f in &block.functions {
            self.collect_extern_fn(f, link_lib.as_ref());
        }
    }

    fn link_lib_of(&mut self, item: &Item) -> Option<String> {
        let mut link_lib = None;
        for attr in &item.attributes {
            match attr.name.name.as_str() {
                "link" => match attr.value_of("name") {
                    Some(name) if !name.is_empty() => link_lib = Some(name.to_owned()),
                    _ => self.error_help(
                        "NX0407",
                        "#[link] requires a library name",
                        attr.span,
                        "write #[link(name = \"m\")] on the extern block",
                    ),
                },
                other => self.error(
                    "NX0407",
                    format!("unknown attribute `#[{other}]` on an extern block"),
                    attr.span,
                ),
            }
        }
        link_lib
    }

    fn collect_extern_fn(&mut self, f: &ExternFn, link_lib: Option<&String>) {
        {
            let params: Vec<(String, Ty, bool)> = f
                .params
                .iter()
                .map(|param| {
                    (
                        param.name.name.clone(),
                        self.resolve_type(&param.ty),
                        param.mutable,
                    )
                })
                .collect();
            let ret = f
                .return_type
                .as_ref()
                .map_or(Ty::Unit, |t| self.resolve_type(t));
            let mut sig = FnSig::plain(
                f.name.name.clone(),
                params,
                ret,
                false,
                Vec::new(),
                f.name.span,
            );
            sig.is_extern = true;
            sig.link_lib = link_lib.cloned();
            // Attributes on the declaration describe the return value and
            // the link symbol.
            for attr in &f.attributes {
                match attr.name.name.as_str() {
                    "ffi" => {
                        sig.ffi_return = self.parse_ffi_annotation(attr, true);
                        if let Some(symbol) = attr.value_of("symbol") {
                            if symbol.is_empty() {
                                self.error(
                                    "NX0407",
                                    "ffi symbol name must not be empty",
                                    attr.span,
                                );
                            } else {
                                symbol.clone_into(&mut sig.link_name);
                            }
                        }
                    }
                    other => self.error(
                        "NX0407",
                        format!("unknown attribute `#[{other}]` on an extern function"),
                        attr.span,
                    ),
                }
            }
            sig.ffi_params = f
                .params
                .iter()
                .map(|param| {
                    let mut ann = FfiAnnotation::default();
                    for attr in &param.attributes {
                        if attr.name.name == "ffi" {
                            ann = self.parse_ffi_annotation(attr, false);
                        } else {
                            self.error(
                                "NX0407",
                                format!(
                                    "unknown attribute `#[{}]` on an extern parameter",
                                    attr.name.name
                                ),
                                attr.span,
                            );
                        }
                    }
                    ann
                })
                .collect();
            self.validate_extern_signature(f, &sig);
            if let Some(Symbol::Fn(slot)) = self.symbols.get_mut(&f.name.name) {
                *slot = sig;
            }
        }
    }

    /// repr(C) struct fields must themselves be FFI-safe. Runs once after
    /// collection, when all definitions are known.
    /// FFI-safety and annotation checks for one extern signature.
    fn validate_extern_signature(&mut self, f: &ExternFn, sig: &FnSig) {
        // FFI-safety of every type in the signature.
        for (param, (_, ty, _)) in f.params.iter().zip(sig.params.iter()) {
            if *ty == Ty::Unit {
                self.error(
                    "NX0402",
                    format!(
                        "parameter `{}` of extern function `{}` has type Unit; C has no Unit parameter",
                        param.name.name, f.name.name
                    ),
                    param.ty.span,
                );
            } else if let Some(reason) = self.ffi_unsafe_reason(ty, false) {
                self.error_help(
                    "NX0402",
                    format!(
                        "type {ty} is not FFI-safe in the signature of extern function `{}`: {reason}",
                        f.name.name
                    ),
                    param.ty.span,
                    "see the ABI compatibility matrix in specs/ffi-spec.md",
                );
            }
        }
        if sig.ret != Ty::Unit {
            if let Some(reason) = self.ffi_unsafe_reason(&sig.ret, false) {
                let span = f.return_type.as_ref().map_or(f.name.span, |t| t.span);
                self.error_help(
                    "NX0402",
                    format!(
                        "return type {} of extern function `{}` is not FFI-safe: {reason}",
                        sig.ret, f.name.name
                    ),
                    span,
                    "see the ABI compatibility matrix in specs/ffi-spec.md",
                );
            }
        }
        // Ownership annotations only make sense on pointers.
        for (index, (param, ann)) in f.params.iter().zip(sig.ffi_params.iter()).enumerate() {
            let ty = &sig.params[index].1;
            if (ann.ownership != FfiOwnership::Unspecified || ann.nullable) && !ty.is_pointer() {
                self.error(
                    "NX0403",
                    format!(
                        "ffi ownership/nullability annotation on non-pointer parameter `{}`",
                        param.name.name
                    ),
                    param.span,
                );
            }
        }
        if (sig.ffi_return.ownership != FfiOwnership::Unspecified || sig.ffi_return.nullable)
            && !sig.ret.is_pointer()
        {
            self.error(
                "NX0403",
                format!(
                    "ffi return ownership/nullability annotation on non-pointer return of `{}`",
                    f.name.name
                ),
                f.name.span,
            );
        }
    }

    fn validate_repr_c_structs(&mut self) {
        type ReprStruct = (String, Vec<(String, Ty)>, Span);
        let repr_structs: Vec<ReprStruct> = self
            .symbols
            .iter()
            .filter_map(|(name, sym)| match sym {
                Symbol::Struct {
                    fields,
                    span,
                    repr_c: true,
                    opaque: false,
                    ..
                } => Some((name.clone(), fields.clone(), *span)),
                _ => None,
            })
            .collect();
        for (name, fields, span) in repr_structs {
            for (field_name, field_ty) in &fields {
                if let Some(reason) = self.ffi_unsafe_reason(field_ty, true) {
                    self.error_help(
                        "NX0402",
                        format!(
                            "field `{field_name}` of #[repr(C)] struct `{name}` has type {field_ty}, which is not FFI-safe: {reason}"
                        ),
                        span,
                        "repr(C) fields must be C-compatible; see specs/ffi-spec.md",
                    );
                }
            }
        }
    }

    fn parse_ffi_annotation(&mut self, attr: &Attribute, is_return: bool) -> FfiAnnotation {
        let mut ann = FfiAnnotation::default();
        for arg in &attr.args {
            match arg {
                AttrArg::Ident(id) => match id.name.as_str() {
                    "borrowed" => {
                        if ann.ownership == FfiOwnership::Owned {
                            self.error(
                                "NX0403",
                                "ffi annotation cannot be both borrowed and owned",
                                id.span,
                            );
                        }
                        ann.ownership = FfiOwnership::Borrowed;
                    }
                    "owned" => {
                        if ann.ownership == FfiOwnership::Borrowed {
                            self.error(
                                "NX0403",
                                "ffi annotation cannot be both borrowed and owned",
                                id.span,
                            );
                        }
                        ann.ownership = FfiOwnership::Owned;
                    }
                    "nullable" => ann.nullable = true,
                    "throws" => {
                        self.error_help(
                            "NX0408",
                            "foreign exceptions/panics must not cross the FFI boundary unhandled",
                            id.span,
                            "catch the exception/panic in the C ABI bridge and return an error code or nullable pointer",
                        );
                    }
                    other => self.error_help(
                        "NX0403",
                        format!("unknown ffi annotation `{other}`"),
                        id.span,
                        "valid annotations are borrowed, owned, nullable and release = \"fn\"",
                    ),
                },
                AttrArg::KeyValue { key, value, span } => match key.name.as_str() {
                    "release" => ann.release = Some(value.clone()),
                    "symbol" if is_return => {}
                    other => self.error(
                        "NX0403",
                        format!("unknown ffi annotation key `{other}`"),
                        *span,
                    ),
                },
                AttrArg::Str(_, span) => {
                    self.error("NX0403", "unexpected string in ffi annotation", *span);
                }
            }
        }
        if is_return && ann.ownership == FfiOwnership::Owned && ann.release.is_none() {
            self.error_help(
                "NX0403",
                "an owned ffi pointer must name its release function",
                attr.span,
                "write #[ffi(owned, release = \"free_fn\")]",
            );
        }
        if ann.release.is_some() && ann.ownership != FfiOwnership::Owned {
            self.error(
                "NX0403",
                "ffi release function given without `owned`",
                attr.span,
            );
        }
        ann
    }

    /// Why `ty` cannot cross the C ABI, if it cannot. `in_struct` allows
    /// fixed arrays (C struct members) that are rejected as parameters.
    fn ffi_unsafe_reason(&self, ty: &Ty, in_struct: bool) -> Option<&'static str> {
        match ty {
            Ty::Unknown | Ty::Unit | Ty::Bool | Ty::Float(_) => None,
            Ty::Int(int) => match int {
                IntTy::I128 | IntTy::U128 => {
                    Some("128-bit integers have no portable C ABI in NEXA")
                }
                _ => None,
            },
            Ty::Char => Some("NEXA char is a Unicode scalar (i32); use i8/u8 for C char"),
            Ty::Str => Some("String is an owned NEXA type; pass *const u8 for a C string"),
            Ty::Reference { .. } => {
                Some("references do not cross the FFI boundary; convert explicitly with `as *const T` inside unsafe")
            }
            Ty::Pointer { inner, .. } => match &**inner {
                Ty::Named { name, args } if args.is_empty() => {
                    match self.symbols.get(name) {
                        Some(
                            Symbol::Struct { opaque: true, .. }
                            | Symbol::Struct { repr_c: true, .. },
                        ) => None,
                        Some(Symbol::Struct { .. }) => {
                            Some("pointer to a struct without #[repr(C)]")
                        }
                        _ => self.ffi_unsafe_reason(inner, true),
                    }
                }
                _ => self.ffi_unsafe_reason(inner, true),
            },
            Ty::FnPointer {
                extern_c,
                params,
                ret,
            } => {
                if !extern_c {
                    return Some("callback must be declared extern \"C\" fn(...)");
                }
                for param in params {
                    if let Some(reason) = self.ffi_unsafe_reason(param, false) {
                        return Some(reason);
                    }
                }
                if **ret == Ty::Unit {
                    None
                } else {
                    self.ffi_unsafe_reason(ret, false)
                }
            }
            Ty::Named { name, args } => {
                if !args.is_empty() {
                    return Some("generic types do not cross the FFI boundary");
                }
                match self.symbols.get(name) {
                    Some(Symbol::Struct {
                        repr_c: true,
                        opaque: false,
                        ..
                    }) => None,
                    Some(Symbol::Struct { opaque: true, .. }) => {
                        Some("opaque types may only be used behind a pointer")
                    }
                    Some(Symbol::Struct { .. }) => {
                        Some("struct without #[repr(C)] has no stable C layout")
                    }
                    Some(Symbol::Enum { .. }) => {
                        Some("enums have no C ABI yet; pass an integer discriminant")
                    }
                    _ => Some("not a C-compatible type"),
                }
            }
            Ty::Tuple(_) => Some("tuples have no C ABI; use a #[repr(C)] struct"),
            Ty::Array { element, len } => {
                if !in_struct {
                    Some("arrays decay in C; pass a pointer and a length")
                } else if len.is_none() {
                    Some("array field needs a fixed length")
                } else {
                    self.ffi_unsafe_reason(element, true)
                }
            }
            Ty::Range { .. } | Ty::TaskHandle(_) | Ty::Fn { .. } | Ty::Dyn(_) => {
                Some("not a C-compatible type")
            }
        }
    }

    fn insert_symbol(&mut self, ident: &Ident, symbol: Symbol) {
        if intrinsics::is_reserved_name(&ident.name) {
            self.error_help(
                "NX0225",
                format!(
                    "`{}` is in the reserved `__nexa_` intrinsic namespace",
                    ident.name
                ),
                ident.span,
                "rename the item; `__nexa_` names belong to compiler intrinsics",
            );
            return;
        }
        if let Some(existing) = self.symbols.get(&ident.name) {
            let first = existing.span();
            self.error_help(
                "NX0203",
                format!("duplicate definition of `{}`", ident.name),
                ident.span,
                format!("`{}` is first defined at byte {}", ident.name, first.start),
            );
        } else {
            self.symbols.insert(ident.name.clone(), symbol);
        }
    }

    fn with_generics<T>(
        &mut self,
        generics: &[nexa_parser::ast::GenericParam],
        f: impl FnOnce(&mut Self) -> T,
    ) -> T {
        let saved = std::mem::replace(&mut self.generic_params, generic_names(generics));
        let saved_bounds = std::mem::replace(&mut self.generic_bounds, parse_bounds(generics));
        let out = f(self);
        self.generic_params = saved;
        self.generic_bounds = saved_bounds;
        out
    }

    fn fn_sig(&mut self, decl: &FnDecl) -> FnSig {
        self.fn_sig_with(decl, &[])
    }

    fn fn_sig_with(
        &mut self,
        decl: &FnDecl,
        extra_generics: &[nexa_parser::ast::GenericParam],
    ) -> FnSig {
        let all_generics: Vec<nexa_parser::ast::GenericParam> = extra_generics
            .iter()
            .chain(decl.generics.iter())
            .cloned()
            .collect();
        let bounds = parse_bounds(&all_generics);
        let mut sig = self.with_generics(&all_generics, |a| {
            let params = decl
                .params
                .iter()
                .map(|p| (p.name.name.clone(), a.resolve_type(&p.ty), p.mutable))
                .collect();
            let ret = decl
                .return_type
                .as_ref()
                .map_or(Ty::Unit, |t| a.resolve_type(t));
            FnSig::plain(
                decl.name.name.clone(),
                params,
                ret,
                decl.is_task,
                generic_names(&all_generics),
                decl.name.span,
            )
        });
        sig.bounds = bounds;
        sig.is_async = decl.is_async;
        sig
    }

    fn fill_struct(&mut self, decl: &StructDecl) {
        let fields = self.with_generics(&decl.generics, |a| {
            let mut seen: Vec<String> = Vec::new();
            decl.fields
                .iter()
                .map(|f| {
                    if seen.contains(&f.name.name) {
                        a.error(
                            "NX0203",
                            format!("duplicate field `{}`", f.name.name),
                            f.name.span,
                        );
                    }
                    seen.push(f.name.name.clone());
                    (f.name.name.clone(), a.resolve_type(&f.ty))
                })
                .collect::<Vec<_>>()
        });
        if let Some(Symbol::Struct { fields: slot, .. }) = self.symbols.get_mut(&decl.name.name) {
            *slot = fields;
        }
    }

    fn fill_enum(&mut self, decl: &EnumDecl) {
        let variants = self.with_generics(&decl.generics, |a| {
            let mut seen: Vec<String> = Vec::new();
            decl.variants
                .iter()
                .map(|v| {
                    if seen.contains(&v.name.name) {
                        a.error(
                            "NX0203",
                            format!("duplicate variant `{}`", v.name.name),
                            v.name.span,
                        );
                    }
                    seen.push(v.name.name.clone());
                    let def = match &v.kind {
                        VariantKind::Unit => VariantDef::Unit,
                        VariantKind::Tuple(tys) => {
                            VariantDef::Tuple(tys.iter().map(|t| a.resolve_type(t)).collect())
                        }
                        VariantKind::Struct(fields) => VariantDef::Struct(
                            fields
                                .iter()
                                .map(|f| (f.name.name.clone(), a.resolve_type(&f.ty)))
                                .collect(),
                        ),
                    };
                    (v.name.name.clone(), def)
                })
                .collect::<Vec<_>>()
        });
        if let Some(Symbol::Enum { variants: slot, .. }) = self.symbols.get_mut(&decl.name.name) {
            *slot = variants;
        }
    }

    fn fill_trait(&mut self, decl: &TraitDecl) {
        if !generic_names(&decl.generics).is_empty() {
            self.error_help(
                "NX0230",
                format!(
                    "generic traits are not supported yet (`trait {}<...>` )",
                    decl.name.name
                ),
                decl.name.span,
                "declare a non-generic trait; generic parameters belong on the implementing type or the bounded function",
            );
        }
        let saved_self = self.self_type.replace(Ty::Named {
            name: decl.name.name.clone(),
            args: Vec::new(),
        });
        let methods = self.with_generics(&decl.generics, |a| {
            decl.methods
                .iter()
                .map(|m| {
                    FnSig::plain(
                        m.name.name.clone(),
                        m.params
                            .iter()
                            .map(|p| (p.name.name.clone(), a.resolve_type(&p.ty), p.mutable))
                            .collect(),
                        m.return_type
                            .as_ref()
                            .map_or(Ty::Unit, |t| a.resolve_type(t)),
                        false,
                        Vec::new(),
                        m.name.span,
                    )
                })
                .collect::<Vec<_>>()
        });
        self.self_type = saved_self;
        let mut seen: Vec<String> = Vec::new();
        for method in &methods {
            if seen.contains(&method.name) {
                self.error(
                    "NX0203",
                    format!(
                        "duplicate method `{}` in trait `{}`",
                        method.name, decl.name.name
                    ),
                    method.span,
                );
            }
            seen.push(method.name.clone());
            // Trait methods dispatch on a receiver: the first
            // parameter must be `self: Self`, `self: &Self` or
            // `self: &mut Self`. Associated functions without a
            // receiver have no dispatch syntax yet.
            let self_ok = method.params.first().is_some_and(|(name, ty, _)| {
                name == "self"
                    && match ty {
                        Ty::Named { name, args } => name == &decl.name.name && args.is_empty(),
                        Ty::Reference { inner, .. } => matches!(
                            &**inner,
                            Ty::Named { name, args }
                                if name == &decl.name.name && args.is_empty()
                        ),
                        _ => false,
                    }
            });
            if !self_ok {
                self.error_help(
                    "NX0230",
                    format!(
                        "trait method `{}` must take `self: &Self` (or `self: Self` / `self: &mut Self`) as its first parameter",
                        method.name
                    ),
                    method.span,
                    "trait methods dispatch on a receiver value; associated functions are not supported yet",
                );
            }
        }
        // Keep the first of any duplicate so later checks see one
        // signature per name.
        let mut deduped: Vec<FnSig> = Vec::new();
        for method in methods {
            if !deduped.iter().any(|m| m.name == method.name) {
                deduped.push(method);
            }
        }
        let methods = deduped;
        if let Some(Symbol::Trait { methods: slot, .. }) = self.symbols.get_mut(&decl.name.name) {
            *slot = methods;
        }
    }

    fn collect_impl(&mut self, decl: &ImplDecl) {
        let self_ty = self.with_generics(&decl.generics, |a| a.resolve_type(&decl.self_type));
        let type_name = impl_type_name(&self_ty);
        if type_name.is_none() && !self_ty.contains_unknown() {
            self.error_help(
                "NX0230",
                format!("cannot implement methods for {self_ty}"),
                decl.self_type.span,
                "impls are supported for named types (struct/enum/Option/Result/Vector/Channel), String and scalar types (integers, floats, bool, char)",
            );
        }
        let trait_name = decl.trait_path.as_ref().map(|path| path.last().to_owned());
        if let Some(trait_path) = &decl.trait_path {
            match self.symbols.get(trait_path.last()) {
                Some(Symbol::Trait { .. } | Symbol::Import { .. }) => {}
                Some(_) => self.error(
                    "NX0202",
                    format!("`{}` is not a trait", trait_path.last()),
                    trait_path.span,
                ),
                None if trait_path.segments.len() == 1 => self.error(
                    "NX0202",
                    format!("undefined trait `{}`", trait_path.last()),
                    trait_path.span,
                ),
                None => {}
            }
            // Record the impl for bound satisfaction even when its
            // methods have errors, so one bad impl does not cascade
            // into unsatisfied-bound errors at every call site.
            let name = trait_path.last().to_owned();
            if self
                .trait_impls
                .iter()
                .any(|(t, ty, _, _)| t == &name && ty == &self_ty)
            {
                self.error_help(
                    "NX0230",
                    format!("duplicate implementation of trait `{name}` for {self_ty}"),
                    trait_path.span,
                    "each trait may be implemented only once for a type",
                );
            } else {
                self.trait_impls.push((
                    name,
                    self_ty.clone(),
                    generic_names(&decl.generics),
                    trait_path.span,
                ));
            }
        }
        let saved_self = self.self_type.replace(self_ty.clone());
        let mut sigs: Vec<FnSig> = Vec::new();
        for method in &decl.methods {
            if method.is_async {
                self.error_help(
                    "NX0217",
                    "async methods are not supported yet",
                    method.name.span,
                    "declare a free `async fn` taking the receiver as a parameter, or a plain method returning a task handle from `spawn`",
                );
            }
            let sig = self.fn_sig_with(method, &decl.generics);
            if let Some(name) = &type_name {
                let entry = self.methods.entry(name.clone()).or_default();
                if entry.iter().any(|m| m.name == sig.name) {
                    self.error_help(
                        "NX0203",
                        format!("duplicate method `{}` on `{name}`", sig.name),
                        sig.span,
                        "method names must be unique per type across inherent and trait impls; there is no qualified-call disambiguation yet",
                    );
                } else {
                    entry.push(sig.clone());
                }
            }
            sigs.push(sig);
        }
        self.self_type = saved_self;
        if let Some(trait_name) = &trait_name {
            self.validate_trait_impl(trait_name, &self_ty, decl, &sigs);
        }
    }

    /// Check an `impl Trait for Type` against the trait definition:
    /// every trait method implemented exactly once, no extra
    /// methods, and signatures matching after `Self` substitution.
    fn validate_trait_impl(
        &mut self,
        trait_name: &str,
        self_ty: &Ty,
        decl: &ImplDecl,
        sigs: &[FnSig],
    ) {
        let Some(Symbol::Trait { methods, .. }) = self.symbols.get(trait_name).cloned() else {
            return;
        };
        let mut substitutions: HashMap<String, Ty> = HashMap::new();
        substitutions.insert(trait_name.to_owned(), self_ty.clone());
        for trait_method in &methods {
            match sigs.iter().find(|sig| sig.name == trait_method.name) {
                None => {
                    self.error_help(
                        "NX0230",
                        format!(
                            "missing method `{}` in implementation of trait `{trait_name}` for {self_ty}",
                            trait_method.name
                        ),
                        decl.self_type.span,
                        format!(
                            "add `fn {}(...)` to the impl block; trait methods have no default bodies yet",
                            trait_method.name
                        ),
                    );
                }
                Some(sig) => {
                    let expected_params: Vec<Ty> = trait_method
                        .params
                        .iter()
                        .map(|(_, ty, _)| ty.substitute(&substitutions))
                        .collect();
                    let got_params: Vec<Ty> =
                        sig.params.iter().map(|(_, ty, _)| ty.clone()).collect();
                    let expected_ret = trait_method.ret.substitute(&substitutions);
                    let own_generics = sig
                        .generics
                        .iter()
                        .filter(|g| !generic_names(&decl.generics).contains(g))
                        .count();
                    if got_params != expected_params || sig.ret != expected_ret || own_generics > 0
                    {
                        self.error_help(
                            "NX0230",
                            format!(
                                "method `{}` does not match trait `{trait_name}`: expected ({}) -> {expected_ret}, found ({}) -> {}",
                                trait_method.name,
                                expected_params
                                    .iter()
                                    .map(Ty::to_string)
                                    .collect::<Vec<_>>()
                                    .join(", "),
                                got_params
                                    .iter()
                                    .map(Ty::to_string)
                                    .collect::<Vec<_>>()
                                    .join(", "),
                                sig.ret
                            ),
                            sig.span,
                            "the impl signature must match the trait signature with Self replaced by the implementing type",
                        );
                    }
                }
            }
        }
        for sig in sigs {
            if !methods.iter().any(|m| m.name == sig.name) {
                self.error_help(
                    "NX0230",
                    format!(
                        "method `{}` is not declared in trait `{trait_name}`",
                        sig.name
                    ),
                    sig.span,
                    "remove it from the trait impl, or move it to an inherent impl block",
                );
            }
        }
    }

    // -- type resolution ---------------------------------------------------

    fn resolve_type(&mut self, ty: &Type) -> Ty {
        let resolved = self.resolve_type_inner(ty);
        self.type_types
            .insert((ty.span.start, ty.span.end), resolved.clone());
        resolved
    }

    fn resolve_type_inner(&mut self, ty: &Type) -> Ty {
        match &ty.kind {
            TypeKind::Unit => Ty::Unit,
            TypeKind::Tuple(items) => {
                if items.is_empty() {
                    Ty::Unit
                } else {
                    Ty::Tuple(items.iter().map(|t| self.resolve_type(t)).collect())
                }
            }
            TypeKind::Reference { mutable, inner, .. } => Ty::Reference {
                mutable: *mutable,
                inner: Box::new(self.resolve_type(inner)),
            },
            TypeKind::Array { element, len } => Ty::Array {
                element: Box::new(self.resolve_type(element)),
                len: parse_int_literal(len).and_then(|v| u64::try_from(v).ok()),
            },
            TypeKind::Named { path, args } => self.resolve_named_type(path, args, ty.span),
            TypeKind::Pointer { mutable, inner } => Ty::Pointer {
                mutable: *mutable,
                inner: Box::new(self.resolve_type(inner)),
            },
            TypeKind::FnPointer {
                extern_c,
                params,
                ret,
            } => Ty::FnPointer {
                extern_c: *extern_c,
                params: params.iter().map(|t| self.resolve_type(t)).collect(),
                ret: Box::new(self.resolve_type(ret)),
            },
            TypeKind::Dyn { trait_path } => {
                let name = trait_path.last().to_owned();
                match self.symbols.get(&name) {
                    Some(Symbol::Trait { .. }) => {
                        if self.traits_filled {
                            self.validate_object_safety(&name, ty.span);
                        } else {
                            self.dyn_uses.push((name.clone(), ty.span));
                        }
                        Ty::Dyn(name)
                    }
                    Some(Symbol::Import { .. }) => Ty::Dyn(name),
                    Some(_) => {
                        self.error(
                            "NX0202",
                            format!("`{name}` is not a trait, so `dyn {name}` is invalid"),
                            trait_path.span,
                        );
                        Ty::Unknown
                    }
                    None if trait_path.segments.len() > 1 => Ty::Dyn(name),
                    None => {
                        self.undefined_type_error(&name, trait_path.span);
                        Ty::Unknown
                    }
                }
            }
        }
    }

    fn resolve_named_type(&mut self, path: &Path, args: &[Type], span: Span) -> Ty {
        let name = path.last();
        let resolved_args: Vec<Ty> = args.iter().map(|a| self.resolve_type(a)).collect();
        if let Some(int) = IntTy::from_name(name) {
            return Ty::Int(int);
        }
        if let Some(float) = FloatTy::from_name(name) {
            return Ty::Float(float);
        }
        match name {
            "bool" => return Ty::Bool,
            "char" => return Ty::Char,
            "String" => return Ty::Str,
            "Unit" => return Ty::Unit,
            "Self" => {
                return self.self_type.clone().unwrap_or_else(|| {
                    self.error("NX0202", "`Self` used outside a trait or impl", span);
                    Ty::Unknown
                });
            }
            "Future" => {
                // Lazy future type, produced by `lazy worker(args)`
                // and collected with `await` (which starts it) or
                // `.spawn()` (which starts it eagerly as a task).
                self.check_generic_arity(name, 1, resolved_args.len(), span);
                return Ty::Named {
                    name: name.to_owned(),
                    args: pad_args(resolved_args, 1),
                };
            }
            "Box" if matches!(resolved_args.first(), Some(Ty::Dyn(_))) => {
                // `Box<dyn Trait>`: owned trait object. Only the
                // `dyn` form is builtin; `Box<T>` for other `T`
                // still resolves to a user struct named `Box`.
                self.check_generic_arity(name, 1, resolved_args.len(), span);
                return Ty::Named {
                    name: name.to_owned(),
                    args: pad_args(resolved_args, 1),
                };
            }
            "Option" | "Vector" | "Channel" => {
                self.check_generic_arity(name, 1, resolved_args.len(), span);
                return Ty::Named {
                    name: name.to_owned(),
                    args: pad_args(resolved_args, 1),
                };
            }
            "Result" => {
                self.check_generic_arity(name, 2, resolved_args.len(), span);
                return Ty::Named {
                    name: name.to_owned(),
                    args: pad_args(resolved_args, 2),
                };
            }
            "Task" => {
                // Writable handle type, e.g. `Vector<Task<i64>>` in
                // a task group; `spawn` produces the same type.
                self.check_generic_arity(name, 1, resolved_args.len(), span);
                return Ty::TaskHandle(Box::new(
                    resolved_args.into_iter().next().unwrap_or(Ty::Unknown),
                ));
            }
            "Range" | "RangeInclusive" => {
                self.check_generic_arity(name, 1, resolved_args.len(), span);
                return Ty::Range {
                    element: Box::new(resolved_args.into_iter().next().unwrap_or(Ty::Unknown)),
                    inclusive: name == "RangeInclusive",
                };
            }
            "Array" => {
                // `Array<T, N>`: the length argument is not a type in the
                // AST, so only the element type is kept.
                let element = resolved_args.into_iter().next().unwrap_or(Ty::Unknown);
                return Ty::Array {
                    element: Box::new(element),
                    len: None,
                };
            }
            _ => {}
        }
        if self.generic_params.iter().any(|g| g == name) && path.segments.len() == 1 {
            return Ty::Named {
                name: name.to_owned(),
                args: resolved_args,
            };
        }
        match self.symbols.get(name) {
            Some(Symbol::Struct { generics, .. } | Symbol::Enum { generics, .. }) => {
                let expected = generics.len();
                self.check_generic_arity(name, expected, resolved_args.len(), span);
                Ty::Named {
                    name: name.to_owned(),
                    args: pad_args(resolved_args, expected),
                }
            }
            Some(Symbol::Import { .. }) => Ty::Unknown,
            Some(_) => {
                self.error("NX0202", format!("`{name}` is not a type"), span);
                Ty::Unknown
            }
            None => {
                if path.segments.len() > 1 {
                    // External module type; checked when modules land.
                    Ty::Unknown
                } else {
                    self.undefined_type_error(name, span);
                    Ty::Unknown
                }
            }
        }
    }

    fn undefined_type_error(&mut self, name: &str, span: Span) {
        let mut candidates: Vec<String> = self
            .symbols
            .keys()
            .cloned()
            .chain(self.generic_params.iter().cloned())
            .collect();
        candidates.extend(
            [
                "i64",
                "i32",
                "f64",
                "bool",
                "char",
                "String",
                "Option",
                "Result",
                "Vector",
                "Range",
                "RangeInclusive",
            ]
            .iter()
            .map(|s| (*s).to_owned()),
        );
        self.error_suggest(
            "NX0202",
            format!("undefined type `{name}`"),
            span,
            name,
            candidates.iter().map(String::as_str),
            "check the spelling, or declare the type in this module",
        );
    }

    fn check_generic_arity(&mut self, name: &str, expected: usize, got: usize, span: Span) {
        if expected != got {
            self.error(
                "NX0224",
                format!("`{name}` expects {expected} generic argument(s), got {got}"),
                span,
            );
        }
    }
}

fn is_repr_c(attributes: &[Attribute]) -> bool {
    attributes.iter().any(|a| {
        a.name.name == "repr"
            && a.args
                .iter()
                .any(|arg| matches!(arg, AttrArg::Ident(id) if id.name == "C"))
    })
}

fn generic_names(generics: &[nexa_parser::ast::GenericParam]) -> Vec<String> {
    generics
        .iter()
        .filter_map(|g| match &g.kind {
            GenericKind::Type { name, .. } => Some(name.name.clone()),
            GenericKind::Lifetime(_) => None,
        })
        .collect()
}

/// A trait method signature with `Self` (stored as the trait name)
/// replaced by the receiver type, for checking a bounded generic
/// method call.
fn substitute_self(sig: &FnSig, trait_name: &str, receiver_ty: &Ty) -> FnSig {
    let mut substitutions: HashMap<String, Ty> = HashMap::new();
    substitutions.insert(trait_name.to_owned(), receiver_ty.clone());
    let mut out = sig.clone();
    out.params = sig
        .params
        .iter()
        .map(|(name, ty, mutable)| (name.clone(), ty.substitute(&substitutions), *mutable))
        .collect();
    out.ret = sig.ret.substitute(&substitutions);
    out.generics = Vec::new();
    out.bounds = Vec::new();
    out
}

/// Method-table key for an impl/receiver type: the named type, or
/// the scalar type name for `String`/integers/floats/`bool`/`char`
/// (so `impl Area for i64` and `value.area()` agree). `None` for
/// types that cannot have impls (tuples, arrays, references, ...).
fn impl_type_name(ty: &Ty) -> Option<String> {
    match ty {
        Ty::Named { name, .. } => Some(name.clone()),
        Ty::Str => Some("String".to_owned()),
        Ty::Int(int) => Some(int.name().to_owned()),
        Ty::Float(float) => Some(float.name().to_owned()),
        Ty::Bool => Some("bool".to_owned()),
        Ty::Char => Some("char".to_owned()),
        _ => None,
    }
}

/// Bounds declared on generic parameters: `Ord`/`Eq` are builtin,
/// every other name is a user trait bound (validated once by
/// `validate_bounds`).
fn parse_bounds(generics: &[nexa_parser::ast::GenericParam]) -> Vec<(String, Vec<Bound>)> {
    generics
        .iter()
        .filter_map(|g| match &g.kind {
            GenericKind::Type { name, bounds } => Some((
                name.name.clone(),
                bounds
                    .iter()
                    .map(|b| match b.last() {
                        "Ord" => Bound::Ord,
                        "Eq" => Bound::Eq,
                        trait_name => Bound::Trait(trait_name.to_owned()),
                    })
                    .collect(),
            )),
            GenericKind::Lifetime(_) => None,
        })
        .collect()
}

fn pad_args(mut args: Vec<Ty>, expected: usize) -> Vec<Ty> {
    args.truncate(expected);
    while args.len() < expected {
        args.push(Ty::Unknown);
    }
    args
}

/// Parse an integer literal's magnitude, ignoring suffix and underscores.
/// Returns `None` on malformed or overflowing (> u128) input.
fn parse_int_literal(raw: &str) -> Option<u128> {
    let (digits, _suffix) = split_numeric_suffix(raw);
    let digits = digits.replace('_', "");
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

/// Split `42i64` into (`42`, Some(`i64`)); also handles `0xFFu8`, `1.5f32`.
fn split_numeric_suffix(raw: &str) -> (&str, Option<&str>) {
    const SUFFIXES: [&str; 14] = [
        "i128", "u128", "isize", "usize", "i16", "i32", "i64", "u16", "u32", "u64", "f32", "f64",
        "i8", "u8",
    ];
    for suffix in SUFFIXES {
        if let Some(body) = raw.strip_suffix(suffix) {
            // The body must end in a digit so identifiers like `x_i64`
            // (never a literal) are not mis-split, and hex digits are
            // not mistaken for suffixes (`0x1f32` is a hex value: its
            // body `0x1` ends in a digit but the suffix reading is
            // ambiguous; the lexer keeps the raw text, and NEXA treats
            // a trailing type name as a suffix only after a decimal
            // point/exponent or a non-hex body).
            if body.chars().last().is_some_and(|c| c.is_ascii_digit())
                && !(body.starts_with("0x") || body.starts_with("0X"))
            {
                return (body, Some(suffix));
            }
            if (body.starts_with("0x") || body.starts_with("0X"))
                && suffix.starts_with(['i', 'u'])
                && body[2..].chars().all(|c| c.is_ascii_hexdigit() || c == '_')
                && body.len() > 2
            {
                // Hex with integer suffix, e.g. `0xFFu8`. Ambiguous with
                // hex digits only for suffixes made of hex letters,
                // which none of i8/u8/i16... are (they contain i/u).
                return (body, Some(suffix));
            }
        }
    }
    (raw, None)
}

// ---------------------------------------------------------------------------
// Pass 2: check bodies
// ---------------------------------------------------------------------------

impl Analyzer {
    fn check_items(&mut self, program: &Program) {
        self.check_const_cycles(program);
        for item in &program.items {
            match &item.kind {
                ItemKind::Fn(decl) => {
                    if decl.name.name == "main" {
                        self.check_main(decl);
                    }
                    self.check_fn(decl, None, &[]);
                }
                ItemKind::Impl(decl) => {
                    let self_ty =
                        self.with_generics(&decl.generics, |a| a.resolve_type(&decl.self_type));
                    for method in &decl.methods {
                        self.check_fn(method, Some(self_ty.clone()), &decl.generics);
                    }
                }
                ItemKind::Const(decl) => self.check_const(decl),
                ItemKind::Resource(decl) => self.check_resource(decl),
                ItemKind::Struct(_)
                | ItemKind::Enum(_)
                | ItemKind::Trait(_)
                | ItemKind::Use(_)
                | ItemKind::ExternBlock(_) => {}
            }
        }
    }

    /// `const A: i64 = B; const B: i64 = A;` is a cycle: diagnose it
    /// here (`NX0216`) instead of letting each backend hit its
    /// constant-evaluation depth limit with a backend error.
    #[allow(clippy::items_after_statements)]
    fn check_const_cycles(&mut self, program: &Program) {
        fn refs(expr: &Expr, out: &mut Vec<String>) {
            match &expr.kind {
                ExprKind::Path(path) if path.segments.len() == 1 => {
                    out.push(path.last().to_owned());
                }
                ExprKind::Unary { operand, .. } => refs(operand, out),
                ExprKind::Binary { lhs, rhs, .. } => {
                    refs(lhs, out);
                    refs(rhs, out);
                }
                ExprKind::Array(items) => {
                    for item in items {
                        refs(item, out);
                    }
                }
                ExprKind::Block(block) => {
                    if let Some(tail) = &block.tail {
                        refs(tail, out);
                    }
                }
                _ => {}
            }
        }
        let consts: HashMap<String, (Vec<String>, Span)> = program
            .items
            .iter()
            .filter_map(|item| match &item.kind {
                ItemKind::Const(decl) => {
                    let mut names = Vec::new();
                    refs(&decl.value, &mut names);
                    Some((decl.name.name.clone(), (names, decl.value.span)))
                }
                _ => None,
            })
            .collect();
        // DFS from each const; report a cycle once, at the const
        // whose initializer closes it.
        fn visit(
            name: &str,
            consts: &HashMap<String, (Vec<String>, Span)>,
            stack: &mut Vec<String>,
            done: &mut Vec<String>,
        ) -> Option<(String, Vec<String>)> {
            if done.iter().any(|n| n == name) {
                return None;
            }
            if stack.iter().any(|n| n == name) {
                let mut cycle = stack.clone();
                cycle.push(name.to_owned());
                return Some((name.to_owned(), cycle));
            }
            let (deps, _) = consts.get(name)?;
            stack.push(name.to_owned());
            for dep in deps {
                if consts.contains_key(dep) {
                    if let Some(found) = visit(dep, consts, stack, done) {
                        return Some(found);
                    }
                }
            }
            stack.pop();
            done.push(name.to_owned());
            None
        }
        let mut done: Vec<String> = Vec::new();
        let mut names: Vec<&String> = consts.keys().collect();
        names.sort();
        for name in names {
            let mut stack = Vec::new();
            if let Some((at, cycle)) = visit(name, &consts, &mut stack, &mut done) {
                let span = consts.get(&at).map_or(Span::new(0, 0), |(_, span)| *span);
                self.error_help(
                    "NX0216",
                    format!(
                        "const initializer cycle: {}",
                        cycle
                            .iter()
                            .map(|n| format!("`{n}`"))
                            .collect::<Vec<_>>()
                            .join(" -> ")
                    ),
                    span,
                    "break the cycle by giving one of these consts a literal initializer",
                );
                // Mark the whole cycle done so it is reported once.
                done.extend(cycle);
            }
        }
    }

    fn check_main(&mut self, decl: &FnDecl) {
        let ret_ok = decl.return_type.as_ref().is_some_and(
            |t| matches!(&t.kind, TypeKind::Named { path, .. } if path.last() == "i32"),
        );
        if decl.is_task
            || decl.is_async
            || !decl.params.is_empty()
            || !ret_ok
            || !decl.generics.is_empty()
        {
            self.error_help(
                "NX0219",
                "`main` must be declared as `fn main() -> i32`",
                decl.name.span,
                "the entry point takes no parameters and returns the exit code as i32",
            );
        }
    }

    fn check_const(&mut self, decl: &ConstDecl) {
        let declared = self.resolve_type(&decl.ty);
        if !self.is_const_expr(&decl.value) {
            self.error_help(
                "NX0216",
                format!(
                    "initializer of const `{}` is not a constant expression",
                    decl.name.name
                ),
                decl.value.span,
                "const initializers may only use literals, other consts and arithmetic on them",
            );
        }
        self.scopes.push(HashMap::new());
        let got = self.check_expr(&decl.value, Some(&declared));
        self.scopes.pop();
        if !got.compatible_with(&declared) {
            self.error(
                "NX0204",
                format!(
                    "const `{}` is declared as {declared} but initialized with {got}",
                    decl.name.name
                ),
                decl.value.span,
            );
        }
    }

    fn is_const_expr(&self, expr: &Expr) -> bool {
        match &expr.kind {
            ExprKind::IntLiteral(_)
            | ExprKind::FloatLiteral(_)
            | ExprKind::StringLiteral(_)
            | ExprKind::CharLiteral(_)
            | ExprKind::BoolLiteral(_)
            | ExprKind::UnitLiteral => true,
            ExprKind::Path(path) => {
                path.segments.len() == 1
                    && matches!(self.symbols.get(path.last()), Some(Symbol::Const { .. }))
            }
            ExprKind::Unary { operand, .. } => self.is_const_expr(operand),
            ExprKind::Binary { lhs, rhs, .. } => self.is_const_expr(lhs) && self.is_const_expr(rhs),
            ExprKind::Array(items) => items.iter().all(|i| self.is_const_expr(i)),
            // An f-string with no embedded expression is a plain
            // string constant; embedded values are runtime formatting.
            ExprKind::InterpolatedString(parts) => {
                parts.iter().all(|part| matches!(part, InterpPart::Text(_)))
            }
            ExprKind::Block(block) => {
                block.statements.is_empty()
                    && block.tail.as_ref().is_some_and(|t| self.is_const_expr(t))
            }
            _ => false,
        }
    }

    fn check_resource(&mut self, decl: &ResourceDecl) {
        let mut seen: Vec<String> = Vec::new();
        for entry in &decl.entries {
            let key = entry.key.name.as_str();
            let valid_units: &[&str] = match key {
                "memory" => &["B", "KiB", "MiB", "GiB"],
                // `cpu: N cores` declares wanted parallelism;
                // `cpu: N instructions` is a per-task VM
                // instruction budget (enforced, NX0701). The two
                // forms may coexist in one block.
                "cpu" => &["cores", "instructions"],
                "timeout" => &["milliseconds", "seconds", "minutes"],
                _ => {
                    self.error_help(
                        "NX0218",
                        format!("unknown resource key `{key}`"),
                        entry.key.span,
                        "valid keys are `memory`, `cpu` and `timeout`",
                    );
                    continue;
                }
            };
            // `cpu` has two independent slots (cores vs the
            // instruction budget); every other key is one slot.
            let slot = if key == "cpu" && entry.unit.name == "instructions" {
                "cpu instructions".to_owned()
            } else {
                entry.key.name.clone()
            };
            if seen.contains(&slot) {
                self.error(
                    "NX0218",
                    format!("duplicate resource key `{key}`"),
                    entry.key.span,
                );
            }
            seen.push(slot);
            if !valid_units.contains(&entry.unit.name.as_str()) {
                self.error_help(
                    "NX0218",
                    format!("invalid unit `{}` for resource `{key}`", entry.unit.name),
                    entry.unit.span,
                    format!("valid units: {}", valid_units.join(", ")),
                );
            }
            match parse_int_literal(&entry.value) {
                Some(0) | None => self.error(
                    "NX0218",
                    format!("resource `{key}` must be a positive amount"),
                    entry.span,
                ),
                Some(_) => {}
            }
        }
    }

    fn check_fn(
        &mut self,
        decl: &FnDecl,
        self_ty: Option<Ty>,
        extra_generics: &[nexa_parser::ast::GenericParam],
    ) {
        let saved_self = std::mem::replace(&mut self.self_type, self_ty);
        let sig = self.fn_sig_with(decl, extra_generics);
        let all_generics: Vec<nexa_parser::ast::GenericParam> = extra_generics
            .iter()
            .chain(decl.generics.iter())
            .cloned()
            .collect();
        let saved_return = self.current_return.replace(sig.ret.clone());
        let saved_loop = std::mem::replace(&mut self.loop_depth, 0);
        self.with_generics(&all_generics, |a| {
            a.scopes.push(HashMap::new());
            for (param, (_, ty, _)) in decl.params.iter().zip(sig.params.iter()) {
                a.bind(param, ty.clone());
            }
            let body_ty = a.check_block(&decl.body, Some(&sig.ret));
            if sig.ret != Ty::Unit
                && decl.body.tail.is_none()
                && !block_definitely_returns(&decl.body)
            {
                a.error_help(
                    "NX0211",
                    format!(
                        "function `{}` declares return type {} but may finish without returning a value",
                        decl.name.name, sig.ret
                    ),
                    decl.name.span,
                    "add a `return` statement or a final expression of the return type",
                );
            } else if decl.body.tail.is_some() && !body_ty.compatible_with(&sig.ret) {
                a.error(
                    "NX0211",
                    format!(
                        "function `{}` declares return type {} but its final expression has type {body_ty}",
                        decl.name.name, sig.ret
                    ),
                    decl.body.tail.as_ref().map_or(decl.body.span, |t| t.span),
                );
            }
            a.scopes.pop();
        });
        self.current_return = saved_return;
        self.loop_depth = saved_loop;
        self.self_type = saved_self;
    }

    fn bind(&mut self, param: &Param, ty: Ty) {
        if let Some(scope) = self.scopes.last_mut() {
            scope.insert(
                param.name.name.clone(),
                Binding {
                    ty,
                    mutable: param.mutable,
                },
            );
        }
    }

    fn lookup(&self, name: &str) -> Option<Binding> {
        self.scopes
            .iter()
            .rev()
            .find_map(|scope| scope.get(name).cloned())
    }

    fn validate_bounds(&mut self, generics: &[nexa_parser::ast::GenericParam]) {
        for generic in generics {
            if let GenericKind::Type { name, bounds } = &generic.kind {
                for bound in bounds {
                    if matches!(bound.last(), "Ord" | "Eq") {
                        continue;
                    }
                    match self.symbols.get(bound.last()) {
                        Some(Symbol::Trait { .. } | Symbol::Import { .. }) => {}
                        Some(symbol) => {
                            let kind = symbol.kind();
                            self.error_help(
                                "NX0229",
                                format!(
                                    "bound `{}` on generic parameter `{}` is not a trait (it is a {kind})",
                                    bound.last(),
                                    name.name
                                ),
                                bound.span,
                                "bounds are the builtin `Ord`/`Eq` or a user-defined trait",
                            );
                        }
                        None => {
                            let candidates: Vec<String> = self
                                .symbols
                                .iter()
                                .filter_map(|(n, sym)| {
                                    matches!(sym, Symbol::Trait { .. }).then_some(n.clone())
                                })
                                .collect();
                            self.error_suggest(
                                "NX0229",
                                format!(
                                    "unknown bound `{}` on generic parameter `{}`",
                                    bound.last(),
                                    name.name
                                ),
                                bound.span,
                                bound.last(),
                                candidates.iter().map(String::as_str),
                                "bounds are the builtin `Ord` (ordering and equality) and `Eq` (equality), or a user-defined trait declared with `trait Name { ... }`",
                            );
                        }
                    }
                }
            }
        }
    }

    /// Whether `ty` satisfies a bound. A generic parameter satisfies
    /// it only when the parameter itself declares the bound (`Ord`
    /// also satisfies `Eq`); a concrete type satisfies a trait bound
    /// when an `impl Trait for Type` exists (a generic impl such as
    /// `impl<T> Area for Box<T>` covers every instantiation).
    fn bound_satisfied(&self, ty: &Ty, bound: &Bound) -> bool {
        if ty.contains_unknown() {
            return true;
        }
        if let Ty::Named { name, args } = ty {
            if args.is_empty() && self.generic_params.iter().any(|g| g == name) {
                return self.generic_bounds.iter().any(|(param, bounds)| {
                    param == name
                        && bounds
                            .iter()
                            .any(|b| b == bound || (*b == Bound::Ord && *bound == Bound::Eq))
                });
            }
        }
        match bound {
            Bound::Ord => ty.is_orderable(),
            Bound::Eq => ty.is_equatable() && !contains_closure_ty(ty) && !ty.contains_dyn(),
            Bound::Trait(trait_name) => {
                // An imported trait in a single-file check: its impls
                // live in the merged program the driver builds.
                if matches!(self.symbols.get(trait_name), Some(Symbol::Import { .. })) {
                    return true;
                }
                self.trait_impls.iter().any(|(name, impl_ty, generics, _)| {
                    if name != trait_name {
                        return false;
                    }
                    if impl_ty == ty {
                        return true;
                    }
                    if generics.is_empty() {
                        return false;
                    }
                    let mut substitutions: HashMap<String, Ty> = HashMap::new();
                    infer_generics(impl_ty, ty, generics, &mut substitutions);
                    impl_ty.substitute(&substitutions) == *ty
                })
            }
        }
    }

    fn check_bound_instantiations(
        &mut self,
        bounds: &[(String, Vec<Bound>)],
        substitutions: &HashMap<String, Ty>,
        span: Span,
    ) {
        for (param, param_bounds) in bounds {
            if let Some(ty) = substitutions.get(param) {
                for bound in param_bounds {
                    if !self.bound_satisfied(ty, bound) {
                        let (param, ty, bound) = (param.clone(), ty.clone(), bound.clone());
                        self.error_help(
                            "NX0229",
                            format!(
                                "type {ty} does not satisfy the bound `{param}: {}`",
                                bound.name()
                            ),
                            span,
                            match &bound {
                                Bound::Ord => {
                                    "Ord types are integers, floats, char, String and raw pointers"
                                        .to_owned()
                                }
                                Bound::Eq => {
                                    "Eq types are all types except closures, channels, ranges and task handles"
                                        .to_owned()
                                }
                                Bound::Trait(trait_name) => format!(
                                    "implement the trait with `impl {trait_name} for {ty} {{ ... }}`"
                                ),
                            },
                        );
                    }
                }
            }
        }
    }

    /// A named type that is neither a declared type nor a generic
    /// parameter of the enclosing item: at a generic call site this is
    /// the callee's type variable, which the argument itself must
    /// determine (e.g. `U` in `map<T, U>(&Vector<T>, fn(&T) -> U)`).
    fn is_inference_var(&self, ty: &Ty) -> bool {
        match ty {
            Ty::Named { name, args } => {
                args.is_empty()
                    && !self.generic_params.iter().any(|g| g == name)
                    && !self.symbols.contains_key(name)
            }
            _ => false,
        }
    }

    fn contains_inference_var(&self, ty: &Ty) -> bool {
        if self.is_inference_var(ty) {
            return true;
        }
        match ty {
            Ty::Named { args, .. } => args.iter().any(|a| self.contains_inference_var(a)),
            Ty::Reference { inner, .. }
            | Ty::Pointer { inner, .. }
            | Ty::Array { element: inner, .. }
            | Ty::Range { element: inner, .. }
            | Ty::TaskHandle(inner) => self.contains_inference_var(inner),
            Ty::Tuple(items) => items.iter().any(|t| self.contains_inference_var(t)),
            Ty::Fn { params, ret, .. } | Ty::FnPointer { params, ret, .. } => {
                params.iter().any(|t| self.contains_inference_var(t))
                    || self.contains_inference_var(ret)
            }
            _ => false,
        }
    }

    fn is_generic_param(&self, ty: &Ty) -> bool {
        matches!(ty, Ty::Named { name, args } if args.is_empty()
            && self.generic_params.iter().any(|g| g == name))
    }

    fn lookup_with_depth(&self, name: &str) -> Option<(Binding, usize)> {
        self.scopes
            .iter()
            .enumerate()
            .rev()
            .find_map(|(depth, scope)| scope.get(name).cloned().map(|b| (b, depth)))
    }

    /// Record a use of an outer binding as a capture of every
    /// enclosing closure it crosses.
    fn record_capture(&mut self, name: &str, binding: &Binding, depth: usize) {
        for context in &mut self.closure_contexts {
            if depth < context.base_depth && !context.captures.iter().any(|c| c.name == name) {
                context.captures.push(CaptureInfo {
                    name: name.to_owned(),
                    ty: binding.ty.clone(),
                    mutable: binding.mutable,
                });
            }
        }
    }

    /// Check a block; returns the tail expression type or `Unit`.
    /// `expected` is propagated to the tail expression for literal
    /// adoption and match/if arm checking.
    fn check_block(&mut self, block: &Block, expected: Option<&Ty>) -> Ty {
        self.scopes.push(HashMap::new());
        for stmt in &block.statements {
            self.check_stmt(stmt);
        }
        let ty = match &block.tail {
            Some(tail) => self.check_expr(tail, expected),
            None => Ty::Unit,
        };
        self.scopes.pop();
        ty
    }

    #[allow(clippy::too_many_lines)]
    fn check_stmt(&mut self, stmt: &Stmt) {
        match &stmt.kind {
            StmtKind::Let {
                mutable,
                name,
                ty,
                value,
            } => {
                let annotation = ty.as_ref().map(|t| self.resolve_type(t));
                // Recursive closure: `let fib: fn(i64) -> i64 = |n| ... fib ...;`
                // (or a fully annotated closure) pre-binds the name so
                // the body can capture itself from its environment.
                let recursive_ty = match (&value.kind, &annotation) {
                    (
                        ExprKind::Closure(_),
                        Some(Ty::FnPointer {
                            extern_c: false, ..
                        }),
                    ) => annotation.clone(),
                    (ExprKind::Closure(closure), None)
                        if closure.params.iter().all(|p| p.ty.is_some())
                            && closure.return_type.is_some() =>
                    {
                        let params = closure
                            .params
                            .iter()
                            .map(|p| self.resolve_type(p.ty.as_ref().unwrap()))
                            .collect();
                        let ret = self.resolve_type(closure.return_type.as_ref().unwrap());
                        Some(Ty::FnPointer {
                            extern_c: false,
                            params,
                            ret: Box::new(ret),
                        })
                    }
                    _ => None,
                };
                let prebound = if let Some(rec_ty) = &recursive_ty {
                    if *mutable {
                        self.error_help(
                            "NX0228",
                            "a recursive closure binding must be immutable",
                            name.span,
                            "use `let`, not `var`: reassigning the binding would leave the closure environment pointing at the old closure",
                        );
                    }
                    if let Some(scope) = self.scopes.last_mut() {
                        scope.insert(
                            name.name.clone(),
                            Binding {
                                ty: rec_ty.clone(),
                                mutable: false,
                            },
                        );
                    }
                    let saved = self.recursive_closure_name.replace(name.name.clone());
                    let got = self.check_expr(value, Some(rec_ty));
                    self.recursive_closure_name = saved;
                    Some(got)
                } else {
                    None
                };
                let got = match prebound {
                    Some(got) => got,
                    None => self.check_expr(value, annotation.as_ref()),
                };
                if let Some(expected) = &annotation {
                    if !got.compatible_with(expected) {
                        self.error(
                            "NX0204",
                            format!(
                                "binding `{}` is declared as {expected} but initialized with {got}",
                                name.name
                            ),
                            value.span,
                        );
                    }
                }
                let bound_ty = annotation.unwrap_or(got);
                if let Some(scope) = self.scopes.last_mut() {
                    scope.insert(
                        name.name.clone(),
                        Binding {
                            ty: bound_ty,
                            mutable: *mutable,
                        },
                    );
                }
            }
            StmtKind::Return(value) => {
                let expected = self.current_return.clone().unwrap_or(Ty::Unit);
                if let Some(expr) = value {
                    let got = self.check_expr(expr, Some(&expected));
                    if let Some(context) = self.closure_contexts.last_mut() {
                        context.returns.push((expr.span, got.clone()));
                    }
                    if expected == Ty::Unit {
                        self.error_help(
                            "NX0211",
                            "cannot return a value from a function returning Unit",
                            expr.span,
                            "remove the value, or declare a return type",
                        );
                    } else if !got.compatible_with(&expected) {
                        self.error(
                            "NX0211",
                            format!("return type mismatch: expected {expected}, found {got}"),
                            expr.span,
                        );
                    }
                } else {
                    if let Some(context) = self.closure_contexts.last_mut() {
                        context.returns.push((stmt.span, Ty::Unit));
                    }
                    if expected != Ty::Unit && !expected.is_unknown() {
                        self.error(
                            "NX0211",
                            format!("missing return value: function must return {expected}"),
                            stmt.span,
                        );
                    }
                }
            }
            StmtKind::Break | StmtKind::Continue => {
                if self.loop_depth == 0 {
                    let kw = if matches!(stmt.kind, StmtKind::Break) {
                        "break"
                    } else {
                        "continue"
                    };
                    self.error(
                        "NX0210",
                        format!("`{kw}` used outside of a loop"),
                        stmt.span,
                    );
                }
            }
            StmtKind::Expr(expr) => {
                self.check_expr(expr, None);
            }
        }
    }
}

fn block_definitely_returns(block: &Block) -> bool {
    block
        .tail
        .as_ref()
        .is_some_and(|t| expr_definitely_returns(t))
        || block.statements.iter().any(|s| match &s.kind {
            StmtKind::Return(_) => true,
            StmtKind::Expr(e) => expr_definitely_returns(e),
            _ => false,
        })
}

fn expr_definitely_returns(expr: &Expr) -> bool {
    match &expr.kind {
        ExprKind::If {
            then_block,
            else_block: Some(else_expr),
            ..
        } => block_definitely_returns(then_block) && expr_definitely_returns(else_expr),
        ExprKind::Block(block) | ExprKind::Unsafe(block) => block_definitely_returns(block),
        ExprKind::Match { arms, .. } => {
            !arms.is_empty()
                && arms.iter().all(|arm| arm.guard.is_none())
                && arms.iter().all(|arm| match &arm.body {
                    MatchBody::Expr(e) => expr_definitely_returns(e),
                    MatchBody::Block(b) => block_definitely_returns(b),
                })
        }
        _ => false,
    }
}

// ---------------------------------------------------------------------------
// Expressions
// ---------------------------------------------------------------------------

impl Analyzer {
    /// Check an expression, returning its type. `expected` enables
    /// literal adoption and constructor inference; it never causes an
    /// error by itself (callers compare).
    fn check_expr(&mut self, expr: &Expr, expected: Option<&Ty>) -> Ty {
        let ty = self.check_expr_inner(expr, expected);
        let ty = match expected {
            Some(expected) => self.maybe_dyn_coerce(expr, ty, expected),
            None => ty,
        };
        self.expr_types
            .insert((expr.span.start, expr.span.end), ty.clone());
        ty
    }

    /// `&Concrete` where `&dyn Trait` is expected (and the `&mut`
    /// forms): validate the impl and record the coercion for HIR.
    /// Same-type and `&mut dyn` -> `&dyn` reborrows are recorded too
    /// (the latter is a fat-pointer copy in the backends).
    #[allow(clippy::too_many_lines)]
    fn maybe_dyn_coerce(&mut self, expr: &Expr, got: Ty, expected: &Ty) -> Ty {
        if got.contains_unknown() {
            return got;
        }
        // `Concrete` where `Box<dyn Trait>` is expected: the value
        // moves into a heap allocation owned by the box.
        if let Some(trait_name) = expected.box_dyn_trait() {
            let trait_name = trait_name.to_owned();
            if got.box_dyn_trait() == Some(trait_name.as_str()) {
                return expected.clone();
            }
            if got.is_box_dyn() || got.contains_dyn() {
                return got;
            }
            if matches!(got, Ty::Reference { .. }) {
                self.error_help(
                    "NX0231",
                    format!("cannot build Box<dyn {trait_name}> from a borrowed {got}"),
                    expr.span,
                    "a box owns its value: pass the value itself, not a reference to it",
                );
                return expected.clone();
            }
            if !self.bound_satisfied(&got, &Bound::Trait(trait_name.clone())) {
                self.error_help(
                    "NX0229",
                    format!(
                        "type {got} does not implement trait `{trait_name}`, so it cannot be used as Box<dyn {trait_name}>"
                    ),
                    expr.span,
                    format!("add `impl {trait_name} for {got} {{ ... }}`"),
                );
                return expected.clone();
            }
            self.dyn_coercions.insert(
                (expr.span.start, expr.span.end),
                DynCoercionInfo {
                    trait_name,
                    concrete_ty: got,
                    mutable: true,
                    kind: DynCoercionKind::OwnedBox,
                },
            );
            return expected.clone();
        }
        let Ty::Reference {
            mutable: want_mut,
            inner: want_inner,
        } = expected
        else {
            return got;
        };
        let Ty::Dyn(trait_name) = &**want_inner else {
            return got;
        };
        // An owned box where a borrowed trait object is expected:
        // point at the explicit borrow instead of a bare mismatch.
        if got.box_dyn_trait() == Some(trait_name.as_str()) {
            self.error_help(
                "NX0231",
                format!("cannot use Box<dyn {trait_name}> where &dyn {trait_name} is expected"),
                expr.span,
                "borrow the box: `&boxed` (or `&mut boxed` for &mut dyn)",
            );
            return expected.clone();
        }
        let Ty::Reference {
            mutable: got_mut,
            inner: got_inner,
        } = &got
        else {
            return got;
        };
        // `&Box<dyn Trait>` -> `&dyn Trait`: borrow through the box.
        if got_inner.box_dyn_trait() == Some(trait_name.as_str()) {
            if *want_mut && !got_mut {
                self.error_help(
                    "NX0231",
                    format!("cannot coerce &Box<dyn {trait_name}> to &mut dyn {trait_name}"),
                    expr.span,
                    "borrow the box mutably (`&mut boxed`) for a &mut dyn trait object",
                );
                return expected.clone();
            }
            self.dyn_coercions.insert(
                (expr.span.start, expr.span.end),
                DynCoercionInfo {
                    trait_name: trait_name.clone(),
                    concrete_ty: (**got_inner).clone(),
                    mutable: *want_mut,
                    kind: DynCoercionKind::BorrowBox,
                },
            );
            return expected.clone();
        }
        // Already a trait object of this trait.
        if let Ty::Dyn(got_trait) = &**got_inner {
            if got_trait == trait_name {
                if *want_mut && !got_mut {
                    self.error_help(
                        "NX0231",
                        format!("cannot coerce &dyn {trait_name} to &mut dyn {trait_name}"),
                        expr.span,
                        "a shared trait object cannot become exclusive; borrow the concrete value mutably instead",
                    );
                    return expected.clone();
                }
                if *got_mut && !want_mut {
                    self.dyn_coercions.insert(
                        (expr.span.start, expr.span.end),
                        DynCoercionInfo {
                            trait_name: trait_name.clone(),
                            concrete_ty: Ty::Dyn(trait_name.clone()),
                            mutable: false,
                            kind: DynCoercionKind::Borrow,
                        },
                    );
                }
                return expected.clone();
            }
            return got;
        }
        if *want_mut && !got_mut {
            self.error_help(
                "NX0231",
                format!("cannot coerce &{got_inner} to &mut dyn {trait_name}"),
                expr.span,
                "borrow the value mutably (`&mut value`) to build a &mut dyn trait object",
            );
            return expected.clone();
        }
        let concrete = (**got_inner).clone();
        if !self.bound_satisfied(&concrete, &Bound::Trait(trait_name.clone())) {
            self.error_help(
                "NX0229",
                format!(
                    "type {concrete} does not implement trait `{trait_name}`, so it cannot be used as &dyn {trait_name}"
                ),
                expr.span,
                format!("add `impl {trait_name} for {concrete} {{ ... }}`"),
            );
            return expected.clone();
        }
        self.dyn_coercions.insert(
            (expr.span.start, expr.span.end),
            DynCoercionInfo {
                trait_name: trait_name.clone(),
                concrete_ty: concrete,
                mutable: *want_mut,
                kind: DynCoercionKind::Borrow,
            },
        );
        expected.clone()
    }

    #[allow(clippy::too_many_lines)]
    fn check_expr_inner(&mut self, expr: &Expr, expected: Option<&Ty>) -> Ty {
        match &expr.kind {
            ExprKind::IntLiteral(raw) => self.check_int_literal(raw, expected, false, expr.span),
            ExprKind::FloatLiteral(raw) => self.check_float_literal(raw, expected, expr.span),
            ExprKind::StringLiteral(_) => match expected {
                // A string literal in a `*const u8` position is a C string.
                Some(
                    ty @ Ty::Pointer {
                        mutable: false,
                        inner,
                    },
                ) if **inner == Ty::Int(IntTy::U8) => ty.clone(),
                _ => Ty::Str,
            },
            ExprKind::InterpolatedString(parts) => {
                for part in parts {
                    if let InterpPart::Expr(embedded) = part {
                        let embedded_ty = self.check_expr(embedded, None);
                        if !is_printable(&embedded_ty) {
                            self.error_help(
                                "NX0226",
                                format!(
                                    "value of type {embedded_ty} cannot be interpolated into an f-string"
                                ),
                                embedded.span,
                                "interpolate a String, bool, char, float, or integer up to 64 bits; format other values field by field",
                            );
                        }
                    }
                }
                Ty::Str
            }
            ExprKind::CharLiteral(_) => Ty::Char,
            ExprKind::BoolLiteral(_) => Ty::Bool,
            ExprKind::UnitLiteral => Ty::Unit,
            ExprKind::Path(path) => self.check_path_expr(path, expected),
            ExprKind::Array(items) => {
                let expected_elem = match expected {
                    Some(Ty::Array { element, .. }) => Some((**element).clone()),
                    Some(Ty::Named { name, args }) if name == "Vector" => args.first().cloned(),
                    _ => None,
                };
                let mut elem_ty = expected_elem.clone().unwrap_or(Ty::Unknown);
                for item in items {
                    let got = self.check_expr(item, Some(&elem_ty));
                    if elem_ty.is_unknown() {
                        elem_ty = got;
                    } else if !got.compatible_with(&elem_ty) {
                        self.error(
                            "NX0204",
                            format!("array element has type {got}, expected {elem_ty}"),
                            item.span,
                        );
                    }
                }
                match expected {
                    Some(Ty::Named { name, .. }) if name == "Vector" => Ty::Named {
                        name: "Vector".to_owned(),
                        args: vec![elem_ty],
                    },
                    _ => Ty::Array {
                        element: Box::new(elem_ty),
                        len: Some(items.len() as u64),
                    },
                }
            }
            ExprKind::Tuple(items) => {
                let expected_items = match expected {
                    Some(Ty::Tuple(tys)) => tys.clone(),
                    _ => Vec::new(),
                };
                Ty::Tuple(
                    items
                        .iter()
                        .enumerate()
                        .map(|(index, item)| self.check_expr(item, expected_items.get(index)))
                        .collect(),
                )
            }
            ExprKind::StructLiteral { path, fields } => {
                self.check_struct_literal(path, fields, expected, expr.span)
            }
            ExprKind::Call { callee, args } => self.check_call(callee, args, expected, expr.span),
            ExprKind::Cast { value, ty } => {
                let target = self.resolve_type(ty);
                let from = self.check_expr(value, None);
                self.check_cast(&from, &target, expr.span);
                target
            }
            ExprKind::Index { base, index } => {
                let base_ty = self.check_expr(base, None);
                if base_ty.is_pointer() {
                    self.require_unsafe("indexing a raw pointer", expr.span);
                }
                let index_ty = self.check_expr(index, Some(&Ty::Int(IntTy::Usize)));
                if !index_ty.is_integer() && !index_ty.is_unknown() {
                    self.error(
                        "NX0214",
                        format!("index must be an integer, found {index_ty}"),
                        index.span,
                    );
                }
                match deref_ty(&base_ty) {
                    // Raw pointer indexing: `ptr[i]` is `*(ptr + i)`.
                    _ if base_ty.is_pointer() => deref_ty(&base_ty),
                    Ty::Array { element, .. } => (*element).clone(),
                    Ty::Named { name, args } if name == "Vector" => {
                        args.first().cloned().unwrap_or(Ty::Unknown)
                    }
                    // String indexing reads the char at a char index
                    // (bounds-checked at runtime). Strings are not
                    // assignable through an index.
                    Ty::Str => Ty::Char,
                    Ty::Unknown => Ty::Unknown,
                    other => {
                        self.error(
                            "NX0214",
                            format!("value of type {other} cannot be indexed"),
                            base.span,
                        );
                        Ty::Unknown
                    }
                }
            }
            ExprKind::Field { base, name } => {
                let base_ty = self.check_expr(base, None);
                if base_ty.is_pointer() {
                    self.require_unsafe("accessing a field through a raw pointer", expr.span);
                }
                self.field_type(&base_ty, name, expr.span)
            }
            ExprKind::Try(inner) => {
                let inner_ty = self.check_expr(inner, None);
                let (kind, payload, error_ty) = match &inner_ty {
                    Ty::Named { name, args } if name == "Option" => {
                        ("Option", args.first().cloned().unwrap_or(Ty::Unknown), None)
                    }
                    Ty::Named { name, args } if name == "Result" => (
                        "Result",
                        args.first().cloned().unwrap_or(Ty::Unknown),
                        Some(args.get(1).cloned().unwrap_or(Ty::Unknown)),
                    ),
                    Ty::Unknown => return Ty::Unknown,
                    other => {
                        self.error_help(
                            "NX0223",
                            format!("`?` can only be used on Option or Result, found {other}"),
                            expr.span,
                            "match on the value, or wrap it in Option/Result first",
                        );
                        return Ty::Unknown;
                    }
                };
                // The early return constructs the *same* enum the
                // operand came from, so the function must return that
                // enum kind, and for Result the error types must match
                // exactly (there is no implicit error conversion).
                match &self.current_return {
                    Some(Ty::Named { name, args }) if name == kind => {
                        if let (Some(operand_err), Some(return_err)) = (&error_ty, args.get(1)) {
                            if !operand_err.compatible_with(return_err)
                                && !return_err.compatible_with(operand_err)
                            {
                                let (operand_err, return_err) =
                                    (operand_err.clone(), return_err.clone());
                                self.error_help(
                                    "NX0223",
                                    format!(
                                        "`?` propagates error type {operand_err}, but this function returns Result<_, {return_err}>"
                                    ),
                                    expr.span,
                                    "convert the error with match, or change the return error type",
                                );
                            }
                        }
                    }
                    Some(Ty::Unknown) | None => {}
                    Some(other) => {
                        let other = other.clone();
                        self.error_help(
                            "NX0223",
                            format!(
                                "`?` on {kind} propagates from this function, but it returns {other}, not {kind}"
                            ),
                            expr.span,
                            format!("change the return type to {kind}<...>, or handle the value with match"),
                        );
                    }
                }
                payload
            }
            ExprKind::Unary { op, operand } => self.check_unary(*op, operand, expected, expr.span),
            ExprKind::Binary { op, lhs, rhs } => {
                self.check_binary(*op, lhs, rhs, expected, expr.span)
            }
            ExprKind::Assign { op, target, value } => {
                self.check_assign(*op, target, value, expr.span)
            }
            ExprKind::If {
                condition,
                then_block,
                else_block,
            } => {
                let cond_ty = self.check_expr(condition, Some(&Ty::Bool));
                if cond_ty != Ty::Bool && !cond_ty.is_unknown() {
                    self.error(
                        "NX0209",
                        format!("if condition must be bool, found {cond_ty}"),
                        condition.span,
                    );
                }
                let then_ty = self.check_block(then_block, expected);
                if block_definitely_returns(then_block)
                    && else_block
                        .as_ref()
                        .is_some_and(|e| expr_definitely_returns(e))
                {
                    // Both branches diverge; still check the else branch.
                    if let Some(else_expr) = else_block {
                        self.check_expr(else_expr, expected);
                    }
                    return expected.cloned().unwrap_or(Ty::Unknown);
                }
                if let Some(else_expr) = else_block {
                    let else_ty = self.check_expr(else_expr, expected.or(Some(&then_ty)));
                    if !else_ty.compatible_with(&then_ty) && !then_ty.compatible_with(&else_ty) {
                        self.error(
                            "NX0204",
                            format!("if branches have different types: {then_ty} and {else_ty}"),
                            else_expr.span,
                        );
                        Ty::Unknown
                    } else if then_ty.is_unknown() {
                        else_ty
                    } else {
                        then_ty
                    }
                } else {
                    if let Some(exp) = expected {
                        if *exp != Ty::Unit && !exp.is_unknown() {
                            self.error_help(
                                "NX0204",
                                format!("if without else used as a value of type {exp}"),
                                expr.span,
                                "add an else branch, or use the if as a statement",
                            );
                        }
                    }
                    Ty::Unit
                }
            }
            ExprKind::While { condition, body } => {
                let cond_ty = self.check_expr(condition, Some(&Ty::Bool));
                if cond_ty != Ty::Bool && !cond_ty.is_unknown() {
                    self.error(
                        "NX0209",
                        format!("while condition must be bool, found {cond_ty}"),
                        condition.span,
                    );
                }
                self.loop_depth += 1;
                self.check_block(body, None);
                self.loop_depth -= 1;
                Ty::Unit
            }
            ExprKind::For {
                name,
                iterable,
                body,
            } => {
                let iter_ty = self.check_expr(iterable, None);
                let elem_ty = match deref_ty(&iter_ty) {
                    Ty::Range { element, .. } | Ty::Array { element, .. } => (*element).clone(),
                    Ty::Named { name, args } if name == "Vector" => {
                        args.first().cloned().unwrap_or(Ty::Unknown)
                    }
                    Ty::Str => Ty::Char,
                    Ty::Unknown => Ty::Unknown,
                    other => {
                        self.error(
                            "NX0221",
                            format!("value of type {other} is not iterable"),
                            iterable.span,
                        );
                        Ty::Unknown
                    }
                };
                self.scopes.push(HashMap::new());
                if let Some(scope) = self.scopes.last_mut() {
                    scope.insert(
                        name.name.clone(),
                        Binding {
                            ty: elem_ty,
                            mutable: false,
                        },
                    );
                }
                self.loop_depth += 1;
                self.check_block(body, None);
                self.loop_depth -= 1;
                self.scopes.pop();
                Ty::Unit
            }
            ExprKind::Loop(body) => {
                self.loop_depth += 1;
                self.check_block(body, None);
                self.loop_depth -= 1;
                Ty::Unit
            }
            ExprKind::Match { scrutinee, arms } => {
                self.check_match(scrutinee, arms, expected, expr.span)
            }
            ExprKind::Block(block) => self.check_block(block, expected),
            ExprKind::Unsafe(block) => {
                self.unsafe_depth += 1;
                let ty = self.check_block(block, expected);
                self.unsafe_depth -= 1;
                ty
            }
            ExprKind::Spawn(inner) => self.check_spawn(inner, expr.span, false),
            ExprKind::Lazy(inner) => self.check_spawn(inner, expr.span, true),
            ExprKind::Closure(closure) => self.check_closure(closure, expected, expr.span),
            ExprKind::Await(inner) => {
                let inner_ty = self.check_expr(inner, None);
                match inner_ty {
                    Ty::TaskHandle(payload) => *payload,
                    // Awaiting a lazy future starts it (spawn) and
                    // then collects the result.
                    ref ty if ty.is_future() => ty.future_payload().cloned().unwrap_or(Ty::Unknown),
                    Ty::Unknown => Ty::Unknown,
                    other => {
                        self.error_help(
                            "NX0217",
                            format!("cannot await a value of type {other}"),
                            expr.span,
                            "await expects a task handle returned by `spawn` or by calling an `async fn`, or a `Future<T>` from `lazy worker(args)`",
                        );
                        Ty::Unknown
                    }
                }
            }
        }
    }

    fn check_int_literal(
        &mut self,
        raw: &str,
        expected: Option<&Ty>,
        negated: bool,
        span: Span,
    ) -> Ty {
        let (_body, suffix) = split_numeric_suffix(raw);
        let ty = if let Some(suffix) = suffix {
            if let Some(int) = IntTy::from_name(suffix) {
                Ty::Int(int)
            } else {
                self.error(
                    "NX0207",
                    format!("integer literal `{raw}` has a non-integer suffix"),
                    span,
                );
                return Ty::Unknown;
            }
        } else {
            match expected {
                Some(Ty::Int(int)) => Ty::Int(*int),
                _ => Ty::Int(IntTy::I64),
            }
        };
        if let Ty::Int(int) = ty {
            match parse_int_literal(raw) {
                Some(value) if value <= int.max_magnitude(negated) => {}
                _ => {
                    self.error(
                        "NX0207",
                        format!("literal `{raw}` is out of range for type {}", int.name()),
                        span,
                    );
                }
            }
        }
        ty
    }

    fn check_float_literal(&mut self, raw: &str, expected: Option<&Ty>, span: Span) -> Ty {
        let (body, suffix) = split_numeric_suffix(raw);
        let ty = if let Some(suffix) = suffix {
            if let Some(float) = FloatTy::from_name(suffix) {
                Ty::Float(float)
            } else {
                self.error(
                    "NX0207",
                    format!("float literal `{raw}` has a non-float suffix"),
                    span,
                );
                return Ty::Unknown;
            }
        } else {
            match expected {
                Some(Ty::Float(float)) => Ty::Float(*float),
                _ => Ty::Float(FloatTy::F64),
            }
        };
        let cleaned = body.replace('_', "");
        if let Ok(value) = cleaned.parse::<f64>() {
            let limit = match ty {
                Ty::Float(FloatTy::F32) => f64::from(f32::MAX),
                _ => f64::MAX,
            };
            if !value.is_finite() || value.abs() > limit {
                self.error(
                    "NX0207",
                    format!("literal `{raw}` is out of range for type {ty}"),
                    span,
                );
            }
        }
        ty
    }

    #[allow(clippy::too_many_lines)]
    fn check_path_expr(&mut self, path: &Path, expected: Option<&Ty>) -> Ty {
        if path.segments.len() == 1 {
            let name = path.last();
            if let Some((binding, depth)) = self.lookup_with_depth(name) {
                let name = name.to_owned();
                self.record_capture(&name, &binding, depth);
                return binding.ty;
            }
            match self.symbols.get(name) {
                Some(Symbol::Const { ty, .. }) => return ty.clone(),
                Some(Symbol::Fn(sig)) => {
                    let sig = sig.clone();
                    if sig.is_async {
                        self.error_help(
                            "NX0217",
                            format!("async function `{name}` cannot be used as a value"),
                            path.span,
                            "call it directly (calling spawns a task and returns Task<T>) and `await` the handle",
                        );
                        return Ty::Unknown;
                    }
                    if !sig.generics.is_empty() {
                        if let Some(
                            Ty::Fn { params, ret, .. } | Ty::FnPointer { params, ret, .. },
                        ) = expected
                        {
                            let mut substitutions: HashMap<String, Ty> = HashMap::new();
                            for ((_, param_ty, _), concrete) in sig.params.iter().zip(params.iter())
                            {
                                infer_generics(
                                    param_ty,
                                    concrete,
                                    &sig.generics,
                                    &mut substitutions,
                                );
                            }
                            infer_generics(&sig.ret, ret, &sig.generics, &mut substitutions);
                            self.check_bound_instantiations(&sig.bounds, &substitutions, path.span);
                        }
                    }
                    return generic_fn_value_ty(&sig, expected);
                }
                Some(Symbol::Import { .. }) => return Ty::Unknown,
                Some(_) => {
                    self.error(
                        "NX0204",
                        format!("`{name}` is a type or item, not a value"),
                        path.span,
                    );
                    return Ty::Unknown;
                }
                None => {}
            }
            if name == "null" {
                return match expected {
                    Some(ty) if ty.is_pointer() => ty.clone(),
                    _ => {
                        self.error_help(
                            "NX0404",
                            "`null` needs a pointer type from context",
                            path.span,
                            "annotate the binding, e.g. `let p: *mut i32 = null;`",
                        );
                        Ty::Unknown
                    }
                };
            }
            if name == "None" {
                return match expected {
                    Some(Ty::Named { name: n, .. }) if n == "Option" => {
                        expected.cloned().unwrap_or(Ty::Unknown)
                    }
                    _ => Ty::Named {
                        name: "Option".to_owned(),
                        args: vec![Ty::Unknown],
                    },
                };
            }
            // Bare unit variant, e.g. `Empty` for `Shape::Empty`.
            if let Some((enum_name, generics)) = self.find_unit_variant(name) {
                return unit_variant_ty(&enum_name, &generics, expected);
            }
            let candidates = self.value_name_candidates();
            self.error_suggest(
                "NX0201",
                format!("undefined name `{name}`"),
                path.span,
                name,
                candidates.iter().map(String::as_str),
                "check the spelling, or declare it before use",
            );
            return Ty::Unknown;
        }

        // Multi-segment: `Enum::Variant` or an external path.
        let enum_name = &path.segments[path.segments.len() - 2].name;
        let variant_name = path.last();
        if let Some(Symbol::Enum { variants, .. }) = self.symbols.get(enum_name).cloned() {
            if let Some((_, def)) = variants.iter().find(|(n, _)| n == variant_name) {
                return match def {
                    VariantDef::Unit => {
                        let generics = match self.symbols.get(enum_name) {
                            Some(Symbol::Enum { generics, .. }) => generics.clone(),
                            _ => Vec::new(),
                        };
                        unit_variant_ty(enum_name, &generics, expected)
                    }
                    VariantDef::Tuple(_) | VariantDef::Struct(_) => {
                        self.error(
                            "NX0204",
                            format!(
                                "variant `{enum_name}::{variant_name}` needs arguments to construct"
                            ),
                            path.span,
                        );
                        Ty::Unknown
                    }
                };
            }
            self.error_suggest(
                "NX0201",
                format!("enum `{enum_name}` has no variant `{variant_name}`"),
                path.span,
                variant_name,
                variants.iter().map(|(n, _)| n.as_str()),
                "check the variant spelling",
            );
            return Ty::Unknown;
        }
        // External module path: resolved when modules land.
        Ty::Unknown
    }

    fn find_unit_variant(&self, name: &str) -> Option<(String, Vec<String>)> {
        self.symbols.iter().find_map(|(enum_name, sym)| match sym {
            Symbol::Enum {
                variants, generics, ..
            } if variants
                .iter()
                .any(|(n, d)| n == name && matches!(d, VariantDef::Unit)) =>
            {
                Some((enum_name.clone(), generics.clone()))
            }
            _ => None,
        })
    }

    fn field_type(&mut self, base_ty: &Ty, name: &Ident, span: Span) -> Ty {
        if let Some(trait_name) = deref_ty(base_ty).box_dyn_trait() {
            let trait_name = trait_name.to_owned();
            self.error_help(
                "NX0231",
                format!("trait object Box<dyn {trait_name}> has no accessible fields"),
                span,
                "call a trait method on the trait object instead",
            );
            return Ty::Unknown;
        }
        if let Ty::Dyn(trait_name) = deref_ty(base_ty) {
            self.error_help(
                "NX0231",
                format!("trait object &dyn {trait_name} has no accessible fields"),
                span,
                "call a trait method on the trait object instead",
            );
            return Ty::Unknown;
        }
        match deref_ty(base_ty) {
            Ty::Named {
                name: type_name,
                args,
            } => {
                if let Some(Symbol::Struct {
                    fields, generics, ..
                }) = self.symbols.get(type_name.as_str()).cloned()
                {
                    if let Some((_, field_ty)) = fields.iter().find(|(n, _)| n == &name.name) {
                        let map: HashMap<String, Ty> =
                            generics.iter().cloned().zip(args.iter().cloned()).collect();
                        return field_ty.substitute(&map);
                    }
                    let mut candidates: Vec<String> =
                        fields.iter().map(|(n, _)| n.clone()).collect();
                    if let Some(methods) = self.methods.get(type_name.as_str()) {
                        candidates.extend(methods.iter().map(|m| m.name.clone()));
                    }
                    self.error_suggest(
                        "NX0212",
                        format!("struct `{type_name}` has no field `{}`", name.name),
                        name.span,
                        &name.name,
                        candidates.iter().map(String::as_str),
                        "check the field spelling",
                    );
                    return Ty::Unknown;
                }
                if type_name == "Vector" || type_name == "Option" || type_name == "Result" {
                    self.error(
                        "NX0212",
                        format!("type {base_ty} has no field `{}`", name.name),
                        name.span,
                    );
                    return Ty::Unknown;
                }
                if let Some(methods) = self.methods.get(type_name.as_str()).cloned() {
                    // A type with methods but no such field/method:
                    // almost certainly a typo. (Generic parameters and
                    // imported types have no method table here and stay
                    // `Unknown` without an error.)
                    let candidates: Vec<String> = methods.iter().map(|m| m.name.clone()).collect();
                    self.error_suggest(
                        "NX0212",
                        format!("type `{type_name}` has no field or method `{}`", name.name),
                        name.span,
                        &name.name,
                        candidates.iter().map(String::as_str),
                        "check the spelling",
                    );
                    return Ty::Unknown;
                }
                Ty::Unknown
            }
            Ty::Tuple(items) => {
                if let Ok(idx) = name.name.parse::<usize>() {
                    if let Some(ty) = items.get(idx) {
                        return ty.clone();
                    }
                }
                self.error(
                    "NX0212",
                    format!("tuple {base_ty} has no field `{}`", name.name),
                    name.span,
                );
                Ty::Unknown
            }
            Ty::Unknown => Ty::Unknown,
            other => {
                self.error(
                    "NX0212",
                    format!("value of type {other} has no field `{}`", name.name),
                    span,
                );
                Ty::Unknown
            }
        }
    }

    fn check_struct_literal(
        &mut self,
        path: &Path,
        fields: &[(Ident, Expr)],
        expected: Option<&Ty>,
        span: Span,
    ) -> Ty {
        // Enum struct variant: `Shape::Rect { w: 1.0, h: 2.0 }`.
        if path.segments.len() >= 2 {
            let enum_name = path.segments[path.segments.len() - 2].name.clone();
            if let Some(Symbol::Enum {
                variants, generics, ..
            }) = self.symbols.get(&enum_name).cloned()
            {
                if let Some((_, VariantDef::Struct(def_fields))) =
                    variants.iter().find(|(n, _)| n == path.last())
                {
                    let def_fields = def_fields.clone();
                    let bounds = match self.symbols.get(&enum_name) {
                        Some(Symbol::Enum { bounds, .. }) => bounds.clone(),
                        _ => Vec::new(),
                    };
                    let args = self.check_literal_fields(
                        &def_fields,
                        fields,
                        &generics,
                        &bounds,
                        expected,
                        &enum_name,
                        span,
                    );
                    return Ty::Named {
                        name: enum_name,
                        args,
                    };
                }
                self.error(
                    "NX0215",
                    format!("`{}::{}` is not a struct variant", enum_name, path.last()),
                    path.span,
                );
                for (_, value) in fields {
                    self.check_expr(value, None);
                }
                return Ty::Unknown;
            }
        }
        let name = path.last();
        match self.symbols.get(name).cloned() {
            Some(Symbol::Struct {
                fields: def_fields,
                generics,
                bounds,
                ..
            }) => {
                let args = self.check_literal_fields(
                    &def_fields,
                    fields,
                    &generics,
                    &bounds,
                    expected,
                    name,
                    span,
                );
                Ty::Named {
                    name: name.to_owned(),
                    args,
                }
            }
            Some(Symbol::Import { .. }) => {
                for (_, value) in fields {
                    self.check_expr(value, None);
                }
                Ty::Unknown
            }
            Some(_) => {
                self.error("NX0215", format!("`{name}` is not a struct"), path.span);
                for (_, value) in fields {
                    self.check_expr(value, None);
                }
                Ty::Unknown
            }
            None => {
                if path.segments.len() > 1 {
                    for (_, value) in fields {
                        self.check_expr(value, None);
                    }
                    return Ty::Unknown;
                }
                let candidates: Vec<String> = self.symbols.keys().cloned().collect();
                self.error_suggest(
                    "NX0201",
                    format!("undefined struct `{name}`"),
                    path.span,
                    name,
                    candidates.iter().map(String::as_str),
                    "check the spelling, or declare the struct in this module",
                );
                for (_, value) in fields {
                    self.check_expr(value, None);
                }
                Ty::Unknown
            }
        }
    }

    /// Check struct-literal fields, inferring generic arguments from
    /// the expected type (when it names this type) and from field
    /// value types. Returns the inferred type arguments in
    /// declaration order (`Unknown` where nothing determines them).
    #[allow(clippy::too_many_arguments)]
    fn check_literal_fields(
        &mut self,
        def_fields: &[(String, Ty)],
        fields: &[(Ident, Expr)],
        generics: &[String],
        bounds: &[(String, Vec<Bound>)],
        expected: Option<&Ty>,
        type_name: &str,
        span: Span,
    ) -> Vec<Ty> {
        let mut substitutions: HashMap<String, Ty> = HashMap::new();
        if let Some(Ty::Named { name, args }) = expected {
            if name == type_name {
                for (generic, arg) in generics.iter().zip(args.iter()) {
                    substitutions.insert(generic.clone(), arg.clone());
                }
            }
        }
        let mut seen: Vec<String> = Vec::new();
        let mut checked: Vec<(String, Ty, Ty, Span)> = Vec::new();
        // Closure fields are checked last so other fields can seed
        // the generic substitutions their parameter types need.
        let mut ordered: Vec<&(Ident, Expr)> = fields.iter().collect();
        ordered.sort_by_key(|(_, value)| matches!(value.kind, ExprKind::Closure(_)));
        for (field_name, value) in ordered {
            if seen.contains(&field_name.name) {
                self.error(
                    "NX0215",
                    format!("duplicate field `{}` in struct literal", field_name.name),
                    field_name.span,
                );
            }
            seen.push(field_name.name.clone());
            if let Some((_, field_ty)) = def_fields.iter().find(|(n, _)| n == &field_name.name) {
                let seeded = field_ty.substitute(&substitutions);
                let got = self.check_expr(value, Some(&seeded));
                infer_generics(field_ty, &got, generics, &mut substitutions);
                checked.push((field_name.name.clone(), field_ty.clone(), got, value.span));
            } else {
                self.error_suggest(
                    "NX0215",
                    format!("unknown field `{}` in struct literal", field_name.name),
                    field_name.span,
                    &field_name.name,
                    def_fields.iter().map(|(n, _)| n.as_str()),
                    "check the field spelling",
                );
                self.check_expr(value, None);
            }
        }
        for (field_name, field_ty, got, value_span) in &checked {
            let expected_ty = field_ty.substitute(&substitutions);
            if !got.compatible_with(&expected_ty) {
                self.error(
                    "NX0204",
                    format!("field `{field_name}` has type {expected_ty}, found {got}"),
                    *value_span,
                );
            }
        }
        self.check_bound_instantiations(bounds, &substitutions, span);
        for (def_name, _) in def_fields {
            if !seen.contains(def_name) {
                self.error(
                    "NX0215",
                    format!("missing field `{def_name}` in struct literal"),
                    span,
                );
            }
        }
        generics
            .iter()
            .map(|g| substitutions.get(g).cloned().unwrap_or(Ty::Unknown))
            .collect()
    }
}

/// Type of a unit-variant construction: the expected type when it
/// names this enum (so `let m: Maybe<i64> = Maybe::Nothing;`
/// infers), otherwise generic arguments are `Unknown` and
/// monomorphization reports that they cannot be inferred.
fn unit_variant_ty(enum_name: &str, generics: &[String], expected: Option<&Ty>) -> Ty {
    if let Some(Ty::Named { name, .. }) = expected {
        if name == enum_name {
            return expected.cloned().unwrap_or(Ty::Unknown);
        }
    }
    Ty::Named {
        name: enum_name.to_owned(),
        args: generics.iter().map(|_| Ty::Unknown).collect(),
    }
}

fn deref_ty(ty: &Ty) -> Ty {
    match ty {
        Ty::Reference { inner, .. } | Ty::Pointer { inner, .. } => deref_ty(inner),
        other => other.clone(),
    }
}

impl Analyzer {
    #[allow(clippy::too_many_lines)]
    fn check_call(
        &mut self,
        callee: &Expr,
        args: &[Expr],
        expected: Option<&Ty>,
        span: Span,
    ) -> Ty {
        // Method call: `value.method(args)`.
        if let ExprKind::Field { base, name } = &callee.kind {
            return self.check_method_call(base, name, args, span, callee.span);
        }
        if let ExprKind::Path(path) = &callee.kind {
            if path.segments.len() == 1 && self.lookup(path.last()).is_none() {
                let name = path.last();
                if let Some(op) = intrinsics::generic_vec_op(name) {
                    return self.check_generic_vec_call(op, args, span);
                }
                if let Some(intrinsic) = intrinsics::lookup(name) {
                    if self.lookup(name).is_none() {
                        let sig = FnSig::plain(
                            intrinsic.name.to_owned(),
                            intrinsic
                                .params
                                .iter()
                                .map(|ty| (String::new(), ty.to_ty(), false))
                                .collect(),
                            intrinsic.ret.to_ty(),
                            false,
                            Vec::new(),
                            span,
                        );
                        return self.check_call_args(&sig, args, span, 0);
                    }
                }
                if name == "is_null"
                    && !matches!(self.symbols.get(name), Some(Symbol::Fn(_)))
                    && self.lookup(name).is_none()
                {
                    if args.len() != 1 {
                        self.error(
                            "NX0206",
                            format!("`is_null` expects 1 argument, got {}", args.len()),
                            span,
                        );
                    }
                    for arg in args {
                        let ty = self.check_expr(arg, None);
                        if !ty.is_pointer() && !ty.is_unknown() {
                            self.error(
                                "NX0404",
                                format!("is_null expects a raw pointer, found {ty}"),
                                arg.span,
                            );
                        }
                    }
                    return Ty::Bool;
                }
                // Runtime builtins (Milestone 8, shadowed by user
                // definitions like `print`).
                if matches!(
                    name,
                    "sleep_ms" | "yield_now" | "channel" | "channel_bounded"
                ) && !matches!(self.symbols.get(name), Some(Symbol::Fn(_)))
                    && self.lookup(name).is_none()
                {
                    return self.check_runtime_builtin(name, args, expected, span);
                }
                // Builtins (shadowed by user definitions).
                if (name == "print" || name == "panic")
                    && !matches!(self.symbols.get(name), Some(Symbol::Fn(_)))
                    && self.lookup(name).is_none()
                {
                    if args.len() != 1 {
                        self.error(
                            "NX0206",
                            format!("`{name}` expects 1 argument, got {}", args.len()),
                            span,
                        );
                    }
                    for arg in args {
                        let arg_ty = self.check_expr(arg, None);
                        if arg_ty.contains_dyn() {
                            self.error_help(
                                "NX0231",
                                format!("a trait object cannot be passed to `{name}`"),
                                arg.span,
                                "print a trait method result instead, e.g. `print(shape.name())`",
                            );
                        }
                    }
                    return if name == "panic" {
                        Ty::Unknown
                    } else {
                        Ty::Unit
                    };
                }
                // Option/Result constructors.
                if matches!(name, "Some" | "Ok" | "Err") {
                    return self.check_constructor(name, args, expected, span);
                }
                if let Some(Symbol::Fn(sig)) = self.symbols.get(name).cloned() {
                    if sig.is_extern {
                        self.require_unsafe(&format!("calling extern function `{name}`"), span);
                    }
                    // Seed generic substitutions from the expected
                    // return type so return-only generics work:
                    // `let g: TaskGroup<i64> = group_new();`.
                    let mut seed: HashMap<String, Ty> = HashMap::new();
                    if let Some(expected) = expected {
                        if sig.is_async {
                            if let Ty::TaskHandle(inner) = expected {
                                infer_generics(&sig.ret, inner, &sig.generics, &mut seed);
                            }
                        } else {
                            infer_generics(&sig.ret, expected, &sig.generics, &mut seed);
                        }
                        // An expected type that is itself an inference
                        // variable (e.g. `unwrap(wrap(7))`, where the
                        // outer call's `T` is not yet known) must not
                        // seed: the arguments determine the type.
                        seed.retain(|_, ty| {
                            !ty.contains_unknown() && !self.contains_inference_var(ty)
                        });
                    }
                    let ret = self.check_call_args_seeded(&sig, args, span, 0, seed);
                    return if sig.is_async {
                        // Calling an async fn spawns its task eagerly
                        // and returns the handle (documented semantics;
                        // there is no lazy future/poll protocol).
                        Ty::TaskHandle(Box::new(ret))
                    } else {
                        ret
                    };
                }
                // Bare tuple variant constructor.
                if let Some((enum_name, generics, tys)) = self.find_tuple_variant(name) {
                    let bounds = match self.symbols.get(&enum_name) {
                        Some(Symbol::Enum { bounds, .. }) => bounds.clone(),
                        _ => Vec::new(),
                    };
                    return self.check_variant_args(
                        &enum_name, &generics, &bounds, name, &tys, args, expected, span,
                    );
                }
            } else if path.segments.len() > 1 {
                // `Enum::Variant(args)`.
                let enum_name = path.segments[path.segments.len() - 2].name.clone();
                if let Some(Symbol::Enum {
                    variants, generics, ..
                }) = self.symbols.get(&enum_name).cloned()
                {
                    let variant_name = path.last().to_owned();
                    match variants.iter().find(|(n, _)| n == &variant_name) {
                        Some((_, VariantDef::Tuple(tys))) => {
                            let tys = tys.clone();
                            let bounds = match self.symbols.get(&enum_name) {
                                Some(Symbol::Enum { bounds, .. }) => bounds.clone(),
                                _ => Vec::new(),
                            };
                            return self.check_variant_args(
                                &enum_name,
                                &generics,
                                &bounds,
                                &variant_name,
                                &tys,
                                args,
                                expected,
                                span,
                            );
                        }
                        Some(_) => {
                            self.error(
                                "NX0213",
                                format!(
                                    "variant `{enum_name}::{variant_name}` does not take arguments"
                                ),
                                callee.span,
                            );
                            for arg in args {
                                self.check_expr(arg, None);
                            }
                            return Ty::Unknown;
                        }
                        None => {
                            self.error_suggest(
                                "NX0201",
                                format!("enum `{enum_name}` has no variant `{variant_name}`"),
                                path.span,
                                &variant_name,
                                variants.iter().map(|(n, _)| n.as_str()),
                                "check the variant spelling",
                            );
                            for arg in args {
                                self.check_expr(arg, None);
                            }
                            return Ty::Unknown;
                        }
                    }
                }
                // External path call: unchecked until modules land.
                for arg in args {
                    self.check_expr(arg, None);
                }
                return Ty::Unknown;
            }
        }
        // General callee expression (function-typed binding, etc.).
        let callee_ty = self.check_expr(callee, None);
        match callee_ty {
            Ty::FnPointer {
                extern_c,
                params,
                ret,
            } => {
                if extern_c {
                    self.require_unsafe("calling a C function pointer", span);
                }
                let sig = FnSig::plain(
                    String::new(),
                    params
                        .into_iter()
                        .map(|t| (String::new(), t, false))
                        .collect(),
                    *ret,
                    false,
                    Vec::new(),
                    span,
                );
                self.check_call_args(&sig, args, span, 0)
            }
            Ty::Fn { params, ret, .. } => {
                let sig = FnSig::plain(
                    String::new(),
                    params
                        .into_iter()
                        .map(|t| (String::new(), t, false))
                        .collect(),
                    *ret,
                    false,
                    Vec::new(),
                    span,
                );
                self.check_call_args(&sig, args, span, 0)
            }
            Ty::Unknown => {
                for arg in args {
                    self.check_expr(arg, None);
                }
                Ty::Unknown
            }
            other => {
                self.error(
                    "NX0213",
                    format!("value of type {other} is not callable"),
                    callee.span,
                );
                for arg in args {
                    self.check_expr(arg, None);
                }
                Ty::Unknown
            }
        }
    }

    fn find_tuple_variant(&self, name: &str) -> Option<(String, Vec<String>, Vec<Ty>)> {
        self.symbols.iter().find_map(|(enum_name, sym)| match sym {
            Symbol::Enum {
                variants, generics, ..
            } => variants.iter().find_map(|(n, d)| match d {
                VariantDef::Tuple(tys) if n == name => {
                    Some((enum_name.clone(), generics.clone(), tys.clone()))
                }
                _ => None,
            }),
            _ => None,
        })
    }

    fn check_constructor(
        &mut self,
        name: &str,
        args: &[Expr],
        expected: Option<&Ty>,
        span: Span,
    ) -> Ty {
        if args.len() != 1 {
            self.error(
                "NX0206",
                format!("`{name}` expects 1 argument, got {}", args.len()),
                span,
            );
            for arg in args {
                self.check_expr(arg, None);
            }
            return Ty::Unknown;
        }
        let (type_name, arg_index) = match name {
            "Some" => ("Option", 0),
            "Ok" => ("Result", 0),
            _ => ("Result", 1),
        };
        let expected_arg = match expected {
            Some(Ty::Named { name: n, args }) if n == type_name => args.get(arg_index).cloned(),
            _ => None,
        };
        let got = self.check_expr(&args[0], expected_arg.as_ref());
        if let Some(exp) = &expected_arg {
            if !got.compatible_with(exp) {
                self.error(
                    "NX0204",
                    format!("`{name}` argument has type {got}, expected {exp}"),
                    args[0].span,
                );
            }
        }
        if let Some(exp) = expected {
            if matches!(exp, Ty::Named { name: n, .. } if n == type_name) {
                return exp.clone();
            }
        }
        let mut type_args = vec![Ty::Unknown; if type_name == "Result" { 2 } else { 1 }];
        type_args[arg_index] = got;
        Ty::Named {
            name: type_name.to_owned(),
            args: type_args,
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn check_variant_args(
        &mut self,
        enum_name: &str,
        generics: &[String],
        bounds: &[(String, Vec<Bound>)],
        variant_name: &str,
        tys: &[Ty],
        args: &[Expr],
        expected: Option<&Ty>,
        span: Span,
    ) -> Ty {
        if args.len() != tys.len() {
            self.error(
                "NX0206",
                format!(
                    "variant `{enum_name}::{variant_name}` expects {} argument(s), got {}",
                    tys.len(),
                    args.len()
                ),
                span,
            );
        }
        let mut substitutions: HashMap<String, Ty> = HashMap::new();
        if let Some(Ty::Named {
            name,
            args: type_args,
        }) = expected
        {
            if name == enum_name {
                for (generic, arg) in generics.iter().zip(type_args.iter()) {
                    substitutions.insert(generic.clone(), arg.clone());
                }
            }
        }
        let mut checked: Vec<(Ty, Ty, Span)> = Vec::new();
        let mut ordered: Vec<usize> = (0..args.len().min(tys.len())).collect();
        ordered.sort_by_key(|&i| matches!(args[i].kind, ExprKind::Closure(_)));
        for i in ordered {
            let (arg, ty) = (&args[i], &tys[i]);
            let seeded = ty.substitute(&substitutions);
            let got = self.check_expr(arg, Some(&seeded));
            infer_generics(ty, &got, generics, &mut substitutions);
            checked.push((ty.clone(), got, arg.span));
        }
        self.check_bound_instantiations(bounds, &substitutions, span);
        for (ty, got, arg_span) in &checked {
            let expected_ty = ty.substitute(&substitutions);
            if !got.compatible_with(&expected_ty) {
                self.error(
                    "NX0204",
                    format!(
                        "argument to `{enum_name}::{variant_name}` has type {got}, expected {expected_ty}"
                    ),
                    *arg_span,
                );
            }
        }
        for arg in args.iter().skip(tys.len()) {
            self.check_expr(arg, None);
        }
        Ty::Named {
            name: enum_name.to_owned(),
            args: generics
                .iter()
                .map(|g| substitutions.get(g).cloned().unwrap_or(Ty::Unknown))
                .collect(),
        }
    }

    /// Check arguments against a signature. `skip` leading parameters are
    /// already supplied (the `self` receiver of a method call).
    fn check_call_args(&mut self, sig: &FnSig, args: &[Expr], span: Span, skip: usize) -> Ty {
        self.check_call_args_seeded(sig, args, span, skip, HashMap::new())
    }

    fn check_call_args_seeded(
        &mut self,
        sig: &FnSig,
        args: &[Expr],
        span: Span,
        skip: usize,
        seed: HashMap<String, Ty>,
    ) -> Ty {
        let params = &sig.params[skip.min(sig.params.len())..];
        if args.len() != params.len() {
            self.error(
                "NX0206",
                format!(
                    "function `{}` expects {} argument(s), got {}",
                    sig.name,
                    params.len(),
                    args.len()
                ),
                span,
            );
        }
        let mut substitutions: HashMap<String, Ty> = seed;
        // Closure arguments are checked last so the other arguments
        // seed the generic substitutions their parameter types need
        // (e.g. `map(&values, |x| ...)` infers `T` from `values`).
        let mut arg_tys: Vec<Option<Ty>> = vec![None; args.len().min(params.len())];
        let mut ordered: Vec<usize> = (0..arg_tys.len()).collect();
        ordered.sort_by_key(|&i| matches!(args[i].kind, ExprKind::Closure(_)));
        for i in ordered {
            let (arg, param_ty) = (&args[i], &params[i].1);
            let seeded_ty = param_ty.substitute(&substitutions);
            let got = self.check_expr(arg, Some(&seeded_ty));
            infer_generics(param_ty, &got, &sig.generics, &mut substitutions);
            arg_tys[i] = Some(got);
        }
        self.check_bound_instantiations(&sig.bounds, &substitutions, span);
        let arg_tys: Vec<Ty> = arg_tys
            .into_iter()
            .map(|t| t.unwrap_or(Ty::Unknown))
            .collect();
        for (arg, (got, (_, param_ty, _))) in args.iter().zip(arg_tys.iter().zip(params.iter())) {
            let expected = param_ty.substitute(&substitutions);
            if !got.compatible_with(&expected) {
                self.error(
                    "NX0204",
                    format!(
                        "argument to `{}` has type {got}, expected {expected}",
                        sig.name
                    ),
                    arg.span,
                );
            }
        }
        for arg in args.iter().skip(params.len()) {
            self.check_expr(arg, None);
        }
        sig.ret.substitute(&substitutions)
    }

    fn check_runtime_builtin(
        &mut self,
        name: &str,
        args: &[Expr],
        expected: Option<&Ty>,
        span: Span,
    ) -> Ty {
        let channel_ty = |expected: Option<&Ty>| match expected {
            Some(Ty::Named { name, args }) if name == "Channel" => Ty::Named {
                name: "Channel".to_owned(),
                args: vec![args.first().cloned().unwrap_or(Ty::Unknown)],
            },
            _ => Ty::Named {
                name: "Channel".to_owned(),
                args: vec![Ty::Unknown],
            },
        };
        match name {
            "sleep_ms" | "channel_bounded" => {
                if args.len() != 1 {
                    self.error(
                        "NX0206",
                        format!("`{name}` expects 1 argument, got {}", args.len()),
                        span,
                    );
                }
                for arg in args {
                    let ty = self.check_expr(arg, None);
                    if !ty.is_integer() && !ty.is_unknown() {
                        self.error(
                            "NX0204",
                            format!("`{name}` expects an integer, found {ty}"),
                            arg.span,
                        );
                    }
                }
                if name == "sleep_ms" {
                    Ty::Unit
                } else {
                    if !matches!(expected, Some(Ty::Named { name, .. }) if name == "Channel") {
                        self.error_help(
                            "NX0204",
                            "cannot infer the channel element type",
                            span,
                            "annotate the binding, e.g. `let ch: Channel<i64> = channel_bounded(4);`",
                        );
                    }
                    channel_ty(expected)
                }
            }
            "yield_now" => {
                if !args.is_empty() {
                    self.error(
                        "NX0206",
                        format!("`yield_now` expects 0 arguments, got {}", args.len()),
                        span,
                    );
                }
                for arg in args {
                    self.check_expr(arg, None);
                }
                Ty::Unit
            }
            _ => {
                // channel()
                if !args.is_empty() {
                    self.error(
                        "NX0206",
                        format!("`channel` expects 0 arguments, got {}", args.len()),
                        span,
                    );
                }
                for arg in args {
                    self.check_expr(arg, None);
                }
                if !matches!(expected, Some(Ty::Named { name, .. }) if name == "Channel") {
                    self.error_help(
                        "NX0204",
                        "cannot infer the channel element type",
                        span,
                        "annotate the binding, e.g. `let ch: Channel<i64> = channel();`",
                    );
                }
                channel_ty(expected)
            }
        }
    }

    /// Check a zero-argument runtime method call; extra arguments are
    /// still checked so their own errors surface.
    fn check_no_args(&mut self, name: &Ident, args: &[Expr], span: Span) {
        if !args.is_empty() {
            self.error(
                "NX0206",
                format!("`{}` expects 0 arguments, got {}", name.name, args.len()),
                span,
            );
        }
        for arg in args {
            self.check_expr(arg, None);
        }
    }

    /// Check a one-integer-argument runtime method call (a timeout
    /// in milliseconds; negative values behave as zero).
    fn check_timeout_arg(&mut self, name: &Ident, args: &[Expr], span: Span) {
        if args.len() != 1 {
            self.error(
                "NX0206",
                format!("`{}` expects 1 argument, got {}", name.name, args.len()),
                span,
            );
        }
        for arg in args {
            let ty = self.check_expr(arg, None);
            if !ty.is_integer() && !ty.is_unknown() {
                self.error(
                    "NX0204",
                    format!(
                        "`{}` expects an integer timeout in milliseconds, found {ty}",
                        name.name
                    ),
                    arg.span,
                );
            }
        }
    }

    /// Methods on builtin runtime types (`Channel<T>`, task handles).
    /// Returns `None` when the receiver is not such a type. Besides
    /// the original `send`/`recv`/`close`/`clone` and `cancel`/`is_done`, the
    /// structured-concurrency timeouts live here: `try_recv()`,
    /// `recv_timeout(ms)` and `await_timeout(ms)`, all returning an
    /// `Option` (`None` on timeout / closed-empty channel).
    #[allow(clippy::too_many_lines)]
    fn check_runtime_method(
        &mut self,
        base_ty: &Ty,
        name: &Ident,
        args: &[Expr],
        span: Span,
    ) -> Option<Ty> {
        match deref_ty(base_ty) {
            Ty::TaskHandle(inner) => Some(match name.name.as_str() {
                "cancel" | "is_done" => {
                    self.check_no_args(name, args, span);
                    Ty::Bool
                }
                "await_timeout" => {
                    // Consumes the handle like `await`: on timeout
                    // the task is cancelled and the handle is gone,
                    // so a borrowed receiver cannot be allowed (the
                    // result would be moved out twice).
                    if !matches!(base_ty, Ty::TaskHandle(_)) {
                        self.error_help(
                            "NX0217",
                            "`await_timeout` consumes the task handle".to_owned(),
                            name.span,
                            "call it on an owned handle, not a reference; on timeout the task is cancelled",
                        );
                    }
                    self.check_timeout_arg(name, args, span);
                    Ty::Named {
                        name: "Option".to_owned(),
                        args: vec![*inner],
                    }
                }
                _ => {
                    self.error_suggest(
                        "NX0212",
                        format!("task handle has no method `{}`", name.name),
                        name.span,
                        &name.name,
                        ["cancel", "is_done", "await_timeout"],
                        "task handles support `cancel()`, `is_done()` and `await_timeout(ms)`; use `await` for the result",
                    );
                    for arg in args {
                        self.check_expr(arg, None);
                    }
                    Ty::Unknown
                }
            }),
            Ty::Named {
                name: type_name,
                args: type_args,
            } if type_name == "Channel" => {
                let element = type_args.first().cloned().unwrap_or(Ty::Unknown);
                Some(match name.name.as_str() {
                    "send" => {
                        if args.len() != 1 {
                            self.error(
                                "NX0206",
                                format!("`send` expects 1 argument, got {}", args.len()),
                                span,
                            );
                        }
                        for arg in args {
                            let got = self.check_expr(arg, Some(&element));
                            if !got.compatible_with(&element) {
                                self.error(
                                    "NX0204",
                                    format!("channel element type is {element}, found {got}"),
                                    arg.span,
                                );
                            }
                        }
                        Ty::Bool
                    }
                    "recv" => {
                        self.check_no_args(name, args, span);
                        element
                    }
                    "try_recv" => {
                        self.check_no_args(name, args, span);
                        Ty::Named {
                            name: "Option".to_owned(),
                            args: vec![element],
                        }
                    }
                    "recv_timeout" => {
                        self.check_timeout_arg(name, args, span);
                        Ty::Named {
                            name: "Option".to_owned(),
                            args: vec![element],
                        }
                    }
                    "close" => {
                        self.check_no_args(name, args, span);
                        Ty::Unit
                    }
                    "clone" => {
                        self.check_no_args(name, args, span);
                        Ty::Named {
                            name: "Channel".to_owned(),
                            args: vec![element],
                        }
                    }
                    _ => {
                        self.error_suggest(
                            "NX0212",
                            format!("channel has no method `{}`", name.name),
                            name.span,
                            &name.name,
                            ["send", "recv", "try_recv", "recv_timeout", "close", "clone"],
                            "channels support `send(value)`, `recv()`, `try_recv()`, `recv_timeout(ms)`, `close()` and `clone()`",
                        );
                        for arg in args {
                            self.check_expr(arg, None);
                        }
                        Ty::Unknown
                    }
                })
            }
            Ty::Named {
                name: type_name,
                args: type_args,
            } if type_name == "Future" => {
                let element = type_args.first().cloned().unwrap_or(Ty::Unknown);
                Some(if name.name == "spawn" {
                    // Consumes the future and starts it eagerly.
                    if !matches!(base_ty, Ty::Named { name, .. } if name == "Future") {
                        self.error_help(
                            "NX0217",
                            "`spawn()` consumes the future".to_owned(),
                            name.span,
                            "call it on an owned `Future<T>`, not a reference",
                        );
                    }
                    self.check_no_args(name, args, span);
                    Ty::TaskHandle(Box::new(element))
                } else {
                    self.error_suggest(
                            "NX0212",
                            format!("future has no method `{}`", name.name),
                            name.span,
                            &name.name,
                            ["spawn"],
                            "a `Future<T>` supports `spawn()` to start it eagerly; use `await` to start it and collect the result",
                        );
                    for arg in args {
                        self.check_expr(arg, None);
                    }
                    Ty::Unknown
                })
            }
            _ => None,
        }
    }

    #[allow(clippy::too_many_lines)]
    fn check_method_call(
        &mut self,
        base: &Expr,
        name: &Ident,
        args: &[Expr],
        span: Span,
        callee_span: Span,
    ) -> Ty {
        let base_ty = self.check_expr(base, None);
        if let Some(ty) = self.check_runtime_method(&base_ty, name, args, span) {
            return ty;
        }
        let dyn_trait = match deref_ty(&base_ty) {
            Ty::Dyn(trait_name) => Some(trait_name),
            ref ty => ty.box_dyn_trait().map(str::to_owned),
        };
        if let Some(trait_name) = dyn_trait {
            // Receiver mutability: the reference directly wrapping
            // `dyn`/`Box<dyn>` (`&&dyn` is shared even if the outer
            // ref is mut), or an owned box in a mutable place (a
            // temporary box may also be mutated).
            let receiver_mutable = match &base_ty {
                Ty::Reference { mutable, inner }
                    if matches!(&**inner, Ty::Dyn(_)) || inner.is_box_dyn() =>
                {
                    *mutable
                }
                ty if ty.is_box_dyn() => {
                    let is_place = matches!(
                        base.kind,
                        ExprKind::Path(_)
                            | ExprKind::Field { .. }
                            | ExprKind::Index { .. }
                            | ExprKind::Unary {
                                op: UnaryOp::Deref,
                                ..
                            }
                    );
                    !is_place || self.check_place(base).1
                }
                _ => false,
            };
            let methods = match self.symbols.get(&trait_name) {
                Some(Symbol::Trait { methods, .. }) => methods.clone(),
                _ => Vec::new(),
            };
            if let Some(sig) = methods.iter().find(|m| m.name == name.name) {
                let sig = sig.clone();
                let needs_mut = matches!(
                    sig.params.first().map(|(_, ty, _)| ty),
                    Some(Ty::Reference { mutable: true, .. })
                );
                if needs_mut && !receiver_mutable {
                    self.error_help(
                            "NX0231",
                            format!(
                                "method `{}` of trait `{trait_name}` takes `self: &mut Self`, but the trait object is &dyn {trait_name}",
                                name.name
                            ),
                            name.span,
                            "use a &mut dyn trait object, or declare the box with `var`, to call &mut self methods",
                        );
                }
                return self.check_call_args(&sig, args, span, 1);
            }
            {
                let candidates: Vec<String> = methods.iter().map(|m| m.name.clone()).collect();
                self.error_suggest(
                    "NX0212",
                    format!("trait `{trait_name}` has no method `{}`", name.name),
                    name.span,
                    &name.name,
                    candidates.iter().map(String::as_str),
                    "only trait methods are callable through a trait object",
                );
                for arg in args {
                    self.check_expr(arg, None);
                }
                return Ty::Unknown;
            }
        }
        let receiver_ty = deref_ty(&base_ty);
        let type_name = impl_type_name(&receiver_ty);
        if let Some(type_name) = &type_name {
            if let Some(sig) = self
                .methods
                .get(type_name)
                .and_then(|ms| ms.iter().find(|m| m.name == name.name).cloned())
            {
                let skip = usize::from(sig.params.first().is_some_and(|(n, _, _)| n == "self"));
                let mut seed: HashMap<String, Ty> = HashMap::new();
                if skip == 1 {
                    infer_generics(&sig.params[0].1, &base_ty, &sig.generics, &mut seed);
                }
                return self.check_call_args_seeded(&sig, args, span, skip, seed);
            }
            // No inherent/trait-impl method on this type. A trait
            // declaring the method only makes the call valid when
            // the receiver is a generic parameter bounded by that
            // trait (static dispatch: monomorphization rewrites
            // `T::method` to the concrete `Type::method`).
            let mut candidates: Vec<(String, FnSig)> = self
                .symbols
                .iter()
                .filter_map(|(trait_name, sym)| match sym {
                    Symbol::Trait { methods, .. } => methods
                        .iter()
                        .find(|m| m.name == name.name)
                        .map(|sig| (trait_name.clone(), sig.clone())),
                    _ => None,
                })
                .collect();
            candidates.sort_by(|a, b| a.0.cmp(&b.0));
            if !candidates.is_empty() && !receiver_ty.contains_unknown() {
                if self.is_generic_param(&receiver_ty) {
                    let param = type_name.clone();
                    let bound_traits: Vec<String> = self
                        .generic_bounds
                        .iter()
                        .filter(|(p, _)| p == &param)
                        .flat_map(|(_, bounds)| bounds.iter())
                        .filter_map(|bound| match bound {
                            Bound::Trait(trait_name) => Some(trait_name.clone()),
                            _ => None,
                        })
                        .collect();
                    let applicable: Vec<&(String, FnSig)> = candidates
                        .iter()
                        .filter(|(trait_name, _)| bound_traits.contains(trait_name))
                        .collect();
                    match applicable.as_slice() {
                        [(trait_name, sig)] => {
                            let sig = substitute_self(sig, trait_name, &receiver_ty);
                            let skip = usize::from(
                                sig.params.first().is_some_and(|(n, _, _)| n == "self"),
                            );
                            return self.check_call_args(&sig, args, span, skip);
                        }
                        [] => {
                            let trait_names = candidates
                                .iter()
                                .map(|(t, _)| format!("`{t}`"))
                                .collect::<Vec<_>>()
                                .join(", ");
                            self.error_help(
                                "NX0212",
                                format!(
                                    "type parameter `{param}` has no method `{}`",
                                    name.name
                                ),
                                name.span,
                                format!(
                                    "method `{}` is declared by trait {trait_names}; add the bound, e.g. `<{param}: {}>`",
                                    name.name, candidates[0].0
                                ),
                            );
                        }
                        _ => {
                            let trait_names = applicable
                                .iter()
                                .map(|(t, _)| format!("`{t}`"))
                                .collect::<Vec<_>>()
                                .join(", ");
                            self.error_help(
                                "NX0212",
                                format!(
                                    "method `{}` is ambiguous for type parameter `{param}`: declared by traits {trait_names}",
                                    name.name
                                ),
                                name.span,
                                "bound the parameter by only one of these traits; there is no qualified-call disambiguation yet",
                            );
                        }
                    }
                    for arg in args {
                        self.check_expr(arg, None);
                    }
                    return Ty::Unknown;
                }
                // Concrete receiver without an impl: name the trait
                // instead of falling through to a field error (or,
                // as before, silently accepting the call and failing
                // in a backend).
                let (trait_name, _) = &candidates[0];
                self.error_help(
                    "NX0212",
                    format!(
                        "type {receiver_ty} does not implement trait `{trait_name}`, which declares method `{}`",
                        name.name
                    ),
                    name.span,
                    format!(
                        "add `impl {trait_name} for {receiver_ty} {{ ... }}` with a `{}` method",
                        name.name
                    ),
                );
                for arg in args {
                    self.check_expr(arg, None);
                }
                return Ty::Unknown;
            }
        }
        // Field holding a function value?
        let field_ty = self.field_type(&base_ty, name, span);
        // HIR reads the callee expression's recorded type to build the
        // indirect call; the field expression itself was never checked
        // as a standalone expression.
        self.expr_types
            .insert((callee_span.start, callee_span.end), field_ty.clone());
        match field_ty {
            Ty::FnPointer {
                extern_c,
                params,
                ret,
            } => {
                if extern_c {
                    self.require_unsafe("calling a C function pointer", span);
                }
                let sig = FnSig::plain(
                    name.name.clone(),
                    params
                        .into_iter()
                        .map(|t| (String::new(), t, false))
                        .collect(),
                    *ret,
                    false,
                    Vec::new(),
                    span,
                );
                self.check_call_args(&sig, args, span, 0)
            }
            Ty::Fn { params, ret, .. } => {
                let sig = FnSig::plain(
                    name.name.clone(),
                    params
                        .into_iter()
                        .map(|t| (String::new(), t, false))
                        .collect(),
                    *ret,
                    false,
                    Vec::new(),
                    span,
                );
                self.check_call_args(&sig, args, span, 0)
            }
            Ty::Unknown => {
                for arg in args {
                    self.check_expr(arg, None);
                }
                Ty::Unknown
            }
            other => {
                self.error(
                    "NX0213",
                    format!("field `{}` of type {other} is not callable", name.name),
                    name.span,
                );
                for arg in args {
                    self.check_expr(arg, None);
                }
                Ty::Unknown
            }
        }
    }

    /// Check a closure literal. Parameter types come from annotations
    /// or the expected `fn(...) -> ...` type; the return type from an
    /// annotation, the expected type, or the body. Captures are
    /// recorded by `record_capture` while the body is checked.
    #[allow(clippy::too_many_lines)]
    fn check_closure(&mut self, closure: &Closure, expected: Option<&Ty>, span: Span) -> Ty {
        let recursive_candidate = if self.closure_contexts.is_empty() {
            self.recursive_closure_name.clone()
        } else {
            None
        };
        let (expected_params, expected_ret) = match expected {
            Some(
                Ty::FnPointer {
                    extern_c: false,
                    params,
                    ret,
                }
                | Ty::Fn { params, ret, .. },
            ) => (Some(params.clone()), Some((**ret).clone())),
            Some(Ty::FnPointer { extern_c: true, .. }) => {
                self.error_help(
                    "NX0228",
                    "a closure cannot be used as an `extern \"C\"` function pointer",
                    span,
                    "closures capture an environment and have no C ABI; pass a named function, or change the parameter type to `fn(...) -> ...`",
                );
                (None, None)
            }
            _ => (None, None),
        };
        if let Some(params) = &expected_params {
            if params.len() != closure.params.len() {
                self.error(
                    "NX0228",
                    format!(
                        "closure takes {} parameter(s), but the expected function type takes {}",
                        closure.params.len(),
                        params.len()
                    ),
                    span,
                );
            }
        }
        let mut param_tys: Vec<(String, Ty, bool)> = Vec::new();
        for (index, param) in closure.params.iter().enumerate() {
            if param_tys.iter().any(|(n, _, _)| n == &param.name.name) {
                self.error(
                    "NX0203",
                    format!("duplicate closure parameter `{}`", param.name.name),
                    param.name.span,
                );
            }
            let annotated = param.ty.as_ref().map(|t| self.resolve_type(t));
            let expected_ty = expected_params
                .as_ref()
                .and_then(|params| params.get(index).cloned())
                .filter(|ty| !self.is_inference_var(ty));
            let ty = match (annotated, expected_ty) {
                (Some(annotated), Some(expected_ty)) => {
                    if !annotated.compatible_with(&expected_ty)
                        && !expected_ty.compatible_with(&annotated)
                    {
                        self.error(
                            "NX0204",
                            format!(
                                "closure parameter `{}` is annotated {annotated}, but the expected function type takes {expected_ty}",
                                param.name.name
                            ),
                            param.span,
                        );
                    }
                    annotated
                }
                (Some(annotated), None) => annotated,
                (None, Some(expected_ty)) => expected_ty,
                (None, None) => {
                    self.error_help(
                        "NX0228",
                        format!(
                            "cannot infer the type of closure parameter `{}`",
                            param.name.name
                        ),
                        param.span,
                        format!(
                            "annotate it, e.g. `|{}: i64| ...`, or use the closure where a `fn(...) -> ...` type is expected",
                            param.name.name
                        ),
                    );
                    Ty::Unknown
                }
            };
            param_tys.push((param.name.name.clone(), ty, param.mutable));
        }
        let explicit_ret = closure.return_type.as_ref().map(|t| self.resolve_type(t));
        if let (Some(explicit), Some(expected_ret)) = (&explicit_ret, &expected_ret) {
            if !self.contains_inference_var(expected_ret) && !explicit.compatible_with(expected_ret)
            {
                self.error(
                    "NX0204",
                    format!(
                        "closure return type is annotated {explicit}, but the expected function type returns {expected_ret}"
                    ),
                    span,
                );
            }
        }
        // A return type still mentioning a callee type variable must
        // be inferred from the body instead of adopted verbatim.
        let known_ret = explicit_ret.clone().or_else(|| {
            expected_ret
                .clone()
                .filter(|ret| !self.contains_inference_var(ret))
        });
        let body_expected = known_ret.clone().or_else(|| expected_ret.clone());

        let saved_return = self
            .current_return
            .replace(known_ret.clone().unwrap_or(Ty::Unknown));
        let saved_loop = std::mem::replace(&mut self.loop_depth, 0);
        let saved_unsafe = std::mem::replace(&mut self.unsafe_depth, 0);
        self.closure_contexts.push(ClosureContext {
            base_depth: self.scopes.len(),
            captures: Vec::new(),
            returns: Vec::new(),
        });
        self.scopes.push(HashMap::new());
        for (name, ty, mutable) in &param_tys {
            if let Some(scope) = self.scopes.last_mut() {
                scope.insert(
                    name.clone(),
                    Binding {
                        ty: ty.clone(),
                        mutable: *mutable,
                    },
                );
            }
        }
        let (body_ty, body_has_value) = match &closure.body {
            ClosureBody::Expr(expr) => (
                self.check_expr(expr, body_expected.as_ref()),
                !expr_definitely_returns(expr),
            ),
            ClosureBody::Block(block) => {
                let ty = self.check_block(block, body_expected.as_ref());
                (ty, block.tail.is_some())
            }
        };
        self.scopes.pop();
        let context = self.closure_contexts.pop().unwrap_or(ClosureContext {
            base_depth: 0,
            captures: Vec::new(),
            returns: Vec::new(),
        });
        self.current_return = saved_return;
        self.loop_depth = saved_loop;
        self.unsafe_depth = saved_unsafe;

        let ret = if let Some(known) = known_ret.clone() {
            if body_has_value && !body_ty.is_unknown() && !body_ty.compatible_with(&known) {
                self.error(
                    "NX0211",
                    format!("closure body has type {body_ty}, but the closure returns {known}"),
                    span,
                );
            }
            if !body_has_value
                && known != Ty::Unit
                && context.returns.is_empty()
                && matches!(closure.body, ClosureBody::Block(_))
            {
                self.error_help(
                    "NX0211",
                    format!(
                        "closure declares return type {known} but may finish without returning a value"
                    ),
                    span,
                    "add a `return` statement or a final expression of the return type",
                );
            }
            known
        } else if body_has_value && !body_ty.is_unknown() {
            body_ty
        } else if let Some((_, first)) = context.returns.first() {
            first.clone()
        } else {
            Ty::Unit
        };
        if known_ret.is_none() {
            for (return_span, return_ty) in &context.returns {
                if !return_ty.compatible_with(&ret) && !ret.compatible_with(return_ty) {
                    self.error(
                        "NX0211",
                        format!("closure returns {return_ty} here, but its body type is {ret}"),
                        *return_span,
                    );
                }
            }
        }
        if ty_contains_reference_value(&ret) {
            self.error_help(
                "NX0228",
                format!("a closure cannot return a reference (found {ret})"),
                span,
                "return an owned value; references into captures or parameters cannot outlive the call in this version",
            );
        }
        let ty = Ty::FnPointer {
            extern_c: false,
            params: param_tys.iter().map(|(_, ty, _)| ty.clone()).collect(),
            ret: Box::new(ret.clone()),
        };
        self.closures.insert(
            (span.start, span.end),
            ClosureInfo {
                params: param_tys,
                ret,
                recursive_name: recursive_candidate
                    .filter(|name| context.captures.iter().any(|c| &c.name == name)),
                captures: context.captures,
            },
        );
        ty
    }

    /// Generic vector intrinsics (`__nexa_vec_push` etc.): `T` is
    /// inferred from the borrowed vector first argument.
    fn check_generic_vec_call(
        &mut self,
        op: intrinsics::GenericVecOp,
        args: &[Expr],
        span: Span,
    ) -> Ty {
        use intrinsics::GenericVecOp as Op;
        let (name, arity, mutable) = match op {
            Op::Len => ("__nexa_vec_len", 1, false),
            Op::Push => ("__nexa_vec_push", 2, true),
            Op::Pop => ("__nexa_vec_pop", 1, true),
            Op::Set => ("__nexa_vec_set", 3, true),
            Op::Swap => ("__nexa_vec_swap", 3, true),
        };
        if args.len() != arity {
            self.error(
                "NX0206",
                format!("`{name}` expects {arity} argument(s), got {}", args.len()),
                span,
            );
            for arg in args {
                self.check_expr(arg, None);
            }
            return Ty::Unknown;
        }
        let vector_ty = self.check_expr(&args[0], None);
        let element = match &vector_ty {
            Ty::Reference { mutable: m, inner } => match &**inner {
                Ty::Named { name: n, args: a } if n == "Vector" => {
                    if mutable && !m {
                        self.error(
                            "NX0222",
                            format!("`{name}` needs `&mut Vector<T>`, found {vector_ty}"),
                            args[0].span,
                        );
                    }
                    a.first().cloned().unwrap_or(Ty::Unknown)
                }
                _ => {
                    self.error(
                        "NX0204",
                        format!("`{name}` expects a borrowed Vector, found {vector_ty}"),
                        args[0].span,
                    );
                    Ty::Unknown
                }
            },
            Ty::Unknown => Ty::Unknown,
            other => {
                self.error(
                    "NX0204",
                    format!("`{name}` expects a borrowed Vector, found {other}"),
                    args[0].span,
                );
                Ty::Unknown
            }
        };
        let i64_ty = Ty::Int(IntTy::I64);
        let rest: Vec<Ty> = match op {
            Op::Len | Op::Pop => Vec::new(),
            Op::Push => vec![element.clone()],
            Op::Set => vec![i64_ty.clone(), element.clone()],
            Op::Swap => vec![i64_ty.clone(), i64_ty],
        };
        for (arg, expected) in args[1..].iter().zip(rest.iter()) {
            let got = self.check_expr(arg, Some(expected));
            if !got.compatible_with(expected) {
                self.error(
                    "NX0204",
                    format!("argument to `{name}` has type {got}, expected {expected}"),
                    arg.span,
                );
            }
        }
        match op {
            Op::Len => Ty::Int(IntTy::I64),
            Op::Pop => element,
            Op::Push | Op::Set | Op::Swap => Ty::Unit,
        }
    }

    fn check_spawn(&mut self, inner: &Expr, span: Span, lazy: bool) -> Ty {
        if let ExprKind::Call { callee, args } = &inner.kind {
            if let ExprKind::Path(path) = &callee.kind {
                if path.segments.len() == 1 {
                    if let Some(Symbol::Fn(sig)) = self.symbols.get(path.last()).cloned() {
                        if sig.is_task || sig.is_async {
                            let ret = self.check_call_args(&sig, args, inner.span, 0);
                            return if lazy {
                                Ty::Named {
                                    name: "Future".to_owned(),
                                    args: vec![ret],
                                }
                            } else {
                                Ty::TaskHandle(Box::new(ret))
                            };
                        }
                        self.error_help(
                            "NX0217",
                            format!("`{}` is not a task function", sig.name),
                            span,
                            if lazy {
                                "only `task fn` and `async fn` functions can be made lazy"
                            } else {
                                "only `task fn` and `async fn` functions can be spawned"
                            },
                        );
                        self.check_call_args(&sig, args, inner.span, 0);
                        return Ty::Unknown;
                    }
                }
            }
        }
        self.error_help(
            "NX0217",
            if lazy {
                "lazy expects a call to a task or async function, e.g. `lazy worker(1)`"
            } else {
                "spawn expects a call to a task or async function, e.g. `spawn worker(1)`"
            },
            span,
            "declare the function with `task fn` (or `async fn`) and spawn a call to it",
        );
        self.check_expr(inner, None);
        Ty::Unknown
    }

    fn require_unsafe(&mut self, what: &str, span: Span) {
        if self.unsafe_depth == 0 {
            self.error_help(
                "NX0404",
                format!("{what} requires an unsafe block"),
                span,
                "wrap it in `unsafe { ... }` after checking the pointer/contract",
            );
        }
    }

    fn check_cast(&mut self, from: &Ty, to: &Ty, span: Span) {
        if from.contains_unknown() || to.contains_unknown() || from == to {
            return;
        }
        if from.contains_dyn() || to.contains_dyn() {
            // Legal dyn casts are the explicit coercions:
            // `&value as &dyn Trait` (or `&mut` forms / reborrow),
            // `&boxed as &dyn Trait`, and `value as Box<dyn Trait>`.
            let info = match (from, to) {
                (
                    Ty::Reference {
                        mutable: from_mut,
                        inner: from_inner,
                    },
                    Ty::Reference {
                        mutable: to_mut,
                        inner: to_inner,
                    },
                ) => match (&**from_inner, &**to_inner) {
                    (Ty::Dyn(a), Ty::Dyn(b)) if a == b && (!to_mut || *from_mut) => {
                        Some(DynCoercionInfo {
                            trait_name: b.clone(),
                            concrete_ty: (**from_inner).clone(),
                            mutable: *to_mut,
                            kind: DynCoercionKind::Borrow,
                        })
                    }
                    (concrete, Ty::Dyn(trait_name))
                        if concrete.box_dyn_trait() == Some(trait_name.as_str())
                            && (!to_mut || *from_mut) =>
                    {
                        Some(DynCoercionInfo {
                            trait_name: trait_name.clone(),
                            concrete_ty: concrete.clone(),
                            mutable: *to_mut,
                            kind: DynCoercionKind::BorrowBox,
                        })
                    }
                    (concrete, Ty::Dyn(trait_name))
                        if (!to_mut || *from_mut)
                            && self
                                .bound_satisfied(concrete, &Bound::Trait(trait_name.clone())) =>
                    {
                        Some(DynCoercionInfo {
                            trait_name: trait_name.clone(),
                            concrete_ty: concrete.clone(),
                            mutable: *to_mut,
                            kind: DynCoercionKind::Borrow,
                        })
                    }
                    _ => None,
                },
                (concrete, to_ty) => match to_ty.box_dyn_trait() {
                    Some(trait_name)
                        if !concrete.contains_dyn()
                            && !matches!(concrete, Ty::Reference { .. })
                            && self.bound_satisfied(
                                concrete,
                                &Bound::Trait(trait_name.to_owned()),
                            ) =>
                    {
                        Some(DynCoercionInfo {
                            trait_name: trait_name.to_owned(),
                            concrete_ty: concrete.clone(),
                            mutable: true,
                            kind: DynCoercionKind::OwnedBox,
                        })
                    }
                    _ => None,
                },
            };
            if let Some(info) = info {
                self.dyn_coercions.insert((span.start, span.end), info);
            } else {
                self.error_help(
                    "NX0231",
                    format!("cannot cast {from} to {to}"),
                    span,
                    "trait-object casts are `&value as &dyn Trait`, `&boxed as &dyn Trait`, and `value as Box<dyn Trait>`, where the type implements the trait",
                );
            }
            return;
        }
        let numeric = |t: &Ty| t.is_numeric() || *t == Ty::Char || *t == Ty::Bool;
        // Closures are fat values with an environment: they cannot be
        // cast to or from a raw pointer or a C function pointer.
        let closure_cast = contains_closure_ty(from) || contains_closure_ty(to);
        let ok = !closure_cast
            && ((numeric(from) && numeric(to))
                || (from.is_pointer() && to.is_pointer())
                || (from.is_pointer() && matches!(to, Ty::Int(IntTy::Usize | IntTy::Isize)))
                || (matches!(from, Ty::Int(IntTy::Usize | IntTy::Isize)) && to.is_pointer())
                || (matches!(from, Ty::Reference { .. }) && to.is_pointer())
                || (matches!(from, Ty::Fn { .. }) && matches!(to, Ty::FnPointer { .. }))
                || (matches!(from, Ty::FnPointer { .. }) && to.is_pointer())
                || (from.is_pointer() && matches!(to, Ty::FnPointer { .. })));
        if !ok {
            self.error("NX0208", format!("cannot cast {from} to {to}"), span);
            return;
        }
        if from.is_pointer() || to.is_pointer() || matches!(from, Ty::Reference { .. }) {
            self.require_unsafe("a raw pointer cast", span);
        }
    }

    fn check_neg(&mut self, operand: &Expr, expected: Option<&Ty>, span: Span) -> Ty {
        if let ExprKind::IntLiteral(raw) = &operand.kind {
            let ty = self.check_int_literal(raw, expected, true, operand.span);
            if let Ty::Int(int) = ty {
                if !int.is_signed() {
                    self.error(
                        "NX0208",
                        format!(
                            "cannot negate an unsigned value of type {int}",
                            int = int.name()
                        ),
                        span,
                    );
                }
            }
            return ty;
        }
        let ty = self.check_expr(operand, expected);
        if ty.is_numeric() || ty.is_unknown() {
            if matches!(ty, Ty::Int(i) if !i.is_signed()) {
                self.error(
                    "NX0208",
                    format!("cannot negate an unsigned value of type {ty}"),
                    span,
                );
            }
            ty
        } else {
            self.error(
                "NX0208",
                format!("unary `-` requires a numeric operand, found {ty}"),
                span,
            );
            Ty::Unknown
        }
    }

    fn check_unary(
        &mut self,
        op: UnaryOp,
        operand: &Expr,
        expected: Option<&Ty>,
        span: Span,
    ) -> Ty {
        match op {
            UnaryOp::Neg => self.check_neg(operand, expected, span),
            UnaryOp::Not => {
                let ty = self.check_expr(operand, Some(&Ty::Bool));
                if ty != Ty::Bool && !ty.is_unknown() {
                    self.error(
                        "NX0208",
                        format!("unary `!` requires a bool operand, found {ty}"),
                        span,
                    );
                }
                Ty::Bool
            }
            UnaryOp::BitNot => {
                let ty = self.check_expr(operand, None);
                if ty.is_integer() || ty.is_unknown() {
                    ty
                } else {
                    self.error(
                        "NX0208",
                        format!("unary `~` requires an integer operand, found {ty}"),
                        span,
                    );
                    Ty::Unknown
                }
            }
            UnaryOp::Borrow => {
                let ty = self.check_expr(operand, None);
                Ty::Reference {
                    mutable: false,
                    inner: Box::new(ty),
                }
            }
            UnaryOp::BorrowMut => {
                let (ty, mutable) = self.check_place(operand);
                if !mutable && !ty.is_unknown() {
                    self.error_help(
                        "NX0222",
                        "cannot borrow an immutable value as mutable",
                        span,
                        "declare the binding with `var` to borrow it mutably",
                    );
                }
                Ty::Reference {
                    mutable: true,
                    inner: Box::new(ty),
                }
            }
            UnaryOp::Deref => {
                let ty = self.check_expr(operand, None);
                match ty {
                    Ty::Reference { inner, .. } if matches!(&*inner, Ty::Dyn(_)) => {
                        self.error_help(
                            "NX0231",
                            format!("cannot dereference trait object {inner}"),
                            span,
                            "a trait object is unsized; call a trait method on it instead",
                        );
                        Ty::Unknown
                    }
                    Ty::Reference { inner, .. } => *inner,
                    Ty::Pointer { inner, .. } => {
                        self.require_unsafe("dereferencing a raw pointer", span);
                        *inner
                    }
                    Ty::Unknown => Ty::Unknown,
                    other => {
                        self.error(
                            "NX0222",
                            format!("cannot dereference a value of type {other}"),
                            span,
                        );
                        Ty::Unknown
                    }
                }
            }
        }
    }

    /// Type and mutability of an assignable/borrowable place.
    fn check_place(&mut self, expr: &Expr) -> (Ty, bool) {
        let (ty, mutable) = self.check_place_inner(expr);
        self.expr_types
            .insert((expr.span.start, expr.span.end), ty.clone());
        (ty, mutable)
    }

    fn check_place_inner(&mut self, expr: &Expr) -> (Ty, bool) {
        match &expr.kind {
            ExprKind::Path(path) if path.segments.len() == 1 => {
                if let Some((binding, depth)) = self.lookup_with_depth(path.last()) {
                    let name = path.last().to_owned();
                    self.record_capture(&name, &binding, depth);
                    (binding.ty, binding.mutable)
                } else if matches!(self.symbols.get(path.last()), Some(Symbol::Const { .. })) {
                    let ty = self.check_path_expr(path, None);
                    (ty, false)
                } else {
                    (self.check_expr(expr, None), false)
                }
            }
            ExprKind::Field { base, name } => {
                let (base_ty, base_mutable) = self.check_place(base);
                if let Ty::Pointer { mutable, .. } = base_ty {
                    self.require_unsafe("accessing a field through a raw pointer", expr.span);
                    let ty = self.field_type(&base_ty, name, expr.span);
                    return (ty, mutable);
                }
                let ty = self.field_type(&base_ty, name, expr.span);
                // A field reached through `&mut T` is assignable even
                // when the reference binding itself is immutable
                // (e.g. `self.n += 1` in a `&mut Self` method).
                let mutable = match &base_ty {
                    Ty::Reference { mutable, .. } => *mutable,
                    _ => base_mutable,
                };
                (ty, mutable)
            }
            ExprKind::Index { base, index } => {
                let (base_ty, base_mutable) = self.check_place(base);
                let index_ty = self.check_expr(index, Some(&Ty::Int(IntTy::Usize)));
                if !index_ty.is_integer() && !index_ty.is_unknown() {
                    self.error(
                        "NX0214",
                        format!("index must be an integer, found {index_ty}"),
                        index.span,
                    );
                }
                if base_ty.is_pointer() {
                    self.require_unsafe("indexing a raw pointer", expr.span);
                }
                let pointer_mutable = match &base_ty {
                    Ty::Pointer { mutable, .. } | Ty::Reference { mutable, .. } => Some(*mutable),
                    _ => None,
                };
                let ty = match deref_ty(&base_ty) {
                    _ if base_ty.is_pointer() => deref_ty(&base_ty),
                    Ty::Array { element, .. } => *element,
                    Ty::Named { name, args } if name == "Vector" => {
                        args.first().cloned().unwrap_or(Ty::Unknown)
                    }
                    Ty::Unknown => Ty::Unknown,
                    other => {
                        self.error(
                            "NX0214",
                            format!("value of type {other} cannot be indexed"),
                            base.span,
                        );
                        Ty::Unknown
                    }
                };
                (ty, pointer_mutable.unwrap_or(base_mutable))
            }
            ExprKind::Unary {
                op: UnaryOp::Deref,
                operand,
            } => {
                let ty = self.check_expr(operand, None);
                match ty {
                    Ty::Reference { inner, .. } if matches!(&*inner, Ty::Dyn(_)) => {
                        self.error_help(
                            "NX0231",
                            format!("cannot dereference trait object {inner}"),
                            expr.span,
                            "a trait object is unsized; call a trait method on it instead",
                        );
                        (Ty::Unknown, false)
                    }
                    Ty::Reference { mutable, inner } => (*inner, mutable),
                    Ty::Pointer { mutable, inner } => {
                        self.require_unsafe("dereferencing a raw pointer", expr.span);
                        (*inner, mutable)
                    }
                    Ty::Unknown => (Ty::Unknown, true),
                    other => {
                        self.error(
                            "NX0222",
                            format!("cannot dereference a value of type {other}"),
                            expr.span,
                        );
                        (Ty::Unknown, false)
                    }
                }
            }
            _ => (self.check_expr(expr, None), false),
        }
    }

    fn check_assign(&mut self, op: AssignOp, target: &Expr, value: &Expr, span: Span) -> Ty {
        let (target_ty, mutable) = self.check_place(target);
        if !mutable && !target_ty.is_unknown() {
            self.error_help(
                "NX0205",
                "cannot assign to an immutable binding",
                target.span,
                "declare it with `var` if it needs to change",
            );
        }
        let got = self.check_expr(value, Some(&target_ty));
        match op {
            AssignOp::Assign => {
                if !got.compatible_with(&target_ty) {
                    self.error(
                        "NX0204",
                        format!("cannot assign {got} to a place of type {target_ty}"),
                        value.span,
                    );
                }
            }
            AssignOp::AddAssign
            | AssignOp::SubAssign
            | AssignOp::MulAssign
            | AssignOp::DivAssign
            | AssignOp::RemAssign => {
                let ok = (op == AssignOp::AddAssign
                    && target_ty == Ty::Str
                    && got.compatible_with(&target_ty))
                    || (target_ty.is_numeric()
                        && got.compatible_with(&target_ty)
                        && (op != AssignOp::RemAssign || target_ty.is_integer()))
                    || (target_ty.is_pointer()
                        && got.is_integer()
                        && matches!(op, AssignOp::AddAssign | AssignOp::SubAssign));
                if !ok && !target_ty.is_unknown() && !got.is_unknown() {
                    self.error(
                        "NX0208",
                        format!(
                            "compound assignment requires matching numeric types, found {target_ty} and {got}"
                        ),
                        span,
                    );
                }
            }
        }
        Ty::Unit
    }

    fn check_add_sub(
        &mut self,
        op: BinaryOp,
        lhs_ty: Ty,
        rhs_ty: Ty,
        same: bool,
        span: Span,
    ) -> Ty {
        use BinaryOp as B;
        if op == B::Add && lhs_ty == Ty::Str && same {
            Ty::Str
        } else if lhs_ty.is_pointer() && rhs_ty.is_integer() {
            self.require_unsafe("pointer arithmetic", span);
            lhs_ty
        } else if op == B::Add && lhs_ty.is_integer() && rhs_ty.is_pointer() {
            self.require_unsafe("pointer arithmetic", span);
            rhs_ty
        } else if op == B::Sub && lhs_ty.is_pointer() && same {
            self.require_unsafe("pointer arithmetic", span);
            Ty::Int(IntTy::Isize)
        } else if lhs_ty.is_numeric() && same {
            lhs_ty
        } else if lhs_ty.is_unknown() || rhs_ty.is_unknown() {
            if lhs_ty.is_unknown() {
                rhs_ty
            } else {
                lhs_ty
            }
        } else {
            self.operand_error(op, &lhs_ty, &rhs_ty, span)
        }
    }

    /// `ptr == null` / `null != ptr`: null adopts the pointer type.
    /// Returns Some(Bool) when the comparison is a null comparison.
    fn check_null_compare(
        &mut self,
        op: BinaryOp,
        lhs: &Expr,
        rhs: &Expr,
        span: Span,
    ) -> Option<Ty> {
        use BinaryOp as B;
        // `ptr == null` / `null != ptr`: null adopts the pointer type.
        let is_null = |e: &Expr| {
            matches!(&e.kind, ExprKind::Path(p) if p.segments.len() == 1 && p.last() == "null")
                && self.lookup("null").is_none()
        };
        if matches!(op, B::Eq | B::NotEq) && (is_null(lhs) || is_null(rhs)) {
            let (ptr_expr, null_expr) = if is_null(lhs) { (rhs, lhs) } else { (lhs, rhs) };
            let ptr_ty = self.check_expr(ptr_expr, None);
            if !ptr_ty.is_pointer() && !ptr_ty.is_unknown() {
                self.error(
                    "NX0404",
                    format!("cannot compare {ptr_ty} with null; only raw pointers are nullable"),
                    span,
                );
            }
            self.check_expr(null_expr, Some(&ptr_ty));
            return Some(Ty::Bool);
        }
        None
    }

    #[allow(clippy::too_many_lines)]
    fn check_binary(
        &mut self,
        op: BinaryOp,
        lhs: &Expr,
        rhs: &Expr,
        expected: Option<&Ty>,
        span: Span,
    ) -> Ty {
        use BinaryOp as B;
        if let Some(ty) = self.check_null_compare(op, lhs, rhs, span) {
            return ty;
        }
        // Literal adoption: an unsuffixed literal takes the other
        // operand's type (or the expected type) instead of defaulting.
        let (lhs_ty, rhs_ty) = if is_unsuffixed_literal(lhs) && !is_unsuffixed_literal(rhs) {
            let rhs_ty = self.check_expr(rhs, expected);
            let lhs_ty = self.check_expr(lhs, Some(&rhs_ty));
            (lhs_ty, rhs_ty)
        } else {
            let lhs_ty = self.check_expr(lhs, expected);
            let rhs_expected = if lhs_ty.is_numeric() || lhs_ty == Ty::Bool {
                Some(lhs_ty.clone())
            } else {
                expected.cloned()
            };
            let rhs_ty = self.check_expr(rhs, rhs_expected.as_ref());
            (lhs_ty, rhs_ty)
        };

        let same = lhs_ty.compatible_with(&rhs_ty) && rhs_ty.compatible_with(&lhs_ty);
        match op {
            B::Add | B::Sub => self.check_add_sub(op, lhs_ty, rhs_ty, same, span),
            B::Mul | B::Div => {
                if lhs_ty.is_numeric() && same {
                    lhs_ty
                } else if lhs_ty.is_unknown() || rhs_ty.is_unknown() {
                    if lhs_ty.is_unknown() {
                        rhs_ty
                    } else {
                        lhs_ty
                    }
                } else {
                    self.operand_error(op, &lhs_ty, &rhs_ty, span)
                }
            }
            B::Rem => {
                if (lhs_ty.is_integer() && same) || lhs_ty.is_unknown() || rhs_ty.is_unknown() {
                    lhs_ty
                } else {
                    self.operand_error(op, &lhs_ty, &rhs_ty, span)
                }
            }
            B::BitAnd | B::BitOr | B::BitXor => {
                if ((lhs_ty.is_integer() || lhs_ty == Ty::Bool) && same)
                    || lhs_ty.is_unknown()
                    || rhs_ty.is_unknown()
                {
                    lhs_ty
                } else {
                    self.operand_error(op, &lhs_ty, &rhs_ty, span)
                }
            }
            B::Shl | B::Shr => {
                if (lhs_ty.is_integer() && (rhs_ty.is_integer() || rhs_ty.is_unknown()))
                    || lhs_ty.is_unknown()
                {
                    lhs_ty
                } else {
                    self.operand_error(op, &lhs_ty, &rhs_ty, span)
                }
            }
            B::Eq | B::NotEq => {
                let generic_eq =
                    self.is_generic_param(&lhs_ty) && self.bound_satisfied(&lhs_ty, &Bound::Eq);
                if lhs_ty.contains_dyn() || rhs_ty.contains_dyn() {
                    self.error_help(
                        "NX0208",
                        "trait objects cannot be compared for equality",
                        span,
                        "compare a value returned by a trait method instead",
                    );
                } else if contains_closure_ty(&lhs_ty) || contains_closure_ty(&rhs_ty) {
                    self.error_help(
                        "NX0228",
                        "closures cannot be compared for equality",
                        span,
                        "compare a captured value or a tag field instead",
                    );
                } else if (!same || (!lhs_ty.is_equatable() && !generic_eq))
                    && !lhs_ty.is_unknown()
                    && !rhs_ty.is_unknown()
                {
                    self.operand_error(op, &lhs_ty, &rhs_ty, span);
                }
                Ty::Bool
            }
            B::Lt | B::LtEq | B::Gt | B::GtEq => {
                let generic_ord =
                    self.is_generic_param(&lhs_ty) && self.bound_satisfied(&lhs_ty, &Bound::Ord);
                if ((!lhs_ty.is_orderable() && !generic_ord) || !same)
                    && !lhs_ty.is_unknown()
                    && !rhs_ty.is_unknown()
                {
                    self.operand_error(op, &lhs_ty, &rhs_ty, span);
                }
                Ty::Bool
            }
            B::And | B::Or => {
                if (lhs_ty != Ty::Bool && !lhs_ty.is_unknown())
                    || (rhs_ty != Ty::Bool && !rhs_ty.is_unknown())
                {
                    self.operand_error(op, &lhs_ty, &rhs_ty, span);
                }
                Ty::Bool
            }
            B::Range | B::RangeInclusive => {
                if lhs_ty.is_integer() && same {
                    Ty::Range {
                        element: Box::new(lhs_ty),
                        inclusive: op == B::RangeInclusive,
                    }
                } else if lhs_ty.is_unknown() || rhs_ty.is_unknown() {
                    Ty::Range {
                        element: Box::new(Ty::Unknown),
                        inclusive: op == B::RangeInclusive,
                    }
                } else {
                    self.operand_error(op, &lhs_ty, &rhs_ty, span)
                }
            }
        }
    }

    fn operand_error(&mut self, op: BinaryOp, lhs: &Ty, rhs: &Ty, span: Span) -> Ty {
        self.error(
            "NX0208",
            format!(
                "operator `{}` cannot be applied to {lhs} and {rhs}",
                op_text(op)
            ),
            span,
        );
        Ty::Unknown
    }
}

fn op_text(op: BinaryOp) -> &'static str {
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

fn is_unsuffixed_literal(expr: &Expr) -> bool {
    match &expr.kind {
        ExprKind::IntLiteral(raw) | ExprKind::FloatLiteral(raw) => {
            split_numeric_suffix(raw).1.is_none()
        }
        ExprKind::Unary {
            op: UnaryOp::Neg,
            operand,
        } => is_unsuffixed_literal(operand),
        _ => false,
    }
}

/// Type of a function used as a value. A generic function infers its
/// type arguments from the expected function type:
/// `let f: fn(i64) -> i64 = identity;`
fn generic_fn_value_ty(sig: &FnSig, expected: Option<&Ty>) -> Ty {
    if !sig.generics.is_empty() {
        if let Some(Ty::Fn { params, ret, .. } | Ty::FnPointer { params, ret, .. }) = expected {
            let mut substitutions: HashMap<String, Ty> = HashMap::new();
            for ((_, param_ty, _), concrete) in sig.params.iter().zip(params.iter()) {
                infer_generics(param_ty, concrete, &sig.generics, &mut substitutions);
            }
            infer_generics(&sig.ret, ret, &sig.generics, &mut substitutions);
            return sig.ty().substitute(&substitutions);
        }
    }
    sig.ty()
}

fn infer_generics(param: &Ty, arg: &Ty, generics: &[String], map: &mut HashMap<String, Ty>) {
    match (param, arg) {
        (Ty::Named { name, args }, _) if args.is_empty() && generics.contains(name) => {
            if !arg.contains_unknown() {
                map.entry(name.clone()).or_insert_with(|| arg.clone());
            }
        }
        (Ty::Named { name: a, args: pa }, Ty::Named { name: b, args: aa }) if a == b => {
            for (p, x) in pa.iter().zip(aa.iter()) {
                infer_generics(p, x, generics, map);
            }
        }
        // A method receiver may be a value where `self` is a
        // reference (or the reverse after borrow adjustment).
        (Ty::Reference { inner: p, .. }, other) if !matches!(other, Ty::Reference { .. }) => {
            infer_generics(p, other, generics, map);
        }
        (other, Ty::Reference { inner: a, .. })
            if !matches!(other, Ty::Reference { .. } | Ty::Named { .. }) =>
        {
            infer_generics(other, a, generics, map);
        }
        (Ty::Reference { inner: p, .. }, Ty::Reference { inner: a, .. })
        | (Ty::Pointer { inner: p, .. }, Ty::Pointer { inner: a, .. })
        | (Ty::Array { element: p, .. }, Ty::Array { element: a, .. })
        | (Ty::Range { element: p, .. }, Ty::Range { element: a, .. })
        | (Ty::TaskHandle(p), Ty::TaskHandle(a)) => {
            infer_generics(p, a, generics, map);
        }
        (Ty::Tuple(p), Ty::Tuple(a)) => {
            for (x, y) in p.iter().zip(a.iter()) {
                infer_generics(x, y, generics, map);
            }
        }
        (
            Ty::Fn {
                params: p, ret: pr, ..
            },
            Ty::Fn {
                params: a, ret: ar, ..
            },
        )
        | (
            Ty::FnPointer {
                params: p, ret: pr, ..
            },
            Ty::FnPointer {
                params: a, ret: ar, ..
            },
        )
        | (
            Ty::FnPointer {
                params: p, ret: pr, ..
            },
            Ty::Fn {
                params: a, ret: ar, ..
            },
        )
        | (
            Ty::Fn {
                params: p, ret: pr, ..
            },
            Ty::FnPointer {
                params: a, ret: ar, ..
            },
        ) => {
            for (x, y) in p.iter().zip(a.iter()) {
                infer_generics(x, y, generics, map);
            }
            infer_generics(pr, ar, generics, map);
        }
        _ => {}
    }
}

impl Analyzer {
    fn check_match(
        &mut self,
        scrutinee: &Expr,
        arms: &[nexa_parser::ast::MatchArm],
        expected: Option<&Ty>,
        span: Span,
    ) -> Ty {
        let scrut_ty = self.check_expr(scrutinee, None);
        let mut result_ty = expected.cloned().unwrap_or(Ty::Unknown);
        let mut covered: Vec<String> = Vec::new();
        let mut has_catch_all = false;
        for arm in arms {
            self.scopes.push(HashMap::new());
            let (variants, catch_all) = self.check_pattern(&arm.pattern, &scrut_ty);
            // A guarded arm may not match at runtime, so it never
            // counts toward exhaustiveness.
            if arm.guard.is_none() {
                covered.extend(variants);
                has_catch_all |= catch_all;
            }
            if let Some(guard) = &arm.guard {
                // Bindings are moved out of the scrutinee before the
                // guard runs; if the guard fails, later arms still
                // need the scrutinee, so only copy bindings may be
                // guarded. (Outer variables are unaffected.)
                let bindings: Vec<(String, Ty)> = self
                    .scopes
                    .last()
                    .map(|scope| {
                        scope
                            .iter()
                            .map(|(name, binding)| (name.clone(), binding.ty.clone()))
                            .collect()
                    })
                    .unwrap_or_default();
                {
                    for (name, ty) in &bindings {
                        if !is_guard_copy(ty) {
                            let (name, ty) = (name.clone(), ty.clone());
                            self.error_help(
                                "NX0227",
                                format!(
                                    "match guard binds `{name}` of non-copy type {ty}"
                                ),
                                arm.pattern.span,
                                "match without a guard and test inside the arm, or bind a copy field",
                            );
                        }
                    }
                }
                let guard_ty = self.check_expr(guard, Some(&Ty::Bool));
                if guard_ty != Ty::Bool && !guard_ty.is_unknown() {
                    self.error(
                        "NX0209",
                        format!("match guard must be bool, found {guard_ty}"),
                        guard.span,
                    );
                }
            }
            let arm_ty = match &arm.body {
                MatchBody::Expr(e) => self.check_expr(e, Some(&result_ty)),
                MatchBody::Block(b) => self.check_block(b, Some(&result_ty)),
            };
            self.scopes.pop();
            // A diverging arm (`{ return ...; }`) never produces the
            // match value, so it does not constrain the result type.
            let diverges = match &arm.body {
                MatchBody::Expr(e) => expr_definitely_returns(e),
                MatchBody::Block(b) => block_definitely_returns(b),
            };
            if diverges {
                continue;
            }
            if result_ty.is_unknown() {
                result_ty = arm_ty;
            } else if !arm_ty.compatible_with(&result_ty) && !result_ty.compatible_with(&arm_ty) {
                self.error(
                    "NX0204",
                    format!("match arms have different types: {result_ty} and {arm_ty}"),
                    arm.span,
                );
            }
        }
        let required = self.required_coverage(&scrut_ty);
        let coverage_complete =
            has_catch_all || (!required.is_empty() && required.iter().all(|v| covered.contains(v)));
        if coverage_complete
            && !arms.is_empty()
            && arms.iter().all(|arm| match &arm.body {
                MatchBody::Expr(e) => expr_definitely_returns(e),
                MatchBody::Block(b) => block_definitely_returns(b),
            })
        {
            return expected.cloned().unwrap_or(Ty::Unknown);
        }
        if !has_catch_all {
            let missing: Vec<String> = required
                .into_iter()
                .filter(|v| !covered.contains(v))
                .collect();
            if !missing.is_empty() {
                self.error_help(
                    "NX0220",
                    format!("non-exhaustive match: missing {}", missing.join(", ")),
                    span,
                    "add arms for the missing cases, or a `_` wildcard arm",
                );
            }
        }
        result_ty
    }

    fn required_coverage(&self, scrut_ty: &Ty) -> Vec<String> {
        match scrut_ty {
            Ty::Bool => vec!["true".to_owned(), "false".to_owned()],
            Ty::Named { name, .. } if name == "Option" => {
                vec!["Some".to_owned(), "None".to_owned()]
            }
            Ty::Named { name, .. } if name == "Result" => {
                vec!["Ok".to_owned(), "Err".to_owned()]
            }
            Ty::Named { name, .. } => match self.symbols.get(name) {
                Some(Symbol::Enum { variants, .. }) => {
                    variants.iter().map(|(n, _)| n.clone()).collect()
                }
                _ => Vec::new(),
            },
            _ => Vec::new(),
        }
    }

    /// Returns (covered variant names, is catch-all). Binds pattern
    /// variables in the current scope. Or-patterns cover every
    /// variant any alternative covers.
    #[allow(clippy::too_many_lines)]
    fn check_pattern(&mut self, pattern: &Pattern, scrut_ty: &Ty) -> (Vec<String>, bool) {
        match &pattern.kind {
            PatternKind::Wildcard => (Vec::new(), true),
            PatternKind::Name(ident) => {
                // Unit variant of the scrutinee enum, or `None`.
                if let Ty::Named { name, .. } = scrut_ty {
                    if name == "Option" && ident.name == "None" {
                        return (vec!["None".to_owned()], false);
                    }
                    if let Some(Symbol::Enum { variants, .. }) = self.symbols.get(name) {
                        if variants
                            .iter()
                            .any(|(n, d)| n == &ident.name && matches!(d, VariantDef::Unit))
                        {
                            return (vec![ident.name.clone()], false);
                        }
                    }
                }
                if self
                    .scopes
                    .last()
                    .is_some_and(|scope| scope.contains_key(&ident.name))
                {
                    self.error(
                        "NX0220",
                        format!("duplicate binding `{}` in one pattern", ident.name),
                        ident.span,
                    );
                }
                if let Some(scope) = self.scopes.last_mut() {
                    scope.insert(
                        ident.name.clone(),
                        Binding {
                            ty: scrut_ty.clone(),
                            mutable: false,
                        },
                    );
                }
                (Vec::new(), true)
            }
            PatternKind::Tuple { path, fields } => {
                let ctor = path.last().to_owned();
                let field_tys = self.pattern_field_types(&ctor, path, scrut_ty, pattern.span);
                if let Some(tys) = field_tys {
                    if tys.len() != fields.len() {
                        self.error(
                            "NX0206",
                            format!(
                                "pattern `{ctor}` expects {} field(s), got {}",
                                tys.len(),
                                fields.len()
                            ),
                            pattern.span,
                        );
                    }
                    for (field, ty) in fields.iter().zip(tys.iter()) {
                        self.check_pattern(field, ty);
                    }
                    for field in fields.iter().skip(tys.len()) {
                        self.check_pattern(field, &Ty::Unknown);
                    }
                    (vec![ctor], false)
                } else {
                    for field in fields {
                        self.check_pattern(field, &Ty::Unknown);
                    }
                    (Vec::new(), false)
                }
            }
            PatternKind::Struct { path, fields, rest } => {
                self.check_struct_pattern(path, fields, *rest, scrut_ty, pattern.span)
            }
            PatternKind::TupleValue(fields) => {
                match scrut_ty {
                    Ty::Tuple(items) => {
                        if items.len() != fields.len() {
                            self.error(
                                "NX0206",
                                format!(
                                    "tuple pattern expects {} field(s), got {}",
                                    items.len(),
                                    fields.len()
                                ),
                                pattern.span,
                            );
                        }
                        for (field, ty) in fields.iter().zip(items.iter()) {
                            self.check_pattern(field, ty);
                        }
                        for field in fields.iter().skip(items.len()) {
                            self.check_pattern(field, &Ty::Unknown);
                        }
                    }
                    Ty::Unknown => {
                        for field in fields {
                            self.check_pattern(field, &Ty::Unknown);
                        }
                    }
                    other => {
                        self.error(
                            "NX0220",
                            format!("tuple pattern cannot match a value of type {other}"),
                            pattern.span,
                        );
                        for field in fields {
                            self.check_pattern(field, &Ty::Unknown);
                        }
                    }
                }
                (Vec::new(), false)
            }
            PatternKind::Or(alternatives) => {
                // Every alternative must bind the same names with
                // the same types, so the arm body sees one set of
                // bindings whichever alternative matched.
                let base: Vec<String> = self
                    .scopes
                    .last()
                    .map(|scope| scope.keys().cloned().collect())
                    .unwrap_or_default();
                let mut covered: Vec<String> = Vec::new();
                let mut catch_all = false;
                let mut first_bindings: Option<Vec<(String, Ty)>> = None;
                for alternative in alternatives {
                    let (variants, alt_catch_all) = self.check_pattern(alternative, scrut_ty);
                    covered.extend(variants);
                    catch_all |= alt_catch_all;
                    let mut bindings: Vec<(String, Ty)> = self
                        .scopes
                        .last()
                        .map(|scope| {
                            scope
                                .iter()
                                .filter(|(name, _)| !base.contains(name))
                                .map(|(name, binding)| (name.clone(), binding.ty.clone()))
                                .collect()
                        })
                        .unwrap_or_default();
                    bindings.sort_by(|a, b| a.0.cmp(&b.0));
                    // Remove this alternative's bindings before
                    // checking the next one (the first set is
                    // re-inserted below).
                    if let Some(scope) = self.scopes.last_mut() {
                        for (name, _) in &bindings {
                            scope.remove(name);
                        }
                    }
                    match &first_bindings {
                        None => first_bindings = Some(bindings),
                        Some(first) => {
                            if *first != bindings
                                && !first.iter().any(|(_, ty)| ty.contains_unknown())
                                && !bindings.iter().any(|(_, ty)| ty.contains_unknown())
                            {
                                self.error_help(
                                    "NX0220",
                                    "or-pattern alternatives must bind the same names with the same types"
                                        .to_owned(),
                                    alternative.span,
                                    format!(
                                        "the first alternative binds {}; this one binds {}",
                                        describe_bindings(first),
                                        describe_bindings(&bindings)
                                    ),
                                );
                            }
                        }
                    }
                }
                if let Some(scope) = self.scopes.last_mut() {
                    for (name, ty) in first_bindings.unwrap_or_default() {
                        scope.insert(name, Binding { ty, mutable: false });
                    }
                }
                (covered, catch_all)
            }
            PatternKind::IntLiteral { raw, negative } => {
                self.check_int_literal(raw, Some(scrut_ty), *negative, pattern.span);
                if !scrut_ty.is_integer() && !scrut_ty.is_unknown() {
                    self.pattern_type_error("integer", scrut_ty, pattern.span);
                }
                (Vec::new(), false)
            }
            PatternKind::StringLiteral(_) => {
                if *scrut_ty != Ty::Str && !scrut_ty.is_unknown() {
                    self.pattern_type_error("string", scrut_ty, pattern.span);
                }
                (Vec::new(), false)
            }
            PatternKind::CharLiteral(_) => {
                if *scrut_ty != Ty::Char && !scrut_ty.is_unknown() {
                    self.pattern_type_error("char", scrut_ty, pattern.span);
                }
                (Vec::new(), false)
            }
            PatternKind::BoolLiteral(value) => {
                if *scrut_ty != Ty::Bool && !scrut_ty.is_unknown() {
                    self.pattern_type_error("bool", scrut_ty, pattern.span);
                }
                (vec![value.to_string()], false)
            }
        }
    }

    /// Struct / struct-variant pattern: `Point { x, y: 0, .. }`.
    /// Returns the same (covered, catch-all) pair as `check_pattern`;
    /// a struct pattern covers its variant, and is a catch-all only
    /// when the scrutinee is that struct (every value matches the
    /// shape; field patterns may still fail, so it is *not* a
    /// catch-all unless every field pattern is).
    #[allow(clippy::too_many_lines, clippy::type_complexity)]
    fn check_struct_pattern(
        &mut self,
        path: &Path,
        fields: &[nexa_parser::ast::FieldPattern],
        rest: bool,
        scrut_ty: &Ty,
        span: Span,
    ) -> (Vec<String>, bool) {
        let ctor = path.last().to_owned();
        // Resolve the field list: a struct type, or a struct variant
        // of the scrutinee enum.
        let resolved: Option<(Vec<(String, Ty)>, Option<String>)> = (|| {
            if let Some(Symbol::Struct {
                fields: decl,
                generics,
                ..
            }) = self.symbols.get(&ctor).cloned()
            {
                if let Ty::Named { name, args } = scrut_ty {
                    if *name != ctor {
                        self.error(
                            "NX0220",
                            format!("pattern `{ctor}` cannot match a value of type {scrut_ty}"),
                            span,
                        );
                    }
                    let map: HashMap<String, Ty> =
                        generics.iter().cloned().zip(args.iter().cloned()).collect();
                    return Some((
                        decl.iter()
                            .map(|(n, ty)| (n.clone(), ty.substitute(&map)))
                            .collect(),
                        None,
                    ));
                }
                if !scrut_ty.is_unknown() {
                    self.error(
                        "NX0220",
                        format!("pattern `{ctor}` cannot match a value of type {scrut_ty}"),
                        span,
                    );
                }
                return Some((decl, None));
            }
            let enum_name = if path.segments.len() >= 2 {
                Some(path.segments[path.segments.len() - 2].name.clone())
            } else if let Ty::Named { name, .. } = scrut_ty {
                Some(name.clone())
            } else {
                None
            };
            if let Some(enum_name) = enum_name {
                if let Some(Symbol::Enum {
                    variants, generics, ..
                }) = self.symbols.get(&enum_name).cloned()
                {
                    if let Ty::Named { name, .. } = scrut_ty {
                        if *name != enum_name {
                            self.error(
                                "NX0220",
                                format!(
                                    "pattern `{enum_name}::{ctor}` cannot match a value of type {scrut_ty}"
                                ),
                                span,
                            );
                        }
                    }
                    let map: HashMap<String, Ty> = match scrut_ty {
                        Ty::Named { args, .. } => {
                            generics.iter().cloned().zip(args.iter().cloned()).collect()
                        }
                        _ => HashMap::new(),
                    };
                    return match variants.iter().find(|(n, _)| n == &ctor) {
                        Some((_, VariantDef::Struct(decl))) => Some((
                            decl.iter()
                                .map(|(n, ty)| (n.clone(), ty.substitute(&map)))
                                .collect(),
                            Some(ctor.clone()),
                        )),
                        Some(_) => {
                            self.error_help(
                                "NX0220",
                                format!(
                                    "variant `{ctor}` is not a struct variant, so it has no named fields"
                                ),
                                span,
                                format!("match it positionally: `{ctor}(...)`"),
                            );
                            None
                        }
                        None => {
                            self.error_suggest(
                                "NX0220",
                                format!("enum `{enum_name}` has no variant `{ctor}`"),
                                span,
                                &ctor,
                                variants.iter().map(|(n, _)| n.as_str()),
                                "check the variant spelling",
                            );
                            None
                        }
                    };
                }
            }
            if !scrut_ty.is_unknown() {
                self.error(
                    "NX0220",
                    format!("pattern `{ctor}` cannot match a value of type {scrut_ty}"),
                    span,
                );
            }
            None
        })();
        let Some((decl_fields, variant)) = resolved else {
            for field in fields {
                self.check_pattern(&field.pattern, &Ty::Unknown);
            }
            return (Vec::new(), false);
        };
        let mut seen: Vec<String> = Vec::new();
        let mut all_catch_all = true;
        for field in fields {
            if seen.contains(&field.name.name) {
                self.error(
                    "NX0220",
                    format!("duplicate field `{}` in pattern", field.name.name),
                    field.name.span,
                );
            }
            seen.push(field.name.name.clone());
            if let Some((_, ty)) = decl_fields.iter().find(|(n, _)| n == &field.name.name) {
                let (_, field_catch_all) = self.check_pattern(&field.pattern, ty);
                all_catch_all &= field_catch_all;
            } else {
                self.error_suggest(
                    "NX0220",
                    format!("`{ctor}` has no field `{}`", field.name.name),
                    field.name.span,
                    &field.name.name,
                    decl_fields.iter().map(|(n, _)| n.as_str()),
                    "check the field spelling",
                );
                self.check_pattern(&field.pattern, &Ty::Unknown);
                all_catch_all = false;
            }
        }
        if !rest {
            let missing: Vec<&str> = decl_fields
                .iter()
                .map(|(n, _)| n.as_str())
                .filter(|n| !seen.iter().any(|s| s == n))
                .collect();
            if !missing.is_empty() {
                self.error_help(
                    "NX0220",
                    format!(
                        "pattern `{ctor}` does not mention field(s) {}",
                        missing.join(", ")
                    ),
                    span,
                    "name every field, or add `..` to ignore the rest",
                );
            }
        }
        match variant {
            Some(variant) => (vec![variant], false),
            None => (Vec::new(), all_catch_all),
        }
    }

    fn pattern_type_error(&mut self, kind: &str, scrut_ty: &Ty, span: Span) {
        self.error(
            "NX0220",
            format!("{kind} pattern cannot match a value of type {scrut_ty}"),
            span,
        );
    }

    fn pattern_field_types(
        &mut self,
        ctor: &str,
        path: &Path,
        scrut_ty: &Ty,
        span: Span,
    ) -> Option<Vec<Ty>> {
        match ctor {
            "Some" => {
                if let Ty::Named { name, args } = scrut_ty {
                    if name == "Option" {
                        return Some(vec![args.first().cloned().unwrap_or(Ty::Unknown)]);
                    }
                }
                if !scrut_ty.is_unknown() {
                    self.error(
                        "NX0220",
                        format!("pattern `Some` cannot match a value of type {scrut_ty}"),
                        span,
                    );
                }
                Some(vec![Ty::Unknown])
            }
            "Ok" | "Err" => {
                if let Ty::Named { name, args } = scrut_ty {
                    if name == "Result" {
                        let idx = usize::from(ctor == "Err");
                        return Some(vec![args.get(idx).cloned().unwrap_or(Ty::Unknown)]);
                    }
                }
                if !scrut_ty.is_unknown() {
                    self.error(
                        "NX0220",
                        format!("pattern `{ctor}` cannot match a value of type {scrut_ty}"),
                        span,
                    );
                }
                Some(vec![Ty::Unknown])
            }
            _ => {
                // Enum tuple variant, qualified or bare.
                let enum_name = if path.segments.len() >= 2 {
                    Some(path.segments[path.segments.len() - 2].name.clone())
                } else if let Ty::Named { name, .. } = scrut_ty {
                    Some(name.clone())
                } else {
                    None
                };
                if let Some(enum_name) = enum_name {
                    if let Some(Symbol::Enum { variants, .. }) =
                        self.symbols.get(&enum_name).cloned()
                    {
                        if let Ty::Named { name, .. } = scrut_ty {
                            if *name != enum_name {
                                self.error(
                                    "NX0220",
                                    format!(
                                        "pattern `{enum_name}::{ctor}` cannot match a value of type {scrut_ty}"
                                    ),
                                    span,
                                );
                            }
                        }
                        let substitutions: HashMap<String, Ty> = match scrut_ty {
                            Ty::Named { args, .. } => match self.symbols.get(&enum_name) {
                                Some(Symbol::Enum { generics, .. }) => {
                                    generics.iter().cloned().zip(args.iter().cloned()).collect()
                                }
                                _ => HashMap::new(),
                            },
                            _ => HashMap::new(),
                        };
                        return match variants.iter().find(|(n, _)| n == ctor) {
                            Some((_, VariantDef::Tuple(tys))) => {
                                Some(tys.iter().map(|t| t.substitute(&substitutions)).collect())
                            }
                            // Qualified unit variant pattern, e.g.
                            // `Sign::Negative` (the parser produces a
                            // tuple pattern with no fields). This is
                            // how other modules' unit variants are
                            // matched, since bare names only resolve
                            // against the scrutinee type.
                            Some((_, VariantDef::Unit)) => Some(Vec::new()),
                            // Struct variants match positionally:
                            // `Shape::Rect(w, h)` binds the fields in
                            // declaration order.
                            Some((_, VariantDef::Struct(fields))) => Some(
                                fields
                                    .iter()
                                    .map(|(_, ty)| ty.substitute(&substitutions))
                                    .collect(),
                            ),
                            None => {
                                self.error_suggest(
                                    "NX0220",
                                    format!("enum `{enum_name}` has no variant `{ctor}`"),
                                    span,
                                    ctor,
                                    variants.iter().map(|(n, _)| n.as_str()),
                                    "check the variant spelling",
                                );
                                None
                            }
                        };
                    }
                }
                if !scrut_ty.is_unknown() {
                    self.error(
                        "NX0220",
                        format!("pattern `{ctor}` cannot match a value of type {scrut_ty}"),
                        span,
                    );
                }
                None
            }
        }
    }
}

/// Closest candidate to `name` by Levenshtein edit distance, when it
/// is plausibly a typo: distance at most 2, or at most a third of the
/// longer name for long identifiers. Equally close candidates
/// suppress the suggestion instead of guessing.
fn did_you_mean<'a>(name: &str, candidates: impl IntoIterator<Item = &'a str>) -> Option<&'a str> {
    let mut best: Option<(usize, &'a str)> = None;
    let mut tied = false;
    for candidate in candidates {
        if candidate == name || candidate.starts_with("__nexa_") {
            continue;
        }
        let distance = edit_distance(name, candidate);
        let limit = (name.chars().count().max(candidate.chars().count()) / 3).max(2);
        if distance == 0 || distance > limit {
            continue;
        }
        match best {
            None => {
                best = Some((distance, candidate));
                tied = false;
            }
            Some((best_distance, _)) if distance < best_distance => {
                best = Some((distance, candidate));
                tied = false;
            }
            // An equally close second candidate makes the suggestion
            // a guess (e.g. field `z` vs fields `x` and `y`): offer
            // none rather than a misleading one.
            Some((best_distance, best_name))
                if distance == best_distance && candidate != best_name =>
            {
                tied = true;
            }
            _ => {}
        }
    }
    if tied {
        None
    } else {
        best.map(|(_, candidate)| candidate)
    }
}

fn edit_distance(a: &str, b: &str) -> usize {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    let mut previous: Vec<usize> = (0..=b.len()).collect();
    let mut current: Vec<usize> = vec![0; b.len() + 1];
    for (i, ca) in a.iter().enumerate() {
        current[0] = i + 1;
        for (j, cb) in b.iter().enumerate() {
            let substitution = previous[j] + usize::from(ca != cb);
            current[j + 1] = substitution.min(previous[j + 1] + 1).min(current[j] + 1);
        }
        std::mem::swap(&mut previous, &mut current);
    }
    previous[b.len()]
}

/// True if a value of this type contains a closure anywhere inside
/// it (closures have no equality and cannot be cast).
fn contains_closure_ty(ty: &Ty) -> bool {
    match ty {
        Ty::FnPointer { extern_c, .. } => !extern_c,
        Ty::Named { args, .. } => args.iter().any(contains_closure_ty),
        Ty::Tuple(items) => items.iter().any(contains_closure_ty),
        Ty::Array { element, .. } | Ty::TaskHandle(element) => contains_closure_ty(element),
        _ => false,
    }
}

/// True if a value of this type contains a reference as data (as
/// opposed to a reference in a function signature).
fn ty_contains_reference_value(ty: &Ty) -> bool {
    match ty {
        Ty::Reference { .. } => true,
        Ty::Named { args, .. } => args.iter().any(ty_contains_reference_value),
        Ty::Tuple(items) => items.iter().any(ty_contains_reference_value),
        Ty::Array { element, .. } | Ty::TaskHandle(element) => ty_contains_reference_value(element),
        _ => false,
    }
}

/// Types that may be interpolated into an `f"..."` string: the scalar
/// types `print` formats identically on both targets, `String`, and
/// references to those. `i128`/`u128` are excluded (no exact
/// formatting intrinsic yet); aggregates must be formatted field by
/// field by the programmer.
fn is_printable(ty: &Ty) -> bool {
    match ty {
        Ty::Unknown | Ty::Bool | Ty::Char | Ty::Str | Ty::Float(_) => true,
        Ty::Int(int) => int.bits() <= 64,
        Ty::Reference { inner, .. } => is_printable(inner),
        _ => false,
    }
}

/// Conservative copy check for match-guard bindings: scalars,
/// references and tuples/arrays/ranges of those. Named types are
/// treated as move types even when every field is copy, because a
/// guard that fails must leave the scrutinee intact for later arms.
fn describe_bindings(bindings: &[(String, Ty)]) -> String {
    if bindings.is_empty() {
        return "nothing".to_owned();
    }
    bindings
        .iter()
        .map(|(name, ty)| format!("`{name}: {ty}`"))
        .collect::<Vec<_>>()
        .join(", ")
}

fn is_guard_copy(ty: &Ty) -> bool {
    match ty {
        Ty::Unknown
        | Ty::Unit
        | Ty::Bool
        | Ty::Char
        | Ty::Int(_)
        | Ty::Float(_)
        | Ty::Reference { .. }
        | Ty::Pointer { .. } => true,
        Ty::Tuple(items) => items.iter().all(is_guard_copy),
        Ty::Array { element, .. } | Ty::Range { element, .. } => is_guard_copy(element),
        _ => false,
    }
}
