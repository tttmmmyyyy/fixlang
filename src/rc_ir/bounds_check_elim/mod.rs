//! Bounds-check elimination on the RC IR.
//!
//! A builtin operation that checks an index against an array's bounds declares the check
//! (`BuiltinOp::range_checks`). Where this pass proves `0 <= index < size` at the operation, it
//! drops the check (`BuiltinOp::assuming_in_range`).
//!
//! The proof reads four kinds of fact about `I64` values:
//!
//! - **Guards.** In an arm of a `match` on `int_lt(a, b)`, `int_leq(a, b)` or `int_eq(a, b)`, the
//!   comparison came out the way the arm says; in an arm of a `match` on its `bool_neg`, the other
//!   way.
//! - **Checks already passed.** Past an operation that checks an index, the index is in range
//!   (`BuiltinOp::range_checks`).
//! - **What an operation computes.** `i + 1` is one more than `i` where it does not wrap around, an
//!   `I64` converted from a `U8` is at most 255, and so on (`BodyWalk::bind_arithmetic`).
//! - **Facts about a function's inputs** that hold at every call of the function.
//!
//! Each is stated as `a <= b + c` for a constant `c`, and a comparison is proven by chaining such
//! facts (`Facts`).
//!
//! The last kind is what reaches a loop. A loop is a function calling itself, with its counter and
//! its bound among the inputs. `range(0, arr.@size).fold(s, f)` becomes such a function, with the
//! counter `next`, the bound `end` and `arr` among its inputs. It is entered with `next = 0` and
//! `end = arr.@size`, and it calls itself with `next + 1` and the same `end` and `arr`, under the
//! guard `next < end`. So at every call, `next` is non-negative and `end` is the size of `arr`, and
//! under the guard, `arr.@(next)` reads in range.
//!
//! The facts about inputs are found by an optimistic fixpoint. Every candidate fact is first taken
//! to hold. Each body is walked under the facts of its function, and a fact that some call does not
//! establish is dropped, until every body has been walked under the facts that are left. These hold
//! at every call that runs, by induction over the calls of an execution: a call runs in a body that
//! was entered with its own facts holding, and that call establishes the facts of its callee from
//! those.
//!
//! Only a function the pass sees every call of has facts about its inputs: one the program reaches
//! only by calling it by name, which nothing outside the program reaches.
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

use self::facts::{Comparison, Facts, Origin, Outcome, Term};
use crate::ast::builtin_op::BuiltinOp;
use crate::ast::name::FullName;
use crate::ast::type_env::TypeEnv;
use crate::ast::types::TypeNode;
use crate::constants::{BOOL_TRUE_TAG, STD_NAME, U16_NAME, U32_NAME, U8_NAME};
use crate::fixstd::builtin::{
    ArrayCheckRangeOp, ArrayGetSizeOp, BitwiseOp, BoolNegOp, CastIntegralOp, IntAddOp, IntDivOp,
    IntEqOp, IntLessThanOp, IntLessThanOrEqOp, IntLitOp, IntRemOp, IntSubOp, MakeStructOp, ShiftOp,
};
use crate::misc::{grow_stack, Map, Set};
use crate::object::occupies_no_storage;
use crate::rc_ir::ast::{
    map_children, FieldPath, FuncRef, MatchArm, RangeBound, RangeCheck, RcExpr, RcExprNode, RcFunc,
    RcProgram, RcRhs, RcVar,
};
use std::any::Any;
use std::mem;
use std::sync::Arc;

mod facts;
mod stopping;
mod versioning;

