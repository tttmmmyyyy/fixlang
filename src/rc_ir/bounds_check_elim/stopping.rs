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
//! The relations are thus taken as an invariant: the guard at the head of the loop going on
//! (`Guard`), and the failure of the relation in question. The proof is a walk of one iteration
//! under them, which has every path end at a check that fails, or at a call of the loop with the
//! invariant holding again. A path that leaves the iteration another way, such as by breaking out
//! of the loop, defeats it.

use super::versioning::Condition;
use super::{
    bool_arm_outcome, input_term, shape_at, Comparison, Facts, InputFacts, Origin, Round, Shape,
    Term,
};
use crate::ast::type_env::TypeEnv;
use crate::fixstd::builtin::{
    ArrayGetSizeOp, BoolNegOp, IntAddOp, IntEqOp, IntLessThanOp, IntLessThanOrEqOp, IntLitOp,
    MakeStructOp,
};
use crate::misc::{grow_stack, Map};
use crate::rc_ir::ast::{for_each_node, MatchArm, RcExpr, RcExprNode, RcFunc, RcRhs};

/// The guard at the head of a loop: the `match` its body comes to first, past bindings that only
/// compute, which goes on with the iteration in one arm and leaves the loop in every other.
pub(super) struct Guard {
    /// The position of the arm that goes on with the iteration.
    going_on: usize,
}

/// The outcome of comparing two `I64`s, `lhs` with `rhs`, each a constant or read from the inputs
/// of a loop.
struct InputRelation {
    lhs: Term,
    comparison: Comparison,
    rhs: Term,
    outcome: bool,
}

/// The guard of the loop `func`, where a call of `func` whose inputs fail any one of `conditions`
/// never returns once the guard goes on. `None` where that is not proven.
///
/// `known` holds of the inputs of `func` at every call of it.
pub(super) fn guard_of_loop_stopping_unless(
    conditions: &[Condition],
    func: &RcFunc,
    known: &InputFacts,
    type_env: &TypeEnv,
) -> Option<Guard> {
    // The proof reads what a call passes on by itself, so the round is to record no call.
    let no_calls_recorded = Map::default();
    let mut round = Round::new(type_env, &no_calls_recorded);
    let mut facts = round.enter(func, Some(known));

    let mut node = &func.body;
    let (scrutinee, arms) = loop {
        match node.expr.as_ref() {
            // The function returns what the arm taken evaluates to, so an arm can be replaced by
            // another expression of the type of its result (`Guard::leaving_or`).
            RcExpr::Let(x, RcRhs::Match(scrutinee, arms), k)
                if matches!(k.expr.as_ref(), RcExpr::Ret(y) if y.name == x.name) =>
            {
                break (scrutinee, arms)
            }
            _ if only_computes(node) => node = round.step(node, &mut facts)?,
            _ => return None,
        }
    };
    let mut arms_with_call = (0..arms.len()).filter(|i| has_call(&arms[*i].body));
    let (Some(going_on), None) = (arms_with_call.next(), arms_with_call.next()) else {
        return None;
    };
    let Shape::Comparison {
        lhs,
        comparison,
        rhs,
        true_when,
    } = round.shape_of(scrutinee)
    else {
        return None;
    };
    let goes_on = InputRelation {
        lhs,
        comparison,
        rhs,
        outcome: bool_arm_outcome(arms, going_on)? == true_when,
    };

    let mut invariant = vec![goes_on];
    for condition in conditions {
        invariant.push(failure_of(condition, known));
        let mark = facts.mark();
        for relation in &invariant {
            facts.assume(
                &relation.lhs,
                relation.comparison,
                &relation.rhs,
                relation.outcome,
            );
        }
        let stops = arm_never_returns(&mut round, &arms[going_on], func, &invariant, &mut facts);
        facts.retract_to(mark);
        if !stops {
            return None;
        }
        invariant.pop();
    }
    Some(Guard { going_on })
}

/// Whether `node` makes a call.
fn has_call(node: &RcExprNode) -> bool {
    let mut found = false;
    for_each_node(node, &mut |node| {
        found |= matches!(node.expr.as_ref(), RcExpr::Let(_, RcRhs::App(..), _));
    });
    found
}

