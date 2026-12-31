use nexa_source::Span;

/// The kind of a lexical token.
///
/// Literal kinds carry their decoded value where decoding is unambiguous at
/// lex time (strings, chars, booleans). Numeric literals keep their raw text;
/// range checking belongs to semantic analysis, which knows the target type.
#[derive(Debug, Clone, PartialEq)]
pub enum TokenKind {
    // Identifiers and literals
    Ident(String),
    Lifetime(String),
    IntLiteral(String),
    FloatLiteral(String),
    StringLiteral(String),
    /// `f"..."` interpolation parts. The lexer emits
    /// `FormatStringStart(text)`, then ordinary tokens for the first
    /// `{expr}`, then `FormatStringMiddle(text)` / more expressions,
    /// and finally `FormatStringEnd(text)`. `{{`/`}}` in the source
    /// decode to literal braces in the text parts.
    FormatStringStart(String),
    FormatStringMiddle(String),
    FormatStringEnd(String),
    CharLiteral(char),
    BoolLiteral(bool),

    // Keywords
    Module,
    Fn,
    Let,
    Var,
    Const,
    Struct,
    Enum,
    Trait,
    Impl,
    Pub,
    Use,
    As,
    If,
    Else,
    While,
    For,
    In,
    Loop,
    Break,
    Continue,
    Return,
    Match,
    Task,
    Spawn,
    Await,
    Resource,
    Extern,
    Unsafe,
    Mut,
    Ref,
    Move,
    SelfKw,
    SelfType,

    // Punctuation and operators
    Plus,
    Minus,
    Star,
    Slash,
    Percent,
    Eq,         // =
    EqEq,       // ==
    NotEq,      // !=
    Lt,         // <
    LtEq,       // <=
    Gt,         // >
    GtEq,       // >=
    AndAnd,     // &&
    OrOr,       // ||
    Bang,       // !
    Amp,        // &
    Pipe,       // |
    Caret,      // ^
    Tilde,      // ~
    Shl,        // <<
    Shr,        // >>
    PlusEq,     // +=
    MinusEq,    // -=
    StarEq,     // *=
    SlashEq,    // /=
    PercentEq,  // %=
    Arrow,      // ->
    FatArrow,   // =>
    Colon,      // :
    ColonColon, // ::
    Semicolon,
    Comma,
    Dot,      // .
    DotDot,   // ..
    DotDotEq, // ..=
    Question, // ?
    Hash,     // #
    Dollar,   // $ (macro metavariables)
    LParen,
    RParen,
    LBrace,
    RBrace,
    LBracket,
    RBracket,

    Eof,
}

impl TokenKind {
    /// Short human-readable name used in parser diagnostics.
    #[must_use]
    pub fn describe(&self) -> String {
        match self {
            Self::Ident(name) => format!("identifier `{name}`"),
            Self::Lifetime(name) => format!("lifetime `'{name}`"),
            Self::IntLiteral(v) => format!("integer literal `{v}`"),
            Self::FloatLiteral(v) => format!("float literal `{v}`"),
            Self::StringLiteral(_) => "string literal".to_owned(),
            Self::FormatStringStart(_) => "interpolated string `f\"...{`".to_owned(),
            Self::FormatStringMiddle(_) => "`}...{` in interpolated string".to_owned(),
            Self::FormatStringEnd(_) => "`}...\"` end of interpolated string".to_owned(),
            Self::CharLiteral(c) => format!("char literal '{c}'"),
            Self::BoolLiteral(v) => format!("`{v}`"),
            Self::Eof => "end of file".to_owned(),
            other => format!("`{}`", other.fixed_text().unwrap_or("?")),
        }
    }

    /// The exact source text for keywords and punctuation, if fixed.
    #[must_use]
    pub const fn fixed_text(&self) -> Option<&'static str> {
        Some(match self {
            Self::Module => "module",
            Self::Fn => "fn",
            Self::Let => "let",
            Self::Var => "var",
            Self::Const => "const",
            Self::Struct => "struct",
            Self::Enum => "enum",
            Self::Trait => "trait",
            Self::Impl => "impl",
            Self::Pub => "pub",
            Self::Use => "use",
            Self::As => "as",
            Self::If => "if",
            Self::Else => "else",
            Self::While => "while",
            Self::For => "for",
            Self::In => "in",
            Self::Loop => "loop",
            Self::Break => "break",
            Self::Continue => "continue",
            Self::Return => "return",
            Self::Match => "match",
            Self::Task => "task",
            Self::Spawn => "spawn",
            Self::Await => "await",
            Self::Resource => "resource",
            Self::Extern => "extern",
            Self::Unsafe => "unsafe",
            Self::Mut => "mut",
            Self::Ref => "ref",
            Self::Move => "move",
            Self::SelfKw => "self",
            Self::SelfType => "Self",
            Self::Plus => "+",
            Self::Minus => "-",
            Self::Star => "*",
            Self::Slash => "/",
            Self::Percent => "%",
            Self::Eq => "=",
            Self::EqEq => "==",
            Self::NotEq => "!=",
            Self::Lt => "<",
            Self::LtEq => "<=",
            Self::Gt => ">",
            Self::GtEq => ">=",
            Self::AndAnd => "&&",
            Self::OrOr => "||",
            Self::Bang => "!",
            Self::Amp => "&",
            Self::Pipe => "|",
            Self::Caret => "^",
            Self::Tilde => "~",
            Self::Shl => "<<",
            Self::Shr => ">>",
            Self::PlusEq => "+=",
            Self::MinusEq => "-=",
            Self::StarEq => "*=",
            Self::SlashEq => "/=",
            Self::PercentEq => "%=",
            Self::Arrow => "->",
            Self::FatArrow => "=>",
            Self::Colon => ":",
            Self::ColonColon => "::",
            Self::Semicolon => ";",
            Self::Comma => ",",
            Self::Dot => ".",
            Self::DotDot => "..",
            Self::DotDotEq => "..=",
            Self::Question => "?",
            Self::Hash => "#",
            Self::Dollar => "$",
            Self::LParen => "(",
            Self::RParen => ")",
            Self::LBrace => "{",
            Self::RBrace => "}",
            Self::LBracket => "[",
            Self::RBracket => "]",
            _ => return None,
        })
    }
}

/// A token with its source span.
#[derive(Debug, Clone, PartialEq)]
pub struct Token {
    pub kind: TokenKind,
    pub span: Span,
}

impl Token {
    #[must_use]
    pub const fn new(kind: TokenKind, span: Span) -> Self {
        Self { kind, span }
    }
}
