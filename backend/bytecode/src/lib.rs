//! Bytecode format, compiler and verifier for the NEXA VM
//! (Milestones 7–9; format v2 adds task/channel instructions, a
//! per-function `is_task` flag and the module resource contract;
//! format v3 adds the `Intrinsic` instruction backing the standard
//! library and a `Vector` aggregate kind; format v4 adds closures;
//! format v5 adds the structured-concurrency timeout instructions
//! `ChannelTryRecv`, `ChannelRecvTimeout` and `TaskAwaitTimeout`;
//! format v6 adds the `cpu` instruction budget to the resource
//! contract trailer; format v7 adds trait objects (`MakeDyn` with a
//! vtable constant, `CallVirtual`) and recursive closures
//! (`MakeClosure` carries the self-capture index); format v8 adds
//! owned trait objects (`MakeBoxDyn`) and lazy futures
//! (`MakeFuture`, `FutureSpawn`; `Await` also accepts a future,
//! starting it). Older modules are rejected by the version check.
//!
//! Layout choice: the format and the MIR-to-bytecode compiler live in
//! `backend/bytecode` (next to `backend/llvm`, the other backend), and
//! the interpreter lives in `vm/engine`. Both backends consume the same
//! MIR, so language semantics cannot drift between targets.
//!
//! The binary format (`.nxbc`) is versioned and documented in
//! `specs/bytecode.md`: magic, version, a constant pool, and a function
//! table whose entries carry arity, local count, maximum operand-stack
//! depth, stack-based instruction code and a line table mapping code
//! offsets back to source positions for runtime diagnostics.
//!
//! Diagnostics: `NX0601` unsupported construct for the VM target,
//! `NX0602` malformed bytecode file, `NX0603` bytecode verification
//! failure. (`NX0604` is the VM runtime-error code, in `nexa-vm`.)

mod compile;

pub use compile::{compile_mir, compile_mir_mapped};

use nexa_runtime::ResourceContract;
use nexa_semantic::{FloatTy, IntTy};
use nexa_source::{Diagnostic, Span};
use std::collections::{HashMap, HashSet, VecDeque};
use std::fmt::Write as _;

pub const MAGIC: &[u8; 4] = b"NXBC";
pub const VERSION: u16 = 8;

/// Operand type tag carried by arithmetic/print/cast instructions so the
/// VM applies the exact width, signedness and formatting of the source
/// type. `Other` covers aggregates, references and function values
/// (equality and printing only).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TypeTag {
    Unit,
    Bool,
    Char,
    Str,
    Int(IntTy),
    Float(FloatTy),
    Other,
}

const INT_TAGS: [IntTy; 12] = [
    IntTy::I8,
    IntTy::I16,
    IntTy::I32,
    IntTy::I64,
    IntTy::I128,
    IntTy::Isize,
    IntTy::U8,
    IntTy::U16,
    IntTy::U32,
    IntTy::U64,
    IntTy::U128,
    IntTy::Usize,
];

impl TypeTag {
    #[must_use]
    pub fn encode(self) -> u8 {
        match self {
            Self::Unit => 0,
            Self::Bool => 1,
            Self::Char => 2,
            Self::Str => 3,
            Self::Int(int) => {
                10 + u8::try_from(INT_TAGS.iter().position(|t| *t == int).unwrap_or(0)).unwrap_or(0)
            }
            Self::Float(FloatTy::F32) => 30,
            Self::Float(FloatTy::F64) => 31,
            Self::Other => 40,
        }
    }

    #[must_use]
    pub fn decode(byte: u8) -> Option<Self> {
        Some(match byte {
            0 => Self::Unit,
            1 => Self::Bool,
            2 => Self::Char,
            3 => Self::Str,
            10..=21 => Self::Int(INT_TAGS[usize::from(byte - 10)]),
            30 => Self::Float(FloatTy::F32),
            31 => Self::Float(FloatTy::F64),
            40 => Self::Other,
            _ => return None,
        })
    }
}

impl std::fmt::Display for TypeTag {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unit => f.write_str("Unit"),
            Self::Bool => f.write_str("bool"),
            Self::Char => f.write_str("char"),
            Self::Str => f.write_str("String"),
            Self::Int(int) => f.write_str(int.name()),
            Self::Float(float) => f.write_str(float.name()),
            Self::Other => f.write_str("value"),
        }
    }
}

/// Binary operators in bytecode (short-circuit `&&`/`||` and ranges are
/// lowered to control flow / aggregates before MIR, so they do not
/// appear here).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BinOp {
    Add,
    Sub,
    Mul,
    Div,
    Rem,
    Eq,
    NotEq,
    Lt,
    LtEq,
    Gt,
    GtEq,
    BitAnd,
    BitOr,
    BitXor,
    Shl,
    Shr,
}

impl BinOp {
    #[must_use]
    pub const fn encode(self) -> u8 {
        match self {
            Self::Add => 0,
            Self::Sub => 1,
            Self::Mul => 2,
            Self::Div => 3,
            Self::Rem => 4,
            Self::Eq => 5,
            Self::NotEq => 6,
            Self::Lt => 7,
            Self::LtEq => 8,
            Self::Gt => 9,
            Self::GtEq => 10,
            Self::BitAnd => 11,
            Self::BitOr => 12,
            Self::BitXor => 13,
            Self::Shl => 14,
            Self::Shr => 15,
        }
    }

    #[must_use]
    pub const fn decode(byte: u8) -> Option<Self> {
        Some(match byte {
            0 => Self::Add,
            1 => Self::Sub,
            2 => Self::Mul,
            3 => Self::Div,
            4 => Self::Rem,
            5 => Self::Eq,
            6 => Self::NotEq,
            7 => Self::Lt,
            8 => Self::LtEq,
            9 => Self::Gt,
            10 => Self::GtEq,
            11 => Self::BitAnd,
            12 => Self::BitOr,
            13 => Self::BitXor,
            14 => Self::Shl,
            15 => Self::Shr,
            _ => return None,
        })
    }

