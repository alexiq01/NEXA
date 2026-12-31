//! Monomorphization: generic functions, structs and enums become
//! concrete clones, one per instantiation actually used.
//!
//! This runs on MIR after ownership analysis, so both backends (LLVM
//! native and bytecode VM) consume the same monomorphic program and
//! neither needs its own generic handling. Generic originals are
//! removed; an unused generic item therefore costs nothing and never
//! reaches a backend.
//!
//! Instantiations are discovered from call sites (argument and
//! destination types), `spawn` sites, function values, and type
//! references (`Box<i64>` in a local, field, parameter, ...). Nested
//! generic calls inside a clone are discovered when the clone is
//! processed, so `identity<T>` calling `wrap<T>` instantiates both.
//! Recursive instantiation with the same type arguments reuses the
//! existing clone. Expanding recursion (`f<T>` calling
//! `f<[T; 1]>`, a struct wrapping itself at a larger type, ...) is
//! bounded by an instantiation limit and a type-depth limit and
//! reported as `NX0501` instead of looping forever.
//!
//! Mangled names use `$mono$` (not a valid identifier character, so
//! they cannot collide with user names), e.g. `identity$mono$i64`,
//! `Box$mono$String`.
//!
//! Trait bounds are static dispatch: a method call on a bounded
//! generic parameter lowers to `T::method`, and substituting
//! `T := Circle` rewrites the call target to `Circle::method` (the
//! trait impl's function), so both backends see an ordinary direct
//! call. No vtable is generated.

use crate::{
    AggregateKind, Body, Operand, Place, Program, Projection, Rvalue, StatementKind, Terminator,
    TypeDef,
};
use nexa_semantic::{Ty, VariantInfo};
use nexa_source::{Diagnostic, Span};
use std::collections::{HashMap, HashSet, VecDeque};

/// Upper bound on total function + type instantiations. Legitimate
/// programs use a handful; expanding recursive generics hit this
/// instead of consuming unbounded compile time/memory.
const MAX_INSTANTIATIONS: usize = 256;
/// Upper bound on the nesting depth of an instantiation's type
/// arguments, which catches expanding recursion early with a clearer
/// diagnostic than the count limit alone.
const MAX_TYPE_DEPTH: usize = 32;

const BUILTIN_GENERICS: [&str; 5] = ["Option", "Result", "Vector", "Channel", "Future"];

/// Replace every generic function/struct/enum in `program` with the
/// concrete instantiations it uses.
///
/// # Errors
/// Returns `NX0501` diagnostics when a type argument cannot be
/// inferred at a use site, or when recursive instantiation exceeds
/// the limits above.
pub fn monomorphize(program: Program) -> Result<Program, Vec<Diagnostic>> {
    let mut mono = Mono {
        generic_fns: HashMap::new(),
        generic_defs: HashMap::new(),
        concrete_defs: HashMap::new(),
        fn_instances: Vec::new(),
        type_instances: HashSet::new(),
        body_queue: VecDeque::new(),
        def_queue: VecDeque::new(),
        diagnostics: Vec::new(),
        instantiations: 0,
    };
    let Program {
        module,
        functions,
        extern_functions,
        type_defs,
        constants,
        resources,
    } = program;
    for (name, def) in type_defs {
        let generics = match &def {
            TypeDef::Struct { generics, .. } | TypeDef::Enum { generics, .. } => generics,
        };
        if generics.is_empty() {
            mono.concrete_defs.insert(name, def);
        } else {
            mono.generic_defs.insert(name, def);
        }
    }
    for body in functions {
        if body.generics.is_empty() {
            mono.body_queue.push_back(body);
        } else {
            mono.generic_fns.insert(body.name.clone(), body);
        }
    }
    // Rewrite non-generic type definitions first (their fields may
    // reference generic instantiations), in deterministic order.
    let mut def_names: Vec<String> = mono.concrete_defs.keys().cloned().collect();
    def_names.sort();
    for name in def_names {
        if let Some(def) = mono.concrete_defs.remove(&name) {
            let def = mono.rewrite_def(def, Span::new(0, 0));
            mono.concrete_defs.insert(name, def);
        }
    }
    let mut out_functions = Vec::new();
    while let Some(mut body) = mono.body_queue.pop_front() {
        mono.rename_generic_calls(&mut body);
        mono.rewrite_body_types(&mut body);
        out_functions.push(body);
        mono.process_def_queue();
    }
    mono.process_def_queue();
    let mut constants = constants;
    for constant in &mut constants {
        constant.ty = mono.rewrite_ty(&constant.ty, Span::new(0, 0));
        constant.value.ty = mono.rewrite_ty(&constant.value.ty, constant.value.span);
    }
    let mut extern_functions = extern_functions;
    for extern_fn in &mut extern_functions {
        for (_, ty) in &mut extern_fn.params {
            *ty = mono.rewrite_ty(ty, extern_fn.span);
        }
        extern_fn.ret = mono.rewrite_ty(&extern_fn.ret, extern_fn.span);
    }
    mono.process_def_queue();
    if mono.diagnostics.is_empty() {
        Ok(Program {
            module,
            functions: out_functions,
            extern_functions,
            type_defs: mono.concrete_defs,
            constants,
            resources,
        })
    } else {
        Err(mono.diagnostics)
    }
}

struct Mono {
    generic_fns: HashMap<String, Body>,
    generic_defs: HashMap<String, TypeDef>,
    concrete_defs: HashMap<String, TypeDef>,
    /// (function name, type arguments, mangled clone name). A Vec
    /// because `Ty` is not `Hash`/`Eq` (it contains `f64` payloads
    /// in other variants); instantiation counts are small.
    fn_instances: Vec<(String, Vec<Ty>, String)>,
    /// Mangled type-definition names already created/queued.
    type_instances: HashSet<String>,
    body_queue: VecDeque<Body>,
    def_queue: VecDeque<(String, String, Vec<Ty>, Span)>,
    diagnostics: Vec<Diagnostic>,
    instantiations: usize,
}

