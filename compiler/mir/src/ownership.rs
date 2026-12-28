//! Ownership and borrow analysis over MIR (Milestone 5).
//!
//! A forward dataflow analysis over each body's CFG tracks, per place
//! (local + field/index/deref projections):
//!
//! - initialization state: initialized, moved, partially moved,
//!   possibly moved (moved on some incoming path), uninitialized;
//! - provenance: which borrows a value may contain.
//!
//! Borrow liveness is non-lexical: a backward analysis tracks
//! `(place, borrow)` tokens that will be used later, so a borrow stops
//! conflicting after its last use, not at scope end. Loops are analyzed
//! to a fixpoint, so moving a value inside a loop and using it on the
//! next iteration is an error.
//!
//! Error codes:
//! - `NX0301` use of a moved / possibly moved / partially moved value
//! - `NX0302` use of an uninitialized value
//! - `NX0303` move out of borrowed content
//! - `NX0304` assignment or move while the place is borrowed
//! - `NX0305` conflicting borrows (`&mut` with `&mut` or `&`)
//! - `NX0306` use of a place while it is mutably borrowed
//! - `NX0307` returning a reference to a local value
//! - `NX0308` borrow outlives its owner (drop / scope end)
//!
//! Documented limits:
//! - Index projections are not distinguished: moving `v[i]` makes later
//!   indexed uses of `v` possibly-moved. Consuming `for` iteration is
//!   exempt via the iterator protocol (`Rvalue::IterElement`).
//! - Generic parameters are move types (no `Copy` bounds yet), and
//!   named types are move unless their definition is all-`Copy`.
//! - Closures are move types (their environment may own captures);
//!   only thin `extern "C"` function pointers are `Copy`. Capturing
//!   a `Copy` value copies it, capturing anything else moves it into
//!   the environment, and a captured reference keeps its borrow
//!   provenance on the closure value.
//! - Interprocedural lifetimes are not modeled: a reference returned
//!   from a call is assumed to borrow from its reference arguments.
//! - Unreachable blocks are not ownership-checked.

use crate::{
    BlockId, Body, LocalKind, Operand, Place, Program, Projection, Rvalue, StatementKind,
    Terminator, TypeDef,
};
use nexa_semantic::Ty;
use nexa_source::{Diagnostic, Span};
use std::collections::{BTreeSet, HashMap, HashSet};

/// True if values of this type are copied rather than moved.
#[must_use]
pub fn is_copy<S: std::hash::BuildHasher>(
    ty: &Ty,
    type_defs: &HashMap<String, TypeDef, S>,
) -> bool {
    is_copy_inner(ty, type_defs, &mut HashSet::new())
}

fn is_copy_inner<S: std::hash::BuildHasher>(
    ty: &Ty,
    type_defs: &HashMap<String, TypeDef, S>,
    visiting: &mut HashSet<String>,
) -> bool {
    match ty {
        Ty::Unknown
        | Ty::Unit
        | Ty::Bool
        | Ty::Char
        | Ty::Int(_)
        | Ty::Float(_)
        | Ty::Fn { .. }
        | Ty::Pointer { .. } => true,
        // Closures own their capture environment: move type.
        Ty::FnPointer { extern_c, .. } => *extern_c,
        Ty::Str | Ty::TaskHandle(_) | Ty::Dyn(_) => false,
        Ty::Reference { mutable, .. } => !mutable,
        Ty::Tuple(items) => items.iter().all(|t| is_copy_inner(t, type_defs, visiting)),
        Ty::Array { element, .. } | Ty::Range { element, .. } => {
            is_copy_inner(element, type_defs, visiting)
        }
        Ty::Named { name, args } => match name.as_str() {
            "Option" | "Result" => args.iter().all(|t| is_copy_inner(t, type_defs, visiting)),
            "Vector" => false,
            _ => {
                if !visiting.insert(name.clone()) {
                    return false; // recursive type: conservative
                }
                let result = match type_defs.get(name) {
                    Some(TypeDef::Struct {
                        fields, generics, ..
                    }) => {
                        let map: HashMap<String, Ty> =
                            generics.iter().cloned().zip(args.iter().cloned()).collect();
                        fields.iter().all(|(_, field_ty)| {
                            is_copy_inner(&field_ty.substitute(&map), type_defs, visiting)
                        })
                    }
                    Some(TypeDef::Enum { variants, generics }) => {
                        let map: HashMap<String, Ty> =
                            generics.iter().cloned().zip(args.iter().cloned()).collect();
                        variants.iter().all(|(_, variant)| match variant {
                            nexa_semantic::VariantInfo::Unit => true,
                            nexa_semantic::VariantInfo::Tuple(tys) => tys
                                .iter()
                                .all(|t| is_copy_inner(&t.substitute(&map), type_defs, visiting)),
                            nexa_semantic::VariantInfo::Struct(fields) => {
                                fields.iter().all(|(_, t)| {
                                    is_copy_inner(&t.substitute(&map), type_defs, visiting)
                                })
                            }
                        })
                    }
                    // Generic parameter or unknown named type: move.
                    None => false,
                };
                visiting.remove(name);
                result
            }
        },
    }
}

fn contains_reference(ty: &Ty) -> bool {
    match ty {
        Ty::Reference { .. } => true,
        Ty::Named { args, .. } => args.iter().any(contains_reference),
        Ty::Tuple(items) => items.iter().any(contains_reference),
        Ty::Array { element, .. } | Ty::Range { element, .. } | Ty::TaskHandle(element) => {
            contains_reference(element)
        }
        Ty::Fn { params, ret, .. } => {
            params.iter().any(contains_reference) || contains_reference(ret)
        }
        // A closure may capture references even when its signature
        // does not mention any.
        Ty::FnPointer { extern_c, .. } => !extern_c,
        _ => false,
    }
}

