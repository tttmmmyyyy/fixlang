//! Bounds-check elimination on the RC IR.
//!
//! A builtin operation that checks an index against an array's bounds declares the check
//! (`BuiltinOp::range_checks`). Where this pass proves `0 <= index < size` at the operation, it
//! drops the check (`BuiltinOp::assuming_in_range`).
//!
//! The proof reads six kinds of fact about `I64` values:
//!
//! - **Guards.** In an arm of a `match` on `int_lt(a, b)`, `int_leq(a, b)` or `int_eq(a, b)`, the
//!   comparison came out the way the arm says; in an arm of a `match` on its `bool_neg`, the other
//!   way.
//! - **Checks already passed.** Past an operation that checks an index, the index is in range
//!   (`BuiltinOp::range_checks`).
//! - **What an operation computes.** `i + 1` is one more than `i` where it does not wrap around, an
//!   `I64` converted from a `U8` is at most 255, and so on (`BodyWalk::bind_arithmetic`).
//! - **Facts about a function's inputs** that hold at every call of the function.
//! - **Facts about a function's result** that hold at every return of it: that an `I64` in it is
//!   no smaller than 0 or 1, or how it compares with the size of an array among the inputs or in the result,
//!   and that an array in it has the size of one among the inputs (`ResultFacts`).
//! - **The sizes of the arrays in global values**: that one is no smaller than some constant, as a
//!   table written as an array literal is (`GlobalSizes`).
//!
//! Each is stated as `a <= b + c` for a constant `c`, and a comparison is proven by chaining such
//! facts (`Facts`).
//!
//! Facts about inputs are what reaches a loop. A loop is a function calling itself, with its counter and
//! its bound among the inputs. `range(0, arr.@size).fold(s, f)` becomes such a function, with the
//! counter `next`, the bound `end` and `arr` among its inputs. It is entered with `next = 0` and
//! `end = arr.@size`, and it calls itself with `next + 1` and the same `end` and `arr`, under the
//! guard `next < end`. So at every call, `next` is non-negative and `end` is the size of `arr`, and
//! under the guard, `arr.@(next)` reads in range.
//!
//! The facts about inputs and results are found by an optimistic fixpoint. Every candidate fact is
//! first taken to hold. Each body is walked under the facts of its function and of the results of
//! the functions it calls, and a fact that some call or some return does not establish is dropped,
//! until every body has been walked under the facts that are left. These hold at every call and
//! every return that runs, by induction over the calls and returns of an execution in the order they
//! happen: what a body does up to one of them depends on its own call and on the returns before.
//!
//! The sizes in global values are found by one run of that fixpoint that assumes none, and used by a
//! second.
//!
//! Only a function the pass sees every call of has facts about its inputs: one the program reaches
//! only by calling it by name, which nothing outside the program reaches. Every function that takes no
//! capture has facts about its result.
//!
//! Sizes are compared through the arrays they belong to. An array has the size of the array it was
//! made from by an operation that keeps the size (`BuiltinOp::kept_sizes`, which `set` and `swap`
//! declare, among others), and a `match` whose every arm gives an array of one size gives an array
//! of that size. So a fact about the size of one holds of every array in such a chain, including
//! the arrays a loop threads through its calls.
//!
//! A loop whose checks would be proven if its inputs bore relations nothing outside it states is
//! split into a version entered where a test of those relations holds and a version that runs as
//! before (`versioning`). The checks the relations prove are dropped from the first alone.
//!
//! Of the checks left, those of indices a constant apart that are made one after another are made at
//! once (`merging`).

use self::facts::{Comparison, Facts, Origin, Outcome, Term, UpperBounds};
use self::merging::{check_before, find_groups, CheckLeft, Group};
use crate::ast::builtin_op::BuiltinOp;
use crate::ast::name::FullName;
use crate::ast::type_env::TypeEnv;
use crate::ast::types::TypeNode;
use crate::constants::{BOOL_TRUE_TAG, MAX_ALLOCATION_BYTES};
use crate::fixstd::builtin::{
    integral_ty_range, ArrayAppendValueCapacityUncheckedOp, ArrayCheckRangeOp, ArrayCheckSizeOp,
    ArrayGetSizeOp, ArrayLitOp, ArrayUnsafeEmptyOp, ArrayUnsafeGetBoundsUncheckedOp, BitwiseOp,
    BoolNegOp, CastFloatOp, CastIntToFloatOp, CastIntegralOp, ConstantArrayLitOp, FloatAddOp,
    FloatEqOp, FloatLessThanOp, FloatLessThanOrEqOp, FloatLitOp, FloatMulOp, FloatNegOp,
    FloatSubOp, IntAddOp, IntDivOp, IntEqOp, IntLessThanOp, IntLessThanOrEqOp, IntLitOp, IntMulOp,
    IntNegOp, IntRemOp, IntSubOp, MakeStructOp, MakeUnionOp, ShiftOp, StructGetOp, UnaryBitOp,
    APPEND_VALUE_ARRAY_ARG, APPEND_VALUE_COUNT_ARG,
};
use crate::misc::{grow_stack, Map, Set};
use crate::object::occupies_no_storage;
use crate::rc_ir::ast::{
    for_each_node, is_ret_of, map_children, FieldPath, FuncRef, MatchArm, RangeBound, RangeCheck,
    RcExpr, RcExprNode, RcFunc, RcGlobalInit, RcProgram, RcRhs, RcVar,
};
use num_bigint::BigInt;
use std::any::Any;
use std::collections::BTreeSet;
use std::mem;
use std::sync::Arc;

mod facts;
mod merging;
mod stopping;
mod versioning;

/// Drop every range check of `prog` whose index the pass proves in range, after splitting the loops
/// whose checks a test on entry would let it prove (`versioning`), and merge checks among those left
/// (`merging`).
///
/// `prog` must be generated with its range checks: the pass relies on an index out of range
/// stopping the program.
pub fn eliminate_bounds_checks(prog: &mut RcProgram, type_env: &TypeEnv) {
    let analysis = Analysis::of(prog, type_env);
    let split = versioning::split_loops(prog, type_env, &analysis);
    prog.rewrite_bodies(|body| analysis.checks.rewrite(body, type_env));
    for func in split {
        prog.funcs.insert(func.name.clone(), func);
    }
}

/// What the fixpoint finds of a program.
struct Analysis {
    /// The input leaves of each function whose every call the pass sees.
    input_leaves: Map<FuncRef, InputLeaves>,
    /// What holds of the inputs of each of those functions at every call of it.
    facts: Map<FuncRef, LeafFacts>,
    /// What holds of the result of each function at every return of it.
    results: Map<FuncRef, ResultFacts>,
    /// How large the arrays in the global values are.
    global_sizes: GlobalSizes,
    /// What is known of the range checks of the program.
    checks: CheckFindings,
}

/// What walks find of the range checks in the bodies they walk.
#[derive(Clone, Default)]
struct CheckFindings {
    /// The variables bound to an operation whose every range check is proven.
    proven: Set<FullName>,
    /// The checks of each other operation that makes any, in the order it makes them, under the
    /// variable bound to it.
    left: Map<FullName, Vec<CheckLeft>>,
}

impl CheckFindings {
    /// `body` with the checks proven dropped, and those left merged where they can be.
    fn rewrite(&self, body: &RcExprNode, type_env: &TypeEnv) -> RcExprNode {
        let groups = find_groups(body, &self.left, type_env);
        let mut dropped = self.proven.clone();
        for group in groups.values() {
            dropped.extend(group.ops.iter().cloned());
        }
        rewrite_checks(body, &dropped, &groups)
    }

    /// Add what `other` found of other bodies.
    fn extend(&mut self, other: CheckFindings) {
        self.proven.extend(other.proven);
        self.left.extend(other.left);
    }
}

/// For each global value, the paths to the arrays in it known not to be empty, each with a size the
/// array is no smaller than.
type GlobalSizes = Map<FullName, Vec<(FieldPath, i64)>>;

/// What is known of a program that a walk over any body of it may use.
#[derive(Clone, Copy)]
struct ProgramFacts<'a> {
    /// The types the pass reads a value's `ValueKind` and a struct's field types from.
    type_env: &'a TypeEnv,
    /// What holds of the result of each function at every return of it.
    results: &'a Map<FuncRef, ResultFacts>,
    /// How large the arrays in the global values are.
    global_sizes: &'a GlobalSizes,
}

