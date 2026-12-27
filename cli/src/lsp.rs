//! `nexac lsp`: a Language Server Protocol server over stdio.
//!
//! Hand-written JSON-RPC with zero dependencies, like the rest of
//! the workspace. Supported: `initialize`/`initialized`,
//! `shutdown`/`exit`, full-sync `didOpen`/`didChange`/`didClose`
//! (ranged changes are applied too) with real compiler diagnostics
//! from the `nexa-driver` pipeline published on every change,
//! hover (signatures and doc comments for local items, locals,
//! keywords, builtin types and `std::` items), completion
//! (keywords, types, document symbols, `std::` modules and items),
//! go-to-definition (local items/locals, sibling-module items, and
//! `std::` items when the workspace root contains `std/<mod>.nx`),
//! and document symbols.
//!
//! Positions are converted between LSP's UTF-16 code units and the
//! compiler's byte offsets. Diagnostics are published for the open
//! document only; errors inside imported modules surface through
//! the import site, as in `nexac check`.

use std::collections::HashMap;
use std::fmt::Write as _;
use std::io::{BufRead, Read, Write};
use std::path::{Path, PathBuf};

use nexa_parser::ast::{Block, Expr, ExprKind, Item, ItemKind, Stmt, StmtKind};
use nexa_source::{Severity, SourceFile, Span};

use crate::commands::VERSION;
use crate::format::{item_signature, method_signature_text};

// ---------------------------------------------------------------------
// Minimal JSON value, parser and serializer
// ---------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq)]
enum Json {
    Null,
    Bool(bool),
    Num(f64),
    Str(String),
    Arr(Vec<Json>),
    Obj(Vec<(String, Json)>),
}

impl Json {
    fn get(&self, key: &str) -> Option<&Json> {
        match self {
            Json::Obj(pairs) => pairs.iter().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }

    fn as_str(&self) -> Option<&str> {
        match self {
            Json::Str(s) => Some(s),
            _ => None,
        }
    }

    fn as_arr(&self) -> Option<&[Json]> {
        match self {
            Json::Arr(items) => Some(items),
            _ => None,
        }
    }

    fn as_i64(&self) -> Option<i64> {
        match self {
            #[allow(clippy::cast_possible_truncation)]
            Json::Num(n) => Some(*n as i64),
            _ => None,
        }
    }

    fn obj(pairs: Vec<(&str, Json)>) -> Json {
        Json::Obj(pairs.into_iter().map(|(k, v)| (k.to_owned(), v)).collect())
    }

    fn str(value: impl Into<String>) -> Json {
        Json::Str(value.into())
    }

    fn num(value: i64) -> Json {
        #[allow(clippy::cast_precision_loss)]
        Json::Num(value as f64)
    }

    fn serialize(&self, out: &mut String) {
        match self {
            Json::Null => out.push_str("null"),
            Json::Bool(true) => out.push_str("true"),
            Json::Bool(false) => out.push_str("false"),
            Json::Num(n) => {
                if !n.is_finite() {
                    // Never emit invalid JSON (`inf`/`NaN`); the
                    // parser rejects non-finite numbers, so this is
                    // only a defensive fallback.
                    out.push_str("null");
                } else if n.fract() == 0.0 && n.abs() < 9_007_199_254_740_992.0 {
                    #[allow(clippy::cast_possible_truncation)]
                    out.push_str(&(*n as i64).to_string());
                } else {
                    out.push_str(&n.to_string());
                }
            }
            Json::Str(s) => write_json_string(s, out),
            Json::Arr(items) => {
                out.push('[');
                for (i, item) in items.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    item.serialize(out);
                }
                out.push(']');
            }
            Json::Obj(pairs) => {
                out.push('{');
                for (i, (key, value)) in pairs.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    write_json_string(key, out);
                    out.push(':');
                    value.serialize(out);
                }
                out.push('}');
            }
        }
    }

    fn to_json_string(&self) -> String {
        let mut out = String::new();
        self.serialize(&mut out);
        out
    }
}

fn write_json_string(value: &str, out: &mut String) {
    out.push('"');
    for c in value.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{08}' => out.push_str("\\b"),
            '\u{0C}' => out.push_str("\\f"),
            c if (c as u32) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

struct JsonParser<'a> {
    bytes: &'a [u8],
    pos: usize,
}

/// Maximum JSON nesting depth accepted. Real LSP messages nest a
/// few dozen levels at most; without a cap a hostile or broken
/// client could overflow the stack with `[[[[...`.
const MAX_JSON_DEPTH: usize = 128;