/// Analyze every function body in a MIR program.
#[must_use]
pub fn analyze(program: &Program) -> Vec<Diagnostic> {
    let mut diagnostics = Vec::new();
    for body in &program.functions {
        diagnostics.extend(analyze_body(body, &program.type_defs));
    }
    diagnostics
}

// ---------------------------------------------------------------------------
// Places and state
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
enum ProjKey {
    Field(usize),
    Index,
    Deref,
    Downcast(usize),
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
struct PlaceKey {
    local: u32,
    path: Vec<ProjKey>,
}

impl PlaceKey {
    fn root(local: u32) -> Self {
        Self {
            local,
            path: Vec::new(),
        }
    }

    fn is_prefix_of(&self, other: &Self) -> bool {
        self.local == other.local
            && self.path.len() <= other.path.len()
            && self
                .path
                .iter()
                .zip(other.path.iter())
                .all(|(a, b)| proj_matches(a, b))
    }

    fn overlaps(&self, other: &Self) -> bool {
        self.is_prefix_of(other) || other.is_prefix_of(self)
    }

    fn has_deref(&self) -> bool {
        self.path.contains(&ProjKey::Deref)
    }

    /// Key of the holder place before the first deref, if any.
    fn holder_key(&self) -> Option<Self> {
        let pos = self.path.iter().position(|p| *p == ProjKey::Deref)?;
        Some(Self {
            local: self.local,
            path: self.path[..pos].to_vec(),
        })
    }
}

fn proj_matches(a: &ProjKey, b: &ProjKey) -> bool {
    a == b || (matches!(a, ProjKey::Index) && matches!(b, ProjKey::Index))
}

fn place_key(place: &Place) -> PlaceKey {
    PlaceKey {
        local: place.local.0,
        path: place
            .projections
            .iter()
            .map(|p| match p {
                Projection::Field { index, .. } => ProjKey::Field(*index),
                Projection::Index(_) => ProjKey::Index,
                Projection::Deref => ProjKey::Deref,
                Projection::Downcast { index, .. } => ProjKey::Downcast(*index),
            })
            .collect(),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Init {
    Uninit,
    Initialized,
    Moved,
    Partial,
    PossiblyMoved,
    PossiblyUninit,
}

fn join_init(a: Init, b: Init) -> Init {
    use Init::{Initialized as I, PossiblyMoved as PM, PossiblyUninit as PU, Uninit as U};
    if a == b {
        return a;
    }
    if a == PM || b == PM {
        return PM;
    }
    let uninit_like = |init: Init| matches!(init, U | PU);
    if (a == I && uninit_like(b))
        || (b == I && uninit_like(a))
        || (uninit_like(a) && uninit_like(b))
    {
        return PU;
    }
    PM
}

#[derive(Debug, Clone, PartialEq, Default)]
struct State {
    init: HashMap<PlaceKey, Init>,
    provenance: HashMap<PlaceKey, BTreeSet<u32>>,
}

impl State {
    fn join(&mut self, other: &State, body: &Body) -> bool {
        let mut changed = false;
        let keys: HashSet<PlaceKey> = self.init.keys().chain(other.init.keys()).cloned().collect();
        for key in keys {
            let joined = join_init(
                lookup_init(self, body, &key),
                lookup_init(other, body, &key),
            );
            if self.init.get(&key) != Some(&joined) {
                self.init.insert(key, joined);
                changed = true;
            }
        }
        for (key, ids) in &other.provenance {
            let entry = self.provenance.entry(key.clone()).or_default();
            let before = entry.len();
            entry.extend(ids.iter().copied());
            if entry.len() != before {
                changed = true;
            }
        }
        changed
    }
}

fn default_init(body: &Body, local: u32) -> Init {
    match body.locals[local as usize].kind {
        LocalKind::Param => Init::Initialized,
        _ => Init::Uninit,
    }
}

fn lookup_init(state: &State, body: &Body, key: &PlaceKey) -> Init {
    if let Some(init) = state.init.get(key) {
        return *init;
    }
    for len in (0..key.path.len()).rev() {
        let ancestor = PlaceKey {
            local: key.local,
            path: key.path[..len].to_vec(),
        };
        if let Some(init) = state.init.get(&ancestor) {
            return match init {
                // A partially moved aggregate: this field may still be
                // initialized (its own move would be recorded exactly).
                Init::Partial => Init::Initialized,
                other => *other,
            };
        }
    }
    default_init(body, key.local)
}

fn set_init(state: &mut State, key: &PlaceKey, value: Init) {
    state.init.retain(|k, _| !(key.is_prefix_of(k) && k != key));
    state.init.insert(key.clone(), value);
    if value == Init::Moved && !key.path.is_empty() {
        for len in 0..key.path.len() {
            let ancestor = PlaceKey {
                local: key.local,
                path: key.path[..len].to_vec(),
            };
            let current = state.init.get(&ancestor).copied();
            if !matches!(current, Some(Init::Moved | Init::PossiblyMoved)) {
                state.init.insert(ancestor, Init::Partial);
            }
        }
    }
    if value == Init::Initialized && !key.path.is_empty() {
        for len in 0..key.path.len() {
            let ancestor = PlaceKey {
                local: key.local,
                path: key.path[..len].to_vec(),
            };
            if state.init.get(&ancestor) == Some(&Init::Partial) {
                let still_moved = state.init.iter().any(|(k, v)| {
                    ancestor.is_prefix_of(k)
                        && k != &ancestor
                        && matches!(v, Init::Moved | Init::PossiblyMoved | Init::Partial)
                });
                if !still_moved {
                    state.init.insert(ancestor, Init::Initialized);
                }
            }
        }
    }
}

fn provenance_overlapping(state: &State, key: &PlaceKey) -> BTreeSet<u32> {
    let mut out = BTreeSet::new();
    for (place, ids) in &state.provenance {
        if place.overlaps(key) {
            out.extend(ids.iter().copied());
        }
    }
    out
}

fn clear_provenance(state: &mut State, key: &PlaceKey) {
    state.provenance.retain(|place, _| !key.is_prefix_of(place));
}

#[derive(Debug, Clone)]
struct BorrowRecord {
    mutable: bool,
    effective: Vec<PlaceKey>,
    span: Span,
}

// ---------------------------------------------------------------------------
// Analysis driver
// ---------------------------------------------------------------------------

type TokenSet = BTreeSet<(PlaceKey, u32)>;

#[derive(Default, Clone)]
struct ActiveSets {
    /// Borrow ids live after each statement (by index).
    after_stmt: Vec<BTreeSet<u32>>,
    /// Borrow ids live after the terminator.
    after_term: BTreeSet<u32>,
}

struct BodyAnalyzer<'a> {
    body: &'a Body,
    type_defs: &'a HashMap<String, TypeDef>,
    records: HashMap<u32, BorrowRecord>,
    diagnostics: Vec<Diagnostic>,
    seen: HashSet<(&'static str, u32, u32, String)>,
}

fn analyze_body(body: &Body, type_defs: &HashMap<String, TypeDef>) -> Vec<Diagnostic> {
    if body.blocks.is_empty() {
        return Vec::new();
    }
    let mut analyzer = BodyAnalyzer {
        body,
        type_defs,
        records: collect_borrows(body),
        diagnostics: Vec::new(),
        seen: HashSet::new(),
    };
    let reachable = reachable_blocks(body);
    // Forward fixpoint: entry state per block.
    let mut entry: Vec<Option<State>> = vec![None; body.blocks.len()];
    entry[0] = Some(initial_state(body));
    let mut changed = true;
    let mut rounds = 0;
    while changed && rounds < 10_000 {
        changed = false;
        rounds += 1;
        for block in 0..body.blocks.len() {
            if !reachable[block] {
                continue;
            }
            let Some(state) = entry[block].clone() else {
                continue;
            };
            let exit = analyzer.simulate(block, state, None).0;
            for successor in body.successors(BlockId(u32::try_from(block).unwrap_or(u32::MAX))) {
                let slot = &mut entry[successor.0 as usize];
                match slot {
                    None => {
                        *slot = Some(exit.clone());
                        changed = true;
                    }
                    Some(existing) => {
                        if existing.join(&exit, body) {
                            changed = true;
                        }
                    }
                }
            }
        }
    }
    // Snapshots of the state before each statement/terminator.
    let mut snapshots: Vec<Option<(Vec<State>, State)>> = vec![None; body.blocks.len()];
    for block in 0..body.blocks.len() {
        if let Some(state) = entry[block].clone() {
            let (_, snaps, term_snap) = analyzer.simulate(block, state, None);
            snapshots[block] = Some((snaps, term_snap));
        }
    }
    // Backward borrow-token liveness.
    let active = analyzer.borrow_liveness(&reachable, &snapshots);
    // Diagnostic pass with final entry states and liveness.
    for block in 0..body.blocks.len() {
        if !reachable[block] {
            continue;
        }
        if let Some(state) = entry[block].clone() {
            analyzer.simulate(block, state, Some(&active[block]));
        }
    }
    analyzer.diagnostics
}

fn initial_state(body: &Body) -> State {
    let mut state = State::default();
    for param in &body.params {
        state
            .init
            .insert(PlaceKey::root(param.0), Init::Initialized);
    }
    state
}

fn reachable_blocks(body: &Body) -> Vec<bool> {
    let mut reachable = vec![false; body.blocks.len()];
    let mut stack = vec![0usize];
    while let Some(block) = stack.pop() {
        if reachable[block] {
            continue;
        }
        reachable[block] = true;
        for successor in body.successors(BlockId(u32::try_from(block).unwrap_or(u32::MAX))) {
            stack.push(successor.0 as usize);
        }
    }
    reachable
}

fn collect_borrows(body: &Body) -> HashMap<u32, BorrowRecord> {
    let mut records = HashMap::new();
    for block in &body.blocks {
        for stmt in &block.statements {
            if let StatementKind::Assign { rvalue, .. } = &stmt.kind {
                let Rvalue::Borrow { id, mutable, place } = &**rvalue else {
                    continue;
                };
                let key = place_key(place);
                records.insert(
                    *id,
                    BorrowRecord {
                        mutable: *mutable,
                        effective: vec![key],
                        span: stmt.span,
                    },
                );
            }
        }
    }
    records
}

impl BodyAnalyzer<'_> {
    fn error(&mut self, code: &'static str, message: String, span: Span, help: &str) {
        let key = (code, span.start, span.end, message.clone());
        if self.seen.insert(key) {
            self.diagnostics
                .push(Diagnostic::error(code, message, span).with_help(help.to_owned()));
        }
    }

    fn place_name(&self, key: &PlaceKey) -> String {
        let local = &self.body.locals[key.local as usize];
        match &local.name {
            Some(name) if !name.starts_with('$') => format!("`{name}`"),
            _ => format!("`_{}`", key.local),
        }
    }

    /// Simulate one block. With `active` set, diagnostics are emitted;
    /// without, this is the silent state-transfer pass. Returns the exit
    /// state plus pre-state snapshots per statement and the terminator.
    fn simulate(
        &mut self,
        block: usize,
        mut state: State,
        active: Option<&ActiveSets>,
    ) -> (State, Vec<State>, State) {
        let mut snapshots = Vec::new();
        let statements = self.body.blocks[block].statements.clone();
        for (index, stmt) in statements.iter().enumerate() {
            snapshots.push(state.clone());
            let active_after = active
                .and_then(|a| a.after_stmt.get(index))
                .cloned()
                .unwrap_or_default();
            self.transfer_statement(stmt, &mut state, &active_after, active.is_some());
        }
        let term_snapshot = state.clone();
        let terminator = self.body.blocks[block].terminator.clone();
        let active_after = active.map_or_else(BTreeSet::new, |a| a.after_term.clone());
        self.transfer_terminator(&terminator, &mut state, &active_after, active.is_some());
        (state, snapshots, term_snapshot)
    }
}

impl BodyAnalyzer<'_> {
    fn transfer_statement(
        &mut self,
        stmt: &crate::Statement,
        state: &mut State,
        active_after: &BTreeSet<u32>,
        diagnose: bool,
    ) {
        match &stmt.kind {
            StatementKind::Assign { place, rvalue } => {
                let provenance =
                    self.transfer_rvalue(rvalue, state, active_after, diagnose, stmt.span);
                let dest = place_key(place);
                if diagnose {
                    self.check_mutation(&dest, state, active_after, stmt.span);
                    if !dest.path.is_empty() {
                        let ancestor = PlaceKey::root(dest.local);
                        if matches!(
                            lookup_init(state, self.body, &ancestor),
                            Init::Moved | Init::PossiblyMoved
                        ) && lookup_init(state, self.body, &dest) != Init::Initialized
                        {
                            self.error(
                                "NX0301",
                                format!(
                                    "cannot assign to a field of moved value {}",
                                    self.place_name(&dest)
                                ),
                                stmt.span,
                                "assign a fresh value to the whole variable first",
                            );
                        }
                    }
                }
                clear_provenance(state, &dest);
                if !provenance.is_empty() {
                    state.provenance.insert(dest.clone(), provenance);
                }
                set_init(state, &dest, Init::Initialized);
            }
            StatementKind::StorageLive(local) => {
                let key = PlaceKey::root(local.0);
                clear_provenance(state, &key);
                // Parameters arrive initialized from the caller.
                let init = if self.body.locals[local.0 as usize].kind == LocalKind::Param {
                    Init::Initialized
                } else {
                    Init::Uninit
                };
                set_init(state, &key, init);
            }
            StatementKind::StorageDead(local) => {
                let key = PlaceKey::root(local.0);
                if diagnose {
                    self.check_owner_gone(&key, active_after, stmt.span);
                }
                clear_provenance(state, &key);
                set_init(state, &key, Init::Uninit);
            }
            StatementKind::Drop(place) => {
                let key = place_key(place);
                if diagnose {
                    self.check_owner_gone(&key, active_after, stmt.span);
                }
                if lookup_init(state, self.body, &key) != Init::Uninit {
                    set_init(state, &key, Init::Moved);
                }
                clear_provenance(state, &key);
            }
            StatementKind::Nop => {}
        }
    }

    #[allow(clippy::too_many_lines)]
    fn transfer_terminator(
        &mut self,
        terminator: &Terminator,
        state: &mut State,
        active_after: &BTreeSet<u32>,
        diagnose: bool,
    ) {
        match terminator {
            Terminator::Goto(_) | Terminator::Unreachable => {}
            Terminator::SwitchInt { discr, .. } => {
                self.transfer_operand_read(discr, state, active_after, diagnose);
            }
            Terminator::Panic { message, .. } => {
                self.transfer_operand_consume(message, state, active_after, diagnose);
            }
            Terminator::Call {
                func,
                args,
                destination,
                span,
                ..
            } => {
                // Borrows passed as arguments are active during the call.
                let mut during = active_after.clone();
                for arg in args {
                    if let Some(place) = arg.place() {
                        during.extend(provenance_overlapping(state, &place_key(place)));
                    }
                }
                self.transfer_operand_read(func, state, &during, diagnose);
                let mut arg_provenance = BTreeSet::new();
                for arg in args {
                    arg_provenance
                        .extend(self.transfer_operand_consume(arg, state, &during, diagnose));
                }
                let dest = place_key(destination);
                clear_provenance(state, &dest);
                if contains_reference(&destination.ty) && !arg_provenance.is_empty() {
                    state.provenance.insert(dest.clone(), arg_provenance);
                }
                set_init(state, &dest, Init::Initialized);
                let _ = span;
            }
            Terminator::CallVirtual {
                receiver,
                args,
                destination,
                ..
            } => {
                let mut during = active_after.clone();
                for arg in std::iter::once(receiver).chain(args.iter()) {
                    if let Some(place) = arg.place() {
                        during.extend(provenance_overlapping(state, &place_key(place)));
                    }
                }
                let mut arg_provenance = BTreeSet::new();
                arg_provenance
                    .extend(self.transfer_operand_consume(receiver, state, &during, diagnose));
                for arg in args {
                    arg_provenance
                        .extend(self.transfer_operand_consume(arg, state, &during, diagnose));
                }
                let dest = place_key(destination);
                clear_provenance(state, &dest);
                if contains_reference(&destination.ty) && !arg_provenance.is_empty() {
                    state.provenance.insert(dest.clone(), arg_provenance);
                }
                set_init(state, &dest, Init::Initialized);
            }
            Terminator::Spawn {
                args, destination, ..
            } => {
                let mut during = active_after.clone();
                for arg in args {
                    if let Some(place) = arg.place() {
                        during.extend(provenance_overlapping(state, &place_key(place)));
                    }
                }
                let mut arg_provenance = BTreeSet::new();
                for arg in args {
                    arg_provenance
                        .extend(self.transfer_operand_consume(arg, state, &during, diagnose));
                }
                let dest = place_key(destination);
                clear_provenance(state, &dest);
                if contains_reference(&destination.ty) && !arg_provenance.is_empty() {
                    state.provenance.insert(dest.clone(), arg_provenance);
                }
                set_init(state, &dest, Init::Initialized);
            }
            Terminator::Await {
                handle,
                destination,
                ..
            } => {
                let provenance =
                    self.transfer_operand_consume(handle, state, active_after, diagnose);
                let dest = place_key(destination);
                clear_provenance(state, &dest);
                if contains_reference(&destination.ty) && !provenance.is_empty() {
                    state.provenance.insert(dest.clone(), provenance);
                }
                set_init(state, &dest, Init::Initialized);
            }
            Terminator::Return => {
                if diagnose {
                    self.check_return(state);
                }
            }
        }
    }

    fn check_return(&mut self, state: &State) {
        let return_key = PlaceKey::root(0);
        let ids = provenance_overlapping(state, &return_key);
        for id in ids {
            let Some(record) = self.records.get(&id).cloned() else {
                continue;
            };
            for effective in &record.effective {
                // A borrow through a deref of an external reference is
                // fine; a borrow of a local place dangles.
                if effective.has_deref()
                    && effective.holder_key().is_some_and(|h| h.path.is_empty())
                {
                    // Only dangling if the holder itself borrows a local,
                    // which is represented by another effective place.
                    continue;
                }
                self.error(
                    "NX0307",
                    format!(
                        "cannot return a reference to local value {}",
                        self.place_name(effective)
                    ),
                    record.span,
                    "return an owned value, or borrow from a parameter reference",
                );
                break;
            }
        }
    }

    fn check_owner_gone(&mut self, key: &PlaceKey, active_after: &BTreeSet<u32>, span: Span) {
        for id in active_after {
            if let Some(record) = self.records.get(id) {
                if record
                    .effective
                    .iter()
                    .any(|place| place.overlaps(key) && !place.has_deref())
                {
                    self.error(
                        "NX0308",
                        format!(
                            "borrow of {} outlives its owner",
                            self.place_name(key)
                        ),
                        span,
                        "the borrowed value is dropped here while a reference to it is still used later",
                    );
                    return;
                }
            }
        }
    }

    fn check_mutation(
        &mut self,
        dest: &PlaceKey,
        state: &State,
        active_after: &BTreeSet<u32>,
        span: Span,
    ) {
        let origin_ids = Self::origin_ids(dest, state);
        for id in active_after {
            if origin_ids.contains(id) {
                continue; // writing through the borrow itself
            }
            if let Some(record) = self.records.get(id) {
                if record.effective.iter().any(|place| place.overlaps(dest)) {
                    self.error(
                        "NX0304",
                        format!(
                            "cannot assign to {} while it is borrowed",
                            self.place_name(dest)
                        ),
                        span,
                        "end the borrow (last use of the reference) before assigning",
                    );
                    return;
                }
            }
        }
    }

    /// Borrow ids that a place is accessed through (deref holder).
    fn origin_ids(key: &PlaceKey, state: &State) -> BTreeSet<u32> {
        match key.holder_key() {
            Some(holder) => provenance_overlapping(state, &holder),
            None => BTreeSet::new(),
        }
    }
}

impl BodyAnalyzer<'_> {
    /// Process an rvalue; returns the borrow provenance of its result.
    fn transfer_rvalue(
        &mut self,
        rvalue: &Rvalue,
        state: &mut State,
        active_after: &BTreeSet<u32>,
        diagnose: bool,
        span: Span,
    ) -> BTreeSet<u32> {
        match rvalue {
            Rvalue::Use(operand) => {
                self.transfer_operand_consume(operand, state, active_after, diagnose)
            }
            Rvalue::Binary(_, lhs, rhs) => {
                self.transfer_operand_read(lhs, state, active_after, diagnose);
                self.transfer_operand_read(rhs, state, active_after, diagnose);
                BTreeSet::new()
            }
            Rvalue::Unary(_, operand) => {
                let provenance = self.transfer_operand_read(operand, state, active_after, diagnose);
                // Dereferencing a reference-to-reference copies the inner
                // reference, keeping its provenance.
                if contains_reference(operand.ty()) {
                    provenance
                } else {
                    BTreeSet::new()
                }
            }
            Rvalue::Borrow { id, mutable, place } => {
                let key = place_key(place);
                self.check_place_readable(&key, state, diagnose, span);
                self.check_index_operands(place, state, active_after, diagnose);
                let origin_ids = Self::origin_ids(&key, state);
                // Record effective places (through reborrows).
                let mut effective = vec![key.clone()];
                for origin in &origin_ids {
                    if let Some(record) = self.records.get(origin) {
                        effective.extend(record.effective.iter().cloned());
                    }
                }
                if let Some(record) = self.records.get_mut(id) {
                    for place in effective {
                        if !record.effective.contains(&place) {
                            record.effective.push(place);
                        }
                    }
                }
                if diagnose {
                    self.check_borrow_conflict(
                        *id,
                        *mutable,
                        &key,
                        &origin_ids,
                        active_after,
                        span,
                    );
                }
                BTreeSet::from([*id])
            }
            Rvalue::Aggregate(_, operands) => {
                let mut provenance = BTreeSet::new();
                for operand in operands {
                    provenance.extend(self.transfer_operand_consume(
                        operand,
                        state,
                        active_after,
                        diagnose,
                    ));
                }
                provenance
            }
            Rvalue::Closure { captures, .. } => {
                let mut provenance = BTreeSet::new();
                for operand in captures {
                    provenance.extend(self.transfer_operand_consume(
                        operand,
                        state,
                        active_after,
                        diagnose,
                    ));
                }
                provenance
            }
            Rvalue::Cast { operand, .. } | Rvalue::DynCoerce { operand, .. } => {
                self.transfer_operand_read(operand, state, active_after, diagnose)
            }
            Rvalue::Len(place) | Rvalue::Discriminant(place) => {
                let key = place_key(place);
                self.check_place_readable(&key, state, diagnose, span);
                self.check_index_operands(place, state, active_after, diagnose);
                BTreeSet::new()
            }
            Rvalue::IterElement { collection, index } => {
                self.transfer_operand_read(index, state, active_after, diagnose);
                let key = place_key(collection);
                self.check_place_readable(&key, state, diagnose, span);
                provenance_overlapping(state, &key)
            }
        }
    }

