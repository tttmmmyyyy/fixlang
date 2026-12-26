//! What the pass knows of a value, shaped like the value (`Shape`), and the shapes of a function's
//! inputs.

use super::facts::{Facts, Inequality, Origin, Outcome, Term};
use super::leaf_facts::{Leaf, LeafFacts, PayloadPlace, EQ};
use crate::ast::type_env::TypeEnv;
use crate::ast::types::TypeNode;
use crate::misc::Map;
use crate::rc_ir::ast::FieldPath;
use std::sync::Arc;

/// How the pass sees a value of a type.
pub(super) enum ValueKind {
    /// An `I64`, which facts are stated about.
    Int,
    /// An array or a punched array, whose size facts are stated about.
    Array,
    /// An unboxed struct, whose fields the pass follows.
    Struct,
    /// An unboxed union, whose payloads the pass follows.
    Union,
    /// Anything else, which the pass does not reason about.
    Other,
}

impl ValueKind {
    /// The kind of a value of type `ty`.
    pub(super) fn of(ty: &Arc<TypeNode>, type_env: &TypeEnv) -> ValueKind {
        if ty.is_arrow() {
            ValueKind::Other
        } else if ty.is_i64() {
            ValueKind::Int
        } else if ty.is_array() || ty.is_punched_array() {
            ValueKind::Array
        } else if ty.toplevel_tycon().is_none() || !ty.is_unbox(type_env) {
            ValueKind::Other
        } else if ty.is_struct(type_env) {
            ValueKind::Struct
        } else if ty.is_union(type_env) {
            ValueKind::Union
        } else {
            ValueKind::Other
        }
    }
}

/// What the pass knows of a value, shaped like the value.
#[derive(Clone)]
pub(super) enum Shape {
    /// An `I64`, which is the value of this term.
    Int(Term),
    /// An array or a punched array, whose size is the size of the arrays from this origin.
    Array(Origin),
    /// A `Bool` that is true exactly where the comparison has this outcome.
    Comparison(Outcome),
    /// An unboxed struct, with the shape of each field.
    Struct(Vec<Shape>),
    /// An unboxed union, with what is known of it for each variant it may hold.
    Union(Vec<Variant>),
    /// A value the pass knows nothing of. A struct's field may be `Opaque` whatever its type, and
    /// the variable it is read out into takes the shape of a variable nothing is known of.
    Opaque,
}

/// What the pass knows of an unboxed union where it holds one of its variants.
#[derive(Clone)]
pub(super) struct Variant {
    /// The shape of the payload.
    pub(super) payload: Shape,
    /// Facts that hold where the union holds this variant. They may contradict each other where it
    /// never does, so they are used only where the union is known, or supposed, to hold it.
    pub(super) facts: Vec<Inequality>,
}

impl Variant {
    /// A variant the union is known not to hold, whose payload has the shape `payload`.
    pub(super) fn never_held(payload: Shape) -> Variant {
        Variant {
            payload,
            facts: vec![Inequality::contradiction()],
        }
    }

    /// Whether the union is known not to hold this variant.
    fn is_never_held(&self) -> bool {
        self.facts.contains(&Inequality::contradiction())
    }

    /// What this and `other`, which are about one variant of one union, both say.
    fn in_common_with(self, other: Variant) -> Variant {
        // Each is what one way to make the union says. A way that never makes this variant leaves
        // what the other says.
        if self.is_never_held() {
            return other;
        }
        if other.is_never_held() {
            return self;
        }
        let mut facts = self.facts;
        facts.retain(|fact| other.facts.contains(fact));
        Variant {
            payload: self.payload.in_common_with(other.payload),
            facts,
        }
    }
}

