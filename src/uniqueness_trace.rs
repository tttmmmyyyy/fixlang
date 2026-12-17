//! The uniqueness trace: a program built with `Configuration::trace_uniqueness` counts, for each
//! operation writing into a value, whether the value was unique, where the operation writes in
//! place, or shared, where it copies the value first. A check that only answers whether a value is
//! unique is left out (`Generator::build_branch_by_is_unique`).
//!
//! An answer is counted for a fingerprint of the value checked, computed from the value's contents.
//! Built at two optimization levels and run on one input, a program checks values of the same
//! contents at both, whatever the optimizations did to the code doing the checking, so a fingerprint
//! names one check at both levels. A fingerprint that was shared more often at the higher level is
//! a value that some optimization kept alive longer, or shared where the lower level did not.

use crate::ast::types::TyConVariant;
use crate::ast::types::TypeNode;
use crate::constants::{ARRAY_SIZE_IDX, LS_CAP_PREFIX, LS_UNION_PREFIX};
use crate::fixstd::runtime::{RUNTIME_TRACE_FINGERPRINT_ELEMENTS, RUNTIME_TRACE_UNIQUENESS};
use crate::generator::{Generator, Object};
use crate::object::{elem_stride, get_array_storage_buf, ObjectFieldType};
use inkwell::types::BasicTypeEnum;
use inkwell::values::{BasicValueEnum, IntValue, PointerValue};
use std::sync::Arc;

