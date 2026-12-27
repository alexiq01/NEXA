//! Multi-file project bundling for NEXA Studio (browser).
//!
//! The driver (`nexa-driver`) loads sibling modules from disk only:
//! `load_program` / `load_program_str` resolve `use helper;` by
//! reading `helper.nx` with `std::fs`, and there is no in-memory
//! source-provider hook. On `wasm32-unknown-unknown` there is no
//! filesystem at all, so a Studio project (a map of filename ->
//! source held by the page) cannot be handed to the driver as-is.
//!
//! This module is the in-memory source provider, implemented at the
//! WASM layer instead: it bundles a project into ONE merged source
//! text that the real driver then compiles (embedded `std::` modules
//! still resolve through the driver), mirroring the driver's own
//! multi-module semantics (ADR 0006) as closely as a source-level
//! transform can:
//!
//! * Only modules reachable from the entry file through `use`
//!   declarations are included; import cycles are allowed. The entry
//!   file may also be imported as a sibling module (`use main;` from
//!   another file), in which case it is included twice, exactly as
//!   the CLI driver loads it twice.
//! * Non-entry items are renamed with the driver's mangling
//!   (`helper::double` becomes `helper__double`); `extern` / opaque
//!   FFI names keep their link names. Declaration names come from
//!   the real parser AST, reference rewriting runs over real lexer
//!   tokens (strings, comments and f-string text are never touched;
//!   f-string interpolation expressions are).
//! * `use sibling;`, `use sibling::item;` and `as` aliases are
//!   resolved and removed; qualified paths (`helper::Sign::Pos`),
//!   bare imported items, own-module references and bare own-enum
//!   variants are rewritten. Visibility and resolution failures use
//!   the driver's diagnostic codes: `NX0801` unknown/not-imported
//!   module, `NX0802` unknown item/variant, `NX0803` private item or
//!   out-of-scope variant, `NX0804` module declaration mismatch,
//!   `NX0805` duplicate/conflicting import alias.
//! * `std::` imports are kept as `use` declarations for the driver,
//!   but in non-entry files their aliases are prefixed with the
//!   module name (`use std::strings as helper__strings;`) so each
//!   file keeps its own import namespace in the merged source.
//! * Local bindings (parameters, `let`/`var`, `for`, match-pattern
//!   bindings, closure parameters, generic parameters) shadow module
//!   items, tracked with AST-derived scope spans, mirroring the
//!   driver rewriter. Field/method names, struct-literal field
//!   names, declaration names and attribute contents are never
//!   rewritten.
//! * Edits preserve line structure (removed text is blanked, never
//!   deleted), and every chunk keeps its edit list, so diagnostics
//!   and runtime errors in the merged source map back to the exact
//!   project file, line and column.
//!
//! Known divergences from the CLI driver (documented, not silent):
//!
//! * A local binding that shadows a *type* name is only recognised
//!   in obvious type positions (`: T`, `-> T`, `<T`, `as T`,
//!   `T { ... }`); exotic positions may rename the type reference
//!   as if it were the local, or vice versa.
//! * Package roots (NPMX dependencies) do not exist in the browser;
//!   `use pkg::item;` reports `NX0801` unless `pkg.nx` is a project
//!   file.
//! * If any reachable file has parse errors, only the parse
//!   diagnostics are returned (the driver behaves the same way when
//!   loading fails: the pipeline is skipped).
//!
//! When the driver grows a real in-memory source-provider hook, this
//! bundler should be deleted and the project map handed over
//! directly; the WASM ABI (`nexa_run_project`) does not need to
//! change.

use std::collections::{HashMap, HashSet};

use nexa_lexer::TokenKind;
use nexa_parser::ast::{
    ClosureBody, Expr, ExprKind, FnDecl, GenericKind, GenericParam, ImplDecl, InterpPart, Item,
    ItemKind, MatchBody, Param, Pattern, PatternKind, Program, StmtKind,
};
use nexa_source::{SourceFile, Span};

use crate::Diag;

/// One project file as sent by the Studio page.
#[derive(Debug, Clone)]
pub struct ProjectFile {
    pub name: String,
    pub source: String,
}

/// A single source edit in original-file byte coordinates.
#[derive(Debug, Clone)]
struct Edit {
    start: u32,
    end: u32,
    replacement: String,
}

/// One file's chunk inside the merged source.
#[derive(Debug)]
struct Segment {
    file: String,
    merged_start: u32,
    chunk_len: u32,
    original: String,
    edits: Vec<Edit>,
}

/// A bundled project: merged source plus the map back to files.
#[derive(Debug)]
pub struct Bundled {
    pub merged: String,
    segments: Vec<Segment>,
}

impl Bundled {
    /// Map a byte offset in the merged source to
    /// `(file, line, column)` in the original project file.
    #[must_use]
    pub fn map_offset(&self, offset: u32) -> (String, u32, u32) {
        let segment = self
            .segments
            .iter()
            .rev()
            .find(|segment| {
                offset >= segment.merged_start
                    && offset < segment.merged_start.saturating_add(segment.chunk_len)
            })
            .or_else(|| {
                self.segments
                    .iter()
                    .rev()
                    .find(|segment| offset >= segment.merged_start)
            })
            .or_else(|| self.segments.first());
        let Some(segment) = segment else {
            return ("main.nx".to_owned(), 1, 1);
        };
        let local_merged = offset.saturating_sub(segment.merged_start);
        // Undo edit deltas: walk edits in order, tracking how far
        // the merged text has drifted from the original.
        let mut delta: i64 = 0;
        let mut original_offset = local_merged;
        for edit in &segment.edits {
            let merged_edit_start = i64::from(edit.start) + delta;
            let merged_edit_end =
                merged_edit_start + i64::try_from(edit.replacement.len()).unwrap_or(i64::MAX);
            if i64::from(local_merged) < merged_edit_start {
                break;
            }
            if i64::from(local_merged) < merged_edit_end {
                // Inside replaced text: blame the edit's start.
                original_offset = edit.start;
                break;
            }
            delta += i64::try_from(edit.replacement.len()).unwrap_or(0)
                - i64::from(edit.end.saturating_sub(edit.start));
            original_offset = u32::try_from(i64::from(local_merged) - delta).unwrap_or(edit.end);
        }
        let source = SourceFile::new(segment.file.clone(), segment.original.clone());
        let (line, column) = source.line_col(original_offset);
        (segment.file.clone(), line, column)
    }