impl Shape {
    /// What this shape and `other`, a shape of a value of the same type, both say of the value.
    pub(super) fn in_common_with(self, other: Shape) -> Shape {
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
            (Shape::Union(a), Shape::Union(b)) => Shape::Union(
                a.into_iter()
                    .zip(b)
                    .map(|(a, b)| a.in_common_with(b))
                    .collect(),
            ),
            _ => Shape::Opaque,
        }
    }

    /// This shape with `other`, a shape of the same value, in place of each part that is `Opaque`.
    pub(super) fn or(self, other: Shape) -> Shape {
        match (self, other) {
            (Shape::Opaque, other) => other,
            (Shape::Struct(a), Shape::Struct(b)) => {
                assert_eq!(
                    a.len(),
                    b.len(),
                    "shapes of one value differ in their fields"
                );
                Shape::Struct(a.into_iter().zip(b).map(|(a, b)| a.or(b)).collect())
            }
            (Shape::Union(a), Shape::Union(b)) => {
                assert_eq!(
                    a.len(),
                    b.len(),
                    "shapes of one value differ in their variants"
                );
                let filled = a.into_iter().zip(b).map(|(a, b)| Variant {
                    payload: a.payload.or(b.payload),
                    facts: a.facts,
                });
                Shape::Union(filled.collect())
            }
            (shape, _) => shape,
        }
    }
}

/// The shape of the input at `position`, which has type `ty`, where the function is entered with the
/// facts that `terms` is built from.
pub(super) fn input_shape(
    ty: &Arc<TypeNode>,
    position: usize,
    terms: &InputTerms,
    type_env: &TypeEnv,
) -> Shape {
    let shape_of_leaf = |path: &FieldPath, payload_depth, kind| {
        let leaf = Leaf {
            position,
            path: path.clone(),
            payload_depth,
        };
        match kind {
            LeafKind::Int => Shape::Int(terms.of_int(&leaf)),
            LeafKind::Array => Shape::Array(terms.origin_of_array(&leaf)),
        }
    };
    shape_of_type(ty, &shape_of_leaf, type_env)
}

/// The kind of a leaf of a value, which is a value facts are stated about.
pub(super) enum LeafKind {
    /// An `I64`.
    Int,
    /// An array or a punched array.
    Array,
}

/// The shape of a value of type `ty`, whose leaves have the shapes `shape_of_leaf` gives. It is
/// given the path to the leaf, how much of the path leads to the payload the leaf is in
/// (`Leaf::payload_depth`), and the kind of the leaf.
pub(super) fn shape_of_type(
    ty: &Arc<TypeNode>,
    shape_of_leaf: &impl Fn(&FieldPath, usize, LeafKind) -> Shape,
    type_env: &TypeEnv,
) -> Shape {
    shape_of_part(ty, &mut vec![], 0, shape_of_leaf, type_env)
}

