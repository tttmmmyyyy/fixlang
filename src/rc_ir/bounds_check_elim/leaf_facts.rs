//! The facts the pass states of the leaves of a function's inputs and result, which the fixpoint finds
//! (`LeafFacts`), and the leaves they are stated of.

use super::facts::{Fact, Facts, Origin, Term, UpperBounds};
use super::shape::{
    input_shape, int_term_at, size_origin_at, suppose_held, variant_at, InputTerms, Shape,
};
use crate::ast::type_env::TypeEnv;
use crate::ast::types::TypeNode;
use crate::misc::{Map, Set};
use crate::rc_ir::ast::{FieldPath, RcFunc};
use std::sync::Arc;

/// The place of a value in a function's inputs or result.
#[derive(Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Debug)]
pub(super) struct Place {
    /// The position of the parameter the value is in, or the position after the last parameter for a
    /// value in the result.
    pub(super) position: usize,
    /// The path to the value through unboxed structs and unions.
    pub(super) path: FieldPath,
}

/// A leaf of a function's inputs or result, which is an `I64` or an array in them.
#[derive(Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Debug)]
pub(super) struct Leaf {
    /// Where the leaf is.
    pub(super) place: Place,
    /// How many steps of the path to the leaf lead to the payload of the innermost union it is in,
    /// or 0 where it is in none.
    ///
    /// # Examples
    /// The `I64` in `(x, some((y, i)))` is at the path `[1, 1, 1]`, whose first 2 steps lead to the
    /// payload `(y, i)`.
    pub(super) payload_depth: usize,
}

impl Leaf {
    /// Whether this leaf is inside a union.
    pub(super) fn is_in_union(&self) -> bool {
        self.payload_depth > 0
    }

    /// The place of the payload of the innermost union this leaf is in, or `None` where it is in
    /// none. The leaf is there only where the unions on the way hold the variants that lead to it.
    pub(super) fn payload_place(&self) -> Option<Place> {
        self.is_in_union().then(|| Place {
            position: self.place.position,
            path: self.place.path[..self.payload_depth].to_vec(),
        })
    }

    /// Whether this leaf is outside the payload at `place`, and there wherever that payload is.
    fn is_around(&self, place: &Place) -> bool {
        self.payload_place().is_none_or(|own| {
            own.position == place.position && own != *place && place.path.starts_with(&own.path)
        })
    }
}

/// The place of the payload that has to be there for both of two leaves to be there, where one of
/// the leaves is there wherever the other is. `None` where both are outside every union.
fn payload_place_of_pair(a: &Leaf, b: &Leaf) -> Option<Place> {
    let (outer, inner) = if a.payload_depth <= b.payload_depth {
        (a, b)
    } else {
        (b, a)
    };
    let payload_place = inner.payload_place();
    assert!(
        outer.payload_place() == payload_place
            || payload_place
                .as_ref()
                .is_some_and(|place| outer.is_around(place)),
        "a fact relates {:?} and {:?}, neither of which is there wherever the other is",
        a,
        b
    );
    payload_place
}

/// Leaves that facts are stated about.
#[derive(Default)]
struct Leaves {
    /// The `I64` leaves.
    ints: Vec<Leaf>,
    /// The leaves holding an array.
    arrays: Vec<Leaf>,
}

impl Leaves {
    /// Push the leaves of a value of type `ty`, whose place has the position `position`
    /// (`Place::position`).
    fn collect_at(&mut self, position: usize, ty: &Arc<TypeNode>, type_env: &TypeEnv) {
        let terms = InputTerms::default();
        self.collect(&input_shape(ty, position, &terms, type_env));
    }

    /// Push the leaves of a value whose shape is `shape`, which `input_shape` built with nothing
    /// known of the inputs.
    fn collect(&mut self, shape: &Shape) {
        match shape {
            Shape::Int(Term::Value(Origin::Input(leaf))) => self.ints.push(leaf.clone()),
            Shape::Array(Origin::Input(leaf)) => self.arrays.push(leaf.clone()),
            Shape::Struct(fields) => fields.iter().for_each(|field| self.collect(field)),
            Shape::Union(variants) => variants.iter().for_each(|v| self.collect(&v.payload)),
            Shape::Opaque => {}
            _ => unreachable!("`input_shape` builds no other shape"),
        }
    }

    /// The leaves of both kinds.
    fn iter(&self) -> impl Iterator<Item = &Leaf> {
        self.ints.iter().chain(&self.arrays)
    }