impl Mono {
    fn error(&mut self, message: String, span: Span) {
        // Avoid flooding identical limit diagnostics.
        if self.diagnostics.len() < 16 {
            self.diagnostics
                .push(Diagnostic::error("NX0501", message, span).with_help(
                    "annotate the type explicitly, or reduce recursive generic instantiation",
                ));
        }
    }

    fn count_instantiation(&mut self, what: &str, span: Span) -> bool {
        self.instantiations += 1;
        if self.instantiations > MAX_INSTANTIATIONS {
            self.error(
                format!(
                    "generic instantiation limit ({MAX_INSTANTIATIONS}) exceeded while instantiating {what}; \
                     this usually means a generic item recursively instantiates itself at ever-larger types"
                ),
                span,
            );
            return false;
        }
        true
    }

    /// Instantiate generic function `name` at `args`, returning the
    /// mangled clone name. The clone is queued for processing.
    fn instantiate_fn(&mut self, name: &str, args: Vec<Ty>, span: Span) -> Option<String> {
        if let Some((_, _, mangled)) = self
            .fn_instances
            .iter()
            .find(|(n, a, _)| n == name && *a == args)
        {
            return Some(mangled.clone());
        }
        let key = (name.to_owned(), args);
        if key.1.iter().any(|ty| ty_depth(ty) > MAX_TYPE_DEPTH) {
            self.error(
                format!(
                    "generic instantiation of `{name}` exceeds the maximum type depth ({MAX_TYPE_DEPTH}); \
                     recursive generic instantiation is not supported"
                ),
                span,
            );
            return None;
        }
        if !self.count_instantiation(&format!("`{name}`"), span) {
            return None;
        }
        let original = self.generic_fns.get(name)?.clone();
        let substitutions: HashMap<String, Ty> = original
            .generics
            .iter()
            .cloned()
            .zip(key.1.iter().cloned())
            .collect();
        let mangled = mangle(name, &key.1);
        self.fn_instances.push((key.0, key.1, mangled.clone()));
        let mut clone = original;
        clone.name.clone_from(&mangled);
        clone.generics = Vec::new();
        substitute_body(&mut clone, &substitutions);
        self.body_queue.push_back(clone);
        Some(mangled)
    }

    /// Resolve a generic call/spawn/function-value to its clone name,
    /// inferring type arguments from the supplied pattern/concrete
    /// type pairs.
    fn resolve_generic(&mut self, name: &str, pairs: &[(Ty, Ty)], span: Span) -> Option<String> {
        let generics = self.generic_fns.get(name)?.generics.clone();
        let mut substitutions: HashMap<String, Ty> = HashMap::new();
        for (pattern, concrete) in pairs {
            infer(pattern, concrete, &generics, &mut substitutions);
        }
        let mut args = Vec::new();
        for generic in &generics {
            match substitutions.get(generic) {
                Some(ty) if !ty.contains_unknown() => args.push(ty.clone()),
                _ => {
                    self.error(
                        format!(
                            "cannot infer type argument `{generic}` for generic function `{name}` at this use site"
                        ),
                        span,
                    );
                    return None;
                }
            }
        }
        self.instantiate_fn(name, args, span)
    }

    fn is_generic_fn(&self, name: &str) -> bool {
        self.generic_fns.contains_key(name)
    }

    /// Phase 1 for one body: rename calls/spawns/function values that
    /// target generic functions to their instantiation clones. Runs
    /// before type rewriting so inference sees unmangled types
    /// (`Box<i64>`, not `Box$mono$i64`).
    #[allow(clippy::too_many_lines)]
    fn rename_generic_calls(&mut self, body: &mut Body) {
        // Collect renames first: instantiating queues new bodies and
        // cannot happen while borrowing this body's blocks mutably
        // through the inference inputs.
        let mut renames: Vec<(usize, Rename)> = Vec::new();
        for (index, block) in body.blocks.iter().enumerate() {
            for stmt in &block.statements {
                if let StatementKind::Assign { place, rvalue } = &stmt.kind {
                    collect_operand_renames_rvalue(
                        rvalue,
                        &place.ty,
                        self,
                        stmt.span,
                        &mut renames,
                        index,
                    );
                }
                if let StatementKind::Drop(place) = &stmt.kind {
                    collect_operand_renames_place(place, self, stmt.span, &mut renames, index);
                }
            }
            match &block.terminator {
                Terminator::Call {
                    func,
                    args,
                    destination,
                    span,
                    ..
                } => {
                    if let Operand::Function(name, _) = func {
                        if self.is_generic_fn(name) {
                            let pairs = self.call_pairs(name, args, Some(&destination.ty));
                            if let Some(mangled) = self.resolve_generic(name, &pairs, *span) {
                                renames.push((index, Rename::CallTarget(mangled)));
                            }
                        }
                    } else {
                        collect_operand_renames_operand(func, self, *span, &mut renames, index);
                    }
                    for arg in args {
                        collect_operand_renames_operand(arg, self, *span, &mut renames, index);
                    }
                }
                Terminator::Spawn {
                    function,
                    args,
                    destination,
                    span,
                    ..
                } => {
                    if self.is_generic_fn(function) {
                        let ret = match &destination.ty {
                            Ty::TaskHandle(inner) => (**inner).clone(),
                            other => other.clone(),
                        };
                        let pairs = self.call_pairs(function, args, Some(&ret));
                        if let Some(mangled) = self.resolve_generic(function, &pairs, *span) {
                            renames.push((index, Rename::SpawnTarget(mangled)));
                        }
                    }
                    for arg in args {
                        collect_operand_renames_operand(arg, self, *span, &mut renames, index);
                    }
                }
                Terminator::CallVirtual {
                    receiver,
                    args,
                    span,
                    ..
                } => {
                    collect_operand_renames_operand(receiver, self, *span, &mut renames, index);
                    for arg in args {
                        collect_operand_renames_operand(arg, self, *span, &mut renames, index);
                    }
                }
                Terminator::Await { handle, span, .. } => {
                    collect_operand_renames_operand(handle, self, *span, &mut renames, index);
                }
                Terminator::SwitchInt { discr, .. } => {
                    collect_operand_renames_operand(discr, self, body.span, &mut renames, index);
                }
                Terminator::Panic { message, span } => {
                    collect_operand_renames_operand(message, self, *span, &mut renames, index);
                }
                Terminator::Goto(_) | Terminator::Return | Terminator::Unreachable => {}
            }
        }
        for (index, rename) in renames {
            let block = &mut body.blocks[index];
            match rename {
                Rename::CallTarget(mangled) => {
                    if let Terminator::Call {
                        func: Operand::Function(name, _),
                        ..
                    } = &mut block.terminator
                    {
                        *name = mangled;
                    }
                }
                Rename::SpawnTarget(mangled) => {
                    if let Terminator::Spawn { function, .. } = &mut block.terminator {
                        *function = mangled;
                    }
                }
                Rename::FunctionValue { old, new } => {
                    rename_function_values_block(block, &old, &new);
                }
            }
        }
    }

