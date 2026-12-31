//! Multi-module compilation driver (Milestone 9, Stage 1).
//!
//! The driver loads an entry `.nx` file plus every module it reaches
//! through `use` declarations, merges the parsed ASTs into a single
//! [`Program`] for the existing semantic/HIR/MIR pipeline, and exposes
//! check/bytecode/native/VM entry points over the merged program.
//! The `nexac` CLI (Milestone 9 Stage 2, `cli/` crate) sits on top
//! of this API, supplying the entry path; NPMX (Stage 3,
//! `package-manager/` crate) supplies resolved path dependencies
//! as [`ModuleRoot`]s.
//!
//! # Module model
//!
//! * `use std::strings;` imports a standard-library module under the
//!   alias `strings`; call `strings::len(..)`. `use std;` also works
//!   (`std::strings::len(..)`).
//! * `use std::strings::len;` imports one item; call `len(..)`.
//!   `use std::strings::len as length;` renames it.
//! * `use helper;` / `use helper::item;` load the sibling file
//!   `helper.nx` next to the importing file. The `module` declaration
//!   inside must match the file name.
//! * Package roots are supplied programmatically ([`ModuleRoot`]:
//!   name -> directory containing `lib.nx` plus optional `<mod>.nx`
//!   submodule files). `use pkgname::item;` reads `lib.nx`;
//!   `use pkgname::submod::item;` reads `submod.nx`. When both a
//!   submodule file and a `lib.nx` item share a name, the submodule
//!   wins for `use pkgname::name;`.
//! * Only `pub` items are importable or referenceable from another
//!   module. Import cycles are allowed. The entry module's items are
//!   not mangled (`main` stays `main`) and the entry file is not
//!   itself importable.
//!
//! # Implementation
//!
//! Each file is parsed separately. Non-entry items are renamed with a
//! module-path prefix (`std::strings::len` becomes `std__strings__len`)
//! and every reference is rewritten to the mangled name: bare
//! own-module names, import aliases, `alias::item` paths, type paths,
//! struct literals, enum variant paths and patterns, and `impl` self
//! types. Local bindings shadow module items and are never rewritten.
//! `extern fn` and opaque FFI types keep their names, because those
//! are link/ABI names. Spans are offset per file so span-keyed
//! semantic maps cannot collide across files; [`LoadedProgram`]
//! keeps each file's [`SourceFile`] and renders diagnostics against
//! the file they came from. See ADR 0006 for the full design and its
//! limits.
//!
//! Driver/module diagnostics use the `NX08xx` range:
//! `NX0801` unknown module, `NX0802` unknown item, `NX0803` item is
//! not public (or not imported), `NX0804` module declaration
//! mismatch, `NX0805` conflicting import alias, `NX0806` file could
//! not be read, `NX0807` invalid module root configuration.

#![forbid(unsafe_code)]

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use nexa_bytecode::Module;
use nexa_llvm::{CompileError, CompileOptions, CompileOutput};
use nexa_mir::PipelineResult;
use nexa_parser::ast::{
    AttrArg, Attribute, Block, ClosureBody, ConstDecl, EnumDecl, Expr, ExprKind, FnDecl,
    GenericKind, GenericParam, Ident, ImplDecl, Item, ItemKind, MatchArm, MatchBody, Param,
    Path as AstPath, Pattern, PatternKind, Program, Stmt, StmtKind, StructDecl, TraitDecl, Type,
    TypeKind, UseDecl, Variant, VariantKind,
};
use nexa_source::{Diagnostic, Severity, SourceFile, Span};
use nexa_vm::{RunOutput, VmConfig, VmError};

/// A package module root supplied by the caller (NPMX supplies
/// one per resolved dependency): `name` is the first `use`
/// segment, `dir` contains
/// `lib.nx` and optional `<mod>.nx` submodule files.
#[derive(Clone, Debug)]
pub struct ModuleRoot {
    pub name: String,
    pub dir: PathBuf,
}

impl ModuleRoot {
    pub fn new(name: impl Into<String>, dir: impl Into<PathBuf>) -> Self {
        Self {
            name: name.into(),
            dir: dir.into(),
        }
    }
}

/// One loaded source file, with the span base its AST was offset by.
#[derive(Clone, Debug)]
pub struct LoadedFile {
    /// Module identity path, e.g. `["std", "strings"]`; empty for the
    /// entry module.
    pub module_path: Vec<String>,
    /// Human-readable file name for diagnostics.
    pub display_name: String,
    pub source: SourceFile,
    /// Offset added to every span from this file in the merged AST.
    pub base: u32,
}

/// A loaded multi-module program: the merged AST plus per-file
/// sources and load-time diagnostics (parse errors, module
/// resolution errors). Diagnostics carry offset spans; render them
/// with [`LoadedProgram::render_diagnostic`].
#[derive(Clone, Debug)]
pub struct LoadedProgram {
    pub program: Program,
    pub files: Vec<LoadedFile>,
    pub diagnostics: Vec<Diagnostic>,
    pub entry_path: PathBuf,
}

impl LoadedProgram {
    #[must_use]
    pub fn has_errors(&self) -> bool {
        self.diagnostics
            .iter()
            .any(|d| d.severity == Severity::Error)
    }

    /// Render a diagnostic (from loading, [`check`] or compilation)
    /// against the file its offset span belongs to.
    #[must_use]
    pub fn render_diagnostic(&self, diagnostic: &Diagnostic) -> String {
        let file = self
            .files
            .iter()
            .rev()
            .find(|file| {
                let start = diagnostic.span.start;
                start >= file.base
                    && u64::from(start) <= u64::from(file.base) + file.source.text().len() as u64
            })
            .or_else(|| self.files.first());
        match file {
            Some(file) => {
                let local = Diagnostic {
                    span: Span::new(
                        diagnostic.span.start.saturating_sub(file.base),
                        diagnostic.span.end.saturating_sub(file.base),
                    ),
                    ..diagnostic.clone()
                };
                local.render(&file.source)
            }
            None => format!(
                "{}[{}]: {}",
                diagnostic.severity, diagnostic.code, diagnostic.message
            ),
        }
    }
}

/// The embedded standard library: module name and source, in a stable
/// order. The same sources ship in the repository under `std/`.
pub const STDLIB_MODULES: &[(&str, &str)] = &[
    ("core", include_str!("../../../std/core.nx")),
    ("strings", include_str!("../../../std/strings.nx")),
    ("collections", include_str!("../../../std/collections.nx")),
    ("io", include_str!("../../../std/io.nx")),
    ("filesystem", include_str!("../../../std/filesystem.nx")),
    ("math", include_str!("../../../std/math.nx")),
    ("time", include_str!("../../../std/time.nx")),
    ("concurrency", include_str!("../../../std/concurrency.nx")),
    ("networking", include_str!("../../../std/networking.nx")),
    ("json", include_str!("../../../std/json.nx")),
    ("http", include_str!("../../../std/http.nx")),
    ("crypto", include_str!("../../../std/crypto.nx")),
    ("datetime", include_str!("../../../std/datetime.nx")),
    ("base64", include_str!("../../../std/base64.nx")),
    ("regex", include_str!("../../../std/regex.nx")),
    ("csv", include_str!("../../../std/csv.nx")),
    ("xml", include_str!("../../../std/xml.nx")),
    ("web", include_str!("../../../std/web.nx")),
    ("gui", include_str!("../../../std/gui.nx")),
    ("db", include_str!("../../../std/db.nx")),
    ("zip", include_str!("../../../std/zip.nx")),
    ("env", include_str!("../../../std/env.nx")),
    ("process", include_str!("../../../std/process.nx")),
    ("test", include_str!("../../../std/test.nx")),
    ("image", include_str!("../../../std/image.nx")),
    ("audio", include_str!("../../../std/audio.nx")),
    ("mail", include_str!("../../../std/mail.nx")),
];

/// Names of the standard-library modules (`std::<name>`).
#[must_use]
pub fn stdlib_module_names() -> Vec<&'static str> {
    STDLIB_MODULES.iter().map(|(name, _)| *name).collect()
}

