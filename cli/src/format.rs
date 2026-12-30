//! The NEXA source formatter (`nexac fmt`).
//!
//! The formatter parses a file with `nexa-parser` and pretty-prints
//! the AST: 4-space indentation, one statement per line, normalized
//! operator spacing, blank lines between items (consecutive `use` /
//! `const` items stay grouped), and a single trailing newline. It
//! does not wrap long lines.
//!
//! Comments survive. The lexer discards them, so the formatter scans
//! the source itself (skipping string/char literals) and re-emits
//! each comment, in source order, on its own line directly above the
//! next item, statement, field, variant or match arm that follows it.
//! Consequences, documented honestly:
//!
//! * A trailing comment (`let x = 1; // note`) moves to its own line
//!   above the following statement.
//! * A comment inside an expression (between call arguments, say)
//!   moves above the following statement.
//! * Block-comment interior indentation is normalized to the current
//!   indent; the text itself is preserved.
//!
//! Formatting is idempotent and parse-preserving: formatted output
//! parses to the same program and formatting it again changes
//! nothing. Both properties are tested over `examples/` and `std/`.
//! Files with parse errors are refused, never rewritten.

use nexa_parser::ast::{
    AssignOp, AttrArg, Attribute, BinaryOp, Block, ClosureBody, ConstDecl, EnumDecl, Expr,
    ExprKind, ExternFn, Field, FnDecl, FnSignature, GenericKind, GenericParam, Ident, ImplDecl,
    InterpPart, Item, ItemKind, MatchArm, MatchBody, Param, Path, Pattern, PatternKind, Program,
    ResourceDecl, Stmt, StmtKind, StructDecl, TraitDecl, Type, TypeKind, UnaryOp, UseDecl, Variant,
    VariantKind,
};
use nexa_source::{Diagnostic, SourceFile};

/// Format one source file.
///
/// # Errors
/// Returns the parse diagnostics when the source does not parse;
/// nothing is formatted in that case.
pub fn format_source(name: &str, text: &str) -> Result<String, Vec<Diagnostic>> {
    let file = SourceFile::new(name, text);
    let parsed = nexa_parser::parse(&file);
    if parsed.has_errors() {
        return Err(parsed.diagnostics);
    }
    let mut printer = Printer::new(scan_comments(text), &file);
    printer.program(&parsed.program);
    Ok(printer.out)
}

/// One-line signature of a top-level item, for `nexac doc`.
/// Functions render without their body; structs/enums render in full.
#[must_use]
pub fn item_signature(item: &Item) -> String {
    let file = SourceFile::new("", "");
    let mut printer = Printer::new(Vec::new(), &file);
    printer.item_signature(item);
    printer.out.trim_end().to_owned()
}

/// Signature of a trait method (`fn name(params) -> Type;`).
#[must_use]
pub fn fn_signature_text(sig: &FnSignature) -> String {
    let file = SourceFile::new("", "");
    let mut printer = Printer::new(Vec::new(), &file);
    printer.fn_signature(sig);
    printer.out.trim_end().to_owned()
}

/// Signature of an inherent/trait method implementation, no body.
#[must_use]
pub fn method_signature_text(decl: &FnDecl) -> String {
    let file = SourceFile::new("", "");
    let mut printer = Printer::new(Vec::new(), &file);
    printer.fn_head(decl);
    printer.write(";");
    printer.out.trim_end().to_owned()
}

// ---------------------------------------------------------------------
// Comment scanning
// ---------------------------------------------------------------------

#[derive(Clone, Debug)]
struct Comment {
    /// Byte offset of the comment start in the source.
    start: u32,
    /// Byte offset just past the comment end.
    end: u32,
    /// Full comment text (`//...` or `/*...*/`), trailing space trimmed.
    text: String,
}

/// Find every comment in `text`, skipping string and char literals so
/// `"// not a comment"` is not mistaken for one. The source is known
/// to parse, so literals are well-formed.
#[derive(Clone, Copy)]
enum ScanFrame {
    /// Inside `f"...` literal text.
    FormatText,
    /// Inside a `{...}` interpolation, with nested-brace depth.
    FormatExpr(usize),
}

/// One step inside f-string literal text; returns the next index.
fn scan_format_text(bytes: &[u8], mut i: usize, frames: &mut Vec<ScanFrame>) -> usize {
    match bytes[i] {
        b'\\' => i += 2,
        b'"' => {
            frames.pop();
            i += 1;
        }
        b'{' if bytes.get(i + 1) == Some(&b'{') => i += 2,
        b'}' if bytes.get(i + 1) == Some(&b'}') => i += 2,
        b'{' => {
            frames.push(ScanFrame::FormatExpr(0));
            i += 1;
        }
        _ => i += 1,
    }
    i
}