    #[must_use]
    pub const fn symbol(self) -> &'static str {
        match self {
            Self::Add => "+",
            Self::Sub => "-",
            Self::Mul => "*",
            Self::Div => "/",
            Self::Rem => "%",
            Self::Eq => "==",
            Self::NotEq => "!=",
            Self::Lt => "<",
            Self::LtEq => "<=",
            Self::Gt => ">",
            Self::GtEq => ">=",
            Self::BitAnd => "&",
            Self::BitOr => "|",
            Self::BitXor => "^",
            Self::Shl => "<<",
            Self::Shr => ">>",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnOp {
    Neg,
    Not,
    BitNot,
}

impl UnOp {
    #[must_use]
    pub const fn encode(self) -> u8 {
        match self {
            Self::Neg => 0,
            Self::Not => 1,
            Self::BitNot => 2,
        }
    }

    #[must_use]
    pub const fn decode(byte: u8) -> Option<Self> {
        Some(match byte {
            0 => Self::Neg,
            1 => Self::Not,
            2 => Self::BitNot,
            _ => return None,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AggregateKind {
    Struct,
    Variant,
    Array,
    Tuple,
    Range,
    RangeInclusive,
    /// `Vector<T>` literal; distinct from `Array` so the VM value is a
    /// growable vector the stdlib intrinsics can push to.
    Vector,
}

impl AggregateKind {
    #[must_use]
    pub const fn encode(self) -> u8 {
        match self {
            Self::Struct => 0,
            Self::Variant => 1,
            Self::Array => 2,
            Self::Tuple => 3,
            Self::Range => 4,
            Self::RangeInclusive => 5,
            Self::Vector => 6,
        }
    }

    #[must_use]
    pub const fn decode(byte: u8) -> Option<Self> {
        Some(match byte {
            0 => Self::Struct,
            1 => Self::Variant,
            2 => Self::Array,
            3 => Self::Tuple,
            4 => Self::Range,
            5 => Self::RangeInclusive,
            6 => Self::Vector,
            _ => return None,
        })
    }
}

/// Generic `Vector<T>` operation (v0.4): the element type is erased;
/// the VM operates on the runtime values directly.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VecOp {
    Len,
    Push,
    Pop,
    Set,
    Swap,
}

impl VecOp {
    #[must_use]
    pub fn encode(self) -> u8 {
        match self {
            Self::Len => 0,
            Self::Push => 1,
            Self::Pop => 2,
            Self::Set => 3,
            Self::Swap => 4,
        }
    }

    #[must_use]
    pub fn decode(byte: u8) -> Option<Self> {
        Some(match byte {
            0 => Self::Len,
            1 => Self::Push,
            2 => Self::Pop,
            3 => Self::Set,
            4 => Self::Swap,
            _ => return None,
        })
    }

    /// Arguments the operation pops (the borrowed vector first).
    #[must_use]
    pub fn argc(self) -> u8 {
        match self {
            Self::Len | Self::Pop => 1,
            Self::Push => 2,
            Self::Set | Self::Swap => 3,
        }
    }
}

/// One stack-machine instruction. Jump operands are absolute byte
/// offsets within the containing function's code.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Instruction {
    /// Push constant pool entry.
    Const(u32),
    /// Push a copy of a local's value (aggregates stay shared; the
    /// compiler emits `DeepClone` after this for Copy aggregates).
    LoadLocal(u16),
    /// Push a local's value and reset the local to `Unit` (move).
    MoveLocal(u16),
    /// Pop into a local.
    StoreLocal(u16),
    Pop,
    Dup,
    /// Deep-copy the aggregate/array on top of the stack.
    DeepClone,
    /// Push a reference to a local's cell (borrow / place address).
    LocalRef(u16),
    /// Pop aggregate-or-reference, push reference to field cell.
    FieldRef(u16),
    /// Pop index, pop array, push reference to element cell.
    IndexRef,
    /// Pop reference, push the same reference (validated).
    DerefRef,
    /// Pop enum value, validate variant index, push it back.
    DowncastRef(u16),
    /// Pop reference, push the referenced value.
    LoadRef,
    /// Pop value, pop reference, store through it.
    StoreRef,
    /// Pop aggregate-or-reference, push field value.
    GetField(u16),
    /// Pop index, pop array/string, push element/char.
    IndexValue,
    /// Pop array/string, push length as `usize`.
    Len,
    /// Pop enum/bool, push variant discriminant as `usize`.
    Discriminant,
    /// Pop index, pop collection, push element (iteration protocol).
    IterElement,
    Binary(BinOp, TypeTag),
    Unary(UnOp, TypeTag),
    Cast(TypeTag, TypeTag),
    Jump(u32),
    JumpIfTrue(u32),
    JumpIfFalse(u32),
    /// Call function table entry with `argc` stack arguments.
    Call(u16, u8),
    /// Call function value below `argc` stack arguments.
    CallIndirect(u8),
    /// Pop return value and return from the current function.
    Return,
    /// Pop `count` fields, push aggregate. `name_const` is a string
    /// constant naming the struct/enum; `variant` is -1 except for
    /// enum variants.
    MakeAggregate {
        kind: AggregateKind,
        name_const: u32,
        variant: i32,
        count: u16,
    },
    /// Pop value, print it with a newline using the tag's formatting.
    Print(TypeTag),
    /// Pop message string, abort with a runtime panic.
    Panic,
    /// Unreachable code reached: runtime trap.
    Trap,
    /// Spawn function table entry as a task with `argc` stack
    /// arguments; push the task handle. Yields to the scheduler.
    Spawn(u16, u8),
    /// Pop task handle, suspend until it completes, push its result.
    /// Panic/cancellation in the task raise `NX0702`/`NX0703` here.
    Await,
    /// Pop milliseconds, suspend the task (virtual clock), push Unit.
    SleepMs,
    /// Yield to the scheduler, push Unit.
    YieldNow,
    /// Push a new unbounded channel.
    ChannelNew,
    /// Pop capacity, push a new bounded channel.
    ChannelBounded,
    /// Pop value, pop channel reference, push `true` if queued.
    /// Suspends while a bounded channel is full; `false` if closed.
    ChannelSend,
    /// Pop channel reference, suspend until a value is available,
    /// push it. Closed-and-empty raises `NX0705`.
    ChannelRecv,
    /// Pop channel reference, close it, push Unit.
    ChannelClose,
    /// Pop channel reference, push a cloned channel handle sharing
    /// the same queue.
    ChannelClone,
    /// Pop task-handle reference, request cancellation, push whether
    /// the task was still unfinished.
    TaskCancel,
    /// Pop task-handle reference, push whether the task finished.
    TaskIsDone,
    /// Call a compiler intrinsic by its index in
    /// `nexa_semantic::intrinsics::INTRINSICS` with `argc` stack
    /// arguments; push its result. These back the standard library
    /// (strings, vectors, IO, filesystem, math, networking).
    Intrinsic(u16, u8),
    /// Pop `captures` values, push a closure value for function `func`
    /// whose environment holds the captures (v0.4 closures).
    MakeClosure {
        func: u16,
        captures: u16,
        /// Capture slot patched with the closure itself after
        /// creation (recursive closure); `None` for plain closures.
        /// Encoded as u16, `0xFFFF` for none. Format v7.
        recursive: Option<u16>,
    },
    /// Pop a borrowed concrete value (reference), push a trait
    /// object `{ data, vtable }`; `vtable_const` is a `VTable`
    /// constant. Format v7.
    MakeDyn {
        vtable_const: u32,
    },
    /// Pop `argc` arguments and the trait object below them, call
    /// vtable slot `slot` with the data reference as first argument,
    /// push the result. Format v7.
    CallVirtual {
        slot: u16,
        argc: u8,
    },
    /// Pop a plain function value, push it as a closure value with no
    /// environment (function-item-to-closure coercion).
    FnToClosure,
    /// Generic `Vector<T>` operation; pops `argc` values (borrowed
    /// vector first), pushes the result (unit for push/set/swap).
    VectorOp(VecOp, u8),
    /// Pop channel reference, push `Option` value without blocking:
    /// `Some(v)` if a value was queued, `None` if empty (including
    /// closed-and-empty). Format v5.
    ChannelTryRecv,
    /// Pop timeout ms, pop channel reference, suspend until a value
    /// is available or the timeout elapses, push `Option` value
    /// (`None` on timeout or closed-and-empty; never `NX0705`).
    /// Format v5.
    ChannelRecvTimeout,
    /// Pop timeout ms, pop owned task handle, suspend until the
    /// task finishes or the timeout elapses, push `Option` result.
    /// On timeout the task is cancelled and the handle consumed.
    /// Panic/cancellation surface as `NX0702`/`NX0703`, like `Await`.
    /// Format v5.
    TaskAwaitTimeout,
    /// Pop an owned concrete value, push an owned trait object
    /// `Box<dyn Trait>` (the value moves into a fresh cell).
    /// Format v8.
    MakeBoxDyn {
        vtable_const: u32,
    },
    /// Capture `argc` stack arguments as a lazy future for task
    /// function entry; push the future. The task is not started
    /// until `Await` or `FutureSpawn`. Format v8.
    MakeFuture(u16, u8),
    /// Pop a lazy future, start it as a task, push the task
    /// handle. Yields to the scheduler like `Spawn`. Format v8.
    FutureSpawn,
}

impl Instruction {
    /// (values popped, values pushed) for stack-depth verification.
    #[must_use]
    pub const fn stack_effect(self) -> (usize, usize) {
        match self {
            Self::Const(_)
            | Self::LoadLocal(_)
            | Self::MoveLocal(_)
            | Self::LocalRef(_)
            | Self::YieldNow
            | Self::ChannelNew => (0, 1),
            Self::StoreLocal(_)
            | Self::Pop
            | Self::JumpIfTrue(_)
            | Self::JumpIfFalse(_)
            | Self::Print(_)
            | Self::Panic
            | Self::Return => (1, 0),
            Self::Dup => (1, 2),
            Self::DeepClone
            | Self::FieldRef(_)
            | Self::DerefRef
            | Self::DowncastRef(_)
            | Self::LoadRef
            | Self::GetField(_)
            | Self::Len
            | Self::Discriminant
            | Self::Unary(..)
            | Self::Cast(..)
            | Self::Await
            | Self::SleepMs
            | Self::ChannelBounded
            | Self::ChannelRecv
            | Self::ChannelClose
            | Self::ChannelClone
            | Self::TaskCancel
            | Self::TaskIsDone
            | Self::ChannelTryRecv
            | Self::FnToClosure
            | Self::FutureSpawn
            | Self::MakeDyn { .. }
            | Self::MakeBoxDyn { .. } => (1, 1),
            Self::IndexRef
            | Self::IndexValue
            | Self::IterElement
            | Self::Binary(..)
            | Self::ChannelSend
            | Self::ChannelRecvTimeout
            | Self::TaskAwaitTimeout => (2, 1),
            Self::StoreRef => (2, 0),
            Self::Jump(_) | Self::Trap => (0, 0),
            Self::Call(_, argc)
            | Self::Spawn(_, argc)
            | Self::MakeFuture(_, argc)
            | Self::Intrinsic(_, argc)
            | Self::VectorOp(_, argc) => (argc as usize, 1),
            Self::CallIndirect(argc) | Self::CallVirtual { argc, .. } => (argc as usize + 1, 1),
            Self::MakeAggregate { count, .. } => (count as usize, 1),
            Self::MakeClosure { captures, .. } => (captures as usize, 1),
        }
    }

    #[must_use]
    pub const fn is_terminal(self) -> bool {
        matches!(
            self,
            Self::Jump(_) | Self::Return | Self::Panic | Self::Trap
        )
    }

    #[allow(clippy::too_many_lines)]
    pub fn encode(self, out: &mut Vec<u8>) {
        match self {
            Self::Const(i) => {
                out.push(0x01);
                out.extend_from_slice(&i.to_le_bytes());
            }
            Self::LoadLocal(i) => push_u16(out, 0x02, i),
            Self::MoveLocal(i) => push_u16(out, 0x03, i),
            Self::StoreLocal(i) => push_u16(out, 0x04, i),
            Self::Pop => out.push(0x05),
            Self::Dup => out.push(0x06),
            Self::DeepClone => out.push(0x07),
            Self::LocalRef(i) => push_u16(out, 0x08, i),
            Self::FieldRef(i) => push_u16(out, 0x09, i),
            Self::IndexRef => out.push(0x0A),
            Self::DerefRef => out.push(0x0B),
            Self::DowncastRef(i) => push_u16(out, 0x0C, i),
            Self::LoadRef => out.push(0x0D),
            Self::StoreRef => out.push(0x0E),
            Self::GetField(i) => push_u16(out, 0x0F, i),
            Self::IndexValue => out.push(0x10),
            Self::Len => out.push(0x11),
            Self::Discriminant => out.push(0x12),
            Self::IterElement => out.push(0x13),
            Self::Binary(op, tag) => {
                out.push(0x14);
                out.push(op.encode());
                out.push(tag.encode());
            }
            Self::Unary(op, tag) => {
                out.push(0x15);
                out.push(op.encode());
                out.push(tag.encode());
            }
            Self::Cast(from, to) => {
                out.push(0x16);
                out.push(from.encode());
                out.push(to.encode());
            }
            Self::Jump(addr) => push_u32(out, 0x17, addr),
            Self::JumpIfTrue(addr) => push_u32(out, 0x18, addr),
            Self::JumpIfFalse(addr) => push_u32(out, 0x19, addr),
            Self::Call(func, argc) => {
                out.push(0x1A);
                out.extend_from_slice(&func.to_le_bytes());
                out.push(argc);
            }
            Self::CallIndirect(argc) => {
                out.push(0x1B);
                out.push(argc);
            }
            Self::Return => out.push(0x1C),
            Self::MakeAggregate {
                kind,
                name_const,
                variant,
                count,
            } => {
                out.push(0x1D);
                out.push(kind.encode());
                out.extend_from_slice(&name_const.to_le_bytes());
                out.extend_from_slice(&variant.to_le_bytes());
                out.extend_from_slice(&count.to_le_bytes());
            }
            Self::Print(tag) => {
                out.push(0x1E);
                out.push(tag.encode());
            }
            Self::Panic => out.push(0x1F),
            Self::Trap => out.push(0x20),
            Self::Spawn(func, argc) => {
                out.push(0x21);
                out.extend_from_slice(&func.to_le_bytes());
                out.push(argc);
            }
            Self::Await => out.push(0x22),
            Self::SleepMs => out.push(0x23),
            Self::YieldNow => out.push(0x24),
            Self::ChannelNew => out.push(0x25),
            Self::ChannelBounded => out.push(0x26),
            Self::ChannelSend => out.push(0x27),
            Self::ChannelRecv => out.push(0x28),
            Self::ChannelClose => out.push(0x29),
            Self::ChannelClone => out.push(0x2A),
            Self::TaskCancel => out.push(0x2B),
            Self::TaskIsDone => out.push(0x2C),
            Self::Intrinsic(id, argc) => {
                out.push(0x2D);
                out.extend_from_slice(&id.to_le_bytes());
                out.push(argc);
            }
            Self::MakeClosure {
                func,
                captures,
                recursive,
            } => {
                out.push(0x2E);
                out.extend_from_slice(&func.to_le_bytes());
                out.extend_from_slice(&captures.to_le_bytes());
                out.extend_from_slice(&recursive.unwrap_or(0xFFFF).to_le_bytes());
            }
            Self::MakeDyn { vtable_const } => {
                out.push(0x34);
                out.extend_from_slice(&vtable_const.to_le_bytes());
            }
            Self::CallVirtual { slot, argc } => {
                out.push(0x35);
                out.extend_from_slice(&slot.to_le_bytes());
                out.push(argc);
            }
            Self::FnToClosure => out.push(0x2F),
            Self::VectorOp(op, argc) => {
                out.push(0x30);
                out.push(op.encode());
                out.push(argc);
            }
            Self::ChannelTryRecv => out.push(0x31),
            Self::ChannelRecvTimeout => out.push(0x32),
            Self::TaskAwaitTimeout => out.push(0x33),
            Self::MakeBoxDyn { vtable_const } => {
                out.push(0x36);
                out.extend_from_slice(&vtable_const.to_le_bytes());
            }
            Self::MakeFuture(func, argc) => {
                out.push(0x37);
                out.extend_from_slice(&func.to_le_bytes());
                out.push(argc);
            }
            Self::FutureSpawn => out.push(0x38),
        }
    }

    /// Decode one instruction at `offset`; returns it and its length.
    ///
    /// # Errors
    /// `NX0602` diagnostic when the bytes are truncated or invalid.
    pub fn decode(code: &[u8], offset: usize) -> Result<(Self, usize), Diagnostic> {
        let mut reader = Reader::new(code, offset);
        let opcode = reader.u8()?;
        let instr = match opcode {
            0x01 => Self::Const(reader.u32()?),
            0x02 => Self::LoadLocal(reader.u16()?),
            0x03 => Self::MoveLocal(reader.u16()?),
            0x04 => Self::StoreLocal(reader.u16()?),
            0x05 => Self::Pop,
            0x06 => Self::Dup,
            0x07 => Self::DeepClone,
            0x08 => Self::LocalRef(reader.u16()?),
            0x09 => Self::FieldRef(reader.u16()?),
            0x0A => Self::IndexRef,
            0x0B => Self::DerefRef,
            0x0C => Self::DowncastRef(reader.u16()?),
            0x0D => Self::LoadRef,
            0x0E => Self::StoreRef,
            0x0F => Self::GetField(reader.u16()?),
            0x10 => Self::IndexValue,
            0x11 => Self::Len,
            0x12 => Self::Discriminant,
            0x13 => Self::IterElement,
            0x14 => Self::Binary(
                BinOp::decode(reader.u8()?)
                    .ok_or_else(|| bad(offset, "invalid binary operator"))?,
                TypeTag::decode(reader.u8()?).ok_or_else(|| bad(offset, "invalid type tag"))?,
            ),
            0x15 => Self::Unary(
                UnOp::decode(reader.u8()?).ok_or_else(|| bad(offset, "invalid unary operator"))?,
                TypeTag::decode(reader.u8()?).ok_or_else(|| bad(offset, "invalid type tag"))?,
            ),
            0x16 => Self::Cast(
                TypeTag::decode(reader.u8()?).ok_or_else(|| bad(offset, "invalid type tag"))?,
                TypeTag::decode(reader.u8()?).ok_or_else(|| bad(offset, "invalid type tag"))?,
            ),
            0x17 => Self::Jump(reader.u32()?),
            0x18 => Self::JumpIfTrue(reader.u32()?),
            0x19 => Self::JumpIfFalse(reader.u32()?),
            0x1A => Self::Call(reader.u16()?, reader.u8()?),
            0x1B => Self::CallIndirect(reader.u8()?),
            0x1C => Self::Return,
            0x1D => Self::MakeAggregate {
                kind: AggregateKind::decode(reader.u8()?)
                    .ok_or_else(|| bad(offset, "invalid aggregate kind"))?,
                name_const: reader.u32()?,
                variant: reader.i32()?,
                count: reader.u16()?,
            },
            0x1E => Self::Print(
                TypeTag::decode(reader.u8()?).ok_or_else(|| bad(offset, "invalid type tag"))?,
            ),
            0x1F => Self::Panic,
            0x20 => Self::Trap,
            0x21 => Self::Spawn(reader.u16()?, reader.u8()?),
            0x22 => Self::Await,
            0x23 => Self::SleepMs,
            0x24 => Self::YieldNow,
            0x25 => Self::ChannelNew,
            0x26 => Self::ChannelBounded,
            0x27 => Self::ChannelSend,
            0x28 => Self::ChannelRecv,
            0x29 => Self::ChannelClose,
            0x2A => Self::ChannelClone,
            0x2B => Self::TaskCancel,
            0x2C => Self::TaskIsDone,
            0x2D => Self::Intrinsic(reader.u16()?, reader.u8()?),
            0x2E => Self::MakeClosure {
                func: reader.u16()?,
                captures: reader.u16()?,
                recursive: match reader.u16()? {
                    0xFFFF => None,
                    index => Some(index),
                },
            },
            0x34 => Self::MakeDyn {
                vtable_const: reader.u32()?,
            },
            0x35 => Self::CallVirtual {
                slot: reader.u16()?,
                argc: reader.u8()?,
            },
            0x2F => Self::FnToClosure,
            0x30 => Self::VectorOp(
                VecOp::decode(reader.u8()?)
                    .ok_or_else(|| bad(offset, "invalid vector operation"))?,
                reader.u8()?,
            ),
            0x31 => Self::ChannelTryRecv,
            0x32 => Self::ChannelRecvTimeout,
            0x33 => Self::TaskAwaitTimeout,
            0x36 => Self::MakeBoxDyn {
                vtable_const: reader.u32()?,
            },
            0x37 => Self::MakeFuture(reader.u16()?, reader.u8()?),
            0x38 => Self::FutureSpawn,
            other => return Err(bad(offset, &format!("unknown opcode 0x{other:02X}"))),
        };
        Ok((instr, reader.pos - offset))
    }
}

fn push_u16(out: &mut Vec<u8>, opcode: u8, value: u16) {
    out.push(opcode);
    out.extend_from_slice(&value.to_le_bytes());
}

fn push_u32(out: &mut Vec<u8>, opcode: u8, value: u32) {
    out.push(opcode);
    out.extend_from_slice(&value.to_le_bytes());
}

fn bad(offset: usize, message: &str) -> Diagnostic {
    let at = u32::try_from(offset).unwrap_or(u32::MAX);
    Diagnostic::error(
        "NX0602",
        format!("malformed bytecode at offset {offset}: {message}"),
        Span::new(at, at.saturating_add(1)),
    )
}

/// Constant pool entry.
#[derive(Debug, Clone, PartialEq)]
pub enum Constant {
    Int {
        magnitude: u128,
        negative: bool,
        tag: TypeTag,
    },
    Float(f64),
    Str(String),
    Char(char),
    Bool(bool),
    Unit,
    /// Function table index, pushed as a function value.
    Function(u32),
    /// Trait-object vtable: function table indices in trait
    /// declaration order. Format v7.
    VTable(Vec<u32>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LineEntry {
    pub offset: u32,
    pub line: u32,
    pub column: u32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Function {
    pub name: String,
    /// Declared with `task fn`; only task functions may be spawned.
    pub is_task: bool,
    pub arity: u16,
    pub locals: u16,
    pub max_stack: u16,
    pub code: Vec<u8>,
    pub lines: Vec<LineEntry>,
}

impl Function {
    /// Source position for a code offset (nearest preceding entry).
    #[must_use]
    pub fn line_at(&self, offset: u32) -> Option<(u32, u32)> {
        self.lines
            .iter()
            .rev()
            .find(|entry| entry.offset <= offset)
            .map(|entry| (entry.line, entry.column))
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Module {
    pub name: String,
    pub constants: Vec<Constant>,
    pub functions: Vec<Function>,
    pub entry: Option<u32>,
    /// Merged `resource` contract the VM must enforce (Milestone 8).
    pub resources: ResourceContract,
}

const MAX_COUNT: u32 = 1_000_000;
const MAX_STRING: u32 = 16 * 1024 * 1024;
const MAX_CODE: u32 = 64 * 1024 * 1024;

struct Reader<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    fn new(bytes: &'a [u8], pos: usize) -> Self {
        Self { bytes, pos }
    }

    fn take(&mut self, count: usize) -> Result<&'a [u8], Diagnostic> {
        let end = self
            .pos
            .checked_add(count)
            .filter(|end| *end <= self.bytes.len())
            .ok_or_else(|| bad(self.pos, "unexpected end of data"))?;
        let slice = &self.bytes[self.pos..end];
        self.pos = end;
        Ok(slice)
    }

    fn u8(&mut self) -> Result<u8, Diagnostic> {
        Ok(self.take(1)?[0])
    }

    fn u16(&mut self) -> Result<u16, Diagnostic> {
        Ok(u16::from_le_bytes(
            self.take(2)?.try_into().unwrap_or([0; 2]),
        ))
    }

    fn u32(&mut self) -> Result<u32, Diagnostic> {
        Ok(u32::from_le_bytes(
            self.take(4)?.try_into().unwrap_or([0; 4]),
        ))
    }

    fn i32(&mut self) -> Result<i32, Diagnostic> {
        Ok(i32::from_le_bytes(
            self.take(4)?.try_into().unwrap_or([0; 4]),
        ))
    }

    fn u128(&mut self) -> Result<u128, Diagnostic> {
        Ok(u128::from_le_bytes(
            self.take(16)?.try_into().unwrap_or([0; 16]),
        ))
    }

    fn f64(&mut self) -> Result<f64, Diagnostic> {
        Ok(f64::from_bits(u64::from_le_bytes(
            self.take(8)?.try_into().unwrap_or([0; 8]),
        )))
    }

    fn count(&mut self, what: &str) -> Result<usize, Diagnostic> {
        let value = self.u32()?;
        if value > MAX_COUNT {
            return Err(bad(self.pos, &format!("{what} count {value} is too large")));
        }
        Ok(value as usize)
    }

    fn string(&mut self) -> Result<String, Diagnostic> {
        let len = self.u32()?;
        if len > MAX_STRING {
            return Err(bad(self.pos, "string is too large"));
        }
        let bytes = self.take(len as usize)?;
        String::from_utf8(bytes.to_vec()).map_err(|_| bad(self.pos, "string is not valid UTF-8"))
    }
}

fn write_string(out: &mut Vec<u8>, value: &str) {
    out.extend_from_slice(&u32::try_from(value.len()).unwrap_or(u32::MAX).to_le_bytes());
    out.extend_from_slice(value.as_bytes());
}

impl Module {
    #[must_use]
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(MAGIC);
        out.extend_from_slice(&VERSION.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes()); // flags
        write_string(&mut out, &self.name);
        out.extend_from_slice(
            &u32::try_from(self.constants.len())
                .unwrap_or(u32::MAX)
                .to_le_bytes(),
        );
        for constant in &self.constants {
            match constant {
                Constant::Int {
                    magnitude,
                    negative,
                    tag,
                } => {
                    out.push(1);
                    out.extend_from_slice(&magnitude.to_le_bytes());
                    out.push(u8::from(*negative));
                    out.push(tag.encode());
                }
                Constant::Float(value) => {
                    out.push(2);
                    out.extend_from_slice(&value.to_bits().to_le_bytes());
                }
                Constant::Str(value) => {
                    out.push(3);
                    write_string(&mut out, value);
                }
                Constant::Char(c) => {
                    out.push(4);
                    out.extend_from_slice(&(*c as u32).to_le_bytes());
                }
                Constant::Bool(value) => {
                    out.push(5);
                    out.push(u8::from(*value));
                }
                Constant::Unit => out.push(6),
                Constant::Function(index) => {
                    out.push(7);
                    out.extend_from_slice(&index.to_le_bytes());
                }
                Constant::VTable(entries) => {
                    out.push(8);
                    out.extend_from_slice(
                        &u32::try_from(entries.len())
                            .unwrap_or(u32::MAX)
                            .to_le_bytes(),
                    );
                    for entry in entries {
                        out.extend_from_slice(&entry.to_le_bytes());
                    }
                }
            }
        }
        out.extend_from_slice(
            &u32::try_from(self.functions.len())
                .unwrap_or(u32::MAX)
                .to_le_bytes(),
        );
        for function in &self.functions {
            write_string(&mut out, &function.name);
            out.push(u8::from(function.is_task));
            out.extend_from_slice(&function.arity.to_le_bytes());
            out.extend_from_slice(&function.locals.to_le_bytes());
            out.extend_from_slice(&function.max_stack.to_le_bytes());
            out.extend_from_slice(
                &u32::try_from(function.code.len())
                    .unwrap_or(u32::MAX)
                    .to_le_bytes(),
            );
            out.extend_from_slice(&function.code);
            out.extend_from_slice(
                &u32::try_from(function.lines.len())
                    .unwrap_or(u32::MAX)
                    .to_le_bytes(),
            );
            for entry in &function.lines {
                out.extend_from_slice(&entry.offset.to_le_bytes());
                out.extend_from_slice(&entry.line.to_le_bytes());
                out.extend_from_slice(&entry.column.to_le_bytes());
            }
        }
        out.extend_from_slice(&self.entry.unwrap_or(u32::MAX).to_le_bytes());
        for limit in [
            self.resources.memory_bytes,
            self.resources.cpu_cores,
            self.resources.timeout_ms,
            self.resources.cpu_instructions,
        ] {
            out.extend_from_slice(&limit.unwrap_or(u64::MAX).to_le_bytes());
        }
        out
    }

    /// Decode a `.nxbc` file. Structural problems are `NX0602`; run
    /// [`verify`] afterwards for semantic checks (`NX0603`).
    ///
    /// # Errors
    /// Returns the first structural diagnostic encountered.
    pub fn decode(bytes: &[u8]) -> Result<Self, Diagnostic> {
        let mut reader = Reader::new(bytes, 0);
        if reader.take(4)? != MAGIC {
            return Err(bad(0, "bad magic (not a NEXA bytecode file)"));
        }
        let version = reader.u16()?;
        if version != VERSION {
            return Err(bad(
                4,
                &format!("unsupported bytecode version {version} (expected {VERSION})"),
            ));
        }
        let _flags = reader.u16()?;
        let name = reader.string()?;
        let constant_count = reader.count("constant")?;
        let mut constants = Vec::with_capacity(constant_count);
        for _ in 0..constant_count {
            let at = reader.pos;
            constants.push(match reader.u8()? {
                1 => Constant::Int {
                    magnitude: reader.u128()?,
                    negative: reader.u8()? != 0,
                    tag: TypeTag::decode(reader.u8()?)
                        .ok_or_else(|| bad(at, "invalid integer constant tag"))?,
                },
                2 => Constant::Float(reader.f64()?),
                3 => Constant::Str(reader.string()?),
                4 => Constant::Char(
                    char::from_u32(reader.u32()?)
                        .ok_or_else(|| bad(at, "invalid char constant"))?,
                ),
                5 => Constant::Bool(reader.u8()? != 0),
                6 => Constant::Unit,
                7 => Constant::Function(reader.u32()?),
                8 => {
                    let count = reader.count("vtable")?;
                    let mut entries = Vec::with_capacity(count);
                    for _ in 0..count {
                        entries.push(reader.u32()?);
                    }
                    Constant::VTable(entries)
                }
                other => return Err(bad(at, &format!("unknown constant tag {other}"))),
            });
        }
        let function_count = reader.count("function")?;
        let mut functions = Vec::with_capacity(function_count);
        for _ in 0..function_count {
            let fname = reader.string()?;
            let is_task = reader.u8()? != 0;
            let arity = reader.u16()?;
            let locals = reader.u16()?;
            let max_stack = reader.u16()?;
            let code_len = reader.u32()?;
            if code_len > MAX_CODE {
                return Err(bad(reader.pos, "function code is too large"));
            }
            let code = reader.take(code_len as usize)?.to_vec();
            let line_count = reader.count("line table")?;
            let mut lines = Vec::with_capacity(line_count);
            for _ in 0..line_count {
                lines.push(LineEntry {
                    offset: reader.u32()?,
                    line: reader.u32()?,
                    column: reader.u32()?,
                });
            }
            functions.push(Function {
                name: fname,
                is_task,
                arity,
                locals,
                max_stack,
                code,
                lines,
            });
        }
        let entry_raw = reader.u32()?;
        let mut limits = [None, None, None, None];
        for limit in &mut limits {
            let raw = u64::from_le_bytes(reader.take(8)?.try_into().unwrap_or([0; 8]));
            *limit = (raw != u64::MAX).then_some(raw);
        }
        if reader.pos != bytes.len() {
            return Err(bad(reader.pos, "trailing bytes after module"));
        }
        Ok(Self {
            name,
            constants,
            functions,
            entry: (entry_raw != u32::MAX).then_some(entry_raw),
            resources: ResourceContract {
                memory_bytes: limits[0],
                cpu_cores: limits[1],
                timeout_ms: limits[2],
                cpu_instructions: limits[3],
            },
        })
    }

    /// Human-readable disassembly for tests and debugging.
    #[must_use]
    pub fn disassemble(&self) -> String {
        let mut out = String::new();
        let _ = writeln!(
            out,
            "module {} (bytecode v{VERSION}, {} constants, {} functions)",
            self.name,
            self.constants.len(),
            self.functions.len()
        );
        for (index, constant) in self.constants.iter().enumerate() {
            let _ = writeln!(out, "  const {index}: {constant:?}");
        }
        for (index, function) in self.functions.iter().enumerate() {
            let _ = writeln!(
                out,
                "fn {} #{} (arity {}, locals {}, max_stack {}){}",
                function.name,
                index,
                function.arity,
                function.locals,
                function.max_stack,
                if self.entry == Some(u32::try_from(index).unwrap_or(u32::MAX)) {
                    " [entry]"
                } else if function.is_task {
                    " [task]"
                } else {
                    ""
                }
            );
            let mut offset = 0usize;
            while offset < function.code.len() {
                match Instruction::decode(&function.code, offset) {
                    Ok((instr, len)) => {
                        let _ = writeln!(out, "  {offset:04}: {instr:?}");
                        offset += len;
                    }
                    Err(diag) => {
                        let _ = writeln!(out, "  {offset:04}: <{}>", diag.message);
                        break;
                    }
                }
            }
        }
        out
    }
}

fn verify_error(function: &str, offset: usize, message: &str) -> Diagnostic {
    let at = u32::try_from(offset).unwrap_or(u32::MAX);
    Diagnostic::error(
        "NX0603",
        format!("bytecode verification failed in `{function}` at offset {offset}: {message}"),
        Span::new(at, at.saturating_add(1)),
    )
}

/// Verify a module before execution: index bounds, jump targets on
/// instruction boundaries, call arity, and operand-stack depth
/// consistency at every join (abstract interpretation over the CFG).
/// Malformed modules are rejected; the VM never has to trust them.
///
/// # Errors
/// Returns every verification diagnostic found (at least one).
pub fn verify(module: &Module) -> Result<(), Vec<Diagnostic>> {
    let mut diagnostics = Vec::new();
    if let Some(entry) = module.entry {
        match module.functions.get(entry as usize) {
            None => diagnostics.push(verify_error(
                "<module>",
                0,
                &format!("entry function index {entry} is out of range"),
            )),
            Some(function) if function.arity != 0 => diagnostics.push(verify_error(
                &function.name,
                0,
                "entry function must take no arguments",
            )),
            Some(_) => {}
        }
    }
    for (index, constant) in module.constants.iter().enumerate() {
        if let Constant::VTable(entries) = constant {
            for entry in entries {
                if *entry as usize >= module.functions.len() {
                    diagnostics.push(verify_error(
                        "<module>",
                        index,
                        &format!("vtable entry function {entry} is out of range"),
                    ));
                }
            }
        }
        if let Constant::Function(func) = constant {
            if *func as usize >= module.functions.len() {
                diagnostics.push(verify_error(
                    "<module>",
                    index,
                    &format!("function constant {func} is out of range"),
                ));
            }
        }
    }
    for function in &module.functions {
        verify_function(module, function, &mut diagnostics);
    }
    if diagnostics.is_empty() {
        Ok(())
    } else {
        Err(diagnostics)
    }
}

#[allow(clippy::too_many_lines)]
fn verify_function(module: &Module, function: &Function, diagnostics: &mut Vec<Diagnostic>) {
    if function.code.is_empty() {
        diagnostics.push(verify_error(&function.name, 0, "function has no code"));
        return;
    }
    if function.arity > function.locals {
        diagnostics.push(verify_error(
            &function.name,
            0,
            &format!(
                "arity {} exceeds local count {}",
                function.arity, function.locals
            ),
        ));
    }
    for entry in &function.lines {
        if entry.offset as usize >= function.code.len() {
            diagnostics.push(verify_error(
                &function.name,
                entry.offset as usize,
                "line table offset is outside the code",
            ));
        }
    }
    // Decode everything first: boundaries + index checks (also for
    // unreachable code, so corrupt bytes are never silently carried).
    let mut instructions: Vec<(usize, Instruction, usize)> = Vec::new();
    let mut boundaries: HashSet<usize> = HashSet::new();
    let mut offset = 0usize;
    while offset < function.code.len() {
        match Instruction::decode(&function.code, offset) {
            Ok((instr, len)) => {
                boundaries.insert(offset);
                check_indices(module, function, offset, instr, diagnostics);
                instructions.push((offset, instr, len));
                offset += len;
            }
            Err(diag) => {
                diagnostics.push(verify_error(&function.name, offset, &diag.message));
                return;
            }
        }
    }
    let by_offset: HashMap<usize, (Instruction, usize)> = instructions
        .iter()
        .map(|(at, instr, len)| (*at, (*instr, *len)))
        .collect();
    for (at, instr, _) in &instructions {
        let targets: Vec<u32> = match instr {
            Instruction::Jump(t) | Instruction::JumpIfTrue(t) | Instruction::JumpIfFalse(t) => {
                vec![*t]
            }
            _ => Vec::new(),
        };
        for target in targets {
            if !boundaries.contains(&(target as usize)) {
                diagnostics.push(verify_error(
                    &function.name,
                    *at,
                    &format!("jump target {target} is not an instruction boundary"),
                ));
            }
        }
    }
    // Stack-depth abstract interpretation from offset 0.
    let mut depths: HashMap<usize, usize> = HashMap::new();
    let mut worklist: VecDeque<usize> = VecDeque::new();
    depths.insert(0, 0);
    worklist.push_back(0);
    let mut max_depth = 0usize;
    while let Some(at) = worklist.pop_front() {
        let Some(&(instr, len)) = by_offset.get(&at) else {
            continue;
        };
        let depth = depths[&at];
        let (pops, pushes) = instr.stack_effect();
        if depth < pops {
            diagnostics.push(verify_error(
                &function.name,
                at,
                &format!(
                    "operand stack underflow: instruction needs {pops} value(s), depth is {depth}"
                ),
            ));
            continue;
        }
        if instr == Instruction::Return && depth != 1 {
            diagnostics.push(verify_error(
                &function.name,
                at,
                &format!("return expects exactly 1 value on the stack, depth is {depth}"),
            ));
        }
        let next_depth = depth - pops + pushes;
        max_depth = max_depth.max(depth).max(next_depth);
        let mut successors: Vec<usize> = Vec::new();
        match instr {
            Instruction::Jump(target) => successors.push(target as usize),
            Instruction::JumpIfTrue(target) | Instruction::JumpIfFalse(target) => {
                successors.push(target as usize);
                successors.push(at + len);
            }
            Instruction::Return | Instruction::Panic | Instruction::Trap => {}
            _ => successors.push(at + len),
        }
        for successor in successors {
            if successor >= function.code.len() {
                diagnostics.push(verify_error(
                    &function.name,
                    at,
                    "control flow falls off the end of the function",
                ));
                continue;
            }
            match depths.get(&successor) {
                None => {
                    depths.insert(successor, next_depth);
                    worklist.push_back(successor);
                }
                Some(&known) if known != next_depth => {
                    diagnostics.push(verify_error(
                        &function.name,
                        successor,
                        &format!(
                            "inconsistent operand stack depth at join: {known} vs {next_depth}"
                        ),
                    ));
                }
                Some(_) => {}
            }
        }
    }
    if max_depth > usize::from(function.max_stack) {
        diagnostics.push(verify_error(
            &function.name,
            0,
            &format!(
                "declared max_stack {} is below the required depth {max_depth}",
                function.max_stack
            ),
        ));
    }
}

#[allow(clippy::too_many_lines)]
fn check_indices(
    module: &Module,
    function: &Function,
    offset: usize,
    instr: Instruction,
    diagnostics: &mut Vec<Diagnostic>,
) {
    let mut push = |message: String| {
        diagnostics.push(verify_error(&function.name, offset, &message));
    };
    match instr {
        Instruction::Const(index) => {
            if index as usize >= module.constants.len() {
                push(format!("constant index {index} is out of range"));
            }
        }
        Instruction::LoadLocal(i)
        | Instruction::MoveLocal(i)
        | Instruction::StoreLocal(i)
        | Instruction::LocalRef(i) => {
            if i >= function.locals {
                push(format!(
                    "local index {i} is out of range ({} locals)",
                    function.locals
                ));
            }
        }
        Instruction::Call(func, argc) => match module.functions.get(usize::from(func)) {
            None => push(format!("call target function {func} is out of range")),
            Some(callee) if callee.arity != u16::from(argc) => push(format!(
                "call to `{}` passes {argc} argument(s) but it takes {}",
                callee.name, callee.arity
            )),
            Some(_) => {}
        },
        Instruction::Spawn(func, argc) | Instruction::MakeFuture(func, argc) => {
            match module.functions.get(usize::from(func)) {
                None => push(format!("spawn target function {func} is out of range")),
                Some(callee) => {
                    if !callee.is_task {
                        push(format!(
                            "spawn target `{}` is not a task function",
                            callee.name
                        ));
                    }
                    if callee.arity != u16::from(argc) {
                        push(format!(
                            "spawn of `{}` passes {argc} argument(s) but it takes {}",
                            callee.name, callee.arity
                        ));
                    }
                }
            }
        }
        Instruction::Intrinsic(id, argc) => {
            match nexa_semantic::intrinsics::INTRINSICS.get(usize::from(id)) {
                None => push(format!("intrinsic id {id} is out of range")),
                Some(intrinsic) if intrinsic.params.len() != usize::from(argc) => push(format!(
                    "intrinsic `{}` takes {} argument(s), got {argc}",
                    intrinsic.name,
                    intrinsic.params.len()
                )),
                Some(_) => {}
            }
        }
        Instruction::MakeClosure {
            func,
            captures,
            recursive,
        } => {
            if usize::from(func) >= module.functions.len() {
                push(format!("closure function {func} is out of range"));
            }
            if let Some(index) = recursive {
                if index >= captures {
                    push(format!(
                        "recursive capture index {index} is out of range ({captures} captures)"
                    ));
                }
            }
        }
        Instruction::MakeDyn { vtable_const } | Instruction::MakeBoxDyn { vtable_const } => {
            match module.constants.get(vtable_const as usize) {
                Some(Constant::VTable(_)) => {}
                _ => push(format!(
                    "MakeDyn constant {vtable_const} is not a vtable constant"
                )),
            }
        }
        Instruction::CallVirtual { slot, .. } => {
            // The receiver's vtable is a runtime value, so the slot
            // can only be bounded by the largest vtable in the
            // module here; the VM checks the exact slot and arity.
            let max_vtable = module
                .constants
                .iter()
                .filter_map(|c| match c {
                    Constant::VTable(entries) => Some(entries.len()),
                    _ => None,
                })
                .max();
            match max_vtable {
                None => push("CallVirtual with no vtable constant in the module".to_owned()),
                Some(max) if usize::from(slot) >= max => push(format!(
                    "CallVirtual slot {slot} is out of range (largest vtable has {max} entries)"
                )),
                Some(_) => {}
            }
        }
        Instruction::VectorOp(op, argc) => {
            if argc != op.argc() {
                push(format!(
                    "vector operation {op:?} takes {} argument(s), got {argc}",
                    op.argc()
                ));
            }
        }
        Instruction::MakeAggregate { name_const, .. } => {
            match module.constants.get(name_const as usize) {
                Some(Constant::Str(_)) => {}
                _ => push(format!(
                    "aggregate name constant {name_const} is not a string constant"
                )),
            }
        }
        _ => {}
    }
}

/// Compute the maximum operand-stack depth of a function's code, for
/// the compiler to fill `max_stack`. Returns 0 for undecodable code
/// (the verifier reports the real problem).
#[must_use]
pub fn compute_max_stack(code: &[u8]) -> u16 {
    let mut by_offset: HashMap<usize, (Instruction, usize)> = HashMap::new();
    let mut offset = 0usize;
    while offset < code.len() {
        match Instruction::decode(code, offset) {
            Ok((instr, len)) => {
                by_offset.insert(offset, (instr, len));
                offset += len;
            }
            Err(_) => return 0,
        }
    }
    let mut depths: HashMap<usize, usize> = HashMap::new();
    let mut worklist: VecDeque<usize> = VecDeque::new();
    if by_offset.contains_key(&0) {
        depths.insert(0, 0);
        worklist.push_back(0);
    }
    let mut max_depth = 0usize;
    while let Some(at) = worklist.pop_front() {
        let (instr, len) = by_offset[&at];
        let depth = depths[&at];
        let (pops, pushes) = instr.stack_effect();
        let next_depth = depth.saturating_sub(pops) + pushes;
        max_depth = max_depth.max(depth).max(next_depth);
        let successors: Vec<usize> = match instr {
            Instruction::Jump(target) => vec![target as usize],
            Instruction::JumpIfTrue(target) | Instruction::JumpIfFalse(target) => {
                vec![target as usize, at + len]
            }
            Instruction::Return | Instruction::Panic | Instruction::Trap => Vec::new(),
            _ => vec![at + len],
        };
        for successor in successors {
            if by_offset.contains_key(&successor) && !depths.contains_key(&successor) {
                depths.insert(successor, next_depth);
                worklist.push_back(successor);
            }
        }
    }
    u16::try_from(max_depth).unwrap_or(u16::MAX)
}