fn stdlib_source(name: &str) -> Option<&'static str> {
    STDLIB_MODULES
        .iter()
        .find(|(module, _)| *module == name)
        .map(|(_, source)| *source)
}

/// Load a program from an entry file plus any package roots.
#[must_use]
pub fn load_program(entry_path: &Path, roots: &[ModuleRoot]) -> LoadedProgram {
    let dir = entry_path
        .parent()
        .map_or_else(|| PathBuf::from("."), Path::to_path_buf);
    let display = entry_path.display().to_string();
    match std::fs::read_to_string(entry_path) {
        Ok(text) => {
            let mut loader = Loader::new(roots);
            loader.add_entry(display, text, dir);
            loader.finish(entry_path.to_path_buf())
        }
        Err(error) => {
            let mut loader = Loader::new(roots);
            let index = loader.add_entry(display.clone(), String::new(), dir);
            loader.diagnostics.push((
                index,
                Diagnostic::error(
                    "NX0806",
                    format!("cannot read entry file `{display}`: {error}"),
                    Span::new(0, 0),
                ),
            ));
            loader.finish(entry_path.to_path_buf())
        }
    }
}

/// Load a program from entry source text. Sibling modules resolve
/// against `entry_dir` (the CLI's test harness, the REPL, and tests).
#[must_use]
pub fn load_program_str(
    entry_name: &str,
    entry_source: &str,
    entry_dir: &Path,
    roots: &[ModuleRoot],
) -> LoadedProgram {
    let mut loader = Loader::new(roots);
    loader.add_entry(
        entry_name.to_owned(),
        entry_source.to_owned(),
        entry_dir.to_path_buf(),
    );
    loader.finish(entry_dir.join(entry_name))
}

/// Run the full semantic/HIR/MIR pipeline over a loaded program.
/// Load diagnostics are included; when loading failed, the pipeline
/// is skipped and only load diagnostics are returned.
#[must_use]
pub fn check(loaded: &LoadedProgram) -> PipelineResult {
    if loaded.has_errors() {
        return PipelineResult {
            diagnostics: loaded.diagnostics.clone(),
            hir: None,
            mir: None,
        };
    }
    let mut result = nexa_mir::check_program(&loaded.program);
    if !loaded.diagnostics.is_empty() {
        let mut diagnostics = loaded.diagnostics.clone();
        diagnostics.extend(result.diagnostics);
        result.diagnostics = diagnostics;
    }
    result
}

/// Compile a loaded program to a verified bytecode module for the VM.
/// FFI use is rejected for the VM target (`NX0401`).
///
/// # Errors
/// Returns the diagnostics that stopped compilation.
pub fn compile_to_bytecode(loaded: &LoadedProgram) -> Result<Module, Vec<Diagnostic>> {
    let result = check(loaded);
    if result.has_errors() {
        return Err(result.diagnostics);
    }
    let Some(mir) = result.mir else {
        return Err(result.diagnostics);
    };
    let analysis = nexa_semantic::analyze(&loaded.program);
    let target = nexa_ffi::check_target(nexa_ffi::Target::Vm, &loaded.program, &analysis);
    if target.iter().any(|d| d.severity == Severity::Error) {
        return Err(target);
    }
    let files = &loaded.files;
    nexa_bytecode::compile_mir_mapped(&mir, &|span| {
        let offset = span.start;
        let file = files
            .iter()
            .rev()
            .find(|file| {
                offset >= file.base
                    && u64::from(offset) <= u64::from(file.base) + file.source.text().len() as u64
            })
            .or_else(|| files.first());
        file.map_or((1, 1), |file| {
            file.source.line_col(offset.saturating_sub(file.base))
        })
    })
}

/// Compile a loaded program to a native executable via LLVM/clang.
///
/// # Errors
/// Returns [`CompileError`] with diagnostics or a tool failure.
pub fn compile_native(
    loaded: &LoadedProgram,
    options: &CompileOptions,
) -> Result<CompileOutput, CompileError> {
    let result = check(loaded);
    if result.has_errors() {
        return Err(CompileError::Diagnostics(result.diagnostics));
    }
    let Some(mir) = result.mir else {
        return Err(CompileError::Diagnostics(result.diagnostics));
    };
    nexa_llvm::compile_mir(&mir, options)
}

/// Compile and run a loaded program on the VM. Host IO (args, stdin
/// lines) is supplied through `config`.
///
/// # Errors
/// Returns [`VmError::Diagnostics`] when compilation fails, or the
/// runtime error that stopped execution.
pub fn run_vm(loaded: &LoadedProgram, config: VmConfig) -> Result<RunOutput, VmError> {
    let module = compile_to_bytecode(loaded).map_err(VmError::Diagnostics)?;
    nexa_vm::run_module(&module, config)
}

// ---------------------------------------------------------------------
// Loading
// ---------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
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

#[derive(Clone, Debug)]
struct ItemInfo {
    mangled: String,
    public: bool,
    kind: ItemKindTag,
    variants: Vec<String>,
}

#[derive(Clone, Debug)]
enum UseTarget {
    Module(Vec<String>),
    Item(Vec<String>, String),
}

#[derive(Clone, Debug)]
struct Import {
    alias: String,
    target: UseTarget,
    span: Span,
}

struct ModuleData {
    path: Vec<String>,
    display_name: String,
    source: SourceFile,
    program: Program,
    /// Directory sibling modules resolve against; `None` for std.
    dir: Option<PathBuf>,
    /// Package this module belongs to, for sibling identity.
    package: Option<String>,
    imports: Vec<Import>,
}

struct Loader {
    roots: Vec<ModuleRoot>,
    modules: Vec<ModuleData>,
    by_path: HashMap<Vec<String>, usize>,
    /// Diagnostics with the module index they belong to; spans are
    /// local to that module until `finish` offsets them.
    diagnostics: Vec<(usize, Diagnostic)>,
    root_errors: Vec<Diagnostic>,
}

fn mangle(module: &[String], name: &str) -> String {
    if module.is_empty() {
        name.to_owned()
    } else {
        format!("{}__{name}", module.join("__"))
    }
}

impl Loader {
    fn new(roots: &[ModuleRoot]) -> Self {
        let mut root_errors = Vec::new();
        let mut seen = HashSet::new();
        for root in roots {
            if root.name == "std" {
                root_errors.push(Diagnostic::error(
                    "NX0807",
                    "module root name `std` is reserved for the standard library",
                    Span::new(0, 0),
                ));
            } else if !seen.insert(root.name.clone()) {
                root_errors.push(Diagnostic::error(
                    "NX0807",
                    format!("duplicate module root `{}`", root.name),
                    Span::new(0, 0),
                ));
            }
        }
        Self {
            roots: roots.to_vec(),
            modules: Vec::new(),
            by_path: HashMap::new(),
            diagnostics: Vec::new(),
            root_errors,
        }
    }

    fn add_entry(&mut self, display_name: String, text: String, dir: PathBuf) -> usize {
        let source = SourceFile::new(display_name.clone(), text);
        let parsed = nexa_parser::parse(&source);
        let (program, diagnostics) = (parsed.program, parsed.diagnostics);
        let index = self.modules.len();
        for diagnostic in diagnostics {
            self.diagnostics.push((index, diagnostic));
        }
        self.by_path.insert(Vec::new(), index);
        self.modules.push(ModuleData {
            path: Vec::new(),
            display_name,
            source,
            program,
            dir: Some(dir),
            package: None,
            imports: Vec::new(),
        });
        index
    }

    /// Load (or return the already-loaded) module at `path`, reading
    /// `display_name`/`text` and checking the module declaration.
    fn ensure_module(
        &mut self,
        path: Vec<String>,
        display_name: String,
        text: String,
        dir: Option<PathBuf>,
        package: Option<String>,
    ) -> usize {
        if let Some(index) = self.by_path.get(&path) {
            return *index;
        }
        let source = SourceFile::new(display_name.clone(), text);
        let parsed = nexa_parser::parse(&source);
        let (program, diagnostics) = (parsed.program, parsed.diagnostics);
        let index = self.modules.len();
        for diagnostic in diagnostics {
            self.diagnostics.push((index, diagnostic));
        }
        if let Some(expected) = path.last() {
            if program.module.name != *expected {
                self.diagnostics.push((
                    index,
                    Diagnostic::error(
                        "NX0804",
                        format!(
                            "module declaration `{}` does not match expected module `{expected}`",
                            program.module.name
                        ),
                        program.module.span,
                    ),
                ));
            }
        }
        self.by_path.insert(path.clone(), index);
        self.modules.push(ModuleData {
            path,
            display_name,
            source,
            program,
            dir,
            package,
            imports: Vec::new(),
        });
        index
    }

