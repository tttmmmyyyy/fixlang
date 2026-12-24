//! What the pass knows of `I64` values at a point of a body: the terms the values are named by, and
//! the facts stated about the terms.

use super::Leaf;
use crate::ast::name::FullName;
use crate::misc::Map;
use crate::rc_ir::ast::FieldPath;

/// Where a value comes from: a leaf of the inputs of the function it is read in, or a leaf of the
/// variable that binds it, which is a local variable or a global value.
#[derive(Clone, PartialEq, Eq, Hash)]
pub(super) enum Origin {
    /// A leaf of the inputs of the function the value is read in.
    Input(Leaf),
    /// The variable that binds the value, or a struct holding it, and the path to the value through
    /// unboxed structs.
    Bound(FullName, FieldPath),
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

/// The number 0, which the terms that are constants are measured from.
const ZERO: Term = Term::Const(0);

/// How many facts a proof may chain. A chain of facts that contradict each other, as those of code
/// no execution reaches may, can go round a cycle for ever with a smaller bound each time. The value
/// is well above the length of the chains the standard library and the benchmark programs need,
/// which is about three.
const MAX_CHAIN: usize = 8;

/// The sum of a term and a constant, as the machine computes it.
struct Sum {
    /// The term added to.
    base: Term,
    /// The constant added to it.
    offset: i64,
    /// The value computed, which is `base + offset`, wrapping around where that is no `I64`.
    value: Term,
    /// Whether `value` is known to be `base + offset` without wrapping around, and the facts say so.
    is_exact: bool,
}

/// A change `Facts` recorded, for `Facts::retract_to` to take back.
enum Change {
    /// A fact was added with the term on its left.
    AtMost(Term),
    /// A sum was added.
    Sum,
    /// The sum at this position was found to be exact.
    ExactSum(usize),
    /// The facts were found to contradict each other.
    Contradiction,
}

/// The facts known at a point of a body, about the terms of the values in scope there. A walk adds
/// facts on its way down a body, and takes back what an arm of a `match` added when it leaves the
/// arm (`mark`, `retract_to`).
///
/// Every fact has the form `a <= b + c`, where `c` is a constant: `a < b` is `a <= b - 1`, and `a`
/// is non-negative where `0 <= a`. Facts are over the integers, so they chain by adding their
/// constants, and a comparison is proven by a chain of facts from one side to the other.
///
/// Facts that contradict each other hold only where no execution reaches, and every comparison
/// follows from them. The fixpoint relies on that: it starts from candidates that may contradict
/// each other, and a true candidate must survive the walks made under the false ones.
#[derive(Default)]
pub(super) struct Facts {
    /// For each term `a`, the pairs `(b, c)` such that `a <= b + c`. The only constant among the
    /// terms is `ZERO`.
    at_most: Map<Term, Vec<(Term, i128)>>,
    /// The sums computed so far.
    sums: Vec<Sum>,
    /// Whether the facts were found to contradict each other.
    is_contradictory: bool,
    /// The changes in the order they were made.
    log: Vec<Change>,
}

/// `t` as a term that is no constant but `ZERO`, and what to add to it.
fn split_constant(t: &Term) -> (&Term, i128) {
    match t {
        Term::Const(c) => (&ZERO, *c as i128),
        _ => (t, 0),
    }
}

impl Facts {
    /// The point `retract_to` takes the facts back to.
    pub(super) fn mark(&self) -> usize {
        self.log.len()
    }

    /// Take back every change made since `mark`.
    pub(super) fn retract_to(&mut self, mark: usize) {
        while self.log.len() > mark {
            match self.log.pop().unwrap() {
                // Changes are taken back in the reverse of the order they were made, so the fact is
                // the last one in the list it was added to.
                Change::AtMost(a) => {
                    self.at_most.get_mut(&a).unwrap().pop();
                }
                Change::Sum => {
                    self.sums.pop();
                }
                Change::ExactSum(i) => self.sums[i].is_exact = false,
                Change::Contradiction => self.is_contradictory = false,
            }
        }
    }