impl Analysis {
    /// Analyze `prog`.
    fn of(prog: &RcProgram, type_env: &TypeEnv) -> Analysis {
        // The sizes the first fixpoint finds are found without assuming any, so the second can take
        // them as given.
        let (analysis, sizes) = Analysis::given_sizes(prog, type_env, GlobalSizes::default());
        if sizes.is_empty() {
            return analysis;
        }
        Analysis::given_sizes(prog, type_env, sizes).0
    }

    /// Run the fixpoint over `prog`, taking `global_sizes` as given. Returns with it the sizes of
    /// the arrays in the global values that it finds.
    fn given_sizes(
        prog: &RcProgram,
        type_env: &TypeEnv,
        global_sizes: GlobalSizes,
    ) -> (Analysis, GlobalSizes) {
        let input_leaves: Map<FuncRef, InputLeaves> = funcs_seen_at_every_call(prog)
            .into_iter()
            .map(|fref| {
                let leaves = InputLeaves::of(&prog.funcs[&fref], type_env);
                (fref, leaves)
            })
            .collect();
        let mut facts: Map<FuncRef, LeafFacts> = input_leaves
            .iter()
            .map(|(fref, leaves)| (fref.clone(), LeafFacts::every_candidate(&leaves.subjects())))
            .collect();
        let result_leaves: Map<FuncRef, ResultLeaves> = prog
            .funcs
            .iter()
            .filter_map(|(fref, func)| {
                let leaves = ResultLeaves::of(func, type_env)?;
                Some((fref.clone(), leaves))
            })
            .collect();
        let mut results: Map<FuncRef, ResultFacts> = result_leaves
            .iter()
            .map(|(fref, leaves)| (fref.clone(), ResultFacts::every_candidate(leaves)))
            .collect();

        let bodies: Vec<Body> = prog
            .globals
            .iter()
            .map(Body::Init)
            .chain(prog.funcs.values().map(Body::Func))
            .collect();
        let mut body_of: Map<&FuncRef, usize> = Map::default();
        let mut callers: Map<FullName, BTreeSet<usize>> = Map::default();
        for (i, body) in bodies.iter().enumerate() {
            if let Body::Func(func) = body {
                body_of.insert(&func.name, i);
            }
            for_each_node(body.node(), &mut |node| {
                if let RcExpr::Let(_, RcRhs::App(callee, _), _) = node.expr.as_ref() {
                    callers.entry(callee.name.clone()).or_default().insert(i);
                }
            });
        }

        // What the calls and the returns seen so far establish.
        let mut observed: Map<FuncRef, LeafFacts> = Map::default();
        let mut returned: Map<FuncRef, ResultFacts> = Map::default();
        let mut checks_in = vec![CheckFindings::default(); bodies.len()];
        let mut found_sizes = GlobalSizes::default();
        let mut to_walk: BTreeSet<usize> = (0..bodies.len()).collect();
        while !to_walk.is_empty() {
            let program = ProgramFacts {
                type_env,
                results: &results,
                global_sizes: &global_sizes,
            };
            for i in mem::take(&mut to_walk) {
                let walk = match bodies[i] {
                    Body::Init(global) => {
                        let (walk, sizes) =
                            BodyWalk::over_init(&global.init, program, &input_leaves);
                        if sizes.is_empty() {
                            found_sizes.remove(&global.symbol);
                        } else {
                            found_sizes.insert(global.symbol.clone(), sizes);
                        }
                        walk
                    }
                    Body::Func(func) => {
                        let known = facts.get(&func.name);
                        let mut walk = BodyWalk::new(program, &input_leaves);
                        walk.returned = result_leaves.get(&func.name).map(ReturnedFacts::of);
                        walk.follow_func(func, known);
                        if let Some(more) = walk.returned.take().and_then(|r| r.facts) {
                            returned
                                .entry(func.name.clone())
                                .and_modify(|facts| {
                                    facts.meet(&more);
                                })
                                .or_insert(more);
                        }
                        walk
                    }
                };
                meet_all(&mut observed, walk.observed);
                checks_in[i] = walk.checks;
            }
            // A walk depends on nothing but the body, the facts it is entered with, and the results
            // of the functions it calls, so only a function that lost a fact about its inputs and
            // the callers of one that lost a fact about its result are walked again. A function no
            // call reaches keeps the facts it has: no execution enters it, so they are never put to
            // the test. So does the result of a function no walk sees return: no execution goes on
            // past a call of it.
            for (fref, current) in facts.iter_mut() {
                if observed.get(fref).is_some_and(|o| current.meet(o)) {
                    to_walk.insert(body_of[fref]);
                }
            }
            for (fref, current) in results.iter_mut() {
                if returned.get(fref).is_some_and(|r| current.meet(r)) {
                    to_walk.extend(callers.get(&fref.name).into_iter().flatten());
                }
            }
        }
        let mut checks = CheckFindings::default();
        for found in checks_in {
            checks.extend(found);
        }
        let analysis = Analysis {
            input_leaves,
            facts,
            results,
            global_sizes,
            checks,
        };
        (analysis, found_sizes)
    }

    /// What this analysis knows of the program that a walk over any body of it may use.
    fn program_facts<'a>(&'a self, type_env: &'a TypeEnv) -> ProgramFacts<'a> {
        ProgramFacts {
            type_env,
            results: &self.results,
            global_sizes: &self.global_sizes,
        }
    }
}

/// A body the fixpoint walks.
enum Body<'a> {
    /// The initializer of a global.
    Init(&'a RcGlobalInit),
    /// The body of a function.
    Func(&'a RcFunc),
}

impl Body<'_> {
    /// The expression that is the body.
    fn node(&self) -> &RcExprNode {
        match self {
            Body::Init(global) => &global.init,
            Body::Func(func) => &func.body,
        }
    }
}

/// Keep of the facts of each function in `facts` those `more` also states, where `more` has facts of
/// the function, and add the facts of the functions `facts` has none of.
fn meet_all(
    facts: &mut Map<FuncRef, LeafFacts>,
    more: impl IntoIterator<Item = (FuncRef, LeafFacts)>,
) {
    for (fref, more) in more {
        facts
            .entry(fref)
            .and_modify(|facts| {
                facts.meet(&more);
            })
            .or_insert(more);
    }
}

/// The functions whose every call the pass sees: each takes no capture, is not reached from outside
/// the program, and is mentioned only as the callee of a call.
fn funcs_seen_at_every_call(prog: &RcProgram) -> Set<FuncRef> {
    let unseen = prog.functions_called_unseen();
    prog.funcs
        .iter()
        .filter(|(fref, func)| !func.takes_capture() && !unseen.contains(*fref))
        .map(|(fref, _)| fref.clone())
        .collect()
}

/// A leaf of a function's inputs: the position of the parameter, and the path to the leaf through
/// unboxed structs. A leaf of its result has the position after the last parameter.
type Leaf = (usize, FieldPath);

/// Leaves that facts are stated about.
#[derive(Clone, Default)]
struct Leaves {
    /// The `I64` leaves.
    ints: Vec<Leaf>,
    /// The leaves holding an array.
    arrays: Vec<Leaf>,
}

impl Leaves {
    /// Push the leaves at position `i` of a value of type `ty`.
    fn collect_at(&mut self, i: usize, ty: &Arc<TypeNode>, type_env: &TypeEnv) {
        let terms = InputTerms::default();
        self.collect(&input_shape(ty, &mut (i, vec![]), &terms, type_env));
    }

    /// Push the leaves of an input whose shape is `shape`, which `input_shape` built.
    fn collect(&mut self, shape: &Shape) {
        match shape {
            Shape::Int(Term::Value(Origin::Input(leaf))) => self.ints.push(leaf.clone()),
            Shape::Array(Origin::Input(leaf)) => self.arrays.push(leaf.clone()),
            Shape::Struct(fields) => fields.iter().for_each(|field| self.collect(field)),
            Shape::Opaque => {}
            _ => unreachable!("`input_shape` builds no other shape"),
        }
    }
}

/// The leaves of a function's inputs that facts are stated about.
#[derive(Clone)]
struct InputLeaves {
    /// How many parameters the function has.
    param_count: usize,
    /// The leaves.
    leaves: Leaves,
}

impl InputLeaves {
    /// The leaves of the parameters of `func`, which takes no capture.
    fn of(func: &RcFunc, type_env: &TypeEnv) -> InputLeaves {
        let mut leaves = Leaves::default();
        for (i, param) in func.params.iter().enumerate() {
            leaves.collect_at(i, &param.ty, type_env);
        }
        InputLeaves {
            param_count: func.params.len(),
            leaves,
        }
    }