    fn ensure_std(&mut self, name: &str) -> Option<usize> {
        if name.is_empty() {
            // The virtual `std` root: `use std;` then `std::strings::len`.
            return Some(self.ensure_module(
                vec!["std".to_owned()],
                "std".to_owned(),
                "module std;\n".to_owned(),
                None,
                None,
            ));
        }
        let source = stdlib_source(name)?;
        Some(self.ensure_module(
            vec!["std".to_owned(), name.to_owned()],
            format!("std/{name}.nx"),
            source.to_owned(),
            None,
            None,
        ))
    }

    fn root(&self, name: &str) -> Option<&ModuleRoot> {
        self.roots.iter().find(|root| root.name == name)
    }

    /// Whether a package module file exists: `lib.nx` for `[pkg]`,
    /// `<mod>.nx` for `[pkg, mod]`.
    fn package_module_file(&self, path: &[String]) -> Option<PathBuf> {
        let root = self.root(path.first()?)?;
        let file = match path.len() {
            1 => root.dir.join("lib.nx"),
            2 => root.dir.join(format!("{}.nx", path[1])),
            _ => return None,
        };
        file.is_file().then_some(file)
    }

    fn load_file_module(
        &mut self,
        importer: usize,
        path: Vec<String>,
        file: &Path,
        dir: Option<PathBuf>,
        package: Option<String>,
        span: Span,
    ) -> Option<usize> {
        if let Some(index) = self.by_path.get(&path) {
            return Some(*index);
        }
        match std::fs::read_to_string(file) {
            Ok(text) => {
                Some(self.ensure_module(path, file.display().to_string(), text, dir, package))
            }
            Err(error) => {
                self.diagnostics.push((
                    importer,
                    Diagnostic::error(
                        "NX0806",
                        format!("cannot read module file `{}`: {error}", file.display()),
                        span,
                    ),
                ));
                None
            }
        }
    }

    /// Resolve one `use` declaration from `importer`, loading the
    /// target module. Returns the import binding, or `None` after
    /// recording a diagnostic.
    #[allow(clippy::too_many_lines)]
    fn resolve_use(&mut self, importer: usize, decl: &UseDecl, span: Span) -> Option<Import> {
        let segments: Vec<String> = decl.path.segments.iter().map(|s| s.name.clone()).collect();
        let first = segments.first()?.clone();
        let alias = decl.alias.as_ref().map_or_else(
            || segments.last().cloned().unwrap_or_default(),
            |a| a.name.clone(),
        );

        // std::...
        if first == "std" {
            return match segments.len() {
                1 => {
                    self.ensure_std("");
                    // `use std;` makes every std submodule reachable
                    // as `std::<module>::<item>`, so load them all.
                    for name in stdlib_module_names() {
                        self.ensure_std(name);
                    }
                    Some(Import {
                        alias,
                        target: UseTarget::Module(vec!["std".to_owned()]),
                        span,
                    })
                }
                2 => {
                    if self.ensure_std(&segments[1]).is_some() {
                        Some(Import {
                            alias,
                            target: UseTarget::Module(vec!["std".to_owned(), segments[1].clone()]),
                            span,
                        })
                    } else {
                        self.diagnostics.push((
                            importer,
                            Diagnostic::error(
                                "NX0801",
                                format!(
                                    "unknown module `std::{}` (standard library modules: {})",
                                    segments[1],
                                    stdlib_module_names().join(", ")
                                ),
                                span,
                            ),
                        ));
                        None
                    }
                }
                3 => {
                    if self.ensure_std(&segments[1]).is_some() {
                        Some(Import {
                            alias,
                            target: UseTarget::Item(
                                vec!["std".to_owned(), segments[1].clone()],
                                segments[2].clone(),
                            ),
                            span,
                        })
                    } else {
                        self.diagnostics.push((
                            importer,
                            Diagnostic::error(
                                "NX0801",
                                format!("unknown module `std::{}`", segments[1]),
                                span,
                            ),
                        ));
                        None
                    }
                }
                _ => {
                    self.diagnostics.push((
                        importer,
                        Diagnostic::error(
                            "NX0802",
                            format!(
                                "invalid import `{}`: expected `std::<module>` or `std::<module>::<item>`",
                                segments.join("::")
                            ),
                            span,
                        ),
                    ));
                    None
                }
            };
        }

        // Sibling file next to the importer shadows package roots.
        let importer_dir = self.modules[importer].dir.clone();
        let importer_package = self.modules[importer].package.clone();
        if let Some(dir) = &importer_dir {
            let sibling = dir.join(format!("{first}.nx"));
            if sibling.is_file() {
                let path = match &importer_package {
                    Some(package) => vec![package.clone(), first.clone()],
                    None => vec![first.clone()],
                };
                let index = self.load_file_module(
                    importer,
                    path.clone(),
                    &sibling,
                    Some(dir.clone()),
                    importer_package.clone(),
                    span,
                )?;
                let _ = index;
                return match segments.len() {
                    1 => Some(Import {
                        alias,
                        target: UseTarget::Module(path),
                        span,
                    }),
                    2 => Some(Import {
                        alias,
                        target: UseTarget::Item(path, segments[1].clone()),
                        span,
                    }),
                    _ => {
                        self.diagnostics.push((
                            importer,
                            Diagnostic::error(
                                "NX0802",
                                format!(
                                    "invalid import `{}`: expected `<module>` or `<module>::<item>`",
                                    segments.join("::")
                                ),
                                span,
                            ),
                        ));
                        None
                    }
                };
            }
        }

        // Package root: longest existing module prefix wins.
        if self.root(&first).is_some() {
            let root_dir = self.root(&first).map(|root| root.dir.clone());
            let mut module_path = vec![first.clone()];
            if segments.len() >= 2 {
                let candidate = vec![first.clone(), segments[1].clone()];
                if self.package_module_file(&candidate).is_some() {
                    module_path = candidate;
                }
            }
            let Some(file) = self.package_module_file(&module_path) else {
                self.diagnostics.push((
                    importer,
                    Diagnostic::error(
                        "NX0801",
                        format!(
                            "package `{first}` has no `{}` in `{}`",
                            if module_path.len() == 1 {
                                "lib.nx".to_owned()
                            } else {
                                format!("{}.nx", module_path[1])
                            },
                            root_dir
                                .as_ref()
                                .map_or_else(String::new, |dir| dir.display().to_string())
                        ),
                        span,
                    ),
                ));
                return None;
            };
            self.load_file_module(
                importer,
                module_path.clone(),
                &file,
                root_dir.clone(),
                Some(first.clone()),
                span,
            )?;
            // A package reference makes its submodules reachable as
            // `<package>::<module>::<item>`, so load every submodule
            // file in the root directory.
            if let Some(dir) = &root_dir {
                if let Ok(entries) = std::fs::read_dir(dir) {
                    let mut submodules: Vec<PathBuf> = entries
                        .filter_map(Result::ok)
                        .map(|entry| entry.path())
                        .filter(|path| {
                            path.extension().is_some_and(|ext| ext == "nx")
                                && path.file_stem().is_some_and(|stem| stem != "lib")
                        })
                        .collect();
                    submodules.sort();
                    for submodule in submodules {
                        if let Some(stem) = submodule.file_stem().and_then(|s| s.to_str()) {
                            let path = vec![first.clone(), stem.to_owned()];
                            self.load_file_module(
                                importer,
                                path,
                                &submodule,
                                Some(dir.clone()),
                                Some(first.clone()),
                                span,
                            );
                        }
                    }
                }
            }
            let rest = &segments[module_path.len()..];
            return match rest.len() {
                0 => Some(Import {
                    alias,
                    target: UseTarget::Module(module_path),
                    span,
                }),
                1 => Some(Import {
                    alias,
                    target: UseTarget::Item(module_path, rest[0].clone()),
                    span,
                }),
                _ => {
                    self.diagnostics.push((
                        importer,
                        Diagnostic::error(
                            "NX0802",
                            format!(
                                "invalid import `{}`: expected `<package>::<item>` or `<package>::<module>::<item>`",
                                segments.join("::")
                            ),
                            span,
                        ),
                    ));
                    None
                }
            };
        }

        self.diagnostics.push((
            importer,
            Diagnostic::error(
                "NX0801",
                format!(
                    "unknown module `{first}`: no sibling file `{first}.nx`, no package root named `{first}`, and it is not `std`"
                ),
                span,
            ),
        ));
        None
    }