/// Drop every range check of `prog` whose index the pass proves in range, after splitting the loops
/// whose checks a test on entry would let it prove (`versioning`).
///
/// `prog` must be generated with its range checks: the pass relies on an index out of range
/// stopping the program.
pub fn eliminate_bounds_checks(prog: &mut RcProgram, type_env: &TypeEnv) {
    let analysis = Analysis::of(prog, type_env);
    let split = versioning::split_loops(prog, type_env, &analysis);
    prog.rewrite_bodies(|body| drop_proven_checks(body, &analysis.proven));
    for func in split {
        prog.funcs.insert(func.name.clone(), func);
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
        // What the calls seen so far establish, starting from those of the global initializers.
        let mut observed = Map::default();
        let mut proven = Set::default();
        for g in &prog.globals {
            let walk = BodyWalk::over_init(&g.init, type_env, &input_leaves);
            meet_all(&mut observed, walk.observed);
            proven.extend(walk.proven);
        }
        let mut proven_in: Map<&FuncRef, Set<FullName>> = Map::default();
        let mut to_walk: Vec<&FuncRef> = prog.funcs.keys().collect();
        while !to_walk.is_empty() {
            for fref in to_walk {
                let func = &prog.funcs[fref];
                let walk = BodyWalk::over_func(func, type_env, &input_leaves, facts.get(fref));
                meet_all(&mut observed, walk.observed);
                proven_in.insert(fref, walk.proven);
            }
            // A walk depends on nothing but the body and the facts it is entered with, so only a
            // function that lost a fact is walked again. A function no call reaches keeps the facts
            // it has: no execution enters it, so they are never put to the test.
            to_walk = facts
                .iter_mut()
                .filter_map(|(fref, current)| {
                    let lost_a_fact = current.meet(observed.get(fref)?);
                    lost_a_fact.then(|| prog.funcs.get_key_value(fref).unwrap().0)
                })
                .collect();
        }
        proven.extend(proven_in.into_values().flatten());
        Analysis {
            input_leaves,
            facts,
            proven,
        }
    }
}

