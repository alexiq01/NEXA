//! Minimal LLVM native backend for NEXA (Milestone 6).
//!
//! Generates LLVM IR text from MIR and links it with `clang`, which is how
//! native FFI becomes real: `extern "C"` declarations become LLVM
//! declarations with the exact link symbol, and C, C++ (through a C ABI
//! bridge) and Rust (`extern "C"` cdylib/staticlib) libraries are linked
//! as ordinary native libraries.
//!
//! Supported subset (anything else is a clear `NX0501` diagnostic, never a
//! silent miscompile): integer/float/bool/char arithmetic and comparisons,
//! locals, branches, loops, `match` on scalars, direct and indirect calls,
//! `print`/`panic`/`is_null` builtins, string literals as C strings,
//! `repr(C)` and plain structs by value, arrays, tuples, references and
//! raw pointers, function pointers (callbacks), casts, ranges in `for`,
//! and (Milestone 8) tasks/channels/sleep/yield plus resource contracts
//! via the C runtime in `runtime/native/nexa_runtime.c`, which the driver
//! compiles and links (with `-pthread`) when a program needs it. Native
//! tasks are OS threads; cancellation is cooperative (observed at
//! yield/sleep/channel/await checkpoints); a task panic is reported at
//! `await` as `NX0702` and exits 101. Deadlock is not detected natively
//! (threads block; a `timeout` contract bounds it). Timeout is enforced
//! by a watchdog thread, memory by `setrlimit(RLIMIT_AS)` on Linux, and
//! `cpu` cores are declared-not-pinned (see `nexa-runtime`).
//! Not yet supported: enums/`Option`/`Result` layout, `Vector`, `String`
//! operations beyond literals/`print`, and generics (no
//! monomorphization yet). The VM target does not support native FFI at
//! all (see `nexa_ffi::check_target`).
//!
//! ABI notes: `bool` is one byte (0/1) everywhere, matching C `_Bool`;
//! `char` is `i32` (Unicode scalar); `isize`/`usize` are 64-bit on the
//! reference platforms; pointers are opaque LLVM `ptr`.

use nexa_hir::Constant;
use nexa_mir::{
    AggregateKind, BasicBlock, Body, Operand, Place, Program, Projection, Rvalue, StatementKind,
    Terminator, TypeDef,
};
use nexa_parser::ast::{BinaryOp, UnaryOp};
use nexa_semantic::{FloatTy, Ty};
use nexa_source::{Diagnostic, SourceFile, Span};
use std::collections::HashMap;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::Command;

/// Options for compiling one `.nx` file to a native executable.
#[derive(Debug, Clone, Default)]
pub struct CompileOptions {
    pub output: PathBuf,
    /// Extra libraries to link (`-l<name>`), beyond `#[link]` attributes.
    pub libraries: Vec<String>,
    pub library_dirs: Vec<PathBuf>,
    pub include_dirs: Vec<PathBuf>,
    /// Extra object files / static archives to link directly.
    pub extra_inputs: Vec<PathBuf>,
    /// Clang executable; defaults to `clang` on PATH (or `$NEXA_CLANG`).
    pub clang: Option<PathBuf>,
    /// Also write the generated LLVM IR here.
    pub keep_ir: Option<PathBuf>,
    pub opt_level: u8,
}

#[derive(Debug)]
pub struct CompileOutput {
    pub executable: PathBuf,
    pub ir: String,
}

#[derive(Debug)]
pub enum CompileError {
    /// Front-end or backend diagnostics (NX04xx/NX05xx).
    Diagnostics(Vec<Diagnostic>),
    Io(std::io::Error),
    /// Linker failed; `diagnostics` maps missing symbols to NX0405.
    Link {
        stderr: String,
        diagnostics: Vec<Diagnostic>,
    },
}

impl std::fmt::Display for CompileError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Diagnostics(diags) => {
                for diag in diags {
                    writeln!(f, "{}[{}]: {}", diag.severity, diag.code, diag.message)?;
                }
                Ok(())
            }
            Self::Io(err) => write!(f, "io error: {err}"),
            Self::Link { stderr, .. } => write!(f, "link failed:\n{stderr}"),
        }
    }
}

impl std::error::Error for CompileError {}

static TEMP_COUNTER: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

/// The native runtime C source, shipped in the repository and embedded
/// so the driver can compile it next to the generated IR.
const RUNTIME_C: &str = include_str!("../../../runtime/native/nexa_runtime.c");
const RUNTIME_H: &str = include_str!("../../../runtime/native/nexa_runtime.h");

const RUNTIME_DECLS: &str = "declare void @nexa_runtime_init(i64, i64, i64)\n\
    declare ptr @nexa_alloc(i64)\n\
    declare ptr @nexa_task_spawn(ptr, ptr)\n\
    declare ptr @nexa_task_await(ptr)\n\
    declare i32 @nexa_task_cancel(ptr)\n\
    declare i32 @nexa_task_is_done(ptr)\n\
    declare void @nexa_yield_now()\n\
    declare void @nexa_sleep_ms(i64)\n\
    declare void @nexa_panic(ptr) noreturn\n\
    declare ptr @nexa_channel_new(i64, i64)\n\
    declare i32 @nexa_channel_send(ptr, ptr)\n\
    declare i32 @nexa_channel_recv(ptr, ptr)\n\
    declare void @nexa_channel_close(ptr)\n\
    declare ptr @nexa_channel_clone(ptr)\n";

const RUNTIME_BUILTINS: [&str; 10] = [
    "sleep_ms",
    "yield_now",
    "channel",
    "channel_bounded",
    "channel_send",
    "channel_recv",
    "channel_close",
    "channel_clone",
    "task_cancel",
    "task_is_done",
];

/// Does this program need the native runtime library linked?
fn needs_runtime(mir: &Program) -> bool {
    if !mir.resources.is_empty() {
        return true;
    }
    mir.functions.iter().any(|body| {
        body.is_task
            || body.blocks.iter().any(|block| match &block.terminator {
                Terminator::Spawn { .. } | Terminator::Await { .. } => true,
                Terminator::Call { func, .. } => matches!(
                    func,
                    Operand::Function(name, _) if RUNTIME_BUILTINS.contains(&name.as_str())
                ),
                _ => false,
            })
    })
}

/// Compile a `.nx` source file to a native executable via LLVM IR + clang.
///
/// # Errors
/// Returns diagnostics for frontend/backend errors, an I/O error when
/// clang cannot be run, or a link error (with `NX0405` diagnostics for
/// missing extern symbols where detectable).
pub fn compile_source(
    file: &SourceFile,
    options: &CompileOptions,
) -> Result<CompileOutput, CompileError> {
    let pipeline = nexa_mir::check_source(file);
    if pipeline.has_errors() {
        return Err(CompileError::Diagnostics(pipeline.diagnostics));
    }
    let mir = pipeline
        .mir
        .ok_or(CompileError::Diagnostics(pipeline.diagnostics))?;
    let ir = emit_ir(&mir).map_err(CompileError::Diagnostics)?;
    if let Some(ir_path) = &options.keep_ir {
        std::fs::write(ir_path, &ir).map_err(CompileError::Io)?;
    }
    let unique = TEMP_COUNTER.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    let tmp_ir = std::env::temp_dir().join(format!(
        "nexa-{}-{unique}-{}.ll",
        std::process::id(),
        options
            .output
            .file_stem()
            .map_or_else(|| "out".to_owned(), |s| s.to_string_lossy().into_owned())
    ));
    std::fs::write(&tmp_ir, &ir).map_err(CompileError::Io)?;
    let clang = options
        .clang
        .clone()
        .or_else(|| std::env::var_os("NEXA_CLANG").map(PathBuf::from))
        .unwrap_or_else(|| PathBuf::from("clang"));
    let mut cmd = Command::new(&clang);
    cmd.arg(format!("-O{}", options.opt_level))
        .arg(&tmp_ir)
        .arg("-o")
        .arg(&options.output);
    let mut tmp_runtime: Option<PathBuf> = None;
    if needs_runtime(&mir) {
        let dir =
            std::env::temp_dir().join(format!("nexa-runtime-src-{}-{unique}", std::process::id()));
        std::fs::create_dir_all(&dir).map_err(CompileError::Io)?;
        std::fs::write(dir.join("nexa_runtime.h"), RUNTIME_H).map_err(CompileError::Io)?;
        let runtime_c = dir.join("nexa_runtime.c");
        std::fs::write(&runtime_c, RUNTIME_C).map_err(CompileError::Io)?;
        cmd.arg(&runtime_c).arg("-pthread");
        tmp_runtime = Some(dir);
    }
    for dir in &options.include_dirs {
        cmd.arg(format!("-I{}", dir.display()));
    }
    for dir in &options.library_dirs {
        cmd.arg(format!("-L{}", dir.display()));
        // Make dynamic libraries findable when the test/user runs the
        // executable from the build directory.
        cmd.arg(format!("-Wl,-rpath,{}", dir.display()));
    }
    for input in &options.extra_inputs {
        cmd.arg(input);
    }
    let mut libs: Vec<String> = mir
        .extern_functions
        .iter()
        .filter_map(|f| f.link_lib.clone())
        .collect();
    for lib in &options.libraries {
        if !libs.contains(lib) {
            libs.push(lib.clone());
        }
    }
    for lib in &libs {
        cmd.arg(format!("-l{lib}"));
    }
    let output = cmd.output().map_err(CompileError::Io)?;
    let _ = std::fs::remove_file(&tmp_ir);
    if let Some(dir) = &tmp_runtime {
        let _ = std::fs::remove_dir_all(dir);
    }
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
        let diagnostics = missing_symbol_diagnostics(&stderr, &mir);
        return Err(CompileError::Link {
            stderr,
            diagnostics,
        });
    }
    Ok(CompileOutput {
        executable: options.output.clone(),
        ir,
    })
}