    /// The leaves among these outside every union.
    fn outside_unions(&self) -> Leaves {
        self.filtered(|leaf| !leaf.is_in_union())
    }

    /// The leaves among these that `is_kept` answers `true` for.
    fn filtered(&self, is_kept: impl Fn(&Leaf) -> bool) -> Leaves {
        let filter = |leaves: &[Leaf]| leaves.iter().filter(|l| is_kept(l)).cloned().collect();
        Leaves {
            ints: filter(&self.ints),
            arrays: filter(&self.arrays),
        }
    }
}

/// The leaves of a function's inputs that facts are stated of.
#[derive(Clone)]
pub(super) struct InputSubjects {
    /// How many parameters the function has.
    pub(super) param_count: usize,
    /// The groups of leaves the facts are stated of.
    pub(super) subjects: Vec<SubjectGroup>,
}

impl InputSubjects {
    /// The leaves of the parameters of `func` that facts are stated of. `func` takes no capture.
    pub(super) fn of(func: &RcFunc, type_env: &TypeEnv) -> InputSubjects {
        InputSubjects {
            param_count: func.params.len(),
            subjects: SubjectGroup::about(&leaves_of_params(func, type_env), &Leaves::default()),
        }
    }
}

/// The leaves of the parameters of `func`.
fn leaves_of_params(func: &RcFunc, type_env: &TypeEnv) -> Leaves {
    let mut leaves = Leaves::default();
    for (i, param) in func.params.iter().enumerate() {
        leaves.collect_at(i, &param.ty, type_env);
    }
    leaves
}

/// The leaves that facts about the result of `func` are stated of, those of the inputs it may be
/// related to among them, or `None` where `func` takes a capture or its result has no leaf.
///
/// A leaf of the inputs inside a union is left out: a fact relating it to a leaf of the result would
/// hold only where that union holds its variant, which the result does not tell a caller.
pub(super) fn result_subjects(func: &RcFunc, type_env: &TypeEnv) -> Option<Vec<SubjectGroup>> {
    if func.takes_capture() {
        return None;
    }
    let mut result = Leaves::default();
    result.collect_at(func.params.len(), &func.ret_ty, type_env);
    if result.ints.is_empty() && result.arrays.is_empty() {
        return None;
    }
    let inputs = leaves_of_params(func, type_env).outside_unions();
    Some(SubjectGroup::about(&result, &inputs))
}

/// The limit on facts about leaves inside unions, for the inputs of one function or for its result.
/// It bounds two numbers: how many leaves are inside unions, and how many leaves and pairs of leaves
/// the facts about them would be stated of (`SubjectGroup::count`). Where either is larger, no fact
/// is stated of a leaf inside a union.
///
/// Every call and every return is walked supposing each payload in turn to be there, under all the
/// facts about it, so the cost of a walk grows faster than their number. That number grows with
/// the number of variants and with the square of the leaves in one. The value is chosen against the
/// speedtest and LangArena programs, which lose no fact to it.
const MAX_FACTS_INSIDE_UNIONS: usize = 256;

/// The leaves a `LeafFacts` may state facts of, which are all there where some payload is.
#[derive(Clone)]
pub(super) struct SubjectGroup {
    /// The place of that payload, or `None` where the leaves are outside every union, and so are
    /// always there.
    payload_place: Option<Place>,
    /// The `I64` leaves whose constant and lower bound it may state.
    ints: Vec<Leaf>,
    /// Groups of `I64` leaves with the array leaves whose sizes it may compare each of them with.
    compared: Vec<(Vec<Leaf>, Vec<Leaf>)>,
    /// The pairs of array leaves it may state to have one size.
    array_pairs: Vec<(Leaf, Leaf)>,
}

impl SubjectGroup {
    /// The groups that facts about `leaves` are stated of: one for the leaves outside every union,
    /// and one for each payload that has leaves. Those for payloads are left out where
    /// `MAX_FACTS_INSIDE_UNIONS` is exceeded. A fact relates two leaves only where one is there
    /// whenever the other is.
    ///
    /// # Arguments
    /// * `others` — leaves outside every union that facts may relate `leaves` to. Of them alone
    ///   nothing is stated.
    fn about(leaves: &Leaves, others: &Leaves) -> Vec<SubjectGroup> {
        // Grouping takes time proportional to the square of the number of leaves, and that number
        // grows exponentially with the depth of nested unions. So the leaves are counted first.
        if leaves.iter().filter(|leaf| leaf.is_in_union()).count() <= MAX_FACTS_INSIDE_UNIONS {
            let subjects = SubjectGroup::about_each_payload(leaves, others);
            let inside_unions = subjects.iter().filter(|s| s.payload_place.is_some());
            if inside_unions.map(SubjectGroup::count).sum::<usize>() <= MAX_FACTS_INSIDE_UNIONS {
                return subjects;
            }
        }
        SubjectGroup::about_each_payload(&leaves.outside_unions(), others)
    }