impl JsonParser<'_> {
    fn parse(text: &str) -> Option<Json> {
        let mut parser = JsonParser {
            bytes: text.as_bytes(),
            pos: 0,
        };
        let value = parser.value(0)?;
        parser.ws();
        if parser.pos == parser.bytes.len() {
            Some(value)
        } else {
            None
        }
    }

    fn ws(&mut self) {
        while self.pos < self.bytes.len()
            && matches!(self.bytes[self.pos], b' ' | b'\t' | b'\n' | b'\r')
        {
            self.pos += 1;
        }
    }

    fn peek(&mut self) -> Option<u8> {
        self.ws();
        self.bytes.get(self.pos).copied()
    }

    fn value(&mut self, depth: usize) -> Option<Json> {
        if depth > MAX_JSON_DEPTH {
            return None;
        }
        match self.peek()? {
            b'{' => {
                self.pos += 1;
                let mut pairs = Vec::new();
                if self.peek() == Some(b'}') {
                    self.pos += 1;
                    return Some(Json::Obj(pairs));
                }
                loop {
                    let Json::Str(key) = self.value(depth + 1)? else {
                        return None;
                    };
                    if self.peek() != Some(b':') {
                        return None;
                    }
                    self.pos += 1;
                    let value = self.value(depth + 1)?;
                    pairs.push((key, value));
                    match self.peek()? {
                        b',' => self.pos += 1,
                        b'}' => {
                            self.pos += 1;
                            return Some(Json::Obj(pairs));
                        }
                        _ => return None,
                    }
                }
            }
            b'[' => {
                self.pos += 1;
                let mut items = Vec::new();
                if self.peek() == Some(b']') {
                    self.pos += 1;
                    return Some(Json::Arr(items));
                }
                loop {
                    items.push(self.value(depth + 1)?);
                    match self.peek()? {
                        b',' => self.pos += 1,
                        b']' => {
                            self.pos += 1;
                            return Some(Json::Arr(items));
                        }
                        _ => return None,
                    }
                }
            }
            b'"' => self.string().map(Json::Str),
            b't' => self.literal("true", Json::Bool(true)),
            b'f' => self.literal("false", Json::Bool(false)),
            b'n' => self.literal("null", Json::Null),
            _ => self.number(),
        }
    }

    fn literal(&mut self, word: &str, value: Json) -> Option<Json> {
        if self.bytes[self.pos..].starts_with(word.as_bytes()) {
            self.pos += word.len();
            Some(value)
        } else {
            None
        }
    }

    fn number(&mut self) -> Option<Json> {
        // Strict JSON number grammar: -?(0|[1-9][0-9]*)(\.[0-9]+)?
        // ([eE][+-]?[0-9]+)? — no leading `+`, leading zeros, bare
        // `.5`/`1.`, and no non-finite results (`1e999`).
        let start = self.pos;
        if self.bytes.get(self.pos) == Some(&b'-') {
            self.pos += 1;
        }
        match self.bytes.get(self.pos) {
            Some(b'0') => self.pos += 1,
            Some(b'1'..=b'9') => {
                while self.bytes.get(self.pos).is_some_and(u8::is_ascii_digit) {
                    self.pos += 1;
                }
            }
            _ => return None,
        }
        if self.bytes.get(self.pos) == Some(&b'.') {
            self.pos += 1;
            if !self.bytes.get(self.pos).is_some_and(u8::is_ascii_digit) {
                return None;
            }
            while self.bytes.get(self.pos).is_some_and(u8::is_ascii_digit) {
                self.pos += 1;
            }
        }
        if matches!(self.bytes.get(self.pos), Some(b'e' | b'E')) {
            self.pos += 1;
            if matches!(self.bytes.get(self.pos), Some(b'+' | b'-')) {
                self.pos += 1;
            }
            if !self.bytes.get(self.pos).is_some_and(u8::is_ascii_digit) {
                return None;
            }
            while self.bytes.get(self.pos).is_some_and(u8::is_ascii_digit) {
                self.pos += 1;
            }
        }
        let value: f64 = std::str::from_utf8(&self.bytes[start..self.pos])
            .ok()?
            .parse()
            .ok()?;
        value.is_finite().then_some(Json::Num(value))
    }

    fn hex4(&mut self) -> Option<u32> {
        let slice = self.bytes.get(self.pos..self.pos + 4)?;
        let text = std::str::from_utf8(slice).ok()?;
        let value = u32::from_str_radix(text, 16).ok()?;
        self.pos += 4;
        Some(value)
    }

    fn string(&mut self) -> Option<String> {
        if self.bytes.get(self.pos) != Some(&b'"') {
            return None;
        }
        self.pos += 1;
        let mut out = String::new();
        loop {
            let byte = *self.bytes.get(self.pos)?;
            match byte {
                b'"' => {
                    self.pos += 1;
                    return Some(out);
                }
                b'\\' => {
                    self.pos += 1;
                    let esc = *self.bytes.get(self.pos)?;
                    self.pos += 1;
                    match esc {
                        b'"' => out.push('"'),
                        b'\\' => out.push('\\'),
                        b'/' => out.push('/'),
                        b'b' => out.push('\u{08}'),
                        b'f' => out.push('\u{0C}'),
                        b'n' => out.push('\n'),
                        b'r' => out.push('\r'),
                        b't' => out.push('\t'),
                        b'u' => {
                            let first = self.hex4()?;
                            if (0xD800..0xDC00).contains(&first) {
                                // High surrogate: expect \uDC00..\uDFFF.
                                if self.bytes.get(self.pos) == Some(&b'\\')
                                    && self.bytes.get(self.pos + 1) == Some(&b'u')
                                {
                                    self.pos += 2;
                                    let second = self.hex4()?;
                                    if !(0xDC00..0xE000).contains(&second) {
                                        return None;
                                    }
                                    let cp = 0x10000 + ((first - 0xD800) << 10) + (second - 0xDC00);
                                    out.push(char::from_u32(cp)?);
                                } else {
                                    return None;
                                }
                            } else {
                                out.push(char::from_u32(first)?);
                            }
                        }
                        _ => return None,
                    }
                }
                0x00..=0x1F => return None,
                _ => {
                    // Copy one UTF-8 scalar.
                    let rest = std::str::from_utf8(&self.bytes[self.pos..]).ok()?;
                    let c = rest.chars().next()?;
                    out.push(c);
                    self.pos += c.len_utf8();
                }
            }
        }
    }
}

// ---------------------------------------------------------------------
// Positions: LSP (line, UTF-16 column) <-> byte offset
// ---------------------------------------------------------------------

fn offset_to_position(text: &str, offset: usize) -> (u32, u32) {
    // Clamp into the text and down to a char boundary, so a span
    // that lands mid-char (or past the end) cannot panic slicing.
    let mut offset = offset.min(text.len());
    while offset > 0 && !text.is_char_boundary(offset) {
        offset -= 1;
    }
    let mut line = 0u32;
    let mut line_start = 0usize;
    for (i, byte) in text.bytes().enumerate() {
        if i >= offset {
            break;
        }
        if byte == b'\n' {
            line += 1;
            line_start = i + 1;
        }
    }
    let column: usize = text[line_start..offset].chars().map(char::len_utf16).sum();
    (line, u32::try_from(column).unwrap_or(u32::MAX))
}

fn position_to_offset(text: &str, line: u32, column: u32) -> usize {
    let mut current_line = 0u32;
    let mut index = 0usize;
    while current_line < line {
        match text[index..].find('\n') {
            Some(found) => {
                index += found + 1;
                current_line += 1;
            }
            None => return text.len(),
        }
    }
    let mut remaining = column as usize;
    for c in text[index..].chars() {
        if c == '\n' || remaining == 0 {
            break;
        }
        let width = c.len_utf16();
        if width > remaining {
            break;
        }
        remaining -= width;
        index += c.len_utf8();
    }
    index
}

fn range_json(text: &str, start: usize, end: usize) -> Json {
    let (start_line, start_col) = offset_to_position(text, start);
    let (end_line, end_col) = offset_to_position(text, end.max(start));
    Json::obj(vec![
        (
            "start",
            Json::obj(vec![
                ("line", Json::num(i64::from(start_line))),
                ("character", Json::num(i64::from(start_col))),
            ]),
        ),
        (
            "end",
            Json::obj(vec![
                ("line", Json::num(i64::from(end_line))),
                ("character", Json::num(i64::from(end_col))),
            ]),
        ),
    ])
}

fn span_range_json(text: &str, span: Span) -> Json {
    range_json(text, span.start as usize, span.end as usize)
}

// ---------------------------------------------------------------------
// Symbols extracted from one source file
// ---------------------------------------------------------------------

#[derive(Clone, Debug)]
struct Symbol {
    name: String,
    /// Hover label, e.g. `fn`, `struct`, `method`.
    kind: &'static str,
    /// LSP `CompletionItemKind` number.
    completion_kind: i64,
    /// LSP `SymbolKind` number for document symbols.
    document_kind: i64,
    /// One-line signature/detail.
    detail: String,
    /// Doc comment (`///` lines, or the `//` block above a std item).
    docs: String,
    /// Name span in the file the symbol came from.
    name_span: Span,
    /// Whole-item span (document symbols).
    item_span: Span,
    public: bool,
}