    fn check_borrow_conflict(
        &mut self,
        new_id: u32,
        mutable: bool,
        key: &PlaceKey,
        origin_ids: &BTreeSet<u32>,
        active_after: &BTreeSet<u32>,
        span: Span,
    ) {
        let new_effective = self
            .records
            .get(&new_id)
            .map_or_else(|| vec![key.clone()], |r| r.effective.clone());
        for id in active_after {
            if *id == new_id || origin_ids.contains(id) {
                continue;
            }
            let Some(record) = self.records.get(id) else {
                continue;
            };
            let overlaps = record
                .effective
                .iter()
                .any(|place| new_effective.iter().any(|new| new.overlaps(place)));
            if overlaps && (mutable || record.mutable) {
                self.error(
                    "NX0305",
                    format!(
                        "cannot borrow {} {} because it is already borrowed",
                        self.place_name(key),
                        if mutable { "as mutable" } else { "as shared" }
                    ),
                    span,
                    "a mutable borrow must be the only live borrow of a place",
                );
                return;
            }
        }
    }

    fn check_index_operands(
        &mut self,
        place: &Place,
        state: &mut State,
        active_after: &BTreeSet<u32>,
        diagnose: bool,
    ) {
        for projection in &place.projections {
            if let Projection::Index(index) = projection {
                self.transfer_operand_read(index, state, active_after, diagnose);
            }
        }
    }