    /// How many leaves and pairs of leaves facts are stated of.
    fn count(&self) -> usize {
        let compared = self.compared.iter();
        let compared_pairs: usize = compared
            .map(|(ints, arrays)| ints.len() * arrays.len())
            .sum();
        self.ints.len() + compared_pairs + self.array_pairs.len()
    }

    /// One group for the leaves outside every union, and one for each payload that has leaves,
    /// however many there are. The arguments are as in `about`.
    fn about_each_payload(leaves: &Leaves, others: &Leaves) -> Vec<SubjectGroup> {
        let mut payload_places: Vec<Option<Place>> = vec![None];
        payload_places.extend(leaves.iter().map(Leaf::payload_place));
        payload_places.sort();
        payload_places.dedup();
        payload_places
            .into_iter()
            .map(|payload_place| {
                let own = leaves.filtered(|leaf| leaf.payload_place() == payload_place);
                let mut around = leaves.filtered(|leaf| {
                    payload_place
                        .as_ref()
                        .is_some_and(|place| leaf.is_around(place))
                });
                around.ints.extend(others.ints.iter().cloned());
                around.arrays.extend(others.arrays.iter().cloned());
                let array_pairs = own.arrays.iter().flat_map(|array| {
                    let other_arrays = others.arrays.iter();
                    other_arrays.map(move |other| (array.clone(), other.clone()))
                });
                SubjectGroup {
                    payload_place,
                    array_pairs: array_pairs.collect(),
                    compared: vec![
                        (around.ints, own.arrays.clone()),
                        (own.ints.clone(), [own.arrays, around.arrays].concat()),
                    ],
                    ints: own.ints,
                }
            })
            .collect()
    }
}

/// The relations an `I64` leaf may bear to the size of an array leaf, one bit each.
pub(super) type Relations = u8;

/// The `I64` equals the size. `LE` is set wherever this is.
pub(super) const EQ: Relations = 1;

/// The `I64` is less than the size.
pub(super) const LT: Relations = 2;

/// The `I64` is at most the size.
pub(super) const LE: Relations = 4;

/// The largest number an `I64` leaf is stated to be no smaller than. A loop that counts from 1 and
/// reads the element before its counter needs the 1.
const MAX_LOWER_BOUND: i64 = 1;

/// The larger of 0 and `MAX_LOWER_BOUND` that `term` is known to be no smaller than, where it is
/// known to be non-negative. `from_zero` are the upper bounds of 0.
fn lower_bound_of(term: &Term, from_zero: &UpperBounds) -> Option<i64> {
    // `lower_bound <= term` is `0 <= term - lower_bound`.
    [MAX_LOWER_BOUND, 0]
        .into_iter()
        .find(|lower_bound| from_zero.is_at_most(term, -lower_bound))
}

/// The constant an `I64` leaf is known to be.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum KnownConstant {
    /// Every constant, which holds only of a leaf no execution gives a value. The fixpoint starts
    /// from it.
    Every,
    /// This constant.
    Is(i64),
}

impl KnownConstant {
    /// What is known of a leaf where this is known at some of the calls or returns and `other` at
    /// the rest. `None` where the two are different constants.
    fn in_common_with(self, other: KnownConstant) -> Option<KnownConstant> {
        match (self, other) {
            (KnownConstant::Every, known) | (known, KnownConstant::Every) => Some(known),
            (KnownConstant::Is(a), KnownConstant::Is(b)) => (a == b).then_some(self),
        }
    }
}

