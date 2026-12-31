//! Predecoded threaded code with superinstructions (v1.1.0
//! workstream A, VM speed).
//!
//! This is an interpreter dispatch optimization, **not a JIT**: no
//! native code is generated. A baseline Cranelift JIT was assessed
//! and rejected for this release because the workspace forbids
//! `unsafe` (calling JIT-compiled code requires transmuting a code
//! pointer to a function pointer), the VM must also compile for
//! `wasm32` (NEXA Studio), and exact preservation of the scheduler,
//! debugger hook, instruction limits and resource accounting across
//! a native-code boundary is a much larger change than this
//! workstream allows. See `benchmarks/vm-speed-v1.1.md`.
//!
//! What happens here, once per `run_module` call after the module
//! has been verified (so jump targets are instruction boundaries,
//! local/constant indices are in range, and operand-stack depths
//! are consistent):
//!
//! * every function is decoded once into a vector of [`Decoded`]
//!   operations; jump operands are rewritten from byte offsets to
//!   indices into that vector, so the dispatch loop never re-decodes
//!   instruction bytes;
//! * constants are materialized once into [`Value`]s, so executing
//!   `Const` clones a value instead of rebuilding it (in particular
//!   a string constant no longer allocates a fresh `Rc<str>` on
//!   every execution);
//! * common instruction sequences produced by the MIR-to-bytecode
//!   compiler's temporary-heavy lowering (load/const/binary/store,
//!   call/store, branch-on-local, return-a-local, and similar) are
//!   fused into single [`Super`] operations. Fusion never crosses
//!   an instruction that is the target of a jump from outside the
//!   fused group, so control flow can only enter a group at its
//!   first instruction, exactly as in the unfused code.
//!
//! The on-disk bytecode format is unchanged; prepared code is a
//! VM-internal representation rebuilt on every run. Its cost is
//! linear in code size, like the verification pass that already ran
//! on every `run_module` call.
//!
//! Fusion is disabled (plain 1:1 predecoded code) when a debugger
//! hook is attached, so the hook still observes every original
//! instruction, and when the module declares a per-task
//! `cpu: N instructions` budget, so budget accounting stays
//! instruction-exact. Otherwise a fused group is charged the number
//! of original instructions it replaces (see [`Decoded::count`]),
//! with two documented approximations: the scheduler quantum and
//! the global instruction limit are observed at group granularity
//! (a group is at most 9 instructions), and the store/jump half of
//! a fused call group is charged when the call is made rather than
//! when the callee returns.

use crate::Value;
use nexa_bytecode::{BinOp, Constant, Instruction, Module, TypeTag};
use std::collections::HashMap;

/// What to do with a callee's return value in the caller frame,
/// for fused call groups (`Call; StoreLocal`, optionally followed
/// by a jump or by the return-a-local tail). Set on the caller
/// frame before the callee frame is pushed and consumed by the
/// `Return` handler; `None` is the ordinary "push onto the
/// caller's operand stack".
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PendingReturn {
    Store {
        dst: u16,
        jump: Option<u32>,
    },
    /// Return again from the caller, first storing the value into
    /// the fused group's destination and return-place locals so
    /// references to them observe the same writes as unfused code.
    Return {
        dst: Option<u16>,
        return_place: Option<u16>,
    },
}

