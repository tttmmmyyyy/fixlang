//! Provenance analysis of the RC IR.
//!
//! The analysis abstractly interprets a function and tracks, for every boxed leaf of every variable,
//! its *provenance*: where the value came from. A leaf is `Fresh` (a newly produced value, uniquely
//! owned), `Unknown` (of unknown sharing — read out of a boxed container, a global, or the result of a
//! `Retain` that made a second reference), or `Arg(i, path)` (it flows unchanged from input `i`'s
//! leaf at `path`). Uniqueness is recovered later by resolving a function's provenance against the
//! uniqueness of its actual inputs (`Fresh` resolves to unique, `Unknown` to dynamic); that resolution
//! and the elimination it drives are a later pass, so this pass only computes provenance.
//!
//! `Retain` is the only operation that demotes a leaf (`Fresh`/`Arg` to `Unknown`): duplicating a
//! reference makes the value shared. It demotes every leaf in scope that may denote the object it
//! retains (`ownership::LeafAliases`), whichever variable it names, and a variable bound afterwards from a
//! demoted leaf starts out `Unknown`. So wherever a retain stands among the aliases of its object,
//! all of them read as shared after it. Everything else preserves provenance. A boxed container's
//! contents are not tracked (reading an element yields `Unknown`); an unboxed aggregate's children are
//! tracked, so a boxed value threaded through a tuple or an unboxed union (a loop state) keeps its
//! provenance.
//!
//! A branch's condition is read in one case: the arm a `match` on an `is_unique` flag takes for `true`
//! runs where the tested leaf's reference count was one, so that arm reads the leaf as `Fresh` however
//! little is known about where the value came from. Everywhere else the interpretation ignores what a
//! branch decided.
//!
//! A function's parameters are seeded symbolically (`Arg`), primitive results are declared by
//! `result_prov` and composed with the operands, and branches join by set union. Each function's
//! effect — its result provenance, symbolic in its parameters — is computed to a fixed point (so
//! recursion converges) and substituted at a direct call site; an indirect call is conservatively
//! `Unknown`.

use crate::ast::builtin_op::BuiltinOp;
use crate::ast::name::FullName;
use crate::ast::type_env::TypeEnv;
use crate::ast::types::TypeNode;
use crate::constants::{BOOL_TRUE_TAG, IS_UNIQUE_FLAG_FIELD, IS_UNIQUE_VALUE_FIELD};
use crate::fixstd::builtin::{ArrayIsStorageUniqueOp, IsUniqueOp, IS_UNIQUE_VALUE_ARG};
use crate::misc::{grow_stack, Map, Set};
use crate::rc_ir::ast::{
    FieldPath, FuncRef, MatchArm, RcExpr, RcExprNode, RcFunc, RcProgram, RcRhs, RcVar,
};
use crate::rc_ir::leaf_map::{LeafKey, LeafMap};
use crate::rc_ir::ownership::{LeafAliases, VarTable};
use std::collections::hash_map::Entry;
use std::fmt;
use std::sync::Arc;

/// The origin of one boxed leaf.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub enum LeafOrigin {
    /// A newly produced value: an allocation, or a force-unique op's result. Resolves to `Unique`.
    Fresh,
    /// Of unknown sharing: read out of a boxed container, a global, or duplicated by a `Retain`.
    /// Resolves to `Dynamic`. An absorbing state (`Fresh`/`Arg` demote to it, never back).
    Unknown,
    /// Carried unchanged from input `i`'s leaf at the given path (identity, projection, passthrough).
    Arg(usize, FieldPath),
}

/// The origin of one boxed leaf as a set of `LeafOrigin`s: usually a singleton, several after a
/// branch join, empty for an absent union variant (the bottom of the lattice).
pub type LeafOrigins = Set<LeafOrigin>;

/// The origins of a leaf that has just the one.
pub fn sole_origin(origin: LeafOrigin) -> LeafOrigins {
    let mut origins = Set::default();
    origins.insert(origin);
    origins
}

/// The provenance of a whole value: the origins of each of its boxed leaves.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct Provenance(LeafMap<LeafOrigins>);

impl Provenance {
    /// A value with no boxed leaf (a scalar or a fieldless aggregate).
    pub fn empty() -> Provenance {
        Provenance(LeafMap::empty())
    }

    /// The origins of each boxed leaf of a value of type `ty`, keyed by its path. `leaf` is called once
    /// per boxed leaf with that path, so it can describe the leaf (e.g. record `Arg(i, path)`).
    pub fn build_shape(
        ty: &Arc<TypeNode>,
        type_env: &TypeEnv,
        leaf: &dyn Fn(&FieldPath) -> LeafOrigins,
    ) -> Provenance {
        Provenance(LeafMap::build_shape(ty, type_env, leaf))
    }

    /// The provenance whose every boxed leaf is `origin`.
    pub fn uniform(ty: &Arc<TypeNode>, type_env: &TypeEnv, origin: LeafOrigin) -> Provenance {
        Provenance(LeafMap::uniform(ty, type_env, sole_origin(origin)))
    }

    /// The provenance whose every boxed leaf is bottom (the empty set) — an absent union variant.
    pub fn uniform_bottom(ty: &Arc<TypeNode>, type_env: &TypeEnv) -> Provenance {
        Provenance::build_shape(ty, type_env, &|_| Set::default())
    }

    /// The provenance of the result of an operation that produces one uniquely owned value among
    /// values of unknown sharing: every boxed leaf under `path` is `Fresh`, every other leaf `Unknown`.
    pub fn fresh_under(ty: &Arc<TypeNode>, type_env: &TypeEnv, path: &[usize]) -> Provenance {
        Provenance::uniform(ty, type_env, LeafOrigin::Unknown)
            .set_leaves_under(path, LeafOrigin::Fresh)
    }

    /// The provenance whose every boxed leaf at path `π` is `Arg(arg_index, π)` — the whole value of
    /// input `arg_index` carried through unchanged.
    pub fn arg_passthrough(ty: &Arc<TypeNode>, type_env: &TypeEnv, arg_index: usize) -> Provenance {
        Provenance::build_shape(ty, type_env, &|path: &FieldPath| {
            sole_origin(LeafOrigin::Arg(arg_index, path.clone()))
        })
    }

    /// Pointwise join (branch merge): the leaf origins are unioned per path. Both operands have the
    /// same type, hence the same boxed-leaf paths.
    fn join(&self, other: &Provenance) -> Provenance {
        Provenance(
            self.0
                .zip_with(&other.0, "provenance", |a, b| a.union(b).cloned().collect()),
        )
    }

