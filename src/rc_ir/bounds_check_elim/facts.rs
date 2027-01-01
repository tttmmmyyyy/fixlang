//! What the pass knows of `I64` values at a point of a body: the terms the values are named by, and
//! the facts stated about the terms.

use super::leaf_facts::Leaf;
use crate::ast::name::FullName;
use crate::misc::Map;
use crate::rc_ir::ast::FieldPath;

/// Where a value comes from: a leaf of the inputs of the function it is read in, or a leaf of the
/// variable that binds it, which is a local variable or a global value.
#[derive(Clone, PartialEq, Eq, Hash)]
pub(super) enum Origin {
    /// A leaf of the inputs of the function the value is read in.
    Input(Leaf),
    /// The variable that binds the value, or a struct or a union holding it, and the path to the
    /// value through unboxed structs and unions.
    Variable(FullName, FieldPath),
}

/// An `I64` value, as facts are stated about it. Two values with equal terms are equal.
///
/// A term may be of a value inside a variant that a union does not hold, and then names no value. A
/// fact about it is kept with the variant (`Variant::facts`) until the union is known to hold the
/// variant, unless the fact holds with 0 in place of the term, as a limit on the size of an array
/// does.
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

impl Comparison {
    /// The facts that together hold exactly where comparing `a` with `b` gives `gives`.
    ///
    /// # Examples
    /// `Comparison::Less` giving `false` yields the one fact `b <= a`.
    pub(super) fn facts_where(self, gives: bool, a: &Term, b: &Term) -> Vec<Fact> {
        match (self, gives) {
            (Comparison::Less, true) => vec![Fact::less(a, b)],
            (Comparison::Less, false) => vec![Fact::less_eq(b, a)],
            (Comparison::LessEq, true) => vec![Fact::less_eq(a, b)],
            (Comparison::LessEq, false) => vec![Fact::less(b, a)],
            (Comparison::Equal, true) => Fact::equal(a, b).to_vec(),
            (Comparison::Equal, false) => vec![Fact::Differ(a.clone(), b.clone())],
        }
    }
}

/// A fact about the values of two terms.
#[derive(Clone, PartialEq, Eq)]
pub(super) enum Fact {
    /// `lhs <= rhs + offset`.
    AtMost {
        /// The side that is at most the other.
        lhs: Term,
        /// The term on the other side.
        rhs: Term,
        /// The constant added to `rhs`.
        offset: i64,
    },
    /// The two differ.
    Differ(Term, Term),
}

impl Fact {
    /// The fact `a < b`.
    pub(super) fn less(a: &Term, b: &Term) -> Fact {
        Fact::at_most(a, b, -1)
    }

    /// The fact `a <= b`.
    pub(super) fn less_eq(a: &Term, b: &Term) -> Fact {
        Fact::at_most(a, b, 0)
    }

    /// The facts that together say `a == b`.
    pub(super) fn equal(a: &Term, b: &Term) -> [Fact; 2] {
        [Fact::less_eq(a, b), Fact::less_eq(b, a)]
    }

    /// The fact `a <= b + c`.
    pub(super) fn at_most(a: &Term, b: &Term, c: i64) -> Fact {
        Fact::AtMost {
            lhs: a.clone(),
            rhs: b.clone(),
            offset: c,
        }
    }

    /// The strongest fact that follows from both this one and `other`. There is one only where the
    /// two are of one variant and about the same terms, in the same order for `Fact::AtMost`.
    ///
    /// # Examples
    /// `i < n` and `i <= n` have `i <= n` in common.
    pub(super) fn in_common_with(&self, other: &Fact) -> Option<Fact> {
        match (self, other) {
            (
                Fact::AtMost { lhs, rhs, offset },
                Fact::AtMost {
                    lhs: other_lhs,
                    rhs: other_rhs,
                    offset: other_offset,
                },
            ) if lhs == other_lhs && rhs == other_rhs => {
                Some(Fact::at_most(lhs, rhs, *offset.max(other_offset)))
            }
            (Fact::Differ(a, b), Fact::Differ(other_a, other_b))
                if (a, b) == (other_b, other_a) =>
            {
                Some(other.clone())
            }
            _ => (self == other).then(|| self.clone()),
        }
    }

    /// Whether `other` holds wherever this fact does. Answers `false` for two facts of different
    /// variants or about different terms.
    pub(super) fn implies(&self, other: &Fact) -> bool {
        self.in_common_with(other).as_ref() == Some(other)
    }

    /// The two terms this fact is about.
    pub(super) fn terms(&self) -> [&Term; 2] {
        match self {
            Fact::AtMost { lhs, rhs, .. } => [lhs, rhs],
            Fact::Differ(a, b) => [a, b],
        }
    }