    /// Map a 1-based `(line, column)` in the merged source (the form
    /// VM runtime errors carry) back to the project file.
    #[must_use]
    pub fn map_line_col(&self, line: u32, column: u32) -> (String, u32, u32) {
        let mut offset = 0u32;
        let mut current_line = 1u32;
        for ch in self.merged.chars() {
            if current_line == line {
                break;
            }
            offset += u32::try_from(ch.len_utf8()).unwrap_or(1);
            if ch == '\n' {
                current_line += 1;
            }
        }
        // Advance (column - 1) chars along the line.
        let rest = &self.merged[offset as usize..];
        for ch in rest.chars().take(column.saturating_sub(1) as usize) {
            if ch == '\n' {
                break;
            }
            offset += u32::try_from(ch.len_utf8()).unwrap_or(1);
        }
        self.map_offset(offset)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ItemKindTag {
    Fn,
    Struct,
    Enum,
    Trait,
    Const,
    Resource,
    ExternFn,
    Opaque,
}

#[derive(Debug, Clone)]
struct ItemInfo {
    public: bool,
    kind: ItemKindTag,
    mangled: String,
    variants: Vec<String>,
}

/// Module identity: the entry module (unmangled) or a sibling module
/// named by its file stem. The entry file can appear as both.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum ModuleKey {
    Entry,
    Sibling(String),
}

impl ModuleKey {
    fn stem(&self) -> Option<&str> {
        match self {
            Self::Entry => None,
            Self::Sibling(stem) => Some(stem),
        }
    }