    /// The origins recorded for the boxed leaf at path `π`. `None` where `π` is not a boxed leaf of
    /// this value — a scalar, or an aggregate queried at a non-leaf path such as its root `[]`, so a
    /// query at the root answers whether the whole value is a single boxed leaf. A recorded `⊥` is the
    /// empty set, which is a different answer: it is the bottom of the lattice and resolves to
    /// `Unique`.
    pub fn leaf_origins_at(&self, path: &[usize]) -> Option<&LeafOrigins> {
        self.0.get(path)
    }

    /// The origins of every boxed leaf, in no particular order (the paths are not reported).
    pub fn leaves(&self) -> impl Iterator<Item = &LeafOrigins> {
        self.0.leaves()
    }

    /// The origins of every boxed leaf under `path`, in no particular order. A path that is itself a
    /// leaf yields that leaf; one that names an aggregate — the root of an unboxed union, say —
    /// yields the leaves beneath it.
    pub fn leaf_origins_under<'a>(
        &'a self,
        path: &'a [usize],
    ) -> impl Iterator<Item = &'a LeafOrigins> {
        self.0.leaves_under(path)
    }

    /// Substitute the `Arg(j, σ)` symbols of a declared provenance with the operands' provenance:
    /// `Arg(j, σ)` becomes operand `j`'s leaf origins at `σ`. `Fresh`/`Unknown` stay. Used to compose a
    /// primitive's declared `result_prov` (and, later, a callee's effect) with its actual operands.
    fn compose(&self, operand_provs: &[Provenance]) -> Provenance {
        Provenance(self.0.map_leaves(|_, origins| {
            let mut out = Set::default();
            for origin in origins {
                match origin {
                    LeafOrigin::Fresh => {
                        out.insert(LeafOrigin::Fresh);
                    }
                    LeafOrigin::Unknown => {
                        out.insert(LeafOrigin::Unknown);
                    }
                    // Every `Arg` names an operand: an op declares only its own argument slots, and a
                    // call supplies one operand per input of the callee's result provenance.
                    LeafOrigin::Arg(j, arg_path) => {
                        let operand = operand_provs.get(*j).unwrap_or_else(|| {
                            unreachable!(
                                "a declaration names input {} but {} operands were supplied",
                                j,
                                operand_provs.len()
                            )
                        });
                        // A declared `Arg(j, σ)` names a boxed leaf of operand `j`.
                        let operand_origins = operand.leaf_origins_at(arg_path).unwrap_or_else(|| {
                            unreachable!(
                                "a declaration names input {} at {:?}, which is not a boxed leaf of it",
                                j, arg_path
                            )
                        });
                        for operand_origin in operand_origins {
                            out.insert(operand_origin.clone());
                        }
                    }
                }
            }
            out
        }))
    }

    /// The provenance of field `i`: the leaves whose path descends through field `i`, with that head
    /// index stripped. A boxed value or a scalar has no such leaf, so it projects to the empty value.
    fn project(&self, i: usize) -> Provenance {
        Provenance(self.0.project(i))
    }

    /// Give every boxed leaf under `path` the origin `origin` alone. An empty path covers the whole
    /// value.
    fn set_leaves_under(&self, path: &[usize], origin: LeafOrigin) -> Provenance {
        Provenance(
            self.0
                .map_leaves_under(path, |_| sole_origin(origin.clone())),
        )
    }

    /// Demote every boxed leaf under `path` to `Unknown` (the effect of duplicating the reference with a
    /// `Retain`). An empty path demotes the whole value.
    fn demote(&self, path: &[usize]) -> Provenance {
        self.set_leaves_under(path, LeafOrigin::Unknown)
    }

    /// Whether the boxed leaf at `path` has `Unknown` among its origins, which makes it `Dynamic`
    /// whatever its other origins are.
    fn may_be_unknown_at(&self, path: &[usize]) -> bool {
        self.leaf_origins_at(path)
            .is_some_and(|origins| origins.contains(&LeafOrigin::Unknown))
    }
}

impl fmt::Display for Provenance {
    /// A readable one-line rendering, for the RC IR dump: a value with no boxed leaf as `unboxed`, a
    /// boxed value (one leaf at the root) as its origins, and anything else as its leaves rendered
    /// `π=origins`, sorted by path, inside braces.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.0.is_empty() {
            return write!(f, "unboxed");
        }
        if self.0.len() == 1 {
            let (path, origins) = self.0.iter().next().unwrap();
            if path.is_empty() {
                return write!(f, "{}", leaf_origins_to_string(origins));
            }
        }
        let mut entries: Vec<(&FieldPath, &LeafOrigins)> = self.0.iter().collect();
        entries.sort_by(|a, b| a.0.cmp(b.0));
        let inner = entries
            .iter()
            .map(|(path, origins)| {
                let p = path.iter().map(|i| format!(".{}", i)).collect::<String>();
                format!("{}={}", p, leaf_origins_to_string(origins))
            })
            .collect::<Vec<_>>()
            .join(", ");
        write!(f, "{{{}}}", inner)
    }
}

/// Render a leaf origin as `fresh` / `unknown` / `arg{i}{.path}`, joining several with `|`, and the
/// empty set (an absent union variant) as `_`.
fn leaf_origins_to_string(origins: &LeafOrigins) -> String {
    if origins.is_empty() {
        return "_".to_string();
    }
    // Sort for a deterministic dump (the set has no inherent order).
    let mut parts: Vec<String> = origins
        .iter()
        .map(|s| match s {
            LeafOrigin::Fresh => "fresh".to_string(),
            LeafOrigin::Unknown => "unknown".to_string(),
            LeafOrigin::Arg(i, path) => {
                let p = path.iter().map(|i| format!(".{}", i)).collect::<String>();
                format!("arg{}{}", i, p)
            }
        })
        .collect();
    parts.sort();
    parts.join(" | ")
}

/// The compile-time reference-count verdict for one boxed leaf, obtained by resolving its provenance
/// against the uniqueness of a function's inputs: `Fresh` resolves to `Unique`, `Unknown` to `Dynamic`,
/// and `Arg(i, π)` to input `i`'s verdict at `π`. A two-point lattice with `Unique < Dynamic`, so a
/// leaf of several origins is `Unique` only when every origin is.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum SharingVerdict {
    /// The leaf's reference is the only one there is, established at compile time.
    Unique,
    /// How widely the leaf is shared is settled at run time, by reading its reference count.
    Dynamic,
}

/// The resolved uniqueness of a whole value: the `SharingVerdict` of each of its boxed leaves,
/// mirroring `Provenance` with a verdict in place of each leaf's origins.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct Uniqueness(LeafKey<SharingVerdict>);

impl Uniqueness {
    /// The `SharingVerdict` of the boxed leaf at path `π`. `π` is always a boxed leaf of this shape:
    /// it comes from an `Arg`, which addresses a boxed leaf of the input's type, so a miss is a
    /// malformed provenance and aborts.
    fn verdict_at(&self, path: &[usize]) -> SharingVerdict {
        self.0.at(path)
    }