/// Whether the binding `node` heads with does nothing but compute the value it binds, so that the
/// program does the same where it is evaluated once more.
fn only_computes(node: &RcExprNode) -> bool {
    match node.expr.as_ref() {
        RcExpr::DestructureUnboxed(..) | RcExpr::Let(_, RcRhs::Var(_), _) => true,
        RcExpr::Let(_, RcRhs::Builtin(op, _), _) => {
            let op = op.as_any();
            op.is::<IntLitOp>()
                || op.is::<IntAddOp>()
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

/// The relation that holds of the inputs where `condition` does not, for a function whose inputs
/// `known` holds of.
fn failure_of(condition: &Condition, known: &InputFacts) -> InputRelation {
    let (lhs, comparison, rhs) = match condition {
        Condition::NonNeg(int) => (
            Term::Const(0),
            Comparison::LessEq,
            input_term(int, known),
        ),
        Condition::Below(int, array) => (
            input_term(int, known),
            Comparison::Less,
            Term::SizeOf(Origin::Input(array.clone())),
        ),
        Condition::AtMost(int, array) => (
            input_term(int, known),
            Comparison::LessEq,
            Term::SizeOf(Origin::Input(array.clone())),
        ),
    };
    InputRelation {
        lhs,
        comparison,
        rhs,
        outcome: false,
    }
}

/// `never_returns` for the body of `arm`.
fn arm_never_returns(
    round: &mut Round,
    arm: &MatchArm,
    func: &RcFunc,
    invariant: &[InputRelation],
    facts: &mut Facts,
) -> bool {
    round.bind_payload(arm);
    never_returns(round, &arm.body, func, invariant, facts)
}

/// Whether evaluating `node`, a part of the body of the loop `func`, under `facts` never comes to
/// its `Ret`, given that no call of `func` whose inputs bear every relation of `invariant` returns.
fn never_returns(
    round: &mut Round,
    node: &RcExprNode,
    func: &RcFunc,
    invariant: &[InputRelation],
    facts: &mut Facts,
) -> bool {
    grow_stack(|| {
        let mut node = node;
        loop {
            match node.expr.as_ref() {
                RcExpr::Let(_, RcRhs::App(callee, args), _) if callee.name == func.name.name => {
                    let inputs: Vec<Shape> = args.iter().map(|a| round.shape_of(a)).collect();
                    if invariant.iter().all(|r| r.holds_of(&inputs, facts)) {
                        return true;
                    }
                }
                RcExpr::Let(_, RcRhs::Builtin(op, args), _) => {
                    if op
                        .range_checks()
                        .iter()
                        .any(|check| round.is_out_of_range(check, args, facts))
                    {
                        return true;
                    }
                }
                RcExpr::Let(x, RcRhs::Match(scrutinee, arms), k) => {
                    let every_arm_never_returns = round.each_arm(
                        scrutinee,
                        arms,
                        facts,
                        &mut |round: &mut Round, arm: &MatchArm, facts: &mut Facts| {
                            never_returns(round, &arm.body, func, invariant, facts)
                        },
                    );
                    if every_arm_never_returns {
                        return true;
                    }
                    round.bind_unknown(x);
                    node = k;
                    continue;
                }
                _ => {}
            }
            match round.step(node, facts) {
                Some(next) => node = next,
                None => return false,
            }
        }
    })
}

impl InputRelation {
    /// Whether `facts` prove that this relation holds of the inputs whose shapes are `inputs`.
    fn holds_of(&self, inputs: &[Shape], facts: &Facts) -> bool {
        let lhs = term_among(&self.lhs, inputs);
        let rhs = term_among(&self.rhs, inputs);
        match (lhs, rhs) {
            (Some(lhs), Some(rhs)) => facts.proves(&lhs, self.comparison, &rhs, self.outcome),
            _ => false,
        }
    }
}

/// The term that `term`, a constant or a term of the inputs of a function, stands for where the
/// inputs have the shapes `inputs`. `None` where the shapes do not say, or where `term` is of
/// another value.
fn term_among(term: &Term, inputs: &[Shape]) -> Option<Term> {
    match term {
        Term::Const(_) => Some(term.clone()),
        Term::SizeOf(Origin::Input(leaf)) => match shape_at(inputs, leaf)? {
            Shape::Array(origin) => Some(Term::SizeOf(origin.clone())),
            _ => None,
        },
        Term::Value(Origin::Input(leaf)) => match shape_at(inputs, leaf)? {
            Shape::Int(term) => Some(term.clone()),
            _ => None,
        },
        Term::SizeOf(Origin::Local(_)) | Term::Value(Origin::Local(_)) => None,
    }
}

impl Guard {
    /// `body`, the body of the loop this is the guard of, with `instead` in place of what the guard
    /// goes on with: it leaves the loop where the loop leaves it at once, and is `instead`, an
    /// expression of the type the loop returns, elsewhere.
    pub(super) fn leaving_or(&self, body: &RcExprNode, instead: RcExprNode) -> RcExprNode {
        grow_stack(|| {
            let expr = match body.expr.as_ref() {
                RcExpr::Let(x, RcRhs::Match(scrutinee, arms), k) => {
                    let mut arms = arms.clone();
                    arms[self.going_on].body = instead;
                    RcExpr::Let(x.clone(), RcRhs::Match(scrutinee.clone(), arms), k.clone())
                }
                RcExpr::Let(x, rhs, k) => {
                    RcExpr::Let(x.clone(), rhs.clone(), self.leaving_or(k, instead))
                }
                RcExpr::DestructureUnboxed(container, fields, k) => RcExpr::DestructureUnboxed(
                    container.clone(),
                    fields.clone(),
                    self.leaving_or(k, instead),
                ),
                RcExpr::Retain(..) | RcExpr::Release(..) | RcExpr::Eval(..) | RcExpr::Ret(_) => {
                    unreachable!("the guard of a loop comes after bindings alone")
                }
            };
            RcExprNode::new(expr, body.source.clone())
        })
    }
}