    /// What facts about the inputs are stated of.
    fn subjects(&self) -> Subjects<'_> {
        Subjects {
            ints: &self.leaves.ints,
            compared: vec![(&self.leaves.ints, self.leaves.arrays.iter().collect())],
        }
    }
}

/// The leaves of a function's inputs and result that facts about the result are stated about.
struct ResultLeaves {
    /// The leaves of the inputs.
    inputs: Leaves,
    /// The leaves of the result, at the position after the last parameter.
    result: Leaves,
}

impl ResultLeaves {
    /// The leaves of the inputs and the result of `func`, or `None` where `func` takes a capture or
    /// its result has no leaf.
    fn of(func: &RcFunc, type_env: &TypeEnv) -> Option<ResultLeaves> {
        if func.takes_capture() {
            return None;
        }
        let mut result = Leaves::default();
        result.collect_at(func.params.len(), &func.ret_ty, type_env);
        if result.ints.is_empty() && result.arrays.is_empty() {
            return None;
        }
        Some(ResultLeaves {
            inputs: InputLeaves::of(func, type_env).leaves,
            result,
        })
    }

    /// What facts about the result are stated of. Of the inputs alone nothing is stated.
    fn subjects(&self) -> Subjects<'_> {
        let of_result: Vec<&Leaf> = self.result.arrays.iter().collect();
        let of_either = self.inputs.arrays.iter().chain(&self.result.arrays);
        Subjects {
            ints: &self.result.ints,
            compared: vec![
                (&self.inputs.ints, of_result),
                (&self.result.ints, of_either.collect()),
            ],
        }
    }

    /// The pairs of an array leaf of the result and one of the inputs.
    fn array_pairs(&self) -> impl Iterator<Item = (&Leaf, &Leaf)> {
        self.result.arrays.iter().flat_map(|made| {
            let arrays = self.inputs.arrays.iter();
            arrays.map(move |given| (made, given))
        })
    }
}

/// The leaves a `LeafFacts` may state facts of.
struct Subjects<'a> {
    /// The `I64` leaves whose least value it may state.
    ints: &'a [Leaf],
    /// Groups of `I64` leaves with the array leaves whose sizes it may compare each of them with.
    compared: Vec<(&'a [Leaf], Vec<&'a Leaf>)>,
}

/// How the pass sees a value of a type.
enum ValueKind {
    /// An `I64`, which facts are stated about.
    Int,
    /// An array or a punched array, whose size facts are stated about.
    Array,
    /// An unboxed struct, whose fields the pass follows.
    Struct,
    /// Anything else, which the pass does not reason about.
    Other,
}

impl ValueKind {
    /// The kind of a value of type `ty`.
    fn of(ty: &Arc<TypeNode>, type_env: &TypeEnv) -> ValueKind {
        if ty.is_arrow() {
            ValueKind::Other
        } else if ty.is_i64() {
            ValueKind::Int
        } else if ty.is_array() || ty.is_punched_array() {
            ValueKind::Array
        } else if ty.toplevel_tycon().is_some() && ty.is_unbox(type_env) && ty.is_struct(type_env) {
            ValueKind::Struct
        } else {
            ValueKind::Other
        }
    }
}

/// The largest size of an array whose elements take memory: each takes a byte at least, and the check
/// of the array's capacity stops the program where they take more bytes than this.
const MAX_SIZE_IN_MEMORY: i64 = MAX_ALLOCATION_BYTES as i64;

/// The relations an `I64` leaf may bear to the size of an array leaf, one bit each.
type Relations = u8;
/// The `I64` equals the size.
const EQ: Relations = 1;
/// The `I64` is less than the size.
const LT: Relations = 2;
/// The `I64` is at most the size.
const LE: Relations = 4;

/// The largest number an `I64` leaf is stated to be no smaller than. A loop that counts from 1 and
/// reads the element before its counter needs the 1.
const LARGEST_LEAST: i64 = 1;

/// The larger of 0 and `LARGEST_LEAST` that `term` is known to be no smaller than, where it is
/// known to be non-negative. `from_zero` are the upper bounds of 0.
fn least_of(term: &Term, from_zero: &UpperBounds) -> Option<i64> {
    // `LARGEST_LEAST <= term` is `0 < term`.
    if from_zero.is_less(term) {
        Some(LARGEST_LEAST)
    } else if from_zero.is_less_eq(term) {
        Some(0)
    } else {
        None
    }
}

/// What holds of some leaves: of a function's inputs at every call of it, or of its inputs and its
/// result at every return of it.
#[derive(Clone)]
struct LeafFacts {
    /// For each `I64` leaf known to be non-negative, a number it is no smaller than: 0, or
    /// `LARGEST_LEAST` where it is no smaller than that.
    least: Map<Leaf, i64>,
    /// The relations each `I64` leaf bears to the size of each array leaf, keyed by the two leaves.
    /// A pair absent from the map bears none.
    size_relations: Map<(Leaf, Leaf), Relations>,
}

impl LeafFacts {
    /// Every fact that can be stated of `subjects`, which is where the fixpoint starts.
    fn every_candidate(subjects: &Subjects) -> LeafFacts {
        let mut every = LeafFacts::none();
        for int in subjects.ints {
            every.least.insert(int.clone(), LARGEST_LEAST);
        }
        for (ints, arrays) in &subjects.compared {
            for int in *ints {
                for array in arrays {
                    let pair = (int.clone(), (*array).clone());
                    every.size_relations.insert(pair, EQ | LT | LE);
                }
            }
        }
        every
    }

    /// No fact.
    fn none() -> LeafFacts {
        LeafFacts {
            least: Map::default(),
            size_relations: Map::default(),
        }
    }

    /// What `facts` establish of `subjects`, the leaves of the values whose shapes are `values`.
    fn established(subjects: &Subjects, values: &[Shape], facts: &Facts) -> LeafFacts {
        let mut established = LeafFacts::none();
        let zero = Term::Const(0);
        let from_zero = facts.upper_bounds(&zero);
        for int in subjects.ints {
            let term = int_term_at(values, int);
            if let Some(least) = term.and_then(|term| least_of(&term, &from_zero)) {
                established.least.insert(int.clone(), least);
            }
        }
        for (ints, arrays) in &subjects.compared {
            let sizes: Vec<(&Leaf, Term)> = arrays
                .iter()
                .filter_map(|array| Some((*array, Term::SizeOf(size_origin_at(values, array)?))))
                .collect();
            for int in *ints {
                let Some(term) = int_term_at(values, int) else {
                    continue;
                };
                let upper_bounds = facts.upper_bounds(&term);
                for (array, size) in &sizes {
                    let relations = relations_of(&term, &upper_bounds, size, facts);
                    if relations != 0 {
                        let pair = (int.clone(), (*array).clone());
                        established.size_relations.insert(pair, relations);
                    }
                }
            }
        }
        established
    }

    /// Add to `facts` what these state of the leaves of the values whose shapes are `values`.
    fn add_to(&self, values: &[Shape], facts: &mut Facts) {
        for (int, least) in &self.least {
            if let Some(term) = int_term_at(values, int) {
                facts.add_less_eq(Term::Const(*least), term);
            }
        }
        for ((int, array), relations) in &self.size_relations {
            let terms = int_term_at(values, int).zip(size_origin_at(values, array));
            let Some((term, origin)) = terms else {
                continue;
            };
            let size = Term::SizeOf(origin);
            if relations & EQ != 0 {
                facts.add_less_eq(size.clone(), term.clone());
            }
            if relations & LT != 0 {
                facts.add_less(term.clone(), size.clone());
            }
            if relations & LE != 0 {
                facts.add_less_eq(term, size);
            }
        }
    }

    /// Keep only the facts `other` also states. Returns whether a fact was dropped.
    fn meet(&mut self, other: &LeafFacts) -> bool {
        let before = (self.least.clone(), self.size_relations.clone());
        self.least = self
            .least
            .iter()
            .filter_map(|(leaf, least)| Some((leaf.clone(), *least.min(other.least.get(leaf)?))))
            .collect();
        self.size_relations = self
            .size_relations
            .iter()
            .filter_map(|(pair, relations)| {
                let kept = relations & other.size_relations.get(pair).copied().unwrap_or(0);
                (kept != 0).then(|| (pair.clone(), kept))
            })
            .collect();
        before.0 != self.least || before.1 != self.size_relations
    }
}