    /// The verdicts written one letter per boxed leaf, `U` for `Unique` and `D` for `Dynamic`, in
    /// canonical path order. Uniquenesses of one shape spell strings of one length, which differ
    /// wherever the verdicts do.
    pub fn spelling(&self) -> String {
        self.0.spell(|verdict| match verdict {
            SharingVerdict::Unique => 'U',
            SharingVerdict::Dynamic => 'D',
        })
    }

    /// The uniqueness shape of a value of type `ty` whose every boxed leaf is `Dynamic` — the input
    /// uniqueness of a function whose caller supplies no static information (an entry point, an
    /// indirectly reached function, or the baseline version of any function).
    pub fn all_dynamic(ty: &Arc<TypeNode>, type_env: &TypeEnv) -> Uniqueness {
        Uniqueness(LeafKey::uniform(ty, type_env, SharingVerdict::Dynamic))
    }
}

/// Resolve one leaf's origins against the input uniqueness: `Unique` unless some origin is `Dynamic`
/// (an `Unknown`, or an `Arg` reaching a `Dynamic` input leaf). An empty set (an absent union variant,
/// the bottom of the lattice) resolves to `Unique`.
fn resolve_leaf(origins: &LeafOrigins, inputs: &[Uniqueness]) -> SharingVerdict {
    for origin in origins {
        let rc = match origin {
            LeafOrigin::Fresh => SharingVerdict::Unique,
            LeafOrigin::Unknown => SharingVerdict::Dynamic,
            // `Arg(i, path)` names input `i`, which `resolve` always supplies (a parameter per key,
            // plus the capture), so the index is in range; an out-of-range index is malformed.
            LeafOrigin::Arg(i, path) => inputs
                .get(*i)
                .unwrap_or_else(|| {
                    unreachable!(
                        "Arg names input {} but resolve was given {} inputs",
                        i,
                        inputs.len()
                    )
                })
                .verdict_at(path),
        };
        if rc == SharingVerdict::Dynamic {
            return SharingVerdict::Dynamic;
        }
    }
    SharingVerdict::Unique
}

/// Resolve a provenance against the uniqueness of its function's inputs, mapping each boxed leaf to
/// its `SharingVerdict`. `inputs` must give the uniqueness of every input the provenance's `Arg`
/// leaves name — a parameter per index, plus the capture past them (an unspecialized function's are
/// all `Dynamic`). A provenance with no `Arg` leaf (e.g. an all-`Unknown` one) references none, so it
/// needs no inputs.
///
/// A value with no boxed leaf resolves to the empty map, so a specialization key built from the
/// resolved uniqueness reflects only the boxed leaves and ignores how the unboxed structure nests.
pub fn resolve(prov: &Provenance, inputs: &[Uniqueness]) -> Uniqueness {
    Uniqueness(prov.0.to_key(|origins| resolve_leaf(origins, inputs)))
}

/// Whether the boxed leaf at path `π` of a value with this provenance is statically `Unique`, given
/// its function's input uniqueness.
pub fn leaf_is_unique(prov: &Provenance, path: &[usize], inputs: &[Uniqueness]) -> bool {
    // A declared uniqueness check names a boxed leaf of its operand, and a value's type decides both
    // its leaves and the shape of its provenance.
    let origins = prov.leaf_origins_at(path).unwrap_or_else(|| {
        unreachable!("no provenance leaf at {:?}, where a checked leaf is", path)
    });
    resolve_leaf(origins, inputs) == SharingVerdict::Unique
}

/// The provenance analysis of one function or global initializer: a forward abstract interpretation
/// that records each variable's provenance at its binding point.
struct Interpreter<'a> {
    /// The type definitions, for resolving a value's type to the paths of its boxed leaves.
    type_env: &'a TypeEnv,
    /// Each function's result provenance, symbolic in its parameters (`Arg`), used to compose a
    /// direct call at its call site. Built to a fixed point before the recording pass.
    func_result_provs: &'a Map<FuncRef, Provenance>,
    /// Which boxed leaves of the body's variables may denote one object, which decides what a `Retain`
    /// demotes.
    leaf_aliases: &'a LeafAliases,
    /// The provenance of each local in scope at the program point the interpretation has reached.
    env: Env,
    /// The function each local closure value targets, so a call through it resolves to a direct
    /// callee. Populated as `Closure` bindings are interpreted (a forward pass sees them first).
    closure_targets: Map<FullName, FuncRef>,
    /// The provenance recorded at each variable's binding, for the dump. Names are globally unique.
    bindings: Map<FullName, Provenance>,
    /// For each operation that branches on a container's uniqueness (a force-unique op or `is_unique`),
    /// keyed by its result variable, the provenance of that container operand at the operation's
    /// program point. Unlike `bindings` (a value's provenance where it is bound), this is read from the
    /// live environment at the operation, so a container demoted to `Unknown` by an intervening `Retain` is
    /// seen as `Unknown` here — the flow-sensitive fact unique-check elimination needs to decide, per
    /// operation, whether the container is still unique.
    unique_check_operand_provs: Map<FullName, Provenance>,
    /// For each call, keyed by its result variable, the provenance of each argument at the call's
    /// program point. Specialization keys the callee's clone on these (resolved against the caller's
    /// own input uniqueness), again taking the call-point value rather than the arguments' bindings.
    call_arg_provs: Map<FullName, Vec<Provenance>>,
    /// The result of each `is_unique`, mapped to the path of the leaf whose reference count it tested,
    /// so that destructuring the result can pair the flag it returns with the value it returns.
    is_unique_tested_paths: Map<FullName, FieldPath>,
    /// A variable holding an `is_unique` flag, mapped to the value the same operation returned and the
    /// path of the tested leaf. The arm a `match` on that flag takes for `true` runs where the leaf's
    /// reference count was one, so that arm may read the leaf as uniquely owned.
    flag_to_tested_leaf: Map<FullName, (RcVar, FieldPath)>,
}

/// The provenance of each local in scope at the program point the interpretation has reached.
///
/// Every arm of a `match` starts from the provenances held before the `match`. While an arm is
/// interpreted, the provenances it overwrites are kept aside, and they are put back when the arm ends.
/// The cost of a `match` therefore depends on what its arms write, however many locals are in scope.
#[derive(Default)]
struct Env {
    /// The provenance of each local in scope.
    provs: Map<FullName, Provenance>,
    /// One table per arm being interpreted, the innermost last: for each local the arm has written,
    /// the provenance it had when the arm started, or `None` where the arm binds it.
    overwritten: Vec<Map<FullName, Option<Provenance>>>,
}

impl Env {
    /// The provenance of the local `name`, or `None` where it is out of scope.
    fn get(&self, name: &FullName) -> Option<&Provenance> {
        self.provs.get(name)
    }

