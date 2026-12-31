//! Resolved types produced by semantic analysis.
//!
//! [`Ty::Unknown`] is the error-recovery type: it is compatible with every
//! type so one mistake produces one diagnostic instead of a cascade.

use std::fmt;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum IntTy {
    I8,
    I16,
    I32,
    I64,
    I128,
    Isize,
    U8,
    U16,
    U32,
    U64,
    U128,
    Usize,
}

impl IntTy {
    #[must_use]
    pub fn from_name(name: &str) -> Option<Self> {
        Some(match name {
            "i8" => Self::I8,
            "i16" => Self::I16,
            "i32" => Self::I32,
            "i64" => Self::I64,
            "i128" => Self::I128,
            "isize" => Self::Isize,
            "u8" => Self::U8,
            "u16" => Self::U16,
            "u32" => Self::U32,
            "u64" => Self::U64,
            "u128" => Self::U128,
            "usize" => Self::Usize,
            _ => return None,
        })
    }

    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::I8 => "i8",
            Self::I16 => "i16",
            Self::I32 => "i32",
            Self::I64 => "i64",
            Self::I128 => "i128",
            Self::Isize => "isize",
            Self::U8 => "u8",
            Self::U16 => "u16",
            Self::U32 => "u32",
            Self::U64 => "u64",
            Self::U128 => "u128",
            Self::Usize => "usize",
        }
    }

    #[must_use]
    pub const fn is_signed(self) -> bool {
        matches!(
            self,
            Self::I8 | Self::I16 | Self::I32 | Self::I64 | Self::I128 | Self::Isize
        )
    }

    /// Bit width. `isize`/`usize` are modeled as 64-bit (the reference
    /// platforms); target-specific widths arrive with the backends.
    #[must_use]
    pub const fn bits(self) -> u32 {
        match self {
            Self::I8 | Self::U8 => 8,
            Self::I16 | Self::U16 => 16,
            Self::I32 | Self::U32 => 32,
            Self::I64 | Self::U64 | Self::Isize | Self::Usize => 64,
            Self::I128 | Self::U128 => 128,
        }
    }

    /// Largest magnitude a literal of this type may have. With `negated`,
    /// signed types allow one more (e.g. `-128i8`).
    #[must_use]
    pub fn max_magnitude(self, negated: bool) -> u128 {
        let bits = self.bits();
        if self.is_signed() {
            if negated {
                1u128 << (bits - 1)
            } else {
                (1u128 << (bits - 1)) - 1
            }
        } else if bits >= 128 {
            u128::MAX
        } else {
            (1u128 << bits) - 1
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FloatTy {
    F32,
    F64,
}

impl FloatTy {
    #[must_use]
    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            "f32" => Some(Self::F32),
            "f64" => Some(Self::F64),
            _ => None,
        }
    }

    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::F32 => "f32",
            Self::F64 => "f64",
        }
    }
}

/// A resolved type.
#[derive(Debug, Clone, PartialEq)]
pub enum Ty {
    /// Error recovery; compatible with everything.
    Unknown,
    Unit,
    Bool,
    Char,
    Str,
    Int(IntTy),
    Float(FloatTy),
    /// Struct, enum, generic parameter, or builtin generic
    /// (`Option<T>`, `Result<T, E>`, `Vector<T>`, `Array<T, N>` is
    /// represented as [`Ty::Array`] instead).
    Named {
        name: String,
        args: Vec<Ty>,
    },
    Reference {
        mutable: bool,
        inner: Box<Ty>,
    },
    Tuple(Vec<Ty>),
    Array {
        element: Box<Ty>,
        len: Option<u64>,
    },
    /// `a..b` (`inclusive: false`) / `a..=b` (`inclusive: true`) over
    /// an integer element type. Inclusivity is part of the type so a
    /// range stored in a variable iterates the same way as the
    /// literal expression that produced it. Spelled `Range<T>` /
    /// `RangeInclusive<T>` in annotations.
    Range {
        element: Box<Ty>,
        inclusive: bool,
    },
    /// Handle returned by `spawn`; `await` yields the inner type.
    TaskHandle(Box<Ty>),
    /// A function value (only produced for paths naming functions).
    Fn {
        params: Vec<Ty>,
        ret: Box<Ty>,
        is_task: bool,
    },
    /// Raw pointer `*const T` / `*mut T` (FFI). Copy, nullable, and only
    /// dereferenceable inside `unsafe`.
    Pointer {
        mutable: bool,
        inner: Box<Ty>,
    },
    /// Function pointer value, optionally with the C ABI.
    FnPointer {
        extern_c: bool,
        params: Vec<Ty>,
        ret: Box<Ty>,
    },
    /// Trait-object pointee `dyn Trait`; only valid under a reference
    /// (`&dyn Trait`, a fat pointer `{ data, vtable }`) or inside
    /// `Box<dyn Trait>` (the same fat pointer, but the data pointer
    /// owns a heap allocation that drop frees through the vtable).
    Dyn(String),
}