    fn call_pairs(&self, name: &str, args: &[Operand], ret: Option<&Ty>) -> Vec<(Ty, Ty)> {
        let Some(callee) = self.generic_fns.get(name) else {
            return Vec::new();
        };
        let mut pairs: Vec<(Ty, Ty)> = callee
            .params
            .iter()
            .zip(args.iter())
            .map(|(param, arg)| (callee.local_ty(*param).clone(), arg.ty().clone()))
            .collect();
        if let Some(ret) = ret {
            pairs.push((callee.ret_ty.clone(), ret.clone()));
        }
        pairs
    }

    /// Phase 2 for one body: rewrite every type, mangling generic
    /// struct/enum instantiations and queueing their definitions.
    fn rewrite_body_types(&mut self, body: &mut Body) {
        let span = body.span;
        body.ret_ty = self.rewrite_ty(&body.ret_ty.clone(), span);
        for local in &mut body.locals {
            local.ty = self.rewrite_ty(&local.ty.clone(), local.span);
        }
        for block in &mut body.blocks {
            for stmt in &mut block.statements {
                match &mut stmt.kind {
                    StatementKind::Assign { place, rvalue } => {
                        self.rewrite_place(place);
                        self.rewrite_rvalue(rvalue, &place.ty.clone());
                    }
                    StatementKind::Drop(place) => self.rewrite_place(place),
                    StatementKind::StorageLive(_)
                    | StatementKind::StorageDead(_)
                    | StatementKind::Nop => {}
                }
            }
            match &mut block.terminator {
                Terminator::Call {
                    func,
                    args,
                    destination,
                    ..
                } => {
                    self.rewrite_operand(func);
                    for arg in args {
                        self.rewrite_operand(arg);
                    }
                    self.rewrite_place(destination);
                }
                Terminator::Spawn {
                    args, destination, ..
                } => {
                    for arg in args {
                        self.rewrite_operand(arg);
                    }
                    self.rewrite_place(destination);
                }
                Terminator::CallVirtual {
                    receiver,
                    params,
                    ret,
                    args,
                    destination,
                    ..
                } => {
                    self.rewrite_operand(receiver);
                    for param in params.iter_mut() {
                        *param = self.rewrite_ty(&param.clone(), span);
                    }
                    *ret = self.rewrite_ty(&ret.clone(), span);
                    for arg in args {
                        self.rewrite_operand(arg);
                    }
                    self.rewrite_place(destination);
                }
                Terminator::Await {
                    handle,
                    destination,
                    ..
                } => {
                    self.rewrite_operand(handle);
                    self.rewrite_place(destination);
                }
                Terminator::SwitchInt { discr, .. } => self.rewrite_operand(discr),
                Terminator::Panic { message, .. } => self.rewrite_operand(message),
                Terminator::Goto(_) | Terminator::Return | Terminator::Unreachable => {}
            }
        }
    }

    fn rewrite_place(&mut self, place: &mut Place) {
        place.ty = self.rewrite_ty(&place.ty.clone(), place.span);
        for projection in &mut place.projections {
            match projection {
                Projection::Field { ty, .. } => {
                    *ty = self.rewrite_ty(&ty.clone(), place.span);
                }
                Projection::Index(index) => self.rewrite_operand(index),
                Projection::Deref | Projection::Downcast { .. } => {}
            }
        }
    }

    fn rewrite_operand(&mut self, operand: &mut Operand) {
        match operand {
            Operand::Copy(place) | Operand::Move(place) => self.rewrite_place(place),
            Operand::Constant(_, ty) | Operand::Function(_, ty) | Operand::ConstRef(_, ty) => {
                *ty = self.rewrite_ty(&ty.clone(), Span::new(0, 0));
            }
        }
    }