fn missing_symbol_diagnostics(stderr: &str, mir: &Program) -> Vec<Diagnostic> {
    let mut diagnostics = Vec::new();
    for extern_fn in &mir.extern_functions {
        if stderr.contains(&extern_fn.link_name)
            && (stderr.contains("undefined") || stderr.contains("Undefined"))
        {
            diagnostics.push(
                Diagnostic::error(
                    "NX0405",
                    format!(
                        "missing external symbol `{}` (declared as extern function `{}`)",
                        extern_fn.link_name, extern_fn.name
                    ),
                    extern_fn.span,
                )
                .with_help(
                    "link the library that defines it with #[link(name = \"...\")] or the driver options",
                ),
            );
        }
    }
    diagnostics
}

/// Emit LLVM IR for a MIR program.
///
/// # Errors
/// Returns `NX0501` diagnostics for constructs the native backend does
/// not support yet.
pub fn emit_ir(mir: &Program) -> Result<String, Vec<Diagnostic>> {
    let mut emitter = Emitter::new(mir);
    emitter.emit_program();
    if emitter.diagnostics.is_empty() {
        Ok(emitter.out)
    } else {
        Err(emitter.diagnostics)
    }
}

/// How a type crosses the C ABI boundary (x86-64 System V classification,
/// simplified to the shapes NEXA FFI allows).
#[derive(Debug, Clone, PartialEq, Eq)]
enum AbiClass {
    /// Scalars and pointers: passed as their LLVM type.
    Direct,
    /// A repr(C) struct of at most 16 bytes passed in registers, coerced
    /// to one LLVM type per eightbyte (integer or SSE class).
    Coerced(Vec<String>),
    /// A struct over 16 bytes: passed byval / returned via sret.
    Memory,
}

struct Emitter<'a> {
    mir: &'a Program,
    runtime: bool,
    out: String,
    diagnostics: Vec<Diagnostic>,
    strings: Vec<String>,
    string_ids: HashMap<String, usize>,
    /// Current function body being emitted (for local types).
    body: Option<&'a Body>,
    tmp: u32,
    /// Lines for the current function, so allocas can go first.
    lines: Vec<String>,
}

impl<'a> Emitter<'a> {
    fn new(mir: &'a Program) -> Self {
        Self {
            runtime: needs_runtime(mir),
            mir,
            out: String::new(),
            diagnostics: Vec::new(),
            strings: Vec::new(),
            string_ids: HashMap::new(),
            body: None,
            tmp: 0,
            lines: Vec::new(),
        }
    }

    fn unsupported(&mut self, what: &str, span: Span) {
        self.diagnostics.push(
            Diagnostic::error(
                "NX0501",
                format!("native backend does not support {what} yet"),
                span,
            )
            .with_help("this is a backend limitation, not a language error; see backend/llvm docs"),
        );
    }

    fn fresh(&mut self) -> String {
        let id = self.tmp;
        self.tmp += 1;
        format!("%t{id}")
    }

    fn line(&mut self, text: String) {
        self.lines.push(text);
    }

    fn string_global(&mut self, value: &str) -> String {
        if let Some(id) = self.string_ids.get(value) {
            return format!("@.str.{id}");
        }
        let id = self.strings.len();
        self.strings.push(value.to_owned());
        self.string_ids.insert(value.to_owned(), id);
        format!("@.str.{id}")
    }

    fn emit_program(&mut self) {
        self.collect_strings();
        self.out = self.emit_header();
        for body in &self.mir.functions {
            self.emit_function(body);
        }
        if self.runtime {
            for body in &self.mir.functions {
                if body.is_task {
                    self.emit_task_trampoline(body);
                }
            }
            self.emit_main_wrapper();
        }
    }

    /// Argument-block layout for a spawned task: parameters in order,
    /// then the result slot. Returns (param offsets, result offset,
    /// total size).
    fn task_args_layout(&self, body: &Body) -> (Vec<usize>, usize, usize) {
        let mut offsets = Vec::new();
        let mut offset = 0usize;
        for param in &body.params {
            let (size, align) = self.layout(body.local_ty(*param)).unwrap_or((8, 8));
            offset = offset.div_ceil(align) * align;
            offsets.push(offset);
            offset += size;
        }
        let (ret_size, ret_align) = self.layout(&body.ret_ty).unwrap_or((8, 8));
        let result_offset = offset.div_ceil(ret_align) * ret_align;
        (offsets, result_offset, result_offset + ret_size)
    }

    fn emit_task_trampoline(&mut self, body: &'a Body) {
        let (offsets, result_offset, _) = self.task_args_layout(body);
        let symbol = self.fn_symbol(&body.name);
        let _ = writeln!(
            self.out,
            "define ptr @nexa_tramp_{}(ptr %args) {{",
            sanitize(&body.name)
        );
        self.out.push_str("entry:\n");
        let mut arg_text = Vec::new();
        for (index, param) in body.params.iter().enumerate() {
            let ty = body.local_ty(*param);
            let llvm = self.llvm_ty(ty);
            if llvm == "void" {
                continue;
            }
            let addr = if offsets[index] == 0 {
                "%args".to_owned()
            } else {
                let addr = format!("%argaddr{index}");
                let _ = writeln!(
                    self.out,
                    "  {addr} = getelementptr inbounds i8, ptr %args, i64 {}",
                    offsets[index]
                );
                addr
            };
            let loaded = format!("%argval{index}");
            let _ = writeln!(self.out, "  {loaded} = load {llvm}, ptr {addr}");
            arg_text.push(format!("{llvm} {loaded}"));
        }
        let ret_ty = self.llvm_ty(&body.ret_ty);
        if ret_ty == "void" {
            let _ = writeln!(self.out, "  call void @{symbol}({})", arg_text.join(", "));
            self.out.push_str("  ret ptr null\n");
        } else {
            let _ = writeln!(
                self.out,
                "  %result = call {ret_ty} @{symbol}({})",
                arg_text.join(", ")
            );
            if result_offset == 0 {
                let _ = writeln!(self.out, "  store {ret_ty} %result, ptr %args");
                self.out.push_str("  ret ptr %args\n");
            } else {
                let _ = writeln!(
                    self.out,
                    "  %resultaddr = getelementptr inbounds i8, ptr %args, i64 {result_offset}"
                );
                let _ = writeln!(self.out, "  store {ret_ty} %result, ptr %resultaddr");
                self.out.push_str("  ret ptr %resultaddr\n");
            }
        }
        self.out.push_str("}\n\n");
    }

    fn emit_main_wrapper(&mut self) {
        let Some(main) = self.mir.functions.iter().find(|b| b.name == "main") else {
            return;
        };
        let contract = nexa_runtime::ResourceContract::from_resources(&self.mir.resources);
        let ret_ty = self.llvm_ty(&main.ret_ty);
        self.out.push_str("define i32 @main() {\nentry:\n");
        let _ = writeln!(
            self.out,
            "  call void @nexa_runtime_init(i64 {}, i64 {}, i64 {})",
            contract.timeout_ms.unwrap_or(0),
            contract.memory_bytes.unwrap_or(0),
            contract.cpu_cores.unwrap_or(0)
        );
        if ret_ty == "void" {
            self.out
                .push_str("  call void @nexa_main_entry()\n  ret i32 0\n");
        } else if ret_ty == "i32" {
            self.out
                .push_str("  %code = call i32 @nexa_main_entry()\n  ret i32 %code\n");
        } else {
            let _ = writeln!(self.out, "  %code = call {ret_ty} @nexa_main_entry()");
            let _ = writeln!(self.out, "  %code32 = trunc {ret_ty} %code to i32");
            self.out.push_str("  ret i32 %code32\n");
        }
        self.out.push_str("}\n\n");
    }

    fn collect_strings(&mut self) {
        // Collect string literals first so globals can be emitted up top.
        let mut found = Vec::new();
        for body in &self.mir.functions {
            for block in &body.blocks {
                for stmt in &block.statements {
                    if let StatementKind::Assign { rvalue, .. } = &stmt.kind {
                        collect_strings_rvalue(rvalue, &mut found);
                    }
                }
                collect_strings_terminator(&block.terminator, &mut found);
            }
        }
        for value in found {
            self.string_global(&value);
        }
        // Print format strings.
        for fmt in [
            "%s\n",
            "%lld\n",
            "%llu\n",
            "%d\n",
            "%u\n",
            "%g\n",
            "%c\n",
            "%p\n",
            "true",
            "false",
            "NX0705: recv on a closed, empty channel",
        ] {
            self.string_global(fmt);
        }
    }