    /// This fact with each term replaced by what `f` gives for it.
    pub(super) fn map_terms(&self, f: impl Fn(&Term) -> Option<Term>) -> Option<Fact> {
        Some(match self {
            Fact::AtMost { lhs, rhs, offset } => Fact::at_most(&f(lhs)?, &f(rhs)?, *offset),
            Fact::Differ(a, b) => Fact::Differ(f(a)?, f(b)?),
        })
    }
}

/// The number `Facts` gives a term, which a proof compares in place of the names in the term. The
/// only constant that has a number is 0.
type TermId = usize;

/// The number of the constant 0. Any other constant is stated as this term plus the constant.
const ZERO: TermId = 0;

/// How many facts a proof may chain. A chain of facts that contradict each other, as those of code
/// no execution reaches may, can go round a cycle for ever with a smaller bound each time. The value
/// is well above the length of the chains the standard library and the benchmark programs need,
/// which is about three.
const MAX_CHAIN: usize = 8;

/// The sum of a term and a constant, as the machine computes it.
struct Sum {
    /// The term added to.
    base: TermId,
    /// The constant added to it.
    offset: i64,
    /// The value computed, which is `base + offset`, wrapping around where that is no `I64`.
    value: TermId,
    /// Whether `value` is known to be `base + offset` without wrapping around, and the facts say so.
    is_exact: bool,
}

/// A change `Facts` recorded, for `Facts::retract_to` to take back.
enum Change {
    /// A fact was added with the term on its left.
    AtMost(TermId),
    /// A pair of terms was found to differ.
    Differ,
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
/// A fact other than `Fact::Differ` has the form `a <= b + c`, where `c` is a constant: `a < b` is
/// `a <= b - 1`, and `a` is non-negative where `0 <= a`. Facts are over the integers, so they chain
/// by adding their constants, and a comparison is proven by a chain of facts from one side to the
/// other. That two terms differ joins no chain by itself. It is kept aside until the facts put one
/// term at most the other, and then says that the one is less.
///
/// Facts that contradict each other hold only where no execution reaches, and every comparison
/// follows from them. The fixpoint relies on that: it starts from candidates that may contradict
/// each other, and a true candidate must survive the walks made under the false ones. Once a
/// contradiction is found, no fact `a <= b + c` is added and no chain is looked for until the
/// contradiction is taken back.
///
/// The default holds no fact.
pub(super) struct Facts {
    /// The terms seen so far, at their numbers. The only constant among them is `ZERO`.
    terms: Vec<Term>,
    /// The number of each term in `terms`.
    ids: Map<Term, TermId>,
    /// The numbers of the sizes among `terms`.
    sizes: Vec<TermId>,
    /// For each term `a`, at its number, the pairs `(b, c)` such that `a <= b + c`.
    at_most: Vec<Vec<(TermId, i128)>>,
    /// The triples `(a, b, c)` such that `a` differs from `b + c`. Where the facts show
    /// `a <= b + c`, `at_most` also says `a < b + c`, and where they show `a >= b + c`, it also
    /// says `a > b + c`.
    differing: Vec<(TermId, TermId, i128)>,
    /// The sums computed so far.
    sums: Vec<Sum>,
    /// Whether the facts were found to contradict each other.
    is_contradictory: bool,
    /// The changes in the order they were made.
    log: Vec<Change>,
}

impl Default for Facts {
    fn default() -> Facts {
        let zero = Term::Const(0);
        Facts {
            terms: vec![zero.clone()],
            ids: [(zero, ZERO)].into_iter().collect(),
            sizes: vec![],
            at_most: vec![vec![]],
            differing: vec![],
            sums: vec![],
            is_contradictory: false,
            log: vec![],
        }
    }
}

/// The two ways to say that `a` differs from `b + c`: so does `b` from `a - c`.
fn both_ways((a, b, c): (TermId, TermId, i128)) -> [(TermId, TermId, i128); 2] {
    [(a, b, c), (b, a, -c)]
}

impl Facts {
    /// The number of `t`, or of 0 where `t` is a constant, and the constant to add to it.
    fn number(&mut self, t: &Term) -> (TermId, i128) {
        if let Some(numbered) = self.number_of(t) {
            return numbered;
        }
        let id = self.terms.len();
        if let Term::SizeOf(_) = t {
            self.sizes.push(id);
        }
        self.ids.insert(t.clone(), id);
        self.terms.push(t.clone());
        self.at_most.push(vec![]);
        (id, 0)
    }

