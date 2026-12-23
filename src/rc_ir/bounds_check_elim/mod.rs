//! Bounds-check elimination on the RC IR.
//!
//! A builtin operation that checks an index against an array's bounds declares the check
//! (`BuiltinOp::range_checks`). Where this pass proves `0 <= index < size` at the operation, it
//! drops the check (`BuiltinOp::assuming_in_range`).
//!
//! The proof reads three kinds of fact about `I64` values:
//!
//! - **Guards.** In an arm of a `match` on `int_lt(a, b)`, `int_leq(a, b)` or `int_eq(a, b)`, the
//!   comparison came out the way the arm says; in an arm of a `match` on its `bool_neg`, the other
//!   way.
//! - **Checks already passed.** Past an operation that checks an index, the index is in range
//!   (`BuiltinOp::range_checks`).
//! - **Facts about a function's inputs** that hold at every call of the function.
//!
//! The last kind is what reaches a loop. A loop is a function calling itself, with its counter and
//! its bound among the inputs. `range(0, arr.@size).fold(s, f)` becomes such a function, with the
//! counter `next`, the bound `end` and `arr` among its inputs. It is entered with `next = 0` and
//! `end = arr.@size`, and it calls itself with `next + 1` and the same `end` and `arr`, under the
//! guard `next < end`. So at every call, `next` is non-negative and `end` is the size of `arr`, and
//! under the guard, `arr.@(next)` reads in range.
//!
//! The facts about inputs are found by an optimistic fixpoint. Every candidate fact is first taken
//! to hold. Each round walks every body under the facts of the round before and drops a fact that
//! some call does not establish, until a round drops none. The facts that remain hold at every call
//! that runs, by induction over the calls of an execution: a call runs in a body that was entered
//! with its own facts holding, and that call establishes the facts of its callee from those.
//!
//! Only a function the pass sees every call of has facts about its inputs: one the program reaches
//! only by calling it by name, which nothing outside the program reaches.
//!
//! Sizes are compared through the arrays they belong to. An array has the size of the array it was
//! made from by an operation that keeps the size (`BuiltinOp::kept_sizes`: `set`, `swap`, `punch`,
//! `plug`), so a fact about the size of one holds of every array in such a chain, including the
//! arrays a loop threads through its calls.
//!
//! A loop whose checks would be proven if its inputs bore relations nothing outside it states is
//! split into a version entered where a test of those relations holds and a version that runs as
//! before (`versioning`). The fixpoint, run again over the split program, proves the checks of the
//! first.

use crate::ast::builtin_op::BuiltinOp;
use crate::ast::name::FullName;
use crate::ast::type_env::TypeEnv;
use crate::ast::types::TypeNode;
use crate::constants::BOOL_TRUE_TAG;
use crate::fixstd::builtin::{
    ArrayCheckRangeOp, ArrayGetSizeOp, BoolNegOp, IntAddOp, IntEqOp, IntLessThanOp,
    IntLessThanOrEqOp, IntLitOp, MakeStructOp,
};
use crate::misc::{grow_stack, Map, Set};
use crate::rc_ir::ast::{
    collect_mentions, for_each_node, map_children, FieldPath, FuncRef, MatchArm, RangeBound,
    RangeCheck, RcExpr, RcExprNode, RcFunc, RcProgram, RcRhs, RcVar,
};
use std::mem;
use std::sync::Arc;

mod stopping;
mod versioning;