    /// Set the provenance of the local `name`, whether it is being bound or changed.
    fn insert(&mut self, name: FullName, prov: Provenance) {
        let before = self.provs.insert(name.clone(), prov);
        if let Some(overwritten) = self.overwritten.last_mut() {
            overwritten.entry(name).or_insert(before);
        }
    }

    /// Apply `change` to the provenance of the local `name`, which must be in scope.
    fn change(&mut self, name: &FullName, change: impl FnOnce(&Provenance) -> Provenance) {
        let before = self.get(name).unwrap_or_else(|| {
            unreachable!(
                "the provenance of `{}` changes out of its scope",
                name.to_string()
            )
        });
        let after = change(before);
        self.insert(name.clone(), after);
    }

    /// Start an arm of a `match`. `leave_arm` ends it.
    fn enter_arm(&mut self) {
        self.overwritten.push(Map::default());
    }

    /// End the arm `enter_arm` started, going back to the provenances held when it started. Returns
    /// the provenance at the arm's exit of each local the arm changed, leaving out the ones it bound.
    fn leave_arm(&mut self) -> Map<FullName, Provenance> {
        let overwritten = self
            .overwritten
            .pop()
            .unwrap_or_else(|| unreachable!("an arm ends without having started"));
        let mut changed = Map::default();
        for (name, before) in overwritten {
            let Some(before) = before else {
                self.provs.remove(&name);
                continue;
            };
            let at_exit = self
                .provs
                .insert(name.clone(), before)
                .unwrap_or_else(|| unreachable!("a local an arm wrote left the environment"));
            changed.insert(name, at_exit);
        }
        changed
    }

    /// Move past a `match`, given what `leave_arm` returned for each of its arms. A local that some
    /// arm changed gets the join of its provenances at the exits of all the arms. At the exit of an arm
    /// that did not change it, a local has the provenance it had before the `match`.
    ///
    /// # Examples
    /// When `x` is `Fresh` before a `match` of two arms and one arm makes it `Unknown`, the origins of
    /// `x` after the `match` are `{Fresh, Unknown}`.
    fn join_arms(&mut self, changed_by_arms: Vec<Map<FullName, Provenance>>) {
        let arm_count = changed_by_arms.len();
        // For each local some arm changed, the join over the arms that changed it, and how many did.
        let mut changed: Map<FullName, (Provenance, usize)> = Map::default();
        for (name, at_exit) in changed_by_arms.into_iter().flatten() {
            match changed.entry(name) {
                Entry::Vacant(entry) => {
                    entry.insert((at_exit, 1));
                }
                Entry::Occupied(mut entry) => {
                    let (joined, changing_arm_count) = entry.get_mut();
                    *joined = joined.join(&at_exit);
                    *changing_arm_count += 1;
                }
            }
        }
        for (name, (joined, changing_arm_count)) in changed {
            self.change(&name, |before| {
                if changing_arm_count < arm_count {
                    joined.join(before)
                } else {
                    joined
                }
            });
        }
    }
}

impl<'a> Interpreter<'a> {
    /// An interpreter for one function or global initializer, with every table it records into
    /// empty. `func_result_provs` is the whole program's effects, which a direct call composes with,
    /// and `leaf_aliases` is of the body to interpret.
    fn new(
        type_env: &'a TypeEnv,
        func_result_provs: &'a Map<FuncRef, Provenance>,
        leaf_aliases: &'a LeafAliases,
    ) -> Self {
        Interpreter {
            type_env,
            func_result_provs,
            leaf_aliases,
            env: Env::default(),
            closure_targets: Map::default(),
            bindings: Map::default(),
            unique_check_operand_provs: Map::default(),
            call_arg_provs: Map::default(),
            is_unique_tested_paths: Map::default(),
            flag_to_tested_leaf: Map::default(),
        }
    }

    /// Seed a parameter (or capture) as the symbolic input `Arg(arg_index, π)`.
    fn seed_param(&mut self, var: &RcVar, arg_index: usize) {
        let prov = Provenance::arg_passthrough(&var.ty, self.type_env, arg_index);
        self.record(var, &prov);
    }

    /// Record a variable's provenance both in the live environment and in the binding table.
    fn record(&mut self, var: &RcVar, prov: &Provenance) {
        // The environment tracks a value as it changes; the binding table names it once.
        self.env.insert(var.name.clone(), prov.clone());
        let previous = self.bindings.insert(var.name.clone(), prov.clone());
        assert!(
            previous.is_none(),
            "`{}` is bound twice in one function",
            var.name.to_string()
        );
    }

    /// The provenance of an operand. A global is shared from its initializer on, so its boxed leaves
    /// are `Unknown`; a local is bound before it is read, so the environment holds it.
    fn prov_of(&self, var: &RcVar) -> Provenance {
        if !var.name.is_local() {
            return Provenance::uniform(&var.ty, self.type_env, LeafOrigin::Unknown);
        }
        self.env
            .get(&var.name)
            .unwrap_or_else(|| {
                unreachable!(
                    "local `{}` is read before its binding",
                    var.name.to_string()
                )
            })
            .clone()
    }

    /// Interpret an expression, moving the environment forward to its exit. Returns the provenance of
    /// the expression's value (the value its final `Ret` returns).
    fn interpret(&mut self, node: &RcExprNode) -> Provenance {
        grow_stack(|| self.interpret_inner(node))
    }

    /// The body of `interpret`: each construct records what it binds and hands the environment on to
    /// its continuation, and a `Ret` ends the walk with the provenance of the value it names.
    /// `interpret` wraps this so that a deeply nested body does not exhaust the stack.
    fn interpret_inner(&mut self, node: &RcExprNode) -> Provenance {
        match node.expr.as_ref() {
            RcExpr::Ret(x) => self.prov_of(x),
            // Interpreting the arms of a `match` changes the environment (a variable demoted on one arm
            // but live after the match must stay demoted downstream), so it is handled separately from
            // the other right-hand sides, which only read it.
            RcExpr::Let(x, RcRhs::Match(scrut, arms), cont) => {
                let result = self.interpret_match(scrut, arms);
                self.record(x, &result);
                self.interpret(cont)
            }
            RcExpr::Let(x, rhs, cont) => {
                let prov = self.interpret_rhs(x, rhs);
                self.record(x, &prov);
                self.interpret(cont)
            }
            RcExpr::Retain(var, path, _, cont) => {
                self.demote_retained(var, path);
                // A retain is how a second reference to a value comes into existence, so it ends what
                // an `is_unique` established: the count it read is no longer the count that holds.
                // Every pending flag goes, whichever value it tested — the refinement
                // `refine_by_unique_flag` performs would otherwise restore a value the retain had just
                // shared.
                self.is_unique_tested_paths.clear();
                self.flag_to_tested_leaf.clear();
                self.interpret(cont)
            }
            // `Eval` only observes its variable; like a release it creates no lasting alias, so the
            // provenance environment is unchanged.
            RcExpr::Release(_, _, _, cont) | RcExpr::Eval(_, cont) => self.interpret(cont),
            RcExpr::DestructureUnboxed(container, fields, cont) => {
                // The container is unboxed, so its fields carry the tracked provenance projected
                // from it.
                let container_prov = self.prov_of(container);
                for (idx, fv) in fields {
                    let field_prov = container_prov.project(*idx);
                    self.record(fv, &field_prov);
                }
                self.note_unique_flag(container, fields);
                self.interpret(cont)
            }
        }
    }

