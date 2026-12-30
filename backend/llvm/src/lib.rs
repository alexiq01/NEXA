//! LLVM native backend for NEXA (Milestones 6, 8 and 9).
//!
//! Generates LLVM IR text from MIR and links it with `clang`, which is how
//! native FFI becomes real: `extern "C"` declarations become LLVM
//! declarations with the exact link symbol, and C, C++ (through a C ABI
//! bridge) and Rust (`extern "C"` cdylib/staticlib) libraries are linked
//! as ordinary native libraries.
//!
//! Supported subset (anything else is a clear `NX0501` diagnostic, never a
//! silent miscompile): integer/float/bool/char arithmetic and comparisons,
//! locals, branches, loops, `match`, direct and indirect calls,
//! `print`/`panic`/`is_null` builtins, `repr(C)` and plain structs by
//! value, arrays, tuples, references and raw pointers, function pointers
//! (callbacks), casts, ranges in `for`, (Milestone 8) tasks/channels/
//! sleep/yield plus resource contracts, and (Milestone 9) enums,
//! `Option`/`Result`, `Vector<i64>`/`Vector<String>`, `String`
//! operations and the `__nexa_*` standard-library intrinsics, all via
//! the C runtime in `runtime/native/nexa_runtime.c`, which the driver
//! compiles and links (`-pthread -lm` on POSIX, `-lws2_32` on Windows)
//! when a program needs it. The runtime has a Win32 shim (SRWLOCK /
//! `CONDITION_VARIABLE` / `CreateThread` / Winsock2 / job-object memory
//! limit); it is syntax-checked against stub Win32 declarations
//! (`scripts/check-windows-runtime.sh`) but has not yet run on a real
//! Windows machine. FFI struct-by-value uses x86-64 System V
//! classification, so aggregate FFI is `NX0501` on Windows until Win64
//! classification lands; scalar/pointer FFI is unaffected.
//! Native tasks are OS threads; cancellation is cooperative (observed at
//! yield/sleep/channel/await checkpoints); a task panic is reported at
//! `await` as `NX0702` and exits 101. The runtime checkpoint/panic
//! path `longjmp`s out of the task, bypassing MIR drop statements in
//! the abandoned frames, so generated code registers every owning
//! local (String, Vector, Channel, task handles, closures, aggregates
//! containing them) on the runtime's thread-local cleanup stack at
//! frame entry and unregisters the frame on normal return; the
//! checkpoint/panic path runs the stack (newest first) before
//! `longjmp`. Locals are zero-initialized and moves/explicit drops
//! null heap leaves, so cleanup drops each value at most once.
//! Transient owning values that are live across a checkpoint or a
//! panicking evaluation are registered the same way and unregistered
//! when ownership transfers: the channel-send slot, the spawn
//! argument block, moved aggregate/enum/vector-literal fields and
//! closure captures under construction, moved call arguments (until
//! the call, where callee parameter locals take over), a moved
//! closure/channel/task-handle receiver across its blocking
//! operation, and a moved vector-set element. Remaining known
//! limits: a value produced into a register and stored to its
//! destination local has no checkpoint in between, but an owning
//! value handed to an `extern "C"` callee is the callee's
//! responsibility (a C callee that `longjmp`s or panics through a
//! callback can still leak it), reference cycles (such as a
//! recursive closure's environment, matching the VM) are not
//! collected, and `exit`-style process termination runs no drops.
//! Trait objects (`&dyn Trait`) are fat
//! pointers `{ data, vtable }` dispatched by indirect call through
//! a private vtable constant; `async fn` bodies are task bodies
//! (calling one spawns eagerly). Deadlock is not detected natively
//! (threads block; a `timeout` contract bounds it). Timeout is enforced
//! by a watchdog thread, memory by `setrlimit(RLIMIT_AS)` on Linux, and
//! `cpu` cores are declared-not-pinned (see `nexa-runtime`).
//!
//! Enum layout (Milestone 9): `{ i64 tag, [K x i64] payload }` where the
//! payload is sized for the largest variant; variant fields are stored
//! at byte offsets inside the payload with natural alignment capped at
//! 8. `String` is a pointer to a NUL-terminated heap string and
//! `Vector<T>` a pointer to a runtime vector struct. Owned values are
//! freed by generated drop glue at scope exit, on reassignment, and
//! on early return/break/continue (MIR `Drop` statements, including
//! compiler temps); moved-from places are nulled so drops are
//! idempotent, and the runtime allocation registry ignores literals
//! and foreign pointers. Nested values (structs/enums/tuples/arrays
//! containing strings/vectors, `Vector<String>`, channels with queued
//! elements, un-awaited task results) drop recursively. Embedded NUL
//! bytes truncate native string operations. Indexing is
//! bounds-checked with the same panic message as the VM.
//! Generics are monomorphized in MIR (`nexa_mir::mono`) before this
//! backend runs, so generic functions/structs/enums compile here at
//! each concrete instantiation. String equality is content-based
//! for owned, borrowed (`&String`/`&mut String`, nested references)
//! and literal operands, and reference equality generally compares
//! pointees (scalars by value), matching the VM. Closures (v0.4) are
//! fat values `{ ptr code, ptr env }`: `env` points at the capture
//! tuple, with a drop-function header in the 16 bytes before it,
//! freed by the closure drop glue; a plain function item coerced to
//! a closure gets a generated wrapper (named function) or trampoline
//! (function value in an environment slot). `Vector<T>` is generic:
//! elements are opaque byte blocks in the runtime vector, pushed/
//! popped/swapped/dropped through the `nexa_vec_*_bytes` runtime
//! functions with generated element drop glue. Aggregate equality
//! (v0.5: `==`/`!=` on structs/enums/`Option`/`Result`/`Vector<T>`/
//! tuples/arrays/ranges, owned or through a reference) is structural,
//! generated as per-type equality glue matching the VM's
//! `values_equal` (exact float equality, string content, channel/
//! task/pointer identity, 512-deep recursion cap); equality borrows
//! its operands and frees nothing. Values live across a panic are
//! dropped by the cleanup stack described above (panic still unwinds
//! by longjmp/exit, not through destructors).
//! The VM target does not support native FFI at all (see
//! `nexa_ffi::check_target`).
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
#[derive(Debug, Clone)]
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
    /// Clang optimization level (0-3). Default 2: native builds are
    /// release builds unless the user asks for -O0 explicitly.
    pub opt_level: u8,
}