/// What holds of a function's result at every return of it.
#[derive(Clone)]
struct ResultFacts {
    /// What holds of the leaves of the result, and between them and the leaves of the inputs.
    leaves: LeafFacts,
    /// The pairs of an array leaf of the result and one of the inputs whose arrays have one size.
    same_sizes: Set<(Leaf, Leaf)>,
}

impl ResultFacts {
    /// Every fact that can be stated about `leaves`, which is where the fixpoint starts.
    fn every_candidate(leaves: &ResultLeaves) -> ResultFacts {
        let cloned = |(a, b): (&Leaf, &Leaf)| (a.clone(), b.clone());
        ResultFacts {
            leaves: LeafFacts::every_candidate(&leaves.subjects()),
            same_sizes: leaves.array_pairs().map(cloned).collect(),
        }
    }

    /// Keep only the facts `other` also states. Returns whether a fact was dropped.
    fn meet(&mut self, other: &ResultFacts) -> bool {
        let count = self.same_sizes.len();
        self.same_sizes
            .retain(|pair| other.same_sizes.contains(pair));
        self.leaves.meet(&other.leaves) || self.same_sizes.len() != count
    }

    /// What `facts` establish of a return where the inputs and then the result have the shapes
    /// `shapes`.
    fn established(leaves: &ResultLeaves, shapes: &[Shape], facts: &Facts) -> ResultFacts {
        let have_one_size = |made: &Leaf, given: &Leaf| {
            let made = size_origin_at(shapes, made);
            let given = size_origin_at(shapes, given);
            made.zip(given).is_some_and(|(made, given)| {
                let (made, given) = (Term::SizeOf(made), Term::SizeOf(given));
                facts.is_less_eq(&made, &given) && facts.is_less_eq(&given, &made)
            })
        };
        ResultFacts {
            leaves: LeafFacts::established(&leaves.subjects(), shapes, facts),
            same_sizes: leaves
                .array_pairs()
                .filter(|(made, given)| have_one_size(made, given))
                .map(|(made, given)| (made.clone(), given.clone()))
                .collect(),
        }
    }

    /// Add to `facts` what holds past a call where the arguments and then the result have the
    /// shapes `shapes`.
    fn add_to(&self, shapes: &[Shape], facts: &mut Facts) {
        self.leaves.add_to(shapes, facts);
        for (made, given) in &self.same_sizes {
            let origins = size_origin_at(shapes, made).zip(size_origin_at(shapes, given));
            let Some((made, given)) = origins else {
                continue;
            };
            let (made, given) = (Term::SizeOf(made), Term::SizeOf(given));
            facts.add_less_eq(made.clone(), given.clone());
            facts.add_less_eq(given, made);
        }
    }
}

/// What the returns of a function establish, as a walk of its body meets them.
struct ReturnedFacts<'a> {
    /// The leaves the facts are stated about.
    leaves: &'a ResultLeaves,
    /// The parameters of the function.
    params: Vec<Shape>,
    /// What every return seen so far establishes, or `None` where none has been seen.
    facts: Option<ResultFacts>,
}

impl<'a> ReturnedFacts<'a> {
    /// Of a function no return of which has been seen, before its parameters are bound.
    fn of(leaves: &'a ResultLeaves) -> ReturnedFacts<'a> {
        ReturnedFacts {
            leaves,
            params: vec![],
            facts: None,
        }
    }
}

/// What the pass knows of a value, shaped like the value.
#[derive(Clone)]
enum Shape {
    /// An `I64`.
    Int(Term),
    /// An array or a punched array, whose size is the size of the arrays from this origin.
    Array(Origin),
    /// A `Bool` that is true exactly where the comparison has this outcome.
    Comparison(Outcome),
    /// An unboxed struct, with the shape of each field.
    Struct(Vec<Shape>),
    /// A value the pass knows nothing of. A struct's field may be `Opaque` whatever its type, and
    /// the variable it is read out into takes the shape of a variable nothing is known of.
    Opaque,
}

impl Shape {
    /// What this shape and `other`, a shape of a value of the same type, both say of the value.
    fn in_common_with(self, other: Shape) -> Shape {
        match (self, other) {
            (Shape::Int(a), Shape::Int(b)) if a == b => Shape::Int(a),
            (Shape::Array(a), Shape::Array(b)) if a == b => Shape::Array(a),
            (Shape::Comparison(a), Shape::Comparison(b)) if a == b => Shape::Comparison(a),
            (Shape::Struct(a), Shape::Struct(b)) => Shape::Struct(
                a.into_iter()
                    .zip(b)
                    .map(|(a, b)| a.in_common_with(b))
                    .collect(),
            ),
            _ => Shape::Opaque,
        }
    }

    /// This shape with `other`, a shape of the same value, in place of each part that is `Opaque`.
    fn or(self, other: Shape) -> Shape {
        match (self, other) {
            (Shape::Opaque, other) => other,
            (Shape::Struct(a), Shape::Struct(b)) => {
                Shape::Struct(a.into_iter().zip(b).map(|(a, b)| a.or(b)).collect())
            }
            (shape, _) => shape,
        }
    }
}

/// The shape of the input leaf `leaf`, where the value there has type `ty` and the function is
/// entered with the facts that `terms` is built from.
fn input_shape(
    ty: &Arc<TypeNode>,
    leaf: &mut Leaf,
    terms: &InputTerms,
    type_env: &TypeEnv,
) -> Shape {
    let i = leaf.0;
    let shape_of_leaf = |path: &FieldPath, kind| {
        let leaf = (i, path.clone());
        match kind {
            LeafKind::Int => Shape::Int(terms.of_int(&leaf)),
            LeafKind::Array => Shape::Array(terms.origin_of_array(&leaf)),
        }
    };
    shape_of_type(ty, &mut leaf.1, &shape_of_leaf, type_env)
}

/// The kind of a leaf of a value, which is a value facts are stated about.
enum LeafKind {
    /// An `I64`.
    Int,
    /// An array or a punched array.
    Array,
}

/// The shape of a value of type `ty` found at `path` in another, whose leaves have the shapes
/// `shape_of_leaf` gives for their paths.
fn shape_of_type(
    ty: &Arc<TypeNode>,
    path: &mut FieldPath,
    shape_of_leaf: &impl Fn(&FieldPath, LeafKind) -> Shape,
    type_env: &TypeEnv,
) -> Shape {
    match ValueKind::of(ty, type_env) {
        ValueKind::Int => shape_of_leaf(path, LeafKind::Int),
        ValueKind::Array => shape_of_leaf(path, LeafKind::Array),
        ValueKind::Struct => {
            // A punched field holds no value, so nothing is known of it.
            let mut fields = vec![Shape::Opaque; ty.field_types(type_env).len()];
            for (i, field_ty) in ty.unpunched_field_types(type_env) {
                path.push(i);
                fields[i] = shape_of_type(&field_ty, path, shape_of_leaf, type_env);
                path.pop();
            }
            Shape::Struct(fields)
        }
        ValueKind::Other => Shape::Opaque,
    }
}

/// The terms of a function's inputs, under facts about them. The arrays that the facts say have one
/// size share an origin, and an `I64` they say equals a size has the term of that size. So two
/// inputs that the facts say are equal have equal terms, whichever of them the body reads.
///
/// Facts state the equality of two arrays' sizes through an `I64` that equals both. Two inputs are
/// equal in the facts exactly where every call passes equal terms for them (`observe_call`), so an
/// `I64` that equals the size of one array of such a group equals the size of each.
///
/// The terms decide what the pass can prove, and `versioning` relies on that growing with the facts:
/// where more is known of the inputs, more of the terms coincide, and every proof still goes
/// through.
///
/// The default is the terms where nothing is known of the inputs.
#[derive(Default)]
struct InputTerms {
    /// For each `I64` leaf that equals the size of an array leaf, the first array leaf it equals the
    /// size of.
    array_of_int: Map<Leaf, Leaf>,
    /// For each array leaf whose size an `I64` leaf equals, the first array leaf that `I64` equals
    /// the size of.
    array_of_array: Map<Leaf, Leaf>,
}

impl InputTerms {
    /// The terms where `facts` hold of the inputs.
    fn under(facts: &LeafFacts) -> InputTerms {
        let equalities = || {
            facts
                .size_relations
                .iter()
                .filter(|(_, relations)| *relations & EQ != 0)
                .map(|(pair, _)| pair)
        };
        let mut terms = InputTerms::default();
        for (int, array) in equalities() {
            keep_first(&mut terms.array_of_int, int, array);
        }
        for (int, array) in equalities() {
            keep_first(&mut terms.array_of_array, array, &terms.array_of_int[int]);
        }
        terms
    }