    /// Demote to `Unknown` every boxed leaf in scope that may denote an object a `Retain` of the
    /// subtree `path` of `var` acts on.
    fn demote_retained(&mut self, var: &RcVar, path: &FieldPath) {
        // Reference counting is inserted for locals only, so the retained value is in scope.
        assert!(
            self.env.get(&var.name).is_some(),
            "the retained `{}` is not a local in scope",
            var.name.to_string()
        );
        for (name, leaf) in self.leaf_aliases.sharing_with(self.type_env, var, path) {
            // A variable bound later, or in another arm, is out of scope here.
            let Some(prov) = self.env.get(name) else {
                continue;
            };
            // Demoting a leaf that may be `Unknown` already changes no verdict. An object is often
            // retained many times, so most leaves are passed over here.
            if !prov.may_be_unknown_at(leaf) {
                self.env.change(name, |prov| prov.demote(leaf));
            }
        }
    }

    /// The provenance produced by a `let`'s right-hand side (excluding `Match`, handled by the
    /// caller because its arms change the environment).
    ///
    /// One operation is read here rather than through its `result_prov`: see `is_unique_result`.
    fn interpret_rhs(&mut self, result: &RcVar, rhs: &RcRhs) -> Provenance {
        match rhs {
            RcRhs::Var(y) => self.prov_of(y),
            RcRhs::Builtin(op, args) => {
                let arg_provs: Vec<Provenance> = args.iter().map(|a| self.prov_of(a)).collect();
                let arg_tys: Vec<Arc<TypeNode>> = args.iter().map(|a| a.ty.clone()).collect();
                // `is_unique` is the one operation that answers a uniqueness question rather than
                // acting on it, so its result is what makes a branch's condition readable as a fact
                // about a value (`interpret_match` refines the `true` arm with it), and it is also
                // the one whose own result is that fact rather than a value the operands compose
                // into. The array-storage variant answers the same question for `Array`.
                let answers_uniqueness = is_is_unique_op(op.as_ref());
                // Snapshot the checked container operand of a uniqueness-branching operation at this
                // program point, for unique-check elimination to resolve later.
                if let Some(check) = op.unique_check_operand(&arg_tys, self.type_env) {
                    self.unique_check_operand_provs.insert(
                        result.name.clone(),
                        arg_provs[check.container_index].clone(),
                    );
                    if answers_uniqueness {
                        self.is_unique_tested_paths
                            .insert(result.name.clone(), check.path.clone());
                    }
                }
                if answers_uniqueness {
                    return is_unique_result(
                        &result.ty,
                        self.type_env,
                        &arg_provs[IS_UNIQUE_VALUE_ARG],
                    );
                }
                let decl = op.result_prov(&result.ty, &arg_tys, self.type_env);
                decl.compose(&arg_provs)
            }
            RcRhs::Closure(fref, _) => {
                // `{funptr, capture}`: the capture is a freshly allocated (or null) object. Remember
                // which function this closure targets so a later call through it resolves directly.
                self.closure_targets
                    .insert(result.name.clone(), fref.clone());
                Provenance::uniform(&result.ty, self.type_env, LeafOrigin::Fresh)
            }
            RcRhs::App(callee, args) => self.interpret_app(result, callee, args),
            RcRhs::Match(..) => {
                unreachable!("a Match rhs is handled by interpret_inner")
            }
        }
    }

    /// The provenance of a call. A direct call — one whose callee resolves to a known function (a
    /// closure value built here, or a top-level function referenced by name) — composes that
    /// function's result provenance with the actual arguments. An indirect call is conservatively
    /// `Unknown`.
    ///
    /// A callee's result provenance is symbolic in its capture as well as its parameters, while a
    /// call supplies only the arguments. The capture never survives into it: the capture object is
    /// boxed, so the reads out of it at the callee's entry give every captured value `Unknown`, and
    /// the object itself cannot be part of a result of a different type. `compose` therefore finds an
    /// operand for every `Arg` it meets.
    fn interpret_app(&mut self, result: &RcVar, callee: &RcVar, args: &[RcVar]) -> Provenance {
        // Snapshot the arguments' provenance at this call's program point, for specialization to key
        // the callee's clone on (again, the call-point value rather than the arguments' bindings).
        let arg_provs: Vec<Provenance> = args.iter().map(|a| self.prov_of(a)).collect();
        self.call_arg_provs
            .insert(result.name.clone(), arg_provs.clone());

        let target = self.closure_targets.get(&callee.name).cloned().or_else(|| {
            let fref = FuncRef {
                name: callee.name.clone(),
            };
            self.func_result_provs.contains_key(&fref).then_some(fref)
        });
        let Some(fref) = target else {
            return Provenance::uniform(&result.ty, self.type_env, LeafOrigin::Unknown);
        };
        // Both ways of resolving the target name a function of the program, and every function has a
        // result provenance.
        self.func_result_provs
            .get(&fref)
            .unwrap_or_else(|| {
                unreachable!(
                    "callee `{}` has no result provenance",
                    fref.name.to_string()
                )
            })
            .compose(&arg_provs)
    }

    /// Record that a `DestructureUnboxed` takes apart an `is_unique` result, pairing the flag it returns with
    /// the value it returns so that a `match` on that flag can refine the value in its `true` arm.
    ///
    /// The pairing holds only where the tested leaf is a boxed leaf of the value: `is_unique` reports
    /// an unboxed value as unique unconditionally, which says nothing about the boxed leaves inside it.
    /// A result reached any other way (projected field by field, say) is simply not paired, and the
    /// refinement is skipped.
    fn note_unique_flag(&mut self, container: &RcVar, fields: &[(usize, RcVar)]) {
        let Some(path) = self.is_unique_tested_paths.get(&container.name).cloned() else {
            return;
        };
        let field = |i: usize| fields.iter().find(|(idx, _)| *idx == i).map(|(_, v)| v);
        let (Some(flag), Some(value)) = (field(IS_UNIQUE_FLAG_FIELD), field(IS_UNIQUE_VALUE_FIELD))
        else {
            return;
        };
        self.flag_to_tested_leaf
            .insert(flag.name.clone(), (value.clone(), path));
    }