    fn emit_header(&mut self) -> String {
        let mut header = String::new();
        header.push_str("; Generated by the NEXA LLVM backend (Milestone 6)\n");
        header.push_str("source_filename = \"nexa\"\n\n");
        for (id, value) in self.strings.iter().enumerate() {
            let bytes = value.as_bytes();
            let mut escaped = String::new();
            for byte in bytes {
                if *byte == b'"' || *byte == b'\\' || !(0x20..0x7f).contains(byte) {
                    let _ = write!(escaped, "\\{byte:02X}");
                } else {
                    escaped.push(*byte as char);
                }
            }
            let _ = writeln!(
                header,
                "@.str.{id} = private unnamed_addr constant [{} x i8] c\"{escaped}\\00\", align 1",
                bytes.len() + 1
            );
        }
        header.push('\n');
        // Struct types (only non-generic, non-opaque definitions; opaque
        // types get an opaque declaration).
        let mut names: Vec<&String> = self.mir.type_defs.keys().collect();
        names.sort();
        for name in names {
            if let TypeDef::Struct {
                fields,
                generics,
                opaque,
                ..
            } = &self.mir.type_defs[name]
            {
                if *opaque {
                    let _ = writeln!(header, "%struct.{} = type opaque", sanitize(name));
                } else if generics.is_empty() {
                    let field_tys: Vec<String> =
                        fields.iter().map(|(_, ty)| self.llvm_ty(ty)).collect();
                    let _ = writeln!(
                        header,
                        "%struct.{} = type {{ {} }}",
                        sanitize(name),
                        field_tys.join(", ")
                    );
                }
            }
        }
        header.push_str("\ndeclare i32 @printf(ptr, ...)\n");
        header.push_str("declare void @exit(i32) noreturn\n");
        if self.runtime {
            header.push_str(RUNTIME_DECLS);
        }
        header.push('\n');
        // Extern declarations with exact link symbols and C ABI coercion
        // for repr(C) structs (see `abi_class`).
        for extern_fn in &self.mir.extern_functions {
            let mut params: Vec<String> = Vec::new();
            let ret = match self.abi_class(&extern_fn.ret) {
                AbiClass::Memory => {
                    let ty = self.llvm_ty(&extern_fn.ret);
                    let align = self.layout(&extern_fn.ret).map_or(8, |(_, a)| a);
                    params.push(format!("ptr sret({ty}) align {align}"));
                    "void".to_owned()
                }
                AbiClass::Coerced(parts) => {
                    if parts.len() == 1 {
                        parts[0].clone()
                    } else {
                        format!("{{ {} }}", parts.join(", "))
                    }
                }
                AbiClass::Direct => self.llvm_ty(&extern_fn.ret),
            };
            for (_, ty) in &extern_fn.params {
                match self.abi_class(ty) {
                    AbiClass::Memory => {
                        let llvm = self.llvm_ty(ty);
                        let align = self.layout(ty).map_or(8, |(_, a)| a);
                        params.push(format!("ptr byval({llvm}) align {align}"));
                    }
                    AbiClass::Coerced(parts) => params.extend(parts),
                    AbiClass::Direct => params.push(self.llvm_ty(ty)),
                }
            }
            let _ = writeln!(
                header,
                "declare {} @{}({})",
                ret,
                extern_fn.link_name,
                params.join(", ")
            );
        }
        if !self.mir.extern_functions.is_empty() {
            header.push('\n');
        }
        header
    }

    /// Size and alignment of an FFI type under the C layout rules.
    fn layout(&self, ty: &Ty) -> Option<(usize, usize)> {
        let (size, align) = match ty {
            Ty::Unit => (0, 1),
            Ty::Bool => (1, 1),
            Ty::Char | Ty::Float(FloatTy::F32) => (4, 4),
            Ty::Int(int) => {
                let bytes = (int.bits() as usize) / 8;
                (bytes, bytes)
            }
            Ty::Float(FloatTy::F64)
            | Ty::Str
            | Ty::Reference { .. }
            | Ty::Pointer { .. }
            | Ty::FnPointer { .. }
            | Ty::Fn { .. }
            | Ty::TaskHandle(_) => (8, 8),
            Ty::Named { name, .. } if name == "Channel" => (8, 8),
            Ty::Array { element, len } => {
                let (elem_size, elem_align) = self.layout(element)?;
                (elem_size * usize::try_from((*len)?).ok()?, elem_align)
            }
            Ty::Named { name, args } if args.is_empty() => {
                let TypeDef::Struct { fields, opaque, .. } = self.mir.type_defs.get(name)? else {
                    return None;
                };
                if *opaque {
                    return None;
                }
                let mut offset = 0usize;
                let mut align = 1usize;
                for (_, field_ty) in fields {
                    let (field_size, field_align) = self.layout(field_ty)?;
                    offset = offset.div_ceil(field_align) * field_align + field_size;
                    align = align.max(field_align);
                }
                (offset.div_ceil(align) * align, align)
            }
            _ => return None,
        };
        Some((size, align))
    }

    /// Collect scalar leaves of a struct type as `(offset, size, is_float)`.
    fn scalar_leaves(&self, ty: &Ty, base: usize, out: &mut Vec<(usize, usize, bool)>) {
        match ty {
            Ty::Float(float) => out.push((base, if *float == FloatTy::F32 { 4 } else { 8 }, true)),
            Ty::Array { element, len } => {
                if let (Some((elem_size, _)), Some(len)) = (self.layout(element), len) {
                    for i in 0..usize::try_from(*len).unwrap_or(0) {
                        self.scalar_leaves(element, base + i * elem_size, out);
                    }
                }
            }
            Ty::Named { name, args } if args.is_empty() => {
                if let Some(TypeDef::Struct { fields, .. }) = self.mir.type_defs.get(name) {
                    let mut offset = base;
                    for (_, field_ty) in fields {
                        if let Some((field_size, field_align)) = self.layout(field_ty) {
                            offset = offset.div_ceil(field_align) * field_align;
                            self.scalar_leaves(field_ty, offset, out);
                            offset += field_size;
                        }
                    }
                }
            }
            other => {
                if let Some((size, _)) = self.layout(other) {
                    out.push((base, size, false));
                }
            }
        }
    }

    fn abi_class(&self, ty: &Ty) -> AbiClass {
        let Ty::Named { .. } = ty else {
            return AbiClass::Direct;
        };
        let Some((size, _)) = self.layout(ty) else {
            return AbiClass::Direct;
        };
        if size > 16 {
            return AbiClass::Memory;
        }
        let mut leaves = Vec::new();
        self.scalar_leaves(ty, 0, &mut leaves);
        let eightbytes = size.div_ceil(8).max(1);
        let mut parts = Vec::new();
        for index in 0..eightbytes {
            let start = index * 8;
            let in_range: Vec<&(usize, usize, bool)> = leaves
                .iter()
                .filter(|(offset, leaf_size, _)| *offset < start + 8 && offset + leaf_size > start)
                .collect();
            let all_float = !in_range.is_empty() && in_range.iter().all(|(_, _, f)| *f);
            if all_float {
                let floats: Vec<usize> = in_range.iter().map(|(_, s, _)| *s).collect();
                parts.push(match floats.as_slice() {
                    [8] => "double".to_owned(),
                    [4, 4] => "<2 x float>".to_owned(),
                    _ => "float".to_owned(),
                });
            } else {
                // Integer class: exact-width for power-of-two sizes so a
                // struct{int} crosses as i32 like clang emits.
                let remaining = size - start;
                let bits = match remaining {
                    1 => 8,
                    2 => 16,
                    4 => 32,
                    _ => 64,
                };
                parts.push(format!("i{bits}"));
            }
        }
        AbiClass::Coerced(parts)
    }

    /// Store a value into a fresh stack slot; returns the slot pointer.
    fn spill(&mut self, ty: &Ty, value: &str) -> String {
        let llvm = self.llvm_ty(ty);
        let align = self.layout(ty).map_or(8, |(_, a)| a);
        let slot = self.fresh();
        self.line(format!("  {slot} = alloca {llvm}, align {align}"));
        self.line(format!("  store {llvm} {value}, ptr {slot}"));
        slot
    }

    fn byte_offset(&mut self, base: &str, offset: usize) -> String {
        if offset == 0 {
            return base.to_owned();
        }
        let addr = self.fresh();
        self.line(format!(
            "  {addr} = getelementptr inbounds i8, ptr {base}, i64 {offset}"
        ));
        addr
    }

    fn load_at(&mut self, base: &str, offset: usize, ty: &str) -> String {
        let addr = self.byte_offset(base, offset);
        let loaded = self.fresh();
        self.line(format!("  {loaded} = load {ty}, ptr {addr}"));
        loaded
    }

