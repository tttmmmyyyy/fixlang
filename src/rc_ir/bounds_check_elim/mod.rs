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
//!   way. `a && b` and `a || b` are `match`es giving a `Bool`, and an arm of a `match` on that
//!   `Bool` has the facts common to every way the `Bool` can come out as the arm says.
//! - **Checks already passed.** Past an operation that checks an index, the index is in range
//!   (`BuiltinOp::range_checks`).
//! - **What an operation computes.** `i + 1` is one more than `i` where it does not wrap around, an
//!   `I64` converted from a `U8` is at most 255, and so on (`BodyWalk::bind_arithmetic`).
//! - **Facts about a function's inputs** that hold at every call of the function, such as that an
//!   `I64` is one constant at all of them, as the step of a loop usually is.
//! - **Facts about a function's result** that hold at every return of it: that an `I64` in it is
//!   one constant, or no smaller than 0 or 1, how that `I64` compares with the size of an array
//!   among the inputs or in the result, and that an array in it has the size of one among the
//!   inputs.
//! - **The sizes of the arrays in global values**: that one is no smaller than some constant, as a
//!   table written as an array literal is (`GlobalSizes`).
//!
//! Each is stated as `a <= b + c` for a constant `c`, or as `a != b`, and a comparison is proven by
//! chaining such facts (`Facts`).
//!
//! The checks in a loop are proven from the facts about inputs. A loop is a function calling itself,
//! with its counter and its bound among the inputs. `range(0, arr.@size).fold(s, f)` becomes such a
//! function, with the counter `next`, the bound `end` and `arr` among its inputs. It is entered with
//! `next = 0` and `end = arr.@size`, and it calls itself with `next + 1` and the same `end` and
//! `arr`, under the guard `next < end`. So at every call, `next` is non-negative and `end` is the
//! size of `arr`, and under the guard, `arr.@(next)` reads in range.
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
//! A value inside an unboxed union is there only where the union holds its variant, and a fact
//! about it holds only there. Such a fact is kept with the variant (`shape::Variant`). A `Bool` is
//! a union of two variants with no payload, and what a comparison says where it gives true and
//! where it gives false is kept with them in the same way. A fact kept with a variant joins the
//! others in the arm of a `match` that the variant selects, and past an operation that reads the
//! variant's payload and stops the program where the union holds another variant. So an iterator
//! returned in an `Option` keeps its counter in range from one element to the next.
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

use self::leaf_facts::{result_subjects, InputSubjects, LeafFacts, SubjectGroup};
use self::merging::{find_groups, prepend_check, CheckGroup, RemainingCheck};
use self::walk::BodyWalk;
use crate::ast::name::FullName;
use crate::ast::type_env::TypeEnv;
use crate::misc::{grow_stack, Map, Set};
use crate::rc_ir::ast::{
    for_each_node, map_children, FieldPath, FuncRef, RcExpr, RcExprNode, RcFunc, RcGlobalInit,
    RcProgram, RcRhs,
};
use std::collections::BTreeSet;
use std::mem;

mod facts;
mod leaf_facts;
mod merging;
mod shape;
mod stopping;
mod versioning;
mod walk;

/// Drop every range check of `prog` whose index the pass proves in range, after splitting the loops
/// whose checks a test on entry would let it prove (`versioning`), and merge checks among those left
/// (`merging`).
///
/// `prog` must be generated with its runtime checks: the pass relies on an index out of range, and on
/// a read of a variant the union does not hold, stopping the program.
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
    /// For each function whose every call the pass sees, the leaves of its inputs that facts are
    /// stated of.
    input_subjects: Map<FuncRef, InputSubjects>,
    /// What holds of the inputs of each of those functions at every call of it.
    input_facts: Map<FuncRef, LeafFacts>,
    /// What holds of the result of each function at every return of it.
    results: Map<FuncRef, LeafFacts>,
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
    remaining: Map<FullName, Vec<RemainingCheck>>,
}

impl CheckFindings {
    /// `body` with the checks proven dropped, and those left merged where they can be.
    fn rewrite(&self, body: &RcExprNode, type_env: &TypeEnv) -> RcExprNode {
        let groups = find_groups(body, &self.remaining, type_env);
        let mut dropped = self.proven.clone();
        for group in groups.values() {
            dropped.extend(group.ops.iter().cloned());
        }
        rewrite_checks(body, &dropped, &groups)
    }

    /// Add what `other` found of other bodies.
    fn extend(&mut self, other: CheckFindings) {
        self.proven.extend(other.proven);
        self.remaining.extend(other.remaining);
    }
}

/// For each global value, the paths to the arrays in it known not to be empty, each with a size the
/// array is no smaller than.
type GlobalSizes = Map<FullName, Vec<(FieldPath, i64)>>;

/// What is known of a program that a walk over any body of it may use.
#[derive(Clone, Copy)]
struct ProgramFacts<'a> {
    /// The types the pass reads a value's `ValueKind`, a struct's field types and a union's payload
    /// types from.
    type_env: &'a TypeEnv,
    /// What holds of the result of each function at every return of it.
    results: &'a Map<FuncRef, LeafFacts>,
    /// How large the arrays in the global values are.
    global_sizes: &'a GlobalSizes,
}