fn scan_comments(text: &str) -> Vec<Comment> {
    let bytes = text.as_bytes();
    let mut comments = Vec::new();
    let mut frames: Vec<ScanFrame> = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        if matches!(frames.last(), Some(ScanFrame::FormatText)) {
            i = scan_format_text(bytes, i, &mut frames);
            continue;
        }
        // `f"` starts an interpolated string when `f` is not part of
        // a longer identifier.
        if bytes[i] == b'f'
            && bytes.get(i + 1) == Some(&b'"')
            && (i == 0 || !(bytes[i - 1].is_ascii_alphanumeric() || bytes[i - 1] == b'_'))
        {
            frames.push(ScanFrame::FormatText);
            i += 2;
            continue;
        }
        if matches!(frames.last(), Some(ScanFrame::FormatExpr(0))) && bytes[i] == b'}' {
            frames.pop();
            i += 1;
            continue;
        }
        match bytes[i] {
            b'"' => {
                i += 1;
                while i < bytes.len() && bytes[i] != b'"' {
                    if bytes[i] == b'\\' {
                        i += 1;
                    }
                    i += 1;
                }
                i += 1;
            }
            b'\'' => {
                // Char literal ('a', '\n') vs lifetime ('a,). Only skip
                // when it really is a char literal.
                if let Some(len) = char_literal_len(&text[i..]) {
                    i += len;
                } else {
                    i += 1;
                }
            }
            b'/' if bytes.get(i + 1) == Some(&b'/') => {
                let start = i;
                while i < bytes.len() && bytes[i] != b'\n' {
                    i += 1;
                }
                comments.push(Comment {
                    start: u32::try_from(start).unwrap_or(u32::MAX),
                    end: u32::try_from(i).unwrap_or(u32::MAX),
                    text: text[start..i].trim_end().to_owned(),
                });
            }
            b'/' if bytes.get(i + 1) == Some(&b'*') => {
                let start = i;
                let mut depth = 0_usize;
                while i < bytes.len() {
                    if bytes[i] == b'/' && bytes.get(i + 1) == Some(&b'*') {
                        depth += 1;
                        i += 2;
                    } else if bytes[i] == b'*' && bytes.get(i + 1) == Some(&b'/') {
                        depth -= 1;
                        i += 2;
                        if depth == 0 {
                            break;
                        }
                    } else {
                        i += 1;
                    }
                }
                comments.push(Comment {
                    start: u32::try_from(start).unwrap_or(u32::MAX),
                    end: u32::try_from(i).unwrap_or(u32::MAX),
                    text: text[start..i].trim_end().to_owned(),
                });
            }
            b'{' => {
                if let Some(ScanFrame::FormatExpr(depth)) = frames.last_mut() {
                    *depth += 1;
                }
                i += 1;
            }
            b'}' => {
                if let Some(ScanFrame::FormatExpr(depth)) = frames.last_mut() {
                    *depth = depth.saturating_sub(1);
                }
                i += 1;
            }
            _ => i += 1,
        }
    }
    comments
}

/// Length of the char literal at the start of `text`, if there is one.
fn char_literal_len(text: &str) -> Option<usize> {
    let mut chars = text.char_indices();
    if chars.next()?.1 != '\'' {
        return None;
    }
    let (_, first) = chars.next()?;
    if first == '\\' {
        // Escape: consume the escaped char (or \u{...}) then the quote.
        let (_, esc) = chars.next()?;
        if esc == 'u' {
            for (_, c) in chars.by_ref() {
                if c == '}' {
                    break;
                }
            }
        }
    } else if first == '\'' {
        return None;
    }
    let (end, closing) = chars.next()?;
    if closing == '\'' {
        Some(end + 1)
    } else {
        None
    }
}

// ---------------------------------------------------------------------
// Printer
// ---------------------------------------------------------------------

struct Printer<'a> {
    out: String,
    comments: Vec<Comment>,
    next_comment: usize,
    file: &'a SourceFile,
}

impl<'a> Printer<'a> {
    fn new(comments: Vec<Comment>, file: &'a SourceFile) -> Self {
        Self {
            out: String::new(),
            comments,
            next_comment: 0,
            file,
        }
    }

    fn write(&mut self, text: &str) {
        self.out.push_str(text);
    }

    fn indent(&mut self, level: usize) {
        for _ in 0..level {
            self.out.push_str("    ");
        }
    }

    fn newline(&mut self) {
        self.out.push('\n');
    }

    /// Exactly one blank line (no-op at the start of output).
    fn blank_line(&mut self) {
        if !self.out.is_empty() && !self.out.ends_with("\n\n") {
            self.out.push('\n');
        }
    }

    fn line_of(&self, offset: u32) -> u32 {
        self.file.line_col(offset).0
    }

    /// Emit every pending comment that starts before `offset`, each on
    /// its own line at `level`. Returns how many were emitted.
    fn flush_comments_before(&mut self, offset: u32, level: usize) -> usize {
        let mut emitted = 0;
        let mut previous_end_line: Option<u32> = None;
        while self.next_comment < self.comments.len()
            && self.comments[self.next_comment].start < offset
        {
            let comment = self.comments[self.next_comment].clone();
            self.next_comment += 1;
            emitted += 1;
            // Preserve one blank line between comment groups.
            if let Some(previous) = previous_end_line {
                if self.line_of(comment.start) > previous + 1 {
                    self.blank_line();
                }
            }
            for line in comment.text.lines() {
                self.indent(level);
                self.write(line.trim());
                self.newline();
            }
            previous_end_line = Some(self.line_of(comment.end.saturating_sub(1)));
        }
        // Preserve one blank line between a comment group and the
        // item/statement it precedes (file-header comments stay
        // separated from the first item).
        if let Some(previous) = previous_end_line {
            if offset != u32::MAX && self.line_of(offset) > previous + 1 {
                self.blank_line();
            }
        }
        emitted
    }

    fn next_comment_start(&self) -> Option<u32> {
        self.comments.get(self.next_comment).map(|c| c.start)
    }

    // -- program and items ------------------------------------------------

    fn program(&mut self, program: &Program) {
        self.flush_comments_before(program.module.span.start, 0);
        self.write(&format!("module {};\n", program.module.name));
        let mut previous: Option<&Item> = None;
        for item in &program.items {
            let grouped = match (previous, item) {
                (Some(prev), _) => {
                    matches!(prev.kind, ItemKind::Use(_)) && matches!(item.kind, ItemKind::Use(_))
                        || matches!(prev.kind, ItemKind::Const(_))
                            && matches!(item.kind, ItemKind::Const(_))
                }
                (None, _) => false,
            };
            if !grouped {
                self.blank_line();
            }
            self.flush_comments_before(item.span.start, 0);
            self.item(item, 0);
            previous = Some(item);
        }
        if self.next_comment < self.comments.len() {
            self.blank_line();
            self.flush_comments_before(u32::MAX, 0);
        }
    }