    /// Refine the environment at the head of an arm, where the branch's condition is an `is_unique`
    /// flag and the arm is its `true` one. Reaching that arm means the tested leaf's reference count
    /// was one — no other holder exists — so the arm may read the leaf as uniquely owned however little
    /// the analysis knows about where the value came from. A `Retain` inside the arm demotes it again,
    /// as it does any other leaf.
    fn refine_by_unique_flag(&mut self, scrut: &RcVar, arm: &MatchArm) {
        if arm.tag != Some(BOOL_TRUE_TAG) {
            return;
        }
        let Some((value, path)) = self.flag_to_tested_leaf.get(&scrut.name) else {
            return;
        };
        // The flag and the value are bound by one `DestructureUnboxed` upstream of this `match`, so the value
        // is in scope here.
        self.env.change(&value.name, |prov| {
            prov.set_leaves_under(path, LeafOrigin::Fresh)
        });
    }

    /// Interpret a function body from its parameters (seeded symbolically as `Arg`) and return its
    /// result provenance, recording each binding into `self.bindings`.
    fn run_func(&mut self, func: &RcFunc) -> Provenance {
        for (i, p) in func.params.iter().enumerate() {
            self.seed_param(p, i);
        }
        if let Some(cap) = &func.capture {
            // The capture sits just past the parameters in the argument numbering.
            self.seed_param(cap, func.params.len());
        }
        self.interpret(&func.body)
    }

    /// Interpret a `match`: run each arm from the pre-branch environment, then join the arms' result
    /// provenances and what they changed in the environment. The joined environment carries a demotion
    /// that happened on only one arm forward to the continuation (a variable made `Unknown` in one
    /// branch must stay `Unknown` where the branches merge).
    fn interpret_match(&mut self, scrut: &RcVar, arms: &[MatchArm]) -> Provenance {
        let scrut_prov = self.prov_of(scrut);
        let mut joined_result: Option<Provenance> = None;
        let mut changed_by_arms = vec![];
        for arm in arms {
            self.env.enter_arm();
            self.refine_by_unique_flag(scrut, arm);
            // The variable an arm binds is the variant's value, projected from the scrutinee's
            // expanded shape (a variant arm of an unboxed union), or the whole scrutinee (a
            // catch-all).
            if let Some(binder) = &arm.binder {
                let payload_prov = match arm.tag {
                    Some(tag) => scrut_prov.project(tag),
                    None => scrut_prov.clone(),
                };
                self.record(binder, &payload_prov);
            }
            let arm_prov = self.interpret(&arm.body);
            changed_by_arms.push(self.env.leave_arm());
            joined_result = Some(match joined_result {
                None => arm_prov,
                Some(acc) => acc.join(&arm_prov),
            });
        }
        self.env.join_arms(changed_by_arms);
        // A match has at least one arm (an `if` lowers to two, a union match to one per variant), so
        // the loop ran; an empty match would leave the result shape-less, which code generation also
        // rejects.
        joined_result.unwrap_or_else(|| unreachable!("a match has at least one arm"))
    }
}

/// Whether an operation answers a uniqueness question about its operand — the generic
/// `unsafe_is_unique` or its array-storage counterpart. Both return `(Bool, operand)` and are read
/// through `is_unique_result` rather than their `result_prov`.
fn is_is_unique_op(op: &dyn BuiltinOp) -> bool {
    let any = op.as_any();
    any.is::<IsUniqueOp>() || any.is::<ArrayIsStorageUniqueOp>()
}

/// The provenance of an `is_unique` result: the flag, plus the value it was asked about, whose leaves
/// carry the operand's — reading a reference count leaves the value exactly as shared as it was.
///
/// This one operation is read here rather than through its `result_prov`, because the declaration
/// there says two things at once. An `Arg` leaf states both "the result leaf has the operand leaf's
/// sharing" and "the op leaves that operand leaf unconsumed", and `is_unique` may only say the first:
/// being treated as consuming is what forces a retain on a later use of the operand, which is what
/// makes the count it reads honest (`IsUniqueOp::result_prov` spells this out). With no way to
/// declare the sharing alone, the sharing half is applied here.
///
/// What it buys: `Debug::assert_unique` is an `is_unique` whose false arm aborts, so without this
/// every value passed through it would come out of unknown sharing — reaching for it to find out
/// whether a value is being copied would remove the very elimination under investigation.
fn is_unique_result(
    result_ty: &Arc<TypeNode>,
    type_env: &TypeEnv,
    operand: &Provenance,
) -> Provenance {
    Provenance::build_shape(result_ty, type_env, &|path| {
        // The result is `(Bool, a)` — an unboxed pair whose flag holds no boxed leaf, so every leaf
        // descends through the value.
        let (field, rest) = path
            .split_first()
            .expect("an is_unique result is an unboxed pair, so its leaves have non-empty paths");
        if *field != IS_UNIQUE_VALUE_FIELD {
            unreachable!("an is_unique flag is a fieldless union, so it has no boxed leaf");
        }
        // The result's leaves under the value field are the operand's own, so the operand records one
        // at every path reached here.
        operand
            .leaf_origins_at(rest)
            .unwrap_or_else(|| unreachable!("the is_unique operand has no leaf at {:?}", rest))
            .clone()
    })
}

/// The result of analyzing a whole program. Names are globally unique, so each map is a single flat
/// table keyed by variable name.
pub struct ProvenanceAnalysis {
    /// Each variable's provenance at its binding point (for the RC IR dump annotation).
    pub bindings: Map<FullName, Provenance>,
    /// For each operation that branches on a container's uniqueness (a force-unique op or `is_unique`,
    /// keyed by its result variable), that container operand's provenance at the operation's program
    /// point, which unique-check elimination resolves.
    pub unique_check_operand_provs: Map<FullName, Provenance>,
    /// For each call (keyed by its result variable), the arguments' provenance at the call's program
    /// point, which specialization resolves to key the callee's clone.
    pub call_arg_provs: Map<FullName, Vec<Provenance>>,
}

/// Move one function's entries into a whole-program table, where `role` says what a name does in it
/// ("is bound", say) so a collision reads as a sentence.
fn merge_by_unique_name<V>(whole: &mut Map<FullName, V>, one: Map<FullName, V>, role: &str) {
    for (name, value) in one {
        let previous = whole.insert(name.clone(), value);
        assert!(
            previous.is_none(),
            "`{}` {} in two functions",
            name.to_string(),
            role
        );
    }
}