    /// Add that `t` is non-negative.
    pub(super) fn add_nonneg(&mut self, t: Term) {
        self.add_at_most(&ZERO, &t, 0);
    }

    /// Add that `a < b`.
    pub(super) fn add_less(&mut self, a: Term, b: Term) {
        self.add_at_most(&a, &b, -1);
    }

    /// Add that `a <= b`.
    pub(super) fn add_less_eq(&mut self, a: Term, b: Term) {
        self.add_at_most(&a, &b, 0);
    }

    /// Add that `a <= b + c`.
    pub(super) fn add_at_most(&mut self, a: &Term, b: &Term, c: i64) {
        self.record(a, b, c as i128);
        self.find_exact_sums();
    }

    /// Add that `value` is `base + offset`, wrapping around where that is no `I64`.
    pub(super) fn add_sum(&mut self, base: Term, offset: i64, value: Term) {
        self.sums.push(Sum {
            base,
            offset,
            value,
            is_exact: false,
        });
        self.log.push(Change::Sum);
        self.find_exact_sums();
    }

    /// The term `t` was computed from by adding a constant, where it was.
    pub(super) fn base_of_sum(&self, t: &Term) -> Option<&Term> {
        let sum = self.sums.iter().find(|sum| sum.value == *t)?;
        Some(&sum.base)
    }

    /// Record `a <= b + c`, unless a fact between the same terms says as much.
    fn record(&mut self, a: &Term, b: &Term, c: i128) {
        let ((a, a_const), (b, b_const)) = (split_constant(a), split_constant(b));
        let c = c + b_const - a_const;
        // A chain from `b` back to `a` that adds up to less than 0 with this fact says that `a` is
        // less than itself.
        let goes_round_below_zero = self
            .upper_bounds(b)
            .least_distance(a)
            .is_some_and(|d| c + d < 0);
        if goes_round_below_zero && !self.is_contradictory {
            self.is_contradictory = true;
            self.log.push(Change::Contradiction);
        }
        let facts = self.at_most.entry(a.clone()).or_default();
        if a == b || facts.iter().any(|(b2, c2)| b2 == b && *c2 <= c) {
            return;
        }
        facts.push((b.clone(), c));
        self.log.push(Change::AtMost(a.clone()));
    }

    /// Record what holds of each sum that the facts now show not to wrap around.
    fn find_exact_sums(&mut self) {
        let mut i = 0;
        while i < self.sums.len() {
            let sum = &self.sums[i];
            if sum.is_exact || !self.stays_in_range(&sum.base, sum.offset) {
                i += 1;
                continue;
            }
            let (base, value) = (sum.base.clone(), sum.value.clone());
            let offset = sum.offset as i128;
            self.sums[i].is_exact = true;
            self.log.push(Change::ExactSum(i));
            self.record(&value, &base, offset);
            self.record(&base, &value, -offset);
            // The facts just recorded may show another sum not to wrap around.
            i = 0;
        }
    }

    /// Whether the facts show that `base + offset` is an `I64`.
    fn stays_in_range(&self, base: &Term, offset: i64) -> bool {
        if offset < 0 {
            // Where `0 <= base + d`, `base` is at least `-d`.
            return self
                .upper_bounds(&ZERO)
                .least_distance(base)
                .is_some_and(|d| -d + offset as i128 >= i64::MIN as i128);
        }
        // Every term is an `I64`, so `base <= b + d` also says that `base` is at most the largest
        // `I64` plus `d`.
        let distances = self.distances_from(base);
        distances
            .iter()
            .map(|(b, d)| match b {
                Term::Const(_) => *d,
                _ => d + i64::MAX as i128,
            })
            .any(|upper_bound| upper_bound + offset as i128 <= i64::MAX as i128)
    }