    fn display(&self) -> String {
        match self {
            Self::Entry => "main".to_owned(),
            Self::Sibling(stem) => stem.clone(),
        }
    }
}

struct Module {
    key: ModuleKey,
    file_name: String,
    source: String,
    program: Program,
    items: HashMap<String, ItemInfo>,
    /// Bare-name rewrites: own items (sibling modules), imported
    /// sibling items, prefixed std item aliases.
    bare: HashMap<String, String>,
    /// Imported item alias -> (module, item) for kind/variant checks.
    bare_item: HashMap<String, (ModuleKey, String)>,
    /// Sibling module import alias -> module.
    sibling_alias: HashMap<String, ModuleKey>,
    /// Std import alias -> replacement path head.
    std_alias: HashMap<String, String>,
    /// Edits from import handling (blanked sibling uses, renamed
    /// std aliases) and declaration renames.
    edits: Vec<Edit>,
}

fn diag(file: &str, source: &str, code: &str, message: String, span: Span) -> Diag {
    let source_file = SourceFile::new(file.to_owned(), source.to_owned());
    let (line, column) = source_file.line_col(span.start);
    Diag {
        code: code.to_owned(),
        message,
        file: file.to_owned(),
        line,
        column,
        severity: "error",
    }
}

fn blanked(source: &str, span: Span) -> String {
    // Replace with spaces, preserving newlines (and byte length for
    // ASCII; multi-byte chars become one space per byte so offsets
    // of everything after the span are unchanged).
    let text = &source[span.start as usize..span.end as usize];
    text.bytes()
        .map(|byte| if byte == b'\n' { '\n' } else { ' ' })
        .collect()
}

fn mangle(key: &ModuleKey, name: &str) -> String {
    match key.stem() {
        None => name.to_owned(),
        Some(stem) => format!("{stem}__{name}"),
    }
}

fn build_items(key: &ModuleKey, program: &Program) -> HashMap<String, ItemInfo> {
    let mut items: HashMap<String, ItemInfo> = HashMap::new();
    let mut insert = |name: &str, public: bool, kind: ItemKindTag, variants: Vec<String>| {
        let mangled = match kind {
            ItemKindTag::ExternFn | ItemKindTag::Opaque => name.to_owned(),
            _ => mangle(key, name),
        };
        items.entry(name.to_owned()).or_insert(ItemInfo {
            public,
            kind,
            mangled,
            variants,
        });
    };
    for item in &program.items {
        match &item.kind {
            ItemKind::Fn(decl) => insert(&decl.name.name, item.public, ItemKindTag::Fn, vec![]),
            ItemKind::Struct(decl) => {
                insert(&decl.name.name, item.public, ItemKindTag::Struct, vec![]);
            }
            ItemKind::Enum(decl) => insert(
                &decl.name.name,
                item.public,
                ItemKindTag::Enum,
                decl.variants.iter().map(|v| v.name.name.clone()).collect(),
            ),
            ItemKind::Trait(decl) => {
                insert(&decl.name.name, item.public, ItemKindTag::Trait, vec![]);
            }
            ItemKind::Const(decl) => {
                insert(&decl.name.name, item.public, ItemKindTag::Const, vec![]);
            }
            ItemKind::Resource(decl) => {
                insert(&decl.name.name, item.public, ItemKindTag::Resource, vec![]);
            }
            ItemKind::ExternBlock(block) => {
                for function in &block.functions {
                    insert(
                        &function.name.name,
                        item.public,
                        ItemKindTag::ExternFn,
                        vec![],
                    );
                }
                for opaque in &block.opaque_types {
                    insert(&opaque.name, item.public, ItemKindTag::Opaque, vec![]);
                }
            }
            ItemKind::Use(_) | ItemKind::Impl(_) => {}
        }
    }
    items
}

/// Bundle a project into merged source. `entry` names the entry
/// file; sibling modules resolve to `<stem>.nx` project files.
///
/// # Errors
/// Returns diagnostics (with file attribution) when the entry file
/// is missing, a reachable file has parse errors, or module
/// resolution/visibility fails — the same situations where the CLI
/// driver stops before semantic analysis.
#[allow(clippy::too_many_lines)]
pub fn bundle(files: &[ProjectFile], entry: &str) -> Result<Bundled, Vec<Diag>> {
    let mut by_name: HashMap<&str, &ProjectFile> = HashMap::new();
    let mut diagnostics: Vec<Diag> = Vec::new();
    for file in files {
        if by_name.insert(file.name.as_str(), file).is_some() {
            diagnostics.push(Diag {
                code: "NX0807".to_owned(),
                message: format!("duplicate project file `{}`", file.name),
                file: file.name.clone(),
                line: 1,
                column: 1,
                severity: "error",
            });
        }
    }
    if !diagnostics.is_empty() {
        return Err(diagnostics);
    }
    let Some(entry_file) = by_name.get(entry) else {
        return Err(vec![Diag {
            code: "NX0806".to_owned(),
            message: format!("cannot read entry file `{entry}`: not in the project"),
            file: entry.to_owned(),
            line: 1,
            column: 1,
            severity: "error",
        }]);
    };

    // Discover reachable modules breadth-first (cycles terminate
    // because each module identity loads once).
    let mut modules: Vec<Module> = Vec::new();
    let mut index_of: HashMap<ModuleKey, usize> = HashMap::new();
    let mut queue: Vec<ModuleKey> = vec![ModuleKey::Entry];
    let mut parse_diagnostics: Vec<Diag> = Vec::new();
    while let Some(key) = queue.first().cloned() {
        queue.remove(0);
        if index_of.contains_key(&key) {
            continue;
        }
        let file = match &key {
            ModuleKey::Entry => *entry_file,
            ModuleKey::Sibling(stem) => {
                let Some(file) = by_name.get(format!("{stem}.nx").as_str()) else {
                    continue; // diagnosed at the importing `use`
                };
                *file
            }
        };
        let source_file = SourceFile::new(file.name.clone(), file.source.clone());
        let parsed = nexa_parser::parse(&source_file);
        for diagnostic in &parsed.diagnostics {
            if diagnostic.severity == nexa_source::Severity::Error {
                parse_diagnostics.push(diag(
                    &file.name,
                    &file.source,
                    diagnostic.code,
                    diagnostic.message.clone(),
                    diagnostic.span,
                ));
            }
        }
        if let ModuleKey::Sibling(stem) = &key {
            if parsed.program.module.name != *stem {
                diagnostics.push(diag(
                    &file.name,
                    &file.source,
                    "NX0804",
                    format!(
                        "module declaration `{}` does not match expected module `{stem}`",
                        parsed.program.module.name
                    ),
                    parsed.program.module.span,
                ));
            }
        }
        // Enqueue sibling imports.
        for item in &parsed.program.items {
            if let ItemKind::Use(decl) = &item.kind {
                let segments: Vec<&str> =
                    decl.path.segments.iter().map(|s| s.name.as_str()).collect();
                if let Some(first) = segments.first() {
                    if *first != "std" && by_name.contains_key(format!("{first}.nx").as_str()) {
                        queue.push(ModuleKey::Sibling((*first).to_owned()));
                    }
                }
            }
        }
        let items = build_items(&key, &parsed.program);
        index_of.insert(key.clone(), modules.len());
        modules.push(Module {
            key,
            file_name: file.name.clone(),
            source: file.source.clone(),
            program: parsed.program,
            items,
            bare: HashMap::new(),
            bare_item: HashMap::new(),
            sibling_alias: HashMap::new(),
            std_alias: HashMap::new(),
            edits: Vec::new(),
        });
    }
    if !parse_diagnostics.is_empty() {
        dedupe(&mut parse_diagnostics);
        return Err(parse_diagnostics);
    }
    if !diagnostics.is_empty() {
        dedupe(&mut diagnostics);
        return Err(diagnostics);
    }

    // Resolve imports for every module (registry is complete now).
    let registry: HashMap<ModuleKey, HashMap<String, ItemInfo>> = modules
        .iter()
        .map(|module| (module.key.clone(), module.items.clone()))
        .collect();
    for module in &mut modules {
        resolve_imports(module, &registry, &by_name, &mut diagnostics);
    }
    if !diagnostics.is_empty() {
        dedupe(&mut diagnostics);
        return Err(diagnostics);
    }

    // Rewrite references per module and assemble the merged source,
    // entry chunk first, then siblings in discovery order.
    let project_stems: HashSet<String> = files
        .iter()
        .filter_map(|file| file.name.strip_suffix(".nx").map(str::to_owned))
        .collect();
    let mut merged = String::new();
    let mut segments: Vec<Segment> = Vec::new();
    for module in &modules {
        let mut edits = module.edits.clone();
        rewrite_module(
            module,
            &registry,
            &project_stems,
            &mut edits,
            &mut diagnostics,
        );
        edits.sort_by_key(|edit| edit.start);
        let chunk = apply_edits(&module.source, &edits);
        if !segments.is_empty() {
            merged.push('\n');
        }
        let merged_start = u32::try_from(merged.len()).unwrap_or(u32::MAX);
        merged.push_str(&chunk);
        segments.push(Segment {
            file: module.file_name.clone(),
            merged_start,
            chunk_len: u32::try_from(chunk.len()).unwrap_or(u32::MAX),
            original: module.source.clone(),
            edits,
        });
    }
    if !diagnostics.is_empty() {
        dedupe(&mut diagnostics);
        return Err(diagnostics);
    }
    Ok(Bundled { merged, segments })
}

fn dedupe(diagnostics: &mut Vec<Diag>) {
    let mut seen: HashSet<(String, String, String, u32, u32)> = HashSet::new();
    diagnostics.retain(|diag| {
        seen.insert((
            diag.file.clone(),
            diag.code.clone(),
            diag.message.clone(),
            diag.line,
            diag.column,
        ))
    });
}

fn apply_edits(source: &str, edits: &[Edit]) -> String {
    let mut out = String::with_capacity(source.len());
    let mut cursor = 0usize;
    for edit in edits {
        let start = (edit.start as usize).max(cursor);
        let end = (edit.end as usize).max(start);
        out.push_str(&source[cursor..start]);
        out.push_str(&edit.replacement);
        cursor = end.min(source.len());
    }
    out.push_str(&source[cursor..]);
    out
}

/// Resolve one module's `use` declarations into rename maps and
/// edits, mirroring the driver's `resolve_use` + `validate_imports`.
#[allow(clippy::too_many_lines)]
fn resolve_imports(
    module: &mut Module,
    registry: &HashMap<ModuleKey, HashMap<String, ItemInfo>>,
    by_name: &HashMap<&str, &ProjectFile>,
    diagnostics: &mut Vec<Diag>,
) {
    // Own items are bare-rewritable in sibling modules.
    if module.key.stem().is_some() {
        for (name, info) in &module.items {
            if info.mangled != *name {
                module.bare.insert(name.clone(), info.mangled.clone());
            }
        }
    }

    let mut aliases: HashSet<String> = HashSet::new();
    let uses: Vec<(Vec<String>, Option<String>, Span, Span)> = module
        .program
        .items
        .iter()
        .filter_map(|item| match &item.kind {
            ItemKind::Use(decl) => Some((
                decl.path.segments.iter().map(|s| s.name.clone()).collect(),
                decl.alias.as_ref().map(|alias| alias.name.clone()),
                item.span,
                decl.alias.as_ref().map_or(item.span, |alias| alias.span),
            )),
            _ => None,
        })
        .collect();

    for (segments, alias, span, alias_span) in uses {
        let Some(first) = segments.first().cloned() else {
            continue;
        };
        let alias = alias.unwrap_or_else(|| segments.last().cloned().unwrap_or_default());
        if !aliases.insert(alias.clone()) {
            diagnostics.push(diag(
                &module.file_name,
                &module.source,
                "NX0805",
                format!("duplicate import alias `{alias}`"),
                span,
            ));
            continue;
        }
        if module.items.contains_key(&alias) {
            diagnostics.push(diag(
                &module.file_name,
                &module.source,
                "NX0805",
                format!("import alias `{alias}` conflicts with an item defined in this module"),
                span,
            ));
            continue;
        }

        if first == "std" {
            // Keep the `use` for the driver; prefix the alias in
            // sibling modules so namespaces stay per-file.
            let replacement = match module.key.stem() {
                None => alias.clone(),
                Some(stem) => format!("{stem}__{alias}"),
            };
            if replacement != alias {
                if alias_span != span {
                    module.edits.push(Edit {
                        start: alias_span.start,
                        end: alias_span.end,
                        replacement: replacement.clone(),
                    });
                } else if module
                    .source
                    .as_bytes()
                    .get(span.end.saturating_sub(1) as usize)
                    == Some(&b';')
                {
                    module.edits.push(Edit {
                        start: span.end - 1,
                        end: span.end,
                        replacement: format!(" as {replacement};"),
                    });
                }
                if segments.len() == 3 {
                    // `use std::mod::item [as alias]`: bare item refs.
                    module.bare.insert(alias.clone(), replacement.clone());
                }
            }
            if segments.len() <= 2 {
                module.std_alias.insert(alias, replacement);
            }
            continue;
        }

        // Sibling module import.
        let target_key = ModuleKey::Sibling(first.clone());
        if !by_name.contains_key(format!("{first}.nx").as_str()) {
            diagnostics.push(diag(
                &module.file_name,
                &module.source,
                "NX0801",
                format!(
                    "unknown module `{first}`: no sibling file `{first}.nx` in the project, \
                     no package root named `{first}`, and it is not `std`"
                ),
                span,
            ));
            continue;
        }
        // The use declaration itself disappears from the merged text.
        module.edits.push(Edit {
            start: span.start,
            end: span.end,
            replacement: blanked(&module.source, span),
        });
        match segments.len() {
            1 => {
                module.sibling_alias.insert(alias, target_key);
            }
            2 => {
                let item_name = segments[1].clone();
                match registry
                    .get(&target_key)
                    .and_then(|items| items.get(&item_name))
                {
                    None => diagnostics.push(diag(
                        &module.file_name,
                        &module.source,
                        "NX0802",
                        format!("module `{first}` has no item `{item_name}`"),
                        span,
                    )),
                    Some(info) => {
                        if !info.public && target_key != module.key {
                            diagnostics.push(diag(
                                &module.file_name,
                                &module.source,
                                "NX0803",
                                format!("item `{item_name}` in module `{first}` is not public"),
                                span,
                            ));
                        } else {
                            module.bare.insert(alias.clone(), info.mangled.clone());
                            module.bare_item.insert(alias, (target_key, item_name));
                        }
                    }
                }
            }
            _ => diagnostics.push(diag(
                &module.file_name,
                &module.source,
                "NX0802",
                format!(
                    "invalid import `{}`: expected `<module>` or `<module>::<item>`",
                    segments.join("::")
                ),
                span,
            )),
        }
    }
}

/// Spans the token scan must not rewrite, plus local-binding scopes
/// `(name, scope_start, scope_end)` in original byte offsets.
#[derive(Default)]
struct Walk {
    skip: HashSet<(u32, u32)>,
    /// Whole ranges (use declarations, attributes) whose tokens are
    /// all skipped, not just one exact span.
    skip_ranges: Vec<(u32, u32)>,
    scopes: Vec<(String, u32, u32)>,
    own_variants: HashSet<String>,
}

impl Walk {
    fn skip_span(&mut self, span: Span) {
        self.skip.insert((span.start, span.end));
    }