    fn llvm_ty(&mut self, ty: &Ty) -> String {
        match ty {
            Ty::Unit => "void".to_owned(),
            Ty::Bool => "i8".to_owned(),
            Ty::Char => "i32".to_owned(),
            Ty::Int(int) => format!("i{}", int.bits()),
            Ty::Float(FloatTy::F32) => "float".to_owned(),
            Ty::Float(FloatTy::F64) => "double".to_owned(),
            Ty::Str
            | Ty::Reference { .. }
            | Ty::Pointer { .. }
            | Ty::FnPointer { .. }
            | Ty::Fn { .. }
            | Ty::TaskHandle(_) => "ptr".to_owned(),
            Ty::Named { name, args } => {
                if name == "Channel" {
                    "ptr".to_owned()
                } else if args.is_empty() && self.mir.type_defs.contains_key(name) {
                    format!("%struct.{}", sanitize(name))
                } else {
                    self.unsupported(&format!("type {ty}"), Span::new(0, 0));
                    "i64".to_owned()
                }
            }
            Ty::Tuple(items) => {
                let inner: Vec<String> = items.iter().map(|t| self.llvm_ty(t)).collect();
                format!("{{ {} }}", inner.join(", "))
            }
            Ty::Array { element, len } => {
                format!("[{} x {}]", len.unwrap_or(0), self.llvm_ty(element))
            }
            Ty::Range(inner) => {
                let inner = self.llvm_ty(inner);
                format!("{{ {inner}, {inner} }}")
            }
            Ty::Unknown => "i64".to_owned(),
        }
    }

    /// Type used for allocas/stores (Unit still needs storage).
    fn storage_ty(&mut self, ty: &Ty) -> String {
        if *ty == Ty::Unit {
            "i8".to_owned()
        } else {
            self.llvm_ty(ty)
        }
    }

    fn fn_symbol(&self, name: &str) -> String {
        if name == "main" {
            // With the runtime linked, the generated `@main` wrapper
            // initializes it and calls the user entry point.
            return if self.runtime {
                "nexa_main_entry".to_owned()
            } else {
                "main".to_owned()
            };
        }
        if let Some(extern_fn) = self.mir.extern_functions.iter().find(|f| f.name == name) {
            return extern_fn.link_name.clone();
        }
        format!("nexa_{}", sanitize(name))
    }

    fn emit_function(&mut self, body: &'a Body) {
        self.body = Some(body);
        self.tmp = 0;
        self.lines = Vec::new();
        let ret_ty = self.llvm_ty(&body.ret_ty);
        let params: Vec<String> = body
            .params
            .iter()
            .enumerate()
            .map(|(i, local)| format!("{} %arg{i}", self.llvm_ty(body.local_ty(*local))))
            .collect();
        let symbol = self.fn_symbol(&body.name);
        let _ = writeln!(
            self.out,
            "define {ret_ty} @{symbol}({}) {{",
            params.join(", ")
        );
        self.out.push_str("entry:\n");
        for (index, local) in body.locals.iter().enumerate() {
            let ty = self.storage_ty(&local.ty);
            let _ = writeln!(self.out, "  %local{index} = alloca {ty}");
        }
        for (i, local) in body.params.iter().enumerate() {
            let ty = self.llvm_ty(body.local_ty(*local));
            if ty != "void" {
                let _ = writeln!(self.out, "  store {ty} %arg{i}, ptr %local{}", local.0);
            }
        }
        self.out.push_str("  br label %bb0\n");
        for (index, block) in body.blocks.iter().enumerate() {
            self.lines = Vec::new();
            self.emit_block(body, block);
            let _ = writeln!(self.out, "bb{index}:");
            for line in std::mem::take(&mut self.lines) {
                self.out.push_str(&line);
                self.out.push('\n');
            }
        }
        self.out.push_str("}\n\n");
        self.body = None;
    }

    fn emit_block(&mut self, body: &'a Body, block: &'a BasicBlock) {
        for stmt in &block.statements {
            match &stmt.kind {
                StatementKind::Assign { place, rvalue } => {
                    let value = self.rvalue(rvalue, &place.ty, stmt.span);
                    self.store_place(place, &value);
                }
                StatementKind::StorageLive(_)
                | StatementKind::StorageDead(_)
                | StatementKind::Drop(_)
                | StatementKind::Nop => {}
            }
        }
        self.terminator(body, &block.terminator);
    }

    fn store_place(&mut self, place: &Place, value: &str) {
        if place.ty == Ty::Unit {
            return;
        }
        let addr = self.place_addr(place);
        let ty = self.llvm_ty(&place.ty);
        self.line(format!("  store {ty} {value}, ptr {addr}"));
    }

    /// Address (ptr value) of a place.
    fn place_addr(&mut self, place: &Place) -> String {
        let body = self.body.expect("emitting a function");
        let mut addr = format!("%local{}", place.local.0);
        let mut current_ty = body.local_ty(place.local).clone();
        for projection in &place.projections {
            match projection {
                Projection::Deref => {
                    let loaded = self.fresh();
                    self.line(format!("  {loaded} = load ptr, ptr {addr}"));
                    addr = loaded;
                    current_ty = match current_ty {
                        Ty::Reference { inner, .. } | Ty::Pointer { inner, .. } => *inner,
                        other => other,
                    };
                }
                Projection::Field { index, ty, .. } => {
                    // Field through a pointer/reference: load it first.
                    if let Ty::Reference { inner, .. } | Ty::Pointer { inner, .. } = &current_ty {
                        let loaded = self.fresh();
                        self.line(format!("  {loaded} = load ptr, ptr {addr}"));
                        addr = loaded;
                        current_ty = (**inner).clone();
                    }
                    let aggregate_ty = self.llvm_ty(&current_ty);
                    let gep = self.fresh();
                    self.line(format!(
                        "  {gep} = getelementptr inbounds {aggregate_ty}, ptr {addr}, i64 0, i32 {index}"
                    ));
                    addr = gep;
                    current_ty = ty.clone();
                }
                Projection::Index(index_operand) => {
                    let index = self.operand(index_operand);
                    let index64 = self.cast_int(&index, index_operand.ty(), 64);
                    match &current_ty {
                        Ty::Pointer { inner, .. } | Ty::Reference { inner, .. } => {
                            let loaded = self.fresh();
                            self.line(format!("  {loaded} = load ptr, ptr {addr}"));
                            let elem_ty = self.llvm_ty(inner);
                            let gep = self.fresh();
                            self.line(format!(
                                "  {gep} = getelementptr inbounds {elem_ty}, ptr {loaded}, i64 {index64}"
                            ));
                            addr = gep;
                            current_ty = (**inner).clone();
                        }
                        Ty::Array { element, .. } => {
                            let array_ty = self.llvm_ty(&current_ty);
                            let gep = self.fresh();
                            self.line(format!(
                                "  {gep} = getelementptr inbounds {array_ty}, ptr {addr}, i64 0, i64 {index64}"
                            ));
                            addr = gep;
                            current_ty = (**element).clone();
                        }
                        Ty::Str => {
                            // Byte index into a C string.
                            let loaded = self.fresh();
                            self.line(format!("  {loaded} = load ptr, ptr {addr}"));
                            let gep = self.fresh();
                            self.line(format!(
                                "  {gep} = getelementptr inbounds i8, ptr {loaded}, i64 {index64}"
                            ));
                            addr = gep;
                            current_ty = Ty::Char;
                        }
                        other => {
                            self.unsupported(&format!("indexing {other}"), place.span);
                        }
                    }
                }
                Projection::Downcast { .. } => {
                    self.unsupported("enum/Option/Result layout", place.span);
                }
            }
        }
        addr
    }

    fn operand(&mut self, operand: &Operand) -> String {
        match operand {
            Operand::Copy(place) | Operand::Move(place) => {
                if place.ty == Ty::Unit {
                    return "0".to_owned();
                }
                let addr = self.place_addr(place);
                let ty = self.llvm_ty(&place.ty);
                let loaded = self.fresh();
                self.line(format!("  {loaded} = load {ty}, ptr {addr}"));
                loaded
            }
            Operand::Constant(constant, ty) => self.constant(constant, ty),
            Operand::Function(name, _) => format!("@{}", self.fn_symbol(name)),
            Operand::ConstRef(name, ty) => self.const_ref(name, ty),
        }
    }

    fn const_ref(&mut self, name: &str, ty: &Ty) -> String {
        let found = self
            .mir
            .constants
            .iter()
            .find(|c| c.name == name)
            .map(|c| c.value.clone());
        if let Some(expr) = found {
            if let Some(constant) = const_expr_value(&expr) {
                self.constant(&constant, ty)
            } else {
                self.unsupported(&format!("const `{name}` initializer"), expr.span);
                "0".to_owned()
            }
        } else {
            self.unsupported(&format!("unresolved value `{name}`"), Span::new(0, 0));
            "0".to_owned()
        }
    }

    fn constant(&mut self, constant: &Constant, ty: &Ty) -> String {
        match constant {
            Constant::Int {
                magnitude,
                negative,
            } => {
                let bits = match ty {
                    Ty::Int(int) => int.bits(),
                    Ty::Char => 32,
                    _ => 64,
                };
                // Bit-pattern reinterpretation: magnitudes up to 2^127
                // (for i128::MIN) wrap exactly as two's complement.
                #[allow(clippy::cast_possible_wrap)]
                let magnitude = *magnitude as i128;
                let value = if *negative {
                    magnitude.wrapping_neg()
                } else {
                    magnitude
                };
                // Truncate to the target width for LLVM's parser.
                let masked = if bits >= 128 {
                    value
                } else {
                    let shift = 128 - bits;
                    (value << shift) >> shift
                };
                masked.to_string()
            }
            Constant::Float(value) => {
                // LLVM requires a decimal point in float constants
                // (`4.0e0`, not `4e0`); use the exact bit pattern instead,
                // which LLVM accepts for both float and double.
                if matches!(ty, Ty::Float(FloatTy::F32)) {
                    // The literal is an f32 value stored in an f64.
                    #[allow(clippy::cast_possible_truncation)]
                    let narrowed = *value as f32;
                    format!("0x{:016X}", f64::from(narrowed).to_bits())
                } else {
                    format!("0x{:016X}", value.to_bits())
                }
            }
            Constant::String(value) => self.string_global(value),
            Constant::Char(c) => (*c as u32).to_string(),
            Constant::Bool(b) => if *b { "1" } else { "0" }.to_owned(),
            Constant::Unit => "0".to_owned(),
            Constant::Null => "null".to_owned(),
        }
    }

