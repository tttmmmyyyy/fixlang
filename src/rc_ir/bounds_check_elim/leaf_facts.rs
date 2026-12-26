//! The facts the pass states of the leaves of a function's inputs and result, which the fixpoint finds
//! (`LeafFacts`, `ResultFacts`), and the leaves they are stated of.

use super::facts::{Facts, Origin, Term, UpperBounds};
use super::shape::{input_shape, int_term_at, size_origin_at, InputTerms, Shape};
use crate::ast::type_env::TypeEnv;
use crate::ast::types::TypeNode;
use crate::misc::{Map, Set};
use crate::rc_ir::ast::{FieldPath, RcFunc};
use std::sync::Arc;

/// A leaf of a function's inputs: the position of the parameter, and the path to the leaf through
/// unboxed structs. A leaf of its result has the position after the last parameter.
pub(super) type Leaf = (usize, FieldPath);

/// Leaves that facts are stated about.
#[derive(Clone, Default)]
struct Leaves {
    /// The `I64` leaves.
    ints: Vec<Leaf>,
    /// The leaves holding an array.
    arrays: Vec<Leaf>,
}

impl Leaves {
    /// Push the leaves at position `i` of a value of type `ty`.
    fn collect_at(&mut self, i: usize, ty: &Arc<TypeNode>, type_env: &TypeEnv) {
        let terms = InputTerms::default();
        self.collect(&input_shape(ty, &mut (i, vec![]), &terms, type_env));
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

/// The leaves of a function's inputs that facts are stated about.
#[derive(Clone)]
pub(super) struct InputLeaves {
    /// How many parameters the function has.
    pub(super) param_count: usize,
    /// The leaves of the parameters.
    leaves: Leaves,
}

impl InputLeaves {
    /// The leaves of the parameters of `func`, which takes no capture.
    pub(super) fn of(func: &RcFunc, type_env: &TypeEnv) -> InputLeaves {
        let mut leaves = Leaves::default();
        for (i, param) in func.params.iter().enumerate() {
            leaves.collect_at(i, &param.ty, type_env);
        }
        InputLeaves {
            param_count: func.params.len(),
            leaves,
        }
    }

    /// What facts about the inputs are stated of.
    pub(super) fn subjects(&self) -> Subjects<'_> {
        Subjects {
            ints: &self.leaves.ints,
            compared: vec![(&self.leaves.ints, self.leaves.arrays.iter().collect())],
        }
    }
}

/// The leaves of a function's inputs and result that facts about the result are stated about.
pub(super) struct ResultLeaves {
    /// The leaves of the inputs.
    inputs: Leaves,
    /// The leaves of the result, at the position after the last parameter.
    result: Leaves,
}

impl ResultLeaves {
    /// The leaves of the inputs and the result of `func`, or `None` where `func` takes a capture or
    /// its result has no leaf.
    pub(super) fn of(func: &RcFunc, type_env: &TypeEnv) -> Option<ResultLeaves> {
        if func.takes_capture() {
            return None;
        }
        let mut result = Leaves::default();
        result.collect_at(func.params.len(), &func.ret_ty, type_env);
        if result.ints.is_empty() && result.arrays.is_empty() {
            return None;
        }
        Some(ResultLeaves {
            inputs: InputLeaves::of(func, type_env).leaves,
            result,
        })
    }

    /// What facts about the result are stated of. Of the inputs alone nothing is stated.
    pub(super) fn subjects(&self) -> Subjects<'_> {
        let of_result: Vec<&Leaf> = self.result.arrays.iter().collect();
        let of_either = self.inputs.arrays.iter().chain(&self.result.arrays);
        Subjects {
            ints: &self.result.ints,
            compared: vec![
                (&self.inputs.ints, of_result),
                (&self.result.ints, of_either.collect()),
            ],
        }
    }

    /// The pairs of an array leaf of the result and one of the inputs.
    fn array_pairs(&self) -> impl Iterator<Item = (&Leaf, &Leaf)> {
        self.result.arrays.iter().flat_map(|result_array| {
            let arrays = self.inputs.arrays.iter();
            arrays.map(move |input_array| (result_array, input_array))
        })
    }
}

/// The leaves a `LeafFacts` may state facts of.
pub(super) struct Subjects<'a> {
    /// The `I64` leaves whose lower bound it may state.
    ints: &'a [Leaf],
    /// Groups of `I64` leaves with the array leaves whose sizes it may compare each of them with.
    compared: Vec<(&'a [Leaf], Vec<&'a Leaf>)>,
}

/// The relations an `I64` leaf may bear to the size of an array leaf, one bit each.
pub(super) type Relations = u8;

/// The `I64` equals the size.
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

/// What holds of some leaves: of a function's inputs at every call of it, or of its inputs and its
/// result at every return of it.
#[derive(Clone)]
pub(super) struct LeafFacts {
    /// For each `I64` leaf known to be non-negative, a number it is no smaller than: 0, or
    /// `MAX_LOWER_BOUND` where it is no smaller than that.
    pub(super) lower_bounds: Map<Leaf, i64>,
    /// The relations each `I64` leaf bears to the size of each array leaf, keyed by the two leaves.
    /// A pair absent from the map bears none.
    pub(super) size_relations: Map<(Leaf, Leaf), Relations>,
}

impl LeafFacts {
    /// Every fact that can be stated of `subjects`, which is where the fixpoint starts.
    pub(super) fn every_candidate(subjects: &Subjects) -> LeafFacts {
        let mut every = LeafFacts::none();
        for int in subjects.ints {
            every.lower_bounds.insert(int.clone(), MAX_LOWER_BOUND);
        }
        for (ints, arrays) in &subjects.compared {
            for int in *ints {
                for array in arrays {
                    let pair = (int.clone(), (*array).clone());
                    every.size_relations.insert(pair, EQ | LT | LE);
                }
            }
        }
        every
    }