    fn finish(mut self, entry_path: PathBuf) -> LoadedProgram {
        for error in std::mem::take(&mut self.root_errors) {
            self.diagnostics.push((0, error));
        }
        // Discover modules breadth-first; cycles terminate because
        // each module path loads once.
        let mut queue = 0;
        while queue < self.modules.len() {
            let uses: Vec<(UseDecl, Span)> = self.modules[queue]
                .program
                .items
                .iter()
                .filter_map(|item| match &item.kind {
                    ItemKind::Use(decl) => Some((decl.clone(), item.span)),
                    _ => None,
                })
                .collect();
            let mut imports = Vec::new();
            for (decl, span) in &uses {
                if let Some(import) = self.resolve_use(queue, decl, *span) {
                    imports.push(import);
                }
            }
            self.modules[queue].imports = imports;
            queue += 1;
        }

        let registry = build_registry(&self.modules);
        validate_imports(&mut self, &registry);

        // Assign span bases in load order.
        let mut files = Vec::new();
        let mut base: u32 = 0;
        for module in &self.modules {
            files.push(LoadedFile {
                module_path: module.path.clone(),
                display_name: module.display_name.clone(),
                source: module.source.clone(),
                base,
            });
            base = base
                .saturating_add(u32::try_from(module.source.text().len()).unwrap_or(u32::MAX) + 1);
        }

        // Rewrite and merge.
        let mut merged_items: Vec<Item> = Vec::new();
        let mut module_ident = self.modules[0].program.module.clone();
        for (index, module) in self.modules.iter().enumerate() {
            let mut rewriter = Rewriter {
                module: module.path.clone(),
                imports: &module.imports,
                registry: &registry,
                scopes: vec![HashSet::new()],
                diagnostics: Vec::new(),
            };
            let mut program = module.program.clone();
            rewriter.rewrite_program(&mut program);
            for diagnostic in rewriter.diagnostics {
                self.diagnostics.push((index, diagnostic));
            }
            shift_program(&mut program, files[index].base);
            if index == 0 {
                module_ident = program.module.clone();
            }
            merged_items.extend(program.items);
        }
        let entry_span = self.modules[0].program.span;
        let program = Program {
            module: module_ident,
            items: merged_items,
            span: entry_span,
        };

        let mut diagnostics: Vec<Diagnostic> = self
            .diagnostics
            .into_iter()
            .map(|(index, mut diagnostic)| {
                let base = files.get(index).map_or(0, |file| file.base);
                diagnostic.span = Span::new(
                    diagnostic.span.start.saturating_add(base),
                    diagnostic.span.end.saturating_add(base),
                );
                diagnostic
            })
            .collect();
        diagnostics.sort_by_key(|diagnostic| diagnostic.span.start);

        LoadedProgram {
            program,
            files,
            diagnostics,
            entry_path,
        }
    }
}

type Registry = HashMap<Vec<String>, HashMap<String, ItemInfo>>;

fn build_registry(modules: &[ModuleData]) -> Registry {
    let mut registry = Registry::new();
    for module in modules {
        let mut items: HashMap<String, ItemInfo> = HashMap::new();
        let insert = |items: &mut HashMap<String, ItemInfo>,
                      name: &str,
                      public: bool,
                      kind: ItemKindTag,
                      variants: Vec<String>| {
            let mangled = match kind {
                ItemKindTag::ExternFn | ItemKindTag::Opaque => name.to_owned(),
                _ => mangle(&module.path, name),
            };
            items.entry(name.to_owned()).or_insert(ItemInfo {
                mangled,
                public,
                kind,
                variants,
            });
        };
        for item in &module.program.items {
            match &item.kind {
                ItemKind::Fn(decl) => {
                    insert(
                        &mut items,
                        &decl.name.name,
                        item.public,
                        ItemKindTag::Fn,
                        Vec::new(),
                    );
                }
                ItemKind::Struct(decl) => insert(
                    &mut items,
                    &decl.name.name,
                    item.public,
                    ItemKindTag::Struct,
                    Vec::new(),
                ),
                ItemKind::Enum(decl) => insert(
                    &mut items,
                    &decl.name.name,
                    item.public,
                    ItemKindTag::Enum,
                    decl.variants.iter().map(|v| v.name.name.clone()).collect(),
                ),
                ItemKind::Trait(decl) => insert(
                    &mut items,
                    &decl.name.name,
                    item.public,
                    ItemKindTag::Trait,
                    Vec::new(),
                ),
                ItemKind::Const(decl) => insert(
                    &mut items,
                    &decl.name.name,
                    item.public,
                    ItemKindTag::Const,
                    Vec::new(),
                ),
                ItemKind::Resource(decl) => insert(
                    &mut items,
                    &decl.name.name,
                    item.public,
                    ItemKindTag::Resource,
                    Vec::new(),
                ),
                ItemKind::ExternBlock(block) => {
                    for function in &block.functions {
                        insert(
                            &mut items,
                            &function.name.name,
                            item.public,
                            ItemKindTag::ExternFn,
                            Vec::new(),
                        );
                    }
                    for opaque in &block.opaque_types {
                        insert(
                            &mut items,
                            &opaque.name,
                            item.public,
                            ItemKindTag::Opaque,
                            Vec::new(),
                        );
                    }
                }
                ItemKind::Use(_) | ItemKind::Impl(_) => {}
            }
        }
        registry.insert(module.path.clone(), items);
    }
    registry
}

fn validate_imports(loader: &mut Loader, registry: &Registry) {
    for index in 0..loader.modules.len() {
        let own_items: HashSet<String> = registry
            .get(&loader.modules[index].path)
            .map(|items| items.keys().cloned().collect())
            .unwrap_or_default();
        let mut aliases: HashSet<String> = HashSet::new();
        let imports = loader.modules[index].imports.clone();
        for import in &imports {
            if !aliases.insert(import.alias.clone()) {
                loader.diagnostics.push((
                    index,
                    Diagnostic::error(
                        "NX0805",
                        format!("duplicate import alias `{}`", import.alias),
                        import.span,
                    ),
                ));
            } else if own_items.contains(&import.alias) {
                loader.diagnostics.push((
                    index,
                    Diagnostic::error(
                        "NX0805",
                        format!(
                            "import alias `{}` conflicts with an item defined in this module",
                            import.alias
                        ),
                        import.span,
                    ),
                ));
            }
            if let UseTarget::Item(module, name) = &import.target {
                match registry.get(module).and_then(|items| items.get(name)) {
                    None => loader.diagnostics.push((
                        index,
                        Diagnostic::error(
                            "NX0802",
                            format!("module `{}` has no item `{name}`", module.join("::")),
                            import.span,
                        ),
                    )),
                    Some(info) => {
                        if !info.public && *module != loader.modules[index].path {
                            loader.diagnostics.push((
                                index,
                                Diagnostic::error(
                                    "NX0803",
                                    format!(
                                        "item `{name}` in module `{}` is not public",
                                        module.join("::")
                                    ),
                                    import.span,
                                ),
                            ));
                        }
                    }
                }
            }
        }
    }
}

// ---------------------------------------------------------------------
// Reference rewriting
// ---------------------------------------------------------------------