    fn rewrite_rvalue(&mut self, rvalue: &mut Rvalue, expected: &Ty) {
        match rvalue {
            Rvalue::Use(operand) | Rvalue::Unary(_, operand) => self.rewrite_operand(operand),
            Rvalue::Binary(_, lhs, rhs) => {
                self.rewrite_operand(lhs);
                self.rewrite_operand(rhs);
            }
            Rvalue::Borrow { place, .. } | Rvalue::Len(place) | Rvalue::Discriminant(place) => {
                self.rewrite_place(place);
            }
            Rvalue::Aggregate(kind, fields) => {
                // The aggregate's destination type names the concrete
                // (possibly mangled) definition.
                if let Ty::Named { name, .. } = expected {
                    match kind {
                        AggregateKind::Struct { name: agg_name } => {
                            agg_name.clone_from(name);
                        }
                        AggregateKind::Variant { enum_name, .. }
                            if !BUILTIN_GENERICS.contains(&enum_name.as_str()) =>
                        {
                            enum_name.clone_from(name);
                        }
                        _ => {}
                    }
                }
                for field in fields {
                    self.rewrite_operand(field);
                }
            }
            Rvalue::Cast { operand, to } => {
                self.rewrite_operand(operand);
                *to = self.rewrite_ty(&to.clone(), Span::new(0, 0));
            }
            Rvalue::IterElement { collection, index } => {
                self.rewrite_place(collection);
                self.rewrite_operand(index);
            }
            Rvalue::Closure { captures, .. } => {
                for capture in captures {
                    self.rewrite_operand(capture);
                }
            }
            Rvalue::DynCoerce {
                operand,
                concrete_ty,
                methods,
                ..
            } => {
                self.rewrite_operand(operand);
                // Vtable entries keep the function name the rename
                // phase produced: a generic impl method clone is
                // `Box::area$mono$i64`, a concrete impl stays
                // `Box::area`. Only the concrete type is rewritten
                // to its mangled definition name.
                let _ = methods;
                *concrete_ty = self.rewrite_ty(&concrete_ty.clone(), Span::new(0, 0));
            }
        }
    }

    fn rewrite_def(&mut self, def: TypeDef, span: Span) -> TypeDef {
        match def {
            TypeDef::Struct {
                fields,
                generics,
                repr_c,
                opaque,
            } => TypeDef::Struct {
                fields: fields
                    .into_iter()
                    .map(|(name, ty)| (name, self.rewrite_ty(&ty, span)))
                    .collect(),
                generics,
                repr_c,
                opaque,
            },
            TypeDef::Enum { variants, generics } => TypeDef::Enum {
                variants: variants
                    .into_iter()
                    .map(|(name, info)| {
                        let info = match info {
                            VariantInfo::Unit => VariantInfo::Unit,
                            VariantInfo::Tuple(tys) => VariantInfo::Tuple(
                                tys.iter().map(|ty| self.rewrite_ty(ty, span)).collect(),
                            ),
                            VariantInfo::Struct(fields) => VariantInfo::Struct(
                                fields
                                    .into_iter()
                                    .map(|(n, ty)| (n, self.rewrite_ty(&ty, span)))
                                    .collect(),
                            ),
                        };
                        (name, info)
                    })
                    .collect(),
                generics,
            },
        }
    }

    fn process_def_queue(&mut self) {
        while let Some((mangled, original_name, args, span)) = self.def_queue.pop_front() {
            if self.concrete_defs.contains_key(&mangled) {
                continue;
            }
            let Some(original) = self.generic_defs.get(&original_name).cloned() else {
                continue;
            };
            let generics = match &original {
                TypeDef::Struct { generics, .. } | TypeDef::Enum { generics, .. } => {
                    generics.clone()
                }
            };
            let substitutions: HashMap<String, Ty> =
                generics.iter().cloned().zip(args.iter().cloned()).collect();
            let substituted = substitute_def(original, &substitutions);
            // Insert before rewriting fields so recursive references
            // to this same instantiation resolve to the mangled name
            // without re-queueing.
            self.concrete_defs.insert(
                mangled.clone(),
                TypeDef::Struct {
                    fields: Vec::new(),
                    generics: Vec::new(),
                    repr_c: false,
                    opaque: true,
                },
            );
            let rewritten = self.rewrite_def(substituted, span);
            self.concrete_defs.insert(mangled, rewritten);
        }
    }