/// The comment block directly above `offset`: consecutive `//` lines
/// (doc `///` or plain, which is how `std/*.nx` documents items),
/// returned without the slashes.
fn docs_above(text: &str, offset: usize) -> String {
    let mut end = offset.min(text.len());
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    let before = &text[..end];
    let mut lines: Vec<&str> = Vec::new();
    for line in before.lines().rev() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("///") {
            lines.push(rest.trim());
        } else if let Some(rest) = trimmed.strip_prefix("//") {
            lines.push(rest.trim());
        } else if trimmed.is_empty() && lines.is_empty() {
            // Blank line between the item and its comment: keep
            // looking only if nothing collected yet is wrong (the
            // comment must be adjacent), so stop.
            break;
        } else {
            break;
        }
    }
    lines.reverse();
    // Drop leading/trailing empty comment lines.
    while lines.first().is_some_and(|l| l.is_empty()) {
        lines.remove(0);
    }
    while lines.last().is_some_and(|l| l.is_empty()) {
        lines.pop();
    }
    lines.join("\n")
}

fn item_symbol(text: &str, item: &Item) -> Option<Symbol> {
    let (name, kind, completion_kind, document_kind, name_span) = match &item.kind {
        ItemKind::Fn(decl) => (
            decl.name.name.clone(),
            if decl.is_task { "task fn" } else { "fn" },
            3,
            12,
            decl.name.span,
        ),
        ItemKind::Struct(decl) => (decl.name.name.clone(), "struct", 22, 23, decl.name.span),
        ItemKind::Enum(decl) => (decl.name.name.clone(), "enum", 13, 10, decl.name.span),
        ItemKind::Trait(decl) => (decl.name.name.clone(), "trait", 8, 11, decl.name.span),
        ItemKind::Const(decl) => (decl.name.name.clone(), "const", 21, 14, decl.name.span),
        ItemKind::Resource(decl) => (decl.name.name.clone(), "resource", 7, 5, decl.name.span),
        ItemKind::Use(_) | ItemKind::Impl(_) | ItemKind::ExternBlock(_) => return None,
    };
    let mut detail = item_signature(item);
    detail.truncate(detail.trim_end_matches(';').trim_end().len());
    // Struct/enum signatures render the whole body; keep hover short.
    if detail.lines().count() > 12 {
        detail = detail.lines().take(12).collect::<Vec<_>>().join("\n") + "\n    ...";
    }
    Some(Symbol {
        name,
        kind,
        completion_kind,
        document_kind,
        detail,
        docs: docs_above(text, item.span.start as usize),
        name_span,
        item_span: item.span,
        public: item.public,
    })
}

/// Top-level symbols of one file, plus impl methods and enum
/// variants (hover/completion), in source order.
fn file_symbols(text: &str) -> Vec<Symbol> {
    let file = SourceFile::new("", text.to_owned());
    let parsed = nexa_parser::parse(&file);
    let mut symbols = Vec::new();
    for item in &parsed.program.items {
        if let Some(symbol) = item_symbol(text, item) {
            symbols.push(symbol);
        }
        match &item.kind {
            ItemKind::Impl(decl) => {
                for method in &decl.methods {
                    symbols.push(Symbol {
                        name: method.name.name.clone(),
                        kind: "method",
                        completion_kind: 2,
                        document_kind: 6,
                        detail: method_signature_text(method)
                            .trim_end_matches(';')
                            .to_owned(),
                        docs: docs_above(text, method.name.span.start as usize),
                        name_span: method.name.span,
                        item_span: method.name.span,
                        public: item.public,
                    });
                }
            }
            ItemKind::Enum(decl) => {
                for variant in &decl.variants {
                    symbols.push(Symbol {
                        name: variant.name.name.clone(),
                        kind: "variant",
                        completion_kind: 20,
                        document_kind: 22,
                        detail: format!("{}::{}", decl.name.name, variant.name.name),
                        docs: String::new(),
                        name_span: variant.name.span,
                        item_span: variant.span,
                        public: item.public,
                    });
                }
            }
            _ => {}
        }
    }
    symbols
}

/// `use` bindings of one file: alias -> path segments.
fn file_imports(text: &str) -> Vec<(String, Vec<String>)> {
    let file = SourceFile::new("", text.to_owned());
    let parsed = nexa_parser::parse(&file);
    parsed
        .program
        .items
        .iter()
        .filter_map(|item| match &item.kind {
            ItemKind::Use(decl) => {
                let segments: Vec<String> =
                    decl.path.segments.iter().map(|s| s.name.clone()).collect();
                let alias = decl.alias.as_ref().map_or_else(
                    || segments.last().cloned().unwrap_or_default(),
                    |a| a.name.clone(),
                );
                Some((alias, segments))
            }
            _ => None,
        })
        .collect()
}

/// Local bindings (parameters and `let`/`var`) with their spans, for
/// hover/definition. Scope is not tracked: the nearest preceding
/// binding of the name wins, which is right for the common cases.
fn local_bindings(text: &str) -> Vec<(String, Span, String)> {
    let file = SourceFile::new("", text.to_owned());
    let parsed = nexa_parser::parse(&file);
    let mut out = Vec::new();
    for item in &parsed.program.items {
        match &item.kind {
            ItemKind::Fn(decl) => {
                for param in &decl.params {
                    out.push((
                        param.name.name.clone(),
                        param.name.span,
                        format!("parameter {}", param.name.name),
                    ));
                }
                collect_block_locals(&decl.body, text, &mut out);
            }
            ItemKind::Impl(decl) => {
                for method in &decl.methods {
                    for param in &method.params {
                        out.push((
                            param.name.name.clone(),
                            param.name.span,
                            format!("parameter {}", param.name.name),
                        ));
                    }
                    collect_block_locals(&method.body, text, &mut out);
                }
            }
            _ => {}
        }
    }
    out
}

fn collect_block_locals(block: &Block, text: &str, out: &mut Vec<(String, Span, String)>) {
    for stmt in &block.statements {
        collect_stmt_locals(stmt, text, out);
    }
    if let Some(tail) = &block.tail {
        collect_expr_locals(tail, text, out);
    }
}

fn collect_stmt_locals(stmt: &Stmt, text: &str, out: &mut Vec<(String, Span, String)>) {
    match &stmt.kind {
        StmtKind::Let {
            mutable,
            name,
            ty,
            value,
        } => {
            let detail = match ty {
                Some(ty) => format!(
                    "{} {}: {}",
                    if *mutable { "var" } else { "let" },
                    name.name,
                    text.get(ty.span.start as usize..ty.span.end as usize)
                        .unwrap_or("")
                ),
                None => format!("{} {}", if *mutable { "var" } else { "let" }, name.name),
            };
            out.push((name.name.clone(), name.span, detail));
            collect_expr_locals(value, text, out);
        }
        StmtKind::Return(Some(expr)) | StmtKind::Expr(expr) => {
            collect_expr_locals(expr, text, out);
        }
        StmtKind::Return(None) | StmtKind::Break | StmtKind::Continue => {}
    }
}