/// The shape of the part at `path` of a value, where the part has type `ty` and the first
/// `payload_depth` steps of `path` lead to the payload it is in. The rest is as in `shape_of_type`.
fn shape_of_part(
    ty: &Arc<TypeNode>,
    path: &mut FieldPath,
    payload_depth: usize,
    shape_of_leaf: &impl Fn(&FieldPath, usize, LeafKind) -> Shape,
    type_env: &TypeEnv,
) -> Shape {
    match ValueKind::of(ty, type_env) {
        ValueKind::Int => shape_of_leaf(path, payload_depth, LeafKind::Int),
        ValueKind::Array => shape_of_leaf(path, payload_depth, LeafKind::Array),
        ValueKind::Struct => {
            // A punched field holds no value, so nothing is known of it.
            let mut fields = vec![Shape::Opaque; ty.field_types(type_env).len()];
            for (i, field_ty) in ty.unpunched_field_types(type_env) {
                path.push(i);
                fields[i] = shape_of_part(&field_ty, path, payload_depth, shape_of_leaf, type_env);
                path.pop();
            }
            Shape::Struct(fields)
        }
        ValueKind::Union => {
            let mut variants = vec![];
            for (i, payload_ty) in ty.field_types(type_env).iter().enumerate() {
                path.push(i);
                variants.push(Variant {
                    payload: shape_of_part(payload_ty, path, path.len(), shape_of_leaf, type_env),
                    facts: vec![],
                });
                path.pop();
            }
            Shape::Union(variants)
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
/// Only equalities of leaves outside every union are read. One about a leaf inside a variant holds
/// only where the union holds the variant, and the term of an input is used wherever the input is.
///
/// The default is the terms where nothing is known of the inputs.
#[derive(Default)]
pub(super) struct InputTerms {
    /// For each `I64` leaf that equals the size of an array leaf, the first array leaf it equals the
    /// size of.
    array_of_int: Map<Leaf, Leaf>,
    /// For each array leaf whose size an `I64` leaf equals, the first array leaf that `I64` equals
    /// the size of.
    array_of_array: Map<Leaf, Leaf>,
}

impl InputTerms {
    /// The terms where `facts` hold of the inputs.
    pub(super) fn under(facts: &LeafFacts) -> InputTerms {
        let equalities = || {
            facts
                .size_relations
                .iter()
                .filter(|((int, array), relations)| {
                    let is_in_union = int.payload().is_some() || array.payload().is_some();
                    *relations & EQ != 0 && !is_in_union
                })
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
    pub(super) fn of_int(&self, leaf: &Leaf) -> Term {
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
    pub(super) fn of_size(&self, leaf: &Leaf) -> Term {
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

/// The shape at `leaf` of the values whose shapes are `shapes`, where the shapes reach that far.
fn shape_at<'s>(shapes: &'s [Shape], leaf: &Leaf) -> Option<&'s Shape> {
    let mut shape = &shapes[leaf.position];
    for i in &leaf.path {
        match shape {
            Shape::Struct(fields) => shape = &fields[*i],
            Shape::Union(variants) => shape = &variants[*i].payload,
            Shape::Opaque => return None,
            _ => unreachable!(
                "the leaf {:?} is not under unboxed structs and unions",
                leaf
            ),
        }
    }
    Some(shape)
}

/// Suppose that the values whose shapes are `shapes` hold the payload at `place`: add to `facts`
/// what holds where every union on the way holds the variant that leads there.
pub(super) fn suppose_held(shapes: &[Shape], place: PayloadPlace, facts: &mut Facts) {
    let mut shape = &shapes[place.position];
    for i in place.path {
        match shape {
            Shape::Struct(fields) => shape = &fields[*i],
            Shape::Union(variants) => {
                variants[*i].facts.iter().for_each(|fact| facts.add(fact));
                shape = &variants[*i].payload;
            }
            Shape::Opaque => return,
            _ => unreachable!(
                "the payload {:?} is not under unboxed structs and unions",
                place
            ),
        }
    }
}

/// The variant whose payload is at `place` in the values whose shapes are `shapes`, which reach that
/// far.
pub(super) fn variant_at<'s>(shapes: &'s mut [Shape], place: PayloadPlace) -> &'s mut Variant {
    let (last, above) = place.path.split_last().expect("a payload is in a union");
    let mut shape = &mut shapes[place.position];
    for i in above {
        shape = match shape {
            Shape::Struct(fields) => &mut fields[*i],
            Shape::Union(variants) => &mut variants[*i].payload,
            _ => unreachable!("the shape does not reach the payload {:?}", place),
        };
    }
    match shape {
        Shape::Union(variants) => &mut variants[*last],
        _ => unreachable!("the payload {:?} is not in a union", place),
    }
}

/// The term of the `I64` at `leaf` of the values whose shapes are `shapes`, where the shapes say it.
pub(super) fn int_term_at(shapes: &[Shape], leaf: &Leaf) -> Option<Term> {
    match shape_at(shapes, leaf)? {
        Shape::Int(term) => Some(term.clone()),
        Shape::Opaque => None,
        _ => unreachable!("the leaf {:?} is not an `I64`", leaf),
    }
}

/// The origin whose arrays have the size of the array at `leaf` of the values whose shapes are
/// `shapes`, where the shapes say it.
pub(super) fn size_origin_at(shapes: &[Shape], leaf: &Leaf) -> Option<Origin> {
    match shape_at(shapes, leaf)? {
        Shape::Array(origin) => Some(origin.clone()),
        Shape::Opaque => None,
        _ => unreachable!("the leaf {:?} holds no array", leaf),
    }
}
