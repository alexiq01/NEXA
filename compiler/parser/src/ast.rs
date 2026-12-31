//! Abstract syntax tree for NEXA.
//!
//! Every node that can be blamed for an error carries a [`Span`]. The AST
//! mirrors `specs/grammar.md` closely; desugaring happens later in HIR.

use nexa_source::Span;

#[derive(Debug, Clone, PartialEq)]
pub struct Ident {
    pub name: String,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Path {
    pub segments: Vec<Ident>,
    pub span: Span,
}

impl Path {
    /// Last segment name, e.g. `String` in `std::strings::String`.
    #[must_use]
    pub fn last(&self) -> &str {
        self.segments.last().map_or("", |s| s.name.as_str())
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Program {
    pub module: Ident,
    pub items: Vec<Item>,
    pub span: Span,
}

/// A `#[name]` / `#[name(args)]` attribute. Arguments are idents,
/// `key = "value"` pairs, or string literals (FFI link/ownership/repr).
#[derive(Debug, Clone, PartialEq)]
pub struct Attribute {
    pub name: Ident,
    pub args: Vec<AttrArg>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub enum AttrArg {
    Ident(Ident),
    KeyValue {
        key: Ident,
        value: String,
        span: Span,
    },
    Str(String, Span),
}

impl Attribute {
    #[must_use]
    pub fn has_arg(&self, name: &str) -> bool {
        self.args
            .iter()
            .any(|a| matches!(a, AttrArg::Ident(id) if id.name == name))
    }
    #[must_use]
    pub fn value_of(&self, key: &str) -> Option<&str> {
        self.args.iter().find_map(|a| match a {
            AttrArg::KeyValue { key: k, value, .. } if k.name == key => Some(value.as_str()),
            _ => None,
        })
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Item {
    pub public: bool,
    pub attributes: Vec<Attribute>,
    pub kind: ItemKind,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub enum ItemKind {
    Fn(FnDecl),
    Struct(StructDecl),
    Enum(EnumDecl),
    Trait(TraitDecl),
    Impl(ImplDecl),
    Const(ConstDecl),
    Use(UseDecl),
    Resource(ResourceDecl),
    ExternBlock(ExternBlock),
}

/// `extern "C" { ... }`: foreign declarations behind an unsafe boundary.
#[derive(Debug, Clone, PartialEq)]
pub struct ExternBlock {
    /// ABI string as written, e.g. `"C"`. Only `"C"` is supported.
    pub abi: String,
    pub abi_span: Span,
    pub functions: Vec<ExternFn>,
    pub opaque_types: Vec<Ident>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ExternFn {
    pub attributes: Vec<Attribute>,
    pub name: Ident,
    pub params: Vec<Param>,
    pub return_type: Option<Type>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub struct GenericParam {
    pub kind: GenericKind,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub enum GenericKind {
    Lifetime(String),
    Type { name: Ident, bounds: Vec<Path> },
}

#[derive(Debug, Clone, PartialEq)]
pub struct Param {
    pub attributes: Vec<Attribute>,
    pub mutable: bool,
    pub name: Ident,
    pub ty: Type,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub struct FnDecl {
    pub is_task: bool,
    pub is_async: bool,
    pub name: Ident,
    pub generics: Vec<GenericParam>,
    pub params: Vec<Param>,
    /// `None` means the function returns `Unit`.
    pub return_type: Option<Type>,
    pub body: Block,
}

#[derive(Debug, Clone, PartialEq)]
pub struct FnSignature {
    pub name: Ident,
    pub params: Vec<Param>,
    pub return_type: Option<Type>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Field {
    pub public: bool,
    pub name: Ident,
    pub ty: Type,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub struct StructDecl {
    pub name: Ident,
    pub generics: Vec<GenericParam>,
    pub fields: Vec<Field>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct EnumDecl {
    pub name: Ident,
    pub generics: Vec<GenericParam>,
    pub variants: Vec<Variant>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Variant {
    pub name: Ident,
    pub kind: VariantKind,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub enum VariantKind {
    Unit,
    Tuple(Vec<Type>),
    Struct(Vec<Field>),
}

#[derive(Debug, Clone, PartialEq)]
pub struct TraitDecl {
    pub name: Ident,
    pub generics: Vec<GenericParam>,
    pub methods: Vec<FnSignature>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ImplDecl {
    pub generics: Vec<GenericParam>,
    /// `Some` for `impl Trait for Type`, `None` for inherent impls.
    pub trait_path: Option<Path>,
    pub self_type: Type,
    pub methods: Vec<FnDecl>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ConstDecl {
    pub name: Ident,
    pub ty: Type,
    pub value: Expr,
}

#[derive(Debug, Clone, PartialEq)]
pub struct UseDecl {
    pub path: Path,
    pub alias: Option<Ident>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ResourceDecl {
    pub name: Ident,
    pub entries: Vec<ResourceEntry>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ResourceEntry {
    pub key: Ident,
    /// Raw integer literal text, e.g. `256`.
    pub value: String,
    /// Unit identifier, e.g. `MiB`, `cores`, `seconds`.
    pub unit: Ident,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Type {
    pub kind: TypeKind,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub enum TypeKind {
    /// Named type, possibly generic: `i64`, `Option<T>`, `std::io::File`.
    Named {
        path: Path,
        args: Vec<Type>,
    },
    Reference {
        lifetime: Option<String>,
        mutable: bool,
        inner: Box<Type>,
    },
    Array {
        element: Box<Type>,
        /// Raw integer literal text for the length.
        len: String,
    },
    Tuple(Vec<Type>),
    Unit,
    /// Raw pointer `*const T` / `*mut T`. Dereferencing is unsafe.
    Pointer {
        mutable: bool,
        inner: Box<Type>,
    },
    /// Function pointer `fn(A) -> B` or `extern "C" fn(A) -> B`.
    FnPointer {
        extern_c: bool,
        params: Vec<Type>,
        ret: Box<Type>,
    },
    /// Borrowed trait object pointee `dyn Trait`; only valid directly
    /// under `&` / `&mut` (enforced by the parser).
    Dyn {
        trait_path: Path,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub struct Block {
    pub statements: Vec<Stmt>,
    /// Final expression without a semicolon; the block's value.
    pub tail: Option<Box<Expr>>,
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
        mutable: bool,
        name: Ident,
        ty: Option<Type>,
        value: Expr,
    },
    Return(Option<Expr>),
    Break,
    Continue,
    Expr(Expr),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Expr {
    pub kind: ExprKind,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub enum ExprKind {
    IntLiteral(String),
    FloatLiteral(String),
    StringLiteral(String),
    /// `f"text {expr} text"`: alternating literal text and embedded
    /// expressions. The value has type `String`.
    InterpolatedString(Vec<InterpPart>),
    CharLiteral(char),
    BoolLiteral(bool),
    /// `()` unit literal.
    UnitLiteral,
    Path(Path),
    Array(Vec<Expr>),
    /// Tuple literal `(a, b)` (at least one element, comma required:
    /// `(a)` is grouping and `()` is unit).
    Tuple(Vec<Expr>),
    StructLiteral {
        path: Path,
        fields: Vec<(Ident, Expr)>,
    },
    Call {
        callee: Box<Expr>,
        args: Vec<Expr>,
    },
    Index {
        base: Box<Expr>,
        index: Box<Expr>,
    },
    Field {
        base: Box<Expr>,
        name: Ident,
    },
    /// Postfix `?` error propagation.
    Try(Box<Expr>),
    Unary {
        op: UnaryOp,
        operand: Box<Expr>,
    },
    Binary {
        op: BinaryOp,
        lhs: Box<Expr>,
        rhs: Box<Expr>,
    },
    Assign {
        op: AssignOp,
        target: Box<Expr>,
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
    For {
        name: Ident,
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
    Spawn(Box<Expr>),
    Await(Box<Expr>),
    /// `lazy worker(args)`: a lazy future. The call's arguments are
    /// evaluated now, but the async/task function body does not
    /// start until the resulting `Future<T>` is awaited (or spawned
    /// with `.spawn()`); dropping it unstarted cancels it.
    Lazy(Box<Expr>),
    /// `expr as Type` explicit conversion.
    Cast {
        value: Box<Expr>,
        ty: Type,
    },
    /// Closure (lambda) with captures: `|x| x + 1`, `|x: i64| -> i64 { x }`,
    /// or `|| 42`. Its type is the non-extern function type
    /// `fn(A) -> B`; captures are by value (copy for `Copy` types, move
    /// otherwise — see `specs/language-spec-v1.md`).
    Closure(Box<Closure>),
}

/// A closure literal. Boxed so `ExprKind` stays small: the parser's
/// nesting-depth cap is calibrated against its stack frame size.
#[derive(Debug, Clone, PartialEq)]
pub struct Closure {
    pub params: Vec<ClosureParam>,
    pub return_type: Option<Type>,
    pub body: ClosureBody,
}

/// One closure parameter. The type may be omitted when it can be
/// inferred from the expected `fn(...) -> ...` type at the use site.
#[derive(Debug, Clone, PartialEq)]
pub struct ClosureParam {
    pub mutable: bool,
    pub name: Ident,
    pub ty: Option<Type>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub enum ClosureBody {
    Expr(Box<Expr>),
    Block(Block),
}

#[derive(Debug, Clone, PartialEq)]
pub enum InterpPart {
    Text(String),
    Expr(Box<Expr>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnaryOp {
    Neg,
    Not,
    BitNot,
    Borrow,
    BorrowMut,
    Deref,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BinaryOp {
    Add,
    Sub,
    Mul,
    Div,
    Rem,
    Eq,
    NotEq,
    Lt,
    LtEq,
    Gt,
    GtEq,
    And,
    Or,
    BitAnd,
    BitOr,
    BitXor,
    Shl,
    Shr,
    Range,
    RangeInclusive,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AssignOp {
    Assign,
    AddAssign,
    SubAssign,
    MulAssign,
    DivAssign,
    RemAssign,
}

#[derive(Debug, Clone, PartialEq)]
pub struct MatchArm {
    pub pattern: Pattern,
    /// Optional `if cond` guard; the arm matches only when the guard
    /// (checked with the pattern bindings in scope) is true.
    pub guard: Option<Expr>,
    pub body: MatchBody,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub enum MatchBody {
    Expr(Expr),
    Block(Block),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Pattern {
    pub kind: PatternKind,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub enum PatternKind {
    Wildcard,
    /// Binding or unit variant; semantic analysis decides which.
    Name(Ident),
    /// Variant constructor pattern `Some(p)`, `Shape::Rect(w, h)`.
    Tuple {
        path: Path,
        fields: Vec<Pattern>,
    },
    /// Struct / struct-variant destructuring:
    /// `Point { x, y: 0, .. }`, `Shape::Rect { w, .. }`.
    /// `rest` is the trailing `..` (remaining fields ignored);
    /// without it every field must be named.
    Struct {
        path: Path,
        fields: Vec<FieldPattern>,
        rest: bool,
    },
    /// Tuple destructuring `(p, q)`; a parenthesized single pattern
    /// `(p)` is just `p`.
    TupleValue(Vec<Pattern>),
    /// Or-pattern `p | q | ...`: matches when any alternative
    /// matches. Every alternative must bind the same names with the
    /// same types (checked semantically, `NX0220`).
    Or(Vec<Pattern>),
    IntLiteral {
        raw: String,
        negative: bool,
    },
    StringLiteral(String),
    CharLiteral(char),
    BoolLiteral(bool),
}

/// One `field` / `field: pattern` entry of a struct pattern. A
/// shorthand `field` binds a variable of the same name.
#[derive(Debug, Clone, PartialEq)]
pub struct FieldPattern {
    pub name: Ident,
    pub pattern: Pattern,
}