    fn bind(&mut self, name: &str, start: u32, end: u32) {
        self.scopes.push((name.to_owned(), start, end));
    }

    fn is_local(&self, name: &str, offset: u32) -> bool {
        self.scopes
            .iter()
            .any(|(bound, start, end)| bound == name && offset >= *start && offset < *end)
    }

    fn attributes(&mut self, attributes: &[nexa_parser::ast::Attribute]) {
        for attribute in attributes {
            self.skip_ranges
                .push((attribute.span.start, attribute.span.end));
        }
    }

    fn is_skipped(&self, span: Span) -> bool {
        self.skip.contains(&(span.start, span.end))
            || self
                .skip_ranges
                .iter()
                .any(|(start, end)| span.start >= *start && span.start < *end)
    }

    fn generics(&mut self, generics: &[GenericParam], scope: Span) {
        for generic in generics {
            if let GenericKind::Type { name, .. } = &generic.kind {
                self.skip_span(name.span);
                self.bind(&name.name, scope.start, scope.end);
            }
        }
    }

    fn params(&mut self, params: &[Param], body: Option<Span>) {
        for param in params {
            self.attributes(&param.attributes);
            self.skip_span(param.name.span);
            if let Some(body) = body {
                self.bind(&param.name.name, body.start, body.end);
            }
        }
    }