    /// What `number` answers for `t`, or `None` where `t` has no number yet, so that no fact is
    /// stated about it.
    fn number_of(&self, t: &Term) -> Option<(TermId, i128)> {
        match t {
            Term::Const(c) => Some((ZERO, *c as i128)),
            _ => self.ids.get(t).map(|id| (*id, 0)),
        }
    }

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
                    self.at_most[a].pop();
                }
                Change::Differ => {
                    self.differing.pop();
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
    pub(super) fn add_nonneg(&mut self, t: &Term) {
        self.add_at_most(&Term::Const(0), t, 0);
    }

    /// Add that `a < b`.
    pub(super) fn add_less(&mut self, a: &Term, b: &Term) {
        self.add_at_most(a, b, -1);
    }

    /// Add that `a <= b`.
    pub(super) fn add_less_eq(&mut self, a: &Term, b: &Term) {
        self.add_at_most(a, b, 0);
    }

    /// Add that `a` equals `b`.
    pub(super) fn add_equal(&mut self, a: &Term, b: &Term) {
        Fact::equal(a, b).iter().for_each(|fact| self.add(fact));
    }

    /// Add a contradiction, for a point no execution reaches.
    pub(super) fn add_contradiction(&mut self) {
        self.add_less(&Term::Const(0), &Term::Const(0));
    }

    /// Add `fact`.
    pub(super) fn add(&mut self, fact: &Fact) {
        match fact {
            Fact::AtMost { lhs, rhs, offset } => self.add_at_most(lhs, rhs, *offset),
            Fact::Differ(a, b) => self.add_differing(a, b),
        }
    }

    /// Add that `a` differs from `b`.
    fn add_differing(&mut self, a: &Term, b: &Term) {
        if self.is_recorded_as_differing(a, b) {
            return;
        }
        let ((a, a_const), (b, b_const)) = (self.number(a), self.number(b));
        let triple = (a, b, b_const - a_const);
        self.differing.push(triple);
        self.log.push(Change::Differ);
        // A triple changes nothing of what each term is at most, so the triples recorded before say
        // nothing new, and only this one is looked at.
        for (lhs, rhs, offset) in both_ways(triple) {
            if self.distances_from(lhs).get(&rhs) == Some(&offset)
                && self.record(lhs, rhs, offset - 1)
            {
                self.record_consequences();
            }
        }
    }

    /// Whether `a` and `b` were added as terms that differ.
    fn is_recorded_as_differing(&self, a: &Term, b: &Term) -> bool {
        let numbers = self.number_of(a).zip(self.number_of(b));
        numbers.is_some_and(|((a, a_const), (b, b_const))| {
            let ways = both_ways((a, b, b_const - a_const));
            ways.iter().any(|way| self.differing.contains(way))
        })
    }

    /// A triple `(a, b, c)` such that `a` is known to differ from `b + c`, and the facts show
    /// `a <= b + c` but do not yet show `a < b + c`.
    fn differing_at_bound(&self) -> Option<(TermId, TermId, i128)> {
        if self.is_contradictory {
            return None;
        }
        // The triples of one body mostly share a term, as those of a chain of `i == c` do, so what
        // each term is at most is found once.
        let mut distances: Map<TermId, Map<TermId, i128>> = Map::default();
        let triples = self.differing.iter().copied();
        triples.flat_map(both_ways).find(|(a, b, c)| {
            let from_a = distances
                .entry(*a)
                .or_insert_with(|| self.distances_from(*a));
            from_a.get(b) == Some(c)
        })
    }

    /// Add that `a <= b + c`.
    pub(super) fn add_at_most(&mut self, a: &Term, b: &Term, c: i64) {
        let ((a_id, a_const), (b_id, b_const)) = (self.number(a), self.number(b));
        if self.record(a_id, b_id, c as i128 + b_const - a_const) {
            self.record_consequences();
        }
    }

    /// Add that `value` is `base + offset`, wrapping around where that is no `I64`. Neither `base`
    /// nor `value` is a constant.
    pub(super) fn add_sum(&mut self, base: &Term, offset: i64, value: &Term) {
        let ((base, base_const), (value, value_const)) = (self.number(base), self.number(value));
        assert!(
            base_const == 0 && value_const == 0,
            "a sum is stated of a constant"
        );
        self.sums.push(Sum {
            base,
            offset,
            value,
            is_exact: false,
        });
        self.log.push(Change::Sum);
        self.record_consequences();
    }

    /// Record what the facts now show of the sums computed so far and of the terms known to differ.
    fn record_consequences(&mut self) {
        self.find_exact_sums();
        while let Some((a, b, c)) = self.differing_at_bound() {
            self.record(a, b, c - 1);
            self.find_exact_sums();
        }
    }

    /// The term `t` was computed from by adding a constant, where it was.
    pub(super) fn base_of_sum(&self, t: &Term) -> Option<&Term> {
        let sum = self.sum_giving(*self.ids.get(t)?)?;
        Some(&self.terms[sum.base])
    }

    /// The sum whose value is the term `value`, where there is one.
    fn sum_giving(&self, value: TermId) -> Option<&Sum> {
        self.sums.iter().find(|sum| sum.value == value)
    }

    /// The term `t` was computed from by adding constants, and what was added, wrapping around as the
    /// sums did. Where `t` is a constant, there is no such term, and the constant is what was added.
    ///
    /// # Examples
    /// Where `j` was computed as `i + 1` and `k` as `j + 2`, `k` splits into `i` and 3.
    pub(super) fn split_offset(&self, t: &Term) -> (Option<Term>, i64) {
        if let Term::Const(c) = t {
            return (None, *c);
        }
        let Some(mut id) = self.ids.get(t).copied() else {
            return (Some(t.clone()), 0);
        };
        let mut offset = 0i64;
        while let Some(sum) = self.sum_giving(id) {
            offset = offset.wrapping_add(sum.offset);
            id = sum.base;
        }
        (Some(self.terms[id].clone()), offset)
    }

    /// Record `a <= b + c`, unless the facts between the same terms say as much. Returns whether
    /// the facts changed.
    fn record(&mut self, a: TermId, b: TermId, c: i128) -> bool {
        let is_known = |(b2, c2): &(TermId, i128)| *b2 == b && *c2 <= c;
        if self.is_contradictory || self.at_most[a].iter().any(is_known) {
            return false;
        }
        // A chain from `b` back to `a` that adds up to less than 0 with this fact says that `a` is
        // less than itself.
        let way_back = self.distances_from(b).get(&a).copied();
        if way_back.is_some_and(|d| c + d < 0) {
            self.is_contradictory = true;
            self.log.push(Change::Contradiction);
            return true;
        }
        if a == b {
            return false;
        }
        self.at_most[a].push((b, c));
        self.log.push(Change::AtMost(a));
        true
    }

    /// Record what holds of each sum that the facts now show not to wrap around.
    fn find_exact_sums(&mut self) {
        if self.is_contradictory || self.sums.iter().all(|sum| sum.is_exact) {
            return;
        }
        let mut from_zero = self.distances_from(ZERO);
        let mut i = 0;
        while i < self.sums.len() {
            let sum = &self.sums[i];
            if sum.is_exact || !self.stays_in_range(sum.base, sum.offset, &from_zero) {
                i += 1;
                continue;
            }
            let (base, value, offset) = (sum.base, sum.value, sum.offset as i128);
            self.sums[i].is_exact = true;
            self.log.push(Change::ExactSum(i));
            self.record(value, base, offset);
            self.record(base, value, -offset);
            // The facts just recorded may show another sum not to wrap around.
            from_zero = self.distances_from(ZERO);
            i = 0;
        }
    }

    /// Whether the facts show that `base + offset` is an `I64`.
    ///
    /// # Arguments
    /// * `from_zero` — what `distances_from` answers for `ZERO`.
    fn stays_in_range(&self, base: TermId, offset: i64, from_zero: &Map<TermId, i128>) -> bool {
        if offset < 0 {
            // Where `0 <= base + d`, `base` is at least `-d`.
            return from_zero
                .get(&base)
                .is_some_and(|d| -d + offset as i128 >= i64::MIN as i128);
        }
        if offset > 0 && self.at_most[base].is_empty() {
            return false;
        }
        // Every term is an `I64`, so `base <= b + d` also says that `base` is at most the largest
        // `I64` plus `d`.
        self.distances_from(base).iter().any(|(b, d)| {
            let largest = if *b == ZERO { 0 } else { i64::MAX as i128 };
            largest + d + offset as i128 <= i64::MAX as i128
        })
    }

    /// For each term `b` that a chain of facts leads to from `a`, the least `c` for which such a
    /// chain says `a <= b + c`. Every size is taken to be non-negative.
    fn distances_from(&self, a: TermId) -> Map<TermId, i128> {
        let mut distances: Map<TermId, i128> = Map::default();
        distances.insert(a, 0);
        let mut reached = vec![a];
        for _ in 0..MAX_CHAIN {
            let mut reached_next = vec![];
            for t in reached {
                let d = distances[&t];
                let sizes = if t == ZERO { &self.sizes[..] } else { &[] };
                let above_zero = sizes.iter().map(|size| (*size, 0));
                for (b, c) in self.at_most[t].iter().copied().chain(above_zero) {
                    let through_t = d + c;
                    if distances.get(&b).is_none_or(|known| through_t < *known) {
                        distances.insert(b, through_t);
                        reached_next.push(b);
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

    /// Whether the facts contradict each other, so that no execution reaches the point they are
    /// known at.
    pub(super) fn is_contradictory(&self) -> bool {
        self.is_contradictory
    }

    /// What the facts say `a` is at most.
    pub(super) fn upper_bounds<'a>(&'a self, a: &'a Term) -> UpperBounds<'a> {
        UpperBounds {
            facts: self,
            a,
            distances: self
                .number_of(a)
                .filter(|_| !self.is_contradictory)
                .map(|(id, constant)| (self.distances_from(id), constant)),
        }
    }

    /// The largest constant the facts show `t` to be no less than, where they show any.
    pub(super) fn lower_bound(&self, t: &Term) -> Option<i128> {
        self.upper_bounds(&Term::Const(0))
            .least_distance(t)
            .map(|d| -d)
    }

    /// The constant the facts show `t` to be, where they show one.
    pub(super) fn constant_of(&self, t: &Term) -> Option<i64> {
        let lower_bound = self.lower_bound(t)?;
        let upper_bound = self.upper_bounds(t).least_distance(&Term::Const(0))?;
        // At a point no execution reaches, the facts may show a number that is no `I64`.
        let constant = i64::try_from(lower_bound).ok()?;
        (lower_bound == upper_bound).then_some(constant)
    }

    /// Whether `t` is known to be non-negative.
    pub(super) fn is_nonneg(&self, t: &Term) -> bool {
        self.is_less_eq(&Term::Const(0), t)
    }

    /// Whether `a < b` follows from the facts.
    pub(super) fn is_less(&self, a: &Term, b: &Term) -> bool {
        self.upper_bounds(a).is_less(b)
    }

    /// Whether `a <= b` follows from the facts.
    pub(super) fn is_less_eq(&self, a: &Term, b: &Term) -> bool {
        self.upper_bounds(a).is_less_eq(b)
    }

    /// Whether it follows from the facts that `a` equals `b`.
    pub(super) fn is_equal(&self, a: &Term, b: &Term) -> bool {
        self.is_less_eq(a, b) && self.is_less_eq(b, a)
    }

    /// Whether `fact` follows from the facts.
    pub(super) fn proves(&self, fact: &Fact) -> bool {
        match fact {
            Fact::AtMost { lhs, rhs, offset } => self.upper_bounds(lhs).is_at_most(rhs, *offset),
            Fact::Differ(a, b) => {
                self.is_recorded_as_differing(a, b) || self.is_less(a, b) || self.is_less(b, a)
            }
        }
    }
}

/// What the facts say one term, `a`, is at most (`Facts::upper_bounds`). Asking about many terms
/// here costs one search of the facts.
pub(super) struct UpperBounds<'a> {
    /// The facts the bounds follow from.
    facts: &'a Facts,
    /// The term the bounds are of.
    a: &'a Term,
    /// What `Facts::distances_from` answers for the number of `a`, and the constant that goes with
    /// the number. `None` where no fact is stated about `a`, and where the facts contradict each
    /// other.
    distances: Option<(Map<TermId, i128>, i128)>,
}

impl UpperBounds<'_> {
    /// The least `c` for which the facts show `a <= b + c`, where they show any.
    fn least_distance(&self, b: &Term) -> Option<i128> {
        let Some((distances, constant)) = &self.distances else {
            return (self.a == b).then_some(0);
        };
        let (id, b_const) = match (self.facts.number_of(b), b) {
            (Some(numbered), _) => numbered,
            // Nothing is known of this size but that it is non-negative.
            (None, Term::SizeOf(_)) => (ZERO, 0),
            (None, _) => return None,
        };
        Some(distances.get(&id)? + constant - b_const)
    }

    /// Whether `a <= b + c` follows from the facts.
    pub(super) fn is_at_most(&self, b: &Term, c: i64) -> bool {
        self.facts.is_contradictory || self.least_distance(b).is_some_and(|d| d <= c as i128)
    }

    /// Whether `a < b` follows from the facts.
    pub(super) fn is_less(&self, b: &Term) -> bool {
        self.is_at_most(b, -1)
    }

    /// Whether `a <= b` follows from the facts.
    pub(super) fn is_less_eq(&self, b: &Term) -> bool {
        self.is_at_most(b, 0)
    }
}