fn collect_expr_locals(expr: &Expr, text: &str, out: &mut Vec<(String, Span, String)>) {
    // Only nested blocks introduce `let`/`var` bindings worth
    // indexing; walk the expression shapes that contain blocks.
    match &expr.kind {
        ExprKind::If {
            then_block,
            else_block,
            ..
        } => {
            collect_block_locals(then_block, text, out);
            if let Some(block) = else_block {
                collect_expr_locals(block, text, out);
            }
        }
        ExprKind::Match { arms, .. } => {
            for arm in arms {
                if let nexa_parser::ast::MatchBody::Block(block) = &arm.body {
                    collect_block_locals(block, text, out);
                }
            }
        }
        ExprKind::While { body, .. } | ExprKind::Unsafe(body) | ExprKind::Block(body) => {
            collect_block_locals(body, text, out);
        }
        ExprKind::Loop(body) => collect_block_locals(body, text, out),
        ExprKind::For { name, body, .. } => {
            out.push((name.name.clone(), name.span, format!("for {}", name.name)));
            collect_block_locals(body, text, out);
        }
        _ => {}
    }
}

// ---------------------------------------------------------------------
// Language data: keywords, builtin types, stdlib
// ---------------------------------------------------------------------

const KEYWORDS: &[(&str, &str)] = &[
    (
        "module",
        "Declares the module name; first line of every file: `module main;`",
    ),
    (
        "fn",
        "Declares a function: `fn name(params) -> Type { ... }`",
    ),
    ("let", "Immutable binding: `let x: i64 = 1;`"),
    ("var", "Mutable binding: `var x: i64 = 1;`"),
    ("const", "Compile-time constant: `const PI: f64 = 3.14;`"),
    ("struct", "Declares a struct type with named fields."),
    (
        "enum",
        "Declares an enum; variants may carry data. Match on it exhaustively.",
    ),
    (
        "trait",
        "Declares a trait (interface) of method signatures.",
    ),
    (
        "impl",
        "Implements methods for a type, optionally for a trait: `impl Trait for Type`.",
    ),
    ("pub", "Makes an item visible to other modules."),
    (
        "use",
        "Imports a module or item: `use std::io;`, `use std::io::println as say;`",
    ),
    ("as", "Renames an import, or casts: `value as i64`."),
    ("if", "Conditional expression/statement."),
    ("else", "The alternative branch of an `if`."),
    ("while", "Loop while the condition holds."),
    (
        "for",
        "Loop over a range or iterable: `for i in 0..10 { ... }`",
    ),
    ("in", "Part of a `for` loop header."),
    ("loop", "Unconditional loop; leave with `break`."),
    ("break", "Leave the innermost loop."),
    ("continue", "Skip to the next loop iteration."),
    (
        "return",
        "Return from the function, optionally with a value.",
    ),
    (
        "match",
        "Pattern matching; arms are `pattern => expr,` and must be exhaustive.",
    ),
    ("task", "Declares a task function that can be `spawn`ed."),
    ("spawn", "Spawn a task: `spawn worker();`"),
    ("await", "Await a spawned task's result."),
    (
        "resource",
        "Resource contract block (memory/time limits) for a task.",
    ),
    (
        "extern",
        "Foreign-function block: `extern \"C\" { fn abs(x: i32) -> i32; }`",
    ),
    (
        "unsafe",
        "Unsafe block: raw pointers and FFI calls live here.",
    ),
    ("mut", "Mutable reference or binding: `&mut Vector<i64>`."),
    ("ref", "Reference pattern/binding keyword."),
    ("move", "Move capture keyword."),
    ("self", "The receiver inside an `impl` method."),
    ("Self", "The implementing type inside an `impl` block."),
    ("true", "Boolean literal."),
    ("false", "Boolean literal."),
];

const BUILTIN_TYPES: &[(&str, &str)] = &[
    ("i8", "8-bit signed integer."),
    ("i16", "16-bit signed integer."),
    ("i32", "32-bit signed integer."),
    ("i64", "64-bit signed integer (the default integer type)."),
    ("i128", "128-bit signed integer."),
    ("u8", "8-bit unsigned integer."),
    ("u16", "16-bit unsigned integer."),
    ("u32", "32-bit unsigned integer."),
    ("u64", "64-bit unsigned integer."),
    ("u128", "128-bit unsigned integer."),
    ("isize", "Pointer-sized signed integer."),
    ("usize", "Pointer-sized unsigned integer."),
    ("f32", "32-bit floating point."),
    ("f64", "64-bit floating point (the default float type)."),
    ("bool", "Boolean: `true` or `false`."),
    ("char", "One Unicode scalar value: `'a'`."),
    (
        "String",
        "Owned UTF-8 text. Borrow it as `&String` to avoid moves.",
    ),
    (
        "Vector",
        "Growable list: `Vector<i64>`, `Vector<String>` (see `std::collections`).",
    ),
    (
        "Option",
        "`Some(value)` or `None` — a value that may be absent.",
    ),
    (
        "Result",
        "`Ok(value)` or `Err(error)` — a value or a failure; `?` propagates.",
    ),
    ("Unit", "The unit type: no meaningful value."),
];

fn std_module_source(name: &str) -> Option<&'static str> {
    nexa_driver::STDLIB_MODULES
        .iter()
        .find(|(module, _)| *module == name)
        .map(|(_, source)| *source)
}

fn std_symbols(module: &str) -> Vec<Symbol> {
    match std_module_source(module) {
        Some(source) => file_symbols(source)
            .into_iter()
            .filter(|symbol| symbol.public)
            .collect(),
        None => Vec::new(),
    }
}

/// Resolve a path prefix to a std module name, honouring imports:
/// `std::crypto` -> crypto, `crypto` with `use std::crypto;` ->
/// crypto, an alias from `use std::crypto as c;` -> crypto.
fn resolve_std_module(prefix: &[String], imports: &[(String, Vec<String>)]) -> Option<String> {
    if prefix.len() == 2 && prefix[0] == "std" && std_module_source(&prefix[1]).is_some() {
        return Some(prefix[1].clone());
    }
    if prefix.len() == 1 {
        for (alias, path) in imports {
            if *alias == prefix[0]
                && path.len() == 2
                && path[0] == "std"
                && std_module_source(&path[1]).is_some()
            {
                return Some(path[1].clone());
            }
        }
        // Even without the import, `crypto::sha256` hover is useful
        // while the `use` line is still missing.
        if std_module_source(&prefix[0]).is_some() {
            return Some(prefix[0].clone());
        }
    }
    None
}

// ---------------------------------------------------------------------
// Word / path at a position
// ---------------------------------------------------------------------

fn is_ident_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_'
}

/// The identifier at `offset` and the `::`-separated path segments
/// before it, with the identifier's byte range.
fn word_at(text: &str, offset: usize) -> Option<(Vec<String>, String, usize, usize)> {
    let bytes = text.as_bytes();
    let mut start = offset.min(bytes.len());
    while start > 0 && is_ident_byte(bytes[start - 1]) {
        start -= 1;
    }
    let mut end = offset.min(bytes.len());
    while end < bytes.len() && is_ident_byte(bytes[end]) {
        end += 1;
    }
    if start == end {
        return None;
    }
    let word = text[start..end].to_owned();
    // Walk back over `segment::` prefixes.
    let mut prefix = Vec::new();
    let mut cursor = start;
    while cursor >= 2 && &bytes[cursor - 2..cursor] == b"::" {
        let seg_end = cursor - 2;
        let mut seg_start = seg_end;
        while seg_start > 0 && is_ident_byte(bytes[seg_start - 1]) {
            seg_start -= 1;
        }
        if seg_start == seg_end {
            break;
        }
        prefix.push(text[seg_start..seg_end].to_owned());
        cursor = seg_start;
    }
    prefix.reverse();
    Some((prefix, word, start, end))
}