/// What holds of some leaves: of a function's inputs at every call of it, or of its inputs and its
/// result at every return of it. A fact about a leaf inside a union holds where the leaf is there.
#[derive(Clone, PartialEq)]
pub(super) struct LeafFacts {
    /// The constant each `I64` leaf is known to be. A leaf absent from the map has no known
    /// constant.
    pub(super) constants: Map<Leaf, KnownConstant>,
    /// For each `I64` leaf known to be non-negative, a number it is no smaller than: 0, or
    /// `MAX_LOWER_BOUND` where it is no smaller than that.
    pub(super) lower_bounds: Map<Leaf, i64>,
    /// The relations each `I64` leaf bears to the size of each array leaf, keyed by the two leaves.
    /// A pair absent from the map bears none.
    pub(super) size_relations: Map<(Leaf, Leaf), Relations>,
    /// The pairs of an array leaf of the result and one of the inputs whose arrays have one size.
    same_sizes: Set<(Leaf, Leaf)>,
}

impl LeafFacts {
    /// Every fact that can be stated of `subjects`, which is where the fixpoint starts.
    pub(super) fn every_candidate(subjects: &[SubjectGroup]) -> LeafFacts {
        let mut every = LeafFacts::none();
        for group in subjects {
            for int in &group.ints {
                every.constants.insert(int.clone(), KnownConstant::Every);
                every.lower_bounds.insert(int.clone(), MAX_LOWER_BOUND);
            }
            for (ints, arrays) in &group.compared {
                for int in ints {
                    for array in arrays {
                        let pair = (int.clone(), array.clone());
                        every.size_relations.insert(pair, EQ | LT | LE);
                    }
                }
            }
            every.same_sizes.extend(group.array_pairs.iter().cloned());
        }
        every
    }

    /// No fact.
    fn none() -> LeafFacts {
        LeafFacts {
            constants: Map::default(),
            lower_bounds: Map::default(),
            size_relations: Map::default(),
            same_sizes: Set::default(),
        }
    }

    /// What `facts` establish of `subjects`, the leaves of the values whose shapes are `shapes`.
    /// `facts` is left as it was found.
    pub(super) fn established(
        subjects: &[SubjectGroup],
        shapes: &[Shape],
        facts: &mut Facts,
    ) -> LeafFacts {
        let mut established = LeafFacts::none();
        for group in subjects {
            // A fact about these leaves says only what holds where the payload is there, so it is
            // enough to show it supposing the payload to be there.
            let mark = facts.mark();
            if let Some(place) = &group.payload_place {
                suppose_held(shapes, place, facts);
            }
            established.add_established(group, shapes, facts);
            facts.retract_to(mark);
        }
        established
    }

    /// Add to these what `facts` establish of `subjects`, the leaves of the values whose shapes are
    /// `shapes`. `facts` say already that the payload the leaves are in is there.
    fn add_established(&mut self, subjects: &SubjectGroup, shapes: &[Shape], facts: &Facts) {
        let zero = Term::Const(0);
        let from_zero = facts.upper_bounds(&zero);
        for int in &subjects.ints {
            let term = int_term_at(shapes, int);
            let constant = if facts.is_contradictory() {
                Some(KnownConstant::Every)
            } else {
                let constant = term.as_ref().and_then(|term| facts.constant_of(term));
                constant.map(KnownConstant::Is)
            };
            if let Some(constant) = constant {
                self.constants.insert(int.clone(), constant);
            }
            if let Some(lower_bound) = term.and_then(|term| lower_bound_of(&term, &from_zero)) {
                self.lower_bounds.insert(int.clone(), lower_bound);
            }
        }
        for (ints, arrays) in &subjects.compared {
            let sizes: Vec<(&Leaf, Term)> = arrays
                .iter()
                .filter_map(|array| Some((array, Term::SizeOf(size_origin_at(shapes, array)?))))
                .collect();
            for int in ints {
                let Some(term) = int_term_at(shapes, int) else {
                    continue;
                };
                let upper_bounds = facts.upper_bounds(&term);
                for (array, size) in &sizes {
                    let relations = relations_of(&term, &upper_bounds, size, facts);
                    if relations != 0 {
                        let pair = (int.clone(), (*array).clone());
                        self.size_relations.insert(pair, relations);
                    }
                }
            }
        }
        for (a, b) in &subjects.array_pairs {
            let origins = size_origin_at(shapes, a).zip(size_origin_at(shapes, b));
            if origins.is_some_and(|(a, b)| facts.is_equal(&Term::SizeOf(a), &Term::SizeOf(b))) {
                self.same_sizes.insert((a.clone(), b.clone()));
            }
        }
    }