/// One fused instruction sequence. `jump` fields hold a decoded
/// index (resolved after fusion) to transfer to after the group,
/// replacing a trailing `Jump` instruction.
#[derive(Debug, Clone)]
pub(crate) enum Super {
    /// `LoadLocal src; StoreLocal dst`
    CopyLocal {
        src: u16,
        dst: u16,
        jump: Option<u32>,
    },
    /// `Const value; StoreLocal dst` (non-string constants only, so
    /// string-constant heap accounting stays on the `Const` path).
    ConstStore {
        value: Value,
        dst: u16,
        jump: Option<u32>,
    },
    /// `LoadLocal src; Const constant; Binary op tag; StoreLocal dst`
    LocalConstBinaryStore {
        src: u16,
        constant: Value,
        op: BinOp,
        tag: TypeTag,
        dst: u16,
        jump: Option<u32>,
    },
    /// `LoadLocal lhs; LoadLocal rhs; Binary op tag; StoreLocal dst`
    LocalLocalBinaryStore {
        lhs: u16,
        rhs: u16,
        op: BinOp,
        tag: TypeTag,
        dst: u16,
        jump: Option<u32>,
    },
    /// `LoadLocal src; Const constant; Binary op tag` (push result)
    LocalConstBinary {
        src: u16,
        constant: Value,
        op: BinOp,
        tag: TypeTag,
    },
    /// `LoadLocal lhs; LoadLocal rhs; Binary op tag` (push result)
    LocalLocalBinary {
        lhs: u16,
        rhs: u16,
        op: BinOp,
        tag: TypeTag,
    },
    /// `Binary op tag; StoreLocal dst`
    BinaryStore {
        op: BinOp,
        tag: TypeTag,
        dst: u16,
        jump: Option<u32>,
    },
    /// `Call function argc; StoreLocal dst` (store via
    /// [`PendingReturn`] when the callee returns)
    CallStore {
        function: u16,
        argc: u8,
        dst: u16,
        jump: Option<u32>,
    },
    /// `LoadLocal src; Call function 1; StoreLocal dst`
    LoadCallStore {
        src: u16,
        function: u16,
        dst: u16,
        jump: Option<u32>,
    },
    /// `LoadLocal src; Return`, including the longer
    /// `LoadLocal src; StoreLocal t; LoadLocal t; StoreLocal u;
    /// LoadLocal u; Return` return-place tail.
    ReturnLocal {
        src: u16,
        dst: Option<u16>,
        return_place: Option<u16>,
    },
    /// `Const value; Return` and its return-place tail form.
    ReturnConst {
        value: Value,
        dst: Option<u16>,
        return_place: Option<u16>,
    },
    /// `LoadLocal lhs; LoadLocal rhs; Binary op tag` plus the
    /// store/return-place tail, returning the result directly.
    LocalLocalBinaryReturn {
        lhs: u16,
        rhs: u16,
        op: BinOp,
        tag: TypeTag,
        dst: Option<u16>,
        return_place: Option<u16>,
    },
    /// `LoadLocal src; Const constant; Binary op tag` plus the
    /// store/return-place tail, returning the result directly.
    LocalConstBinaryReturn {
        src: u16,
        constant: Value,
        op: BinOp,
        tag: TypeTag,
        dst: Option<u16>,
        return_place: Option<u16>,
    },
    /// `Binary op tag` plus the store/return-place tail.
    BinaryReturn {
        op: BinOp,
        tag: TypeTag,
        dst: Option<u16>,
        return_place: Option<u16>,
    },
    /// `Call function argc` plus the store/return-place tail
    /// (via [`PendingReturn::Return`]).
    CallReturn {
        function: u16,
        argc: u8,
        dst: Option<u16>,
        return_place: Option<u16>,
    },
    /// `LoadLocal src; Call function 1` plus the
    /// store/return-place tail.
    LoadCallReturn {
        src: u16,
        function: u16,
        dst: Option<u16>,
        return_place: Option<u16>,
    },
    /// The `if`/`match` boolean-test lowering
    /// `LoadLocal src; Dup; Const constant; Binary Eq Bool;
    /// JumpIfFalse ne; Pop; Jump eq; ne: Pop; Jump ne_target`,
    /// which nets to "jump to `eq_target` if the local equals the
    /// boolean constant, else to `ne_target`", stack unchanged.
    BranchLocalEqConst {
        src: u16,
        constant: Value,
        eq_target: u32,
        ne_target: u32,
    },
    /// `LoadLocal src; Const constant; Binary cmp tag;
    /// JumpIfTrue/False target` for comparison operators; stack
    /// unchanged.
    BranchLocalConst {
        src: u16,
        constant: Value,
        op: BinOp,
        tag: TypeTag,
        target: u32,
        jump_if_true: bool,
    },
}

