//! Recursive-descent parser for NEXA (Milestone 3).
//!
//! Implements the EBNF grammar in `specs/grammar.md`. The parser never
//! panics on hostile input: it records diagnostics with stable `NX01xx`
//! codes, synchronizes to the next `;` or `}`, and keeps going so one run
//! reports many errors. Nesting depth is capped so deeply nested input
//! cannot overflow the stack.
//!
//! Error codes:
//! - `NX0101` expected a specific token, found something else
//! - `NX0102` expected an identifier
//! - `NX0103` expected an expression
//! - `NX0104` expected a type
//! - `NX0105` expected an item
//! - `NX0106` expected a pattern
//! - `NX0107` expected a statement / missing semicolon
//! - `NX0108` nesting too deep
//! - `NX0109` macro definition / invocation problem (see `macros`)

pub mod ast;
mod macros;

use ast::{
    AssignOp, AttrArg, Attribute, BinaryOp, Block, Closure, ClosureBody, ClosureParam, ConstDecl,
    EnumDecl, Expr, ExprKind, ExternBlock, ExternFn, Field, FieldPattern, FnDecl, FnSignature,
    GenericKind, GenericParam, Ident, ImplDecl, InterpPart, Item, ItemKind, MatchArm, MatchBody,
    Param, Path, Pattern, PatternKind, Program, ResourceDecl, ResourceEntry, Stmt, StmtKind,
    StructDecl, TraitDecl, Type, TypeKind, UnaryOp, UseDecl, Variant, VariantKind,
};
use nexa_lexer::{lex, Token, TokenKind};
use nexa_source::{Diagnostic, SourceFile, Span};

/// Maximum nesting depth for expressions, blocks and types.
const MAX_DEPTH: usize = 100;

#[derive(Debug)]
pub struct ParseResult {
    /// Always present: on error the AST is partial (recovered items only,
    /// placeholder module name) and `diagnostics` explains what failed.
    pub program: Program,
    pub diagnostics: Vec<Diagnostic>,
}

impl ParseResult {
    #[must_use]
    pub fn has_errors(&self) -> bool {
        !self.diagnostics.is_empty()
    }
}

/// Lex and parse a whole source file. Lexer diagnostics are included first.
#[must_use]
pub fn parse(file: &SourceFile) -> ParseResult {
    let lexed = lex(file);
    let mut parser = Parser::new(lexed.tokens);
    let program = parser.parse_program();
    let mut diagnostics = lexed.diagnostics;
    diagnostics.extend(parser.diagnostics);
    ParseResult {
        program,
        diagnostics,
    }
}

type PResult<T> = Result<T, ()>;

struct Parser {
    tokens: Vec<Token>,
    pos: usize,
    diagnostics: Vec<Diagnostic>,
    depth: usize,
    /// Suppress struct literals in `if`/`while`/`for`/`match` heads, where
    /// `{` starts the body (same rule as the grammar notes).
    no_struct_literal: bool,
    /// Declarative macros defined so far in this file (define-before-use).
    macros: macros::MacroMap,
    /// Current macro expansion nesting depth (recursion guard).
    macro_depth: usize,
    /// Total expansions in this file (runaway-expansion guard for
    /// expansions that consume input as they recurse).
    macro_expansions: usize,
}

impl Parser {
    fn new(tokens: Vec<Token>) -> Self {
        Self {
            tokens,
            pos: 0,
            diagnostics: Vec::new(),
            depth: 0,
            no_struct_literal: false,
            macros: macros::MacroMap::new(),
            macro_depth: 0,
            macro_expansions: 0,
        }
    }

    // -- token cursor -----------------------------------------------------

    fn current(&self) -> &Token {
        // The lexer always appends Eof, and `advance` never passes it.
        &self.tokens[self.pos.min(self.tokens.len() - 1)]
    }

    fn kind(&self) -> &TokenKind {
        &self.current().kind
    }

    fn at(&self, kind: &TokenKind) -> bool {
        std::mem::discriminant(self.kind()) == std::mem::discriminant(kind)
    }

    fn at_eof(&self) -> bool {
        matches!(self.kind(), TokenKind::Eof)
    }

    fn advance(&mut self) -> Token {
        let tok = self.current().clone();
        if self.pos + 1 < self.tokens.len() {
            self.pos += 1;
        }
        tok
    }

    fn eat(&mut self, kind: &TokenKind) -> bool {
        if self.at(kind) {
            self.advance();
            true
        } else {
            false
        }
    }

    fn error(&mut self, code: &'static str, message: String, span: Span) {
        self.diagnostics
            .push(Diagnostic::error(code, message, span));
    }

    fn expect(&mut self, kind: &TokenKind) -> PResult<Token> {
        if self.at(kind) {
            Ok(self.advance())
        } else {
            let span = self.current().span;
            let wanted = kind.describe();
            let found = self.kind().describe();
            self.error("NX0101", format!("expected {wanted}, found {found}"), span);
            Err(())
        }
    }

    /// Consume a closing `>` of a generic list. The lexer emits `>>` as one
    /// token, so `Vector<Vector<i64>>` arrives with a `Shr`; split it.
    fn expect_gt(&mut self) -> PResult<Span> {
        match self.kind() {
            TokenKind::Gt => Ok(self.advance().span),
            TokenKind::Shr => {
                let span = self.current().span;
                // Leave one `>` behind for the enclosing generic list.
                self.tokens[self.pos].kind = TokenKind::Gt;
                Ok(Span::new(span.start, span.start + 1))
            }
            _ => {
                let span = self.current().span;
                let found = self.kind().describe();
                self.error("NX0101", format!("expected `>`, found {found}"), span);
                Err(())
            }
        }
    }

