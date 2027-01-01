//! The walk over one body under the facts of its function (`BodyWalk`): which range checks it proves,
//! and what its calls and returns establish.

use super::facts::{Comparison, Facts, Origin, Term};
use super::leaf_facts::{InputSubjects, LeafFacts, SubjectGroup};
use super::merging::RemainingCheck;
use super::shape::{input_shape, shape_of_type, InputTerms, LeafKind, Shape, ValueKind, Variant};
use super::{meet_all, CheckFindings, ProgramFacts};
use crate::ast::builtin_op::BuiltinOp;
use crate::ast::name::FullName;
use crate::ast::types::TypeNode;
use crate::constants::{BOOL_TRUE_TAG, MAX_ALLOCATION_BYTES};
use crate::fixstd::builtin::{
    integral_ty_range, ArrayAppendValueCapacityUncheckedOp, ArrayCheckRangeOp, ArrayCheckSizeOp,
    ArrayGetSizeOp, ArrayLitOp, ArrayUnsafeEmptyOp, BitwiseOp, BoolNegOp, CastIntegralOp,
    ConstantArrayLitOp, IntAddOp, IntDivOp, IntEqOp, IntLessThanOp, IntLessThanOrEqOp, IntLitOp,
    IntRemOp, IntSubOp, MakeStructOp, MakeUnionOp, ShiftOp, UnionAsOp, APPEND_VALUE_ARRAY_ARG,
    APPEND_VALUE_COUNT_ARG,
};
use crate::misc::{grow_stack, Map, Set};
use crate::object::occupies_no_storage;
use crate::rc_ir::ast::{
    is_ret_of, FieldPath, FuncRef, MatchArm, RangeBound, RangeCheck, RcExpr, RcExprNode, RcFunc,
    RcRhs, RcVar,
};
use num_bigint::BigInt;
use std::any::Any;
use std::mem;
use std::sync::Arc;

/// The largest size of an array whose elements take memory: each takes a byte at least, and the check
/// of the array's capacity stops the program where they take more bytes than this.
const MAX_ELEMENTS_IN_MEMORY: i64 = MAX_ALLOCATION_BYTES as i64;

/// What the returns of a function establish, as a walk of its body meets them.
pub(super) struct ReturnedFacts<'a> {
    /// The leaves the facts are stated of.
    subjects: &'a [SubjectGroup],
    /// The shapes of the parameters of the function.
    param_shapes: Vec<Shape>,
    /// What every return seen so far establishes, or `None` where none has been seen.
    pub(super) facts: Option<LeafFacts>,
}

/// A walk over a body under facts about its inputs, which follows the shape of each variable and
/// records what the calls establish.
pub(super) struct BodyWalk<'a> {
    /// What is known of the program the body is in.
    program: ProgramFacts<'a>,
    /// For each function whose calls the walk records, the leaves of its inputs that facts are stated
    /// of.
    input_subjects: &'a Map<FuncRef, InputSubjects>,
    /// The shape of each variable bound so far.
    shapes: Map<FullName, Shape>,
    /// The facts established by every call seen so far of each function among `input_subjects`.
    pub(super) observed_calls: Map<FuncRef, LeafFacts>,
    /// What was found of the range checks seen so far.
    pub(super) checks: CheckFindings,
    /// The terms of the indices the range checks seen so far check.
    pub(super) checked_indices: Set<Term>,
    /// What the returns seen so far establish, where the walk is to record it.
    pub(super) returned: Option<ReturnedFacts<'a>>,
}