    /// Rewrite one type: generic struct/enum instantiations become
    /// mangled concrete names (queueing their definitions); builtin
    /// generics keep their name with rewritten arguments.
    #[allow(clippy::too_many_lines)]
    fn rewrite_ty(&mut self, ty: &Ty, span: Span) -> Ty {
        match ty {
            Ty::Named { name, args } => {
                let args: Vec<Ty> = args.iter().map(|arg| self.rewrite_ty(arg, span)).collect();
                if BUILTIN_GENERICS.contains(&name.as_str())
                    // `Box<dyn Trait>` is the builtin owned trait
                    // object, never an instantiation of a user
                    // struct named `Box`.
                    || (name == "Box" && matches!(args.first(), Some(Ty::Dyn(_))))
                {
                    return Ty::Named {
                        name: name.clone(),
                        args,
                    };
                }
                if self.generic_defs.contains_key(name) {
                    if args.iter().any(Ty::contains_unknown) {
                        self.error(
                            format!(
                                "cannot infer type arguments for generic type `{name}` at this use site"
                            ),
                            span,
                        );
                        return Ty::Named {
                            name: name.clone(),
                            args,
                        };
                    }
                    if args.iter().any(|arg| ty_depth(arg) > MAX_TYPE_DEPTH) {
                        self.error(
                            format!(
                                "generic instantiation of `{name}` exceeds the maximum type depth ({MAX_TYPE_DEPTH}); \
                                 recursive generic instantiation is not supported"
                            ),
                            span,
                        );
                        return Ty::Named {
                            name: name.clone(),
                            args,
                        };
                    }
                    let mangled = mangle(name, &args);
                    if self.type_instances.insert(mangled.clone())
                        && self.count_instantiation(&format!("`{name}`"), span)
                    {
                        self.def_queue
                            .push_back((mangled.clone(), name.clone(), args, span));
                    }
                    return Ty::Named {
                        name: mangled,
                        args: Vec::new(),
                    };
                }
                if args.is_empty()
                    && !self.concrete_defs.contains_key(name)
                    && !self.type_instances.contains(name)
                {
                    // A bare name that is neither a defined type nor a
                    // builtin: an unresolved generic parameter (or an
                    // imported type the driver did not merge, which
                    // semantic analysis would already have flagged).
                    // Only flag short generic-style names to avoid
                    // double-reporting unresolved imports.
                    if name.len() == 1 && name.chars().all(|c| c.is_ascii_uppercase()) {
                        self.error(
                            format!(
                                "generic parameter `{name}` was not substituted; \
                                 it cannot be inferred at this use site"
                            ),
                            span,
                        );
                    }
                }
                Ty::Named {
                    name: name.clone(),
                    args,
                }
            }
            Ty::Reference { mutable, inner } => Ty::Reference {
                mutable: *mutable,
                inner: Box::new(self.rewrite_ty(inner, span)),
            },
            Ty::Pointer { mutable, inner } => Ty::Pointer {
                mutable: *mutable,
                inner: Box::new(self.rewrite_ty(inner, span)),
            },
            Ty::Tuple(items) => Ty::Tuple(
                items
                    .iter()
                    .map(|item| self.rewrite_ty(item, span))
                    .collect(),
            ),
            Ty::Array { element, len } => Ty::Array {
                element: Box::new(self.rewrite_ty(element, span)),
                len: *len,
            },
            Ty::Range { element, inclusive } => Ty::Range {
                element: Box::new(self.rewrite_ty(element, span)),
                inclusive: *inclusive,
            },
            Ty::TaskHandle(inner) => Ty::TaskHandle(Box::new(self.rewrite_ty(inner, span))),
            Ty::Fn {
                params,
                ret,
                is_task,
            } => Ty::Fn {
                params: params.iter().map(|p| self.rewrite_ty(p, span)).collect(),
                ret: Box::new(self.rewrite_ty(ret, span)),
                is_task: *is_task,
            },
            Ty::FnPointer {
                extern_c,
                params,
                ret,
            } => Ty::FnPointer {
                extern_c: *extern_c,
                params: params.iter().map(|p| self.rewrite_ty(p, span)).collect(),
                ret: Box::new(self.rewrite_ty(ret, span)),
            },
            other => other.clone(),
        }
    }
}

enum Rename {
    CallTarget(String),
    SpawnTarget(String),
    FunctionValue { old: String, new: String },
}

fn collect_operand_renames_operand(
    operand: &Operand,
    mono: &mut Mono,
    span: Span,
    renames: &mut Vec<(usize, Rename)>,
    block_index: usize,
) {
    match operand {
        Operand::Function(name, ty) if mono.is_generic_fn(name) => {
            let pairs = match ty {
                Ty::Fn { params, ret, .. } | Ty::FnPointer { params, ret, .. } => {
                    let callee = mono.generic_fns.get(name).expect("generic fn");
                    let mut pairs: Vec<(Ty, Ty)> = callee
                        .params
                        .iter()
                        .zip(params.iter())
                        .map(|(param, concrete)| {
                            (callee.local_ty(*param).clone(), concrete.clone())
                        })
                        .collect();
                    pairs.push((callee.ret_ty.clone(), (**ret).clone()));
                    pairs
                }
                _ => Vec::new(),
            };
            if let Some(mangled) = mono.resolve_generic(name, &pairs, span) {
                renames.push((
                    block_index,
                    Rename::FunctionValue {
                        old: name.clone(),
                        new: mangled,
                    },
                ));
            }
        }
        Operand::Copy(place) | Operand::Move(place) => {
            collect_operand_renames_place(place, mono, span, renames, block_index);
        }
        _ => {}
    }
}

fn collect_operand_renames_place(
    place: &Place,
    mono: &mut Mono,
    span: Span,
    renames: &mut Vec<(usize, Rename)>,
    block_index: usize,
) {
    for projection in &place.projections {
        if let Projection::Index(index) = projection {
            collect_operand_renames_operand(index, mono, span, renames, block_index);
        }
    }
}