    fn enter(&mut self) -> PResult<()> {
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            let span = self.current().span;
            self.error("NX0108", "nesting is too deep".to_owned(), span);
            return Err(());
        }
        Ok(())
    }

    fn leave(&mut self) {
        self.depth = self.depth.saturating_sub(1);
    }

    // -- recovery -----------------------------------------------------------

    /// Skip to just past the next `;`, or stop before `}` / at EOF.
    fn synchronize_statement(&mut self) {
        loop {
            match self.kind() {
                TokenKind::Semicolon => {
                    self.advance();
                    return;
                }
                TokenKind::RBrace | TokenKind::Eof => return,
                _ => {
                    self.advance();
                }
            }
        }
    }

    /// Skip to the next token that can start an item.
    fn synchronize_item(&mut self) {
        loop {
            match self.kind() {
                TokenKind::Pub
                | TokenKind::Fn
                | TokenKind::Task
                | TokenKind::Struct
                | TokenKind::Enum
                | TokenKind::Trait
                | TokenKind::Impl
                | TokenKind::Const
                | TokenKind::Use
                | TokenKind::Resource
                | TokenKind::Extern
                | TokenKind::Hash
                | TokenKind::Eof => return,
                TokenKind::Semicolon | TokenKind::RBrace => {
                    self.advance();
                    return;
                }
                _ => {
                    self.advance();
                }
            }
        }
    }

    // -- declarative macros (see `macros` module) ---------------------------

    fn ident_at(&self, offset: usize) -> Option<&str> {
        match self.tokens.get(self.pos + offset).map(|t| &t.kind) {
            Some(TokenKind::Ident(name)) => Some(name),
            _ => None,
        }
    }

    fn kind_at(&self, offset: usize) -> Option<&TokenKind> {
        self.tokens.get(self.pos + offset).map(|t| &t.kind)
    }

    /// `macro_rules! name { ... }` at the cursor.
    fn at_macro_definition(&self) -> bool {
        self.ident_at(0) == Some("macro_rules")
            && matches!(self.kind_at(1), Some(TokenKind::Bang))
            && self.ident_at(2).is_some()
            && matches!(self.kind_at(3), Some(TokenKind::LBrace))
    }

    /// `name! (...)` / `name! [...]` / `name! { ... }` at the cursor.
    /// Any identifier qualifies: `name!` was not valid syntax before
    /// macros, so this cannot change the meaning of existing code;
    /// an undefined name is reported as an unknown macro.
    fn at_macro_invocation(&self) -> bool {
        self.ident_at(0).is_some()
            && self.ident_at(0) != Some("macro_rules")
            && matches!(self.kind_at(1), Some(TokenKind::Bang))
            && matches!(
                self.kind_at(2),
                Some(TokenKind::LParen | TokenKind::LBracket | TokenKind::LBrace)
            )
    }

    /// Capture the balanced group at the cursor (which must be an
    /// opener), returning its inner tokens and consuming the group.
    fn capture_group(&mut self) -> PResult<Vec<Token>> {
        let mut depth = 0usize;
        let mut i = self.pos;
        loop {
            let Some(tok) = self.tokens.get(i) else {
                let span = self.current().span;
                self.error(
                    "NX0109",
                    "unbalanced delimiters in macro invocation".to_owned(),
                    span,
                );
                return Err(());
            };
            match tok.kind {
                TokenKind::LParen | TokenKind::LBracket | TokenKind::LBrace => depth += 1,
                TokenKind::RParen | TokenKind::RBracket | TokenKind::RBrace => {
                    depth = depth.saturating_sub(1);
                    if depth == 0 {
                        let inner = self.tokens[self.pos + 1..i].to_vec();
                        self.pos = i + 1;
                        return Ok(inner);
                    }
                }
                TokenKind::Eof => {
                    let span = tok.span;
                    self.error(
                        "NX0109",
                        "unbalanced delimiters in macro invocation".to_owned(),
                        span,
                    );
                    return Err(());
                }
                _ => {}
            }
            i += 1;
        }
    }

    fn parse_macro_definition(&mut self) -> PResult<()> {
        self.advance(); // macro_rules
        self.advance(); // !
        let name = self.parse_ident()?;
        let body = self.capture_group()?;
        match macros::parse_definition(&body) {
            Ok(definition) => {
                // Redefinition replaces the earlier definition.
                self.macros.insert(name.name, definition);
                Ok(())
            }
            Err(message) => {
                self.error("NX0109", message, name.span);
                Err(())
            }
        }
    }

    /// Expand the macro invocation at the cursor in place: the
    /// invocation tokens are replaced by the expansion tokens and
    /// parsing continues over them. Callers that recurse into the
    /// expansion decrement `macro_depth` afterwards.
    fn expand_macro_here(&mut self) -> PResult<()> {
        let name_tok = self.current().clone();
        let name = self.ident_at(0).unwrap_or_default().to_owned();
        self.macro_depth += 1;
        self.macro_expansions += 1;
        if self.macro_depth > 64 || self.macro_expansions > 10_000 {
            self.diagnostics.push(
                Diagnostic::error(
                    "NX0109",
                    format!("macro expansion is too deep while expanding `{name}!`"),
                    name_tok.span,
                )
                .with_help("this usually means a macro expands to itself"),
            );
            // Consume the invocation so recovery can proceed.
            self.advance();
            self.advance();
            let _ = self.capture_group();
            return Err(());
        }
        self.advance(); // name
        self.advance(); // !
        let input = self.capture_group()?;
        let Some(definition) = self.macros.get(&name).cloned() else {
            self.diagnostics.push(
                Diagnostic::error("NX0109", format!("unknown macro `{name}!`"), name_tok.span)
                    .with_help(
                        "macros must be defined with `macro_rules!` before use, in the same file",
                    ),
            );
            return Err(());
        };
        // Fragment validation parses captures with a sub-parser that
        // knows the same macros, so `expr` captures may themselves
        // contain macro invocations.
        let known_macros = self.macros.clone();
        let validate = |frag: macros::FragKind, tokens: &[Token]| -> bool {
            let mut stream = tokens.to_vec();
            let span = tokens.last().map_or(name_tok.span, |t| t.span);
            stream.push(Token::new(TokenKind::Eof, span));
            let mut sub = Parser::new(stream);
            sub.macros.clone_from(&known_macros);
            let parsed = match frag {
                macros::FragKind::Expr => sub.parse_expr().is_ok(),
                macros::FragKind::Ty => sub.parse_type().is_ok(),
                macros::FragKind::Block => sub.parse_block().is_ok(),
                _ => true,
            };
            parsed && sub.diagnostics.is_empty() && sub.at_eof()
        };
        for rule in &definition.rules {
            if let Some(expanded) = macros::try_match(rule, &input, &validate) {
                let at = self.pos;
                self.tokens.splice(at..at, expanded);
                return Ok(());
            }
        }
        self.diagnostics.push(
            Diagnostic::error(
                "NX0109",
                format!(
                    "no rule of macro `{name}!` matches this invocation ({} rule{} defined)",
                    definition.rules.len(),
                    if definition.rules.len() == 1 { "" } else { "s" }
                ),
                name_tok.span,
            )
            .with_help("check the argument kinds and separators against the macro definition"),
        );
        Err(())
    }

    // -- program and items --------------------------------------------------

    fn parse_program(&mut self) -> Program {
        let start = self.current().span.start;
        let module = if let Ok(m) = self.parse_module_decl() {
            m
        } else {
            self.synchronize_item();
            // Recover with a placeholder so items still parse and report.
            Ident {
                name: String::new(),
                span: Span::new(start, start),
            }
        };
        let mut items = Vec::new();
        while !self.at_eof() {
            if self.eat(&TokenKind::Semicolon) {
                // Empty item; also allows `item_macro!(...);`.
                continue;
            }
            if self.at_macro_definition() {
                if self.parse_macro_definition().is_err() {
                    self.synchronize_item();
                }
                continue;
            }
            if self.at_macro_invocation() {
                // Expand in place; the expansion may produce zero,
                // one or several items, parsed by later iterations.
                if self.expand_macro_here().is_err() {
                    self.synchronize_item();
                }
                continue;
            }
            match self.parse_item() {
                Ok(item) => {
                    items.push(item);
                    // Consecutive item expansions without an item
                    // between them are recursion; a parsed item
                    // resets that count.
                    self.macro_depth = 0;
                }
                Err(()) => self.synchronize_item(),
            }
        }
        let end = self.current().span.end;
        Program {
            module,
            items,
            span: Span::new(start, end),
        }
    }

    fn parse_module_decl(&mut self) -> PResult<Ident> {
        if !self.eat(&TokenKind::Module) {
            let span = self.current().span;
            let found = self.kind().describe();
            self.diagnostics.push(
                Diagnostic::error(
                    "NX0101",
                    format!("expected `module` declaration, found {found}"),
                    span,
                )
                .with_help("every .nx file starts with `module name;`"),
            );
            return Err(());
        }
        let name = self.parse_ident()?;
        self.expect(&TokenKind::Semicolon)?;
        Ok(name)
    }

    fn parse_ident(&mut self) -> PResult<Ident> {
        if let TokenKind::Ident(name) = self.kind().clone() {
            let span = self.advance().span;
            Ok(Ident { name, span })
        } else {
            let span = self.current().span;
            let found = self.kind().describe();
            self.error(
                "NX0102",
                format!("expected an identifier, found {found}"),
                span,
            );
            Err(())
        }
    }

    /// Consume an integer literal token, returning its raw text.
    fn parse_int_literal(&mut self) -> Option<String> {
        if let TokenKind::IntLiteral(v) = self.kind().clone() {
            self.advance();
            Some(v)
        } else {
            None
        }
    }

    /// Identifier or `self` (method receiver parameter).
    fn parse_param_name(&mut self) -> PResult<Ident> {
        if self.at(&TokenKind::SelfKw) {
            let span = self.advance().span;
            return Ok(Ident {
                name: "self".to_owned(),
                span,
            });
        }
        self.parse_ident()
    }

    fn parse_path(&mut self) -> PResult<Path> {
        let first = if self.at(&TokenKind::SelfType) {
            let span = self.advance().span;
            Ident {
                name: "Self".to_owned(),
                span,
            }
        } else if self.at(&TokenKind::SelfKw) {
            let span = self.advance().span;
            Ident {
                name: "self".to_owned(),
                span,
            }
        } else {
            self.parse_ident()?
        };
        let start = first.span.start;
        let mut end = first.span.end;
        let mut segments = vec![first];
        while self.eat(&TokenKind::ColonColon) {
            let seg = self.parse_ident()?;
            end = seg.span.end;
            segments.push(seg);
        }
        Ok(Path {
            segments,
            span: Span::new(start, end),
        })
    }

    fn parse_attributes(&mut self) -> PResult<Vec<Attribute>> {
        let mut attrs = Vec::new();
        while self.at(&TokenKind::Hash) {
            let start = self.advance().span.start;
            self.expect(&TokenKind::LBracket)?;
            let name = self.parse_ident()?;
            let mut args = Vec::new();
            if self.eat(&TokenKind::LParen) {
                if !self.at(&TokenKind::RParen) {
                    loop {
                        match self.kind().clone() {
                            TokenKind::StringLiteral(v) => {
                                let span = self.advance().span;
                                args.push(AttrArg::Str(v, span));
                            }
                            TokenKind::Ident(_) => {
                                let ident = self.parse_ident()?;
                                if self.eat(&TokenKind::Eq) {
                                    if let TokenKind::StringLiteral(v) = self.kind().clone() {
                                        let span = self.advance().span;
                                        args.push(AttrArg::KeyValue {
                                            key: ident,
                                            value: v,
                                            span,
                                        });
                                    } else {
                                        let span = self.current().span;
                                        self.error(
                                            "NX0101",
                                            "expected a string value in attribute".to_owned(),
                                            span,
                                        );
                                        return Err(());
                                    }
                                } else {
                                    args.push(AttrArg::Ident(ident));
                                }
                            }
                            _ => {
                                let span = self.current().span;
                                let found = self.kind().describe();
                                self.error(
                                    "NX0101",
                                    format!("expected an attribute argument, found {found}"),
                                    span,
                                );
                                return Err(());
                            }
                        }
                        if self.eat(&TokenKind::Comma) {
                            if self.at(&TokenKind::RParen) {
                                break;
                            }
                            continue;
                        }
                        break;
                    }
                }
                self.expect(&TokenKind::RParen)?;
            }
            let end = self.expect(&TokenKind::RBracket)?.span.end;
            attrs.push(Attribute {
                name,
                args,
                span: Span::new(start, end),
            });
        }
        Ok(attrs)
    }

    fn parse_extern_block(&mut self) -> PResult<ExternBlock> {
        self.expect(&TokenKind::Extern)?;
        let (abi, abi_span) = if let TokenKind::StringLiteral(v) = self.kind().clone() {
            let span = self.advance().span;
            (v, span)
        } else {
            let span = self.current().span;
            self.diagnostics.push(
                Diagnostic::error(
                    "NX0101",
                    "expected an ABI string after `extern`, e.g. `extern \"C\"`".to_owned(),
                    span,
                )
                .with_help("only the C ABI is supported: extern \"C\" { ... }"),
            );
            return Err(());
        };
        self.expect(&TokenKind::LBrace)?;
        let mut functions = Vec::new();
        let mut opaque_types = Vec::new();
        while !self.at(&TokenKind::RBrace) && !self.at_eof() {
            let attributes = self.parse_attributes()?;
            if self.eat(&TokenKind::Struct) {
                // Opaque foreign type: `struct Foo;`
                let name = self.parse_ident()?;
                self.expect(&TokenKind::Semicolon)?;
                opaque_types.push(name);
                continue;
            }
            let start = self.current().span.start;
            if self.expect(&TokenKind::Fn).is_err() {
                self.synchronize_statement();
                continue;
            }
            let name = self.parse_ident()?;
            let params = self.parse_params()?;
            let return_type = self.parse_return_type()?;
            let end = self.expect(&TokenKind::Semicolon)?.span.end;
            functions.push(ExternFn {
                attributes,
                name,
                params,
                return_type,
                span: Span::new(start, end),
            });
        }
        self.expect(&TokenKind::RBrace)?;
        Ok(ExternBlock {
            abi,
            abi_span,
            functions,
            opaque_types,
        })
    }

    fn parse_item(&mut self) -> PResult<Item> {
        let start = self.current().span.start;
        let attributes = self.parse_attributes()?;
        let public = self.eat(&TokenKind::Pub);
        let is_async_item = matches!(self.kind(), TokenKind::Ident(name) if name == "async");
        let kind = match self.kind() {
            TokenKind::Fn | TokenKind::Task => ItemKind::Fn(self.parse_fn_decl()?),
            TokenKind::Ident(_) if is_async_item => ItemKind::Fn(self.parse_fn_decl()?),
            TokenKind::Struct => ItemKind::Struct(self.parse_struct_decl()?),
            TokenKind::Enum => ItemKind::Enum(self.parse_enum_decl()?),
            TokenKind::Trait => ItemKind::Trait(self.parse_trait_decl()?),
            TokenKind::Impl => ItemKind::Impl(self.parse_impl_decl()?),
            TokenKind::Const => ItemKind::Const(self.parse_const_decl()?),
            TokenKind::Use => ItemKind::Use(self.parse_use_decl()?),
            TokenKind::Resource => ItemKind::Resource(self.parse_resource_decl()?),
            TokenKind::Extern => ItemKind::ExternBlock(self.parse_extern_block()?),
            _ => {
                let span = self.current().span;
                let found = self.kind().describe();
                self.diagnostics.push(
                    Diagnostic::error("NX0105", format!("expected an item, found {found}"), span)
                        .with_help(
                        "items are fn, async fn, task fn, struct, enum, trait, impl, const, use, resource or extern",
                    ),
                );
                return Err(());
            }
        };
        let end = self.tokens[self.pos.saturating_sub(1)].span.end;
        Ok(Item {
            public,
            attributes,
            kind,
            span: Span::new(start, end),
        })
    }

    fn parse_generics(&mut self) -> PResult<Vec<GenericParam>> {
        let mut params = Vec::new();
        if !self.eat(&TokenKind::Lt) {
            return Ok(params);
        }
        loop {
            let start = self.current().span.start;
            let kind = match self.kind().clone() {
                TokenKind::Lifetime(name) => {
                    self.advance();
                    GenericKind::Lifetime(name)
                }
                TokenKind::Ident(_) => {
                    let name = self.parse_ident()?;
                    let mut bounds = Vec::new();
                    if self.eat(&TokenKind::Colon) {
                        bounds.push(self.parse_path()?);
                        while self.eat(&TokenKind::Plus) {
                            bounds.push(self.parse_path()?);
                        }
                    }
                    GenericKind::Type { name, bounds }
                }
                _ => {
                    let span = self.current().span;
                    let found = self.kind().describe();
                    self.error(
                        "NX0102",
                        format!("expected a generic parameter, found {found}"),
                        span,
                    );
                    return Err(());
                }
            };
            let end = self.tokens[self.pos.saturating_sub(1)].span.end;
            params.push(GenericParam {
                kind,
                span: Span::new(start, end),
            });
            if !self.eat(&TokenKind::Comma) {
                break;
            }
            if self.at(&TokenKind::Gt) {
                break;
            }
        }
        self.expect_gt()?;
        Ok(params)
    }

    fn parse_params(&mut self) -> PResult<Vec<Param>> {
        self.expect(&TokenKind::LParen)?;
        let mut params = Vec::new();
        if self.eat(&TokenKind::RParen) {
            return Ok(params);
        }
        loop {
            let start = self.current().span.start;
            let attributes = self.parse_attributes()?;
            let mutable = self.eat(&TokenKind::Var);
            let name = self.parse_param_name()?;
            self.expect(&TokenKind::Colon)?;
            let ty = self.parse_type()?;
            let end = ty.span.end;
            params.push(Param {
                attributes,
                mutable,
                name,
                ty,
                span: Span::new(start, end),
            });
            if self.eat(&TokenKind::Comma) {
                if self.eat(&TokenKind::RParen) {
                    break;
                }
                continue;
            }
            self.expect(&TokenKind::RParen)?;
            break;
        }
        Ok(params)
    }

    fn parse_return_type(&mut self) -> PResult<Option<Type>> {
        if self.eat(&TokenKind::Arrow) {
            Ok(Some(self.parse_type()?))
        } else {
            Ok(None)
        }
    }

    fn parse_fn_decl(&mut self) -> PResult<FnDecl> {
        let async_span = if matches!(self.kind(), TokenKind::Ident(name) if name == "async") {
            let span = self.current().span;
            self.advance();
            Some(span)
        } else {
            None
        };
        let is_task = self.eat(&TokenKind::Task);
        if is_task {
            if let Some(span) = async_span {
                self.diagnostics.push(
                    Diagnostic::error(
                        "NX0105",
                        "`async task fn` combines two spellings of the same task function"
                            .to_owned(),
                        span,
                    )
                    .with_help("write either `async fn` (calling it spawns a task) or `task fn` (start it with `spawn`)"),
                );
                return Err(());
            }
        }
        // `task async fn` is the same combination in the other order.
        if is_task && matches!(self.kind(), TokenKind::Ident(name) if name == "async") {
            let span = self.current().span;
            self.diagnostics.push(
                Diagnostic::error(
                    "NX0105",
                    "`task async fn` combines two spellings of the same task function".to_owned(),
                    span,
                )
                .with_help("write either `async fn` (calling it spawns a task) or `task fn` (start it with `spawn`)"),
            );
            return Err(());
        }
        self.expect(&TokenKind::Fn)?;
        let name = self.parse_ident()?;
        let generics = self.parse_generics()?;
        let params = self.parse_params()?;
        let return_type = self.parse_return_type()?;
        let body = self.parse_block()?;
        Ok(FnDecl {
            is_task,
            is_async: async_span.is_some(),
            name,
            generics,
            params,
            return_type,
            body,
        })
    }

    fn parse_fields(&mut self) -> PResult<Vec<Field>> {
        // Assumes the opening `{` is already consumed; consumes `}`.
        let mut fields = Vec::new();
        if self.eat(&TokenKind::RBrace) {
            return Ok(fields);
        }
        loop {
            let start = self.current().span.start;
            let public = self.eat(&TokenKind::Pub);
            let name = self.parse_ident()?;
            self.expect(&TokenKind::Colon)?;
            let ty = self.parse_type()?;
            let end = ty.span.end;
            fields.push(Field {
                public,
                name,
                ty,
                span: Span::new(start, end),
            });
            if self.eat(&TokenKind::Comma) {
                if self.eat(&TokenKind::RBrace) {
                    break;
                }
                continue;
            }
            self.expect(&TokenKind::RBrace)?;
            break;
        }
        Ok(fields)
    }

    fn parse_struct_decl(&mut self) -> PResult<StructDecl> {
        self.expect(&TokenKind::Struct)?;
        let name = self.parse_ident()?;
        let generics = self.parse_generics()?;
        self.expect(&TokenKind::LBrace)?;
        let fields = self.parse_fields()?;
        Ok(StructDecl {
            name,
            generics,
            fields,
        })
    }

    fn parse_enum_decl(&mut self) -> PResult<EnumDecl> {
        self.expect(&TokenKind::Enum)?;
        let name = self.parse_ident()?;
        let generics = self.parse_generics()?;
        self.expect(&TokenKind::LBrace)?;
        let mut variants = Vec::new();
        if !self.eat(&TokenKind::RBrace) {
            loop {
                let start = self.current().span.start;
                let vname = self.parse_ident()?;
                let kind = if self.eat(&TokenKind::LParen) {
                    let mut types = Vec::new();
                    loop {
                        types.push(self.parse_type()?);
                        if self.eat(&TokenKind::Comma) {
                            if self.eat(&TokenKind::RParen) {
                                break;
                            }
                            continue;
                        }
                        self.expect(&TokenKind::RParen)?;
                        break;
                    }
                    VariantKind::Tuple(types)
                } else if self.eat(&TokenKind::LBrace) {
                    VariantKind::Struct(self.parse_fields()?)
                } else {
                    VariantKind::Unit
                };
                let end = self.tokens[self.pos.saturating_sub(1)].span.end;
                variants.push(Variant {
                    name: vname,
                    kind,
                    span: Span::new(start, end),
                });
                if self.eat(&TokenKind::Comma) {
                    if self.eat(&TokenKind::RBrace) {
                        break;
                    }
                    continue;
                }
                self.expect(&TokenKind::RBrace)?;
                break;
            }
        }
        Ok(EnumDecl {
            name,
            generics,
            variants,
        })
    }

    fn parse_trait_decl(&mut self) -> PResult<TraitDecl> {
        self.expect(&TokenKind::Trait)?;
        let name = self.parse_ident()?;
        let generics = self.parse_generics()?;
        self.expect(&TokenKind::LBrace)?;
        let mut methods = Vec::new();
        while !self.at(&TokenKind::RBrace) && !self.at_eof() {
            match self.parse_fn_signature() {
                Ok(sig) => methods.push(sig),
                Err(()) => self.synchronize_statement(),
            }
        }
        self.expect(&TokenKind::RBrace)?;
        Ok(TraitDecl {
            name,
            generics,
            methods,
        })
    }

    fn parse_fn_signature(&mut self) -> PResult<FnSignature> {
        let start = self.current().span.start;
        self.expect(&TokenKind::Fn)?;
        let name = self.parse_ident()?;
        let params = self.parse_params()?;
        let return_type = self.parse_return_type()?;
        let end = self.expect(&TokenKind::Semicolon)?.span.end;
        Ok(FnSignature {
            name,
            params,
            return_type,
            span: Span::new(start, end),
        })
    }

    fn parse_impl_decl(&mut self) -> PResult<ImplDecl> {
        self.expect(&TokenKind::Impl)?;
        let generics = self.parse_generics()?;
        let first = self.parse_type()?;
        // `impl Trait for Type` vs inherent `impl Type`.
        let (trait_path, self_type) = if self.eat(&TokenKind::For) {
            match first.kind {
                TypeKind::Named { path, args } if args.is_empty() => {
                    (Some(path), self.parse_type()?)
                }
                _ => {
                    self.error(
                        "NX0104",
                        "expected a trait name before `for`".to_owned(),
                        first.span,
                    );
                    return Err(());
                }
            }
        } else {
            (None, first)
        };
        self.expect(&TokenKind::LBrace)?;
        let mut methods = Vec::new();
        while !self.at(&TokenKind::RBrace) && !self.at_eof() {
            // Methods may be `pub` inside an impl.
            let _public = self.eat(&TokenKind::Pub);
            match self.parse_fn_decl() {
                Ok(f) => methods.push(f),
                Err(()) => self.synchronize_item(),
            }
        }
        self.expect(&TokenKind::RBrace)?;
        Ok(ImplDecl {
            generics,
            trait_path,
            self_type,
            methods,
        })
    }

    fn parse_const_decl(&mut self) -> PResult<ConstDecl> {
        self.expect(&TokenKind::Const)?;
        let name = self.parse_ident()?;
        self.expect(&TokenKind::Colon)?;
        let ty = self.parse_type()?;
        self.expect(&TokenKind::Eq)?;
        let value = self.parse_expr()?;
        self.expect(&TokenKind::Semicolon)?;
        Ok(ConstDecl { name, ty, value })
    }

    fn parse_use_decl(&mut self) -> PResult<UseDecl> {
        self.expect(&TokenKind::Use)?;
        let path = self.parse_path()?;
        let alias = if self.eat(&TokenKind::As) {
            Some(self.parse_ident()?)
        } else {
            None
        };
        self.expect(&TokenKind::Semicolon)?;
        Ok(UseDecl { path, alias })
    }

    fn parse_resource_decl(&mut self) -> PResult<ResourceDecl> {
        self.expect(&TokenKind::Resource)?;
        let name = self.parse_ident()?;
        self.expect(&TokenKind::LBrace)?;
        let mut entries = Vec::new();
        while !self.at(&TokenKind::RBrace) && !self.at_eof() {
            let start = self.current().span.start;
            let key = self.parse_ident()?;
            self.expect(&TokenKind::Colon)?;
            let Some(value) = self.parse_int_literal() else {
                let span = self.current().span;
                let found = self.kind().describe();
                self.diagnostics.push(
                    Diagnostic::error(
                        "NX0101",
                        format!("expected an integer amount, found {found}"),
                        span,
                    )
                    .with_help("resource entries look like `memory: 256 MiB;`"),
                );
                return Err(());
            };
            let unit = self.parse_ident()?;
            let end = self.expect(&TokenKind::Semicolon)?.span.end;
            entries.push(ResourceEntry {
                key,
                value,
                unit,
                span: Span::new(start, end),
            });
        }
        self.expect(&TokenKind::RBrace)?;
        Ok(ResourceDecl { name, entries })
    }

    // -- types --------------------------------------------------------------

    fn parse_type(&mut self) -> PResult<Type> {
        self.enter()?;
        let result = self.parse_type_inner();
        self.leave();
        result
    }

    fn parse_type_inner(&mut self) -> PResult<Type> {
        let start = self.current().span.start;
        let kind = match self.kind().clone() {
            TokenKind::Amp => {
                self.advance();
                let lifetime = match self.kind().clone() {
                    TokenKind::Lifetime(name) => {
                        self.advance();
                        Some(name)
                    }
                    _ => None,
                };
                let mutable = self.eat(&TokenKind::Mut);
                let inner = if matches!(self.kind(), TokenKind::Ident(name) if name == "dyn") {
                    Box::new(self.parse_dyn_type()?)
                } else {
                    Box::new(self.parse_type()?)
                };
                TypeKind::Reference {
                    lifetime,
                    mutable,
                    inner,
                }
            }
            TokenKind::LBracket => {
                self.advance();
                let element = Box::new(self.parse_type()?);
                self.expect(&TokenKind::Semicolon)?;
                let Some(len) = self.parse_int_literal() else {
                    let span = self.current().span;
                    self.error(
                        "NX0104",
                        "expected an array length, e.g. `[i64; 4]`".to_owned(),
                        span,
                    );
                    return Err(());
                };
                self.expect(&TokenKind::RBracket)?;
                TypeKind::Array { element, len }
            }
            TokenKind::LParen => {
                self.advance();
                if self.eat(&TokenKind::RParen) {
                    TypeKind::Unit
                } else {
                    let mut elems = vec![self.parse_type()?];
                    while self.eat(&TokenKind::Comma) {
                        if self.at(&TokenKind::RParen) {
                            break;
                        }
                        elems.push(self.parse_type()?);
                    }
                    self.expect(&TokenKind::RParen)?;
                    if elems.len() == 1 {
                        // Parenthesized type, not a 1-tuple.
                        return Ok(elems.into_iter().next().unwrap());
                    }
                    TypeKind::Tuple(elems)
                }
            }
            TokenKind::Star => {
                self.advance();
                let mutable = if self.eat(&TokenKind::Mut) {
                    true
                } else if self.eat(&TokenKind::Const) {
                    false
                } else {
                    let span = self.current().span;
                    self.error(
                        "NX0104",
                        "expected `const` or `mut` after `*` in a pointer type".to_owned(),
                        span,
                    );
                    return Err(());
                };
                let inner = Box::new(self.parse_type()?);
                TypeKind::Pointer { mutable, inner }
            }
            TokenKind::Fn | TokenKind::Extern => self.parse_fn_pointer_type(start)?,
            TokenKind::Ident(_) | TokenKind::SelfType => self.parse_named_type()?,
            _ => {
                let span = self.current().span;
                let found = self.kind().describe();
                self.error("NX0104", format!("expected a type, found {found}"), span);
                return Err(());
            }
        };
        let end = self.tokens[self.pos.saturating_sub(1)].span.end;
        Ok(Type {
            kind,
            span: Span::new(start, end),
        })
    }

    fn parse_fn_pointer_type(&mut self, start: u32) -> PResult<TypeKind> {
        let extern_c = self.eat(&TokenKind::Extern);
        if extern_c {
            if matches!(self.kind(), TokenKind::StringLiteral(v) if v == "C") {
                self.advance();
            } else {
                let span = self.current().span;
                self.error(
                    "NX0104",
                    "expected `\"C\"` after `extern` in a function pointer type".to_owned(),
                    span,
                );
                return Err(());
            }
        }
        self.expect(&TokenKind::Fn)?;
        self.expect(&TokenKind::LParen)?;
        let mut params = Vec::new();
        if !self.at(&TokenKind::RParen) {
            loop {
                params.push(self.parse_type()?);
                if self.eat(&TokenKind::Comma) {
                    if self.at(&TokenKind::RParen) {
                        break;
                    }
                    continue;
                }
                break;
            }
        }
        self.expect(&TokenKind::RParen)?;
        let ret = if self.eat(&TokenKind::Arrow) {
            Box::new(self.parse_type()?)
        } else {
            Box::new(Type {
                kind: TypeKind::Unit,
                span: Span::new(start, start),
            })
        };
        Ok(TypeKind::FnPointer {
            extern_c,
            params,
            ret,
        })
    }

    fn parse_named_type(&mut self) -> PResult<TypeKind> {
        // Bare `dyn Trait` is unsized, so a trait object must be
        // borrowed (`&dyn Trait` / `&mut dyn Trait`, parsed in the
        // reference arm above) or owned (`Box<dyn Trait>`, parsed
        // below).
        if matches!(self.kind(), TokenKind::Ident(name) if name == "dyn") {
            let span = self.current().span;
            self.advance();
            // Consume the trait path so recovery stays in sync.
            let _ = self.parse_path();
            self.diagnostics.push(
                Diagnostic::error(
                    "NX0104",
                    "bare `dyn Trait` cannot be used as a value type".to_owned(),
                    span,
                )
                .with_help(
                    "borrow the trait object (`&dyn Trait` / `&mut dyn Trait`) or own it with `Box<dyn Trait>`",
                ),
            );
            return Err(());
        }
        let path = self.parse_path()?;
        if path.segments.len() == 1 && path.last() == "Unit" && !self.at(&TokenKind::Lt) {
            return Ok(TypeKind::Unit);
        }
        let mut args = Vec::new();
        if self.eat(&TokenKind::Lt) {
            loop {
                // `Box<dyn Trait>` is the one generic argument that
                // may be a bare `dyn Trait`: the box owns the
                // unsized value on the heap.
                if path.segments.len() == 1
                    && path.last() == "Box"
                    && args.is_empty()
                    && matches!(self.kind(), TokenKind::Ident(name) if name == "dyn")
                {
                    args.push(self.parse_dyn_type()?);
                } else {
                    args.push(self.parse_type_arg()?);
                }
                if self.eat(&TokenKind::Comma) {
                    continue;
                }
                break;
            }
            self.expect_gt()?;
        }
        Ok(TypeKind::Named { path, args })
    }

    /// `dyn Trait` (the caller has checked the `dyn` identifier).
    fn parse_dyn_type(&mut self) -> PResult<Type> {
        let dyn_start = self.current().span.start;
        self.advance();
        let trait_path = self.parse_path()?;
        let dyn_end = trait_path.span.end;
        Ok(Type {
            kind: TypeKind::Dyn { trait_path },
            span: Span::new(dyn_start, dyn_end),
        })
    }

    fn parse_type_arg(&mut self) -> PResult<Type> {
        // Lifetime arguments, e.g. `Ref<'a, i64>`, are represented as a
        // named type `'a` until HIR gives lifetimes their own node.
        let TokenKind::Lifetime(name) = self.kind().clone() else {
            return self.parse_type();
        };
        let span = self.advance().span;
        Ok(Type {
            kind: TypeKind::Named {
                path: Path {
                    segments: vec![Ident {
                        name: format!("'{name}"),
                        span,
                    }],
                    span,
                },
                args: Vec::new(),
            },
            span,
        })
    }

    // -- blocks and statements ------------------------------------------------

    fn parse_block(&mut self) -> PResult<Block> {
        self.enter()?;
        let result = self.parse_block_inner();
        self.leave();
        result
    }

    fn parse_block_inner(&mut self) -> PResult<Block> {
        let start = self.expect(&TokenKind::LBrace)?.span.start;
        let mut statements = Vec::new();
        let mut tail = None;
        loop {
            if self.at(&TokenKind::RBrace) {
                let end = self.advance().span.end;
                return Ok(Block {
                    statements,
                    tail,
                    span: Span::new(start, end),
                });
            }
            if self.at_eof() {
                let span = self.current().span;
                self.diagnostics.push(
                    Diagnostic::error("NX0101", "expected `}`, found end of file".to_owned(), span)
                        .with_help("this block is never closed"),
                );
                return Err(());
            }
            match self.parse_statement() {
                Ok(StmtOrTail::Stmt(stmt)) => statements.push(stmt),
                Ok(StmtOrTail::Tail(expr)) => {
                    tail = Some(Box::new(expr));
                    let end = self.expect(&TokenKind::RBrace)?.span.end;
                    return Ok(Block {
                        statements,
                        tail,
                        span: Span::new(start, end),
                    });
                }
                Err(()) => self.synchronize_statement(),
            }
        }
    }

    fn parse_statement(&mut self) -> PResult<StmtOrTail> {
        if self.at_macro_definition() {
            // Registered from this point to the end of the file
            // (macros are file-scoped; see `macros` module docs).
            self.parse_macro_definition()?;
            // A definition is not a statement; parse what follows.
            // At block end that is the tail position with no value:
            // report it like a missing statement via the normal path.
            if self.at(&TokenKind::RBrace) {
                let span = self.current().span;
                return Ok(StmtOrTail::Tail(Expr {
                    kind: ExprKind::UnitLiteral,
                    span,
                }));
            }
            return self.parse_statement();
        }
        if self.at_macro_invocation() {
            self.expand_macro_here()?;
            let result = self.parse_statement();
            self.macro_depth = self.macro_depth.saturating_sub(1);
            return result;
        }
        let start = self.current().span.start;
        let stmt = |kind: StmtKind, end: u32| {
            StmtOrTail::Stmt(Stmt {
                kind,
                span: Span::new(start, end),
            })
        };
        match self.kind() {
            // Empty statement (also lets a statement macro that
            // expands to complete statements be invoked with a
            // trailing `;`).
            TokenKind::Semicolon => {
                let span = self.advance().span;
                Ok(stmt(
                    StmtKind::Expr(Expr {
                        kind: ExprKind::UnitLiteral,
                        span,
                    }),
                    span.end,
                ))
            }
            TokenKind::Let | TokenKind::Var => {
                let mutable = self.at(&TokenKind::Var);
                self.advance();
                let name = self.parse_ident()?;
                let ty = if self.eat(&TokenKind::Colon) {
                    Some(self.parse_type()?)
                } else {
                    None
                };
                self.expect(&TokenKind::Eq)?;
                let value = self.parse_expr()?;
                let end = self.expect(&TokenKind::Semicolon)?.span.end;
                Ok(stmt(
                    StmtKind::Let {
                        mutable,
                        name,
                        ty,
                        value,
                    },
                    end,
                ))
            }
            TokenKind::Return => {
                self.advance();
                let value = if self.at(&TokenKind::Semicolon) {
                    None
                } else {
                    Some(self.parse_expr()?)
                };
                let end = self.expect(&TokenKind::Semicolon)?.span.end;
                Ok(stmt(StmtKind::Return(value), end))
            }
            TokenKind::Break => {
                self.advance();
                let end = self.expect(&TokenKind::Semicolon)?.span.end;
                Ok(stmt(StmtKind::Break, end))
            }
            TokenKind::Continue => {
                self.advance();
                let end = self.expect(&TokenKind::Semicolon)?.span.end;
                Ok(stmt(StmtKind::Continue, end))
            }
            _ => {
                let expr = self.parse_expr()?;
                if self.eat(&TokenKind::Semicolon) {
                    let end = expr.span.end;
                    Ok(stmt(StmtKind::Expr(expr), end))
                } else if self.at(&TokenKind::RBrace) {
                    Ok(StmtOrTail::Tail(expr))
                } else if is_block_like(&expr) {
                    // `if { } while { }` needs no semicolon between.
                    let end = expr.span.end;
                    Ok(stmt(StmtKind::Expr(expr), end))
                } else {
                    let span = self.current().span;
                    let found = self.kind().describe();
                    self.diagnostics.push(
                        Diagnostic::error("NX0107", format!("expected `;`, found {found}"), span)
                            .with_help("statements end with a semicolon"),
                    );
                    Err(())
                }
            }
        }
    }

    // -- expressions ----------------------------------------------------------

    fn parse_expr(&mut self) -> PResult<Expr> {
        self.parse_assignment()
    }

    /// Expression in a head position (`if`/`while`/`for`/`match`), where a
    /// struct literal would swallow the body block.
    fn parse_head_expr(&mut self) -> PResult<Expr> {
        let saved = self.no_struct_literal;
        self.no_struct_literal = true;
        let result = self.parse_expr();
        self.no_struct_literal = saved;
        result
    }

    fn parse_assignment(&mut self) -> PResult<Expr> {
        self.enter()?;
        let result = self.parse_assignment_inner();
        self.leave();
        result
    }

    fn parse_assignment_inner(&mut self) -> PResult<Expr> {
        let lhs = self.parse_logic_or()?;
        let op = match self.kind() {
            TokenKind::Eq => Some(AssignOp::Assign),
            TokenKind::PlusEq => Some(AssignOp::AddAssign),
            TokenKind::MinusEq => Some(AssignOp::SubAssign),
            TokenKind::StarEq => Some(AssignOp::MulAssign),
            TokenKind::SlashEq => Some(AssignOp::DivAssign),
            TokenKind::PercentEq => Some(AssignOp::RemAssign),
            _ => None,
        };
        match op {
            None => Ok(lhs),
            Some(op) => {
                self.advance();
                let value = self.parse_assignment()?;
                let span = lhs.span.join(value.span);
                Ok(Expr {
                    kind: ExprKind::Assign {
                        op,
                        target: Box::new(lhs),
                        value: Box::new(value),
                    },
                    span,
                })
            }
        }
    }

    fn parse_logic_or(&mut self) -> PResult<Expr> {
        self.parse_binary_level(Self::parse_logic_and, &[(TokenKind::OrOr, BinaryOp::Or)])
    }

    fn parse_logic_and(&mut self) -> PResult<Expr> {
        self.parse_binary_level(Self::parse_equality, &[(TokenKind::AndAnd, BinaryOp::And)])
    }

    fn parse_equality(&mut self) -> PResult<Expr> {
        self.parse_binary_level(
            Self::parse_comparison,
            &[
                (TokenKind::EqEq, BinaryOp::Eq),
                (TokenKind::NotEq, BinaryOp::NotEq),
            ],
        )
    }

    fn parse_comparison(&mut self) -> PResult<Expr> {
        self.parse_binary_level(
            Self::parse_range,
            &[
                (TokenKind::Lt, BinaryOp::Lt),
                (TokenKind::LtEq, BinaryOp::LtEq),
                (TokenKind::Gt, BinaryOp::Gt),
                (TokenKind::GtEq, BinaryOp::GtEq),
            ],
        )
    }

    fn parse_range(&mut self) -> PResult<Expr> {
        self.parse_binary_level(
            Self::parse_bitwise,
            &[
                (TokenKind::DotDot, BinaryOp::Range),
                (TokenKind::DotDotEq, BinaryOp::RangeInclusive),
            ],
        )
    }

    fn parse_bitwise(&mut self) -> PResult<Expr> {
        self.parse_binary_level(
            Self::parse_shift,
            &[
                (TokenKind::Amp, BinaryOp::BitAnd),
                (TokenKind::Pipe, BinaryOp::BitOr),
                (TokenKind::Caret, BinaryOp::BitXor),
            ],
        )
    }

    fn parse_shift(&mut self) -> PResult<Expr> {
        self.parse_binary_level(
            Self::parse_term,
            &[
                (TokenKind::Shl, BinaryOp::Shl),
                (TokenKind::Shr, BinaryOp::Shr),
            ],
        )
    }

    fn parse_term(&mut self) -> PResult<Expr> {
        self.parse_binary_level(
            Self::parse_factor,
            &[
                (TokenKind::Plus, BinaryOp::Add),
                (TokenKind::Minus, BinaryOp::Sub),
            ],
        )
    }

    fn parse_factor(&mut self) -> PResult<Expr> {
        self.parse_binary_level(
            Self::parse_cast,
            &[
                (TokenKind::Star, BinaryOp::Mul),
                (TokenKind::Slash, BinaryOp::Div),
                (TokenKind::Percent, BinaryOp::Rem),
            ],
        )
    }

    fn parse_binary_level(
        &mut self,
        next: fn(&mut Self) -> PResult<Expr>,
        ops: &[(TokenKind, BinaryOp)],
    ) -> PResult<Expr> {
        let mut lhs = next(self)?;
        loop {
            let Some((_, op)) = ops.iter().find(|(tok, _)| self.at(tok)) else {
                return Ok(lhs);
            };
            let op = *op;
            self.advance();
            let rhs = next(self)?;
            let span = lhs.span.join(rhs.span);
            lhs = Expr {
                kind: ExprKind::Binary {
                    op,
                    lhs: Box::new(lhs),
                    rhs: Box::new(rhs),
                },
                span,
            };
        }
    }

    /// Casts bind looser than unary operators: `&mut x as *mut i32` casts
    /// the reference, and `-1 as i64` casts the negated value.
    fn parse_cast(&mut self) -> PResult<Expr> {
        let mut expr = self.parse_unary()?;
        while matches!(self.kind(), TokenKind::As) {
            self.advance();
            let ty = self.parse_type()?;
            let span = expr.span.join(ty.span);
            expr = Expr {
                kind: ExprKind::Cast {
                    value: Box::new(expr),
                    ty,
                },
                span,
            };
        }
        Ok(expr)
    }

    fn parse_unary(&mut self) -> PResult<Expr> {
        self.enter()?;
        let result = self.parse_unary_inner();
        self.leave();
        result
    }

    fn parse_unary_inner(&mut self) -> PResult<Expr> {
        let start = self.current().span.start;
        let wrap = |kind: ExprKind, end: u32| Expr {
            kind,
            span: Span::new(start, end),
        };
        match self.kind() {
            TokenKind::Minus | TokenKind::Bang | TokenKind::Tilde | TokenKind::Star => {
                let op = match self.kind() {
                    TokenKind::Minus => UnaryOp::Neg,
                    TokenKind::Bang => UnaryOp::Not,
                    TokenKind::Tilde => UnaryOp::BitNot,
                    _ => UnaryOp::Deref,
                };
                self.advance();
                let operand = self.parse_unary()?;
                let end = operand.span.end;
                Ok(wrap(
                    ExprKind::Unary {
                        op,
                        operand: Box::new(operand),
                    },
                    end,
                ))
            }
            TokenKind::Amp => {
                self.advance();
                let mutable = self.eat(&TokenKind::Mut);
                let operand = self.parse_unary()?;
                let end = operand.span.end;
                Ok(wrap(
                    ExprKind::Unary {
                        op: if mutable {
                            UnaryOp::BorrowMut
                        } else {
                            UnaryOp::Borrow
                        },
                        operand: Box::new(operand),
                    },
                    end,
                ))
            }
            TokenKind::Spawn => {
                self.advance();
                let operand = self.parse_unary()?;
                let end = operand.span.end;
                Ok(wrap(ExprKind::Spawn(Box::new(operand)), end))
            }
            TokenKind::Await => {
                self.advance();
                let operand = self.parse_unary()?;
                let end = operand.span.end;
                Ok(wrap(ExprKind::Await(Box::new(operand)), end))
            }
            // `lazy worker(args)` (contextual keyword): a lazy
            // future. Only taken when another identifier follows, so
            // a variable named `lazy` still parses normally.
            TokenKind::Ident(name)
                if name == "lazy"
                    && matches!(
                        self.tokens.get(self.pos + 1).map(|t| &t.kind),
                        Some(TokenKind::Ident(_))
                    ) =>
            {
                self.advance();
                let operand = self.parse_unary()?;
                let end = operand.span.end;
                Ok(wrap(ExprKind::Lazy(Box::new(operand)), end))
            }
            _ => self.parse_postfix(),
        }
    }

    fn parse_postfix(&mut self) -> PResult<Expr> {
        let mut expr = self.parse_primary()?;
        loop {
            match self.kind() {
                TokenKind::LParen => {
                    self.advance();
                    let saved = self.no_struct_literal;
                    self.no_struct_literal = false;
                    let mut args = Vec::new();
                    let mut result = Ok(());
                    if !self.at(&TokenKind::RParen) {
                        loop {
                            match self.parse_expr() {
                                Ok(arg) => args.push(arg),
                                Err(e) => {
                                    result = Err(e);
                                    break;
                                }
                            }
                            if self.eat(&TokenKind::Comma) {
                                if self.at(&TokenKind::RParen) {
                                    break;
                                }
                                continue;
                            }
                            break;
                        }
                    }
                    self.no_struct_literal = saved;
                    result?;
                    let end = self.expect(&TokenKind::RParen)?.span.end;
                    let span = Span::new(expr.span.start, end);
                    expr = Expr {
                        kind: ExprKind::Call {
                            callee: Box::new(expr),
                            args,
                        },
                        span,
                    };
                }
                TokenKind::LBracket => {
                    self.advance();
                    let saved = self.no_struct_literal;
                    self.no_struct_literal = false;
                    let index = self.parse_expr();
                    self.no_struct_literal = saved;
                    let index = index?;
                    let end = self.expect(&TokenKind::RBracket)?.span.end;
                    let span = Span::new(expr.span.start, end);
                    expr = Expr {
                        kind: ExprKind::Index {
                            base: Box::new(expr),
                            index: Box::new(index),
                        },
                        span,
                    };
                }
                TokenKind::Dot => {
                    self.advance();
                    // `spawn`/`await` are keywords but also method
                    // names (`future.spawn()`).
                    let name = match self.kind() {
                        TokenKind::Spawn | TokenKind::Await => {
                            let tok = self.advance();
                            Ident {
                                name: if matches!(tok.kind, TokenKind::Spawn) {
                                    "spawn".to_owned()
                                } else {
                                    "await".to_owned()
                                },
                                span: tok.span,
                            }
                        }
                        _ => self.parse_ident()?,
                    };
                    let span = Span::new(expr.span.start, name.span.end);
                    expr = Expr {
                        kind: ExprKind::Field {
                            base: Box::new(expr),
                            name,
                        },
                        span,
                    };
                }
                TokenKind::Question => {
                    let end = self.advance().span.end;
                    let span = Span::new(expr.span.start, end);
                    expr = Expr {
                        kind: ExprKind::Try(Box::new(expr)),
                        span,
                    };
                }
                _ => return Ok(expr),
            }
        }
    }

    fn parse_interpolated_string(&mut self, first: String, start: u32) -> PResult<Expr> {
        self.advance(); // FormatStringStart
        let mut parts = vec![InterpPart::Text(first)];
        loop {
            let saved = self.no_struct_literal;
            self.no_struct_literal = false;
            let embedded = self.parse_expr();
            self.no_struct_literal = saved;
            parts.push(InterpPart::Expr(Box::new(embedded?)));
            match self.kind().clone() {
                TokenKind::FormatStringMiddle(text) => {
                    self.advance();
                    parts.push(InterpPart::Text(text));
                }
                TokenKind::FormatStringEnd(text) => {
                    let end = self.advance().span.end;
                    parts.push(InterpPart::Text(text));
                    return Ok(Expr {
                        kind: ExprKind::InterpolatedString(parts),
                        span: Span::new(start, end),
                    });
                }
                _ => {
                    let span = self.current().span;
                    let found = self.kind().describe();
                    self.error(
                        "NX0103",
                        format!("expected `}}` to close the interpolation, found {found}"),
                        span,
                    );
                    return Err(());
                }
            }
        }
    }

    #[allow(clippy::too_many_lines)]
    fn parse_primary(&mut self) -> PResult<Expr> {
        if self.at_macro_invocation() {
            self.expand_macro_here()?;
            let result = self.parse_primary();
            self.macro_depth = self.macro_depth.saturating_sub(1);
            return result;
        }
        let start = self.current().span.start;
        let mk = |kind: ExprKind, end: u32| Expr {
            kind,
            span: Span::new(start, end),
        };
        match self.kind().clone() {
            TokenKind::IntLiteral(v) => {
                let end = self.advance().span.end;
                Ok(mk(ExprKind::IntLiteral(v), end))
            }
            TokenKind::FloatLiteral(v) => {
                let end = self.advance().span.end;
                Ok(mk(ExprKind::FloatLiteral(v), end))
            }
            TokenKind::StringLiteral(v) => {
                let end = self.advance().span.end;
                Ok(mk(ExprKind::StringLiteral(v), end))
            }
            TokenKind::FormatStringEnd(v) => {
                // `f"text"` with no interpolation.
                let end = self.advance().span.end;
                Ok(mk(
                    ExprKind::InterpolatedString(vec![InterpPart::Text(v)]),
                    end,
                ))
            }
            TokenKind::FormatStringStart(first) => self.parse_interpolated_string(first, start),
            TokenKind::CharLiteral(c) => {
                let end = self.advance().span.end;
                Ok(mk(ExprKind::CharLiteral(c), end))
            }
            TokenKind::BoolLiteral(b) => {
                let end = self.advance().span.end;
                Ok(mk(ExprKind::BoolLiteral(b), end))
            }
            TokenKind::LParen => {
                self.advance();
                if self.at(&TokenKind::RParen) {
                    let end = self.advance().span.end;
                    return Ok(mk(ExprKind::UnitLiteral, end));
                }
                let saved = self.no_struct_literal;
                self.no_struct_literal = false;
                let inner = self.parse_expr();
                self.no_struct_literal = saved;
                let inner = inner?;
                if self.eat(&TokenKind::Comma) {
                    // Tuple literal `(a, b, ...)`.
                    let mut elems = vec![inner];
                    if !self.at(&TokenKind::RParen) {
                        loop {
                            let saved = self.no_struct_literal;
                            self.no_struct_literal = false;
                            let elem = self.parse_expr();
                            self.no_struct_literal = saved;
                            elems.push(elem?);
                            if self.eat(&TokenKind::Comma) {
                                if self.at(&TokenKind::RParen) {
                                    break;
                                }
                                continue;
                            }
                            break;
                        }
                    }
                    let end = self.expect(&TokenKind::RParen)?.span.end;
                    return Ok(mk(ExprKind::Tuple(elems), end));
                }
                self.expect(&TokenKind::RParen)?;
                Ok(inner)
            }
            TokenKind::LBrace => {
                let block = self.parse_block()?;
                let end = block.span.end;
                Ok(mk(ExprKind::Block(block), end))
            }
            TokenKind::LBracket => self.parse_array_literal(start),
            TokenKind::Pipe | TokenKind::OrOr => self.parse_closure(start),
            TokenKind::If => self.parse_if_expr(),
            TokenKind::Match => self.parse_match_expr(),
            TokenKind::While => {
                self.advance();
                let condition = Box::new(self.parse_head_expr()?);
                let body = self.parse_block()?;
                let end = body.span.end;
                Ok(mk(ExprKind::While { condition, body }, end))
            }
            TokenKind::For => {
                self.advance();
                let name = self.parse_ident()?;
                self.expect(&TokenKind::In)?;
                let iterable = Box::new(self.parse_head_expr()?);
                let body = self.parse_block()?;
                let end = body.span.end;
                Ok(mk(
                    ExprKind::For {
                        name,
                        iterable,
                        body,
                    },
                    end,
                ))
            }
            TokenKind::Loop => {
                self.advance();
                let body = self.parse_block()?;
                let end = body.span.end;
                Ok(mk(ExprKind::Loop(body), end))
            }
            TokenKind::Unsafe => {
                self.advance();
                let body = self.parse_block()?;
                let end = body.span.end;
                Ok(mk(ExprKind::Unsafe(body), end))
            }
            TokenKind::Ident(_) | TokenKind::SelfKw | TokenKind::SelfType => {
                self.parse_path_expr(start)
            }
            _ => {
                let span = self.current().span;
                let found = self.kind().describe();
                self.error(
                    "NX0103",
                    format!("expected an expression, found {found}"),
                    span,
                );
                Err(())
            }
        }
    }

    /// Closure literal: `|x| expr`, `|x: i64, var y| -> i64 { stmts }`,
    /// `|| expr`. Only recognized in primary (operand) position, so
    /// `a | b` stays bitwise-or and `a || b` stays logical-or. The
    /// expression body is greedy (assignment level): it ends at `,`,
    /// `;`, `)`, `]`, `}` or a match-arm comma, so parenthesize a
    /// closure that is itself an operand, e.g. `(|x| x + 1)(2)`.
    fn parse_closure(&mut self, start: u32) -> PResult<Expr> {
        self.enter()?;
        let result = self.parse_closure_inner(start);
        self.leave();
        result
    }

    fn parse_closure_inner(&mut self, start: u32) -> PResult<Expr> {
        let mut params = Vec::new();
        if self.eat(&TokenKind::OrOr) {
            // `|| ...`: zero parameters.
        } else {
            self.expect(&TokenKind::Pipe)?;
            if !self.at(&TokenKind::Pipe) {
                loop {
                    let param_start = self.current().span.start;
                    let mutable = self.eat(&TokenKind::Var);
                    let name = self.parse_ident()?;
                    let ty = if self.eat(&TokenKind::Colon) {
                        Some(self.parse_type()?)
                    } else {
                        None
                    };
                    let end = ty.as_ref().map_or(name.span.end, |t| t.span.end);
                    params.push(ClosureParam {
                        mutable,
                        name,
                        ty,
                        span: Span::new(param_start, end),
                    });
                    if self.eat(&TokenKind::Comma) {
                        if self.at(&TokenKind::Pipe) {
                            break;
                        }
                        continue;
                    }
                    break;
                }
            }
            self.expect(&TokenKind::Pipe)?;
        }
        let return_type = if self.eat(&TokenKind::Arrow) {
            Some(self.parse_type()?)
        } else {
            None
        };
        // A `{` body is a block; anything else is an expression body.
        // With an explicit return type the block form is required to
        // keep `|x| -> i64 x` from being ambiguous with operators.
        let body = if self.at(&TokenKind::LBrace) {
            ClosureBody::Block(self.parse_block()?)
        } else if return_type.is_some() {
            let span = self.current().span;
            let found = self.kind().describe();
            self.error(
                "NX0103",
                format!("expected `{{` for the closure body after the return type, found {found}"),
                span,
            );
            return Err(());
        } else {
            let saved = self.no_struct_literal;
            self.no_struct_literal = false;
            let expr = self.parse_assignment();
            self.no_struct_literal = saved;
            ClosureBody::Expr(Box::new(expr?))
        };
        let end = match &body {
            ClosureBody::Expr(expr) => expr.span.end,
            ClosureBody::Block(block) => block.span.end,
        };
        Ok(Expr {
            kind: ExprKind::Closure(Box::new(Closure {
                params,
                return_type,
                body,
            })),
            span: Span::new(start, end),
        })
    }

    fn parse_array_literal(&mut self, start: u32) -> PResult<Expr> {
        self.advance(); // [
        let saved = self.no_struct_literal;
        self.no_struct_literal = false;
        let mut elems = Vec::new();
        let mut result = Ok(());
        if !self.at(&TokenKind::RBracket) {
            loop {
                match self.parse_expr() {
                    Ok(e) => elems.push(e),
                    Err(e) => {
                        result = Err(e);
                        break;
                    }
                }
                if self.eat(&TokenKind::Comma) {
                    if self.at(&TokenKind::RBracket) {
                        break;
                    }
                    continue;
                }
                break;
            }
        }
        self.no_struct_literal = saved;
        result?;
        let end = self.expect(&TokenKind::RBracket)?.span.end;
        Ok(Expr {
            kind: ExprKind::Array(elems),
            span: Span::new(start, end),
        })
    }

    fn parse_path_expr(&mut self, start: u32) -> PResult<Expr> {
        let path = self.parse_path()?;
        if self.at(&TokenKind::LBrace) && !self.no_struct_literal {
            // Struct literal: path { field: expr, ... }
            self.advance();
            let mut fields = Vec::new();
            if !self.at(&TokenKind::RBrace) {
                loop {
                    let fname = self.parse_ident()?;
                    self.expect(&TokenKind::Colon)?;
                    let saved = self.no_struct_literal;
                    self.no_struct_literal = false;
                    let value = self.parse_expr();
                    self.no_struct_literal = saved;
                    fields.push((fname, value?));
                    if self.eat(&TokenKind::Comma) {
                        if self.at(&TokenKind::RBrace) {
                            break;
                        }
                        continue;
                    }
                    break;
                }
            }
            let end = self.expect(&TokenKind::RBrace)?.span.end;
            Ok(Expr {
                kind: ExprKind::StructLiteral { path, fields },
                span: Span::new(start, end),
            })
        } else {
            let end = path.span.end;
            Ok(Expr {
                kind: ExprKind::Path(path),
                span: Span::new(start, end),
            })
        }
    }

    fn parse_if_expr(&mut self) -> PResult<Expr> {
        let start = self.expect(&TokenKind::If)?.span.start;
        let condition = Box::new(self.parse_head_expr()?);
        let then_block = self.parse_block()?;
        let mut end = then_block.span.end;
        let else_block = if self.eat(&TokenKind::Else) {
            let expr = if self.at(&TokenKind::If) {
                self.parse_if_expr()?
            } else {
                let block = self.parse_block()?;
                let span = block.span;
                Expr {
                    kind: ExprKind::Block(block),
                    span,
                }
            };
            end = expr.span.end;
            Some(Box::new(expr))
        } else {
            None
        };
        Ok(Expr {
            kind: ExprKind::If {
                condition,
                then_block,
                else_block,
            },
            span: Span::new(start, end),
        })
    }

    fn parse_match_expr(&mut self) -> PResult<Expr> {
        let start = self.expect(&TokenKind::Match)?.span.start;
        let scrutinee = Box::new(self.parse_head_expr()?);
        self.expect(&TokenKind::LBrace)?;
        let mut arms = Vec::new();
        while !self.at(&TokenKind::RBrace) && !self.at_eof() {
            match self.parse_match_arm() {
                Ok(arm) => arms.push(arm),
                Err(()) => self.synchronize_statement(),
            }
        }
        let end = self.expect(&TokenKind::RBrace)?.span.end;
        Ok(Expr {
            kind: ExprKind::Match { scrutinee, arms },
            span: Span::new(start, end),
        })
    }

    fn parse_match_arm(&mut self) -> PResult<MatchArm> {
        let start = self.current().span.start;
        let pattern = self.parse_pattern()?;
        let guard = if self.eat(&TokenKind::If) {
            // Struct literals are allowed in guards: the arm body only
            // starts after `=>`, so `{` cannot be confused with it.
            let saved = self.no_struct_literal;
            self.no_struct_literal = false;
            let guard = self.parse_expr();
            self.no_struct_literal = saved;
            Some(guard?)
        } else {
            None
        };
        self.expect(&TokenKind::FatArrow)?;
        let body = if self.at(&TokenKind::LBrace) {
            MatchBody::Block(self.parse_block()?)
        } else {
            let expr = self.parse_expr()?;
            self.eat(&TokenKind::Comma);
            MatchBody::Expr(expr)
        };
        let end = self.tokens[self.pos.saturating_sub(1)].span.end;
        Ok(MatchArm {
            pattern,
            guard,
            body,
            span: Span::new(start, end),
        })
    }

    fn parse_pattern(&mut self) -> PResult<Pattern> {
        self.enter()?;
        let result = self.parse_pattern_inner();
        self.leave();
        result
    }

    /// Or-patterns bind loosest: `p | q | r`. A leading `|` is
    /// accepted too (`| 1 | 2 => ...`), as in Rust.
    fn parse_pattern_inner(&mut self) -> PResult<Pattern> {
        let start = self.current().span.start;
        self.eat(&TokenKind::Pipe);
        let first = self.parse_pattern_primary()?;
        if !self.at(&TokenKind::Pipe) {
            return Ok(first);
        }
        let mut alternatives = vec![first];
        while self.eat(&TokenKind::Pipe) {
            alternatives.push(self.parse_pattern_primary()?);
        }
        let end = alternatives.last().map_or(start, |p| p.span.end);
        Ok(Pattern {
            kind: PatternKind::Or(alternatives),
            span: Span::new(start, end),
        })
    }

    #[allow(clippy::too_many_lines)]
    fn parse_pattern_primary(&mut self) -> PResult<Pattern> {
        let start = self.current().span.start;
        let mk = |kind: PatternKind, end: u32| Pattern {
            kind,
            span: Span::new(start, end),
        };
        match self.kind().clone() {
            TokenKind::Ident(name) if name == "_" => {
                let end = self.advance().span.end;
                Ok(mk(PatternKind::Wildcard, end))
            }
            TokenKind::IntLiteral(v) => {
                let end = self.advance().span.end;
                Ok(mk(
                    PatternKind::IntLiteral {
                        raw: v,
                        negative: false,
                    },
                    end,
                ))
            }
            // Negative integer literal pattern: `-1`.
            TokenKind::Minus => {
                self.advance();
                if let TokenKind::IntLiteral(v) = self.kind().clone() {
                    let end = self.advance().span.end;
                    Ok(mk(
                        PatternKind::IntLiteral {
                            raw: v,
                            negative: true,
                        },
                        end,
                    ))
                } else {
                    let span = self.current().span;
                    self.error(
                        "NX0106",
                        "expected an integer literal after `-` in a pattern".to_owned(),
                        span,
                    );
                    Err(())
                }
            }
            TokenKind::StringLiteral(v) => {
                let end = self.advance().span.end;
                Ok(mk(PatternKind::StringLiteral(v), end))
            }
            TokenKind::CharLiteral(c) => {
                let end = self.advance().span.end;
                Ok(mk(PatternKind::CharLiteral(c), end))
            }
            TokenKind::BoolLiteral(b) => {
                let end = self.advance().span.end;
                Ok(mk(PatternKind::BoolLiteral(b), end))
            }
            // Tuple destructuring `(p, q)`; `(p)` is grouping.
            TokenKind::LParen => {
                self.advance();
                let mut fields = Vec::new();
                let mut trailing_comma = false;
                if !self.at(&TokenKind::RParen) {
                    loop {
                        fields.push(self.parse_pattern()?);
                        if self.eat(&TokenKind::Comma) {
                            trailing_comma = true;
                            if self.at(&TokenKind::RParen) {
                                break;
                            }
                            continue;
                        }
                        break;
                    }
                }
                let end = self.expect(&TokenKind::RParen)?.span.end;
                if fields.len() == 1 && !trailing_comma {
                    Ok(fields.into_iter().next().unwrap())
                } else {
                    Ok(mk(PatternKind::TupleValue(fields), end))
                }
            }
            TokenKind::Ident(_) => {
                let path = self.parse_path()?;
                if self.eat(&TokenKind::LParen) {
                    let mut fields = Vec::new();
                    if !self.at(&TokenKind::RParen) {
                        loop {
                            fields.push(self.parse_pattern()?);
                            if self.eat(&TokenKind::Comma) {
                                if self.at(&TokenKind::RParen) {
                                    break;
                                }
                                continue;
                            }
                            break;
                        }
                    }
                    let end = self.expect(&TokenKind::RParen)?.span.end;
                    Ok(mk(PatternKind::Tuple { path, fields }, end))
                } else if self.at(&TokenKind::LBrace) {
                    // Struct / struct-variant destructuring:
                    // `Point { x, y: 0, .. }`.
                    self.advance();
                    let mut fields = Vec::new();
                    let mut rest = false;
                    if !self.at(&TokenKind::RBrace) {
                        loop {
                            if self.eat(&TokenKind::DotDot) {
                                rest = true;
                                self.eat(&TokenKind::Comma);
                                break;
                            }
                            let name = self.parse_ident()?;
                            let pattern = if self.eat(&TokenKind::Colon) {
                                self.parse_pattern()?
                            } else {
                                Pattern {
                                    span: name.span,
                                    kind: PatternKind::Name(name.clone()),
                                }
                            };
                            fields.push(FieldPattern { name, pattern });
                            if self.eat(&TokenKind::Comma) {
                                if self.at(&TokenKind::RBrace) {
                                    break;
                                }
                                continue;
                            }
                            break;
                        }
                    }
                    let end = self.expect(&TokenKind::RBrace)?.span.end;
                    Ok(mk(PatternKind::Struct { path, fields, rest }, end))
                } else if path.segments.len() == 1 {
                    let ident = path.segments.into_iter().next().unwrap();
                    let end = ident.span.end;
                    Ok(mk(PatternKind::Name(ident), end))
                } else {
                    let end = path.span.end;
                    Ok(mk(
                        PatternKind::Tuple {
                            path,
                            fields: Vec::new(),
                        },
                        end,
                    ))
                }
            }
            _ => {
                let span = self.current().span;
                let found = self.kind().describe();
                self.error("NX0106", format!("expected a pattern, found {found}"), span);
                Err(())
            }
        }
    }
}

enum StmtOrTail {
    Stmt(Stmt),
    Tail(Expr),
}

fn is_block_like(expr: &Expr) -> bool {
    match &expr.kind {
        ExprKind::Closure(closure) => matches!(closure.body, ClosureBody::Block(_)),
        _ => matches!(
            expr.kind,
            ExprKind::If { .. }
                | ExprKind::While { .. }
                | ExprKind::For { .. }
                | ExprKind::Loop(_)
                | ExprKind::Match { .. }
                | ExprKind::Unsafe(_)
                | ExprKind::Block(_)
        ),
    }
}