    fn check_place_readable(&mut self, key: &PlaceKey, state: &State, diagnose: bool, span: Span) {
        if !diagnose {
            return;
        }
        match lookup_init(state, self.body, key) {
            Init::Initialized => {}
            Init::Moved => self.error(
                "NX0301",
                format!("use of moved value {}", self.place_name(key)),
                span,
                "the value was moved earlier; clone it or assign a fresh value first",
            ),
            Init::PossiblyMoved => self.error(
                "NX0301",
                format!("use of possibly moved value {}", self.place_name(key)),
                span,
                "the value is moved on some paths reaching this point",
            ),
            Init::Partial => self.error(
                "NX0301",
                format!("use of partially moved value {}", self.place_name(key)),
                span,
                "part of the value was moved earlier; use the remaining fields individually",
            ),
            Init::Uninit | Init::PossiblyUninit => self.error(
                "NX0302",
                format!("use of uninitialized value {}", self.place_name(key)),
                span,
                "assign a value before using it",
            ),
        }
    }

    /// Read an operand without moving it. Returns its provenance.
    fn transfer_operand_read(
        &mut self,
        operand: &Operand,
        state: &mut State,
        active_after: &BTreeSet<u32>,
        diagnose: bool,
    ) -> BTreeSet<u32> {
        let Some(place) = operand.place() else {
            return BTreeSet::new();
        };
        let key = place_key(place);
        self.check_place_readable(&key, state, diagnose, place.span);
        self.check_index_operands(place, state, active_after, diagnose);
        if diagnose {
            // Reading a place while a mutable borrow of it is live.
            let origin_ids = Self::origin_ids(&key, state);
            let holder_ids = provenance_overlapping(state, &key);
            for id in active_after {
                if origin_ids.contains(id) || holder_ids.contains(id) {
                    continue;
                }
                if let Some(record) = self.records.get(id) {
                    if record.mutable && record.effective.iter().any(|p| p.overlaps(&key)) {
                        self.error(
                            "NX0306",
                            format!(
                                "cannot use {} while it is mutably borrowed",
                                self.place_name(&key)
                            ),
                            place.span,
                            "use the mutable reference, or end the borrow first",
                        );
                        break;
                    }
                }
            }
        }
        provenance_overlapping(state, &key)
    }