    /// The term of the `I64` leaf `leaf`.
    fn of_int(&self, leaf: &Leaf) -> Term {
        match self.array_of_int.get(leaf) {
            Some(array) => Term::SizeOf(Origin::Input(array.clone())),
            None => Term::Value(Origin::Input(leaf.clone())),
        }
    }

    /// The origin of the array leaf `leaf`.
    fn origin_of_array(&self, leaf: &Leaf) -> Origin {
        Origin::Input(self.array_of_array.get(leaf).unwrap_or(leaf).clone())
    }

    /// The term of the size of the array leaf `leaf`.
    fn of_size(&self, leaf: &Leaf) -> Term {
        Term::SizeOf(self.origin_of_array(leaf))
    }
}

/// Map `key` to `array`, unless it is mapped to a leaf before `array` already.
fn keep_first(map: &mut Map<Leaf, Leaf>, key: &Leaf, array: &Leaf) {
    let first = map.entry(key.clone()).or_insert_with(|| array.clone());
    if array < first {
        *first = array.clone();
    }
}

/// A walk over a body under facts about its inputs, which follows the shape of each variable and
/// records what the calls establish.
struct BodyWalk<'a> {
    /// What is known of the program the body is in.
    program: ProgramFacts<'a>,
    /// The input leaves of each function whose calls the walk records.
    input_leaves: &'a Map<FuncRef, InputLeaves>,
    /// The shape of each variable bound so far.
    shapes: Map<FullName, Shape>,
    /// The facts established by every call seen so far of each function among `input_leaves`.
    observed: Map<FuncRef, LeafFacts>,
    /// What was found of the range checks seen so far.
    checks: CheckFindings,
    /// The terms of the indices the range checks seen so far check.
    checked_indices: Set<Term>,
    /// What the returns seen so far establish, where the walk is to record it.
    returned: Option<ReturnedFacts<'a>>,
}