    fn cast_int(&mut self, value: &str, from: &Ty, to_bits: u32) -> String {
        let from_bits = match from {
            Ty::Int(int) => int.bits(),
            Ty::Bool => 8,
            Ty::Char => 32,
            _ => 64,
        };
        if from_bits == to_bits {
            return value.to_owned();
        }
        let signed = matches!(from, Ty::Int(int) if int.is_signed());
        let op = if to_bits > from_bits {
            if signed {
                "sext"
            } else {
                "zext"
            }
        } else {
            "trunc"
        };
        let out = self.fresh();
        self.line(format!("  {out} = {op} i{from_bits} {value} to i{to_bits}"));
        out
    }

    fn rvalue(&mut self, rvalue: &Rvalue, expected: &Ty, span: Span) -> String {
        match rvalue {
            Rvalue::Use(operand) => self.operand(operand),
            Rvalue::Binary(op, lhs, rhs) => self.binary(*op, lhs, rhs, span),
            Rvalue::Unary(op, operand) => self.unary(*op, operand, span),
            Rvalue::Borrow { place, .. } => self.place_addr(place),
            Rvalue::Aggregate(kind, fields) => {
                match kind {
                    AggregateKind::Struct { .. }
                    | AggregateKind::Array
                    | AggregateKind::Tuple
                    | AggregateKind::Range { .. } => {}
                    AggregateKind::Variant { .. } => {
                        self.unsupported("enum/Option/Result layout", span);
                    }
                }
                let agg_ty = self.llvm_ty(expected);
                let mut current = "undef".to_owned();
                for (index, field) in fields.iter().enumerate() {
                    let value = self.operand(field);
                    let field_ty = self.llvm_ty(field.ty());
                    let next = self.fresh();
                    self.line(format!(
                        "  {next} = insertvalue {agg_ty} {current}, {field_ty} {value}, {index}"
                    ));
                    current = next;
                }
                if fields.is_empty() {
                    "zeroinitializer".clone_into(&mut current);
                }
                current
            }
            Rvalue::Cast { operand, to } => self.cast(operand, to, span),
            Rvalue::Len(place) => match &place.ty {
                Ty::Array { len, .. } => len.unwrap_or(0).to_string(),
                Ty::Str => {
                    // strlen via printf-family declaration would need a
                    // declare; emit a call to strlen declared on demand is
                    // not possible mid-function, so this is unsupported.
                    self.unsupported("String length / iteration", span);
                    "0".to_owned()
                }
                other => {
                    self.unsupported(&format!("length of {other}"), span);
                    "0".to_owned()
                }
            },
            Rvalue::Discriminant(_) => {
                self.unsupported("enum/Option/Result layout", span);
                "0".to_owned()
            }
            Rvalue::IterElement { collection, index } => {
                let mut place = collection.clone();
                place.projections.push(Projection::Index(index.clone()));
                place.ty = expected.clone();
                self.operand(&Operand::Copy(place))
            }
        }
    }

    fn cast(&mut self, operand: &Operand, to: &Ty, span: Span) -> String {
        let from = operand.ty().clone();
        let value = self.operand(operand);
        if from == *to {
            return value;
        }
        let from_ty = self.llvm_ty(&from);
        let to_ty = self.llvm_ty(to);
        let op = match (&from, to) {
            (Ty::Int(a), Ty::Int(b)) => match b.bits().cmp(&a.bits()) {
                std::cmp::Ordering::Greater => {
                    if a.is_signed() {
                        "sext"
                    } else {
                        "zext"
                    }
                }
                std::cmp::Ordering::Less => "trunc",
                std::cmp::Ordering::Equal => return value,
            },
            (Ty::Bool | Ty::Char, Ty::Int(b)) => {
                let from_bits = if from == Ty::Bool { 8 } else { 32 };
                match b.bits().cmp(&from_bits) {
                    std::cmp::Ordering::Greater => "zext",
                    std::cmp::Ordering::Less => "trunc",
                    std::cmp::Ordering::Equal => return value,
                }
            }
            (Ty::Int(_), Ty::Bool) => {
                // Normalize to 0/1.
                let cmp = self.fresh();
                self.line(format!("  {cmp} = icmp ne {from_ty} {value}, 0"));
                let out = self.fresh();
                self.line(format!("  {out} = zext i1 {cmp} to i8"));
                return out;
            }
            (Ty::Int(a), Ty::Float(_)) => {
                if a.is_signed() {
                    "sitofp"
                } else {
                    "uitofp"
                }
            }
            (Ty::Float(_), Ty::Int(b)) => {
                if b.is_signed() {
                    "fptosi"
                } else {
                    "fptoui"
                }
            }
            (Ty::Float(FloatTy::F32), Ty::Float(FloatTy::F64)) => "fpext",
            (Ty::Float(FloatTy::F64), Ty::Float(FloatTy::F32)) => "fptrunc",
            (Ty::Pointer { .. } | Ty::Reference { .. } | Ty::FnPointer { .. }, Ty::Int(_)) => {
                "ptrtoint"
            }
            (Ty::Int(_), Ty::Pointer { .. }) => "inttoptr",
            (
                Ty::Pointer { .. } | Ty::Reference { .. } | Ty::Fn { .. } | Ty::FnPointer { .. },
                Ty::Pointer { .. } | Ty::FnPointer { .. },
            )
            | (Ty::Char, Ty::Char) => return value,
            _ => {
                self.unsupported(&format!("cast from {from} to {to}"), span);
                return value;
            }
        };
        let out = self.fresh();
        self.line(format!("  {out} = {op} {from_ty} {value} to {to_ty}"));
        out
    }

    fn unary(&mut self, op: UnaryOp, operand: &Operand, span: Span) -> String {
        let value = self.operand(operand);
        let ty = self.llvm_ty(operand.ty());
        match op {
            UnaryOp::Neg => {
                let out = self.fresh();
                if operand.ty().is_float() {
                    self.line(format!("  {out} = fneg {ty} {value}"));
                } else {
                    self.line(format!("  {out} = sub {ty} 0, {value}"));
                }
                out
            }
            UnaryOp::Not => {
                let out = self.fresh();
                self.line(format!("  {out} = xor {ty} {value}, 1"));
                out
            }
            UnaryOp::BitNot => {
                let out = self.fresh();
                self.line(format!("  {out} = xor {ty} {value}, -1"));
                out
            }
            UnaryOp::Deref | UnaryOp::Borrow | UnaryOp::BorrowMut => {
                self.unsupported("this unary operation in value position", span);
                value
            }
        }
    }

    fn binary(&mut self, op: BinaryOp, lhs: &Operand, rhs: &Operand, span: Span) -> String {
        let lhs_ty = lhs.ty().clone();
        let rhs_ty = rhs.ty().clone();
        // Pointer arithmetic / difference.
        if lhs_ty.is_pointer() || rhs_ty.is_pointer() {
            return self.pointer_binary(op, lhs, rhs, span);
        }
        let left = self.operand(lhs);
        let right = self.operand(rhs);
        let ty = self.llvm_ty(&lhs_ty);
        let signed = matches!(&lhs_ty, Ty::Int(int) if int.is_signed());
        let is_float = lhs_ty.is_float();
        let out = self.fresh();
        let instruction = match op {
            BinaryOp::Add => format!(
                "{} {ty} {left}, {right}",
                if is_float { "fadd" } else { "add" }
            ),
            BinaryOp::Sub => format!(
                "{} {ty} {left}, {right}",
                if is_float { "fsub" } else { "sub" }
            ),
            BinaryOp::Mul => format!(
                "{} {ty} {left}, {right}",
                if is_float { "fmul" } else { "mul" }
            ),
            BinaryOp::Div => format!(
                "{} {ty} {left}, {right}",
                if is_float {
                    "fdiv"
                } else if signed {
                    "sdiv"
                } else {
                    "udiv"
                }
            ),
            BinaryOp::Rem => format!(
                "{} {ty} {left}, {right}",
                if signed { "srem" } else { "urem" }
            ),
            BinaryOp::BitAnd => format!("and {ty} {left}, {right}"),
            BinaryOp::BitOr => format!("or {ty} {left}, {right}"),
            BinaryOp::BitXor => format!("xor {ty} {left}, {right}"),
            BinaryOp::Shl => {
                let shift = self.cast_int(&right, &rhs_ty, int_bits(&lhs_ty));
                format!("shl {ty} {left}, {shift}")
            }
            BinaryOp::Shr => {
                let shift = self.cast_int(&right, &rhs_ty, int_bits(&lhs_ty));
                format!(
                    "{} {ty} {left}, {shift}",
                    if signed { "ashr" } else { "lshr" }
                )
            }
            BinaryOp::Eq
            | BinaryOp::NotEq
            | BinaryOp::Lt
            | BinaryOp::LtEq
            | BinaryOp::Gt
            | BinaryOp::GtEq => {
                let pred = if is_float {
                    match op {
                        BinaryOp::Eq => "oeq",
                        BinaryOp::NotEq => "one",
                        BinaryOp::Lt => "olt",
                        BinaryOp::LtEq => "ole",
                        BinaryOp::Gt => "ogt",
                        _ => "oge",
                    }
                } else {
                    match (op, signed) {
                        (BinaryOp::Eq, _) => "eq",
                        (BinaryOp::NotEq, _) => "ne",
                        (BinaryOp::Lt, true) => "slt",
                        (BinaryOp::Lt, false) => "ult",
                        (BinaryOp::LtEq, true) => "sle",
                        (BinaryOp::LtEq, false) => "ule",
                        (BinaryOp::Gt, true) => "sgt",
                        (BinaryOp::Gt, false) => "ugt",
                        (BinaryOp::GtEq, true) => "sge",
                        _ => "uge",
                    }
                };
                let cmp = self.fresh();
                let cmp_op = if is_float { "fcmp" } else { "icmp" };
                self.line(format!("  {cmp} = {cmp_op} {pred} {ty} {left}, {right}"));
                self.line(format!("  {out} = zext i1 {cmp} to i8"));
                return out;
            }
            BinaryOp::And | BinaryOp::Or | BinaryOp::Range | BinaryOp::RangeInclusive => {
                self.unsupported("this operator in value position", span);
                format!("add {ty} {left}, {right}")
            }
        };
        self.line(format!("  {out} = {instruction}"));
        out
    }