fn hover_markdown(detail: &str, docs: &str) -> String {
    let mut out = format!("```nexa\n{detail}\n```");
    if !docs.is_empty() {
        out.push_str("\n\n");
        out.push_str(docs);
    }
    out
}

// ---------------------------------------------------------------------
// Server
// ---------------------------------------------------------------------

struct Server {
    documents: HashMap<String, String>,
    root: Option<PathBuf>,
    initialized: bool,
    shutdown: bool,
    exit_code: Option<i32>,
}

impl Server {
    fn new() -> Server {
        Server {
            documents: HashMap::new(),
            root: None,
            initialized: false,
            shutdown: false,
            exit_code: None,
        }
    }

    #[allow(clippy::too_many_lines)]
    fn handle(&mut self, message: &Json) -> Vec<Json> {
        let mut out = Vec::new();
        // Envelope validation (JSON-RPC 2.0 / LSP base protocol):
        // malformed messages get an error response when they carry
        // a usable id, and are dropped otherwise — never a panic
        // or a hang, and the server keeps serving later messages.
        let error_response = |id: Json, code: i64, text: &str| {
            Json::obj(vec![
                ("jsonrpc", Json::str("2.0")),
                ("id", id),
                (
                    "error",
                    Json::obj(vec![
                        ("code", Json::num(code)),
                        ("message", Json::str(text)),
                    ]),
                ),
            ])
        };
        if !matches!(message, Json::Obj(_)) {
            // Includes batch arrays, which LSP does not support.
            out.push(error_response(
                Json::Null,
                -32600,
                "invalid request: expected a JSON-RPC object",
            ));
            return out;
        }
        let id = message.get("id").cloned();
        if let Some(id_value) = &id {
            if !matches!(id_value, Json::Str(_) | Json::Num(_) | Json::Null) {
                out.push(error_response(
                    Json::Null,
                    -32600,
                    "invalid request: id must be a string, number or null",
                ));
                return out;
            }
        }
        let Some(method) = message.get("method").and_then(Json::as_str) else {
            if let Some(id_value) = id {
                out.push(error_response(
                    id_value,
                    -32600,
                    "invalid request: missing method",
                ));
            }
            return out;
        };
        let method = method.to_owned();
        let method = method.as_str();
        if let Some(version) = message.get("jsonrpc") {
            if version.as_str() != Some("2.0") {
                if let Some(id_value) = id {
                    out.push(error_response(
                        id_value,
                        -32600,
                        "invalid request: jsonrpc must be \"2.0\"",
                    ));
                }
                return out;
            }
        }
        // Lifecycle: only `initialize` and `exit` before initialize;
        // only `exit` after shutdown (LSP specification).
        if self.shutdown && method != "exit" {
            if let Some(id_value) = id {
                out.push(error_response(id_value, -32600, "server is shut down"));
            }
            return out;
        }
        if !self.initialized && method != "initialize" && method != "exit" {
            if let Some(id_value) = id {
                out.push(error_response(id_value, -32002, "server not initialized"));
            }
            return out;
        }
        if self.initialized && method == "initialize" {
            if let Some(id_value) = id {
                out.push(error_response(
                    id_value,
                    -32600,
                    "server already initialized",
                ));
            }
            return out;
        }
        let params = message.get("params").cloned().unwrap_or(Json::Null);
        let respond = |out: &mut Vec<Json>, result: Json| {
            if let Some(id) = &id {
                out.push(Json::obj(vec![
                    ("jsonrpc", Json::str("2.0")),
                    ("id", id.clone()),
                    ("result", result),
                ]));
            }
        };
        match method {
            "initialize" => {
                self.initialized = true;
                self.root = params
                    .get("rootUri")
                    .and_then(Json::as_str)
                    .and_then(uri_to_path)
                    .or_else(|| {
                        params
                            .get("workspaceFolders")
                            .and_then(Json::as_arr)
                            .and_then(|folders| folders.first())
                            .and_then(|folder| folder.get("uri"))
                            .and_then(Json::as_str)
                            .and_then(uri_to_path)
                    });
                respond(&mut out, initialize_result());
            }
            "initialized" | "$/cancelRequest" | "workspace/didChangeConfiguration" => {}
            "shutdown" => {
                self.shutdown = true;
                respond(&mut out, Json::Null);
            }
            "exit" => {
                self.exit_code = Some(i32::from(!self.shutdown));
            }
            "textDocument/didOpen" => {
                if let Some(doc) = params.get("textDocument") {
                    if let (Some(uri), Some(text)) = (
                        doc.get("uri").and_then(Json::as_str),
                        doc.get("text").and_then(Json::as_str),
                    ) {
                        self.documents.insert(uri.to_owned(), text.to_owned());
                        out.push(self.diagnostics_notification(uri));
                    }
                }
            }
            "textDocument/didChange" => {
                let uri = params
                    .get("textDocument")
                    .and_then(|doc| doc.get("uri"))
                    .and_then(Json::as_str)
                    .map(str::to_owned);
                if let Some(uri) = uri {
                    if let Some(changes) = params.get("contentChanges").and_then(Json::as_arr) {
                        for change in changes {
                            self.apply_change(&uri, change);
                        }
                    }
                    out.push(self.diagnostics_notification(&uri));
                }
            }
            "textDocument/didClose" => {
                if let Some(uri) = params
                    .get("textDocument")
                    .and_then(|doc| doc.get("uri"))
                    .and_then(Json::as_str)
                {
                    self.documents.remove(uri);
                    out.push(publish_diagnostics(uri, Vec::new()));
                }
            }
            "textDocument/didSave" => {
                if let Some(doc) = params.get("textDocument") {
                    if let (Some(uri), Some(text)) = (
                        doc.get("uri").and_then(Json::as_str),
                        params.get("text").and_then(Json::as_str),
                    ) {
                        self.documents.insert(uri.to_owned(), text.to_owned());
                        out.push(self.diagnostics_notification(uri));
                    }
                }
            }
            "textDocument/hover" => {
                let result = self.hover(&params).unwrap_or(Json::Null);
                respond(&mut out, result);
            }
            "textDocument/completion" => {
                let result = self.completion(&params);
                respond(&mut out, result);
            }
            "textDocument/definition" => {
                let result = self.definition(&params).unwrap_or(Json::Null);
                respond(&mut out, result);
            }
            "textDocument/documentSymbol" => {
                let result = self.document_symbols(&params);
                respond(&mut out, result);
            }
            _ => {
                if let Some(id) = &id {
                    out.push(Json::obj(vec![
                        ("jsonrpc", Json::str("2.0")),
                        ("id", id.clone()),
                        (
                            "error",
                            Json::obj(vec![
                                ("code", Json::num(-32601)),
                                (
                                    "message",
                                    Json::str(format!("method not supported: {method}")),
                                ),
                            ]),
                        ),
                    ]));
                }
            }
        }
        out
    }

