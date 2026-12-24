//! Proving that a loop whose inputs fail a relation stops the program: that once such a loop goes
//! into its first iteration, it never returns.
//!
//! The case it serves is a loop counting up to a bound it reads an array under:
//!
//! ```text
//! f(k, n, row) = if k < n { let x = row.@(k); f(k + 1, n, row) } else { .. }
//! ```
//!
//! Entered with `k < n` and `row.@size < n`, an iteration of `f` either fails the check of `k`, or
//! passes it. Where it passes, `k + 1 <= row.@size < n`, so the next iteration is entered with the
//! same two relations. No iteration entered with them returns, so the loop runs until a check stops
//! the program.
//!
//! The proof thus takes two things as an invariant: that the guard at the head of the loop
//! (`Guard`) goes on with the iteration, and that the relation in question fails. It walks one
//! iteration under them. Every path must end at a check that fails, or at a call of the loop with
//! the invariant holding again. The proof fails where a path leaves the iteration another way, such
//! as by breaking out of the loop.

use super::facts::{Facts, Origin, Outcome, Term};
use super::versioning::{Condition, Operand};
use super::{
    bool_arm_value, int_term_at, size_origin_at, BodyWalk, InputTerms, LeafFacts, ProgramFacts,
    Shape,
};
use crate::fixstd::builtin::{
    ArrayGetSizeOp, BoolNegOp, IntAddOp, IntEqOp, IntLessThanOp, IntLessThanOrEqOp, IntLitOp,
    IntSubOp, MakeStructOp,
};
use crate::misc::{grow_stack, Map};
use crate::rc_ir::ast::{
    for_each_node, is_ret_of, map_continuation, tail_match, MatchArm, RcExpr, RcExprNode, RcFunc,
    RcRhs,
};

/// The guard at the head of a loop: the first `match` of its body, with nothing but computation
/// before it. One arm goes on with the iteration, and every other arm leaves the loop.
pub(super) struct Guard {
    /// The position of the arm that goes on with the iteration.
    going_on_arm: usize,
}

/// Proves that a call of the loop `func` whose inputs fail any one of `conditions` never returns
/// once the guard goes on, and returns the guard. `None` where the proof fails.
///
/// # Arguments
/// * `known` — facts that hold of the inputs of `func` at every call of it.
/// * `program` — what is known of the program `func` is in.
pub(super) fn guard_of_loop_stopping_unless(
    conditions: &[Condition],
    func: &RcFunc,
    known: &LeafFacts,
    program: ProgramFacts,
) -> Option<Guard> {
    // `never_returns` reads the arguments of each call itself, so the walk records no call.
    let no_calls_recorded = Map::default();
    let mut walk = BodyWalk::new(program, &no_calls_recorded);
    let mut facts = walk.enter(func, Some(known));

    let mut node = &func.body;
    let (scrutinee, arms) = loop {
        match node.expr.as_ref() {
            // The function returns what the arm taken evaluates to, so an arm can be replaced by
            // another expression of the type of its result (`Guard::replace_going_on_arm`).
            RcExpr::Let(x, RcRhs::Match(scrutinee, arms), k) if is_ret_of(k, &x.name) => {
                break (scrutinee, arms)
            }
            _ if only_computes(node) => node = walk.step(node, &mut facts)?,
            _ => return None,
        }
    };
    let mut arms_with_call = (0..arms.len()).filter(|i| has_call(&arms[*i].body));
    let (Some(going_on_arm), None) = (arms_with_call.next(), arms_with_call.next()) else {
        return None;
    };
    let Shape::Comparison(outcome) = walk.shape_of(scrutinee) else {
        return None;
    };
    let going_on_outcome = outcome.negated_unless(bool_arm_value(arms, going_on_arm)?);

    walk.bind_payload(&arms[going_on_arm]);
    for condition in conditions {
        let invariant = [going_on_outcome.clone(), failure_of(condition, known)];
        let mark = facts.mark();
        for outcome in &invariant {
            facts.assume(outcome);
        }
        let stops = never_returns(
            &mut walk,
            &arms[going_on_arm].body,
            func,
            &invariant,
            &mut facts,
        );
        facts.retract_to(mark);
        if !stops {
            return None;
        }
    }
    Some(Guard { going_on_arm })
}

/// Whether `node` makes a call.
fn has_call(node: &RcExprNode) -> bool {
    let mut found = false;
    for_each_node(node, &mut |node| {
        found |= matches!(node.expr.as_ref(), RcExpr::Let(_, RcRhs::App(..), _));
    });
    found
}

/// Whether the head of `node` is a binding that only computes a value, so that evaluating it a
/// second time does not change what the program does.
fn only_computes(node: &RcExprNode) -> bool {
    match node.expr.as_ref() {
        RcExpr::DestructureUnboxed(..) | RcExpr::Let(_, RcRhs::Var(_), _) => true,
        RcExpr::Let(_, RcRhs::Builtin(op, _), _) => {
            let op = op.as_any();
            op.is::<IntLitOp>()
                || op.is::<IntAddOp>()
                || op.is::<IntSubOp>()
                || op.is::<IntEqOp>()
                || op.is::<IntLessThanOp>()
                || op.is::<IntLessThanOrEqOp>()
                || op.is::<BoolNegOp>()
                || op.is::<ArrayGetSizeOp>()
                || op.is::<MakeStructOp>()
        }
        _ => false,
    }
}