    fn pointer_binary(&mut self, op: BinaryOp, lhs: &Operand, rhs: &Operand, span: Span) -> String {
        match op {
            BinaryOp::Add | BinaryOp::Sub if lhs.ty().is_pointer() && rhs.ty().is_integer() => {
                let base = self.operand(lhs);
                let offset = self.operand(rhs);
                let offset64 = self.cast_int(&offset, rhs.ty(), 64);
                let offset64 = if op == BinaryOp::Sub {
                    let neg = self.fresh();
                    self.line(format!("  {neg} = sub i64 0, {offset64}"));
                    neg
                } else {
                    offset64
                };
                let elem = match lhs.ty() {
                    Ty::Pointer { inner, .. } => (**inner).clone(),
                    _ => Ty::Unit,
                };
                let elem_ty = if elem == Ty::Unit {
                    "i8".to_owned()
                } else {
                    self.llvm_ty(&elem)
                };
                let out = self.fresh();
                self.line(format!(
                    "  {out} = getelementptr inbounds {elem_ty}, ptr {base}, i64 {offset64}"
                ));
                out
            }
            BinaryOp::Add if rhs.ty().is_pointer() && lhs.ty().is_integer() => {
                self.pointer_binary(op, rhs, lhs, span)
            }
            BinaryOp::Sub if lhs.ty().is_pointer() && rhs.ty().is_pointer() => {
                let left = self.operand(lhs);
                let right = self.operand(rhs);
                let li = self.fresh();
                self.line(format!("  {li} = ptrtoint ptr {left} to i64"));
                let ri = self.fresh();
                self.line(format!("  {ri} = ptrtoint ptr {right} to i64"));
                let diff = self.fresh();
                self.line(format!("  {diff} = sub i64 {li}, {ri}"));
                let elem = match lhs.ty() {
                    Ty::Pointer { inner, .. } => (**inner).clone(),
                    _ => Ty::Unit,
                };
                if elem == Ty::Unit {
                    return diff;
                }
                let elem_ty = self.llvm_ty(&elem);
                let size_ptr = self.fresh();
                self.line(format!(
                    "  {size_ptr} = getelementptr {elem_ty}, ptr null, i64 1"
                ));
                let size = self.fresh();
                self.line(format!("  {size} = ptrtoint ptr {size_ptr} to i64"));
                let out = self.fresh();
                self.line(format!("  {out} = sdiv i64 {diff}, {size}"));
                out
            }
            BinaryOp::Eq
            | BinaryOp::NotEq
            | BinaryOp::Lt
            | BinaryOp::LtEq
            | BinaryOp::Gt
            | BinaryOp::GtEq => {
                let left = self.operand(lhs);
                let right = self.operand(rhs);
                let pred = match op {
                    BinaryOp::Eq => "eq",
                    BinaryOp::NotEq => "ne",
                    BinaryOp::Lt => "ult",
                    BinaryOp::LtEq => "ule",
                    BinaryOp::Gt => "ugt",
                    _ => "uge",
                };
                let cmp = self.fresh();
                self.line(format!("  {cmp} = icmp {pred} ptr {left}, {right}"));
                let out = self.fresh();
                self.line(format!("  {out} = zext i1 {cmp} to i8"));
                out
            }
            _ => {
                self.unsupported("this pointer operation", span);
                "null".to_owned()
            }
        }
    }

    fn terminator(&mut self, body: &'a Body, terminator: &Terminator) {
        match terminator {
            Terminator::Goto(target) => {
                self.line(format!("  br label %bb{}", target.0));
            }
            Terminator::SwitchInt {
                discr,
                targets,
                otherwise,
            } => {
                let value = self.operand(discr);
                let ty = self.llvm_ty(discr.ty());
                if targets.len() == 1 && targets[0].0 == 1 {
                    let cmp = self.fresh();
                    self.line(format!("  {cmp} = icmp ne {ty} {value}, 0"));
                    self.line(format!(
                        "  br i1 {cmp}, label %bb{}, label %bb{}",
                        targets[0].1 .0, otherwise.0
                    ));
                } else {
                    let arms: Vec<String> = targets
                        .iter()
                        .map(|(v, b)| format!("{ty} {v}, label %bb{}", b.0))
                        .collect();
                    self.line(format!(
                        "  switch {ty} {value}, label %bb{} [ {} ]",
                        otherwise.0,
                        arms.join(" ")
                    ));
                }
            }
            Terminator::Call {
                func,
                args,
                destination,
                target,
                span,
            } => {
                self.call(func, args, destination, *span);
                match target {
                    Some(target) => self.line(format!("  br label %bb{}", target.0)),
                    None => self.line("  unreachable".to_owned()),
                }
            }
            Terminator::Return => {
                if body.ret_ty == Ty::Unit {
                    self.line("  ret void".to_owned());
                } else {
                    let ty = self.llvm_ty(&body.ret_ty);
                    let loaded = self.fresh();
                    self.line(format!("  {loaded} = load {ty}, ptr %local0"));
                    self.line(format!("  ret {ty} {loaded}"));
                }
            }
            Terminator::Unreachable => self.line("  unreachable".to_owned()),
            Terminator::Panic { message, .. } => {
                let value = self.operand(message);
                if self.runtime {
                    // Caught at the task boundary; in main it prints
                    // and exits 101 (see nexa_runtime.c).
                    self.line(format!("  call void @nexa_panic(ptr {value})"));
                } else {
                    // Print the message, then exit(101) like a Rust panic.
                    let fmt = self.string_global("%s\n");
                    self.line(format!(
                        "  call i32 (ptr, ...) @printf(ptr {fmt}, ptr {value})"
                    ));
                    self.line("  call void @exit(i32 101)".to_owned());
                }
                self.line("  unreachable".to_owned());
            }
            Terminator::Spawn {
                function,
                args,
                destination,
                target,
                span,
            } => {
                self.spawn(function, args, destination, *span);
                self.line(format!("  br label %bb{}", target.0));
            }
            Terminator::Await {
                handle,
                destination,
                target,
                span,
            } => {
                let handle_value = self.operand(handle);
                let result_ptr = self.fresh();
                self.line(format!(
                    "  {result_ptr} = call ptr @nexa_task_await(ptr {handle_value})"
                ));
                if destination.ty != Ty::Unit {
                    let ty = self.llvm_ty(&destination.ty);
                    let loaded = self.fresh();
                    self.line(format!("  {loaded} = load {ty}, ptr {result_ptr}"));
                    self.store_place(destination, &loaded);
                }
                let _ = span;
                self.line(format!("  br label %bb{}", target.0));
            }
        }
    }

    fn spawn(&mut self, function: &str, args: &[Operand], destination: &Place, span: Span) {
        let Some(callee) = self.mir.functions.iter().find(|b| b.name == function) else {
            self.unsupported(
                &format!("spawn of unknown task function `{function}`"),
                span,
            );
            return;
        };
        let (offsets, _, total) = self.task_args_layout(callee);
        let args_ptr = self.fresh();
        self.line(format!(
            "  {args_ptr} = call ptr @nexa_alloc(i64 {})",
            total.max(8)
        ));
        for (index, arg) in args.iter().enumerate() {
            let value = self.operand(arg);
            let ty = self.llvm_ty(arg.ty());
            if ty == "void" {
                continue;
            }
            let addr = self.byte_offset(&args_ptr, offsets.get(index).copied().unwrap_or(0));
            self.line(format!("  store {ty} {value}, ptr {addr}"));
        }
        let handle = self.fresh();
        self.line(format!(
            "  {handle} = call ptr @nexa_task_spawn(ptr @nexa_tramp_{}, ptr {args_ptr})",
            sanitize(function)
        ));
        self.store_place(destination, &handle);
    }