impl<'a> BodyWalk<'a> {
    /// The walk of the body of `func`, entered with `facts`, or with nothing known of its inputs
    /// where `facts` is `None`.
    fn over_func(
        func: &RcFunc,
        program: ProgramFacts<'a>,
        input_leaves: &'a Map<FuncRef, InputLeaves>,
        facts: Option<&LeafFacts>,
    ) -> BodyWalk<'a> {
        let mut walk = BodyWalk::new(program, input_leaves);
        walk.follow_func(func, facts);
        walk
    }

    /// The walk of `init`, the initializer of a global, and the paths to the arrays in its value
    /// known not to be empty, each with a size the array is no smaller than.
    fn over_init(
        init: &RcExprNode,
        program: ProgramFacts<'a>,
        input_leaves: &'a Map<FuncRef, InputLeaves>,
    ) -> (BodyWalk<'a>, Vec<(FieldPath, i64)>) {
        let mut walk = BodyWalk::new(program, input_leaves);
        let mut facts = Facts::default();
        let shape = walk.follow(init, &mut facts);
        let mut sizes = vec![];
        collect_sizes(&shape, &mut vec![], &facts, &mut sizes);
        (walk, sizes)
    }

    /// A walk that has followed nothing yet.
    fn new(program: ProgramFacts<'a>, input_leaves: &'a Map<FuncRef, InputLeaves>) -> BodyWalk<'a> {
        BodyWalk {
            program,
            input_leaves,
            shapes: Map::default(),
            observed: Map::default(),
            checks: CheckFindings::default(),
            checked_indices: Set::default(),
            returned: None,
        }
    }

    /// Walk the body of `func`, entered with `facts`, or with nothing known of its inputs where
    /// `facts` is `None`.
    fn follow_func(&mut self, func: &RcFunc, facts: Option<&LeafFacts>) {
        let mut entry = self.enter(func, facts);
        if let Some(returned) = &mut self.returned {
            let shape_of = |param: &RcVar| self.shapes[&param.name].clone();
            returned.params = func.params.iter().map(shape_of).collect();
        }
        self.follow_to_returns(&func.body, &mut entry);
    }

    /// Bind the inputs of `func` to their shapes, and return the facts it is entered with.
    fn enter(&mut self, func: &RcFunc, facts: Option<&LeafFacts>) -> Facts {
        let terms = facts.map_or_else(InputTerms::default, InputTerms::under);
        let mut entry = Facts::default();
        let mut shapes = vec![];
        let inputs = func.params.iter().chain(func.capture.iter());
        for (i, var) in inputs.enumerate() {
            let shape = input_shape(&var.ty, &mut (i, vec![]), &terms, self.program.type_env);
            self.add_size_limits(&var.ty, &shape, &mut entry);
            self.shapes.insert(var.name.clone(), shape.clone());
            shapes.push(shape);
        }
        if let Some(facts) = facts {
            facts.add_to(&shapes, &mut entry);
        }
        entry
    }

    /// Add to `facts` how large each array in a value of type `ty` and shape `shape` can be.
    fn add_size_limits(&self, ty: &Arc<TypeNode>, shape: &Shape, facts: &mut Facts) {
        match shape {
            Shape::Array(origin) => {
                if ty.is_array()
                    && !occupies_no_storage(&ty.collect_type_arguments()[0], self.program.type_env)
                {
                    let size = Term::SizeOf(origin.clone());
                    facts.add_less_eq(size, Term::Const(MAX_SIZE_IN_MEMORY));
                }
            }
            Shape::Struct(shapes) => {
                for (i, field_ty) in ty.unpunched_field_types(self.program.type_env) {
                    self.add_size_limits(&field_ty, &shapes[i], facts);
                }
            }
            Shape::Int(_) | Shape::Comparison(_) | Shape::Opaque => {}
        }
    }

    /// The shape of `var`, read where it is in scope.
    fn shape_of(&self, var: &RcVar) -> Shape {
        match self.shapes.get(&var.name) {
            Some(shape) => shape.clone(),
            None => self.unknown_shape(var),
        }
    }

    /// The shape of `var` where nothing is known of how it was made.
    fn unknown_shape(&self, var: &RcVar) -> Shape {
        let shape_of_leaf = |path: &FieldPath, kind| {
            let origin = Origin::Bound(var.name.clone(), path.clone());
            match kind {
                LeafKind::Int => Shape::Int(Term::Value(origin)),
                LeafKind::Array => Shape::Array(origin),
            }
        };
        shape_of_type(&var.ty, &mut vec![], &shape_of_leaf, self.program.type_env)
    }

    /// The term of the `I64` variable `var`.
    fn term_of(&self, var: &RcVar) -> Term {
        match self.shape_of(var) {
            Shape::Int(term) => term,
            _ => unreachable!("`{}` is not an `I64`", var.name.to_string()),
        }
    }

    /// The origin whose arrays have the size of the array `var` holds.
    fn size_origin_of(&self, var: &RcVar) -> Origin {
        match self.shape_of(var) {
            Shape::Array(origin) => origin,
            _ => unreachable!("`{}` holds no array", var.name.to_string()),
        }
    }

    /// Walk `node` under `facts`, binding the shape of every variable it binds and adding to `facts`
    /// what holds past each binding. Returns the shape of the value `node` evaluates to.
    fn follow(&mut self, node: &RcExprNode, facts: &mut Facts) -> Shape {
        grow_stack(|| self.follow_chain(node, facts))
    }

    /// Walk `node`, whose value is the result of the function walked, under `facts`, recording what
    /// each return establishes (`returned`).
    fn follow_to_returns(&mut self, node: &RcExprNode, facts: &mut Facts) {
        grow_stack(|| {
            let mut node = node;
            loop {
                match node.expr.as_ref() {
                    RcExpr::Ret(x) => return self.observe_return(x, facts),
                    // The function returns what the arm taken evaluates to, under what the arm says.
                    RcExpr::Let(x, RcRhs::Match(scrutinee, arms), k) if is_ret_of(k, &x.name) => {
                        self.read_globals([scrutinee], facts);
                        self.all_arms(scrutinee, arms, facts, &mut |walk, arm, facts| {
                            walk.follow_to_returns(&arm.body, facts);
                            true
                        });
                        return;
                    }
                    _ => {
                        node = self
                            .step(node, facts)
                            .expect("every node but a `Ret` has a continuation");
                    }
                }
            }
        })
    }

    /// Record what a return of `x` establishes, where the walk is to record it.
    fn observe_return(&mut self, x: &RcVar, facts: &mut Facts) {
        self.read_globals([x], facts);
        let result = self.shape_of(x);
        let Some(returned) = &mut self.returned else {
            return;
        };
        let mut shapes = returned.params.clone();
        shapes.push(result);
        let established = ResultFacts::established(returned.leaves, &shapes, facts);
        match &mut returned.facts {
            Some(so_far) => {
                so_far.meet(&established);
            }
            None => returned.facts = Some(established),
        }
    }

    /// Add to `facts` how large the arrays are in the global values among `vars`.
    fn read_globals<'v>(&self, vars: impl IntoIterator<Item = &'v RcVar>, facts: &mut Facts) {
        for var in vars {
            for (path, size) in self
                .program
                .global_sizes
                .get(&var.name)
                .into_iter()
                .flatten()
            {
                let origin = Origin::Bound(var.name.clone(), path.clone());
                facts.add_less_eq(Term::Const(*size), Term::SizeOf(origin));
            }
        }
    }

    /// Walk the continuation chain `node` heads, descending into the arms of each `match` on it, and
    /// return the shape of the variable it returns.
    fn follow_chain(&mut self, node: &RcExprNode, facts: &mut Facts) -> Shape {
        let mut node = node;
        loop {
            if let RcExpr::Ret(x) = node.expr.as_ref() {
                return self.shape_of(x);
            }
            node = self
                .step(node, facts)
                .expect("every node but a `Ret` has a continuation");
        }
    }

    /// Bind the shape of every variable the head of `node` binds, adding to `facts` what holds past
    /// it, and return its continuation, or `None` where `node` is a `Ret`.
    fn step<'n>(&mut self, node: &'n RcExprNode, facts: &mut Facts) -> Option<&'n RcExprNode> {
        match node.expr.as_ref() {
            RcExpr::Let(x, rhs, k) => {
                self.bind(x, rhs, facts);
                Some(k)
            }
            RcExpr::DestructureUnboxed(container, fields, k) => {
                self.read_globals([container], facts);
                let shape = self.shape_of(container);
                for (i, field) in fields {
                    let field_shape = match &shape {
                        Shape::Struct(shapes) if !matches!(shapes[*i], Shape::Opaque) => {
                            shapes[*i].clone()
                        }
                        // A punched array is a struct whose shape is that of an array.
                        Shape::Struct(_) | Shape::Opaque | Shape::Array(_) => {
                            self.unknown_shape(field)
                        }
                        Shape::Int(_) | Shape::Comparison(_) => {
                            unreachable!("`{}` is not a struct", container.name.to_string())
                        }
                    };
                    self.shapes.insert(field.name.clone(), field_shape);
                }
                Some(k)
            }
            RcExpr::Retain(_, _, _, k) | RcExpr::Release(_, _, _, k) | RcExpr::Eval(_, k) => {
                Some(k)
            }
            RcExpr::Ret(_) => None,
        }
    }

    /// Bind `x` to the shape of a value nothing is known of.
    fn bind_unknown(&mut self, x: &RcVar) {
        let shape = self.unknown_shape(x);
        self.shapes.insert(x.name.clone(), shape);
    }

    /// Bind `x` to the shape of `rhs`, adding to `facts` what holds once `rhs` is evaluated.
    fn bind(&mut self, x: &RcVar, rhs: &RcRhs, facts: &mut Facts) {
        let shape = match rhs {
            RcRhs::Var(y) => {
                self.read_globals([y], facts);
                self.shape_of(y)
            }
            RcRhs::App(callee, args) => {
                self.read_globals(args, facts);
                self.observe_call(callee, args, facts);
                self.bind_result(x, callee, args, facts)
            }
            RcRhs::Closure(..) => self.unknown_shape(x),
            RcRhs::Builtin(op, args) => {
                self.read_globals(args, facts);
                self.bind_builtin(x, op.as_ref(), args, facts)
            }
            RcRhs::Match(scrutinee, arms) => {
                self.read_globals([scrutinee], facts);
                self.follow_arms(scrutinee, arms, facts)
            }
        };
        let shape = shape.or(self.unknown_shape(x));
        self.shapes.insert(x.name.clone(), shape);
    }

    /// The shape of the result of calling `callee` with `args`, which is bound to `x`, adding to
    /// `facts` what holds of it.
    fn bind_result(&self, x: &RcVar, callee: &RcVar, args: &[RcVar], facts: &mut Facts) -> Shape {
        let result = self.unknown_shape(x);
        self.add_size_limits(&x.ty, &result, facts);
        let fref = FuncRef {
            name: callee.name.clone(),
        };
        if let Some(known) = self.program.results.get(&fref) {
            let mut shapes: Vec<Shape> = args.iter().map(|arg| self.shape_of(arg)).collect();
            shapes.push(result.clone());
            known.add_to(&shapes, facts);
        }
        result
    }

    /// Walk each arm of a `match` on `scrutinee`, under `facts` and what the arm's variant says,
    /// leaving `facts` as it found them. Returns what the shapes of the values the arms evaluate to
    /// have in common, which is the shape of the value of the `match` whichever arm is taken.
    fn follow_arms(&mut self, scrutinee: &RcVar, arms: &[MatchArm], facts: &mut Facts) -> Shape {
        let mut common: Option<Shape> = None;
        self.all_arms(scrutinee, arms, facts, &mut |walk, arm, facts| {
            let shape = walk.follow(&arm.body, facts);
            common = Some(match common.take() {
                Some(common) => common.in_common_with(shape),
                None => shape,
            });
            true
        });
        common.unwrap_or(Shape::Opaque)
    }

    /// Whether `visit` answers `true` for every arm of a `match` on `scrutinee`. The arms after the
    /// first `false` are not visited.
    ///
    /// `visit` is called with the payload of the arm bound, and with `facts` extended by what the
    /// variant of the arm says. `facts` is left as it was found.
    fn all_arms(
        &mut self,
        scrutinee: &RcVar,
        arms: &[MatchArm],
        facts: &mut Facts,
        visit: &mut impl FnMut(&mut BodyWalk<'a>, &MatchArm, &mut Facts) -> bool,
    ) -> bool {
        let guard = match self.shape_of(scrutinee) {
            Shape::Comparison(outcome) => Some(outcome),
            _ => None,
        };
        arms.iter().enumerate().all(|(i, arm)| {
            let mark = facts.mark();
            if let (Some(outcome), Some(value)) = (&guard, bool_arm_value(arms, i)) {
                facts.assume(&outcome.negated_unless(value));
            }
            self.bind_payload(arm);
            let answer = visit(self, arm, facts);
            facts.retract_to(mark);
            answer
        })
    }

    /// Bind the payload `arm` takes to the shape of a value nothing is known of.
    fn bind_payload(&mut self, arm: &MatchArm) {
        if let Some(binder) = &arm.binder {
            self.bind_unknown(binder);
        }
    }

    /// The shape of the value `op` computes from `args`, adding to `facts` what holds once it is
    /// computed. Records what is found of the range checks of `op`.
    fn bind_builtin(
        &mut self,
        x: &RcVar,
        op: &dyn BuiltinOp,
        args: &[RcVar],
        facts: &mut Facts,
    ) -> Shape {
        let kept_sizes = op.kept_sizes();
        let checks = op.range_checks();
        if !checks.is_empty() {
            if checks
                .iter()
                .all(|check| self.is_in_range(check, args, facts))
            {
                self.checks.proven.insert(x.name.clone());
            } else {
                let left = checks
                    .iter()
                    .map(|check| self.check_left(check, args, facts));
                let left = left.collect();
                self.checks.left.insert(x.name.clone(), left);
            }
            for check in &checks {
                let index = self.term_of(&args[check.index_arg]);
                let bound = self.bound_term(check, args);
                // Checking `i + 1` checks `i` as an index as well.
                if let Some(base) = facts.base_of_sum(&index) {
                    self.checked_indices.insert(base.clone());
                }
                self.checked_indices.insert(index.clone());
                // The check compares without sign, so against a negative bound it passes negative
                // indices.
                if facts.is_nonneg(&bound) {
                    facts.add_nonneg(index.clone());
                    facts.add_less(index, bound);
                }
            }
        }

        if !kept_sizes.is_empty() {
            return kept_sizes.iter().fold(Shape::Opaque, |shape, kept| {
                let array = Shape::Array(self.size_origin_of(&args[kept.operand]));
                self.place_at(shape, &x.ty, &kept.result_path, array)
            });
        }
        let op = op.as_any();
        if op.is::<ArrayCheckRangeOp>() {
            return self.shape_of(&args[0]);
        }
        if op.is::<ArrayCheckSizeOp>() {
            facts.add_nonneg(self.term_of(&args[0]));
            return self.shape_of(&args[0]);
        }
        if let Some(count) = count_of_elements_made(op, args) {
            let origin = Origin::Bound(x.name.clone(), vec![]);
            let (size, count) = (Term::SizeOf(origin.clone()), Term::Const(count));
            facts.add_less_eq(size.clone(), count.clone());
            facts.add_less_eq(count, size);
            return Shape::Array(origin);
        }
        if op.is::<ArrayAppendValueCapacityUncheckedOp>() {
            return self.bind_append(x, args, facts);
        }
        if let Some(lit) = op.downcast_ref::<IntLitOp>() {
            if x.ty.is_i64() {
                return Shape::Int(Term::Const(lit.value_as_i64()));
            }
        }
        if op.is::<ArrayGetSizeOp>() {
            let array = self.shape_of(&args[0]);
            self.add_size_limits(&args[0].ty, &array, facts);
            return Shape::Int(Term::SizeOf(self.size_origin_of(&args[0])));
        }
        if op.is::<MakeStructOp>() {
            if let ValueKind::Struct = ValueKind::of(&x.ty, self.program.type_env) {
                return Shape::Struct(args.iter().map(|a| self.shape_of(a)).collect());
            }
        }
        let comparison = if op.is::<IntLessThanOp>() {
            Some(Comparison::Less)
        } else if op.is::<IntLessThanOrEqOp>() {
            Some(Comparison::LessEq)
        } else if op.is::<IntEqOp>() {
            Some(Comparison::Equal)
        } else {
            None
        };
        if let Some(comparison) = comparison {
            if args[0].ty.is_i64() {
                return Shape::Comparison(Outcome {
                    lhs: self.term_of(&args[0]),
                    comparison,
                    rhs: self.term_of(&args[1]),
                    gives: true,
                });
            }
        }
        if op.is::<BoolNegOp>() {
            if let Shape::Comparison(outcome) = self.shape_of(&args[0]) {
                return Shape::Comparison(outcome.negated_unless(false));
            }
        }
        if x.ty.is_i64() {
            return Shape::Int(self.bind_arithmetic(x, op, args, facts));
        }
        self.unknown_shape(x)
    }

    /// The shape of the array `x` made by appending copies of a value to an array
    /// (`ArrayAppendValueCapacityUncheckedOp`), adding to `facts` what holds of its size.
    fn bind_append(&self, x: &RcVar, args: &[RcVar], facts: &mut Facts) -> Shape {
        let shape = Shape::Array(Origin::Bound(x.name.clone(), vec![]));
        let made = Term::SizeOf(Origin::Bound(x.name.clone(), vec![]));
        self.add_size_limits(&x.ty, &shape, facts);
        let given = &args[APPEND_VALUE_ARRAY_ARG];
        let given = Term::SizeOf(self.size_origin_of(given));
        let count = self.term_of(&args[APPEND_VALUE_COUNT_ARG]);
        if let Term::Const(count) = count {
            facts.add_sum(given, count, made);
        } else if facts.is_less_eq(&given, &Term::Const(0)) {
            facts.add_sum(count, 0, made);
        }
        shape
    }

    /// The term of the `I64` that `op` computes from `args` and binds to `x`, adding to `facts` what
    /// holds of it.
    fn bind_arithmetic(&self, x: &RcVar, op: &dyn Any, args: &[RcVar], facts: &mut Facts) -> Term {
        let result = Term::Value(Origin::Bound(x.name.clone(), vec![]));
        if op.is::<CastIntegralOp>() {
            // An unsigned integer narrower than an `I64` keeps its value.
            if let Some(max) = max_of_narrow_unsigned(&args[0].ty) {
                facts.add_nonneg(result.clone());
                facts.add_less_eq(result.clone(), Term::Const(max));
            }
            return result;
        }
        let of_two_i64s = args.len() == 2 && args.iter().all(|arg| arg.ty.is_i64());
        if !of_two_i64s {
            return result;
        }
        let (a, b) = (self.term_of(&args[0]), self.term_of(&args[1]));
        if op.is::<IntAddOp>() {
            match (a, b) {
                (Term::Const(a), Term::Const(b)) => return constant_or(a.checked_add(b), result),
                (base, Term::Const(offset)) | (Term::Const(offset), base) => {
                    facts.add_sum(base, offset, result.clone())
                }
                _ => {}
            }
        } else if op.is::<IntSubOp>() {
            match (a, b) {
                (Term::Const(a), Term::Const(b)) => return constant_or(a.checked_sub(b), result),
                (base, Term::Const(c)) if c != i64::MIN => facts.add_sum(base, -c, result.clone()),
                // The difference of two non-negative numbers is an `I64`.
                (a, b) if facts.is_nonneg(&a) && facts.is_nonneg(&b) => {
                    if facts.is_less_eq(&b, &a) {
                        facts.add_nonneg(result.clone());
                    }
                    facts.add_less_eq(result.clone(), a);
                }
                _ => {}
            }
        } else if op.is::<IntDivOp>() || op.is::<ShiftOp>() {
            let never_grows = match op.downcast_ref::<ShiftOp>() {
                Some(shift) => !shift.is_left(),
                None => matches!(b, Term::Const(divisor) if divisor >= 1),
            };
            if never_grows && facts.is_nonneg(&a) {
                facts.add_nonneg(result.clone());
                facts.add_less_eq(result.clone(), a);
            }
        } else if op.is::<IntRemOp>() {
            // The remainder has the sign of the dividend, and is nearer to 0 than the divisor is.
            if facts.is_nonneg(&a) && facts.is_less(&Term::Const(0), &b) {
                facts.add_nonneg(result.clone());
                facts.add_less_eq(result.clone(), a);
                facts.add_less(result.clone(), b);
            }
        } else if op
            .downcast_ref::<BitwiseOp>()
            .is_some_and(BitwiseOp::is_and)
        {
            // A non-negative number has a clear sign bit, and clearing more bits only makes it
            // smaller.
            for operand in [a, b] {
                if facts.is_nonneg(&operand) {
                    facts.add_nonneg(result.clone());
                    facts.add_less_eq(result.clone(), operand);
                }
            }
        }
        result
    }

    /// `shape`, the shape of a value of type `ty`, with `placed` at `path` in it.
    fn place_at(&self, shape: Shape, ty: &Arc<TypeNode>, path: &[usize], placed: Shape) -> Shape {
        let Some((&i, below)) = path.split_first() else {
            return placed;
        };
        let field_tys = ty.field_types(self.program.type_env);
        let mut fields = match shape {
            Shape::Struct(fields) => fields,
            Shape::Opaque => vec![Shape::Opaque; field_tys.len()],
            _ => unreachable!("a value of type `{}` is not a struct", ty.to_string()),
        };
        let field = mem::replace(&mut fields[i], Shape::Opaque);
        fields[i] = self.place_at(field, &field_tys[i], below, placed);
        Shape::Struct(fields)
    }

    /// The term of the size `check` checks its index against.
    fn bound_term(&self, check: &RangeCheck, args: &[RcVar]) -> Term {
        match check.bound {
            RangeBound::Value(i) => self.term_of(&args[i]),
            RangeBound::SizeOf(i) => Term::SizeOf(self.size_origin_of(&args[i])),
        }
    }

    /// What `facts` say of `check`, which is left in the program.
    fn check_left(&self, check: &RangeCheck, args: &[RcVar], facts: &Facts) -> CheckLeft {
        let index = self.term_of(&args[check.index_arg]);
        let (base, offset) = facts.split_offset(&index);
        CheckLeft {
            base,
            offset,
            size: self.bound_term(check, args),
            lower_bound: facts.lower_bound(&index),
        }
    }

    /// Whether `facts` prove the index of `check` in range.
    fn is_in_range(&self, check: &RangeCheck, args: &[RcVar], facts: &Facts) -> bool {
        let index = self.term_of(&args[check.index_arg]);
        facts.is_nonneg(&index) && facts.is_less(&index, &self.bound_term(check, args))
    }

    /// Whether `facts` prove that `check` fails, stopping the program.
    fn is_out_of_range(&self, check: &RangeCheck, args: &[RcVar], facts: &Facts) -> bool {
        let index = self.term_of(&args[check.index_arg]);
        let bound = self.bound_term(check, args);
        // The check compares its operands as unsigned, where a negative bound is a large number
        // that an index can be below. So only a non-negative bound lets the check be shown to fail.
        facts.is_nonneg(&bound)
            && (facts.is_less(&index, &Term::Const(0)) || facts.is_less_eq(&bound, &index))
    }

    /// Record what a call of `callee` with `args` establishes about the callee's inputs, where the
    /// callee is a function whose calls the walk records.
    fn observe_call(&mut self, callee: &RcVar, args: &[RcVar], facts: &Facts) {
        let fref = FuncRef {
            name: callee.name.clone(),
        };
        let Some(leaves) = self.input_leaves.get(&fref) else {
            return;
        };
        // Code generation passes every parameter at a call, one argument each.
        assert_eq!(
            args.len(),
            leaves.param_count,
            "a call of `{}` passes {} arguments for its {} parameters",
            callee.name.to_string(),
            args.len(),
            leaves.param_count
        );
        let arg_shapes: Vec<Shape> = args.iter().map(|a| self.shape_of(a)).collect();
        let established = LeafFacts::established(&leaves.subjects(), &arg_shapes, facts);
        meet_all(&mut self.observed, [(fref, established)]);
    }
}

