//! Lexer for the NEXA programming language.
//!
//! Turns a [`SourceFile`] into a stream of [`Token`]s. The lexer never
//! panics and never stops at the first problem: it records a
//! [`Diagnostic`] with a stable `NX0xxx` code, recovers, and keeps going,
//! so one run can report every lexical error in a file.
//!
//! Error codes:
//! - `NX0001` unexpected character
//! - `NX0002` unterminated block comment
//! - `NX0003` unterminated string literal
//! - `NX0004` invalid escape sequence
//! - `NX0005` invalid character literal
//! - `NX0006` invalid numeric literal
//! - `NX0007` unmatched `}` in an interpolated (`f"..."`) string

mod token;

pub use token::{Token, TokenKind};

use nexa_source::{Diagnostic, SourceFile, Span};

/// Result of lexing one file. `tokens` always ends with [`TokenKind::Eof`].
#[derive(Debug)]
pub struct LexResult {
    pub tokens: Vec<Token>,
    pub diagnostics: Vec<Diagnostic>,
}

impl LexResult {
    #[must_use]
    pub fn has_errors(&self) -> bool {
        !self.diagnostics.is_empty()
    }
}

/// Lex a whole source file.
#[must_use]
pub fn lex(file: &SourceFile) -> LexResult {
    Lexer::new(file).run()
}

const NUMERIC_SUFFIXES: [&str; 14] = [
    "i8", "i16", "i32", "i64", "i128", "u8", "u16", "u32", "u64", "u128", "f32", "f64", "usize",
    "isize",
];

struct Lexer<'a> {
    file: &'a SourceFile,
    pos: usize,
    diagnostics: Vec<Diagnostic>,
    /// Brace depth of each enclosing `f"...{expr}..."` interpolation.
    /// While the innermost depth is 0, a `}` resumes scanning the
    /// string text instead of producing an `RBrace` token.
    format_expr_depths: Vec<usize>,
}

impl<'a> Lexer<'a> {
    fn new(file: &'a SourceFile) -> Self {
        Self {
            file,
            pos: 0,
            diagnostics: Vec::new(),
            format_expr_depths: Vec::new(),
        }
    }

    fn run(mut self) -> LexResult {
        let mut tokens = Vec::new();
        loop {
            self.skip_trivia();
            let start = self.pos;
            let Some(c) = self.peek_char() else {
                tokens.push(Token::new(TokenKind::Eof, self.span(start)));
                break;
            };
            if c == '}' && self.format_expr_depths.last() == Some(&0) {
                self.format_expr_depths.pop();
                self.bump(); // }
                let kind = self.lex_format_text(false);
                tokens.push(Token::new(kind, self.span(start)));
                continue;
            }
            let kind = match c {
                c if is_ident_start(c) => Some(self.lex_ident_or_keyword()),
                c if c.is_ascii_digit() => Some(self.lex_number()),
                '"' => Some(self.lex_string()),
                '\'' => Some(self.lex_char_or_lifetime()),
                _ => self.lex_punctuation(),
            };
            // `lex_punctuation` returns None after reporting an unknown
            // character; recovery is simply to continue with the next one.
            if let Some(kind) = kind {
                match &kind {
                    TokenKind::LBrace => {
                        if let Some(depth) = self.format_expr_depths.last_mut() {
                            *depth += 1;
                        }
                    }
                    TokenKind::RBrace => {
                        if let Some(depth) = self.format_expr_depths.last_mut() {
                            *depth = depth.saturating_sub(1);
                        }
                    }
                    _ => {}
                }
                tokens.push(Token::new(kind, self.span(start)));
            }
        }
        LexResult {
            tokens,
            diagnostics: self.diagnostics,
        }
    }

    // -- cursor helpers ---------------------------------------------------