const BUILTIN_TYPES: &[&str] = &[
    "i8", "i16", "i32", "i64", "u8", "u16", "u32", "u64", "f32", "f64", "bool", "char", "String",
    "Unit", "Vector", "Channel", "Task", "Option", "Result", "Self",
];

const BUILTIN_VALUES: &[&str] = &[
    "print",
    "panic",
    "is_null",
    "sleep_ms",
    "yield_now",
    "channel",
    "channel_bounded",
    "null",
    "None",
    "Some",
    "Ok",
    "Err",
];

struct Rewriter<'a> {
    module: Vec<String>,
    imports: &'a [Import],
    registry: &'a Registry,
    scopes: Vec<HashSet<String>>,
    diagnostics: Vec<Diagnostic>,
}

impl Rewriter<'_> {
    fn error(&mut self, code: &'static str, message: String, span: Span) {
        self.diagnostics
            .push(Diagnostic::error(code, message, span));
    }

    fn is_local(&self, name: &str) -> bool {
        self.scopes.iter().rev().any(|scope| scope.contains(name))
    }

    fn bind(&mut self, name: &str) {
        if let Some(scope) = self.scopes.last_mut() {
            scope.insert(name.to_owned());
        }
    }

    fn own_item(&self, name: &str) -> Option<&ItemInfo> {
        self.registry.get(&self.module)?.get(name)
    }

    fn import_alias(&self, name: &str) -> Option<&Import> {
        self.imports.iter().find(|import| import.alias == name)
    }

    /// The enum in this module that declares variant `name`, if any.
    fn own_variant_enum(&self, name: &str) -> Option<String> {
        let items = self.registry.get(&self.module)?;
        items
            .values()
            .find(|info| info.kind == ItemKindTag::Enum && info.variants.iter().any(|v| v == name))
            .map(|info| info.mangled.clone())
    }

    fn item_info(&self, module: &[String], name: &str) -> Option<&ItemInfo> {
        self.registry.get(module)?.get(name)
    }

    /// Check visibility for an item reached through a module path.
    fn check_visible(&mut self, module: &[String], name: &str, info: &ItemInfo, span: Span) {
        if !info.public && module != self.module.as_slice() {
            self.error(
                "NX0803",
                format!(
                    "item `{name}` in module `{}` is not public",
                    module.join("::")
                ),
                span,
            );
        }
    }

    /// Resolve a path to its rewritten form. `value` distinguishes
    /// expression/pattern paths (variants allowed) from type paths.
    /// Returns `None` to leave the path unchanged (locals, builtins,
    /// and names semantic analysis will diagnose).
    #[allow(clippy::too_many_lines)]
    fn resolve_path(&mut self, path: &AstPath, value: bool) -> Option<Vec<String>> {
        let segments: Vec<String> = path.segments.iter().map(|s| s.name.clone()).collect();
        let span = path.span;
        if segments.len() == 1 {
            let name = &segments[0];
            if value && self.is_local(name) {
                return None;
            }
            if let Some(import) = self.import_alias(name).cloned() {
                return match &import.target {
                    UseTarget::Item(module, item) => self
                        .item_info(module, item)
                        .map(|info| vec![info.mangled.clone()]),
                    UseTarget::Module(_) => {
                        self.error(
                            "NX0802",
                            format!("`{name}` is a module, not a value or type"),
                            span,
                        );
                        None
                    }
                };
            }
            if let Some(info) = self.own_item(name) {
                return Some(vec![info.mangled.clone()]);
            }
            if value {
                if let Some(enum_mangled) = self.own_variant_enum(name) {
                    return Some(vec![enum_mangled, name.clone()]);
                }
                if BUILTIN_VALUES.contains(&name.as_str())
                    || nexa_semantic::intrinsics::lookup(name).is_some()
                    || nexa_semantic::intrinsics::generic_vec_op(name).is_some()
                {
                    return None;
                }
                // A variant of some other module's enum used bare:
                // it is not in scope without importing the enum.
                let foreign = self.registry.iter().any(|(module, items)| {
                    module != &self.module
                        && items.values().any(|info| {
                            info.kind == ItemKindTag::Enum
                                && info.variants.iter().any(|v| v == name)
                        })
                });
                if foreign {
                    self.error(
                        "NX0803",
                        format!("variant `{name}` is not in scope; import its enum type first"),
                        span,
                    );
                }
                return None;
            }
            if BUILTIN_TYPES.contains(&name.as_str()) {
                return None;
            }
            return None;
        }

        // Multi-segment paths.
        let first = segments[0].clone();
        if let Some(import) = self.import_alias(&first).cloned() {
            return match &import.target {
                UseTarget::Module(base) => {
                    self.resolve_in_module(base.clone(), &segments[1..], span)
                }
                UseTarget::Item(module, item) => {
                    let info = self.item_info(module, item)?.clone();
                    if segments.len() == 2 && info.kind == ItemKindTag::Enum {
                        if info.variants.contains(&segments[1]) {
                            Some(vec![info.mangled.clone(), segments[1].clone()])
                        } else {
                            self.error(
                                "NX0802",
                                format!("enum `{item}` has no variant `{}`", segments[1]),
                                span,
                            );
                            None
                        }
                    } else {
                        self.error(
                            "NX0802",
                            format!(
                                "`{}` is an imported item, not a module",
                                segments.join("::")
                            ),
                            span,
                        );
                        None
                    }
                }
            };
        }
        if let Some(info) = self.own_item(&first).cloned() {
            if segments.len() == 2 && info.kind == ItemKindTag::Enum {
                // Rename the enum even for an unknown variant so
                // semantic analysis reports it precisely.
                return Some(vec![info.mangled.clone(), segments[1].clone()]);
            }
            self.error(
                "NX0802",
                format!("`{first}` is not a module or enum type"),
                span,
            );
            return None;
        }
        if first == "std"
            || self
                .registry
                .keys()
                .any(|module| module.first() == Some(&first))
        {
            self.error(
                "NX0801",
                format!("module `{first}` is not imported; add `use {first}::...;` first"),
                span,
            );
        } else {
            self.error(
                "NX0801",
                format!(
                    "unknown module or type `{first}` in path `{}`",
                    segments.join("::")
                ),
                span,
            );
        }
        None
    }

    /// Resolve `rest` inside module `base`, walking submodules.
    fn resolve_in_module(
        &mut self,
        mut base: Vec<String>,
        rest: &[String],
        span: Span,
    ) -> Option<Vec<String>> {
        let mut rest = rest;
        while rest.len() > 1 {
            let mut candidate = base.clone();
            candidate.push(rest[0].clone());
            if self.registry.contains_key(&candidate) {
                base = candidate;
                rest = &rest[1..];
            } else {
                break;
            }
        }
        match rest.len() {
            1 => {
                let mut candidate = base.clone();
                candidate.push(rest[0].clone());
                if self.registry.contains_key(&candidate) {
                    self.error(
                        "NX0802",
                        format!("`{}` is a module, not a value or type", rest[0]),
                        span,
                    );
                    return None;
                }
                if let Some(info) = self.item_info(&base, &rest[0]).cloned() {
                    self.check_visible(&base, &rest[0], &info, span);
                    Some(vec![info.mangled.clone()])
                } else {
                    self.error(
                        "NX0802",
                        format!("module `{}` has no item `{}`", base.join("::"), rest[0]),
                        span,
                    );
                    None
                }
            }
            2 => match self.item_info(&base, &rest[0]).cloned() {
                Some(info) if info.kind == ItemKindTag::Enum => {
                    self.check_visible(&base, &rest[0], &info, span);
                    if info.variants.contains(&rest[1]) {
                        Some(vec![info.mangled.clone(), rest[1].clone()])
                    } else {
                        self.error(
                            "NX0802",
                            format!("enum `{}` has no variant `{}`", rest[0], rest[1]),
                            span,
                        );
                        None
                    }
                }
                _ => {
                    self.error(
                        "NX0802",
                        format!(
                            "module `{}` has no item `{}`",
                            base.join("::"),
                            rest.join("::")
                        ),
                        span,
                    );
                    None
                }
            },
            _ => {
                self.error(
                    "NX0802",
                    format!("path `{}` is too deep", rest.join("::")),
                    span,
                );
                None
            }
        }
    }

    fn rewrite_path(&mut self, path: &mut AstPath, value: bool) {
        if let Some(segments) = self.resolve_path(path, value) {
            let span = path.span;
            path.segments = segments
                .into_iter()
                .map(|name| Ident { name, span })
                .collect();
        }
    }

    fn rewrite_program(&mut self, program: &mut Program) {
        program
            .items
            .retain(|item| !matches!(item.kind, ItemKind::Use(_)));
        for item in &mut program.items {
            self.rewrite_item(item);
        }
    }

    fn rename_item(&self, name: &mut Ident, keep: bool) {
        if !keep {
            name.name = mangle(&self.module, &name.name);
        }
    }

    fn rewrite_item(&mut self, item: &mut Item) {
        match &mut item.kind {
            ItemKind::Use(_) => {}
            ItemKind::Fn(decl) => {
                self.rename_item(&mut decl.name, false);
                self.rewrite_fn(decl);
            }
            ItemKind::Struct(decl) => {
                self.rename_item(&mut decl.name, false);
                self.rewrite_struct(decl);
            }
            ItemKind::Enum(decl) => {
                self.rename_item(&mut decl.name, false);
                self.rewrite_enum(decl);
            }
            ItemKind::Trait(decl) => {
                self.rename_item(&mut decl.name, false);
                self.rewrite_trait(decl);
            }
            ItemKind::Const(decl) => {
                self.rename_item(&mut decl.name, false);
                self.rewrite_const(decl);
            }
            ItemKind::Resource(decl) => {
                self.rename_item(&mut decl.name, false);
                // Resource entries are literals; nothing to rewrite.
            }
            ItemKind::ExternBlock(block) => {
                // Link names: never mangled.
                for function in &mut block.functions {
                    for param in &mut function.params {
                        self.rewrite_param(param);
                    }
                    if let Some(ret) = &mut function.return_type {
                        self.rewrite_type(ret);
                    }
                }
            }
            ItemKind::Impl(decl) => self.rewrite_impl(decl),
        }
    }

    fn rewrite_fn(&mut self, decl: &mut FnDecl) {
        for generic in &mut decl.generics {
            if let GenericKind::Type { bounds, .. } = &mut generic.kind {
                for bound in bounds {
                    if !matches!(bound.last(), "Ord" | "Eq") {
                        self.rewrite_path(bound, false);
                    }
                }
            }
        }
        for param in &mut decl.params {
            self.rewrite_param(param);
        }
        if let Some(ret) = &mut decl.return_type {
            self.rewrite_type(ret);
        }
        self.scopes.push(HashSet::new());
        for param in &decl.params {
            self.bind(&param.name.name.clone());
        }
        self.rewrite_block(&mut decl.body);
        self.scopes.pop();
    }

    fn rewrite_param(&mut self, param: &mut Param) {
        self.rewrite_type(&mut param.ty);
    }

    fn rewrite_struct(&mut self, decl: &mut StructDecl) {
        for generic in &mut decl.generics {
            if let GenericKind::Type { bounds, .. } = &mut generic.kind {
                for bound in bounds {
                    if !matches!(bound.last(), "Ord" | "Eq") {
                        self.rewrite_path(bound, false);
                    }
                }
            }
        }
        for field in &mut decl.fields {
            self.rewrite_type(&mut field.ty);
        }
    }

    fn rewrite_enum(&mut self, decl: &mut EnumDecl) {
        for generic in &mut decl.generics {
            if let GenericKind::Type { bounds, .. } = &mut generic.kind {
                for bound in bounds {
                    if !matches!(bound.last(), "Ord" | "Eq") {
                        self.rewrite_path(bound, false);
                    }
                }
            }
        }
        for variant in &mut decl.variants {
            self.rewrite_variant(variant);
        }
    }

    fn rewrite_variant(&mut self, variant: &mut Variant) {
        match &mut variant.kind {
            VariantKind::Unit => {}
            VariantKind::Tuple(types) => {
                for ty in types {
                    self.rewrite_type(ty);
                }
            }
            VariantKind::Struct(fields) => {
                for field in fields {
                    self.rewrite_type(&mut field.ty);
                }
            }
        }
    }

    fn rewrite_trait(&mut self, decl: &mut TraitDecl) {
        for generic in &mut decl.generics {
            if let GenericKind::Type { bounds, .. } = &mut generic.kind {
                for bound in bounds {
                    if !matches!(bound.last(), "Ord" | "Eq") {
                        self.rewrite_path(bound, false);
                    }
                }
            }
        }
        for method in &mut decl.methods {
            for param in &mut method.params {
                self.rewrite_param(param);
            }
            if let Some(ret) = &mut method.return_type {
                self.rewrite_type(ret);
            }
        }
    }

    fn rewrite_const(&mut self, decl: &mut ConstDecl) {
        self.rewrite_type(&mut decl.ty);
        self.rewrite_expr(&mut decl.value);
    }

    fn rewrite_impl(&mut self, decl: &mut ImplDecl) {
        for generic in &mut decl.generics {
            if let GenericKind::Type { bounds, .. } = &mut generic.kind {
                for bound in bounds {
                    if !matches!(bound.last(), "Ord" | "Eq") {
                        self.rewrite_path(bound, false);
                    }
                }
            }
        }
        if let Some(trait_path) = &mut decl.trait_path {
            self.rewrite_path(trait_path, false);
        }
        self.rewrite_type(&mut decl.self_type);
        for method in &mut decl.methods {
            self.rewrite_fn(method);
        }
    }

    fn rewrite_type(&mut self, ty: &mut Type) {
        match &mut ty.kind {
            TypeKind::Named { path, args } => {
                self.rewrite_path(path, false);
                for arg in args {
                    self.rewrite_type(arg);
                }
            }
            TypeKind::Reference { inner, .. }
            | TypeKind::Pointer { inner, .. }
            | TypeKind::Array { element: inner, .. } => self.rewrite_type(inner),
            TypeKind::Tuple(elements) => {
                for element in elements {
                    self.rewrite_type(element);
                }
            }
            TypeKind::Unit => {}
            TypeKind::Dyn { trait_path } => self.rewrite_path(trait_path, false),
            TypeKind::FnPointer { params, ret, .. } => {
                for param in params {
                    self.rewrite_type(param);
                }
                self.rewrite_type(ret);
            }
        }
    }

    fn rewrite_block(&mut self, block: &mut Block) {
        self.scopes.push(HashSet::new());
        for stmt in &mut block.statements {
            self.rewrite_stmt(stmt);
        }
        if let Some(tail) = &mut block.tail {
            self.rewrite_expr(tail);
        }
        self.scopes.pop();
    }

    fn rewrite_stmt(&mut self, stmt: &mut Stmt) {
        match &mut stmt.kind {
            StmtKind::Let {
                name, ty, value, ..
            } => {
                if let Some(ty) = ty {
                    self.rewrite_type(ty);
                }
                self.rewrite_expr(value);
                self.bind(&name.name.clone());
            }
            StmtKind::Return(value) => {
                if let Some(value) = value {
                    self.rewrite_expr(value);
                }
            }
            StmtKind::Break | StmtKind::Continue => {}
            StmtKind::Expr(expr) => self.rewrite_expr(expr),
        }
    }

    fn rewrite_pattern(&mut self, pattern: &mut Pattern, bindings: &mut Vec<String>) {
        match &mut pattern.kind {
            PatternKind::Wildcard
            | PatternKind::IntLiteral { .. }
            | PatternKind::StringLiteral(_)
            | PatternKind::CharLiteral(_)
            | PatternKind::BoolLiteral(_) => {}
            PatternKind::Name(name) => {
                // A bare own-module unit variant (or None) matches
                // the variant; anything else binds a local.
                if name.name != "None" && self.own_variant_enum(&name.name).is_none() {
                    bindings.push(name.name.clone());
                }
            }
            PatternKind::Tuple { path, fields } => {
                self.rewrite_path(path, true);
                for field in fields {
                    self.rewrite_pattern(field, bindings);
                }
            }
            PatternKind::Struct { path, fields, .. } => {
                self.rewrite_path(path, true);
                for field in fields {
                    // Shorthand `field` is a Name pattern, so it
                    // binds through the normal path.
                    self.rewrite_pattern(&mut field.pattern, bindings);
                }
            }
            PatternKind::TupleValue(fields) | PatternKind::Or(fields) => {
                for field in fields {
                    self.rewrite_pattern(field, bindings);
                }
            }
        }
    }

    fn rewrite_arm(&mut self, arm: &mut MatchArm) {
        let mut bindings = Vec::new();
        self.rewrite_pattern(&mut arm.pattern, &mut bindings);
        self.scopes.push(HashSet::new());
        for binding in bindings {
            self.bind(&binding);
        }
        if let Some(guard) = &mut arm.guard {
            self.rewrite_expr(guard);
        }
        match &mut arm.body {
            MatchBody::Expr(expr) => self.rewrite_expr(expr),
            MatchBody::Block(block) => self.rewrite_block(block),
        }
        self.scopes.pop();
    }

    #[allow(clippy::too_many_lines)]
    fn rewrite_expr(&mut self, expr: &mut Expr) {
        match &mut expr.kind {
            ExprKind::IntLiteral(_)
            | ExprKind::FloatLiteral(_)
            | ExprKind::StringLiteral(_)
            | ExprKind::CharLiteral(_)
            | ExprKind::BoolLiteral(_)
            | ExprKind::UnitLiteral => {}
            ExprKind::Path(path) => self.rewrite_path(path, true),
            ExprKind::InterpolatedString(parts) => {
                for part in parts {
                    if let nexa_parser::ast::InterpPart::Expr(embedded) = part {
                        self.rewrite_expr(embedded);
                    }
                }
            }
            ExprKind::Array(elements) | ExprKind::Tuple(elements) => {
                for element in elements {
                    self.rewrite_expr(element);
                }
            }
            ExprKind::StructLiteral { path, fields } => {
                self.rewrite_path(path, true);
                for (_, value) in fields {
                    self.rewrite_expr(value);
                }
            }
            ExprKind::Field { base, .. } => self.rewrite_expr(base),
            ExprKind::Index { base, index } => {
                self.rewrite_expr(base);
                self.rewrite_expr(index);
            }
            ExprKind::Call { callee, args } => {
                self.rewrite_expr(callee);
                for arg in args {
                    self.rewrite_expr(arg);
                }
            }
            ExprKind::Try(inner)
            | ExprKind::Spawn(inner)
            | ExprKind::Await(inner)
            | ExprKind::Lazy(inner) => {
                self.rewrite_expr(inner);
            }
            ExprKind::Unary { operand, .. } => self.rewrite_expr(operand),
            ExprKind::Binary { lhs, rhs, .. } => {
                self.rewrite_expr(lhs);
                self.rewrite_expr(rhs);
            }
            ExprKind::Assign { target, value, .. } => {
                self.rewrite_expr(target);
                self.rewrite_expr(value);
            }
            ExprKind::If {
                condition,
                then_block,
                else_block,
            } => {
                self.rewrite_expr(condition);
                self.rewrite_block(then_block);
                if let Some(else_block) = else_block {
                    self.rewrite_expr(else_block);
                }
            }
            ExprKind::Match { scrutinee, arms } => {
                self.rewrite_expr(scrutinee);
                for arm in arms {
                    self.rewrite_arm(arm);
                }
            }
            ExprKind::While { condition, body } => {
                self.rewrite_expr(condition);
                self.rewrite_block(body);
            }
            ExprKind::For {
                name,
                iterable,
                body,
            } => {
                self.rewrite_expr(iterable);
                self.scopes.push(HashSet::new());
                self.bind(&name.name.clone());
                self.rewrite_block(body);
                self.scopes.pop();
            }
            ExprKind::Loop(body) | ExprKind::Block(body) | ExprKind::Unsafe(body) => {
                self.rewrite_block(body);
            }
            ExprKind::Cast { value, ty } => {
                self.rewrite_expr(value);
                self.rewrite_type(ty);
            }
            ExprKind::Closure(closure) => {
                for param in &mut closure.params {
                    if let Some(ty) = &mut param.ty {
                        self.rewrite_type(ty);
                    }
                }
                if let Some(ty) = &mut closure.return_type {
                    self.rewrite_type(ty);
                }
                self.scopes.push(HashSet::new());
                for param in &closure.params {
                    self.bind(&param.name.name.clone());
                }
                match &mut closure.body {
                    ClosureBody::Expr(body) => self.rewrite_expr(body),
                    ClosureBody::Block(body) => self.rewrite_block(body),
                }
                self.scopes.pop();
            }
        }
    }
}