/// Drop every range check of `prog` whose index the pass proves in range, after splitting the loops
/// whose checks a test on entry would let it prove (`versioning`).
///
/// `prog` must be generated with its range checks: the pass relies on an index out of range
/// stopping the program.
pub fn eliminate_bounds_checks(prog: &mut RcProgram, type_env: &TypeEnv) {
    let mut analysis = Analysis::of(prog, type_env);
    let expected = versioning::version_loops(prog, type_env, &analysis);
    if !expected.is_empty() {
        analysis = Analysis::of(prog, type_env);
        // A loop is versioned on what a walk of its body alone predicts the fixpoint will prove of
        // its fast version. A prediction the fixpoint does not bear out leaves a copy of the loop
        // that buys nothing.
        let unproven = expected.difference(&analysis.proven).next();
        assert!(
            unproven.is_none(),
            "the fixpoint over the versioned program does not prove the checks of `{}`, which \
             versioning predicted it would",
            unproven.map_or(String::new(), |name| name.to_string())
        );
    }
    for func in prog.funcs.values_mut() {
        func.body = drop_proven_checks(&func.body, &analysis.proven);
    }
    for g in &mut prog.globals {
        g.init = drop_proven_checks(&g.init, &analysis.proven);
    }
}

/// What the fixpoint finds of a program.
struct Analysis {
    /// The input leaves of each function whose every call the pass sees.
    input_leaves: Map<FuncRef, InputLeaves>,
    /// What holds of the inputs of each of those functions at every call of it.
    facts: Map<FuncRef, InputFacts>,
    /// The variables bound to an operation whose every range check is proven.
    proven: Set<FullName>,
}

impl Analysis {
    /// Run the fixpoint over `prog`.
    fn of(prog: &RcProgram, type_env: &TypeEnv) -> Analysis {
        let input_leaves: Map<FuncRef, InputLeaves> = funcs_seen_at_every_call(prog)
            .into_iter()
            .map(|fref| {
                let leaves = InputLeaves::of(&prog.funcs[&fref], type_env);
                (fref, leaves)
            })
            .collect();
        let mut facts: Map<FuncRef, InputFacts> = input_leaves
            .iter()
            .map(|(fref, leaves)| (fref.clone(), InputFacts::every_candidate(leaves)))
            .collect();
        let proven = loop {
            let (observed, proven) = BodyWalk::run(prog, type_env, &input_leaves, &facts);
            let mut changed = false;
            for (fref, current) in facts.iter_mut() {
                // A function no call reaches keeps the facts it has. No execution enters it, so the
                // facts it starts from are never put to the test, and keeping them keeps the facts
                // of every function shrinking from round to round, which is what ends the fixpoint.
                if let Some(observed) = observed.get(fref) {
                    changed |= current.meet(observed);
                }
            }
            if !changed {
                break proven;
            }
        };
        Analysis {
            input_leaves,
            facts,
            proven,
        }
    }
}

/// The functions whose every call the pass sees: each takes no capture, is not reached from outside
/// the program, and is mentioned only as the callee of a call.
fn funcs_seen_at_every_call(prog: &RcProgram) -> Set<FuncRef> {
    let mut mentions: Map<FullName, usize> = Map::default();
    let mut calls: Map<FullName, usize> = Map::default();
    let bodies = prog
        .funcs
        .values()
        .map(|f| &f.body)
        .chain(prog.globals.iter().map(|g| &g.init));
    for body in bodies {
        collect_mentions(body, &mut |name| {
            *mentions.entry(name.clone()).or_default() += 1
        });
        for_each_node(body, &mut |node| {
            if let RcExpr::Let(_, RcRhs::App(callee, args), _) = node.expr.as_ref() {
                let fref = FuncRef {
                    name: callee.name.clone(),
                };
                if let Some(func) = prog.funcs.get(&fref) {
                    // Code generation passes every parameter at a call, one argument each.
                    assert_eq!(
                        args.len(),
                        func.params.len(),
                        "a call of `{}` passes {} arguments for its {} parameters",
                        callee.name.to_string(),
                        args.len(),
                        func.params.len()
                    );
                    *calls.entry(callee.name.clone()).or_default() += 1;
                }
            }
        });
    }
    prog.funcs
        .iter()
        .filter(|(fref, func)| {
            !func.takes_capture()
                && !prog.roots.contains(&fref.name)
                && mentions.get(&fref.name) == calls.get(&fref.name)
        })
        .map(|(fref, _)| fref.clone())
        .collect()
}