/// The relations `facts` show `term` to bear to `size`, where `upper_bounds` are those of `term`.
fn relations_of(term: &Term, upper_bounds: &UpperBounds, size: &Term, facts: &Facts) -> Relations {
    let mut relations = 0;
    if upper_bounds.is_less(size) {
        relations |= LT;
    }
    if upper_bounds.is_less_eq(size) {
        relations |= LE;
        if facts.is_less_eq(size, term) {
            relations |= EQ;
        }
    }
    relations
}

/// The shape at `leaf` of the values whose shapes are `values`, where the shapes reach that far.
fn shape_at<'s>(values: &'s [Shape], leaf: &Leaf) -> Option<&'s Shape> {
    let mut shape = &values[leaf.0];
    for i in &leaf.1 {
        match shape {
            Shape::Struct(fields) => shape = &fields[*i],
            Shape::Opaque => return None,
            _ => unreachable!("the leaf {:?} is not under unboxed structs", leaf),
        }
    }
    Some(shape)
}

/// The term of the `I64` at `leaf` of the values whose shapes are `values`, where the shapes say it.
fn int_term_at(values: &[Shape], leaf: &Leaf) -> Option<Term> {
    match shape_at(values, leaf)? {
        Shape::Int(term) => Some(term.clone()),
        Shape::Opaque => None,
        _ => unreachable!("the leaf {:?} is not an `I64`", leaf),
    }
}