impl Ty {
    #[must_use]
    pub const fn is_unknown(&self) -> bool {
        matches!(self, Self::Unknown)
    }

    /// True if this type mentions `Unknown` anywhere (used to suppress
    /// cascade errors after an earlier failure).
    #[must_use]
    pub fn contains_unknown(&self) -> bool {
        match self {
            Self::Unknown => true,
            Self::Named { args, .. } => args.iter().any(Self::contains_unknown),
            Self::Reference { inner, .. }
            | Self::Pointer { inner, .. }
            | Self::Array { element: inner, .. }
            | Self::Range { element: inner, .. }
            | Self::TaskHandle(inner) => inner.contains_unknown(),
            Self::Tuple(items) => items.iter().any(Self::contains_unknown),
            Self::Fn { params, ret, .. } | Self::FnPointer { params, ret, .. } => {
                params.iter().any(Self::contains_unknown) || ret.contains_unknown()
            }
            _ => false,
        }
    }

    /// True if this type mentions a trait object anywhere.
    #[must_use]
    pub fn contains_dyn(&self) -> bool {
        match self {
            Self::Dyn(_) => true,
            Self::Named { args, .. } => args.iter().any(Self::contains_dyn),
            Self::Reference { inner, .. }
            | Self::Pointer { inner, .. }
            | Self::Array { element: inner, .. }
            | Self::Range { element: inner, .. }
            | Self::TaskHandle(inner) => inner.contains_dyn(),
            Self::Tuple(items) => items.iter().any(Self::contains_dyn),
            Self::Fn { params, ret, .. } | Self::FnPointer { params, ret, .. } => {
                params.iter().any(Self::contains_dyn) || ret.contains_dyn()
            }
            _ => false,
        }
    }

    /// `Box<dyn Trait>`: the trait name, if this is an owned trait
    /// object type.
    #[must_use]
    pub fn box_dyn_trait(&self) -> Option<&str> {
        match self {
            Self::Named { name, args } if name == "Box" => match args.first() {
                Some(Self::Dyn(trait_name)) => Some(trait_name),
                _ => None,
            },
            _ => None,
        }
    }

    #[must_use]
    pub fn is_box_dyn(&self) -> bool {
        self.box_dyn_trait().is_some()
    }

    /// `Future<T>`: the payload type, if this is a lazy future.
    #[must_use]
    pub fn future_payload(&self) -> Option<&Ty> {
        match self {
            Self::Named { name, args } if name == "Future" => args.first(),
            _ => None,
        }
    }

    #[must_use]
    pub fn is_future(&self) -> bool {
        self.future_payload().is_some()
    }

    #[must_use]
    pub const fn is_integer(&self) -> bool {
        matches!(self, Self::Int(_))
    }

    #[must_use]
    pub const fn is_float(&self) -> bool {
        matches!(self, Self::Float(_))
    }

    #[must_use]
    pub const fn is_numeric(&self) -> bool {
        self.is_integer() || self.is_float()
    }

    /// Types that may appear on both sides of `==` / `!=`.
    #[must_use]
    pub fn is_equatable(&self) -> bool {
        match self {
            Self::Range { .. } | Self::TaskHandle(_) | Self::Dyn(_) => false,
            Self::Reference { inner, .. } if matches!(&**inner, Self::Dyn(_)) => false,
            Self::Named { name, .. } if name == "Future" => false,
            // Closures capture an environment; they have no equality.
            // Only thin `extern "C"` function pointers compare.
            Self::FnPointer { extern_c, .. } => *extern_c,
            Self::Named { name, .. } => name != "Channel",
            _ => true,
        }
    }

    #[must_use]
    pub const fn is_pointer(&self) -> bool {
        matches!(self, Self::Pointer { .. })
    }

    /// Types that may be ordered with `<`, `<=`, `>`, `>=`.
    #[must_use]
    pub const fn is_orderable(&self) -> bool {
        matches!(
            self,
            Self::Int(_) | Self::Float(_) | Self::Char | Self::Str | Self::Pointer { .. }
        )
    }

    /// Compatibility for assignment/argument/return checking. There are no
    /// implicit conversions; `Unknown` matches anything to stop cascades,
    /// and `&mut T` may be used where `&T` is expected.
    #[must_use]
    pub fn compatible_with(&self, expected: &Ty) -> bool {
        if self.contains_unknown() || expected.contains_unknown() {
            return true;
        }
        match (self, expected) {
            (
                Self::Reference {
                    mutable: true,
                    inner: a,
                },
                Self::Reference {
                    mutable: false,
                    inner: b,
                },
            ) => a.compatible_with(b),
            // A NEXA function item coerces to a function pointer with the
            // same signature (callback support); `*mut T` coerces to
            // `*const T`; any pointer coerces to/from `*const Unit` /
            // `*mut Unit` (the C `void*` spelling) only via explicit cast,
            // so that is deliberately NOT implicit here.
            (
                Self::Fn {
                    params: a, ret: ra, ..
                },
                Self::FnPointer {
                    params: b, ret: rb, ..
                },
            ) => {
                a.len() == b.len()
                    && a.iter().zip(b.iter()).all(|(x, y)| x.compatible_with(y))
                    && ra.compatible_with(rb)
            }
            (
                Self::Pointer {
                    mutable: true,
                    inner: a,
                },
                Self::Pointer {
                    mutable: false,
                    inner: b,
                },
            ) => a == b,
            (
                Self::Array {
                    element: a,
                    len: la,
                },
                Self::Array {
                    element: b,
                    len: lb,
                },
            ) => a.compatible_with(b) && (la.is_none() || lb.is_none() || la == lb),
            _ => self == expected,
        }
    }