    fn apply_change(&mut self, uri: &str, change: &Json) {
        let Some(new_text) = change.get("text").and_then(Json::as_str) else {
            return;
        };
        match change.get("range") {
            None => {
                self.documents.insert(uri.to_owned(), new_text.to_owned());
            }
            Some(range) => {
                // A ranged change for a document that was never
                // opened cannot be applied; ignore it instead of
                // treating the fragment as the whole document.
                let Some(current) = self.documents.get(uri).cloned() else {
                    return;
                };
                let start = range
                    .get("start")
                    .map_or(0, |pos| position_of(&current, pos));
                let end = range
                    .get("end")
                    .map_or(current.len(), |pos| position_of(&current, pos));
                if start > end {
                    // Reversed range: applying it would duplicate
                    // text and corrupt the document. Ignore it.
                    return;
                }
                let mut updated = String::with_capacity(current.len() + new_text.len());
                updated.push_str(&current[..start.min(current.len())]);
                updated.push_str(new_text);
                updated.push_str(&current[end.min(current.len())..]);
                self.documents.insert(uri.to_owned(), updated);
            }
        }
    }

    /// Real compiler diagnostics for one open document, via the
    /// driver (stdlib + sibling modules resolve as in `nexac check`).
    fn diagnostics_notification(&self, uri: &str) -> Json {
        let Some(text) = self.documents.get(uri) else {
            return publish_diagnostics(uri, Vec::new());
        };
        let path = uri_to_path(uri);
        let (name, dir) = match &path {
            Some(path) => (
                path.file_name().map_or_else(
                    || "main.nx".to_owned(),
                    |n| n.to_string_lossy().into_owned(),
                ),
                path.parent()
                    .map_or_else(|| PathBuf::from("."), Path::to_path_buf),
            ),
            None => ("main.nx".to_owned(), PathBuf::from(".")),
        };
        let loaded = nexa_driver::load_program_str(&name, text, &dir, &[]);
        let result = nexa_driver::check(&loaded);
        let entry_len = loaded
            .files
            .first()
            .map_or(text.len(), |file| file.source.text().len());
        let mut diagnostics = Vec::new();
        for diagnostic in &result.diagnostics {
            // Only the open document's own spans (entry file, base 0);
            // imported-module diagnostics are not published here.
            if diagnostic.span.start as usize > entry_len {
                continue;
            }
            let severity = match diagnostic.severity {
                Severity::Error => 1,
                Severity::Warning => 2,
                Severity::Note => 3,
            };
            let mut message = diagnostic.message.clone();
            if let Some(help) = &diagnostic.help {
                message.push_str("\nhelp: ");
                message.push_str(help);
            }
            diagnostics.push(Json::obj(vec![
                ("range", span_range_json(text, diagnostic.span)),
                ("severity", Json::num(severity)),
                ("code", Json::str(diagnostic.code)),
                ("source", Json::str("nexac")),
                ("message", Json::str(message)),
            ]));
        }
        publish_diagnostics(uri, diagnostics)
    }

    fn document_and_offset(&self, params: &Json) -> Option<(String, String, usize)> {
        let uri = params
            .get("textDocument")
            .and_then(|doc| doc.get("uri"))
            .and_then(Json::as_str)?
            .to_owned();
        let text = self.documents.get(&uri)?.clone();
        let offset = params
            .get("position")
            .map_or(0, |pos| position_of(&text, pos));
        Some((uri, text, offset))
    }

    fn hover(&self, params: &Json) -> Option<Json> {
        let (_uri, text, offset) = self.document_and_offset(params)?;
        let (prefix, word, start, end) = word_at(&text, offset)?;
        let imports = file_imports(&text);
        let markdown = hover_text(&text, &prefix, &word, offset, &imports)?;
        Some(Json::obj(vec![
            (
                "contents",
                Json::obj(vec![
                    ("kind", Json::str("markdown")),
                    ("value", Json::str(markdown)),
                ]),
            ),
            ("range", range_json(&text, start, end)),
        ]))
    }

    fn completion(&self, params: &Json) -> Json {
        let Some((_uri, text, offset)) = self.document_and_offset(params) else {
            return Json::Arr(Vec::new());
        };
        Json::obj(vec![
            ("isIncomplete", Json::Bool(false)),
            ("items", Json::Arr(completion_items(&text, offset))),
        ])
    }

    fn definition(&self, params: &Json) -> Option<Json> {
        let (uri, text, offset) = self.document_and_offset(params)?;
        let (prefix, word, _start, _end) = word_at(&text, offset)?;
        let imports = file_imports(&text);

        // std:: item: jump into the workspace's std/ copy if present.
        if let Some(module) = resolve_std_module(&prefix, &imports) {
            if let Some(root) = &self.root {
                let candidate = root.join("std").join(format!("{module}.nx"));
                if let Ok(source) = std::fs::read_to_string(&candidate) {
                    if let Some(symbol) = file_symbols(&source).into_iter().find(|s| s.name == word)
                    {
                        return Some(location_json(
                            &path_to_uri(&candidate),
                            &source,
                            symbol.name_span,
                        ));
                    }
                }
            }
            return None;
        }
        // Sibling module item: `helper::item` with helper.nx beside.
        if prefix.len() == 1 {
            if let Some(dir) =
                uri_to_path(&uri).and_then(|path| path.parent().map(Path::to_path_buf))
            {
                let candidate = dir.join(format!("{}.nx", prefix[0]));
                if let Ok(source) = std::fs::read_to_string(&candidate) {
                    if let Some(symbol) = file_symbols(&source).into_iter().find(|s| s.name == word)
                    {
                        return Some(location_json(
                            &path_to_uri(&candidate),
                            &source,
                            symbol.name_span,
                        ));
                    }
                }
            }
        }
        // Local item.
        if let Some(symbol) = file_symbols(&text).into_iter().find(|s| s.name == word) {
            return Some(location_json(&uri, &text, symbol.name_span));
        }
        // Local binding: nearest preceding one.
        let binding = local_bindings(&text)
            .into_iter()
            .rev()
            .find(|(name, span, _)| *name == word && (span.start as usize) <= offset);
        if let Some((_name, span, _detail)) = binding {
            return Some(location_json(&uri, &text, span));
        }
        None
    }

    fn document_symbols(&self, params: &Json) -> Json {
        let uri = params
            .get("textDocument")
            .and_then(|doc| doc.get("uri"))
            .and_then(Json::as_str)
            .unwrap_or("");
        let Some(text) = self.documents.get(uri) else {
            return Json::Arr(Vec::new());
        };
        let symbols = file_symbols(text)
            .into_iter()
            .filter(|symbol| symbol.kind != "method" && symbol.kind != "variant")
            .map(|symbol| {
                Json::obj(vec![
                    ("name", Json::str(symbol.name)),
                    ("detail", Json::str(symbol.kind)),
                    ("kind", Json::num(symbol.document_kind)),
                    ("range", span_range_json(text, symbol.item_span)),
                    ("selectionRange", span_range_json(text, symbol.name_span)),
                ])
            })
            .collect();
        Json::Arr(symbols)
    }
}