    fn function(&mut self, decl: &FnDecl, item_span: Span) {
        self.generics(&decl.generics, item_span);
        self.params(&decl.params, Some(decl.body.span));
        self.block(&decl.body);
    }

    fn block(&mut self, block: &nexa_parser::ast::Block) {
        for stmt in &block.statements {
            match &stmt.kind {
                StmtKind::Let { name, value, .. } => {
                    self.skip_span(name.span);
                    self.expr(value);
                    // Visible after the declaration, to the block end
                    // (the initializer still sees the outer binding).
                    self.bind(&name.name, stmt.span.end, block.span.end);
                }
                StmtKind::Return(value) => {
                    if let Some(value) = value {
                        self.expr(value);
                    }
                }
                StmtKind::Break | StmtKind::Continue => {}
                StmtKind::Expr(expr) => self.expr(expr),
            }
        }
        if let Some(tail) = &block.tail {
            self.expr(tail);
        }
    }

    fn pattern(&mut self, pattern: &Pattern, bindings: &mut Vec<(String, u32)>) {
        match &pattern.kind {
            PatternKind::Name(name) => {
                self.skip_span(name.span);
                // A bare own-module unit variant (or None) matches
                // the variant; anything else binds a local. Mirrors
                // the driver rewriter.
                if name.name != "None" && !self.own_variants.contains(&name.name) {
                    bindings.push((name.name.clone(), pattern.span.end));
                }
            }
            PatternKind::Tuple { fields, .. } => {
                for field in fields {
                    self.pattern(field, bindings);
                }
            }
            _ => {}
        }
    }

    #[allow(clippy::too_many_lines)]
    fn expr(&mut self, expr: &Expr) {
        match &expr.kind {
            ExprKind::InterpolatedString(parts) => {
                for part in parts {
                    if let InterpPart::Expr(embedded) = part {
                        self.expr(embedded);
                    }
                }
            }
            ExprKind::Array(elements) => {
                for element in elements {
                    self.expr(element);
                }
            }
            ExprKind::StructLiteral { fields, .. } => {
                for (name, value) in fields {
                    self.skip_span(name.span);
                    self.expr(value);
                }
            }
            ExprKind::Call { callee, args } => {
                self.expr(callee);
                for arg in args {
                    self.expr(arg);
                }
            }
            ExprKind::Index { base, index } => {
                self.expr(base);
                self.expr(index);
            }
            ExprKind::Field { base, name } => {
                self.skip_span(name.span);
                self.expr(base);
            }
            ExprKind::Try(inner)
            | ExprKind::Spawn(inner)
            | ExprKind::Await(inner)
            | ExprKind::Unary { operand: inner, .. } => self.expr(inner),
            ExprKind::Binary { lhs, rhs, .. } => {
                self.expr(lhs);
                self.expr(rhs);
            }
            ExprKind::Assign { target, value, .. } => {
                self.expr(target);
                self.expr(value);
            }
            ExprKind::If {
                condition,
                then_block,
                else_block,
            } => {
                self.expr(condition);
                self.block(then_block);
                if let Some(else_block) = else_block {
                    self.expr(else_block);
                }
            }
            ExprKind::While { condition, body } => {
                self.expr(condition);
                self.block(body);
            }
            ExprKind::For {
                name,
                iterable,
                body,
            } => {
                self.skip_span(name.span);
                self.expr(iterable);
                self.bind(&name.name, body.span.start, body.span.end);
                self.block(body);
            }
            ExprKind::Loop(body) | ExprKind::Block(body) | ExprKind::Unsafe(body) => {
                self.block(body);
            }
            ExprKind::Match { scrutinee, arms } => {
                self.expr(scrutinee);
                for arm in arms {
                    let mut bindings = Vec::new();
                    self.pattern(&arm.pattern, &mut bindings);
                    for (name, start) in bindings {
                        self.bind(&name, start, arm.span.end);
                    }
                    if let Some(guard) = &arm.guard {
                        self.expr(guard);
                    }
                    match &arm.body {
                        MatchBody::Expr(body) => self.expr(body),
                        MatchBody::Block(body) => self.block(body),
                    }
                }
            }
            ExprKind::Cast { value, .. } => self.expr(value),
            ExprKind::Closure(closure) => {
                let body_span = match &closure.body {
                    ClosureBody::Expr(body) => body.span,
                    ClosureBody::Block(body) => body.span,
                };
                for param in &closure.params {
                    self.skip_span(param.name.span);
                    self.bind(&param.name.name, body_span.start, body_span.end);
                }
                match &closure.body {
                    ClosureBody::Expr(body) => self.expr(body),
                    ClosureBody::Block(body) => self.block(body),
                }
            }
            _ => {}
        }
    }

