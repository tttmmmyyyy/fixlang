//! What the pass knows of `I64` values at a point of a body: the terms the values are named by, and
//! the facts stated about the terms.

use super::Leaf;
use crate::ast::name::FullName;
use crate::misc::{Map, Set};

/// Where a value comes from: a leaf of the inputs of the function it is read in, or the local
/// variable that binds it.
#[derive(Clone, PartialEq, Eq, Hash)]
pub(super) enum Origin {
    /// A leaf of the inputs of the function the value is read in.
    Input(Leaf),
    /// The local variable that binds the value.
    Local(FullName),
}

/// An `I64` value, as facts are stated about it. Two values with equal terms are equal.
#[derive(Clone, PartialEq, Eq, Hash)]
pub(super) enum Term {
    /// A literal.
    Const(i64),
    /// The size of the arrays from this origin, which all have one size (see `Shape::Array`).
    SizeOf(Origin),
    /// The value from this origin, known only through the facts stated about it.
    Value(Origin),
}

/// A comparison of two `I64`s.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Comparison {
    /// `a < b`.
    Less,
    /// `a <= b`.
    LessEq,
    /// `a == b`.
    Equal,
}

/// An outcome of comparing two `I64`s, such as `a < b` being false.
#[derive(Clone, PartialEq, Eq)]
pub(super) struct Outcome {
    /// The left operand of the comparison.
    pub(super) lhs: Term,
    /// How the operands are compared.
    pub(super) comparison: Comparison,
    /// The right operand of the comparison.
    pub(super) rhs: Term,
    /// The `Bool` the comparison gives.
    pub(super) gives: bool,
}

impl Outcome {
    /// This outcome where `holds` is true, and the opposite one where it is false.
    pub(super) fn negated_unless(&self, holds: bool) -> Outcome {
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
pub(super) struct Facts {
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
    pub(super) fn mark(&self) -> usize {
        self.log.len()
    }

    /// Take back every fact added since `mark`.
    pub(super) fn retract_to(&mut self, mark: usize) {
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
    pub(super) fn add_nonneg(&mut self, t: Term) {
        if !self.is_nonneg(&t) {
            self.nonneg.insert(t.clone());
            self.log.push(Fact::NonNeg(t));
        }
    }

    /// Add that `a < b`.
    pub(super) fn add_less(&mut self, a: Term, b: Term) {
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
    pub(super) fn add_successor(&mut self, counter: Term, succ: Term) {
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
    pub(super) fn add_less_eq(&mut self, a: Term, b: Term) {
        if matches!(a, Term::Const(c) if c >= 0) {
            self.add_nonneg(b.clone());
        }
        self.less_eq.entry(a.clone()).or_default().push(b);
        self.log.push(Fact::LessEq(a));
    }

    /// Whether `t` is known to be non-negative, by its form or by the facts.
    pub(super) fn is_nonneg(&self, t: &Term) -> bool {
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
    pub(super) fn is_less(&self, a: &Term, b: &Term) -> bool {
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
    pub(super) fn is_less_eq(&self, a: &Term, b: &Term) -> bool {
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
    pub(super) fn assume(&mut self, outcome: &Outcome) {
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
    pub(super) fn proves(&self, outcome: &Outcome) -> bool {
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
