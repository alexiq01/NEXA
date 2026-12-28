//! Compiler intrinsics (Milestone 9, Stage 1).
//!
//! Intrinsics are the reserved `__nexa_` functions the standard library
//! (`std/*.nx`) is built on. They are not user-facing API: user code
//! should call the `std::` wrappers, whose signatures are stable, while
//! intrinsic signatures may change between milestones. The prefix is
//! reserved — semantic analysis rejects user definitions whose name
//! starts with `__nexa_` (`NX0808` is reserved for the driver; the
//! semantic code is `NX0225`).
//!
//! This table is the single source of truth shared by every stage:
//! semantic analysis type-checks calls against it, HIR lowers them to
//! builtin calls, the bytecode compiler emits `Instruction::Intrinsic`
//! with the table index, the VM implements them in Rust, and the LLVM
//! backend lowers them to the C runtime functions in
//! `runtime/native/nexa_runtime.c` (named `nexa_<name without prefix>`,
//! with a few documented exceptions handled in the backend).
//!
//! Ownership conventions: string/vector parameters are borrowed
//! (`&String`, `&Vector<T>`, `&mut Vector<T>`) so wrappers do not move
//! their arguments; returned `String`/`Vector` values are freshly owned.
//! Fallible operations return `Option`/`Result` aggregates directly
//! rather than out-parameters, so the `.nx` wrappers stay thin.

use crate::types::{FloatTy, IntTy, Ty};

/// The concrete types an intrinsic signature may mention. Intrinsics are
/// monomorphic by design (user generics monomorphize above this layer),
/// so `Vector<i64>` and `Vector<String>` have separate intrinsics.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IntrinsicTy {
    Unit,
    Bool,
    Char,
    I64,
    F64,
    Str,
    RefStr,
    VecI64,
    VecStr,
    RefVecI64,
    RefVecStr,
    RefMutVecI64,
    RefMutVecStr,
    OptionI64,
    OptionF64,
    ResultStrStr,
    ResultUnitStr,
    ResultI64Str,
    ResultVecI64Str,
    ResultVecStrStr,
}

impl IntrinsicTy {
    #[must_use]
    pub fn to_ty(self) -> Ty {
        fn named(name: &str, args: Vec<Ty>) -> Ty {
            Ty::Named {
                name: name.to_owned(),
                args,
            }
        }
        fn reference(mutable: bool, inner: Ty) -> Ty {
            Ty::Reference {
                mutable,
                inner: Box::new(inner),
            }
        }
        match self {
            Self::Unit => Ty::Unit,
            Self::Bool => Ty::Bool,
            Self::Char => Ty::Char,
            Self::I64 => Ty::Int(IntTy::I64),
            Self::F64 => Ty::Float(FloatTy::F64),
            Self::Str => Ty::Str,
            Self::RefStr => reference(false, Ty::Str),
            Self::VecI64 => named("Vector", vec![Ty::Int(IntTy::I64)]),
            Self::VecStr => named("Vector", vec![Ty::Str]),
            Self::RefVecI64 => reference(false, Self::VecI64.to_ty()),
            Self::RefVecStr => reference(false, Self::VecStr.to_ty()),
            Self::RefMutVecI64 => reference(true, Self::VecI64.to_ty()),
            Self::RefMutVecStr => reference(true, Self::VecStr.to_ty()),
            Self::OptionI64 => named("Option", vec![Ty::Int(IntTy::I64)]),
            Self::OptionF64 => named("Option", vec![Ty::Float(FloatTy::F64)]),
            Self::ResultStrStr => named("Result", vec![Ty::Str, Ty::Str]),
            Self::ResultUnitStr => named("Result", vec![Ty::Unit, Ty::Str]),
            Self::ResultI64Str => named("Result", vec![Ty::Int(IntTy::I64), Ty::Str]),
            Self::ResultVecI64Str => named("Result", vec![Self::VecI64.to_ty(), Ty::Str]),
            Self::ResultVecStrStr => named("Result", vec![Self::VecStr.to_ty(), Ty::Str]),
        }
    }
}

/// One intrinsic: reserved name, parameter types, return type.
#[derive(Debug, Clone, Copy)]
pub struct Intrinsic {
    pub name: &'static str,
    pub params: &'static [IntrinsicTy],
    pub ret: IntrinsicTy,
}