fn position_of(text: &str, position: &Json) -> usize {
    let line = position
        .get("line")
        .and_then(Json::as_i64)
        .unwrap_or(0)
        .max(0);
    let character = position
        .get("character")
        .and_then(Json::as_i64)
        .unwrap_or(0)
        .max(0);
    position_to_offset(
        text,
        u32::try_from(line).unwrap_or(u32::MAX),
        u32::try_from(character).unwrap_or(u32::MAX),
    )
}

fn publish_diagnostics(uri: &str, diagnostics: Vec<Json>) -> Json {
    Json::obj(vec![
        ("jsonrpc", Json::str("2.0")),
        ("method", Json::str("textDocument/publishDiagnostics")),
        (
            "params",
            Json::obj(vec![
                ("uri", Json::str(uri)),
                ("diagnostics", Json::Arr(diagnostics)),
            ]),
        ),
    ])
}

fn location_json(uri: &str, text: &str, span: Span) -> Json {
    Json::obj(vec![
        ("uri", Json::str(uri)),
        ("range", span_range_json(text, span)),
    ])
}

fn initialize_result() -> Json {
    Json::obj(vec![
        (
            "capabilities",
            Json::obj(vec![
                // 1 = full document sync.
                ("textDocumentSync", Json::num(1)),
                ("hoverProvider", Json::Bool(true)),
                (
                    "completionProvider",
                    Json::obj(vec![(
                        "triggerCharacters",
                        Json::Arr(vec![Json::str(":"), Json::str(".")]),
                    )]),
                ),
                ("definitionProvider", Json::Bool(true)),
                ("documentSymbolProvider", Json::Bool(true)),
            ]),
        ),
        (
            "serverInfo",
            Json::obj(vec![
                ("name", Json::str("nexac-lsp")),
                ("version", Json::str(VERSION)),
            ]),
        ),
    ])
}

fn hover_text(
    text: &str,
    prefix: &[String],
    word: &str,
    offset: usize,
    imports: &[(String, Vec<String>)],
) -> Option<String> {
    // `std::crypto::sha256` / `crypto::sha256` (imported or not).
    if let Some(module) = resolve_std_module(prefix, imports) {
        if let Some(symbol) = std_symbols(&module).into_iter().find(|s| s.name == word) {
            return Some(hover_markdown(
                &format!(
                    "std::{module}::{}",
                    symbol.detail.trim_start_matches("pub ")
                ),
                &symbol.docs,
            ));
        }
    }
    // The module segment itself: `std::crypto`, `use std::crypto`.
    if prefix == ["std"] && std_module_source(word).is_some() {
        let names: Vec<String> = std_symbols(word).into_iter().map(|s| s.name).collect();
        return Some(format!(
            "```nexa\nmodule std::{word}\n```\n\n{}",
            names.join(", ")
        ));
    }
    if word == "std" {
        let names: Vec<&str> = nexa_driver::stdlib_module_names();
        return Some(format!(
            "```nexa\nmodule std\n```\n\nStandard library modules: {}",
            names.join(", ")
        ));
    }
    // Imported item used bare: `use std::crypto::sha256;`
    for (alias, path) in imports {
        if alias == word && path.len() == 3 && path[0] == "std" {
            if let Some(symbol) = std_symbols(&path[1])
                .into_iter()
                .find(|s| s.name == path[2])
            {
                return Some(hover_markdown(
                    &format!(
                        "std::{}::{}",
                        path[1],
                        symbol.detail.trim_start_matches("pub ")
                    ),
                    &symbol.docs,
                ));
            }
        }
    }
    // Local item.
    if let Some(symbol) = file_symbols(text).into_iter().find(|s| s.name == word) {
        return Some(hover_markdown(&symbol.detail, &symbol.docs));
    }
    // Local binding.
    if let Some((_name, _span, detail)) = local_bindings(text)
        .into_iter()
        .rev()
        .find(|(name, span, _)| name == word && (span.start as usize) <= offset)
    {
        return Some(hover_markdown(&detail, ""));
    }
    if let Some((_name, docs)) = KEYWORDS.iter().find(|(name, _)| *name == word) {
        return Some(format!("```nexa\n{word}\n```\n\n{docs}"));
    }
    if let Some((_name, docs)) = BUILTIN_TYPES.iter().find(|(name, _)| *name == word) {
        return Some(format!("```nexa\n{word}\n```\n\n{docs}"));
    }
    None
}

fn completion_item(label: &str, kind: i64, detail: &str, docs: &str) -> Json {
    let mut pairs = vec![
        ("label", Json::str(label)),
        ("kind", Json::num(kind)),
        ("detail", Json::str(detail)),
    ];
    if !docs.is_empty() {
        pairs.push((
            "documentation",
            Json::obj(vec![
                ("kind", Json::str("markdown")),
                ("value", Json::str(docs)),
            ]),
        ));
    }
    Json::obj(pairs)
}

fn completion_items(text: &str, offset: usize) -> Vec<Json> {
    let before = &text[..offset.min(text.len())];
    let imports = file_imports(text);

    // After `path::` (possibly with a partial word typed): complete
    // the module's items, or std module names after `std::`.
    let trimmed = before.trim_end_matches(|c: char| c.is_ascii_alphanumeric() || c == '_');
    if let Some(path_text) = trimmed.strip_suffix("::") {
        let segments: Vec<String> = path_text
            .rsplit(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == ':'))
            .next()
            .unwrap_or("")
            .split("::")
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .collect();
        if segments == ["std"] {
            return nexa_driver::stdlib_module_names()
                .into_iter()
                .map(|name| {
                    completion_item(
                        name,
                        9,
                        &format!("module std::{name}"),
                        &format!("{} public items", std_symbols(name).len()),
                    )
                })
                .collect();
        }
        if let Some(module) = resolve_std_module(&segments, &imports) {
            return std_symbols(&module)
                .into_iter()
                .map(|symbol| {
                    completion_item(
                        &symbol.name,
                        symbol.completion_kind,
                        &symbol.detail,
                        &symbol.docs,
                    )
                })
                .collect();
        }
        // Sibling/other module: fall through to the general list.
    }

    let mut items = Vec::new();
    for (name, docs) in KEYWORDS {
        items.push(completion_item(name, 14, "keyword", docs));
    }
    for (name, docs) in BUILTIN_TYPES {
        items.push(completion_item(name, 7, "type", docs));
    }
    items.push(completion_item(
        "std",
        9,
        "module std",
        "The NEXA standard library.",
    ));
    for name in nexa_driver::stdlib_module_names() {
        items.push(completion_item(name, 9, &format!("module std::{name}"), ""));
    }
    for symbol in file_symbols(text) {
        items.push(completion_item(
            &symbol.name,
            symbol.completion_kind,
            &symbol.detail,
            &symbol.docs,
        ));
    }
    let mut seen = std::collections::HashSet::new();
    for (name, _span, detail) in local_bindings(text) {
        if seen.insert(name.clone()) {
            items.push(completion_item(&name, 6, &detail, ""));
        }
    }
    // Items of imported std modules, qualified by their alias.
    for (alias, path) in &imports {
        if path.len() == 2 && path[0] == "std" {
            for symbol in std_symbols(&path[1]) {
                items.push(completion_item(
                    &format!("{alias}::{}", symbol.name),
                    symbol.completion_kind,
                    &symbol.detail,
                    &symbol.docs,
                ));
            }
        }
    }
    items
}