/// Keep of the facts of each function in `facts` those `more` also states, where `more` has facts of
/// the function, and add the facts of the functions `facts` has none of.
fn meet_all(
    facts: &mut Map<FuncRef, InputFacts>,
    more: impl IntoIterator<Item = (FuncRef, InputFacts)>,
) {
    for (fref, more) in more {
        match facts.get_mut(&fref) {
            Some(facts) => {
                facts.meet(&more);
            }
            None => {
                facts.insert(fref, more);
            }
        }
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
/// unboxed structs.
type Leaf = (usize, FieldPath);

/// The leaves of a function's inputs that facts are stated about.
#[derive(Clone)]
struct InputLeaves {
    /// How many parameters the function has.
    param_count: usize,
    /// The `I64` leaves.
    ints: Vec<Leaf>,
    /// The leaves holding an array.
    arrays: Vec<Leaf>,
}

impl InputLeaves {
    /// The leaves of the parameters of `func`, which takes no capture.
    fn of(func: &RcFunc, type_env: &TypeEnv) -> InputLeaves {
        let mut leaves = InputLeaves {
            param_count: func.params.len(),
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

/// A size no array whose elements take memory reaches. Its elements would take 2^62 bytes, which is
/// more than the address space of any target holds, so the program stops at the allocation.
const MAX_SIZE_IN_MEMORY: i64 = 1 << 62;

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
        ValueKind::Struct => {
            // A punched field holds no value, so nothing is known of it.
            let mut fields = vec![Shape::Opaque; ty.field_types(type_env).len()];
            for (i, field_ty) in ty.unpunched_field_types(type_env) {
                leaf.1.push(i);
                fields[i] = input_shape(&field_ty, leaf, terms, type_env);
                leaf.1.pop();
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

/// A walk over a body under facts about its inputs, which follows the shape of each variable and
/// records what the calls establish.
struct BodyWalk<'a> {
    /// The types the pass reads a value's `ValueKind` and a struct's field types from.
    type_env: &'a TypeEnv,
    /// The input leaves of each function whose calls the walk records.
    input_leaves: &'a Map<FuncRef, InputLeaves>,
    /// The shape of each variable bound so far.
    shapes: Map<FullName, Shape>,
    /// The facts established by every call seen so far of each function among `input_leaves`.
    observed: Map<FuncRef, InputFacts>,
    /// The variables bound to an operation whose every range check is proven.
    proven: Set<FullName>,
    /// The terms of the indices the range checks seen so far check.
    checked_indices: Set<Term>,
}

impl<'a> BodyWalk<'a> {
    /// The walk of the body of `func`, entered with `facts`, or with nothing known of its inputs
    /// where `facts` is `None`.
    fn over_func(
        func: &RcFunc,
        type_env: &'a TypeEnv,
        input_leaves: &'a Map<FuncRef, InputLeaves>,
        facts: Option<&InputFacts>,
    ) -> BodyWalk<'a> {
        let mut walk = BodyWalk::new(type_env, input_leaves);
        let mut entry = walk.enter(func, facts);
        walk.follow(&func.body, &mut entry);
        walk
    }

    /// The walk of `init`, the initializer of a global.
    fn over_init(
        init: &RcExprNode,
        type_env: &'a TypeEnv,
        input_leaves: &'a Map<FuncRef, InputLeaves>,
    ) -> BodyWalk<'a> {
        let mut walk = BodyWalk::new(type_env, input_leaves);
        walk.follow(init, &mut Facts::default());
        walk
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
        let mut entry = Facts::default();
        let inputs = func.params.iter().chain(func.capture.iter());
        for (i, var) in inputs.enumerate() {
            let shape = input_shape(&var.ty, &mut (i, vec![]), &terms, self.type_env);
            self.add_size_limits(&var.ty, &shape, &mut entry);
            self.shapes.insert(var.name.clone(), shape);
        }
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

    /// Add to `facts` how large each array in a value of type `ty` and shape `shape` can be.
    fn add_size_limits(&self, ty: &Arc<TypeNode>, shape: &Shape, facts: &mut Facts) {
        match shape {
            Shape::Array(origin) => {
                if ty.is_array()
                    && !occupies_no_storage(&ty.collect_type_arguments()[0], self.type_env)
                {
                    let size = Term::SizeOf(origin.clone());
                    facts.add_less_eq(size, Term::Const(MAX_SIZE_IN_MEMORY));
                }
            }
            Shape::Struct(shapes) => {
                for (i, field_ty) in ty.unpunched_field_types(self.type_env) {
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
    /// what holds past each binding. Returns the shape of the value `node` evaluates to.
    fn follow(&mut self, node: &RcExprNode, facts: &mut Facts) -> Shape {
        grow_stack(|| self.follow_chain(node, facts))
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
            RcRhs::Match(scrutinee, arms) => match self.follow_arms(scrutinee, arms, facts) {
                Shape::Opaque => self.unknown_shape(x),
                shape => shape,
            },
        };
        self.shapes.insert(x.name.clone(), shape);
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
        if x.ty.is_i64() {
            return Shape::Int(self.bind_arithmetic(x, op, args, facts));
        }
        self.unknown_shape(x)
    }

    /// The term of the `I64` that `op` computes from `args` and binds to `x`, adding to `facts` what
    /// holds of it.
    fn bind_arithmetic(&self, x: &RcVar, op: &dyn Any, args: &[RcVar], facts: &mut Facts) -> Term {
        let result = Term::Value(Origin::Local(x.name.clone()));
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
        let zero = Term::Const(0);
        let from_zero = facts.upper_bounds(&zero);
        for (int, term) in leaves.ints.iter().zip(&int_terms) {
            let Some(term) = term else { continue };
            let upper_bounds = facts.upper_bounds(term);
            if from_zero.is_less_eq(term) {
                established.nonneg.insert(int.clone());
            }
            for (array, origin) in leaves.arrays.iter().zip(&size_origins) {
                let Some(origin) = origin else { continue };
                let size = Term::SizeOf(origin.clone());
                let mut relations = 0;
                if upper_bounds.is_less(&size) {
                    relations |= LT;
                }
                if upper_bounds.is_less_eq(&size) {
                    relations |= LE;
                    if facts.is_less_eq(&size, term) {
                        relations |= EQ;
                    }
                }
                if relations != 0 {
                    established
                        .size_relations
                        .insert((int.clone(), array.clone()), relations);
                }
            }
        }
        meet_all(&mut self.observed, [(fref, established)]);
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

/// The term of the constant `c`, or `otherwise` where there is none.
fn constant_or(c: Option<i64>, otherwise: Term) -> Term {
    c.map_or(otherwise, Term::Const)
}

/// The largest value of `ty`, where it is an unsigned integer type narrower than `I64`.
fn max_of_narrow_unsigned(ty: &Arc<TypeNode>) -> Option<i64> {
    let name = &ty.toplevel_tycon()?.name;
    if !name.namespace.is(&[STD_NAME]) {
        return None;
    }
    match name.name.as_str() {
        U8_NAME => Some(u8::MAX as i64),
        U16_NAME => Some(u16::MAX as i64),
        U32_NAME => Some(u32::MAX as i64),
        _ => None,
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