fn collect_operand_renames_rvalue(
    rvalue: &Rvalue,
    expected: &Ty,
    mono: &mut Mono,
    span: Span,
    renames: &mut Vec<(usize, Rename)>,
    block_index: usize,
) {
    match rvalue {
        Rvalue::Use(operand) | Rvalue::Unary(_, operand) | Rvalue::Cast { operand, .. } => {
            collect_operand_renames_operand(operand, mono, span, renames, block_index);
        }
        Rvalue::Binary(_, lhs, rhs) => {
            collect_operand_renames_operand(lhs, mono, span, renames, block_index);
            collect_operand_renames_operand(rhs, mono, span, renames, block_index);
        }
        Rvalue::Borrow { place, .. } | Rvalue::Len(place) | Rvalue::Discriminant(place) => {
            collect_operand_renames_place(place, mono, span, renames, block_index);
        }
        Rvalue::Aggregate(_, fields) => {
            for field in fields {
                collect_operand_renames_operand(field, mono, span, renames, block_index);
            }
        }
        Rvalue::IterElement { collection, index } => {
            collect_operand_renames_place(collection, mono, span, renames, block_index);
            collect_operand_renames_operand(index, mono, span, renames, block_index);
        }
        Rvalue::Closure {
            function, captures, ..
        } => {
            for capture in captures {
                collect_operand_renames_operand(capture, mono, span, renames, block_index);
            }
            if mono.is_generic_fn(function) {
                // Infer the lifted closure's type arguments from the
                // capture operand types and the closure type at the
                // creation site.
                let callee = mono.generic_fns.get(function).expect("generic closure");
                let mut pairs: Vec<(Ty, Ty)> = Vec::new();
                if let Some(env_param) = callee.params.first() {
                    pairs.push((
                        callee.local_ty(*env_param).clone(),
                        Ty::Reference {
                            mutable: true,
                            inner: Box::new(Ty::Tuple(
                                captures.iter().map(|c| c.ty().clone()).collect(),
                            )),
                        },
                    ));
                }
                if let Ty::FnPointer { params, ret, .. } = expected {
                    for (param, concrete) in callee.params.iter().skip(1).zip(params.iter()) {
                        pairs.push((callee.local_ty(*param).clone(), concrete.clone()));
                    }
                    pairs.push((callee.ret_ty.clone(), (**ret).clone()));
                }
                if let Some(mangled) = mono.resolve_generic(function, &pairs, span) {
                    renames.push((
                        block_index,
                        Rename::FunctionValue {
                            old: function.clone(),
                            new: mangled,
                        },
                    ));
                }
            }
        }
        Rvalue::DynCoerce {
            operand, methods, ..
        } => {
            collect_operand_renames_operand(operand, mono, span, renames, block_index);
            // A vtable entry may name a generic impl method
            // (`impl<T> Area for Box<T>`): instantiate it from the
            // receiver operand type (`&Box<i64>`).
            for method in methods {
                if mono.is_generic_fn(method) {
                    let pairs = vec![(
                        mono.generic_fns[method]
                            .params
                            .first()
                            .map_or(Ty::Unknown, |p| {
                                mono.generic_fns[method].local_ty(*p).clone()
                            }),
                        operand.ty().clone(),
                    )];
                    if let Some(mangled) = mono.resolve_generic(method, &pairs, span) {
                        renames.push((
                            block_index,
                            Rename::FunctionValue {
                                old: method.clone(),
                                new: mangled,
                            },
                        ));
                    }
                }
            }
        }
    }
}

fn rename_function_values_block(block: &mut crate::BasicBlock, old: &str, new: &str) {
    fn operand(operand: &mut Operand, old: &str, new: &str) {
        match operand {
            Operand::Function(name, _) if name == old => new.clone_into(name),
            Operand::Copy(place) | Operand::Move(place) => place_rename(place, old, new),
            _ => {}
        }
    }
    fn place_rename(place: &mut Place, old: &str, new: &str) {
        for projection in &mut place.projections {
            if let Projection::Index(index) = projection {
                operand(index, old, new);
            }
        }
    }
    fn rvalue(rvalue: &mut Rvalue, old: &str, new: &str) {
        match rvalue {
            Rvalue::Use(op) | Rvalue::Unary(_, op) | Rvalue::Cast { operand: op, .. } => {
                operand(op, old, new);
            }
            Rvalue::Binary(_, lhs, rhs) => {
                operand(lhs, old, new);
                operand(rhs, old, new);
            }
            Rvalue::Borrow { place, .. } | Rvalue::Len(place) | Rvalue::Discriminant(place) => {
                place_rename(place, old, new);
            }
            Rvalue::Aggregate(_, fields) => {
                for field in fields {
                    operand(field, old, new);
                }
            }
            Rvalue::IterElement { collection, index } => {
                place_rename(collection, old, new);
                operand(index, old, new);
            }
            Rvalue::Closure {
                function, captures, ..
            } => {
                if function == old {
                    new.clone_into(function);
                }
                for capture in captures {
                    operand(capture, old, new);
                }
            }
            Rvalue::DynCoerce {
                operand: op,
                methods,
                ..
            } => {
                operand(op, old, new);
                for method in methods.iter_mut() {
                    if method == old {
                        new.clone_into(method);
                    }
                }
            }
        }
    }
    for stmt in &mut block.statements {
        match &mut stmt.kind {
            StatementKind::Assign { place, rvalue: rv } => {
                place_rename(place, old, new);
                rvalue(rv, old, new);
            }
            StatementKind::Drop(place) => place_rename(place, old, new),
            _ => {}
        }
    }
    match &mut block.terminator {
        Terminator::Call { func, args, .. } => {
            // The call target itself is renamed by Rename::CallTarget;
            // only argument function values are renamed here.
            if !matches!(func, Operand::Function(name, _) if name == old) {
                operand(func, old, new);
            }
            for arg in args {
                operand(arg, old, new);
            }
        }
        Terminator::Spawn { args, .. } => {
            for arg in args {
                operand(arg, old, new);
            }
        }
        Terminator::CallVirtual { receiver, args, .. } => {
            operand(receiver, old, new);
            for arg in args {
                operand(arg, old, new);
            }
        }
        Terminator::Await { handle, .. } => operand(handle, old, new),
        Terminator::SwitchInt { discr, .. } => operand(discr, old, new),
        Terminator::Panic { message, .. } => operand(message, old, new),
        Terminator::Goto(_) | Terminator::Return | Terminator::Unreachable => {}
    }
}