impl<'a> BodyWalk<'a> {
    /// The walk of the body of `func`, entered with `facts`, or with nothing known of its inputs
    /// where `facts` is `None`.
    pub(super) fn over_func(
        func: &RcFunc,
        program: ProgramFacts<'a>,
        input_subjects: &'a Map<FuncRef, InputSubjects>,
        facts: Option<&LeafFacts>,
    ) -> BodyWalk<'a> {
        let mut walk = BodyWalk::new(program, input_subjects);
        walk.follow_func(func, facts, None);
        walk
    }

    /// The walk of `init`, the initializer of a global, and the paths to the arrays in its value
    /// known not to be empty, each with a size the array is no smaller than.
    pub(super) fn over_init(
        init: &RcExprNode,
        program: ProgramFacts<'a>,
        input_subjects: &'a Map<FuncRef, InputSubjects>,
    ) -> (BodyWalk<'a>, Vec<(FieldPath, i64)>) {
        let mut walk = BodyWalk::new(program, input_subjects);
        let mut facts = Facts::default();
        let shape = walk.follow(init, &mut facts);
        let mut sizes = vec![];
        collect_sizes(&shape, &mut vec![], &facts, &mut sizes);
        (walk, sizes)
    }

    /// A walk that has followed nothing yet.
    pub(super) fn new(
        program: ProgramFacts<'a>,
        input_subjects: &'a Map<FuncRef, InputSubjects>,
    ) -> BodyWalk<'a> {
        BodyWalk {
            program,
            input_subjects,
            shapes: Map::default(),
            observed_calls: Map::default(),
            checks: CheckFindings::default(),
            checked_indices: Set::default(),
            returned: None,
        }
    }

    /// Walk the body of `func`, entered with `facts`, or with nothing known of its inputs where
    /// `facts` is `None`. Where `result_subjects` are given, record what the returns establish of
    /// them.
    pub(super) fn follow_func(
        &mut self,
        func: &RcFunc,
        facts: Option<&LeafFacts>,
        result_subjects: Option<&'a [SubjectGroup]>,
    ) {
        let mut entry = self.enter(func, facts);
        self.returned = result_subjects.map(|subjects| ReturnedFacts {
            subjects,
            param_shapes: func
                .params
                .iter()
                .map(|param| self.shapes[&param.name].clone())
                .collect(),
            facts: None,
        });
        self.follow_to_returns(&func.body, &mut entry);
    }

    /// Bind the inputs of `func` to their shapes, and return the facts it is entered with.
    pub(super) fn enter(&mut self, func: &RcFunc, facts: Option<&LeafFacts>) -> Facts {
        let terms = facts.map_or_else(InputTerms::default, InputTerms::under);
        let mut entry = Facts::default();
        let mut shapes = vec![];
        let inputs: Vec<&RcVar> = func.params.iter().chain(func.capture.iter()).collect();
        for (i, var) in inputs.iter().enumerate() {
            let shape = input_shape(&var.ty, i, &terms, self.program.type_env);
            self.add_size_limits(&var.ty, &shape, &mut entry);
            shapes.push(shape);
        }
        if let Some(facts) = facts {
            facts.add_to(&mut shapes, &mut entry);
        }
        for (var, shape) in inputs.into_iter().zip(shapes) {
            self.shapes.insert(var.name.clone(), shape);
        }
        entry
    }

    /// Add to `facts` how large each array in a value of type `ty` and shape `shape` can be. An array
    /// inside a variant a union does not hold can be given any size, so its limit is added as well.
    fn add_size_limits(&self, ty: &Arc<TypeNode>, shape: &Shape, facts: &mut Facts) {
        match shape {
            Shape::Array(origin) => {
                if ty.is_array()
                    && !occupies_no_storage(&ty.collect_type_arguments()[0], self.program.type_env)
                {
                    let size = Term::SizeOf(origin.clone());
                    facts.add_less_eq(&size, &Term::Const(MAX_ELEMENTS_IN_MEMORY));
                }
            }
            Shape::Struct(shapes) => {
                for (i, field_ty) in ty.unpunched_field_types(self.program.type_env) {
                    self.add_size_limits(&field_ty, &shapes[i], facts);
                }
            }
            Shape::Union(variants) => {
                let payload_tys = ty.field_types(self.program.type_env);
                for (payload_ty, variant) in payload_tys.iter().zip(variants) {
                    self.add_size_limits(payload_ty, &variant.payload, facts);
                }
            }
            Shape::Int(_) | Shape::Opaque => {}
        }
    }

    /// The shape of `var`, read where it is in scope.
    pub(super) fn shape_of(&self, var: &RcVar) -> Shape {
        match self.shapes.get(&var.name) {
            Some(shape) => shape.clone(),
            None => self.unknown_shape(var),
        }
    }

    /// The shape of `var` where nothing is known of how it was made.
    fn unknown_shape(&self, var: &RcVar) -> Shape {
        let shape_of_leaf = |path: &FieldPath, _, kind| {
            let origin = Origin::Variable(var.name.clone(), path.clone());
            match kind {
                LeafKind::Int => Shape::Int(Term::Value(origin)),
                LeafKind::Array => Shape::Array(origin),
            }
        };
        shape_of_type(&var.ty, &shape_of_leaf, self.program.type_env)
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
                        self.all_arms(scrutinee, arms, facts, &mut |walk, arm, _, facts| {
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
        self.add_global_sizes([x], facts);
        let result = self.shape_of(x);
        let Some(returned) = &mut self.returned else {
            return;
        };
        let mut shapes = returned.param_shapes.clone();
        shapes.push(result);
        let established = LeafFacts::established(returned.subjects, &shapes, facts);
        let so_far = returned.facts.take();
        returned.facts = Some(LeafFacts::in_common(so_far, established));
    }

    /// Add to `facts` how large the arrays are in the global values among `vars`.
    fn add_global_sizes<'v>(&self, vars: impl IntoIterator<Item = &'v RcVar>, facts: &mut Facts) {
        for var in vars {
            for (path, size) in self
                .program
                .global_sizes
                .get(&var.name)
                .into_iter()
                .flatten()
            {
                let origin = Origin::Variable(var.name.clone(), path.clone());
                facts.add_less_eq(&Term::Const(*size), &Term::SizeOf(origin));
            }
        }
    }

    /// Walk the continuation chain `node` heads, descending into the arms of each `match` on it, and
    /// return the shape of the variable it returns.
    fn follow_chain(&mut self, node: &RcExprNode, facts: &mut Facts) -> Shape {
        let mut node = node;
        loop {
            if let RcExpr::Ret(x) = node.expr.as_ref() {
                self.add_global_sizes([x], facts);
                return self.shape_of(x);
            }
            node = self
                .step(node, facts)
                .expect("every node but a `Ret` has a continuation");
        }
    }

    /// Bind the shape of every variable the head of `node` binds, adding to `facts` what holds past
    /// it, and return its continuation, or `None` where `node` is a `Ret`.
    pub(super) fn step<'n>(
        &mut self,
        node: &'n RcExprNode,
        facts: &mut Facts,
    ) -> Option<&'n RcExprNode> {
        match node.expr.as_ref() {
            RcExpr::Let(x, rhs, k) => {
                self.bind(x, rhs, facts);
                Some(k)
            }
            RcExpr::DestructureUnboxed(container, fields, k) => {
                self.add_global_sizes([container], facts);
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
                        Shape::Int(_) | Shape::Union(_) => {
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

    /// Bind `x` to the shape of `rhs`, adding to `facts` what holds once `rhs` is evaluated.
    fn bind(&mut self, x: &RcVar, rhs: &RcRhs, facts: &mut Facts) {
        let shape = match rhs {
            RcRhs::Var(y) => {
                self.add_global_sizes([y], facts);
                self.shape_of(y)
            }
            RcRhs::App(callee, args) => {
                self.add_global_sizes(args, facts);
                self.observe_call(callee, args, facts);
                self.bind_result(x, callee, args, facts)
            }
            RcRhs::Closure(..) => self.unknown_shape(x),
            RcRhs::Builtin(op, args) => {
                self.add_global_sizes(args, facts);
                self.bind_builtin(x, op.as_ref(), args, facts)
            }
            RcRhs::Match(scrutinee, arms) => self.follow_arms(scrutinee, arms, facts),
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
            shapes.push(result);
            known.add_to(&mut shapes, facts);
            return shapes.pop().unwrap();
        }
        result
    }

    /// Walk each arm of a `match` on `scrutinee`, under `facts` and what the arm's variant says.
    /// Returns what the shapes of the values the arms evaluate to have in common, which is the
    /// shape of the value of the `match` whichever arm is taken. An arm whose facts contradict each
    /// other gives no value, since no execution reaches its end. Where every arm is such, no
    /// execution goes past the `match` either, and a contradiction is added to `facts`.
    ///
    /// # Examples
    /// `a || b` is `match a { true => true, false => b }`. Its value is false only where `a` and
    /// `b` are both false, so what each says of being false holds there.
    fn follow_arms(&mut self, scrutinee: &RcVar, arms: &[MatchArm], facts: &mut Facts) -> Shape {
        let mut common: Option<Shape> = None;
        self.all_arms(scrutinee, arms, facts, &mut |walk, arm, held, facts| {
            let shape = walk.follow(&arm.body, facts);
            if facts.is_contradictory() {
                return true;
            }
            let shape = match held {
                Some(held) => shape.made_under(&held.facts),
                None => shape,
            };
            common = Some(match common.take() {
                Some(common) => common.in_common_with(shape, facts),
                None => shape,
            });
            true
        });
        common.unwrap_or_else(|| {
            facts.add_contradiction();
            Shape::Opaque
        })
    }

    /// Whether `visit` answers `true` for every arm of a `match` on `scrutinee`. The arms after the
    /// first `false` are not visited.
    ///
    /// `visit` is called with the arm and what is known of the scrutinee where the arm is taken
    /// (`variant_held_in_arm`), with the variable of the arm bound, and with `facts` extended by
    /// what that says. What an arm adds to `facts` is taken back.
    pub(super) fn all_arms(
        &mut self,
        scrutinee: &RcVar,
        arms: &[MatchArm],
        facts: &mut Facts,
        visit: &mut impl FnMut(&mut BodyWalk<'a>, &MatchArm, Option<&Variant>, &mut Facts) -> bool,
    ) -> bool {
        self.add_global_sizes([scrutinee], facts);
        let scrutinee_shape = self.shape_of(scrutinee);
        arms.iter().enumerate().all(|(i, arm)| {
            let mark = facts.mark();
            let held = self.enter_arm(&scrutinee_shape, arms, i, facts);
            let answer = visit(self, arm, held, facts);
            facts.retract_to(mark);
            answer
        })
    }

    /// Bind the variable of arm `i` of `arms`, the arms of a `match` on a value of shape
    /// `scrutinee_shape`, and add to `facts` what holds where the arm is taken. Returns what is known
    /// of the value there (`variant_held_in_arm`).
    pub(super) fn enter_arm<'s>(
        &mut self,
        scrutinee_shape: &'s Shape,
        arms: &[MatchArm],
        i: usize,
        facts: &mut Facts,
    ) -> Option<&'s Variant> {
        let held = variant_held_in_arm(scrutinee_shape, arms, i);
        if let Some(held) = held {
            held.suppose_held(facts);
        }
        self.bind_arm(scrutinee_shape, &arms[i]);
        held
    }

    /// Bind the variable `arm` binds, in a `match` on a value of shape `scrutinee_shape`. An arm of a
    /// variant binds the payload, and a catch-all arm binds the whole value.
    fn bind_arm(&mut self, scrutinee_shape: &Shape, arm: &MatchArm) {
        let Some(binder) = &arm.binder else {
            return;
        };
        let shape = match arm.tag {
            // Nothing is known of the payload of a boxed union.
            Some(tag) => scrutinee_shape.part(tag).cloned().unwrap_or(Shape::Opaque),
            None => scrutinee_shape.clone(),
        };
        let shape = shape.or(self.unknown_shape(binder));
        self.shapes.insert(binder.name.clone(), shape);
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
                let remaining = checks
                    .iter()
                    .map(|check| self.remaining_check(check, args, facts));
                let remaining = remaining.collect();
                self.checks.remaining.insert(x.name.clone(), remaining);
            }
            for check in &checks {
                let index = self.term_of(&args[check.index_arg]);
                let bound = self.bound_term(check, args);
                // Checking `i + 1` checks `i` as an index as well.
                if let Some(base) = facts.base_of_sum(&index) {
                    self.checked_indices.insert(base.clone());
                }
                // The check compares without sign, so against a negative bound it passes negative
                // indices.
                if facts.is_nonneg(&bound) {
                    facts.add_nonneg(&index);
                    facts.add_less(&index, &bound);
                }
                self.checked_indices.insert(index);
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
            facts.add_nonneg(&self.term_of(&args[0]));
            return self.shape_of(&args[0]);
        }
        if let Some(count) = count_of_elements_made(op, args) {
            let origin = Origin::Variable(x.name.clone(), vec![]);
            facts.add_equal(&Term::SizeOf(origin.clone()), &Term::Const(count));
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
        if let Some(make) = op.downcast_ref::<MakeUnionOp>() {
            return self.made_union(x, make.variant_index(), &args[0]);
        }
        if let Some(read) = op.downcast_ref::<UnionAsOp>() {
            // The read stops the program where the union holds another variant.
            return suppose_held_payload(&self.shape_of(&args[0]), read.variant_index(), facts);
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
                let (a, b) = (self.term_of(&args[0]), self.term_of(&args[1]));
                let mut variants = variants_of_bool(x, self.unknown_shape(x));
                for (tag, variant) in variants.iter_mut().enumerate() {
                    variant.facts = comparison.facts_where(tag == BOOL_TRUE_TAG, &a, &b);
                }
                return Shape::Union(variants);
            }
        }
        if op.is::<BoolNegOp>() {
            let mut variants = variants_of_bool(&args[0], self.shape_of(&args[0]));
            variants.reverse();
            return Shape::Union(variants);
        }
        if x.ty.is_i64() {
            return Shape::Int(self.bind_arithmetic(x, op, args, facts));
        }
        self.unknown_shape(x)
    }

    /// The shape of the union `x` made to hold the variant `variant_index` with the payload
    /// `payload`.
    fn made_union(&self, x: &RcVar, variant_index: usize, payload: &RcVar) -> Shape {
        let variants = match self.unknown_shape(x) {
            Shape::Union(variants) => variants,
            // The union is boxed.
            Shape::Opaque => return Shape::Opaque,
            _ => unreachable!("`{}` is not a union", x.name.to_string()),
        };
        let variants = variants.into_iter().enumerate().map(|(i, variant)| {
            if i == variant_index {
                Variant {
                    payload: self.shape_of(payload).or(variant.payload),
                    ..variant
                }
            } else {
                Variant {
                    is_never_held: true,
                    ..variant
                }
            }
        });
        Shape::Union(variants.collect())
    }

    /// The shape of the array `x` made by appending copies of a value to an array
    /// (`ArrayAppendValueCapacityUncheckedOp`), adding to `facts` what holds of its size.
    fn bind_append(&self, x: &RcVar, args: &[RcVar], facts: &mut Facts) -> Shape {
        let origin = Origin::Variable(x.name.clone(), vec![]);
        let made_size = Term::SizeOf(origin.clone());
        let shape = Shape::Array(origin);
        self.add_size_limits(&x.ty, &shape, facts);
        let given_size = Term::SizeOf(self.size_origin_of(&args[APPEND_VALUE_ARRAY_ARG]));
        let count = self.term_of(&args[APPEND_VALUE_COUNT_ARG]);
        if let Term::Const(count) = count {
            facts.add_sum(&given_size, count, &made_size);
        } else if facts.is_less_eq(&given_size, &Term::Const(0)) {
            facts.add_sum(&count, 0, &made_size);
        }
        shape
    }

    /// The term of the `I64` that `op` computes from `args` and binds to `x`, adding to `facts` what
    /// holds of it.
    fn bind_arithmetic(&self, x: &RcVar, op: &dyn Any, args: &[RcVar], facts: &mut Facts) -> Term {
        let result = Term::Value(Origin::Variable(x.name.clone(), vec![]));
        if op.is::<CastIntegralOp>() {
            // An unsigned integer narrower than an `I64` keeps its value.
            if let Some(max) = max_of_narrow_unsigned(&args[0].ty) {
                facts.add_nonneg(&result);
                facts.add_less_eq(&result, &Term::Const(max));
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
                    facts.add_sum(&base, offset, &result)
                }
                _ => {}
            }
        } else if op.is::<IntSubOp>() {
            match (a, b) {
                (Term::Const(a), Term::Const(b)) => return constant_or(a.checked_sub(b), result),
                (base, Term::Const(c)) if c != i64::MIN => facts.add_sum(&base, -c, &result),
                // The difference of two non-negative numbers is an `I64`.
                (a, b) if facts.is_nonneg(&a) && facts.is_nonneg(&b) => {
                    if facts.is_less_eq(&b, &a) {
                        facts.add_nonneg(&result);
                    }
                    facts.add_less_eq(&result, &a);
                }
                _ => {}
            }
        } else if op.is::<IntDivOp>() || op.is::<ShiftOp>() {
            let never_grows = match op.downcast_ref::<ShiftOp>() {
                Some(shift) => !shift.is_left(),
                None => matches!(b, Term::Const(divisor) if divisor >= 1),
            };
            if never_grows && facts.is_nonneg(&a) {
                facts.add_nonneg(&result);
                facts.add_less_eq(&result, &a);
            }
        } else if op.is::<IntRemOp>() {
            // The remainder has the sign of the dividend, and is nearer to 0 than the divisor is.
            if facts.is_nonneg(&a) && facts.is_less(&Term::Const(0), &b) {
                facts.add_nonneg(&result);
                facts.add_less_eq(&result, &a);
                facts.add_less(&result, &b);
            }
        } else if op
            .downcast_ref::<BitwiseOp>()
            .is_some_and(BitwiseOp::is_and)
        {
            // A non-negative number has a clear sign bit, and clearing more bits only makes it
            // smaller.
            for operand in [a, b] {
                if facts.is_nonneg(&operand) {
                    facts.add_nonneg(&result);
                    facts.add_less_eq(&result, &operand);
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
    fn remaining_check(&self, check: &RangeCheck, args: &[RcVar], facts: &Facts) -> RemainingCheck {
        let index = self.term_of(&args[check.index_arg]);
        let (base, offset) = facts.split_offset(&index);
        RemainingCheck {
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
    pub(super) fn is_out_of_range(
        &self,
        check: &RangeCheck,
        args: &[RcVar],
        facts: &Facts,
    ) -> bool {
        let index = self.term_of(&args[check.index_arg]);
        let bound = self.bound_term(check, args);
        // The check compares its operands as unsigned, where a negative bound is a large number
        // that an index can be below. So only a non-negative bound lets the check be shown to fail.
        facts.is_nonneg(&bound)
            && (facts.is_less(&index, &Term::Const(0)) || facts.is_less_eq(&bound, &index))
    }

    /// Record what a call of `callee` with `args` establishes about the callee's inputs, where the
    /// callee is a function whose calls the walk records.
    fn observe_call(&mut self, callee: &RcVar, args: &[RcVar], facts: &mut Facts) {
        let fref = FuncRef {
            name: callee.name.clone(),
        };
        let Some(inputs) = self.input_subjects.get(&fref) else {
            return;
        };
        // Code generation passes every parameter at a call, one argument each.
        assert_eq!(
            args.len(),
            inputs.param_count,
            "a call of `{}` passes {} arguments for its {} parameters",
            callee.name.to_string(),
            args.len(),
            inputs.param_count
        );
        let arg_shapes: Vec<Shape> = args.iter().map(|a| self.shape_of(a)).collect();
        let established = LeafFacts::established(&inputs.subjects, &arg_shapes, facts);
        meet_all(&mut self.observed_calls, [(fref, established)]);
    }
}

/// What `shape`, the shape of the `Bool` `x`, says of each of its two variants.
fn variants_of_bool(x: &RcVar, shape: Shape) -> Vec<Variant> {
    match shape {
        Shape::Union(variants) => variants,
        _ => unreachable!("`{}` is not a `Bool`", x.name.to_string()),
    }
}

/// The shape of the payload of the variant `variant_index` of a union of shape `union`, which is
/// known to hold that variant, adding to `facts` what holds where it does.
fn suppose_held_payload(union: &Shape, variant_index: usize, facts: &mut Facts) -> Shape {
    match union {
        Shape::Union(variants) => {
            let variant = &variants[variant_index];
            variant.suppose_held(facts);
            variant.payload.clone()
        }
        // The union is boxed.
        Shape::Opaque => Shape::Opaque,
        Shape::Int(_) | Shape::Array(_) | Shape::Struct(_) => {
            unreachable!(
                "the variant {} is read of a value that is not a union",
                variant_index
            )
        }
    }
}

/// Push to `sizes` the path to each array in a value of shape `shape` that `facts` show not to be
/// empty, with the largest size they show it to be no smaller than. The value is at `path` in the
/// one `sizes` is about. Arrays inside unions are left out.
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
        Shape::Int(_) | Shape::Union(_) | Shape::Opaque => {}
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
    let (min, max) = integral_ty_range(&ty.expect_toplevel_tycon().name.name);
    if min < BigInt::from(0) {
        return None;
    }
    i64::try_from(max).ok()
}

/// What is known of a value of shape `scrutinee_shape` where arm `i` of `arms`, the arms of a
/// `match` on it, is taken. `None` where nothing is known of the value, and where a catch-all arm
/// stands for several variants.
fn variant_held_in_arm<'s>(
    scrutinee_shape: &'s Shape,
    arms: &[MatchArm],
    i: usize,
) -> Option<&'s Variant> {
    let variants = match scrutinee_shape {
        Shape::Union(variants) => variants,
        // A boxed union, or a value the pass does not follow.
        Shape::Opaque => return None,
        Shape::Int(_) | Shape::Array(_) | Shape::Struct(_) => {
            assert!(
                arms[i].tag.is_none(),
                "an arm selects the variant {:?} of a value that is not a union",
                arms[i].tag
            );
            return None;
        }
    };
    let tag = match arms[i].tag {
        Some(tag) => tag,
        None => {
            let has_no_arm = |tag: &usize| arms.iter().all(|arm| arm.tag != Some(*tag));
            let mut without_arm = (0..variants.len()).filter(has_no_arm);
            let (Some(tag), None) = (without_arm.next(), without_arm.next()) else {
                return None;
            };
            tag
        }
    };
    Some(&variants[tag])
}