    /// For each term `b` that a chain of facts leads to from `a`, the least `c` for which such a
    /// chain says `a <= b + c`. That a size is non-negative is a fact here, except where the chain
    /// ends at a size no fact is stated about the left of. `a` is no constant but `ZERO`.
    fn distances_from<'a>(&'a self, a: &'a Term) -> Map<&'a Term, i128> {
        let mut distances: Map<&Term, i128> = Map::default();
        distances.insert(a, 0);
        let mut reached = vec![a];
        for _ in 0..MAX_CHAIN {
            let mut reached_next = vec![];
            for t in reached {
                let d = distances[t];
                let mut reach = |b: &'a Term, d: i128| {
                    if distances.get(b).is_none_or(|known| d < *known) {
                        distances.insert(b, d);
                        reached_next.push(b);
                    }
                };
                for (b, c) in self.at_most.get(t).into_iter().flatten() {
                    reach(b, d + c);
                }
                if *t == ZERO {
                    for (size, facts) in &self.at_most {
                        if matches!(size, Term::SizeOf(_)) && !facts.is_empty() {
                            reach(size, d);
                        }
                    }
                }
            }
            if reached_next.is_empty() {
                break;
            }
            reached = reached_next;
        }
        distances
    }

    /// What the facts say `a` is at most.
    pub(super) fn upper_bounds<'a>(&'a self, a: &'a Term) -> UpperBounds<'a> {
        let (from, constant) = split_constant(a);
        UpperBounds {
            distances: self.distances_from(from),
            constant,
            is_contradictory: self.is_contradictory,
        }
    }

    /// The largest constant the facts show `t` to be no less than, where they show any.
    pub(super) fn lower_bound(&self, t: &Term) -> Option<i128> {
        self.upper_bounds(&ZERO).least_distance(t).map(|d| -d)
    }

    /// Whether `t` is known to be non-negative.
    pub(super) fn is_nonneg(&self, t: &Term) -> bool {
        self.is_less_eq(&ZERO, t)
    }

    /// Whether `a < b` follows from the facts.
    pub(super) fn is_less(&self, a: &Term, b: &Term) -> bool {
        self.upper_bounds(a).is_less(b)
    }

    /// Whether `a <= b` follows from the facts.
    pub(super) fn is_less_eq(&self, a: &Term, b: &Term) -> bool {
        self.upper_bounds(a).is_less_eq(b)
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
                let (at_most, at_least) = (self.is_less_eq(a, b), self.is_less_eq(b, a));
                if at_most {
                    self.add_less(a.clone(), b.clone());
                }
                if at_least {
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
            (Comparison::Equal, true) => self.is_less_eq(a, b) && self.is_less_eq(b, a),
            (Comparison::Equal, false) => self.is_less(a, b) || self.is_less(b, a),
        }
    }
}

/// What the facts say one term, `a`, is at most (`Facts::upper_bounds`). Asking about many terms
/// here costs one search of the facts.
pub(super) struct UpperBounds<'a> {
    /// What `Facts::distances_from` answers for `a` without its constant.
    distances: Map<&'a Term, i128>,
    /// The constant of `a`.
    constant: i128,
    /// Whether the facts contradict each other, so that every comparison follows from them.
    is_contradictory: bool,
}

impl UpperBounds<'_> {
    /// The least `c` for which the facts show `a <= b + c`, where they show any.
    fn least_distance(&self, b: &Term) -> Option<i128> {
        let (b, b_const) = split_constant(b);
        // A size is non-negative, so where `a` is at most a constant, it is at most a size and that
        // constant.
        let through_zero = match b {
            Term::SizeOf(_) => self.distances.get(&ZERO),
            _ => None,
        };
        let least = self
            .distances
            .get(b)
            .into_iter()
            .chain(through_zero)
            .min()?;
        Some(least + self.constant - b_const)
    }

    /// Whether `a < b` follows from the facts.
    pub(super) fn is_less(&self, b: &Term) -> bool {
        self.is_contradictory || self.least_distance(b).is_some_and(|d| d <= -1)
    }

    /// Whether `a <= b` follows from the facts.
    pub(super) fn is_less_eq(&self, b: &Term) -> bool {
        self.is_contradictory || self.least_distance(b).is_some_and(|d| d <= 0)
    }
}