    /// Load the handle/channel pointer behind a borrowed receiver
    /// argument (`&channel`, `&handle`).
    fn receiver_ptr(&mut self, arg: &Operand) -> String {
        let value = self.operand(arg);
        if matches!(arg.ty(), Ty::Reference { .. }) {
            let loaded = self.fresh();
            self.line(format!("  {loaded} = load ptr, ptr {value}"));
            loaded
        } else {
            value
        }
    }

    fn channel_recv(&mut self, receiver: &Operand, destination: &Place) {
        let channel = self.receiver_ptr(receiver);
        let elem_ty = self.llvm_ty(&destination.ty);
        let align = self.layout(&destination.ty).map_or(8, |(_, a)| a);
        let slot = self.fresh();
        self.line(format!("  {slot} = alloca {elem_ty}, align {align}"));
        let ok = self.fresh();
        self.line(format!(
            "  {ok} = call i32 @nexa_channel_recv(ptr {channel}, ptr {slot})"
        ));
        let cmp = self.fresh();
        self.line(format!("  {cmp} = icmp eq i32 {ok}, 0"));
        let id = self.tmp;
        self.tmp += 1;
        self.line(format!(
            "  br i1 {cmp}, label %recv_closed{id}, label %recv_ok{id}"
        ));
        self.line(format!("recv_closed{id}:"));
        let message = self.string_global("NX0705: recv on a closed, empty channel");
        self.line(format!("  call void @nexa_panic(ptr {message})"));
        self.line("  unreachable".to_owned());
        self.line(format!("recv_ok{id}:"));
        let loaded = self.fresh();
        self.line(format!("  {loaded} = load {elem_ty}, ptr {slot}"));
        self.store_place(destination, &loaded);
    }

    fn runtime_builtin(&mut self, name: &str, args: &[Operand], destination: &Place, span: Span) {
        match name {
            "sleep_ms" => {
                if let Some(arg) = args.first() {
                    let value = self.operand(arg);
                    let ms = self.cast_int(&value, arg.ty(), 64);
                    self.line(format!("  call void @nexa_sleep_ms(i64 {ms})"));
                }
            }
            "yield_now" => {
                self.line("  call void @nexa_yield_now()".to_owned());
            }
            "channel" | "channel_bounded" => {
                let element = match &destination.ty {
                    Ty::Named { args, .. } => args.first().cloned().unwrap_or(Ty::Unknown),
                    _ => Ty::Unknown,
                };
                let elem_size = self.layout(&element).map_or(8, |(size, _)| size);
                let capacity = if name == "channel_bounded" {
                    args.first().map_or("-1".to_owned(), |arg| {
                        let value = self.operand(arg);
                        self.cast_int(&value, arg.ty(), 64)
                    })
                } else {
                    "-1".to_owned()
                };
                let channel = self.fresh();
                self.line(format!(
                    "  {channel} = call ptr @nexa_channel_new(i64 {elem_size}, i64 {capacity})"
                ));
                self.store_place(destination, &channel);
            }
            "channel_send" => {
                if let (Some(receiver), Some(value_arg)) = (args.first(), args.get(1)) {
                    let channel = self.receiver_ptr(receiver);
                    let value = self.operand(value_arg);
                    let slot = self.spill(value_arg.ty(), &value);
                    let sent = self.fresh();
                    self.line(format!(
                        "  {sent} = call i32 @nexa_channel_send(ptr {channel}, ptr {slot})"
                    ));
                    let byte = self.fresh();
                    self.line(format!("  {byte} = trunc i32 {sent} to i8"));
                    self.store_place(destination, &byte);
                }
            }
            "channel_recv" => {
                if let Some(receiver) = args.first() {
                    self.channel_recv(receiver, destination);
                }
            }
            "channel_close" => {
                if let Some(receiver) = args.first() {
                    let channel = self.receiver_ptr(receiver);
                    self.line(format!("  call void @nexa_channel_close(ptr {channel})"));
                }
            }
            "channel_clone" => {
                if let Some(receiver) = args.first() {
                    let channel = self.receiver_ptr(receiver);
                    let cloned = self.fresh();
                    self.line(format!(
                        "  {cloned} = call ptr @nexa_channel_clone(ptr {channel})"
                    ));
                    self.store_place(destination, &cloned);
                }
            }
            "task_cancel" | "task_is_done" => {
                if let Some(receiver) = args.first() {
                    let handle = self.receiver_ptr(receiver);
                    let result = self.fresh();
                    self.line(format!("  {result} = call i32 @nexa_{name}(ptr {handle})"));
                    let byte = self.fresh();
                    self.line(format!("  {byte} = trunc i32 {result} to i8"));
                    self.store_place(destination, &byte);
                }
            }
            _ => self.unsupported(&format!("runtime builtin `{name}`"), span),
        }
    }

    /// Resolve a call target to (callee text, parameter types, return
    /// type, crosses the C ABI).
    fn resolve_callee(
        &mut self,
        func: &Operand,
        span: Span,
    ) -> Option<(String, Vec<Ty>, Ty, bool)> {
        let resolved = match func {
            Operand::Function(name, _) => {
                let symbol = self.fn_symbol(name);
                if let Some(extern_fn) = self.mir.extern_functions.iter().find(|f| f.name == *name)
                {
                    (
                        format!("@{symbol}"),
                        extern_fn.params.iter().map(|(_, t)| t.clone()).collect(),
                        extern_fn.ret.clone(),
                        true,
                    )
                } else if let Some(callee_body) =
                    self.mir.functions.iter().find(|b| b.name == *name)
                {
                    (
                        format!("@{symbol}"),
                        callee_body
                            .params
                            .iter()
                            .map(|p| callee_body.local_ty(*p).clone())
                            .collect(),
                        callee_body.ret_ty.clone(),
                        false,
                    )
                } else {
                    self.unsupported(&format!("call to unresolved function `{name}`"), span);
                    return None;
                }
            }
            other => {
                let value = self.operand(other);
                match other.ty() {
                    Ty::FnPointer {
                        extern_c,
                        params,
                        ret,
                    } => (value, params.clone(), (**ret).clone(), *extern_c),
                    Ty::Fn { params, ret, .. } => (value, params.clone(), (**ret).clone(), false),
                    ty => {
                        self.unsupported(&format!("indirect call through {ty}"), span);
                        return None;
                    }
                }
            }
        };
        Some(resolved)
    }

    /// Build the LLVM argument list, applying C ABI coercion; also
    /// returns the sret slot when the return type needs one.
    fn call_args(
        &mut self,
        args: &[Operand],
        sig_params: &[Ty],
        sig_ret: &Ty,
        c_abi: bool,
    ) -> (Vec<String>, Option<String>) {
        let mut arg_text = Vec::new();
        // C ABI: a large struct return uses a hidden sret pointer.
        let sret_slot = if c_abi && self.abi_class(sig_ret) == AbiClass::Memory {
            let llvm = self.llvm_ty(sig_ret);
            let align = self.layout(sig_ret).map_or(8, |(_, a)| a);
            let slot = self.fresh();
            self.line(format!("  {slot} = alloca {llvm}, align {align}"));
            arg_text.push(format!("ptr sret({llvm}) align {align} {slot}"));
            Some(slot)
        } else {
            None
        };
        for (index, arg) in args.iter().enumerate() {
            let value = self.operand(arg);
            let param_ty = sig_params.get(index).unwrap_or_else(|| arg.ty()).clone();
            if c_abi {
                match self.abi_class(&param_ty) {
                    AbiClass::Coerced(parts) => {
                        let slot = self.spill(&param_ty, &value);
                        for (i, part) in parts.iter().enumerate() {
                            let loaded = self.load_at(&slot, i * 8, part);
                            arg_text.push(format!("{part} {loaded}"));
                        }
                        continue;
                    }
                    AbiClass::Memory => {
                        let llvm = self.llvm_ty(&param_ty);
                        let align = self.layout(&param_ty).map_or(8, |(_, a)| a);
                        let slot = self.spill(&param_ty, &value);
                        arg_text.push(format!("ptr byval({llvm}) align {align} {slot}"));
                        continue;
                    }
                    AbiClass::Direct => {}
                }
            }
            let llvm_param = self.llvm_ty(&param_ty);
            arg_text.push(format!("{llvm_param} {value}"));
        }
        (arg_text, sret_slot)
    }