impl Super {
    /// Rewrite jump-target fields through `resolve` (byte offset to
    /// decoded index) after fusion.
    fn resolve_targets(&mut self, resolve: &dyn Fn(u32) -> u32) {
        match self {
            Self::CopyLocal { jump, .. }
            | Self::ConstStore { jump, .. }
            | Self::LocalConstBinaryStore { jump, .. }
            | Self::LocalLocalBinaryStore { jump, .. }
            | Self::BinaryStore { jump, .. }
            | Self::CallStore { jump, .. }
            | Self::LoadCallStore { jump, .. } => {
                if let Some(target) = jump {
                    *target = resolve(*target);
                }
            }
            Self::BranchLocalEqConst {
                eq_target,
                ne_target,
                ..
            } => {
                *eq_target = resolve(*eq_target);
                *ne_target = resolve(*ne_target);
            }
            Self::BranchLocalConst { target, .. } => *target = resolve(*target),
            Self::LocalConstBinary { .. }
            | Self::LocalLocalBinary { .. }
            | Self::ReturnLocal { .. }
            | Self::ReturnConst { .. }
            | Self::LocalLocalBinaryReturn { .. }
            | Self::LocalConstBinaryReturn { .. }
            | Self::BinaryReturn { .. }
            | Self::CallReturn { .. }
            | Self::LoadCallReturn { .. } => {}
        }
    }
}

/// One dispatchable operation: a single original instruction (jump
/// operands already rewritten to decoded indices) or a fused
/// superinstruction.
#[derive(Debug, Clone)]
pub(crate) enum Op {
    Instr(Instruction),
    Super(Super),
}

/// One prepared operation plus the metadata the interpreter needs
/// to preserve observable behavior of the unfused code.
#[derive(Debug, Clone)]
pub(crate) struct Decoded {
    pub(crate) op: Op,
    /// Byte offset of the group's first instruction in the original
    /// code, for line-table lookups in errors and the debugger.
    pub(crate) byte_pc: u32,
    /// Byte offset of the group's last instruction, for error
    /// line-table lookups (the pc has advanced past the group
    /// when its handler runs, and a fused group may span lines).
    pub(crate) last_byte_pc: u32,
    /// Number of original instructions this group replaces, charged
    /// to the executed-instruction counters. For
    /// `BranchLocalEqConst` this is the executed path length (7),
    /// not the group's static size (9).
    pub(crate) count: u8,
}

#[derive(Debug)]
pub(crate) struct PreparedFunction {
    pub(crate) code: Vec<Decoded>,
    /// Original code length in bytes; the byte pc reported for a
    /// program counter one past the last prepared operation.
    pub(crate) byte_len: u32,
}

#[derive(Debug)]
pub(crate) struct PreparedModule {
    pub(crate) functions: Vec<PreparedFunction>,
    /// Materialized constant pool; `None` for vtable constants,
    /// which cannot be loaded as values.
    pub(crate) constants: Vec<Option<Value>>,
}

/// Materialize one constant-pool entry as a VM value.
pub(crate) fn constant_value_of(constant: &Constant) -> Option<Value> {
    Some(match constant {
        Constant::Int {
            magnitude,
            negative,
            tag,
        } => match tag {
            TypeTag::Bool => Value::Bool(*magnitude != 0),
            TypeTag::Char => Value::Char(
                u32::try_from(*magnitude)
                    .ok()
                    .and_then(char::from_u32)
                    .unwrap_or('\0'),
            ),
            TypeTag::Int(int) if !int.is_signed() => Value::UInt(*magnitude),
            _ => {
                let value = i128::try_from(*magnitude).unwrap_or(i128::MAX);
                Value::Int(if *negative {
                    value.checked_neg().unwrap_or(i128::MIN)
                } else {
                    value
                })
            }
        },
        Constant::Float(value) => Value::Float(*value),
        Constant::Str(value) => Value::Str(std::rc::Rc::from(value.as_str())),
        Constant::Char(c) => Value::Char(*c),
        Constant::Bool(value) => Value::Bool(*value),
        Constant::Unit => Value::Unit,
        Constant::Function(function) => Value::Fn(*function),
        Constant::VTable(_) => return None,
    })
}