    /// Consume an operand: `Move` places are moved, `Copy` places read.
    /// Returns the provenance carried by the value.
    fn transfer_operand_consume(
        &mut self,
        operand: &Operand,
        state: &mut State,
        active_after: &BTreeSet<u32>,
        diagnose: bool,
    ) -> BTreeSet<u32> {
        match operand {
            Operand::Copy(_) => self.transfer_operand_read(operand, state, active_after, diagnose),
            Operand::Move(place) => {
                let key = place_key(place);
                self.check_place_readable(&key, state, diagnose, place.span);
                self.check_index_operands(place, state, active_after, diagnose);
                let provenance = provenance_overlapping(state, &key);
                if diagnose {
                    if key.has_deref() && !is_copy(&place.ty, self.type_defs) {
                        self.error(
                            "NX0303",
                            format!(
                                "cannot move out of borrowed content {}",
                                self.place_name(&key)
                            ),
                            place.span,
                            "borrow the value instead, or clone it",
                        );
                    }
                    // Moving a place while a borrow of it is live.
                    for id in active_after {
                        if provenance.contains(id) {
                            continue;
                        }
                        if let Some(record) = self.records.get(id) {
                            if record.effective.iter().any(|p| p.overlaps(&key)) {
                                self.error(
                                    "NX0304",
                                    format!(
                                        "cannot move {} while it is borrowed",
                                        self.place_name(&key)
                                    ),
                                    place.span,
                                    "end the borrow (last use of the reference) before moving",
                                );
                                break;
                            }
                        }
                    }
                }
                clear_provenance(state, &key);
                set_init(state, &key, Init::Moved);
                provenance
            }
            Operand::Constant(_, _) | Operand::Function(_, _) | Operand::ConstRef(_, _) => {
                BTreeSet::new()
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Backward borrow-token liveness
// ---------------------------------------------------------------------------

impl BodyAnalyzer<'_> {
    fn borrow_liveness(
        &self,
        reachable: &[bool],
        snapshots: &[Option<(Vec<State>, State)>],
    ) -> Vec<ActiveSets> {
        let block_count = self.body.blocks.len();
        let mut live_in: Vec<TokenSet> = vec![TokenSet::new(); block_count];
        let mut changed = true;
        let mut rounds = 0;
        while changed && rounds < 10_000 {
            changed = false;
            rounds += 1;
            for block in (0..block_count).rev() {
                if !reachable[block] {
                    continue;
                }
                let Some((snaps, term_snap)) = &snapshots[block] else {
                    continue;
                };
                let mut live: TokenSet = TokenSet::new();
                for successor in self
                    .body
                    .successors(BlockId(u32::try_from(block).unwrap_or(u32::MAX)))
                {
                    live.extend(live_in[successor.0 as usize].iter().cloned());
                }
                live =
                    Self::reverse_terminator(&self.body.blocks[block].terminator, live, term_snap);
                for (index, stmt) in self.body.blocks[block].statements.iter().enumerate().rev() {
                    live = Self::reverse_statement(stmt, live, &snaps[index]);
                }
                if live != live_in[block] {
                    live_in[block] = live;
                    changed = true;
                }
            }
        }
        // Materialize per-statement active sets with final live-in values.
        let mut result = Vec::with_capacity(block_count);
        for block in 0..block_count {
            let mut active = ActiveSets::default();
            if reachable[block] {
                if let Some((snaps, term_snap)) = &snapshots[block] {
                    let mut live: TokenSet = TokenSet::new();
                    for successor in self
                        .body
                        .successors(BlockId(u32::try_from(block).unwrap_or(u32::MAX)))
                    {
                        live.extend(live_in[successor.0 as usize].iter().cloned());
                    }
                    active.after_term = live.iter().map(|(_, id)| *id).collect();
                    live = Self::reverse_terminator(
                        &self.body.blocks[block].terminator,
                        live,
                        term_snap,
                    );
                    let mut after_stmt =
                        vec![BTreeSet::new(); self.body.blocks[block].statements.len()];
                    for (index, stmt) in self.body.blocks[block].statements.iter().enumerate().rev()
                    {
                        after_stmt[index] = live.iter().map(|(_, id)| *id).collect();
                        live = Self::reverse_statement(stmt, live, &snaps[index]);
                    }
                    active.after_stmt = after_stmt;
                }
            }
            result.push(active);
        }
        result
    }

    fn reverse_statement(
        stmt: &crate::Statement,
        mut live: TokenSet,
        snapshot: &State,
    ) -> TokenSet {
        match &stmt.kind {
            StatementKind::Assign { place, rvalue } => {
                let dest = place_key(place);
                let dest_ids: BTreeSet<u32> = live
                    .iter()
                    .filter(|(place, _)| dest.is_prefix_of(place))
                    .map(|(_, id)| *id)
                    .collect();
                live.retain(|(place, _)| !dest.is_prefix_of(place));
                Self::reverse_rvalue(rvalue, &dest_ids, &mut live, snapshot);
                Self::generate_place_uses(place, &mut live, snapshot);
            }
            StatementKind::StorageLive(local) | StatementKind::StorageDead(local) => {
                live.retain(|(place, _)| place.local != local.0);
            }
            StatementKind::Drop(_) | StatementKind::Nop => {}
        }
        live
    }

    fn reverse_terminator(
        terminator: &Terminator,
        mut live: TokenSet,
        snapshot: &State,
    ) -> TokenSet {
        match terminator {
            Terminator::Goto(_) | Terminator::Unreachable => {}
            Terminator::SwitchInt { discr, .. } => {
                Self::generate_operand_use(discr, &mut live, snapshot);
            }
            Terminator::Panic { message, .. } => {
                Self::generate_operand_use(message, &mut live, snapshot);
            }
            Terminator::Call {
                func,
                args,
                destination,
                ..
            } => {
                Self::reverse_destination(destination, &mut live, snapshot, args);
                Self::generate_operand_use(func, &mut live, snapshot);
                for arg in args {
                    Self::generate_operand_use(arg, &mut live, snapshot);
                }
            }
            Terminator::CallVirtual {
                receiver,
                args,
                destination,
                ..
            } => {
                let sources: Vec<Operand> = std::iter::once(receiver.clone())
                    .chain(args.iter().cloned())
                    .collect();
                Self::reverse_destination(destination, &mut live, snapshot, &sources);
                Self::generate_operand_use(receiver, &mut live, snapshot);
                for arg in args {
                    Self::generate_operand_use(arg, &mut live, snapshot);
                }
            }
            Terminator::Spawn {
                args, destination, ..
            } => {
                Self::reverse_destination(destination, &mut live, snapshot, args);
                for arg in args {
                    Self::generate_operand_use(arg, &mut live, snapshot);
                }
            }
            Terminator::Await {
                handle,
                destination,
                ..
            } => {
                Self::reverse_destination(
                    destination,
                    &mut live,
                    snapshot,
                    std::slice::from_ref(handle),
                );
                Self::generate_operand_use(handle, &mut live, snapshot);
            }
            Terminator::Return => {
                let return_key = PlaceKey::root(0);
                for id in provenance_overlapping(snapshot, &return_key) {
                    live.insert((return_key.clone(), id));
                }
            }
        }
        live
    }

    fn reverse_destination(
        destination: &Place,
        live: &mut TokenSet,
        snapshot: &State,
        sources: &[Operand],
    ) {
        let dest = place_key(destination);
        let dest_ids: BTreeSet<u32> = live
            .iter()
            .filter(|(place, _)| dest.is_prefix_of(place))
            .map(|(_, id)| *id)
            .collect();
        live.retain(|(place, _)| !dest.is_prefix_of(place));
        for source in sources {
            if let Some(place) = source.place() {
                let key = place_key(place);
                for id in provenance_overlapping(snapshot, &key) {
                    if dest_ids.contains(&id) {
                        live.insert((key.clone(), id));
                    }
                }
            }
        }
    }

    fn reverse_rvalue(
        rvalue: &Rvalue,
        dest_ids: &BTreeSet<u32>,
        live: &mut TokenSet,
        snapshot: &State,
    ) {
        match rvalue {
            Rvalue::Use(operand)
            | Rvalue::Cast { operand, .. }
            | Rvalue::DynCoerce { operand, .. }
            | Rvalue::Unary(_, operand) => {
                Self::transfer_tokens(operand, dest_ids, live, snapshot);
                Self::generate_operand_use(operand, live, snapshot);
            }
            Rvalue::Aggregate(_, operands) => {
                for operand in operands {
                    Self::transfer_tokens(operand, dest_ids, live, snapshot);
                    Self::generate_operand_use(operand, live, snapshot);
                }
            }
            Rvalue::Closure { captures, .. } => {
                for operand in captures {
                    Self::transfer_tokens(operand, dest_ids, live, snapshot);
                    Self::generate_operand_use(operand, live, snapshot);
                }
            }
            Rvalue::Binary(_, lhs, rhs) => {
                Self::generate_operand_use(lhs, live, snapshot);
                Self::generate_operand_use(rhs, live, snapshot);
            }
            Rvalue::Borrow { id, place, .. } => {
                if dest_ids.contains(id) {
                    // The borrow is live from here; its origin holder (for
                    // reborrows) must stay live too.
                    let key = place_key(place);
                    if let Some(holder) = key.holder_key() {
                        for origin in provenance_overlapping(snapshot, &holder) {
                            live.insert((holder.clone(), origin));
                        }
                    }
                }
                Self::generate_place_uses(place, live, snapshot);
            }
            Rvalue::Len(place) | Rvalue::Discriminant(place) => {
                Self::generate_place_uses(place, live, snapshot);
            }
            Rvalue::IterElement { collection, index } => {
                let key = place_key(collection);
                for id in provenance_overlapping(snapshot, &key) {
                    if dest_ids.contains(&id) {
                        live.insert((key.clone(), id));
                    }
                }
                Self::generate_operand_use(index, live, snapshot);
            }
        }
    }

    fn transfer_tokens(
        operand: &Operand,
        dest_ids: &BTreeSet<u32>,
        live: &mut TokenSet,
        snapshot: &State,
    ) {
        if let Some(place) = operand.place() {
            let key = place_key(place);
            for id in provenance_overlapping(snapshot, &key) {
                if dest_ids.contains(&id) {
                    live.insert((key.clone(), id));
                }
            }
        }
    }

    fn generate_operand_use(operand: &Operand, live: &mut TokenSet, snapshot: &State) {
        if let Some(place) = operand.place() {
            let key = place_key(place);
            for id in provenance_overlapping(snapshot, &key) {
                live.insert((key.clone(), id));
            }
            Self::generate_place_uses(place, live, snapshot);
        }
    }

    fn generate_place_uses(place: &Place, live: &mut TokenSet, snapshot: &State) {
        for projection in &place.projections {
            if let Projection::Index(index) = projection {
                Self::generate_operand_use(index, live, snapshot);
            }
        }
    }
}