impl Default for CompileOptions {
    fn default() -> Self {
        Self {
            output: PathBuf::new(),
            libraries: Vec::new(),
            library_dirs: Vec::new(),
            include_dirs: Vec::new(),
            extra_inputs: Vec::new(),
            clang: None,
            keep_ir: None,
            opt_level: 2,
        }
    }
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
    declare ptr @nexa_task_spawn(ptr, ptr, ptr, i64)\n\
    declare ptr @nexa_task_await(ptr)\n\
    declare ptr @nexa_task_await_timeout(ptr, i64)\n\
    declare void @nexa_task_await_finish(ptr)\n\
    declare void @nexa_task_release(ptr)\n\
    declare void @nexa_free_owned(ptr)\n\
    declare ptr @nexa_cleanup_mark()\n\
    declare void @nexa_cleanup_push(ptr, ptr, ptr)\n\
    declare void @nexa_cleanup_pop_to(ptr)\n\
    declare i32 @nexa_task_cancel(ptr)\n\
    declare i32 @nexa_task_is_done(ptr)\n\
    declare void @nexa_yield_now()\n\
    declare void @nexa_sleep_ms(i64)\n\
    declare void @nexa_panic(ptr) noreturn\n\
    declare ptr @nexa_channel_new(i64, i64)\n\
    declare i32 @nexa_channel_send(ptr, ptr)\n\
    declare i32 @nexa_channel_recv(ptr, ptr)\n\
    declare i32 @nexa_channel_try_recv(ptr, ptr)\n\
    declare i32 @nexa_channel_recv_timeout(ptr, ptr, i64)\n\
    declare void @nexa_channel_close(ptr)\n\
    declare ptr @nexa_channel_clone(ptr)\n\
    declare void @nexa_channel_release(ptr, ptr)\n\
    declare void @nexa_set_args(i32, ptr)\n\
    declare i64 @nexa_str_len(ptr)\n\
    declare ptr @nexa_str_concat(ptr, ptr)\n\
    declare i32 @nexa_str_eq(ptr, ptr)\n\
    declare i32 @nexa_str_cmp(ptr, ptr)\n\
    declare i32 @nexa_str_contains(ptr, ptr)\n\
    declare i32 @nexa_str_starts_with(ptr, ptr)\n\
    declare i32 @nexa_str_ends_with(ptr, ptr)\n\
    declare ptr @nexa_str_trim(ptr)\n\
    declare ptr @nexa_str_upper(ptr)\n\
    declare ptr @nexa_str_lower(ptr)\n\
    declare ptr @nexa_str_substr(ptr, i64, i64)\n\
    declare i64 @nexa_str_char_at(ptr, i64)\n\
    declare i64 @nexa_str_index(ptr, i64)\n\
    declare i32 @nexa_str_parse_int(ptr, ptr)\n\
    declare ptr @nexa_int_to_string(i64)\n\
    declare ptr @nexa_float_to_string(double)\n\
    declare ptr @nexa_char_to_string(i32)\n\
    declare ptr @nexa_bool_to_string(i32)\n\
    declare ptr @nexa_uint_to_string(i64)\n\
    declare i32 @nexa_str_parse_float(ptr, ptr)\n\
    declare ptr @nexa_str_split(ptr, ptr)\n\
    declare ptr @nexa_vec_new()\n\
    declare void @nexa_vec_push_i64(ptr, i64)\n\
    declare void @nexa_vec_push_str(ptr, ptr)\n\
    declare i64 @nexa_vec_len(ptr)\n\
    declare i64 @nexa_vec_get_i64(ptr, i64)\n\
    declare ptr @nexa_vec_get_str(ptr, i64)\n\
    declare void @nexa_vec_set_i64(ptr, i64, i64)\n\
    declare void @nexa_vec_set_str(ptr, i64, ptr)\n\
    declare i64 @nexa_vec_pop_i64(ptr)\n\
    declare ptr @nexa_vec_pop_str(ptr)\n\
    declare void @nexa_vec_sort_i64(ptr)\n\
    declare void @nexa_vec_drop_i64(ptr)\n\
    declare void @nexa_vec_drop_str(ptr)\n\
    declare ptr @nexa_vec_data(ptr)\n\
    declare void @nexa_vec_push_bytes(ptr, i64, ptr)\n\
    declare void @nexa_vec_pop_bytes(ptr, i64, ptr)\n\
    declare void @nexa_vec_set_bytes(ptr, i64, i64, ptr, ptr)\n\
    declare void @nexa_vec_swap(ptr, i64, i64, i64)\n\
    declare void @nexa_vec_drop_generic(ptr, i64, ptr)\n\
    declare void @nexa_print_str(ptr)\n\
    declare void @nexa_eprint_str(ptr)\n\
    declare ptr @nexa_read_line()\n\
    declare i64 @nexa_arg_count()\n\
    declare ptr @nexa_arg(i64)\n\
    declare ptr @nexa_fs_read_file(ptr, ptr)\n\
    declare i32 @nexa_fs_write_file(ptr, ptr, ptr)\n\
    declare i32 @nexa_fs_exists(ptr)\n\
    declare double @nexa_math_sqrt(double)\n\
    declare double @nexa_math_pow(double, double)\n\
    declare double @nexa_math_floor(double)\n\
    declare double @nexa_math_ceil(double)\n\
    declare i64 @nexa_now_ms()\n\
    declare i64 @nexa_tcp_connect(ptr, i64, ptr)\n\
    declare i32 @nexa_tcp_send(i64, ptr, ptr)\n\
    declare ptr @nexa_tcp_recv(i64, i64, ptr)\n\
    declare i32 @nexa_tcp_close(i64)\n\
    declare i64 @nexa_tcp_listen(i64, ptr)\n\
    declare i64 @nexa_tcp_accept(i64, ptr)\n\
    declare i64 @nexa_tcp_local_port(i64)\n\
    declare i32 @nexa_tcp_set_timeout(i64, i64, ptr)\n\
    declare i32 @nexa_tcp_send_bytes(i64, ptr, ptr)\n\
    declare ptr @nexa_tcp_recv_bytes(i64, i64, ptr)\n\
    declare i64 @nexa_udp_bind(i64, ptr)\n\
    declare i32 @nexa_udp_send_to(i64, ptr, i64, ptr, ptr)\n\
    declare ptr @nexa_udp_recv_from(i64, i64, ptr, ptr)\n\
    declare i32 @nexa_udp_close(i64)\n\
    declare i64 @nexa_udp_local_port(i64)\n\
    declare i32 @nexa_udp_set_timeout(i64, i64, ptr)\n\
    declare ptr @nexa_dns_lookup(ptr, ptr)\n\
    declare i64 @nexa_tls_connect(ptr, i64, i64, ptr, ptr)\n\
    declare i64 @nexa_tls_listen(i64, ptr, ptr, ptr)\n\
    declare i64 @nexa_tcp_accept_timeout(i64, i64, ptr)\n\
    declare i64 @nexa_tls_accept_timeout(i64, i64, ptr)\n\
    declare i32 @nexa_ws_register(i64)\n\
    declare i32 @nexa_ws_unregister(i64)\n\
    declare i64 @nexa_ws_broadcast(ptr)\n\
    declare i32 @nexa_ws_send_frame(i64, i64, ptr, ptr)\n\
    declare i64 @nexa_shared_i64_new(i64)\n\
    declare i64 @nexa_shared_i64_add(i64, i64)\n\
    declare i64 @nexa_shared_i64_get(i64)\n\
    declare ptr @nexa_fs_read_bytes(ptr, ptr)\n\
    declare i32 @nexa_fs_write_bytes(ptr, ptr, ptr)\n\
    declare i32 @nexa_fs_mkdir_all(ptr, ptr)\n\
    declare i64 @nexa_db_open(ptr, ptr)\n\
    declare i32 @nexa_db_close(i64)\n\
    declare i64 @nexa_db_exec(i64, ptr, ptr, ptr)\n\
    declare ptr @nexa_db_query(i64, ptr, ptr, ptr)\n\
    declare ptr @nexa_env_get(ptr, ptr)\n\
    declare void @nexa_env_set(ptr, ptr)\n\
    declare void @nexa_env_remove(ptr)\n\
    declare ptr @nexa_env_cwd(ptr)\n\
    declare i32 @nexa_env_set_cwd(ptr, ptr)\n\
    declare ptr @nexa_env_home(ptr)\n\
    declare ptr @nexa_env_os()\n\
    declare ptr @nexa_env_arch()\n\
    declare ptr @nexa_process_run(ptr, ptr)\n\
    declare i64 @nexa_process_spawn(ptr, ptr)\n\
    declare ptr @nexa_process_wait(i64, ptr)\n\
    declare i32 @nexa_process_kill(i64)\n\
    declare void @nexa_process_exit(i64) noreturn\n\
    declare i32 @snprintf(ptr, i64, ptr, ...)\n";

const RUNTIME_BUILTINS: [&str; 14] = [
    "sleep_ms",
    "yield_now",
    "channel",
    "channel_bounded",
    "channel_send",
    "channel_recv",
    "channel_try_recv",
    "channel_recv_timeout",
    "channel_close",
    "channel_clone",
    "task_cancel",
    "task_is_done",
    "task_await_timeout",
    "future_spawn",
];

/// Does this program need the native runtime library linked?
fn needs_runtime(mir: &Program) -> bool {
    if !mir.resources.is_empty() {
        return true;
    }
    mir.functions.iter().any(|body| {
        body.is_task
            || ty_needs_drop(&body.ret_ty, &mir.type_defs)
            || body.locals.iter().any(|local| {
                ty_contains_vector(&local.ty) || ty_needs_drop(&local.ty, &mir.type_defs)
            })
            || body.blocks.iter().any(|block| {
                block.statements.iter().any(|stmt| match &stmt.kind {
                    StatementKind::Assign { place, rvalue } => {
                        place_has_index(place) || rvalue_needs_runtime(rvalue)
                    }
                    _ => false,
                }) || terminator_needs_runtime(&block.terminator)
            })
    })
}

fn ty_contains_closure(ty: &Ty) -> bool {
    match ty {
        Ty::FnPointer {
            extern_c: false, ..
        } => true,
        Ty::Named { args, .. } => args.iter().any(ty_contains_closure),
        Ty::Reference { inner, .. }
        | Ty::Pointer { inner, .. }
        | Ty::Array { element: inner, .. }
        | Ty::Range { element: inner, .. }
        | Ty::TaskHandle(inner) => ty_contains_closure(inner),
        Ty::Tuple(items) => items.iter().any(ty_contains_closure),
        Ty::Fn { params, ret, .. } | Ty::FnPointer { params, ret, .. } => {
            params.iter().any(ty_contains_closure) || ty_contains_closure(ret)
        }
        _ => false,
    }
}

fn ty_contains_vector(ty: &Ty) -> bool {
    match ty {
        Ty::Named { name, args } => name == "Vector" || args.iter().any(ty_contains_vector),
        Ty::Reference { inner, .. }
        | Ty::Pointer { inner, .. }
        | Ty::Array { element: inner, .. }
        | Ty::Range { element: inner, .. }
        | Ty::TaskHandle(inner) => ty_contains_vector(inner),
        Ty::Tuple(items) => items.iter().any(ty_contains_vector),
        Ty::Fn { params, ret, .. } | Ty::FnPointer { params, ret, .. } => {
            params.iter().any(ty_contains_vector) || ty_contains_vector(ret)
        }
        _ => false,
    }
}

/// True if dropping a value of this type must free heap memory:
/// `String`, `Vector`, `Channel`, task handles, and aggregates
/// (tuple/array/struct/enum/`Option`/`Result`) containing them.
/// References, raw pointers and thin function values own nothing;
/// closures own their captured environment.
fn ty_needs_drop(ty: &Ty, type_defs: &std::collections::HashMap<String, TypeDef>) -> bool {
    fn inner(
        ty: &Ty,
        type_defs: &std::collections::HashMap<String, TypeDef>,
        visiting: &mut std::collections::HashSet<String>,
    ) -> bool {
        match ty {
            // A closure owns its captured environment.
            Ty::Str
            | Ty::TaskHandle(_)
            | Ty::FnPointer {
                extern_c: false, ..
            } => true,
            Ty::Tuple(items) => items.iter().any(|item| inner(item, type_defs, visiting)),
            Ty::Array { element, .. } => inner(element, type_defs, visiting),
            Ty::Named { name, args } => match name.as_str() {
                "Vector" | "Channel" | "Future" => true,
                "Box" if matches!(args.first(), Some(Ty::Dyn(_))) => true,
                "Option" | "Result" => args.iter().any(|arg| inner(arg, type_defs, visiting)),
                _ => {
                    if !visiting.insert(name.clone()) {
                        return false;
                    }
                    let result = match type_defs.get(name) {
                        Some(TypeDef::Struct { fields, .. }) => fields
                            .iter()
                            .any(|(_, field_ty)| inner(field_ty, type_defs, visiting)),
                        Some(TypeDef::Enum { variants, .. }) => {
                            variants.iter().any(|(_, info)| match info {
                                nexa_semantic::VariantInfo::Unit => false,
                                nexa_semantic::VariantInfo::Tuple(tys) => {
                                    tys.iter().any(|t| inner(t, type_defs, visiting))
                                }
                                nexa_semantic::VariantInfo::Struct(fields) => {
                                    fields.iter().any(|(_, t)| inner(t, type_defs, visiting))
                                }
                            })
                        }
                        None => false,
                    };
                    visiting.remove(name);
                    result
                }
            },
            _ => false,
        }
    }
    inner(ty, type_defs, &mut std::collections::HashSet::new())
}

fn place_has_index(place: &Place) -> bool {
    place
        .projections
        .iter()
        .any(|projection| matches!(projection, Projection::Index(_)))
}

fn deref_ty(ty: &Ty) -> &Ty {
    match ty {
        Ty::Reference { inner, .. } => deref_ty(inner),
        other => other,
    }
}

fn operand_needs_runtime(operand: &Operand) -> bool {
    operand.place().is_some_and(place_has_index)
}

fn rvalue_needs_runtime(rvalue: &Rvalue) -> bool {
    match rvalue {
        // String concatenation/comparison and bounds-checked indexing
        // go through the runtime.
        Rvalue::Binary(op, lhs, rhs) => {
            // Owned and borrowed (`&String`, `&&String`, ...) string
            // equality/comparison both call `nexa_str_eq`/`_cmp`.
            fn derefs_to_str(ty: &Ty) -> bool {
                match ty {
                    Ty::Str => true,
                    Ty::Reference { inner, .. } => derefs_to_str(inner),
                    _ => false,
                }
            }
            // Aggregate equality glue calls the runtime string/vector
            // helpers, so it needs the runtime linked and declared.
            matches!(op, BinaryOp::Eq | BinaryOp::NotEq)
                && matches!(
                    deref_ty(lhs.ty()),
                    Ty::Named { .. } | Ty::Tuple(_) | Ty::Array { .. } | Ty::Range { .. }
                )
                || derefs_to_str(lhs.ty())
                    && matches!(
                        op,
                        BinaryOp::Add
                            | BinaryOp::Eq
                            | BinaryOp::NotEq
                            | BinaryOp::Lt
                            | BinaryOp::LtEq
                            | BinaryOp::Gt
                            | BinaryOp::GtEq
                    )
                || operand_needs_runtime(lhs)
                || operand_needs_runtime(rhs)
        }
        Rvalue::Use(operand) | Rvalue::Unary(_, operand) | Rvalue::Cast { operand, .. } => {
            operand_needs_runtime(operand)
        }
        // Every vtable carries the concrete type's box-drop glue
        // in slot 0, and that glue (plus any nested drop glue) is
        // emitted with the runtime declarations, so any trait
        // object coercion needs the runtime linked.
        Rvalue::DynCoerce { .. } | Rvalue::IterElement { .. } | Rvalue::Closure { .. } => true,
        Rvalue::Aggregate(_, fields) => fields.iter().any(operand_needs_runtime),
        Rvalue::Borrow { place, .. } | Rvalue::Len(place) | Rvalue::Discriminant(place) => {
            place_has_index(place)
                || matches!(place.ty, Ty::Str) && matches!(rvalue, Rvalue::Len(_))
        } // (Iteration element access is bounds-checked through the
          // runtime panic path; closure creation allocates its
          // environment — both covered by the arm above.)
    }
}

fn terminator_needs_runtime(terminator: &Terminator) -> bool {
    match terminator {
        Terminator::Spawn { .. } | Terminator::Await { .. } => true,
        Terminator::Call { func, args, .. } => {
            let builtin = matches!(
                func,
                Operand::Function(name, _)
                    if RUNTIME_BUILTINS.contains(&name.as_str())
                        || nexa_semantic::intrinsics::lookup(name).is_some()
                        || nexa_semantic::intrinsics::generic_vec_op(name).is_some()
                        || (name == "print"
                            && args.first().is_some_and(|arg| {
                                *arg.ty() == Ty::Char
                                    || (*arg.ty() == Ty::Str
                                        && matches!(arg, Operand::Move(_)))
                            }))
            );
            builtin || args.iter().any(operand_needs_runtime)
        }
        Terminator::CallVirtual { receiver, args, .. } => {
            operand_needs_runtime(receiver) || args.iter().any(operand_needs_runtime)
        }
        Terminator::SwitchInt { discr, .. } => operand_needs_runtime(discr),
        Terminator::Panic { message, .. } => operand_needs_runtime(message),
        Terminator::Goto(_) | Terminator::Return | Terminator::Unreachable => false,
    }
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
    compile_mir(&mir, options)
}

/// Compile an already-checked MIR program to a native executable via
/// LLVM IR + clang. This is the entry point the driver crate uses for
/// multi-module programs.
///
/// # Errors
/// Returns diagnostics for backend errors, an I/O error when clang
/// cannot be run, or a link error (with `NX0405` diagnostics for
/// missing extern symbols where detectable).
pub fn compile_mir(mir: &Program, options: &CompileOptions) -> Result<CompileOutput, CompileError> {
    let ir = emit_ir(mir).map_err(CompileError::Diagnostics)?;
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
    if needs_runtime(mir) {
        let dir =
            std::env::temp_dir().join(format!("nexa-runtime-src-{}-{unique}", std::process::id()));
        std::fs::create_dir_all(&dir).map_err(CompileError::Io)?;
        std::fs::write(dir.join("nexa_runtime.h"), RUNTIME_H).map_err(CompileError::Io)?;
        let runtime_c = dir.join("nexa_runtime.c");
        std::fs::write(&runtime_c, RUNTIME_C).map_err(CompileError::Io)?;
        cmd.arg(&runtime_c);
        cmd.args(runtime_link_args(TargetOs::host()));
        tmp_runtime = Some(dir);
    }
    for dir in &options.include_dirs {
        cmd.arg(format!("-I{}", dir.display()));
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
    cmd.args(library_link_args(
        &options.library_dirs,
        &libs,
        TargetOs::host(),
    ));
    let output = cmd.output().map_err(CompileError::Io)?;
    let _ = std::fs::remove_file(&tmp_ir);
    if let Some(dir) = &tmp_runtime {
        let _ = std::fs::remove_dir_all(dir);
    }
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
        let diagnostics = missing_symbol_diagnostics(&stderr, mir);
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

/// Host OS for link-argument construction. Parameterized (instead of
/// reading `cfg!` inline) so every platform's arguments are unit-testable
/// on any host.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TargetOs {
    MacOs,
    Windows,
    /// Linux and other ELF platforms.
    Elf,
}

impl TargetOs {
    fn host() -> Self {
        if cfg!(target_os = "macos") {
            Self::MacOs
        } else if cfg!(windows) {
            Self::Windows
        } else {
            Self::Elf
        }
    }
}

/// Linker arguments for `library_dirs` + `libs`.
///
/// On ELF and macOS each library directory is also added as an rpath so
/// dynamic libraries are findable when the executable runs outside the
/// build directory. On macOS this only takes effect for libraries whose
/// install name starts with `@rpath/` (the standard convention; a bare
/// relative install name is recorded verbatim in the executable and
/// dyld will not search the rpath for it — build such libraries with
/// `-Wl,-install_name,@rpath/lib<name>.dylib`). Windows has no rpath;
/// DLLs are found next to the executable or on `PATH`.
fn library_link_args(library_dirs: &[PathBuf], libs: &[String], os: TargetOs) -> Vec<String> {
    let mut args = Vec::new();
    for dir in library_dirs {
        args.push(format!("-L{}", dir.display()));
        if os != TargetOs::Windows {
            args.push(format!("-Wl,-rpath,{}", dir.display()));
        }
    }
    for lib in libs {
        args.push(format!("-l{lib}"));
    }
    args
}

/// Linker arguments for the C runtime itself. POSIX needs pthread and
/// libm; ELF also needs `-ldl` for the runtime's dlopen-based TLS
/// (system OpenSSL loaded on first use, so no libssl link
/// dependency; macOS has dlopen in libSystem). Windows needs
/// Winsock2 (threads/SRWLOCK/condition variables are in kernel32,
/// math in the CRT — there is no `-lm`/`-pthread`).
fn runtime_link_args(os: TargetOs) -> Vec<&'static str> {
    match os {
        TargetOs::Windows => vec!["-lws2_32"],
        TargetOs::MacOs => vec!["-pthread", "-lm"],
        TargetOs::Elf => vec!["-pthread", "-lm", "-ldl"],
    }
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

/// (callee text, parameter types, return type, crosses the C ABI,
/// closure environment to prepend as the hidden first argument,
/// moved closure value to protect on the cleanup stack across the
/// call, since the callee only borrows its environment).
type ResolvedCallee = (
    String,
    Vec<Ty>,
    Ty,
    bool,
    Option<String>,
    Option<(Ty, String)>,
);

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
    /// The current block already ended in `unreachable` (panic
    /// intrinsic); the terminator must not add a branch after it.
    diverged: bool,
    /// Drop/nullify glue functions to emit, in registration order:
    /// (function name, type, `is_drop`). Drop glue frees owned heap
    /// leaves and nulls them; nullify glue only nulls them (used
    /// for moved-from places, so a later drop is a no-op).
    glue: Vec<(String, Ty, bool, Option<usize>)>,
    glue_ids: HashMap<String, String>,
    /// Trait-object vtable globals: (name, method symbols).
    vtables: Vec<(String, Vec<String>)>,
    vtable_ids: HashMap<String, String>,
    /// Structural-equality glue functions to emit, in registration
    /// order: (function name, aggregate type). See `aggregate_eq`.
    eq_glue: Vec<(String, Ty)>,
    eq_ids: HashMap<String, String>,
    /// Closure wrapper/trampoline functions to emit: (name, params,
    /// return, target symbol for a named-function wrapper; `None`
    /// for a trampoline that loads the code pointer from its
    /// environment).
    wrappers: Vec<(String, Vec<Ty>, Ty, Option<String>)>,
    wrapper_ids: HashMap<String, String>,
    /// The current function registered its owning locals on the
    /// runtime cleanup stack (mark in `%nexa_cleanup_mark`), so its
    /// `Return` terminator must unregister the frame.
    frame_cleanup: bool,
    /// Spawn argument-block drop glue to emit: (function name,
    /// (byte offset, type) per parameter). Registered on the cleanup
    /// stack while spawn arguments are evaluated, so a panic/cancel
    /// mid-spawn drops the already-stored arguments and the block;
    /// unregistered once the task owns the block.
    task_args_glue: Vec<(String, Vec<(usize, Ty)>)>,
    task_args_glue_ids: HashMap<String, String>,
    /// Box drop glue to emit: (function name, concrete type). The
    /// glue drops the concrete value in a `Box<dyn Trait>`
    /// allocation and frees the allocation; its address is vtable
    /// slot 0.
    box_drop_glue: Vec<(String, Ty)>,
    box_drop_glue_ids: HashMap<String, String>,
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
            diverged: false,
            glue: Vec::new(),
            glue_ids: HashMap::new(),
            vtables: Vec::new(),
            vtable_ids: HashMap::new(),
            eq_glue: Vec::new(),
            eq_ids: HashMap::new(),
            wrappers: Vec::new(),
            wrapper_ids: HashMap::new(),
            frame_cleanup: false,
            task_args_glue: Vec::new(),
            task_args_glue_ids: HashMap::new(),
            box_drop_glue: Vec::new(),
            box_drop_glue_ids: HashMap::new(),
        }
    }

    fn needs_drop(&self, ty: &Ty) -> bool {
        ty_needs_drop(ty, &self.mir.type_defs)
    }

    /// Name of the drop (`drop=true`) or nullify glue function for
    /// `ty`, registering it for emission. `None` when the type owns
    /// nothing.
    fn glue_name(&mut self, ty: &Ty, drop: bool) -> Option<String> {
        self.glue_name_skip(ty, drop, None)
    }

    /// Like `glue_name`, but tuple field `skip` is not dropped.
    /// Recursive closures use this for their environment: the
    /// self-capture slot holds the closure itself, so dropping it
    /// would drop the same environment again (double free).
    fn glue_name_skip(&mut self, ty: &Ty, drop: bool, skip: Option<usize>) -> Option<String> {
        if !self.needs_drop(ty) {
            return None;
        }
        let key = format!(
            "{}:{ty:?}:skip{skip:?}",
            if drop { "drop" } else { "nullify" }
        );
        if let Some(name) = self.glue_ids.get(&key) {
            return Some(name.clone());
        }
        let name = format!(
            "nexa_{}_{}",
            if drop { "drop" } else { "nullify" },
            self.glue.len()
        );
        self.glue_ids.insert(key, name.clone());
        self.glue.push((name.clone(), ty.clone(), drop, skip));
        Some(name)
    }

    /// Name of the box-drop glue for a concrete type, registering
    /// it: drops the value at the allocation and frees it.
    fn box_drop_glue_name(&mut self, concrete_ty: &Ty) -> String {
        let key = format!("{concrete_ty:?}");
        if let Some(name) = self.box_drop_glue_ids.get(&key) {
            return name.clone();
        }
        let name = format!("nexa_box_drop_{}", self.box_drop_glue.len());
        self.box_drop_glue_ids.insert(key, name.clone());
        self.box_drop_glue.push((name.clone(), concrete_ty.clone()));
        name
    }

    /// Name of the vtable global for `methods` on `concrete_ty`,
    /// registering it. Slot 0 is the box-drop glue (used only when
    /// the fat pointer is an owned `Box<dyn Trait>`); trait methods
    /// follow in declaration order.
    fn vtable_name(&mut self, methods: &[String], concrete_ty: &Ty) -> String {
        let key = format!("{concrete_ty:?}\n{}", methods.join("\n"));
        if let Some(name) = self.vtable_ids.get(&key) {
            return name.clone();
        }
        let name = format!("nexa_vtable_{}", self.vtables.len());
        self.vtable_ids.insert(key, name.clone());
        let drop_glue = self.box_drop_glue_name(concrete_ty);
        let mut symbols = vec![drop_glue];
        symbols.extend(methods.iter().map(|m| self.fn_symbol(m)));
        self.vtables.push((name.clone(), symbols));
        name
    }

    fn emit_box_drop_glue(&mut self) {
        for index in 0..self.box_drop_glue.len() {
            let (name, ty) = self.box_drop_glue[index].clone();
            self.tmp = 0;
            self.lines = Vec::new();
            self.body = None;
            self.frame_cleanup = false;
            self.line("entry:".to_owned());
            if self.needs_drop(&ty) {
                self.drop_value_at("%p", &ty, true);
            }
            self.line("  call void @nexa_free_owned(ptr %p)".to_owned());
            self.line("  ret void".to_owned());
            let _ = writeln!(self.out, "define void @{name}(ptr %p) {{");
            for line in std::mem::take(&mut self.lines) {
                self.out.push_str(&line);
                self.out.push('\n');
            }
            self.out.push_str("}\n\n");
        }
    }

    fn emit_vtables(&mut self) {
        for (name, symbols) in self.vtables.clone() {
            let entries: Vec<String> = symbols
                .iter()
                .map(|symbol| format!("ptr @{symbol}"))
                .collect();
            let _ = writeln!(
                self.out,
                "@{name} = private unnamed_addr constant [{} x ptr] [{}]",
                symbols.len(),
                entries.join(", ")
            );
        }
        if !self.vtables.is_empty() {
            self.out.push('\n');
        }
    }

    /// Emit a call dropping (or nullifying) the value at `addr`.
    fn drop_value_at(&mut self, addr: &str, ty: &Ty, drop: bool) {
        if let Some(glue) = self.glue_name(ty, drop) {
            self.line(format!("  call void @{glue}(ptr {addr})"));
        }
    }

    /// Begin a transient cleanup-stack registration scope: returns
    /// the mark to pass to `cleanup_end`. Values protected between
    /// the two are dropped if a checkpoint/panic unwinds past this
    /// point, and unregistered (not dropped) by `cleanup_end` when
    /// ownership has transferred to a container, queue, callee or
    /// destination local. Without the runtime there is no unwind
    /// path, so this emits nothing and returns an empty mark.
    fn cleanup_begin(&mut self) -> String {
        if !self.runtime {
            return String::new();
        }
        let mark = self.fresh();
        self.line(format!("  {mark} = call ptr @nexa_cleanup_mark()"));
        mark
    }

    /// End a `cleanup_begin` scope without dropping.
    fn cleanup_end(&mut self, mark: &str) {
        if self.runtime && !mark.is_empty() {
            self.line(format!("  call void @nexa_cleanup_pop_to(ptr {mark})"));
        }
    }

    /// Register the value stored at `addr` (dropped by glue function
    /// `glue`, a bare symbol name) on the cleanup stack. The node
    /// storage is a fresh stack slot in the current frame.
    fn cleanup_push(&mut self, glue: &str, addr: &str) {
        let node = self.fresh();
        self.line(format!("  {node} = alloca {{ ptr, ptr, ptr }}, align 8"));
        self.line(format!(
            "  call void @nexa_cleanup_push(ptr {node}, ptr @{glue}, ptr {addr})"
        ));
    }

    /// Register an owning value already stored at `addr`.
    fn cleanup_protect_at(&mut self, ty: &Ty, addr: &str) {
        if self.runtime {
            if let Some(glue) = self.glue_name(ty, true) {
                self.cleanup_push(&glue, addr);
            }
        }
    }

    /// Spill an owning SSA value to a slot and register the slot, so
    /// an unwind drops the value even though its source place was
    /// already nullified by the move. The slot is a duplicate of the
    /// SSA value: callers must `cleanup_end` once ownership
    /// transfers elsewhere, or the value would be dropped twice.
    fn cleanup_protect_value(&mut self, ty: &Ty, value: &str) {
        if self.runtime && self.needs_drop(ty) {
            let slot = self.spill(ty, value);
            self.cleanup_protect_at(ty, &slot);
        }
    }

    /// Protect `value` when `operand` transferred ownership of it
    /// (a move, or a plain function item coerced to a closure with a
    /// fresh environment) and `ty` owns heap memory. Copied/borrowed
    /// operands keep their owner local's registration, so protecting
    /// them here would double-drop.
    fn cleanup_protect_operand(&mut self, operand: &Operand, ty: &Ty, value: &str) {
        let transferred = matches!(operand, Operand::Move(_))
            || (matches!(operand.ty(), Ty::Fn { .. })
                && matches!(
                    ty,
                    Ty::FnPointer {
                        extern_c: false,
                        ..
                    }
                ));
        if transferred {
            self.cleanup_protect_value(ty, value);
        }
    }

    /// Wrapper adapting a named function to the closure calling
    /// convention `(env, args...)`; the environment is ignored.
    fn closure_wrapper(&mut self, function: &str, params: &[Ty], ret: &Ty) -> String {
        let key = format!("wrap:{function}");
        if let Some(name) = self.wrapper_ids.get(&key) {
            return name.clone();
        }
        let name = format!("nexa_closure_wrap_{}", self.wrappers.len());
        self.wrapper_ids.insert(key, name.clone());
        let target = self.fn_symbol(function);
        self.wrappers
            .push((name.clone(), params.to_vec(), ret.clone(), Some(target)));
        name
    }

    /// Trampoline for a function-item value coerced to a closure: the
    /// environment slot holds the original code pointer.
    fn closure_trampoline(&mut self, params: &[Ty], ret: &Ty) -> String {
        let key = format!("tramp:{params:?}->{ret:?}");
        if let Some(name) = self.wrapper_ids.get(&key) {
            return name.clone();
        }
        let name = format!("nexa_closure_tramp_{}", self.wrappers.len());
        self.wrapper_ids.insert(key, name.clone());
        self.wrappers
            .push((name.clone(), params.to_vec(), ret.clone(), None));
        name
    }

    fn emit_wrappers(&mut self) {
        for index in 0..self.wrappers.len() {
            let (name, params, ret, target) = self.wrappers[index].clone();
            let ret_llvm = self.llvm_ty(&ret);
            let mut signature = vec!["ptr %env".to_owned()];
            let mut arg_text = Vec::new();
            for (i, param) in params.iter().enumerate() {
                if *param == Ty::Unit {
                    continue;
                }
                let llvm = self.llvm_ty(param);
                signature.push(format!("{llvm} %arg{i}"));
                arg_text.push(format!("{llvm} %arg{i}"));
            }
            let _ = writeln!(
                self.out,
                "define {ret_llvm} @{name}({}) {{",
                signature.join(", ")
            );
            self.out.push_str("entry:\n");
            let callee = if let Some(symbol) = &target {
                format!("@{symbol}")
            } else {
                self.out.push_str("  %code = load ptr, ptr %env\n");
                "%code".to_owned()
            };
            if ret_llvm == "void" {
                let _ = writeln!(self.out, "  call void {callee}({})", arg_text.join(", "));
                self.out.push_str("  ret void\n");
            } else {
                let _ = writeln!(
                    self.out,
                    "  %result = call {ret_llvm} {callee}({})",
                    arg_text.join(", ")
                );
                let _ = writeln!(self.out, "  ret {ret_llvm} %result");
            }
            self.out.push_str("}\n\n");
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
        self.emit_vtables();
        if self.runtime {
            for body in &self.mir.functions {
                if body.is_task {
                    self.emit_task_trampoline(body);
                }
            }
            self.emit_task_args_glue();
            self.emit_box_drop_glue();
            self.emit_glue();
            self.emit_main_wrapper();
        }
        self.emit_eq_glue();
        self.emit_wrappers();
    }

    /// Emit every registered drop/nullify glue function. Glue for
    /// nested types is registered while emitting, so this drains
    /// the registry by index.
    fn emit_glue(&mut self) {
        let mut index = 0;
        while index < self.glue.len() {
            let (name, ty, drop, skip) = self.glue[index].clone();
            index += 1;
            self.tmp = 0;
            self.lines = Vec::new();
            self.body = None;
            self.line("entry:".to_owned());
            self.emit_drop_at_skip("%p", &ty, drop, skip);
            self.line("  ret void".to_owned());
            let _ = writeln!(self.out, "define void @{name}(ptr %p) {{");
            for line in std::mem::take(&mut self.lines) {
                self.out.push_str(&line);
                self.out.push('\n');
            }
            self.out.push_str("}\n\n");
        }
    }

    /// Emit drop/nullify code for the value of type `ty` stored at
    /// `addr`, recursing into aggregates. Heap leaves are nulled
    /// after freeing, which makes every drop idempotent.
    #[allow(clippy::too_many_lines)]
    fn emit_drop_at_skip(&mut self, addr: &str, ty: &Ty, drop: bool, skip: Option<usize>) {
        match ty {
            Ty::Str => {
                if drop {
                    let value = self.fresh();
                    self.line(format!("  {value} = load ptr, ptr {addr}"));
                    self.line(format!("  call void @nexa_free_owned(ptr {value})"));
                }
                self.line(format!("  store ptr null, ptr {addr}"));
            }
            Ty::TaskHandle(_) => {
                if drop {
                    let value = self.fresh();
                    self.line(format!("  {value} = load ptr, ptr {addr}"));
                    self.line(format!("  call void @nexa_task_release(ptr {value})"));
                }
                self.line(format!("  store ptr null, ptr {addr}"));
            }
            Ty::FnPointer {
                extern_c: false, ..
            } => {
                // Closure: { code, env }; env header holds the capture
                // tuple's drop function (or null).
                let env_addr = self.byte_offset(addr, 8);
                if drop {
                    let env = self.fresh();
                    self.line(format!("  {env} = load ptr, ptr {env_addr}"));
                    let id = self.tmp;
                    self.tmp += 1;
                    let has_env = self.fresh();
                    self.line(format!("  {has_env} = icmp ne ptr {env}, null"));
                    self.line(format!(
                        "  br i1 {has_env}, label %closure_drop{id}, label %closure_done{id}"
                    ));
                    self.line(format!("closure_drop{id}:"));
                    // Header (drop fn, reserved) sits before the tuple.
                    let header = self.fresh();
                    self.line(format!(
                        "  {header} = getelementptr inbounds i8, ptr {env}, i64 -16"
                    ));
                    let drop_fn = self.fresh();
                    self.line(format!("  {drop_fn} = load ptr, ptr {header}"));
                    let has_drop = self.fresh();
                    self.line(format!("  {has_drop} = icmp ne ptr {drop_fn}, null"));
                    self.line(format!(
                        "  br i1 {has_drop}, label %closure_caps{id}, label %closure_free{id}"
                    ));
                    self.line(format!("closure_caps{id}:"));
                    self.line(format!("  call void {drop_fn}(ptr {env})"));
                    self.line(format!("  br label %closure_free{id}"));
                    self.line(format!("closure_free{id}:"));
                    let header = self.fresh();
                    self.line(format!(
                        "  {header} = getelementptr inbounds i8, ptr {env}, i64 -16"
                    ));
                    self.line(format!("  call void @nexa_free_owned(ptr {header})"));
                    self.line(format!("  br label %closure_done{id}"));
                    self.line(format!("closure_done{id}:"));
                }
                self.line(format!("  store ptr null, ptr {addr}"));
                self.line(format!("  store ptr null, ptr {env_addr}"));
            }
            Ty::Named { name, args } if name == "Vector" => {
                if drop {
                    let value = self.fresh();
                    self.line(format!("  {value} = load ptr, ptr {addr}"));
                    let elem = args.first().cloned().unwrap_or(Ty::Unknown);
                    let elem_size = self.elem_storage_size(&elem, Span::new(0, 0));
                    let glue = self
                        .glue_name(&elem, true)
                        .map_or_else(|| "null".to_owned(), |g| format!("@{g}"));
                    self.line(format!(
                        "  call void @nexa_vec_drop_generic(ptr {value}, i64 {elem_size}, ptr {glue})"
                    ));
                }
                self.line(format!("  store ptr null, ptr {addr}"));
            }
            Ty::Named { name, args } if name == "Channel" => {
                if drop {
                    let value = self.fresh();
                    self.line(format!("  {value} = load ptr, ptr {addr}"));
                    let elem = args.first().cloned().unwrap_or(Ty::Unknown);
                    let glue = self
                        .glue_name(&elem, true)
                        .map_or_else(|| "null".to_owned(), |g| format!("@{g}"));
                    self.line(format!(
                        "  call void @nexa_channel_release(ptr {value}, ptr {glue})"
                    ));
                }
                self.line(format!("  store ptr null, ptr {addr}"));
            }
            Ty::Named { name, args }
                if name == "Box" && matches!(args.first(), Some(Ty::Dyn(_))) =>
            {
                // Owned trait object { data, vtable }; vtable slot 0
                // is the concrete type's drop glue.
                let vtable_addr = self.byte_offset(addr, 8);
                if drop {
                    let data = self.fresh();
                    self.line(format!("  {data} = load ptr, ptr {addr}"));
                    let id = self.tmp;
                    self.tmp += 1;
                    let has_data = self.fresh();
                    self.line(format!("  {has_data} = icmp ne ptr {data}, null"));
                    self.line(format!(
                        "  br i1 {has_data}, label %box_drop{id}, label %box_done{id}"
                    ));
                    self.line(format!("box_drop{id}:"));
                    let vtable = self.fresh();
                    self.line(format!("  {vtable} = load ptr, ptr {vtable_addr}"));
                    let drop_fn = self.fresh();
                    self.line(format!("  {drop_fn} = load ptr, ptr {vtable}"));
                    self.line(format!("  call void {drop_fn}(ptr {data})"));
                    self.line(format!("  br label %box_done{id}"));
                    self.line(format!("box_done{id}:"));
                }
                self.line(format!("  store ptr null, ptr {addr}"));
                self.line(format!("  store ptr null, ptr {vtable_addr}"));
            }
            Ty::Named { name, .. } if name == "Future" => {
                // Unstarted future header { trampoline, args block,
                // result glue, result offset, args drop glue }.
                // Dropping cancels by never starting: drop the
                // captured arguments (glue also frees the block),
                // then free the header.
                if drop {
                    let header = self.fresh();
                    self.line(format!("  {header} = load ptr, ptr {addr}"));
                    let id = self.tmp;
                    self.tmp += 1;
                    let has_header = self.fresh();
                    self.line(format!("  {has_header} = icmp ne ptr {header}, null"));
                    self.line(format!(
                        "  br i1 {has_header}, label %future_drop{id}, label %future_done{id}"
                    ));
                    self.line(format!("future_drop{id}:"));
                    let args_addr = self.byte_offset(&header, 8);
                    let args = self.fresh();
                    self.line(format!("  {args} = load ptr, ptr {args_addr}"));
                    let glue_addr = self.byte_offset(&header, 32);
                    let glue = self.fresh();
                    self.line(format!("  {glue} = load ptr, ptr {glue_addr}"));
                    self.line(format!("  call void {glue}(ptr {args})"));
                    self.line(format!("  call void @nexa_free_owned(ptr {header})"));
                    self.line(format!("  br label %future_done{id}"));
                    self.line(format!("future_done{id}:"));
                }
                self.line(format!("  store ptr null, ptr {addr}"));
            }
            Ty::Tuple(items) => {
                let agg_ty = self.llvm_ty(ty);
                for (index, item) in items.iter().enumerate() {
                    if Some(index) != skip && self.needs_drop(item) {
                        let field = self.fresh();
                        self.line(format!(
                            "  {field} = getelementptr inbounds {agg_ty}, ptr {addr}, i64 0, i32 {index}"
                        ));
                        let item = item.clone();
                        self.drop_value_at(&field, &item, drop);
                    }
                }
            }
            Ty::Array { element, len } => {
                if !self.needs_drop(element) {
                    return;
                }
                let count = len.unwrap_or(0);
                if count == 0 {
                    return;
                }
                let elem_ty = self.llvm_ty(element);
                let index_slot = self.fresh();
                self.line(format!("  {index_slot} = alloca i64, align 8"));
                self.line(format!("  store i64 0, ptr {index_slot}"));
                let id = self.tmp;
                self.tmp += 1;
                self.line(format!("  br label %drop_loop{id}"));
                self.line(format!("drop_loop{id}:"));
                let index = self.fresh();
                self.line(format!("  {index} = load i64, ptr {index_slot}"));
                let cmp = self.fresh();
                self.line(format!("  {cmp} = icmp ult i64 {index}, {count}"));
                self.line(format!(
                    "  br i1 {cmp}, label %drop_body{id}, label %drop_done{id}"
                ));
                self.line(format!("drop_body{id}:"));
                let elem_addr = self.fresh();
                self.line(format!(
                    "  {elem_addr} = getelementptr inbounds {elem_ty}, ptr {addr}, i64 {index}"
                ));
                let element = (**element).clone();
                self.drop_value_at(&elem_addr, &element, drop);
                let next = self.fresh();
                self.line(format!("  {next} = add i64 {index}, 1"));
                self.line(format!("  store i64 {next}, ptr {index_slot}"));
                self.line(format!("  br label %drop_loop{id}"));
                self.line(format!("drop_done{id}:"));
            }
            Ty::Named { name, .. } if self.enum_variants(ty).is_some() => {
                let variants = self.enum_variants(ty).unwrap_or_default();
                if !variants
                    .iter()
                    .flatten()
                    .any(|field| self.needs_drop(field))
                {
                    return;
                }
                let tag = self.fresh();
                self.line(format!("  {tag} = load i64, ptr {addr}"));
                let id = self.tmp;
                self.tmp += 1;
                let arms: Vec<String> = variants
                    .iter()
                    .enumerate()
                    .map(|(index, _)| format!("i64 {index}, label %drop_var{id}_{index}"))
                    .collect();
                self.line(format!(
                    "  switch i64 {tag}, label %drop_join{id} [ {} ]",
                    arms.join(" ")
                ));
                for (index, fields) in variants.iter().enumerate() {
                    self.line(format!("drop_var{id}_{index}:"));
                    let (offsets, _) = self.payload_layout(fields);
                    for (field_index, field_ty) in fields.iter().enumerate() {
                        if self.needs_drop(field_ty) {
                            let offset = 8 + offsets.get(field_index).copied().unwrap_or(0);
                            let field_addr = self.byte_offset(addr, offset);
                            let field_ty = field_ty.clone();
                            self.drop_value_at(&field_addr, &field_ty, drop);
                        }
                    }
                    self.line(format!("  br label %drop_join{id}"));
                }
                self.line(format!("drop_join{id}:"));
            }
            Ty::Named { name, .. } => {
                let fields = match self.mir.type_defs.get(name) {
                    Some(TypeDef::Struct { fields, .. }) => fields.clone(),
                    _ => Vec::new(),
                };
                if fields.is_empty() {
                    return;
                }
                let agg_ty = self.llvm_ty(ty);
                for (index, (_, field_ty)) in fields.iter().enumerate() {
                    if self.needs_drop(field_ty) {
                        let field = self.fresh();
                        self.line(format!(
                            "  {field} = getelementptr inbounds {agg_ty}, ptr {addr}, i64 0, i32 {index}"
                        ));
                        let field_ty = field_ty.clone();
                        self.drop_value_at(&field, &field_ty, drop);
                    }
                }
            }
            _ => {}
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

    /// Name of the drop glue for `body`'s spawn argument block,
    /// registering it for emission. Drops each parameter at its
    /// block offset (un-stored parameters are zero, so this is safe
    /// mid-spawn) and frees the block itself.
    fn task_args_glue_name(&mut self, function: &str, params: Vec<(usize, Ty)>) -> String {
        if let Some(name) = self.task_args_glue_ids.get(function) {
            return name.clone();
        }
        let name = format!("nexa_task_args_drop_{}", self.task_args_glue.len());
        self.task_args_glue_ids
            .insert(function.to_owned(), name.clone());
        self.task_args_glue.push((name.clone(), params));
        name
    }

    fn emit_task_args_glue(&mut self) {
        for index in 0..self.task_args_glue.len() {
            let (name, params) = self.task_args_glue[index].clone();
            self.tmp = 0;
            self.lines = Vec::new();
            self.body = None;
            self.frame_cleanup = false;
            self.line("entry:".to_owned());
            for (offset, ty) in &params {
                if self.needs_drop(ty) {
                    let addr = self.byte_offset("%p", *offset);
                    self.drop_value_at(&addr, ty, true);
                }
            }
            self.line("  call void @nexa_free_owned(ptr %p)".to_owned());
            self.line("  ret void".to_owned());
            let _ = writeln!(self.out, "define void @{name}(ptr %p) {{");
            for line in std::mem::take(&mut self.lines) {
                self.out.push_str(&line);
                self.out.push('\n');
            }
            self.out.push_str("}\n\n");
        }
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
        } else {
            let _ = writeln!(
                self.out,
                "  %result = call {ret_ty} @{symbol}({})",
                arg_text.join(", ")
            );
            if result_offset == 0 {
                let _ = writeln!(self.out, "  store {ret_ty} %result, ptr %args");
            } else {
                let _ = writeln!(
                    self.out,
                    "  %resultaddr = getelementptr inbounds i8, ptr %args, i64 {result_offset}"
                );
                let _ = writeln!(self.out, "  store {ret_ty} %result, ptr %resultaddr");
            }
        }
        self.out.push_str("  ret ptr %args\n");
        self.out.push_str("}\n\n");
    }

    fn emit_main_wrapper(&mut self) {
        let Some(main) = self.mir.functions.iter().find(|b| b.name == "main") else {
            return;
        };
        let contract = nexa_runtime::ResourceContract::from_resources(&self.mir.resources);
        let ret_ty = self.llvm_ty(&main.ret_ty);
        self.out
            .push_str("define i32 @main(i32 %argc, ptr %argv) {\nentry:\n");
        self.out
            .push_str("  call void @nexa_set_args(i32 %argc, ptr %argv)\n");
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
        // `const X: String = "..."` values only appear in
        // `mir.constants`, not in any function body: without collecting
        // them here, `const_ref` would allocate a fresh `@.str.N`
        // global after the header was emitted and the link would fail
        // with an undefined value.
        let mut found = Vec::new();
        for constant in &self.mir.constants {
            if let Some(Constant::String(value)) =
                const_expr_value(&constant.value, &self.mir.constants, 0)
            {
                found.push(value);
            }
        }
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
            "<fn>\n",
            "true",
            "false",
            "NX0705: recv on a closed, empty channel",
            "index out of bounds: index %lld, length %lld",
        ] {
            self.string_global(fmt);
        }
    }

    #[allow(clippy::too_many_lines)]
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
        // Struct types (monomorphic definitions only; opaque types get
        // an opaque declaration).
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
                } else if generics.is_empty()
                    && self
                        .layout(&Ty::Named {
                            name: name.clone(),
                            args: Vec::new(),
                        })
                        .is_none()
                {
                    self.unsupported(
                        &format!(
                            "recursive by-value type `{name}` (infinite size; use a Channel, Vector or reference for indirection)"
                        ),
                        Span::new(0, 0),
                    );
                    let _ = writeln!(header, "%struct.{} = type opaque", sanitize(name));
                } else if generics.is_empty() {
                    let field_tys: Vec<String> =
                        fields.iter().map(|(_, ty)| self.storage_ty(ty)).collect();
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
            if ty_contains_closure(&extern_fn.ret)
                || extern_fn
                    .params
                    .iter()
                    .any(|(_, ty)| ty_contains_closure(ty))
            {
                self.unsupported(
                    "closure type in an extern \"C\" signature (closures carry an environment and cannot cross the C ABI; use extern \"C\" fn pointers)",
                    extern_fn.span,
                );
            }
            if cfg!(windows)
                && (self.abi_class(&extern_fn.ret) != AbiClass::Direct
                    || extern_fn
                        .params
                        .iter()
                        .any(|(_, ty)| self.abi_class(ty) != AbiClass::Direct))
            {
                // abi_class implements x86-64 System V classification;
                // Win64 passes aggregates differently (by reference /
                // in one register), so this would silently miscompile.
                self.unsupported(
                    "repr(C) struct-by-value FFI on Windows (Win64 ABI \
                     classification is not implemented; scalar and pointer \
                     FFI works)",
                    extern_fn.span,
                );
            }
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
        self.layout_inner(ty, &mut std::collections::HashSet::new())
    }

    /// Layout with a recursion guard: by-value recursive types
    /// (`struct Node { next: Option<Node> }`) have infinite size
    /// and return `None` instead of recursing forever; callers
    /// report them as `NX0501`.
    fn layout_inner(
        &self,
        ty: &Ty,
        visiting: &mut std::collections::HashSet<String>,
    ) -> Option<(usize, usize)> {
        // Trait-object fat pointer { data, vtable }.
        if matches!(ty, Ty::Dyn(_))
            || matches!(ty, Ty::Reference { inner, .. } if matches!(&**inner, Ty::Dyn(_)))
        {
            return Some((16, 8));
        }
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
            | Ty::FnPointer { extern_c: true, .. }
            | Ty::Fn { .. }
            | Ty::TaskHandle(_) => (8, 8),
            // Closure fat value: { code, env }.
            Ty::FnPointer {
                extern_c: false, ..
            } => (16, 8),
            Ty::Named { name, .. } if name == "Channel" || name == "Vector" || name == "Future" => {
                (8, 8)
            }
            // Owned trait object: { data, vtable } fat pointer.
            Ty::Named { name, args }
                if name == "Box" && matches!(args.first(), Some(Ty::Dyn(_))) =>
            {
                (16, 8)
            }
            Ty::Named { .. } if self.enum_variants(ty).is_some() => {
                let key = format!("{ty:?}");
                if !visiting.insert(key.clone()) {
                    return None;
                }
                let variants = self.enum_variants(ty).unwrap_or_default();
                let mut payload = 0usize;
                for fields in &variants {
                    let (_, size) = self.payload_layout_inner(fields, visiting)?;
                    payload = payload.max(size);
                }
                visiting.remove(&key);
                (8 + payload, 8)
            }
            Ty::Tuple(items) => {
                let mut offset = 0usize;
                let mut align = 1usize;
                for item in items {
                    let (size, item_align) = self.layout_inner(item, visiting)?;
                    offset = offset.div_ceil(item_align) * item_align + size;
                    align = align.max(item_align);
                }
                (offset.div_ceil(align) * align, align)
            }
            Ty::Range { element: inner, .. } => {
                let (size, align) = self.layout_inner(inner, visiting)?;
                let total = (size.div_ceil(align) * align) + size;
                (total.div_ceil(align) * align, align)
            }
            Ty::Array { element, len } => {
                let (elem_size, elem_align) = self.layout_inner(element, visiting)?;
                (elem_size * usize::try_from((*len)?).ok()?, elem_align)
            }
            Ty::Named { name, args } if args.is_empty() => {
                let TypeDef::Struct {
                    fields,
                    generics,
                    opaque,
                    ..
                } = self.mir.type_defs.get(name)?
                else {
                    return None;
                };
                if !generics.is_empty() {
                    return None;
                }
                if *opaque {
                    return None;
                }
                let key = format!("{ty:?}");
                if !visiting.insert(key.clone()) {
                    return None;
                }
                let mut offset = 0usize;
                let mut align = 1usize;
                for (_, field_ty) in fields {
                    let (field_size, field_align) = self.layout_inner(field_ty, visiting)?;
                    offset = offset.div_ceil(field_align) * field_align + field_size;
                    align = align.max(field_align);
                }
                visiting.remove(&key);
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
        let Ty::Named { name, args } = ty else {
            return AbiClass::Direct;
        };
        // Only plain structs cross the C ABI; enums/Option/Result/
        // Vector are rejected semantically in extern signatures.
        if !args.is_empty() || !matches!(self.mir.type_defs.get(name), Some(TypeDef::Struct { .. }))
        {
            return AbiClass::Direct;
        }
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

    /// Variant field types of an enum/`Option`/`Result` type with
    /// generic arguments substituted, or `None` if `ty` is not a
    /// (non-generic) enum type.
    fn enum_variants(&self, ty: &Ty) -> Option<Vec<Vec<Ty>>> {
        let Ty::Named { name, args } = ty else {
            return None;
        };
        match name.as_str() {
            "Option" => Some(vec![
                vec![args.first().cloned().unwrap_or(Ty::Unknown)],
                Vec::new(),
            ]),
            "Result" => Some(vec![
                vec![args.first().cloned().unwrap_or(Ty::Unknown)],
                vec![args.get(1).cloned().unwrap_or(Ty::Unknown)],
            ]),
            _ => {
                let TypeDef::Enum { variants, generics } = self.mir.type_defs.get(name)? else {
                    return None;
                };
                if !generics.is_empty() {
                    return None;
                }
                Some(
                    variants
                        .iter()
                        .map(|(_, info)| match info {
                            nexa_semantic::VariantInfo::Unit => Vec::new(),
                            nexa_semantic::VariantInfo::Tuple(tys) => tys.clone(),
                            nexa_semantic::VariantInfo::Struct(fields) => {
                                fields.iter().map(|(_, ty)| ty.clone()).collect()
                            }
                        })
                        .collect(),
                )
            }
        }
    }

    /// Byte offsets of variant fields inside the enum payload (which
    /// starts 8 bytes into the value, after the tag), plus the total
    /// payload size. Field alignment is natural, capped at 8.
    fn payload_layout(&self, fields: &[Ty]) -> (Vec<usize>, usize) {
        self.payload_layout_inner(fields, &mut std::collections::HashSet::new())
            .unwrap_or_default()
    }

    fn payload_layout_inner(
        &self,
        fields: &[Ty],
        visiting: &mut std::collections::HashSet<String>,
    ) -> Option<(Vec<usize>, usize)> {
        let mut offsets = Vec::new();
        let mut offset = 0usize;
        for field in fields {
            let (size, align) = self.layout_inner(field, visiting)?;
            let align = align.clamp(1, 8);
            offset = offset.div_ceil(align) * align;
            offsets.push(offset);
            offset += size;
        }
        Some((offsets, offset.div_ceil(8) * 8))
    }

    /// Total size of an enum value: 8-byte tag plus payload slots.
    fn enum_size(&self, ty: &Ty) -> usize {
        let payload = self.enum_variants(ty).map_or(0, |variants| {
            variants
                .iter()
                .map(|fields| self.payload_layout(fields).1)
                .max()
                .unwrap_or(0)
        });
        8 + payload
    }

    /// Build an enum/`Option`/`Result` value in a stack slot and load
    /// it. `tag` is an LLVM i64 value text; `fields` are the payload
    /// values laid out as in variant `variant` (for dynamic tags the
    /// caller passes the widest variant's layout).
    fn build_enum(
        &mut self,
        enum_ty: &Ty,
        tag: &str,
        variant: usize,
        fields: &[(Ty, String)],
    ) -> String {
        let llvm = self.llvm_ty(enum_ty);
        let slot = self.fresh();
        self.line(format!("  {slot} = alloca {llvm}, align 8"));
        self.line(format!("  store {llvm} zeroinitializer, ptr {slot}"));
        self.line(format!("  store i64 {tag}, ptr {slot}"));
        let variants = self.enum_variants(enum_ty).unwrap_or_default();
        let layout_fields: Vec<Ty> = variants.get(variant).cloned().unwrap_or_default();
        let (offsets, _) = self.payload_layout(&layout_fields);
        for (index, (field_ty, value)) in fields.iter().enumerate() {
            if *field_ty == Ty::Unit {
                continue;
            }
            let offset = 8 + offsets.get(index).copied().unwrap_or(0);
            let addr = self.byte_offset(&slot, offset);
            let field_llvm = self.llvm_ty(field_ty);
            self.line(format!("  store {field_llvm} {value}, ptr {addr}, align 1"));
        }
        let loaded = self.fresh();
        self.line(format!("  {loaded} = load {llvm}, ptr {slot}"));
        loaded
    }

    /// Emit a bounds check that panics with the VM's message.
    fn emit_bounds_check(&mut self, index64: &str, len64: &str) {
        let cmp = self.fresh();
        self.line(format!("  {cmp} = icmp ult i64 {index64}, {len64}"));
        let id = self.tmp;
        self.tmp += 1;
        self.line(format!(
            "  br i1 {cmp}, label %bounds_ok{id}, label %bounds_oob{id}"
        ));
        self.line(format!("bounds_oob{id}:"));
        let buffer = self.fresh();
        self.line(format!("  {buffer} = alloca [128 x i8], align 8"));
        let fmt = self.string_global("index out of bounds: index %lld, length %lld");
        self.line(format!(
            "  call i32 (ptr, i64, ptr, ...) @snprintf(ptr {buffer}, i64 128, ptr {fmt}, i64 {index64}, i64 {len64})"
        ));
        self.line(format!("  call void @nexa_panic(ptr {buffer})"));
        self.line("  unreachable".to_owned());
        self.line(format!("bounds_ok{id}:"));
    }

    /// Store a value into a fresh stack slot; returns the slot pointer.
    fn spill(&mut self, ty: &Ty, value: &str) -> String {
        let llvm = self.storage_ty(ty);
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
        // Trait-object fat pointer { data, vtable }.
        if matches!(ty, Ty::Dyn(_))
            || matches!(ty, Ty::Reference { inner, .. } if matches!(&**inner, Ty::Dyn(_)))
        {
            return "{ ptr, ptr }".to_owned();
        }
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
            | Ty::FnPointer { extern_c: true, .. }
            | Ty::Fn { .. }
            | Ty::TaskHandle(_) => "ptr".to_owned(),
            Ty::Dyn(_)
            | Ty::FnPointer {
                extern_c: false, ..
            } => "{ ptr, ptr }".to_owned(),
            Ty::Named { name, args } => {
                if name == "Box" && matches!(args.first(), Some(Ty::Dyn(_))) {
                    "{ ptr, ptr }".to_owned()
                } else if name == "Channel" || name == "Future" {
                    "ptr".to_owned()
                } else if name == "Vector" {
                    let _ = args;
                    "ptr".to_owned()
                } else if self.enum_variants(ty).is_some() {
                    if self.layout(ty).is_none() {
                        self.unsupported(
                            &format!(
                                "recursive by-value type `{ty}` (infinite size; use a Channel, Vector or reference for indirection)"
                            ),
                            Span::new(0, 0),
                        );
                    }
                    let slots = (self.enum_size(ty) - 8) / 8;
                    format!("{{ i64, [{slots} x i64] }}")
                } else if args.is_empty()
                    && matches!(
                        self.mir.type_defs.get(name),
                        Some(TypeDef::Struct { generics, .. }) if generics.is_empty()
                    )
                {
                    format!("%struct.{}", sanitize(name))
                } else {
                    self.unsupported(&format!("type {ty}"), Span::new(0, 0));
                    "i64".to_owned()
                }
            }
            Ty::Tuple(items) => {
                let inner: Vec<String> = items.iter().map(|t| self.storage_ty(t)).collect();
                format!("{{ {} }}", inner.join(", "))
            }
            Ty::Array { element, len } => {
                format!("[{} x {}]", len.unwrap_or(0), self.storage_ty(element))
            }
            Ty::Range { element: inner, .. } => {
                let inner = self.storage_ty(inner);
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

    /// Byte size of a `Vector<T>` element slot (at least 1, so
    /// `Vector<Unit>` still has distinct slots). Infinite-size
    /// element types are `NX0501`, never a guessed size.
    fn elem_storage_size(&mut self, elem: &Ty, span: Span) -> usize {
        if let Some((size, _)) = self.layout(elem) {
            size.max(1)
        } else {
            self.unsupported(
                &format!("Vector element type {elem} with no finite layout"),
                span,
            );
            8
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
            .filter(|(_, local)| *body.local_ty(**local) != Ty::Unit)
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
            // Zero-initialized so dropping a not-yet-assigned or
            // already-moved local is a safe no-op (null heap leaves).
            let _ = writeln!(self.out, "  store {ty} zeroinitializer, ptr %local{index}");
        }
        for (i, local) in body.params.iter().enumerate() {
            let ty = self.llvm_ty(body.local_ty(*local));
            if ty != "void" {
                let _ = writeln!(self.out, "  store {ty} %arg{i}, ptr %local{}", local.0);
            }
        }
        // Register every owning local on the runtime cleanup stack
        // so a cancellation/panic unwind drops them instead of
        // leaking. Locals are zero-initialized above and moves /
        // explicit MIR drops null heap leaves, so each registered
        // drop is safe and happens at most once; the frame
        // unregisters on normal return (see Terminator::Return),
        // after the return value has been loaded for the caller.
        // Registration also makes each owning local's address
        // escape, so the optimizer keeps its stores in memory where
        // the cleanup stack can read them.
        self.frame_cleanup =
            self.runtime && body.locals.iter().any(|local| self.needs_drop(&local.ty));
        if self.frame_cleanup {
            self.out
                .push_str("  %nexa_cleanup_mark = call ptr @nexa_cleanup_mark()\n");
            for (index, local) in body.locals.iter().enumerate() {
                if let Some(glue) = self.glue_name(&local.ty, true) {
                    let _ = writeln!(
                        self.out,
                        "  %nexa_cleanup_node{index} = alloca {{ ptr, ptr, ptr }}, align 8"
                    );
                    let _ = writeln!(
                        self.out,
                        "  call void @nexa_cleanup_push(ptr %nexa_cleanup_node{index}, ptr @{glue}, ptr %local{index})"
                    );
                }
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
        self.frame_cleanup = false;
    }

    fn emit_block(&mut self, body: &'a Body, block: &'a BasicBlock) {
        for stmt in &block.statements {
            match &stmt.kind {
                StatementKind::Assign { place, rvalue } => {
                    let value = self.rvalue(rvalue, &place.ty, stmt.span);
                    self.store_place(place, &value);
                }
                StatementKind::Drop(place) => {
                    if self.needs_drop(&place.ty) {
                        let addr = self.place_addr(place);
                        let ty = place.ty.clone();
                        self.drop_value_at(&addr, &ty, true);
                    }
                }
                StatementKind::StorageLive(_)
                | StatementKind::StorageDead(_)
                | StatementKind::Nop => {}
            }
        }
        self.terminator(body, &block.terminator);
    }

    fn store_place(&mut self, place: &Place, value: &str) {
        if place.ty == Ty::Unit {
            // Nothing to store, but an indexed place must still be
            // bounds-checked like the VM does.
            if place
                .projections
                .iter()
                .any(|projection| matches!(projection, Projection::Index(_)))
            {
                self.place_addr(place);
            }
            return;
        }
        // Compiler temps are reused across loop iterations: drop a
        // previous iteration's discarded value before overwriting.
        // (User locals get an explicit MIR Drop on reassignment, and
        // let/binding locals are dropped at scope exit.)
        if place.projections.is_empty() {
            let is_temp = self.body.is_some_and(|body| {
                body.locals[place.local.0 as usize].kind == nexa_mir::LocalKind::Temp
            });
            if is_temp && self.needs_drop(&place.ty) {
                let ty = place.ty.clone();
                self.drop_value_at(&format!("%local{}", place.local.0), &ty, true);
            }
        }
        let addr = self.place_addr(place);
        let ty = self.llvm_ty(&place.ty);
        // A Unit constant stored into a non-Unit return place (the
        // fall-through path of a function that returns explicitly on
        // every real path) arrives as `0`, which LLVM only accepts
        // for integer types.
        let value = if value == "0" && !ty.starts_with('i') {
            "zeroinitializer"
        } else {
            value
        };
        // align 1: enum payload fields can be under-aligned by design.
        self.line(format!("  store {ty} {value}, ptr {addr}, align 1"));
    }

    /// Address (ptr value) of a place.
    #[allow(clippy::too_many_lines)]
    fn place_addr(&mut self, place: &Place) -> String {
        let body = self.body.expect("emitting a function");
        let mut addr = format!("%local{}", place.local.0);
        let mut current_ty = body.local_ty(place.local).clone();
        // Set by a Downcast projection; the next Field projection is a
        // variant payload field at a byte offset, not a struct field.
        let mut downcast: Option<(Ty, usize)> = None;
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
                    if let Some((enum_ty, variant)) = downcast.take() {
                        let variants = self.enum_variants(&enum_ty).unwrap_or_default();
                        let fields = variants.get(variant).cloned().unwrap_or_default();
                        let (offsets, _) = self.payload_layout(&fields);
                        let offset = 8 + offsets.get(*index).copied().unwrap_or(0);
                        addr = self.byte_offset(&addr, offset);
                        current_ty = ty.clone();
                        continue;
                    }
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
                    // Index through a reference: load the referent address.
                    if let Ty::Reference { inner, .. } = &current_ty {
                        let loaded = self.fresh();
                        self.line(format!("  {loaded} = load ptr, ptr {addr}"));
                        addr = loaded;
                        current_ty = (**inner).clone();
                    }
                    match current_ty.clone() {
                        Ty::Pointer { inner, .. } => {
                            let loaded = self.fresh();
                            self.line(format!("  {loaded} = load ptr, ptr {addr}"));
                            let elem_ty = self.llvm_ty(&inner);
                            let gep = self.fresh();
                            self.line(format!(
                                "  {gep} = getelementptr inbounds {elem_ty}, ptr {loaded}, i64 {index64}"
                            ));
                            addr = gep;
                            current_ty = (*inner).clone();
                        }
                        Ty::Array { element, len } => {
                            self.emit_bounds_check(&index64, &len.unwrap_or(0).to_string());
                            let array_ty = self.llvm_ty(&current_ty);
                            let gep = self.fresh();
                            self.line(format!(
                                "  {gep} = getelementptr inbounds {array_ty}, ptr {addr}, i64 0, i64 {index64}"
                            ));
                            addr = gep;
                            current_ty = (*element).clone();
                        }
                        Ty::Named { name, args } if name == "Vector" => {
                            let vector = self.fresh();
                            self.line(format!("  {vector} = load ptr, ptr {addr}"));
                            let len = self.fresh();
                            self.line(format!("  {len} = call i64 @nexa_vec_len(ptr {vector})"));
                            self.emit_bounds_check(&index64, &len);
                            let data = self.fresh();
                            self.line(format!("  {data} = call ptr @nexa_vec_data(ptr {vector})"));
                            let element = args.first().cloned().unwrap_or(Ty::Unknown);
                            let elem_ty = self.storage_ty(&element);
                            let gep = self.fresh();
                            self.line(format!(
                                "  {gep} = getelementptr inbounds {elem_ty}, ptr {data}, i64 {index64}"
                            ));
                            addr = gep;
                            current_ty = element;
                        }
                        Ty::Str => {
                            // String indexing is a value operation
                            // (char by scalar index), handled in
                            // `operand`; it has no address.
                            self.unsupported("string index as a place", place.span);
                            current_ty = Ty::Char;
                        }
                        other => {
                            self.unsupported(&format!("indexing {other}"), place.span);
                        }
                    }
                }
                Projection::Downcast { index, .. } => {
                    downcast = Some((current_ty.clone(), *index));
                }
            }
        }
        addr
    }

    /// If `place` is `string[index]`, return the base place and index.
    fn string_index_parts(&self, place: &Place) -> Option<(Place, Operand)> {
        let (last, rest) = place.projections.split_last()?;
        let Projection::Index(index) = last else {
            return None;
        };
        let body = self.body?;
        let mut current_ty = body.local_ty(place.local).clone();
        for projection in rest {
            current_ty = match projection {
                Projection::Field { ty, .. } => ty.clone(),
                Projection::Deref => match current_ty {
                    Ty::Reference { inner, .. } | Ty::Pointer { inner, .. } => *inner,
                    other => other,
                },
                Projection::Index(_) => match current_ty {
                    Ty::Array { element, .. } => *element,
                    Ty::Named { args, .. } => args.first().cloned().unwrap_or(Ty::Unknown),
                    Ty::Str => Ty::Char,
                    other => other,
                },
                Projection::Downcast { .. } => current_ty,
            };
        }
        if current_ty != Ty::Str {
            return None;
        }
        Some((
            Place {
                local: place.local,
                projections: rest.to_vec(),
                ty: Ty::Str,
                span: place.span,
            },
            index.clone(),
        ))
    }

    /// Evaluate an operand, coercing a plain function item to a
    /// closure value when the destination type is a closure type.
    fn operand_as(&mut self, operand: &Operand, expected: Option<&Ty>) -> String {
        let value = self.operand(operand);
        let Ty::Fn { params, ret, .. } = operand.ty() else {
            return value;
        };
        let (params, ret) = (params.clone(), (**ret).clone());
        if !matches!(
            expected,
            Some(Ty::FnPointer {
                extern_c: false,
                ..
            })
        ) {
            return value;
        }
        let (code, env) = if let Operand::Function(name, _) = operand {
            let wrapper = self.closure_wrapper(name, &params, &ret);
            (format!("@{wrapper}"), "null".to_owned())
        } else {
            let trampoline = self.closure_trampoline(&params, &ret);
            let env = self.fresh();
            self.line(format!("  {env} = call ptr @nexa_alloc(i64 24)"));
            self.line(format!("  store ptr null, ptr {env}"));
            let reserved = self.byte_offset(&env, 8);
            self.line(format!("  store ptr null, ptr {reserved}"));
            let slot = self.byte_offset(&env, 16);
            self.line(format!("  store ptr {value}, ptr {slot}"));
            (format!("@{trampoline}"), slot)
        };
        let partial = self.fresh();
        self.line(format!(
            "  {partial} = insertvalue {{ ptr, ptr }} undef, ptr {code}, 0"
        ));
        let closure = self.fresh();
        self.line(format!(
            "  {closure} = insertvalue {{ ptr, ptr }} {partial}, ptr {env}, 1"
        ));
        closure
    }

    fn aggregate_field_tys(
        &self,
        kind: &AggregateKind,
        expected: &Ty,
        count: usize,
    ) -> Vec<Option<Ty>> {
        let tys: Vec<Ty> = match kind {
            AggregateKind::Struct { name } => match self.mir.type_defs.get(name) {
                Some(TypeDef::Struct { fields, .. }) => {
                    fields.iter().map(|(_, ty)| ty.clone()).collect()
                }
                _ => Vec::new(),
            },
            AggregateKind::Variant { index, .. } => self
                .enum_variants(expected)
                .and_then(|variants| variants.get(*index).cloned())
                .unwrap_or_default(),
            AggregateKind::Tuple => match expected {
                Ty::Tuple(items) => items.clone(),
                _ => Vec::new(),
            },
            AggregateKind::Array => {
                let element = match expected {
                    Ty::Array { element, .. } => Some((**element).clone()),
                    Ty::Named { name, args } if name == "Vector" => args.first().cloned(),
                    _ => None,
                };
                return vec![element; count];
            }
            AggregateKind::Range { .. } => match expected {
                Ty::Range { element, .. } => vec![(**element).clone(); count],
                _ => Vec::new(),
            },
        };
        (0..count).map(|i| tys.get(i).cloned()).collect()
    }

    fn operand(&mut self, operand: &Operand) -> String {
        match operand {
            Operand::Copy(place) | Operand::Move(place) => {
                if place.ty == Ty::Unit {
                    return "0".to_owned();
                }
                if let Some((base, index_operand)) = self.string_index_parts(place) {
                    let text = self.operand(&Operand::Copy(base));
                    let index = self.operand(&index_operand);
                    let index64 = self.cast_int(&index, index_operand.ty(), 64);
                    let codepoint = self.fresh();
                    self.line(format!(
                        "  {codepoint} = call i64 @nexa_str_index(ptr {text}, i64 {index64})"
                    ));
                    let out = self.fresh();
                    self.line(format!("  {out} = trunc i64 {codepoint} to i32"));
                    return out;
                }
                let addr = self.place_addr(place);
                let ty = self.llvm_ty(&place.ty);
                let loaded = self.fresh();
                self.line(format!("  {loaded} = load {ty}, ptr {addr}, align 1"));
                if matches!(operand, Operand::Move(_)) && self.needs_drop(&place.ty) {
                    // Ownership transfers to the consumer; null the
                    // source's heap leaves so its scope drop (and any
                    // conditional-move path) cannot double-free.
                    let place_ty = place.ty.clone();
                    self.drop_value_at(&addr, &place_ty, false);
                }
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
            if let Some(constant) = const_expr_value(&expr, &self.mir.constants, 0) {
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

    #[allow(clippy::too_many_lines)]
    fn rvalue(&mut self, rvalue: &Rvalue, expected: &Ty, span: Span) -> String {
        match rvalue {
            Rvalue::Use(operand) => self.operand_as(operand, Some(expected)),
            Rvalue::Binary(op, lhs, rhs) => self.binary(*op, lhs, rhs, span),
            Rvalue::Unary(op, operand) => self.unary(*op, operand, span),
            Rvalue::Borrow { place, .. } => self.place_addr(place),
            Rvalue::Aggregate(kind, fields) => {
                if let AggregateKind::Variant { index, .. } = kind {
                    // Moved fields are protected until the enum is
                    // built: evaluating a later field can panic
                    // (bounds-checked index), and the moved source
                    // places are already nullified.
                    let mark = self.cleanup_begin();
                    let field_tys = self.aggregate_field_tys(kind, expected, fields.len());
                    let mut values: Vec<(Ty, String)> = Vec::new();
                    for (field, field_ty) in fields.iter().zip(field_tys.iter()) {
                        let value = self.operand_as(field, field_ty.as_ref());
                        let value_ty = field_ty.clone().unwrap_or_else(|| field.ty().clone());
                        self.cleanup_protect_operand(field, &value_ty, &value);
                        values.push((value_ty, value));
                    }
                    let built = self.build_enum(expected, &index.to_string(), *index, &values);
                    self.cleanup_end(&mark);
                    return built;
                }
                if matches!(kind, AggregateKind::Array)
                    && matches!(expected, Ty::Named { name, .. } if name == "Vector")
                {
                    // Vector literal: build a runtime vector of
                    // opaque element blocks.
                    let element = match expected {
                        Ty::Named { args, .. } => args.first().cloned().unwrap_or(Ty::Unknown),
                        _ => Ty::Unknown,
                    };
                    let elem_size = self.elem_storage_size(&element, span);
                    // The vector under construction is protected so
                    // a panicking field evaluation drops it and the
                    // elements already pushed; each field's own
                    // protection ends once it is inside the vector,
                    // or cleanup would drop it twice.
                    let mark = self.cleanup_begin();
                    let vector = self.fresh();
                    self.line(format!("  {vector} = call ptr @nexa_vec_new()"));
                    self.cleanup_protect_value(expected, &vector);
                    for field in fields {
                        let field_mark = self.cleanup_begin();
                        let value = self.operand_as(field, Some(&element));
                        self.cleanup_protect_operand(field, &element, &value);
                        let slot = self.spill(&element, &value);
                        self.line(format!(
                            "  call void @nexa_vec_push_bytes(ptr {vector}, i64 {elem_size}, ptr {slot})"
                        ));
                        self.cleanup_end(&field_mark);
                    }
                    self.cleanup_end(&mark);
                    return vector;
                }
                let agg_ty = self.llvm_ty(expected);
                let field_tys = self.aggregate_field_tys(kind, expected, fields.len());
                // Moved fields protected until the aggregate is
                // built (see the variant case above).
                let mark = self.cleanup_begin();
                let mut current = "undef".to_owned();
                for (index, field) in fields.iter().enumerate() {
                    let expected_field = field_tys.get(index).cloned().flatten();
                    let value = self.operand_as(field, expected_field.as_ref());
                    let value_ty = expected_field.clone().unwrap_or_else(|| field.ty().clone());
                    self.cleanup_protect_operand(field, &value_ty, &value);
                    let field_ty = self.storage_ty(&value_ty);
                    let next = self.fresh();
                    self.line(format!(
                        "  {next} = insertvalue {agg_ty} {current}, {field_ty} {value}, {index}"
                    ));
                    current = next;
                }
                if fields.is_empty() {
                    "zeroinitializer".clone_into(&mut current);
                }
                self.cleanup_end(&mark);
                current
            }
            Rvalue::Closure {
                function,
                captures,
                recursive_capture,
            } => {
                let capture_tys: Vec<Ty> = captures
                    .iter()
                    .map(|capture| capture.ty().clone())
                    .collect();
                // Moved captures protected until they are stored in
                // the environment (a later capture evaluation can
                // panic); the closure value then owns them.
                let mark = self.cleanup_begin();
                let mut values = Vec::new();
                for capture in captures {
                    let value = self.operand(capture);
                    self.cleanup_protect_operand(capture, capture.ty(), &value);
                    values.push(value);
                }
                let env = if captures.is_empty() {
                    "null".to_owned()
                } else {
                    // Header (drop fn, reserved) + capture tuple.
                    let tuple_ty = Ty::Tuple(capture_tys.clone());
                    let tuple_size = self.layout(&tuple_ty).map_or(0, |(size, _)| size);
                    let slack = 16 * (captures.len() + 1);
                    let env = self.fresh();
                    self.line(format!(
                        "  {env} = call ptr @nexa_alloc(i64 {})",
                        16 + tuple_size + slack
                    ));
                    let glue = self
                        .glue_name_skip(&tuple_ty, true, *recursive_capture)
                        .map_or_else(|| "null".to_owned(), |g| format!("@{g}"));
                    self.line(format!("  store ptr {glue}, ptr {env}"));
                    let reserved = self.byte_offset(&env, 8);
                    self.line(format!("  store ptr null, ptr {reserved}"));
                    let data = self.byte_offset(&env, 16);
                    let agg_ty = self.llvm_ty(&tuple_ty);
                    for (index, (capture_ty, value)) in
                        capture_tys.iter().zip(values.iter()).enumerate()
                    {
                        if Some(index) == *recursive_capture {
                            continue; // patched with the closure below
                        }
                        let field = self.fresh();
                        self.line(format!(
                            "  {field} = getelementptr inbounds {agg_ty}, ptr {data}, i64 0, i32 {index}"
                        ));
                        let field_llvm = self.storage_ty(capture_ty);
                        self.line(format!(
                            "  store {field_llvm} {value}, ptr {field}, align 1"
                        ));
                    }
                    data
                };
                let code = format!("@{}", self.fn_symbol(function));
                let partial = self.fresh();
                self.line(format!(
                    "  {partial} = insertvalue {{ ptr, ptr }} undef, ptr {code}, 0"
                ));
                let closure = self.fresh();
                self.line(format!(
                    "  {closure} = insertvalue {{ ptr, ptr }} {partial}, ptr {env}, 1"
                ));
                if let Some(index) = recursive_capture {
                    // Patch the self-capture slot with the closure
                    // value itself; env drop glue skips this slot.
                    let tuple_ty = Ty::Tuple(capture_tys.clone());
                    let agg_ty = self.llvm_ty(&tuple_ty);
                    let field = self.fresh();
                    self.line(format!(
                        "  {field} = getelementptr inbounds {agg_ty}, ptr {env}, i64 0, i32 {index}"
                    ));
                    self.line(format!(
                        "  store {{ ptr, ptr }} {closure}, ptr {field}, align 1"
                    ));
                }
                self.cleanup_end(&mark);
                closure
            }
            Rvalue::DynCoerce {
                operand,
                concrete_ty,
                methods,
                kind,
                ..
            } => {
                use nexa_semantic::DynCoercionKind;
                match kind {
                    DynCoercionKind::BorrowBox => {
                        // Operand is `&Box<dyn Trait>`: load the fat
                        // pointer out of the box.
                        let addr = self.operand(operand);
                        let fat = self.fresh();
                        self.line(format!("  {fat} = load {{ ptr, ptr }}, ptr {addr}"));
                        fat
                    }
                    DynCoercionKind::OwnedBox => {
                        // Move the concrete value into a fresh heap
                        // allocation; the box owns it and vtable
                        // slot 0 drops + frees it.
                        let value = self.operand(operand);
                        let size = self.layout(concrete_ty).map_or(8, |(size, _)| size.max(8));
                        let data = self.fresh();
                        self.line(format!("  {data} = call ptr @nexa_alloc(i64 {size})"));
                        let concrete_llvm = self.storage_ty(concrete_ty);
                        self.line(format!(
                            "  store {concrete_llvm} {value}, ptr {data}, align 1"
                        ));
                        let vtable = self.vtable_name(methods, concrete_ty);
                        let partial = self.fresh();
                        self.line(format!(
                            "  {partial} = insertvalue {{ ptr, ptr }} undef, ptr {data}, 0"
                        ));
                        let fat = self.fresh();
                        self.line(format!(
                            "  {fat} = insertvalue {{ ptr, ptr }} {partial}, ptr @{vtable}, 1"
                        ));
                        fat
                    }
                    DynCoercionKind::Borrow => {
                        let value = self.operand(operand);
                        if matches!(concrete_ty, Ty::Dyn(_)) {
                            value // &mut dyn -> &dyn reborrow: fat copy
                        } else {
                            let vtable = self.vtable_name(methods, concrete_ty);
                            let partial = self.fresh();
                            self.line(format!(
                                "  {partial} = insertvalue {{ ptr, ptr }} undef, ptr {value}, 0"
                            ));
                            let fat = self.fresh();
                            self.line(format!(
                                "  {fat} = insertvalue {{ ptr, ptr }} {partial}, ptr @{vtable}, 1"
                            ));
                            fat
                        }
                    }
                }
            }
            Rvalue::Cast { operand, to } => self.cast(operand, to, span),
            Rvalue::Len(place) => match &place.ty {
                Ty::Array { len, .. } => len.unwrap_or(0).to_string(),
                Ty::Str => {
                    let addr = self.place_addr(place);
                    let text = self.fresh();
                    self.line(format!("  {text} = load ptr, ptr {addr}"));
                    let len = self.fresh();
                    self.line(format!("  {len} = call i64 @nexa_str_len(ptr {text})"));
                    len
                }
                Ty::Named { name, .. } if name == "Vector" => {
                    let addr = self.place_addr(place);
                    let vector = self.fresh();
                    self.line(format!("  {vector} = load ptr, ptr {addr}"));
                    let len = self.fresh();
                    self.line(format!("  {len} = call i64 @nexa_vec_len(ptr {vector})"));
                    len
                }
                other => {
                    self.unsupported(&format!("length of {other}"), span);
                    "0".to_owned()
                }
            },
            Rvalue::Discriminant(place) => {
                let addr = self.place_addr(place);
                if place.ty == Ty::Bool {
                    let byte = self.fresh();
                    self.line(format!("  {byte} = load i8, ptr {addr}"));
                    let out = self.fresh();
                    self.line(format!("  {out} = zext i8 {byte} to i64"));
                    out
                } else {
                    let tag = self.fresh();
                    self.line(format!("  {tag} = load i64, ptr {addr}"));
                    tag
                }
            }
            Rvalue::IterElement { collection, index } => {
                let mut place = collection.clone();
                place.projections.push(Projection::Index(index.clone()));
                place.ty = expected.clone();
                // Consuming iteration: the binding owns the element,
                // so null the collection slot like a move.
                self.operand(&Operand::Move(place))
            }
        }
    }

    fn cast(&mut self, operand: &Operand, to: &Ty, span: Span) -> String {
        let from = operand.ty().clone();
        if matches!(
            from,
            Ty::FnPointer {
                extern_c: false,
                ..
            }
        ) || matches!(
            to,
            Ty::FnPointer {
                extern_c: false,
                ..
            }
        ) {
            self.unsupported(&format!("cast from {from} to {to}"), span);
            return "zeroinitializer".to_owned();
        }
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
            (Ty::Int(_), Ty::Char) => {
                let from_bits = int_bits(&from);
                match 32u32.cmp(&from_bits) {
                    std::cmp::Ordering::Greater => "zext",
                    std::cmp::Ordering::Less => "trunc",
                    std::cmp::Ordering::Equal => return value,
                }
            }
            (Ty::Char | Ty::Bool, Ty::Float(_)) => "uitofp",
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

    #[allow(clippy::too_many_lines)]
    fn binary(&mut self, op: BinaryOp, lhs: &Operand, rhs: &Operand, span: Span) -> String {
        let lhs_ty = lhs.ty().clone();
        let rhs_ty = rhs.ty().clone();
        // Pointer arithmetic / difference.
        if lhs_ty.is_pointer() || rhs_ty.is_pointer() {
            return self.pointer_binary(op, lhs, rhs, span);
        }
        if lhs_ty == Ty::Str {
            return self.string_binary(op, lhs, rhs, span);
        }
        if matches!(
            lhs_ty,
            Ty::Named { .. } | Ty::Tuple(_) | Ty::Array { .. } | Ty::Range { .. }
        ) && !matches!(
            &lhs_ty,
            Ty::Named { name, .. } if name == "Channel"
        ) {
            if matches!(op, BinaryOp::Eq | BinaryOp::NotEq) {
                return self.aggregate_eq(op, lhs, rhs, span);
            }
            // Ordering comparisons of aggregates are rejected by
            // semantic analysis; this is a defensive fallback.
            self.unsupported(
                &format!("equality/comparison of aggregate type {lhs_ty}"),
                span,
            );
            return "0".to_owned();
        }
        if matches!(lhs_ty, Ty::Reference { .. }) {
            // Reference equality compares the pointees, exactly like
            // the VM (`values_equal` dereferences `Value::Ref`): two
            // distinct `String`/`i64`/etc. values with equal contents
            // are equal through `&`/`&mut`. Comparing the reference
            // addresses instead was a VM/native parity bug.
            return self.reference_binary(op, lhs, rhs, span);
        }
        if lhs_ty == Ty::Unit && matches!(op, BinaryOp::Eq | BinaryOp::NotEq) {
            return if op == BinaryOp::Eq { "1" } else { "0" }.to_owned();
        }
        if matches!(
            lhs_ty,
            Ty::FnPointer {
                extern_c: false,
                ..
            }
        ) || matches!(
            rhs_ty,
            Ty::FnPointer {
                extern_c: false,
                ..
            }
        ) {
            self.unsupported("comparison of closure values", span);
            return "0".to_owned();
        }
        if matches!(
            lhs_ty,
            Ty::Fn { .. } | Ty::FnPointer { .. } | Ty::TaskHandle(_)
        ) {
            let left = self.operand(lhs);
            let right = self.operand(rhs);
            let pred = match op {
                BinaryOp::Eq => "eq",
                BinaryOp::NotEq => "ne",
                _ => {
                    self.unsupported("ordering comparison of references", span);
                    return "0".to_owned();
                }
            };
            let cmp = self.fresh();
            self.line(format!("  {cmp} = icmp {pred} ptr {left}, {right}"));
            let out = self.fresh();
            self.line(format!("  {out} = zext i1 {cmp} to i8"));
            return out;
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

    fn string_binary(&mut self, op: BinaryOp, lhs: &Operand, rhs: &Operand, span: Span) -> String {
        // A moved operand is protected while the other side is
        // evaluated (it can panic on a bounds-checked index).
        let mark = self.cleanup_begin();
        let left = self.operand(lhs);
        self.cleanup_protect_operand(lhs, &Ty::Str, &left);
        let right = self.operand(rhs);
        self.cleanup_protect_operand(rhs, &Ty::Str, &right);
        let result = match op {
            BinaryOp::Add => {
                let out = self.fresh();
                self.line(format!(
                    "  {out} = call ptr @nexa_str_concat(ptr {left}, ptr {right})"
                ));
                out
            }
            BinaryOp::Eq | BinaryOp::NotEq => self.string_eq_values(op, &left, &right),
            BinaryOp::Lt | BinaryOp::LtEq | BinaryOp::Gt | BinaryOp::GtEq => {
                let compared = self.fresh();
                self.line(format!(
                    "  {compared} = call i32 @nexa_str_cmp(ptr {left}, ptr {right})"
                ));
                let pred = match op {
                    BinaryOp::Lt => "slt",
                    BinaryOp::LtEq => "sle",
                    BinaryOp::Gt => "sgt",
                    _ => "sge",
                };
                let cmp = self.fresh();
                self.line(format!("  {cmp} = icmp {pred} i32 {compared}, 0"));
                let out = self.fresh();
                self.line(format!("  {out} = zext i1 {cmp} to i8"));
                out
            }
            _ => {
                self.unsupported("this operator on String", span);
                "0".to_owned()
            }
        };
        self.cleanup_end(&mark);
        result
    }

    /// Content equality of two string values (pointers to
    /// NUL-terminated bytes), for `==`/`!=`.
    fn string_eq_values(&mut self, op: BinaryOp, left: &str, right: &str) -> String {
        let equal = self.fresh();
        self.line(format!(
            "  {equal} = call i32 @nexa_str_eq(ptr {left}, ptr {right})"
        ));
        let byte = self.fresh();
        self.line(format!("  {byte} = trunc i32 {equal} to i8"));
        if op == BinaryOp::Eq {
            byte
        } else {
            let out = self.fresh();
            self.line(format!("  {out} = xor i8 {byte}, 1"));
            out
        }
    }

    /// Identity equality of two pointer-like values, for `==`/`!=`.
    fn ptr_eq_values(&mut self, op: BinaryOp, left: &str, right: &str) -> String {
        let pred = if op == BinaryOp::Eq { "eq" } else { "ne" };
        let cmp = self.fresh();
        self.line(format!("  {cmp} = icmp {pred} ptr {left}, {right}"));
        let out = self.fresh();
        self.line(format!("  {out} = zext i1 {cmp} to i8"));
        out
    }

    /// `==`/`!=` on references: compare the pointees, matching the
    /// VM. Ordering comparisons of references are rejected by
    /// semantic analysis (`is_orderable`), so they stay `NX0501`
    /// here as a defensive fallback.
    fn reference_binary(
        &mut self,
        op: BinaryOp,
        lhs: &Operand,
        rhs: &Operand,
        span: Span,
    ) -> String {
        if !matches!(op, BinaryOp::Eq | BinaryOp::NotEq) {
            self.unsupported("ordering comparison of references", span);
            return "0".to_owned();
        }
        let inner = match lhs.ty() {
            Ty::Reference { inner, .. } => (**inner).clone(),
            other => other.clone(),
        };
        // A reference value is the address of the pointee's slot.
        let left_addr = self.operand(lhs);
        let right_addr = self.operand(rhs);
        self.pointee_eq(op, &inner, &left_addr, &right_addr, span)
    }

    /// Equality of the values of type `ty` stored at `left_addr` /
    /// `right_addr` (the pointee comparison behind reference
    /// equality, recursing through nested references). Scalars and
    /// strings compare by value/content; pointer-like values
    /// (raw pointers, function values, task handles, channels)
    /// compare by identity, as on the VM. Aggregate pointees
    /// (structs/enums/`Option`/`Result`/`Vector`/tuples/arrays)
    /// compare structurally via equality glue, exactly like owned
    /// aggregate equality — never a silent address comparison.
    fn pointee_eq(
        &mut self,
        op: BinaryOp,
        ty: &Ty,
        left_addr: &str,
        right_addr: &str,
        span: Span,
    ) -> String {
        let load = |emitter: &mut Self, llvm_ty: &str, addr: &str| {
            let loaded = emitter.fresh();
            emitter.line(format!("  {loaded} = load {llvm_ty}, ptr {addr}, align 1"));
            loaded
        };
        match ty {
            Ty::Unit => {
                if op == BinaryOp::Eq {
                    "1".to_owned()
                } else {
                    "0".to_owned()
                }
            }
            Ty::Str => {
                let left = load(self, "ptr", left_addr);
                let right = load(self, "ptr", right_addr);
                self.string_eq_values(op, &left, &right)
            }
            Ty::Reference { inner, .. } => {
                let left = load(self, "ptr", left_addr);
                let right = load(self, "ptr", right_addr);
                let inner = (**inner).clone();
                self.pointee_eq(op, &inner, &left, &right, span)
            }
            Ty::Bool | Ty::Char | Ty::Int(_) | Ty::Float(_) => {
                let llvm_ty = self.llvm_ty(ty);
                let left = load(self, &llvm_ty, left_addr);
                let right = load(self, &llvm_ty, right_addr);
                let pred = match (op, ty.is_float()) {
                    (BinaryOp::Eq, true) => "oeq",
                    (BinaryOp::NotEq, true) => "one",
                    (BinaryOp::Eq, false) => "eq",
                    _ => "ne",
                };
                let cmp_op = if ty.is_float() { "fcmp" } else { "icmp" };
                let cmp = self.fresh();
                self.line(format!(
                    "  {cmp} = {cmp_op} {pred} {llvm_ty} {left}, {right}"
                ));
                let out = self.fresh();
                self.line(format!("  {out} = zext i1 {cmp} to i8"));
                out
            }
            Ty::Pointer { .. } | Ty::Fn { .. } | Ty::FnPointer { .. } | Ty::TaskHandle(_) => {
                let left = load(self, "ptr", left_addr);
                let right = load(self, "ptr", right_addr);
                self.ptr_eq_values(op, &left, &right)
            }
            Ty::Named { name, .. } if name == "Channel" => {
                let left = load(self, "ptr", left_addr);
                let right = load(self, "ptr", right_addr);
                self.ptr_eq_values(op, &left, &right)
            }
            _ => {
                // Aggregate pointee: structural comparison of the
                // values at the two addresses, like owned equality.
                if self.eq_supported(ty) {
                    let equal = self.eq_value_at(ty, left_addr, right_addr, "0");
                    if op == BinaryOp::Eq {
                        equal
                    } else {
                        let out = self.fresh();
                        self.line(format!("  {out} = xor i8 {equal}, 1"));
                        out
                    }
                } else {
                    self.unsupported(&format!("equality/comparison of aggregate type {ty}"), span);
                    "0".to_owned()
                }
            }
        }
    }

    // -----------------------------------------------------------------
    // Aggregate equality (v0.5): structural `==`/`!=` for structs,
    // enums, `Option`/`Result`, `Vector<T>`, tuples, arrays and
    // ranges, matching the VM's `values_equal` exactly:
    // - fields/elements compare recursively (strings by content,
    //   floats by exact `fcmp oeq`, so NaN != NaN and -0.0 == 0.0);
    // - enums compare tag first, then the active variant's payload;
    // - vectors compare length, then elements in order (no identity
    //   shortcut: a vector containing NaN is not equal to itself);
    // - references compare pointees, with the VM's identity shortcut
    //   (the same reference is equal without recursing);
    // - channels, task handles, raw pointers and function values
    //   compare by identity;
    // - recursion depth is capped at 512 like the VM, so cyclic
    //   reference graphs terminate with `false` instead of
    //   overflowing the stack.
    // Equality borrows both operands: nothing is freed or nulled
    // here except a genuinely moved operand, which the comparison
    // consumes (dropped after comparing), exactly like the scalar
    // `operand` move path. Copy operands (the normal `a == b` read)
    // keep their owners and their scope-exit drops.
    // -----------------------------------------------------------------

    /// Whether structural equality glue can be generated for `ty`.
    /// Closures (rejected semantically), unknown/generic leftovers,
    /// opaque and infinite-size recursive types stay `NX0501`.
    fn eq_supported(&self, ty: &Ty) -> bool {
        fn inner(
            emitter: &Emitter<'_>,
            ty: &Ty,
            visiting: &mut std::collections::HashSet<String>,
        ) -> bool {
            match ty {
                Ty::Unit
                | Ty::Bool
                | Ty::Char
                | Ty::Int(_)
                | Ty::Float(_)
                | Ty::Str
                | Ty::Pointer { .. }
                | Ty::Fn { .. }
                | Ty::TaskHandle(_) => true,
                Ty::FnPointer { extern_c, .. } => *extern_c,
                Ty::Reference { inner: pointee, .. } => inner(emitter, pointee, visiting),
                Ty::Tuple(items) => items.iter().all(|item| inner(emitter, item, visiting)),
                Ty::Array { element, len } => len.is_some() && inner(emitter, element, visiting),
                Ty::Range { element, .. } => inner(emitter, element, visiting),
                Ty::Named { name, args } => match name.as_str() {
                    "Channel" => true,
                    "Vector" => {
                        let elem = args.first().cloned().unwrap_or(Ty::Unknown);
                        emitter.layout(&elem).is_some() && inner(emitter, &elem, visiting)
                    }
                    "Option" | "Result" => args.iter().all(|arg| inner(emitter, arg, visiting)),
                    _ => {
                        if emitter.layout(ty).is_none() {
                            return false;
                        }
                        if !visiting.insert(name.clone()) {
                            // Recursive through a Vector/reference:
                            // the glue function recurses at runtime
                            // over a finite value.
                            return true;
                        }
                        let ok = match emitter.mir.type_defs.get(name) {
                            Some(TypeDef::Struct {
                                fields, generics, ..
                            }) => {
                                generics.is_empty()
                                    && fields
                                        .iter()
                                        .all(|(_, field_ty)| inner(emitter, field_ty, visiting))
                            }
                            Some(TypeDef::Enum { generics, .. }) => {
                                generics.is_empty()
                                    && emitter.enum_variants(ty).is_some_and(|variants| {
                                        variants
                                            .iter()
                                            .flatten()
                                            .all(|field_ty| inner(emitter, field_ty, visiting))
                                    })
                            }
                            None => false,
                        };
                        visiting.remove(name);
                        ok
                    }
                },
                Ty::Unknown | Ty::Dyn(_) => false,
            }
        }
        inner(self, ty, &mut std::collections::HashSet::new())
    }

    /// Name of the equality glue function for an aggregate type,
    /// registering it for emission.
    fn eq_glue_name(&mut self, ty: &Ty) -> String {
        let key = format!("{ty:?}");
        if let Some(name) = self.eq_ids.get(&key) {
            return name.clone();
        }
        let name = format!("nexa_eq_{}", self.eq_glue.len());
        self.eq_ids.insert(key, name.clone());
        self.eq_glue.push((name.clone(), ty.clone()));
        name
    }

    /// Emit every registered equality glue function. Nested
    /// aggregates register more glue while emitting, so this drains
    /// the registry by index (like `emit_glue`).
    fn emit_eq_glue(&mut self) {
        let mut index = 0;
        while index < self.eq_glue.len() {
            let (name, ty) = self.eq_glue[index].clone();
            index += 1;
            self.tmp = 0;
            self.lines = Vec::new();
            self.body = None;
            self.line("entry:".to_owned());
            // VM parity: values nested deeper than 512 compare unequal.
            let too_deep = self.fresh();
            self.line(format!("  {too_deep} = icmp sgt i64 %depth, 512"));
            self.line(format!(
                "  br i1 {too_deep}, label %eq_too_deep, label %eq_body"
            ));
            self.line("eq_too_deep:".to_owned());
            self.line("  ret i32 0".to_owned());
            self.line("eq_body:".to_owned());
            self.emit_eq_body(&ty);
            let _ = writeln!(
                self.out,
                "define i32 @{name}(ptr %a, ptr %b, i64 %depth) {{"
            );
            for line in std::mem::take(&mut self.lines) {
                self.out.push_str(&line);
                self.out.push('\n');
            }
            self.out.push_str("}\n\n");
        }
    }

    /// Branch to `%eq_fail` when the i8 equality value `value` is 0.
    fn eq_require(&mut self, value: &str) {
        let cmp = self.fresh();
        self.line(format!("  {cmp} = icmp ne i8 {value}, 0"));
        let id = self.tmp;
        self.tmp += 1;
        self.line(format!("  br i1 {cmp}, label %eq_next{id}, label %eq_fail"));
        self.line(format!("eq_next{id}:"));
    }

    /// Body of one equality glue function: compare the values of
    /// type `ty` at `%a`/`%b`, `ret i32 1` when equal, branch to
    /// `%eq_fail` (ret 0) otherwise. Always terminates the function.
    #[allow(clippy::too_many_lines)]
    fn emit_eq_body(&mut self, ty: &Ty) {
        match ty {
            Ty::Tuple(items) => {
                let agg_ty = self.llvm_ty(ty);
                for (index, item) in items.iter().enumerate() {
                    let left = self.fresh();
                    self.line(format!(
                        "  {left} = getelementptr inbounds {agg_ty}, ptr %a, i64 0, i32 {index}"
                    ));
                    let right = self.fresh();
                    self.line(format!(
                        "  {right} = getelementptr inbounds {agg_ty}, ptr %b, i64 0, i32 {index}"
                    ));
                    let item = item.clone();
                    let equal = self.eq_value_at(&item, &left, &right, "%depth");
                    self.eq_require(&equal);
                }
            }
            Ty::Range { element, .. } => {
                let agg_ty = self.llvm_ty(ty);
                for index in 0..2 {
                    let left = self.fresh();
                    self.line(format!(
                        "  {left} = getelementptr inbounds {agg_ty}, ptr %a, i64 0, i32 {index}"
                    ));
                    let right = self.fresh();
                    self.line(format!(
                        "  {right} = getelementptr inbounds {agg_ty}, ptr %b, i64 0, i32 {index}"
                    ));
                    let element = (**element).clone();
                    let equal = self.eq_value_at(&element, &left, &right, "%depth");
                    self.eq_require(&equal);
                }
            }
            Ty::Array { element, len } => {
                let count = len.unwrap_or(0);
                let elem_ty = self.llvm_ty(element);
                let index_slot = self.fresh();
                self.line(format!("  {index_slot} = alloca i64, align 8"));
                self.line(format!("  store i64 0, ptr {index_slot}"));
                let id = self.tmp;
                self.tmp += 1;
                self.line(format!("  br label %eq_arr_loop{id}"));
                self.line(format!("eq_arr_loop{id}:"));
                let index = self.fresh();
                self.line(format!("  {index} = load i64, ptr {index_slot}"));
                let cmp = self.fresh();
                self.line(format!("  {cmp} = icmp ult i64 {index}, {count}"));
                self.line(format!(
                    "  br i1 {cmp}, label %eq_arr_body{id}, label %eq_pass"
                ));
                self.line(format!("eq_arr_body{id}:"));
                let left = self.fresh();
                self.line(format!(
                    "  {left} = getelementptr inbounds {elem_ty}, ptr %a, i64 {index}"
                ));
                let right = self.fresh();
                self.line(format!(
                    "  {right} = getelementptr inbounds {elem_ty}, ptr %b, i64 {index}"
                ));
                let element = (**element).clone();
                let equal = self.eq_value_at(&element, &left, &right, "%depth");
                self.eq_require(&equal);
                let next = self.fresh();
                self.line(format!("  {next} = add i64 {index}, 1"));
                self.line(format!("  store i64 {next}, ptr {index_slot}"));
                self.line(format!("  br label %eq_arr_loop{id}"));
                self.line("eq_pass:".to_owned());
                self.line("  ret i32 1".to_owned());
                self.line("eq_fail:".to_owned());
                self.line("  ret i32 0".to_owned());
                return;
            }
            Ty::Named { name, args } if name == "Vector" => {
                let elem = args.first().cloned().unwrap_or(Ty::Unknown);
                let elem_size = self.elem_storage_size(&elem, Span::new(0, 0));
                let left_vec = self.fresh();
                self.line(format!("  {left_vec} = load ptr, ptr %a"));
                let right_vec = self.fresh();
                self.line(format!("  {right_vec} = load ptr, ptr %b"));
                let left_len = self.fresh();
                self.line(format!(
                    "  {left_len} = call i64 @nexa_vec_len(ptr {left_vec})"
                ));
                let right_len = self.fresh();
                self.line(format!(
                    "  {right_len} = call i64 @nexa_vec_len(ptr {right_vec})"
                ));
                let len_cmp = self.fresh();
                self.line(format!("  {len_cmp} = icmp eq i64 {left_len}, {right_len}"));
                self.line(format!(
                    "  br i1 {len_cmp}, label %eq_vec_body, label %eq_fail"
                ));
                self.line("eq_vec_body:".to_owned());
                let left_data = self.fresh();
                self.line(format!(
                    "  {left_data} = call ptr @nexa_vec_data(ptr {left_vec})"
                ));
                let right_data = self.fresh();
                self.line(format!(
                    "  {right_data} = call ptr @nexa_vec_data(ptr {right_vec})"
                ));
                let index_slot = self.fresh();
                self.line(format!("  {index_slot} = alloca i64, align 8"));
                self.line(format!("  store i64 0, ptr {index_slot}"));
                let id = self.tmp;
                self.tmp += 1;
                self.line(format!("  br label %eq_vec_loop{id}"));
                self.line(format!("eq_vec_loop{id}:"));
                let index = self.fresh();
                self.line(format!("  {index} = load i64, ptr {index_slot}"));
                let cmp = self.fresh();
                self.line(format!("  {cmp} = icmp ult i64 {index}, {left_len}"));
                self.line(format!(
                    "  br i1 {cmp}, label %eq_vec_elem{id}, label %eq_pass"
                ));
                self.line(format!("eq_vec_elem{id}:"));
                let offset = self.fresh();
                self.line(format!("  {offset} = mul i64 {index}, {elem_size}"));
                let left = self.fresh();
                self.line(format!(
                    "  {left} = getelementptr inbounds i8, ptr {left_data}, i64 {offset}"
                ));
                let right = self.fresh();
                self.line(format!(
                    "  {right} = getelementptr inbounds i8, ptr {right_data}, i64 {offset}"
                ));
                let equal = self.eq_value_at(&elem, &left, &right, "%depth");
                self.eq_require(&equal);
                let next = self.fresh();
                self.line(format!("  {next} = add i64 {index}, 1"));
                self.line(format!("  store i64 {next}, ptr {index_slot}"));
                self.line(format!("  br label %eq_vec_loop{id}"));
                self.line("eq_pass:".to_owned());
                self.line("  ret i32 1".to_owned());
                self.line("eq_fail:".to_owned());
                self.line("  ret i32 0".to_owned());
                return;
            }
            Ty::Named { .. } if self.enum_variants(ty).is_some() => {
                let variants = self.enum_variants(ty).unwrap_or_default();
                let left_tag = self.fresh();
                self.line(format!("  {left_tag} = load i64, ptr %a"));
                let right_tag = self.fresh();
                self.line(format!("  {right_tag} = load i64, ptr %b"));
                let tag_cmp = self.fresh();
                self.line(format!("  {tag_cmp} = icmp eq i64 {left_tag}, {right_tag}"));
                self.line(format!(
                    "  br i1 {tag_cmp}, label %eq_enum_switch, label %eq_fail"
                ));
                self.line("eq_enum_switch:".to_owned());
                let arms: Vec<String> = variants
                    .iter()
                    .enumerate()
                    .map(|(index, _)| format!("i64 {index}, label %eq_var{index}"))
                    .collect();
                // An out-of-range tag cannot occur in a well-typed
                // value; equal unknown tags compare equal.
                self.line(format!(
                    "  switch i64 {left_tag}, label %eq_pass [ {} ]",
                    arms.join(" ")
                ));
                for (index, fields) in variants.iter().enumerate() {
                    self.line(format!("eq_var{index}:"));
                    let (offsets, _) = self.payload_layout(fields);
                    for (field_index, field_ty) in fields.iter().enumerate() {
                        let offset = 8 + offsets.get(field_index).copied().unwrap_or(0);
                        let left = self.byte_offset("%a", offset);
                        let right = self.byte_offset("%b", offset);
                        let field_ty = field_ty.clone();
                        let equal = self.eq_value_at(&field_ty, &left, &right, "%depth");
                        self.eq_require(&equal);
                    }
                    self.line("  br label %eq_pass".to_owned());
                }
                self.line("eq_pass:".to_owned());
                self.line("  ret i32 1".to_owned());
                self.line("eq_fail:".to_owned());
                self.line("  ret i32 0".to_owned());
                return;
            }
            Ty::Named { name, .. } => {
                let fields = match self.mir.type_defs.get(name) {
                    Some(TypeDef::Struct { fields, .. }) => fields.clone(),
                    _ => Vec::new(),
                };
                let agg_ty = self.llvm_ty(ty);
                for (index, (_, field_ty)) in fields.iter().enumerate() {
                    let left = self.fresh();
                    self.line(format!(
                        "  {left} = getelementptr inbounds {agg_ty}, ptr %a, i64 0, i32 {index}"
                    ));
                    let right = self.fresh();
                    self.line(format!(
                        "  {right} = getelementptr inbounds {agg_ty}, ptr %b, i64 0, i32 {index}"
                    ));
                    let field_ty = field_ty.clone();
                    let equal = self.eq_value_at(&field_ty, &left, &right, "%depth");
                    self.eq_require(&equal);
                }
            }
            _ => {
                // Scalar/string/reference glue is never registered
                // (compared inline); treat as equal defensively.
            }
        }
        self.line("  ret i32 1".to_owned());
        self.line("eq_fail:".to_owned());
        self.line("  ret i32 0".to_owned());
    }

    /// Equality (i8 0/1) of the values of type `ty` stored at
    /// `left_addr`/`right_addr`. Aggregates delegate to glue;
    /// scalars/strings/references compare inline. `depth` is the
    /// current recursion depth value text.
    fn eq_value_at(&mut self, ty: &Ty, left_addr: &str, right_addr: &str, depth: &str) -> String {
        match ty {
            Ty::Unit => "1".to_owned(),
            Ty::Str => {
                let left = self.fresh();
                self.line(format!("  {left} = load ptr, ptr {left_addr}, align 1"));
                let right = self.fresh();
                self.line(format!("  {right} = load ptr, ptr {right_addr}, align 1"));
                self.string_eq_values(BinaryOp::Eq, &left, &right)
            }
            Ty::Bool | Ty::Char | Ty::Int(_) | Ty::Float(_) => {
                let llvm_ty = self.llvm_ty(ty);
                let left = self.fresh();
                self.line(format!(
                    "  {left} = load {llvm_ty}, ptr {left_addr}, align 1"
                ));
                let right = self.fresh();
                self.line(format!(
                    "  {right} = load {llvm_ty}, ptr {right_addr}, align 1"
                ));
                let (cmp_op, pred) = if ty.is_float() {
                    ("fcmp", "oeq")
                } else {
                    ("icmp", "eq")
                };
                let cmp = self.fresh();
                self.line(format!(
                    "  {cmp} = {cmp_op} {pred} {llvm_ty} {left}, {right}"
                ));
                let out = self.fresh();
                self.line(format!("  {out} = zext i1 {cmp} to i8"));
                out
            }
            Ty::Reference { inner, .. } => {
                let left = self.fresh();
                self.line(format!("  {left} = load ptr, ptr {left_addr}, align 1"));
                let right = self.fresh();
                self.line(format!("  {right} = load ptr, ptr {right_addr}, align 1"));
                // VM identity shortcut: the same reference is equal
                // without recursing into the pointee.
                let slot = self.fresh();
                self.line(format!("  {slot} = alloca i8, align 1"));
                let same = self.fresh();
                self.line(format!("  {same} = icmp eq ptr {left}, {right}"));
                let id = self.tmp;
                self.tmp += 1;
                self.line(format!(
                    "  br i1 {same}, label %eq_ref_same{id}, label %eq_ref_diff{id}"
                ));
                self.line(format!("eq_ref_same{id}:"));
                self.line(format!("  store i8 1, ptr {slot}"));
                self.line(format!("  br label %eq_ref_join{id}"));
                self.line(format!("eq_ref_diff{id}:"));
                let inner = (**inner).clone();
                let next_depth = self.fresh();
                self.line(format!("  {next_depth} = add i64 {depth}, 1"));
                let equal = self.eq_value_at(&inner, &left, &right, &next_depth);
                self.line(format!("  store i8 {equal}, ptr {slot}"));
                self.line(format!("  br label %eq_ref_join{id}"));
                self.line(format!("eq_ref_join{id}:"));
                let out = self.fresh();
                self.line(format!("  {out} = load i8, ptr {slot}"));
                out
            }
            Ty::Pointer { .. } | Ty::Fn { .. } | Ty::FnPointer { .. } | Ty::TaskHandle(_) => {
                let left = self.fresh();
                self.line(format!("  {left} = load ptr, ptr {left_addr}, align 1"));
                let right = self.fresh();
                self.line(format!("  {right} = load ptr, ptr {right_addr}, align 1"));
                self.ptr_eq_values(BinaryOp::Eq, &left, &right)
            }
            Ty::Named { name, .. } if name == "Channel" => {
                let left = self.fresh();
                self.line(format!("  {left} = load ptr, ptr {left_addr}, align 1"));
                let right = self.fresh();
                self.line(format!("  {right} = load ptr, ptr {right_addr}, align 1"));
                self.ptr_eq_values(BinaryOp::Eq, &left, &right)
            }
            _ => {
                let glue = self.eq_glue_name(ty);
                let next_depth = self.fresh();
                self.line(format!("  {next_depth} = add i64 {depth}, 1"));
                let result = self.fresh();
                self.line(format!(
                    "  {result} = call i32 @{glue}(ptr {left_addr}, ptr {right_addr}, i64 {next_depth})"
                ));
                let out = self.fresh();
                self.line(format!("  {out} = trunc i32 {result} to i8"));
                out
            }
        }
    }

    /// Address of an equality operand without consuming it: places
    /// borrow their slot; other operands spill to a stack slot.
    /// Returns (address, spill slot to drop after comparing, if the
    /// operand was a moved place or a spilled owned value).
    fn eq_operand_addr(&mut self, operand: &Operand) -> (String, Option<String>) {
        match operand {
            Operand::Copy(place) => (self.place_addr(place), None),
            Operand::Move(place) => {
                let addr = self.place_addr(place);
                (addr.clone(), Some(addr))
            }
            other => {
                let ty = other.ty().clone();
                let value = self.operand(other);
                let slot = self.spill(&ty, &value);
                let drop_slot = if self.needs_drop(&ty) {
                    Some(slot.clone())
                } else {
                    None
                };
                (slot, drop_slot)
            }
        }
    }

    /// `==`/`!=` on an aggregate type: structural comparison via
    /// equality glue, borrowing both operands.
    fn aggregate_eq(&mut self, op: BinaryOp, lhs: &Operand, rhs: &Operand, span: Span) -> String {
        let ty = lhs.ty().clone();
        if !self.eq_supported(&ty) {
            self.unsupported(&format!("equality/comparison of aggregate type {ty}"), span);
            return "0".to_owned();
        }
        let (left_addr, left_drop) = self.eq_operand_addr(lhs);
        let (right_addr, right_drop) = self.eq_operand_addr(rhs);
        let equal = self.eq_value_at(&ty, &left_addr, &right_addr, "0");
        // A moved operand is consumed by the comparison; a copied
        // (read) operand keeps its owner. Dropping after comparing
        // frees exactly the moved value's heap leaves, once.
        if let Some(addr) = left_drop {
            self.drop_value_at(&addr, &ty, true);
        }
        if let Some(addr) = right_drop {
            self.drop_value_at(&addr, &ty, true);
        }
        if op == BinaryOp::Eq {
            equal
        } else {
            let out = self.fresh();
            self.line(format!("  {out} = xor i8 {equal}, 1"));
            out
        }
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

    #[allow(clippy::too_many_lines)]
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
                if self.diverged {
                    self.diverged = false;
                } else {
                    match target {
                        Some(target) => {
                            self.line(format!("  br label %bb{}", target.0));
                        }
                        None => self.line("  unreachable".to_owned()),
                    }
                }
            }
            Terminator::Return => {
                // Unregister this frame's owning locals: MIR drops
                // already ran on this path, and the return value
                // (loaded below) transfers to the caller, whose
                // destination local is registered in its frame.
                if body.ret_ty == Ty::Unit {
                    if self.frame_cleanup {
                        self.line(
                            "  call void @nexa_cleanup_pop_to(ptr %nexa_cleanup_mark)".to_owned(),
                        );
                    }
                    self.line("  ret void".to_owned());
                } else {
                    let ty = self.llvm_ty(&body.ret_ty);
                    let loaded = self.fresh();
                    self.line(format!("  {loaded} = load {ty}, ptr %local0"));
                    if self.frame_cleanup {
                        self.line(
                            "  call void @nexa_cleanup_pop_to(ptr %nexa_cleanup_mark)".to_owned(),
                        );
                    }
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
            Terminator::CallVirtual {
                receiver,
                slot,
                params,
                ret,
                args,
                destination,
                target,
                ..
            } => {
                // Receiver operand is the fat pointer { data, vtable }.
                // It may sit behind a reference (struct field borrow):
                // operand() then loads the fat value through it.
                let fat = self.operand(receiver);
                let data = self.fresh();
                self.line(format!("  {data} = extractvalue {{ ptr, ptr }} {fat}, 0"));
                let vtable = self.fresh();
                self.line(format!("  {vtable} = extractvalue {{ ptr, ptr }} {fat}, 1"));
                let slot_addr = self.fresh();
                // Vtable slot 0 is the box-drop glue; trait methods
                // start at slot 1.
                self.line(format!(
                    "  {slot_addr} = getelementptr inbounds ptr, ptr {vtable}, i64 {}",
                    slot + 1
                ));
                let code = self.fresh();
                self.line(format!("  {code} = load ptr, ptr {slot_addr}"));
                let mut arg_text = vec![format!("ptr {data}")];
                // Moved arguments protected during evaluation,
                // unregistered at the call (callee params own them).
                let args_mark = self.cleanup_begin();
                for (arg, param) in args
                    .iter()
                    .zip(params.iter().map(Some).chain(std::iter::repeat(None)))
                {
                    let param_ty = param.cloned().unwrap_or_else(|| arg.ty().clone());
                    let value = self.operand_as(arg, Some(&param_ty));
                    self.cleanup_protect_operand(arg, &param_ty, &value);
                    if param_ty != Ty::Unit {
                        let llvm = self.llvm_ty(&param_ty);
                        arg_text.push(format!("{llvm} {value}"));
                    }
                }
                self.cleanup_end(&args_mark);
                if *ret == Ty::Unit {
                    self.line(format!("  call void {code}({})", arg_text.join(", ")));
                } else {
                    let ret_llvm = self.llvm_ty(ret);
                    let result = self.fresh();
                    self.line(format!(
                        "  {result} = call {ret_llvm} {code}({})",
                        arg_text.join(", ")
                    ));
                    self.store_place(destination, &result);
                }
                self.line(format!("  br label %bb{}", target.0));
            }
            Terminator::Spawn {
                function,
                args,
                destination,
                target,
                span,
                lazy,
            } => {
                self.spawn(function, args, destination, *span, *lazy);
                self.line(format!("  br label %bb{}", target.0));
            }
            Terminator::Await {
                handle,
                destination,
                target,
                span,
            } => {
                // A moved handle is protected across the await: the
                // awaiting task's own cancellation checkpoint inside
                // `nexa_task_await` must drop (release) the inner
                // task instead of leaking its handle. Unregistered
                // after `await_finish`, which frees the task.
                let mark = self.cleanup_begin();
                let handle_value = self.operand(handle);
                let handle_ty = handle.ty().clone();
                // Awaiting a lazy future starts it now: convert the
                // header into a task handle, then await that. The
                // converted handle (not the freed header) is what
                // cleanup protection must release on unwind.
                let handle_value = if handle_ty.is_future() {
                    let task = self.start_future(&handle_value);
                    self.cleanup_protect_value(&Ty::TaskHandle(Box::new(Ty::Unit)), &task);
                    task
                } else {
                    self.cleanup_protect_operand(handle, &handle_ty, &handle_value);
                    handle_value
                };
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
                // Result loaded (ownership transferred); free the
                // argument block and task struct.
                self.line(format!(
                    "  call void @nexa_task_await_finish(ptr {handle_value})"
                ));
                self.cleanup_end(&mark);
                let _ = span;
                self.line(format!("  br label %bb{}", target.0));
            }
        }
    }

    fn spawn(
        &mut self,
        function: &str,
        args: &[Operand],
        destination: &Place,
        span: Span,
        lazy: bool,
    ) {
        let Some(callee) = self.mir.functions.iter().find(|b| b.name == function) else {
            self.unsupported(
                &format!("spawn of unknown task function `{function}`"),
                span,
            );
            return;
        };
        let (offsets, result_offset, total) = self.task_args_layout(callee);
        let ret_ty = callee.ret_ty.clone();
        let args_ptr = self.fresh();
        self.line(format!(
            "  {args_ptr} = call ptr @nexa_alloc(i64 {})",
            total.max(8)
        ));
        let param_tys: Vec<Ty> = callee
            .params
            .iter()
            .map(|param| callee.local_ty(*param).clone())
            .collect();
        // Zero every parameter slot, then register the block on the
        // cleanup stack while arguments are evaluated: a panic or
        // cancellation mid-spawn drops the arguments stored so far
        // (pending slots are zero) and frees the block. Once the
        // task is spawned it owns the block — its parameter locals
        // are registered in the task frame — so unregister here or
        // the arguments would be dropped twice.
        for (index, param_ty) in param_tys.iter().enumerate() {
            let ty = self.storage_ty(param_ty);
            let addr = self.byte_offset(&args_ptr, offsets.get(index).copied().unwrap_or(0));
            self.line(format!("  store {ty} zeroinitializer, ptr {addr}"));
        }
        let mark = self.cleanup_begin();
        let glue_params: Vec<(usize, Ty)> = param_tys
            .iter()
            .enumerate()
            .map(|(index, ty)| (offsets.get(index).copied().unwrap_or(0), ty.clone()))
            .collect();
        let args_glue = self.task_args_glue_name(function, glue_params);
        self.cleanup_push(&args_glue, &args_ptr);
        for (index, arg) in args.iter().enumerate() {
            let param_ty = param_tys.get(index);
            let value = self.operand_as(arg, param_ty);
            let ty = self.llvm_ty(param_ty.unwrap_or_else(|| arg.ty()));
            if ty == "void" {
                continue;
            }
            let addr = self.byte_offset(&args_ptr, offsets.get(index).copied().unwrap_or(0));
            self.line(format!("  store {ty} {value}, ptr {addr}"));
        }
        let glue = self
            .glue_name(&ret_ty, true)
            .map_or_else(|| "null".to_owned(), |g| format!("@{g}"));
        if lazy {
            // Lazy future: capture everything needed to start the
            // task later in a heap header and return it without
            // spawning. The body has not run; dropping the header
            // drops the captured arguments (args glue) and frees
            // both allocations. Header layout (40 bytes):
            // trampoline, args block, result glue, result offset,
            // args drop glue.
            let header = self.fresh();
            self.line(format!("  {header} = call ptr @nexa_alloc(i64 40)"));
            self.line(format!(
                "  store ptr @nexa_tramp_{}, ptr {header}",
                sanitize(function)
            ));
            let args_slot = self.byte_offset(&header, 8);
            self.line(format!("  store ptr {args_ptr}, ptr {args_slot}"));
            let glue_slot = self.byte_offset(&header, 16);
            self.line(format!("  store ptr {glue}, ptr {glue_slot}"));
            let offset_slot = self.byte_offset(&header, 24);
            self.line(format!("  store i64 {result_offset}, ptr {offset_slot}"));
            let drop_slot = self.byte_offset(&header, 32);
            self.line(format!("  store ptr @{args_glue}, ptr {drop_slot}"));
            self.cleanup_end(&mark);
            self.store_place(destination, &header);
            return;
        }
        let handle = self.fresh();
        self.line(format!(
            "  {handle} = call ptr @nexa_task_spawn(ptr @nexa_tramp_{}, ptr {args_ptr}, ptr {glue}, i64 {result_offset})",
            sanitize(function)
        ));
        self.cleanup_end(&mark);
        self.store_place(destination, &handle);
    }

    /// Start a lazy future: read its header, spawn the task, free
    /// the header, and return the task handle SSA value.
    fn start_future(&mut self, header: &str) -> String {
        let trampoline = self.fresh();
        self.line(format!("  {trampoline} = load ptr, ptr {header}"));
        let args_addr = self.byte_offset(header, 8);
        let args = self.fresh();
        self.line(format!("  {args} = load ptr, ptr {args_addr}"));
        let glue_addr = self.byte_offset(header, 16);
        let glue = self.fresh();
        self.line(format!("  {glue} = load ptr, ptr {glue_addr}"));
        let offset_addr = self.byte_offset(header, 24);
        let offset = self.fresh();
        self.line(format!("  {offset} = load i64, ptr {offset_addr}"));
        let handle = self.fresh();
        self.line(format!(
            "  {handle} = call ptr @nexa_task_spawn(ptr {trampoline}, ptr {args}, ptr {glue}, i64 {offset})"
        ));
        self.line(format!("  call void @nexa_free_owned(ptr {header})"));
        handle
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
        // A moved receiver is protected across the blocking recv.
        // The receive slot is deliberately not registered: it is
        // uninitialized until the runtime copies a value in, and on
        // cancellation no value was copied, so there is nothing to
        // drop (registering it would drop garbage).
        let mark = self.cleanup_begin();
        let channel = self.receiver_ptr(receiver);
        let receiver_ty = receiver.ty().clone();
        self.cleanup_protect_operand(receiver, &receiver_ty, &channel);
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
        self.cleanup_end(&mark);
    }

    /// `try_recv` / `recv_timeout`: destination is `Option<elem>`;
    /// the runtime copies a received value into a slot and reports
    /// whether one arrived, and the `Some`/`None` aggregate is built
    /// on each branch.
    fn channel_recv_option(
        &mut self,
        receiver: &Operand,
        timeout: Option<&Operand>,
        destination: &Place,
    ) {
        // Moved receiver protected across the (possibly blocking)
        // receive; receive slot unregistered, as in channel_recv.
        let mark = self.cleanup_begin();
        let channel = self.receiver_ptr(receiver);
        let receiver_ty = receiver.ty().clone();
        self.cleanup_protect_operand(receiver, &receiver_ty, &channel);
        let element = match &destination.ty {
            Ty::Named { args, .. } => args.first().cloned().unwrap_or(Ty::Unknown),
            _ => Ty::Unknown,
        };
        let elem_ty = self.llvm_ty(&element);
        let align = self.layout(&element).map_or(8, |(_, a)| a);
        let slot = self.fresh();
        self.line(format!("  {slot} = alloca {elem_ty}, align {align}"));
        let ok = self.fresh();
        match timeout {
            Some(ms_arg) => {
                let value = self.operand(ms_arg);
                let ms = self.cast_int(&value, ms_arg.ty(), 64);
                self.line(format!(
                    "  {ok} = call i32 @nexa_channel_recv_timeout(ptr {channel}, ptr {slot}, i64 {ms})"
                ));
            }
            None => {
                self.line(format!(
                    "  {ok} = call i32 @nexa_channel_try_recv(ptr {channel}, ptr {slot})"
                ));
            }
        }
        let cmp = self.fresh();
        self.line(format!("  {cmp} = icmp ne i32 {ok}, 0"));
        let id = self.tmp;
        self.tmp += 1;
        self.line(format!(
            "  br i1 {cmp}, label %recv_some{id}, label %recv_none{id}"
        ));
        self.line(format!("recv_some{id}:"));
        let loaded = if element == Ty::Unit {
            "0".to_owned()
        } else {
            let loaded = self.fresh();
            self.line(format!("  {loaded} = load {elem_ty}, ptr {slot}"));
            loaded
        };
        let some = self.build_enum(&destination.ty, "0", 0, &[(element, loaded)]);
        self.store_place(destination, &some);
        self.line(format!("  br label %recv_done{id}"));
        self.line(format!("recv_none{id}:"));
        let none = self.build_enum(&destination.ty, "1", 1, &[]);
        self.store_place(destination, &none);
        self.line(format!("  br label %recv_done{id}"));
        self.line(format!("recv_done{id}:"));
        self.cleanup_end(&mark);
    }

    /// `await_timeout`: the receiver operand is the owned handle.
    /// The runtime returns the result pointer, or null on timeout
    /// after cancelling the task and releasing the handle.
    fn task_await_timeout(&mut self, args: &[Operand], destination: &Place) {
        let (Some(handle_arg), Some(ms_arg)) = (args.first(), args.get(1)) else {
            return;
        };
        // Moved handle protected across the wait (own cancellation
        // checkpoint); on timeout the runtime has already released
        // it and on success await_finish frees it, so the protection
        // is only unregistered at the join point, never dropped.
        let mark = self.cleanup_begin();
        let handle = self.operand(handle_arg);
        let handle_ty = handle_arg.ty().clone();
        self.cleanup_protect_operand(handle_arg, &handle_ty, &handle);
        let value = self.operand(ms_arg);
        let ms = self.cast_int(&value, ms_arg.ty(), 64);
        let result_ptr = self.fresh();
        self.line(format!(
            "  {result_ptr} = call ptr @nexa_task_await_timeout(ptr {handle}, i64 {ms})"
        ));
        let element = match &destination.ty {
            Ty::Named { args, .. } => args.first().cloned().unwrap_or(Ty::Unknown),
            _ => Ty::Unknown,
        };
        let cmp = self.fresh();
        self.line(format!("  {cmp} = icmp ne ptr {result_ptr}, null"));
        let id = self.tmp;
        self.tmp += 1;
        self.line(format!(
            "  br i1 {cmp}, label %await_some{id}, label %await_none{id}"
        ));
        self.line(format!("await_some{id}:"));
        let loaded = if element == Ty::Unit {
            "0".to_owned()
        } else {
            let ty = self.llvm_ty(&element);
            let loaded = self.fresh();
            self.line(format!("  {loaded} = load {ty}, ptr {result_ptr}"));
            loaded
        };
        let some = self.build_enum(&destination.ty, "0", 0, &[(element, loaded)]);
        self.store_place(destination, &some);
        self.line(format!("  call void @nexa_task_await_finish(ptr {handle})"));
        self.line(format!("  br label %await_done{id}"));
        self.line(format!("await_none{id}:"));
        let none = self.build_enum(&destination.ty, "1", 1, &[]);
        self.store_place(destination, &none);
        self.line(format!("  br label %await_done{id}"));
        self.line(format!("await_done{id}:"));
        self.cleanup_end(&mark);
    }

    #[allow(clippy::too_many_lines)]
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
                    let mark = self.cleanup_begin();
                    let channel = self.receiver_ptr(receiver);
                    let receiver_ty = receiver.ty().clone();
                    self.cleanup_protect_operand(receiver, &receiver_ty, &channel);
                    let element = match receiver.ty() {
                        Ty::Reference { inner, .. } => match &**inner {
                            Ty::Named { args, .. } => args.first().cloned(),
                            _ => None,
                        },
                        Ty::Named { args, .. } => args.first().cloned(),
                        _ => None,
                    };
                    let value = self.operand_as(value_arg, element.as_ref());
                    let value_ty = element.clone().unwrap_or_else(|| value_arg.ty().clone());
                    // The send slot value is protected while send
                    // blocks: cancellation before it is queued drops
                    // it here; once send returns, the queue owns the
                    // copy (or the closed branch below drops it), so
                    // unregister before that branch.
                    self.cleanup_protect_operand(value_arg, &value_ty, &value);
                    let slot = self.spill(&value_ty, &value);
                    let sent = self.fresh();
                    self.line(format!(
                        "  {sent} = call i32 @nexa_channel_send(ptr {channel}, ptr {slot})"
                    ));
                    self.cleanup_end(&mark);
                    if self.needs_drop(&value_ty) {
                        // Closed channel: the value was not queued, so
                        // ownership stays here and it is dropped.
                        let cmp = self.fresh();
                        self.line(format!("  {cmp} = icmp eq i32 {sent}, 0"));
                        let id = self.tmp;
                        self.tmp += 1;
                        self.line(format!(
                            "  br i1 {cmp}, label %send_drop{id}, label %send_done{id}"
                        ));
                        self.line(format!("send_drop{id}:"));
                        self.drop_value_at(&slot, &value_ty, true);
                        self.line(format!("  br label %send_done{id}"));
                        self.line(format!("send_done{id}:"));
                    }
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
            "channel_try_recv" => {
                if let Some(receiver) = args.first() {
                    self.channel_recv_option(receiver, None, destination);
                }
            }
            "channel_recv_timeout" => {
                if let Some(receiver) = args.first() {
                    self.channel_recv_option(receiver, args.get(1), destination);
                }
            }
            "task_await_timeout" => {
                self.task_await_timeout(args, destination);
            }
            "future_spawn" => {
                if let Some(future_arg) = args.first() {
                    let header = self.operand(future_arg);
                    let handle = self.start_future(&header);
                    self.store_place(destination, &handle);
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
    /// type, crosses the C ABI, closure environment to prepend).
    fn resolve_callee(&mut self, func: &Operand, span: Span) -> Option<ResolvedCallee> {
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
                        None,
                        None,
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
                        None,
                        None,
                    )
                } else {
                    self.unsupported(&format!("call to unresolved function `{name}`"), span);
                    return None;
                }
            }
            other => {
                let value = self.operand(other);
                // A moved closure's environment is only borrowed by
                // the callee; the caller protects it across the call
                // so an unwind inside the callee drops it once.
                let moved_closure =
                    if matches!(other, Operand::Move(_)) && self.needs_drop(other.ty()) {
                        Some((other.ty().clone(), value.clone()))
                    } else {
                        None
                    };
                match other.ty() {
                    Ty::FnPointer {
                        extern_c: false,
                        params,
                        ret,
                    } => {
                        let code = self.fresh();
                        self.line(format!("  {code} = extractvalue {{ ptr, ptr }} {value}, 0"));
                        let env = self.fresh();
                        self.line(format!("  {env} = extractvalue {{ ptr, ptr }} {value}, 1"));
                        (
                            code,
                            params.clone(),
                            (**ret).clone(),
                            false,
                            Some(env),
                            moved_closure,
                        )
                    }
                    Ty::FnPointer {
                        extern_c,
                        params,
                        ret,
                    } => (
                        value,
                        params.clone(),
                        (**ret).clone(),
                        *extern_c,
                        None,
                        moved_closure,
                    ),
                    Ty::Fn { params, ret, .. } => {
                        (value, params.clone(), (**ret).clone(), false, None, None)
                    }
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
    /// returns the sret slot when the return type needs one and the
    /// cleanup mark protecting moved arguments. The caller must
    /// unregister that mark immediately before the call instruction:
    /// from then on the callee's parameter locals own the arguments
    /// (or the C callee does), and keeping the caller's registration
    /// across the call would drop them twice on unwind.
    fn call_args(
        &mut self,
        args: &[Operand],
        sig_params: &[Ty],
        sig_ret: &Ty,
        c_abi: bool,
        closure_env: Option<&str>,
    ) -> (Vec<String>, Option<String>, String) {
        let mark = self.cleanup_begin();
        let mut arg_text = Vec::new();
        if let Some(env) = closure_env {
            arg_text.push(format!("ptr {env}"));
        }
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
            let param_ty = sig_params.get(index).unwrap_or_else(|| arg.ty()).clone();
            let value = self.operand_as(arg, Some(&param_ty));
            // Moved arguments are protected while later arguments
            // are evaluated (bounds-checked indexes can panic).
            self.cleanup_protect_operand(arg, &param_ty, &value);
            if param_ty == Ty::Unit {
                continue;
            }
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
        (arg_text, sret_slot, mark)
    }

    #[allow(clippy::too_many_lines)]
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
                name if nexa_semantic::intrinsics::generic_vec_op(name).is_some() => {
                    self.generic_vec_call(name, args, destination, span);
                    return;
                }
                name if nexa_semantic::intrinsics::lookup(name).is_some() => {
                    self.intrinsic_call(name, args, destination, span);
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
        let closure_mark = self.cleanup_begin();
        let Some((callee, sig_params, sig_ret, c_abi, closure_env, moved_closure)) =
            self.resolve_callee(func, span)
        else {
            self.cleanup_end(&closure_mark);
            return;
        };
        // A moved closure is consumed by the call: protected across
        // it for unwind, dropped after it returns normally.
        let moved_closure_slot = moved_closure.as_ref().map(|(closure_ty, closure_value)| {
            let slot = self.spill(closure_ty, closure_value);
            self.cleanup_protect_at(closure_ty, &slot);
            (closure_ty.clone(), slot)
        });
        let (arg_text, sret_slot, args_mark) =
            self.call_args(args, &sig_params, &sig_ret, c_abi, closure_env.as_deref());
        // Ownership of moved arguments transfers to the callee at
        // the call; see call_args.
        self.cleanup_end(&args_mark);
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
        self.cleanup_end(&closure_mark);
        if let Some((closure_ty, slot)) = &moved_closure_slot {
            self.drop_value_at(slot, closure_ty, true);
        }
    }

    /// Generic `Vector<T>` intrinsic (`__nexa_vec_len` etc.): the
    /// element type comes from the borrowed vector argument.
    fn generic_vec_call(&mut self, name: &str, args: &[Operand], destination: &Place, span: Span) {
        use nexa_semantic::intrinsics::GenericVecOp;
        let Some(op) = nexa_semantic::intrinsics::generic_vec_op(name) else {
            self.unsupported(&format!("intrinsic `{name}`"), span);
            return;
        };
        let element = match args.first().map(Operand::ty) {
            Some(Ty::Reference { inner, .. }) => match &**inner {
                Ty::Named { args, .. } => args.first().cloned().unwrap_or(Ty::Unknown),
                _ => Ty::Unknown,
            },
            _ => Ty::Unknown,
        };
        let elem_size = self.elem_storage_size(&element, span);
        let Some(vector_arg) = args.first() else {
            self.unsupported(&format!("intrinsic `{name}` without arguments"), span);
            return;
        };
        let vector = self.intrinsic_ptr_arg(vector_arg);
        match op {
            GenericVecOp::Len => {
                let out = self.fresh();
                self.line(format!("  {out} = call i64 @nexa_vec_len(ptr {vector})"));
                self.store_place(destination, &out);
            }
            GenericVecOp::Push => {
                if let Some(value_arg) = args.get(1) {
                    let value = self.operand_as(value_arg, Some(&element));
                    let slot = self.spill(&element, &value);
                    self.line(format!(
                        "  call void @nexa_vec_push_bytes(ptr {vector}, i64 {elem_size}, ptr {slot})"
                    ));
                }
            }
            GenericVecOp::Pop => {
                let slot = self.fresh();
                let storage = self.storage_ty(&element);
                let align = self.layout(&element).map_or(8, |(_, a)| a);
                self.line(format!("  {slot} = alloca {storage}, align {align}"));
                self.line(format!(
                    "  call void @nexa_vec_pop_bytes(ptr {vector}, i64 {elem_size}, ptr {slot})"
                ));
                if destination.ty != Ty::Unit {
                    let llvm = self.llvm_ty(&destination.ty);
                    let loaded = self.fresh();
                    self.line(format!("  {loaded} = load {llvm}, ptr {slot}, align 1"));
                    self.store_place(destination, &loaded);
                }
            }
            GenericVecOp::Set => {
                if let (Some(index_arg), Some(value_arg)) = (args.get(1), args.get(2)) {
                    let index = self.intrinsic_i64_arg(index_arg);
                    // Protected across the set: its bounds check can
                    // panic before the value enters the vector.
                    let mark = self.cleanup_begin();
                    let value = self.operand_as(value_arg, Some(&element));
                    self.cleanup_protect_operand(value_arg, &element, &value);
                    let slot = self.spill(&element, &value);
                    let glue = self
                        .glue_name(&element, true)
                        .map_or_else(|| "null".to_owned(), |g| format!("@{g}"));
                    self.line(format!(
                        "  call void @nexa_vec_set_bytes(ptr {vector}, i64 {elem_size}, i64 {index}, ptr {slot}, ptr {glue})"
                    ));
                    self.cleanup_end(&mark);
                }
            }
            GenericVecOp::Swap => {
                if let (Some(i_arg), Some(j_arg)) = (args.get(1), args.get(2)) {
                    let i = self.intrinsic_i64_arg(i_arg);
                    let j = self.intrinsic_i64_arg(j_arg);
                    self.line(format!(
                        "  call void @nexa_vec_swap(ptr {vector}, i64 {elem_size}, i64 {i}, i64 {j})"
                    ));
                }
            }
        }
    }

    /// Pointer argument for an intrinsic: `&String`/`&Vector` arguments
    /// arrive as a pointer to the slot, so load through it; owned
    /// `String`/`Vector` arguments are already pointers.
    fn intrinsic_ptr_arg(&mut self, arg: &Operand) -> String {
        let value = self.operand(arg);
        if matches!(arg.ty(), Ty::Reference { .. }) {
            let loaded = self.fresh();
            self.line(format!("  {loaded} = load ptr, ptr {value}"));
            loaded
        } else {
            value
        }
    }

    fn intrinsic_i64_arg(&mut self, arg: &Operand) -> String {
        let value = self.operand(arg);
        self.cast_int(&value, arg.ty(), 64)
    }

    fn store_bool_i32(&mut self, destination: &Place, value: &str) {
        let byte = self.fresh();
        self.line(format!("  {byte} = trunc i32 {value} to i8"));
        self.store_place(destination, &byte);
    }

    /// Error-string slot for fallible runtime calls: returns the slot
    /// pointer; the runtime stores a heap error string there on failure.
    fn error_slot(&mut self) -> String {
        let slot = self.fresh();
        self.line(format!("  {slot} = alloca ptr, align 8"));
        self.line(format!("  store ptr null, ptr {slot}"));
        slot
    }

    fn load_error(&mut self, slot: &str) -> String {
        let error = self.fresh();
        self.line(format!("  {error} = load ptr, ptr {slot}"));
        error
    }

    /// Build a `Result` value from a success flag: tag 0 with the
    /// payload, or tag 1 with the error string. `payload` is laid out
    /// as the wider of the two variants (see `build_enum`).
    fn build_result(
        &mut self,
        destination: &Place,
        ok_cmp: &str,
        payload_ty: &Ty,
        payload: &str,
        error: &str,
        variant: usize,
    ) {
        let tag = self.fresh();
        self.line(format!("  {tag} = select i1 {ok_cmp}, i64 0, i64 1"));
        // Payload slot holds either the Ok payload or the error
        // pointer, both as i64 bits.
        let payload_bits = if *payload_ty == Ty::Str {
            let bits = self.fresh();
            self.line(format!("  {bits} = ptrtoint ptr {payload} to i64"));
            bits
        } else if *payload_ty == Ty::Unit {
            "0".to_owned()
        } else {
            payload.to_owned()
        };
        let error_bits = self.fresh();
        self.line(format!("  {error_bits} = ptrtoint ptr {error} to i64"));
        let selected = self.fresh();
        self.line(format!(
            "  {selected} = select i1 {ok_cmp}, i64 {payload_bits}, i64 {error_bits}"
        ));
        let value = self.build_enum(
            &destination.ty.clone(),
            &tag,
            variant,
            &[(Ty::Int(nexa_semantic::IntTy::I64), selected)],
        );
        self.store_place(destination, &value);
    }

    #[allow(clippy::too_many_lines)]
    fn intrinsic_call(&mut self, name: &str, args: &[Operand], destination: &Place, span: Span) {
        let ptr_arg = |emitter: &mut Self, index: usize| -> String {
            args.get(index)
                .map_or_else(|| "null".to_owned(), |arg| emitter.intrinsic_ptr_arg(arg))
        };
        let i64_arg = |emitter: &mut Self, index: usize| -> String {
            args.get(index)
                .map_or_else(|| "0".to_owned(), |arg| emitter.intrinsic_i64_arg(arg))
        };
        match name {
            "__nexa_sleep_ms" => self.runtime_builtin("sleep_ms", args, destination, span),
            "__nexa_yield_now" => self.runtime_builtin("yield_now", args, destination, span),
            "__nexa_panic_str" => {
                let message = ptr_arg(self, 0);
                self.line(format!("  call void @nexa_panic(ptr {message})"));
                self.line("  unreachable".to_owned());
                self.diverged = true;
            }
            // ptr -> ptr
            "__nexa_str_trim" | "__nexa_str_upper" | "__nexa_str_lower" | "__nexa_vec_get_str"
            | "__nexa_vec_pop_str" => {
                let runtime = match name {
                    "__nexa_str_trim" => "nexa_str_trim",
                    "__nexa_str_upper" => "nexa_str_upper",
                    "__nexa_str_lower" => "nexa_str_lower",
                    "__nexa_vec_get_str" => "nexa_vec_get_str",
                    _ => "nexa_vec_pop_str",
                };
                let first = ptr_arg(self, 0);
                let call = if name == "__nexa_vec_get_str" {
                    let index = i64_arg(self, 1);
                    format!("call ptr @{runtime}(ptr {first}, i64 {index})")
                } else {
                    format!("call ptr @{runtime}(ptr {first})")
                };
                let out = self.fresh();
                self.line(format!("  {out} = {call}"));
                self.store_place(destination, &out);
            }
            "__nexa_str_concat" | "__nexa_str_split" => {
                let runtime = if name == "__nexa_str_concat" {
                    "nexa_str_concat"
                } else {
                    "nexa_str_split"
                };
                let left = ptr_arg(self, 0);
                let right = ptr_arg(self, 1);
                let out = self.fresh();
                self.line(format!(
                    "  {out} = call ptr @{runtime}(ptr {left}, ptr {right})"
                ));
                self.store_place(destination, &out);
            }
            "__nexa_str_substr" => {
                let text = ptr_arg(self, 0);
                let start = i64_arg(self, 1);
                let len = i64_arg(self, 2);
                let out = self.fresh();
                self.line(format!(
                    "  {out} = call ptr @nexa_str_substr(ptr {text}, i64 {start}, i64 {len})"
                ));
                self.store_place(destination, &out);
            }
            "__nexa_int_to_string" | "__nexa_arg" => {
                let runtime = if name == "__nexa_arg" {
                    "nexa_arg"
                } else {
                    "nexa_int_to_string"
                };
                let value = i64_arg(self, 0);
                let out = self.fresh();
                self.line(format!("  {out} = call ptr @{runtime}(i64 {value})"));
                self.store_place(destination, &out);
            }
            "__nexa_bool_to_string" => {
                let value = args
                    .first()
                    .map_or_else(|| "0".to_owned(), |arg| self.operand(arg));
                let wide = self.fresh();
                self.line(format!("  {wide} = zext i8 {value} to i32"));
                let out = self.fresh();
                self.line(format!(
                    "  {out} = call ptr @nexa_bool_to_string(i32 {wide})"
                ));
                self.store_place(destination, &out);
            }
            "__nexa_char_to_string" => {
                let value = args
                    .first()
                    .map_or_else(|| "0".to_owned(), |arg| self.operand(arg));
                let out = self.fresh();
                self.line(format!(
                    "  {out} = call ptr @nexa_char_to_string(i32 {value})"
                ));
                self.store_place(destination, &out);
            }
            "__nexa_uint_to_string" => {
                let value = i64_arg(self, 0);
                let out = self.fresh();
                self.line(format!(
                    "  {out} = call ptr @nexa_uint_to_string(i64 {value})"
                ));
                self.store_place(destination, &out);
            }
            "__nexa_float_to_string" => {
                let value = args
                    .first()
                    .map_or_else(|| "0.0".to_owned(), |arg| self.operand(arg));
                let out = self.fresh();
                self.line(format!(
                    "  {out} = call ptr @nexa_float_to_string(double {value})"
                ));
                self.store_place(destination, &out);
            }
            "__nexa_read_line" => {
                let out = self.fresh();
                self.line(format!("  {out} = call ptr @nexa_read_line()"));
                self.store_place(destination, &out);
            }
            "__nexa_vec_new_i64" | "__nexa_vec_new_str" => {
                let out = self.fresh();
                self.line(format!("  {out} = call ptr @nexa_vec_new()"));
                self.store_place(destination, &out);
            }
            // ptr,ptr -> i32 bool
            "__nexa_str_eq"
            | "__nexa_str_contains"
            | "__nexa_str_starts_with"
            | "__nexa_str_ends_with" => {
                let runtime = match name {
                    "__nexa_str_eq" => "nexa_str_eq",
                    "__nexa_str_contains" => "nexa_str_contains",
                    "__nexa_str_starts_with" => "nexa_str_starts_with",
                    _ => "nexa_str_ends_with",
                };
                let left = ptr_arg(self, 0);
                let right = ptr_arg(self, 1);
                let out = self.fresh();
                self.line(format!(
                    "  {out} = call i32 @{runtime}(ptr {left}, ptr {right})"
                ));
                self.store_bool_i32(destination, &out);
            }
            "__nexa_fs_exists" => {
                let path = ptr_arg(self, 0);
                let out = self.fresh();
                self.line(format!("  {out} = call i32 @nexa_fs_exists(ptr {path})"));
                self.store_bool_i32(destination, &out);
            }
            "__nexa_tcp_close"
            | "__nexa_udp_close"
            | "__nexa_ws_register"
            | "__nexa_ws_unregister"
            | "__nexa_db_close"
            | "__nexa_process_kill" => {
                let runtime = match name {
                    "__nexa_udp_close" => "nexa_udp_close",
                    "__nexa_ws_register" => "nexa_ws_register",
                    "__nexa_ws_unregister" => "nexa_ws_unregister",
                    "__nexa_db_close" => "nexa_db_close",
                    "__nexa_process_kill" => "nexa_process_kill",
                    _ => "nexa_tcp_close",
                };
                let handle = i64_arg(self, 0);
                let out = self.fresh();
                self.line(format!("  {out} = call i32 @{runtime}(i64 {handle})"));
                self.store_bool_i32(destination, &out);
            }
            // -> i64
            "__nexa_str_len" | "__nexa_vec_len_i64" | "__nexa_vec_len_str"
            | "__nexa_vec_pop_i64" => {
                let runtime = match name {
                    "__nexa_str_len" => "nexa_str_len",
                    "__nexa_vec_pop_i64" => "nexa_vec_pop_i64",
                    _ => "nexa_vec_len",
                };
                let first = ptr_arg(self, 0);
                let out = self.fresh();
                self.line(format!("  {out} = call i64 @{runtime}(ptr {first})"));
                self.store_place(destination, &out);
            }
            "__nexa_str_char_at" | "__nexa_vec_get_i64" => {
                let runtime = if name == "__nexa_str_char_at" {
                    "nexa_str_char_at"
                } else {
                    "nexa_vec_get_i64"
                };
                let first = ptr_arg(self, 0);
                let index = i64_arg(self, 1);
                let out = self.fresh();
                self.line(format!(
                    "  {out} = call i64 @{runtime}(ptr {first}, i64 {index})"
                ));
                self.store_place(destination, &out);
            }
            "__nexa_arg_count" | "__nexa_now_ms" => {
                let runtime = if name == "__nexa_arg_count" {
                    "nexa_arg_count"
                } else {
                    "nexa_now_ms"
                };
                let out = self.fresh();
                self.line(format!("  {out} = call i64 @{runtime}()"));
                self.store_place(destination, &out);
            }
            "__nexa_shared_i64_new" | "__nexa_shared_i64_get" => {
                let runtime = if name == "__nexa_shared_i64_new" {
                    "nexa_shared_i64_new"
                } else {
                    "nexa_shared_i64_get"
                };
                let value = i64_arg(self, 0);
                let out = self.fresh();
                self.line(format!("  {out} = call i64 @{runtime}(i64 {value})"));
                self.store_place(destination, &out);
            }
            "__nexa_shared_i64_add" => {
                let handle = i64_arg(self, 0);
                let delta = i64_arg(self, 1);
                let out = self.fresh();
                self.line(format!(
                    "  {out} = call i64 @nexa_shared_i64_add(i64 {handle}, i64 {delta})"
                ));
                self.store_place(destination, &out);
            }
            "__nexa_ws_broadcast" => {
                let text = ptr_arg(self, 0);
                let out = self.fresh();
                self.line(format!("  {out} = call i64 @nexa_ws_broadcast(ptr {text})"));
                self.store_place(destination, &out);
            }
            "__nexa_tcp_local_port" | "__nexa_udp_local_port" => {
                let runtime = if name == "__nexa_udp_local_port" {
                    "nexa_udp_local_port"
                } else {
                    "nexa_tcp_local_port"
                };
                let handle = i64_arg(self, 0);
                let out = self.fresh();
                self.line(format!("  {out} = call i64 @{runtime}(i64 {handle})"));
                self.store_place(destination, &out);
            }
            // void
            "__nexa_vec_push_i64" | "__nexa_vec_set_i64" => {
                let vector = ptr_arg(self, 0);
                if name == "__nexa_vec_push_i64" {
                    let value = i64_arg(self, 1);
                    self.line(format!(
                        "  call void @nexa_vec_push_i64(ptr {vector}, i64 {value})"
                    ));
                } else {
                    let index = i64_arg(self, 1);
                    let value = i64_arg(self, 2);
                    self.line(format!(
                        "  call void @nexa_vec_set_i64(ptr {vector}, i64 {index}, i64 {value})"
                    ));
                }
            }
            "__nexa_vec_push_str" | "__nexa_vec_set_str" => {
                let vector = ptr_arg(self, 0);
                if name == "__nexa_vec_push_str" {
                    let value = ptr_arg(self, 1);
                    self.line(format!(
                        "  call void @nexa_vec_push_str(ptr {vector}, ptr {value})"
                    ));
                } else {
                    let index = i64_arg(self, 1);
                    let value = ptr_arg(self, 2);
                    self.line(format!(
                        "  call void @nexa_vec_set_str(ptr {vector}, i64 {index}, ptr {value})"
                    ));
                }
            }
            "__nexa_vec_sort_i64" => {
                let vector = ptr_arg(self, 0);
                self.line(format!("  call void @nexa_vec_sort_i64(ptr {vector})"));
            }
            "__nexa_print_str" | "__nexa_eprint_str" => {
                let runtime = if name == "__nexa_print_str" {
                    "nexa_print_str"
                } else {
                    "nexa_eprint_str"
                };
                let text = ptr_arg(self, 0);
                self.line(format!("  call void @{runtime}(ptr {text})"));
            }
            // math
            "__nexa_math_sqrt" | "__nexa_math_floor" | "__nexa_math_ceil" => {
                let runtime = match name {
                    "__nexa_math_sqrt" => "nexa_math_sqrt",
                    "__nexa_math_floor" => "nexa_math_floor",
                    _ => "nexa_math_ceil",
                };
                let value = args
                    .first()
                    .map_or_else(|| "0.0".to_owned(), |arg| self.operand(arg));
                let out = self.fresh();
                self.line(format!("  {out} = call double @{runtime}(double {value})"));
                self.store_place(destination, &out);
            }
            "__nexa_math_pow" => {
                let base = args
                    .first()
                    .map_or_else(|| "0.0".to_owned(), |arg| self.operand(arg));
                let exponent = args
                    .get(1)
                    .map_or_else(|| "0.0".to_owned(), |arg| self.operand(arg));
                let out = self.fresh();
                self.line(format!(
                    "  {out} = call double @nexa_math_pow(double {base}, double {exponent})"
                ));
                self.store_place(destination, &out);
            }
            // Option<i64>
            "__nexa_str_parse_int" => {
                let text = ptr_arg(self, 0);
                let slot = self.fresh();
                self.line(format!("  {slot} = alloca i64, align 8"));
                self.line(format!("  store i64 0, ptr {slot}"));
                let ok = self.fresh();
                self.line(format!(
                    "  {ok} = call i32 @nexa_str_parse_int(ptr {text}, ptr {slot})"
                ));
                let payload = self.fresh();
                self.line(format!("  {payload} = load i64, ptr {slot}"));
                let cmp = self.fresh();
                self.line(format!("  {cmp} = icmp ne i32 {ok}, 0"));
                let tag = self.fresh();
                self.line(format!("  {tag} = select i1 {cmp}, i64 0, i64 1"));
                let value = self.build_enum(
                    &destination.ty.clone(),
                    &tag,
                    0,
                    &[(Ty::Int(nexa_semantic::IntTy::I64), payload)],
                );
                self.store_place(destination, &value);
            }
            // Option<f64>
            "__nexa_str_parse_float" => {
                let text = ptr_arg(self, 0);
                let slot = self.fresh();
                self.line(format!("  {slot} = alloca double, align 8"));
                self.line(format!("  store double 0.0, ptr {slot}"));
                let ok = self.fresh();
                self.line(format!(
                    "  {ok} = call i32 @nexa_str_parse_float(ptr {text}, ptr {slot})"
                ));
                let payload = self.fresh();
                self.line(format!("  {payload} = load double, ptr {slot}"));
                let cmp = self.fresh();
                self.line(format!("  {cmp} = icmp ne i32 {ok}, 0"));
                let tag = self.fresh();
                self.line(format!("  {tag} = select i1 {cmp}, i64 0, i64 1"));
                let value = self.build_enum(
                    &destination.ty.clone(),
                    &tag,
                    0,
                    &[(Ty::Float(nexa_semantic::FloatTy::F64), payload)],
                );
                self.store_place(destination, &value);
            }
            // Result<String, String>
            "__nexa_fs_read_file" => {
                let path = ptr_arg(self, 0);
                let slot = self.error_slot();
                let result = self.fresh();
                self.line(format!(
                    "  {result} = call ptr @nexa_fs_read_file(ptr {path}, ptr {slot})"
                ));
                let error = self.load_error(&slot);
                let cmp = self.fresh();
                self.line(format!("  {cmp} = icmp ne ptr {result}, null"));
                self.build_result(destination, &cmp, &Ty::Str, &result, &error, 0);
            }
            "__nexa_tcp_recv" => {
                let handle = i64_arg(self, 0);
                let max = i64_arg(self, 1);
                let slot = self.error_slot();
                let result = self.fresh();
                self.line(format!(
                    "  {result} = call ptr @nexa_tcp_recv(i64 {handle}, i64 {max}, ptr {slot})"
                ));
                let error = self.load_error(&slot);
                let cmp = self.fresh();
                self.line(format!("  {cmp} = icmp ne ptr {result}, null"));
                self.build_result(destination, &cmp, &Ty::Str, &result, &error, 0);
            }
            // Result<Vector<i64>, String> / Result<String, String> /
            // Result<Vector<String>, String>: the runtime returns a
            // heap pointer (vector or string) or null with the error
            // slot set, so all three share the fs_read_file shape.
            "__nexa_tcp_recv_bytes" => {
                let handle = i64_arg(self, 0);
                let max = i64_arg(self, 1);
                let slot = self.error_slot();
                let result = self.fresh();
                self.line(format!(
                    "  {result} = call ptr @nexa_tcp_recv_bytes(i64 {handle}, i64 {max}, ptr {slot})"
                ));
                let error = self.load_error(&slot);
                let cmp = self.fresh();
                self.line(format!("  {cmp} = icmp ne ptr {result}, null"));
                self.build_result(destination, &cmp, &Ty::Str, &result, &error, 0);
            }
            "__nexa_udp_recv_from" => {
                let handle = i64_arg(self, 0);
                let max = i64_arg(self, 1);
                let out = ptr_arg(self, 2);
                let slot = self.error_slot();
                let result = self.fresh();
                self.line(format!(
                    "  {result} = call ptr @nexa_udp_recv_from(i64 {handle}, i64 {max}, ptr {out}, ptr {slot})"
                ));
                let error = self.load_error(&slot);
                let cmp = self.fresh();
                self.line(format!("  {cmp} = icmp ne ptr {result}, null"));
                self.build_result(destination, &cmp, &Ty::Str, &result, &error, 0);
            }
            "__nexa_dns_lookup" => {
                let host = ptr_arg(self, 0);
                let slot = self.error_slot();
                let result = self.fresh();
                self.line(format!(
                    "  {result} = call ptr @nexa_dns_lookup(ptr {host}, ptr {slot})"
                ));
                let error = self.load_error(&slot);
                let cmp = self.fresh();
                self.line(format!("  {cmp} = icmp ne ptr {result}, null"));
                self.build_result(destination, &cmp, &Ty::Str, &result, &error, 0);
            }
            // Result<ptr, String> shapes appended for v1.0.0 stdlib
            // completion (byte/string vectors and strings share the
            // null-on-error pointer convention).
            "__nexa_fs_read_bytes" | "__nexa_env_get" | "__nexa_process_run" => {
                let runtime = match name {
                    "__nexa_fs_read_bytes" => "nexa_fs_read_bytes",
                    "__nexa_env_get" => "nexa_env_get",
                    _ => "nexa_process_run",
                };
                let first = ptr_arg(self, 0);
                let slot = self.error_slot();
                let result = self.fresh();
                self.line(format!(
                    "  {result} = call ptr @{runtime}(ptr {first}, ptr {slot})"
                ));
                let error = self.load_error(&slot);
                let cmp = self.fresh();
                self.line(format!("  {cmp} = icmp ne ptr {result}, null"));
                self.build_result(destination, &cmp, &Ty::Str, &result, &error, 0);
            }
            "__nexa_env_cwd" | "__nexa_env_home" => {
                let runtime = if name == "__nexa_env_home" {
                    "nexa_env_home"
                } else {
                    "nexa_env_cwd"
                };
                let slot = self.error_slot();
                let result = self.fresh();
                self.line(format!("  {result} = call ptr @{runtime}(ptr {slot})"));
                let error = self.load_error(&slot);
                let cmp = self.fresh();
                self.line(format!("  {cmp} = icmp ne ptr {result}, null"));
                self.build_result(destination, &cmp, &Ty::Str, &result, &error, 0);
            }
            "__nexa_db_query" => {
                let handle = i64_arg(self, 0);
                let sql = ptr_arg(self, 1);
                let params = ptr_arg(self, 2);
                let slot = self.error_slot();
                let result = self.fresh();
                self.line(format!(
                    "  {result} = call ptr @nexa_db_query(i64 {handle}, ptr {sql}, ptr {params}, ptr {slot})"
                ));
                let error = self.load_error(&slot);
                let cmp = self.fresh();
                self.line(format!("  {cmp} = icmp ne ptr {result}, null"));
                self.build_result(destination, &cmp, &Ty::Str, &result, &error, 0);
            }
            "__nexa_process_wait" => {
                let handle = i64_arg(self, 0);
                let slot = self.error_slot();
                let result = self.fresh();
                self.line(format!(
                    "  {result} = call ptr @nexa_process_wait(i64 {handle}, ptr {slot})"
                ));
                let error = self.load_error(&slot);
                let cmp = self.fresh();
                self.line(format!("  {cmp} = icmp ne ptr {result}, null"));
                self.build_result(destination, &cmp, &Ty::Str, &result, &error, 0);
            }
            "__nexa_env_os" | "__nexa_env_arch" => {
                let runtime = if name == "__nexa_env_arch" {
                    "nexa_env_arch"
                } else {
                    "nexa_env_os"
                };
                let out = self.fresh();
                self.line(format!("  {out} = call ptr @{runtime}()"));
                self.store_place(destination, &out);
            }
            "__nexa_env_set" => {
                let name_arg = ptr_arg(self, 0);
                let value = ptr_arg(self, 1);
                self.line(format!(
                    "  call void @nexa_env_set(ptr {name_arg}, ptr {value})"
                ));
            }
            "__nexa_env_remove" => {
                let name_arg = ptr_arg(self, 0);
                self.line(format!("  call void @nexa_env_remove(ptr {name_arg})"));
            }
            "__nexa_process_exit" => {
                let code = i64_arg(self, 0);
                self.line(format!("  call void @nexa_process_exit(i64 {code})"));
                self.line("  unreachable".to_owned());
                self.diverged = true;
            }
            // Result<Unit, String>
            "__nexa_fs_write_file" => {
                let path = ptr_arg(self, 0);
                let content = ptr_arg(self, 1);
                let slot = self.error_slot();
                let ok = self.fresh();
                self.line(format!(
                    "  {ok} = call i32 @nexa_fs_write_file(ptr {path}, ptr {content}, ptr {slot})"
                ));
                let error = self.load_error(&slot);
                let cmp = self.fresh();
                self.line(format!("  {cmp} = icmp ne i32 {ok}, 0"));
                self.build_result(destination, &cmp, &Ty::Unit, "0", &error, 1);
            }
            "__nexa_fs_write_bytes" => {
                let path = ptr_arg(self, 0);
                let bytes = ptr_arg(self, 1);
                let slot = self.error_slot();
                let ok = self.fresh();
                self.line(format!(
                    "  {ok} = call i32 @nexa_fs_write_bytes(ptr {path}, ptr {bytes}, ptr {slot})"
                ));
                let error = self.load_error(&slot);
                let cmp = self.fresh();
                self.line(format!("  {cmp} = icmp ne i32 {ok}, 0"));
                self.build_result(destination, &cmp, &Ty::Unit, "0", &error, 1);
            }
            "__nexa_fs_mkdir_all" | "__nexa_env_set_cwd" => {
                let runtime = if name == "__nexa_env_set_cwd" {
                    "nexa_env_set_cwd"
                } else {
                    "nexa_fs_mkdir_all"
                };
                let path = ptr_arg(self, 0);
                let slot = self.error_slot();
                let ok = self.fresh();
                self.line(format!(
                    "  {ok} = call i32 @{runtime}(ptr {path}, ptr {slot})"
                ));
                let error = self.load_error(&slot);
                let cmp = self.fresh();
                self.line(format!("  {cmp} = icmp ne i32 {ok}, 0"));
                self.build_result(destination, &cmp, &Ty::Unit, "0", &error, 1);
            }
            "__nexa_tcp_send" => {
                let handle = i64_arg(self, 0);
                let data = ptr_arg(self, 1);
                let slot = self.error_slot();
                let ok = self.fresh();
                self.line(format!(
                    "  {ok} = call i32 @nexa_tcp_send(i64 {handle}, ptr {data}, ptr {slot})"
                ));
                let error = self.load_error(&slot);
                let cmp = self.fresh();
                self.line(format!("  {cmp} = icmp ne i32 {ok}, 0"));
                self.build_result(destination, &cmp, &Ty::Unit, "0", &error, 1);
            }
            "__nexa_tcp_set_timeout" | "__nexa_udp_set_timeout" => {
                let runtime = if name == "__nexa_udp_set_timeout" {
                    "nexa_udp_set_timeout"
                } else {
                    "nexa_tcp_set_timeout"
                };
                let handle = i64_arg(self, 0);
                let millis = i64_arg(self, 1);
                let slot = self.error_slot();
                let ok = self.fresh();
                self.line(format!(
                    "  {ok} = call i32 @{runtime}(i64 {handle}, i64 {millis}, ptr {slot})"
                ));
                let error = self.load_error(&slot);
                let cmp = self.fresh();
                self.line(format!("  {cmp} = icmp ne i32 {ok}, 0"));
                self.build_result(destination, &cmp, &Ty::Unit, "0", &error, 1);
            }
            "__nexa_tcp_send_bytes" => {
                let handle = i64_arg(self, 0);
                let bytes = ptr_arg(self, 1);
                let slot = self.error_slot();
                let ok = self.fresh();
                self.line(format!(
                    "  {ok} = call i32 @nexa_tcp_send_bytes(i64 {handle}, ptr {bytes}, ptr {slot})"
                ));
                let error = self.load_error(&slot);
                let cmp = self.fresh();
                self.line(format!("  {cmp} = icmp ne i32 {ok}, 0"));
                self.build_result(destination, &cmp, &Ty::Unit, "0", &error, 1);
            }
            "__nexa_udp_send_to" => {
                let handle = i64_arg(self, 0);
                let host = ptr_arg(self, 1);
                let port = i64_arg(self, 2);
                let bytes = ptr_arg(self, 3);
                let slot = self.error_slot();
                let ok = self.fresh();
                self.line(format!(
                    "  {ok} = call i32 @nexa_udp_send_to(i64 {handle}, ptr {host}, i64 {port}, ptr {bytes}, ptr {slot})"
                ));
                let error = self.load_error(&slot);
                let cmp = self.fresh();
                self.line(format!("  {cmp} = icmp ne i32 {ok}, 0"));
                self.build_result(destination, &cmp, &Ty::Unit, "0", &error, 1);
            }
            "__nexa_ws_send_frame" => {
                let handle = i64_arg(self, 0);
                let opcode = i64_arg(self, 1);
                let payload = ptr_arg(self, 2);
                let slot = self.error_slot();
                let ok = self.fresh();
                self.line(format!(
                    "  {ok} = call i32 @nexa_ws_send_frame(i64 {handle}, i64 {opcode}, ptr {payload}, ptr {slot})"
                ));
                let error = self.load_error(&slot);
                let cmp = self.fresh();
                self.line(format!("  {cmp} = icmp ne i32 {ok}, 0"));
                self.build_result(destination, &cmp, &Ty::Unit, "0", &error, 1);
            }
            // Result<i64, String>
            "__nexa_tcp_connect" => {
                let host = ptr_arg(self, 0);
                let port = i64_arg(self, 1);
                let slot = self.error_slot();
                let handle = self.fresh();
                self.line(format!(
                    "  {handle} = call i64 @nexa_tcp_connect(ptr {host}, i64 {port}, ptr {slot})"
                ));
                let error = self.load_error(&slot);
                let cmp = self.fresh();
                self.line(format!("  {cmp} = icmp sge i64 {handle}, 0"));
                self.build_result(
                    destination,
                    &cmp,
                    &Ty::Int(nexa_semantic::IntTy::I64),
                    &handle,
                    &error,
                    0,
                );
            }
            "__nexa_tcp_listen" | "__nexa_udp_bind" => {
                let runtime = if name == "__nexa_udp_bind" {
                    "nexa_udp_bind"
                } else {
                    "nexa_tcp_listen"
                };
                let port = i64_arg(self, 0);
                let slot = self.error_slot();
                let handle = self.fresh();
                self.line(format!(
                    "  {handle} = call i64 @{runtime}(i64 {port}, ptr {slot})"
                ));
                let error = self.load_error(&slot);
                let cmp = self.fresh();
                self.line(format!("  {cmp} = icmp sge i64 {handle}, 0"));
                self.build_result(
                    destination,
                    &cmp,
                    &Ty::Int(nexa_semantic::IntTy::I64),
                    &handle,
                    &error,
                    0,
                );
            }
            "__nexa_tcp_accept" => {
                let listener = i64_arg(self, 0);
                let slot = self.error_slot();
                let handle = self.fresh();
                self.line(format!(
                    "  {handle} = call i64 @nexa_tcp_accept(i64 {listener}, ptr {slot})"
                ));
                let error = self.load_error(&slot);
                let cmp = self.fresh();
                self.line(format!("  {cmp} = icmp sge i64 {handle}, 0"));
                self.build_result(
                    destination,
                    &cmp,
                    &Ty::Int(nexa_semantic::IntTy::I64),
                    &handle,
                    &error,
                    0,
                );
            }
            "__nexa_tls_connect" => {
                let host = ptr_arg(self, 0);
                let port = i64_arg(self, 1);
                let mode = i64_arg(self, 2);
                let ca_pem = ptr_arg(self, 3);
                let slot = self.error_slot();
                let handle = self.fresh();
                self.line(format!(
                    "  {handle} = call i64 @nexa_tls_connect(ptr {host}, i64 {port}, i64 {mode}, ptr {ca_pem}, ptr {slot})"
                ));
                let error = self.load_error(&slot);
                let cmp = self.fresh();
                self.line(format!("  {cmp} = icmp sge i64 {handle}, 0"));
                self.build_result(
                    destination,
                    &cmp,
                    &Ty::Int(nexa_semantic::IntTy::I64),
                    &handle,
                    &error,
                    0,
                );
            }
            "__nexa_tls_listen" => {
                let port = i64_arg(self, 0);
                let cert_pem = ptr_arg(self, 1);
                let key_pem = ptr_arg(self, 2);
                let slot = self.error_slot();
                let handle = self.fresh();
                self.line(format!(
                    "  {handle} = call i64 @nexa_tls_listen(i64 {port}, ptr {cert_pem}, ptr {key_pem}, ptr {slot})"
                ));
                let error = self.load_error(&slot);
                let cmp = self.fresh();
                self.line(format!("  {cmp} = icmp sge i64 {handle}, 0"));
                self.build_result(
                    destination,
                    &cmp,
                    &Ty::Int(nexa_semantic::IntTy::I64),
                    &handle,
                    &error,
                    0,
                );
            }
            "__nexa_tcp_accept_timeout" | "__nexa_tls_accept_timeout" => {
                let runtime = if name == "__nexa_tls_accept_timeout" {
                    "nexa_tls_accept_timeout"
                } else {
                    "nexa_tcp_accept_timeout"
                };
                let listener = i64_arg(self, 0);
                let millis = i64_arg(self, 1);
                let slot = self.error_slot();
                let handle = self.fresh();
                self.line(format!(
                    "  {handle} = call i64 @{runtime}(i64 {listener}, i64 {millis}, ptr {slot})"
                ));
                let error = self.load_error(&slot);
                let cmp = self.fresh();
                self.line(format!("  {cmp} = icmp sge i64 {handle}, 0"));
                self.build_result(
                    destination,
                    &cmp,
                    &Ty::Int(nexa_semantic::IntTy::I64),
                    &handle,
                    &error,
                    0,
                );
            }
            "__nexa_db_open" | "__nexa_process_spawn" => {
                let runtime = if name == "__nexa_process_spawn" {
                    "nexa_process_spawn"
                } else {
                    "nexa_db_open"
                };
                let first = ptr_arg(self, 0);
                let slot = self.error_slot();
                let handle = self.fresh();
                self.line(format!(
                    "  {handle} = call i64 @{runtime}(ptr {first}, ptr {slot})"
                ));
                let error = self.load_error(&slot);
                let cmp = self.fresh();
                self.line(format!("  {cmp} = icmp sge i64 {handle}, 0"));
                self.build_result(
                    destination,
                    &cmp,
                    &Ty::Int(nexa_semantic::IntTy::I64),
                    &handle,
                    &error,
                    0,
                );
            }
            "__nexa_db_exec" => {
                let handle = i64_arg(self, 0);
                let sql = ptr_arg(self, 1);
                let params = ptr_arg(self, 2);
                let slot = self.error_slot();
                let changed = self.fresh();
                self.line(format!(
                    "  {changed} = call i64 @nexa_db_exec(i64 {handle}, ptr {sql}, ptr {params}, ptr {slot})"
                ));
                let error = self.load_error(&slot);
                let cmp = self.fresh();
                self.line(format!("  {cmp} = icmp sge i64 {changed}, 0"));
                self.build_result(
                    destination,
                    &cmp,
                    &Ty::Int(nexa_semantic::IntTy::I64),
                    &changed,
                    &error,
                    0,
                );
            }
            other => {
                self.unsupported(&format!("intrinsic `{other}`"), span);
            }
        }
    }

    fn print(&mut self, arg: &Operand, span: Span) {
        let ty = arg.ty().clone();
        let value = self.operand(arg);
        let consume = matches!(arg, Operand::Move(_));
        self.print_typed(&value, &ty, consume, span);
    }

    fn print_typed(&mut self, value: &str, ty: &Ty, consume: bool, span: Span) {
        match ty {
            Ty::Reference { inner, .. } => {
                // The VM prints the pointee; the reference itself is
                // borrowed, so nothing is consumed.
                let inner_ty = (**inner).clone();
                let llvm = self.llvm_ty(&inner_ty);
                let loaded = self.fresh();
                self.line(format!("  {loaded} = load {llvm}, ptr {value}, align 1"));
                self.print_typed(&loaded, &inner_ty, false, span);
            }
            Ty::Str | Ty::Pointer { .. } if matches!(&ty, Ty::Str) => {
                let fmt = self.string_global("%s\n");
                self.line(format!(
                    "  call i32 (ptr, ...) @printf(ptr {fmt}, ptr {value})"
                ));
                if consume {
                    // print consumes its argument.
                    self.line(format!("  call void @nexa_free_owned(ptr {value})"));
                }
            }
            Ty::Int(int) => {
                let (fmt, promoted) = if int.bits() >= 64 {
                    (
                        if int.is_signed() { "%lld\n" } else { "%llu\n" },
                        value.to_owned(),
                    )
                } else {
                    let promoted = self.cast_int(value, ty, 32);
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
                    value.to_owned()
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
                let text = self.fresh();
                self.line(format!(
                    "  {text} = call ptr @nexa_char_to_string(i32 {value})"
                ));
                let fmt = self.string_global("%s\n");
                self.line(format!(
                    "  call i32 (ptr, ...) @printf(ptr {fmt}, ptr {text})"
                ));
                self.line(format!("  call void @nexa_free_owned(ptr {text})"));
            }
            Ty::Fn { .. } | Ty::FnPointer { .. } => {
                // Matches the VM's `<fn>`; print consumes its argument,
                // so a moved closure's environment is freed.
                let fmt = self.string_global("<fn>\n");
                self.line(format!("  call i32 (ptr, ...) @printf(ptr {fmt})"));
                if consume && self.needs_drop(ty) {
                    let slot = self.spill(ty, value);
                    self.drop_value_at(&slot, ty, true);
                }
            }
            Ty::Pointer { .. } => {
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

/// Evaluate a `const` initializer at compile time. Mirrors the VM
/// bytecode compiler's evaluator (`eval_const_expr`) so both targets
/// accept exactly the same constant expressions: literals, other
/// consts (depth-limited, so cycles are a diagnostic, not a hang),
/// integer/float arithmetic, string concatenation, and comparisons /
/// logical operators producing `bool`.
fn const_expr_value(
    expr: &nexa_hir::Expr,
    constants: &[nexa_mir::ConstantDef],
    depth: usize,
) -> Option<Constant> {
    if depth > 16 {
        return None;
    }
    match &expr.kind {
        nexa_hir::ExprKind::Const(constant) => Some(constant.clone()),
        nexa_hir::ExprKind::ConstRef(name) => {
            let def = constants.iter().find(|c| c.name == *name)?;
            const_expr_value(&def.value, constants, depth + 1)
        }
        nexa_hir::ExprKind::Unary { op, operand } => {
            match (op, const_expr_value(operand, constants, depth + 1)?) {
                (
                    UnaryOp::Neg,
                    Constant::Int {
                        magnitude,
                        negative,
                    },
                ) => Some(Constant::Int {
                    magnitude,
                    negative: !negative && magnitude != 0,
                }),
                (UnaryOp::Neg, Constant::Float(value)) => Some(Constant::Float(-value)),
                (UnaryOp::Not, Constant::Bool(value)) => Some(Constant::Bool(!value)),
                (
                    UnaryOp::BitNot,
                    Constant::Int {
                        magnitude,
                        negative,
                    },
                ) => {
                    #[allow(clippy::cast_possible_wrap)]
                    let value = magnitude as i128;
                    let value = if negative { -value } else { value };
                    let value = !value;
                    Some(Constant::Int {
                        magnitude: value.unsigned_abs(),
                        negative: value < 0,
                    })
                }
                _ => None,
            }
        }
        nexa_hir::ExprKind::Binary { op, lhs, rhs } => {
            let left = const_expr_value(lhs, constants, depth + 1)?;
            let right = const_expr_value(rhs, constants, depth + 1)?;
            const_binary_value(*op, &left, &right)
        }
        _ => None,
    }
}

fn const_int(constant: &Constant) -> Option<i128> {
    match constant {
        Constant::Int {
            magnitude,
            negative,
        } => {
            // Magnitudes fit i128 for every supported integer type.
            #[allow(clippy::cast_possible_wrap)]
            let value = *magnitude as i128;
            Some(if *negative { -value } else { value })
        }
        _ => None,
    }
}

#[allow(clippy::float_cmp)]
fn const_binary_value(op: BinaryOp, left: &Constant, right: &Constant) -> Option<Constant> {
    use BinaryOp as B;
    match (left, right) {
        (Constant::String(a), Constant::String(b)) => match op {
            B::Add => Some(Constant::String(format!("{a}{b}"))),
            B::Eq => Some(Constant::Bool(a == b)),
            B::NotEq => Some(Constant::Bool(a != b)),
            B::Lt => Some(Constant::Bool(a < b)),
            B::LtEq => Some(Constant::Bool(a <= b)),
            B::Gt => Some(Constant::Bool(a > b)),
            B::GtEq => Some(Constant::Bool(a >= b)),
            _ => None,
        },
        (Constant::Bool(a), Constant::Bool(b)) => match op {
            B::And => Some(Constant::Bool(*a && *b)),
            B::Or => Some(Constant::Bool(*a || *b)),
            B::Eq => Some(Constant::Bool(a == b)),
            B::NotEq => Some(Constant::Bool(a != b)),
            _ => None,
        },
        (Constant::Char(a), Constant::Char(b)) => match op {
            B::Eq => Some(Constant::Bool(a == b)),
            B::NotEq => Some(Constant::Bool(a != b)),
            B::Lt => Some(Constant::Bool(a < b)),
            B::LtEq => Some(Constant::Bool(a <= b)),
            B::Gt => Some(Constant::Bool(a > b)),
            B::GtEq => Some(Constant::Bool(a >= b)),
            _ => None,
        },
        (Constant::Float(a), Constant::Float(b)) => match op {
            B::Add => Some(Constant::Float(a + b)),
            B::Sub => Some(Constant::Float(a - b)),
            B::Mul => Some(Constant::Float(a * b)),
            B::Div => Some(Constant::Float(a / b)),
            B::Rem => Some(Constant::Float(a % b)),
            B::Eq => Some(Constant::Bool(a == b)),
            B::NotEq => Some(Constant::Bool(a != b)),
            B::Lt => Some(Constant::Bool(a < b)),
            B::LtEq => Some(Constant::Bool(a <= b)),
            B::Gt => Some(Constant::Bool(a > b)),
            B::GtEq => Some(Constant::Bool(a >= b)),
            _ => None,
        },
        _ => {
            let (a, b) = (const_int(left)?, const_int(right)?);
            match op {
                B::Eq => return Some(Constant::Bool(a == b)),
                B::NotEq => return Some(Constant::Bool(a != b)),
                B::Lt => return Some(Constant::Bool(a < b)),
                B::LtEq => return Some(Constant::Bool(a <= b)),
                B::Gt => return Some(Constant::Bool(a > b)),
                B::GtEq => return Some(Constant::Bool(a >= b)),
                _ => {}
            }
            let value = match op {
                B::Add => a.checked_add(b)?,
                B::Sub => a.checked_sub(b)?,
                B::Mul => a.checked_mul(b)?,
                B::Div if b != 0 => a.checked_div(b)?,
                B::Rem if b != 0 => a.checked_rem(b)?,
                B::BitAnd => a & b,
                B::BitOr => a | b,
                B::BitXor => a ^ b,
                B::Shl => a.checked_shl(u32::try_from(b).ok()?)?,
                B::Shr => a.checked_shr(u32::try_from(b).ok()?)?,
                _ => return None,
            };
            Some(Constant::Int {
                magnitude: value.unsigned_abs(),
                negative: value < 0,
            })
        }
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
        Rvalue::Use(operand)
        | Rvalue::Unary(_, operand)
        | Rvalue::Cast { operand, .. }
        | Rvalue::DynCoerce { operand, .. } => {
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
        Rvalue::Closure { captures, .. } => {
            for capture in captures {
                collect_strings_operand(capture, out);
            }
        }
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
        Terminator::CallVirtual { receiver, args, .. } => {
            collect_strings_operand(receiver, out);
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

#[cfg(test)]
mod link_args_tests {
    use super::{library_link_args, runtime_link_args, PathBuf, TargetOs};

    fn dirs() -> Vec<PathBuf> {
        vec![PathBuf::from("/tmp/nexa-libs")]
    }

    #[test]
    fn macos_link_args_include_rpath() {
        let args = library_link_args(&dirs(), &["dynx".to_owned()], TargetOs::MacOs);
        assert_eq!(
            args,
            vec![
                "-L/tmp/nexa-libs".to_owned(),
                "-Wl,-rpath,/tmp/nexa-libs".to_owned(),
                "-ldynx".to_owned(),
            ]
        );
    }

    #[test]
    fn elf_link_args_include_rpath() {
        let args = library_link_args(&dirs(), &["dynx".to_owned()], TargetOs::Elf);
        assert!(args.iter().any(|a| a == "-Wl,-rpath,/tmp/nexa-libs"));
    }

    #[test]
    fn runtime_link_args_per_os() {
        assert_eq!(runtime_link_args(TargetOs::Windows), vec!["-lws2_32"]);
        assert_eq!(
            runtime_link_args(TargetOs::Elf),
            vec!["-pthread", "-lm", "-ldl"]
        );
        assert_eq!(runtime_link_args(TargetOs::MacOs), vec!["-pthread", "-lm"]);
    }

    #[test]
    fn windows_link_args_have_no_rpath() {
        let args = library_link_args(&dirs(), &["dynx".to_owned()], TargetOs::Windows);
        assert_eq!(
            args,
            vec!["-L/tmp/nexa-libs".to_owned(), "-ldynx".to_owned()]
        );
    }
}