    fn item(&mut self, item: &Item) {
        self.attributes(&item.attributes);
        match &item.kind {
            ItemKind::Fn(decl) => {
                self.skip_span(decl.name.span);
                self.function(decl, item.span);
            }
            ItemKind::Struct(decl) => {
                self.skip_span(decl.name.span);
                self.generics(&decl.generics, item.span);
                for field in &decl.fields {
                    self.skip_span(field.name.span);
                }
            }
            ItemKind::Enum(decl) => {
                self.skip_span(decl.name.span);
                self.generics(&decl.generics, item.span);
                for variant in &decl.variants {
                    self.skip_span(variant.name.span);
                    if let nexa_parser::ast::VariantKind::Struct(fields) = &variant.kind {
                        for field in fields {
                            self.skip_span(field.name.span);
                        }
                    }
                }
            }
            ItemKind::Trait(decl) => {
                self.skip_span(decl.name.span);
                self.generics(&decl.generics, item.span);
                for method in &decl.methods {
                    self.skip_span(method.name.span);
                    self.params(&method.params, None);
                }
            }
            ItemKind::Impl(decl) => self.impl_decl(decl, item.span),
            ItemKind::Const(decl) => {
                self.skip_span(decl.name.span);
                self.expr(&decl.value);
            }
            ItemKind::Use(_) => self.skip_ranges.push((item.span.start, item.span.end)),
            ItemKind::Resource(decl) => {
                self.skip_span(decl.name.span);
                for entry in &decl.entries {
                    self.skip_span(entry.span);
                    self.skip_span(entry.key.span);
                    self.skip_span(entry.unit.span);
                }
            }
            ItemKind::ExternBlock(block) => {
                for function in &block.functions {
                    self.attributes(&function.attributes);
                    self.skip_span(function.name.span);
                    self.params(&function.params, None);
                }
                for opaque in &block.opaque_types {
                    self.skip_span(opaque.span);
                }
            }
        }
    }