/// Infer generic substitutions from a pattern type and a concrete
/// type (mirrors semantic inference, plus reference stripping for
/// method receivers).
fn infer(pattern: &Ty, concrete: &Ty, generics: &[String], map: &mut HashMap<String, Ty>) {
    match (pattern, concrete) {
        (Ty::Named { name, args }, _) if args.is_empty() && generics.contains(name) => {
            if !concrete.contains_unknown() {
                map.entry(name.clone()).or_insert_with(|| concrete.clone());
            }
        }
        (Ty::Named { name: a, args: pa }, Ty::Named { name: b, args: aa }) if a == b => {
            for (p, x) in pa.iter().zip(aa.iter()) {
                infer(p, x, generics, map);
            }
        }
        (Ty::Reference { inner: p, .. }, other) if !matches!(other, Ty::Reference { .. }) => {
            infer(p, other, generics, map);
        }
        (other, Ty::Reference { inner: a, .. })
            if !matches!(other, Ty::Reference { .. } | Ty::Named { .. }) =>
        {
            infer(other, a, generics, map);
        }
        (Ty::Reference { inner: p, .. }, Ty::Reference { inner: a, .. })
        | (Ty::Pointer { inner: p, .. }, Ty::Pointer { inner: a, .. })
        | (Ty::Array { element: p, .. }, Ty::Array { element: a, .. })
        | (Ty::Range { element: p, .. }, Ty::Range { element: a, .. })
        | (Ty::TaskHandle(p), Ty::TaskHandle(a)) => infer(p, a, generics, map),
        (Ty::Tuple(p), Ty::Tuple(a)) => {
            for (x, y) in p.iter().zip(a.iter()) {
                infer(x, y, generics, map);
            }
        }
        (
            Ty::Fn {
                params: p, ret: pr, ..
            },
            Ty::Fn {
                params: a, ret: ar, ..
            },
        )
        | (
            Ty::FnPointer {
                params: p, ret: pr, ..
            },
            Ty::FnPointer {
                params: a, ret: ar, ..
            },
        )
        | (
            Ty::Fn {
                params: p, ret: pr, ..
            },
            Ty::FnPointer {
                params: a, ret: ar, ..
            },
        )
        | (
            Ty::FnPointer {
                params: p, ret: pr, ..
            },
            Ty::Fn {
                params: a, ret: ar, ..
            },
        ) => {
            for (x, y) in p.iter().zip(a.iter()) {
                infer(x, y, generics, map);
            }
            infer(pr, ar, generics, map);
        }
        _ => {}
    }
}

fn ty_depth(ty: &Ty) -> usize {
    match ty {
        Ty::Named { args, .. } => 1 + args.iter().map(ty_depth).max().unwrap_or(0),
        Ty::Reference { inner, .. }
        | Ty::Pointer { inner, .. }
        | Ty::Array { element: inner, .. }
        | Ty::Range { element: inner, .. }
        | Ty::TaskHandle(inner) => 1 + ty_depth(inner),
        Ty::Tuple(items) => 1 + items.iter().map(ty_depth).max().unwrap_or(0),
        Ty::Fn { params, ret, .. } | Ty::FnPointer { params, ret, .. } => {
            1 + params
                .iter()
                .map(ty_depth)
                .chain(std::iter::once(ty_depth(ret)))
                .max()
                .unwrap_or(0)
        }
        _ => 1,
    }
}

fn mangle(name: &str, args: &[Ty]) -> String {
    let mut out = format!("{name}$mono$");
    for (index, arg) in args.iter().enumerate() {
        if index > 0 {
            out.push('$');
        }
        out.push_str(&mangle_ty(arg));
    }
    out
}

fn mangle_ty(ty: &Ty) -> String {
    match ty {
        Ty::Unknown => "unknown".to_owned(),
        Ty::Unit => "Unit".to_owned(),
        Ty::Bool => "bool".to_owned(),
        Ty::Char => "char".to_owned(),
        Ty::Str => "String".to_owned(),
        Ty::Int(int) => int.name().to_owned(),
        Ty::Float(float) => float.name().to_owned(),
        Ty::Named { name, args } => {
            if args.is_empty() {
                name.clone()
            } else {
                mangle(name, args)
            }
        }
        Ty::Reference { mutable, inner } => {
            format!(
                "{}{}",
                if *mutable { "refmut_" } else { "ref_" },
                mangle_ty(inner)
            )
        }
        Ty::Pointer { mutable, inner } => {
            format!(
                "{}{}",
                if *mutable { "ptrmut_" } else { "ptr_" },
                mangle_ty(inner)
            )
        }
        Ty::Tuple(items) => format!(
            "tuple_{}",
            items.iter().map(mangle_ty).collect::<Vec<_>>().join("_")
        ),
        Ty::Array { element, len } => {
            format!("array{}_{}", len.unwrap_or(0), mangle_ty(element))
        }
        Ty::Range { element, inclusive } => {
            format!(
                "range{}_{}",
                if *inclusive { "_incl" } else { "" },
                mangle_ty(element)
            )
        }
        Ty::TaskHandle(inner) => format!("task_{}", mangle_ty(inner)),
        Ty::Dyn(name) => format!("dyn_{name}"),
        Ty::Fn { params, ret, .. } => format!(
            "fn_{}_to_{}",
            params.iter().map(mangle_ty).collect::<Vec<_>>().join("_"),
            mangle_ty(ret)
        ),
        Ty::FnPointer {
            extern_c,
            params,
            ret,
        } => format!(
            "{}_{}_to_{}",
            if *extern_c { "cfn" } else { "closure" },
            params.iter().map(mangle_ty).collect::<Vec<_>>().join("_"),
            mangle_ty(ret)
        ),
    }
}