// ---------------------------------------------------------------------
// Span offsetting
// ---------------------------------------------------------------------

fn shift_span(span: &mut Span, base: u32) {
    span.start = span.start.saturating_add(base);
    span.end = span.end.saturating_add(base);
}

fn shift_ident(ident: &mut Ident, base: u32) {
    shift_span(&mut ident.span, base);
}

fn shift_path(path: &mut AstPath, base: u32) {
    for segment in &mut path.segments {
        shift_ident(segment, base);
    }
    shift_span(&mut path.span, base);
}

fn shift_attributes(attributes: &mut [Attribute], base: u32) {
    for attribute in attributes {
        shift_ident(&mut attribute.name, base);
        for arg in &mut attribute.args {
            match arg {
                AttrArg::Ident(ident) => shift_ident(ident, base),
                AttrArg::KeyValue { key, span, .. } => {
                    shift_ident(key, base);
                    shift_span(span, base);
                }
                AttrArg::Str(_, span) => shift_span(span, base),
            }
        }
        shift_span(&mut attribute.span, base);
    }
}

fn shift_type(ty: &mut Type, base: u32) {
    match &mut ty.kind {
        TypeKind::Named { path, args } => {
            shift_path(path, base);
            for arg in args {
                shift_type(arg, base);
            }
        }
        TypeKind::Reference { inner, .. }
        | TypeKind::Pointer { inner, .. }
        | TypeKind::Array { element: inner, .. } => shift_type(inner, base),
        TypeKind::Tuple(elements) => {
            for element in elements {
                shift_type(element, base);
            }
        }
        TypeKind::Unit => {}
        TypeKind::Dyn { trait_path } => shift_path(trait_path, base),
        TypeKind::FnPointer { params, ret, .. } => {
            for param in params {
                shift_type(param, base);
            }
            shift_type(ret, base);
        }
    }
    shift_span(&mut ty.span, base);
}