    fn impl_decl(&mut self, decl: &ImplDecl, item_span: Span) {
        self.generics(&decl.generics, item_span);
        for method in &decl.methods {
            self.skip_span(method.name.span);
            self.function(method, item_span);
        }
    }
}

/// Rewrite one module's references into merged-source form,
/// appending edits (declaration renames, path collapses, bare
/// renames) and any resolution diagnostics.
#[allow(clippy::too_many_lines)]
fn rewrite_module(
    module: &Module,
    registry: &HashMap<ModuleKey, HashMap<String, ItemInfo>>,
    project_stems: &HashSet<String>,
    edits: &mut Vec<Edit>,
    diagnostics: &mut Vec<Diag>,
) {
    // Own-enum variants (bare variant -> mangled enum) and foreign
    // variants (bare use is NX0803, as in the driver).
    let mut own_variant_enum: HashMap<String, String> = HashMap::new();
    let mut ambiguous_variants: HashSet<String> = HashSet::new();
    for info in module.items.values() {
        if info.kind == ItemKindTag::Enum {
            for variant in &info.variants {
                match own_variant_enum.get(variant) {
                    Some(existing) if *existing != info.mangled => {
                        ambiguous_variants.insert(variant.clone());
                    }
                    _ => {
                        own_variant_enum
                            .entry(variant.clone())
                            .or_insert_with(|| info.mangled.clone());
                    }
                }
            }
        }
    }
    // A bare variant name shared by two own enums must not resolve to
    // an arbitrary (HashMap-order) enum: drop it from the expansion
    // map and diagnose bare uses below instead.
    for variant in &ambiguous_variants {
        own_variant_enum.remove(variant);
    }
    let mut foreign_variants: HashSet<String> = HashSet::new();
    for (key, items) in registry {
        if *key != module.key {
            for info in items.values() {
                if info.kind == ItemKindTag::Enum {
                    foreign_variants.extend(info.variants.iter().cloned());
                }
            }
        }
    }

    let mut walk = Walk {
        own_variants: own_variant_enum.keys().cloned().collect(),
        ..Walk::default()
    };
    walk.skip_span(module.program.module.span);
    for item in &module.program.items {
        walk.item(item);
    }

    // Declaration renames for sibling modules (extern/opaque keep
    // their names; their mangled form is the name itself).
    if module.key.stem().is_some() {
        for item in &module.program.items {
            let name = match &item.kind {
                ItemKind::Fn(decl) => Some(&decl.name),
                ItemKind::Struct(decl) => Some(&decl.name),
                ItemKind::Enum(decl) => Some(&decl.name),
                ItemKind::Trait(decl) => Some(&decl.name),
                ItemKind::Const(decl) => Some(&decl.name),
                ItemKind::Resource(decl) => Some(&decl.name),
                _ => None,
            };
            if let Some(name) = name {
                if let Some(info) = module.items.get(&name.name) {
                    if info.mangled != name.name {
                        edits.push(Edit {
                            start: name.span.start,
                            end: name.span.end,
                            replacement: info.mangled.clone(),
                        });
                    }
                }
            }
        }
    }

    let source_file = SourceFile::new(module.file_name.clone(), module.source.clone());
    let lexed = nexa_lexer::lex(&source_file);
    let tokens = &lexed.tokens;

    // Blank the `module name;` declaration in sibling chunks: the
    // merged source carries the entry module declaration only.
    if module.key.stem().is_some() {
        if let Some(pos) = tokens
            .iter()
            .position(|token| token.kind == TokenKind::Module)
        {
            if let Some(semi) = tokens[pos..]
                .iter()
                .position(|token| token.kind == TokenKind::Semicolon)
            {
                let span = Span::new(tokens[pos].span.start, tokens[pos + semi].span.end);
                edits.push(Edit {
                    start: span.start,
                    end: span.end,
                    replacement: blanked(&module.source, span),
                });
            }
        }
    }
    let blanked_spans: Vec<(u32, u32)> = edits
        .iter()
        .filter(|edit| edit.replacement.trim().is_empty())
        .map(|edit| (edit.start, edit.end))
        .collect();
    let in_blanked = |offset: u32| {
        blanked_spans
            .iter()
            .any(|(start, end)| offset >= *start && offset < *end)
    };

    let mut i = 0usize;
    while i < tokens.len() {
        let token = &tokens[i];
        let TokenKind::Ident(name) = &token.kind else {
            i += 1;
            continue;
        };
        let name = name.clone();
        let span = token.span;
        if walk.is_skipped(span) || in_blanked(span.start) {
            i += 1;
            continue;
        }
        let prev = i.checked_sub(1).map(|index| &tokens[index].kind);
        let next = tokens.get(i + 1).map(|token| &token.kind);
        // Field/method access: never a module reference.
        if matches!(prev, Some(TokenKind::Dot)) {
            i += 1;
            continue;
        }

        if matches!(next, Some(TokenKind::ColonColon)) {
            // Collect the whole `a::b::c` path.
            let mut segments: Vec<(String, Span)> = vec![(name, span)];
            let mut j = i;
            while matches!(
                tokens.get(j + 1).map(|t| &t.kind),
                Some(TokenKind::ColonColon)
            ) {
                match tokens.get(j + 2) {
                    Some(next_token) => match &next_token.kind {
                        TokenKind::Ident(segment) => {
                            segments.push((segment.clone(), next_token.span));
                            j += 2;
                        }
                        _ => break,
                    },
                    None => break,
                }
            }
            rewrite_path(
                module,
                registry,
                project_stems,
                &segments,
                edits,
                diagnostics,
            );
            i = j + 1;
            continue;
        }

        // Struct-literal / pattern field name: `Point { x: 1 }`.
        if matches!(next, Some(TokenKind::Colon))
            && matches!(prev, Some(TokenKind::LBrace | TokenKind::Comma))
        {
            i += 1;
            continue;
        }
        // Path tail handled by rewrite_path; a stray tail means the
        // head was not an identifier (e.g. `Self::Variant`).
        if matches!(prev, Some(TokenKind::ColonColon)) {
            i += 1;
            continue;
        }

        let local = walk.is_local(&name, span.start);
        // Obvious type positions still resolve to the type even when
        // a local shadows the name (driver: type paths ignore
        // locals). See the module-level divergence note.
        let type_position = matches!(
            prev,
            Some(TokenKind::Colon | TokenKind::Arrow | TokenKind::Lt | TokenKind::As)
        ) || matches!(next, Some(TokenKind::LBrace));

        if let Some(replacement) = module.bare.get(&name) {
            if !local || type_position {
                edits.push(Edit {
                    start: span.start,
                    end: span.end,
                    replacement: replacement.clone(),
                });
            }
        } else if module.sibling_alias.contains_key(&name) || module.std_alias.contains_key(&name) {
            if !local {
                diagnostics.push(diag(
                    &module.file_name,
                    &module.source,
                    "NX0802",
                    format!("`{name}` is a module, not a value or type"),
                    span,
                ));
            }
        } else if let Some(enum_mangled) = own_variant_enum.get(&name) {
            // Bare own-enum variant in expression position expands
            // to `Enum::Variant` (pattern positions are skipped via
            // the AST walk; the merged semantic resolves those).
            if !local
                && !matches!(
                    prev,
                    Some(TokenKind::Colon | TokenKind::Arrow | TokenKind::Lt | TokenKind::As)
                )
            {
                edits.push(Edit {
                    start: span.start,
                    end: span.end,
                    replacement: format!("{enum_mangled}::{name}"),
                });
            }
        } else if ambiguous_variants.contains(&name)
            && !local
            && !matches!(
                prev,
                Some(TokenKind::Colon | TokenKind::Arrow | TokenKind::Lt | TokenKind::As)
            )
        {
            diagnostics.push(diag(
                &module.file_name,
                &module.source,
                "NX0803",
                format!(
                    "variant `{name}` is ambiguous: more than one enum in this module declares it; qualify it as `Enum::{name}`"
                ),
                span,
            ));
        } else if foreign_variants.contains(&name)
            && !local
            && !matches!(
                prev,
                Some(TokenKind::Colon | TokenKind::Arrow | TokenKind::Lt | TokenKind::As)
            )
            && !matches!(name.as_str(), "Some" | "None" | "Ok" | "Err")
        {
            diagnostics.push(diag(
                &module.file_name,
                &module.source,
                "NX0803",
                format!("variant `{name}` is not in scope; import its enum type first"),
                span,
            ));
        }
        i += 1;
    }
}

/// Rewrite one multi-segment path `a::b(::c)?`, mirroring the driver
/// rewriter's `resolve_path` diagnostics.
#[allow(clippy::too_many_lines)]
fn rewrite_path(
    module: &Module,
    registry: &HashMap<ModuleKey, HashMap<String, ItemInfo>>,
    project_stems: &HashSet<String>,
    segments: &[(String, Span)],
    edits: &mut Vec<Edit>,
    diagnostics: &mut Vec<Diag>,
) {
    let head = &segments[0].0;
    let head_span = segments[0].1;
    let path_span = Span::new(
        head_span.start,
        segments.last().map_or(head_span.end, |s| s.1.end),
    );
    let path_text = segments
        .iter()
        .map(|(segment, _)| segment.as_str())
        .collect::<Vec<_>>()
        .join("::");
    let error = |code: &str, message: String, diagnostics: &mut Vec<Diag>| {
        diagnostics.push(diag(
            &module.file_name,
            &module.source,
            code,
            message,
            path_span,
        ));
    };

    // `alias::item(::Variant)?` through a sibling module import.
    if let Some(target) = module.sibling_alias.get(head) {
        let item_name = &segments[1].0;
        match registry.get(target).and_then(|items| items.get(item_name)) {
            None => error(
                "NX0802",
                format!("module `{}` has no item `{item_name}`", target.display()),
                diagnostics,
            ),
            Some(info) => {
                if !info.public && *target != module.key {
                    error(
                        "NX0803",
                        format!(
                            "item `{item_name}` in module `{}` is not public",
                            target.display()
                        ),
                        diagnostics,
                    );
                    return;
                }
                match segments.len() {
                    2 => {}
                    3 => {
                        if info.kind != ItemKindTag::Enum || !info.variants.contains(&segments[2].0)
                        {
                            error(
                                "NX0802",
                                if info.kind == ItemKindTag::Enum {
                                    format!("enum `{item_name}` has no variant `{}`", segments[2].0)
                                } else {
                                    format!(
                                        "module `{}` has no item `{}::{}`",
                                        target.display(),
                                        item_name,
                                        segments[2].0
                                    )
                                },
                                diagnostics,
                            );
                            return;
                        }
                    }
                    _ => {
                        error(
                            "NX0802",
                            format!(
                                "path `{}` is too deep",
                                segments[1..]
                                    .iter()
                                    .map(|(s, _)| s.as_str())
                                    .collect::<Vec<_>>()
                                    .join("::")
                            ),
                            diagnostics,
                        );
                        return;
                    }
                }
                edits.push(Edit {
                    start: head_span.start,
                    end: segments[1].1.end,
                    replacement: info.mangled.clone(),
                });
            }
        }
        return;
    }

    // `strings::len` / `std::strings::len` through a std import:
    // rename the head to its prefixed alias, leave the rest for the
    // driver's own std resolution.
    if let Some(replacement) = module.std_alias.get(head) {
        if replacement != head {
            edits.push(Edit {
                start: head_span.start,
                end: head_span.end,
                replacement: replacement.clone(),
            });
        }
        return;
    }

    // `Enum::Variant` where the enum is an own item or an imported
    // item alias.
    let own = module.items.get(head);
    let imported = module
        .bare_item
        .get(head)
        .and_then(|(key, item)| registry.get(key).and_then(|items| items.get(item)));
    if let Some(info) = own.or(imported) {
        if info.kind == ItemKindTag::Enum && segments.len() == 2 {
            if !info.variants.contains(&segments[1].0) && own.is_none() {
                error(
                    "NX0802",
                    format!("enum `{head}` has no variant `{}`", segments[1].0),
                    diagnostics,
                );
                return;
            }
            if info.mangled != *head {
                edits.push(Edit {
                    start: head_span.start,
                    end: head_span.end,
                    replacement: info.mangled.clone(),
                });
            }
        } else if own.is_some() {
            error(
                "NX0802",
                format!("`{head}` is not a module or enum type"),
                diagnostics,
            );
        } else {
            error(
                "NX0802",
                format!("`{path_text}` is an imported item, not a module"),
                diagnostics,
            );
        }
        return;
    }

    // A std item alias used as a path head (`len::x`): rename the
    // head and let the merged compile diagnose it, since the std
    // registry is the driver's business.
    if let Some(replacement) = module.bare.get(head) {
        edits.push(Edit {
            start: head_span.start,
            end: head_span.end,
            replacement: replacement.clone(),
        });
        return;
    }

    if head == "std" || project_stems.contains(head) {
        error(
            "NX0801",
            format!("module `{head}` is not imported; add `use {head}::...;` first"),
            diagnostics,
        );
    } else {
        error(
            "NX0801",
            format!("unknown module or type `{head}` in path `{path_text}`"),
            diagnostics,
        );
    }
}