use IntrinsicTy::{
    Bool, Char, OptionF64, OptionI64, RefMutVecI64, RefMutVecStr, RefStr, RefVecI64, RefVecStr,
    ResultI64Str, ResultStrStr, ResultUnitStr, ResultVecI64Str, ResultVecStrStr, Str, Unit, VecI64,
    VecStr, F64, I64,
};

const fn intrinsic(
    name: &'static str,
    params: &'static [IntrinsicTy],
    ret: IntrinsicTy,
) -> Intrinsic {
    Intrinsic { name, params, ret }
}

/// Every intrinsic, in stable order. The index in this table is the
/// bytecode `Instruction::Intrinsic` operand, so entries must only be
/// appended, never reordered or removed, within a bytecode version.
pub static INTRINSICS: &[Intrinsic] = &[
    // Strings. Length/indexing count Unicode scalar values (chars);
    // case conversion and trimming are ASCII-only on both targets.
    intrinsic("__nexa_str_len", &[RefStr], I64),
    intrinsic("__nexa_str_concat", &[RefStr, RefStr], Str),
    intrinsic("__nexa_str_eq", &[RefStr, RefStr], Bool),
    intrinsic("__nexa_str_contains", &[RefStr, RefStr], Bool),
    intrinsic("__nexa_str_starts_with", &[RefStr, RefStr], Bool),
    intrinsic("__nexa_str_ends_with", &[RefStr, RefStr], Bool),
    intrinsic("__nexa_str_trim", &[RefStr], Str),
    intrinsic("__nexa_str_upper", &[RefStr], Str),
    intrinsic("__nexa_str_lower", &[RefStr], Str),
    // (s, start_char, len_chars); indices are clamped, see stdlib docs.
    intrinsic("__nexa_str_substr", &[RefStr, I64, I64], Str),
    // Codepoint at char index, or -1 when out of range.
    intrinsic("__nexa_str_char_at", &[RefStr, I64], I64),
    intrinsic("__nexa_str_parse_int", &[RefStr], OptionI64),
    intrinsic("__nexa_int_to_string", &[I64], Str),
    intrinsic("__nexa_float_to_string", &[F64], Str),
    intrinsic("__nexa_str_split", &[RefStr, RefStr], VecStr),
    // Vectors (concrete element types only).
    intrinsic("__nexa_vec_new_i64", &[], VecI64),
    intrinsic("__nexa_vec_push_i64", &[RefMutVecI64, I64], Unit),
    intrinsic("__nexa_vec_len_i64", &[RefVecI64], I64),
    // Assumes the index is in bounds; wrappers check first.
    intrinsic("__nexa_vec_get_i64", &[RefVecI64, I64], I64),
    intrinsic("__nexa_vec_set_i64", &[RefMutVecI64, I64, I64], Unit),
    // Assumes non-empty; wrappers check first.
    intrinsic("__nexa_vec_pop_i64", &[RefMutVecI64], I64),
    intrinsic("__nexa_vec_sort_i64", &[RefMutVecI64], Unit),
    intrinsic("__nexa_vec_new_str", &[], VecStr),
    intrinsic("__nexa_vec_push_str", &[RefMutVecStr, Str], Unit),
    intrinsic("__nexa_vec_len_str", &[RefVecStr], I64),
    intrinsic("__nexa_vec_get_str", &[RefVecStr, I64], Str),
    intrinsic("__nexa_vec_set_str", &[RefMutVecStr, I64, Str], Unit),
    intrinsic("__nexa_vec_pop_str", &[RefMutVecStr], Str),
    // IO. `read_line` strips the trailing newline; EOF yields "".
    // Arguments exclude the program name on both targets.
    intrinsic("__nexa_print_str", &[RefStr], Unit),
    intrinsic("__nexa_eprint_str", &[RefStr], Unit),
    intrinsic("__nexa_read_line", &[], Str),
    intrinsic("__nexa_arg_count", &[], I64),
    intrinsic("__nexa_arg", &[I64], Str),
    intrinsic("__nexa_panic_str", &[RefStr], Unit),
    // Filesystem. Error strings are OS messages and may differ between
    // targets/platforms; programs must not match on their exact text.
    intrinsic("__nexa_fs_read_file", &[RefStr], ResultStrStr),
    intrinsic("__nexa_fs_write_file", &[RefStr, RefStr], ResultUnitStr),
    intrinsic("__nexa_fs_exists", &[RefStr], Bool),
    // Math and time. `now_ms` is wall-clock Unix epoch milliseconds on
    // both targets (unlike the VM's virtual `sleep_ms` clock).
    intrinsic("__nexa_math_sqrt", &[F64], F64),
    intrinsic("__nexa_math_pow", &[F64, F64], F64),
    intrinsic("__nexa_math_floor", &[F64], F64),
    intrinsic("__nexa_math_ceil", &[F64], F64),
    intrinsic("__nexa_now_ms", &[], I64),
    // Networking. Handles are opaque i64 ids; every operation blocks
    // the calling task/thread. `recv` returns Ok("") on EOF.
    intrinsic("__nexa_tcp_connect", &[RefStr, I64], ResultI64Str),
    intrinsic("__nexa_tcp_send", &[I64, RefStr], ResultUnitStr),
    intrinsic("__nexa_tcp_recv", &[I64, I64], ResultStrStr),
    intrinsic("__nexa_tcp_close", &[I64], Bool),
    intrinsic("__nexa_tcp_listen", &[I64], ResultI64Str),
    intrinsic("__nexa_tcp_accept", &[I64], ResultI64Str),
    intrinsic("__nexa_tcp_local_port", &[I64], I64),
    // Aliases of the runtime builtins so stdlib wrappers named
    // `sleep_ms`/`yield_now` can call the builtin without recursing.
    intrinsic("__nexa_sleep_ms", &[I64], Unit),
    intrinsic("__nexa_yield_now", &[], Unit),
    // Appended in v0.3.0 for f-string interpolation and
    // `strings::parse_float`. `uint_to_string` takes the u64 bit
    // pattern in an i64 slot; `bool_to_string` yields "true"/"false".
    intrinsic("__nexa_bool_to_string", &[Bool], Str),
    intrinsic("__nexa_char_to_string", &[Char], Str),
    intrinsic("__nexa_uint_to_string", &[I64], Str),
    intrinsic("__nexa_str_parse_float", &[RefStr], OptionF64),
    // Appended in v0.7.0: socket timeouts, binary-safe TCP byte IO
    // (WebSocket frames cannot travel through lossy/NUL-truncated
    // strings), UDP datagrams, and DNS lookup. Byte vectors hold one
    // byte (0..255) per element; an out-of-range byte on send is an
    // `Err`, not a panic. `udp_recv_from` replaces the contents of
    // its `&mut Vector<i64>` with the datagram bytes and returns the
    // peer as `ip:port`. A timeout of 0 clears the timeout (block
    // forever); negative timeouts are an `Err`.
    intrinsic("__nexa_tcp_set_timeout", &[I64, I64], ResultUnitStr),
    intrinsic("__nexa_tcp_send_bytes", &[I64, RefVecI64], ResultUnitStr),
    intrinsic("__nexa_tcp_recv_bytes", &[I64, I64], ResultVecI64Str),
    intrinsic("__nexa_udp_bind", &[I64], ResultI64Str),
    intrinsic(
        "__nexa_udp_send_to",
        &[I64, RefStr, I64, RefVecI64],
        ResultUnitStr,
    ),
    intrinsic(
        "__nexa_udp_recv_from",
        &[I64, I64, RefMutVecI64],
        ResultStrStr,
    ),
    intrinsic("__nexa_udp_close", &[I64], Bool),
    intrinsic("__nexa_udp_local_port", &[I64], I64),
    intrinsic("__nexa_udp_set_timeout", &[I64, I64], ResultUnitStr),
    intrinsic("__nexa_dns_lookup", &[RefStr], ResultVecStrStr),
    // Appended for v1.0.0: TLS (HTTPS client + TLS server), bounded
    // accept, WebSocket broadcast, and a shared atomic i64 cell.
    //
    // TLS streams reuse the plain TCP handle space: a handle from
    // `tls_connect`/`tls_accept_timeout` is used with the existing
    // `tcp_send`/`tcp_recv`/`tcp_send_bytes`/`tcp_recv_bytes`/
    // `tcp_set_timeout`/`tcp_close` intrinsics, which dispatch on
    // the handle kind. `tls_connect` mode: 0 = verify against the
    // public WebPKI roots (VM) / system trust store (native),
    // 1 = explicitly insecure (no verification; local testing
    // only), 2 = verify against the CA certificate(s) in the PEM
    // text argument (ignored in modes 0 and 1). `tls_listen` takes
    // certificate-chain and private-key PEM *contents*, not paths.
    // A failed handshake is an `Err`, never a plaintext fallback.
    intrinsic(
        "__nexa_tls_connect",
        &[RefStr, I64, I64, RefStr],
        ResultI64Str,
    ),
    intrinsic("__nexa_tls_listen", &[I64, RefStr, RefStr], ResultI64Str),
    // Accept with a bounded wait: `millis` < 0 blocks forever, 0
    // polls once. A timeout is `Err("timed out")` — the exact
    // string is part of the contract so callers can distinguish a
    // timeout from a real failure (the same string is used when a
    // socket read/write timeout expires). The TLS variant also
    // performs the handshake; a handshake failure is an `Err` and
    // the connection is dropped, the listener stays usable.
    intrinsic("__nexa_tcp_accept_timeout", &[I64, I64], ResultI64Str),
    intrinsic("__nexa_tls_accept_timeout", &[I64, I64], ResultI64Str),
    // WebSocket broadcast registry. `ws_register` marks a stream
    // handle as a broadcast recipient (false for an invalid
    // handle); `ws_unregister` removes it (false when absent);
    // `ws_broadcast` sends one unmasked text frame to every
    // registered handle and returns how many sends succeeded
    // (dead handles are pruned). `ws_send_frame` sends one
    // unmasked frame with the given opcode and payload bytes.
    // Frame sends are serialized by the runtime so a broadcast
    // from another task/thread can never interleave bytes inside
    // a frame sent by the owning connection.
    intrinsic("__nexa_ws_register", &[I64], Bool),
    intrinsic("__nexa_ws_unregister", &[I64], Bool),
    intrinsic("__nexa_ws_broadcast", &[RefStr], I64),
    intrinsic(
        "__nexa_ws_send_frame",
        &[I64, I64, RefVecI64],
        ResultUnitStr,
    ),
    // A shared atomic i64 cell, addressed by an opaque handle.
    // Unlike a captured variable, a cell handle is a plain i64, so
    // it can be handed to several spawned tasks: it is the
    // stop-flag / counter primitive the concurrent web server
    // coordinates workers with. `shared_i64_add` returns the new
    // value. Cells live for the rest of the process (there is no
    // free intrinsic; a program creates a handful).
    intrinsic("__nexa_shared_i64_new", &[I64], I64),
    intrinsic("__nexa_shared_i64_add", &[I64, I64], I64),
    intrinsic("__nexa_shared_i64_get", &[I64], I64),
    // Appended for v1.0.0 stdlib completion: binary filesystem IO
    // (backing `std::zip`, which is pure NEXA over byte vectors),
    // SQLite (`std::db`), environment (`std::env`) and child
    // processes (`std::process`). `std::test` needs no intrinsics.
    //
    // Byte vectors hold one byte (0..255) per element, like the TCP
    // byte intrinsics; an out-of-range byte on write is an `Err`.
    intrinsic("__nexa_fs_read_bytes", &[RefStr], ResultVecI64Str),
    intrinsic("__nexa_fs_write_bytes", &[RefStr, RefVecI64], ResultUnitStr),
    // Create `path` and every missing parent directory; an existing
    // directory is success.
    intrinsic("__nexa_fs_mkdir_all", &[RefStr], ResultUnitStr),
    // SQLite. Handles are opaque i64 ids. Parameters are bound as
    // TEXT through the prepared-statement API (never interpolated
    // into the SQL text), so a parameter cannot break out of its
    // placeholder; SQLite column affinity converts numeric text for
    // numeric columns. `db_exec` runs one statement and returns the
    // number of rows it changed; `db_query` runs one statement and
    // returns an encoded row set: element 0 is the column count as
    // decimal text, then the column names, then the cells in
    // row-major order, each cell prefixed `T` (text form of the
    // value) or exactly `N` (SQL NULL). `std::db` decodes this;
    // the encoding is not public API. Opening `:memory:` gives a
    // private in-memory database. The VM links a bundled SQLite
    // (rusqlite); the native target dlopens the system libsqlite3
    // on first use and fails with a clear error when it is absent.
    intrinsic("__nexa_db_open", &[RefStr], ResultI64Str),
    intrinsic("__nexa_db_close", &[I64], Bool),
    intrinsic("__nexa_db_exec", &[I64, RefStr, RefVecStr], ResultI64Str),
    intrinsic(
        "__nexa_db_query",
        &[I64, RefStr, RefVecStr],
        ResultVecStrStr,
    ),
    // Environment. `env_get` is an `Err` when the variable is unset
    // (or not valid UTF-8); `std::env` wraps it as `Option<String>`.
    // `env_os`/`env_arch` are compile-time constants of the target
    // the program runs on ("linux"/"macos"/"windows"/"wasm", ... and
    // "x86_64"/"aarch64"/"wasm32", ...), never an error.
    intrinsic("__nexa_env_get", &[RefStr], ResultStrStr),
    intrinsic("__nexa_env_set", &[RefStr, RefStr], Unit),
    intrinsic("__nexa_env_remove", &[RefStr], Unit),
    intrinsic("__nexa_env_cwd", &[], ResultStrStr),
    intrinsic("__nexa_env_set_cwd", &[RefStr], ResultUnitStr),
    intrinsic("__nexa_env_home", &[], ResultStrStr),
    intrinsic("__nexa_env_os", &[], Str),
    intrinsic("__nexa_env_arch", &[], Str),
    // Child processes. The argument vector is an argv array executed
    // directly — there is no shell, so metacharacters in an argument
    // are inert data, never syntax. `process_run` waits and returns
    // `[exit_code, stdout, stderr]` (exit code as decimal text,
    // -1 when the child died by signal; output is lossy UTF-8).
    // `process_spawn` returns a handle for `process_wait` (same
    // triple) / `process_kill` (false for an invalid handle; the
    // child must still be waited on). `process_exit` ends the whole
    // program with the given code and never returns.
    intrinsic("__nexa_process_run", &[RefVecStr], ResultVecStrStr),
    intrinsic("__nexa_process_spawn", &[RefVecStr], ResultI64Str),
    intrinsic("__nexa_process_wait", &[I64], ResultVecStrStr),
    intrinsic("__nexa_process_kill", &[I64], Bool),
    intrinsic("__nexa_process_exit", &[I64], Unit),
];