    /// Substitute generic parameter names (e.g. `T` -> `i64`).
    #[must_use]
    pub fn substitute(&self, map: &std::collections::HashMap<String, Ty>) -> Ty {
        match self {
            Self::Named { name, args } if args.is_empty() => {
                map.get(name).cloned().unwrap_or_else(|| self.clone())
            }
            Self::Named { name, args } => Self::Named {
                name: name.clone(),
                args: args.iter().map(|a| a.substitute(map)).collect(),
            },
            Self::Reference { mutable, inner } => Self::Reference {
                mutable: *mutable,
                inner: Box::new(inner.substitute(map)),
            },
            Self::Pointer { mutable, inner } => Self::Pointer {
                mutable: *mutable,
                inner: Box::new(inner.substitute(map)),
            },
            Self::FnPointer {
                extern_c,
                params,
                ret,
            } => Self::FnPointer {
                extern_c: *extern_c,
                params: params.iter().map(|t| t.substitute(map)).collect(),
                ret: Box::new(ret.substitute(map)),
            },
            Self::Tuple(items) => Self::Tuple(items.iter().map(|t| t.substitute(map)).collect()),
            Self::Array { element, len } => Self::Array {
                element: Box::new(element.substitute(map)),
                len: *len,
            },
            Self::Range { element, inclusive } => Self::Range {
                element: Box::new(element.substitute(map)),
                inclusive: *inclusive,
            },
            Self::TaskHandle(inner) => Self::TaskHandle(Box::new(inner.substitute(map))),
            Self::Fn {
                params,
                ret,
                is_task,
            } => Self::Fn {
                params: params.iter().map(|t| t.substitute(map)).collect(),
                ret: Box::new(ret.substitute(map)),
                is_task: *is_task,
            },
            _ => self.clone(),
        }
    }
}

impl fmt::Display for Ty {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unknown => f.write_str("{unknown}"),
            Self::Unit => f.write_str("Unit"),
            Self::Bool => f.write_str("bool"),
            Self::Char => f.write_str("char"),
            Self::Str => f.write_str("String"),
            Self::Int(i) => f.write_str(i.name()),
            Self::Float(fl) => f.write_str(fl.name()),
            Self::Named { name, args } => {
                write!(f, "{name}")?;
                if !args.is_empty() {
                    write!(f, "<")?;
                    for (i, arg) in args.iter().enumerate() {
                        if i > 0 {
                            write!(f, ", ")?;
                        }
                        write!(f, "{arg}")?;
                    }
                    write!(f, ">")?;
                }
                Ok(())
            }
            Self::Reference { mutable, inner } => {
                if *mutable {
                    write!(f, "&mut {inner}")
                } else {
                    write!(f, "&{inner}")
                }
            }
            Self::Tuple(items) => {
                write!(f, "(")?;
                for (i, item) in items.iter().enumerate() {
                    if i > 0 {
                        write!(f, ", ")?;
                    }
                    write!(f, "{item}")?;
                }
                write!(f, ")")
            }
            Self::Array { element, len } => match len {
                Some(n) => write!(f, "[{element}; {n}]"),
                None => write!(f, "[{element}]"),
            },
            Self::Range { element, inclusive } => {
                if *inclusive {
                    write!(f, "RangeInclusive<{element}>")
                } else {
                    write!(f, "Range<{element}>")
                }
            }
            Self::TaskHandle(inner) => write!(f, "Task<{inner}>"),
            Self::Pointer { mutable, inner } => {
                if *mutable {
                    write!(f, "*mut {inner}")
                } else {
                    write!(f, "*const {inner}")
                }
            }
            Self::Dyn(name) => write!(f, "dyn {name}"),
            Self::FnPointer {
                extern_c,
                params,
                ret,
            } => {
                if *extern_c {
                    write!(f, "extern \"C\" ")?;
                }
                write!(f, "fn(")?;
                for (i, p) in params.iter().enumerate() {
                    if i > 0 {
                        write!(f, ", ")?;
                    }
                    write!(f, "{p}")?;
                }
                write!(f, ") -> {ret}")
            }
            Self::Fn { params, ret, .. } => {
                write!(f, "fn(")?;
                for (i, p) in params.iter().enumerate() {
                    if i > 0 {
                        write!(f, ", ")?;
                    }
                    write!(f, "{p}")?;
                }
                write!(f, ") -> {ret}")
            }
        }
    }
}