fn substitute_body(body: &mut Body, substitutions: &HashMap<String, Ty>) {
    body.ret_ty = body.ret_ty.substitute(substitutions);
    for local in &mut body.locals {
        local.ty = local.ty.substitute(substitutions);
    }
    for block in &mut body.blocks {
        for stmt in &mut block.statements {
            match &mut stmt.kind {
                StatementKind::Assign { place, rvalue } => {
                    substitute_place(place, substitutions);
                    substitute_rvalue(rvalue, substitutions);
                }
                StatementKind::Drop(place) => substitute_place(place, substitutions),
                _ => {}
            }
        }
        match &mut block.terminator {
            Terminator::Call {
                func,
                args,
                destination,
                ..
            } => {
                substitute_operand(func, substitutions);
                for arg in args {
                    substitute_operand(arg, substitutions);
                }
                substitute_place(destination, substitutions);
            }
            Terminator::Spawn {
                function,
                args,
                destination,
                ..
            } => {
                *function = substitute_method_target(function, substitutions);
                for arg in args {
                    substitute_operand(arg, substitutions);
                }
                substitute_place(destination, substitutions);
            }
            Terminator::CallVirtual {
                receiver,
                params,
                ret,
                args,
                destination,
                ..
            } => {
                substitute_operand(receiver, substitutions);
                for param in params.iter_mut() {
                    *param = param.substitute(substitutions);
                }
                *ret = ret.substitute(substitutions);
                for arg in args {
                    substitute_operand(arg, substitutions);
                }
                substitute_place(destination, substitutions);
            }
            Terminator::Await {
                handle,
                destination,
                ..
            } => {
                substitute_operand(handle, substitutions);
                substitute_place(destination, substitutions);
            }
            Terminator::SwitchInt { discr, .. } => substitute_operand(discr, substitutions),
            Terminator::Panic { message, .. } => substitute_operand(message, substitutions),
            Terminator::Goto(_) | Terminator::Return | Terminator::Unreachable => {}
        }
    }
}

fn substitute_place(place: &mut Place, substitutions: &HashMap<String, Ty>) {
    place.ty = place.ty.substitute(substitutions);
    for projection in &mut place.projections {
        match projection {
            Projection::Field { ty, .. } => *ty = ty.substitute(substitutions),
            Projection::Index(index) => substitute_operand(index, substitutions),
            Projection::Deref | Projection::Downcast { .. } => {}
        }
    }
}

fn substitute_operand(operand: &mut Operand, substitutions: &HashMap<String, Ty>) {
    match operand {
        Operand::Copy(place) | Operand::Move(place) => substitute_place(place, substitutions),
        Operand::Function(name, ty) => {
            *name = substitute_method_target(name, substitutions);
            *ty = ty.substitute(substitutions);
        }
        Operand::Constant(_, ty) | Operand::ConstRef(_, ty) => {
            *ty = ty.substitute(substitutions);
        }
    }
}

/// Rewrite a trait-bound method call target `T::method` to the
/// concrete impl function `Type::method` when `T` is substituted.
/// The type key matches the semantic method table / HIR qualified
/// names (named type, `String`, or the scalar type name). Other
/// function names are unchanged.
fn substitute_method_target(name: &str, substitutions: &HashMap<String, Ty>) -> String {
    let Some((prefix, method)) = name.split_once("::") else {
        return name.to_owned();
    };
    let Some(ty) = substitutions.get(prefix) else {
        return name.to_owned();
    };
    let key = match ty {
        Ty::Named { name, .. } => name.clone(),
        Ty::Str => "String".to_owned(),
        Ty::Int(int) => int.name().to_owned(),
        Ty::Float(float) => float.name().to_owned(),
        Ty::Bool => "bool".to_owned(),
        Ty::Char => "char".to_owned(),
        _ => return name.to_owned(),
    };
    format!("{key}::{method}")
}

fn substitute_rvalue(rvalue: &mut Rvalue, substitutions: &HashMap<String, Ty>) {
    match rvalue {
        Rvalue::Use(operand) | Rvalue::Unary(_, operand) => {
            substitute_operand(operand, substitutions);
        }
        Rvalue::Binary(_, lhs, rhs) => {
            substitute_operand(lhs, substitutions);
            substitute_operand(rhs, substitutions);
        }
        Rvalue::Borrow { place, .. } | Rvalue::Len(place) | Rvalue::Discriminant(place) => {
            substitute_place(place, substitutions);
        }
        Rvalue::Aggregate(_, fields) => {
            for field in fields {
                substitute_operand(field, substitutions);
            }
        }
        Rvalue::Cast { operand, to } => {
            substitute_operand(operand, substitutions);
            *to = to.substitute(substitutions);
        }
        Rvalue::IterElement { collection, index } => {
            substitute_place(collection, substitutions);
            substitute_operand(index, substitutions);
        }
        Rvalue::Closure { captures, .. } => {
            for capture in captures {
                substitute_operand(capture, substitutions);
            }
        }
        Rvalue::DynCoerce {
            operand,
            concrete_ty,
            methods,
            ..
        } => {
            substitute_operand(operand, substitutions);
            *concrete_ty = concrete_ty.substitute(substitutions);
            for method in methods.iter_mut() {
                *method = substitute_method_target(method, substitutions);
            }
        }
    }
}

fn substitute_def(def: TypeDef, substitutions: &HashMap<String, Ty>) -> TypeDef {
    match def {
        TypeDef::Struct {
            fields,
            repr_c,
            opaque,
            ..
        } => TypeDef::Struct {
            fields: fields
                .into_iter()
                .map(|(name, ty)| (name, ty.substitute(substitutions)))
                .collect(),
            generics: Vec::new(),
            repr_c,
            opaque,
        },
        TypeDef::Enum { variants, .. } => TypeDef::Enum {
            variants: variants
                .into_iter()
                .map(|(name, info)| {
                    let info = match info {
                        VariantInfo::Unit => VariantInfo::Unit,
                        VariantInfo::Tuple(tys) => VariantInfo::Tuple(
                            tys.iter().map(|ty| ty.substitute(substitutions)).collect(),
                        ),
                        VariantInfo::Struct(fields) => VariantInfo::Struct(
                            fields
                                .into_iter()
                                .map(|(n, ty)| (n, ty.substitute(substitutions)))
                                .collect(),
                        ),
                    };
                    (name, info)
                })
                .collect(),
            generics: Vec::new(),
        },
    }
}