    fn text(&self) -> &'a str {
        self.file.text()
    }

    fn peek_char(&self) -> Option<char> {
        self.text()[self.pos..].chars().next()
    }

    fn peek_second_char(&self) -> Option<char> {
        self.text()[self.pos..].chars().nth(1)
    }

    fn bump(&mut self) -> Option<char> {
        let c = self.peek_char()?;
        self.pos += c.len_utf8();
        Some(c)
    }

    fn eat(&mut self, expected: char) -> bool {
        if self.peek_char() == Some(expected) {
            self.pos += expected.len_utf8();
            true
        } else {
            false
        }
    }

    fn span(&self, start: usize) -> Span {
        Span::new(
            u32::try_from(start).unwrap_or(u32::MAX),
            u32::try_from(self.pos).unwrap_or(u32::MAX),
        )
    }

    fn error(&mut self, code: &'static str, message: impl Into<String>, span: Span) {
        self.diagnostics
            .push(Diagnostic::error(code, message, span));
    }

    // -- trivia -----------------------------------------------------------

    fn skip_trivia(&mut self) {
        loop {
            match self.peek_char() {
                Some(c) if c.is_whitespace() => {
                    self.bump();
                }
                Some('/') if self.peek_second_char() == Some('/') => {
                    while let Some(c) = self.peek_char() {
                        if c == '\n' {
                            break;
                        }
                        self.bump();
                    }
                }
                Some('/') if self.peek_second_char() == Some('*') => {
                    self.skip_block_comment();
                }
                _ => break,
            }
        }
    }

    /// Block comments nest, so `/* /* */ */` is one comment.
    fn skip_block_comment(&mut self) {
        let start = self.pos;
        self.bump(); // /
        self.bump(); // *
        let mut depth = 1usize;
        while depth > 0 {
            match self.peek_char() {
                None => {
                    let span = self.span(start);
                    self.diagnostics.push(
                        Diagnostic::error("NX0002", "unterminated block comment", span)
                            .with_help("close the comment with `*/`"),
                    );
                    return;
                }
                Some('/') if self.peek_second_char() == Some('*') => {
                    depth += 1;
                    self.bump();
                    self.bump();
                }
                Some('*') if self.peek_second_char() == Some('/') => {
                    depth -= 1;
                    self.bump();
                    self.bump();
                }
                Some(_) => {
                    self.bump();
                }
            }
        }
    }

    // -- identifiers and keywords -----------------------------------------

    fn lex_ident_or_keyword(&mut self) -> TokenKind {
        let start = self.pos;
        while let Some(c) = self.peek_char() {
            if is_ident_continue(c) {
                self.bump();
            } else {
                break;
            }
        }
        let word = &self.text()[start..self.pos];
        if word == "f" && self.peek_char() == Some('"') {
            self.bump(); // opening quote
            return self.lex_format_text(true);
        }
        match word {
            "module" => TokenKind::Module,
            "fn" => TokenKind::Fn,
            "let" => TokenKind::Let,
            "var" => TokenKind::Var,
            "const" => TokenKind::Const,
            "struct" => TokenKind::Struct,
            "enum" => TokenKind::Enum,
            "trait" => TokenKind::Trait,
            "impl" => TokenKind::Impl,
            "pub" => TokenKind::Pub,
            "use" => TokenKind::Use,
            "as" => TokenKind::As,
            "if" => TokenKind::If,
            "else" => TokenKind::Else,
            "while" => TokenKind::While,
            "for" => TokenKind::For,
            "in" => TokenKind::In,
            "loop" => TokenKind::Loop,
            "break" => TokenKind::Break,
            "continue" => TokenKind::Continue,
            "return" => TokenKind::Return,
            "match" => TokenKind::Match,
            "task" => TokenKind::Task,
            "spawn" => TokenKind::Spawn,
            "await" => TokenKind::Await,
            "resource" => TokenKind::Resource,
            "extern" => TokenKind::Extern,
            "unsafe" => TokenKind::Unsafe,
            "mut" => TokenKind::Mut,
            "ref" => TokenKind::Ref,
            "move" => TokenKind::Move,
            "self" => TokenKind::SelfKw,
            "Self" => TokenKind::SelfType,
            "true" => TokenKind::BoolLiteral(true),
            "false" => TokenKind::BoolLiteral(false),
            _ => TokenKind::Ident(word.to_owned()),
        }
    }

    // -- numbers ----------------------------------------------------------

    fn lex_number(&mut self) -> TokenKind {
        let start = self.pos;
        let mut is_float = false;

        if self.peek_char() == Some('0')
            && matches!(
                self.peek_second_char(),
                Some('x' | 'X' | 'b' | 'B' | 'o' | 'O')
            )
        {
            let radix = match self.peek_second_char() {
                Some('x' | 'X') => 16,
                Some('b' | 'B') => 2,
                _ => 8,
            };
            self.bump(); // 0
            self.bump(); // radix letter
            let digits_start = self.pos;
            while let Some(c) = self.peek_char() {
                if c == '_' || c.is_ascii_alphanumeric() {
                    if c != '_' && c.to_digit(radix).is_none() {
                        let span = self.span(self.pos);
                        // consume the bad digit so we report it once
                        self.bump();
                        self.error(
                            "NX0006",
                            format!("invalid digit `{c}` for base {radix} literal"),
                            span,
                        );
                    } else {
                        self.bump();
                    }
                } else {
                    break;
                }
            }
            if self.pos == digits_start {
                let span = self.span(start);
                self.error("NX0006", "numeric literal has no digits", span);
            }
        } else {
            self.eat_digits();
            // Fractional part: `1.5` is a float, but `1..10` is a range and
            // `1.method()` is a method call, so only take `.` before a digit.
            if self.peek_char() == Some('.')
                && self.peek_second_char().is_some_and(|c| c.is_ascii_digit())
            {
                is_float = true;
                self.bump(); // .
                self.eat_digits();
            }
            if matches!(self.peek_char(), Some('e' | 'E')) {
                // Only an exponent if digits follow the optional sign;
                // otherwise `1 else` would swallow the `e`.
                let rest = &self.text()[self.pos..];
                let mut chars = rest.chars();
                chars.next(); // e
                let mut next = chars.next();
                if matches!(next, Some('+' | '-')) {
                    next = chars.next();
                }
                if next.is_some_and(|c| c.is_ascii_digit()) {
                    is_float = true;
                    self.bump(); // e
                    if matches!(self.peek_char(), Some('+' | '-')) {
                        self.bump();
                    }
                    self.eat_digits();
                }
            }
        }

        // Optional type suffix, e.g. `42i64`, `1.5f32`.
        if self.peek_char().is_some_and(is_ident_start) {
            let suffix_start = self.pos;
            while let Some(c) = self.peek_char() {
                if is_ident_continue(c) {
                    self.bump();
                } else {
                    break;
                }
            }
            let suffix = &self.text()[suffix_start..self.pos];
            if !NUMERIC_SUFFIXES.contains(&suffix) {
                let span = self.span(suffix_start);
                self.diagnostics.push(
                    Diagnostic::error("NX0006", format!("invalid numeric suffix `{suffix}`"), span)
                        .with_help("valid suffixes are i8..i128, u8..u128, f32, f64, isize, usize"),
                );
            } else if suffix.starts_with('f') {
                is_float = true;
            }
        }

        let raw = self.text()[start..self.pos].to_owned();
        if is_float {
            TokenKind::FloatLiteral(raw)
        } else {
            TokenKind::IntLiteral(raw)
        }
    }

    fn eat_digits(&mut self) {
        while let Some(c) = self.peek_char() {
            if c.is_ascii_digit() || c == '_' {
                self.bump();
            } else {
                break;
            }
        }
    }

    // -- strings and chars --------------------------------------------------

    fn lex_string(&mut self) -> TokenKind {
        let start = self.pos;
        self.bump(); // opening quote
        let mut value = String::new();
        loop {
            match self.peek_char() {
                None | Some('\n') => {
                    let span = self.span(start);
                    self.diagnostics.push(
                        Diagnostic::error("NX0003", "unterminated string literal", span)
                            .with_help("close the string with a double quote"),
                    );
                    break;
                }
                Some('"') => {
                    self.bump();
                    break;
                }
                Some('\\') => {
                    if let Some(c) = self.lex_escape() {
                        value.push(c);
                    }
                }
                Some(c) => {
                    value.push(c);
                    self.bump();
                }
            }
        }
        TokenKind::StringLiteral(value)
    }

    /// Scan one text part of an `f"..."` string. The cursor is just
    /// past the opening quote (`first`) or just past the `}` that
    /// closed an interpolation. A single `{` starts the next
    /// interpolation expression (ordinary tokens follow); `{{` and
    /// `}}` are literal braces; a lone `}` is `NX0007`.
    fn lex_format_text(&mut self, first: bool) -> TokenKind {
        let start = self.pos;
        let mut value = String::new();
        loop {
            match self.peek_char() {
                None | Some('\n') => {
                    let span = self.span(start);
                    self.diagnostics.push(
                        Diagnostic::error("NX0003", "unterminated string literal", span)
                            .with_help("close the string with a double quote"),
                    );
                    return TokenKind::FormatStringEnd(value);
                }
                Some('"') => {
                    self.bump();
                    return TokenKind::FormatStringEnd(value);
                }
                Some('{') => {
                    self.bump();
                    if self.eat('{') {
                        value.push('{');
                    } else {
                        self.format_expr_depths.push(0);
                        return if first {
                            TokenKind::FormatStringStart(value)
                        } else {
                            TokenKind::FormatStringMiddle(value)
                        };
                    }
                }
                Some('}') => {
                    let brace_start = self.pos;
                    self.bump();
                    if self.eat('}') {
                        value.push('}');
                    } else {
                        let span = self.span(brace_start);
                        self.diagnostics.push(
                            Diagnostic::error(
                                "NX0007",
                                "unmatched `}` in interpolated string",
                                span,
                            )
                            .with_help("write `}}` for a literal `}`"),
                        );
                        value.push('}');
                    }
                }
                Some('\\') => {
                    if let Some(c) = self.lex_escape() {
                        value.push(c);
                    }
                }
                Some(c) => {
                    value.push(c);
                    self.bump();
                }
            }
        }
    }

    /// Lex one escape sequence; the cursor is on the backslash.
    fn lex_escape(&mut self) -> Option<char> {
        let start = self.pos;
        self.bump(); // backslash
        let Some(c) = self.bump() else {
            let span = self.span(start);
            self.error("NX0004", "unterminated escape sequence", span);
            return None;
        };
        let decoded = match c {
            'n' => Some('\n'),
            'r' => Some('\r'),
            't' => Some('\t'),
            '0' => Some('\0'),
            '\\' => Some('\\'),
            '"' => Some('"'),
            '\'' => Some('\''),
            'u' => return self.lex_unicode_escape(start),
            _ => None,
        };
        if decoded.is_none() {
            let span = self.span(start);
            self.diagnostics.push(
                Diagnostic::error("NX0004", format!("invalid escape sequence `\\{c}`"), span)
                    .with_help("valid escapes are \\n \\r \\t \\0 \\\\ \\\" \\' and \\u{...}"),
            );
        }
        decoded
    }

    fn lex_unicode_escape(&mut self, start: usize) -> Option<char> {
        if !self.eat('{') {
            let span = self.span(start);
            self.error("NX0004", "unicode escape must look like `\\u{1F600}`", span);
            return None;
        }
        let digits_start = self.pos;
        while self.peek_char().is_some_and(|c| c.is_ascii_hexdigit()) {
            self.bump();
        }
        let digits = &self.text()[digits_start..self.pos];
        let closed = self.eat('}');
        let value = u32::from_str_radix(digits, 16)
            .ok()
            .filter(|_| closed && !digits.is_empty() && digits.len() <= 6)
            .and_then(char::from_u32);
        if value.is_none() {
            let span = self.span(start);
            self.error("NX0004", "invalid unicode escape sequence", span);
        }
        value
    }

    fn lex_char_or_lifetime(&mut self) -> TokenKind {
        let start = self.pos;
        self.bump(); // '
                     // `'a` with no closing quote is a lifetime; `'a'` is a char.
        if self.peek_char().is_some_and(is_ident_start) {
            let rest = &self.text()[self.pos..];
            let ident_len = rest
                .chars()
                .take_while(|&c| is_ident_continue(c))
                .map(char::len_utf8)
                .sum::<usize>();
            if !rest[ident_len..].starts_with('\'') {
                let name = rest[..ident_len].to_owned();
                self.pos += ident_len;
                return TokenKind::Lifetime(name);
            }
        }
        let value = match self.peek_char() {
            Some('\\') => self.lex_escape(),
            Some('\'' | '\n') | None => None,
            Some(c) => {
                self.bump();
                Some(c)
            }
        };
        if !self.eat('\'') {
            // Consume up to the closing quote or line end to recover.
            while let Some(c) = self.peek_char() {
                if c == '\'' || c == '\n' {
                    break;
                }
                self.bump();
            }
            self.eat('\'');
            let span = self.span(start);
            self.diagnostics.push(
                Diagnostic::error("NX0005", "invalid character literal", span)
                    .with_help("a character literal holds exactly one character, e.g. 'a'"),
            );
            return TokenKind::CharLiteral('\0');
        }
        if let Some(c) = value {
            TokenKind::CharLiteral(c)
        } else {
            let span = self.span(start);
            self.error("NX0005", "empty character literal", span);
            TokenKind::CharLiteral('\0')
        }
    }

    // -- punctuation --------------------------------------------------------

    fn lex_punctuation(&mut self) -> Option<TokenKind> {
        let start = self.pos;
        let c = self.bump()?;
        let kind = match c {
            '+' => self.two('=', TokenKind::PlusEq, TokenKind::Plus),
            '-' => {
                if self.eat('>') {
                    TokenKind::Arrow
                } else {
                    self.two('=', TokenKind::MinusEq, TokenKind::Minus)
                }
            }
            '*' => self.two('=', TokenKind::StarEq, TokenKind::Star),
            '/' => self.two('=', TokenKind::SlashEq, TokenKind::Slash),
            '%' => self.two('=', TokenKind::PercentEq, TokenKind::Percent),
            '=' => {
                if self.eat('=') {
                    TokenKind::EqEq
                } else if self.eat('>') {
                    TokenKind::FatArrow
                } else {
                    TokenKind::Eq
                }
            }
            '!' => self.two('=', TokenKind::NotEq, TokenKind::Bang),
            '<' => {
                if self.eat('<') {
                    TokenKind::Shl
                } else {
                    self.two('=', TokenKind::LtEq, TokenKind::Lt)
                }
            }
            '>' => {
                if self.eat('>') {
                    TokenKind::Shr
                } else {
                    self.two('=', TokenKind::GtEq, TokenKind::Gt)
                }
            }
            '&' => self.two('&', TokenKind::AndAnd, TokenKind::Amp),
            '|' => self.two('|', TokenKind::OrOr, TokenKind::Pipe),
            '^' => TokenKind::Caret,
            '~' => TokenKind::Tilde,
            ':' => self.two(':', TokenKind::ColonColon, TokenKind::Colon),
            ';' => TokenKind::Semicolon,
            ',' => TokenKind::Comma,
            '.' => {
                if self.eat('.') {
                    self.two('=', TokenKind::DotDotEq, TokenKind::DotDot)
                } else {
                    TokenKind::Dot
                }
            }
            '?' => TokenKind::Question,
            '#' => TokenKind::Hash,
            '$' => TokenKind::Dollar,
            '(' => TokenKind::LParen,
            ')' => TokenKind::RParen,
            '{' => TokenKind::LBrace,
            '}' => TokenKind::RBrace,
            '[' => TokenKind::LBracket,
            ']' => TokenKind::RBracket,
            _ => {
                let span = self.span(start);
                self.error("NX0001", format!("unexpected character `{c}`"), span);
                return None;
            }
        };
        Some(kind)
    }

    fn two(&mut self, second: char, both: TokenKind, single: TokenKind) -> TokenKind {
        if self.eat(second) {
            both
        } else {
            single
        }
    }
}

fn is_ident_start(c: char) -> bool {
    c == '_' || c.is_alphabetic()
}

fn is_ident_continue(c: char) -> bool {
    c == '_' || c.is_alphanumeric()
}