/// The one element or field of a checked value that the operation checking it sets, or punches
/// out to set later, which the fingerprint of the value leaves out.
///
/// An optimization may rewrite the setting of a part into a punch, which moves the part out, and a
/// plug, which puts the new one in. The value the plug checks then holds a hole where the value the
/// unrewritten operation checks holds the old part, while the rest of the two is the same.
#[derive(Clone, Copy)]
pub enum ReplacedPart<'c> {
    /// The element of the checked array at this index, which the array still holds.
    Element(IntValue<'c>),
    /// The element of the checked array at this index, which a punch has moved out already.
    Hole(IntValue<'c>),
    /// The field of the checked struct at this index.
    Field(usize),
}

/// What a check of whether a value is uniquely owned is for, which decides whether the uniqueness
/// trace counts it.
#[derive(Clone, Copy)]
pub enum UniquenessCheck<'c> {
    /// The operation writes into the value, or moves out of it, where the value is unique, and
    /// copies it first where it is shared. `Some` names the part the operation replaces.
    Write(Option<ReplacedPart<'c>>),
    /// The check only answers whether the value is unique. The trace leaves it out: an optimization
    /// may drop such a question where it rewrites the code around it, while the write the answer
    /// chose stays.
    Question,
}

/// The answer of one check, as the runtime counts it. The discriminants must stay in sync with the
/// cases of `fixruntime_trace_uniqueness` in `runtime.c`.
#[derive(Clone, Copy)]
pub enum TracedAnswer {
    /// The value was uniquely owned, so the operation writes in place.
    Unique = 1,
    /// The value was shared, so the operation copies it.
    Shared = 0,
    /// The value is a global value, which is never unique, so the operation copies it.
    Global = 2,
}

/// The number of levels of boxed values a fingerprint reads into: the checked value itself, and the
/// values it points to. An array counts as a level, since its elements lie in a boxed storage.
const FINGERPRINT_BOXED_DEPTH: u32 = 2;

/// The odd constant a fingerprint starts from and multiplies by at each mix: 2^64 divided by the
/// golden ratio, whose bits spread a change in one bit over the whole product.
const FINGERPRINT_MULTIPLIER: u64 = 0x9e3779b97f4a7c15;

impl<'c, 'm> Generator<'c, 'm> {
    /// Under `Configuration::trace_uniqueness`, the fingerprint the uniqueness trace counts a check
    /// of `value` under; `None` in a build that does not trace.
    ///
    /// A fingerprint mixes, in the order the type lays them out:
    /// - a scalar: its bits. A pointer is left out, since its value differs from run to run.
    /// - an array: its length, and where its elements are scalars, the bytes of the first and the
    ///   last few elements (`fixruntime_trace_fingerprint_elements`).
    /// - a struct: its fields that are not punched.
    /// - a union: its tag.
    ///
    /// It reads into `FINGERPRINT_BOXED_DEPTH` levels of boxed values, and leaves out `replaced`,
    /// and the values whose representation optimizations change: closures, the dynamic objects holding
    /// their captures, and the structs and unions lambda set specialization represents them by.
    pub fn build_uniqueness_fingerprint(
        &mut self,
        value: &Object<'c>,
        replaced: Option<ReplacedPart<'c>>,
    ) -> Option<IntValue<'c>> {
        if !self.config.trace_uniqueness {
            return None;
        }
        let seed = self
            .context
            .i64_type()
            .const_int(FINGERPRINT_MULTIPLIER, false);
        Some(self.build_fingerprint_mix_value(seed, value, replaced, FINGERPRINT_BOXED_DEPTH))
    }

    /// Under `Configuration::trace_uniqueness`, count one answer of a check of a value whose
    /// fingerprint is `fingerprint` (`build_uniqueness_fingerprint`).
    pub fn build_trace_uniqueness(
        &mut self,
        fingerprint: Option<IntValue<'c>>,
        answer: TracedAnswer,
    ) {
        let Some(fingerprint) = fingerprint else {
            return;
        };
        let answer = self.context.i8_type().const_int(answer as u64, false);
        self.call_runtime(
            RUNTIME_TRACE_UNIQUENESS,
            &[fingerprint.into(), answer.into()],
        );
    }

    /// Under `Configuration::trace_uniqueness`, count a check that was dropped because `value` was
    /// proven uniquely owned, as one unique answer. `value` carries a reference count: it is an
    /// array, whose storage carries it, or a boxed value.
    pub fn build_trace_proven_unique(
        &mut self,
        value: &Object<'c>,
        replaced: Option<ReplacedPart<'c>>,
    ) {
        assert!(
            value.ty.is_array() || value.is_box(self.type_env()),
            "a value whose uniqueness is proven carries a reference count, and `{}` does not.",
            value.ty.to_string()
        );
        let fingerprint = self.build_uniqueness_fingerprint(value, replaced);
        self.build_trace_uniqueness(fingerprint, TracedAnswer::Unique);
    }

    /// Under `Configuration::trace_uniqueness`, fill with zero bytes the slots `from` up to `to` of
    /// the element buffer at `buffer`, whose elements are of type `elem_ty`.
    ///
    /// A traced build fills every slot of an element buffer that it allocates, or that `realloc`
    /// adds, before any write reaches it. `Std::Array::_unsafe_grow_size` counts slots no write has
    /// filled into the length, and a fingerprint reads the elements within the length, so those
    /// slots then hold the same bytes in every run and at every optimization level.
    pub fn build_trace_zero_elements(
        &mut self,
        buffer: PointerValue<'c>,
        elem_ty: &Arc<TypeNode>,
        from: IntValue<'c>,
        to: IntValue<'c>,
    ) {
        if !self.config.trace_uniqueness {
            return;
        }
        let i64_ty = self.context.i64_type();
        let stride = i64_ty.const_int(elem_stride(self, elem_ty), false);
        let builder = self.builder();
        let start = builder
            .build_int_mul(from, stride, "zeroed_start")
            .unwrap();
        let count = builder.build_int_sub(to, from, "zeroed_count").unwrap();
        let bytes = builder.build_int_mul(count, stride, "zeroed_bytes").unwrap();
        let start = unsafe {
            builder
                .build_gep(self.context.i8_type(), buffer, &[start], "zeroed_ptr")
                .unwrap()
        };
        builder
            .build_memset(start, 1, self.context.i8_type().const_zero(), bytes)
            .unwrap();
    }

    /// `hash` with `value` mixed into it, reading `depth` more levels of boxed values (see
    /// `build_uniqueness_fingerprint`).
    fn build_fingerprint_mix_value(
        &mut self,
        hash: IntValue<'c>,
        value: &Object<'c>,
        replaced: Option<ReplacedPart<'c>>,
        depth: u32,
    ) -> IntValue<'c> {
        let ty = value.ty.clone();
        if ty.is_arrow() || ty.is_dynamic() || is_lambda_set_representation(&ty) {
            return hash;
        }
        let variant = ty.toplevel_tycon_info(self.type_env()).variant.clone();
        match variant {
            TyConVariant::Primitive => {
                let scalar = value.value(self);
                match self.build_scalar_bits(scalar) {
                    Some(bits) => self.build_fingerprint_mix(hash, bits),
                    None => hash,
                }
            }
            TyConVariant::Array => {
                let size = value.extract_field(self, ARRAY_SIZE_IDX).into_int_value();
                let hash = self.build_fingerprint_mix(hash, size);
                if depth == 0 {
                    return hash;
                }
                let elem_ty = ty.field_types(self.type_env())[0].clone();
                let elem_embedded = elem_ty.get_embedded_type(self);
                if !is_number_type(elem_embedded) {
                    return hash;
                }
                let i64_ty = self.context.i64_type();
                let stride = i64_ty.const_int(elem_stride(self, &elem_ty), false);
                let replaced = match replaced {
                    Some(ReplacedPart::Element(idx) | ReplacedPart::Hole(idx)) => idx,
                    None => i64_ty.const_all_ones(),
                    Some(ReplacedPart::Field(field)) => unreachable!(
                        "field {} of the array `{}` is replaced, and an array has no field.",
                        field,
                        ty.to_string()
                    ),
                };
                let buffer = get_array_storage_buf(self, value);
                let elements_fingerprint = self
                    .call_runtime(
                        RUNTIME_TRACE_FINGERPRINT_ELEMENTS,
                        &[buffer.into(), stride.into(), size.into(), replaced.into()],
                    )
                    .try_as_basic_value()
                    .basic()
                    .unwrap()
                    .into_int_value();
                self.build_fingerprint_mix(hash, elements_fingerprint)
            }
            TyConVariant::Struct | TyConVariant::Union => {
                assert!(
                    matches!(replaced, None | Some(ReplacedPart::Field(_))),
                    "an element of `{}` is replaced, and it is not an array.",
                    ty.to_string()
                );
                let depth = if value.is_box(self.type_env()) {
                    if depth == 0 {
                        return hash;
                    }
                    depth - 1
                } else {
                    depth
                };
                if matches!(variant, TyConVariant::Union) {
                    assert!(
                        replaced.is_none(),
                        "a field of the union `{}` is replaced, and a write into a union replaces it \
                         whole.",
                        ty.to_string()
                    );
                    let tag = ObjectFieldType::get_union_tag(self, value);
                    let tag = self
                        .builder()
                        .build_int_z_extend(tag, self.context.i64_type(), "fingerprint_tag")
                        .unwrap();
                    return self.build_fingerprint_mix(hash, tag);
                }
                let mut hash = hash;
                for (i, _) in ty.unpunched_field_types(self.type_env()) {
                    if matches!(replaced, Some(ReplacedPart::Field(field)) if field == i) {
                        continue;
                    }
                    let field = ObjectFieldType::move_out_struct_field(self, value, i as u32);
                    hash = self.build_fingerprint_mix_value(hash, &field, None, depth);
                }
                hash
            }
            TyConVariant::Arrow
            | TyConVariant::DynamicObject
            | TyConVariant::ArrayStorage
            | TyConVariant::Opaque => unreachable!(
                "`{}` is not the type of a value a fingerprint reads: a closure and its captures are \
                 left out above, an array storage is read through its array, and an opaque type is \
                 resolved before code generation.",
                ty.to_string()
            ),
        }
    }

    /// The bits of a scalar as an `i64`: an integer of up to 64 bits widened, a wider one folded
    /// into 64 bits, and a floating-point number's representation. `None` for a pointer, whose value
    /// differs from run to run, and for `Std::IOState`, which carries nothing.
    fn build_scalar_bits(&mut self, scalar: BasicValueEnum<'c>) -> Option<IntValue<'c>> {
        let i64_ty = self.context.i64_type();
        let builder = self.builder();
        // A scalar is held in a struct of one field.
        let scalar = match scalar {
            BasicValueEnum::StructValue(wrapper) if wrapper.get_type().count_fields() == 1 => {
                builder
                    .build_extract_value(wrapper, 0, "fingerprint_scalar")
                    .unwrap()
            }
            scalar => scalar,
        };
        let int = match scalar {
            BasicValueEnum::IntValue(int) => int,
            BasicValueEnum::FloatValue(float) => {
                let int_ty = if float.get_type() == self.context.f32_type() {
                    self.context.i32_type()
                } else {
                    i64_ty
                };
                builder
                    .build_bit_cast(float, int_ty, "fingerprint_float_bits")
                    .unwrap()
                    .into_int_value()
            }
            BasicValueEnum::PointerValue(_) => return None,
            BasicValueEnum::StructValue(empty) if empty.get_type().count_fields() == 0 => {
                return None
            }
            scalar => unreachable!(
                "a scalar is a number, a pointer or `Std::IOState`, and `{:?}` is none of them.",
                scalar
            ),
        };
        let width = int.get_type().get_bit_width();
        if width <= 64 {
            return Some(
                builder
                    .build_int_z_extend_or_bit_cast(int, i64_ty, "fingerprint_bits")
                    .unwrap(),
            );
        }
        let mut folded = i64_ty.const_zero();
        let mut rest = int;
        for _ in 0..width.div_ceil(64) {
            let low = builder
                .build_int_truncate(rest, i64_ty, "fingerprint_low")
                .unwrap();
            folded = builder.build_xor(folded, low, "fingerprint_fold").unwrap();
            rest = builder
                .build_right_shift(
                    rest,
                    int.get_type().const_int(64, false),
                    false,
                    "fingerprint_rest",
                )
                .unwrap();
        }
        Some(folded)
    }

    /// `hash` with the 64 bits of `bits` mixed into it.
    fn build_fingerprint_mix(&mut self, hash: IntValue<'c>, bits: IntValue<'c>) -> IntValue<'c> {
        let i64_ty = self.context.i64_type();
        let builder = self.builder();
        let mixed = builder.build_xor(hash, bits, "fingerprint_xor").unwrap();
        let mixed = builder
            .build_int_mul(
                mixed,
                i64_ty.const_int(FINGERPRINT_MULTIPLIER, false),
                "fingerprint_mul",
            )
            .unwrap();
        let high = builder
            .build_right_shift(
                mixed,
                i64_ty.const_int(32, false),
                false,
                "fingerprint_high",
            )
            .unwrap();
        builder.build_xor(mixed, high, "fingerprint").unwrap()
    }
}

/// Whether `ty` is the representation of a number: an integer or a floating-point type, or a struct
/// holding one as its only field, which is how a scalar of Fix is held.
fn is_number_type(ty: BasicTypeEnum) -> bool {
    let ty = match ty {
        BasicTypeEnum::StructType(wrapper) if wrapper.count_fields() == 1 => {
            wrapper.get_field_type_at_index(0).unwrap()
        }
        ty => ty,
    };
    ty.is_int_type() || ty.is_float_type()
}

/// Whether `ty` is a struct or a union that lambda set specialization introduces to represent a
/// closure, which a program built without that specialization represents as a closure instead.
fn is_lambda_set_representation(ty: &Arc<TypeNode>) -> bool {
    let Some(tycon) = ty.toplevel_tycon() else {
        return false;
    };
    let name = &tycon.name.name;
    name.starts_with(LS_CAP_PREFIX) || name.starts_with(LS_UNION_PREFIX)
}