/// Decode (and optionally fuse) every function in a verified
/// module. Undecodable trailing bytes cannot occur after
/// verification; defensively, decoding stops there and the
/// interpreter reports a program-counter error if execution ever
/// reaches past the prepared code.
pub(crate) fn prepare_module(module: &Module, fuse: bool) -> PreparedModule {
    let constants: Vec<Option<Value>> = module.constants.iter().map(constant_value_of).collect();
    let functions = module
        .functions
        .iter()
        .map(|func| prepare_function(func, &constants, fuse))
        .collect();
    PreparedModule {
        functions,
        constants,
    }
}

fn prepare_function(
    func: &nexa_bytecode::Function,
    constants: &[Option<Value>],
    fuse: bool,
) -> PreparedFunction {
    // First pass: plain decode with byte offsets.
    let mut raw: Vec<(u32, Instruction)> = Vec::new();
    let mut offset = 0usize;
    while offset < func.code.len() {
        match Instruction::decode(&func.code, offset) {
            Ok((instr, len)) => {
                raw.push((u32::try_from(offset).unwrap_or(u32::MAX), instr));
                offset += len;
            }
            Err(_) => break,
        }
    }
    // How many jump instructions reference each byte offset; a
    // fused group may contain a referenced interior instruction
    // only when every reference comes from inside the group itself
    // (the BranchLocalEqConst pattern).
    let mut target_refs: HashMap<u32, usize> = HashMap::new();
    for (_, instr) in &raw {
        if let Instruction::Jump(t) | Instruction::JumpIfTrue(t) | Instruction::JumpIfFalse(t) =
            instr
        {
            *target_refs.entry(*t).or_insert(0) += 1;
        }
    }

    let mut code: Vec<Decoded> = Vec::with_capacity(raw.len());
    let mut i = 0usize;
    while i < raw.len() {
        let (byte_pc, instr) = raw[i];
        if fuse {
            if let Some((super_op, len, count)) = match_super(&raw, i, constants) {
                if interior_is_safe(&raw, i, len, &target_refs) {
                    code.push(Decoded {
                        op: Op::Super(super_op),
                        byte_pc,
                        last_byte_pc: raw[i..i + len]
                            .iter()
                            .find(|(_, instr)| {
                                matches!(
                                    instr,
                                    Instruction::Binary(..)
                                        | Instruction::Unary(..)
                                        | Instruction::Cast(..)
                                        | Instruction::Call(..)
                                        | Instruction::CallIndirect(_)
                                        | Instruction::IndexValue
                                        | Instruction::IndexRef
                                )
                            })
                            .map_or(raw[i + len - 1].0, |(offset, _)| *offset),
                        count,
                    });
                    i += len;
                    continue;
                }
            }
        }
        code.push(Decoded {
            op: Op::Instr(instr),
            byte_pc,
            last_byte_pc: byte_pc,
            count: 1,
        });
        i += 1;
    }

    // Rewrite jump operands from byte offsets to decoded indices.
    // A target that is not a group start cannot occur in a verified
    // module once fusion respects interior targets; defensively it
    // resolves one past the end, where the interpreter errors.
    let index_of: HashMap<u32, u32> = code
        .iter()
        .enumerate()
        .map(|(index, decoded)| (decoded.byte_pc, u32::try_from(index).unwrap_or(u32::MAX)))
        .collect();
    let past_end = u32::try_from(code.len()).unwrap_or(u32::MAX);
    let resolve = |target: u32| index_of.get(&target).copied().unwrap_or(past_end);
    for decoded in &mut code {
        match &mut decoded.op {
            Op::Instr(
                Instruction::Jump(t) | Instruction::JumpIfTrue(t) | Instruction::JumpIfFalse(t),
            ) => *t = resolve(*t),
            Op::Super(super_op) => super_op.resolve_targets(&resolve),
            Op::Instr(_) => {}
        }
    }

    PreparedFunction {
        code,
        byte_len: u32::try_from(func.code.len()).unwrap_or(u32::MAX),
    }
}

