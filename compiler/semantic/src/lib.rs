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
//!
//! Documented limits of this milestone:
//! - `print` and `panic` are builtins until the standard library lands
//!   (Milestone 9); a user function with the same name shadows them.
//! - Types and values from other modules (`use` imports, multi-segment
//!   paths) resolve to `Unknown` without error: cross-module checking
//!   arrives with the module system.
//! - Generic inference is local (from argument types at a call site);
//!   there is no whole-program inference or trait-bound checking yet.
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

mod types;

pub use types::{FloatTy, IntTy, Ty};

use nexa_parser::ast::{
    AssignOp, BinaryOp, Block, ConstDecl, EnumDecl, Expr, ExprKind, FnDecl, GenericKind, Ident,
    ImplDecl, ItemKind, MatchBody, Param, Path, Pattern, PatternKind, Program, ResourceDecl, Stmt,
    StmtKind, StructDecl, TraitDecl, Type, TypeKind, UnaryOp, VariantKind,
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

/// One function/method parameter as resolved by semantic analysis.
#[derive(Debug, Clone)]
pub struct ParamInfo {
    pub name: String,
    pub ty: Ty,
    pub mutable: bool,
}

/// A resolved function or method signature.
#[derive(Debug, Clone)]
pub struct FunctionInfo {
    pub name: String,
    pub params: Vec<ParamInfo>,
    pub ret: Ty,
    pub is_task: bool,
    pub generics: Vec<String>,
    pub span: Span,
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

#[derive(Debug, Clone)]
struct FnSig {
    name: String,
    params: Vec<(String, Ty, bool)>, // name, type, mutable
    ret: Ty,
    is_task: bool,
    generics: Vec<String>,
    span: Span,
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
                .map(|(name, ty, mutable)| ParamInfo {
                    name: name.clone(),
                    ty: ty.clone(),
                    mutable: *mutable,
                })
                .collect(),
            ret: sig.ret.clone(),
            is_task: sig.is_task,
            generics: sig.generics.clone(),
            span: sig.span,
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
        span: Span,
    },
    Enum {
        variants: Vec<(String, VariantDef)>,
        generics: Vec<String>,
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

#[derive(Default)]
struct Analyzer {
    diagnostics: Vec<Diagnostic>,
    symbols: HashMap<String, Symbol>,
    /// Inherent + trait methods by type name.
    methods: HashMap<String, Vec<FnSig>>,
    scopes: Vec<HashMap<String, Binding>>,
    generic_params: Vec<String>,
    self_type: Option<Ty>,
    current_return: Option<Ty>,
    loop_depth: usize,
    expr_types: HashMap<(u32, u32), Ty>,
    type_types: HashMap<(u32, u32), Ty>,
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
                    } => DefinitionInfo::Struct {
                        fields: fields.clone(),
                        generics: generics.clone(),
                        span: *span,
                    },
                    Symbol::Enum {
                        variants,
                        generics,
                        span,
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

    fn collect(&mut self, program: &Program) {
        // Phase A: register names so items can reference each other
        // regardless of order.
        for item in &program.items {
            let (name, symbol): (Option<&Ident>, Option<Symbol>) = match &item.kind {
                ItemKind::Fn(decl) => (
                    Some(&decl.name),
                    Some(Symbol::Fn(FnSig {
                        name: decl.name.name.clone(),
                        params: Vec::new(),
                        ret: Ty::Unknown,
                        is_task: decl.is_task,
                        generics: generic_names(&decl.generics),
                        span: decl.name.span,
                    })),
                ),
                ItemKind::Struct(decl) => (
                    Some(&decl.name),
                    Some(Symbol::Struct {
                        fields: Vec::new(),
                        generics: generic_names(&decl.generics),
                        span: decl.name.span,
                    }),
                ),
                ItemKind::Enum(decl) => (
                    Some(&decl.name),
                    Some(Symbol::Enum {
                        variants: Vec::new(),
                        generics: generic_names(&decl.generics),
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
            };
            if let (Some(ident), Some(symbol)) = (name, symbol) {
                self.insert_symbol(ident, symbol);
            }
        }

        // Phase B: resolve signatures and fields.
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
                ItemKind::Impl(decl) => self.collect_impl(decl),
                ItemKind::Use(_) | ItemKind::Resource(_) => {}
            }
        }
    }

    fn insert_symbol(&mut self, ident: &Ident, symbol: Symbol) {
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
        let out = f(self);
        self.generic_params = saved;
        out
    }

    fn fn_sig(&mut self, decl: &FnDecl) -> FnSig {
        self.with_generics(&decl.generics, |a| {
            let params = decl
                .params
                .iter()
                .map(|p| (p.name.name.clone(), a.resolve_type(&p.ty), p.mutable))
                .collect();
            let ret = decl
                .return_type
                .as_ref()
                .map_or(Ty::Unit, |t| a.resolve_type(t));
            FnSig {
                name: decl.name.name.clone(),
                params,
                ret,
                is_task: decl.is_task,
                generics: generic_names(&decl.generics),
                span: decl.name.span,
            }
        })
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
        let saved_self = self.self_type.replace(Ty::Named {
            name: decl.name.name.clone(),
            args: Vec::new(),
        });
        let methods = self.with_generics(&decl.generics, |a| {
            decl.methods
                .iter()
                .map(|m| FnSig {
                    name: m.name.name.clone(),
                    params: m
                        .params
                        .iter()
                        .map(|p| (p.name.name.clone(), a.resolve_type(&p.ty), p.mutable))
                        .collect(),
                    ret: m
                        .return_type
                        .as_ref()
                        .map_or(Ty::Unit, |t| a.resolve_type(t)),
                    is_task: false,
                    generics: Vec::new(),
                    span: m.name.span,
                })
                .collect::<Vec<_>>()
        });
        self.self_type = saved_self;
        if let Some(Symbol::Trait { methods: slot, .. }) = self.symbols.get_mut(&decl.name.name) {
            *slot = methods;
        }
    }

    fn collect_impl(&mut self, decl: &ImplDecl) {
        let self_ty = self.with_generics(&decl.generics, |a| a.resolve_type(&decl.self_type));
        let type_name = match &self_ty {
            Ty::Named { name, .. } => Some(name.clone()),
            Ty::Str => Some("String".to_owned()),
            _ => None,
        };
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
        }
        let saved_self = self.self_type.replace(self_ty);
        for method in &decl.methods {
            let mut sig = self.fn_sig(method);
            sig.generics.extend(generic_names(&decl.generics));
            if let Some(name) = &type_name {
                let entry = self.methods.entry(name.clone()).or_default();
                if entry.iter().any(|m| m.name == sig.name) {
                    self.error(
                        "NX0203",
                        format!("duplicate method `{}` on `{name}`", sig.name),
                        sig.span,
                    );
                } else {
                    entry.push(sig);
                }
            }
        }
        self.self_type = saved_self;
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
            "Option" | "Vector" => {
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
                    self.error_help(
                        "NX0202",
                        format!("undefined type `{name}`"),
                        span,
                        "check the spelling, or declare the type in this module",
                    );
                    Ty::Unknown
                }
            }
        }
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

fn generic_names(generics: &[nexa_parser::ast::GenericParam]) -> Vec<String> {
    generics
        .iter()
        .filter_map(|g| match &g.kind {
            GenericKind::Type { name, .. } => Some(name.name.clone()),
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
        for item in &program.items {
            match &item.kind {
                ItemKind::Fn(decl) => {
                    if decl.name.name == "main" {
                        self.check_main(decl);
                    }
                    self.check_fn(decl, None);
                }
                ItemKind::Impl(decl) => {
                    let self_ty =
                        self.with_generics(&decl.generics, |a| a.resolve_type(&decl.self_type));
                    for method in &decl.methods {
                        self.check_fn(method, Some(self_ty.clone()));
                    }
                }
                ItemKind::Const(decl) => self.check_const(decl),
                ItemKind::Resource(decl) => self.check_resource(decl),
                ItemKind::Struct(_) | ItemKind::Enum(_) | ItemKind::Trait(_) | ItemKind::Use(_) => {
                }
            }
        }
    }

    fn check_main(&mut self, decl: &FnDecl) {
        let ret_ok = decl.return_type.as_ref().is_some_and(
            |t| matches!(&t.kind, TypeKind::Named { path, .. } if path.last() == "i32"),
        );
        if decl.is_task || !decl.params.is_empty() || !ret_ok {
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
            | ExprKind::BoolLiteral(_) => true,
            ExprKind::Path(path) => {
                path.segments.len() == 1
                    && matches!(self.symbols.get(path.last()), Some(Symbol::Const { .. }))
            }
            ExprKind::Unary { operand, .. } => self.is_const_expr(operand),
            ExprKind::Binary { lhs, rhs, .. } => self.is_const_expr(lhs) && self.is_const_expr(rhs),
            ExprKind::Array(items) => items.iter().all(|i| self.is_const_expr(i)),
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
                "cpu" => &["cores"],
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
            if seen.contains(&entry.key.name) {
                self.error(
                    "NX0218",
                    format!("duplicate resource key `{key}`"),
                    entry.key.span,
                );
            }
            seen.push(entry.key.name.clone());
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

    fn check_fn(&mut self, decl: &FnDecl, self_ty: Option<Ty>) {
        let saved_self = std::mem::replace(&mut self.self_type, self_ty);
        let sig = self.fn_sig(decl);
        let saved_return = self.current_return.replace(sig.ret.clone());
        let saved_loop = std::mem::replace(&mut self.loop_depth, 0);
        self.with_generics(&decl.generics, |a| {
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

    fn check_stmt(&mut self, stmt: &Stmt) {
        match &stmt.kind {
            StmtKind::Let {
                mutable,
                name,
                ty,
                value,
            } => {
                let annotation = ty.as_ref().map(|t| self.resolve_type(t));
                let got = self.check_expr(value, annotation.as_ref());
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
                match value {
                    Some(expr) => {
                        let got = self.check_expr(expr, Some(&expected));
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
                    }
                    None => {
                        if expected != Ty::Unit && !expected.is_unknown() {
                            self.error(
                                "NX0211",
                                format!("missing return value: function must return {expected}"),
                                stmt.span,
                            );
                        }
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
        self.expr_types
            .insert((expr.span.start, expr.span.end), ty.clone());
        ty
    }

    #[allow(clippy::too_many_lines)]
    fn check_expr_inner(&mut self, expr: &Expr, expected: Option<&Ty>) -> Ty {
        match &expr.kind {
            ExprKind::IntLiteral(raw) => self.check_int_literal(raw, expected, false, expr.span),
            ExprKind::FloatLiteral(raw) => self.check_float_literal(raw, expected, expr.span),
            ExprKind::StringLiteral(_) => Ty::Str,
            ExprKind::CharLiteral(_) => Ty::Char,
            ExprKind::BoolLiteral(_) => Ty::Bool,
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
            ExprKind::StructLiteral { path, fields } => {
                self.check_struct_literal(path, fields, expr.span)
            }
            ExprKind::Call { callee, args } => self.check_call(callee, args, expected, expr.span),
            ExprKind::Index { base, index } => {
                let base_ty = self.check_expr(base, None);
                let index_ty = self.check_expr(index, Some(&Ty::Int(IntTy::Usize)));
                if !index_ty.is_integer() && !index_ty.is_unknown() {
                    self.error(
                        "NX0214",
                        format!("index must be an integer, found {index_ty}"),
                        index.span,
                    );
                }
                match deref_ty(&base_ty) {
                    Ty::Array { element, .. } => (*element).clone(),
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
                }
            }
            ExprKind::Field { base, name } => {
                let base_ty = self.check_expr(base, None);
                self.field_type(&base_ty, name, expr.span)
            }
            ExprKind::Try(inner) => {
                let inner_ty = self.check_expr(inner, None);
                let payload = match &inner_ty {
                    Ty::Named { name, args } if name == "Option" || name == "Result" => {
                        args.first().cloned().unwrap_or(Ty::Unknown)
                    }
                    Ty::Unknown => Ty::Unknown,
                    other => {
                        self.error(
                            "NX0223",
                            format!("`?` can only be used on Option or Result, found {other}"),
                            expr.span,
                        );
                        return Ty::Unknown;
                    }
                };
                match &self.current_return {
                    Some(Ty::Named { name, .. }) if name == "Option" || name == "Result" => {}
                    Some(Ty::Unknown) | None => {}
                    Some(other) => {
                        let other = other.clone();
                        self.error(
                            "NX0223",
                            format!(
                                "`?` propagates an error, but this function returns {other}, not Option or Result"
                            ),
                            expr.span,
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
                    return Ty::Unknown;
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
                    Ty::Range(inner) => (*inner).clone(),
                    Ty::Array { element, .. } => (*element).clone(),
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
            ExprKind::Block(block) | ExprKind::Unsafe(block) => self.check_block(block, expected),
            ExprKind::Spawn(inner) => self.check_spawn(inner, expr.span),
            ExprKind::Await(inner) => {
                let inner_ty = self.check_expr(inner, None);
                match inner_ty {
                    Ty::TaskHandle(payload) => *payload,
                    Ty::Unknown => Ty::Unknown,
                    other => {
                        self.error_help(
                            "NX0217",
                            format!("cannot await a value of type {other}"),
                            expr.span,
                            "await expects a task handle returned by spawn",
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

    fn check_path_expr(&mut self, path: &Path, expected: Option<&Ty>) -> Ty {
        if path.segments.len() == 1 {
            let name = path.last();
            if let Some(binding) = self.lookup(name) {
                return binding.ty;
            }
            match self.symbols.get(name) {
                Some(Symbol::Const { ty, .. }) => return ty.clone(),
                Some(Symbol::Fn(sig)) => return sig.ty(),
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
            if let Some(enum_name) = self.find_unit_variant(name) {
                return Ty::Named {
                    name: enum_name,
                    args: Vec::new(),
                };
            }
            self.error_help(
                "NX0201",
                format!("undefined name `{name}`"),
                path.span,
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
                    VariantDef::Unit => Ty::Named {
                        name: enum_name.clone(),
                        args: Vec::new(),
                    },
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
            self.error(
                "NX0201",
                format!("enum `{enum_name}` has no variant `{variant_name}`"),
                path.span,
            );
            return Ty::Unknown;
        }
        // External module path: resolved when modules land.
        Ty::Unknown
    }

    fn find_unit_variant(&self, name: &str) -> Option<String> {
        self.symbols.iter().find_map(|(enum_name, sym)| match sym {
            Symbol::Enum { variants, .. }
                if variants
                    .iter()
                    .any(|(n, d)| n == name && matches!(d, VariantDef::Unit)) =>
            {
                Some(enum_name.clone())
            }
            _ => None,
        })
    }

    fn field_type(&mut self, base_ty: &Ty, name: &Ident, span: Span) -> Ty {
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
                    self.error(
                        "NX0212",
                        format!("struct `{type_name}` has no field `{}`", name.name),
                        name.span,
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

    fn check_struct_literal(&mut self, path: &Path, fields: &[(Ident, Expr)], span: Span) -> Ty {
        // Enum struct variant: `Shape::Rect { w: 1.0, h: 2.0 }`.
        if path.segments.len() >= 2 {
            let enum_name = path.segments[path.segments.len() - 2].name.clone();
            if let Some(Symbol::Enum { variants, .. }) = self.symbols.get(&enum_name).cloned() {
                if let Some((_, VariantDef::Struct(def_fields))) =
                    variants.iter().find(|(n, _)| n == path.last())
                {
                    self.check_literal_fields(def_fields, fields, span);
                    return Ty::Named {
                        name: enum_name,
                        args: Vec::new(),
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
                fields: def_fields, ..
            }) => {
                self.check_literal_fields(&def_fields, fields, span);
                Ty::Named {
                    name: name.to_owned(),
                    args: Vec::new(),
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
                self.error("NX0201", format!("undefined struct `{name}`"), path.span);
                for (_, value) in fields {
                    self.check_expr(value, None);
                }
                Ty::Unknown
            }
        }
    }

    fn check_literal_fields(
        &mut self,
        def_fields: &[(String, Ty)],
        fields: &[(Ident, Expr)],
        span: Span,
    ) {
        let mut seen: Vec<String> = Vec::new();
        for (field_name, value) in fields {
            if seen.contains(&field_name.name) {
                self.error(
                    "NX0215",
                    format!("duplicate field `{}` in struct literal", field_name.name),
                    field_name.span,
                );
            }
            seen.push(field_name.name.clone());
            if let Some((_, field_ty)) = def_fields.iter().find(|(n, _)| n == &field_name.name) {
                let got = self.check_expr(value, Some(field_ty));
                if !got.compatible_with(field_ty) {
                    self.error(
                        "NX0204",
                        format!(
                            "field `{}` has type {field_ty}, found {got}",
                            field_name.name
                        ),
                        value.span,
                    );
                }
            } else {
                self.error(
                    "NX0215",
                    format!("unknown field `{}` in struct literal", field_name.name),
                    field_name.span,
                );
                self.check_expr(value, None);
            }
        }
        for (def_name, _) in def_fields {
            if !seen.contains(def_name) {
                self.error(
                    "NX0215",
                    format!("missing field `{def_name}` in struct literal"),
                    span,
                );
            }
        }
    }
}

fn deref_ty(ty: &Ty) -> Ty {
    match ty {
        Ty::Reference { inner, .. } => deref_ty(inner),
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
            return self.check_method_call(base, name, args, span);
        }
        if let ExprKind::Path(path) = &callee.kind {
            if path.segments.len() == 1 {
                let name = path.last();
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
                        self.check_expr(arg, None);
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
                    return self.check_call_args(&sig, args, span, 0);
                }
                // Bare tuple variant constructor.
                if let Some((enum_name, tys)) = self.find_tuple_variant(name) {
                    return self.check_variant_args(&enum_name, name, &tys, args, span);
                }
            } else {
                // `Enum::Variant(args)`.
                let enum_name = path.segments[path.segments.len() - 2].name.clone();
                if let Some(Symbol::Enum { variants, .. }) = self.symbols.get(&enum_name).cloned() {
                    let variant_name = path.last().to_owned();
                    match variants.iter().find(|(n, _)| n == &variant_name) {
                        Some((_, VariantDef::Tuple(tys))) => {
                            let tys = tys.clone();
                            return self.check_variant_args(
                                &enum_name,
                                &variant_name,
                                &tys,
                                args,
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
                            self.error(
                                "NX0201",
                                format!("enum `{enum_name}` has no variant `{variant_name}`"),
                                path.span,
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
            Ty::Fn { params, ret, .. } => {
                let sig = FnSig {
                    name: String::new(),
                    params: params
                        .into_iter()
                        .map(|t| (String::new(), t, false))
                        .collect(),
                    ret: *ret,
                    is_task: false,
                    generics: Vec::new(),
                    span,
                };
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

    fn find_tuple_variant(&self, name: &str) -> Option<(String, Vec<Ty>)> {
        self.symbols.iter().find_map(|(enum_name, sym)| match sym {
            Symbol::Enum { variants, .. } => variants.iter().find_map(|(n, d)| match d {
                VariantDef::Tuple(tys) if n == name => Some((enum_name.clone(), tys.clone())),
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

    fn check_variant_args(
        &mut self,
        enum_name: &str,
        variant_name: &str,
        tys: &[Ty],
        args: &[Expr],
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
        for (arg, ty) in args.iter().zip(tys.iter()) {
            let got = self.check_expr(arg, Some(ty));
            if !got.compatible_with(ty) {
                self.error(
                    "NX0204",
                    format!(
                        "argument to `{enum_name}::{variant_name}` has type {got}, expected {ty}"
                    ),
                    arg.span,
                );
            }
        }
        for arg in args.iter().skip(tys.len()) {
            self.check_expr(arg, None);
        }
        Ty::Named {
            name: enum_name.to_owned(),
            args: Vec::new(),
        }
    }

    /// Check arguments against a signature. `skip` leading parameters are
    /// already supplied (the `self` receiver of a method call).
    fn check_call_args(&mut self, sig: &FnSig, args: &[Expr], span: Span, skip: usize) -> Ty {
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
        let mut substitutions: HashMap<String, Ty> = HashMap::new();
        let mut arg_tys = Vec::new();
        for (arg, (_, param_ty, _)) in args.iter().zip(params.iter()) {
            let mentions_generic = sig.generics.iter().any(|g| ty_mentions(param_ty, g));
            let got = self.check_expr(
                arg,
                if mentions_generic {
                    None
                } else {
                    Some(param_ty)
                },
            );
            infer_generics(param_ty, &got, &sig.generics, &mut substitutions);
            arg_tys.push(got);
        }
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

    fn check_method_call(&mut self, base: &Expr, name: &Ident, args: &[Expr], span: Span) -> Ty {
        let base_ty = self.check_expr(base, None);
        let type_name = match deref_ty(&base_ty) {
            Ty::Named { name, .. } => Some(name),
            Ty::Str => Some("String".to_owned()),
            _ => None,
        };
        if let Some(type_name) = &type_name {
            if let Some(sig) = self
                .methods
                .get(type_name)
                .and_then(|ms| ms.iter().find(|m| m.name == name.name).cloned())
            {
                let skip = usize::from(sig.params.first().is_some_and(|(n, _, _)| n == "self"));
                return self.check_call_args(&sig, args, span, skip);
            }
            // Trait method fallback: any trait declaring this method.
            let trait_sig = self.symbols.values().find_map(|sym| match sym {
                Symbol::Trait { methods, .. } => {
                    methods.iter().find(|m| m.name == name.name).cloned()
                }
                _ => None,
            });
            if let Some(sig) = trait_sig {
                let skip = usize::from(sig.params.first().is_some_and(|(n, _, _)| n == "self"));
                return self.check_call_args(&sig, args, span, skip);
            }
        }
        // Field holding a function value?
        let field_ty = self.field_type(&base_ty, name, span);
        match field_ty {
            Ty::Fn { params, ret, .. } => {
                let sig = FnSig {
                    name: name.name.clone(),
                    params: params
                        .into_iter()
                        .map(|t| (String::new(), t, false))
                        .collect(),
                    ret: *ret,
                    is_task: false,
                    generics: Vec::new(),
                    span,
                };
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

    fn check_spawn(&mut self, inner: &Expr, span: Span) -> Ty {
        if let ExprKind::Call { callee, args } = &inner.kind {
            if let ExprKind::Path(path) = &callee.kind {
                if path.segments.len() == 1 {
                    if let Some(Symbol::Fn(sig)) = self.symbols.get(path.last()).cloned() {
                        if sig.is_task {
                            let ret = self.check_call_args(&sig, args, inner.span, 0);
                            return Ty::TaskHandle(Box::new(ret));
                        }
                        self.error_help(
                            "NX0217",
                            format!("`{}` is not a task function", sig.name),
                            span,
                            "only `task fn` functions can be spawned",
                        );
                        self.check_call_args(&sig, args, inner.span, 0);
                        return Ty::Unknown;
                    }
                }
            }
        }
        self.error_help(
            "NX0217",
            "spawn expects a call to a task function, e.g. `spawn worker(1)`",
            span,
            "declare the function with `task fn` and spawn a call to it",
        );
        self.check_expr(inner, None);
        Ty::Unknown
    }

    fn check_unary(
        &mut self,
        op: UnaryOp,
        operand: &Expr,
        expected: Option<&Ty>,
        span: Span,
    ) -> Ty {
        match op {
            UnaryOp::Neg => {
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
                    Ty::Reference { inner, .. } => *inner,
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
                if let Some(binding) = self.lookup(path.last()) {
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
                let ty = self.field_type(&base_ty, name, expr.span);
                (ty, base_mutable)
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
                let ty = match deref_ty(&base_ty) {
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
                (ty, base_mutable)
            }
            ExprKind::Unary {
                op: UnaryOp::Deref,
                operand,
            } => {
                let ty = self.check_expr(operand, None);
                match ty {
                    Ty::Reference { mutable, inner } => (*inner, mutable),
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
                let ok = target_ty.is_numeric()
                    && got.compatible_with(&target_ty)
                    && (op != AssignOp::RemAssign || target_ty.is_integer());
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

    fn check_binary(
        &mut self,
        op: BinaryOp,
        lhs: &Expr,
        rhs: &Expr,
        expected: Option<&Ty>,
        span: Span,
    ) -> Ty {
        use BinaryOp as B;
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
            B::Add | B::Sub | B::Mul | B::Div => {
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
                if (!same || !lhs_ty.is_equatable()) && !lhs_ty.is_unknown() && !rhs_ty.is_unknown()
                {
                    self.operand_error(op, &lhs_ty, &rhs_ty, span);
                }
                Ty::Bool
            }
            B::Lt | B::LtEq | B::Gt | B::GtEq => {
                if (!lhs_ty.is_orderable() || !same) && !lhs_ty.is_unknown() && !rhs_ty.is_unknown()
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
                    Ty::Range(Box::new(lhs_ty))
                } else if lhs_ty.is_unknown() || rhs_ty.is_unknown() {
                    Ty::Range(Box::new(Ty::Unknown))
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

fn ty_mentions(ty: &Ty, name: &str) -> bool {
    match ty {
        Ty::Named { name: n, args } => n == name || args.iter().any(|a| ty_mentions(a, name)),
        Ty::Reference { inner, .. }
        | Ty::Array { element: inner, .. }
        | Ty::Range(inner)
        | Ty::TaskHandle(inner) => ty_mentions(inner, name),
        Ty::Tuple(items) => items.iter().any(|t| ty_mentions(t, name)),
        Ty::Fn { params, ret, .. } => {
            params.iter().any(|t| ty_mentions(t, name)) || ty_mentions(ret, name)
        }
        _ => false,
    }
}

fn infer_generics(param: &Ty, arg: &Ty, generics: &[String], map: &mut HashMap<String, Ty>) {
    match (param, arg) {
        (Ty::Named { name, args }, _) if args.is_empty() && generics.contains(name) => {
            map.entry(name.clone()).or_insert_with(|| arg.clone());
        }
        (Ty::Named { name: a, args: pa }, Ty::Named { name: b, args: aa }) if a == b => {
            for (p, x) in pa.iter().zip(aa.iter()) {
                infer_generics(p, x, generics, map);
            }
        }
        (Ty::Reference { inner: p, .. }, Ty::Reference { inner: a, .. })
        | (Ty::Array { element: p, .. }, Ty::Array { element: a, .. }) => {
            infer_generics(p, a, generics, map);
        }
        (Ty::Tuple(p), Ty::Tuple(a)) => {
            for (x, y) in p.iter().zip(a.iter()) {
                infer_generics(x, y, generics, map);
            }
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
            let (variant, catch_all) = self.check_pattern(&arm.pattern, &scrut_ty);
            if let Some(v) = variant {
                covered.push(v);
            }
            has_catch_all |= catch_all;
            let arm_ty = match &arm.body {
                MatchBody::Expr(e) => self.check_expr(e, Some(&result_ty)),
                MatchBody::Block(b) => self.check_block(b, Some(&result_ty)),
            };
            self.scopes.pop();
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
        if !arms.is_empty()
            && arms.iter().all(|arm| match &arm.body {
                MatchBody::Expr(e) => expr_definitely_returns(e),
                MatchBody::Block(b) => block_definitely_returns(b),
            })
        {
            return Ty::Unknown;
        }
        if !has_catch_all {
            let required = self.required_coverage(&scrut_ty);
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

    /// Returns (covered variant name, is catch-all). Binds pattern
    /// variables in the current scope.
    fn check_pattern(&mut self, pattern: &Pattern, scrut_ty: &Ty) -> (Option<String>, bool) {
        match &pattern.kind {
            PatternKind::Wildcard => (None, true),
            PatternKind::Name(ident) => {
                // Unit variant of the scrutinee enum, or `None`.
                if let Ty::Named { name, .. } = scrut_ty {
                    if name == "Option" && ident.name == "None" {
                        return (Some("None".to_owned()), false);
                    }
                    if let Some(Symbol::Enum { variants, .. }) = self.symbols.get(name) {
                        if variants
                            .iter()
                            .any(|(n, d)| n == &ident.name && matches!(d, VariantDef::Unit))
                        {
                            return (Some(ident.name.clone()), false);
                        }
                    }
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
                (None, true)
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
                    (Some(ctor), false)
                } else {
                    for field in fields {
                        self.check_pattern(field, &Ty::Unknown);
                    }
                    (None, false)
                }
            }
            PatternKind::IntLiteral(raw) => {
                self.check_int_literal(raw, Some(scrut_ty), false, pattern.span);
                if !scrut_ty.is_integer() && !scrut_ty.is_unknown() {
                    self.pattern_type_error("integer", scrut_ty, pattern.span);
                }
                (None, false)
            }
            PatternKind::StringLiteral(_) => {
                if *scrut_ty != Ty::Str && !scrut_ty.is_unknown() {
                    self.pattern_type_error("string", scrut_ty, pattern.span);
                }
                (None, false)
            }
            PatternKind::CharLiteral(_) => {
                if *scrut_ty != Ty::Char && !scrut_ty.is_unknown() {
                    self.pattern_type_error("char", scrut_ty, pattern.span);
                }
                (None, false)
            }
            PatternKind::BoolLiteral(value) => {
                if *scrut_ty != Ty::Bool && !scrut_ty.is_unknown() {
                    self.pattern_type_error("bool", scrut_ty, pattern.span);
                }
                (Some(value.to_string()), false)
            }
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
                        return match variants.iter().find(|(n, _)| n == ctor) {
                            Some((_, VariantDef::Tuple(tys))) => Some(tys.clone()),
                            Some(_) => {
                                self.error(
                                    "NX0220",
                                    format!("variant `{enum_name}::{ctor}` is not a tuple variant"),
                                    span,
                                );
                                None
                            }
                            None => {
                                self.error(
                                    "NX0220",
                                    format!("enum `{enum_name}` has no variant `{ctor}`"),
                                    span,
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