    /// Add what these state of the leaves of the values whose shapes are `shapes`: to `facts` where
    /// the leaves are outside every union, and to the variant in `shapes` that has them otherwise.
    pub(super) fn add_to(&self, shapes: &mut [Shape], facts: &mut Facts) {
        for (int, constant) in &self.constants {
            let Some(term) = int_term_at(shapes, int) else {
                continue;
            };
            match (constant, int.payload_place()) {
                (KnownConstant::Is(c), place) => {
                    add_stated(Fact::equal(&term, &Term::Const(*c)), place, shapes, facts)
                }
                (KnownConstant::Every, Some(place)) => {
                    variant_at(shapes, &place).is_never_held = true
                }
                (KnownConstant::Every, None) => facts.add_contradiction(),
            }
        }
        for (int, lower_bound) in &self.lower_bounds {
            if let Some(term) = int_term_at(shapes, int) {
                let stated = [Fact::less_eq(&Term::Const(*lower_bound), &term)];
                add_stated(stated, int.payload_place(), shapes, facts);
            }
        }
        for ((int, array), relations) in &self.size_relations {
            let terms = int_term_at(shapes, int).zip(size_origin_at(shapes, array));
            let Some((term, origin)) = terms else {
                continue;
            };
            let size = Term::SizeOf(origin);
            let mut stated = vec![];
            if relations & EQ != 0 {
                assert!(relations & LE != 0, "`EQ` is set without `LE`");
                stated.push(Fact::less_eq(&size, &term));
            }
            if relations & LT != 0 {
                stated.push(Fact::less(&term, &size));
            }
            if relations & LE != 0 {
                stated.push(Fact::less_eq(&term, &size));
            }
            add_stated(stated, payload_place_of_pair(int, array), shapes, facts);
        }
        for (a, b) in &self.same_sizes {
            let origins = size_origin_at(shapes, a).zip(size_origin_at(shapes, b));
            let Some((a_origin, b_origin)) = origins else {
                continue;
            };
            let (a_size, b_size) = (Term::SizeOf(a_origin), Term::SizeOf(b_origin));
            let stated = Fact::equal(&a_size, &b_size);
            add_stated(stated, payload_place_of_pair(a, b), shapes, facts);
        }
    }

    /// Keep only the facts `other` also states. Returns whether a fact was dropped.
    pub(super) fn meet(&mut self, other: &LeafFacts) -> bool {
        let before = self.clone();
        self.constants = self
            .constants
            .iter()
            .filter_map(|(leaf, constant)| {
                let common = constant.in_common_with(*other.constants.get(leaf)?)?;
                Some((leaf.clone(), common))
            })
            .collect();
        self.lower_bounds = self
            .lower_bounds
            .iter()
            .filter_map(|(leaf, lower_bound)| {
                Some((
                    leaf.clone(),
                    *lower_bound.min(other.lower_bounds.get(leaf)?),
                ))
            })
            .collect();
        self.size_relations = self
            .size_relations
            .iter()
            .filter_map(|(pair, relations)| {
                let kept = relations & other.size_relations.get(pair).copied().unwrap_or(0);
                (kept != 0).then(|| (pair.clone(), kept))
            })
            .collect();
        self.same_sizes
            .retain(|pair| other.same_sizes.contains(pair));
        before != *self
    }

    /// The facts both `so_far` and `more` state, or `more` where `so_far` is `None`.
    pub(super) fn in_common(so_far: Option<LeafFacts>, more: LeafFacts) -> LeafFacts {
        match so_far {
            Some(mut facts) => {
                facts.meet(&more);
                facts
            }
            None => more,
        }
    }
}

/// Add `stated` to the variant in `shapes` that has the payload at `payload_place`, as facts that
/// hold where the payload is there, or to `facts` where `payload_place` is `None`.
fn add_stated(
    stated: impl IntoIterator<Item = Fact>,
    payload_place: Option<Place>,
    shapes: &mut [Shape],
    facts: &mut Facts,
) {
    match payload_place {
        Some(place) => variant_at(shapes, &place).facts.extend(stated),
        None => stated.into_iter().for_each(|fact| facts.add(&fact)),
    }
}

/// The relations `facts` show `term` to bear to `size`, where `upper_bounds` are those of `term`.
fn relations_of(term: &Term, upper_bounds: &UpperBounds, size: &Term, facts: &Facts) -> Relations {
    let mut relations = 0;
    if upper_bounds.is_less(size) {
        relations |= LT;
    }
    if upper_bounds.is_less_eq(size) {
        relations |= LE;
        if facts.is_less_eq(size, term) {
            relations |= EQ;
        }
    }
    relations
}
