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
//! The proof thus takes two things as an invariant: what the guard at the head of the loop
//! (`Guard`) says of the inputs where it goes on with the iteration, and that the relation in
//! question fails. It walks the whole body under them. Every path must end at a check that fails,
//! at a call of the loop with the invariant holding again, or at a point no execution reaches. The
//! proof fails where a path leaves the iteration another way, such as by breaking out of the loop.
//! The arms of the guard that leave the loop are such paths too, unless the invariant rules them
//! out.

use super::facts::{Fact, Facts, Origin, Term};
use super::leaf_facts::LeafFacts;
use super::shape::{int_term_at, size_origin_at, InputTerms, Shape};
use super::versioning::{Condition, Operand};
use super::walk::{variant_held_in_arm, BodyWalk};
use super::ProgramFacts;
use crate::misc::{grow_stack, Map};
use crate::rc_ir::ast::{
    continuation_of, for_each_node, is_ret_of, map_continuation, tail_match, RcExpr, RcExprNode,
    RcFunc, RcRhs,
};

/// The guard at the head of a loop: the `match` its body ends in, with nothing but computation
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
pub(super) fn guard_of_loop_stopping_unless(
    conditions: &[Condition],
    func: &RcFunc,
    known: &LeafFacts,
    program: ProgramFacts,
) -> Option<Guard> {
    let (guard, going_on_facts) = guard_of_loop(func, known, program)?;
    // `never_returns` reads the arguments of each call itself, so the walk records no call.
    let no_calls_recorded = Map::default();
    for condition in conditions {
        let mut invariant = going_on_facts.clone();
        invariant.extend(failure_of(condition, known));
        let mut walk = BodyWalk::new(program, &no_calls_recorded);
        let mut facts = walk.enter(func, Some(known));
        invariant.iter().for_each(|fact| facts.add(fact));
        if !never_returns(&mut walk, &func.body, func, &invariant, &mut facts) {
            return None;
        }
    }
    Some(guard)
}

/// The guard of the loop `func`, and what it says of the inputs of `func` where it goes on with the
/// iteration.
///
/// # Arguments
/// * `known` — facts that hold of the inputs of `func` at every call of it.
fn guard_of_loop(
    func: &RcFunc,
    known: &LeafFacts,
    program: ProgramFacts,
) -> Option<(Guard, Vec<Fact>)> {
    // The walk ends at the guard, before any call.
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
            _ if binds_computed_value(node) => node = walk.step(node, &mut facts)?,
            _ => return None,
        }
    };
    let mut arms_with_call = (0..arms.len()).filter(|i| has_call(&arms[*i].body));
    let (Some(going_on_arm), None) = (arms_with_call.next(), arms_with_call.next()) else {
        return None;
    };
    // What the guard says of a value local to the body says nothing of the inputs of the next call.
    let scrutinee_shape = walk.shape_of(scrutinee);
    let going_on = variant_held_in_arm(&scrutinee_shape, arms, going_on_arm)?;
    let going_on_facts = going_on.facts.iter().filter(|fact| is_of_inputs(fact));
    Some((Guard { going_on_arm }, going_on_facts.cloned().collect()))
}

/// Whether `fact` is about nothing but constants and the inputs of a function.
fn is_of_inputs(fact: &Fact) -> bool {
    let is_of_input = |term: &Term| match term {
        Term::Const(_) => true,
        Term::SizeOf(origin) | Term::Value(origin) => matches!(origin, Origin::Input(_)),
    };
    fact.terms().into_iter().all(is_of_input)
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
fn binds_computed_value(node: &RcExprNode) -> bool {
    match node.expr.as_ref() {
        RcExpr::DestructureUnboxed(..) | RcExpr::Let(_, RcRhs::Var(_), _) => true,
        RcExpr::Let(_, RcRhs::Builtin(op, _), _) => op.only_computes(),
        // A `match`, such as `a || b`, only computes a value where each of its arms does.
        RcExpr::Let(_, RcRhs::Match(_, arms), _) => {
            arms.iter().all(|arm| only_computes_value(&arm.body))
        }
        _ => false,
    }
}

/// Whether evaluating `node` only computes a value, so that evaluating it a second time does not
/// change what the program does.
fn only_computes_value(node: &RcExprNode) -> bool {
    grow_stack(|| {
        let mut node = node;
        while binds_computed_value(node) {
            node = continuation_of(node);
        }
        matches!(node.expr.as_ref(), RcExpr::Ret(_))
    })
}

/// The facts, over the terms of the inputs of a function, that hold where `condition` does not.
///
/// # Arguments
/// * `known` — facts that hold of the inputs, which decide the term of each.
fn failure_of(condition: &Condition, known: &LeafFacts) -> Vec<Fact> {
    let terms = InputTerms::under(known);
    let term = |operand: Operand| match operand {
        Operand::Zero => Term::Const(0),
        Operand::Int(int) => terms.of_int(int),
        Operand::SizeOf(array) => terms.of_size(array),
    };
    let (lhs, comparison, rhs) = condition.comparison();
    comparison.facts_where(false, &term(lhs), &term(rhs))
}

/// Whether evaluating `node` under `facts` never reaches its `Ret`, taking as given that a call of
/// `func` never returns where every fact of `invariant` holds of its inputs.
///
/// # Arguments
/// * `node` — a part of the body of the loop `func`.
/// * `invariant` — facts about constants and terms of the inputs of `func`.
fn never_returns(
    walk: &mut BodyWalk,
    node: &RcExprNode,
    func: &RcFunc,
    invariant: &[Fact],
    facts: &mut Facts,
) -> bool {
    grow_stack(|| {
        let mut node = node;
        loop {
            if facts.is_contradictory() {
                return true;
            }
            match node.expr.as_ref() {
                RcExpr::Let(_, RcRhs::App(callee, args), _) if callee.name == func.name.name => {
                    let inputs: Vec<Shape> = args.iter().map(|a| walk.shape_of(a)).collect();
                    if invariant.iter().all(|fact| holds_of(fact, &inputs, facts)) {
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
                RcExpr::Let(_, RcRhs::Match(scrutinee, arms), _) => {
                    let every_arm_never_returns =
                        walk.all_arms(scrutinee, arms, facts, &mut |walk, arm, _, facts| {
                            never_returns(walk, &arm.body, func, invariant, facts)
                        });
                    if every_arm_never_returns {
                        return true;
                    }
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

/// Whether `facts` prove `fact` of a call whose arguments have the shapes `inputs`.
///
/// # Arguments
/// * `fact` — a fact about constants and terms of the inputs of the function called.
fn holds_of(fact: &Fact, inputs: &[Shape], facts: &Facts) -> bool {
    fact.map_terms(|term| substitute_inputs(term, inputs))
        .is_some_and(|fact| facts.proves(&fact))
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
        Term::SizeOf(Origin::Variable(..)) | Term::Value(Origin::Variable(..)) => None,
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
            RcExpr::Let(x, RcRhs::Match(scrutinee, arms), k) if is_ret_of(k, &x.name) => {
                let mut arms = arms.clone();
                arms[self.going_on_arm] = arms[self.going_on_arm].with_body(instead);
                tail_match(x.clone(), scrutinee, arms, &body.source)
            }
            RcExpr::Ret(_) => unreachable!("the guard of a loop comes before its `Ret`"),
            _ => map_continuation(body, |k| self.replace_going_on_arm(k, instead)),
        })
    }
}