/// The origin whose arrays have the size of the array at `leaf` of the values whose shapes are
/// `values`, where the shapes say it.
fn size_origin_at(values: &[Shape], leaf: &Leaf) -> Option<Origin> {
    match shape_at(values, leaf)? {
        Shape::Array(origin) => Some(origin.clone()),
        Shape::Opaque => None,
        _ => unreachable!("the leaf {:?} holds no array", leaf),
    }
}

/// Push to `sizes` the path to each array in a value of shape `shape` that `facts` show not to be
/// empty, with the largest size they show it to be no smaller than. The value is at `path` in the
/// one `sizes` is about.
fn collect_sizes(
    shape: &Shape,
    path: &mut FieldPath,
    facts: &Facts,
    sizes: &mut Vec<(FieldPath, i64)>,
) {
    match shape {
        Shape::Array(origin) => {
            let size = facts.lower_bound(&Term::SizeOf(origin.clone()));
            let size = size.and_then(|size| i64::try_from(size).ok());
            if let Some(size) = size.filter(|size| *size > 0) {
                sizes.push((path.clone(), size));
            }
        }
        Shape::Struct(fields) => {
            for (i, field) in fields.iter().enumerate() {
                path.push(i);
                collect_sizes(field, path, facts, sizes);
                path.pop();
            }
        }
        Shape::Int(_) | Shape::Comparison(_) | Shape::Opaque => {}
    }
}

/// How many elements the array `op` makes from `args` has, where `op` alone decides it.
fn count_of_elements_made(op: &dyn Any, args: &[RcVar]) -> Option<i64> {
    if op.is::<ArrayUnsafeEmptyOp>() {
        Some(0)
    } else if op.is::<ArrayLitOp>() {
        Some(args.len() as i64)
    } else {
        let literal = op.downcast_ref::<ConstantArrayLitOp>()?;
        Some(literal.elements.len() as i64)
    }
}

/// The term of the constant `c`, or `otherwise` where there is none.
fn constant_or(c: Option<i64>, otherwise: Term) -> Term {
    c.map_or(otherwise, Term::Const)
}

/// The largest value of the integral type `ty`, where it holds no negative number and no number too
/// large for an `I64`.
fn max_of_narrow_unsigned(ty: &Arc<TypeNode>) -> Option<i64> {
    let name = &ty
        .toplevel_tycon()
        .expect("an integral type has a type constructor")
        .name
        .name;
    let (min, max) = integral_ty_range(name);
    let is_unsigned = min >= BigInt::from(0);
    is_unsigned.then(|| i64::try_from(max).ok()).flatten()
}

/// The value of the `Bool` matched where arm `i` of `arms` is taken, where the arms say it.
fn bool_arm_value(arms: &[MatchArm], i: usize) -> Option<bool> {
    match arms[i].tag {
        Some(tag) => Some(tag == BOOL_TRUE_TAG),
        // A catch-all arm beside one variant arm takes the other variant.
        None if arms.len() == 2 => arms[1 - i].tag.map(|tag| tag != BOOL_TRUE_TAG),
        None => None,
    }
}

/// `node` with the range checks of every operation bound to a variable in `dropped` dropped, and
/// the checks of each of `groups` made at once in front of the operation that makes the first.
fn rewrite_checks(
    node: &RcExprNode,
    dropped: &Set<FullName>,
    groups: &Map<FullName, Group>,
) -> RcExprNode {
    grow_stack(|| {
        let node = map_children(node, |child| rewrite_checks(child, dropped, groups));
        let RcExpr::Let(x, RcRhs::Builtin(op, args), k) = node.expr.as_ref() else {
            return node;
        };
        if !dropped.contains(&x.name) {
            return node;
        }
        let unchecked = RcRhs::Builtin(op.assuming_in_range(), args.clone());
        let unchecked = RcExpr::Let(x.clone(), unchecked, k.clone());
        let unchecked = RcExprNode::new(unchecked, node.source.clone());
        match groups.get(&x.name) {
            Some(group) => check_before(x, op.as_ref(), args, &group.offsets, unchecked),
            None => unchecked,
        }
    })
}

/// Whether `op` does nothing but compute its result: it has no effect and never stops the program.
/// A check a build makes only because an option asks for it (`--check-integer-operations`) does not
/// count here, since which of two errors stops the program is left to the compiler. Releasing an
/// operand may run code of the program all the same (`TypeNode::release_may_run_code`).
fn only_computes(op: &dyn BuiltinOp) -> bool {
    let op = op.as_any();
    op.is::<IntLitOp>()
        || op.is::<FloatLitOp>()
        || op.is::<CastIntegralOp>()
        || op.is::<CastFloatOp>()
        || op.is::<CastIntToFloatOp>()
        || op.is::<ShiftOp>()
        || op.is::<BitwiseOp>()
        || op.is::<UnaryBitOp>()
        || op.is::<IntAddOp>()
        || op.is::<IntSubOp>()
        || op.is::<IntMulOp>()
        || op.is::<IntNegOp>()
        || op.is::<IntEqOp>()
        || op.is::<IntLessThanOp>()
        || op.is::<IntLessThanOrEqOp>()
        || op.is::<FloatAddOp>()
        || op.is::<FloatSubOp>()
        || op.is::<FloatMulOp>()
        || op.is::<FloatNegOp>()
        || op.is::<FloatEqOp>()
        || op.is::<FloatLessThanOp>()
        || op.is::<FloatLessThanOrEqOp>()
        || op.is::<BoolNegOp>()
        || op.is::<MakeStructOp>()
        || op.is::<MakeUnionOp>()
        || op.is::<StructGetOp>()
        || op.is::<ArrayGetSizeOp>()
        || op.is::<ArrayUnsafeGetBoundsUncheckedOp>()
}