fn shift_block(block: &mut Block, base: u32) {
    for stmt in &mut block.statements {
        shift_span(&mut stmt.span, base);
        match &mut stmt.kind {
            StmtKind::Let {
                name, ty, value, ..
            } => {
                shift_ident(name, base);
                if let Some(ty) = ty {
                    shift_type(ty, base);
                }
                shift_expr(value, base);
            }
            StmtKind::Return(value) => {
                if let Some(value) = value {
                    shift_expr(value, base);
                }
            }
            StmtKind::Break | StmtKind::Continue => {}
            StmtKind::Expr(expr) => shift_expr(expr, base),
        }
    }
    if let Some(tail) = &mut block.tail {
        shift_expr(tail, base);
    }
    shift_span(&mut block.span, base);
}

fn shift_pattern(pattern: &mut Pattern, base: u32) {
    match &mut pattern.kind {
        PatternKind::Name(name) => shift_ident(name, base),
        PatternKind::Tuple { path, fields } => {
            shift_path(path, base);
            for field in fields {
                shift_pattern(field, base);
            }
        }
        PatternKind::Struct { path, fields, .. } => {
            shift_path(path, base);
            for field in fields {
                shift_ident(&mut field.name, base);
                shift_pattern(&mut field.pattern, base);
            }
        }
        PatternKind::TupleValue(fields) | PatternKind::Or(fields) => {
            for field in fields {
                shift_pattern(field, base);
            }
        }
        PatternKind::Wildcard
        | PatternKind::IntLiteral { .. }
        | PatternKind::StringLiteral(_)
        | PatternKind::CharLiteral(_)
        | PatternKind::BoolLiteral(_) => {}
    }
    shift_span(&mut pattern.span, base);
}