/// Analyze every function and global initializer of `prog`, after computing each function's result
/// provenance to a fixed point so that a call composes its callee's effect.
pub fn analyze_program(prog: &RcProgram, type_env: &TypeEnv) -> ProvenanceAnalysis {
    let func_leaf_aliases: Map<FuncRef, LeafAliases> = prog
        .funcs
        .values()
        .map(|f| (f.name.clone(), LeafAliases::of(&VarTable::of(f), type_env)))
        .collect();
    // Phase 1: compute each function's effect (its result provenance, symbolic in its parameters) to
    // a fixed point. A direct call substitutes the callee's effect, so recursion needs iteration;
    // the lattice is finite and the join is monotone, so it converges. Start each effect at `⊥`.
    let mut func_result_provs: Map<FuncRef, Provenance> = prog
        .funcs
        .values()
        .map(|f| {
            (
                f.name.clone(),
                Provenance::uniform_bottom(&f.ret_ty, type_env),
            )
        })
        .collect();
    loop {
        let mut next = func_result_provs.clone();
        let mut changed = false;
        for func in prog.funcs.values() {
            let mut interpreter =
                Interpreter::new(type_env, &func_result_provs, &func_leaf_aliases[&func.name]);
            let result = interpreter.run_func(func);
            let merged = func_result_provs[&func.name].join(&result);
            if merged != func_result_provs[&func.name] {
                next.insert(func.name.clone(), merged);
                changed = true;
            }
        }
        func_result_provs = next;
        if !changed {
            break;
        }
    }

    // Phase 2: record every variable's provenance using the converged func_result_provs.
    let mut bindings = Map::default();
    let mut unique_check_operand_provs = Map::default();
    let mut call_arg_provs = Map::default();
    // These tables mix every function's and every global's results, which the analysis may do only
    // because RC IR names are unique across the program: a name recorded twice would let one
    // function's provenance answer a question about another's variable.
    let mut merge = |interpreter: Interpreter| {
        merge_by_unique_name(&mut bindings, interpreter.bindings, "is bound");
        merge_by_unique_name(
            &mut unique_check_operand_provs,
            interpreter.unique_check_operand_provs,
            "names a uniqueness check",
        );
        merge_by_unique_name(
            &mut call_arg_provs,
            interpreter.call_arg_provs,
            "names a call",
        );
    };
    for func in prog.funcs.values() {
        let mut interpreter =
            Interpreter::new(type_env, &func_result_provs, &func_leaf_aliases[&func.name]);
        interpreter.run_func(func);
        merge(interpreter);
    }
    for glob in &prog.globals {
        let leaf_aliases = LeafAliases::of(&VarTable::body_only(&glob.init), type_env);
        let mut interpreter = Interpreter::new(type_env, &func_result_provs, &leaf_aliases);
        interpreter.interpret(&glob.init);
        merge(interpreter);
    }
    ProvenanceAnalysis {
        bindings,
        unique_check_operand_provs,
        call_arg_provs,
    }
}

#[cfg(test)]
mod tests {
    use super::{resolve, sole_origin, Env, LeafOrigin, Provenance, SharingVerdict, Uniqueness};
    use crate::ast::name::FullName;
    use crate::misc::Set;

    /// A single boxed value's provenance: one leaf at the root path.
    fn boxed(origin: LeafOrigin) -> Provenance {
        Provenance([(vec![], sole_origin(origin))].into_iter().collect())
    }
    /// A boxed value produced where it is bound, so nothing else holds a reference to it.
    fn fresh() -> Provenance {
        boxed(LeafOrigin::Fresh)
    }
    /// A boxed value of unknown sharing.
    fn unknown() -> Provenance {
        boxed(LeafOrigin::Unknown)
    }
    /// A boxed value carried through unchanged from input `i`'s leaf at `path`.
    fn arg(i: usize, path: Vec<usize>) -> Provenance {
        boxed(LeafOrigin::Arg(i, path))
    }
    /// An unboxed aggregate: each child's leaves keyed under the child's field index.
    fn agg(children: Vec<Provenance>) -> Provenance {
        let mut leaves = vec![];
        for (i, child) in children.iter().enumerate() {
            for (path, origins) in child.0.iter() {
                let mut p = vec![i];
                p.extend(path.iter().copied());
                leaves.push((p, origins.clone()));
            }
        }
        Provenance(leaves.into_iter().collect())
    }
    /// A resolved uniqueness from its `(path, verdict)` leaves.
    fn uniq(leaves: Vec<(Vec<usize>, SharingVerdict)>) -> Uniqueness {
        Uniqueness(leaves.into_iter().collect())
    }

    /// A leaf reached by two branches carries both branches' origins, so an answer read off it holds
    /// on either path — picking one of them would claim a value is unique where one branch shares it.
    #[test]
    fn join_unions_leaf_origins() {
        let joined = fresh().join(&unknown());
        let origins = joined.leaf_origins_at(&[]).unwrap();
        assert!(origins.contains(&LeafOrigin::Fresh));
        assert!(origins.contains(&LeafOrigin::Unknown));
        assert_eq!(origins.len(), 2);
    }

    /// A retain names one leaf of an aggregate, so only that leaf becomes shared: a sibling boxed
    /// value the retain never touched stays uniquely owned.
    #[test]
    fn demote_only_the_named_leaf() {
        // `(fresh, fresh)`, demoting child 0, leaves child 1 fresh.
        let a = agg(vec![fresh(), fresh()]);
        assert_eq!(a.demote(&[0]), agg(vec![unknown(), fresh()]));
    }

    /// A retain of a whole value reaches every leaf beneath it, whatever each leaf's origins were.
    #[test]
    fn demote_empty_path_demotes_whole_value() {
        let a = agg(vec![fresh(), arg(0, vec![])]);
        assert_eq!(a.demote(&[]), agg(vec![unknown(), unknown()]));
    }

    /// An operation declared to pass an input through reports the sharing of whatever was actually
    /// supplied there, so a freshly produced operand comes out fresh.
    #[test]
    fn compose_substitutes_arg_with_operand_leaf() {
        // A declaration `arg0` composed with operand 0 = `fresh` yields `fresh`.
        assert_eq!(arg(0, vec![]).compose(&[fresh()]), fresh());
    }

    /// A declaration may name a leaf inside an operand rather than the whole of it, and composition
    /// descends to that leaf — the case of an op that returns a field of an unboxed argument.
    #[test]
    fn compose_substitutes_arg_through_a_subpath() {
        // A declaration `arg0.1` composed with operand 0 = `(unboxed, fresh)` yields `fresh`.
        let operand = agg(vec![Provenance::empty(), fresh()]);
        assert_eq!(arg(0, vec![1]).compose(&[operand]), fresh());
    }

    /// Composition substitutes the `Arg` symbols of a declaration and leaves its other origins
    /// standing, so a leaf declared to come from either an allocation or an input reports both.
    #[test]
    fn compose_keeps_fresh_and_unknown_and_unions_with_arg() {
        // `{fresh | arg1}` (a union-mod-style phi) composed with operand 1 = `dyn` yields
        // `{fresh | dyn}`.
        let mut origins = Set::default();
        origins.insert(LeafOrigin::Fresh);
        origins.insert(LeafOrigin::Arg(1, vec![]));
        let declared = Provenance([(vec![], origins)].into_iter().collect());
        let composed = declared.compose(&[Provenance::empty(), unknown()]);
        let out = composed.leaf_origins_at(&[]).unwrap();
        assert!(out.contains(&LeafOrigin::Fresh));
        assert!(out.contains(&LeafOrigin::Unknown));
        assert_eq!(out.len(), 2);
    }