/// A group `raw[start..start + len]` may be fused only if no jump
/// from outside the group targets an interior instruction.
fn interior_is_safe(
    raw: &[(u32, Instruction)],
    start: usize,
    len: usize,
    target_refs: &HashMap<u32, usize>,
) -> bool {
    for pos in start + 1..start + len {
        let byte_pc = raw[pos].0;
        let total_refs = target_refs.get(&byte_pc).copied().unwrap_or(0);
        if total_refs == 0 {
            continue;
        }
        let internal_refs = raw[start..start + len]
            .iter()
            .filter(|(_, instr)| {
                matches!(
                    instr,
                    Instruction::Jump(t) | Instruction::JumpIfTrue(t) | Instruction::JumpIfFalse(t)
                    if *t == byte_pc
                )
            })
            .count();
        if internal_refs != total_refs {
            return false;
        }
    }
    true
}

/// The constant at `index` if it may be embedded in a
/// superinstruction: materialized and not a string (string
/// constants keep their heap-accounting on the `Const` path).
fn embeddable_constant(constants: &[Option<Value>], index: u32) -> Option<Value> {
    match constants.get(index as usize) {
        Some(Some(value)) if !matches!(value, Value::Str(_)) => Some(value.clone()),
        _ => None,
    }
}

/// The store/return-place tail after a `StoreLocal dst` at
/// `raw[pos]`: `LoadLocal dst; StoreLocal u; LoadLocal u; Return`
/// (length 4, return place `u`) or `LoadLocal dst; Return`
/// (length 2, no return place). The tail consumes the stored
/// value as the function's return value.
fn return_tail(raw: &[(u32, Instruction)], pos: usize, dst: u16) -> Option<(usize, Option<u16>)> {
    let instr = |at: usize| raw.get(at).map(|(_, instr)| *instr);
    if instr(pos) == Some(Instruction::LoadLocal(dst)) {
        if let Some(Instruction::StoreLocal(u)) = instr(pos + 1) {
            if instr(pos + 2) == Some(Instruction::LoadLocal(u))
                && instr(pos + 3) == Some(Instruction::Return)
            {
                return Some((4, Some(u)));
            }
        }
        if instr(pos + 1) == Some(Instruction::Return) {
            return Some((2, None));
        }
    }
    None
}

/// Optional trailing `Jump` after a group ending at `pos`;
/// returns (jump byte target, extra length).
fn trailing_jump(raw: &[(u32, Instruction)], pos: usize) -> (Option<u32>, usize) {
    match raw.get(pos) {
        Some((_, Instruction::Jump(target))) => (Some(*target), 1),
        _ => (None, 0),
    }
}