#[allow(clippy::too_many_lines)]
fn shift_expr(expr: &mut Expr, base: u32) {
    match &mut expr.kind {
        ExprKind::IntLiteral(_)
        | ExprKind::FloatLiteral(_)
        | ExprKind::StringLiteral(_)
        | ExprKind::CharLiteral(_)
        | ExprKind::BoolLiteral(_)
        | ExprKind::UnitLiteral => {}
        ExprKind::Path(path) => shift_path(path, base),
        ExprKind::InterpolatedString(parts) => {
            for part in parts {
                if let nexa_parser::ast::InterpPart::Expr(embedded) = part {
                    shift_expr(embedded, base);
                }
            }
        }
        ExprKind::Array(elements) | ExprKind::Tuple(elements) => {
            for element in elements {
                shift_expr(element, base);
            }
        }
        ExprKind::StructLiteral { path, fields } => {
            shift_path(path, base);
            for (name, value) in fields {
                shift_ident(name, base);
                shift_expr(value, base);
            }
        }
        ExprKind::Field { base: inner, name } => {
            shift_expr(inner, base);
            shift_ident(name, base);
        }
        ExprKind::Index { base: inner, index } => {
            shift_expr(inner, base);
            shift_expr(index, base);
        }
        ExprKind::Call { callee, args } => {
            shift_expr(callee, base);
            for arg in args {
                shift_expr(arg, base);
            }
        }
        ExprKind::Try(inner)
        | ExprKind::Spawn(inner)
        | ExprKind::Await(inner)
        | ExprKind::Lazy(inner) => {
            shift_expr(inner, base);
        }
        ExprKind::Unary { operand, .. } => shift_expr(operand, base),
        ExprKind::Binary { lhs, rhs, .. } => {
            shift_expr(lhs, base);
            shift_expr(rhs, base);
        }
        ExprKind::Assign { target, value, .. } => {
            shift_expr(target, base);
            shift_expr(value, base);
        }
        ExprKind::If {
            condition,
            then_block,
            else_block,
        } => {
            shift_expr(condition, base);
            shift_block(then_block, base);
            if let Some(else_block) = else_block {
                shift_expr(else_block, base);
            }
        }
        ExprKind::Match { scrutinee, arms } => {
            shift_expr(scrutinee, base);
            for arm in arms {
                shift_pattern(&mut arm.pattern, base);
                if let Some(guard) = &mut arm.guard {
                    shift_expr(guard, base);
                }
                match &mut arm.body {
                    MatchBody::Expr(body) => shift_expr(body, base),
                    MatchBody::Block(block) => shift_block(block, base),
                }
                shift_span(&mut arm.span, base);
            }
        }
        ExprKind::While { condition, body } => {
            shift_expr(condition, base);
            shift_block(body, base);
        }
        ExprKind::For {
            name,
            iterable,
            body,
        } => {
            shift_ident(name, base);
            shift_expr(iterable, base);
            shift_block(body, base);
        }
        ExprKind::Loop(block) | ExprKind::Block(block) | ExprKind::Unsafe(block) => {
            shift_block(block, base);
        }
        ExprKind::Cast { value, ty } => {
            shift_expr(value, base);
            shift_type(ty, base);
        }
        ExprKind::Closure(closure) => {
            for param in &mut closure.params {
                shift_ident(&mut param.name, base);
                if let Some(ty) = &mut param.ty {
                    shift_type(ty, base);
                }
                shift_span(&mut param.span, base);
            }
            if let Some(ty) = &mut closure.return_type {
                shift_type(ty, base);
            }
            match &mut closure.body {
                ClosureBody::Expr(body) => shift_expr(body, base),
                ClosureBody::Block(block) => shift_block(block, base),
            }
        }
    }
    shift_span(&mut expr.span, base);
}

fn shift_generics(generics: &mut [GenericParam], base: u32) {
    for generic in generics {
        if let GenericKind::Type { name, bounds } = &mut generic.kind {
            shift_ident(name, base);
            for bound in bounds {
                shift_path(bound, base);
            }
        }
        shift_span(&mut generic.span, base);
    }
}

fn shift_params(params: &mut [Param], base: u32) {
    for param in params {
        shift_attributes(&mut param.attributes, base);
        shift_ident(&mut param.name, base);
        shift_type(&mut param.ty, base);
        shift_span(&mut param.span, base);
    }
}

fn shift_fn(decl: &mut FnDecl, base: u32) {
    shift_ident(&mut decl.name, base);
    shift_generics(&mut decl.generics, base);
    shift_params(&mut decl.params, base);
    if let Some(ret) = &mut decl.return_type {
        shift_type(ret, base);
    }
    shift_block(&mut decl.body, base);
}

fn shift_fields(fields: &mut [nexa_parser::ast::Field], base: u32) {
    for field in fields {
        shift_ident(&mut field.name, base);
        shift_type(&mut field.ty, base);
        shift_span(&mut field.span, base);
    }
}

fn shift_program(program: &mut Program, base: u32) {
    if base == 0 {
        return;
    }
    shift_ident(&mut program.module, base);
    for item in &mut program.items {
        shift_span(&mut item.span, base);
        shift_attributes(&mut item.attributes, base);
        match &mut item.kind {
            ItemKind::Use(decl) => {
                shift_path(&mut decl.path, base);
                if let Some(alias) = &mut decl.alias {
                    shift_ident(alias, base);
                }
            }
            ItemKind::Fn(decl) => shift_fn(decl, base),
            ItemKind::Struct(decl) => {
                shift_ident(&mut decl.name, base);
                shift_generics(&mut decl.generics, base);
                shift_fields(&mut decl.fields, base);
            }
            ItemKind::Enum(decl) => {
                shift_ident(&mut decl.name, base);
                shift_generics(&mut decl.generics, base);
                for variant in &mut decl.variants {
                    shift_ident(&mut variant.name, base);
                    match &mut variant.kind {
                        VariantKind::Unit => {}
                        VariantKind::Tuple(types) => {
                            for ty in types {
                                shift_type(ty, base);
                            }
                        }
                        VariantKind::Struct(fields) => shift_fields(fields, base),
                    }
                    shift_span(&mut variant.span, base);
                }
            }
            ItemKind::Trait(decl) => {
                shift_ident(&mut decl.name, base);
                shift_generics(&mut decl.generics, base);
                for method in &mut decl.methods {
                    shift_ident(&mut method.name, base);
                    shift_params(&mut method.params, base);
                    if let Some(ret) = &mut method.return_type {
                        shift_type(ret, base);
                    }
                    shift_span(&mut method.span, base);
                }
            }
            ItemKind::Impl(decl) => {
                shift_generics(&mut decl.generics, base);
                if let Some(trait_path) = &mut decl.trait_path {
                    shift_path(trait_path, base);
                }
                shift_type(&mut decl.self_type, base);
                for method in &mut decl.methods {
                    shift_fn(method, base);
                }
            }
            ItemKind::Const(decl) => {
                shift_ident(&mut decl.name, base);
                shift_type(&mut decl.ty, base);
                shift_expr(&mut decl.value, base);
            }
            ItemKind::Resource(decl) => {
                shift_ident(&mut decl.name, base);
                for entry in &mut decl.entries {
                    shift_ident(&mut entry.key, base);
                    shift_ident(&mut entry.unit, base);
                    shift_span(&mut entry.span, base);
                }
            }
            ItemKind::ExternBlock(block) => {
                shift_span(&mut block.abi_span, base);
                for function in &mut block.functions {
                    shift_attributes(&mut function.attributes, base);
                    shift_ident(&mut function.name, base);
                    shift_params(&mut function.params, base);
                    if let Some(ret) = &mut function.return_type {
                        shift_type(ret, base);
                    }
                    shift_span(&mut function.span, base);
                }
                for opaque in &mut block.opaque_types {
                    shift_ident(opaque, base);
                }
            }
        }
    }
    shift_span(&mut program.span, base);
}