/// Look an intrinsic up by its reserved name.
#[must_use]
pub fn lookup(name: &str) -> Option<&'static Intrinsic> {
    INTRINSICS.iter().find(|intrinsic| intrinsic.name == name)
}

/// Table index of an intrinsic (its bytecode operand).
#[must_use]
pub fn index_of(name: &str) -> Option<u16> {
    INTRINSICS
        .iter()
        .position(|intrinsic| intrinsic.name == name)
        .and_then(|index| u16::try_from(index).ok())
}

/// True for names in the reserved intrinsic namespace.
#[must_use]
pub fn is_reserved_name(name: &str) -> bool {
    name.starts_with("__nexa_")
}

/// Generic vector operations. Unlike the concrete table above, these
/// are polymorphic in the element type: semantic analysis infers `T`
/// from the `&Vector<T>` / `&mut Vector<T>` first argument, MIR keeps
/// the reserved name as the callee, and each backend lowers it using
/// the (monomorphized) element type of its operands. They exist so
/// `std::collections` can offer `push<T>`/`pop<T>`/etc. for every
/// element type, including move types and closures; the concrete
/// `*_i64`/`*_str` intrinsics remain for compatibility.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GenericVecOp {
    Len,
    Push,
    Pop,
    Set,
    Swap,
}

/// The generic vector operation named `name`, if any.
#[must_use]
pub fn generic_vec_op(name: &str) -> Option<GenericVecOp> {
    Some(match name {
        "__nexa_vec_len" => GenericVecOp::Len,
        "__nexa_vec_push" => GenericVecOp::Push,
        "__nexa_vec_pop" => GenericVecOp::Pop,
        "__nexa_vec_set" => GenericVecOp::Set,
        "__nexa_vec_swap" => GenericVecOp::Swap,
        _ => return None,
    })
}