/// Try to match a superinstruction at `raw[i]`, longest patterns
/// first. Returns the operation, how many raw instructions it
/// consumes, and the executed-instruction count to charge.
#[allow(clippy::too_many_lines)]
fn match_super(
    raw: &[(u32, Instruction)],
    i: usize,
    constants: &[Option<Value>],
) -> Option<(Super, usize, u8)> {
    let instr = |at: usize| raw.get(at).map(|(_, instr)| *instr);
    let count = |len: usize| u8::try_from(len).unwrap_or(u8::MAX);

    // BranchLocalEqConst (9 static, 7 executed on either path).
    if let (
        Some(Instruction::LoadLocal(src)),
        Some(Instruction::Dup),
        Some(Instruction::Const(const_index)),
        Some(Instruction::Binary(BinOp::Eq, TypeTag::Bool)),
        Some(Instruction::JumpIfFalse(ne_arm)),
        Some(Instruction::Pop),
        Some(Instruction::Jump(eq_target)),
        Some(Instruction::Pop),
        Some(Instruction::Jump(ne_target)),
    ) = (
        instr(i),
        instr(i + 1),
        instr(i + 2),
        instr(i + 3),
        instr(i + 4),
        instr(i + 5),
        instr(i + 6),
        instr(i + 7),
        instr(i + 8),
    ) {
        // The JumpIfFalse must land on the second Pop arm.
        if raw.get(i + 7).map(|(byte_pc, _)| *byte_pc) == Some(ne_arm) {
            if let Some(constant @ Value::Bool(_)) = embeddable_constant(constants, const_index) {
                return Some((
                    Super::BranchLocalEqConst {
                        src,
                        constant,
                        eq_target,
                        ne_target,
                    },
                    9,
                    7,
                ));
            }
        }
    }

    // Patterns ending in StoreLocal, with an optional return tail
    // (preferred) or trailing jump. Each arm yields the store-form
    // constructor inputs; handled explicitly per pattern below.
    macro_rules! store_form {
        ($len:expr, $dst:expr, $make_store:expr, $make_return:expr) => {{
            let len = $len;
            let dst = $dst;
            if let Some((tail, return_place)) = return_tail(raw, i + len, dst) {
                let total = len + tail;
                let make_return: &dyn Fn(Option<u16>) -> Super = &$make_return;
                return Some((make_return(return_place), total, count(total)));
            }
            let (jump, extra) = trailing_jump(raw, i + len);
            let total = len + extra;
            let make_store: &dyn Fn(Option<u32>) -> Super = &$make_store;
            return Some((make_store(jump), total, count(total)));
        }};
    }

    // LoadLocal; LoadLocal; Binary; StoreLocal
    if let (
        Some(Instruction::LoadLocal(lhs)),
        Some(Instruction::LoadLocal(rhs)),
        Some(Instruction::Binary(op, tag)),
        Some(Instruction::StoreLocal(dst)),
    ) = (instr(i), instr(i + 1), instr(i + 2), instr(i + 3))
    {
        store_form!(
            4,
            dst,
            |jump| Super::LocalLocalBinaryStore {
                lhs,
                rhs,
                op,
                tag,
                dst,
                jump
            },
            |return_place| Super::LocalLocalBinaryReturn {
                lhs,
                rhs,
                op,
                tag,
                dst: Some(dst),
                return_place
            }
        );
    }
    // LoadLocal; Const; Binary; StoreLocal
    if let (
        Some(Instruction::LoadLocal(src)),
        Some(Instruction::Const(const_index)),
        Some(Instruction::Binary(op, tag)),
        Some(Instruction::StoreLocal(dst)),
    ) = (instr(i), instr(i + 1), instr(i + 2), instr(i + 3))
    {
        if let Some(constant) = embeddable_constant(constants, const_index) {
            store_form!(
                4,
                dst,
                |jump| Super::LocalConstBinaryStore {
                    src,
                    constant: constant.clone(),
                    op,
                    tag,
                    dst,
                    jump
                },
                |return_place| Super::LocalConstBinaryReturn {
                    src,
                    constant: constant.clone(),
                    op,
                    tag,
                    dst: Some(dst),
                    return_place
                }
            );
        }
    }
    // LoadLocal; Call 1; StoreLocal
    if let (
        Some(Instruction::LoadLocal(src)),
        Some(Instruction::Call(function, 1)),
        Some(Instruction::StoreLocal(dst)),
    ) = (instr(i), instr(i + 1), instr(i + 2))
    {
        store_form!(
            3,
            dst,
            |jump| Super::LoadCallStore {
                src,
                function,
                dst,
                jump
            },
            |return_place| Super::LoadCallReturn {
                src,
                function,
                dst: Some(dst),
                return_place
            }
        );
    }
    // Call; StoreLocal
    if let (Some(Instruction::Call(function, argc)), Some(Instruction::StoreLocal(dst))) =
        (instr(i), instr(i + 1))
    {
        store_form!(
            2,
            dst,
            |jump| Super::CallStore {
                function,
                argc,
                dst,
                jump
            },
            |return_place| Super::CallReturn {
                function,
                argc,
                dst: Some(dst),
                return_place
            }
        );
    }
    // Binary; StoreLocal
    if let (Some(Instruction::Binary(op, tag)), Some(Instruction::StoreLocal(dst))) =
        (instr(i), instr(i + 1))
    {
        store_form!(
            2,
            dst,
            |jump| Super::BinaryStore { op, tag, dst, jump },
            |return_place| Super::BinaryReturn {
                op,
                tag,
                dst: Some(dst),
                return_place
            }
        );
    }
    // Const; StoreLocal
    if let (Some(Instruction::Const(const_index)), Some(Instruction::StoreLocal(dst))) =
        (instr(i), instr(i + 1))
    {
        if let Some(value) = embeddable_constant(constants, const_index) {
            store_form!(
                2,
                dst,
                |jump| Super::ConstStore {
                    value: value.clone(),
                    dst,
                    jump
                },
                |return_place| Super::ReturnConst {
                    value: value.clone(),
                    dst: Some(dst),
                    return_place
                }
            );
        }
    }
    // LoadLocal; StoreLocal
    if let (Some(Instruction::LoadLocal(src)), Some(Instruction::StoreLocal(dst))) =
        (instr(i), instr(i + 1))
    {
        store_form!(
            2,
            dst,
            |jump| Super::CopyLocal { src, dst, jump },
            |return_place| Super::ReturnLocal {
                src,
                dst: Some(dst),
                return_place
            }
        );
    }
    // BranchLocalConst: LoadLocal; Const; Binary cmp; JumpIf*
    if let (
        Some(Instruction::LoadLocal(src)),
        Some(Instruction::Const(const_index)),
        Some(Instruction::Binary(op, tag)),
        Some(jump_instr),
    ) = (instr(i), instr(i + 1), instr(i + 2), instr(i + 3))
    {
        let branch = match jump_instr {
            Instruction::JumpIfTrue(target) => Some((target, true)),
            Instruction::JumpIfFalse(target) => Some((target, false)),
            _ => None,
        };
        if let Some((target, jump_if_true)) = branch {
            if matches!(
                op,
                BinOp::Eq | BinOp::NotEq | BinOp::Lt | BinOp::LtEq | BinOp::Gt | BinOp::GtEq
            ) {
                if let Some(constant) = embeddable_constant(constants, const_index) {
                    return Some((
                        Super::BranchLocalConst {
                            src,
                            constant,
                            op,
                            tag,
                            target,
                            jump_if_true,
                        },
                        4,
                        4,
                    ));
                }
            }
        }
    }
    // LoadLocal; LoadLocal; Binary (push)
    if let (
        Some(Instruction::LoadLocal(lhs)),
        Some(Instruction::LoadLocal(rhs)),
        Some(Instruction::Binary(op, tag)),
    ) = (instr(i), instr(i + 1), instr(i + 2))
    {
        return Some((Super::LocalLocalBinary { lhs, rhs, op, tag }, 3, 3));
    }
    // LoadLocal; Const; Binary (push)
    if let (
        Some(Instruction::LoadLocal(src)),
        Some(Instruction::Const(const_index)),
        Some(Instruction::Binary(op, tag)),
    ) = (instr(i), instr(i + 1), instr(i + 2))
    {
        if let Some(constant) = embeddable_constant(constants, const_index) {
            return Some((
                Super::LocalConstBinary {
                    src,
                    constant,
                    op,
                    tag,
                },
                3,
                3,
            ));
        }
    }
    // LoadLocal; Return
    if let (Some(Instruction::LoadLocal(src)), Some(Instruction::Return)) = (instr(i), instr(i + 1))
    {
        return Some((
            Super::ReturnLocal {
                src,
                dst: None,
                return_place: None,
            },
            2,
            2,
        ));
    }
    // Const; Return
    if let (Some(Instruction::Const(const_index)), Some(Instruction::Return)) =
        (instr(i), instr(i + 1))
    {
        if let Some(value) = embeddable_constant(constants, const_index) {
            return Some((
                Super::ReturnConst {
                    value,
                    dst: None,
                    return_place: None,
                },
                2,
                2,
            ));
        }
    }
    None
}