// ---------------------------------------------------------------------
// file:// URIs
// ---------------------------------------------------------------------

fn uri_to_path(uri: &str) -> Option<PathBuf> {
    let rest = uri.strip_prefix("file://")?;
    // file:///path and file://localhost/path are local paths;
    // file://server/share is a UNC path, kept as //server/share.
    // (A host that merely starts with "localhost", like
    // file://localhostfoo/path, is a UNC host, not localhost.)
    if let Some(stripped) = rest.strip_prefix("localhost/") {
        return Some(PathBuf::from(percent_decode(&format!("/{stripped}"))));
    }
    if rest.starts_with('/') {
        return Some(PathBuf::from(percent_decode(rest)));
    }
    if rest.contains('/') {
        return Some(PathBuf::from(percent_decode(&format!("//{rest}"))));
    }
    None
}

fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).unwrap_or("");
            if let Ok(value) = u8::from_str_radix(hex, 16) {
                out.push(value);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn path_to_uri(path: &Path) -> String {
    let text = path.to_string_lossy();
    let mut out = String::from("file://");
    for byte in text.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'/' | b'-' | b'_' | b'.' | b'~' => {
                out.push(byte as char);
            }
            _ => {
                let _ = write!(out, "%{byte:02X}");
            }
        }
    }
    out
}

// ---------------------------------------------------------------------
// stdio transport
// ---------------------------------------------------------------------

/// Largest accepted message body. Full-document sync of a huge
/// file is the biggest legitimate message; anything beyond this is
/// a broken or hostile client, and trusting its `Content-Length`
/// would let it force a giant allocation.
const MAX_MESSAGE_BYTES: usize = 64 * 1024 * 1024;
/// Largest accepted header line, and most header lines per message.
const MAX_HEADER_LINE: u64 = 8192;
const MAX_HEADER_LINES: usize = 64;

/// Run the LSP server on stdin/stdout until `exit` (or EOF).
/// Returns the process exit code: 0 after a proper
/// `shutdown` + `exit`, 1 otherwise, per the LSP specification.
///
/// Malformed input never panics or hangs the server: a body that is
/// not valid JSON gets a JSON-RPC parse error (`-32700`, id null)
/// and serving continues; unusable framing (missing/oversized
/// `Content-Length`, oversized headers) ends the session with
/// exit code 1 because the stream can no longer be resynchronized.
#[must_use]
pub fn run_stdio() -> i32 {
    let stdin = std::io::stdin();
    let mut reader = stdin.lock();
    let stdout = std::io::stdout();
    let mut writer = stdout.lock();
    let mut server = Server::new();
    loop {
        let Some(body) = read_message(&mut reader) else {
            return server.exit_code.unwrap_or(1);
        };
        let outgoing = match std::str::from_utf8(&body).ok().and_then(JsonParser::parse) {
            Some(message) => server.handle(&message),
            None => vec![Json::obj(vec![
                ("jsonrpc", Json::str("2.0")),
                ("id", Json::Null),
                (
                    "error",
                    Json::obj(vec![
                        ("code", Json::num(-32700)),
                        ("message", Json::str("parse error: invalid JSON")),
                    ]),
                ),
            ])],
        };
        for message in outgoing {
            let text = message.to_json_string();
            let _ = write!(writer, "Content-Length: {}\r\n\r\n{}", text.len(), text);
            let _ = writer.flush();
        }
        if let Some(code) = server.exit_code {
            return code;
        }
    }
}

/// Read one framed message body, or `None` on EOF / unusable
/// framing. The body is returned as bytes so invalid UTF-8 is a
/// parse error for the caller, not a dead server.
fn read_message(reader: &mut impl BufRead) -> Option<Vec<u8>> {
    let mut content_length: Option<usize> = None;
    for _ in 0..MAX_HEADER_LINES {
        let mut line = String::new();
        // Cap the header line so a client that never sends a
        // newline cannot grow memory without bound.
        let read = reader
            .by_ref()
            .take(MAX_HEADER_LINE + 1)
            .read_line(&mut line)
            .ok()?;
        if read == 0 || line.len() as u64 > MAX_HEADER_LINE {
            return None;
        }
        let line = line.trim_end_matches(['\r', '\n']);
        if line.is_empty() {
            let length = content_length?;
            if length > MAX_MESSAGE_BYTES {
                return None;
            }
            let mut buffer = vec![0u8; length];
            reader.read_exact(&mut buffer).ok()?;
            return Some(buffer);
        }
        if let Some((name, value)) = line.split_once(':') {
            if name.trim().eq_ignore_ascii_case("content-length") {
                let value = value.trim();
                // Digits only: no sign, no whitespace inside.
                if value.is_empty() || !value.bytes().all(|b| b.is_ascii_digit()) {
                    return None;
                }
                let parsed: usize = value.parse().ok()?;
                if let Some(previous) = content_length {
                    if previous != parsed {
                        return None;
                    }
                }
                content_length = Some(parsed);
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn json_parser_rejects_malformed_numbers_and_nesting() {
        for bad in [
            "1e999",
            "+1",
            "01",
            ".5",
            "1.",
            "1e",
            "-",
            "[1,]",
            "{\"a\":1,}",
            "\"\\ud800\\u0041\"",
            "\"\\udc00\"",
            "\"raw\tcontrol\"",
        ] {
            assert!(JsonParser::parse(bad).is_none(), "{bad:?} must be rejected");
        }
        assert!(JsonParser::parse(&"[".repeat(10_000)).is_none());
        for good in [
            "0",
            "-0.5e+10",
            "\"\\ud83d\\ude00\"",
            "{\"a\":[1,true,null]}",
        ] {
            assert!(JsonParser::parse(good).is_some(), "{good:?} must parse");
        }
    }

    #[test]
    fn uri_to_path_localhost_and_unc() {
        assert_eq!(
            uri_to_path("file:///tmp/a%20b/main.nx"),
            Some(PathBuf::from("/tmp/a b/main.nx"))
        );
        assert_eq!(
            uri_to_path("file://localhost/tmp/main.nx"),
            Some(PathBuf::from("/tmp/main.nx"))
        );
        // A host merely starting with "localhost" is not localhost.
        assert_eq!(
            uri_to_path("file://localhostfoo/share/main.nx"),
            Some(PathBuf::from("//localhostfoo/share/main.nx"))
        );
        assert_eq!(uri_to_path("untitled:Untitled-1"), None);
    }

    #[test]
    fn offset_to_position_clamps_mid_char_and_past_end() {
        let text = "a😀b\ncd";
        // Byte offset inside the emoji clamps to its start.
        assert_eq!(offset_to_position(text, 2), (0, 1));
        assert_eq!(offset_to_position(text, 10_000), (1, 2));
    }
}