    fn call(&mut self, func: &Operand, args: &[Operand], destination: &Place, span: Span) {
        // Builtins.
        if let Operand::Function(name, _) = func {
            match name.as_str() {
                "print" => {
                    if let Some(arg) = args.first() {
                        self.print(arg, span);
                    }
                    return;
                }
                name if RUNTIME_BUILTINS.contains(&name) => {
                    self.runtime_builtin(name, args, destination, span);
                    return;
                }
                "is_null" => {
                    if let Some(arg) = args.first() {
                        let value = self.operand(arg);
                        let cmp = self.fresh();
                        self.line(format!("  {cmp} = icmp eq ptr {value}, null"));
                        let out = self.fresh();
                        self.line(format!("  {out} = zext i1 {cmp} to i8"));
                        self.store_place(destination, &out);
                    }
                    return;
                }
                _ => {}
            }
        }
        let Some((callee, sig_params, sig_ret, c_abi)) = self.resolve_callee(func, span) else {
            return;
        };
        let (arg_text, sret_slot) = self.call_args(args, &sig_params, &sig_ret, c_abi);
        if let Some(slot) = sret_slot {
            self.line(format!("  call void {callee}({})", arg_text.join(", ")));
            let llvm = self.llvm_ty(&sig_ret);
            let result = self.fresh();
            self.line(format!("  {result} = load {llvm}, ptr {slot}"));
            self.store_place(destination, &result);
        } else if c_abi {
            match self.abi_class(&sig_ret) {
                AbiClass::Coerced(parts) => {
                    let ret_text = if parts.len() == 1 {
                        parts[0].clone()
                    } else {
                        format!("{{ {} }}", parts.join(", "))
                    };
                    let result = self.fresh();
                    self.line(format!(
                        "  {result} = call {ret_text} {callee}({})",
                        arg_text.join(", ")
                    ));
                    // Reassemble the struct through memory.
                    let llvm = self.llvm_ty(&sig_ret);
                    let align = self.layout(&sig_ret).map_or(8, |(_, a)| a);
                    let slot = self.fresh();
                    self.line(format!("  {slot} = alloca {llvm}, align {align}"));
                    if parts.len() == 1 {
                        self.line(format!("  store {} {result}, ptr {slot}", parts[0]));
                    } else {
                        for (i, part) in parts.iter().enumerate() {
                            let piece = self.fresh();
                            self.line(format!("  {piece} = extractvalue {ret_text} {result}, {i}"));
                            let addr = self.byte_offset(&slot, i * 8);
                            self.line(format!("  store {part} {piece}, ptr {addr}"));
                        }
                    }
                    let value = self.fresh();
                    self.line(format!("  {value} = load {llvm}, ptr {slot}"));
                    self.store_place(destination, &value);
                }
                AbiClass::Direct if sig_ret == Ty::Unit => {
                    self.line(format!("  call void {callee}({})", arg_text.join(", ")));
                }
                AbiClass::Direct => {
                    let ret_ty = self.llvm_ty(&sig_ret);
                    let result = self.fresh();
                    self.line(format!(
                        "  {result} = call {ret_ty} {callee}({})",
                        arg_text.join(", ")
                    ));
                    self.store_place(destination, &result);
                }
                AbiClass::Memory => unreachable!("sret handled above"),
            }
        } else if sig_ret == Ty::Unit {
            self.line(format!("  call void {callee}({})", arg_text.join(", ")));
        } else {
            let ret_ty = self.llvm_ty(&sig_ret);
            let result = self.fresh();
            self.line(format!(
                "  {result} = call {ret_ty} {callee}({})",
                arg_text.join(", ")
            ));
            self.store_place(destination, &result);
        }
    }

    fn print(&mut self, arg: &Operand, span: Span) {
        let ty = arg.ty().clone();
        let value = self.operand(arg);
        match &ty {
            Ty::Str | Ty::Pointer { .. } if matches!(&ty, Ty::Str) => {
                let fmt = self.string_global("%s\n");
                self.line(format!(
                    "  call i32 (ptr, ...) @printf(ptr {fmt}, ptr {value})"
                ));
            }
            Ty::Int(int) => {
                let (fmt, promoted) = if int.bits() >= 64 {
                    (
                        if int.is_signed() { "%lld\n" } else { "%llu\n" },
                        value.clone(),
                    )
                } else {
                    let promoted = self.cast_int(&value, &ty, 32);
                    (if int.is_signed() { "%d\n" } else { "%u\n" }, promoted)
                };
                let fmt = self.string_global(fmt);
                let arg_ty = if int.bits() >= 64 { "i64" } else { "i32" };
                self.line(format!(
                    "  call i32 (ptr, ...) @printf(ptr {fmt}, {arg_ty} {promoted})"
                ));
            }
            Ty::Float(float) => {
                let promoted = if *float == FloatTy::F32 {
                    let out = self.fresh();
                    self.line(format!("  {out} = fpext float {value} to double"));
                    out
                } else {
                    value.clone()
                };
                let fmt = self.string_global("%g\n");
                self.line(format!(
                    "  call i32 (ptr, ...) @printf(ptr {fmt}, double {promoted})"
                ));
            }
            Ty::Bool => {
                let cmp = self.fresh();
                self.line(format!("  {cmp} = icmp ne i8 {value}, 0"));
                let true_str = self.string_global("true");
                let false_str = self.string_global("false");
                let selected = self.fresh();
                self.line(format!(
                    "  {selected} = select i1 {cmp}, ptr {true_str}, ptr {false_str}"
                ));
                let fmt = self.string_global("%s\n");
                self.line(format!(
                    "  call i32 (ptr, ...) @printf(ptr {fmt}, ptr {selected})"
                ));
            }
            Ty::Char => {
                let fmt = self.string_global("%c\n");
                self.line(format!(
                    "  call i32 (ptr, ...) @printf(ptr {fmt}, i32 {value})"
                ));
            }
            Ty::Pointer { .. } | Ty::Reference { .. } | Ty::FnPointer { .. } => {
                let fmt = self.string_global("%p\n");
                self.line(format!(
                    "  call i32 (ptr, ...) @printf(ptr {fmt}, ptr {value})"
                ));
            }
            other => {
                self.unsupported(&format!("print of {other}"), span);
            }
        }
    }
}

fn int_bits(ty: &Ty) -> u32 {
    match ty {
        Ty::Int(int) => int.bits(),
        Ty::Bool => 8,
        Ty::Char => 32,
        _ => 64,
    }
}

fn sanitize(name: &str) -> String {
    name.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect()
}

fn const_expr_value(expr: &nexa_hir::Expr) -> Option<Constant> {
    match &expr.kind {
        nexa_hir::ExprKind::Const(constant) => Some(constant.clone()),
        nexa_hir::ExprKind::Unary {
            op: UnaryOp::Neg,
            operand,
        } => match const_expr_value(operand) {
            Some(Constant::Int {
                magnitude,
                negative,
            }) => Some(Constant::Int {
                magnitude,
                negative: !negative,
            }),
            Some(Constant::Float(value)) => Some(Constant::Float(-value)),
            _ => None,
        },
        nexa_hir::ExprKind::Binary { op, lhs, rhs } => {
            let left = const_expr_value(lhs)?;
            let right = const_expr_value(rhs)?;
            match (left, right) {
                (
                    Constant::Int {
                        magnitude: a,
                        negative: na,
                    },
                    Constant::Int {
                        magnitude: b,
                        negative: nb,
                    },
                ) => {
                    // Magnitudes fit i128 for every supported integer type.
                    #[allow(clippy::cast_possible_wrap)]
                    let (a, b) = (a as i128, b as i128);
                    let a = if na { -a } else { a };
                    let b = if nb { -b } else { b };
                    let value = match op {
                        BinaryOp::Add => a.checked_add(b)?,
                        BinaryOp::Sub => a.checked_sub(b)?,
                        BinaryOp::Mul => a.checked_mul(b)?,
                        BinaryOp::Div if b != 0 => a.checked_div(b)?,
                        BinaryOp::Rem if b != 0 => a.checked_rem(b)?,
                        _ => return None,
                    };
                    Some(Constant::Int {
                        magnitude: value.unsigned_abs(),
                        negative: value < 0,
                    })
                }
                _ => None,
            }
        }
        _ => None,
    }
}

fn collect_strings_operand(operand: &Operand, out: &mut Vec<String>) {
    if let Operand::Constant(Constant::String(value), _) = operand {
        out.push(value.clone());
    }
    if let Some(place) = operand.place() {
        for projection in &place.projections {
            if let Projection::Index(index) = projection {
                collect_strings_operand(index, out);
            }
        }
    }
}

fn collect_strings_rvalue(rvalue: &Rvalue, out: &mut Vec<String>) {
    match rvalue {
        Rvalue::Use(operand) | Rvalue::Unary(_, operand) | Rvalue::Cast { operand, .. } => {
            collect_strings_operand(operand, out);
        }
        Rvalue::Binary(_, lhs, rhs) => {
            collect_strings_operand(lhs, out);
            collect_strings_operand(rhs, out);
        }
        Rvalue::Aggregate(_, fields) => {
            for field in fields {
                collect_strings_operand(field, out);
            }
        }
        Rvalue::IterElement { index, .. } => collect_strings_operand(index, out),
        Rvalue::Borrow { .. } | Rvalue::Len(_) | Rvalue::Discriminant(_) => {}
    }
}

fn collect_strings_terminator(terminator: &Terminator, out: &mut Vec<String>) {
    match terminator {
        Terminator::Call { args, .. } | Terminator::Spawn { args, .. } => {
            for arg in args {
                collect_strings_operand(arg, out);
            }
        }
        Terminator::SwitchInt { discr, .. } => collect_strings_operand(discr, out),
        Terminator::Await { handle, .. } => collect_strings_operand(handle, out),
        Terminator::Panic { message, .. } => collect_strings_operand(message, out),
        Terminator::Goto(_) | Terminator::Return | Terminator::Unreachable => {}
    }
}

/// Path helper for tests/tools: does `path` look like a static archive?
#[must_use]
pub fn is_static_library(path: &Path) -> bool {
    path.extension().is_some_and(|ext| ext == "a")
}