impl Analysis {
    /// Analyze `prog`.
    fn of(prog: &RcProgram, type_env: &TypeEnv) -> Analysis {
        // The sizes the first fixpoint finds are found without assuming any, so the second can take
        // them as given.
        let (analysis, sizes) = Analysis::run_fixpoint(prog, type_env, GlobalSizes::default());
        if sizes.is_empty() {
            return analysis;
        }
        Analysis::run_fixpoint(prog, type_env, sizes).0
    }

    /// Run the fixpoint over `prog`, taking `global_sizes` as given. Returns with it the sizes of
    /// the arrays in the global values that it finds.
    fn run_fixpoint(
        prog: &RcProgram,
        type_env: &TypeEnv,
        global_sizes: GlobalSizes,
    ) -> (Analysis, GlobalSizes) {
        let input_subjects: Map<FuncRef, InputSubjects> = funcs_seen_at_every_call(prog)
            .into_iter()
            .map(|fref| {
                let subjects = InputSubjects::of(&prog.funcs[&fref], type_env);
                (fref, subjects)
            })
            .collect();
        let mut input_facts: Map<FuncRef, LeafFacts> = input_subjects
            .iter()
            .map(|(fref, inputs)| (fref.clone(), LeafFacts::every_candidate(&inputs.subjects)))
            .collect();
        let result_subjects: Map<FuncRef, Vec<SubjectGroup>> = prog
            .funcs
            .iter()
            .filter_map(|(fref, func)| Some((fref.clone(), result_subjects(func, type_env)?)))
            .collect();
        let mut results: Map<FuncRef, LeafFacts> = result_subjects
            .iter()
            .map(|(fref, subjects)| (fref.clone(), LeafFacts::every_candidate(subjects)))
            .collect();

        let bodies: Vec<Body> = prog
            .globals
            .iter()
            .map(Body::Init)
            .chain(prog.funcs.values().map(Body::Func))
            .collect();
        let mut body_of: Map<&FuncRef, usize> = Map::default();
        for (i, body) in bodies.iter().enumerate() {
            if let Body::Func(func) = body {
                body_of.insert(&func.name, i);
            }
        }
        let callers = callers_in(&bodies);

        // What the calls and the returns seen so far establish.
        let mut observed_calls: Map<FuncRef, LeafFacts> = Map::default();
        let mut returned: Map<FuncRef, LeafFacts> = Map::default();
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
                            BodyWalk::over_init(&global.init, program, &input_subjects);
                        if sizes.is_empty() {
                            found_sizes.remove(&global.symbol);
                        } else {
                            found_sizes.insert(global.symbol.clone(), sizes);
                        }
                        walk
                    }
                    Body::Func(func) => {
                        let known = input_facts.get(&func.name);
                        let mut walk = BodyWalk::new(program, &input_subjects);
                        let subjects = result_subjects.get(&func.name).map(Vec::as_slice);
                        walk.follow_func(func, known, subjects);
                        let established = walk.returned.take().and_then(|r| r.facts);
                        let established = established.map(|facts| (func.name.clone(), facts));
                        meet_all(&mut returned, established);
                        walk
                    }
                };
                meet_all(&mut observed_calls, walk.observed_calls);
                checks_in[i] = walk.checks;
            }
            // A walk depends on nothing but the body, the facts it is entered with, and the results
            // of the functions it calls, so only a function that lost a fact about its inputs and
            // the callers of one that lost a fact about its result are walked again. A function no
            // call reaches keeps the facts it has: no execution enters it, so they are never put to
            // the test. So does the result of a function no walk sees return: no execution goes on
            // past a call of it.
            for (fref, current) in input_facts.iter_mut() {
                if observed_calls.get(fref).is_some_and(|o| current.meet(o)) {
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
            input_subjects,
            input_facts,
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

/// The positions in `bodies` of the bodies that call each function, under the name called.
fn callers_in(bodies: &[Body]) -> Map<FullName, BTreeSet<usize>> {
    let mut callers: Map<FullName, BTreeSet<usize>> = Map::default();
    for (i, body) in bodies.iter().enumerate() {
        for_each_node(body.node(), &mut |node| {
            if let RcExpr::Let(_, RcRhs::App(callee, _), _) = node.expr.as_ref() {
                callers.entry(callee.name.clone()).or_default().insert(i);
            }
        });
    }
    callers
}

/// Keep of the facts of each function in `facts` those `more` also states, where `more` has facts of
/// the function, and add the facts of the functions `facts` has none of.
fn meet_all(
    facts: &mut Map<FuncRef, LeafFacts>,
    more: impl IntoIterator<Item = (FuncRef, LeafFacts)>,
) {
    for (fref, more) in more {
        let so_far = facts.remove(&fref);
        facts.insert(fref, LeafFacts::in_common(so_far, more));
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

/// `node` with the range checks of every operation bound to a variable in `dropped` dropped, and
/// the checks of each of `groups` made at once in front of the operation that makes the first.
fn rewrite_checks(
    node: &RcExprNode,
    dropped: &Set<FullName>,
    groups: &Map<FullName, CheckGroup>,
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
            Some(group) => prepend_check(x, op.as_ref(), args, &group.offsets, unchecked),
            None => unchecked,
        }
    })
}