    /// No fact.
    fn none() -> LeafFacts {
        LeafFacts {
            lower_bounds: Map::default(),
            size_relations: Map::default(),
        }
    }

    /// What `facts` establish of `subjects`, the leaves of the values whose shapes are `shapes`.
    pub(super) fn established(subjects: &Subjects, shapes: &[Shape], facts: &Facts) -> LeafFacts {
        let mut established = LeafFacts::none();
        let zero = Term::Const(0);
        let from_zero = facts.upper_bounds(&zero);
        for int in subjects.ints {
            let term = int_term_at(shapes, int);
            if let Some(lower_bound) = term.and_then(|term| lower_bound_of(&term, &from_zero)) {
                established.lower_bounds.insert(int.clone(), lower_bound);
            }
        }
        for (ints, arrays) in &subjects.compared {
            let sizes: Vec<(&Leaf, Term)> = arrays
                .iter()
                .filter_map(|array| Some((*array, Term::SizeOf(size_origin_at(shapes, array)?))))
                .collect();
            for int in *ints {
                let Some(term) = int_term_at(shapes, int) else {
                    continue;
                };
                let upper_bounds = facts.upper_bounds(&term);
                for (array, size) in &sizes {
                    let relations = relations_of(&term, &upper_bounds, size, facts);
                    if relations != 0 {
                        let pair = (int.clone(), (*array).clone());
                        established.size_relations.insert(pair, relations);
                    }
                }
            }
        }
        established
    }

    /// Add to `facts` what these state of the leaves of the values whose shapes are `shapes`.
    pub(super) fn add_to(&self, shapes: &[Shape], facts: &mut Facts) {
        for (int, lower_bound) in &self.lower_bounds {
            if let Some(term) = int_term_at(shapes, int) {
                facts.add_less_eq(&Term::Const(*lower_bound), &term);
            }
        }
        for ((int, array), relations) in &self.size_relations {
            let terms = int_term_at(shapes, int).zip(size_origin_at(shapes, array));
            let Some((term, origin)) = terms else {
                continue;
            };
            let size = Term::SizeOf(origin);
            if relations & EQ != 0 {
                facts.add_less_eq(&size, &term);
            }
            if relations & LT != 0 {
                facts.add_less(&term, &size);
            }
            if relations & LE != 0 {
                facts.add_less_eq(&term, &size);
            }
        }
    }

    /// Keep only the facts `other` also states. Returns whether a fact was dropped.
    pub(super) fn meet(&mut self, other: &LeafFacts) -> bool {
        let before = (self.lower_bounds.clone(), self.size_relations.clone());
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
        before.0 != self.lower_bounds || before.1 != self.size_relations
    }
}

/// What holds of a function's result at every return of it.
#[derive(Clone)]
pub(super) struct ResultFacts {
    /// What holds of the leaves of the result, and between them and the leaves of the inputs.
    leaf_facts: LeafFacts,
    /// The pairs of an array leaf of the result and one of the inputs whose arrays have one size.
    same_sizes: Set<(Leaf, Leaf)>,
}

impl ResultFacts {
    /// Every fact that can be stated about `leaves`, which is where the fixpoint starts.
    pub(super) fn every_candidate(leaves: &ResultLeaves) -> ResultFacts {
        let cloned = |(a, b): (&Leaf, &Leaf)| (a.clone(), b.clone());
        ResultFacts {
            leaf_facts: LeafFacts::every_candidate(&leaves.subjects()),
            same_sizes: leaves.array_pairs().map(cloned).collect(),
        }
    }

    /// Keep only the facts `other` also states. Returns whether a fact was dropped.
    pub(super) fn meet(&mut self, other: &ResultFacts) -> bool {
        let count = self.same_sizes.len();
        self.same_sizes
            .retain(|pair| other.same_sizes.contains(pair));
        self.leaf_facts.meet(&other.leaf_facts) || self.same_sizes.len() != count
    }

    /// What `facts` establish of a return where the inputs and then the result have the shapes
    /// `shapes`.
    pub(super) fn established(
        leaves: &ResultLeaves,
        shapes: &[Shape],
        facts: &Facts,
    ) -> ResultFacts {
        let have_one_size = |a: &Leaf, b: &Leaf| {
            let origins = size_origin_at(shapes, a).zip(size_origin_at(shapes, b));
            origins.is_some_and(|(a, b)| facts.is_equal(&Term::SizeOf(a), &Term::SizeOf(b)))
        };
        ResultFacts {
            leaf_facts: LeafFacts::established(&leaves.subjects(), shapes, facts),
            same_sizes: leaves
                .array_pairs()
                .filter(|(result_array, input_array)| have_one_size(result_array, input_array))
                .map(|(result_array, input_array)| (result_array.clone(), input_array.clone()))
                .collect(),
        }
    }

    /// Add to `facts` what holds past a call where the arguments and then the result have the
    /// shapes `shapes`.
    pub(super) fn add_to(&self, shapes: &[Shape], facts: &mut Facts) {
        self.leaf_facts.add_to(shapes, facts);
        for (result_array, input_array) in &self.same_sizes {
            let origins =
                size_origin_at(shapes, result_array).zip(size_origin_at(shapes, input_array));
            let Some((result_origin, input_origin)) = origins else {
                continue;
            };
            facts.add_equal(&Term::SizeOf(result_origin), &Term::SizeOf(input_origin));
        }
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