    fn attributes(&mut self, attributes: &[Attribute], level: usize) {
        for attr in attributes {
            self.indent(level);
            self.attribute(attr);
            self.newline();
        }
    }

    fn attribute(&mut self, attr: &Attribute) {
        self.write(&format!("#[{}", attr.name.name));
        if !attr.args.is_empty() {
            let args: Vec<String> = attr
                .args
                .iter()
                .map(|arg| match arg {
                    AttrArg::Ident(id) => id.name.clone(),
                    AttrArg::KeyValue { key, value, .. } => {
                        format!("{} = {}", key.name, quote_string(value))
                    }
                    AttrArg::Str(value, _) => quote_string(value),
                })
                .collect();
            self.write(&format!("({})", args.join(", ")));
        }
        self.write("]");
    }

    fn item(&mut self, item: &Item, level: usize) {
        self.attributes(&item.attributes, level);
        self.indent(level);
        if item.public {
            self.write("pub ");
        }
        match &item.kind {
            ItemKind::Fn(decl) => {
                self.fn_head(decl);
                self.write(" ");
                self.block(&decl.body, level);
                self.newline();
            }
            ItemKind::Struct(decl) => self.struct_decl(decl, level),
            ItemKind::Enum(decl) => self.enum_decl(decl, level),
            ItemKind::Trait(decl) => self.trait_decl(decl, level),
            ItemKind::Impl(decl) => self.impl_decl(decl, level),
            ItemKind::Const(decl) => {
                self.const_decl(decl, level);
                self.newline();
            }
            ItemKind::Use(decl) => {
                self.use_decl(decl);
                self.newline();
            }
            ItemKind::Resource(decl) => self.resource_decl(decl, level),
            ItemKind::ExternBlock(block) => {
                self.write(&format!("extern {} {{\n", quote_string(&block.abi)));
                // Opaque types and functions are stored separately;
                // print them merged in source order.
                let mut entries: Vec<(u32, ExternEntry<'_>)> = Vec::new();
                for name in &block.opaque_types {
                    entries.push((name.span.start, ExternEntry::Opaque(name)));
                }
                for func in &block.functions {
                    entries.push((func.span.start, ExternEntry::Fn(func)));
                }
                entries.sort_by_key(|(start, _)| *start);
                for (_, entry) in entries {
                    match entry {
                        ExternEntry::Opaque(name) => {
                            self.flush_comments_before(name.span.start, level + 1);
                            self.indent(level + 1);
                            self.write(&format!("struct {};\n", name.name));
                        }
                        ExternEntry::Fn(func) => {
                            self.flush_comments_before(func.span.start, level + 1);
                            self.attributes(&func.attributes, level + 1);
                            self.indent(level + 1);
                            self.extern_fn(func);
                            self.newline();
                        }
                    }
                }
                self.flush_comments_before(item.span.end, level + 1);
                self.indent(level);
                self.write("}\n");
            }
        }
    }

    /// Item rendering for documentation: no function bodies.
    fn item_signature(&mut self, item: &Item) {
        match &item.kind {
            ItemKind::Fn(decl) => {
                self.attributes(&item.attributes, 0);
                if item.public {
                    self.write("pub ");
                }
                self.fn_head(decl);
                self.write(";\n");
            }
            ItemKind::Impl(decl) => {
                self.write("impl");
                self.generics(&decl.generics);
                self.write(" ");
                if let Some(trait_path) = &decl.trait_path {
                    self.path(trait_path);
                    self.write(" for ");
                }
                self.ty(&decl.self_type);
                self.write("\n");
            }
            // Structs, enums, traits, consts, uses, resources and
            // extern blocks are their own signature.
            _ => self.item(item, 0),
        }
    }

    fn generics(&mut self, generics: &[GenericParam]) {
        if generics.is_empty() {
            return;
        }
        let parts: Vec<String> = generics
            .iter()
            .map(|param| match &param.kind {
                GenericKind::Lifetime(name) => format!("'{name}"),
                GenericKind::Type { name, bounds } => {
                    if bounds.is_empty() {
                        name.name.clone()
                    } else {
                        let bounds: Vec<String> = bounds
                            .iter()
                            .map(|b| {
                                b.segments
                                    .iter()
                                    .map(|s| s.name.as_str())
                                    .collect::<Vec<_>>()
                                    .join("::")
                            })
                            .collect();
                        format!("{}: {}", name.name, bounds.join(" + "))
                    }
                }
            })
            .collect();
        self.write(&format!("<{}>", parts.join(", ")));
    }

    fn params(&mut self, params: &[Param]) {
        self.write("(");
        for (i, param) in params.iter().enumerate() {
            if i > 0 {
                self.write(", ");
            }
            for attr in &param.attributes {
                self.attribute(attr);
                self.write(" ");
            }
            if param.mutable {
                self.write("var ");
            }
            self.write(&format!("{}: ", param.name.name));
            self.ty(&param.ty);
        }
        self.write(")");
    }

    fn return_type(&mut self, return_type: Option<&Type>) {
        if let Some(ty) = return_type {
            self.write(" -> ");
            self.ty(ty);
        }
    }

    fn fn_head(&mut self, decl: &FnDecl) {
        if decl.is_async {
            self.write("async ");
        }
        if decl.is_task {
            self.write("task ");
        }
        self.write(&format!("fn {}", decl.name.name));
        self.generics(&decl.generics);
        self.params(&decl.params);
        self.return_type(decl.return_type.as_ref());
    }

    fn fn_signature(&mut self, sig: &FnSignature) {
        self.write(&format!("fn {}", sig.name.name));
        self.params(&sig.params);
        self.return_type(sig.return_type.as_ref());
        self.write(";\n");
    }

    fn extern_fn(&mut self, func: &ExternFn) {
        self.write(&format!("fn {}", func.name.name));
        self.params(&func.params);
        self.return_type(func.return_type.as_ref());
        self.write(";");
    }

    fn fields(&mut self, fields: &[Field], level: usize) {
        for field in fields {
            self.flush_comments_before(field.span.start, level);
            self.indent(level);
            if field.public {
                self.write("pub ");
            }
            self.write(&format!("{}: ", field.name.name));
            self.ty(&field.ty);
            self.write(",\n");
        }
    }

    fn struct_decl(&mut self, decl: &StructDecl, level: usize) {
        self.write(&format!("struct {}", decl.name.name));
        self.generics(&decl.generics);
        if decl.fields.is_empty() {
            self.write(" {}\n");
            return;
        }
        self.write(" {\n");
        self.fields(&decl.fields, level + 1);
        self.indent(level);
        self.write("}\n");
    }

    fn enum_decl(&mut self, decl: &EnumDecl, level: usize) {
        self.write(&format!("enum {}", decl.name.name));
        self.generics(&decl.generics);
        if decl.variants.is_empty() {
            self.write(" {}\n");
            return;
        }
        self.write(" {\n");
        for variant in &decl.variants {
            self.flush_comments_before(variant.span.start, level + 1);
            self.variant(variant, level + 1);
        }
        self.indent(level);
        self.write("}\n");
    }

    fn variant(&mut self, variant: &Variant, level: usize) {
        self.indent(level);
        self.write(&variant.name.name);
        match &variant.kind {
            VariantKind::Unit => {}
            VariantKind::Tuple(types) => {
                self.write("(");
                for (i, ty) in types.iter().enumerate() {
                    if i > 0 {
                        self.write(", ");
                    }
                    self.ty(ty);
                }
                self.write(")");
            }
            VariantKind::Struct(fields) => {
                if fields.is_empty() {
                    self.write(" {}");
                } else {
                    self.write(" {\n");
                    self.fields(fields, level + 1);
                    self.indent(level);
                    self.write("}");
                }
            }
        }
        self.write(",\n");
    }

    fn trait_decl(&mut self, decl: &TraitDecl, level: usize) {
        self.write(&format!("trait {}", decl.name.name));
        self.generics(&decl.generics);
        if decl.methods.is_empty() {
            self.write(" {}\n");
            return;
        }
        self.write(" {\n");
        for method in &decl.methods {
            self.flush_comments_before(method.span.start, level + 1);
            self.indent(level + 1);
            self.fn_signature(method);
        }
        self.indent(level);
        self.write("}\n");
    }

    fn impl_decl(&mut self, decl: &ImplDecl, level: usize) {
        self.write("impl");
        self.generics(&decl.generics);
        self.write(" ");
        if let Some(trait_path) = &decl.trait_path {
            self.path(trait_path);
            self.write(" for ");
        }
        self.ty(&decl.self_type);
        if decl.methods.is_empty() {
            self.write(" {}\n");
            return;
        }
        self.write(" {\n");
        for (i, method) in decl.methods.iter().enumerate() {
            if i > 0 {
                self.blank_line();
            }
            // Method spans are not stored on FnDecl; the name span is
            // the earliest point comments can attach to.
            self.flush_comments_before(method.name.span.start, level + 1);
            self.indent(level + 1);
            self.fn_head(method);
            self.write(" ");
            self.block(&method.body, level + 1);
            self.newline();
        }
        self.indent(level);
        self.write("}\n");
    }

    fn const_decl(&mut self, decl: &ConstDecl, level: usize) {
        self.write(&format!("const {}: ", decl.name.name));
        self.ty(&decl.ty);
        self.write(" = ");
        self.expr(&decl.value, level, 0);
        self.write(";");
    }

    fn use_decl(&mut self, decl: &UseDecl) {
        self.write("use ");
        self.path(&decl.path);
        if let Some(alias) = &decl.alias {
            self.write(&format!(" as {}", alias.name));
        }
        self.write(";");
    }

    fn resource_decl(&mut self, decl: &ResourceDecl, level: usize) {
        self.write(&format!("resource {} {{\n", decl.name.name));
        for entry in &decl.entries {
            self.flush_comments_before(entry.span.start, level + 1);
            self.indent(level + 1);
            self.write(&format!(
                "{}: {} {};\n",
                entry.key.name, entry.value, entry.unit.name
            ));
        }
        self.indent(level);
        self.write("}\n");
    }

    fn path(&mut self, path: &Path) {
        let text = path
            .segments
            .iter()
            .map(|s| s.name.as_str())
            .collect::<Vec<_>>()
            .join("::");
        self.write(&text);
    }

    // -- types --------------------------------------------------------------

    fn ty(&mut self, ty: &Type) {
        match &ty.kind {
            TypeKind::Named { path, args } => {
                self.path(path);
                if !args.is_empty() {
                    self.write("<");
                    for (i, arg) in args.iter().enumerate() {
                        if i > 0 {
                            self.write(", ");
                        }
                        self.ty(arg);
                    }
                    self.write(">");
                }
            }
            TypeKind::Reference {
                lifetime,
                mutable,
                inner,
            } => {
                self.write("&");
                if let Some(lifetime) = lifetime {
                    self.write(&format!("'{lifetime} "));
                }
                if *mutable {
                    self.write("mut ");
                }
                self.ty(inner);
            }
            TypeKind::Array { element, len } => {
                self.write("[");
                self.ty(element);
                self.write(&format!("; {len}]"));
            }
            TypeKind::Tuple(elems) => {
                self.write("(");
                for (i, elem) in elems.iter().enumerate() {
                    if i > 0 {
                        self.write(", ");
                    }
                    self.ty(elem);
                }
                self.write(")");
            }
            TypeKind::Unit => self.write("Unit"),
            TypeKind::Pointer { mutable, inner } => {
                self.write(if *mutable { "*mut " } else { "*const " });
                self.ty(inner);
            }
            TypeKind::FnPointer {
                extern_c,
                params,
                ret,
            } => {
                if *extern_c {
                    self.write("extern \"C\" ");
                }
                self.write("fn(");
                for (i, param) in params.iter().enumerate() {
                    if i > 0 {
                        self.write(", ");
                    }
                    self.ty(param);
                }
                self.write(")");
                if !matches!(ret.kind, TypeKind::Unit) {
                    self.write(" -> ");
                    self.ty(ret);
                }
            }
            TypeKind::Dyn { trait_path } => {
                self.write("dyn ");
                self.path(trait_path);
            }
        }
    }

    // -- blocks and statements ----------------------------------------------

    fn block(&mut self, block: &Block, level: usize) {
        if block.statements.is_empty() && block.tail.is_none() {
            // Comments inside an empty block still have to go somewhere.
            let pending = self
                .next_comment_start()
                .is_some_and(|start| start < block.span.end);
            if !pending {
                self.write("{}");
                return;
            }
            self.write("{\n");
            self.flush_comments_before(block.span.end, level + 1);
            self.indent(level);
            self.write("}");
            return;
        }
        // A block holding only a simple tail expression stays inline:
        // `unsafe { abs(-42) }`, `match` arm bodies, `{ x + 1 }`.
        if block.statements.is_empty() {
            if let Some(tail) = &block.tail {
                let pending_comment = self
                    .next_comment_start()
                    .is_some_and(|start| start < block.span.end);
                if !pending_comment && !is_block_like(tail) {
                    self.write("{ ");
                    self.expr(tail, level, 0);
                    self.write(" }");
                    return;
                }
            }
        }
        self.write("{\n");
        let mut previous_end_line: Option<u32> = None;
        for stmt in &block.statements {
            self.statement_gap(previous_end_line, stmt.span.start, level + 1);
            self.indent(level + 1);
            self.statement(stmt, level + 1);
            self.newline();
            previous_end_line = Some(self.line_of(stmt.span.end));
        }
        if let Some(tail) = &block.tail {
            self.statement_gap(previous_end_line, tail.span.start, level + 1);
            self.indent(level + 1);
            self.expr(tail, level + 1, 0);
            self.newline();
        }
        self.flush_comments_before(block.span.end, level + 1);
        self.indent(level);
        self.write("}");
    }

    /// Preserve one blank line between statements when the source had
    /// at least one (comments in between count from the first one).
    fn statement_gap(&mut self, previous_end_line: Option<u32>, next_start: u32, level: usize) {
        if let Some(previous) = previous_end_line {
            let anchor = self
                .next_comment_start()
                .filter(|start| *start < next_start)
                .unwrap_or(next_start);
            if self.line_of(anchor) > previous + 1 {
                self.blank_line();
            }
        }
        self.flush_comments_before(next_start, level);
    }

    fn statement(&mut self, stmt: &Stmt, level: usize) {
        match &stmt.kind {
            StmtKind::Let {
                mutable,
                name,
                ty,
                value,
            } => {
                self.write(if *mutable { "var " } else { "let " });
                self.write(&name.name);
                if let Some(ty) = ty {
                    self.write(": ");
                    self.ty(ty);
                }
                self.write(" = ");
                self.expr(value, level, 0);
                self.write(";");
            }
            StmtKind::Return(value) => {
                self.write("return");
                if let Some(value) = value {
                    self.write(" ");
                    self.expr(value, level, 0);
                }
                self.write(";");
            }
            StmtKind::Break => self.write("break;"),
            StmtKind::Continue => self.write("continue;"),
            StmtKind::Expr(expr) => {
                self.expr(expr, level, 0);
                if !is_block_like(expr) {
                    self.write(";");
                }
            }
        }
    }

    // -- expressions ----------------------------------------------------------

    fn expr(&mut self, expr: &Expr, level: usize, min_prec: u8) {
        let prec = expr_prec(expr);
        let parenthesize = prec < min_prec;
        if parenthesize {
            self.write("(");
        }
        self.expr_inner(expr, level);
        if parenthesize {
            self.write(")");
        }
    }

    /// Expression in a head position (`if`/`while`/`for`/`match`),
    /// where an exposed struct literal would swallow the body block
    /// on reparse and must be parenthesized.
    fn head_expr(&mut self, expr: &Expr, level: usize) {
        if exposes_struct_literal(expr) {
            self.write("(");
            self.expr(expr, level, 0);
            self.write(")");
        } else {
            self.expr(expr, level, 0);
        }
    }

    #[allow(clippy::too_many_lines)]
    fn expr_inner(&mut self, expr: &Expr, level: usize) {
        match &expr.kind {
            ExprKind::IntLiteral(text) | ExprKind::FloatLiteral(text) => self.write(text),
            ExprKind::StringLiteral(value) => self.write(&quote_string(value)),
            ExprKind::InterpolatedString(parts) => {
                self.write("f\"");
                for part in parts {
                    match part {
                        InterpPart::Text(text) => self.write(&escape_format_text(text)),
                        InterpPart::Expr(embedded) => {
                            self.write("{");
                            self.expr(embedded, level, 0);
                            self.write("}");
                        }
                    }
                }
                self.write("\"");
            }
            ExprKind::CharLiteral(c) => self.write(&quote_char(*c)),
            ExprKind::BoolLiteral(value) => self.write(if *value { "true" } else { "false" }),
            ExprKind::UnitLiteral => self.write("()"),
            ExprKind::Path(path) => self.path(path),
            ExprKind::Array(elems) => {
                self.write("[");
                for (i, elem) in elems.iter().enumerate() {
                    if i > 0 {
                        self.write(", ");
                    }
                    self.expr(elem, level, 0);
                }
                self.write("]");
            }
            ExprKind::Tuple(elems) => {
                self.write("(");
                for (i, elem) in elems.iter().enumerate() {
                    if i > 0 {
                        self.write(", ");
                    }
                    self.expr(elem, level, 0);
                }
                if elems.len() == 1 {
                    self.write(",");
                }
                self.write(")");
            }
            ExprKind::StructLiteral { path, fields } => {
                self.path(path);
                if fields.is_empty() {
                    self.write(" {}");
                } else {
                    self.write(" { ");
                    for (i, (name, value)) in fields.iter().enumerate() {
                        if i > 0 {
                            self.write(", ");
                        }
                        self.write(&format!("{}: ", name.name));
                        self.expr(value, level, 0);
                    }
                    self.write(" }");
                }
            }
            ExprKind::Call { callee, args } => {
                self.expr(callee, level, 13);
                self.write("(");
                for (i, arg) in args.iter().enumerate() {
                    if i > 0 {
                        self.write(", ");
                    }
                    self.expr(arg, level, 0);
                }
                self.write(")");
            }
            ExprKind::Index { base, index } => {
                self.expr(base, level, 13);
                self.write("[");
                self.expr(index, level, 0);
                self.write("]");
            }
            ExprKind::Field { base, name } => {
                self.expr(base, level, 13);
                self.write(&format!(".{}", name.name));
            }
            ExprKind::Try(inner) => {
                self.expr(inner, level, 13);
                self.write("?");
            }
            ExprKind::Unary { op, operand } => {
                let text = match op {
                    UnaryOp::Neg => "-",
                    UnaryOp::Not => "!",
                    UnaryOp::BitNot => "~",
                    UnaryOp::Borrow => "&",
                    UnaryOp::BorrowMut => "&mut ",
                    UnaryOp::Deref => "*",
                };
                self.write(text);
                self.expr(operand, level, 12);
            }
            ExprKind::Binary { op, lhs, rhs } => {
                let prec = binary_prec(*op);
                self.expr(lhs, level, prec);
                if matches!(op, BinaryOp::Range) {
                    self.write("..");
                } else if matches!(op, BinaryOp::RangeInclusive) {
                    self.write("..=");
                } else {
                    self.write(&format!(" {} ", binary_text(*op)));
                }
                self.expr(rhs, level, prec + 1);
            }
            ExprKind::Assign { op, target, value } => {
                self.expr(target, level, 12);
                let text = match op {
                    AssignOp::Assign => "=",
                    AssignOp::AddAssign => "+=",
                    AssignOp::SubAssign => "-=",
                    AssignOp::MulAssign => "*=",
                    AssignOp::DivAssign => "/=",
                    AssignOp::RemAssign => "%=",
                };
                self.write(&format!(" {text} "));
                self.expr(value, level, 1);
            }
            ExprKind::If {
                condition,
                then_block,
                else_block,
            } => {
                self.write("if ");
                self.head_expr(condition, level);
                self.write(" ");
                self.block(then_block, level);
                if let Some(else_block) = else_block {
                    self.write(" else ");
                    match &else_block.kind {
                        ExprKind::Block(block) => self.block(block, level),
                        _ => self.expr(else_block, level, 0),
                    }
                }
            }
            ExprKind::While { condition, body } => {
                self.write("while ");
                self.head_expr(condition, level);
                self.write(" ");
                self.block(body, level);
            }
            ExprKind::For {
                name,
                iterable,
                body,
            } => {
                self.write(&format!("for {} in ", name.name));
                self.head_expr(iterable, level);
                self.write(" ");
                self.block(body, level);
            }
            ExprKind::Loop(body) => {
                self.write("loop ");
                self.block(body, level);
            }
            ExprKind::Match { scrutinee, arms } => {
                self.write("match ");
                self.head_expr(scrutinee, level);
                self.write(" {\n");
                for arm in arms {
                    self.flush_comments_before(arm.span.start, level + 1);
                    self.match_arm(arm, level + 1);
                }
                self.flush_comments_before(expr.span.end, level + 1);
                self.indent(level);
                self.write("}");
            }
            ExprKind::Block(block) => self.block(block, level),
            ExprKind::Unsafe(block) => {
                self.write("unsafe ");
                self.block(block, level);
            }
            ExprKind::Spawn(inner) => {
                self.write("spawn ");
                self.expr(inner, level, 12);
            }
            ExprKind::Await(inner) => {
                self.write("await ");
                self.expr(inner, level, 12);
            }
            ExprKind::Lazy(inner) => {
                self.write("lazy ");
                self.expr(inner, level, 12);
            }
            ExprKind::Cast { value, ty } => {
                self.expr(value, level, 12);
                self.write(" as ");
                self.ty(ty);
            }
            ExprKind::Closure(closure) => {
                self.write("|");
                for (i, param) in closure.params.iter().enumerate() {
                    if i > 0 {
                        self.write(", ");
                    }
                    if param.mutable {
                        self.write("var ");
                    }
                    self.write(&param.name.name);
                    if let Some(ty) = &param.ty {
                        self.write(": ");
                        self.ty(ty);
                    }
                }
                self.write("|");
                if let Some(return_type) = &closure.return_type {
                    self.write(" -> ");
                    self.ty(return_type);
                }
                self.write(" ");
                match &closure.body {
                    ClosureBody::Expr(body) => self.expr(body, level, 0),
                    ClosureBody::Block(block) => self.block(block, level),
                }
            }
        }
    }

    fn match_arm(&mut self, arm: &MatchArm, level: usize) {
        self.indent(level);
        self.pattern(&arm.pattern);
        if let Some(guard) = &arm.guard {
            self.write(" if ");
            self.expr(guard, level, 0);
        }
        self.write(" => ");
        match &arm.body {
            MatchBody::Expr(expr) => {
                self.expr(expr, level, 0);
                self.write(",\n");
            }
            MatchBody::Block(block) => {
                self.block(block, level);
                self.newline();
            }
        }
    }

    fn pattern(&mut self, pattern: &Pattern) {
        match &pattern.kind {
            PatternKind::Wildcard => self.write("_"),
            PatternKind::Name(name) => self.write(&name.name),
            PatternKind::Tuple { path, fields } => {
                self.path(path);
                if !fields.is_empty() {
                    self.write("(");
                    for (i, field) in fields.iter().enumerate() {
                        if i > 0 {
                            self.write(", ");
                        }
                        self.pattern(field);
                    }
                    self.write(")");
                }
            }
            PatternKind::Struct { path, fields, rest } => {
                self.path(path);
                self.write(" { ");
                for (i, field) in fields.iter().enumerate() {
                    if i > 0 {
                        self.write(", ");
                    }
                    self.write(&field.name.name);
                    // Shorthand `field` is a Name pattern of the
                    // same name; anything else prints `field: pat`.
                    let shorthand = matches!(
                        &field.pattern.kind,
                        PatternKind::Name(name) if name.name == field.name.name
                    );
                    if !shorthand {
                        self.write(": ");
                        self.pattern(&field.pattern);
                    }
                }
                if *rest {
                    if !fields.is_empty() {
                        self.write(", ");
                    }
                    self.write("..");
                }
                self.write(" }");
            }
            PatternKind::TupleValue(fields) => {
                self.write("(");
                for (i, field) in fields.iter().enumerate() {
                    if i > 0 {
                        self.write(", ");
                    }
                    self.pattern(field);
                }
                self.write(")");
            }
            PatternKind::Or(alternatives) => {
                for (i, alternative) in alternatives.iter().enumerate() {
                    if i > 0 {
                        self.write(" | ");
                    }
                    self.pattern(alternative);
                }
            }
            PatternKind::IntLiteral { raw, negative } => {
                if *negative {
                    self.write("-");
                }
                self.write(raw);
            }
            PatternKind::StringLiteral(value) => self.write(&quote_string(value)),
            PatternKind::CharLiteral(c) => self.write(&quote_char(*c)),
            PatternKind::BoolLiteral(value) => {
                self.write(if *value { "true" } else { "false" });
            }
        }
    }
}

enum ExternEntry<'a> {
    Opaque(&'a Ident),
    Fn(&'a ExternFn),
}

fn is_block_like(expr: &Expr) -> bool {
    matches!(
        expr.kind,
        ExprKind::If { .. }
            | ExprKind::While { .. }
            | ExprKind::For { .. }
            | ExprKind::Loop(_)
            | ExprKind::Match { .. }
            | ExprKind::Unsafe(_)
            | ExprKind::Block(_)
    )
}

/// Binding strength, mirroring the parser's precedence ladder.
/// Block-like expressions get assignment-level strength so operands
/// parenthesize them (`(if c { 1 } else { 2 }) + 3`) while statement
/// and value positions do not.
fn expr_prec(expr: &Expr) -> u8 {
    match &expr.kind {
        ExprKind::Binary { op, .. } => binary_prec(*op),
        ExprKind::Cast { .. } => 11,
        ExprKind::Unary { .. } | ExprKind::Spawn(_) | ExprKind::Await(_) | ExprKind::Lazy(_) => 12,
        ExprKind::Call { .. }
        | ExprKind::Index { .. }
        | ExprKind::Field { .. }
        | ExprKind::Try(_) => 13,
        ExprKind::Assign { .. }
        | ExprKind::If { .. }
        | ExprKind::While { .. }
        | ExprKind::For { .. }
        | ExprKind::Loop(_)
        | ExprKind::Match { .. }
        | ExprKind::Unsafe(_)
        | ExprKind::Closure(_)
        | ExprKind::Block(_) => 1,
        _ => 14,
    }
}

fn binary_prec(op: BinaryOp) -> u8 {
    match op {
        BinaryOp::Or => 2,
        BinaryOp::And => 3,
        BinaryOp::Eq | BinaryOp::NotEq => 4,
        BinaryOp::Lt | BinaryOp::LtEq | BinaryOp::Gt | BinaryOp::GtEq => 5,
        BinaryOp::Range | BinaryOp::RangeInclusive => 6,
        BinaryOp::BitAnd | BinaryOp::BitOr | BinaryOp::BitXor => 7,
        BinaryOp::Shl | BinaryOp::Shr => 8,
        BinaryOp::Add | BinaryOp::Sub => 9,
        BinaryOp::Mul | BinaryOp::Div | BinaryOp::Rem => 10,
    }
}

fn binary_text(op: BinaryOp) -> &'static str {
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

/// Would printing this expression in a head position expose a struct
/// literal to the parser's no-struct-literal rule?
fn exposes_struct_literal(expr: &Expr) -> bool {
    match &expr.kind {
        ExprKind::StructLiteral { .. } => true,
        ExprKind::Binary { lhs, rhs, .. } => {
            exposes_struct_literal(lhs) || exposes_struct_literal(rhs)
        }
        ExprKind::Unary { operand, .. } => exposes_struct_literal(operand),
        ExprKind::Cast { value, .. } => exposes_struct_literal(value),
        ExprKind::Assign { target, value, .. } => {
            exposes_struct_literal(target) || exposes_struct_literal(value)
        }
        ExprKind::Field { base, .. } | ExprKind::Index { base, .. } => exposes_struct_literal(base),
        ExprKind::Call { callee, .. } => exposes_struct_literal(callee),
        ExprKind::Try(inner)
        | ExprKind::Spawn(inner)
        | ExprKind::Await(inner)
        | ExprKind::Lazy(inner) => exposes_struct_literal(inner),
        _ => false,
    }
}

fn escape_char(c: char, quote: char) -> String {
    match c {
        '\n' => "\\n".to_owned(),
        '\r' => "\\r".to_owned(),
        '\t' => "\\t".to_owned(),
        '\0' => "\\0".to_owned(),
        '\\' => "\\\\".to_owned(),
        c if c == quote => format!("\\{c}"),
        c if c.is_control() => format!("\\u{{{:x}}}", c as u32),
        c => c.to_string(),
    }
}

fn quote_string(value: &str) -> String {
    let mut out = String::from("\"");
    for c in value.chars() {
        out.push_str(&escape_char(c, '"'));
    }
    out.push('"');
    out
}

/// Escape one literal text part of an `f"..."` string: like a string
/// literal, plus doubled braces.
fn escape_format_text(value: &str) -> String {
    let mut out = String::new();
    for c in value.chars() {
        match c {
            '{' => out.push_str("{{"),
            '}' => out.push_str("}}"),
            c => out.push_str(&escape_char(c, '"')),
        }
    }
    out
}

fn quote_char(c: char) -> String {
    format!("'{}'", escape_char(c, '\''))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fmt(text: &str) -> String {
        format_source("test.nx", text).expect("formats")
    }

    #[test]
    fn formats_and_is_idempotent() {
        let source = "module main;\nfn main()->i32{let x=1+2*3;print(x);return 0;}\n";
        let once = fmt(source);
        assert_eq!(
            once,
            "module main;\n\nfn main() -> i32 {\n    let x = 1 + 2 * 3;\n    print(x);\n    return 0;\n}\n"
        );
        assert_eq!(fmt(&once), once);
    }

    #[test]
    fn preserves_comments() {
        let source = "module main;\n\n// leading\nfn main() -> i32 {\n    // inside\n    let x = 1; // trailing\n    return x;\n}\n";
        let once = fmt(source);
        assert!(once.contains("// leading\nfn main"), "{once}");
        assert!(once.contains("// inside"), "{once}");
        assert!(once.contains("// trailing"), "{once}");
        assert_eq!(fmt(&once), once);
    }

    #[test]
    fn parenthesizes_by_precedence() {
        let source =
            "module main;\nfn main() -> i32 {\n    print((1 + 2) * 3);\n    print(!(1 == 2));\n    return 0;\n}\n";
        let once = fmt(source);
        assert!(once.contains("print((1 + 2) * 3);"), "{once}");
        assert!(once.contains("print(!(1 == 2));"), "{once}");
        assert_eq!(fmt(&once), once);
    }

    #[test]
    fn formats_interpolated_strings_and_guards() {
        let source = "module main;\nfn main() -> i32 {\n    let name = \"x\";\n    print(f\"hi {name} {{}}\");\n    let v: Option<i64> = Some(3);\n    let r = match v {\n        Some(x) if x > 10 => 2,\n        Some(x) => x,\n        None => 0,\n    };\n    print(r);\n    return 0;\n}\n";
        let once = fmt(source);
        assert!(once.contains("print(f\"hi {name} {{}}\");"), "{once}");
        assert!(once.contains("Some(x) if x > 10 => 2,"), "{once}");
        assert_eq!(fmt(&once), once);
    }

    #[test]
    fn tricky_constructs_format_idempotently() {
        // Each of these is a place a precedence or comment-scanning
        // slip would change the program or lose text on reparse.
        let cases = [
            // Closure arguments, including a block-bodied closure.
            "module main;\nfn apply(f: fn(i64) -> i64, x: i64) -> i64 { return f(x); }\nfn main() -> i32 { print(apply(|x| x + 1, 41)); print(apply(|x| { let y = x * 2; return y; }, 21)); return 0; }\n",
            // Cast/unary/bitwise precedence.
            "module main;\nfn main() -> i32 { let a = -(1 as i64); print(a); print(!(1 == 2)); print(10 - (3 - 1)); print(2 << 1 + 1); print(1 | 2 & 3 ^ 4); return 0; }\n",
            // Struct literals in head positions stay parenthesized.
            "module main;\nstruct P { pub x: i64 }\nfn main() -> i32 { if (P { x: 1 }).x == 1 { print(1); } match (P { x: 3 }).x { 3 => print(3), _ => print(0), } return 0; }\n",
            // Comment-looking text inside strings and f-strings,
            // and a nested block comment.
            "module main;\nfn main() -> i32 { let s = \"// not\"; /* block /* nested */ still */ let x = 1; print(f\"{x} // not comment\"); print(s); return 0; }\n",
            // A comment alone inside an empty block.
            "module main;\nfn main() -> i32 { if true { // only\n } print(1); return 0; }\n",
            // Ranges and char escapes.
            "module main;\nfn main() -> i32 { for i in 0..3 { print(i); } for j in 1..=2 { print(j); } print('\\u{41}'); return 0; }\n",
        ];
        for source in cases {
            let once = fmt(source);
            assert_eq!(fmt(&once), once, "not idempotent for {source:?}:\n{once}");
        }
        let head = fmt(cases[2]);
        assert!(head.contains("if (P { x: 1 }.x == 1)"), "{head}");
        let comments = fmt(cases[3]);
        assert!(
            comments.contains("/* block /* nested */ still */"),
            "{comments}"
        );
        assert!(comments.contains("// not comment"), "{comments}");
    }

    #[test]
    fn formats_dyn_trait_types_idempotently() {
        let source = "module main;\ntrait Shape { fn area(self: &Self) -> i64; }\nfn show(s: &dyn Shape) -> i64 { return s.area(); }\nfn main() -> i32 { return 0; }\n";
        let once = fmt(source);
        assert!(once.contains("fn show(s: &dyn Shape) -> i64"), "{once}");
        assert_eq!(fmt(&once), once);
    }

    #[test]
    fn formats_async_fns_idempotently() {
        // Dropping `async` would change semantics, not just style.
        let source = "module main;\nasync fn double(x: i64) -> i64 { return x * 2; }\nfn main() -> i32 { print(await double(21)); return 0; }\n";
        let once = fmt(source);
        assert!(once.contains("async fn double(x: i64) -> i64"), "{once}");
        assert!(once.contains("await double(21)"), "{once}");
        assert_eq!(fmt(&once), once);
    }

    #[test]
    fn refuses_unparseable_source() {
        assert!(format_source("bad.nx", "module main;\nfn main( {\n").is_err());
    }
}