    /// A leaf of an aggregate is addressed by its own path, so a reader that knows where a boxed
    /// value sits inside an unboxed value reaches its origins directly.
    #[test]
    fn leaf_at_navigates_to_the_boxed_leaf() {
        let a = agg(vec![Provenance::empty(), arg(1, vec![0])]);
        assert!(a
            .leaf_origins_at(&[1])
            .unwrap()
            .contains(&LeafOrigin::Arg(1, vec![0])));
    }

    /// Reading a child out of an aggregate — a destructured field, or an unboxed union's payload —
    /// yields that child's own provenance, keyed from the child's root.
    #[test]
    fn project_reads_an_aggregate_child() {
        let a = agg(vec![fresh(), unknown()]);
        assert_eq!(a.project(0), fresh());
        assert_eq!(a.project(1), unknown());
    }

    /// A scalar, an empty aggregate, and an all-unboxed aggregate share one representation — the
    /// empty map — so no recorded aggregate structure can disagree with the type, and a join of two
    /// such values stays that one representation.
    #[test]
    fn a_fieldless_value_is_the_empty_map() {
        assert_eq!(agg(vec![]), Provenance::empty());
        assert_eq!(
            agg(vec![Provenance::empty(), Provenance::empty()]),
            Provenance::empty()
        );
        assert_eq!(
            Provenance::empty().join(&Provenance::empty()),
            Provenance::empty()
        );
    }

    /// The rendering a dump reader sees tells the four shapes apart: a fieldless value as `unboxed`,
    /// a bottom leaf as `_`, a boxed value as its origins, and an aggregate as its leaves by path.
    #[test]
    fn to_string_renders_leaves() {
        assert_eq!(Provenance::empty().to_string(), "unboxed");
        let bottom = Provenance([(vec![], Set::default())].into_iter().collect());
        assert_eq!(bottom.to_string(), "_");
        assert_eq!(fresh().to_string(), "fresh");
        assert_eq!(
            agg(vec![fresh(), unknown()]).to_string(),
            "{.0=fresh, .1=unknown}"
        );
    }

    /// Where a match's arms merge, a local that any arm changed takes the join over every arm's exit,
    /// and an arm that did not change it contributes the provenance before the match. A local no arm
    /// changed keeps its provenance, and a local bound in an arm goes out of scope.
    #[test]
    fn join_arms_joins_what_the_arms_changed() {
        let [changed_by_one, changed_by_both, untouched, bound_in_arm] = [
            "changed_by_one",
            "changed_by_both",
            "untouched",
            "bound_in_arm",
        ]
        .map(FullName::local);
        let mut env = Env::default();
        for name in [&changed_by_one, &changed_by_both, &untouched] {
            env.insert(name.clone(), arg(0, vec![]));
        }

        env.enter_arm();
        env.insert(changed_by_one.clone(), unknown());
        env.insert(changed_by_both.clone(), unknown());
        env.insert(bound_in_arm.clone(), fresh());
        let first = env.leave_arm();

        // The second arm starts from the provenances before the match.
        env.enter_arm();
        assert_eq!(env.get(&changed_by_one), Some(&arg(0, vec![])));
        assert_eq!(env.get(&bound_in_arm), None);
        env.insert(changed_by_both.clone(), fresh());
        let second = env.leave_arm();

        env.join_arms(vec![first, second]);
        assert_eq!(
            env.get(&changed_by_one),
            Some(&unknown().join(&arg(0, vec![])))
        );
        assert_eq!(env.get(&changed_by_both), Some(&unknown().join(&fresh())));
        assert_eq!(env.get(&untouched), Some(&arg(0, vec![])));
        assert_eq!(env.get(&bound_in_arm), None);
    }

    /// A change made in an arm of an inner match is also a change made by the outer arm that contains
    /// the inner match. It reaches the join of the outer match, and it is undone before the outer
    /// match's next arm.
    #[test]
    fn a_change_in_a_nested_arm_reaches_the_outer_join() {
        let x = FullName::local("x");
        let mut env = Env::default();
        env.insert(x.clone(), fresh());

        env.enter_arm();
        env.enter_arm();
        env.insert(x.clone(), unknown());
        let inner = env.leave_arm();
        env.join_arms(vec![inner]);
        let outer = env.leave_arm();
        assert_eq!(env.get(&x), Some(&fresh()));

        env.enter_arm();
        let other = env.leave_arm();
        env.join_arms(vec![outer, other]);
        assert_eq!(env.get(&x), Some(&unknown().join(&fresh())));
    }

    /// A local an arm writes more than once goes back to the provenance it had when the arm started:
    /// the one before the match for a local bound before it, and out of scope for a local the arm
    /// bound. The join takes the last provenance written in the arm.
    #[test]
    fn leaving_an_arm_undoes_every_write_to_a_local() {
        let [bound_before, bound_in_arm] = ["bound_before", "bound_in_arm"].map(FullName::local);
        let mut env = Env::default();
        env.insert(bound_before.clone(), arg(0, vec![]));

        env.enter_arm();
        env.insert(bound_before.clone(), fresh());
        env.insert(bound_before.clone(), unknown());
        env.insert(bound_in_arm.clone(), fresh());
        env.insert(bound_in_arm.clone(), unknown());
        let writing = env.leave_arm();
        assert_eq!(env.get(&bound_before), Some(&arg(0, vec![])));
        assert_eq!(env.get(&bound_in_arm), None);

        env.enter_arm();
        let other = env.leave_arm();
        env.join_arms(vec![writing, other]);
        assert_eq!(
            env.get(&bound_before),
            Some(&unknown().join(&arg(0, vec![])))
        );
        assert_eq!(env.get(&bound_in_arm), None);
    }

    /// A resolved uniqueness reflects the boxed leaves alone, so a specialization keyed on it treats
    /// two values alike however their unboxed structure nests.
    #[test]
    fn resolve_keys_only_the_boxed_leaves() {
        // A boxed-leaf-free value resolves to the empty map.
        assert_eq!(resolve(&agg(vec![]), &[]), uniq(vec![]));
        assert_eq!(
            resolve(&agg(vec![Provenance::empty(), Provenance::empty()]), &[]),
            uniq(vec![])
        );
        // A value with a boxed leaf keeps that leaf's verdict at its path.
        assert_eq!(
            resolve(&agg(vec![Provenance::empty(), fresh()]), &[]),
            uniq(vec![(vec![1], SharingVerdict::Unique)])
        );
    }
}