/// The outcome, over the terms of the inputs of a function, that `condition` does not hold.
///
/// # Arguments
/// * `known` — facts that hold of the inputs, which decide the term of each.
fn failure_of(condition: &Condition, known: &LeafFacts) -> Outcome {
    let terms = InputTerms::under(known);
    let term = |operand: Operand| match operand {
        Operand::Zero => Term::Const(0),
        Operand::Int(int) => terms.of_int(int),
        Operand::SizeOf(array) => terms.of_size(array),
    };
    let (lhs, comparison, rhs) = condition.comparison();
    Outcome {
        lhs: term(lhs),
        comparison,
        rhs: term(rhs),
        gives: false,
    }
}

/// Whether evaluating `node` under `facts` never reaches its `Ret`, taking as given that a call of
/// `func` never returns where every outcome of `invariant` holds of its inputs.
///
/// # Arguments
/// * `node` — a part of the body of the loop `func`.
/// * `invariant` — outcomes of comparing constants and terms of the inputs of `func`.
fn never_returns(
    walk: &mut BodyWalk,
    node: &RcExprNode,
    func: &RcFunc,
    invariant: &[Outcome],
    facts: &mut Facts,
) -> bool {
    grow_stack(|| {
        let mut node = node;
        loop {
            match node.expr.as_ref() {
                RcExpr::Let(_, RcRhs::App(callee, args), _) if callee.name == func.name.name => {
                    let inputs: Vec<Shape> = args.iter().map(|a| walk.shape_of(a)).collect();
                    if invariant.iter().all(|o| holds_of(o, &inputs, facts)) {
                        return true;
                    }
                }
                RcExpr::Let(_, RcRhs::Builtin(op, args), _) => {
                    if op
                        .range_checks()
                        .iter()
                        .any(|check| walk.is_out_of_range(check, args, facts))
                    {
                        return true;
                    }
                }
                RcExpr::Let(x, RcRhs::Match(scrutinee, arms), k) => {
                    let every_arm_never_returns = walk.all_arms(
                        scrutinee,
                        arms,
                        facts,
                        &mut |walk: &mut BodyWalk, arm: &MatchArm, facts: &mut Facts| {
                            never_returns(walk, &arm.body, func, invariant, facts)
                        },
                    );
                    if every_arm_never_returns {
                        return true;
                    }
                    walk.bind_unknown(x);
                    node = k;
                    continue;
                }
                _ => {}
            }
            match walk.step(node, facts) {
                Some(next) => node = next,
                None => return false,
            }
        }
    })
}

/// Whether `facts` prove `outcome` for a call whose arguments have the shapes `inputs`.
///
/// # Arguments
/// * `outcome` — an outcome of comparing constants and terms of the inputs of the function called.
fn holds_of(outcome: &Outcome, inputs: &[Shape], facts: &Facts) -> bool {
    let lhs = substitute_inputs(&outcome.lhs, inputs);
    let rhs = substitute_inputs(&outcome.rhs, inputs);
    let (Some(lhs), Some(rhs)) = (lhs, rhs) else {
        return false;
    };
    facts.proves(&Outcome {
        lhs,
        rhs,
        ..outcome.clone()
    })
}

/// `term`, a constant or a term of the inputs of a function, rewritten for a call whose arguments
/// have the shapes `inputs`. `None` where the shapes do not say, or where `term` is of a value
/// local to a body.
///
/// # Examples
/// Where the first argument is the `I64` of the term `t`, the term of the first input becomes `t`.
fn substitute_inputs(term: &Term, inputs: &[Shape]) -> Option<Term> {
    match term {
        Term::Const(_) => Some(term.clone()),
        Term::SizeOf(Origin::Input(leaf)) => size_origin_at(inputs, leaf).map(Term::SizeOf),
        Term::Value(Origin::Input(leaf)) => int_term_at(inputs, leaf),
        Term::SizeOf(Origin::Bound(..)) | Term::Value(Origin::Bound(..)) => None,
    }
}

impl Guard {
    /// `body` with the arm that goes on with the iteration replaced by `instead`. The result does
    /// what the loop does where the guard leaves the loop, and evaluates `instead` where it goes
    /// on.
    ///
    /// # Arguments
    /// * `body` — the body of the loop this is the guard of.
    /// * `instead` — an expression of the type the loop returns.
    pub(super) fn replace_going_on_arm(
        &self,
        body: &RcExprNode,
        instead: RcExprNode,
    ) -> RcExprNode {
        grow_stack(|| match body.expr.as_ref() {
            RcExpr::Let(x, RcRhs::Match(scrutinee, arms), _) => {
                let mut arms = arms.clone();
                arms[self.going_on_arm] = arms[self.going_on_arm].with_body(instead);
                tail_match(x.clone(), scrutinee, arms, &body.source)
            }
            RcExpr::Ret(_) => unreachable!("the guard of a loop comes before its `Ret`"),
            _ => map_continuation(body, |k| self.replace_going_on_arm(k, instead)),
        })
    }
}