/// A leaf of a function's inputs: the position of the input (the parameters, then the capture) and
/// the path to the leaf through unboxed structs.
type Leaf = (usize, FieldPath);

/// The leaves of a function's inputs that facts are stated about.
#[derive(Clone)]
struct InputLeaves {
    /// The `I64` leaves.
    ints: Vec<Leaf>,
    /// The leaves holding an array.
    arrays: Vec<Leaf>,
}

impl InputLeaves {
    /// The leaves of the parameters of `func`, which takes no capture.
    fn of(func: &RcFunc, type_env: &TypeEnv) -> InputLeaves {
        let mut leaves = InputLeaves {
            ints: vec![],
            arrays: vec![],
        };
        for (i, param) in func.params.iter().enumerate() {
            leaves.collect(&input_shape(
                &param.ty,
                &mut (i, vec![]),
                &InputTerms::default(),
                type_env,
            ));
        }
        leaves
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

/// The relations an `I64` input leaf may bear to the size of an array input leaf, one bit each.
type Relations = u8;
/// The `I64` equals the size.
const EQ: Relations = 1;
/// The `I64` is less than the size.
const LT: Relations = 2;
/// The `I64` is at most the size.
const LE: Relations = 4;

/// What holds of a function's inputs at every call of it.
#[derive(Clone)]
struct InputFacts {
    /// The `I64` leaves that are non-negative.
    nonneg: Set<Leaf>,
    /// The relations each `I64` leaf bears to the size of each array leaf, keyed by the two leaves.
    /// A pair absent from the map bears none.
    size_relations: Map<(Leaf, Leaf), Relations>,
}

impl InputFacts {
    /// Every fact that can be stated about `leaves`, which is where the fixpoint starts.
    fn every_candidate(leaves: &InputLeaves) -> InputFacts {
        InputFacts {
            nonneg: leaves.ints.iter().cloned().collect(),
            size_relations: leaves
                .ints
                .iter()
                .flat_map(|int| {
                    leaves
                        .arrays
                        .iter()
                        .map(move |array| ((int.clone(), array.clone()), EQ | LT | LE))
                })
                .collect(),
        }
    }

    /// Keep only the facts `other` also states. Returns whether a fact was dropped.
    fn meet(&mut self, other: &InputFacts) -> bool {
        let before = (self.nonneg.len(), self.size_relations.clone());
        self.nonneg.retain(|leaf| other.nonneg.contains(leaf));
        self.size_relations = self
            .size_relations
            .iter()
            .filter_map(|(pair, relations)| {
                let kept = relations & other.size_relations.get(pair).copied().unwrap_or(0);
                (kept != 0).then(|| (pair.clone(), kept))
            })
            .collect();
        before.0 != self.nonneg.len() || before.1 != self.size_relations
    }
}

/// Where a value comes from: a leaf of the inputs of the function it is read in, or the local
/// variable that binds it.
#[derive(Clone, PartialEq, Eq, Hash)]
enum Origin {
    /// A leaf of the inputs of the function the value is read in.
    Input(Leaf),
    /// The local variable that binds the value.
    Local(FullName),
}

/// An `I64` value, as facts are stated about it. Two values with equal terms are equal.
#[derive(Clone, PartialEq, Eq, Hash)]
enum Term {
    /// A literal.
    Const(i64),
    /// The size of the arrays from this origin, which all have one size (see `Shape::Array`).
    SizeOf(Origin),
    /// The value from this origin, known only through the facts stated about it.
    Value(Origin),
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

/// A comparison of two `I64`s.
#[derive(Clone, Copy)]
enum Comparison {
    /// `a < b`.
    Less,
    /// `a <= b`.
    LessEq,
    /// `a == b`.
    Equal,
}

/// An outcome of comparing two `I64`s, such as `a < b` being false.
#[derive(Clone)]
struct Outcome {
    /// The left operand of the comparison.
    lhs: Term,
    /// How the operands are compared.
    comparison: Comparison,
    /// The right operand of the comparison.
    rhs: Term,
    /// The `Bool` the comparison gives.
    gives: bool,
}

impl Outcome {
    /// This outcome where `holds` is true, and the opposite one where it is false.
    fn negated_unless(&self, holds: bool) -> Outcome {
        Outcome {
            gives: self.gives == holds,
            ..self.clone()
        }
    }
}

/// A fact as `Facts` recorded it, for `Facts::retract_to` to take back.
enum Fact {
    /// That the term is non-negative.
    NonNeg(Term),
    /// A `less` fact with the term on its left.
    Less(Term),
    /// A `less_eq` fact with the term on its left.
    LessEq(Term),
    /// A successor of the term.
    Successor(Term),
}

/// The facts known at a point of a body, about the terms of the values in scope there. A walk adds
/// facts on its way down a body, and takes back what an arm of a `match` added when it leaves the
/// arm (`mark`, `retract_to`).
#[derive(Default)]
struct Facts {
    /// The terms known to be non-negative, beside those that are by their form.
    nonneg: Set<Term>,
    /// For each term, the terms it is known to be less than.
    less: Map<Term, Vec<Term>>,
    /// For each term, the terms it is known to be at most.
    less_eq: Map<Term, Vec<Term>>,
    /// For each term, the terms computed as one more than it, wrapping around where it is the
    /// largest `I64`.
    successors: Map<Term, Vec<Term>>,
    /// The facts in the order they were added.
    log: Vec<Fact>,
}

impl Facts {
    /// The point `retract_to` takes the facts back to.
    fn mark(&self) -> usize {
        self.log.len()
    }

    /// Take back every fact added since `mark`.
    fn retract_to(&mut self, mark: usize) {
        while self.log.len() > mark {
            match self.log.pop().unwrap() {
                Fact::NonNeg(t) => {
                    self.nonneg.remove(&t);
                }
                // Facts are taken back in the reverse of the order they were added, so the fact is
                // the last one in the list it was added to.
                Fact::Less(a) => {
                    self.less.get_mut(&a).unwrap().pop();
                }
                Fact::LessEq(a) => {
                    self.less_eq.get_mut(&a).unwrap().pop();
                }
                Fact::Successor(counter) => {
                    self.successors.get_mut(&counter).unwrap().pop();
                }
            }
        }
    }

    /// Add that `t` is non-negative.
    fn add_nonneg(&mut self, t: Term) {
        if !self.is_nonneg(&t) {
            self.nonneg.insert(t.clone());
            self.log.push(Fact::NonNeg(t));
        }
    }

    /// Add that `a < b`.
    fn add_less(&mut self, a: Term, b: Term) {
        if matches!(a, Term::Const(c) if c >= -1) {
            self.add_nonneg(b.clone());
        }
        for succ in self.successors.get(&a).cloned().unwrap_or_default() {
            self.add_successor_facts(&a, &succ, &b);
        }
        self.less.entry(a.clone()).or_default().push(b);
        self.log.push(Fact::Less(a));
    }

    /// Add that `succ` is `counter + 1`, wrapping around where `counter` is the largest `I64`.
    fn add_successor(&mut self, counter: Term, succ: Term) {
        for b in self.less_than(&counter).to_vec() {
            self.add_successor_facts(&counter, &succ, &b);
        }
        self.successors
            .entry(counter.clone())
            .or_default()
            .push(succ);
        self.log.push(Fact::Successor(counter));
    }

    /// Add what holds of `succ`, a successor of `counter`, where `counter < b`. Since `b` is an
    /// `I64`, `counter + 1` does not wrap around. So `succ <= b`, and `succ` is non-negative where
    /// `counter` is.
    fn add_successor_facts(&mut self, counter: &Term, succ: &Term, b: &Term) {
        if self.is_nonneg(counter) {
            self.add_nonneg(succ.clone());
        }
        self.add_less_eq(succ.clone(), b.clone());
    }

    /// Add that `a <= b`.
    fn add_less_eq(&mut self, a: Term, b: Term) {
        if matches!(a, Term::Const(c) if c >= 0) {
            self.add_nonneg(b.clone());
        }
        self.less_eq.entry(a.clone()).or_default().push(b);
        self.log.push(Fact::LessEq(a));
    }

    /// Whether `t` is known to be non-negative, by its form or by the facts.
    fn is_nonneg(&self, t: &Term) -> bool {
        match t {
            Term::Const(c) => *c >= 0,
            Term::SizeOf(_) => true,
            Term::Value(_) => self.nonneg.contains(t),
        }
    }

    /// The terms `a` is known to be less than.
    fn less_than(&self, a: &Term) -> &[Term] {
        self.less.get(a).map_or(&[], Vec::as_slice)
    }

    /// The terms `a` is known to be at most.
    fn at_most(&self, a: &Term) -> &[Term] {
        self.less_eq.get(a).map_or(&[], Vec::as_slice)
    }

    /// Whether `a < b` follows from the facts, directly or through one term in between.
    fn is_less(&self, a: &Term, b: &Term) -> bool {
        if let Term::Const(x) = a {
            match b {
                Term::Const(y) => return x < y,
                _ if *x < 0 && self.is_nonneg(b) => return true,
                _ => {}
            }
        }
        self.less_than(a)
            .iter()
            .any(|y| y == b || self.at_most(y).contains(b))
            || self
                .at_most(a)
                .iter()
                .any(|y| self.less_than(y).contains(b))
    }

    /// Whether `a <= b` follows from the facts.
    fn is_less_eq(&self, a: &Term, b: &Term) -> bool {
        a == b
            || self.at_most(a).contains(b)
            || self.is_less(a, b)
            || match (a, b) {
                (Term::Const(x), Term::Const(y)) => x <= y,
                (Term::Const(x), _) => *x <= 0 && self.is_nonneg(b),
                _ => false,
            }
    }

    /// Add what holds where a comparison has `outcome`.
    fn assume(&mut self, outcome: &Outcome) {
        let (a, b) = (&outcome.lhs, &outcome.rhs);
        match (outcome.comparison, outcome.gives) {
            (Comparison::Less, true) => self.add_less(a.clone(), b.clone()),
            (Comparison::Less, false) => self.add_less_eq(b.clone(), a.clone()),
            (Comparison::LessEq, true) => self.add_less_eq(a.clone(), b.clone()),
            (Comparison::LessEq, false) => self.add_less(b.clone(), a.clone()),
            (Comparison::Equal, true) => {
                self.add_less_eq(a.clone(), b.clone());
                self.add_less_eq(b.clone(), a.clone());
            }
            (Comparison::Equal, false) => {
                if self.is_less_eq(a, b) {
                    self.add_less(a.clone(), b.clone());
                }
                if self.is_less_eq(b, a) {
                    self.add_less(b.clone(), a.clone());
                }
            }
        }
    }

    /// Whether it follows from the facts that a comparison has `outcome`.
    fn proves(&self, outcome: &Outcome) -> bool {
        let (a, b) = (&outcome.lhs, &outcome.rhs);
        match (outcome.comparison, outcome.gives) {
            (Comparison::Less, true) => self.is_less(a, b),
            (Comparison::Less, false) => self.is_less_eq(b, a),
            (Comparison::LessEq, true) => self.is_less_eq(a, b),
            (Comparison::LessEq, false) => self.is_less(b, a),
            (Comparison::Equal, true) => a == b,
            (Comparison::Equal, false) => self.is_less(a, b) || self.is_less(b, a),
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
    match ValueKind::of(ty, type_env) {
        ValueKind::Int => Shape::Int(terms.of_int(leaf)),
        ValueKind::Array => Shape::Array(terms.origin_of_array(leaf)),
        ValueKind::Struct => Shape::Struct(
            ty.field_types(type_env)
                .iter()
                .enumerate()
                .map(|(i, field_ty)| {
                    leaf.1.push(i);
                    let shape = input_shape(field_ty, leaf, terms, type_env);
                    leaf.1.pop();
                    shape
                })
                .collect(),
        ),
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
    fn under(facts: &InputFacts) -> InputTerms {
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

/// A walk over bodies under facts about their inputs, which follows the shape of each variable and
/// records what the calls establish. A round of the fixpoint is such a walk over every body, under
/// the input facts of the round before.
struct BodyWalk<'a> {
    /// The types the pass reads a value's `ValueKind` and a struct's field types from.
    type_env: &'a TypeEnv,
    /// The input leaves of each function whose calls the walk records.
    input_leaves: &'a Map<FuncRef, InputLeaves>,
    /// The shape of each variable bound so far. Local names are unique across the program, so one
    /// map serves every body.
    shapes: Map<FullName, Shape>,
    /// The facts established by every call seen so far of each function among `input_leaves`.
    observed: Map<FuncRef, InputFacts>,
    /// The variables bound to an operation whose every range check is proven.
    proven: Set<FullName>,
    /// The terms of the indices the range checks seen so far check.
    checked_indices: Set<Term>,
}

impl<'a> BodyWalk<'a> {
    /// Walk every body of `prog`, and return what the calls established about the inputs of each
    /// function they reach, with the variables bound to an operation whose every range check is
    /// proven.
    fn run(
        prog: &RcProgram,
        type_env: &'a TypeEnv,
        input_leaves: &'a Map<FuncRef, InputLeaves>,
        facts: &Map<FuncRef, InputFacts>,
    ) -> (Map<FuncRef, InputFacts>, Set<FullName>) {
        let mut walk = BodyWalk::new(type_env, input_leaves);
        for (fref, func) in &prog.funcs {
            let mut entry = walk.enter(func, facts.get(fref));
            walk.follow(&func.body, &mut entry);
        }
        for g in &prog.globals {
            walk.follow(&g.init, &mut Facts::default());
        }
        (walk.observed, walk.proven)
    }

    /// Walk the body of `func` alone, entered with `facts`, and return what its calls established
    /// about the inputs of each function among `input_leaves`, with the variables of the body bound
    /// to an operation whose every range check is proven.
    fn run_func(
        func: &RcFunc,
        type_env: &'a TypeEnv,
        input_leaves: &'a Map<FuncRef, InputLeaves>,
        facts: &InputFacts,
    ) -> (Map<FuncRef, InputFacts>, Set<FullName>) {
        let mut walk = BodyWalk::new(type_env, input_leaves);
        let mut entry = walk.enter(func, Some(facts));
        walk.follow(&func.body, &mut entry);
        (walk.observed, walk.proven)
    }

    /// The terms of the indices the range checks of `func` check, where it is entered with `facts`.
    fn indices_checked_in(
        func: &RcFunc,
        type_env: &'a TypeEnv,
        input_leaves: &'a Map<FuncRef, InputLeaves>,
        facts: &InputFacts,
    ) -> Set<Term> {
        let mut walk = BodyWalk::new(type_env, input_leaves);
        let mut entry = walk.enter(func, Some(facts));
        walk.follow(&func.body, &mut entry);
        walk.checked_indices
    }

    /// A walk that has followed nothing yet.
    fn new(type_env: &'a TypeEnv, input_leaves: &'a Map<FuncRef, InputLeaves>) -> BodyWalk<'a> {
        BodyWalk {
            type_env,
            input_leaves,
            shapes: Map::default(),
            observed: Map::default(),
            proven: Set::default(),
            checked_indices: Set::default(),
        }
    }

    /// Bind the inputs of `func` to their shapes, and return the facts it is entered with.
    fn enter(&mut self, func: &RcFunc, facts: Option<&InputFacts>) -> Facts {
        let terms = facts.map_or_else(InputTerms::default, InputTerms::under);
        let inputs = func.params.iter().chain(func.capture.iter());
        for (i, var) in inputs.enumerate() {
            let shape = input_shape(&var.ty, &mut (i, vec![]), &terms, self.type_env);
            self.shapes.insert(var.name.clone(), shape);
        }
        let mut entry = Facts::default();
        let Some(facts) = facts else {
            return entry;
        };
        for leaf in &facts.nonneg {
            entry.add_nonneg(terms.of_int(leaf));
        }
        for ((int, array), relations) in &facts.size_relations {
            let (int, size) = (terms.of_int(int), terms.of_size(array));
            if relations & LT != 0 {
                entry.add_less(int.clone(), size.clone());
            }
            if relations & LE != 0 {
                entry.add_less_eq(int, size);
            }
        }
        entry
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
        match ValueKind::of(&var.ty, self.type_env) {
            ValueKind::Int => Shape::Int(Term::Value(Origin::Local(var.name.clone()))),
            ValueKind::Array => Shape::Array(Origin::Local(var.name.clone())),
            ValueKind::Struct | ValueKind::Other => Shape::Opaque,
        }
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
    /// what holds past each binding.
    fn follow(&mut self, node: &RcExprNode, facts: &mut Facts) {
        grow_stack(|| self.follow_chain(node, facts))
    }

    /// Walk the continuation chain `node` heads, descending into the arms of each `match` on it.
    fn follow_chain(&mut self, node: &RcExprNode, facts: &mut Facts) {
        let mut next = Some(node);
        while let Some(node) = next {
            next = self.step(node, facts);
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
            RcRhs::Var(y) => self.shape_of(y),
            RcRhs::App(callee, args) => {
                self.observe_call(callee, args, facts);
                self.unknown_shape(x)
            }
            RcRhs::Closure(..) => self.unknown_shape(x),
            RcRhs::Builtin(op, args) => self.bind_builtin(x, op.as_ref(), args, facts),
            RcRhs::Match(scrutinee, arms) => {
                self.follow_arms(scrutinee, arms, facts);
                self.unknown_shape(x)
            }
        };
        self.shapes.insert(x.name.clone(), shape);
    }

    /// Walk each arm of a `match` on `scrutinee`, under `facts` and what the arm's variant says,
    /// leaving `facts` as it found them.
    fn follow_arms(&mut self, scrutinee: &RcVar, arms: &[MatchArm], facts: &mut Facts) {
        self.all_arms(scrutinee, arms, facts, &mut |walk, arm, facts| {
            walk.follow(&arm.body, facts);
            true
        });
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
    /// computed. Records `x` as proven where every range check of `op` is.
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
                self.proven.insert(x.name.clone());
            }
            for check in &checks {
                let index = self.term_of(&args[check.index_arg]);
                let bound = self.bound_term(check, args);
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
        if let Some(lit) = op.downcast_ref::<IntLitOp>() {
            if x.ty.is_i64() {
                return Shape::Int(Term::Const(lit.value_as_i64()));
            }
        }
        if op.is::<ArrayGetSizeOp>() {
            return Shape::Int(Term::SizeOf(self.size_origin_of(&args[0])));
        }
        if op.is::<MakeStructOp>() {
            if let ValueKind::Struct = ValueKind::of(&x.ty, self.type_env) {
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
        if op.is::<IntAddOp>() && x.ty.is_i64() {
            let (a, b) = (self.term_of(&args[0]), self.term_of(&args[1]));
            let counter = match (&a, &b) {
                (t, Term::Const(1)) | (Term::Const(1), t) => Some(t.clone()),
                _ => None,
            };
            let sum = Term::Value(Origin::Local(x.name.clone()));
            if let Some(counter) = counter {
                facts.add_successor(counter, sum.clone());
            }
            return Shape::Int(sum);
        }
        self.unknown_shape(x)
    }

    /// `shape`, the shape of a value of type `ty`, with `placed` at `path` in it.
    fn place_at(&self, shape: Shape, ty: &Arc<TypeNode>, path: &[usize], placed: Shape) -> Shape {
        let Some((&i, below)) = path.split_first() else {
            return placed;
        };
        let field_tys = ty.field_types(self.type_env);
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
        let arg_shapes: Vec<Shape> = args.iter().map(|a| self.shape_of(a)).collect();
        let int_terms: Vec<Option<Term>> = leaves
            .ints
            .iter()
            .map(|leaf| int_term_at(&arg_shapes, leaf))
            .collect();
        let size_origins: Vec<Option<Origin>> = leaves
            .arrays
            .iter()
            .map(|leaf| size_origin_at(&arg_shapes, leaf))
            .collect();
        let mut established = InputFacts {
            nonneg: Set::default(),
            size_relations: Map::default(),
        };
        for (int, term) in leaves.ints.iter().zip(&int_terms) {
            let Some(term) = term else { continue };
            if facts.is_nonneg(term) {
                established.nonneg.insert(int.clone());
            }
            for (array, origin) in leaves.arrays.iter().zip(&size_origins) {
                let Some(origin) = origin else { continue };
                let size = Term::SizeOf(origin.clone());
                let mut relations = 0;
                if *term == size {
                    relations |= EQ | LE;
                }
                if facts.is_less(term, &size) {
                    relations |= LT | LE;
                }
                if facts.is_less_eq(term, &size) {
                    relations |= LE;
                }
                if relations != 0 {
                    established
                        .size_relations
                        .insert((int.clone(), array.clone()), relations);
                }
            }
        }
        match self.observed.get_mut(&fref) {
            Some(observed) => {
                observed.meet(&established);
            }
            None => {
                self.observed.insert(fref, established);
            }
        }
    }
}

/// The shape at `leaf` of the inputs whose shapes are `inputs`, where the shapes reach that far.
fn shape_at<'s>(inputs: &'s [Shape], leaf: &Leaf) -> Option<&'s Shape> {
    let mut shape = &inputs[leaf.0];
    for i in &leaf.1 {
        match shape {
            Shape::Struct(fields) => shape = &fields[*i],
            Shape::Opaque => return None,
            _ => unreachable!("the input leaf {:?} is not under unboxed structs", leaf),
        }
    }
    Some(shape)
}

/// The term of the `I64` at `leaf` of the inputs whose shapes are `inputs`, where the shapes say it.
fn int_term_at(inputs: &[Shape], leaf: &Leaf) -> Option<Term> {
    match shape_at(inputs, leaf)? {
        Shape::Int(term) => Some(term.clone()),
        Shape::Opaque => None,
        _ => unreachable!("the input leaf {:?} is not an `I64`", leaf),
    }
}

/// The origin whose arrays have the size of the array at `leaf` of the inputs whose shapes are
/// `inputs`, where the shapes say it.
fn size_origin_at(inputs: &[Shape], leaf: &Leaf) -> Option<Origin> {
    match shape_at(inputs, leaf)? {
        Shape::Array(origin) => Some(origin.clone()),
        Shape::Opaque => None,
        _ => unreachable!("the input leaf {:?} holds no array", leaf),
    }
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

/// `node` with the range checks of every operation bound to a variable in `proven` dropped.
fn drop_proven_checks(node: &RcExprNode, proven: &Set<FullName>) -> RcExprNode {
    grow_stack(|| {
        let node = map_children(node, |child| drop_proven_checks(child, proven));
        match node.expr.as_ref() {
            RcExpr::Let(x, RcRhs::Builtin(op, args), k) if proven.contains(&x.name) => {
                RcExprNode::new(
                    RcExpr::Let(
                        x.clone(),
                        RcRhs::Builtin(op.assuming_in_range(), args.clone()),
                        k.clone(),
                    ),
                    node.source.clone(),
                )
            }
            _ => node,
        }
    })
}
