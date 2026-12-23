use crate::ast::{
    builtin_op::{clone_path_rc_targets, unique_check_on_boxed_leaf, BuiltinOp, EnvOperand},
    expr::{
        expr_abs, expr_abs_many, expr_app, expr_builtin, expr_if, expr_let, expr_make_struct,
        expr_tyanno, expr_var, var_local, AppSourceCodeOrderType, ExprNode,
    },
    name::{FullName, Name},
    pattern::PatternNode,
    predicate::Predicate,
    qual_pred::QualPred,
    qual_type::QualType,
    traits::{TraitId, TraitImpl},
    type_env::TypeEnv,
    typedecl::{Field, Struct, TypeDeclValue, TypeDefn},
    types::{
        apply_tycon_args, kind_arrow, kind_star, make_tyvar, tycon, type_arrow, type_from_tyvar,
        type_tyapp, type_tycon, type_tyvar, type_tyvar_star, Kind, TyCon, TyConInfo, TyConVariant,
        TypeNode,
    },
};
use crate::constants::{
    TraverserWorkType, ARRAY_CAP_IDX, ARRAY_NAME, ARRAY_SIZE_IDX, ARRAY_STORAGE_ALLOC_SLACK,
    ARRAY_STORAGE_IDX, ARRAY_STORAGE_NAME, ARRAY_UNSAFE_EMPTY_NAME, ARROW_NAME, BOOL_NAME,
    BOXED_TRAIT_NAME, BOXED_TYPE_DATA_IDX, BOX_NAME, CAP_NAME, CLOSURE_CAPTURE_IDX,
    CLOSURE_FUNPTR_IDX, CONST_NAME, DESTRUCTOR_NAME, DESTRUCTOR_OBJECT_DTOR_FIELD_IDX,
    DESTRUCTOR_OBJECT_VALUE_FIELD_IDX, DYNAMIC_OBJECT_NAME, F32_NAME, F64_NAME, FFI_NAME,
    FUNCTOR_NAME, FUNC_ARGS_MAX, FUNC_NAME, I128_NAME, I16_NAME, I32_NAME, I64_NAME, I8_NAME,
    IDENTITY_NAME, IOSTATE_NAME, IO_NAME, IS_UNIQUE_VALUE_FIELD, LAZY_NAME, PTR_NAME,
    PUNCHED_ARRAY_ARRAY_IDX, PUNCHED_ARRAY_HOLE_IDX, PUNCHED_ARRAY_NAME, STD_NAME, STORAGE_BUF_IDX,
    STRING_NAME, STRUCT_GETTER_SYMBOL, STRUCT_PLUG_IN_FORCE_UNIQUE_SYMBOL, STRUCT_PLUG_IN_SYMBOL,
    STRUCT_PUNCH_FORCE_UNIQUE_SYMBOL, STRUCT_PUNCH_SYMBOL, STRUCT_SETTER_SYMBOL, TUPLE_NAME,
    TUPLE_UNBOX, U128_NAME, U16_NAME, U32_NAME, U64_NAME, U8_NAME,
};
use crate::fixstd::runtime::{
    RUNTIME_FLOAT_TO_INTEGER_OUT_OF_RANGE, RUNTIME_REALLOC, RUNTIME_SHIFT_AMOUNT_OUT_OF_RANGE,
    RUNTIME_SIGNED_OVERFLOW, RUNTIME_STOP,
};
use crate::generator::{Generator, Object};
use crate::hash::HashSource;
use crate::misc::{make_map, Map, Set};
use crate::object::{
    alloc_array_storage, build_abort_if, build_array_storage_alloc_offset,
    build_array_storage_is_aligned, build_array_value, build_capacity_check, build_elems_bytes,
    build_gep_array_elem, build_gep_within_allocation, create_obj, get_array_storage,
    get_array_storage_buf, read_alloc_offset, union_tag_value, write_alloc_offset, CapacityCheck,
    ElementBufferLayout, ObjectFieldType,
};
use crate::optimization::lambda_set::BuiltinFlow;
use crate::optimization::rename::generate_new_names;
use crate::parse::sourcefile::Span;
use crate::rc_ir::ast::{
    FieldPath, KeptSize, RangeBound, RangeCheck, RcState, RcTarget, UniqueCheckOperand,
};
use crate::rc_ir::leaf_map::boxed_leaf_paths;
use crate::rc_ir::locality::{ExtCond, ExtShape, LeafCond};
use crate::rc_ir::provenance::{sole_origin, LeafOrigin, Provenance};
use crate::tbaa::MemoryRegion;
use crate::uniqueness_trace::{ReplacedPart, UniquenessCheck};
use inkwell::attributes::AttributeLoc;
use inkwell::types::IntType;
use inkwell::values::{
    ArrayValue, BasicMetadataValueEnum, BasicValue, FloatValue, FunctionValue, IntValue,
    PointerValue,
};
use inkwell::{AddressSpace, FloatPredicate, IntPredicate};
use num_bigint::{BigInt, Sign};
use serde::{Deserialize, Serialize};
use std::any::Any;
use std::iter;
use std::sync::Arc;

// Implement built-in functions, types, etc.

// The type constructors the compiler provides itself — the primitive types, the function arrow,
// `Array` and its storage, and the dynamic object — each with the kind, boxedness and document that
// a user-defined type would get from its declaration.
pub fn builtin_tycons() -> Map<TyCon, TyConInfo> {
    let mut ret = Map::default();
    // Primitive types
    ret.insert(
        TyCon::new(IOSTATE_TYPE.to_fullname()),
        TyConInfo {
            punched_from: None,
            kind: kind_star(),
            variant: TyConVariant::Primitive,
            is_unbox: true,
            tyvars: vec![],
            fields: vec![],
            source: None,
            document: Some(include_str!("../docs/std_iostate.md").to_string()),
        },
    );

    ret.insert(
        TyCon::new(PTR_TYPE.to_fullname()),
        TyConInfo {
            punched_from: None,
            kind: kind_star(),
            variant: TyConVariant::Primitive,
            is_unbox: true,
            tyvars: vec![],
            fields: vec![],
            source: None,
            document: Some("The type of pointers.".to_string()),
        },
    );
    ret.insert(
        TyCon::new(U8_TYPE.to_fullname()),
        TyConInfo {
            punched_from: None,
            kind: kind_star(),
            variant: TyConVariant::Primitive,
            is_unbox: true,
            tyvars: vec![],
            fields: vec![],
            source: None,
            document: Some("The type of 8-bit unsinged integers.".to_string()),
        },
    );
    ret.insert(
        TyCon::new(I8_TYPE.to_fullname()),
        TyConInfo {
            punched_from: None,
            kind: kind_star(),
            variant: TyConVariant::Primitive,
            is_unbox: true,
            tyvars: vec![],
            fields: vec![],
            source: None,
            document: Some("The type of 8-bit signed integers.".to_string()),
        },
    );
    ret.insert(
        TyCon::new(U16_TYPE.to_fullname()),
        TyConInfo {
            punched_from: None,
            kind: kind_star(),
            variant: TyConVariant::Primitive,
            is_unbox: true,
            tyvars: vec![],
            fields: vec![],
            source: None,
            document: Some("The type of 16-bit unsigned integers.".to_string()),
        },
    );
    ret.insert(
        TyCon::new(I16_TYPE.to_fullname()),
        TyConInfo {
            punched_from: None,
            kind: kind_star(),
            variant: TyConVariant::Primitive,
            is_unbox: true,
            tyvars: vec![],
            fields: vec![],
            source: None,
            document: Some("The type of 16-bit signed integers.".to_string()),
        },
    );
    ret.insert(
        TyCon::new(I32_TYPE.to_fullname()),
        TyConInfo {
            punched_from: None,
            kind: kind_star(),
            variant: TyConVariant::Primitive,
            is_unbox: true,
            tyvars: vec![],
            fields: vec![],
            source: None,
            document: Some("The type of 32-bit signed integers.".to_string()),
        },
    );
    ret.insert(
        TyCon::new(U32_TYPE.to_fullname()),
        TyConInfo {
            punched_from: None,
            kind: kind_star(),
            variant: TyConVariant::Primitive,
            is_unbox: true,
            tyvars: vec![],
            fields: vec![],
            source: None,
            document: Some("The type of 32-bit unsigned integers.".to_string()),
        },
    );
    ret.insert(
        TyCon::new(I64_TYPE.to_fullname()),
        TyConInfo {
            punched_from: None,
            kind: kind_star(),
            variant: TyConVariant::Primitive,
            is_unbox: true,
            tyvars: vec![],
            fields: vec![],
            source: None,
            document: Some("The type of 64-bit signed integers.".to_string()),
        },
    );
    ret.insert(
        TyCon::new(U64_TYPE.to_fullname()),
        TyConInfo {
            punched_from: None,
            kind: kind_star(),
            variant: TyConVariant::Primitive,
            is_unbox: true,
            tyvars: vec![],
            fields: vec![],
            source: None,
            document: Some("The type of 64-bit unsigned integers.".to_string()),
        },
    );
    ret.insert(
        TyCon::new(I128_TYPE.to_fullname()),
        TyConInfo {
            punched_from: None,
            kind: kind_star(),
            variant: TyConVariant::Primitive,
            is_unbox: true,
            tyvars: vec![],
            fields: vec![],
            source: None,
            document: Some("The type of 128-bit signed integers.".to_string()),
        },
    );
    ret.insert(
        TyCon::new(U128_TYPE.to_fullname()),
        TyConInfo {
            punched_from: None,
            kind: kind_star(),
            variant: TyConVariant::Primitive,
            is_unbox: true,
            tyvars: vec![],
            fields: vec![],
            source: None,
            document: Some("The type of 128-bit unsigned integers.".to_string()),
        },
    );
    ret.insert(
        TyCon::new(F32_TYPE.to_fullname()),
        TyConInfo {
            punched_from: None,
            kind: kind_star(),
            variant: TyConVariant::Primitive,
            is_unbox: true,
            tyvars: vec![],
            fields: vec![],
            source: None,
            document: Some("The type of 32-bit floating point values.".to_string()),
        },
    );
    ret.insert(
        TyCon::new(F64_TYPE.to_fullname()),
        TyConInfo {
            punched_from: None,
            kind: kind_star(),
            variant: TyConVariant::Primitive,
            is_unbox: true,
            tyvars: vec![],
            fields: vec![],
            source: None,
            document: Some("The type of 64-bit floating point values.".to_string()),
        },
    );

    // Array
    ret.insert(
        make_array_tycon(),
        TyConInfo {
            punched_from: None,
            kind: kind_arrow(kind_star(), kind_star()),
            variant: TyConVariant::Array,
            is_unbox: true,
            tyvars: vec![make_tyvar("a", &kind_star())],
            fields: vec![Field::make(
                "array_elem".to_string(), // Unused
                type_tyvar_star("a"),
                None,
            )],
            source: None,
            document: Some("The type of variable length arrays.".to_string()),
        },
    );

    // Arrow
    ret.insert(
        make_arrow_tycon(),
        TyConInfo {
            punched_from: None,
            kind: kind_arrow(kind_star(), kind_arrow(kind_star(), kind_star())),
            variant: TyConVariant::Arrow,
            is_unbox: true,
            tyvars: vec![
                make_tyvar("a", &kind_star()),
                make_tyvar("b", &kind_star()),
            ],
            fields: vec![],
            source: None,
            document: Some("`Arrow a b` represents the type of a function that takes a value of type `a` and returns a value of type `b`. Usually written as `a -> b`.".to_string()),
        },
    );

    // The func types `#Func{n}`, each applied to the types of its `n` arguments and then to the type
    // of its result (`type_func`).
    for arity in 1..=FUNC_ARGS_MAX {
        ret.insert(
            make_func_tycon(arity),
            TyConInfo {
                punched_from: None,
                kind: make_kind_fun(arity + 1),
                variant: TyConVariant::Primitive,
                is_unbox: true,
                tyvars: (0..=arity)
                    .map(|i| make_tyvar(&format!("a{}", i), &kind_star()))
                    .collect(),
                fields: vec![],
                source: None,
                document: None,
            },
        );
    }

    // Dynamic object
    ret.insert(
        make_dynamic_object_tycon(),
        TyConInfo {
            punched_from: None,
            kind: kind_star(),
            variant: TyConVariant::DynamicObject,
            is_unbox: false,
            tyvars: vec![],
            fields: vec![],
            source: None,
            document: None,
        },
    );

    // Array storage: the internal boxed object holding an array's elements.
    ret.insert(
        make_array_storage_tycon(),
        TyConInfo {
            punched_from: None,
            kind: kind_arrow(kind_star(), kind_star()),
            variant: TyConVariant::ArrayStorage,
            is_unbox: false,
            tyvars: vec![make_tyvar("a", &kind_star())],
            fields: vec![Field::make(
                "storage_elem".to_string(), // Unused
                type_tyvar_star("a"),
                None,
            )],
            source: None,
            document: None,
        },
    );

    ret
}

/// The name of a type the compiler declares: the path of its namespace and its name there. Building
/// the type's `FullName` and testing whether a `FullName` is the type both read one constant of this
/// struct.
pub struct BuiltinTypeName {
    /// The path of the namespace, the outermost name first.
    namespace: &'static [&'static str],
    /// The name of the type in that namespace.
    name: &'static str,
}

impl BuiltinTypeName {
    /// This name as a `FullName`, written with no leading `::`.
    pub fn to_fullname(&self) -> FullName {
        FullName::from_strs(self.namespace, self.name)
    }

    /// Whether `name` is this name. Same as comparing with `to_fullname()`, without building it.
    pub fn is(&self, name: &FullName) -> bool {
        name.is(self.namespace, self.name)
    }
}

/// `Std::Arrow`, the type constructor `->` of arrow types.
pub const ARROW_TYPE: BuiltinTypeName = BuiltinTypeName {
    namespace: &[STD_NAME],
    name: ARROW_NAME,
};

/// `Std::Array`.
pub const ARRAY_TYPE: BuiltinTypeName = BuiltinTypeName {
    namespace: &[STD_NAME],
    name: ARRAY_NAME,
};

/// `Std::#ArrayStorage`, the buffer an array holds its elements in.
pub const ARRAY_STORAGE_TYPE: BuiltinTypeName = BuiltinTypeName {
    namespace: &[STD_NAME],
    name: ARRAY_STORAGE_NAME,
};

/// `Std::PunchedArray`, an array with one element moved out of it.
pub const PUNCHED_ARRAY_TYPE: BuiltinTypeName = BuiltinTypeName {
    namespace: &[STD_NAME],
    name: PUNCHED_ARRAY_NAME,
};

/// `Std::#DynamicObject`.
pub const DYNAMIC_OBJECT_TYPE: BuiltinTypeName = BuiltinTypeName {
    namespace: &[STD_NAME],
    name: DYNAMIC_OBJECT_NAME,
};

/// `Std::FFI::Destructor`.
pub const DESTRUCTOR_TYPE: BuiltinTypeName = BuiltinTypeName {
    namespace: &[STD_NAME, FFI_NAME],
    name: DESTRUCTOR_NAME,
};

/// `Std::IO`.
pub const IO_TYPE: BuiltinTypeName = BuiltinTypeName {
    namespace: &[STD_NAME],
    name: IO_NAME,
};

/// `Std::IO::IOState`, the token that an `IO` action threads.
pub const IOSTATE_TYPE: BuiltinTypeName = BuiltinTypeName {
    namespace: &[STD_NAME, IO_NAME],
    name: IOSTATE_NAME,
};

/// `Std::Box`, the boxed struct wrapping one value.
pub const BOX_TYPE: BuiltinTypeName = BuiltinTypeName {
    namespace: &[STD_NAME],
    name: BOX_NAME,
};

/// `Std::Bool`.
pub const BOOL_TYPE: BuiltinTypeName = BuiltinTypeName {
    namespace: &[STD_NAME],
    name: BOOL_NAME,
};

/// `Std::String`.
pub const STRING_TYPE: BuiltinTypeName = BuiltinTypeName {
    namespace: &[STD_NAME],
    name: STRING_NAME,
};

/// `Std::Ptr`.
pub const PTR_TYPE: BuiltinTypeName = BuiltinTypeName {
    namespace: &[STD_NAME],
    name: PTR_NAME,
};

/// `Std::U8`.
pub const U8_TYPE: BuiltinTypeName = BuiltinTypeName {
    namespace: &[STD_NAME],
    name: U8_NAME,
};

/// `Std::I8`.
pub const I8_TYPE: BuiltinTypeName = BuiltinTypeName {
    namespace: &[STD_NAME],
    name: I8_NAME,
};

/// `Std::U16`.
pub const U16_TYPE: BuiltinTypeName = BuiltinTypeName {
    namespace: &[STD_NAME],
    name: U16_NAME,
};

/// `Std::I16`.
pub const I16_TYPE: BuiltinTypeName = BuiltinTypeName {
    namespace: &[STD_NAME],
    name: I16_NAME,
};

/// `Std::U32`.
pub const U32_TYPE: BuiltinTypeName = BuiltinTypeName {
    namespace: &[STD_NAME],
    name: U32_NAME,
};

/// `Std::I32`.
pub const I32_TYPE: BuiltinTypeName = BuiltinTypeName {
    namespace: &[STD_NAME],
    name: I32_NAME,
};

/// `Std::U64`.
pub const U64_TYPE: BuiltinTypeName = BuiltinTypeName {
    namespace: &[STD_NAME],
    name: U64_NAME,
};

/// `Std::I64`.
pub const I64_TYPE: BuiltinTypeName = BuiltinTypeName {
    namespace: &[STD_NAME],
    name: I64_NAME,
};

/// `Std::F32`.
pub const F32_TYPE: BuiltinTypeName = BuiltinTypeName {
    namespace: &[STD_NAME],
    name: F32_NAME,
};

/// `Std::F64`.
pub const F64_TYPE: BuiltinTypeName = BuiltinTypeName {
    namespace: &[STD_NAME],
    name: F64_NAME,
};

/// `Std::I128`.
pub const I128_TYPE: BuiltinTypeName = BuiltinTypeName {
    namespace: &[STD_NAME],
    name: I128_NAME,
};

/// `Std::U128`.
pub const U128_TYPE: BuiltinTypeName = BuiltinTypeName {
    namespace: &[STD_NAME],
    name: U128_NAME,
};

/// The name `::Std::Arrow` of the type constructor of arrow types, written as an absolute name.
pub fn make_arrow_name_abs() -> FullName {
    let mut name = ARROW_TYPE.to_fullname();
    name.set_absolute();
    name
}

/// The type constructor of arrow types: `a -> b` is this constructor applied to `a` and `b`.
pub fn make_arrow_tycon() -> TyCon {
    TyCon::new(make_arrow_name_abs())
}

pub fn make_dynamic_object_tycon() -> TyCon {
    TyCon::new(DYNAMIC_OBJECT_TYPE.to_fullname())
}

pub fn make_array_storage_tycon() -> TyCon {
    TyCon::new(ARRAY_STORAGE_TYPE.to_fullname())
}

// The `#ArrayStorage a` type for an element type `a`.
pub fn make_array_storage_ty(elem_ty: Arc<TypeNode>) -> Arc<TypeNode> {
    type_tyapp(
        type_tycon(&tycon(ARRAY_STORAGE_TYPE.to_fullname())),
        elem_ty,
    )
}

pub fn make_destructor_ty(val_ty: Arc<TypeNode>) -> Arc<TypeNode> {
    type_tyapp(type_tycon(&tycon(DESTRUCTOR_TYPE.to_fullname())), val_ty)
}

pub fn make_functor_name() -> FullName {
    FullName::from_strs(&[STD_NAME], FUNCTOR_NAME)
}

/// The name of the func type constructor taking `arity` arguments.
///
/// # Examples
/// `make_func_tycon_name(2)` is `#Func2`.
pub fn make_func_tycon_name(arity: u32) -> Name {
    format!("{}{}", FUNC_NAME, arity)
}

/// The func type constructor `Std::#Func{arity}`.
pub fn make_func_tycon(arity: u32) -> TyCon {
    TyCon::new(FullName::from_strs(
        &[STD_NAME],
        &make_func_tycon_name(arity),
    ))
}

pub fn make_array_tycon() -> TyCon {
    TyCon::new(ARRAY_TYPE.to_fullname())
}

/// The number of arguments of `tc`, when it is a func type constructor `Std::#Func{n}`.
pub fn func_tycon_arity(tc: &TyCon) -> Option<u32> {
    if !tc.name.namespace.is(&[STD_NAME]) {
        return None;
    }
    let number = tc.name.name.strip_prefix(FUNC_NAME)?;
    Some(number.parse::<u32>().unwrap())
}

pub fn make_punched_array_tycon() -> TyCon {
    TyCon::new(PUNCHED_ARRAY_TYPE.to_fullname())
}

// Make `Std::Boxed` trait.
pub fn make_boxed_trait() -> TraitId {
    TraitId::from_fullname(FullName::from_strs(&[STD_NAME], BOXED_TRAIT_NAME))
}

pub fn make_kind_fun(arity: u32) -> Arc<Kind> {
    let mut res = kind_star();
    for _ in 0..arity {
        res = kind_arrow(kind_star(), res);
    }
    res
}

// Make the `IOState` type.
pub fn make_iostate_ty() -> Arc<TypeNode> {
    type_tycon(&tycon(IOSTATE_TYPE.to_fullname()))
}

// Get Ptr type.
pub fn make_ptr_ty() -> Arc<TypeNode> {
    type_tycon(&tycon(PTR_TYPE.to_fullname()))
}

// Get U8 type.
pub fn make_u8_ty() -> Arc<TypeNode> {
    type_tycon(&tycon(U8_TYPE.to_fullname()))
}

// Get I8 type.
pub fn make_i8_ty() -> Arc<TypeNode> {
    type_tycon(&tycon(I8_TYPE.to_fullname()))
}

// Get U16 type.
pub fn make_u16_ty() -> Arc<TypeNode> {
    type_tycon(&tycon(U16_TYPE.to_fullname()))
}

// Get I16 type.
pub fn make_i16_ty() -> Arc<TypeNode> {
    type_tycon(&tycon(I16_TYPE.to_fullname()))
}

// Get I32 type.
pub fn make_i32_ty() -> Arc<TypeNode> {
    type_tycon(&tycon(I32_TYPE.to_fullname()))
}

// Get U32 type.
pub fn make_u32_ty() -> Arc<TypeNode> {
    type_tycon(&tycon(U32_TYPE.to_fullname()))
}

// Get I64 type.
pub fn make_i64_ty() -> Arc<TypeNode> {
    type_tycon(&tycon(I64_TYPE.to_fullname()))
}

// Get U64 type.
pub fn make_u64_ty() -> Arc<TypeNode> {
    type_tycon(&tycon(U64_TYPE.to_fullname()))
}

// Get I128 type.
pub fn make_i128_ty() -> Arc<TypeNode> {
    type_tycon(&tycon(I128_TYPE.to_fullname()))
}

// Get U128 type.
pub fn make_u128_ty() -> Arc<TypeNode> {
    type_tycon(&tycon(U128_TYPE.to_fullname()))
}

// Get F32 type.
pub fn make_f32_ty() -> Arc<TypeNode> {
    type_tycon(&tycon(F32_TYPE.to_fullname()))
}

// Get F64 type.
pub fn make_f64_ty() -> Arc<TypeNode> {
    type_tycon(&tycon(F64_TYPE.to_fullname()))
}

// Get Bool type.
pub fn make_bool_ty() -> Arc<TypeNode> {
    type_tycon(&tycon(BOOL_TYPE.to_fullname()))
}

// Get Array type.
pub fn make_array_ty() -> Arc<TypeNode> {
    type_tycon(&tycon(ARRAY_TYPE.to_fullname()))
}

pub fn make_punched_array_ty() -> Arc<TypeNode> {
    type_tycon(&Arc::new(make_punched_array_tycon()))
}

pub fn integral_types() -> Vec<Arc<TypeNode>> {
    vec![
        make_i8_ty(),
        make_u8_ty(),
        make_i16_ty(),
        make_u16_ty(),
        make_i32_ty(),
        make_u32_ty(),
        make_i64_ty(),
        make_u64_ty(),
        make_i128_ty(),
        make_u128_ty(),
    ]
}

pub fn floating_types() -> Vec<Arc<TypeNode>> {
    vec![make_f32_ty(), make_f64_ty()]
}

/// The `TyCon` of `Std::String`.
pub fn make_string_tycon() -> Arc<TyCon> {
    tycon(STRING_TYPE.to_fullname())
}

/// The type of `integral_types` that has that name, and `None` where none of them has it.
pub fn make_integral_ty(name: &str) -> Option<Arc<TypeNode>> {
    if name == I8_NAME {
        Some(make_i8_ty())
    } else if name == U8_NAME {
        Some(make_u8_ty())
    } else if name == I16_NAME {
        Some(make_i16_ty())
    } else if name == U16_NAME {
        Some(make_u16_ty())
    } else if name == I32_NAME {
        Some(make_i32_ty())
    } else if name == U32_NAME {
        Some(make_u32_ty())
    } else if name == I64_NAME {
        Some(make_i64_ty())
    } else if name == U64_NAME {
        Some(make_u64_ty())
    } else if name == I128_NAME {
        Some(make_i128_ty())
    } else if name == U128_NAME {
        Some(make_u128_ty())
    } else {
        None
    }
}

/// The smallest and the largest value the integral type of that name holds.
///
/// Panics where no type of `integral_types` has that name.
///
/// # Examples
/// `integral_ty_range("I8")` is `(-128, 127)`, and `integral_ty_range("U8")` is `(0, 255)`.
pub fn integral_ty_range(name: &str) -> (BigInt, BigInt) {
    if name == I8_NAME {
        (BigInt::from(i8::MIN), BigInt::from(i8::MAX))
    } else if name == U8_NAME {
        (BigInt::from(0), BigInt::from(u8::MAX))
    } else if name == I16_NAME {
        (BigInt::from(i16::MIN), BigInt::from(i16::MAX))
    } else if name == U16_NAME {
        (BigInt::from(0), BigInt::from(u16::MAX))
    } else if name == I32_NAME {
        (BigInt::from(i32::MIN), BigInt::from(i32::MAX))
    } else if name == U32_NAME {
        (BigInt::from(0), BigInt::from(u32::MAX))
    } else if name == I64_NAME {
        (BigInt::from(i64::MIN), BigInt::from(i64::MAX))
    } else if name == U64_NAME {
        (BigInt::from(0), BigInt::from(u64::MAX))
    } else if name == I128_NAME {
        (BigInt::from(i128::MIN), BigInt::from(i128::MAX))
    } else if name == U128_NAME {
        (BigInt::from(0), BigInt::from(u128::MAX))
    } else {
        panic!("Not an integral type: {}", name);
    }
}

/// The values a hexadecimal or binary literal of this integral type may name.
///
/// Such a literal writes a bit pattern, so it reaches the largest value the type's width holds:
/// `0xFF_I8` is `-1`, where a decimal `255_I8` is out of range. The low end is the type's own.
///
/// # Examples
/// `integral_ty_range_with_bit_patterns("I8")` is `(-128, 255)`, and for `"U8"` it is `(0, 255)`.
pub fn integral_ty_range_with_bit_patterns(name: &str) -> (BigInt, BigInt) {
    let (ty_min, ty_max) = integral_ty_range(name);
    // A signed type holds the values up to `2^(w-1) - 1`, so its width holds twice that and one
    // more; an unsigned type already reaches the largest value of its width.
    let width_max = if ty_min < BigInt::from(0) {
        2 * ty_max + 1
    } else {
        ty_max
    };
    (ty_min, width_max)
}

/// The floating point type of that name, and `None` where the name is neither `F32` nor `F64`.
pub fn make_floating_ty(name: &str) -> Option<Arc<TypeNode>> {
    if name == F32_NAME {
        Some(make_f32_ty())
    } else if name == F64_NAME {
        Some(make_f64_ty())
    } else {
        None
    }
}

/// The value the floating point literal `raw` takes when it is written with the type of that
/// name, read at the width of that type and widened to `f64`. Gives the report to make where the
/// type holds no finite value that large.
///
/// A decimal rounded to `F64` and then to `F32` can land one step away from the same decimal
/// rounded to `F32`, so an `F32` literal is read as an `f32`. Widening it back to `f64` is exact,
/// so the value carries the `F32` literal without loss.
///
/// Panics where `name` is neither `F32` nor `F64`.
///
/// # Examples
/// `floating_literal_value(F32_NAME, "0.1")` is `Ok(0.10000000149011612)`, and
/// `floating_literal_value(F32_NAME, "3.5e38")` is an `Err`.
pub fn floating_literal_value(name: &str, raw: &str) -> Result<f64, String> {
    // `number_lit_body_dec` admits digits, one decimal point and an optional exponent, which read
    // as a floating point number at either width.
    let val = if name == F32_NAME {
        raw.parse::<f32>().unwrap() as f64
    } else if name == F64_NAME {
        raw.parse::<f64>().unwrap()
    } else {
        panic!("Not a floating point type: {}", name);
    };
    // A literal larger than the widest finite value of its type rounds to an infinity. Every value
    // a literal spells is finite, so such a literal is out of range.
    if !val.is_finite() {
        return Err(format!(
            "The value of a floating point literal `{}` is out of range of `{}`.",
            raw, name
        ));
    }
    Ok(val)
}

/// The value the integer literal `raw` takes when it is written with the integral type of that
/// name, as the bits of that type widened to a `u128`. Gives the report to make where `raw` names
/// no integer, or names one the type does not hold.
///
/// Panics where `name` is not an integral type.
///
/// # Examples
/// `integral_literal_value(I8_NAME, "12")` is `Ok(12)`, and `integral_literal_value(I8_NAME,
/// "256")` is an `Err`.
pub fn integral_literal_value(name: &str, raw: &str) -> Result<u128, String> {
    let Some((val, radix)) = parse_integer_literal_string(raw) else {
        return Err(format!(
            "A literal string `{}` cannot be parsed as an integer.",
            raw
        ));
    };
    // A hexadecimal or binary literal writes a bit pattern, so it reaches the largest value the
    // width of its type holds. At the low end every literal stops at the minimum of its type.
    let writes_a_bit_pattern = radix == 16 || radix == 2;
    let (min, max) = if writes_a_bit_pattern {
        integral_ty_range_with_bit_patterns(name)
    } else {
        integral_ty_range(name)
    };
    if !(min <= val && val <= max) {
        let reason = if writes_a_bit_pattern && val > max {
            "does not fit in the width of"
        } else {
            "is out of range of"
        };
        return Err(format!(
            "The value of an integer literal `{}` {} `{}`.",
            raw, reason, name
        ));
    }
    // Every value in the range checked above fits in 128 bits. A negative value becomes its two's
    // complement.
    let (sign, magnitude) = val.into_parts();
    let magnitude = u128::try_from(magnitude).unwrap();
    Ok(if sign == Sign::Minus {
        magnitude.wrapping_neg()
    } else {
        magnitude
    })
}

/// Read an integer literal, written in any of the four bases with an optional sign, and return
/// its value and the base it is written in. The `e` of a decimal literal multiplies it by that
/// power of ten, and a negative exponent leaves no integer, so it gives `None`.
///
/// # Examples
/// `parse_integer_literal_string("-0xff")` is `Some((-255, 16))`, and `"123e4"` is
/// `Some((1230000, 10))`.
fn parse_integer_literal_string(raw: &str) -> Option<(BigInt, usize)> {
    if raw.len() == 0 {
        return None;
    }
    for (prefix, radix) in [("0x", 16), ("0o", 8), ("0b", 2)] {
        if let Some((digits, is_negative)) = strip_sign_and_radix_prefix(raw, prefix) {
            let val = BigInt::parse_bytes(digits.as_bytes(), radix as u32)?;
            return Some((if is_negative { -val } else { val }, radix));
        }
    }
    let num_and_exp = raw.split('e').collect::<Vec<_>>();
    if num_and_exp.len() > 2 {
        return None;
    }
    if num_and_exp.len() == 1 {
        // 'e' is not contained.
        return BigInt::parse_bytes(raw.as_bytes(), 10).map(|x| (x, 10));
    }
    assert_eq!(num_and_exp.len(), 2);
    let num = BigInt::parse_bytes(num_and_exp[0].as_bytes(), 10)?;
    let exp = BigInt::parse_bytes(num_and_exp[1].as_bytes(), 10)?;
    if exp < BigInt::from(0 as i32) {
        // Negative exponent is not allowed in integral literal.
        return None;
    }
    // Return num * 10^exp.
    let mut val = num;
    let mut i = BigInt::from(0);
    while i < exp {
        val *= 10;
        i += 1;
    }
    Some((val, 10))
}

/// The digits `raw` writes behind `prefix`, which a minus sign may precede, and whether that sign
/// is there. Gives `None` where `raw` carries another prefix.
///
/// # Examples
/// `strip_sign_and_radix_prefix("-0xff", "0x")` is `Some(("ff", true))`, and
/// `strip_sign_and_radix_prefix("12", "0x")` is `None`.
fn strip_sign_and_radix_prefix<'a>(raw: &'a str, prefix: &str) -> Option<(&'a str, bool)> {
    if let Some(digits) = raw.strip_prefix(prefix) {
        return Some((digits, false));
    }
    raw.strip_prefix('-')
        .and_then(|after_sign| after_sign.strip_prefix(prefix))
        .map(|digits| (digits, true))
}

/// The numeric type of that name, and whether it is a floating point type.
///
/// Panics where the name is that of neither an integral type (`make_integral_ty`) nor a floating
/// point type (`make_floating_ty`).
pub fn make_numeric_ty(name: &str) -> (Arc<TypeNode>, bool) {
    if let Some(integral_ty) = make_integral_ty(name) {
        return (integral_ty, false);
    }
    let floating_ty = make_floating_ty(name);
    match floating_ty {
        Some(floating_ty) => (floating_ty, true),
        None => panic!("Not a numeric type: {}", name),
    }
}

/// The type `Std::#DynamicObject`, the boxed object a closure holds its captured values in.
pub fn make_dynamic_object_ty() -> Arc<TypeNode> {
    type_tycon(&tycon(DYNAMIC_OBJECT_TYPE.to_fullname()))
}

/// The tuple type whose fields are `tys` in that order, such as `Std::Tuple2 I64 Bool`. An empty
/// `tys` gives the unit type.
pub fn make_tuple_ty(tys: Vec<Arc<TypeNode>>) -> Arc<TypeNode> {
    apply_tycon_args(&tycon(make_tuple_name_abs(tys.len() as u32)), &tys)
}

/// The name of the tuple type of `size` fields: `Std::Tuple3` for `3`.
pub fn make_tuple_name(size: u32) -> FullName {
    FullName::from_strs(&[STD_NAME], &format!("{}{}", TUPLE_NAME, size))
}

/// The name of the tuple type of `size` fields, made absolute: `::Std::Tuple3` for `3`.
pub fn make_tuple_name_abs(size: u32) -> FullName {
    let mut name = make_tuple_name(size);
    name.set_absolute();
    name
}

/// The unit type `()`, which is the tuple type of no fields.
pub fn make_unit_ty() -> Arc<TypeNode> {
    make_tuple_ty(vec![])
}

/// The unit value `()`, the tuple of no fields. Its type constructor is named by absolute path, so
/// it resolves without an `import`.
pub fn expr_unit() -> Arc<ExprNode> {
    expr_make_struct(tycon(make_tuple_name_abs(0)), vec![])
}

/// The type `Std::Lazy`, of kind `* -> *`. `Lazy a` is an alias of `() -> a`, a computation that
/// gives an `a` when it is called.
pub fn make_lazy_ty() -> Arc<TypeNode> {
    let name = FullName::from_strs(&[STD_NAME], LAZY_NAME);
    type_tycon(&tycon(name))
}

/// The type `Std::IO`, before it is applied to the type of the value the action gives.
pub fn make_io_ty() -> Arc<TypeNode> {
    type_tycon(&make_io_tycon())
}

/// The type of the function an `IO` action wraps: `Std::IOState -> (Std::IOState, res_ty)`. The
/// `IOState` threaded through it stands for the state of the computer.
pub fn make_io_runner_ty(res_ty: Arc<TypeNode>) -> Arc<TypeNode> {
    type_arrow(
        make_iostate_ty(),
        make_tuple_ty(vec![make_iostate_ty(), res_ty]),
    )
}

/// The type constructor `Std::IO`. An `IO a` is an action that gives an `a` while it acts on the
/// state of the computer.
pub fn make_io_tycon() -> Arc<TyCon> {
    tycon(IO_TYPE.to_fullname())
}

/// The type `Std::IO ()`, an action that acts and gives nothing. `Main::main` is written with
/// this type.
pub fn make_io_unit_ty() -> Arc<TypeNode> {
    type_tyapp(make_io_ty(), make_unit_ty())
}

/// The number of fields of the tuple type `name` names, and `None` where `name` is not
/// `Std::TupleN` for a number `N`.
///
/// # Examples
/// `get_tuple_n` of `Std::Tuple3` is `Some(3)`, and of `Std::Array` it is `None`.
pub fn get_tuple_n(name: &FullName) -> Option<u32> {
    if !name.namespace.is(&[STD_NAME]) {
        return None;
    }
    name.name.strip_prefix(TUPLE_NAME)?.parse::<u32>().ok()
}

/// The declaration of the tuple type of `size` fields: an unboxed struct whose fields are named
/// `0` through `size - 1`, each carrying a type variable of its own.
pub fn tuple_defn(size: u32) -> TypeDefn {
    let tyvars = (0..size)
        .map(|i| make_tyvar(&("t".to_string() + &i.to_string()), &kind_star()))
        .collect::<Vec<_>>();
    TypeDefn {
        name: make_tuple_name(size),
        tyvars: tyvars.clone(),
        value: TypeDeclValue::Struct(Struct {
            fields: (0..size)
                .map(|i| {
                    Field::make(
                        i.to_string(),
                        type_from_tyvar(tyvars[i as usize].clone()),
                        None,
                    )
                })
                .collect(),
            is_unbox: TUPLE_UNBOX,
        }),
        source: None,
        name_src: None,
    }
}

/// The constant of the integer type `int_ty` whose bits are those of `val` truncated to the width of
/// `int_ty`.
fn const_int_u128<'c>(int_ty: IntType<'c>, val: u128) -> IntValue<'c> {
    // The words are read least significant first.
    int_ty.const_int_arbitrary_precision(&[val as u64, (val >> 64) as u64])
}

/// An integer literal of the expression's type, whose value is `val` truncated to the type's width.
#[derive(Clone, Serialize, Deserialize)]
pub struct IntLitOp {
    /// The bits of the value in two's complement. The bits above the type's width are ignored.
    val: u128,
}

impl IntLitOp {
    /// The literal `value` of `I64`.
    pub fn of_i64(value: i64) -> IntLitOp {
        IntLitOp {
            val: value as u64 as u128,
        }
    }

    /// The value as an `I64`: the low 64 bits of `val`, in two's complement.
    pub fn value_as_i64(&self) -> i64 {
        self.val as u64 as i64
    }
}

#[typetag::serde]
impl BuiltinOp for IntLitOp {
    fn generate<'c, 'm>(&self, gc: &mut Generator<'c, 'm>, ty: &Arc<TypeNode>) -> Object<'c> {
        let obj = create_obj(
            ty.clone(),
            &vec![],
            None,
            gc,
            Some(&format!("int_lit_{}", self.val)),
        );
        let int_ty = ty
            .get_struct_type(gc)
            .get_field_type_at_index(0)
            .unwrap()
            .into_int_type();
        let value = const_int_u128(int_ty, self.val);
        obj.insert_field(gc, 0, value)
    }

    fn name(&self) -> String {
        format!("int({})", self.val)
    }

    fn free_vars_mut(&mut self) -> Vec<&mut FullName> {
        vec![]
    }

    /// An integer literal evaluates to a value held in a register, so a copy of it where the value
    /// is named costs what naming it costs.
    fn is_free_to_duplicate(&self) -> bool {
        true
    }

    fn result_locality(
        &self,
        result_ty: &Arc<TypeNode>,
        arg_tys: &[Arc<TypeNode>],
        type_env: &TypeEnv,
    ) -> ExtShape {
        ExtShape::fresh_holding(result_ty, arg_tys, type_env)
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

/// An integer literal of type `ty` whose value is the bits of `val` truncated to the width of `ty`.
///
/// # Examples
/// `expr_int_lit(u128::MAX, make_i8_ty(), None)` is the literal `-1_I8`.
pub fn expr_int_lit(val: u128, ty: Arc<TypeNode>, source: Option<Span>) -> Arc<ExprNode> {
    expr_builtin(Box::new(IntLitOp { val }), ty, source).global_to_absolute()
}

/// A floating-point literal of the expression's type.
#[derive(Clone, Serialize, Deserialize)]
pub struct FloatLitOp {
    val: f64,
}

#[typetag::serde]
impl BuiltinOp for FloatLitOp {
    fn generate<'c, 'm>(&self, gc: &mut Generator<'c, 'm>, ty: &Arc<TypeNode>) -> Object<'c> {
        let obj = create_obj(
            ty.clone(),
            &vec![],
            None,
            gc,
            Some(&format!("float_lit_{}", self.val)),
        );
        let float_ty = ty
            .get_struct_type(gc)
            .get_field_type_at_index(0)
            .unwrap()
            .into_float_type();
        let value = float_ty.const_float(self.val);
        obj.insert_field(gc, 0, value)
    }

    fn name(&self) -> String {
        format!("float({})", self.val)
    }

    fn free_vars_mut(&mut self) -> Vec<&mut FullName> {
        vec![]
    }

    /// A floating-point literal evaluates to a value held in a register, so a copy of it where the
    /// value is named costs what naming it costs.
    fn is_free_to_duplicate(&self) -> bool {
        true
    }

    fn result_locality(
        &self,
        result_ty: &Arc<TypeNode>,
        arg_tys: &[Arc<TypeNode>],
        type_env: &TypeEnv,
    ) -> ExtShape {
        ExtShape::fresh_holding(result_ty, arg_tys, type_env)
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

pub fn expr_float_lit(val: f64, ty: Arc<TypeNode>, source: Option<Span>) -> Arc<ExprNode> {
    expr_builtin(Box::new(FloatLitOp { val }), ty, source).global_to_absolute()
}

/// The null `Ptr`.
#[derive(Clone, Serialize, Deserialize)]
pub struct NullPtrLitOp {}

#[typetag::serde]
impl BuiltinOp for NullPtrLitOp {
    fn generate<'c, 'm>(&self, gc: &mut Generator<'c, 'm>, ty: &Arc<TypeNode>) -> Object<'c> {
        let obj = create_obj(ty.clone(), &vec![], None, gc, Some("nullptr"));
        let ptr_ty = gc.context.ptr_type(AddressSpace::from(0));
        let value = ptr_ty.const_null();
        obj.insert_field(gc, 0, value)
    }

    fn name(&self) -> String {
        "nullptr".to_string()
    }

    fn free_vars_mut(&mut self) -> Vec<&mut FullName> {
        vec![]
    }

    /// A null pointer evaluates to a value held in a register, so a copy of it where the value is
    /// named costs what naming it costs.
    fn is_free_to_duplicate(&self) -> bool {
        true
    }

    fn result_locality(
        &self,
        result_ty: &Arc<TypeNode>,
        arg_tys: &[Arc<TypeNode>],
        type_env: &TypeEnv,
    ) -> ExtShape {
        ExtShape::fresh_holding(result_ty, arg_tys, type_env)
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

pub fn expr_nullptr_lit(source: Option<Span>) -> Arc<ExprNode> {
    expr_builtin(
        Box::new(NullPtrLitOp {}),
        make_ptr_ty().set_source(source.clone()),
        source,
    )
    .global_to_absolute()
}

/// Builds the literal `true` or `false`: the `Bool` union's constructor applied to `()`, annotated
/// with `Bool`. The annotation is checked against the expected type first, so a literal used where
/// another type is expected is reported as a `Bool`, the way a number literal is. Every name is
/// absolute, so the literal resolves without an `import` at the use site.
pub fn expr_bool_lit(val: bool, source: Option<Span>) -> Arc<ExprNode> {
    let ctor = FullName::new(
        &BOOL_TYPE.to_fullname().to_namespace(),
        if val { "_true" } else { "_false" },
    );
    let value = expr_app(
        expr_var(ctor, source.clone()),
        vec![expr_unit()],
        source.clone(),
    );
    expr_tyanno(value, make_bool_ty(), source).global_to_absolute()
}

/// An `Array` of `elements`, whose storage is a constant in the program's data. Arrays of equal
/// elements name one storage.
///
/// # Arguments
/// * `elem_ty` - The type of the elements, which holds no boxed part.
/// * `elements` - The elements, each of the type `elem_ty` is embedded as.
/// * `contents` - What the elements are made from: two arrays of equal `elem_ty` and `contents` hold
///   equal `elements`.
pub fn make_array_of_global_storage<'c, 'm>(
    gc: &mut Generator<'c, 'm>,
    elem_ty: Arc<TypeNode>,
    elements: ArrayValue<'c>,
    contents: &HashSource,
) -> Object<'c> {
    let storage_ptr = gc.add_global_array_storage(&elem_ty, elements, contents);
    let len = gc
        .context
        .i64_type()
        .const_int(elements.get_type().len() as u64, false);
    build_array_value(
        gc,
        type_tyapp(make_array_ty(), elem_ty),
        storage_ptr.as_basic_value_enum(),
        len,
        len,
        "array@make_array_of_global_storage",
    )
}

/// The provenance of an array `make_array_of_global_storage` builds. The storage is a constant the
/// whole program shares, so its sharing is unknown wherever the array is read, and a write into its
/// elements copies it first.
fn global_storage_array_prov(array_ty: &Arc<TypeNode>, type_env: &TypeEnv) -> Provenance {
    Provenance::uniform(array_ty, type_env, LeafOrigin::Unknown)
}

/// The locality of an array `make_array_of_global_storage` builds. The storage is
/// `RefcntState::GLOBAL`, which reference counting reads as external.
fn global_storage_array_locality(array_ty: &Arc<TypeNode>, type_env: &TypeEnv) -> ExtShape {
    ExtShape::always(array_ty, type_env)
}

/// Evaluates a string literal to the `Array U8` backing a `String`: the literal's bytes plus the
/// null terminator, read out of a constant in the program's data.
#[derive(Clone, Serialize, Deserialize)]
pub struct StringBufOp {
    /// The literal's bytes, without the null terminator. Shared, so that a copy of the op costs the
    /// same however long the literal is: the optimizer copies an op wherever it copies or rewrites
    /// the expression holding it.
    string: Arc<str>,
}

#[typetag::serde]
impl BuiltinOp for StringBufOp {
    fn generate<'c, 'm>(&self, gc: &mut Generator<'c, 'm>, _ty: &Arc<TypeNode>) -> Object<'c> {
        let mut bytes = self.string.as_bytes().to_vec();
        bytes.push(0);
        let elements = gc.context.const_string(&bytes, false);
        let mut contents = HashSource::default();
        contents.push_bytes(&bytes);
        make_array_of_global_storage(gc, make_u8_ty(), elements, &contents)
    }

    fn name(&self) -> String {
        format!("string_buf(\"{}\")", self.string)
    }

    fn free_vars_mut(&mut self) -> Vec<&mut FullName> {
        vec![]
    }

    /// The array is a constant in the program's data, so a copy of the literal where the value is
    /// named costs what naming it costs.
    fn is_free_to_duplicate(&self) -> bool {
        true
    }

    fn result_prov(
        &self,
        result_ty: &Arc<TypeNode>,
        _arg_tys: &[Arc<TypeNode>],
        type_env: &TypeEnv,
    ) -> Provenance {
        global_storage_array_prov(result_ty, type_env)
    }

    fn result_locality(
        &self,
        result_ty: &Arc<TypeNode>,
        _arg_tys: &[Arc<TypeNode>],
        type_env: &TypeEnv,
    ) -> ExtShape {
        global_storage_array_locality(result_ty, type_env)
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

pub fn make_string_lit(string: String, source: Option<Span>) -> Arc<ExprNode> {
    let array_ty = make_array_ty().set_source(source.clone());
    let u8_ty = make_u8_ty().set_source(source.clone());
    let byte_array_ty = type_tyapp(array_ty, u8_ty).set_source(source.clone());
    let expr = expr_make_struct(
        make_string_tycon(),
        vec![(
            "_data".to_string(),
            expr_builtin(
                Box::new(StringBufOp {
                    string: string.into(),
                }),
                byte_array_ty,
                source.clone(),
            ),
        )],
    )
    .set_source(source)
    .global_to_absolute();

    expr
}

/// The builtin operation of `Std::fix`, which computes `fix(f, x)`. It rebuilds the closure
/// `fix(f)` from the function being generated and that function's own capture, passes it to `f` as
/// the recursive `self`, and applies the result to `x`.
#[derive(Clone, Serialize, Deserialize)]
pub struct FixCombinatorOp {
    /// The variable holding the argument the recursion is applied to.
    x_name: FullName,
    /// The variable holding the recursion functional, which takes `self` and returns the recursive
    /// function.
    f_name: FullName,
    /// The variable holding the capture of the function being generated, which the rebuilt `fix(f)`
    /// closure carries so that it captures the same values.
    cap_name: FullName,
}

#[typetag::serde]
impl BuiltinOp for FixCombinatorOp {
    /// This op applies an operand: `f` is applied to build the fixed point, and the result of that is applied to `x`.
    fn applies_a_function_operand(&self) -> bool {
        true
    }

    fn generate<'c, 'm>(&self, gc: &mut Generator<'c, 'm>, ty: &Arc<TypeNode>) -> Object<'c> {
        self.generate_tail(gc, ty, false).unwrap()
    }

    fn generate_tail<'c, 'm>(
        &self,
        gc: &mut Generator<'c, 'm>,
        _ty: &Arc<TypeNode>,

        tail: bool,
    ) -> Option<Object<'c>> {
        // Get arguments
        let x = gc.get_scoped_obj(&self.x_name);
        let f = gc.get_scoped_obj(&self.f_name);

        // Create "fix(f)" closure.
        let fixf_ty = f.ty.get_lambda_dst();
        let fixf = create_obj(fixf_ty.clone(), &vec![], None, gc, Some("fix(f)"));
        let fixf_funptr = gc.current_function().as_global_value().as_pointer_value();
        let fixf = fixf.insert_field(gc, CLOSURE_FUNPTR_IDX, fixf_funptr);
        let cap_obj = gc.get_scoped_obj(&self.cap_name);
        let cap_obj_ptr = cap_obj.value(gc);
        let fixf = fixf.insert_field(gc, CLOSURE_CAPTURE_IDX, cap_obj_ptr);

        let f_fixf = gc.apply_lambda(f, vec![fixf], false).unwrap();
        gc.apply_lambda(f_fixf, vec![x], tail)
    }

    fn name(&self) -> String {
        format!(
            "fix({}, {}, {})",
            self.f_name.to_string(),
            self.x_name.to_string(),
            self.cap_name.to_string()
        )
    }

    fn free_vars_mut(&mut self) -> Vec<&mut FullName> {
        vec![&mut self.x_name, &mut self.f_name, &mut self.cap_name]
    }

    fn result_locality(
        &self,
        result_ty: &Arc<TypeNode>,
        _arg_tys: &[Arc<TypeNode>],
        type_env: &TypeEnv,
    ) -> ExtShape {
        // The result comes out of calling a function operand, whose body may return a global.
        ExtShape::always(result_ty, type_env)
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

fn fix_body(b: &str, f: &str, x: &str) -> Arc<ExprNode> {
    let f_name = FullName::local(f);
    let x_name = FullName::local(x);
    let cap_name = FullName::local(CAP_NAME);
    expr_builtin(
        Box::new(FixCombinatorOp {
            x_name,
            f_name,
            cap_name,
        }),
        type_tyvar_star(b),
        None,
    )
}

// fix = \f: ((a -> b) -> (a -> b)) -> \x: a -> fix_body(b, f, x): b
pub fn fix() -> (Arc<ExprNode>, QualType) {
    let expr = expr_abs(
        vec![var_local("f")],
        expr_abs(vec![var_local("x")], fix_body("b", "f", "x"), None),
        None,
    );
    let fixed_ty = type_arrow(type_tyvar_star("a"), type_tyvar_star("b"));
    let qual_ty = QualType::from_type(type_arrow(
        type_arrow(fixed_ty.clone(), fixed_ty.clone()),
        fixed_ty,
    ));
    (expr, qual_ty)
}

/// Converts an integer to another integer type, truncating it to the target width or widening it by
/// sign- or zero-extension. The target type is the one the operation is generated at.
#[derive(Clone, Serialize, Deserialize)]
pub struct CastIntegralOp {
    /// The local binding holding the value to convert.
    from_name: FullName,
    /// Whether the source type is a signed integer, which decides whether widening sign-extends or
    /// zero-extends.
    is_source_signed: bool,
    /// Whether the target type is a signed integer.
    is_target_signed: bool,
}

#[typetag::serde]
impl BuiltinOp for CastIntegralOp {
    fn generate<'c, 'm>(&self, gc: &mut Generator<'c, 'm>, to_ty: &Arc<TypeNode>) -> Object<'c> {
        // Get value
        let from_val = gc.get_scoped_obj_field(&self.from_name, 0).into_int_value();

        // Get target type.
        let to_int_ty = to_ty
            .get_struct_type(gc)
            .get_field_type_at_index(0)
            .unwrap()
            .into_int_type();

        // Perform cast.
        let to_val = gc
            .builder()
            .build_int_cast_sign_flag(
                from_val,
                to_int_ty,
                self.is_source_signed,
                "build_int_cast_sign_flag@cast_between_integral_function",
            )
            .unwrap();

        // Return result.
        let obj = create_obj(
            to_ty.clone(),
            &vec![],
            None,
            gc,
            Some("alloca@cast_between_integral_function"),
        );
        obj.insert_field(gc, 0, to_val)
    }

    fn name(&self) -> String {
        format!(
            "cast_int[{}, {}]({})",
            self.is_source_signed,
            self.is_target_signed,
            self.from_name.to_string()
        )
    }

    fn free_vars_mut(&mut self) -> Vec<&mut FullName> {
        vec![&mut self.from_name]
    }

    fn result_locality(
        &self,
        result_ty: &Arc<TypeNode>,
        arg_tys: &[Arc<TypeNode>],
        type_env: &TypeEnv,
    ) -> ExtShape {
        ExtShape::fresh_holding(result_ty, arg_tys, type_env)
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

/// The expression and the type of a numeric cast trait member that converts from the
/// integer type `from` to the integer type `to`, such as the `Std::ToU8` member `u8` implemented
/// for `Std::I64`.
///
/// # Arguments
/// * `to_alias` - A type alias standing for `to`, which the generated documentation shows in its
///   place.
pub fn cast_between_integral_function(
    from: Arc<TypeNode>,
    to: Arc<TypeNode>,
    to_alias: Option<Arc<TypeNode>>,
) -> (Arc<ExprNode>, QualType) {
    const FROM_NAME: &str = "from";
    let from_name = FullName::local(FROM_NAME);

    let is_source_signed = from.is_signed_integer();
    let is_target_signed = to.is_signed_integer();
    let qual_ty = QualType::from_type(type_arrow(from.clone(), to_alias.unwrap_or(to.clone())));
    let expr = expr_abs(
        vec![var_local(FROM_NAME)],
        expr_builtin(
            Box::new(CastIntegralOp {
                from_name,
                is_target_signed,
                is_source_signed,
            }),
            to,
            None,
        ),
        None,
    );
    (expr, qual_ty)
}

/// Converts a floating point number to another floating point type, which is the one the operation
/// is generated at.
#[derive(Clone, Serialize, Deserialize)]
pub struct CastFloatOp {
    /// The local binding holding the value to convert.
    from_name: FullName,
}

#[typetag::serde]
impl BuiltinOp for CastFloatOp {
    fn generate<'c, 'm>(&self, gc: &mut Generator<'c, 'm>, to_ty: &Arc<TypeNode>) -> Object<'c> {
        // Get value
        let from_val = gc
            .get_scoped_obj_field(&self.from_name, 0)
            .into_float_value();

        // Get target type.
        let to_float_ty = to_ty
            .get_struct_type(gc)
            .get_field_type_at_index(0)
            .unwrap()
            .into_float_type();

        // Perform cast.
        let to_val = gc
            .builder()
            .build_float_cast(
                from_val,
                to_float_ty,
                "float_cast@cast_between_float_function",
            )
            .unwrap();

        // Return result.
        let obj = create_obj(
            to_ty.clone(),
            &vec![],
            None,
            gc,
            Some("alloca@cast_between_float_function"),
        );
        obj.insert_field(gc, 0, to_val)
    }

    fn name(&self) -> String {
        format!("cast_float({})", self.from_name.to_string())
    }

    fn free_vars_mut(&mut self) -> Vec<&mut FullName> {
        vec![&mut self.from_name]
    }

    fn result_locality(
        &self,
        result_ty: &Arc<TypeNode>,
        arg_tys: &[Arc<TypeNode>],
        type_env: &TypeEnv,
    ) -> ExtShape {
        ExtShape::fresh_holding(result_ty, arg_tys, type_env)
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

/// The expression and the type of a numeric cast trait member that converts from the
/// floating-point type `from` to the floating-point type `to`, such as the `Std::ToF64` member
/// `f64` implemented for `Std::F32`.
///
/// # Arguments
/// * `to_alias` - A type alias standing for `to`, which the generated documentation shows in its
///   place.
pub fn cast_between_float_function(
    from: Arc<TypeNode>,
    to: Arc<TypeNode>,
    to_alias: Option<Arc<TypeNode>>,
) -> (Arc<ExprNode>, QualType) {
    const FROM_NAME: &str = "from";
    let qual_ty = QualType::from_type(type_arrow(from.clone(), to_alias.unwrap_or(to.clone())));
    let expr = expr_abs(
        vec![var_local(FROM_NAME)],
        expr_builtin(
            Box::new(CastFloatOp {
                from_name: FullName::local(FROM_NAME),
            }),
            to,
            None,
        ),
        None,
    );
    (expr, qual_ty)
}

/// Converts an integer to a floating point number of the type the operation is generated at.
#[derive(Clone, Serialize, Deserialize)]
pub struct CastIntToFloatOp {
    /// The local binding holding the value to convert.
    from_name: FullName,
    /// Whether the source type is a signed integer, which decides how the bits are read.
    is_signed: bool,
}

#[typetag::serde]
impl BuiltinOp for CastIntToFloatOp {
    fn generate<'c, 'm>(&self, gc: &mut Generator<'c, 'm>, to_ty: &Arc<TypeNode>) -> Object<'c> {
        // Get value
        let from_val = gc.get_scoped_obj_field(&self.from_name, 0).into_int_value();

        // Get target type.
        let to_float_ty = to_ty
            .get_struct_type(gc)
            .get_field_type_at_index(0)
            .unwrap()
            .into_float_type();

        // Perform cast.
        let to_val = if self.is_signed {
            gc.builder().build_signed_int_to_float(
                from_val,
                to_float_ty,
                "signed_int_to_float@cast_int_to_float_function",
            )
        } else {
            gc.builder().build_unsigned_int_to_float(
                from_val,
                to_float_ty,
                "unsigned_int_to_float@cast_int_to_float_function",
            )
        }
        .unwrap();

        // Return result.
        let obj = create_obj(
            to_ty.clone(),
            &vec![],
            None,
            gc,
            Some("alloca@cast_int_to_float_function"),
        );
        obj.insert_field(gc, 0, to_val)
    }

    fn name(&self) -> String {
        format!(
            "cast_int_to_float[{}]({})",
            self.is_signed,
            self.from_name.to_string()
        )
    }

    fn free_vars_mut(&mut self) -> Vec<&mut FullName> {
        vec![&mut self.from_name]
    }

    fn result_locality(
        &self,
        result_ty: &Arc<TypeNode>,
        arg_tys: &[Arc<TypeNode>],
        type_env: &TypeEnv,
    ) -> ExtShape {
        ExtShape::fresh_holding(result_ty, arg_tys, type_env)
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

/// The expression and the type of a numeric cast trait member that converts from the
/// integer type `from` to the floating-point type `to`, such as the `Std::ToF64` member `f64`
/// implemented for `Std::I64`.
pub fn cast_int_to_float_function(
    from: Arc<TypeNode>,
    to: Arc<TypeNode>,
) -> (Arc<ExprNode>, QualType) {
    const FROM_NAME: &str = "from";
    let is_signed = from.is_signed_integer();

    let qual_ty = QualType::from_type(type_arrow(from.clone(), to.clone()));
    let expr = expr_abs(
        vec![var_local(FROM_NAME)],
        expr_builtin(
            Box::new(CastIntToFloatOp {
                from_name: FullName::local(FROM_NAME),
                is_signed,
            }),
            to,
            None,
        ),
        None,
    );
    (expr, qual_ty)
}

/// `value` rounded towards zero and converted to the integer type `to_int_ty`, with a value beyond
/// an end of that type's range brought to that end and a NaN brought to zero.
///
/// `fptosi` and `fptoui` answer `poison` where the rounded value does not fit the target type, and
/// a `poison` is a permission to take any value, so two readers of one conversion may take
/// different answers from it. The saturating intrinsics answer one value at every input.
fn build_saturating_float_to_int<'c, 'm>(
    gc: &mut Generator<'c, 'm>,
    value: FloatValue<'c>,
    to_int_ty: IntType<'c>,
    is_signed: bool,
) -> IntValue<'c> {
    let intrinsic_name = if is_signed {
        "llvm.fptosi.sat"
    } else {
        "llvm.fptoui.sat"
    };
    let intrinsic =
        gc.intrinsic_function(intrinsic_name, &[to_int_ty.into(), value.get_type().into()]);
    gc.builder()
        .build_call(
            intrinsic,
            &[value.into()],
            "float_to_int@cast_float_to_int_function",
        )
        .unwrap()
        .try_as_basic_value()
        .expect_basic("a saturating float-to-integer intrinsic answers an integer")
        .into_int_value()
}

/// Emit the check that stops the program where rounding `value` towards zero leaves a value outside
/// the range of the integer type `to_int_ty`, which is where the conversion has no answer in that
/// type, and where a NaN reaches it.
///
/// The check rounds before it compares, because the conversion does: `-128.5` becomes `-128`, which
/// `I8` holds, so a check reading the value before rounding would stop a program the conversion
/// answers.
///
/// The bounds are the powers of two just outside the range rather than the values at its ends.
/// `I64::maximum` has no exact form in `F64`, so a bound built from it would be rounded to `2^63`
/// and let the value that reaches it past the check. A power of two up to `2^127` is exact in both
/// floating-point types, and every value the range holds lies below the one the check compares
/// against. The one bound past that, `2^128` above `U128`, is exact in `F64` and rounds to infinity
/// in `F32`. Every finite `F32` lies below `2^128`, so for `F32` the upper bound stops only the
/// infinity, the one value above the range.
fn build_float_to_int_range_check<'c, 'm>(
    gc: &mut Generator<'c, 'm>,
    value: FloatValue<'c>,
    to_int_ty: IntType<'c>,
    from_ty: &Arc<TypeNode>,
    to_ty: &Arc<TypeNode>,
    is_signed: bool,
) {
    let float_ty = value.get_type();
    let truncate_fn = gc.intrinsic_function("llvm.trunc", &[float_ty.into()]);
    let truncated = gc
        .builder()
        .build_call(
            truncate_fn,
            &[value.into()],
            "truncated@cast_float_to_int_function",
        )
        .unwrap()
        .try_as_basic_value()
        .expect_basic("`llvm.trunc` answers a floating-point value")
        .into_float_value();

    let width = to_int_ty.get_bit_width() as i32;
    assert!(
        width <= 128,
        "a bound of the range is a power of two that `F64` holds exactly, which reaches as far as \
         `2^128`; this integer type is {} bits wide",
        width
    );
    let (lower, upper) = if is_signed {
        (-2f64.powi(width - 1), 2f64.powi(width - 1))
    } else {
        (0f64, 2f64.powi(width))
    };
    // `UGE` holds of a NaN too, which is the other input the conversion has no answer for.
    let above_range = gc
        .builder()
        .build_float_compare(
            FloatPredicate::UGE,
            truncated,
            float_ty.const_float(upper),
            "above_range@cast_float_to_int_function",
        )
        .unwrap();
    let below_range = gc
        .builder()
        .build_float_compare(
            FloatPredicate::OLT,
            truncated,
            float_ty.const_float(lower),
            "below_range@cast_float_to_int_function",
        )
        .unwrap();
    let out_of_range = gc
        .builder()
        .build_or(
            above_range,
            below_range,
            "out_of_range@cast_float_to_int_function",
        )
        .unwrap();

    let reported_conversion = format!(
        "{} to {}",
        from_ty.expect_toplevel_tycon().name.name,
        to_ty.expect_toplevel_tycon().name.name
    );
    let reported_conversion_ptr = gc
        .add_global_string(&reported_conversion)
        .as_pointer_value();
    // The report takes the value as a `double`, which holds every `F32` without rounding.
    let reported_value = gc
        .builder()
        .build_float_cast(
            value,
            gc.context.f64_type(),
            "reported_value@cast_float_to_int_function",
        )
        .unwrap();
    build_abort_if(
        gc,
        out_of_range,
        RUNTIME_FLOAT_TO_INTEGER_OUT_OF_RANGE,
        &[reported_conversion_ptr.into(), reported_value.into()],
        "float_to_integer_out_of_range",
    );
}

/// Evaluates the `Std::ToI64` member `i64` implemented for `Std::F64`, and the other conversions
/// from a floating-point type to an integer type: the value rounded towards zero.
///
/// A value whose rounded form lies beyond an end of the target type's range gives that end, and a
/// NaN gives zero, so every input gives one value of the target type;
/// `--check-integer-operations` stops the program on an input outside the range.
#[derive(Clone, Serialize, Deserialize)]
pub struct CastFloatToIntOp {
    /// The local binding holding the value to convert.
    from_name: FullName,
    /// Whether the target type is a signed integer, which decides the range the value is brought
    /// into and how the bits are written.
    is_signed: bool,
}

#[typetag::serde]
impl BuiltinOp for CastFloatToIntOp {
    fn generate<'c, 'm>(&self, gc: &mut Generator<'c, 'm>, to_ty: &Arc<TypeNode>) -> Object<'c> {
        // Get value. The object carries the Fix type of the source, which the report names.
        let from_obj = gc.get_scoped_obj(&self.from_name);
        let from_ty = from_obj.ty.clone();
        let from_val = from_obj.extract_field(gc, 0).into_float_value();

        // Get target type.
        let to_int_ty = to_ty
            .get_struct_type(gc)
            .get_field_type_at_index(0)
            .unwrap()
            .into_int_type();

        // The check reads the value the program wrote, so it stands ahead of the conversion: the
        // conversion brings a value outside the range to the end of it, and a check behind it would
        // read that end rather than the value the program wrote.
        if gc.config.checks_integer_operations() {
            build_float_to_int_range_check(
                gc,
                from_val,
                to_int_ty,
                &from_ty,
                to_ty,
                self.is_signed,
            );
        }

        // Perform cast.
        let to_val = build_saturating_float_to_int(gc, from_val, to_int_ty, self.is_signed);

        // Return result.
        let obj = create_obj(
            to_ty.clone(),
            &vec![],
            None,
            gc,
            Some("alloca@cast_float_to_int_function"),
        );
        obj.insert_field(gc, 0, to_val)
    }

    fn name(&self) -> String {
        format!(
            "cast_float_to_int[{}]({})",
            self.is_signed,
            self.from_name.to_string()
        )
    }

    fn free_vars_mut(&mut self) -> Vec<&mut FullName> {
        vec![&mut self.from_name]
    }

    fn result_locality(
        &self,
        result_ty: &Arc<TypeNode>,
        arg_tys: &[Arc<TypeNode>],
        type_env: &TypeEnv,
    ) -> ExtShape {
        ExtShape::fresh_holding(result_ty, arg_tys, type_env)
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

/// The expression and the type of a numeric cast trait member that converts from the
/// floating-point type `from` to the integer type `to`, such as the `Std::ToI64` member `i64`
/// implemented for `Std::F64`.
pub fn cast_float_to_int_function(
    from: Arc<TypeNode>,
    to: Arc<TypeNode>,
) -> (Arc<ExprNode>, QualType) {
    const FROM_NAME: &str = "from";
    let is_signed = to.is_signed_integer();

    let qual_ty = QualType::from_type(type_arrow(from.clone(), to.clone()));
    let expr = expr_abs(
        vec![var_local(FROM_NAME)],
        expr_builtin(
            Box::new(CastFloatToIntOp {
                from_name: FullName::local(FROM_NAME),
                is_signed,
            }),
            to,
            None,
        ),
        None,
    );
    (expr, qual_ty)
}

/// The name of the standard-library value `shift_function` builds: `shift_left` when `is_left`
/// holds, and `shift_right` when it does not.
fn shift_function_name(is_left: bool) -> &'static str {
    if is_left {
        "shift_left"
    } else {
        "shift_right"
    }
}

/// `amount` with every bit above the width of its own type cleared, which is the shift amount
/// `shl`, `lshr` and `ashr` are defined on.
///
/// Those instructions answer `poison` when the amount reaches the width of the value, and a
/// `poison` is a permission to take any value, so two readers of one shift may take different
/// answers from it. Masking the amount puts it below the width, which is what makes the shift
/// answer one value.
///
/// The machine's own shift instruction masks the amount by the width of the *register* holding it,
/// so this `and` survives into the generated code only where the register is wider than the type —
/// `I8` and `I16`, and their unsigned siblings — and only for an amount that is not a constant.
///
/// # Examples
/// An amount of 64 shifting an `I64` is masked to 0, and an amount of 8 shifting an `I8` to 0.
fn mask_shift_amount_to_width<'c, 'm>(
    gc: &mut Generator<'c, 'm>,
    amount: IntValue<'c>,
) -> IntValue<'c> {
    let width = amount.get_type().get_bit_width();
    // Clearing the bits above the width is taking the amount modulo the width, which the mask
    // `width - 1` performs for a width that is a power of two. Every integer type of `Std` has one.
    assert!(
        width.is_power_of_two(),
        "The width {} of a shifted integer type is not a power of two",
        width
    );
    let mask = amount.get_type().const_int(width as u64 - 1, false);
    gc.builder()
        .build_and(amount, mask, "shift_amount@shift_function")
        .unwrap()
}

/// Emit the check that ends the program when `amount` is outside the range a shift of `ty` is
/// defined on: at least zero, and less than the width of `ty`.
///
/// The comparison reads `amount` as unsigned, so one comparison catches a negative amount too:
/// read that way, every negative number is above every width.
///
/// # Arguments
/// * `is_left` — whether the shift the amount belongs to moves the value towards its greatest bit,
///   which is what the report names.
///
/// # Examples
/// `Std::I64::shift_left` reaching this with an amount of 64 ends the program with
/// `Shift amount outside the width of the type: I64 shift_left, with 64`.
fn build_shift_amount_check<'c, 'm>(
    gc: &mut Generator<'c, 'm>,
    amount: IntValue<'c>,
    ty: &Arc<TypeNode>,
    is_left: bool,
) {
    let width = amount.get_type().get_bit_width();
    let out_of_range = gc
        .builder()
        .build_int_compare(
            IntPredicate::UGE,
            amount,
            amount.get_type().const_int(width as u64, false),
            "shift_amount_out_of_range",
        )
        .unwrap();
    build_abort_on_integer_operation(
        gc,
        out_of_range,
        ty,
        shift_function_name(is_left),
        RUNTIME_SHIFT_AMOUNT_OUT_OF_RANGE,
        &[amount],
        "shift_amount",
    );
}

/// Evaluates `Std::I64::shift_left` and `Std::I64::shift_right`, and the same values of the other
/// integer types: the value with its bits moved by the given number of places.
///
/// A right shift of a signed type fills the vacated places with the sign bit, and every other shift
/// fills them with zeros. The number of places is taken modulo the width of the type in bits, so
/// every count gives one value of that type; `--check-integer-operations` stops the program on a
/// count outside that range.
#[derive(Clone, Serialize, Deserialize)]
pub struct ShiftOp {
    /// The local binding holding the value to shift.
    value_name: FullName,
    /// The local binding holding the amount, in bits, to shift by.
    amount_name: FullName,
    /// Whether the bits move towards the more significant end.
    is_left: bool,
}

#[typetag::serde]
impl BuiltinOp for ShiftOp {
    fn generate<'c, 'm>(&self, gc: &mut Generator<'c, 'm>, ty: &Arc<TypeNode>) -> Object<'c> {
        // Get value
        let val = gc
            .get_scoped_obj_field(&self.value_name, 0)
            .into_int_value();
        let amount = gc
            .get_scoped_obj_field(&self.amount_name, 0)
            .into_int_value();

        let is_signed = ty.is_signed_integer();

        // The check reads the amount the program wrote, so it stands ahead of the mask: masking
        // first would put every amount inside the width and leave the check unable to fire.
        if gc.config.checks_integer_operations() {
            build_shift_amount_check(gc, amount, ty, self.is_left);
        }
        // The masked amount shadows the amount the program wrote, so the shift below reaches the
        // masked amount alone.
        let amount = mask_shift_amount_to_width(gc, amount);

        // Perform shift operation.
        let shifted = if self.is_left {
            gc.builder()
                .build_left_shift(val, amount, "left_shift@shift_function")
                .unwrap()
        } else {
            gc.builder()
                .build_right_shift(val, amount, is_signed, "right_shift@shift_function")
                .unwrap()
        };

        // Return result.
        let obj = create_obj(ty.clone(), &vec![], None, gc, Some("alloca@shift_function"));
        obj.insert_field(gc, 0, shifted)
    }

    fn name(&self) -> String {
        format!(
            "{}({}, {})",
            shift_function_name(self.is_left),
            self.value_name.to_string(),
            self.amount_name.to_string()
        )
    }

    fn free_vars_mut(&mut self) -> Vec<&mut FullName> {
        vec![&mut self.value_name, &mut self.amount_name]
    }

    fn result_locality(
        &self,
        result_ty: &Arc<TypeNode>,
        arg_tys: &[Arc<TypeNode>],
        type_env: &TypeEnv,
    ) -> ExtShape {
        ExtShape::fresh_holding(result_ty, arg_tys, type_env)
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

/// `val` shifted by `n` bits, towards the more significant end when `is_left` holds and towards the
/// less significant end otherwise.
/// Type: ty -> ty -> ty
///
/// The number of bits is the first argument and the value the second, which is what makes
/// `v.shift_left(bits)` move the bits of `v`.
pub fn shift_function(ty: Arc<TypeNode>, is_left: bool) -> (Arc<ExprNode>, QualType) {
    const VALUE_NAME: &str = "val";
    const AMOUNT_NAME: &str = "amount";

    let qual_ty = QualType::from_type(type_arrow(ty.clone(), type_arrow(ty.clone(), ty.clone())));
    let expr = expr_abs(
        vec![var_local(AMOUNT_NAME)],
        expr_abs(
            vec![var_local(VALUE_NAME)],
            expr_builtin(
                Box::new(ShiftOp {
                    value_name: FullName::local(VALUE_NAME),
                    amount_name: FullName::local(AMOUNT_NAME),
                    is_left,
                }),
                ty,
                None,
            ),
            None,
        ),
        None,
    );
    (expr, qual_ty)
}

/// A way of combining the corresponding bits of two integers into one bit.
#[derive(Clone, Copy, Serialize, Deserialize)]
pub enum BitOperationType {
    /// The result bit is set where exactly one of the two operands has the bit set.
    Xor,
    /// The result bit is set where either operand has the bit set.
    Or,
    /// The result bit is set where both operands have the bit set.
    And,
}

impl BitOperationType {
    pub fn to_string(&self) -> String {
        match self {
            BitOperationType::Xor => "xor",
            BitOperationType::Or => "or",
            BitOperationType::And => "and",
        }
        .to_string()
    }
}

/// Evaluates `Std::I64::bit_and`, `Std::I64::bit_or` and `Std::I64::bit_xor`, and the same values
/// of the other integer types: the two operands combined bit by bit.
#[derive(Clone, Serialize, Deserialize)]
pub struct BitwiseOp {
    /// The local binding holding the left operand.
    lhs_name: FullName,
    /// The local binding holding the right operand.
    rhs_name: FullName,
    /// How the corresponding bits of the two operands are combined.
    op_type: BitOperationType,
}

#[typetag::serde]
impl BuiltinOp for BitwiseOp {
    fn generate<'c, 'm>(&self, gc: &mut Generator<'c, 'm>, ty: &Arc<TypeNode>) -> Object<'c> {
        // Get value
        let lhs = gc.get_scoped_obj_field(&self.lhs_name, 0).into_int_value();
        let rhs = gc.get_scoped_obj_field(&self.rhs_name, 0).into_int_value();

        // Combine the bits.
        let val = match self.op_type {
            BitOperationType::Xor => gc
                .builder()
                .build_xor(lhs, rhs, "xor@bitwise_operation_function")
                .unwrap(),
            BitOperationType::Or => gc
                .builder()
                .build_or(lhs, rhs, "or@bitwise_operation_function")
                .unwrap(),
            BitOperationType::And => gc
                .builder()
                .build_and(lhs, rhs, "and@bitwise_operation_function")
                .unwrap(),
        };

        // Return result.
        let obj = create_obj(
            ty.clone(),
            &vec![],
            None,
            gc,
            Some("alloca@bitwise_operation_function"),
        );
        obj.insert_field(gc, 0, val)
    }

    fn name(&self) -> String {
        format!(
            "bit_{}({}, {})",
            self.op_type.to_string(),
            self.lhs_name.to_string(),
            self.rhs_name.to_string()
        )
    }

    fn free_vars_mut(&mut self) -> Vec<&mut FullName> {
        vec![&mut self.lhs_name, &mut self.rhs_name]
    }

    fn result_locality(
        &self,
        result_ty: &Arc<TypeNode>,
        arg_tys: &[Arc<TypeNode>],
        type_env: &TypeEnv,
    ) -> ExtShape {
        ExtShape::fresh_holding(result_ty, arg_tys, type_env)
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

/// The bits of `lhs` and `rhs` combined pairwise by `op_type`.
/// Type: ty -> ty -> ty
pub fn bitwise_operation_function(
    ty: Arc<TypeNode>,
    op_type: BitOperationType,
) -> (Arc<ExprNode>, QualType) {
    const LHS_NAME: &str = "lhs";
    const RHS_NAME: &str = "rhs";

    let qual_ty = QualType::from_type(type_arrow(ty.clone(), type_arrow(ty.clone(), ty.clone())));
    let expr = expr_abs(
        vec![var_local(LHS_NAME)],
        expr_abs(
            vec![var_local(RHS_NAME)],
            expr_builtin(
                Box::new(BitwiseOp {
                    lhs_name: FullName::local(LHS_NAME),
                    rhs_name: FullName::local(RHS_NAME),
                    op_type,
                }),
                ty,
                None,
            ),
            None,
        ),
        None,
    );
    (expr, qual_ty)
}

/// An operation on the bits of one integer that `UnaryBitOp` performs, answering with a value of
/// the operand's type.
#[derive(Clone, Copy, Serialize, Deserialize)]
pub enum UnaryBitOperation {
    /// Flips every bit.
    Not,
    /// Counts the zero bits above the most significant one bit.
    CountLeadingZeros,
    /// Counts the zero bits below the least significant one bit.
    CountTrailingZeros,
    /// Counts the one bits.
    CountOnes,
}

impl UnaryBitOperation {
    /// Every operation, in the order the standard library declares them.
    pub const ALL: [UnaryBitOperation; 4] = [
        UnaryBitOperation::Not,
        UnaryBitOperation::CountLeadingZeros,
        UnaryBitOperation::CountTrailingZeros,
        UnaryBitOperation::CountOnes,
    ];

    /// The name the operation has in the namespace of each integer type: `Std::I64::bit_not`.
    pub fn function_name(&self) -> &'static str {
        match self {
            UnaryBitOperation::Not => "bit_not",
            UnaryBitOperation::CountLeadingZeros => "count_leading_zeros",
            UnaryBitOperation::CountTrailingZeros => "count_trailing_zeros",
            UnaryBitOperation::CountOnes => "count_ones",
        }
    }

    /// The documentation of the operation's function in the standard library.
    pub fn document(&self) -> &'static str {
        match self {
            UnaryBitOperation::Not => include_str!("../docs/std_bit_not.md"),
            UnaryBitOperation::CountLeadingZeros => {
                include_str!("../docs/std_count_leading_zeros.md")
            }
            UnaryBitOperation::CountTrailingZeros => {
                include_str!("../docs/std_count_trailing_zeros.md")
            }
            UnaryBitOperation::CountOnes => include_str!("../docs/std_count_ones.md"),
        }
    }
}

/// Evaluates `Std::I64::bit_not`, `Std::I64::count_leading_zeros`,
/// `Std::I64::count_trailing_zeros` and `Std::I64::count_ones`, and the same functions of the other
/// integer types: the operand with every bit flipped, or a count of its bits, as a value of the
/// operand's type.
///
/// Every operand has an answer: a zero operand has as many leading and trailing zeros as its type
/// has bits.
#[derive(Clone, Serialize, Deserialize)]
pub struct UnaryBitOp {
    /// The local binding holding the operand.
    operand_name: FullName,
    /// What is done to the operand's bits.
    operation: UnaryBitOperation,
}

impl UnaryBitOp {
    /// Emits the call to the LLVM intrinsic `name`, which counts the bits of `operand` and answers
    /// with the count at the operand's type.
    ///
    /// # Arguments
    /// * `takes_zero_is_poison` - whether the intrinsic takes, after the integer, the flag that
    ///   makes a zero operand's count poison. The flag passed is false, so a zero operand counts
    ///   every bit of its type.
    fn build_count<'c, 'm>(
        gc: &mut Generator<'c, 'm>,
        name: &str,
        operand: IntValue<'c>,
        takes_zero_is_poison: bool,
    ) -> IntValue<'c> {
        let intrinsic = gc.intrinsic_function(name, &[operand.get_type().into()]);
        let mut args: Vec<BasicMetadataValueEnum<'c>> = vec![operand.into()];
        if takes_zero_is_poison {
            args.push(gc.context.bool_type().const_zero().into());
        }
        gc.builder()
            .build_call(intrinsic, &args, "count@unary_bit_op")
            .unwrap()
            .try_as_basic_value()
            .expect_basic("a bit-counting intrinsic answers an integer")
            .into_int_value()
    }
}

#[typetag::serde]
impl BuiltinOp for UnaryBitOp {
    fn generate<'c, 'm>(&self, gc: &mut Generator<'c, 'm>, ty: &Arc<TypeNode>) -> Object<'c> {
        let operand = gc
            .get_scoped_obj_field(&self.operand_name, 0)
            .into_int_value();
        let val = match self.operation {
            UnaryBitOperation::Not => gc.builder().build_not(operand, "not@unary_bit_op").unwrap(),
            UnaryBitOperation::CountLeadingZeros => {
                Self::build_count(gc, "llvm.ctlz", operand, true)
            }
            UnaryBitOperation::CountTrailingZeros => {
                Self::build_count(gc, "llvm.cttz", operand, true)
            }
            UnaryBitOperation::CountOnes => Self::build_count(gc, "llvm.ctpop", operand, false),
        };
        let obj = create_obj(ty.clone(), &vec![], None, gc, Some("alloca@unary_bit_op"));
        obj.insert_field(gc, 0, val)
    }

    fn name(&self) -> String {
        format!(
            "{}({})",
            self.operation.function_name(),
            self.operand_name.to_string()
        )
    }

    fn free_vars_mut(&mut self) -> Vec<&mut FullName> {
        vec![&mut self.operand_name]
    }

    fn result_locality(
        &self,
        result_ty: &Arc<TypeNode>,
        arg_tys: &[Arc<TypeNode>],
        type_env: &TypeEnv,
    ) -> ExtShape {
        ExtShape::fresh_holding(result_ty, arg_tys, type_env)
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

/// The function performing `operation` on the bits of an integer of type `ty`.
/// Type: ty -> ty
pub fn unary_bit_function(
    ty: Arc<TypeNode>,
    operation: UnaryBitOperation,
) -> (Arc<ExprNode>, QualType) {
    const OPERAND_NAME: &str = "operand";

    let qual_ty = QualType::from_type(type_arrow(ty.clone(), ty.clone()));
    let expr = expr_abs(
        vec![var_local(OPERAND_NAME)],
        expr_builtin(
            Box::new(UnaryBitOp {
                operand_name: FullName::local(OPERAND_NAME),
                operation,
            }),
            ty,
            None,
        ),
        None,
    );
    (expr, qual_ty)
}

/// Evaluates `Std::I64::_to_bytes`, and the same function of the other numeric types: a fresh byte
/// array holding the operand in the byte order of the target.
#[derive(Clone, Serialize, Deserialize)]
pub struct NumberToBytesOp {
    /// The local binding holding the number.
    number_name: FullName,
}

#[typetag::serde]
impl BuiltinOp for NumberToBytesOp {
    fn generate<'c, 'm>(&self, gc: &mut Generator<'c, 'm>, arr_ty: &Arc<TypeNode>) -> Object<'c> {
        let number = gc.get_scoped_obj_field(&self.number_name, 0);
        let size = gc.sizeof(&number.get_type());
        let size = gc.context.i64_type().const_int(size, false);

        // A capacity of a few bytes is far within the bound the check guards.
        let storage = alloc_array_storage(gc, make_u8_ty(), size, CapacityCheck::Skip);
        let buf = storage.gep_boxed(gc, STORAGE_BUF_IDX);
        // The buffer is aligned only as far as the allocator aligns it, which can be less than the
        // number's width.
        gc.build_store(MemoryRegion::Data, buf, number)
            .set_alignment(1)
            .unwrap();

        let storage_val = storage.value(gc);
        build_array_value(
            gc,
            arr_ty.clone(),
            storage_val,
            size,
            size,
            &format!("_to_bytes({})", self.number_name.to_string()),
        )
    }

    fn name(&self) -> String {
        format!("_to_bytes({})", self.number_name.to_string())
    }

    fn free_vars_mut(&mut self) -> Vec<&mut FullName> {
        vec![&mut self.number_name]
    }

    fn result_prov(
        &self,
        result_ty: &Arc<TypeNode>,
        _arg_tys: &[Arc<TypeNode>],
        type_env: &TypeEnv,
    ) -> Provenance {
        Provenance::uniform(result_ty, type_env, LeafOrigin::Fresh)
    }

    fn result_locality(
        &self,
        result_ty: &Arc<TypeNode>,
        arg_tys: &[Arc<TypeNode>],
        type_env: &TypeEnv,
    ) -> ExtShape {
        ExtShape::fresh_holding(result_ty, arg_tys, type_env)
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

/// The bytes holding a number of type `ty`, in the byte order of the target.
/// Type: ty -> Array U8
pub fn number_to_bytes_function(ty: Arc<TypeNode>) -> (Arc<ExprNode>, QualType) {
    const NUMBER_NAME: &str = "number";

    let bytes_ty = type_tyapp(make_array_ty(), make_u8_ty());
    let qual_ty = QualType::from_type(type_arrow(ty, bytes_ty.clone()));
    let expr = expr_abs(
        vec![var_local(NUMBER_NAME)],
        expr_builtin(
            Box::new(NumberToBytesOp {
                number_name: FullName::local(NUMBER_NAME),
            }),
            bytes_ty,
            None,
        ),
        None,
    );
    (expr, qual_ty)
}

/// Evaluates `Std::I64::_unsafe_from_bytes_size_unchecked`, and the same function of the other
/// numeric types: the number the first bytes of a byte array hold, in the byte order of the target.
#[derive(Clone, Serialize, Deserialize)]
pub struct NumberFromBytesOp {
    /// The local binding holding the byte array. The caller must ensure that the array holds at
    /// least as many bytes as the number takes.
    bytes_name: FullName,
}

#[typetag::serde]
impl BuiltinOp for NumberFromBytesOp {
    fn generate<'c, 'm>(&self, gc: &mut Generator<'c, 'm>, ty: &Arc<TypeNode>) -> Object<'c> {
        let bytes = gc.get_scoped_obj_noretain(&self.bytes_name);
        let buf = get_array_storage_buf(gc, &bytes);
        let number_ty = ty.get_struct_type(gc).get_field_type_at_index(0).unwrap();
        let number = gc.build_load(MemoryRegion::Data, number_ty, buf, "number@from_bytes");
        // The buffer is aligned only as far as the allocator aligns it, which can be less than the
        // number's width, and the bytes of a string literal can start at any address.
        number
            .as_instruction_value()
            .expect("a load is an instruction")
            .set_alignment(1)
            .unwrap();

        let obj = create_obj(ty.clone(), &vec![], None, gc, Some("alloca@from_bytes"));
        obj.insert_field(gc, 0, number)
    }

    fn name(&self) -> String {
        format!(
            "_unsafe_from_bytes_size_unchecked({})",
            self.bytes_name.to_string()
        )
    }

    fn free_vars_mut(&mut self) -> Vec<&mut FullName> {
        vec![&mut self.bytes_name]
    }

    fn borrows_operand(&self, i: usize, _arg_tys: &[Arc<TypeNode>], _type_env: &TypeEnv) -> bool {
        i == 0
    }

    fn result_locality(
        &self,
        result_ty: &Arc<TypeNode>,
        arg_tys: &[Arc<TypeNode>],
        type_env: &TypeEnv,
    ) -> ExtShape {
        ExtShape::fresh_holding(result_ty, arg_tys, type_env)
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

/// Reads the operand's bits as a number of another type of the same width, such as the bits of an
/// `F64` as a `U64`.
#[derive(Clone, Serialize, Deserialize)]
pub struct BitCastOp {
    /// The local binding holding the operand.
    operand_name: FullName,
}

#[typetag::serde]
impl BuiltinOp for BitCastOp {
    fn generate<'c, 'm>(&self, gc: &mut Generator<'c, 'm>, ty: &Arc<TypeNode>) -> Object<'c> {
        let operand = gc.get_scoped_obj_field(&self.operand_name, 0);
        let to_ty = ty.get_struct_type(gc).get_field_type_at_index(0).unwrap();
        let from_width = gc.target_data.get_bit_size(&operand.get_type());
        let to_width = gc.target_data.get_bit_size(&to_ty);
        assert_eq!(
            from_width, to_width,
            "a bit cast must keep the width: {} bits to {} bits",
            from_width, to_width
        );
        let val = gc
            .builder()
            .build_bit_cast(operand, to_ty, "bit_cast")
            .unwrap();
        let obj = create_obj(ty.clone(), &vec![], None, gc, Some("alloca@bit_cast"));
        obj.insert_field(gc, 0, val)
    }

    fn name(&self) -> String {
        format!("bit_cast({})", self.operand_name.to_string())
    }

    fn free_vars_mut(&mut self) -> Vec<&mut FullName> {
        vec![&mut self.operand_name]
    }

    fn result_locality(
        &self,
        result_ty: &Arc<TypeNode>,
        arg_tys: &[Arc<TypeNode>],
        type_env: &TypeEnv,
    ) -> ExtShape {
        ExtShape::fresh_holding(result_ty, arg_tys, type_env)
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

/// The bits of a `from` read as a `to` of the same width.
///
/// Type: `from -> to`
pub fn bit_cast_function(from: Arc<TypeNode>, to: Arc<TypeNode>) -> (Arc<ExprNode>, QualType) {
    const OPERAND_NAME: &str = "operand";
    let qual_ty = QualType::from_type(type_arrow(from, to.clone()));
    let expr = expr_abs(
        vec![var_local(OPERAND_NAME)],
        expr_builtin(
            Box::new(BitCastOp {
                operand_name: FullName::local(OPERAND_NAME),
            }),
            to,
            None,
        ),
        None,
    );
    (expr, qual_ty)
}

/// The number of type `ty` that the first bytes of a byte array hold, in the byte order of the
/// target. The array is borrowed. The caller must ensure it holds at least as many bytes as the
/// number takes.
/// Type: Array U8 -> ty
pub fn number_from_bytes_function(ty: Arc<TypeNode>) -> (Arc<ExprNode>, QualType) {
    const BYTES_NAME: &str = "bytes";

    let bytes_ty = type_tyapp(make_array_ty(), make_u8_ty());
    let qual_ty = QualType::from_type(type_arrow(bytes_ty, ty.clone()));
    let expr = expr_abs(
        vec![var_local(BYTES_NAME)],
        expr_builtin(
            Box::new(NumberFromBytesOp {
                bytes_name: FullName::local(BYTES_NAME),
            }),
            ty,
            None,
        ),
        None,
    );
    (expr, qual_ty)
}

/// Evaluates `Std::Ptr::add_offset`: the address a signed number of bytes past the given pointer.
///
/// A pointer is a number in Fix, and this is arithmetic on that number: every offset is defined,
/// including a negative one, one whose result lies outside the object the pointer points into, and
/// one whose sum wraps at the width of the address. The offset therefore goes through the integer
/// address. A `getelementptr inbounds` is `poison` once the address it computes leaves its
/// allocation, and every `getelementptr` the compiler emits is `inbounds`.
///
/// The price of the integer address is the pointer's provenance: LLVM takes a value built by
/// `inttoptr` to point into any allocation, so an access through the result may reach any object.
#[derive(Clone, Serialize, Deserialize)]
pub struct AddOffsetOp {
    /// The local binding holding the offset, in bytes.
    offset_name: FullName,
    /// The local binding holding the pointer the offset is applied to.
    ptr_name: FullName,
}

#[typetag::serde]
impl BuiltinOp for AddOffsetOp {
    fn generate<'c, 'm>(&self, gc: &mut Generator<'c, 'm>, ty: &Arc<TypeNode>) -> Object<'c> {
        let i64_ty = gc.context.i64_type();
        let ptr_ty = gc.context.ptr_type(AddressSpace::from(0));

        let offset = gc
            .get_scoped_obj_field(&self.offset_name, 0)
            .into_int_value();
        let ptr = gc
            .get_scoped_obj_field(&self.ptr_name, 0)
            .into_pointer_value();

        let address = gc
            .builder()
            .build_ptr_to_int(ptr, i64_ty, "ptr_to_int@add_offset")
            .unwrap();
        let sum = gc
            .builder()
            .build_int_add(address, offset, "add@add_offset")
            .unwrap();
        let sum_ptr = gc
            .builder()
            .build_int_to_ptr(sum, ptr_ty, "int_to_ptr@add_offset")
            .unwrap();

        let obj = create_obj(ty.clone(), &vec![], None, gc, Some("alloca@add_offset"));
        obj.insert_field(gc, 0, sum_ptr)
    }

    fn name(&self) -> String {
        format!(
            "add_offset({}, {})",
            self.offset_name.to_string(),
            self.ptr_name.to_string()
        )
    }

    fn free_vars_mut(&mut self) -> Vec<&mut FullName> {
        vec![&mut self.offset_name, &mut self.ptr_name]
    }

    fn result_locality(
        &self,
        result_ty: &Arc<TypeNode>,
        arg_tys: &[Arc<TypeNode>],
        type_env: &TypeEnv,
    ) -> ExtShape {
        ExtShape::fresh_holding(result_ty, arg_tys, type_env)
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

/// The address `offset` bytes past `ptr`, where the count is signed.
/// Type: I64 -> Ptr -> Ptr
pub fn add_offset_function() -> (Arc<ExprNode>, QualType) {
    const OFFSET_NAME: &str = "offset";
    const PTR_NAME: &str = "ptr";

    let qual_ty = QualType::from_type(type_arrow(
        make_i64_ty(),
        type_arrow(make_ptr_ty(), make_ptr_ty()),
    ));
    let expr = expr_abs(
        vec![var_local(OFFSET_NAME)],
        expr_abs(
            vec![var_local(PTR_NAME)],
            expr_builtin(
                Box::new(AddOffsetOp {
                    offset_name: FullName::local(OFFSET_NAME),
                    ptr_name: FullName::local(PTR_NAME),
                }),
                make_ptr_ty(),
                None,
            ),
            None,
        ),
        None,
    );
    (expr, qual_ty)
}

/// Evaluates `Std::Ptr::offset_from`: the distance in bytes from one pointer to another, as a
/// signed count.
///
/// A pointer is a number in Fix, and this is the difference of two such numbers: the two pointers
/// may point into different objects, the result may be negative, and the difference wraps at the
/// width of `I64`.
#[derive(Clone, Serialize, Deserialize)]
pub struct OffsetFromOp {
    /// The local binding holding the pointer the distance is measured from.
    origin_name: FullName,
    /// The local binding holding the pointer the distance is measured to.
    ptr_name: FullName,
}

#[typetag::serde]
impl BuiltinOp for OffsetFromOp {
    fn generate<'c, 'm>(&self, gc: &mut Generator<'c, 'm>, ty: &Arc<TypeNode>) -> Object<'c> {
        let i8_ty = gc.context.i8_type();

        let origin = gc
            .get_scoped_obj_field(&self.origin_name, 0)
            .into_pointer_value();
        let ptr = gc
            .get_scoped_obj_field(&self.ptr_name, 0)
            .into_pointer_value();

        // The element type fixes the unit the distance is counted in, and this answers in bytes.
        let distance = gc
            .builder()
            .build_ptr_diff(i8_ty, ptr, origin, "ptr_diff@offset_from")
            .unwrap();

        let obj = create_obj(ty.clone(), &vec![], None, gc, Some("alloca@offset_from"));
        obj.insert_field(gc, 0, distance)
    }

    fn name(&self) -> String {
        format!(
            "offset_from({}, {})",
            self.origin_name.to_string(),
            self.ptr_name.to_string()
        )
    }

    fn free_vars_mut(&mut self) -> Vec<&mut FullName> {
        vec![&mut self.origin_name, &mut self.ptr_name]
    }

    fn result_locality(
        &self,
        result_ty: &Arc<TypeNode>,
        arg_tys: &[Arc<TypeNode>],
        type_env: &TypeEnv,
    ) -> ExtShape {
        ExtShape::fresh_holding(result_ty, arg_tys, type_env)
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

/// The distance in bytes from `origin` to `ptr`, as a signed count.
/// Type: Ptr -> Ptr -> I64
pub fn offset_from_function() -> (Arc<ExprNode>, QualType) {
    const ORIGIN_NAME: &str = "origin";
    const PTR_NAME: &str = "ptr";

    let qual_ty = QualType::from_type(type_arrow(
        make_ptr_ty(),
        type_arrow(make_ptr_ty(), make_i64_ty()),
    ));
    let expr = expr_abs(
        vec![var_local(ORIGIN_NAME)],
        expr_abs(
            vec![var_local(PTR_NAME)],
            expr_builtin(
                Box::new(OffsetFromOp {
                    origin_name: FullName::local(ORIGIN_NAME),
                    ptr_name: FullName::local(PTR_NAME),
                }),
                make_i64_ty(),
                None,
            ),
            None,
        ),
        None,
    );
    (expr, qual_ty)
}

/// Evaluates `Array::_unsafe_empty_capacity_unchecked`: an array of size 0 whose storage has room
/// for the given capacity, its elements left uninitialized.
#[derive(Clone, Serialize, Deserialize)]
pub struct ArrayUnsafeEmptyOp {
    /// The local binding holding the capacity, in elements. The caller of the primitive is what
    /// establishes it is non-negative.
    capacity_name: FullName,
}

#[typetag::serde]
impl BuiltinOp for ArrayUnsafeEmptyOp {
    fn generate<'c, 'm>(&self, gc: &mut Generator<'c, 'm>, arr_ty: &Arc<TypeNode>) -> Object<'c> {
        // Get capacity
        let cap = gc
            .get_scoped_obj_field(&self.capacity_name, 0)
            .into_int_value();

        // Allocate the storage with room for `cap` elements, then build the array value
        // `{ storage, size = 0, cap }`.
        let elem_ty = arr_ty.field_types(gc.type_env())[0].clone();
        let storage = alloc_array_storage(gc, elem_ty, cap, CapacityCheck::Run);
        let storage_val = storage.value(gc);
        let size = gc.context.i64_type().const_zero();
        build_array_value(
            gc,
            arr_ty.clone(),
            storage_val,
            size,
            cap,
            &format!(
                "{ARRAY_NAME}::{ARRAY_UNSAFE_EMPTY_NAME}({})",
                self.capacity_name.to_string()
            ),
        )
    }

    fn name(&self) -> String {
        format!("array_empty({})", self.capacity_name.to_string())
    }

    fn free_vars_mut(&mut self) -> Vec<&mut FullName> {
        vec![&mut self.capacity_name]
    }

    /// The array comes back with no element.
    fn lambda_set_flow(&self, flow: &mut BuiltinFlow) {
        flow.no_other_flow(&flow.result());
    }

    fn result_prov(
        &self,
        result_ty: &Arc<TypeNode>,
        _arg_tys: &[Arc<TypeNode>],
        type_env: &TypeEnv,
    ) -> Provenance {
        Provenance::uniform(result_ty, type_env, LeafOrigin::Fresh)
    }

    fn result_locality(
        &self,
        result_ty: &Arc<TypeNode>,
        arg_tys: &[Arc<TypeNode>],
        type_env: &TypeEnv,
    ) -> ExtShape {
        ExtShape::fresh_holding(result_ty, arg_tys, type_env)
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

/// An array of size 0 whose storage holds room for `cap` elements, left uninitialized. The caller
/// must ensure `cap >= 0`.
/// Type: I64 -> Array a
pub fn array_unsafe_empty() -> (Arc<ExprNode>, QualType) {
    const CAPACITY_NAME: &str = "cap";
    const ELEM_TYPE: &str = "a";

    let elem_tyvar = type_tyvar_star(ELEM_TYPE);
    let array_ty = type_tyapp(make_array_ty(), elem_tyvar);

    let expr = expr_abs(
        vec![var_local(CAPACITY_NAME)],
        expr_builtin(
            Box::new(ArrayUnsafeEmptyOp {
                capacity_name: FullName::local(CAPACITY_NAME),
            }),
            array_ty.clone(),
            None,
        ),
        None,
    );
    let qual_ty = QualType::from_type(type_arrow(make_i64_ty(), array_ty));
    (expr, qual_ty)
}

/// The builtin operation of `Array::unsafe_get_bounds_unchecked`, which reads the element at an
/// index out of an array and retains it, leaving the array borrowed.
#[derive(Clone, Serialize, Deserialize)]
pub struct ArrayUnsafeGetBoundsUncheckedOp {
    arr_name: FullName,
    idx_name: FullName,
    /// The reference-counting state the objects this op reference-counts inside `generate` are
    /// known to be in, which those operations run under; `Unknown` has them read it.
    pub(crate) assumed_state: RcState,
    /// Whether the result is lent (`BuiltinOp::lending`): read out without a retain, while the
    /// container goes on holding it.
    pub(crate) lend: bool,
}

#[typetag::serde]
impl BuiltinOp for ArrayUnsafeGetBoundsUncheckedOp {
    fn generate<'c, 'm>(&self, gc: &mut Generator<'c, 'm>, ty: &Arc<TypeNode>) -> Object<'c> {
        // Get argments
        let array = gc.get_scoped_obj_noretain(&self.arr_name);
        let idx = gc.get_scoped_obj_field(&self.idx_name, 0).into_int_value();

        // Get array buffer
        let buf = get_array_storage_buf(gc, &array);

        // Get element
        if self.lend {
            ObjectFieldType::read_from_array_buf_noretain(gc, None, buf, ty.clone(), idx)
        } else {
            ObjectFieldType::read_from_array_buf(gc, None, buf, ty.clone(), idx, self.assumed_state)
        }
    }

    fn name(&self) -> String {
        format!(
            "array_get({}, {})",
            self.idx_name.to_string(),
            self.arr_name.to_string(),
        )
    }

    fn free_vars_mut(&mut self) -> Vec<&mut FullName> {
        vec![&mut self.arr_name, &mut self.idx_name]
    }

    /// The element read is the array's element.
    fn lambda_set_flow(&self, flow: &mut BuiltinFlow) {
        let arr = flow.operand(0);
        let elem = flow.type_arg(&arr, 0);
        flow.same(&elem, &flow.result());
    }

    fn borrows_operand(&self, i: usize, _arg_tys: &[Arc<TypeNode>], _type_env: &TypeEnv) -> bool {
        i == 0
    }

    fn operand_holding_result(
        &self,
        _arg_tys: &[Arc<TypeNode>],
        _type_env: &TypeEnv,
    ) -> Option<usize> {
        // The element is read out of the array, operand 0, which keeps holding it.
        Some(0)
    }

    fn result_locality(
        &self,
        result_ty: &Arc<TypeNode>,
        _arg_tys: &[Arc<TypeNode>],
        type_env: &TypeEnv,
    ) -> ExtShape {
        // The array is operand 0 and is a single boxed leaf, so the element comes out of it by
        // the take-out rule.
        let container = LeafCond::input_leaf(0, vec![]);
        ExtShape::uniform(result_ty, type_env, LeafCond::take_out_of(&container))
    }

    fn assuming(&self, state: RcState) -> Box<dyn BuiltinOp> {
        let mut c = self.clone();
        c.assumed_state = state;
        Box::new(c)
    }

    fn assumed_state(&self) -> RcState {
        self.assumed_state
    }

    fn lending(&self) -> Box<dyn BuiltinOp> {
        let mut c = self.clone();
        c.lend = true;
        Box::new(c)
    }

    fn lends(&self) -> bool {
        self.lend
    }

    fn internal_rc_targets(
        &self,
        _arg_tys: &[Arc<TypeNode>],
        _type_env: &TypeEnv,
    ) -> Vec<RcTarget> {
        // `read_from_array_buf` retains the element it read out, unless the element is lent.
        if self.lend {
            vec![]
        } else {
            vec![RcTarget::Result(vec![])]
        }
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

/// The element at `idx` of an array, retained for the caller, with no bounds check. The array is
/// borrowed. The caller must ensure `0 <= idx < size`.
/// Type: I64 -> Array a -> a
pub fn array_unsafe_get_bounds_unchecked() -> (Arc<ExprNode>, QualType) {
    const IDX_NAME: &str = "idx";
    const ARR_NAME: &str = "array";
    const ELEM_TYPE: &str = "a";

    let elem_tyvar = type_tyvar_star(ELEM_TYPE);
    let array_ty = type_tyapp(make_array_ty(), elem_tyvar.clone());

    let expr = expr_abs(
        vec![var_local(IDX_NAME)],
        expr_abs(
            vec![var_local(ARR_NAME)],
            expr_builtin(
                Box::new(ArrayUnsafeGetBoundsUncheckedOp {
                    assumed_state: RcState::Unknown,
                    lend: false,
                    arr_name: FullName::local(ARR_NAME),
                    idx_name: FullName::local(IDX_NAME),
                }),
                elem_tyvar.clone(),
                None,
            ),
            None,
        ),
        None,
    );

    let qual_ty = QualType::from_type(type_arrow(
        make_i64_ty(),
        type_arrow(array_ty, elem_tyvar.clone()),
    ));
    (expr, qual_ty)
}

/// The builtin operation of `Array::_unsafe_truncate_bounds_unchecked`, which lowers an array's
/// length, releasing the elements it drops.
#[derive(Clone, Serialize, Deserialize)]
pub struct ArrayTruncateBoundsUncheckedOp {
    arr_name: FullName,
    len_name: FullName,
    /// When true, clone the array first if it is shared, so the shrink lands in a uniquely owned
    /// array. Set false only where the array is statically known to be unique.
    pub(crate) force_unique: bool,
    /// The reference-counting state the object this op's declared uniqueness check tests is known
    /// to be in, which the check runs under; `Unknown` has it read the state.
    pub(crate) assumed_state: RcState,
}

#[typetag::serde]
impl BuiltinOp for ArrayTruncateBoundsUncheckedOp {
    fn generate<'c, 'm>(&self, gc: &mut Generator<'c, 'm>, _ty: &Arc<TypeNode>) -> Object<'c> {
        let array = gc.get_scoped_obj(&self.arr_name);
        let new_len = gc.get_scoped_obj_field(&self.len_name, 0).into_int_value();

        // Force the array to be unique before shrinking it in place.
        let array = force_unique_or_assert(gc, array, None, self.force_unique, self.assumed_state);

        // Release the dropped tail `[new_len, size)`, then lower the length to `new_len`. The caller
        // guarantees `0 <= new_len <= size`, so there is no size check.
        let elem_ty = array.ty.field_types(gc.type_env())[0].clone();
        let size = array.extract_field(gc, ARRAY_SIZE_IDX).into_int_value();
        let buf = get_array_storage_buf(gc, &array);
        ObjectFieldType::traverse_array_slice(
            gc,
            buf,
            new_len,
            size,
            elem_ty,
            TraverserWorkType::release(),
            self.assumed_state,
        );
        array.insert_field(gc, ARRAY_SIZE_IDX, new_len)
    }

    fn name(&self) -> String {
        format!(
            "array_truncate{}({}, {})",
            if self.force_unique { "" } else { "[unique]" },
            self.len_name.to_string(),
            self.arr_name.to_string(),
        )
    }

    fn free_vars_mut(&mut self) -> Vec<&mut FullName> {
        vec![&mut self.arr_name, &mut self.len_name]
    }

    /// The array comes back with fewer of its elements.
    fn lambda_set_flow(&self, flow: &mut BuiltinFlow) {
        flow.same(&flow.operand(0), &flow.result());
    }

    fn unique_check_operand(
        &self,
        arg_tys: &[Arc<TypeNode>],
        type_env: &TypeEnv,
    ) -> Option<UniqueCheckOperand> {
        if !self.force_unique {
            return None;
        }
        unique_check_on_boxed_leaf(0, vec![], arg_tys, type_env)
    }

    fn assuming(&self, state: RcState) -> Box<dyn BuiltinOp> {
        let mut c = self.clone();
        c.assumed_state = state;
        Box::new(c)
    }

    fn assumed_state(&self) -> RcState {
        self.assumed_state
    }

    fn assuming_unique(&self) -> Box<dyn BuiltinOp> {
        let mut c = self.clone();
        c.force_unique = false;
        Box::new(c)
    }

    fn result_prov(
        &self,
        result_ty: &Arc<TypeNode>,
        _arg_tys: &[Arc<TypeNode>],
        type_env: &TypeEnv,
    ) -> Provenance {
        Provenance::uniform(result_ty, type_env, LeafOrigin::Fresh)
    }

    fn result_locality(
        &self,
        result_ty: &Arc<TypeNode>,
        arg_tys: &[Arc<TypeNode>],
        type_env: &TypeEnv,
    ) -> ExtShape {
        ExtShape::fresh_holding(result_ty, arg_tys, type_env)
    }

    fn internal_rc_targets(&self, arg_tys: &[Arc<TypeNode>], type_env: &TypeEnv) -> Vec<RcTarget> {
        // `traverse_array_slice` releases the elements the shrink drops, whatever
        // `force_unique` says.
        let mut targets = clone_path_rc_targets(self.unique_check_operand(arg_tys, type_env));
        targets.push(RcTarget::Contents(0, vec![]));
        targets
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

/// Truncates an array to `new_len` elements, releasing the dropped tail, with an internal
/// clone-if-shared and no size check. The caller must ensure `0 <= new_len <= the array's size`.
/// Type: I64 -> Array a -> Array a
pub fn array_truncate_bounds_unchecked() -> (Arc<ExprNode>, QualType) {
    const LEN_NAME: &str = "new_len";
    const ARR_NAME: &str = "array";
    const ELEM_TYPE: &str = "a";

    let elem_tyvar = type_tyvar_star(ELEM_TYPE);
    let array_ty = type_tyapp(make_array_ty(), elem_tyvar.clone());

    let expr = expr_abs(
        vec![var_local(LEN_NAME)],
        expr_abs(
            vec![var_local(ARR_NAME)],
            expr_builtin(
                Box::new(ArrayTruncateBoundsUncheckedOp {
                    assumed_state: RcState::Unknown,
                    arr_name: FullName::local(ARR_NAME),
                    len_name: FullName::local(LEN_NAME),
                    force_unique: true,
                }),
                array_ty.clone(),
                None,
            ),
            None,
        ),
        None,
    );

    let qual_ty = QualType::from_type(type_arrow(
        make_i64_ty(),
        type_arrow(array_ty.clone(), array_ty),
    ));
    (expr, qual_ty)
}

/// The builtin operation of `Array::_unsafe_append_value_capacity_unchecked`, which fills the slots
/// past the array's length with copies of one value.
#[derive(Clone, Serialize, Deserialize)]
pub struct ArrayAppendValueCapacityUncheckedOp {
    arr_name: FullName,
    value_name: FullName,
    count_name: FullName,
    /// When true, clone the array first if it is shared, so the appended slots land in a uniquely
    /// owned array. Set false only where the array is statically known to be unique.
    pub(crate) force_unique: bool,
    /// The reference-counting state the object this op's declared uniqueness check tests is known
    /// to be in, which the check runs under; `Unknown` has it read the state.
    pub(crate) assumed_state: RcState,
}

#[typetag::serde]
impl BuiltinOp for ArrayAppendValueCapacityUncheckedOp {
    fn generate<'c, 'm>(&self, gc: &mut Generator<'c, 'm>, _ty: &Arc<TypeNode>) -> Object<'c> {
        let array = gc.get_scoped_obj(&self.arr_name);
        let value = gc.get_scoped_obj(&self.value_name);
        let count = gc
            .get_scoped_obj_field(&self.count_name, 0)
            .into_int_value();

        // Force the array to be unique before appending in place.
        let array = force_unique_or_assert(gc, array, None, self.force_unique, self.assumed_state);

        // Write `value` into the `count` uninitialized slots at the end and grow the length. The
        // caller guarantees `count >= 0` and `size + count <= capacity`.
        let size = array.extract_field(gc, ARRAY_SIZE_IDX).into_int_value();
        let buf = get_array_storage_buf(gc, &array);
        ObjectFieldType::append_value_into_array_buf(
            gc,
            buf,
            size,
            count,
            value,
            self.assumed_state,
        );
        let new_size = gc.builder().build_int_add(size, count, "new_size").unwrap();
        array.insert_field(gc, ARRAY_SIZE_IDX, new_size)
    }

    fn name(&self) -> String {
        format!(
            "array_append_value{}({}, {}, {})",
            if self.force_unique { "" } else { "[unique]" },
            self.value_name.to_string(),
            self.count_name.to_string(),
            self.arr_name.to_string(),
        )
    }

    fn free_vars_mut(&mut self) -> Vec<&mut FullName> {
        vec![
            &mut self.arr_name,
            &mut self.value_name,
            &mut self.count_name,
        ]
    }

    /// The value becomes elements of the array that comes back.
    fn lambda_set_flow(&self, flow: &mut BuiltinFlow) {
        let arr = flow.operand(0);
        flow.same(&arr, &flow.result());
        let elem = flow.type_arg(&arr, 0);
        flow.same(&elem, &flow.operand(APPEND_VALUE_ELEMENT_ARG));
    }

    fn unique_check_operand(
        &self,
        arg_tys: &[Arc<TypeNode>],
        type_env: &TypeEnv,
    ) -> Option<UniqueCheckOperand> {
        if !self.force_unique {
            return None;
        }
        unique_check_on_boxed_leaf(0, vec![], arg_tys, type_env)
    }

    fn assuming(&self, state: RcState) -> Box<dyn BuiltinOp> {
        let mut c = self.clone();
        c.assumed_state = state;
        Box::new(c)
    }

    fn assumed_state(&self) -> RcState {
        self.assumed_state
    }

    fn assuming_unique(&self) -> Box<dyn BuiltinOp> {
        let mut c = self.clone();
        c.force_unique = false;
        Box::new(c)
    }

    fn result_prov(
        &self,
        result_ty: &Arc<TypeNode>,
        _arg_tys: &[Arc<TypeNode>],
        type_env: &TypeEnv,
    ) -> Provenance {
        Provenance::uniform(result_ty, type_env, LeafOrigin::Fresh)
    }

    fn result_locality(
        &self,
        result_ty: &Arc<TypeNode>,
        arg_tys: &[Arc<TypeNode>],
        type_env: &TypeEnv,
    ) -> ExtShape {
        ExtShape::fresh_holding(result_ty, arg_tys, type_env)
    }

    fn internal_rc_targets(&self, arg_tys: &[Arc<TypeNode>], type_env: &TypeEnv) -> Vec<RcTarget> {
        // `append_value_into_array_buf` gives every filled slot its own reference to the value and
        // then consumes the operand's, whatever `force_unique` says.
        let mut targets = clone_path_rc_targets(self.unique_check_operand(arg_tys, type_env));
        targets.push(RcTarget::Operand(APPEND_VALUE_ELEMENT_ARG, vec![]));
        targets
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

/// Appends `count` copies of `value` to the end of an array, with an internal clone-if-shared and no
/// capacity check. The caller must ensure `count >= 0` and `size + count <= capacity`.
/// Type: a -> I64 -> Array a -> Array a
pub fn array_append_value_capacity_unchecked() -> (Arc<ExprNode>, QualType) {
    const VALUE_NAME: &str = "value";
    const COUNT_NAME: &str = "count";
    const ARR_NAME: &str = "array";
    const ELEM_TYPE: &str = "a";

    let elem_tyvar = type_tyvar_star(ELEM_TYPE);
    let array_ty = type_tyapp(make_array_ty(), elem_tyvar.clone());

    let expr = expr_abs(
        vec![var_local(VALUE_NAME)],
        expr_abs(
            vec![var_local(COUNT_NAME)],
            expr_abs(
                vec![var_local(ARR_NAME)],
                expr_builtin(
                    Box::new(ArrayAppendValueCapacityUncheckedOp {
                        assumed_state: RcState::Unknown,
                        arr_name: FullName::local(ARR_NAME),
                        value_name: FullName::local(VALUE_NAME),
                        count_name: FullName::local(COUNT_NAME),
                        force_unique: true,
                    }),
                    array_ty.clone(),
                    None,
                ),
                None,
            ),
            None,
        ),
        None,
    );

    let qual_ty = QualType::from_type(type_arrow(
        elem_tyvar.clone(),
        type_arrow(make_i64_ty(), type_arrow(array_ty.clone(), array_ty)),
    ));
    (expr, qual_ty)
}

/// Resize a uniquely owned array's storage to hold `new_cap` elements, then update its capacity
/// field. The elements move as raw bytes, with their reference counts left alone: the caller must
/// ensure the array is unique. The resizing itself is a call to an out-of-line function (see
/// `grow_array_storage_function`).
fn realloc_array<'c, 'm>(
    gc: &mut Generator<'c, 'm>,
    array: Object<'c>,
    new_cap: IntValue<'c>,
    capacity_check: CapacityCheck,
) -> Object<'c> {
    let elem_ty = array.ty.field_types(gc.type_env())[0].clone();
    let storage = get_array_storage(gc, &array);
    let storage_ptr = storage.value(gc).into_pointer_value();
    build_capacity_check(gc, &elem_ty, new_cap, capacity_check);
    let object_type = storage.ty.get_object_type(&vec![], gc.type_env());
    let sizeof = object_type.size_of(gc, Some(new_cap));
    let len = array.extract_field(gc, ARRAY_SIZE_IDX).into_int_value();
    let layout = object_type.element_buffer_layout(gc);
    let grow_fn = grow_array_storage_function(gc, &layout);
    let new_storage_ptr = gc
        .builder()
        .build_call(
            grow_fn,
            &[storage_ptr.into(), sizeof.into(), len.into()],
            "grown_storage",
        )
        .unwrap()
        .try_as_basic_value()
        .unwrap_basic();
    let array = array.insert_field(gc, ARRAY_STORAGE_IDX, new_storage_ptr);
    let array = array.insert_field(gc, ARRAY_CAP_IDX, new_cap);
    // The slots past the elements hold what the block held before, or nothing at all where it grew.
    let buffer = get_array_storage_buf(gc, &array);
    gc.build_trace_zero_elements(buffer, &elem_ty, len, new_cap);
    array
}

/// The function that gives a uniquely held `#ArrayStorage` laid out as `layout` a block of a larger
/// capacity, defined in the module the first time it is asked for. Storages of one layout share the
/// function, whatever their element types. It takes the storage, the size in bytes of the storage
/// at the new capacity (see `ObjectType::size_of`) and the number of elements the storage holds,
/// and returns the storage's new address.
///
/// The whole block goes to `realloc`, base and all, so that it can resize in place -- for a block
/// large enough to have its own pages, by remapping them, which costs nothing per element. What
/// comes back starts wherever the allocator put it, so the object is placed in it afresh, and the
/// contents move only in the case where that lands the object somewhere other than `realloc` left
/// it.
///
/// Growing is what `push_back` and the other functions that call `reserve` do once in a while.
/// Kept in a function of its own, the work leaves the caller a comparison and a call, so a function
/// appending to an array stays small enough for LLVM to inline it. The function is `cold`, which
/// tells LLVM that the block calling it is rarely reached, and LLVM weighs the rest of the caller
/// accordingly when it lays out the code and decides what to inline.
fn grow_array_storage_function<'c, 'm>(
    gc: &mut Generator<'c, 'm>,
    layout: &ElementBufferLayout,
) -> FunctionValue<'c> {
    let name = format!(
        "GrowArrayStorage#{}#{}",
        layout.header_size, layout.elem_stride
    );
    gc.get_or_define_internal_function(
        &name,
        |gc| {
            let i64_ty = gc.context.i64_type();
            let ptr_ty = gc.context.ptr_type(AddressSpace::from(0));
            ptr_ty.fn_type(&[ptr_ty.into(), i64_ty.into(), i64_ty.into()], false)
        },
        |gc, func| build_grow_array_storage_body(gc, func, layout),
    )
}

/// Write the body of the function `grow_array_storage_function` defines for `layout` into `func`,
/// starting at its entry block.
fn build_grow_array_storage_body<'c, 'm>(
    gc: &mut Generator<'c, 'm>,
    func: FunctionValue<'c>,
    layout: &ElementBufferLayout,
) {
    gc.add_enum_attribute(func, "noinline", AttributeLoc::Function);
    gc.add_enum_attribute(func, "cold", AttributeLoc::Function);

    let i64_ty = gc.context.i64_type();
    let header_size = i64_ty.const_int(layout.header_size, false);
    let elem_stride = i64_ty.const_int(layout.elem_stride, false);

    let storage_ptr = func.get_nth_param(0).unwrap().into_pointer_value();
    let sizeof = func.get_nth_param(1).unwrap().into_int_value();
    let len = func.get_nth_param(2).unwrap().into_int_value();

    let old_alloc_offset = read_alloc_offset(gc, storage_ptr);
    let neg_old_alloc_offset = gc
        .builder()
        .build_int_neg(old_alloc_offset, "neg_old_alloc_offset")
        .unwrap();
    let old_base = build_gep_within_allocation(gc, storage_ptr, neg_old_alloc_offset, "old_base");

    // A storage worth aligning keeps room to be placed off the base of its block; one below the
    // threshold keeps the room it already has, so that its contents stay where `realloc` leaves them.
    let is_aligned = build_array_storage_is_aligned(gc, sizeof);
    let slack = gc
        .builder()
        .build_select(
            is_aligned,
            i64_ty.const_int(ARRAY_STORAGE_ALLOC_SLACK, false),
            old_alloc_offset,
            "slack",
        )
        .unwrap()
        .into_int_value();
    let alloc_size = gc
        .builder()
        .build_int_add(sizeof, slack, "alloc_size")
        .unwrap();
    let realloc_fn = gc
        .module
        .get_function(RUNTIME_REALLOC)
        .expect("realloc is not declared");
    let new_base = gc
        .builder()
        .build_call(
            realloc_fn,
            &[old_base.into(), alloc_size.into()],
            "new_base",
        )
        .unwrap()
        .try_as_basic_value()
        .unwrap_basic()
        .into_pointer_value();
    let aligned_alloc_offset = build_array_storage_alloc_offset(gc, layout.header_size, new_base);
    let new_alloc_offset = gc
        .builder()
        .build_select(
            is_aligned,
            aligned_alloc_offset,
            old_alloc_offset,
            "new_alloc_offset",
        )
        .unwrap()
        .into_int_value();

    let move_bb = gc.context.append_basic_block(func, "move");
    let end_bb = gc.context.append_basic_block(func, "end");
    let must_move = gc
        .builder()
        .build_int_compare(
            IntPredicate::NE,
            new_alloc_offset,
            old_alloc_offset,
            "must_move",
        )
        .unwrap();
    gc.builder()
        .build_conditional_branch(must_move, move_bb, end_bb)
        .unwrap();

    // Carry the control block and the live elements to where the object now sits. The two ranges
    // overlap, being at most `ARRAY_BUF_ALIGNMENT` apart.
    gc.builder().position_at_end(move_bb);
    let old_ptr = build_gep_within_allocation(gc, new_base, old_alloc_offset, "old_ptr");
    let new_ptr = build_gep_within_allocation(gc, new_base, new_alloc_offset, "new_ptr");
    let elems_bytes = gc
        .builder()
        .build_int_mul(elem_stride, len, "elems_bytes")
        .unwrap();
    let live_bytes = gc
        .builder()
        .build_int_add(header_size, elems_bytes, "live_bytes")
        .unwrap();
    gc.builder()
        .build_memmove(new_ptr, 1, old_ptr, 1, live_bytes)
        .unwrap();
    gc.builder().build_unconditional_branch(end_bb).unwrap();

    gc.builder().position_at_end(end_bb);
    let new_storage_ptr =
        build_gep_within_allocation(gc, new_base, new_alloc_offset, "new_storage_ptr");
    write_alloc_offset(gc, new_storage_ptr, new_alloc_offset);
    gc.builder().build_return(Some(&new_storage_ptr)).unwrap();
}

/// Gives an array a storage of `cap_name` elements, keeping the elements it already holds, and
/// returns the array with its capacity field updated. The caller must ensure the new capacity holds
/// the array's current size; a smaller one leaves elements outside the storage.
#[derive(Clone, Serialize, Deserialize)]
pub struct ArraySetCapacityBoundsUncheckedOp {
    /// The local binding holding the array to resize.
    arr_name: FullName,
    /// The local binding holding the new capacity, in elements.
    cap_name: FullName,
    /// When true, branch on uniqueness: `realloc` a unique array in place, or allocate a new one and
    /// retain-copy a shared array's elements. Set false only where the array is statically known to
    /// be unique, leaving just the `realloc`.
    pub(crate) force_unique: bool,
    /// The reference-counting state the object this op's declared uniqueness check tests is known
    /// to be in, which the check runs under; `Unknown` has it read the state.
    pub(crate) assumed_state: RcState,
}

#[typetag::serde]
impl BuiltinOp for ArraySetCapacityBoundsUncheckedOp {
    fn generate<'c, 'm>(&self, gc: &mut Generator<'c, 'm>, _ty: &Arc<TypeNode>) -> Object<'c> {
        let array = gc.get_scoped_obj(&self.arr_name);
        let new_cap = gc.get_scoped_obj_field(&self.cap_name, 0).into_int_value();

        if !self.force_unique {
            // `realloc` resizes the storage where it stands, so the proof that nobody else holds it
            // is what makes the resize legal.
            assert_array_storage_unique(gc, &array);
            gc.build_trace_proven_unique(&array, None);
            return realloc_array(gc, array, new_cap, CapacityCheck::Run);
        }

        // Branch on whether the storage is unique. `build_branch_by_is_unique` routes a GLOBAL
        // storage to the shared side, so `realloc` only ever runs on a genuinely uniquely owned block.
        let elem_ty = array.ty.field_types(gc.type_env())[0].clone();
        let storage = get_array_storage(gc, &array);
        build_capacity_check(gc, &elem_ty, new_cap, CapacityCheck::Run);
        let (unique_bb, shared_bb) =
            gc.build_branch_by_is_unique(&array, self.assumed_state, UniquenessCheck::Write(None));
        let current_func = unique_bb.get_parent().unwrap();
        let end_bb = gc
            .context
            .append_basic_block(current_func, "end_bb@set_capacity");

        // Unique: resize the storage in place with `realloc`.
        gc.builder().position_at_end(unique_bb);
        let realloced = realloc_array(gc, array.clone(), new_cap, CapacityCheck::Skip);
        let succ_of_unique_bb = gc.builder().get_insert_block().unwrap();
        gc.builder().build_unconditional_branch(end_bb).unwrap();

        // Shared: allocate a new storage of `new_cap`, retain-copy the live elements, then drop the
        // reference to the old shared storage.
        gc.builder().position_at_end(shared_bb);
        let len = array.extract_field(gc, ARRAY_SIZE_IDX).into_int_value();
        let new_storage = alloc_array_storage(gc, elem_ty.clone(), new_cap, CapacityCheck::Skip);
        let dst_buf = new_storage.gep_boxed(gc, STORAGE_BUF_IDX);
        let src_buf = storage.gep_boxed(gc, STORAGE_BUF_IDX);
        ObjectFieldType::clone_array_buf(
            gc,
            len,
            src_buf,
            dst_buf,
            elem_ty,
            None,
            self.assumed_state,
        );
        release_replaced_array(gc, array.clone(), None, self.assumed_state);
        let new_storage_val = new_storage.value(gc);
        let cloned_array = array
            .clone()
            .insert_field(gc, ARRAY_STORAGE_IDX, new_storage_val);
        let cloned_array = cloned_array.insert_field(gc, ARRAY_CAP_IDX, new_cap);
        let succ_of_shared_bb = gc.builder().get_insert_block().unwrap();
        gc.builder().build_unconditional_branch(end_bb).unwrap();

        // Merge over the array value.
        gc.builder().position_at_end(end_bb);
        gc.build_object_phi(
            &[
                (realloced, succ_of_unique_bb),
                (cloned_array, succ_of_shared_bb),
            ],
            "array_phi@set_capacity",
        )
    }

    fn name(&self) -> String {
        format!(
            "array_set_capacity{}({}, {})",
            if self.force_unique { "" } else { "[unique]" },
            self.cap_name.to_string(),
            self.arr_name.to_string(),
        )
    }

    fn free_vars_mut(&mut self) -> Vec<&mut FullName> {
        vec![&mut self.arr_name, &mut self.cap_name]
    }

    /// The array comes back with its elements.
    fn lambda_set_flow(&self, flow: &mut BuiltinFlow) {
        flow.same(&flow.operand(0), &flow.result());
    }

    fn unique_check_operand(
        &self,
        arg_tys: &[Arc<TypeNode>],
        type_env: &TypeEnv,
    ) -> Option<UniqueCheckOperand> {
        if !self.force_unique {
            return None;
        }
        unique_check_on_boxed_leaf(0, vec![], arg_tys, type_env)
    }

    fn assuming(&self, state: RcState) -> Box<dyn BuiltinOp> {
        let mut c = self.clone();
        c.assumed_state = state;
        Box::new(c)
    }

    fn assumed_state(&self) -> RcState {
        self.assumed_state
    }

    fn assuming_unique(&self) -> Box<dyn BuiltinOp> {
        let mut c = self.clone();
        c.force_unique = false;
        Box::new(c)
    }

    fn result_prov(
        &self,
        result_ty: &Arc<TypeNode>,
        _arg_tys: &[Arc<TypeNode>],
        type_env: &TypeEnv,
    ) -> Provenance {
        Provenance::uniform(result_ty, type_env, LeafOrigin::Fresh)
    }

    fn result_locality(
        &self,
        result_ty: &Arc<TypeNode>,
        arg_tys: &[Arc<TypeNode>],
        type_env: &TypeEnv,
    ) -> ExtShape {
        ExtShape::fresh_holding(result_ty, arg_tys, type_env)
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

/// Sets an array's capacity to `new_cap`, `realloc`ing a unique array in place or allocating and
/// copying a shared one, with no check that `new_cap` fits the elements. The caller must ensure
/// `new_cap >= size`; a smaller capacity causes undefined behavior.
/// Type: I64 -> Array a -> Array a
pub fn array_set_capacity_bounds_unchecked() -> (Arc<ExprNode>, QualType) {
    const CAP_NAME: &str = "new_cap";
    const ARR_NAME: &str = "array";
    const ELEM_TYPE: &str = "a";

    let elem_tyvar = type_tyvar_star(ELEM_TYPE);
    let array_ty = type_tyapp(make_array_ty(), elem_tyvar.clone());

    let expr = expr_abs(
        vec![var_local(CAP_NAME)],
        expr_abs(
            vec![var_local(ARR_NAME)],
            expr_builtin(
                Box::new(ArraySetCapacityBoundsUncheckedOp {
                    assumed_state: RcState::Unknown,
                    arr_name: FullName::local(ARR_NAME),
                    cap_name: FullName::local(CAP_NAME),
                    force_unique: true,
                }),
                array_ty.clone(),
                None,
            ),
            None,
        ),
        None,
    );

    let qual_ty = QualType::from_type(type_arrow(
        make_i64_ty(),
        type_arrow(array_ty.clone(), array_ty),
    ));
    (expr, qual_ty)
}

/// The builtin operation of `Array::_unsafe_append_capacity_unchecked`, which consumes `src` into
/// the slots past `dst`'s length.
#[derive(Clone, Serialize, Deserialize)]
pub struct ArrayAppendCapacityUncheckedOp {
    dst_name: FullName,
    src_name: FullName,
    /// When true, clone `dst` first if it is shared, so the appended slots land in a uniquely owned
    /// array. Set false only where `dst` is statically known to be unique. `src` is read either way.
    pub(crate) force_unique: bool,
    /// The reference-counting state the object this op's declared uniqueness check tests is known
    /// to be in, which the check runs under; `Unknown` has it read the state.
    pub(crate) assumed_state: RcState,
}

#[typetag::serde]
impl BuiltinOp for ArrayAppendCapacityUncheckedOp {
    fn generate<'c, 'm>(&self, gc: &mut Generator<'c, 'm>, _ty: &Arc<TypeNode>) -> Object<'c> {
        let dst = gc.get_scoped_obj(&self.dst_name);
        let src = gc.get_scoped_obj(&self.src_name);
        let elem_ty = dst.ty.field_types(gc.type_env())[0].clone();
        let (dst, dst_len, dst_write) =
            array_tail_destination(gc, dst, self.force_unique, self.assumed_state);

        let src_buf = get_array_storage_buf(gc, &src);
        let src_len = src.extract_field(gc, ARRAY_SIZE_IDX).into_int_value();

        let current_func = gc.current_function();
        let end_bb = gc.context.append_basic_block(current_func, "append_end");

        // The elements can be moved out of `src` (with no reference counting) only when `src` is
        // uniquely owned; another owner of a shared `src` would be left reading freed memory.
        //
        // `unique_check_operand` declares the check on `dst`; this one is `src`'s, and stands
        // whatever `force_unique` says. Nothing proved `src` local, so it reads the state.
        let (src_unique_bb, src_shared_bb) =
            gc.build_branch_by_is_unique(&src, RcState::Unknown, UniquenessCheck::Write(None));

        // Unique `src`: memcpy the elements and zero `src`'s length so releasing it frees the block
        // without touching the moved-out elements. No reference counting.
        gc.builder().position_at_end(src_unique_bb);
        let n_bytes = build_elems_bytes(gc, &elem_ty, src_len, "append_n_bytes");
        gc.builder()
            .build_memcpy(dst_write, 1, src_buf, 1, n_bytes)
            .unwrap();
        let zero = gc.context.i64_type().const_zero();
        let src_emptied = src.clone().insert_field(gc, ARRAY_SIZE_IDX, zero);
        gc.release(src_emptied, self.assumed_state);
        gc.builder().build_unconditional_branch(end_bb).unwrap();

        // Shared `src`: the elements stay in `src`, so retain each one into `dst`'s tail, then
        // release `src`.
        gc.builder().position_at_end(src_shared_bb);
        ObjectFieldType::clone_array_buf(
            gc,
            src_len,
            src_buf,
            dst_write,
            elem_ty,
            None,
            self.assumed_state,
        );
        gc.release(src, self.assumed_state);
        gc.builder().build_unconditional_branch(end_bb).unwrap();

        // Grow `dst`'s length by the number of appended elements.
        gc.builder().position_at_end(end_bb);
        let new_dst_len = gc
            .builder()
            .build_int_add(dst_len, src_len, "append_new_dst_len")
            .unwrap();
        dst.insert_field(gc, ARRAY_SIZE_IDX, new_dst_len)
    }

    fn name(&self) -> String {
        format!(
            "array_append{}({}, {})",
            if self.force_unique { "" } else { "[unique]" },
            self.src_name.to_string(),
            self.dst_name.to_string(),
        )
    }

    fn free_vars_mut(&mut self) -> Vec<&mut FullName> {
        vec![&mut self.dst_name, &mut self.src_name]
    }

    /// The elements of `src` join those of `dst`, which comes back.
    fn lambda_set_flow(&self, flow: &mut BuiltinFlow) {
        let dst = flow.operand(0);
        flow.same(&dst, &flow.result());
        flow.same(&dst, &flow.operand(APPEND_SRC_ARG));
    }

    fn unique_check_operand(
        &self,
        arg_tys: &[Arc<TypeNode>],
        type_env: &TypeEnv,
    ) -> Option<UniqueCheckOperand> {
        if !self.force_unique {
            return None;
        }
        unique_check_on_boxed_leaf(0, vec![], arg_tys, type_env)
    }

    fn assuming(&self, state: RcState) -> Box<dyn BuiltinOp> {
        let mut c = self.clone();
        c.assumed_state = state;
        Box::new(c)
    }

    fn assumed_state(&self) -> RcState {
        self.assumed_state
    }

    fn assuming_unique(&self) -> Box<dyn BuiltinOp> {
        let mut c = self.clone();
        c.force_unique = false;
        Box::new(c)
    }

    fn result_prov(
        &self,
        result_ty: &Arc<TypeNode>,
        _arg_tys: &[Arc<TypeNode>],
        type_env: &TypeEnv,
    ) -> Provenance {
        Provenance::uniform(result_ty, type_env, LeafOrigin::Fresh)
    }

    fn result_locality(
        &self,
        result_ty: &Arc<TypeNode>,
        arg_tys: &[Arc<TypeNode>],
        type_env: &TypeEnv,
    ) -> ExtShape {
        ExtShape::fresh_holding(result_ty, arg_tys, type_env)
    }

    fn internal_rc_targets(&self, arg_tys: &[Arc<TypeNode>], type_env: &TypeEnv) -> Vec<RcTarget> {
        // Both paths consume `src`: the move path releases it emptied, and the copy path retains
        // each element it takes out of it and then releases it. Neither depends on `force_unique`.
        let mut targets = clone_path_rc_targets(self.unique_check_operand(arg_tys, type_env));
        targets.push(RcTarget::Operand(APPEND_SRC_ARG, vec![]));
        targets.push(RcTarget::Contents(APPEND_SRC_ARG, vec![]));
        targets
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

/// Appends the whole of `src` to the end of `dst`, moving the elements when `src` is uniquely owned
/// and copying them (with a retain each) otherwise, with no capacity check. The caller must ensure
/// `dst.size + src.size <= dst.capacity`; violating it causes undefined behavior.
/// Type: Array a -> Array a -> Array a
pub fn array_append_capacity_unchecked() -> (Arc<ExprNode>, QualType) {
    const SRC_NAME: &str = "src";
    const DST_NAME: &str = "dst";
    const ELEM_TYPE: &str = "a";

    let elem_tyvar = type_tyvar_star(ELEM_TYPE);
    let array_ty = type_tyapp(make_array_ty(), elem_tyvar.clone());

    let expr = expr_abs_many(
        vec![var_local(SRC_NAME), var_local(DST_NAME)],
        expr_builtin(
            Box::new(ArrayAppendCapacityUncheckedOp {
                assumed_state: RcState::Unknown,
                dst_name: FullName::local(DST_NAME),
                src_name: FullName::local(SRC_NAME),
                force_unique: true,
            }),
            array_ty.clone(),
            None,
        ),
    );

    let qual_ty = QualType::from_type(type_arrow(
        array_ty.clone(),
        type_arrow(array_ty.clone(), array_ty),
    ));
    (expr, qual_ty)
}

/// The builtin operation of `Array::_unsafe_copy_capacity_bounds_unchecked`, which fills the slots
/// past `dst`'s length from a borrowed `src`.
#[derive(Clone, Serialize, Deserialize)]
pub struct ArrayCopyCapacityBoundsUncheckedOp {
    dst_name: FullName,
    src_name: FullName,
    begin_name: FullName,
    end_name: FullName,
    /// When true, clone `dst` first if it is shared, so the copied elements land in a uniquely
    /// owned array. Set false only where `dst` is statically known to be unique. `src` is borrowed
    /// either way.
    pub(crate) force_unique: bool,
    /// The reference-counting state the object this op's declared uniqueness check tests is known
    /// to be in, which the check runs under; `Unknown` has it read the state.
    pub(crate) assumed_state: RcState,
}

#[typetag::serde]
impl BuiltinOp for ArrayCopyCapacityBoundsUncheckedOp {
    fn generate<'c, 'm>(&self, gc: &mut Generator<'c, 'm>, _ty: &Arc<TypeNode>) -> Object<'c> {
        let dst = gc.get_scoped_obj(&self.dst_name);
        let src = gc.get_scoped_obj_noretain(&self.src_name);
        let begin = gc
            .get_scoped_obj_field(&self.begin_name, 0)
            .into_int_value();
        let end = gc.get_scoped_obj_field(&self.end_name, 0).into_int_value();
        let elem_ty = dst.ty.field_types(gc.type_env())[0].clone();
        let elem_value_ty = elem_ty.get_embedded_type(gc);
        let n = gc.builder().build_int_sub(end, begin, "copy_n").unwrap();
        let (dst, dst_len, dst_write) =
            array_tail_destination(gc, dst, self.force_unique, self.assumed_state);

        // Retain each element of `src[begin, end)` into `dst`'s tail. `src` keeps its elements and
        // its reference for its caller.
        let src_buf = get_array_storage_buf(gc, &src);
        let src_read = build_gep_array_elem(gc, elem_value_ty, src_buf, begin, "copy_src_read");
        ObjectFieldType::clone_array_buf(
            gc,
            n,
            src_read,
            dst_write,
            elem_ty,
            None,
            self.assumed_state,
        );

        // Grow `dst`'s length by the number of copied elements.
        let new_dst_len = gc
            .builder()
            .build_int_add(dst_len, n, "copy_new_dst_len")
            .unwrap();
        dst.insert_field(gc, ARRAY_SIZE_IDX, new_dst_len)
    }

    fn name(&self) -> String {
        format!(
            "array_copy_range{}({}, {}, {}, {})",
            if self.force_unique { "" } else { "[unique]" },
            self.src_name.to_string(),
            self.begin_name.to_string(),
            self.end_name.to_string(),
            self.dst_name.to_string(),
        )
    }

    fn free_vars_mut(&mut self) -> Vec<&mut FullName> {
        vec![
            &mut self.dst_name,
            &mut self.src_name,
            &mut self.begin_name,
            &mut self.end_name,
        ]
    }

    /// The elements of `src` join those of `dst`, which comes back.
    fn lambda_set_flow(&self, flow: &mut BuiltinFlow) {
        let dst = flow.operand(0);
        flow.same(&dst, &flow.result());
        flow.same(&dst, &flow.operand(COPY_SRC_ARG));
    }

    fn borrows_operand(&self, i: usize, _arg_tys: &[Arc<TypeNode>], _type_env: &TypeEnv) -> bool {
        i == COPY_SRC_ARG
    }

    fn unique_check_operand(
        &self,
        arg_tys: &[Arc<TypeNode>],
        type_env: &TypeEnv,
    ) -> Option<UniqueCheckOperand> {
        if !self.force_unique {
            return None;
        }
        unique_check_on_boxed_leaf(0, vec![], arg_tys, type_env)
    }

    fn assuming(&self, state: RcState) -> Box<dyn BuiltinOp> {
        let mut c = self.clone();
        c.assumed_state = state;
        Box::new(c)
    }

    fn assumed_state(&self) -> RcState {
        self.assumed_state
    }

    fn assuming_unique(&self) -> Box<dyn BuiltinOp> {
        let mut c = self.clone();
        c.force_unique = false;
        Box::new(c)
    }

    fn result_prov(
        &self,
        result_ty: &Arc<TypeNode>,
        _arg_tys: &[Arc<TypeNode>],
        type_env: &TypeEnv,
    ) -> Provenance {
        Provenance::uniform(result_ty, type_env, LeafOrigin::Fresh)
    }

    fn result_locality(
        &self,
        result_ty: &Arc<TypeNode>,
        arg_tys: &[Arc<TypeNode>],
        type_env: &TypeEnv,
    ) -> ExtShape {
        ExtShape::fresh_holding(result_ty, arg_tys, type_env)
    }

    fn internal_rc_targets(&self, arg_tys: &[Arc<TypeNode>], type_env: &TypeEnv) -> Vec<RcTarget> {
        // The copy retains each element it takes out of `src`, whatever `force_unique` says.
        let mut targets = clone_path_rc_targets(self.unique_check_operand(arg_tys, type_env));
        targets.push(RcTarget::Contents(COPY_SRC_ARG, vec![]));
        targets
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

/// Copies `src[begin, end)` to the end of `dst`, retaining each element, with no capacity check and
/// no bounds check. `src` is borrowed. The caller must ensure `0 <= begin <= end <= src.size` and
/// `dst.size + (end - begin) <= dst.capacity`; violating either causes undefined behavior.
/// Type: Array a -> I64 -> I64 -> Array a -> Array a
pub fn array_copy_capacity_bounds_unchecked() -> (Arc<ExprNode>, QualType) {
    const SRC_NAME: &str = "src";
    const BEGIN_NAME: &str = "begin";
    const END_NAME: &str = "end";
    const DST_NAME: &str = "dst";
    const ELEM_TYPE: &str = "a";

    let elem_tyvar = type_tyvar_star(ELEM_TYPE);
    let array_ty = type_tyapp(make_array_ty(), elem_tyvar.clone());

    let expr = expr_abs_many(
        vec![
            var_local(SRC_NAME),
            var_local(BEGIN_NAME),
            var_local(END_NAME),
            var_local(DST_NAME),
        ],
        expr_builtin(
            Box::new(ArrayCopyCapacityBoundsUncheckedOp {
                assumed_state: RcState::Unknown,
                dst_name: FullName::local(DST_NAME),
                src_name: FullName::local(SRC_NAME),
                begin_name: FullName::local(BEGIN_NAME),
                end_name: FullName::local(END_NAME),
                force_unique: true,
            }),
            array_ty.clone(),
            None,
        ),
    );

    let qual_ty = QualType::from_type(type_arrow(
        array_ty.clone(),
        type_arrow(
            make_i64_ty(),
            type_arrow(make_i64_ty(), type_arrow(array_ty.clone(), array_ty)),
        ),
    ));
    (expr, qual_ty)
}

/// The builtin operation of `Array::_unsafe_grow_size`, which moves the array's length out over
/// uninitialized slots the caller then fills.
#[derive(Clone, Serialize, Deserialize)]
pub struct ArrayGrowSizeOp {
    arr_name: FullName,
    len_name: FullName,
    /// When true, clone the array first if it is shared, so the length grows on a uniquely owned
    /// array. Set false only where the array is statically known to be unique.
    pub(crate) force_unique: bool,
    /// The reference-counting state the object this op's declared uniqueness check tests is known
    /// to be in, which the check runs under; `Unknown` has it read the state.
    pub(crate) assumed_state: RcState,
}

#[typetag::serde]
impl BuiltinOp for ArrayGrowSizeOp {
    fn generate<'c, 'm>(&self, gc: &mut Generator<'c, 'm>, _ty: &Arc<TypeNode>) -> Object<'c> {
        let array = gc.get_scoped_obj(&self.arr_name);
        let length = gc.get_scoped_obj_field(&self.len_name, 0).into_int_value();

        // Growing the length exposes uninitialized slots, which the array's traverser must never
        // touch — so the element type must contain no boxed value the traverser would follow.
        let elem_ty = array.ty.field_types(gc.type_env())[0].clone();
        assert!(
            elem_ty.is_fully_unboxed(gc.type_env()),
            "`_unsafe_grow_size` grows the length over uninitialized slots, so its element type must \
             contain no boxed value, but it was instantiated at `{}`",
            elem_ty.to_string()
        );

        // Force the array to be unique before growing it in place, so the length is written only on a
        // uniquely owned array.
        let array = force_unique_or_assert(gc, array, None, self.force_unique, self.assumed_state);
        array.insert_field(gc, ARRAY_SIZE_IDX, length)
    }

    fn name(&self) -> String {
        format!(
            "array_grow_size{}({}, {})",
            if self.force_unique { "" } else { "[unique]" },
            self.len_name.to_string(),
            self.arr_name.to_string()
        )
    }

    fn free_vars_mut(&mut self) -> Vec<&mut FullName> {
        vec![&mut self.arr_name, &mut self.len_name]
    }

    /// The array comes back with its elements.
    fn lambda_set_flow(&self, flow: &mut BuiltinFlow) {
        flow.same(&flow.operand(0), &flow.result());
    }

    fn unique_check_operand(
        &self,
        arg_tys: &[Arc<TypeNode>],
        type_env: &TypeEnv,
    ) -> Option<UniqueCheckOperand> {
        if !self.force_unique {
            return None;
        }
        unique_check_on_boxed_leaf(0, vec![], arg_tys, type_env)
    }

    fn assuming(&self, state: RcState) -> Box<dyn BuiltinOp> {
        let mut c = self.clone();
        c.assumed_state = state;
        Box::new(c)
    }

    fn assumed_state(&self) -> RcState {
        self.assumed_state
    }

    fn assuming_unique(&self) -> Box<dyn BuiltinOp> {
        let mut c = self.clone();
        c.force_unique = false;
        Box::new(c)
    }

    fn result_prov(
        &self,
        result_ty: &Arc<TypeNode>,
        _arg_tys: &[Arc<TypeNode>],
        type_env: &TypeEnv,
    ) -> Provenance {
        Provenance::uniform(result_ty, type_env, LeafOrigin::Fresh)
    }

    fn result_locality(
        &self,
        result_ty: &Arc<TypeNode>,
        arg_tys: &[Arc<TypeNode>],
        type_env: &TypeEnv,
    ) -> ExtShape {
        ExtShape::fresh_holding(result_ty, arg_tys, type_env)
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

/// Grows the length of an array over uninitialized slots, with an internal clone-if-shared and no
/// validation of the given length. The caller must ensure `new_len >= size` and `new_len <=
/// capacity`, and fills the new slots before they are read; the element type must contain no boxed
/// value.
/// Type: I64 -> Array a -> Array a
pub fn grow_size_array() -> (Arc<ExprNode>, QualType) {
    const ARR_NAME: &str = "array";
    const LENGTH_NAME: &str = "length";
    const ELEM_TYPE: &str = "a";

    let arr_name = FullName::local(ARR_NAME);
    let len_name = FullName::local(LENGTH_NAME);

    let elem_tyvar = type_tyvar_star(ELEM_TYPE);
    let array_ty = type_tyapp(make_array_ty(), elem_tyvar.clone());

    let expr = expr_abs(
        vec![var_local(LENGTH_NAME)],
        expr_abs(
            vec![var_local(ARR_NAME)],
            expr_builtin(
                Box::new(ArrayGrowSizeOp {
                    assumed_state: RcState::Unknown,
                    arr_name,
                    len_name,
                    force_unique: true,
                }),
                array_ty.clone(),
                None,
            ),
            None,
        ),
        None,
    );

    let qual_ty = QualType::from_type(type_arrow(
        make_i64_ty(),
        type_arrow(array_ty.clone(), array_ty),
    ));
    (expr, qual_ty)
}

/// Release the array value a clone replaces, which still holds the shared storage the clone was
/// copied out of. `hole`, where it is given, names the slot whose element was moved out of the
/// value, and which the value therefore does not own.
///
/// The release goes through the traverser of the value rather than of the storage, because that is
/// what releases the elements where this release turns out to be the last one: another thread can
/// drop the last other reference between the count being read and this release, and a
/// `#ArrayStorage` carries no length, so the value is the only thing that knows how many elements
/// to release.
fn release_replaced_array<'c, 'm>(
    gc: &mut Generator<'c, 'm>,
    array: Object<'c>,
    hole: Option<IntValue<'c>>,
    state: RcState,
) {
    let work = TraverserWorkType::release();
    // Where no other thread can hold the storage -- a build with one thread, or a storage the
    // compiler has proved local -- the count that chose the shared arm cannot fall further, so the
    // element release below would never run. Releasing the storage on its own does the same work
    // without emitting it.
    //
    // This arm is a shortcut and nothing else: deleting it leaves the generated code correct, and a
    // little larger. It earns its place by what that dead traversal costs where it is emitted --
    // `cp_lib_bipartite` grew 0.61% of its instructions, all of it in one hot function whose
    // register allocation changed once the cold arm beside it grew (`benchmark/speedtest/history.md`).
    if !(gc.config.threaded && state.dispatches()) {
        let storage = get_array_storage(gc, &array);
        gc.build_traverser_work(storage, work, state);
        return;
    }
    match hole {
        None => gc.build_traverser_work(array, work, state),
        Some(hole) => {
            // An array with a hole is what a `Std::PunchedArray` holds, and its traverser is the
            // one that skips the slot.
            let hole_obj = create_obj(
                make_i64_ty(),
                &vec![],
                None,
                gc,
                Some("hole@release_replaced_array"),
            );
            let hole_obj = hole_obj.insert_field(gc, 0, hole);
            let punched = build_punched_array(gc, array, &hole_obj);
            gc.build_traverser_work(punched, work, state);
        }
    }
}

/// Build the `Std::PunchedArray` value holding `array` with the element at `idx` moved out of it.
fn build_punched_array<'c, 'm>(
    gc: &mut Generator<'c, 'm>,
    array: Object<'c>,
    idx: &Object<'c>,
) -> Object<'c> {
    let elem_ty = array.ty.field_types(gc.type_env())[0].clone();
    let punched_ty = type_tyapp(make_punched_array_ty(), elem_ty);
    let fields = &punched_ty.toplevel_tycon_info(gc.type_env()).fields;
    assert_eq!(
        [
            fields[PUNCHED_ARRAY_ARRAY_IDX as usize].name.as_str(),
            fields[PUNCHED_ARRAY_HOLE_IDX as usize].name.as_str(),
        ],
        ["_arr", "_idx"],
        "`{}` holds its fields in an order the field indices do not name.",
        punched_ty.to_string(),
    );
    let punched = create_obj(punched_ty, &vec![], None, gc, Some("alloca@punched_array"));
    let punched =
        ObjectFieldType::move_into_struct_field(gc, punched, PUNCHED_ARRAY_ARRAY_IDX, &array);
    ObjectFieldType::move_into_struct_field(gc, punched, PUNCHED_ARRAY_HOLE_IDX, idx)
}

/// Force an array object to be unique: a unique array is returned as it is, and a shared one is
/// cloned.
///
/// # Arguments
/// * `replaced` — the element the caller sets, which the uniqueness trace leaves out of the
///   array's fingerprint (`Generator::build_uniqueness_fingerprint`). `ReplacedPart::Hole` says the
///   element is moved out already, and the clone leaves its slot uninitialized for the caller to
///   fill.
fn make_array_unique<'c, 'm>(
    gc: &mut Generator<'c, 'm>,
    array: Object<'c>,
    replaced: Option<ReplacedPart<'c>>,
    state: RcState,
) -> Object<'c> {
    assert!(array.ty.is_array());

    let hole = match replaced {
        Some(ReplacedPart::Hole(idx)) => Some(idx),
        _ => None,
    };
    let elem_ty = array.ty.field_types(gc.type_env())[0].clone();
    let storage = get_array_storage(gc, &array);
    let current_func = gc.current_function();

    // Branch by whether the storage, which carries the reference count, is unique.
    let (unique_bb, shared_bb) =
        gc.build_branch_by_is_unique(&array, state, UniquenessCheck::Write(replaced));
    let end_bb = gc.context.append_basic_block(current_func, "end_bb");

    // Implement shared_bb: allocate a new storage, copy the elements into it, and drop the reference
    // to the old shared storage.
    gc.builder().position_at_end(shared_bb);
    let size = array.extract_field(gc, ARRAY_SIZE_IDX).into_int_value();
    let cap = array.extract_field(gc, ARRAY_CAP_IDX).into_int_value();
    let new_storage = alloc_array_storage(gc, elem_ty.clone(), cap, CapacityCheck::Skip);
    let src_buf = storage.gep_boxed(gc, STORAGE_BUF_IDX);
    let dst_buf = new_storage.gep_boxed(gc, STORAGE_BUF_IDX);
    ObjectFieldType::clone_array_buf(gc, size, src_buf, dst_buf, elem_ty, hole, state);
    release_replaced_array(gc, array.clone(), hole, state);
    let new_storage_val = new_storage.value(gc);
    let cloned_array = array
        .clone()
        .insert_field(gc, ARRAY_STORAGE_IDX, new_storage_val);
    let succ_of_shared_bb = gc.builder().get_insert_block().unwrap();
    gc.builder().build_unconditional_branch(end_bb).unwrap();

    // Implement unique_bb: the array is already unique, so pass its value through.
    gc.builder().position_at_end(unique_bb);
    gc.builder().build_unconditional_branch(end_bb).unwrap();

    // Implement end_bb: phi over the array value.
    gc.builder().position_at_end(end_bb);
    gc.build_object_phi(
        &[(array, unique_bb), (cloned_array, succ_of_shared_bb)],
        "array_phi",
    )
}

/// The builtin operation of `Array::set` and `Array::unsafe_set_bounds_unchecked`, which store a
/// value into one slot of an array, releasing the element that slot held.
#[derive(Clone, Serialize, Deserialize)]
pub struct ArraySetOp {
    array_name: FullName,
    idx_name: FullName,
    value_name: FullName,
    /// When true, clone the array first if it is shared, so the write lands in a uniquely owned
    /// array. Set false only where the array is statically known to be unique.
    pub(crate) force_unique: bool,
    /// When true, panic where `idx` is out of range, unless the build disables runtime checks.
    /// `Array::set` sets it and `Array::unsafe_set_bounds_unchecked` clears it, and bounds-check
    /// elimination clears it where it proves the index in range.
    bounds_checked: bool,
    /// The reference-counting state the object this op's declared uniqueness check tests is known
    /// to be in, which the check runs under; `Unknown` has it read the state.
    pub(crate) assumed_state: RcState,
}

#[typetag::serde]
impl BuiltinOp for ArraySetOp {
    fn generate<'c, 'm>(&self, gc: &mut Generator<'c, 'm>, _ty: &Arc<TypeNode>) -> Object<'c> {
        // Get argments
        let array = gc.get_scoped_obj(&self.array_name);
        let idx = gc.get_scoped_obj_field(&self.idx_name, 0).into_int_value();
        let value = gc.get_scoped_obj(&self.value_name);

        // Force array to be unique
        let array = force_unique_or_assert(
            gc,
            array,
            Some(ReplacedPart::Element(idx)),
            self.force_unique,
            self.assumed_state,
        );

        // Perform write and return.
        let len = if self.bounds_checked && gc.config.runtime_check() {
            Some(array.extract_field(gc, ARRAY_SIZE_IDX).into_int_value())
        } else {
            None
        };
        let array_buf = get_array_storage_buf(gc, &array);
        ObjectFieldType::write_to_array_buf(
            gc,
            len,
            array_buf,
            idx,
            value,
            true,
            self.assumed_state,
        );
        array
    }

    fn name(&self) -> String {
        format!(
            "array_set{}{}({}, {}, {})",
            if self.bounds_checked {
                ""
            } else {
                "_unchecked"
            },
            if self.force_unique { "" } else { "[unique]" },
            self.idx_name.to_string(),
            self.value_name.to_string(),
            self.array_name.to_string()
        )
    }

    fn free_vars_mut(&mut self) -> Vec<&mut FullName> {
        vec![
            &mut self.array_name,
            &mut self.idx_name,
            &mut self.value_name,
        ]
    }

    /// The value becomes an element of the array that comes back.
    fn lambda_set_flow(&self, flow: &mut BuiltinFlow) {
        let arr = flow.operand(ARRAY_SET_ARRAY_ARG);
        flow.same(&arr, &flow.result());
        let elem = flow.type_arg(&arr, 0);
        flow.same(&elem, &flow.operand(2));
    }

    fn unique_check_operand(
        &self,
        arg_tys: &[Arc<TypeNode>],
        type_env: &TypeEnv,
    ) -> Option<UniqueCheckOperand> {
        if !self.force_unique {
            return None;
        }
        unique_check_on_boxed_leaf(0, vec![], arg_tys, type_env)
    }

    fn assuming(&self, state: RcState) -> Box<dyn BuiltinOp> {
        let mut c = self.clone();
        c.assumed_state = state;
        Box::new(c)
    }

    fn assumed_state(&self) -> RcState {
        self.assumed_state
    }

    fn assuming_unique(&self) -> Box<dyn BuiltinOp> {
        let mut c = self.clone();
        c.force_unique = false;
        Box::new(c)
    }

    fn range_checks(&self) -> Vec<RangeCheck> {
        if !self.bounds_checked {
            return vec![];
        }
        vec![RangeCheck {
            index_arg: ARRAY_SET_INDEX_ARG,
            bound: RangeBound::SizeOf(ARRAY_SET_ARRAY_ARG),
        }]
    }

    fn assuming_in_range(&self) -> Box<dyn BuiltinOp> {
        let mut c = self.clone();
        c.bounds_checked = false;
        Box::new(c)
    }

    fn kept_sizes(&self) -> Vec<KeptSize> {
        vec![KeptSize {
            result_path: vec![],
            operand: ARRAY_SET_ARRAY_ARG,
        }]
    }

    fn result_prov(
        &self,
        result_ty: &Arc<TypeNode>,
        _arg_tys: &[Arc<TypeNode>],
        type_env: &TypeEnv,
    ) -> Provenance {
        Provenance::uniform(result_ty, type_env, LeafOrigin::Fresh)
    }

    fn result_locality(
        &self,
        result_ty: &Arc<TypeNode>,
        arg_tys: &[Arc<TypeNode>],
        type_env: &TypeEnv,
    ) -> ExtShape {
        ExtShape::fresh_holding(result_ty, arg_tys, type_env)
    }

    fn internal_rc_targets(&self, arg_tys: &[Arc<TypeNode>], type_env: &TypeEnv) -> Vec<RcTarget> {
        // `write_to_array_buf` releases the element it overwrites, whatever `force_unique` says, so
        // the array's contents are a target beside the clone path the default declares.
        let mut targets = clone_path_rc_targets(self.unique_check_operand(arg_tys, type_env));
        targets.push(RcTarget::Contents(ARRAY_SET_ARRAY_ARG, vec![]));
        targets
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

/// The body and type of `Array::set`, shared by the bounds-checked and the unchecked
/// version. `bounds_checked` selects which of the two is built.
fn set_array_common(bounds_checked: bool) -> (Arc<ExprNode>, QualType) {
    let elem_ty = type_tyvar_star("a");
    let array_ty = type_tyapp(make_array_ty(), elem_ty.clone());
    let body = expr_builtin(
        Box::new(ArraySetOp {
            assumed_state: RcState::Unknown,
            array_name: FullName::local("array"),
            idx_name: FullName::local("idx"),
            value_name: FullName::local("value"),
            force_unique: true,
            bounds_checked,
        }),
        array_ty.clone(),
        None,
    );
    let expr = expr_abs(
        vec![var_local("idx")],
        expr_abs(
            vec![var_local("value")],
            expr_abs(vec![var_local("array")], body, None),
            None,
        ),
        None,
    );
    let qual_ty = QualType::from_type(type_arrow(
        make_i64_ty(),
        type_arrow(elem_ty, type_arrow(array_ty.clone(), array_ty)),
    ));
    (expr, qual_ty)
}

/// Stores `value` at `idx` of an array, cloning the array first where it is shared, and releasing
/// the element the slot held. Panics where `idx` is outside `[0, size)`, unless the build disables
/// runtime checks.
/// Type: I64 -> a -> Array a -> Array a
pub fn set_array() -> (Arc<ExprNode>, QualType) {
    set_array_common(true)
}

/// Stores `value` at `idx` of an array, cloning the array first where it is shared, and releasing
/// the element the slot held, with no bounds check. The caller must ensure `0 <= idx < size`.
/// Type: I64 -> a -> Array a -> Array a
pub fn unsafe_set_bounds_unchecked_array() -> (Arc<ExprNode>, QualType) {
    set_array_common(false)
}

/// The builtin operation of `Array::swap` and `Array::unsafe_swap_bounds_unchecked`, which exchange
/// the elements at two slots of an array. The elements only change places, so their reference
/// counts are unchanged.
#[derive(Clone, Serialize, Deserialize)]
pub struct ArraySwapOp {
    array_name: FullName,
    i_name: FullName,
    j_name: FullName,
    /// When true, clone the array first if it is shared, so the swap writes into a uniquely
    /// owned array. Set false only where the array is statically known to be unique.
    pub(crate) force_unique: bool,
    /// When true, panic where `i` or `j` is out of range, unless the build disables runtime checks.
    /// `Array::swap` sets it and `Array::unsafe_swap_bounds_unchecked` clears it, and bounds-check
    /// elimination clears it where it proves both indices in range.
    bounds_checked: bool,
    /// The reference-counting state the object this op's declared uniqueness check tests is known
    /// to be in, which the check runs under; `Unknown` has it read the state.
    pub(crate) assumed_state: RcState,
}

#[typetag::serde]
impl BuiltinOp for ArraySwapOp {
    fn generate<'c, 'm>(&self, gc: &mut Generator<'c, 'm>, _ty: &Arc<TypeNode>) -> Object<'c> {
        // Get arguments.
        let array = gc.get_scoped_obj(&self.array_name);
        let i = gc.get_scoped_obj_field(&self.i_name, 0).into_int_value();
        let j = gc.get_scoped_obj_field(&self.j_name, 0).into_int_value();

        // Force array to be unique.
        let array = force_unique_or_assert(gc, array, None, self.force_unique, self.assumed_state);

        let elem_ty = array.ty.field_types(gc.type_env())[0].clone();
        let len = if self.bounds_checked && gc.config.runtime_check() {
            Some(array.extract_field(gc, ARRAY_SIZE_IDX).into_int_value())
        } else {
            None
        };
        let array_buf = get_array_storage_buf(gc, &array);

        // Read both elements without retaining, then store them back into each other's slot
        // without releasing: the two elements only change places, so their reference counts
        // are unchanged.
        let elem_i =
            ObjectFieldType::read_from_array_buf_noretain(gc, len, array_buf, elem_ty.clone(), i);
        let elem_j = ObjectFieldType::read_from_array_buf_noretain(gc, len, array_buf, elem_ty, j);
        ObjectFieldType::write_to_array_buf(gc, len, array_buf, i, elem_j, false, RcState::Unknown);
        ObjectFieldType::write_to_array_buf(gc, len, array_buf, j, elem_i, false, RcState::Unknown);
        array
    }

    fn name(&self) -> String {
        format!(
            "array_swap{}{}({}, {}, {})",
            if self.bounds_checked {
                ""
            } else {
                "_unchecked"
            },
            if self.force_unique { "" } else { "[unique]" },
            self.i_name.to_string(),
            self.j_name.to_string(),
            self.array_name.to_string()
        )
    }

    fn free_vars_mut(&mut self) -> Vec<&mut FullName> {
        vec![&mut self.array_name, &mut self.i_name, &mut self.j_name]
    }

    /// The array comes back with its elements.
    fn lambda_set_flow(&self, flow: &mut BuiltinFlow) {
        flow.same(&flow.operand(ARRAY_SWAP_ARRAY_ARG), &flow.result());
    }

    fn unique_check_operand(
        &self,
        arg_tys: &[Arc<TypeNode>],
        type_env: &TypeEnv,
    ) -> Option<UniqueCheckOperand> {
        if !self.force_unique {
            return None;
        }
        unique_check_on_boxed_leaf(ARRAY_SWAP_ARRAY_ARG, vec![], arg_tys, type_env)
    }

    fn assuming(&self, state: RcState) -> Box<dyn BuiltinOp> {
        let mut c = self.clone();
        c.assumed_state = state;
        Box::new(c)
    }

    fn assumed_state(&self) -> RcState {
        self.assumed_state
    }

    fn assuming_unique(&self) -> Box<dyn BuiltinOp> {
        let mut c = self.clone();
        c.force_unique = false;
        Box::new(c)
    }

    fn range_checks(&self) -> Vec<RangeCheck> {
        if !self.bounds_checked {
            return vec![];
        }
        [ARRAY_SWAP_I_ARG, ARRAY_SWAP_J_ARG]
            .into_iter()
            .map(|index_arg| RangeCheck {
                index_arg,
                bound: RangeBound::SizeOf(ARRAY_SWAP_ARRAY_ARG),
            })
            .collect()
    }

    fn assuming_in_range(&self) -> Box<dyn BuiltinOp> {
        let mut c = self.clone();
        c.bounds_checked = false;
        Box::new(c)
    }

    fn kept_sizes(&self) -> Vec<KeptSize> {
        vec![KeptSize {
            result_path: vec![],
            operand: ARRAY_SWAP_ARRAY_ARG,
        }]
    }

    fn result_prov(
        &self,
        result_ty: &Arc<TypeNode>,
        _arg_tys: &[Arc<TypeNode>],
        type_env: &TypeEnv,
    ) -> Provenance {
        Provenance::uniform(result_ty, type_env, LeafOrigin::Fresh)
    }

    fn result_locality(
        &self,
        result_ty: &Arc<TypeNode>,
        arg_tys: &[Arc<TypeNode>],
        type_env: &TypeEnv,
    ) -> ExtShape {
        ExtShape::fresh_holding(result_ty, arg_tys, type_env)
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

/// The body and type of `Array::swap`, shared by the bounds-checked and the unchecked
/// version. `bounds_checked` selects which of the two is built.
fn swap_array_common(bounds_checked: bool) -> (Arc<ExprNode>, QualType) {
    let body = expr_builtin(
        Box::new(ArraySwapOp {
            assumed_state: RcState::Unknown,
            array_name: FullName::local("array"),
            i_name: FullName::local("i"),
            j_name: FullName::local("j"),
            force_unique: true,
            bounds_checked,
        }),
        type_tyapp(make_array_ty(), type_tyvar_star("a")),
        None,
    );
    let expr = expr_abs(
        vec![var_local("i")],
        expr_abs(
            vec![var_local("j")],
            expr_abs(vec![var_local("array")], body, None),
            None,
        ),
        None,
    );
    let array_ty = type_tyapp(make_array_ty(), type_tyvar_star("a"));
    let qual_ty = QualType::from_type(type_arrow(
        make_i64_ty(),
        type_arrow(make_i64_ty(), type_arrow(array_ty.clone(), array_ty)),
    ));
    (expr, qual_ty)
}

/// Exchanges the elements at `i` and `j` of an array, cloning the array first where it is shared.
/// The two elements only change places, so their reference counts are unchanged. Panics where
/// either index is outside `[0, size)`, unless the build disables runtime checks.
/// Type: I64 -> I64 -> Array a -> Array a
pub fn swap_array() -> (Arc<ExprNode>, QualType) {
    swap_array_common(true)
}

/// Exchanges the elements at `i` and `j` of an array, cloning the array first where it is shared,
/// with no bounds check. The caller must ensure both indices are in `[0, size)`.
/// Type: I64 -> I64 -> Array a -> Array a
pub fn swap_bounds_unchecked_array() -> (Arc<ExprNode>, QualType) {
    swap_array_common(false)
}

/// The body of the array punch: the element at the index bound to `idx_name` is moved out of the
/// array bound to `arr_name`, leaving that slot as the hole, and is returned together with the
/// punched array.
#[derive(Clone, Serialize, Deserialize)]
pub struct ArrayPunchOp {
    /// When true, clone the array first if it is shared, so the element is moved out of a uniquely
    /// owned array. Set false only where the array is statically known to be unique.
    pub(crate) force_unique: bool,
    /// The local binding holding the index of the element to move out.
    idx_name: FullName,
    /// The local binding holding the array to punch.
    arr_name: FullName,
    /// The reference-counting state the object this op's declared uniqueness check tests is known
    /// to be in, which the check runs under; `Unknown` has it read the state.
    pub(crate) assumed_state: RcState,
}

#[typetag::serde]
impl BuiltinOp for ArrayPunchOp {
    fn generate<'c, 'm>(&self, gc: &mut Generator<'c, 'm>, ret_ty: &Arc<TypeNode>) -> Object<'c> {
        // ret_ty = (PunchedArray a, a)
        let array = gc.get_scoped_obj(&self.arr_name);
        let idx_obj = gc.get_scoped_obj(&self.idx_name);
        let idx = idx_obj.extract_field(gc, 0).into_int_value();

        // The array has no hole yet, so this is an ordinary clone-if-shared.
        let array = force_unique_or_assert(
            gc,
            array,
            Some(ReplacedPart::Element(idx)),
            self.force_unique,
            self.assumed_state,
        );

        // Move the element at `idx` out without retaining, leaving its slot as the hole; the
        // length is unchanged.
        let elem_ty = ret_ty.collect_type_arguments().get(1).unwrap().clone();
        let buf = get_array_storage_buf(gc, &array);
        let elem = ObjectFieldType::read_from_array_buf_noretain(gc, None, buf, elem_ty, idx);

        // Build `(PunchedArray { _arr : array, _idx : idx }, elem)`.
        let punched = build_punched_array(gc, array, &idx_obj);
        let res = create_obj(ret_ty.clone(), &vec![], None, gc, Some("alloca@_punch_ret"));
        let res = ObjectFieldType::move_into_struct_field(
            gc,
            res,
            PUNCH_RESULT_ARRAY_FIELD as u32,
            &punched,
        );
        let res = ObjectFieldType::move_into_struct_field(
            gc,
            res,
            PUNCH_RESULT_ELEMENT_FIELD as u32,
            &elem,
        );
        res
    }

    fn name(&self) -> String {
        format!(
            "array_punch{}({}, {})",
            if self.force_unique { "" } else { "[unique]" },
            self.idx_name.to_string(),
            self.arr_name.to_string(),
        )
    }

    fn free_vars_mut(&mut self) -> Vec<&mut FullName> {
        vec![&mut self.arr_name, &mut self.idx_name]
    }

    /// The element moved out and the punched array that comes back hold the array's elements.
    fn lambda_set_flow(&self, flow: &mut BuiltinFlow) {
        let arr = flow.operand(ARRAY_PUNCH_ARRAY_ARG);
        let elem = flow.type_arg(&arr, 0);
        let result = flow.result();
        let punched = flow.field(&result, PUNCH_RESULT_ARRAY_FIELD);
        let punched_elem = flow.type_arg(&punched, 0);
        flow.same(&punched_elem, &elem);
        let moved = flow.field(&result, PUNCH_RESULT_ELEMENT_FIELD);
        flow.same(&moved, &elem);
    }

    fn kept_sizes(&self) -> Vec<KeptSize> {
        vec![KeptSize {
            result_path: vec![PUNCH_RESULT_ARRAY_FIELD],
            operand: ARRAY_PUNCH_ARRAY_ARG,
        }]
    }

    fn unique_check_operand(
        &self,
        arg_tys: &[Arc<TypeNode>],
        type_env: &TypeEnv,
    ) -> Option<UniqueCheckOperand> {
        if !self.force_unique {
            return None;
        }
        unique_check_on_boxed_leaf(0, vec![], arg_tys, type_env)
    }

    fn assuming(&self, state: RcState) -> Box<dyn BuiltinOp> {
        let mut c = self.clone();
        c.assumed_state = state;
        Box::new(c)
    }

    fn assumed_state(&self) -> RcState {
        self.assumed_state
    }

    fn assuming_unique(&self) -> Box<dyn BuiltinOp> {
        let mut c = self.clone();
        c.force_unique = false;
        Box::new(c)
    }

    fn result_prov(
        &self,
        result_ty: &Arc<TypeNode>,
        _arg_tys: &[Arc<TypeNode>],
        type_env: &TypeEnv,
    ) -> Provenance {
        // The result is `(PunchedArray a, a)`: the array with a hole, and the element moved out of it.
        // The punched array is uniquely owned either way — force-uniquing clones it when it is shared,
        // and the version without that check runs only where uniqueness is established already, by the
        // optimizer having proven it or by the caller of the unsafe primitive having promised it. That
        // is what lets the `plug` completing the update drop its own check. The element is moved out
        // without a retain, so another holder of it may still be live: its leaves stay `Unknown`, since
        // calling them `Fresh` would let a later in-place update overwrite shared data.
        Provenance::fresh_under(result_ty, type_env, &[PUNCH_RESULT_ARRAY_FIELD])
    }

    fn result_locality(
        &self,
        result_ty: &Arc<TypeNode>,
        _arg_tys: &[Arc<TypeNode>],
        type_env: &TypeEnv,
    ) -> ExtShape {
        // The result is `(punched array, element)`, and the punched array is uniquely owned either
        // way (see `result_prov`).
        punched_out_locality(result_ty, type_env, 0, PUNCH_RESULT_ARRAY_FIELD)
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

/// The index of the punched array in the result of an array punch, `(PunchedArray a, a)`.
const PUNCH_RESULT_ARRAY_FIELD: usize = 0;

/// The index of the element moved out, in the result of an array punch, `(PunchedArray a, a)`.
const PUNCH_RESULT_ELEMENT_FIELD: usize = PUNCH_RESULT_ARRAY_FIELD + 1;

/// The locality of the result of a punch — the punched container, at `container_field` of the
/// result, beside the value moved out of it — given the operand position of the container.
///
/// The punched container is uniquely owned either way (force-uniquing clones it when it is shared,
/// and the version without that check runs where uniqueness is established already), so its root is
/// local and it holds what the operand held. The moved-out value comes out of the container by the
/// take-out rule.
fn punched_out_locality(
    result_ty: &Arc<TypeNode>,
    type_env: &TypeEnv,
    container_arg: usize,
    container_field: usize,
) -> ExtShape {
    let container = LeafCond::input_leaf(container_arg, vec![]);
    ExtShape::build_shape(result_ty, type_env, &|path| {
        let (head, _) = path
            .split_first()
            .expect("a boxed leaf of an unboxed pair has a non-empty path");
        if *head == container_field {
            LeafCond::new(ExtCond::bottom(), container.deep.clone())
        } else {
            LeafCond::take_out_of(&container)
        }
    })
}

/// Moves the element at `idx` out of an array, leaving that slot as the hole, and returns the
/// punched array together with the moved-out element, with no bounds check. The caller must ensure
/// `0 <= idx < size`.
/// Type: I64 -> Array a -> (PunchedArray a, a)
///
/// # Arguments
/// * `force_unique` - when true, clone the array first where it is shared; when false, take the
///   array to be unique already.
pub fn array_punch(force_unique: bool) -> (Arc<ExprNode>, QualType) {
    const IDX_NAME: &str = "idx";
    const ARR_NAME: &str = "array";
    const ELEM_TYPE: &str = "a";

    let elem_tyvar = type_tyvar_star(ELEM_TYPE);
    let array_ty = type_tyapp(make_array_ty(), elem_tyvar.clone());
    let punched_ty = type_tyapp(make_punched_array_ty(), elem_tyvar.clone());
    let res_ty = make_tuple_ty(vec![punched_ty, elem_tyvar.clone()]);

    let expr = expr_abs_many(
        vec![var_local(IDX_NAME), var_local(ARR_NAME)],
        expr_builtin(
            Box::new(ArrayPunchOp {
                assumed_state: RcState::Unknown,
                force_unique,
                idx_name: FullName::local(IDX_NAME),
                arr_name: FullName::local(ARR_NAME),
            }),
            res_ty.clone(),
            None,
        ),
    );
    let qual_ty = QualType::from_type(type_arrow(make_i64_ty(), type_arrow(array_ty, res_ty)));
    (expr, qual_ty)
}

/// The body of the array plug: the element bound to `elem_name` is written into the hole of the
/// punched array bound to `punched_name`, giving back the completed array.
#[derive(Clone, Serialize, Deserialize)]
pub struct PunchedArrayPlugOp {
    /// When true, clone the punched array first if it is shared, skipping the hole, so the write
    /// lands in a uniquely owned array. Set false only where the array is statically known to be
    /// unique.
    pub(crate) force_unique: bool,
    /// The local binding holding the element to write into the hole.
    elem_name: FullName,
    /// The local binding holding the punched array.
    punched_name: FullName,
    /// The reference-counting state the object this op's declared uniqueness check tests is known
    /// to be in, which the check runs under; `Unknown` has it read the state.
    pub(crate) assumed_state: RcState,
}

#[typetag::serde]
impl BuiltinOp for PunchedArrayPlugOp {
    fn generate<'c, 'm>(&self, gc: &mut Generator<'c, 'm>, _ret_ty: &Arc<TypeNode>) -> Object<'c> {
        let elem = gc.get_scoped_obj(&self.elem_name);
        let punched = gc.get_scoped_obj(&self.punched_name);

        // Deconstruct PunchedArray { _arr : array, _idx : idx }.
        let array = ObjectFieldType::move_out_struct_field(gc, &punched, PUNCHED_ARRAY_ARRAY_IDX);
        let idx_obj = ObjectFieldType::move_out_struct_field(gc, &punched, PUNCHED_ARRAY_HOLE_IDX);
        let idx = idx_obj.extract_field(gc, 0).into_int_value();

        // On a shared array, clone skipping the hole so this plug gets a private array.
        let array = force_unique_or_assert(
            gc,
            array,
            Some(ReplacedPart::Hole(idx)),
            self.force_unique,
            self.assumed_state,
        );

        // Write the element back into the hole (no bounds check, and no release of the hole slot).
        let buf = get_array_storage_buf(gc, &array);
        ObjectFieldType::write_to_array_buf(gc, None, buf, idx, elem, false, RcState::Unknown);
        array
    }

    fn kept_sizes(&self) -> Vec<KeptSize> {
        vec![KeptSize {
            result_path: vec![],
            operand: PLUG_PUNCHED_ARG,
        }]
    }

    fn name(&self) -> String {
        format!(
            "array_plug{}({}, {})",
            if self.force_unique { "" } else { "[unique]" },
            self.elem_name.to_string(),
            self.punched_name.to_string(),
        )
    }

    fn free_vars_mut(&mut self) -> Vec<&mut FullName> {
        vec![&mut self.elem_name, &mut self.punched_name]
    }

    /// The element and the punched array's elements become the array's elements.
    fn lambda_set_flow(&self, flow: &mut BuiltinFlow) {
        let result = flow.result();
        let elem = flow.type_arg(&result, 0);
        let punched = flow.operand(PLUG_PUNCHED_ARG);
        let punched_elem = flow.type_arg(&punched, 0);
        flow.same(&elem, &punched_elem);
        flow.same(&elem, &flow.operand(0));
    }

    fn unique_check_operand(
        &self,
        arg_tys: &[Arc<TypeNode>],
        type_env: &TypeEnv,
    ) -> Option<UniqueCheckOperand> {
        if !self.force_unique {
            return None;
        }
        unique_check_on_boxed_leaf(1, vec![PUNCHED_ARRAY_ARRAY_IDX as usize], arg_tys, type_env)
    }

    fn assuming(&self, state: RcState) -> Box<dyn BuiltinOp> {
        let mut c = self.clone();
        c.assumed_state = state;
        Box::new(c)
    }

    fn assumed_state(&self) -> RcState {
        self.assumed_state
    }

    fn assuming_unique(&self) -> Box<dyn BuiltinOp> {
        let mut c = self.clone();
        c.force_unique = false;
        Box::new(c)
    }

    fn result_prov(
        &self,
        result_ty: &Arc<TypeNode>,
        _arg_tys: &[Arc<TypeNode>],
        type_env: &TypeEnv,
    ) -> Provenance {
        Provenance::uniform(result_ty, type_env, LeafOrigin::Fresh)
    }

    fn result_locality(
        &self,
        result_ty: &Arc<TypeNode>,
        arg_tys: &[Arc<TypeNode>],
        type_env: &TypeEnv,
    ) -> ExtShape {
        ExtShape::fresh_holding(result_ty, arg_tys, type_env)
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

/// Writes an element back into a punched array's hole, returning the completed array.
/// Type: a -> PunchedArray a -> Array a
///
/// # Arguments
/// * `force_unique` - when true, clone the punched array first where it is shared, skipping the
///   hole; when false, take the array to be unique already.
pub fn punched_array_plug(force_unique: bool) -> (Arc<ExprNode>, QualType) {
    const ELEM_NAME: &str = "elem";
    const PUNCHED_NAME: &str = "punched";
    const ELEM_TYPE: &str = "a";

    let elem_tyvar = type_tyvar_star(ELEM_TYPE);
    let array_ty = type_tyapp(make_array_ty(), elem_tyvar.clone());
    let punched_ty = type_tyapp(make_punched_array_ty(), elem_tyvar.clone());

    let expr = expr_abs_many(
        vec![var_local(ELEM_NAME), var_local(PUNCHED_NAME)],
        expr_builtin(
            Box::new(PunchedArrayPlugOp {
                assumed_state: RcState::Unknown,
                force_unique,
                elem_name: FullName::local(ELEM_NAME),
                punched_name: FullName::local(PUNCHED_NAME),
            }),
            array_ty.clone(),
            None,
        ),
    );
    let qual_ty = QualType::from_type(type_arrow(elem_tyvar, type_arrow(punched_ty, array_ty)));
    (expr, qual_ty)
}

/// The builtin operation of `Array::_check_range`, which passes an index through after panicking
/// where it falls outside `[0, size)`.
#[derive(Clone, Serialize, Deserialize)]
pub struct ArrayCheckRangeOp {
    /// The local binding holding the index to check, which the op evaluates to.
    idx_name: FullName,
    /// The local binding holding the size the index is checked against.
    size_name: FullName,
    /// When true, panic where the index is out of range, unless the build disables runtime checks.
    /// Cleared where bounds-check elimination proves the index in range.
    bounds_checked: bool,
}

#[typetag::serde]
impl BuiltinOp for ArrayCheckRangeOp {
    fn generate<'c, 'm>(&self, gc: &mut Generator<'c, 'm>, _ty: &Arc<TypeNode>) -> Object<'c> {
        if self.bounds_checked && gc.config.runtime_check() {
            let idx = gc.get_scoped_obj_field(&self.idx_name, 0).into_int_value();
            let size = gc.get_scoped_obj_field(&self.size_name, 0).into_int_value();
            ObjectFieldType::panic_if_out_of_range(gc, size, idx);
        }
        gc.get_scoped_obj(&self.idx_name)
    }

    fn name(&self) -> String {
        format!(
            "array_check_range{}({}, {})",
            if self.bounds_checked {
                ""
            } else {
                "_unchecked"
            },
            self.idx_name.to_string(),
            self.size_name.to_string()
        )
    }

    fn free_vars_mut(&mut self) -> Vec<&mut FullName> {
        vec![&mut self.idx_name, &mut self.size_name]
    }

    fn range_checks(&self) -> Vec<RangeCheck> {
        if !self.bounds_checked {
            return vec![];
        }
        vec![RangeCheck {
            index_arg: CHECK_RANGE_INDEX_ARG,
            bound: RangeBound::Value(CHECK_RANGE_SIZE_ARG),
        }]
    }

    fn assuming_in_range(&self) -> Box<dyn BuiltinOp> {
        let mut c = self.clone();
        c.bounds_checked = false;
        Box::new(c)
    }

    fn result_locality(
        &self,
        result_ty: &Arc<TypeNode>,
        arg_tys: &[Arc<TypeNode>],
        type_env: &TypeEnv,
    ) -> ExtShape {
        ExtShape::fresh_holding(result_ty, arg_tys, type_env)
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

/// Evaluates to `idx`, panicking first where it falls outside `[0, size)`. The check is emitted
/// only where the build enables runtime checks, and is dropped where bounds-check elimination
/// proves the index in range.
/// Type: I64 -> I64 -> I64
pub fn array_check_range() -> (Arc<ExprNode>, QualType) {
    const IDX_NAME: &str = "idx";
    const SIZE_NAME: &str = "size";

    let expr = expr_abs_many(
        vec![var_local(IDX_NAME), var_local(SIZE_NAME)],
        expr_builtin(
            Box::new(ArrayCheckRangeOp {
                idx_name: FullName::local(IDX_NAME),
                size_name: FullName::local(SIZE_NAME),
                bounds_checked: true,
            }),
            make_i64_ty(),
            None,
        ),
    );
    let qual_ty = QualType::from_type(type_arrow(
        make_i64_ty(),
        type_arrow(make_i64_ty(), make_i64_ty()),
    ));
    (expr, qual_ty)
}

/// The builtin operation of `Array::_check_size`, which passes a size through after panicking where
/// it is negative.
#[derive(Clone, Serialize, Deserialize)]
pub struct ArrayCheckSizeOp {
    size_name: FullName,
}

#[typetag::serde]
impl BuiltinOp for ArrayCheckSizeOp {
    fn generate<'c, 'm>(&self, gc: &mut Generator<'c, 'm>, _ty: &Arc<TypeNode>) -> Object<'c> {
        if gc.config.runtime_check() {
            let size = gc.get_scoped_obj_field(&self.size_name, 0).into_int_value();
            ObjectFieldType::panic_if_size_negative(gc, size);
        }
        gc.get_scoped_obj(&self.size_name)
    }

    fn name(&self) -> String {
        format!("array_check_size({})", self.size_name.to_string())
    }

    fn free_vars_mut(&mut self) -> Vec<&mut FullName> {
        vec![&mut self.size_name]
    }

    fn result_locality(
        &self,
        result_ty: &Arc<TypeNode>,
        arg_tys: &[Arc<TypeNode>],
        type_env: &TypeEnv,
    ) -> ExtShape {
        ExtShape::fresh_holding(result_ty, arg_tys, type_env)
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

/// Evaluates to `size`, panicking first where it is negative. The check is emitted only where the
/// build enables runtime checks.
/// Type: I64 -> I64
pub fn array_check_size() -> (Arc<ExprNode>, QualType) {
    const SIZE_NAME: &str = "size";

    let expr = expr_abs_many(
        vec![var_local(SIZE_NAME)],
        expr_builtin(
            Box::new(ArrayCheckSizeOp {
                size_name: FullName::local(SIZE_NAME),
            }),
            make_i64_ty(),
            None,
        ),
    );
    let qual_ty = QualType::from_type(type_arrow(make_i64_ty(), make_i64_ty()));
    (expr, qual_ty)
}

/// The builtin operation of `Array::@size`, which reads an array's length out of the array value,
/// leaving the array borrowed.
#[derive(Clone, Serialize, Deserialize)]
pub struct ArrayGetSizeOp {
    arr_name: FullName,
}

impl ArrayGetSizeOp {
    /// The size of the array bound to `arr_name`.
    pub fn new(arr_name: FullName) -> ArrayGetSizeOp {
        ArrayGetSizeOp { arr_name }
    }
}

#[typetag::serde]
impl BuiltinOp for ArrayGetSizeOp {
    fn generate<'c, 'm>(&self, gc: &mut Generator<'c, 'm>, _ty: &Arc<TypeNode>) -> Object<'c> {
        // Array = [ControlBlock, Size, [Capacity, Element0, ...]]
        let array_obj = gc.get_scoped_obj_noretain(&self.arr_name);
        let len = array_obj.extract_field(gc, ARRAY_SIZE_IDX).into_int_value();

        let int_obj = create_obj(make_i64_ty(), &vec![], None, gc, Some("length_of_arr"));
        int_obj.insert_field(gc, 0, len)
    }

    fn name(&self) -> String {
        format!("array_size({})", self.arr_name.to_string())
    }

    fn free_vars_mut(&mut self) -> Vec<&mut FullName> {
        vec![&mut self.arr_name]
    }

    /// Only the size is read, and the elements stay in the array.
    fn lambda_set_flow(&self, flow: &mut BuiltinFlow) {
        flow.no_other_flow(&flow.operand(0));
    }

    fn borrows_operand(&self, i: usize, _arg_tys: &[Arc<TypeNode>], _type_env: &TypeEnv) -> bool {
        i == 0
    }

    fn result_locality(
        &self,
        result_ty: &Arc<TypeNode>,
        arg_tys: &[Arc<TypeNode>],
        type_env: &TypeEnv,
    ) -> ExtShape {
        ExtShape::fresh_holding(result_ty, arg_tys, type_env)
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

/// The number of elements an array holds, which never exceeds its capacity.
/// Type: Array a -> I64
pub fn array_get_size() -> (Arc<ExprNode>, QualType) {
    const ARR_NAME: &str = "arr";

    let expr = expr_abs(
        vec![var_local(ARR_NAME)],
        expr_builtin(
            Box::new(ArrayGetSizeOp::new(FullName::local(ARR_NAME))),
            make_i64_ty(),
            None,
        ),
        None,
    );
    let array_ty = type_tyapp(make_array_ty(), type_tyvar_star("a"));
    let qual_ty = QualType::from_type(type_arrow(array_ty, make_i64_ty()));
    (expr, qual_ty)
}

/// The builtin operation of `Array::@capacity`, which reads an array's capacity out of the array
/// value, leaving the array borrowed.
#[derive(Clone, Serialize, Deserialize)]
pub struct ArrayGetCapacityOp {
    arr_name: FullName,
}

#[typetag::serde]
impl BuiltinOp for ArrayGetCapacityOp {
    fn generate<'c, 'm>(&self, gc: &mut Generator<'c, 'm>, _ty: &Arc<TypeNode>) -> Object<'c> {
        // Array = [ControlBlock, Size, [Capacity, Element0, ...]]
        let array_obj = gc.get_scoped_obj_noretain(&self.arr_name);
        let cap = array_obj.extract_field(gc, ARRAY_CAP_IDX).into_int_value();

        let int_obj = create_obj(make_i64_ty(), &vec![], None, gc, Some("cap_of_arr"));
        int_obj.insert_field(gc, 0, cap)
    }

    fn name(&self) -> String {
        format!("array_capacity({})", self.arr_name.to_string())
    }

    fn free_vars_mut(&mut self) -> Vec<&mut FullName> {
        vec![&mut self.arr_name]
    }

    /// Only the capacity is read, and the elements stay in the array.
    fn lambda_set_flow(&self, flow: &mut BuiltinFlow) {
        flow.no_other_flow(&flow.operand(0));
    }

    fn borrows_operand(&self, i: usize, _arg_tys: &[Arc<TypeNode>], _type_env: &TypeEnv) -> bool {
        i == 0
    }

    fn result_locality(
        &self,
        result_ty: &Arc<TypeNode>,
        arg_tys: &[Arc<TypeNode>],
        type_env: &TypeEnv,
    ) -> ExtShape {
        ExtShape::fresh_holding(result_ty, arg_tys, type_env)
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

/// The number of elements an array's storage has room for.
/// Type: Array a -> I64
pub fn array_get_capacity() -> (Arc<ExprNode>, QualType) {
    const ARR_NAME: &str = "arr";

    let expr = expr_abs(
        vec![var_local(ARR_NAME)],
        expr_builtin(
            Box::new(ArrayGetCapacityOp {
                arr_name: FullName::local(ARR_NAME),
            }),
            make_i64_ty(),
            None,
        ),
        None,
    );
    let array_ty = type_tyapp(make_array_ty(), type_tyvar_star("a"));
    let qual_ty = QualType::from_type(type_arrow(array_ty, make_i64_ty()));
    (expr, qual_ty)
}

/// Reads the field at `field_idx` out of the boxed struct `var_name` names: what the field getter
/// `@f` of a boxed struct and a struct pattern over one read a field with.
#[derive(Clone, Serialize, Deserialize)]
pub struct StructGetOp {
    pub var_name: FullName,
    field_idx: usize,
    /// The reference-counting state the objects this op reference-counts inside `generate` are
    /// known to be in, which those operations run under; `Unknown` has them read it.
    pub(crate) assumed_state: RcState,
    /// Whether the result is lent (`BuiltinOp::lending`): read out without a retain, while the
    /// container goes on holding it.
    pub(crate) lend: bool,
}

impl StructGetOp {
    /// The getter of the field `field_idx` of the boxed struct `container` names.
    pub fn of_field(container: &FullName, field_idx: usize) -> Self {
        StructGetOp {
            var_name: container.clone(),
            field_idx,
            assumed_state: RcState::Unknown,
            lend: false,
        }
    }

    /// The index of the field this operation reads.
    pub(crate) fn field_index(&self) -> usize {
        self.field_idx
    }

    /// How this getter takes its field out of a container of type `container_ty`.
    fn field_read(&self, container_ty: &Arc<TypeNode>, type_env: &TypeEnv) -> ComponentRead {
        assert!(
            container_ty.is_box(type_env),
            "a getter of field {} reads a boxed struct, and the getter of the unboxed `{}` takes it \
             apart with a struct pattern",
            self.field_idx,
            container_ty.to_string()
        );
        let field_ty = &container_ty.field_types(type_env)[self.field_idx];
        if field_ty.is_fully_unboxed(type_env) {
            ComponentRead::Copied
        } else if self.lend {
            ComponentRead::Lent
        } else {
            ComponentRead::Retained
        }
    }
}

/// How a read takes a component — a struct's field, a union's payload — out of its container,
/// which decides what the read counts and whether it borrows the container.
#[derive(PartialEq)]
enum ComponentRead {
    /// The component holds no reference, so it is copied out of the borrowed container and nothing
    /// is counted.
    Copied,
    /// The component is moved out of an unboxed container, which the read consumes: the references
    /// the container held are the component's from there on, and nothing is counted.
    Moved,
    /// The component is read out of a borrowed boxed container and retained, so the reader holds a
    /// reference of its own and the container keeps the one it holds.
    Retained,
    /// The component is read out of a borrowed boxed container that goes on holding it for the
    /// reader, so nothing is counted (`BuiltinOp::lending`).
    Lent,
}

impl ComponentRead {
    /// The values a read of this kind reference-counts inside `generate`.
    fn internal_rc_targets(&self) -> Vec<RcTarget> {
        match self {
            ComponentRead::Retained => vec![RcTarget::Result(vec![])],
            ComponentRead::Copied | ComponentRead::Moved | ComponentRead::Lent => vec![],
        }
    }
}

#[typetag::serde]
impl BuiltinOp for StructGetOp {
    fn generate<'c, 'm>(&self, gc: &mut Generator<'c, 'm>, ty: &Arc<TypeNode>) -> Object<'c> {
        // The value of a field getter is the field, so `ty` is the field's type.
        let container_ty = gc.get_scoped_type(&self.var_name);
        if gc.config.develop_mode {
            assert_eq!(
                &container_ty.field_types(gc.type_env())[self.field_idx],
                ty,
                "the value of a getter of field {} of `{}` is that field",
                self.field_idx,
                container_ty.to_string()
            );
        }
        let struct_obj = gc.get_scoped_obj_noretain(&self.var_name);
        let field = ObjectFieldType::move_out_struct_field(gc, &struct_obj, self.field_idx as u32);
        if self.field_read(&container_ty, gc.type_env()) == ComponentRead::Retained {
            gc.retain(field.clone(), self.assumed_state);
        }
        field
    }

    fn name(&self) -> String {
        format!(
            "struct_get_{}({})",
            self.field_idx,
            self.var_name.to_string()
        )
    }

    fn free_vars_mut(&mut self) -> Vec<&mut FullName> {
        vec![&mut self.var_name]
    }

    /// The value read is the field's, and the other fields stay in the struct.
    fn lambda_set_flow(&self, flow: &mut BuiltinFlow) {
        let s = flow.operand(0);
        let field = flow.field(&s, self.field_index());
        flow.same(&field, &flow.result());
        flow.no_other_flow(&s);
    }

    fn borrows_operand(&self, i: usize, _arg_tys: &[Arc<TypeNode>], _type_env: &TypeEnv) -> bool {
        // A field getter takes exactly the container, so operand 0 is it.
        i == 0
    }

    fn operand_holding_result(
        &self,
        _arg_tys: &[Arc<TypeNode>],
        _type_env: &TypeEnv,
    ) -> Option<usize> {
        // A field getter reads a boxed struct (`field_read`), operand 0, which keeps holding the
        // field.
        Some(0)
    }

    fn result_prov(
        &self,
        result_ty: &Arc<TypeNode>,
        _arg_tys: &[Arc<TypeNode>],
        type_env: &TypeEnv,
    ) -> Provenance {
        // A field holding a reference comes out of a boxed container, whose contents are not
        // tracked, and a field holding none has no leaf to say anything about.
        Provenance::uniform(result_ty, type_env, LeafOrigin::Unknown)
    }

    fn result_locality(
        &self,
        result_ty: &Arc<TypeNode>,
        arg_tys: &[Arc<TypeNode>],
        type_env: &TypeEnv,
    ) -> ExtShape {
        // A field getter takes exactly the container, so `arg_tys[0]` is it.
        read_component_locality(result_ty, arg_tys, type_env, self.field_index())
    }

    fn assuming(&self, state: RcState) -> Box<dyn BuiltinOp> {
        let mut c = self.clone();
        c.assumed_state = state;
        Box::new(c)
    }

    fn assumed_state(&self) -> RcState {
        self.assumed_state
    }

    fn lending(&self) -> Box<dyn BuiltinOp> {
        let mut c = self.clone();
        c.lend = true;
        Box::new(c)
    }

    fn lends(&self) -> bool {
        self.lend
    }

    fn internal_rc_targets(&self, arg_tys: &[Arc<TypeNode>], type_env: &TypeEnv) -> Vec<RcTarget> {
        // A field getter takes exactly the container, so `arg_tys[0]` is it.
        self.field_read(&arg_tys[0], type_env).internal_rc_targets()
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

/// The field getter `@f` of a struct: a function of type `S -> F` returning the field `f`.
///
/// The getter of a boxed struct reads the field with `StructGetOp`, which borrows the struct. An
/// unboxed struct holds its fields' references itself, so its getter takes it apart with the struct
/// pattern `S { f : v, _ }`, as source code that destructures the struct does.
pub fn struct_get(definition: &TypeDefn, field_name: &str) -> (Arc<ExprNode>, QualType) {
    // Find the index of `field_name` in the given struct.
    let (field_idx, field) = definition.get_field_by_name(field_name).unwrap();

    let str_ty = definition.applied_type();
    const VAR_NAME: &str = "str_obj";
    const FIELD_NAME: &str = "field";
    let body = if definition.as_struct().is_boxed() {
        expr_builtin(
            Box::new(StructGetOp::of_field(
                &FullName::local(VAR_NAME),
                field_idx as usize,
            )),
            field.ty.clone(),
            None,
        )
    } else {
        let pattern = PatternNode::make_struct_with_srcs(
            Arc::new(definition.tycon()),
            vec![(
                field.name.clone(),
                None,
                PatternNode::make_var(var_local(FIELD_NAME), None),
            )],
            true,
        );
        expr_let(
            pattern,
            expr_var(FullName::local(VAR_NAME), None),
            expr_var(FullName::local(FIELD_NAME), None),
            None,
        )
    };
    let expr = expr_abs(vec![var_local(VAR_NAME)], body, None);
    let ty = type_arrow(str_ty, field.ty.clone());
    let qual_ty = QualType::from_type(ty);
    (expr, qual_ty)
}

/// Allocate a struct/tuple and fill it with the operand values, in field-declaration order. The
/// struct type is the value type of the enclosing expression. This is the RC IR counterpart of the
/// `Expr::MakeStruct` AST node, reading its operands as pre-evaluated atoms.
#[derive(Clone, Serialize, Deserialize)]
pub struct MakeStructOp {
    pub field_names: Vec<FullName>,
}

#[typetag::serde]
impl BuiltinOp for MakeStructOp {
    fn generate<'c, 'm>(&self, gc: &mut Generator<'c, 'm>, ty: &Arc<TypeNode>) -> Object<'c> {
        let mut str_obj = create_obj(ty.clone(), &vec![], None, gc, Some("allocate_MakeStruct"));
        let offset = if ty.is_box(gc.type_env()) { 1 } else { 0 };
        for (i, name) in self.field_names.iter().enumerate() {
            let field_obj = gc.get_scoped_obj_noretain(name);
            str_obj = str_obj.insert_field_object(gc, i as u32 + offset, &field_obj);
        }
        str_obj
    }

    fn name(&self) -> String {
        format!(
            "struct_make({})",
            self.field_names
                .iter()
                .map(|n| n.to_string())
                .collect::<Vec<_>>()
                .join(", ")
        )
    }

    fn free_vars_mut(&mut self) -> Vec<&mut FullName> {
        self.field_names.iter_mut().collect()
    }

    fn result_prov(
        &self,
        result_ty: &Arc<TypeNode>,
        _arg_tys: &[Arc<TypeNode>],
        type_env: &TypeEnv,
    ) -> Provenance {
        // A boxed struct is a fresh allocation (its single boxed leaf is at the root path). An
        // unboxed struct lays out its fields, so field `i`'s boxed leaves carry constructor operand
        // `i` (the path's head is the field index, its tail the position within that field).
        Provenance::build_shape(result_ty, type_env, &|path| match path.split_first() {
            None => sole_origin(LeafOrigin::Fresh),
            Some((i, rest)) => sole_origin(LeafOrigin::Arg(*i, rest.to_vec())),
        })
    }

    fn result_locality(
        &self,
        result_ty: &Arc<TypeNode>,
        arg_tys: &[Arc<TypeNode>],
        type_env: &TypeEnv,
    ) -> ExtShape {
        // A boxed struct is a fresh allocation holding the operands; an unboxed struct lays out
        // its fields, so field `i`'s boxed leaves carry constructor operand `i` (the path's head is
        // the field index, its tail the position within that field).
        if result_ty.is_box(type_env) {
            return ExtShape::fresh_holding(result_ty, arg_tys, type_env);
        }
        ExtShape::build_shape(result_ty, type_env, &|path| {
            let (i, rest) = path
                .split_first()
                .expect("a boxed leaf of an unboxed struct has a non-empty path");
            LeafCond::input_leaf(*i, rest.to_vec())
        })
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

/// A number literal standing as an element of `ConstantArrayLitOp`.
#[derive(Clone, Serialize, Deserialize)]
pub enum NumberLiteral {
    /// A literal of an integer type.
    Int(IntLitOp),
    /// A literal of a floating-point type.
    Float(FloatLitOp),
}

impl NumberLiteral {
    /// The literal `op` is, and `None` where `op` is not a number literal.
    pub fn of_op(op: &dyn BuiltinOp) -> Option<NumberLiteral> {
        let op = op.as_any();
        if let Some(op) = op.downcast_ref::<IntLitOp>() {
            return Some(NumberLiteral::Int(op.clone()));
        }
        op.downcast_ref::<FloatLitOp>()
            .map(|op| NumberLiteral::Float(op.clone()))
    }

    /// The literal as an operation, for evaluating and naming it.
    fn op(&self) -> &dyn BuiltinOp {
        match self {
            NumberLiteral::Int(op) => op,
            NumberLiteral::Float(op) => op,
        }
    }
}

/// Evaluates an array literal whose elements are all number literals: an array whose storage is a
/// constant in the program's data, which no evaluation allocates or fills.
///
/// The storage is shared by every evaluation of the literal, so a write into its elements copies it
/// first, as a write into the bytes of a string literal does.
#[derive(Clone, Serialize, Deserialize)]
pub struct ConstantArrayLitOp {
    /// The elements, in order. There is at least one. Shared, so that a copy of the op costs the
    /// same however many elements the literal has: the optimizer copies an op wherever it copies or
    /// rewrites the expression holding it.
    pub elements: Arc<[NumberLiteral]>,
}

#[typetag::serde]
impl BuiltinOp for ConstantArrayLitOp {
    fn generate<'c, 'm>(&self, gc: &mut Generator<'c, 'm>, ty: &Arc<TypeNode>) -> Object<'c> {
        let elem_ty = ty.field_types(gc.type_env())[0].clone();
        let embedded_ty = elem_ty.get_embedded_type(gc);
        let values = self
            .elements
            .iter()
            .map(|element| {
                let value = element.op().generate(gc, &elem_ty).value(gc);
                assert!(
                    value.is_const() && value.get_type() == embedded_ty,
                    "the literal `{}` of `{}` is not a constant of the type the type is embedded as",
                    element.op().name(),
                    elem_ty.to_string()
                );
                value
            })
            .collect::<Vec<_>>();
        // The values are all of `embedded_ty`, which the assertion above checks.
        let elements = unsafe { ArrayValue::new_const_array(&embedded_ty, &values) };
        // A literal's name spells its value in full, so equal names make equal elements.
        let mut contents = HashSource::default();
        contents.push_list(self.elements.iter().map(|element| element.op().name()));
        make_array_of_global_storage(gc, elem_ty, elements, &contents)
    }

    fn name(&self) -> String {
        format!(
            "constant_array_lit({})",
            self.elements
                .iter()
                .map(|element| element.op().name())
                .collect::<Vec<_>>()
                .join(", ")
        )
    }

    fn free_vars_mut(&mut self) -> Vec<&mut FullName> {
        vec![]
    }

    /// The array is a constant in the program's data, so a copy of the literal where the value is
    /// named costs what naming it costs.
    fn is_free_to_duplicate(&self) -> bool {
        true
    }

    fn result_prov(
        &self,
        result_ty: &Arc<TypeNode>,
        _arg_tys: &[Arc<TypeNode>],
        type_env: &TypeEnv,
    ) -> Provenance {
        global_storage_array_prov(result_ty, type_env)
    }

    fn result_locality(
        &self,
        result_ty: &Arc<TypeNode>,
        _arg_tys: &[Arc<TypeNode>],
        type_env: &TypeEnv,
    ) -> ExtShape {
        global_storage_array_locality(result_ty, type_env)
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

/// Allocate an array whose length equals the number of operands and fill it with them. The array
/// type is the value type of the enclosing expression. This is the RC IR counterpart of the
/// `Expr::ArrayLit` AST node, reading its operands as pre-evaluated atoms.
#[derive(Clone, Serialize, Deserialize)]
pub struct ArrayLitOp {
    /// The local bindings holding the elements, in the order they are written into the array.
    pub elem_names: Vec<FullName>,
}

#[typetag::serde]
impl BuiltinOp for ArrayLitOp {
    fn generate<'c, 'm>(&self, gc: &mut Generator<'c, 'm>, ty: &Arc<TypeNode>) -> Object<'c> {
        let len = gc
            .context
            .i64_type()
            .const_int(self.elem_names.len() as u64, false);
        let elem_ty = ty.field_types(gc.type_env())[0].clone();
        let storage = alloc_array_storage(gc, elem_ty, len, CapacityCheck::Run);
        let storage_val = storage.value(gc);
        let array = build_array_value(gc, ty.clone(), storage_val, len, len, "array_literal");
        let buf = get_array_storage_buf(gc, &array);
        for (i, name) in self.elem_names.iter().enumerate() {
            let value = gc.get_scoped_obj_noretain(name);
            let idx = gc.context.i64_type().const_int(i as u64, false);
            ObjectFieldType::write_to_array_buf(gc, None, buf, idx, value, false, RcState::Unknown);
        }
        array
    }

    fn name(&self) -> String {
        format!(
            "array_lit({})",
            self.elem_names
                .iter()
                .map(|n| n.to_string())
                .collect::<Vec<_>>()
                .join(", ")
        )
    }

    fn free_vars_mut(&mut self) -> Vec<&mut FullName> {
        self.elem_names.iter_mut().collect()
    }

    fn result_prov(
        &self,
        result_ty: &Arc<TypeNode>,
        _arg_tys: &[Arc<TypeNode>],
        type_env: &TypeEnv,
    ) -> Provenance {
        Provenance::uniform(result_ty, type_env, LeafOrigin::Fresh)
    }

    fn result_locality(
        &self,
        result_ty: &Arc<TypeNode>,
        arg_tys: &[Arc<TypeNode>],
        type_env: &TypeEnv,
    ) -> ExtShape {
        ExtShape::fresh_holding(result_ty, arg_tys, type_env)
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

/// Call a C function. This is the RC IR counterpart of the `Expr::FFICall` AST node. `arg_names`
/// are the operands; when `is_io`, the last one is the input `IOState` token, which establishes the
/// ordering dependency but is not passed to C.
#[derive(Clone, Serialize, Deserialize)]
pub struct FFICallOp {
    pub fun_name: Name,
    pub ret_tycon: Arc<TyCon>,
    pub param_tycons: Vec<Arc<TyCon>>,
    pub is_var_args: bool,
    pub is_io: bool,
    pub arg_names: Vec<FullName>,
}

#[typetag::serde]
impl BuiltinOp for FFICallOp {
    fn generate<'c, 'm>(&self, gc: &mut Generator<'c, 'm>, ty: &Arc<TypeNode>) -> Object<'c> {
        // The return object's type is the value type of this expression: `(IOState, ret)` when
        // `is_io`, else `ret`.
        let obj = create_obj(ty.clone(), &vec![], None, gc, Some("allocate_CallC"));
        // The C arguments are all operands except the trailing IOState token (when `is_io`).
        let c_arg_count = if self.is_io {
            self.arg_names.len() - 1
        } else {
            self.arg_names.len()
        };
        let arg_objs = self.arg_names[..c_arg_count]
            .iter()
            .map(|name| gc.get_scoped_obj_noretain(name))
            .collect::<Vec<_>>();
        gc.build_ffi_call_core(
            obj,
            &self.fun_name,
            &self.ret_tycon,
            &self.param_tycons,
            self.is_var_args,
            arg_objs,
            self.is_io,
        )
    }

    fn name(&self) -> String {
        format!(
            "ffi_call{}[{}]({})",
            if self.is_io { "_ios" } else { "" },
            self.fun_name,
            self.arg_names
                .iter()
                .map(|n| n.to_string())
                .collect::<Vec<_>>()
                .join(", ")
        )
    }

    fn free_vars_mut(&mut self) -> Vec<&mut FullName> {
        self.arg_names.iter_mut().collect()
    }

    fn result_locality(
        &self,
        result_ty: &Arc<TypeNode>,
        _arg_tys: &[Arc<TypeNode>],
        type_env: &TypeEnv,
    ) -> ExtShape {
        // It calls C.
        ExtShape::always(result_ty, type_env)
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

/// Project a captured value out of a lifted closure's capture object, retaining it (a
/// retain-getter). Lowering emits this at the entry of a lifted closure function to bind each
/// captured variable. `cap_tys` are the types of all captured values, needed to reconstruct the
/// capture object's layout.
#[derive(Clone, Serialize, Deserialize)]
pub struct CaptureProjectOp {
    pub cap_name: FullName,
    pub cap_idx: usize,
    pub cap_tys: Vec<Arc<TypeNode>>,
    /// The reference-counting state the objects this op reference-counts inside `generate` are
    /// known to be in, which those operations run under; `Unknown` has them read it.
    pub(crate) assumed_state: RcState,
}

#[typetag::serde]
impl BuiltinOp for CaptureProjectOp {
    fn generate<'c, 'm>(&self, gc: &mut Generator<'c, 'm>, ty: &Arc<TypeNode>) -> Object<'c> {
        gc.build_capture_project(
            &self.cap_name,
            self.cap_idx,
            &self.cap_tys,
            ty,
            self.assumed_state,
        )
    }

    fn name(&self) -> String {
        format!(
            "capture_project_{}({})",
            self.cap_idx,
            self.cap_name.to_string()
        )
    }

    fn free_vars_mut(&mut self) -> Vec<&mut FullName> {
        vec![&mut self.cap_name]
    }

    fn borrows_operand(&self, i: usize, _arg_tys: &[Arc<TypeNode>], _type_env: &TypeEnv) -> bool {
        i == 0
    }

    fn result_locality(
        &self,
        result_ty: &Arc<TypeNode>,
        _arg_tys: &[Arc<TypeNode>],
        type_env: &TypeEnv,
    ) -> ExtShape {
        // The capture object is operand 0 and is always boxed (lowering fixes its type), so a
        // captured value comes out of it by the take-out rule.
        let container = LeafCond::input_leaf(0, vec![]);
        ExtShape::uniform(result_ty, type_env, LeafCond::take_out_of(&container))
    }

    fn assuming(&self, state: RcState) -> Box<dyn BuiltinOp> {
        let mut c = self.clone();
        c.assumed_state = state;
        Box::new(c)
    }

    fn assumed_state(&self) -> RcState {
        self.assumed_state
    }

    fn internal_rc_targets(
        &self,
        _arg_tys: &[Arc<TypeNode>],
        _type_env: &TypeEnv,
    ) -> Vec<RcTarget> {
        // `build_capture_project` retains the captured value it read out.
        vec![RcTarget::Result(vec![])]
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

/// Make a value of a type that occupies no storage. Such a value carries no information, so the one
/// made here stands for any other of its type: lifting a lambda leaves a capture of such a type out
/// of the closure and binds the captured name to this instead, which is what lets a closure whose
/// captures are all of such types carry no capture object at all.
#[derive(Clone, Serialize, Deserialize)]
pub struct NoStorageValueOp {}

#[typetag::serde]
impl BuiltinOp for NoStorageValueOp {
    fn generate<'c, 'm>(&self, gc: &mut Generator<'c, 'm>, ty: &Arc<TypeNode>) -> Object<'c> {
        // Which captures are left out is decided by `occupies_no_storage`, which reads the object
        // the generator builds, while the storage a value takes is what LLVM makes of that object.
        // Reaching here with a type LLVM gives a size to means the closure dropped a capture its
        // reader still reads.
        let llvm_ty = gc.embedded_type_of(ty);
        assert!(
            gc.is_zero_sized(llvm_ty),
            "`{}` occupies no storage as a Fix type, and takes storage as an LLVM type",
            ty.to_string(),
        );
        create_obj(ty.clone(), &vec![], None, gc, Some("no_storage_value"))
    }

    fn name(&self) -> String {
        "no_storage_value".to_string()
    }

    fn free_vars_mut(&mut self) -> Vec<&mut FullName> {
        vec![]
    }

    fn result_locality(
        &self,
        result_ty: &Arc<TypeNode>,
        arg_tys: &[Arc<TypeNode>],
        type_env: &TypeEnv,
    ) -> ExtShape {
        ExtShape::fresh_holding(result_ty, arg_tys, type_env)
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

/// The body of a struct's `punch_x`: field `field_idx` is moved out of the struct bound to
/// `var_name`, and is returned together with the punched struct, whose type records the hole.
#[derive(Clone, Serialize, Deserialize)]
pub struct StructPunchOp {
    /// The operand: the struct the field is moved out of.
    pub var_name: FullName,
    /// The index of the field moved out, in the struct's layout — the slot the result's punched
    /// struct carries as a hole.
    field_idx: usize,
    /// Whether a struct that is shared is cloned before the field is moved out. Where false, the
    /// operand is taken to be uniquely owned already.
    pub(crate) force_unique: bool,
    /// The reference-counting state the object this op's declared uniqueness check tests is known
    /// to be in, which the check runs under; `Unknown` has it read the state.
    pub(crate) assumed_state: RcState,
}

impl StructPunchOp {
    /// The path of the argument's boxed leaf that the result's boxed leaf at `path` carries, where
    /// the struct is unboxed. A leaf of the punched-struct component sits at the path it had in the
    /// argument; a leaf of the moved-out field sits under the punched field.
    fn arg_leaf_path(&self, path: &FieldPath) -> FieldPath {
        // A boxed leaf of the result descends through the field or through the punched struct.
        let (head, rest) = path
            .split_first()
            .expect("a boxed leaf of an unboxed pair has a non-empty path");
        if *head == PUNCHED_STRUCT_FIELD {
            assert_ne!(
                rest.first(),
                Some(&self.field_idx),
                "the punched struct holds nothing at field {}, so leaf {:?} names no value",
                self.field_idx,
                path
            );
            return rest.to_vec();
        }
        let mut arg_path = vec![self.field_idx];
        arg_path.extend_from_slice(rest);
        arg_path
    }
}

#[typetag::serde]
impl BuiltinOp for StructPunchOp {
    fn generate<'c, 'm>(&self, gc: &mut Generator<'c, 'm>, ret_ty: &Arc<TypeNode>) -> Object<'c> {
        // Get the argument object (the struct value).
        let struct_obj = gc.get_scoped_obj(&self.var_name);

        // Punching moves a field out of the struct, so the struct has to be uniquely owned.
        let struct_obj = force_unique_or_assert(
            gc,
            struct_obj,
            Some(ReplacedPart::Field(self.field_idx)),
            self.force_unique,
            self.assumed_state,
        );

        // Move out struct field value without releasing the struct itself.
        let field = ObjectFieldType::move_out_struct_field(gc, &struct_obj, self.field_idx as u32);

        // Create the return value.
        let pair = create_obj(ret_ty.clone(), &vec![], None, gc, Some("ret_of_punch"));
        let pair = pair.insert_field_object(gc, 0, &field);
        let pair = pair.insert_field_object(gc, 1, &struct_obj);

        pair
    }

    fn name(&self) -> String {
        format!(
            "struct_punch_{}{}({})",
            self.field_idx,
            if self.force_unique { "" } else { "[unique]" },
            self.var_name.to_string()
        )
    }

    fn free_vars_mut(&mut self) -> Vec<&mut FullName> {
        vec![&mut self.var_name]
    }

    /// The punched struct is laid out as the struct, and the field moved out is the struct's.
    fn lambda_set_flow(&self, flow: &mut BuiltinFlow) {
        let s = flow.operand(0);
        let result = flow.result();
        let punched = flow.field(&result, PUNCHED_STRUCT_FIELD);
        flow.same(&punched, &s);
        let moved = flow.field(&result, 0);
        let field = flow.field(&s, self.field_idx);
        flow.same(&moved, &field);
    }

    fn unique_check_operand(
        &self,
        arg_tys: &[Arc<TypeNode>],
        type_env: &TypeEnv,
    ) -> Option<UniqueCheckOperand> {
        if !self.force_unique {
            return None;
        }
        unique_check_on_boxed_leaf(0, vec![], arg_tys, type_env)
    }

    fn assuming(&self, state: RcState) -> Box<dyn BuiltinOp> {
        let mut c = self.clone();
        c.assumed_state = state;
        Box::new(c)
    }

    fn assumed_state(&self) -> RcState {
        self.assumed_state
    }

    fn assuming_unique(&self) -> Box<dyn BuiltinOp> {
        let mut c = self.clone();
        c.force_unique = false;
        Box::new(c)
    }

    fn result_prov(
        &self,
        result_ty: &Arc<TypeNode>,
        _arg_tys: &[Arc<TypeNode>],
        type_env: &TypeEnv,
    ) -> Provenance {
        // The result is `(field, punched struct)`.
        //
        // A punched boxed struct is uniquely owned either way, for the reason
        // `ArrayPunchOp::result_prov` gives, and that is what lets the `plug_in` completing the
        // update drop its own check. The field is moved out without a retain, so another holder of
        // it may still be live and its leaves stay `Unknown`.
        //
        // Punching an unboxed struct only takes it apart in registers: the field and the remaining
        // fields carry the argument's, and nothing is retained or released. Declaring those
        // passthroughs is what carries a boxed field — an array in a loop state, say — through
        // `mod`/`act` with what is known about it intact. The punched struct holds nothing at the
        // punched field, so every leaf it has is one it keeps, at the path it had in the argument.
        let punched_ty = &result_ty.field_types(type_env)[PUNCHED_STRUCT_FIELD];
        if punched_ty.is_box(type_env) {
            return Provenance::fresh_under(result_ty, type_env, &[PUNCHED_STRUCT_FIELD]);
        }
        Provenance::build_shape(result_ty, type_env, &|path| {
            sole_origin(LeafOrigin::Arg(0, self.arg_leaf_path(path)))
        })
    }

    fn result_locality(
        &self,
        result_ty: &Arc<TypeNode>,
        _arg_tys: &[Arc<TypeNode>],
        type_env: &TypeEnv,
    ) -> ExtShape {
        // The result is `(field, punched struct)`.
        //
        // A punched boxed struct is uniquely owned either way, so the punch rule decides it.
        //
        // Punching an unboxed struct only takes it apart in registers, so every result leaf names
        // the same object the operand's does — the field component the operand's leaf at the punched
        // field, the punched-struct component the operand's leaf at the same path.
        let punched_ty = &result_ty.field_types(type_env)[PUNCHED_STRUCT_FIELD];
        if punched_ty.is_box(type_env) {
            return punched_out_locality(result_ty, type_env, 0, PUNCHED_STRUCT_FIELD);
        }
        ExtShape::build_shape(result_ty, type_env, &|path| {
            LeafCond::input_leaf(0, self.arg_leaf_path(path))
        })
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

/// The index of the punched struct in the result of a struct punch, `(field, punched struct)`.
const PUNCHED_STRUCT_FIELD: usize = 1;

/// The `punch_x` function of a struct: for a struct `S` with a field `x` of type `F`, a function of
/// type `S -> (F, Sx)` that moves the field out. `Sx` is `S` punched at `x` — the memory layout of
/// `S`, with the slot at `x` a hole whose value has moved out.
///
/// The field is handed over without being reference counted, so the struct it is taken out of has to
/// be uniquely owned. `force_unique` picks how that is met, as `force_unique_or_assert` describes:
/// forcing it clones a struct that is shared, and leaving it off takes the caller's guarantee that
/// the struct is unique. That guarantee is what keeps `S` and `Sx` apart — a shared struct punched
/// without a clone leaves the two types naming one region of memory.
pub fn struct_punch(
    definition: &TypeDefn,
    field_name: &str,
    force_unique: bool,
) -> (Arc<ExprNode>, QualType) {
    // Find the index of `field_name` in the given struct.
    let (field_idx, field) = definition.get_field_by_name(field_name).unwrap();

    let str_ty = definition.applied_type();
    let punched_ty = str_ty.to_punched_struct(field_idx as usize);
    let dst_ty = make_tuple_ty(vec![field.ty.clone(), punched_ty]);
    let ty = type_arrow(str_ty, dst_ty.clone());
    let qual_ty = QualType::from_type(ty);

    const VAR_NAME: &str = "struct_value";
    let expr = expr_abs(
        vec![var_local(VAR_NAME)],
        expr_builtin(
            Box::new(StructPunchOp {
                assumed_state: RcState::Unknown,
                var_name: FullName::local(VAR_NAME),
                field_idx: field_idx as usize,
                force_unique,
            }),
            dst_ty,
            None,
        ),
        None,
    );
    (expr, qual_ty)
}

/// The body of a struct's `plug_in_x`: the value bound to `field_name` is moved into the hole of the
/// punched struct bound to `punched_struct_name`, giving back the struct type the hole was punched
/// out of.
#[derive(Clone, Serialize, Deserialize)]
pub struct StructPlugInOp {
    punched_struct_name: FullName,
    pub field_name: FullName,
    field_idx: usize,
    pub(crate) force_unique: bool,
    /// The reference-counting state the object this op's declared uniqueness check tests is known
    /// to be in, which the check runs under; `Unknown` has it read the state.
    pub(crate) assumed_state: RcState,
}

#[typetag::serde]
impl BuiltinOp for StructPlugInOp {
    fn generate<'c, 'm>(
        &self,
        gc: &mut Generator<'c, 'm>,
        struct_ty: &Arc<TypeNode>,
    ) -> Object<'c> {
        // Get the first argument, a punched struct value, and the second argument, a field value.
        let punched_struct = gc.get_scoped_obj(&self.punched_struct_name);
        let field = gc.get_scoped_obj(&self.field_name);

        // Make the punched struct unique before plugging-in the field value.
        let punched_struct = force_unique_or_assert(
            gc,
            punched_struct,
            None,
            self.force_unique,
            self.assumed_state,
        );

        // Convert type of punched_struct into the struct type.
        let punched_value = punched_struct.value(gc);
        let struct_obj = Object::new(punched_value, struct_ty.clone(), gc);

        // Move the field value into the struct value.
        let struct_obj =
            ObjectFieldType::move_into_struct_field(gc, struct_obj, self.field_idx as u32, &field);

        struct_obj
    }

    fn name(&self) -> String {
        format!(
            "struct_plug_in_{}{}({}, {})",
            self.field_idx,
            if self.force_unique { "" } else { "[unique]" },
            self.field_name.to_string(),
            self.punched_struct_name.to_string(),
        )
    }

    fn free_vars_mut(&mut self) -> Vec<&mut FullName> {
        vec![&mut self.punched_struct_name, &mut self.field_name]
    }

    /// The struct is laid out as the punched struct, and the value becomes its field.
    fn lambda_set_flow(&self, flow: &mut BuiltinFlow) {
        let result = flow.result();
        flow.same(&flow.operand(0), &result);
        let field = flow.field(&result, self.field_idx);
        flow.same(&field, &flow.operand(1));
    }

    fn unique_check_operand(
        &self,
        arg_tys: &[Arc<TypeNode>],
        type_env: &TypeEnv,
    ) -> Option<UniqueCheckOperand> {
        if !self.force_unique {
            return None;
        }
        unique_check_on_boxed_leaf(PLUG_IN_PUNCHED_ARG, vec![], arg_tys, type_env)
    }

    fn assuming(&self, state: RcState) -> Box<dyn BuiltinOp> {
        let mut c = self.clone();
        c.assumed_state = state;
        Box::new(c)
    }

    fn assumed_state(&self) -> RcState {
        self.assumed_state
    }

    fn assuming_unique(&self) -> Box<dyn BuiltinOp> {
        let mut c = self.clone();
        c.force_unique = false;
        Box::new(c)
    }

    fn result_prov(
        &self,
        result_ty: &Arc<TypeNode>,
        _arg_tys: &[Arc<TypeNode>],
        type_env: &TypeEnv,
    ) -> Provenance {
        replaced_field_prov(
            result_ty,
            type_env,
            self.field_idx,
            PLUG_IN_PUNCHED_ARG,
            PLUG_IN_FIELD_ARG,
        )
    }

    fn result_locality(
        &self,
        result_ty: &Arc<TypeNode>,
        arg_tys: &[Arc<TypeNode>],
        type_env: &TypeEnv,
    ) -> ExtShape {
        replaced_field_locality(
            result_ty,
            arg_tys,
            type_env,
            self.field_idx,
            PLUG_IN_PUNCHED_ARG,
            PLUG_IN_FIELD_ARG,
        )
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

/// The operand positions of a struct `plug_in`: the punched struct, then the field value.
const PLUG_IN_PUNCHED_ARG: usize = 0;
const PLUG_IN_FIELD_ARG: usize = 1;

/// The provenance of a struct rebuilt with the field at `field_idx` replaced, given the operand
/// positions of the struct and of the new field value.
///
/// A boxed struct comes back uniquely owned: the op clones it when shared, and the version without
/// that check runs only where uniqueness is established already, by the optimizer having proven it or
/// by the caller of the unsafe primitive having promised it. The result's uniqueness therefore does
/// not depend on the input, like an array set, which is what lets a chain of field updates drop every
/// check after the first.
///
/// An unboxed struct is repackaged in registers: the replaced field carries the value operand's leaf
/// and every other field the struct operand's, with nothing retained or released. Declaring those
/// passthroughs is what carries a boxed field — an array in a loop state, say — through `mod`/`act`
/// with what is known about it intact. The struct operand's leaf at the replaced field reaches no
/// result path and so stays consumed, which is what `set` does with it: it releases the value it
/// replaces. A punched struct holds nothing at that field, so a `plug_in` operand has no leaf there.
fn replaced_field_prov(
    result_ty: &Arc<TypeNode>,
    type_env: &TypeEnv,
    field_idx: usize,
    struct_arg: usize,
    value_arg: usize,
) -> Provenance {
    if result_ty.is_box(type_env) {
        return Provenance::uniform(result_ty, type_env, LeafOrigin::Fresh);
    }
    Provenance::build_shape(result_ty, type_env, &|path| {
        // A boxed leaf of an unboxed struct starts with a field index.
        let (field, rest) = path
            .split_first()
            .expect("a boxed leaf of an unboxed struct has a non-empty path");
        if *field == field_idx {
            sole_origin(LeafOrigin::Arg(value_arg, rest.to_vec()))
        } else {
            sole_origin(LeafOrigin::Arg(struct_arg, path.clone()))
        }
    })
}

/// The locality of component `component` read out of a container that is the op's sole operand —
/// a struct's field, a union's payload.
///
/// Out of a boxed container the component is read by the take-out rule; out of an unboxed one it is
/// a pure projection carrying the container's leaf at that component.
fn read_component_locality(
    result_ty: &Arc<TypeNode>,
    arg_tys: &[Arc<TypeNode>],
    type_env: &TypeEnv,
    component: usize,
) -> ExtShape {
    const CONTAINER_ARG: usize = 0;
    if arg_tys[CONTAINER_ARG].is_box(type_env) {
        let container = LeafCond::input_leaf(CONTAINER_ARG, vec![]);
        return ExtShape::uniform(result_ty, type_env, LeafCond::take_out_of(&container));
    }
    ExtShape::build_shape(result_ty, type_env, &|path: &FieldPath| {
        let mut arg_path = vec![component];
        arg_path.extend_from_slice(path);
        LeafCond::input_leaf(CONTAINER_ARG, arg_path)
    })
}

/// The locality of a struct rebuilt with the field at `field_idx` replaced, given the operand
/// positions of the struct and of the new field value.
///
/// A boxed struct comes back force-uniqued (or unique by the caller's promise, where the check is
/// dropped), so its root is local and it holds what the operands held. An unboxed struct is
/// repackaged in registers, so the replaced field names the value operand's object and every other
/// field the struct operand's.
fn replaced_field_locality(
    result_ty: &Arc<TypeNode>,
    arg_tys: &[Arc<TypeNode>],
    type_env: &TypeEnv,
    field_idx: usize,
    struct_arg: usize,
    value_arg: usize,
) -> ExtShape {
    if result_ty.is_box(type_env) {
        return ExtShape::fresh_holding(result_ty, arg_tys, type_env);
    }
    ExtShape::build_shape(result_ty, type_env, &|path| {
        // A boxed leaf of an unboxed struct starts with a field index.
        let (field, rest) = path
            .split_first()
            .expect("a boxed leaf of an unboxed struct has a non-empty path");
        if *field == field_idx {
            LeafCond::input_leaf(value_arg, rest.to_vec())
        } else {
            LeafCond::input_leaf(struct_arg, path.clone())
        }
    })
}

// Field plugging-in function for a given struct.
// If the struct is `S` and the field is `F`, then the function has the type `Sx -> F -> S` where `Sx` is the punched struct type.
//
// In principle, `plug_in_x : Sx -> F -> S` should clone the punched struct if it is shared,
// because the memory region will be modified by plugging-in the field value.
pub fn struct_plug_in(
    definition: &TypeDefn,
    field_name: &str,
    force_unique: bool,
) -> (Arc<ExprNode>, QualType) {
    // Find the index of `field_name` in the given struct.
    let (field_idx, field) = definition.get_field_by_name(field_name).unwrap();

    let str_ty = definition.applied_type();
    let punched_ty = str_ty.to_punched_struct(field_idx as usize);
    let ty = type_arrow(punched_ty, type_arrow(field.ty.clone(), str_ty.clone()));
    let qual_ty = QualType::from_type(ty);

    const PUNCHED_STRUCT_NAME: &str = "punched_struct_obj";
    const FIELD_NAME: &str = "field_obj";
    let expr = expr_abs(
        vec![var_local(PUNCHED_STRUCT_NAME)],
        expr_abs(
            vec![var_local(FIELD_NAME)],
            expr_builtin(
                Box::new(StructPlugInOp {
                    assumed_state: RcState::Unknown,
                    punched_struct_name: FullName::local(PUNCHED_STRUCT_NAME),
                    field_name: FullName::local(FIELD_NAME),
                    field_idx: field_idx as usize,
                    force_unique,
                }),
                str_ty.clone(),
                None,
            ),
            None,
        ),
        None,
    );
    (expr, qual_ty)
}

// `mod` built-in function for a given struct.
pub fn struct_mod(definition: &TypeDefn, field_name: &str) -> (Arc<ExprNode>, QualType) {
    let (_, field) = definition.get_field_by_name(field_name).unwrap();
    let str_ty = definition.applied_type();
    let ty = type_arrow(
        type_arrow(field.ty.clone(), field.ty.clone()),
        type_arrow(str_ty.clone(), str_ty.clone()),
    );
    let struct_name = &definition.name;

    // The implementation of `mod` function as AST.
    //
    // ```
    // |f, x| (
    //     let (x, p) = x.#punch_fu_{field}; // here, force uniqueness.
    //     #plug_in_{field}(p, f(x)) // uniqueness is guaranteed here.
    // )
    // ```

    // `#punch_fu_{field}`
    let punch_func = expr_var(
        FullName::new(
            &struct_name.to_namespace(),
            &format!("{}{}", STRUCT_PUNCH_FORCE_UNIQUE_SYMBOL, field_name),
        ),
        None,
    );
    // `x.#punch_fu_{field}`
    let punch_expr = expr_app(punch_func, vec![expr_var(FullName::local("x"), None)], None);

    // `#plug_in_{field}`
    let plug_in_func = expr_var(
        FullName::new(
            &struct_name.to_namespace(),
            &format!("{}{}", STRUCT_PLUG_IN_SYMBOL, field_name),
        ),
        None,
    );
    // `f(x)`
    let fx = expr_app(
        expr_var(FullName::local("f"), None),
        vec![expr_var(FullName::local("x"), None)],
        None,
    );
    // `#plug_in_{field}(p, f(x))`
    let plug_in_expr = expr_app(
        expr_app(
            plug_in_func,
            vec![expr_var(FullName::local("p"), None)],
            None,
        ),
        vec![fx],
        None,
    );

    // let (x, p) = x.#punch_fu_{field};
    // #plug_in_{field}(p, f(x))
    let let_expr = expr_let(
        PatternNode::make_struct(
            tycon(make_tuple_name_abs(2)),
            vec![
                ("0".to_string(), PatternNode::make_var(var_local("x"), None)),
                ("1".to_string(), PatternNode::make_var(var_local("p"), None)),
            ],
        ),
        punch_expr,
        plug_in_expr,
        None,
    );

    // The whole expression is `|f, x| let (x, p) = x.#punch_fu_{field}; #plug_in_{field}(f(x), p)`
    let expr = expr_abs(
        vec![var_local("f")],
        expr_abs(vec![var_local("x")], let_expr, None),
        None,
    );
    let qual_ty = QualType::from_type(ty);
    (expr, qual_ty)
}

// Field act function for a given struct.
// If the struct is `S` and the field is `F`, then the function has the type `[f : Functor] (F -> f F) -> S -> f S`.
// The implementation uses `#punch_{field}` and `#plug_in_{field}` for the struct.
pub fn struct_act(
    struct_name: &FullName,
    definition: &TypeDefn,
    field_name: &str,
) -> (Arc<ExprNode>, QualType) {
    // Find the index and the `Field` instance of `field_name` in the given struct.
    let (_field_idx, field) = definition.get_field_by_name(field_name).unwrap();

    // Create type of this function.
    let str_ty = definition.applied_type();
    let field_ty = field.ty.clone();
    // To determine the name of the type variable for Functor, avoid names used in `str_ty` and `field_ty`.
    let mut used_tyvar_names = Set::default();
    str_ty.collect_tyvar_names(&mut used_tyvar_names);
    field_ty.collect_tyvar_names(&mut used_tyvar_names);
    let used_tyvar_names: Set<FullName> = used_tyvar_names
        .into_iter()
        .map(|name| FullName::local(&name))
        .collect();
    let new_name = generate_new_names(&used_tyvar_names, 1)[0].name.clone();
    let functor_ty = type_tyvar(&new_name, &kind_arrow(kind_star(), kind_star()));
    let src_ty = type_arrow(
        field_ty.clone(),
        type_tyapp(functor_ty.clone(), field_ty.clone()),
    );
    let dst_ty = type_arrow(
        str_ty.clone(),
        type_tyapp(functor_ty.clone(), str_ty.clone()),
    );
    let ty = type_arrow(src_ty, dst_ty.clone());
    let qual_ty = QualType::new(
        vec![Predicate::make(
            TraitId::from_fullname(make_functor_name()),
            functor_ty,
        )],
        ty,
    );

    // Implementation of `act` function as AST.
    // The implementation as Fix source code is:
    // ```
    // |f, s| (
    //     let (unique, s) = s.unsafe_is_unique;
    //     if unique {
    //         let (x, ps) = s.#punch_{field}; // here, uniqueness is guaranteed.
    //         f(x).map(ps.#plug_in_fu_{field}) // here use "_fu" version: see the comment below.
    //     } else {
    //         f(s.@{field}).map(|e| s.set_{field}(e))
    //     }
    // );
    // ```
    // (Here, we cannot use the parser because we are using "#" is not allowed as value name)
    //
    // We should use `#plug_in_fu_{field}` here, not `#plug_in_{field}`:
    // `map` can call `#plug_in_fu_{field}(ps)` multiple times, so the argument to `#plug_in_fu_{field}` can be shared.
    let expr_unique = expr_let(
        PatternNode::make_struct(
            tycon(make_tuple_name_abs(2)),
            vec![
                ("0".to_string(), PatternNode::make_var(var_local("x"), None)),
                (
                    "1".to_string(),
                    PatternNode::make_var(var_local("ps"), None),
                ),
            ],
        ),
        expr_app(
            expr_var(
                FullName::new(
                    &struct_name.to_namespace(),
                    &format!("{}{}", STRUCT_PUNCH_SYMBOL, field_name),
                ),
                None,
            ),
            vec![expr_var(FullName::local("s"), None)],
            None,
        )
        .set_app_order(AppSourceCodeOrderType::XDotF),
        expr_app(
            expr_app(
                expr_var(
                    FullName::new(&make_functor_name().to_namespace(), "map"),
                    None,
                ),
                vec![expr_app(
                    expr_var(
                        FullName::new(
                            &struct_name.to_namespace(),
                            &format!("{}{}", STRUCT_PLUG_IN_FORCE_UNIQUE_SYMBOL, field_name),
                        ),
                        None,
                    ),
                    vec![expr_var(FullName::local("ps"), None)],
                    None,
                )
                .set_app_order(AppSourceCodeOrderType::XDotF)],
                None,
            )
            .set_app_order(AppSourceCodeOrderType::FX),
            vec![expr_app(
                expr_var(FullName::local("f"), None),
                vec![expr_var(FullName::local("x"), None)],
                None,
            )
            .set_app_order(AppSourceCodeOrderType::FX)],
            None,
        )
        .set_app_order(AppSourceCodeOrderType::XDotF),
        None,
    );

    let expr_shared = expr_app(
        expr_app(
            expr_var(
                FullName::new(&make_functor_name().to_namespace(), "map"),
                None,
            ),
            vec![expr_abs(
                vec![var_local("e")],
                expr_app(
                    expr_app(
                        expr_var(
                            FullName::new(
                                &struct_name.to_namespace(),
                                &format!("{}{}", STRUCT_SETTER_SYMBOL, field_name),
                            ),
                            None,
                        ),
                        vec![expr_var(FullName::local("e"), None)],
                        None,
                    )
                    .set_app_order(AppSourceCodeOrderType::FX),
                    vec![expr_var(FullName::local("s"), None)],
                    None,
                )
                .set_app_order(AppSourceCodeOrderType::XDotF),
                None,
            )],
            None,
        )
        .set_app_order(AppSourceCodeOrderType::FX),
        vec![expr_app(
            expr_var(FullName::local("f"), None),
            vec![expr_app(
                expr_var(
                    FullName::new(
                        &struct_name.to_namespace(),
                        &format!("{}{}", STRUCT_GETTER_SYMBOL, field_name),
                    ),
                    None,
                ),
                vec![expr_var(FullName::local("s"), None)],
                None,
            )
            .set_app_order(AppSourceCodeOrderType::XDotF)],
            None,
        )
        .set_app_order(AppSourceCodeOrderType::FX)],
        None,
    )
    .set_app_order(AppSourceCodeOrderType::XDotF);

    // An unbox struct is always value-unique, so `unsafe_is_unique` on it is unconditionally `true`
    // and the shared branch is dead: emit the unique branch directly. This also keeps the generated
    // code off `unsafe_is_unique`, whose `[a : Boxed]` bound a struct value need not satisfy. A boxed
    // struct keeps the runtime check that selects the branch.
    let body = if definition.as_struct().is_boxed() {
        expr_let(
            PatternNode::make_struct(
                tycon(make_tuple_name_abs(2)),
                vec![
                    (
                        "0".to_string(),
                        PatternNode::make_var(var_local("unique"), None),
                    ),
                    ("1".to_string(), PatternNode::make_var(var_local("s"), None)),
                ],
            ),
            expr_app(
                expr_var(FullName::from_strs(&[STD_NAME], "unsafe_is_unique"), None),
                vec![expr_var(FullName::local("s"), None)],
                None,
            )
            .set_app_order(AppSourceCodeOrderType::XDotF),
            expr_if(
                expr_var(FullName::local("unique"), None),
                expr_unique,
                expr_shared,
                None,
            ),
            None,
        )
    } else {
        expr_unique
    };
    let expr = expr_abs(
        vec![var_local("f")],
        expr_abs(vec![var_local("s")], body, None),
        None,
    );
    (expr, qual_ty)
}

// Field act function for a given struct, specialized for `Tuple2 X` functor for a given type `U`.
//
// If the struct is `S` and the field is `F`, then the function has the type `(F -> (U, F)) -> S -> (U, S)`.
//
// The implementation is optimized for the `Tuple2 U` functor:
// ```
// |f, x| (
//     let (x, p) = x.#punch_fu_{field}; // here, force uniqueness of x.
//     let (u, x) = f(x); // unwrap Tuple2
//     let p = #plug_in_{field}(p, x); // uniqueness of p is guaranteed here, so we do not use "_fu" version.
//     (u, p)
// )
// ```
pub fn struct_act_tuple2(
    struct_name: &FullName,
    definition: &TypeDefn,
    field_name: &str,
) -> (Arc<ExprNode>, QualType) {
    let (_, field) = definition.get_field_by_name(field_name).unwrap();
    let str_ty = definition.applied_type();
    let field_ty = field.ty.clone();

    // Create type: (F -> (U, F)) -> S -> (U, S)
    // We need a type variable for U
    let mut used_tyvar_names = Set::default();
    str_ty.collect_tyvar_names(&mut used_tyvar_names);
    field_ty.collect_tyvar_names(&mut used_tyvar_names);
    let used_tyvar_names: Set<FullName> = used_tyvar_names
        .into_iter()
        .map(|name| FullName::local(&name))
        .collect();
    let u_name = generate_new_names(&used_tyvar_names, 1)[0].name.clone();
    let u_ty = type_tyvar(&u_name, &kind_star());

    let tuple2_tycon = tycon(make_tuple_name_abs(2));
    // (U, F)
    let tuple2_u_f_ty = type_tyapp(
        type_tyapp(type_tycon(&tuple2_tycon), u_ty.clone()),
        field_ty.clone(),
    );
    // (U, S)
    let tuple2_u_s_ty = type_tyapp(
        type_tyapp(type_tycon(&tuple2_tycon), u_ty.clone()),
        str_ty.clone(),
    );

    let ty = type_arrow(
        type_arrow(field_ty.clone(), tuple2_u_f_ty.clone()),
        type_arrow(str_ty.clone(), tuple2_u_s_ty.clone()),
    );

    // The implementation as AST:
    // |f, x| (
    //     let (x, p) = x.#punch_fu_{field};
    //     let (u, x) = f(x);
    //     let p = #plug_in_{field}(p, x);
    //     (u, p)
    // )

    // `#punch_fu_{field}`
    let punch_func = expr_var(
        FullName::new(
            &struct_name.to_namespace(),
            &format!("{}{}", STRUCT_PUNCH_FORCE_UNIQUE_SYMBOL, field_name),
        ),
        None,
    );
    // `x.#punch_fu_{field}`
    let punch_expr = expr_app(punch_func, vec![expr_var(FullName::local("x"), None)], None);

    // `f(x)`
    let fx = expr_app(
        expr_var(FullName::local("f"), None),
        vec![expr_var(FullName::local("x"), None)],
        None,
    );

    // `#plug_in_{field}`
    let plug_in_func = expr_var(
        FullName::new(
            &struct_name.to_namespace(),
            &format!("{}{}", STRUCT_PLUG_IN_SYMBOL, field_name),
        ),
        None,
    );
    // `#plug_in_{field}(p, x)`
    let plug_in_expr = expr_app(
        expr_app(
            plug_in_func,
            vec![expr_var(FullName::local("p"), None)],
            None,
        ),
        vec![expr_var(FullName::local("x"), None)],
        None,
    );

    // `(u, p)`
    let wrap_tuple2 = expr_make_struct(
        tuple2_tycon.clone(),
        vec![
            ("0".to_string(), expr_var(FullName::local("u"), None)),
            ("1".to_string(), plug_in_expr),
        ],
    );

    // let (u, x) = f(x);
    // (u, #plug_in_{field}(p, x))
    let unwrap_tuple2 = expr_let(
        PatternNode::make_struct(
            tuple2_tycon.clone(),
            vec![
                ("0".to_string(), PatternNode::make_var(var_local("u"), None)),
                ("1".to_string(), PatternNode::make_var(var_local("x"), None)),
            ],
        ),
        fx,
        wrap_tuple2,
        None,
    );

    // let (x, p) = x.#punch_fu_{field};
    // let (u, x) = f(x);
    // let p = #plug_in_{field}(p, x);
    // (u, p)
    let let_expr = expr_let(
        PatternNode::make_struct(
            tuple2_tycon,
            vec![
                ("0".to_string(), PatternNode::make_var(var_local("x"), None)),
                ("1".to_string(), PatternNode::make_var(var_local("p"), None)),
            ],
        ),
        punch_expr,
        unwrap_tuple2,
        None,
    );

    // |f, x| ...
    let expr = expr_abs(
        vec![var_local("f")],
        expr_abs(vec![var_local("x")], let_expr, None),
        None,
    );
    let qual_ty = QualType::from_type(ty);
    (expr, qual_ty)
}

// Field act function for a given struct, specialized for identity functor.
//
// If the struct is `S` and the field is `F`, then the function has the type `(F -> Std::Identity F) -> S -> Std::Identity S`.
//
// The implementation is optimized for the identity functor:
// ```
// |f, x| (
//     let (x, p) = x.#punch_fu_{field}; // here, force uniqueness of x.
//     let Identity { data : x } = f(x); // unwrap Identity
//     let p = #plug_in_{field}(p, x); // uniqueness of p is guaranteed here, so we do not use "_fu" version.
//     Identity { data : p }
// )
// ```
pub fn struct_act_identity(
    struct_name: &FullName,
    definition: &TypeDefn,
    field_name: &str,
) -> (Arc<ExprNode>, QualType) {
    let (_, field) = definition.get_field_by_name(field_name).unwrap();
    let str_ty = definition.applied_type();
    let field_ty = field.ty.clone();

    // Type: (F -> Identity F) -> S -> Identity S
    let identity_tycon = tycon(FullName::from_strs(&[STD_NAME], IDENTITY_NAME));
    let identity_f_ty = type_tyapp(type_tycon(&identity_tycon), field_ty.clone());
    let identity_s_ty = type_tyapp(type_tycon(&identity_tycon), str_ty.clone());
    let ty = type_arrow(
        type_arrow(field_ty.clone(), identity_f_ty.clone()),
        type_arrow(str_ty.clone(), identity_s_ty.clone()),
    );

    // The implementation as AST:
    // |f, x| (
    //     let (x, p) = x.#punch_fu_{field};
    //     let Identity { data : x } = f(x);
    //     let p = #plug_in_{field}(p, x);
    //     Identity { data : p }
    // )

    // `#punch_fu_{field}`
    let punch_func = expr_var(
        FullName::new(
            &struct_name.to_namespace(),
            &format!("{}{}", STRUCT_PUNCH_FORCE_UNIQUE_SYMBOL, field_name),
        ),
        None,
    );
    // `x.#punch_fu_{field}`
    let punch_expr = expr_app(punch_func, vec![expr_var(FullName::local("x"), None)], None);

    // `f(x)`
    let fx = expr_app(
        expr_var(FullName::local("f"), None),
        vec![expr_var(FullName::local("x"), None)],
        None,
    );

    // `#plug_in_{field}`
    let plug_in_func = expr_var(
        FullName::new(
            &struct_name.to_namespace(),
            &format!("{}{}", STRUCT_PLUG_IN_SYMBOL, field_name),
        ),
        None,
    );
    // `#plug_in_{field}(p, x)`
    let plug_in_expr = expr_app(
        expr_app(
            plug_in_func,
            vec![expr_var(FullName::local("p"), None)],
            None,
        ),
        vec![expr_var(FullName::local("x"), None)],
        None,
    );

    // `Identity { data : p }`
    let wrap_identity = expr_make_struct(
        identity_tycon.clone(),
        vec![("data".to_string(), plug_in_expr)],
    );

    // let Identity { data : x } = f(x);
    // Identity { data : #plug_in_{field}(p, x) }
    let unwrap_identity = expr_let(
        PatternNode::make_struct(
            identity_tycon,
            vec![(
                "data".to_string(),
                PatternNode::make_var(var_local("x"), None),
            )],
        ),
        fx,
        wrap_identity,
        None,
    );

    // let (x, p) = x.#punch_fu_{field};
    // let Identity { data : x } = f(x);
    // let p = #plug_in_{field}(p, x);
    // Identity { data : p }
    let let_expr = expr_let(
        PatternNode::make_struct(
            tycon(make_tuple_name_abs(2)),
            vec![
                ("0".to_string(), PatternNode::make_var(var_local("x"), None)),
                ("1".to_string(), PatternNode::make_var(var_local("p"), None)),
            ],
        ),
        punch_expr,
        unwrap_identity,
        None,
    );

    // |f, x| ...
    let expr = expr_abs(
        vec![var_local("f")],
        expr_abs(vec![var_local("x")], let_expr, None),
        None,
    );
    let qual_ty = QualType::from_type(ty);
    (expr, qual_ty)
}

// Field act function for a given struct, specialized for constant functor.
//
// If the struct is `S` and the field is `F`, then the function has the type `(F -> Std::Const r F) -> S -> Std::Const r S`.
//
// The implementation is optimized for the constant functor:
// ```
// |f, s| (
//     let x = s.@{field}; // get the field value
//     let Const { data : r } = f(x); // unwrap `Const r F`
//     Const { data : r } // wrap back into `Const r S`
// )
// ```
pub fn struct_act_const(
    struct_name: &FullName,
    definition: &TypeDefn,
    field_name: &str,
) -> (Arc<ExprNode>, QualType) {
    let (_, field) = definition.get_field_by_name(field_name).unwrap();
    let str_ty = definition.applied_type();
    let field_ty = field.ty.clone();

    // Create type: (F -> Const r F) -> S -> Const r S
    // We need a type variable for r
    let mut used_tyvar_names = Set::default();
    str_ty.collect_tyvar_names(&mut used_tyvar_names);
    field_ty.collect_tyvar_names(&mut used_tyvar_names);
    let used_tyvar_names: Set<FullName> = used_tyvar_names
        .into_iter()
        .map(|name| FullName::local(&name))
        .collect();
    let r_name = generate_new_names(&used_tyvar_names, 1)[0].name.clone();
    let r_ty = type_tyvar(&r_name, &kind_star());

    let const_tycon = tycon(FullName::from_strs(&[STD_NAME], CONST_NAME));
    // Const r
    let const_r_ty = type_tyapp(type_tycon(&const_tycon), r_ty.clone());
    // Const r F
    let const_r_f_ty = type_tyapp(const_r_ty.clone(), field_ty.clone());
    // Const r S
    let const_r_s_ty = type_tyapp(const_r_ty, str_ty.clone());

    let ty = type_arrow(
        type_arrow(field_ty.clone(), const_r_f_ty.clone()),
        type_arrow(str_ty.clone(), const_r_s_ty.clone()),
    );

    // The implementation as AST:
    // |f, s| (
    //     let x = s.@{field};
    //     let Const { data : r } = f(x);
    //     Const { data : r }
    // )

    // `@{field}`
    let getter_func = expr_var(
        FullName::new(
            &struct_name.to_namespace(),
            &format!("{}{}", STRUCT_GETTER_SYMBOL, field_name),
        ),
        None,
    );
    // `s.@{field}`
    let getter_expr = expr_app(
        getter_func,
        vec![expr_var(FullName::local("s"), None)],
        None,
    )
    .set_app_order(AppSourceCodeOrderType::XDotF);

    // `f(x)`
    let fx = expr_app(
        expr_var(FullName::local("f"), None),
        vec![expr_var(FullName::local("x"), None)],
        None,
    );

    // `Const { data : r }`
    let wrap_const = expr_make_struct(
        const_tycon.clone(),
        vec![("data".to_string(), expr_var(FullName::local("r"), None))],
    );

    // let Const { data : r } = f(x);
    // Const { data : r }
    let unwrap_const = expr_let(
        PatternNode::make_struct(
            const_tycon,
            vec![(
                "data".to_string(),
                PatternNode::make_var(var_local("r"), None),
            )],
        ),
        fx,
        wrap_const,
        None,
    );

    // let x = s.@{field};
    // let Const { data : r } = f(x);
    // Const { data : r }
    let let_expr = expr_let(
        PatternNode::make_var(var_local("x"), None),
        getter_expr,
        unwrap_const,
        None,
    );

    // |f, s| ...
    let expr = expr_abs(
        vec![var_local("f")],
        expr_abs(vec![var_local("s")], let_expr, None),
        None,
    );
    let qual_ty = QualType::from_type(ty);
    (expr, qual_ty)
}

/// Force a struct or union object to be unique: an unboxed or unique object is returned as it is,
/// and a shared boxed one is cloned.
///
/// # Arguments
/// * `replaced` — the field the caller sets, which the uniqueness trace leaves out of the object's
///   fingerprint (`Generator::build_uniqueness_fingerprint`).
fn make_struct_union_unique<'c, 'm>(
    gc: &mut Generator<'c, 'm>,
    mut obj: Object<'c>,
    replaced: Option<ReplacedPart<'c>>,
    state: RcState,
) -> Object<'c> {
    assert!(obj.ty.is_union(gc.type_env()) || obj.ty.is_struct(gc.type_env()));

    let is_unbox = obj.ty.is_unbox(gc.type_env());
    if is_unbox {
        // In unboxed case, `obj` is always treated as unique object.
        return obj;
    }
    // In boxed case, `obj` should be replaced to cloned object if it is shared.

    // Branch by if refcnt is one.
    let obj_ptr = obj.value(gc).into_pointer_value();
    let (unique_bb, shared_bb) =
        gc.build_branch_by_is_unique(&obj, state, UniquenessCheck::Write(replaced));
    let end_bb = gc
        .context
        .append_basic_block(unique_bb.get_parent().unwrap(), "end_bb");

    // Implement shared_bb.
    gc.builder().position_at_end(shared_bb);

    // Create new object and clone fields.
    let cloned_obj = create_obj(obj.ty.clone(), &vec![], None, gc, Some("cloned_obj"));
    let cloned_obj = if obj.ty.is_struct(gc.type_env()) {
        ObjectFieldType::clone_struct(gc, &obj, cloned_obj, state)
    } else if obj.ty.is_union(gc.type_env()) {
        ObjectFieldType::clone_union(gc, &obj, cloned_obj, state)
    } else {
        unreachable!()
    };

    // Release the old object.
    gc.release(obj.clone(), state);

    let cloned_obj_val = cloned_obj.value(gc);
    let succ_of_shared_bb = gc.builder().get_insert_block().unwrap();
    gc.builder().build_unconditional_branch(end_bb).unwrap();

    // Implement unique_bb.
    gc.builder().position_at_end(unique_bb);
    // Jump to end_bb.
    gc.builder().build_unconditional_branch(end_bb).unwrap();

    // Implement end_bb.
    gc.builder().position_at_end(end_bb);
    // Build phi value.
    let obj_phi = gc
        .builder()
        .build_phi(obj_ptr.get_type(), "obj_phi")
        .unwrap();
    obj_phi.add_incoming(&[(&obj_ptr, unique_bb), (&cloned_obj_val, succ_of_shared_bb)]);

    obj = Object::new(obj_phi.as_basic_value(), obj.ty.clone(), gc);

    obj
}

/// The body of a struct's `set_x`: the value bound to `value_name` takes the place of field
/// `field_idx` of the struct bound to `struct_name`, and the value it displaces is released.
#[derive(Clone, Serialize, Deserialize)]
pub struct StructSetOp {
    pub value_name: FullName,
    pub struct_name: FullName,
    field_idx: u32,
    /// When true, clone the struct first if it is shared, so the write lands in a uniquely owned
    /// struct. Set false only where the struct is statically known to be unique.
    pub(crate) force_unique: bool,
    /// The reference-counting state the object this op's declared uniqueness check tests is known
    /// to be in, which the check runs under; `Unknown` has it read the state.
    pub(crate) assumed_state: RcState,
}

#[typetag::serde]
impl BuiltinOp for StructSetOp {
    fn generate<'c, 'm>(&self, gc: &mut Generator<'c, 'm>, _ty: &Arc<TypeNode>) -> Object<'c> {
        // Get arguments
        let value = gc.get_scoped_obj(&self.value_name);
        let struct_obj = gc.get_scoped_obj(&self.struct_name);

        // Make struct object unique.
        let struct_obj = force_unique_or_assert(
            gc,
            struct_obj,
            Some(ReplacedPart::Field(self.field_idx as usize)),
            self.force_unique,
            self.assumed_state,
        );

        // Release old value
        let old_value =
            ObjectFieldType::move_out_struct_field(gc, &struct_obj, self.field_idx as u32);
        gc.release(old_value, self.assumed_state);

        // Set new value
        ObjectFieldType::move_into_struct_field(gc, struct_obj, self.field_idx as u32, &value)
    }

    fn name(&self) -> String {
        format!(
            "struct_set_{}{}({}, {})",
            self.field_idx,
            if self.force_unique { "" } else { "[unique]" },
            self.value_name.to_string(),
            self.struct_name.to_string()
        )
    }

    fn free_vars_mut(&mut self) -> Vec<&mut FullName> {
        vec![&mut self.value_name, &mut self.struct_name]
    }

    /// The value becomes the field of the struct that comes back.
    fn lambda_set_flow(&self, flow: &mut BuiltinFlow) {
        let s = flow.operand(1);
        flow.same(&s, &flow.result());
        let field = flow.field(&s, self.field_idx as usize);
        flow.same(&field, &flow.operand(0));
    }

    fn unique_check_operand(
        &self,
        arg_tys: &[Arc<TypeNode>],
        type_env: &TypeEnv,
    ) -> Option<UniqueCheckOperand> {
        if !self.force_unique {
            return None;
        }
        unique_check_on_boxed_leaf(STRUCT_SET_STRUCT_ARG, vec![], arg_tys, type_env)
    }

    fn assuming(&self, state: RcState) -> Box<dyn BuiltinOp> {
        let mut c = self.clone();
        c.assumed_state = state;
        Box::new(c)
    }

    fn assumed_state(&self) -> RcState {
        self.assumed_state
    }

    fn assuming_unique(&self) -> Box<dyn BuiltinOp> {
        let mut c = self.clone();
        c.force_unique = false;
        Box::new(c)
    }

    fn result_prov(
        &self,
        result_ty: &Arc<TypeNode>,
        _arg_tys: &[Arc<TypeNode>],
        type_env: &TypeEnv,
    ) -> Provenance {
        replaced_field_prov(
            result_ty,
            type_env,
            self.field_idx as usize,
            STRUCT_SET_STRUCT_ARG,
            STRUCT_SET_VALUE_ARG,
        )
    }

    fn result_locality(
        &self,
        result_ty: &Arc<TypeNode>,
        arg_tys: &[Arc<TypeNode>],
        type_env: &TypeEnv,
    ) -> ExtShape {
        replaced_field_locality(
            result_ty,
            arg_tys,
            type_env,
            self.field_idx as usize,
            STRUCT_SET_STRUCT_ARG,
            STRUCT_SET_VALUE_ARG,
        )
    }

    fn internal_rc_targets(&self, arg_tys: &[Arc<TypeNode>], type_env: &TypeEnv) -> Vec<RcTarget> {
        // The old field value is released whatever `force_unique` says. Out of a boxed struct it is
        // something the struct reaches; out of an unboxed one it is the struct operand's own leaves
        // under the replaced field.
        let mut targets = clone_path_rc_targets(self.unique_check_operand(arg_tys, type_env));
        let field = self.field_idx as usize;
        if arg_tys[STRUCT_SET_STRUCT_ARG].is_box(type_env) {
            targets.push(RcTarget::Contents(STRUCT_SET_STRUCT_ARG, vec![]));
        } else {
            targets.push(RcTarget::Operand(STRUCT_SET_STRUCT_ARG, vec![field]));
        }
        targets
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

/// The operand positions of a struct `set`: the new field value, then the struct.
const STRUCT_SET_VALUE_ARG: usize = 0;
const STRUCT_SET_STRUCT_ARG: usize = 1;

// `set` built-in function for a given struct.
pub fn struct_set(
    _struct_name: &FullName,
    definition: &TypeDefn,
    field_name: &str,
) -> (Arc<ExprNode>, QualType) {
    const VALUE_NAME: &str = "val";
    const STRUCT_NAME: &str = "str";

    // Find the index of `field_name` in the given struct.
    let (field_idx, field) = definition.get_field_by_name(field_name).unwrap();

    let str_ty = definition.applied_type();
    let expr = expr_abs(
        vec![var_local(VALUE_NAME)],
        expr_abs(
            vec![var_local(STRUCT_NAME)],
            expr_builtin(
                Box::new(StructSetOp {
                    assumed_state: RcState::Unknown,
                    value_name: FullName::local(VALUE_NAME),
                    struct_name: FullName::local(STRUCT_NAME),
                    field_idx,
                    force_unique: true,
                }),
                str_ty.clone(),
                None,
            ),
            None,
        ),
        None,
    );
    let ty = type_arrow(field.ty.clone(), type_arrow(str_ty.clone(), str_ty.clone()));
    let qual_ty = QualType::from_type(ty);
    (expr, qual_ty)
}

/// Constructs a union value holding a given variant: the tag names the variant, and the payload
/// buffer takes the operand.
#[derive(Clone, Serialize, Deserialize)]
pub struct MakeUnionOp {
    /// The local binding holding the payload the constructed variant carries.
    field_name: FullName,
    /// The name the generated union value carries in the LLVM module.
    generated_union_name: String,
    /// The variant constructed, as its index among the union's variants.
    field_idx: usize,
}

impl MakeUnionOp {
    /// The operation building the variant at `variant_index` out of the payload bound to
    /// `payload_name`. The union value it builds carries the name `generated_union_name` in the
    /// LLVM module.
    pub fn new(payload_name: FullName, variant_index: usize, generated_union_name: String) -> Self {
        MakeUnionOp {
            field_name: payload_name,
            generated_union_name,
            field_idx: variant_index,
        }
    }

    /// The index of the variant this operation constructs.
    pub fn variant_index(&self) -> usize {
        self.field_idx
    }

    /// The name holding the payload the constructed variant carries.
    pub fn payload_name(&self) -> &FullName {
        &self.field_name
    }
}

#[typetag::serde]
impl BuiltinOp for MakeUnionOp {
    fn generate<'c, 'm>(&self, gc: &mut Generator<'c, 'm>, ty: &Arc<TypeNode>) -> Object<'c> {
        // Get the payload the constructed variant carries.
        let payload = gc.get_scoped_obj(&self.field_name);

        // Create union object.
        let obj = create_obj(
            ty.clone(),
            &vec![],
            None,
            gc,
            Some(&self.generated_union_name),
        );

        // Set tag value.
        let tag_value = union_tag_value(gc.context, self.field_idx);
        let obj = ObjectFieldType::set_union_tag(gc, obj, tag_value);

        // Set value.
        ObjectFieldType::set_union_value(gc, obj, payload)
    }

    fn name(&self) -> String {
        format!(
            "union_make_{}({})",
            self.field_idx,
            self.field_name.to_string()
        )
    }

    fn free_vars_mut(&mut self) -> Vec<&mut FullName> {
        vec![&mut self.field_name]
    }

    /// The payload becomes the variant's, and the other variants hold nothing.
    fn lambda_set_flow(&self, flow: &mut BuiltinFlow) {
        let result = flow.result();
        let payload = flow.field(&result, self.field_idx);
        flow.same(&payload, &flow.operand(0));
        flow.no_other_flow(&result);
    }

    fn result_prov(
        &self,
        result_ty: &Arc<TypeNode>,
        _arg_tys: &[Arc<TypeNode>],
        type_env: &TypeEnv,
    ) -> Provenance {
        // A boxed union is a fresh allocation (its single boxed leaf is at the root path). An unboxed
        // union lays out its variants: the constructed variant's boxed leaves carry the sole operand,
        // the other variants' leaves are bottom (an empty set). The path's head is the variant index,
        // its tail the position within that variant's payload.
        let variant_idx = self.variant_index();
        Provenance::build_shape(result_ty, type_env, &|path| match path.split_first() {
            None => sole_origin(LeafOrigin::Fresh),
            Some((k, rest)) if *k == variant_idx => sole_origin(LeafOrigin::Arg(0, rest.to_vec())),
            Some(_) => Set::default(),
        })
    }

    fn result_locality(
        &self,
        result_ty: &Arc<TypeNode>,
        arg_tys: &[Arc<TypeNode>],
        type_env: &TypeEnv,
    ) -> ExtShape {
        // A boxed union is a fresh allocation holding the operand; an unboxed union lays out its
        // variants, so the constructed variant's leaves carry the sole operand and the other
        // variants' leaves are the bottom.
        if result_ty.is_box(type_env) {
            return ExtShape::fresh_holding(result_ty, arg_tys, type_env);
        }
        let variant_idx = self.variant_index();
        ExtShape::build_shape(result_ty, type_env, &|path| {
            let (k, rest) = path
                .split_first()
                .expect("a boxed leaf of an unboxed union has a non-empty path");
            if *k == variant_idx {
                LeafCond::input_leaf(0, rest.to_vec())
            } else {
                LeafCond::bottom()
            }
        })
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

/// The body of the constructor `{variant}`, which builds a union value holding the variant at
/// `field_idx` out of the payload bound to `field_name`.
pub fn union_new_body(
    union_name: &FullName,
    union_defn: &TypeDefn,
    field_name: &Name,
    field_idx: usize,
) -> Arc<ExprNode> {
    let name = format!("new_{}({})", field_name, union_name.to_string());
    let name_cloned = name.clone();
    let field_name_local = FullName::local(field_name);
    expr_builtin(
        Box::new(MakeUnionOp::new(field_name_local, field_idx, name_cloned)),
        union_defn.applied_type(),
        None,
    )
}

/// The constructor `{variant}` of a union, which takes a payload to the union value holding that
/// variant, with its type.
pub fn union_new(
    union_name: &FullName,
    field_name: &Name,
    union: &TypeDefn,
) -> (Arc<ExprNode>, QualType) {
    // Get field index.
    let (field_idx, _) = union.get_field_by_name(field_name).unwrap();
    let field_idx = field_idx as usize;

    let expr = expr_abs(
        vec![var_local(field_name)],
        union_new_body(union_name, union, field_name, field_idx),
        None,
    );
    let union_ty = union.applied_type();
    let field_ty = union.fields()[field_idx].ty.clone();
    let ty = type_arrow(field_ty, union_ty);
    let qual_ty = QualType::from_type(ty);
    (expr, qual_ty)
}

/// The `as_{variant}` built-in of a union, which reads the payload of that variant out of a union
/// value, with its type.
pub fn union_as(field_name: &Name, union: &TypeDefn) -> (Arc<ExprNode>, QualType) {
    // Get field index.
    let (field_idx, _) = union.get_field_by_name(field_name).unwrap();
    let field_idx = field_idx as usize;

    let union_arg_name = "union".to_string();
    let expr = expr_abs(
        vec![var_local(&union_arg_name)],
        union_as_body(
            &union_arg_name,
            field_idx,
            union.fields()[field_idx].ty.clone(),
        ),
        None,
    );
    let union_ty = union.applied_type();
    let field_ty = union.fields()[field_idx].ty.clone();
    let ty = type_arrow(union_ty, field_ty);
    let qual_ty = QualType::from_type(ty);
    (expr, qual_ty)
}

/// Reads the payload of a given variant out of a union value. Where runtime checks are on and the
/// variant is not known to be the one the union holds, it aborts the program on another variant.
#[derive(Clone, Serialize, Deserialize)]
pub struct UnionAsOp {
    /// The local binding holding the union to read.
    union_arg_name: FullName,
    /// The variant read, as its index among the union's variants.
    variant_idx: usize,
    /// Whether the union is known to hold the variant read, as it is in the arm of a `match` that
    /// selected the variant, so that the read checks no tag.
    variant_known: bool,
    /// The reference-counting state the objects this op reference-counts inside `generate` are
    /// known to be in, which those operations run under; `Unknown` has them read it.
    pub(crate) assumed_state: RcState,
    /// Whether the result is lent (`BuiltinOp::lending`): read out without a retain, while the
    /// container goes on holding it.
    pub(crate) lend: bool,
}

impl UnionAsOp {
    /// The read of the payload of the variant `variant_idx` out of the union `union` names, which
    /// aborts the program on another variant where runtime checks are on.
    pub fn of_variant(union: &FullName, variant_idx: usize) -> Self {
        UnionAsOp {
            union_arg_name: union.clone(),
            variant_idx: variant_idx,
            variant_known: false,
            assumed_state: RcState::Unknown,
            lend: false,
        }
    }

    /// The read of the payload of the variant `variant_idx` out of the union `union` names, which
    /// is known to hold that variant.
    pub fn of_known_variant(union: &FullName, variant_idx: usize) -> Self {
        UnionAsOp {
            variant_known: true,
            ..Self::of_variant(union, variant_idx)
        }
    }

    /// The index of the variant whose payload this operation reads.
    pub fn variant_index(&self) -> usize {
        self.variant_idx
    }

    /// Whether the union is known to hold the variant this operation reads.
    pub(crate) fn variant_is_known(&self) -> bool {
        self.variant_known
    }

    /// How this op takes the payload out of a union of type `union_ty`.
    fn payload_read(&self, union_ty: &Arc<TypeNode>, type_env: &TypeEnv) -> ComponentRead {
        let payload_ty = &union_ty.field_types(type_env)[self.variant_idx];
        if payload_ty.is_fully_unboxed(type_env) {
            ComponentRead::Copied
        } else if !union_ty.is_box(type_env) {
            ComponentRead::Moved
        } else if self.lend {
            ComponentRead::Lent
        } else {
            ComponentRead::Retained
        }
    }
}

#[typetag::serde]
impl BuiltinOp for UnionAsOp {
    fn generate<'c, 'm>(&self, gc: &mut Generator<'c, 'm>, ty: &Arc<TypeNode>) -> Object<'c> {
        // The value of `as` is the variant payload, so `ty` is the payload's type.
        let union_ty = gc.get_scoped_type(&self.union_arg_name);
        let obj = gc.get_scoped_obj_noretain(&self.union_arg_name);

        if gc.config.runtime_check() && !self.variant_known {
            let expected_tag = union_tag_value(gc.context, self.variant_idx);

            // If tag mismatch, panic.
            ObjectFieldType::panic_if_union_tag_mismatch(gc, obj.clone(), expected_tag);
        }

        // The payload's bits are the same however it is taken out; a retaining read adds the
        // reference the reader then holds.
        let payload = ObjectFieldType::get_union_value_noretain_norelease(gc, obj, ty);
        if self.payload_read(&union_ty, gc.type_env()) == ComponentRead::Retained {
            gc.retain(payload.clone(), self.assumed_state);
        }
        payload
    }

    fn name(&self) -> String {
        format!(
            "{}_{}({})",
            if self.variant_known {
                "union_as_known"
            } else {
                "union_as"
            },
            self.variant_idx,
            self.union_arg_name.to_string()
        )
    }

    fn free_vars_mut(&mut self) -> Vec<&mut FullName> {
        vec![&mut self.union_arg_name]
    }

    /// The value read is the variant's payload, and the union keeps what it holds.
    fn lambda_set_flow(&self, flow: &mut BuiltinFlow) {
        let u = flow.operand(0);
        let payload = flow.field(&u, self.variant_idx);
        flow.same(&payload, &flow.result());
        flow.no_other_flow(&u);
    }

    fn borrows_operand(&self, i: usize, arg_tys: &[Arc<TypeNode>], type_env: &TypeEnv) -> bool {
        // `as` takes exactly the union, so `arg_tys[0]` is it. Every read but the one moving the
        // payload out of an unboxed union leaves the union with what it held.
        i == 0 && self.payload_read(&arg_tys[0], type_env) != ComponentRead::Moved
    }

    fn operand_holding_result(
        &self,
        arg_tys: &[Arc<TypeNode>],
        type_env: &TypeEnv,
    ) -> Option<usize> {
        // `as` takes exactly the union, so `arg_tys[0]` is it. A boxed union keeps holding the
        // payload read out of it; an unboxed union's payload is a projection of it, which
        // `result_prov` declares.
        if arg_tys[0].is_box(type_env) {
            Some(0)
        } else {
            None
        }
    }

    fn result_prov(
        &self,
        result_ty: &Arc<TypeNode>,
        arg_tys: &[Arc<TypeNode>],
        type_env: &TypeEnv,
    ) -> Provenance {
        // From a boxed union the payload is `Unknown`; from an unboxed union it is a pure projection
        // carrying the scrutinee's leaf at that variant. `as` takes exactly the union, so
        // `arg_tys[0]` is it.
        let union_boxed = arg_tys[0].is_box(type_env);
        if union_boxed {
            Provenance::uniform(result_ty, type_env, LeafOrigin::Unknown)
        } else {
            let variant_idx = self.variant_index();
            Provenance::build_shape(result_ty, type_env, &|path: &FieldPath| {
                let mut arg_path = vec![variant_idx];
                arg_path.extend_from_slice(path);
                sole_origin(LeafOrigin::Arg(0, arg_path))
            })
        }
    }

    fn result_locality(
        &self,
        result_ty: &Arc<TypeNode>,
        arg_tys: &[Arc<TypeNode>],
        type_env: &TypeEnv,
    ) -> ExtShape {
        // `as` takes exactly the union, so `arg_tys[0]` is it.
        read_component_locality(result_ty, arg_tys, type_env, self.variant_index())
    }

    fn assuming(&self, state: RcState) -> Box<dyn BuiltinOp> {
        let mut c = self.clone();
        c.assumed_state = state;
        Box::new(c)
    }

    fn assumed_state(&self) -> RcState {
        self.assumed_state
    }

    fn lending(&self) -> Box<dyn BuiltinOp> {
        let mut c = self.clone();
        c.lend = true;
        Box::new(c)
    }

    fn lends(&self) -> bool {
        self.lend
    }

    fn internal_rc_targets(&self, arg_tys: &[Arc<TypeNode>], type_env: &TypeEnv) -> Vec<RcTarget> {
        // `as` takes exactly the union, so `arg_tys[0]` is it.
        self.payload_read(&arg_tys[0], type_env)
            .internal_rc_targets()
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

/// The body of `as_{variant}`, which reads the payload of the variant at `variant_idx`, of type
/// `payload_ty`, out of the union bound to `union_arg_name`.
pub fn union_as_body(
    union_arg_name: &Name,
    variant_idx: usize,
    payload_ty: Arc<TypeNode>,
) -> Arc<ExprNode> {
    expr_builtin(
        Box::new(UnionAsOp::of_variant(
            &FullName::local(union_arg_name),
            variant_idx,
        )),
        payload_ty,
        None,
    )
}

/// The `is_{variant}` built-in of a union, which tells whether a union value holds that variant,
/// with its type.
pub fn union_is(field_name: &Name, union: &TypeDefn) -> (Arc<ExprNode>, QualType) {
    // Get field index.
    let (field_idx, _) = union.get_field_by_name(field_name).unwrap();
    let field_idx = field_idx as usize;

    let union_arg_name = "union".to_string();
    let expr = expr_abs(
        vec![var_local(&union_arg_name)],
        union_is_body(&union_arg_name, field_idx),
        None,
    );
    let union_ty = union.applied_type();
    let ty = type_arrow(union_ty, make_bool_ty());
    let qual_ty = QualType::from_type(ty);
    (expr, qual_ty)
}

/// Tests whether a union holds a given variant, by comparing its tag. It reads the union without
/// taking a reference to it, and the result is a `Std::Bool`.
#[derive(Clone, Serialize, Deserialize)]
pub struct UnionIsOp {
    /// The local binding holding the union to test.
    union_arg_name: FullName,
    /// The variant tested for, as its index among the union's variants.
    field_idx: usize,
}

#[typetag::serde]
impl BuiltinOp for UnionIsOp {
    fn generate<'c, 'm>(&self, gc: &mut Generator<'c, 'm>, _ty: &Arc<TypeNode>) -> Object<'c> {
        // Get union object.
        let obj = gc.get_scoped_obj_noretain(&self.union_arg_name);

        // Create specified tag value.
        let expected_tag = union_tag_value(gc.context, self.field_idx);

        // Get tag value.
        let actual_tag = ObjectFieldType::get_union_tag(gc, &obj);

        // Compare tags and convert the boolean result to i8.
        let is_tag_match =
            ObjectFieldType::build_union_tag_matches(gc, expected_tag, actual_tag, "is_tag_match");
        let match_bool = gc
            .builder()
            .build_int_z_extend(is_tag_match, gc.context.i8_type(), "match_bool")
            .unwrap();

        // Return the value.
        let ret = create_obj(
            make_bool_ty(),
            &vec![],
            None,
            gc,
            Some(format!("is_union_{}", self.field_idx).as_str()),
        );
        let ret = ret.insert_field(gc, 0, match_bool.as_basic_value_enum());
        ret
    }

    fn name(&self) -> String {
        format!(
            "union_is_{}({})",
            self.field_idx,
            self.union_arg_name.to_string()
        )
    }

    fn free_vars_mut(&mut self) -> Vec<&mut FullName> {
        vec![&mut self.union_arg_name]
    }

    /// Only the tag is read, and the payload stays in the union.
    fn lambda_set_flow(&self, flow: &mut BuiltinFlow) {
        flow.no_other_flow(&flow.operand(0));
    }

    fn borrows_operand(&self, i: usize, _arg_tys: &[Arc<TypeNode>], _type_env: &TypeEnv) -> bool {
        i == 0
    }

    fn result_locality(
        &self,
        result_ty: &Arc<TypeNode>,
        arg_tys: &[Arc<TypeNode>],
        type_env: &TypeEnv,
    ) -> ExtShape {
        ExtShape::fresh_holding(result_ty, arg_tys, type_env)
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

/// The body of `is_{variant}`, which tells whether the union bound to `union_arg_name` holds the
/// variant at `field_idx`.
pub fn union_is_body(union_arg_name: &Name, field_idx: usize) -> Arc<ExprNode> {
    expr_builtin(
        Box::new(UnionIsOp {
            union_arg_name: FullName::local(union_arg_name),
            field_idx,
        }),
        make_bool_ty(),
        None,
    )
}

/// Applies a function to the payload of a given variant and puts the result back into the union.
/// A union holding another variant comes back as it was.
#[derive(Clone, Serialize, Deserialize)]
pub struct UnionModOp {
    /// The local binding holding the union to modify.
    union_name: FullName,
    /// The local binding holding the function applied to the payload.
    modifier_name: FullName,
    /// The variant modified, as its index among the union's variants.
    field_idx: usize,
}

#[typetag::serde]
impl BuiltinOp for UnionModOp {
    /// This op applies an operand: the modifier is applied to the payload the variant holds.
    fn applies_a_function_operand(&self) -> bool {
        true
    }

    fn generate<'c, 'm>(&self, gc: &mut Generator<'c, 'm>, union_ty: &Arc<TypeNode>) -> Object<'c> {
        // Get arguments
        let obj = gc.get_scoped_obj(&self.union_name);
        let modifier = gc.get_scoped_obj(&self.modifier_name);

        // Create specified tag value.
        let expected_tag = union_tag_value(gc.context, self.field_idx);

        // Get tag value.
        let actual_tag = ObjectFieldType::get_union_tag(gc, &obj);

        // Branch and store result to ret_ptr.
        let is_tag_match = ObjectFieldType::build_union_tag_matches(
            gc,
            expected_tag,
            actual_tag,
            "is_tag_match@union_mod_function",
        );
        let current_func = gc.current_function();
        let mut match_bb = gc.context.append_basic_block(current_func, "match_bb");
        let mut mismatch_bb = gc.context.append_basic_block(current_func, "mismatch_bb");
        let cont_bb = gc.context.append_basic_block(current_func, "cont_bb");
        gc.builder()
            .build_conditional_branch(is_tag_match, match_bb, mismatch_bb)
            .unwrap();

        // Implement match_bb
        gc.builder().position_at_end(match_bb);
        let field_ty = union_ty.field_types(gc.type_env())[self.field_idx].clone();
        let value = ObjectFieldType::get_union_value(gc, obj.clone(), &field_ty);
        let value = gc
            .apply_lambda(modifier.clone(), vec![value], false)
            .unwrap();
        // Prepare space for returned union object.
        let ret_obj = create_obj(
            union_ty.clone(),
            &vec![],
            None,
            gc,
            Some("create_obj@union_mod"),
        );
        // Set values of returned union object.
        let ret_obj = ObjectFieldType::set_union_tag(gc, ret_obj, expected_tag);
        let ret_obj = ObjectFieldType::set_union_value(gc, ret_obj, value);
        match_bb = gc.builder().get_insert_block().unwrap();
        gc.builder().build_unconditional_branch(cont_bb).unwrap();

        // Implement mismatch_bb
        gc.builder().position_at_end(mismatch_bb);
        gc.release(modifier, RcState::Unknown);
        mismatch_bb = gc.builder().get_insert_block().unwrap();
        gc.builder().build_unconditional_branch(cont_bb).unwrap();

        // Return the value.
        gc.builder().position_at_end(cont_bb);
        gc.build_object_phi(
            &[(ret_obj, match_bb), (obj, mismatch_bb)],
            "phi@union_mod_function",
        )
    }

    fn name(&self) -> String {
        format!(
            "union_mod_{}({}, {})",
            self.field_idx,
            self.modifier_name.to_string(),
            self.union_name.to_string()
        )
    }

    fn free_vars_mut(&mut self) -> Vec<&mut FullName> {
        vec![&mut self.union_name, &mut self.modifier_name]
    }

    /// The modifier is called as a closure on the payload, and what it returns becomes the payload.
    fn lambda_set_flow(&self, flow: &mut BuiltinFlow) {
        let u = flow.operand(0);
        flow.same(&u, &flow.result());
        let payload = flow.field(&u, self.field_idx);
        let modifier = flow.operand(1);
        flow.make_own_dynamic(&modifier);
        flow.same(&flow.type_arg(&modifier, 0), &payload);
        flow.same(&flow.type_arg(&modifier, 1), &payload);
    }

    fn result_locality(
        &self,
        result_ty: &Arc<TypeNode>,
        _arg_tys: &[Arc<TypeNode>],
        type_env: &TypeEnv,
    ) -> ExtShape {
        // It applies a function to the payload and puts the result back, and where the tag does not
        // match it returns the argument union itself. Both rule out `fresh_holding`.
        ExtShape::always(result_ty, type_env)
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

/// The `mod_{variant}` built-in of a union, which takes a function on the payload to a function on
/// the union value, with its type.
pub fn union_mod_function(
    _union_name: &FullName,
    field_name: &Name,
    union: &TypeDefn,
) -> (Arc<ExprNode>, QualType) {
    const UNION_NAME: &str = "union_value";
    const MODIFIER_NAME: &str = "modifier";

    let (field_idx, _) = union.get_field_by_name(&field_name).unwrap();
    let field_idx = field_idx as usize;

    let union_ty = union.applied_type();
    let field_ty = union.fields()[field_idx].ty.clone();

    let expr = expr_abs(
        vec![var_local(MODIFIER_NAME)],
        expr_abs(
            vec![var_local(UNION_NAME)],
            expr_builtin(
                Box::new(UnionModOp {
                    union_name: FullName::local(UNION_NAME),
                    modifier_name: FullName::local(MODIFIER_NAME),
                    field_idx,
                }),
                union_ty.clone(),
                None,
            ),
            None,
        ),
        None,
    );
    let ty = type_arrow(
        type_arrow(field_ty.clone(), field_ty),
        type_arrow(union_ty.clone(), union_ty),
    );
    let qual_ty = QualType::from_type(ty);
    (expr, qual_ty)
}

/// The builtin operation of `_undefined_internal`: with runtime checks on it prints the message and
/// aborts, and with them off it emits an `unreachable` instruction. Either way the expression
/// stands for a value of the result type that is never produced.
#[derive(Clone, Serialize, Deserialize)]
pub struct UndefinedInternalOp {
    /// The variable holding the message printed before aborting.
    msg_name: FullName,
}

#[typetag::serde]
impl BuiltinOp for UndefinedInternalOp {
    fn generate<'c, 'm>(&self, gc: &mut Generator<'c, 'm>, ty: &Arc<TypeNode>) -> Object<'c> {
        if gc.config.runtime_check() {
            // Stop the program with the message as the report.
            let msg = gc.get_scoped_obj(&self.msg_name);
            let c_str = get_array_storage_buf(gc, &msg);
            gc.call_runtime(RUNTIME_STOP, &[c_str.into()]);
        } else {
            gc.builder().build_unreachable().unwrap();

            // To satisfy LLVM, we need to create a valid control flow.
            let current_func = gc.current_function();
            let unreachable_bb = gc
                .context
                .append_basic_block(current_func, "unreachable_bb");
            // Following codes should be implemented in unreachable_bb.
            gc.builder().position_at_end(unreachable_bb);
        }

        // Control never reaches this point, so the value it must produce is poison.
        Object::poison(ty.clone(), gc)
    }

    fn name(&self) -> String {
        format!("undefined({})", self.msg_name.to_string())
    }

    fn free_vars_mut(&mut self) -> Vec<&mut FullName> {
        vec![&mut self.msg_name]
    }

    /// The op halts the program, so no value comes out of it.
    fn lambda_set_flow(&self, flow: &mut BuiltinFlow) {
        flow.no_other_flow(&flow.result());
    }

    fn result_prov(
        &self,
        result_ty: &Arc<TypeNode>,
        _arg_tys: &[Arc<TypeNode>],
        type_env: &TypeEnv,
    ) -> Provenance {
        // This op aborts, so the value it stands for never exists and its leaves have no source at
        // all — the bottom of the lattice, which is also the identity of the branch join. That is what
        // makes a guard clause transparent: `if bad { undefined(msg) }; value` says nothing about
        // `value`, where a source of unknown sharing would drag it down to unknown at the join and
        // hold on to a check the guarded value does not need.
        Provenance::uniform_bottom(result_ty, type_env)
    }

    fn result_locality(
        &self,
        result_ty: &Arc<TypeNode>,
        _arg_tys: &[Arc<TypeNode>],
        type_env: &TypeEnv,
    ) -> ExtShape {
        // It aborts (`unreachable` under `--no-runtime-check`), so there is no result value and every
        // claim about one holds vacuously. Not `fresh_holding`: its operand is the message's `Array U8`, whose
        // condition would otherwise flow into the arms joined with this one.
        ExtShape::bottom(result_ty, type_env)
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

/// Stops the program past a call that never returns, which tells the back end that nothing after
/// the call runs. It takes what the call would have returned, and stands where a value of the type
/// it is generated at is expected.
#[derive(Clone, Serialize, Deserialize)]
pub struct AfterNeverReturningOp {
    /// The variable bound to the call that never returns.
    returned_name: FullName,
}

impl AfterNeverReturningOp {
    /// The operation after the call `returned_name` is bound to.
    pub fn new(returned_name: FullName) -> AfterNeverReturningOp {
        AfterNeverReturningOp { returned_name }
    }
}

#[typetag::serde]
impl BuiltinOp for AfterNeverReturningOp {
    fn generate<'c, 'm>(&self, gc: &mut Generator<'c, 'm>, ty: &Arc<TypeNode>) -> Object<'c> {
        // A panic keeps the program defined even if the call does return, where `unreachable` would
        // be undefined behavior.
        gc.panic("Internal error: a call that never returns has returned.");
        Object::poison(ty.clone(), gc)
    }

    fn name(&self) -> String {
        format!("after_never_returning({})", self.returned_name.to_string())
    }

    fn free_vars_mut(&mut self) -> Vec<&mut FullName> {
        vec![&mut self.returned_name]
    }

    fn result_prov(
        &self,
        result_ty: &Arc<TypeNode>,
        _arg_tys: &[Arc<TypeNode>],
        type_env: &TypeEnv,
    ) -> Provenance {
        // The value never exists, so its leaves have no source (see `UndefinedInternalOp`).
        Provenance::uniform_bottom(result_ty, type_env)
    }

    fn result_locality(
        &self,
        result_ty: &Arc<TypeNode>,
        _arg_tys: &[Arc<TypeNode>],
        type_env: &TypeEnv,
    ) -> ExtShape {
        ExtShape::bottom(result_ty, type_env)
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

/// The built-in function `Std::_undefined_internal`, which stops the program with a message given
/// as null-terminated bytes.
/// Type: Array U8 -> a
pub fn undefined_internal_function() -> (Arc<ExprNode>, QualType) {
    const A_NAME: &str = "a";
    const UNDEFINED_ARG_NAME: &str = "msg";

    let expr = expr_abs(
        vec![var_local(UNDEFINED_ARG_NAME)],
        expr_builtin(
            Box::new(UndefinedInternalOp {
                msg_name: FullName::local(UNDEFINED_ARG_NAME),
            }),
            type_tyvar_star(A_NAME),
            None,
        ),
        None,
    );
    let qual_ty = QualType::from_type(type_arrow(
        type_tyapp(make_array_ty(), make_u8_ty()),
        type_tyvar_star(A_NAME),
    ));
    (expr, qual_ty)
}

/// The builtin operation of `Std::#hole`. Elaboration rejects any program containing a hole, so code
/// generation never reaches this operation, and it panics if it does.
#[derive(Clone, Serialize, Deserialize)]
pub struct HoleOp {}

#[typetag::serde]
impl BuiltinOp for HoleOp {
    fn generate<'c, 'm>(&self, _gc: &mut Generator<'c, 'm>, _ty: &Arc<TypeNode>) -> Object<'c> {
        // `collect_hole_errors` reports every hole the source carries, and the build stops on a
        // diagnostic, so a hole reaching code generation is one that check let through.
        panic!("a hole reached code generation");
    }

    fn name(&self) -> String {
        "#hole".to_string()
    }

    fn free_vars_mut(&mut self) -> Vec<&mut FullName> {
        vec![]
    }

    fn result_locality(
        &self,
        result_ty: &Arc<TypeNode>,
        _arg_tys: &[Arc<TypeNode>],
        type_env: &TypeEnv,
    ) -> ExtShape {
        // A hole stands where an expression is missing, so it answers with no value.
        ExtShape::bottom(result_ty, type_env)
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

/// `Std::#hole : a` — placeholder generated when the parser accepts
/// an empty expression position (e.g. `let x = 10; ` with no body).
/// Type-checks at any type via the generic `a`. A post-pass scans for
/// references to this name and emits ERR_HOLE.
pub fn hole_function() -> (Arc<ExprNode>, QualType) {
    const A_NAME: &str = "a";
    let expr = expr_builtin(Box::new(HoleOp {}), type_tyvar_star(A_NAME), None);
    let qual_ty = QualType::from_type(type_tyvar_star(A_NAME));
    (expr, qual_ty)
}

/// Applies a function to a value while the value is held retained, and evaluates to what the function
/// returns. The function is given the tuple `(env, x)`.
#[derive(Clone, Serialize, Deserialize)]
pub struct WithRetainedOp {
    /// The value held retained while the function runs.
    x_name: FullName,
    /// The function applied to the value.
    f_name: FullName,
    /// The environment handed to the function beside the value.
    env_name: FullName,
}

#[typetag::serde]
impl BuiltinOp for WithRetainedOp {
    fn env_operand(&self) -> Option<EnvOperand> {
        Some(SCOPE_OP_ENV_OPERAND)
    }

    fn generate<'c, 'm>(&self, gc: &mut Generator<'c, 'm>, _ty: &Arc<TypeNode>) -> Object<'c> {
        let f = gc.get_scoped_obj(&self.f_name);
        let env = gc.get_scoped_obj(&self.env_name);
        let x = gc.get_scoped_obj(&self.x_name);

        // Retain "x" around the call so that "f" sees it as shared and cannot mutate it in place.
        gc.retain(x.clone(), RcState::Unknown);
        let ret = apply_with_env(gc, f, env, vec![x.clone()]);
        gc.release(x, RcState::Unknown);
        ret
    }

    fn name(&self) -> String {
        format!(
            "with_retained({}, {}, {})",
            self.f_name.to_string(),
            self.env_name.to_string(),
            self.x_name.to_string()
        )
    }

    fn free_vars_mut(&mut self) -> Vec<&mut FullName> {
        vec![&mut self.x_name, &mut self.f_name, &mut self.env_name]
    }

    fn result_locality(
        &self,
        result_ty: &Arc<TypeNode>,
        _arg_tys: &[Arc<TypeNode>],
        type_env: &TypeEnv,
    ) -> ExtShape {
        // The result comes out of calling a function operand, whose body may return a global.
        ExtShape::always(result_ty, type_env)
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

// `with_retained : (a -> b) -> a -> b` built-in function
pub fn with_retained_function() -> (Arc<ExprNode>, QualType) {
    const A_NAME: &str = "a";
    const B_NAME: &str = "b";

    const F_NAME: &str = "f";
    const X_NAME: &str = "x";

    let expr = expr_abs_many(
        vec![var_local(F_NAME), var_local(X_NAME)],
        with_empty_env(F_NAME, 1, |g_name, env_name| {
            expr_builtin(
                Box::new(WithRetainedOp {
                    x_name: FullName::local(X_NAME),
                    f_name: g_name,
                    env_name,
                }),
                type_tyvar_star(B_NAME),
                None,
            )
        }),
    );
    let qual_ty = QualType::from_type(type_arrow(
        type_arrow(type_tyvar_star(A_NAME), type_tyvar_star(B_NAME)),
        type_arrow(type_tyvar_star(A_NAME), type_tyvar_star(B_NAME)),
    ));
    (expr, qual_ty)
}

/// The function operand of `WithRetainedOp`, `BorrowPtrOp` and `MutatePtrOp`, and the environment
/// operand they hand it. The `free_vars_mut` of each of them lists the value it acts on first, then
/// the function, then the environment.
const SCOPE_OP_ENV_OPERAND: EnvOperand = EnvOperand {
    function: 1,
    env: 2,
};

/// Applies the function operand `f` of an op that declares `BuiltinOp::env_operand` to the tuple
/// `(env, args...)`, and returns what it returns.
fn apply_with_env<'c, 'm>(
    gc: &mut Generator<'c, 'm>,
    f: Object<'c>,
    env: Object<'c>,
    args: Vec<Object<'c>>,
) -> Object<'c> {
    let tuple_ty = f.ty.get_lambda_srcs()[0].clone();
    assert_eq!(
        tuple_ty.field_types(gc.type_env()).len(),
        1 + args.len(),
        "the tuple `{}` holds the environment and {} arguments",
        tuple_ty.to_string(),
        args.len()
    );
    let fields = iter::once(env).chain(args).collect::<Vec<_>>();
    let tuple = ObjectFieldType::make_struct(gc, tuple_ty, &fields, Some("env_and_args"));
    gc.apply_lambda(f, vec![tuple], false).unwrap()
}

/// The body of a function that gives the function `f_name` it takes to an op declaring
/// `BuiltinOp::env_operand`, with the empty environment:
///
/// ```text
/// let g = |p| (let ((), a_1, ..., a_n) = p; f(a_1)...(a_n));
/// let env = ();
/// op
/// ```
///
/// where `op`, built by `make_op` from the names of `g` and `env`, applies `g` to `(env, a_1, ...,
/// a_n)`. At `-O max`, `decapture_scope_functions` later moves the capture struct of `g`, which
/// holds `f`, into `env`.
fn with_empty_env(
    f_name: &str,
    arity: usize,
    make_op: impl FnOnce(FullName, FullName) -> Arc<ExprNode>,
) -> Arc<ExprNode> {
    const G_NAME: &str = "#g";
    const ENV_NAME: &str = "#env";
    const P_NAME: &str = "#p";
    let arg_names = (0..arity).map(|i| format!("#a{}", i)).collect::<Vec<_>>();

    // `let ((), a_1, ..., a_n) = p; f(a_1)...(a_n)`
    let field_pats = iter::once((
        "0".to_string(),
        PatternNode::make_struct(tycon(make_tuple_name_abs(0)), vec![]),
    ))
    .chain(arg_names.iter().enumerate().map(|(i, arg_name)| {
        (
            (i + 1).to_string(),
            PatternNode::make_var(var_local(arg_name), None),
        )
    }))
    .collect::<Vec<_>>();
    let applied = arg_names.iter().fold(
        expr_var(FullName::local(f_name), None),
        |applied, arg_name| {
            expr_app(
                applied,
                vec![expr_var(FullName::local(arg_name), None)],
                None,
            )
        },
    );
    let g = expr_abs(
        vec![var_local(P_NAME)],
        expr_let(
            PatternNode::make_struct(tycon(make_tuple_name_abs(arity as u32 + 1)), field_pats),
            expr_var(FullName::local(P_NAME), None),
            applied,
            None,
        ),
        None,
    );

    expr_let(
        PatternNode::make_var(var_local(G_NAME), None),
        g,
        expr_let(
            PatternNode::make_var(var_local(ENV_NAME), None),
            expr_unit(),
            make_op(FullName::local(G_NAME), FullName::local(ENV_NAME)),
            None,
        ),
        None,
    )
}

/// Tests whether a boxed value is the only reference to its object, by reading the object's
/// reference count in place, and returns that flag paired with the value handed back unchanged.
#[derive(Clone, Serialize, Deserialize)]
pub struct IsUniqueOp {
    /// The local binding holding the value to test.
    var_name: FullName,
    /// Set where the caller has proven the argument statically unique: the runtime uniqueness check
    /// is then known to succeed, so it is dropped and the returned flag is the constant `true`.
    pub(crate) assume_unique: bool,
    /// The reference-counting state the object this op's declared uniqueness check tests is known
    /// to be in, which the check runs under; `Unknown` has it read the state.
    pub(crate) assumed_state: RcState,
}

/// The operand `is_unique` reports on: the value whose reference count it tests and hands back.
pub const IS_UNIQUE_VALUE_ARG: usize = 0;

/// The locality of the result of a uniqueness test, `(flag, value)`. The flag holds no boxed leaf,
/// so every result leaf descends through the value and names the operand's own object. Not `fresh_holding`:
/// such an op reads the operand's reference count without uniquing it, so a shared or global value
/// comes straight back out.
fn is_unique_result_locality(result_ty: &Arc<TypeNode>, type_env: &TypeEnv) -> ExtShape {
    ExtShape::build_shape(result_ty, type_env, &|path| {
        let (field, rest) = path
            .split_first()
            .expect("an is_unique result is an unboxed pair, so its leaves have non-empty paths");
        if *field != IS_UNIQUE_VALUE_FIELD {
            unreachable!("an is_unique flag is a fieldless union, so it has no boxed leaf");
        }
        LeafCond::input_leaf(IS_UNIQUE_VALUE_ARG, rest.to_vec())
    })
}

#[typetag::serde]
impl BuiltinOp for IsUniqueOp {
    fn generate<'c, 'm>(&self, gc: &mut Generator<'c, 'm>, ret_ty: &Arc<TypeNode>) -> Object<'c> {
        let bool_ty = gc.context.i8_type();

        // Get argument
        let obj = gc.get_scoped_obj(&self.var_name);
        // The `[a : Boxed]` bound of `is_unique` makes the argument boxed, so it carries a
        // reference count to read.
        assert!(
            obj.is_box(gc.type_env()),
            "is_unique is applied to a value of the unboxed type {}.",
            obj.ty.to_string()
        );

        // Prepare returned object.
        let ret = create_obj(ret_ty.clone(), &vec![], None, gc, Some("ret@is_unique"));

        // Get whether argument is unique.
        let obj_ptr = obj.value(gc).into_pointer_value();
        let is_unique = if self.assume_unique {
            // The caller proved the argument unique, so the flag is the constant `true`.
            gc.build_assert_unique(obj_ptr);
            bool_ty.const_int(1, false)
        } else {
            let current_func = gc.current_function();

            let (unique_bb, shared_bb) =
                gc.build_branch_by_is_unique(&obj, self.assumed_state, UniquenessCheck::Question);
            // Add continuing basic block.
            let cont_bb = gc.context.append_basic_block(current_func, "cont_bb");

            // Implement unique_bb.
            gc.builder().position_at_end(unique_bb);
            let unique_flag = bool_ty.const_int(1, false);
            // Jump to cont_bb.
            gc.builder().build_unconditional_branch(cont_bb).unwrap();

            // Implement shared_bb.
            gc.builder().position_at_end(shared_bb);
            let shared_flag = bool_ty.const_int(0, false);
            // Jump to cont_bb.
            gc.builder().build_unconditional_branch(cont_bb).unwrap();

            // Implement cont_bb.
            gc.builder().position_at_end(cont_bb);
            let flag = gc.builder().build_phi(bool_ty, "phi@is_unique").unwrap();
            flag.add_incoming(&[(&unique_flag, unique_bb), (&shared_flag, shared_bb)]);
            flag.as_basic_value().into_int_value()
        };
        let bool_val = make_bool_ty().get_struct_type(gc).get_poison();
        let bool_val = gc
            .builder()
            .build_insert_value(bool_val, is_unique, 0, "insert@is_unique")
            .unwrap();

        // Store the result
        let ret = ret.insert_field(gc, 0, bool_val);
        let ret = ret.insert_field_object(gc, 1, &obj);

        ret
    }

    fn name(&self) -> String {
        let mark = if self.assume_unique { "[unique]" } else { "" };
        format!("is_unique{}({})", mark, self.var_name.to_string())
    }

    fn free_vars_mut(&mut self) -> Vec<&mut FullName> {
        vec![&mut self.var_name]
    }

    /// The value comes back unchanged beside the flag.
    fn lambda_set_flow(&self, flow: &mut BuiltinFlow) {
        let result = flow.result();
        let value = flow.field(&result, IS_UNIQUE_VALUE_FIELD);
        flow.same(&value, &flow.operand(0));
    }

    // This op returns the answer to the program: `Debug::assert_unique` turns it into a halt and
    // `Destructor::mutate_unique_io` into a copy of the resource.
    fn observes_uniqueness(&self) -> bool {
        !self.assume_unique
    }

    fn unique_check_operand(
        &self,
        arg_tys: &[Arc<TypeNode>],
        type_env: &TypeEnv,
    ) -> Option<UniqueCheckOperand> {
        if self.assume_unique {
            return None;
        }
        unique_check_on_boxed_leaf(IS_UNIQUE_VALUE_ARG, vec![], arg_tys, type_env)
    }

    fn internal_rc_targets(
        &self,
        _arg_tys: &[Arc<TypeNode>],
        _type_env: &TypeEnv,
    ) -> Vec<RcTarget> {
        // `is_unique` reads the count and hands the value back, so it has no clone path and counts
        // no reference. The default would give it the clone path's targets, whose deep requirement
        // would then withhold the annotation from a container holding a global.
        vec![]
    }

    fn assuming(&self, state: RcState) -> Box<dyn BuiltinOp> {
        let mut c = self.clone();
        c.assumed_state = state;
        Box::new(c)
    }

    fn assumed_state(&self) -> RcState {
        self.assumed_state
    }

    fn assuming_unique(&self) -> Box<dyn BuiltinOp> {
        let mut c = self.clone();
        c.assume_unique = true;
        Box::new(c)
    }

    fn result_prov(
        &self,
        result_ty: &Arc<TypeNode>,
        _arg_tys: &[Arc<TypeNode>],
        type_env: &TypeEnv,
    ) -> Provenance {
        // `is_unique` returns `(Bool, a)` with the argument unchanged as the second component, yet
        // its result stays the conservative `Unknown` so the borrow pass treats the argument as
        // consumed. That consuming treatment is what makes `is_unique` detect sharing: a later use
        // of the argument forces a retain, so the container reads as shared at the check, and the
        // fold (which keys on the operand through `unique_check_operand_provs`) correctly stays off. Declaring
        // the argument a passthrough here would suppress that retain and report a shared container
        // as unique.
        Provenance::uniform(result_ty, type_env, LeafOrigin::Unknown)
    }

    fn result_locality(
        &self,
        result_ty: &Arc<TypeNode>,
        _arg_tys: &[Arc<TypeNode>],
        type_env: &TypeEnv,
    ) -> ExtShape {
        is_unique_result_locality(result_ty, type_env)
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

// Std::unsafe_is_unique : [a : Boxed] a -> (Bool, a)
//
// The `Boxed` bound keeps this off unboxed types, whose answer is always the constant `true`. A
// flipped `Array` is unboxed, so `arr.unsafe_is_unique` is rejected; array uniqueness goes through
// `Array::_unsafe_is_storage_unique`, which reads the storage refcount. The generated field `act`
// on an unbox struct emits its unique branch directly instead of this op, so it does not need the
// bound (see `struct_act`).
pub fn is_unique_function() -> (Arc<ExprNode>, QualType) {
    const TYPE_NAME: &str = "a";
    const VAR_NAME: &str = "x";
    let obj_type = type_tyvar_star(TYPE_NAME);
    let ret_type = make_tuple_ty(vec![make_bool_ty(), obj_type.clone()]);
    let qual_ty = QualType::new(
        vec![Predicate::make(make_boxed_trait(), obj_type.clone())],
        type_arrow(obj_type.clone(), ret_type.clone()),
    );
    let expr = expr_abs(
        vec![var_local(VAR_NAME)],
        expr_builtin(
            Box::new(IsUniqueOp {
                assumed_state: RcState::Unknown,
                var_name: FullName::local(VAR_NAME),
                assume_unique: false,
            }),
            ret_type,
            None,
        ),
        None,
    );
    (expr, qual_ty)
}

/// Tests whether a flipped `Array`'s storage is uniquely referenced, reading the storage's reference
/// count in place without retaining it, and hands the array back unchanged. This is the array
/// counterpart of `IsUniqueOp`: the generic op cannot serve, because an unboxed `Array` value would
/// take its "unboxed is always unique" branch and report a shared array as unique. The attributes
/// mirror the generic op so the borrow pass treats the array as consumed and reports sharing
/// correctly. Provenance recognizes this op alongside the generic one (see `provenance.rs`).
#[derive(Clone, Serialize, Deserialize)]
pub struct ArrayIsStorageUniqueOp {
    var_name: FullName,
    /// As in `IsUniqueOp`: set where the caller proved the array statically unique, so the runtime
    /// check is dropped and the flag is the constant `true`.
    pub(crate) assume_unique: bool,
    /// The reference-counting state the object this op's declared uniqueness check tests is known
    /// to be in, which the check runs under; `Unknown` has it read the state.
    pub(crate) assumed_state: RcState,
}

#[typetag::serde]
impl BuiltinOp for ArrayIsStorageUniqueOp {
    fn generate<'c, 'm>(&self, gc: &mut Generator<'c, 'm>, ret_ty: &Arc<TypeNode>) -> Object<'c> {
        let bool_ty = gc.context.i8_type();

        // Get argument.
        let array = gc.get_scoped_obj(&self.var_name);
        assert!(array.ty.is_array());

        // Prepare returned object.
        let ret = create_obj(
            ret_ty.clone(),
            &vec![],
            None,
            gc,
            Some("ret@is_storage_unique"),
        );

        // Get whether the storage is uniquely referenced.
        let is_unique = if !self.assume_unique {
            let current_func = gc.current_function();

            let (unique_bb, shared_bb) =
                gc.build_branch_by_is_unique(&array, self.assumed_state, UniquenessCheck::Question);
            let cont_bb = gc.context.append_basic_block(current_func, "cont_bb");

            gc.builder().position_at_end(unique_bb);
            let unique_flag = bool_ty.const_int(1, false);
            gc.builder().build_unconditional_branch(cont_bb).unwrap();

            gc.builder().position_at_end(shared_bb);
            let shared_flag = bool_ty.const_int(0, false);
            gc.builder().build_unconditional_branch(cont_bb).unwrap();

            gc.builder().position_at_end(cont_bb);
            let flag = gc
                .builder()
                .build_phi(bool_ty, "phi@is_storage_unique")
                .unwrap();
            flag.add_incoming(&[(&unique_flag, unique_bb), (&shared_flag, shared_bb)]);
            flag.as_basic_value().into_int_value()
        } else {
            // Where the caller proved the array unique, the check is known to succeed.
            assert_array_storage_unique(gc, &array);
            bool_ty.const_int(1, false)
        };
        let bool_val = make_bool_ty().get_struct_type(gc).get_poison();
        let bool_val = gc
            .builder()
            .build_insert_value(bool_val, is_unique, 0, "insert@is_storage_unique")
            .unwrap();

        // Store the result `(Bool, array)`.
        let ret = ret.insert_field(gc, 0, bool_val);
        ret.insert_field_object(gc, 1, &array)
    }

    fn name(&self) -> String {
        let mark = if self.assume_unique { "[unique]" } else { "" };
        format!("is_storage_unique{}({})", mark, self.var_name.to_string())
    }

    fn free_vars_mut(&mut self) -> Vec<&mut FullName> {
        vec![&mut self.var_name]
    }

    /// The array comes back unchanged beside the flag.
    fn lambda_set_flow(&self, flow: &mut BuiltinFlow) {
        let result = flow.result();
        let arr = flow.field(&result, IS_UNIQUE_VALUE_FIELD);
        flow.same(&arr, &flow.operand(0));
    }

    // This op returns the answer to the program: `Debug::assert_unique` turns it into a halt and
    // `Destructor::mutate_unique_io` into a copy of the resource.
    fn observes_uniqueness(&self) -> bool {
        !self.assume_unique
    }

    fn unique_check_operand(
        &self,
        arg_tys: &[Arc<TypeNode>],
        type_env: &TypeEnv,
    ) -> Option<UniqueCheckOperand> {
        if self.assume_unique {
            return None;
        }
        unique_check_on_boxed_leaf(IS_UNIQUE_VALUE_ARG, vec![], arg_tys, type_env)
    }

    fn internal_rc_targets(
        &self,
        _arg_tys: &[Arc<TypeNode>],
        _type_env: &TypeEnv,
    ) -> Vec<RcTarget> {
        // As in `IsUniqueOp`: reading the count counts no reference, so the clone path's targets
        // the default would supply are not this op's.
        vec![]
    }

    fn assuming(&self, state: RcState) -> Box<dyn BuiltinOp> {
        let mut c = self.clone();
        c.assumed_state = state;
        Box::new(c)
    }

    fn assumed_state(&self) -> RcState {
        self.assumed_state
    }

    fn assuming_unique(&self) -> Box<dyn BuiltinOp> {
        let mut c = self.clone();
        c.assume_unique = true;
        Box::new(c)
    }

    fn result_prov(
        &self,
        result_ty: &Arc<TypeNode>,
        _arg_tys: &[Arc<TypeNode>],
        type_env: &TypeEnv,
    ) -> Provenance {
        // As in `IsUniqueOp`: the array comes back unchanged as the second component, yet the
        // result stays the conservative `Unknown` so the borrow pass treats the argument as
        // consumed. That consuming treatment is what makes the op detect sharing.
        Provenance::uniform(result_ty, type_env, LeafOrigin::Unknown)
    }

    fn result_locality(
        &self,
        result_ty: &Arc<TypeNode>,
        _arg_tys: &[Arc<TypeNode>],
        type_env: &TypeEnv,
    ) -> ExtShape {
        is_unique_result_locality(result_ty, type_env)
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

// Std::Array::_unsafe_is_storage_unique : Array a -> (Bool, Array a)
pub fn array_is_storage_unique_function() -> (Arc<ExprNode>, QualType) {
    const VAR_NAME: &str = "array";
    let elem_ty = type_tyvar_star("a");
    let array_ty = type_tyapp(make_array_ty(), elem_ty);
    let ret_type = make_tuple_ty(vec![make_bool_ty(), array_ty.clone()]);
    let qual_ty = QualType::from_type(type_arrow(array_ty, ret_type.clone()));
    let expr = expr_abs(
        vec![var_local(VAR_NAME)],
        expr_builtin(
            Box::new(ArrayIsStorageUniqueOp {
                assumed_state: RcState::Unknown,
                var_name: FullName::local(VAR_NAME),
                assume_unique: false,
            }),
            ret_type,
            None,
        ),
        None,
    );
    (expr, qual_ty)
}

/// The type `Std::Box content`.
pub fn make_box_ty(content: Arc<TypeNode>) -> Arc<TypeNode> {
    type_tyapp(type_tycon(&tycon(BOX_TYPE.to_fullname())), content)
}

/// The kind of retained pointer a value is handed to foreign code as, which decides the object the
/// pointer names.
#[derive(Clone, Copy, Serialize, Deserialize)]
pub enum RetainedPtrKind {
    /// A pointer from `Std::FFI::boxed_to_retained_ptr`, to the object of a value of a boxed type.
    Boxed,
    /// A pointer from `Std::FFI::pack_for_thread`, to the value's own object for a boxed type and to
    /// a `Std::Box` holding the value for an unboxed one. Every object the pointer reaches is in
    /// multi-threaded mode.
    PackedForThread,
}

impl RetainedPtrKind {
    /// The `Std::Box` type a value of type `value_ty` is wrapped in to make a pointer of this kind, or
    /// `None` where the pointer names the value's own object.
    ///
    /// # Examples
    /// For `PackedForThread`, `Std::I64` gives `Std::Box Std::I64`, and `Std::Box Std::I64` gives
    /// `None`.
    fn wrapper_ty(self, value_ty: &Arc<TypeNode>, type_env: &TypeEnv) -> Option<Arc<TypeNode>> {
        if value_ty.is_box(type_env) {
            return None;
        }
        match self {
            RetainedPtrKind::Boxed => panic!(
                "a pointer from `boxed_to_retained_ptr` is made from a boxed value, and `{}` is \
                 unboxed",
                value_ty.to_string()
            ),
            RetainedPtrKind::PackedForThread => Some(make_box_ty(value_ty.clone())),
        }
    }

    /// The type of the object a pointer of this kind names, for a value of type `value_ty`.
    fn pointee_ty(self, value_ty: &Arc<TypeNode>, type_env: &TypeEnv) -> Arc<TypeNode> {
        self.wrapper_ty(value_ty, type_env)
            .unwrap_or_else(|| value_ty.clone())
    }

    /// The constraints the type `value_ty` of the value a pointer of this kind is made from is under.
    fn predicates(self, value_ty: &Arc<TypeNode>) -> Vec<Predicate> {
        match self {
            RetainedPtrKind::Boxed => vec![Predicate::make(make_boxed_trait(), value_ty.clone())],
            RetainedPtrKind::PackedForThread => vec![],
        }
    }

    /// The word naming this kind in the names of the ops.
    fn word(self) -> &'static str {
        match self {
            RetainedPtrKind::Boxed => "boxed",
            RetainedPtrKind::PackedForThread => "packed_for_thread",
        }
    }
}

/// The builtin operation of `Std::FFI::_boxed_to_retained_ptr_ios` and
/// `Std::FFI::_pack_for_thread_ios`: a retained pointer of the kind `kind` to the value.
///
/// For `RetainedPtrKind::PackedForThread`, the operation also puts every object reachable from the
/// value into multi-threaded mode. The marking and the pointer are made in one operation, so that no
/// operation on the value can fall between them: one that finds the object uniquely referenced
/// would put it back into single-threaded mode.
#[derive(Clone, Serialize, Deserialize)]
pub struct ToRetainedPtrIOSOp {
    /// The name the value is bound to in the scope of this body.
    val_name: FullName,
    /// The name the `IOState` is bound to in the scope of this body.
    ios_name: FullName,
    /// The kind of pointer made.
    kind: RetainedPtrKind,
}

#[typetag::serde]
impl BuiltinOp for ToRetainedPtrIOSOp {
    fn generate<'c, 'm>(&self, gc: &mut Generator<'c, 'm>, ret_ty: &Arc<TypeNode>) -> Object<'c> {
        let val = gc.get_scoped_obj(&self.val_name);
        let ios = gc.get_scoped_obj(&self.ios_name);

        // The value's reference is the pointer's from here on, so `val` is not released.
        let obj = match self.kind.wrapper_ty(&val.ty, gc.type_env()) {
            None => val,
            Some(box_ty) => {
                ObjectFieldType::make_struct(gc, box_ty, &[val], Some("box@to_retained_ptr_ios"))
            }
        };
        if let RetainedPtrKind::PackedForThread = self.kind {
            // `check_multi_threading_requirement` has already reported a program that reaches here
            // without multi-threading, where the source of the use is still known.
            assert!(gc.config.threaded);
            gc.mark_threaded(obj.clone());
        }

        let ptr = create_obj(
            make_ptr_ty(),
            &vec![],
            None,
            gc,
            Some("ptr@to_retained_ptr_ios"),
        );
        let ptr = ptr.insert_field_object(gc, 0, &obj);
        ObjectFieldType::make_struct(
            gc,
            ret_ty.clone(),
            &[ios, ptr],
            Some("ret@to_retained_ptr_ios"),
        )
    }

    fn name(&self) -> String {
        let op = match self.kind {
            RetainedPtrKind::Boxed => "boxed_to_retained_ptr",
            RetainedPtrKind::PackedForThread => "pack_for_thread",
        };
        format!(
            "{}({}, {})",
            op,
            self.val_name.to_string(),
            self.ios_name.to_string()
        )
    }

    fn free_vars_mut(&mut self) -> Vec<&mut FullName> {
        vec![&mut self.val_name, &mut self.ios_name]
    }

    fn result_locality(
        &self,
        result_ty: &Arc<TypeNode>,
        arg_tys: &[Arc<TypeNode>],
        type_env: &TypeEnv,
    ) -> ExtShape {
        // The result is the state and a pointer, which hold no boxed leaf.
        ExtShape::fresh_holding(result_ty, arg_tys, type_env)
    }

    fn published_operand(&self) -> Option<usize> {
        // `Boxed` hands the value to foreign code, and `PackedForThread` marks it threaded.
        Some(0)
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

/// Expression and type of the value `ToRetainedPtrIOSOp` computes for `kind`:
/// `a -> IOState -> (IOState, Ptr)`, where `a` is required to be boxed for `RetainedPtrKind::Boxed`.
pub fn to_retained_ptr_ios(kind: RetainedPtrKind) -> (Arc<ExprNode>, QualType) {
    const TYPE_NAME: &str = "a";
    const VAL_NAME: &str = "val";
    const IOS_NAME: &str = "ios";
    let obj_type = type_tyvar_star(TYPE_NAME);
    let ios_type = make_iostate_ty();
    let ret_type = make_tuple_ty(vec![ios_type.clone(), make_ptr_ty()]);
    let qual_ty = QualType::new(
        kind.predicates(&obj_type),
        type_arrow(
            obj_type.clone(),
            type_arrow(ios_type.clone(), ret_type.clone()),
        ),
    );
    let expr = expr_abs_many(
        vec![var_local(VAL_NAME), var_local(IOS_NAME)],
        expr_builtin(
            Box::new(ToRetainedPtrIOSOp {
                val_name: FullName::local(VAL_NAME),
                ios_name: FullName::local(IOS_NAME),
                kind,
            }),
            ret_type,
            None,
        ),
    );
    (expr, qual_ty)
}

/// The builtin operation of `Std::FFI::_boxed_from_retained_ptr_ios` and
/// `Std::FFI::_unpack_from_thread_ios`: the value a retained pointer of the kind `kind` was made
/// from, taking over the reference the pointer holds. A value of an unboxed type is taken out of the
/// `Std::Box` the pointer names.
#[derive(Clone, Serialize, Deserialize)]
pub struct FromRetainedPtrIOSOp {
    /// The name the pointer is bound to in the scope of this body.
    ptr_name: FullName,
    /// The name the `IOState` is bound to in the scope of this body.
    ios_name: FullName,
    /// The kind of the pointer.
    kind: RetainedPtrKind,
}

#[typetag::serde]
impl BuiltinOp for FromRetainedPtrIOSOp {
    fn generate<'c, 'm>(&self, gc: &mut Generator<'c, 'm>, ret_ty: &Arc<TypeNode>) -> Object<'c> {
        let ptr = gc.get_scoped_obj(&self.ptr_name);
        let ios = gc.get_scoped_obj(&self.ios_name);
        let ptr = ptr.extract_field(gc, 0);
        let value_ty = ret_ty.field_types(gc.type_env())[1].clone();

        let value = match self.kind.wrapper_ty(&value_ty, gc.type_env()) {
            None => Object::new(ptr, value_ty, gc),
            Some(box_ty) => {
                // The value is retained out of the box, and the box releases the reference it held.
                let box_obj = Object::new(ptr, box_ty, gc);
                let value = ObjectFieldType::move_out_struct_field(gc, &box_obj, 0);
                gc.retain(value.clone(), RcState::Unknown);
                gc.release(box_obj, RcState::Unknown);
                value
            }
        };
        ObjectFieldType::make_struct(
            gc,
            ret_ty.clone(),
            &[ios, value],
            Some("ret@from_retained_ptr_ios"),
        )
    }

    fn name(&self) -> String {
        let op = match self.kind {
            RetainedPtrKind::Boxed => "boxed_from_retained_ptr_ios",
            RetainedPtrKind::PackedForThread => "unpack_from_thread",
        };
        format!(
            "{}({}, {})",
            op,
            self.ptr_name.to_string(),
            self.ios_name.to_string()
        )
    }

    fn free_vars_mut(&mut self) -> Vec<&mut FullName> {
        vec![&mut self.ptr_name, &mut self.ios_name]
    }

    fn result_locality(
        &self,
        result_ty: &Arc<TypeNode>,
        _arg_tys: &[Arc<TypeNode>],
        type_env: &TypeEnv,
    ) -> ExtShape {
        // A door out of the local state: the value is rebuilt from a raw pointer, which says
        // nothing about the state of the graph it names.
        ExtShape::always(result_ty, type_env)
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

/// Expression and type of the value `FromRetainedPtrIOSOp` computes for `kind`:
/// `Ptr -> IOState -> (IOState, a)`, where `a` is required to be boxed for
/// `RetainedPtrKind::Boxed`.
pub fn from_retained_ptr_ios(kind: RetainedPtrKind) -> (Arc<ExprNode>, QualType) {
    const TYPE_NAME: &str = "a";
    const PTR_NAME: &str = "ptr";
    const IOS_NAME: &str = "ios";
    let obj_type = type_tyvar_star(TYPE_NAME);
    let ptr_type = make_ptr_ty();
    let ios_type = make_iostate_ty();
    let ret_type = make_tuple_ty(vec![ios_type.clone(), obj_type.clone()]);
    let qual_ty = QualType::new(
        kind.predicates(&obj_type),
        type_arrow(
            ptr_type.clone(),
            type_arrow(ios_type.clone(), ret_type.clone()),
        ),
    );
    let expr = expr_abs_many(
        vec![var_local(PTR_NAME), var_local(IOS_NAME)],
        expr_builtin(
            Box::new(FromRetainedPtrIOSOp {
                ptr_name: FullName::local(PTR_NAME),
                ios_name: FullName::local(IOS_NAME),
                kind,
            }),
            ret_type,
            None,
        ),
    );
    (expr, qual_ty)
}

/// The reference-counting operation a function from `GetRcFunctionPtrOp` performs.
#[derive(Clone, Copy, Serialize, Deserialize)]
pub enum RcFunctionOperation {
    /// Decrements the object's reference count, and destroys the object when the count reaches zero.
    Release,
    /// Increments the object's reference count.
    Retain,
}

impl RcFunctionOperation {
    /// The word the operation is named by, in the function's name and in the op's.
    fn word(self) -> &'static str {
        match self {
            RcFunctionOperation::Release => "release",
            RcFunctionOperation::Retain => "retain",
        }
    }
}

/// The builtin operation of `Std::FFI::get_funptr_release`, `Std::FFI::get_funptr_retain`,
/// `Std::FFI::get_funptr_release_for_thread` and `Std::FFI::get_funptr_retain_for_thread`: the
/// `Ptr` naming a function of type `void (*)(void*)` that performs `operation` on the object a
/// retained pointer of the kind `kind` names.
#[derive(Clone, Serialize, Deserialize)]
pub struct GetRcFunctionPtrOp {
    /// The name the operand is bound to in the scope of this body: a lazy value whose type is the
    /// type of the value the pointer was made from.
    var_name: FullName,
    /// The operation the function performs.
    operation: RcFunctionOperation,
    /// The kind of pointer the function takes.
    kind: RetainedPtrKind,
}

#[typetag::serde]
impl BuiltinOp for GetRcFunctionPtrOp {
    fn generate<'c, 'm>(&self, gc: &mut Generator<'c, 'm>, _ret_ty: &Arc<TypeNode>) -> Object<'c> {
        let arg = gc.get_scoped_obj_noretain(&self.var_name);
        let target_ty = self
            .kind
            .pointee_ty(&arg.ty.get_lambda_dst(), gc.type_env());

        // The function is named by the operation and the type of the object it acts on, and written
        // once per module: a later request for the same pair reaches the function already there.
        let function_name = format!(
            "{}#{}",
            self.operation.word(),
            target_ty.to_string_normalize()
        );
        let func = gc.get_or_define_internal_function(
            &function_name,
            |gc| {
                gc.context
                    .void_type()
                    .fn_type(&[gc.context.ptr_type(AddressSpace::from(0)).into()], false)
            },
            |gc, func| {
                let obj_ptr = func.get_nth_param(0).unwrap();
                let obj = Object::new(obj_ptr, target_ty, gc);
                match self.operation {
                    RcFunctionOperation::Release => gc.release(obj, RcState::Unknown),
                    RcFunctionOperation::Retain => gc.retain(obj, RcState::Unknown),
                }
                gc.builder().build_return(None).unwrap();
            },
        );
        let func_ptr = func.as_global_value().as_pointer_value();

        make_ptr_obj(
            gc,
            func_ptr,
            &format!("ret_val@get_funptr_{}", self.operation.word()),
        )
    }

    fn name(&self) -> String {
        format!(
            "{}_{}_func_ptr({})",
            self.kind.word(),
            self.operation.word(),
            self.var_name.to_string()
        )
    }

    fn free_vars_mut(&mut self) -> Vec<&mut FullName> {
        vec![&mut self.var_name]
    }

    fn borrows_operand(&self, i: usize, _arg_tys: &[Arc<TypeNode>], _type_env: &TypeEnv) -> bool {
        i == 0
    }

    fn result_locality(
        &self,
        result_ty: &Arc<TypeNode>,
        arg_tys: &[Arc<TypeNode>],
        type_env: &TypeEnv,
    ) -> ExtShape {
        ExtShape::fresh_holding(result_ty, arg_tys, type_env)
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

/// Expression and type of the value `GetRcFunctionPtrOp` computes for `operation` and `kind`:
/// `Lazy a -> Ptr`, where `a` is required to be boxed for `RetainedPtrKind::Boxed`.
pub fn get_rc_function_ptr(
    operation: RcFunctionOperation,
    kind: RetainedPtrKind,
) -> (Arc<ExprNode>, QualType) {
    const VALUE_TY_NAME: &str = "a";
    const VAR_NAME: &str = "x";

    let value_type = type_tyvar_star(VALUE_TY_NAME);
    let arg_type = type_tyapp(make_lazy_ty(), value_type.clone());
    let ret_type = make_ptr_ty();
    let qual_ty = QualType::new(
        kind.predicates(&value_type),
        type_arrow(arg_type.clone(), ret_type.clone()),
    );
    let expr = expr_abs(
        vec![var_local(VAR_NAME)],
        expr_builtin(
            Box::new(GetRcFunctionPtrOp {
                var_name: FullName::local(VAR_NAME),
                operation,
                kind,
            }),
            ret_type,
            None,
        ),
        None,
    );
    (expr, qual_ty)
}

/// Wraps `ptr` as a Fix `Ptr` value.
fn make_ptr_obj<'c, 'm>(
    gc: &mut Generator<'c, 'm>,
    ptr: PointerValue<'c>,
    name: &str,
) -> Object<'c> {
    let obj = create_obj(make_ptr_ty(), &vec![], None, gc, Some(name));
    obj.insert_field(gc, 0, ptr)
}

/// The pointer to the payload of a boxed value: the fields of a boxed struct, or the payload buffer
/// past the tag of a boxed union.
fn get_data_pointer_from_boxed_value<'c, 'm>(
    gc: &mut Generator<'c, 'm>,
    val: &Object<'c>,
) -> PointerValue<'c> {
    // Get the pointer to the data field.
    let data_field_idx = if val.ty.is_struct(gc.type_env()) {
        BOXED_TYPE_DATA_IDX
    } else {
        assert!(val.ty.is_union(gc.type_env()));
        ObjectFieldType::get_union_buf_idx(gc, val)
    };

    val.gep_boxed(gc, data_field_idx)
}

/// The operand position of the array an `Array::set` writes into.
const ARRAY_SET_ARRAY_ARG: usize = 0;
/// The operand position of the index an `Array::set` writes at.
const ARRAY_SET_INDEX_ARG: usize = 1;
/// The operand position of the array an `Array::swap` exchanges two elements of.
const ARRAY_SWAP_ARRAY_ARG: usize = 0;
/// The operand position of the first index an `Array::swap` exchanges.
const ARRAY_SWAP_I_ARG: usize = 1;
/// The operand position of the second index an `Array::swap` exchanges.
const ARRAY_SWAP_J_ARG: usize = 2;
/// The operand position of the array an array punch moves an element out of.
const ARRAY_PUNCH_ARRAY_ARG: usize = 0;
/// The operand position of the punched array a plug writes the element back into.
const PLUG_PUNCHED_ARG: usize = 1;
/// The operand position of the index `Array::_check_range` checks.
const CHECK_RANGE_INDEX_ARG: usize = 0;
/// The operand position of the size `Array::_check_range` checks the index against.
const CHECK_RANGE_SIZE_ARG: usize = 1;
/// The operand position of the value `_unsafe_append_value_capacity_unchecked` fills slots with.
const APPEND_VALUE_ELEMENT_ARG: usize = 1;
/// The operand position of the array `_unsafe_append_capacity_unchecked` takes the elements from.
const APPEND_SRC_ARG: usize = 1;
/// The operand position of the array `_unsafe_copy_capacity_bounds_unchecked` copies from.
const COPY_SRC_ARG: usize = 1;

/// Clone `val` when it is shared, so that a write into it is not observed elsewhere, or check the
/// proof that let the clone go.
///
/// The operations that write into a value they must own reach this, so that whether a uniqueness
/// proof is trusted, and what checks the trust, are decided together.
///
/// # Arguments
/// * `force_unique` — false where the value is already known unique, either because the uniqueness
///   analysis proved it or because the op is registered for a caller that guarantees it, as `act_x`
///   registers the punch and the plug it carries its update out with. The value is then returned as
///   it stands, and compiler development mode checks that against its reference count.
/// * `replaced` — the one element or field the caller sets, or punches out, which the uniqueness
///   trace leaves out of the value's fingerprint (`Generator::build_uniqueness_fingerprint`); a
///   dropped check is counted there as unique. `ReplacedPart::Hole` says the element of the array `val` at that index is
///   moved out already, and a clone leaves its slot uninitialized for the caller to fill.
/// * `state` — the reference-counting state the clone's uniqueness check reads the count under.
fn force_unique_or_assert<'c, 'm>(
    gc: &mut Generator<'c, 'm>,
    val: Object<'c>,
    replaced: Option<ReplacedPart<'c>>,
    force_unique: bool,
    state: RcState,
) -> Object<'c> {
    if val.ty.is_array() {
        if force_unique {
            return make_array_unique(gc, val, replaced, state);
        }
        assert_array_storage_unique(gc, &val);
        gc.build_trace_proven_unique(&val, replaced);
        return val;
    }
    if force_unique {
        return make_struct_union_unique(gc, val, replaced, state);
    }
    if !val.is_box(gc.type_env()) {
        // `act_x` punches and plugs with the check already dropped, so an unboxed struct reaches
        // here. Such a value carries no reference count, and is unique by being held in registers.
        assert!(
            val.ty.is_struct(gc.type_env()) || val.ty.is_union(gc.type_env()),
            "an unboxed value reaching here is a struct or a union, and `{}` is neither.",
            val.ty.to_string()
        );
        return val;
    }
    let obj_ptr = val.value(gc).into_pointer_value();
    gc.build_assert_unique(obj_ptr);
    gc.build_trace_proven_unique(&val, replaced);
    val
}

/// Where a write past the length goes: `dst` made uniquely owned so the write is not observed
/// elsewhere, the length it had, and a pointer to the first slot past that length. The caller
/// guarantees the slots it fills are within `dst`'s capacity, and grows the length itself once they
/// hold elements.
fn array_tail_destination<'c, 'm>(
    gc: &mut Generator<'c, 'm>,
    dst: Object<'c>,
    force_unique: bool,
    state: RcState,
) -> (Object<'c>, IntValue<'c>, PointerValue<'c>) {
    assert!(
        dst.ty.is_array(),
        "a write past the length goes into an array, and `{}` is not one.",
        dst.ty.to_string()
    );
    let elem_value_ty = dst.ty.field_types(gc.type_env())[0].get_embedded_type(gc);
    let dst = force_unique_or_assert(gc, dst, None, force_unique, state);
    let dst_len = dst.extract_field(gc, ARRAY_SIZE_IDX).into_int_value();
    let dst_buf = get_array_storage_buf(gc, &dst);
    let dst_write = build_gep_array_elem(gc, elem_value_ty, dst_buf, dst_len, "dst_write");
    (dst, dst_len, dst_write)
}

/// Check the proof that an array is uniquely owned, which is a proof about its storage: that is
/// where an array's reference count lives.
fn assert_array_storage_unique<'c, 'm>(gc: &mut Generator<'c, 'm>, array: &Object<'c>) {
    if !gc.config.develop_mode {
        return;
    }
    let storage = get_array_storage(gc, array);
    let storage_ptr = storage.value(gc).into_pointer_value();
    gc.build_assert_unique(storage_ptr);
}

/// The pointer that `BorrowPtrOp` and `MutatePtrOp` pass to their function operand: the first
/// element of an array's element buffer, or the payload of a boxed value.
fn get_lent_ptr<'c, 'm>(gc: &mut Generator<'c, 'm>, val: &Object<'c>) -> PointerValue<'c> {
    if val.ty.is_array() {
        return get_array_storage_buf(gc, val);
    }
    assert!(
        val.is_box(gc.type_env()),
        "a pointer is lent into an array or a boxed value, and `{}` is neither.",
        val.ty.to_string()
    );
    get_data_pointer_from_boxed_value(gc, val)
}

/// Evaluates to the pointer `get_lent_ptr` computes for a value: the first element of an array's
/// element buffer, or the payload of a boxed value.
///
/// The value is borrowed, so the pointer is valid only while the value is alive.
#[derive(Clone, Serialize, Deserialize)]
pub struct GetLentPtrOp {
    /// The value the pointer points into.
    x_name: FullName,
}

#[typetag::serde]
impl BuiltinOp for GetLentPtrOp {
    fn generate<'c, 'm>(&self, gc: &mut Generator<'c, 'm>, _ret_ty: &Arc<TypeNode>) -> Object<'c> {
        let x = gc.get_scoped_obj_noretain(&self.x_name);
        let ptr = get_lent_ptr(gc, &x);
        make_ptr_obj(gc, ptr, "lent_ptr")
    }

    fn name(&self) -> String {
        format!("lent_ptr({})", self.x_name.to_string())
    }

    fn free_vars_mut(&mut self) -> Vec<&mut FullName> {
        vec![&mut self.x_name]
    }

    fn borrows_operand(&self, i: usize, _arg_tys: &[Arc<TypeNode>], _type_env: &TypeEnv) -> bool {
        i == LENT_VALUE_ARG
    }

    fn result_locality(
        &self,
        result_ty: &Arc<TypeNode>,
        arg_tys: &[Arc<TypeNode>],
        type_env: &TypeEnv,
    ) -> ExtShape {
        ExtShape::fresh_holding(result_ty, arg_tys, type_env)
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

/// The definition of a function `x_ty -> Ptr` evaluated by `GetLentPtrOp`, whose type has
/// the predicates `preds`.
fn get_lent_ptr_function(x_ty: Arc<TypeNode>, preds: Vec<Predicate>) -> (Arc<ExprNode>, QualType) {
    const X_NAME: &str = "x";
    let qual_ty = QualType::new(preds, type_arrow(x_ty, make_ptr_ty()));
    let expr = expr_abs(
        vec![var_local(X_NAME)],
        expr_builtin(
            Box::new(GetLentPtrOp {
                x_name: FullName::local(X_NAME),
            }),
            make_ptr_ty(),
            None,
        ),
        None,
    );
    (expr, qual_ty)
}

/// `Std::Array::_get_ptr : Array a -> Ptr`
pub fn get_ptr_array() -> (Arc<ExprNode>, QualType) {
    get_lent_ptr_function(type_tyapp(make_array_ty(), type_tyvar_star("a")), vec![])
}

/// `Std::FFI::_get_boxed_ptr : [a : Boxed] a -> Ptr`
pub fn get_get_boxed_ptr() -> (Arc<ExprNode>, QualType) {
    let a_ty = type_tyvar_star("a");
    let preds = vec![Predicate::make(make_boxed_trait(), a_ty.clone())];
    get_lent_ptr_function(a_ty, preds)
}

/// Applies a function to a pointer into a value, and evaluates to what the function returns. The
/// pointer points to the first element of an array's element buffer, or to the payload of a boxed
/// value, and the function is given the tuple `(env, ptr)`.
///
/// The value is borrowed, so its reference count is left alone and the pointer is valid while the
/// function runs.
#[derive(Clone, Serialize, Deserialize)]
pub struct BorrowPtrOp {
    /// The value the pointer points into.
    x_name: FullName,
    /// The function applied to the pointer.
    f_name: FullName,
    /// The environment handed to the function beside the pointer.
    env_name: FullName,
}

#[typetag::serde]
impl BuiltinOp for BorrowPtrOp {
    fn env_operand(&self) -> Option<EnvOperand> {
        Some(SCOPE_OP_ENV_OPERAND)
    }

    fn generate<'c, 'm>(&self, gc: &mut Generator<'c, 'm>, _ret_ty: &Arc<TypeNode>) -> Object<'c> {
        let f = gc.get_scoped_obj(&self.f_name);
        let env = gc.get_scoped_obj(&self.env_name);
        let x = gc.get_scoped_obj_noretain(&self.x_name);
        let ptr = get_lent_ptr(gc, &x);
        let ptr = make_ptr_obj(gc, ptr, "lent_ptr");
        apply_with_env(gc, f, env, vec![ptr])
    }

    fn name(&self) -> String {
        format!(
            "borrow_ptr({}, {}, {})",
            self.f_name.to_string(),
            self.env_name.to_string(),
            self.x_name.to_string(),
        )
    }

    fn free_vars_mut(&mut self) -> Vec<&mut FullName> {
        vec![&mut self.x_name, &mut self.f_name, &mut self.env_name]
    }

    fn borrows_operand(&self, i: usize, _arg_tys: &[Arc<TypeNode>], _type_env: &TypeEnv) -> bool {
        i == LENT_VALUE_ARG
    }

    fn result_locality(
        &self,
        result_ty: &Arc<TypeNode>,
        _arg_tys: &[Arc<TypeNode>],
        type_env: &TypeEnv,
    ) -> ExtShape {
        // The result comes out of calling a function operand, whose body may return a global.
        ExtShape::always(result_ty, type_env)
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

/// The type variable `b` that the function operand of `BorrowPtrOp` or `MutatePtrOp` returns.
///
/// Panics if `x_ty`, the type of the value the pointer points into, mentions `b`.
fn lent_ptr_result_tyvar(x_ty: &Arc<TypeNode>) -> Arc<TypeNode> {
    const B_TYPE_NAME: &str = "b";
    assert!(
        !x_ty.free_vars().contains_key(B_TYPE_NAME),
        "the type `{}` of the lent value mentions `{}`, the function's result type.",
        x_ty.to_string(),
        B_TYPE_NAME
    );
    type_tyvar_star(B_TYPE_NAME)
}

/// The definition of a function `(Ptr -> b) -> x_ty -> b` evaluated by `BorrowPtrOp` with the empty
/// environment, whose type has the predicates `preds`. `x_ty` must not mention `b`.
fn borrow_ptr_function(x_ty: Arc<TypeNode>, preds: Vec<Predicate>) -> (Arc<ExprNode>, QualType) {
    const F_NAME: &str = "f";
    const X_NAME: &str = "x";
    let b_ty = lent_ptr_result_tyvar(&x_ty);
    let qual_ty = QualType::new(
        preds,
        type_arrow(
            type_arrow(make_ptr_ty(), b_ty.clone()),
            type_arrow(x_ty, b_ty.clone()),
        ),
    );
    let expr = expr_abs_many(
        vec![var_local(F_NAME), var_local(X_NAME)],
        with_empty_env(F_NAME, 1, |g_name, env_name| {
            expr_builtin(
                Box::new(BorrowPtrOp {
                    x_name: FullName::local(X_NAME),
                    f_name: g_name,
                    env_name,
                }),
                b_ty,
                None,
            )
        }),
    );
    (expr, qual_ty)
}

/// `Std::Array::borrow_elements : (Ptr -> b) -> Array a -> b`
pub fn array_borrow_elements() -> (Arc<ExprNode>, QualType) {
    borrow_ptr_function(type_tyapp(make_array_ty(), type_tyvar_star("a")), vec![])
}

/// `Std::FFI::borrow_boxed : [a : Boxed] (Ptr -> b) -> a -> b`
pub fn borrow_boxed_function() -> (Arc<ExprNode>, QualType) {
    let a_ty = type_tyvar_star("a");
    let preds = vec![Predicate::make(make_boxed_trait(), a_ty.clone())];
    borrow_ptr_function(a_ty, preds)
}

/// Makes a value unique, applies a function to a pointer into it and an `IOState`, and evaluates to
/// `(ios, (value, function result))` for the `(ios, function result)` the function returns. The
/// pointer points to the first element of an array's element buffer, or to the payload of a boxed
/// value, and the function is given the tuple `(env, ptr, ios)`.
#[derive(Clone, Serialize, Deserialize)]
pub struct MutatePtrOp {
    /// The value the pointer points into.
    x_name: FullName,
    /// The function applied to the pointer and the `IOState`.
    f_name: FullName,
    /// The environment handed to the function beside the pointer and the `IOState`.
    env_name: FullName,
    /// The `IOState` the function is applied to.
    ios_name: FullName,
    /// When true, clone the value first if it is shared, so the function writes into a uniquely
    /// owned one. Set false only where the value is statically known to be unique.
    pub(crate) force_unique: bool,
    /// The reference-counting state the object this op's declared uniqueness check tests is known
    /// to be in, which the check runs under; `Unknown` has it read the state.
    pub(crate) assumed_state: RcState,
}

#[typetag::serde]
impl BuiltinOp for MutatePtrOp {
    fn env_operand(&self) -> Option<EnvOperand> {
        Some(SCOPE_OP_ENV_OPERAND)
    }

    fn generate<'c, 'm>(&self, gc: &mut Generator<'c, 'm>, ret_ty: &Arc<TypeNode>) -> Object<'c> {
        let f = gc.get_scoped_obj(&self.f_name);
        let env = gc.get_scoped_obj(&self.env_name);
        let x = gc.get_scoped_obj(&self.x_name);
        let ios = gc.get_scoped_obj(&self.ios_name);

        // Clone the value first if it is shared, so the function writes into a uniquely owned one.
        let x = force_unique_or_assert(gc, x, None, self.force_unique, self.assumed_state);

        // Apply the function to the pointer, threading `ios`.
        let ptr = get_lent_ptr(gc, &x);
        let ptr = make_ptr_obj(gc, ptr, "lent_ptr");
        let ios_res = apply_with_env(gc, f, env, vec![ptr, ios]);
        let (ios, f_res) = split_ios_result(gc, &ios_res);

        // Construct the return value `(ios, (value, function result))`.
        let x_and_res = ObjectFieldType::make_struct(
            gc,
            make_tuple_ty(vec![x.ty.clone(), f_res.ty.clone()]),
            &[x, f_res],
            Some("x_and_res"),
        );
        ObjectFieldType::make_struct(gc, ret_ty.clone(), &[ios, x_and_res], None)
    }

    fn name(&self) -> String {
        format!(
            "mutate_ptr{}({}, {}, {}, {})",
            if self.force_unique { "" } else { "[unique]" },
            self.f_name.to_string(),
            self.env_name.to_string(),
            self.x_name.to_string(),
            self.ios_name.to_string(),
        )
    }

    fn free_vars_mut(&mut self) -> Vec<&mut FullName> {
        vec![
            &mut self.x_name,
            &mut self.f_name,
            &mut self.env_name,
            &mut self.ios_name,
        ]
    }

    fn unique_check_operand(
        &self,
        arg_tys: &[Arc<TypeNode>],
        type_env: &TypeEnv,
    ) -> Option<UniqueCheckOperand> {
        if !self.force_unique {
            return None;
        }
        unique_check_on_boxed_leaf(LENT_VALUE_ARG, vec![], arg_tys, type_env)
    }

    fn assuming(&self, state: RcState) -> Box<dyn BuiltinOp> {
        let mut c = self.clone();
        c.assumed_state = state;
        Box::new(c)
    }

    fn assumed_state(&self) -> RcState {
        self.assumed_state
    }

    fn assuming_unique(&self) -> Box<dyn BuiltinOp> {
        let mut c = self.clone();
        c.force_unique = false;
        Box::new(c)
    }

    fn result_prov(
        &self,
        result_ty: &Arc<TypeNode>,
        _arg_tys: &[Arc<TypeNode>],
        type_env: &TypeEnv,
    ) -> Provenance {
        // The value comes back uniquely owned, since this op clones it when shared and is given it
        // unique otherwise — the same reasoning as an array set, and what lets an operation on the
        // value that follows drop its check. The function's result comes out of an indirect call and
        // stays `Unknown`.
        Provenance::fresh_under(result_ty, type_env, &MUTATE_PTR_VALUE_PATH)
    }

    fn result_locality(
        &self,
        result_ty: &Arc<TypeNode>,
        arg_tys: &[Arc<TypeNode>],
        type_env: &TypeEnv,
    ) -> ExtShape {
        // The value comes back force-uniqued (or unique by the caller's promise, where the check is
        // dropped), so its root is local. What it reaches is another matter: the function may write a
        // reference to any object through the pointer it was given, so a payload that can hold one
        // loses the deep fact. A payload of scalars reaches nothing at all, which is the bottom. The
        // function's result comes out of an indirect call.
        let payload_holds_boxed = arg_tys[LENT_VALUE_ARG]
            .unpunched_field_types(type_env)
            .iter()
            .any(|(_, fty)| !boxed_leaf_paths(fty, type_env).is_empty());
        let value_leaf = if payload_holds_boxed {
            LeafCond::new(ExtCond::bottom(), ExtCond::Always)
        } else {
            LeafCond::bottom()
        };
        ExtShape::build_shape(result_ty, type_env, &|path| {
            if path.starts_with(&MUTATE_PTR_VALUE_PATH) {
                value_leaf.clone()
            } else {
                LeafCond::always()
            }
        })
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

/// The operand position of the value `BorrowPtrOp` and `MutatePtrOp` lend a pointer into.
const LENT_VALUE_ARG: usize = 0;
/// The path of the value in the result of `MutatePtrOp`, `(ios, (value, function result))`.
const MUTATE_PTR_VALUE_PATH: [usize; 2] = [1, 0];

/// The definition of a function
/// `(Ptr -> IOState -> (IOState, b)) -> x_ty -> IOState -> (IOState, (x_ty, b))` evaluated by
/// `MutatePtrOp` with the empty environment, whose type has the predicates `preds`. `x_ty`
/// must not mention `b`.
fn mutate_ptr_function(x_ty: Arc<TypeNode>, preds: Vec<Predicate>) -> (Arc<ExprNode>, QualType) {
    const F_NAME: &str = "f";
    const X_NAME: &str = "x";
    const IOS_NAME: &str = "ios";
    let b_ty = lent_ptr_result_tyvar(&x_ty);
    let xb_ty = make_tuple_ty(vec![x_ty.clone(), b_ty.clone()]);
    let qual_ty = QualType::new(
        preds,
        type_arrow(
            type_arrow(make_ptr_ty(), make_io_runner_ty(b_ty)),
            type_arrow(x_ty, make_io_runner_ty(xb_ty.clone())),
        ),
    );
    let ret_ty = make_tuple_ty(vec![make_iostate_ty(), xb_ty]);
    let expr = expr_abs_many(
        vec![var_local(F_NAME), var_local(X_NAME), var_local(IOS_NAME)],
        with_empty_env(F_NAME, 2, |g_name, env_name| {
            expr_builtin(
                Box::new(MutatePtrOp {
                    x_name: FullName::local(X_NAME),
                    f_name: g_name,
                    env_name,
                    ios_name: FullName::local(IOS_NAME),
                    force_unique: true,
                    assumed_state: RcState::Unknown,
                }),
                ret_ty,
                None,
            )
        }),
    );
    (expr, qual_ty)
}

/// `Std::Array::_mutate_elements_ios_internal
///   : (Ptr -> IOState -> (IOState, b)) -> Array a -> IOState -> (IOState, (Array a, b))`
pub fn array_mutate_elements_ios_internal() -> (Arc<ExprNode>, QualType) {
    mutate_ptr_function(type_tyapp(make_array_ty(), type_tyvar_star("a")), vec![])
}

/// `Std::FFI::_mutate_boxed_ios_internal
///   : [a : Boxed] (Ptr -> IOState -> (IOState, b)) -> a -> IOState -> (IOState, (a, b))`
pub fn get_mutate_boxed_ios_internal() -> (Arc<ExprNode>, QualType) {
    let a_ty = type_tyvar_star("a");
    let preds = vec![Predicate::make(make_boxed_trait(), a_ty.clone())];
    mutate_ptr_function(a_ty, preds)
}

/// The builtin operation of `Std::IO::IOState::_unsafe_create`.
#[derive(Clone, Serialize, Deserialize)]
pub struct IOStateUnsafeCreateOp {}

#[typetag::serde]
impl BuiltinOp for IOStateUnsafeCreateOp {
    fn generate<'c, 'm>(&self, gc: &mut Generator<'c, 'm>, _ret_ty: &Arc<TypeNode>) -> Object<'c> {
        create_obj(make_iostate_ty(), &vec![], None, gc, Some("iostate"))
    }

    fn name(&self) -> String {
        "iostate_create".to_string()
    }

    fn free_vars_mut(&mut self) -> Vec<&mut FullName> {
        vec![]
    }

    /// An `IOState` is an unboxed value with no field, so making one allocates nothing.
    fn is_free_to_duplicate(&self) -> bool {
        true
    }

    fn result_locality(
        &self,
        result_ty: &Arc<TypeNode>,
        arg_tys: &[Arc<TypeNode>],
        type_env: &TypeEnv,
    ) -> ExtShape {
        ExtShape::fresh_holding(result_ty, arg_tys, type_env)
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

// IOState::_unsafe_create : IOState
pub fn make_iostate_unsafe_create() -> (Arc<ExprNode>, QualType) {
    let ios_ty = make_iostate_ty();
    let qual_ty = QualType::from_type(ios_ty.clone());
    let expr = expr_builtin(Box::new(IOStateUnsafeCreateOp {}), ios_ty, None);
    (expr, qual_ty)
}

/// The builtin operation of `Std::FFI::Destructor::_make`.
#[derive(Clone, Serialize, Deserialize)]
pub struct DestructorMakeOp {
    value: FullName,
    dtor: FullName,
    ios: FullName,
}

#[typetag::serde]
impl BuiltinOp for DestructorMakeOp {
    fn generate<'c, 'm>(&self, gc: &mut Generator<'c, 'm>, ret_ty: &Arc<TypeNode>) -> Object<'c> {
        // Get arguments.
        let value = gc.get_scoped_obj(&self.value); // a
        let dtor = gc.get_scoped_obj(&self.dtor); // a -> IOState -> (IOState, a)
        let ios = gc.get_scoped_obj(&self.ios); // IOState

        let ret_tys = ret_ty.field_types(gc.type_env()); // (IOState, Destructor a)
        let dtor_type = ret_tys[1].clone(); // Destructor a

        // Create destructor object.
        let dtor_obj = create_obj(dtor_type.clone(), &vec![], None, gc, Some("dtor_obj"));
        let dtor_obj = ObjectFieldType::move_into_struct_field(
            gc,
            dtor_obj,
            DESTRUCTOR_OBJECT_VALUE_FIELD_IDX,
            &value,
        );
        let dtor_obj = ObjectFieldType::move_into_struct_field(
            gc,
            dtor_obj,
            DESTRUCTOR_OBJECT_DTOR_FIELD_IDX,
            &dtor,
        );

        // Create returned object.
        ObjectFieldType::make_struct(
            gc,
            ret_ty.clone(),
            &[ios, dtor_obj],
            Some("ret_obj@destructor_make"),
        )
    }

    fn name(&self) -> String {
        format!(
            "destructor_make({}, {}, {})",
            self.value.to_string(),
            self.dtor.to_string(),
            self.ios.to_string()
        )
    }

    fn free_vars_mut(&mut self) -> Vec<&mut FullName> {
        vec![&mut self.value, &mut self.dtor, &mut self.ios]
    }

    fn result_prov(
        &self,
        result_ty: &Arc<TypeNode>,
        _arg_tys: &[Arc<TypeNode>],
        type_env: &TypeEnv,
    ) -> Provenance {
        Provenance::uniform(result_ty, type_env, LeafOrigin::Fresh)
    }

    fn result_locality(
        &self,
        result_ty: &Arc<TypeNode>,
        arg_tys: &[Arc<TypeNode>],
        type_env: &TypeEnv,
    ) -> ExtShape {
        ExtShape::fresh_holding(result_ty, arg_tys, type_env)
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

// Std::FFI::Destructor::_make : a -> (a -> IOState -> (IOState, a)) -> IOState -> (IOState, Destructor a);
pub fn destructor_make() -> (Arc<ExprNode>, QualType) {
    const TYPE_NAME: &str = "a";

    const VAR_NAME: &str = "x";
    const DTOR_NAME: &str = "dtor";
    const IOS_NAME: &str = "ios";

    let a_ty = type_tyvar_star(TYPE_NAME);

    let qual_ty = QualType::from_type(type_arrow(
        type_tyvar_star(TYPE_NAME),
        type_arrow(
            type_arrow(a_ty.clone(), make_io_runner_ty(a_ty.clone())),
            make_io_runner_ty(make_destructor_ty(a_ty.clone())),
        ),
    ));

    let expr = expr_abs_many(
        vec![
            var_local(VAR_NAME),
            var_local(DTOR_NAME),
            var_local(IOS_NAME),
        ],
        expr_builtin(
            Box::new(DestructorMakeOp {
                value: FullName::local(VAR_NAME),
                dtor: FullName::local(DTOR_NAME),
                ios: FullName::local(IOS_NAME),
            }),
            make_tuple_ty(vec![make_iostate_ty(), make_destructor_ty(a_ty.clone())]),
            None,
        ),
    );

    (expr, qual_ty)
}

// Run either an IO or an IOState runner based on the type of the given value.
pub fn run_io_or_ios_runner<'b, 'm, 'c>(gc: &mut Generator<'c, 'm>, io: &Object<'c>) -> Object<'c> {
    if io.ty.expect_toplevel_tycon().is_io() {
        return run_io(gc, io);
    }
    // The other value run here is the runner an `IO` holds, which `run_ios_runner` applies to an
    // `IOState`.
    assert!(
        (io.ty.is_arrow() || io.ty.is_func()) && io.ty.get_lambda_srcs() == vec![make_iostate_ty()],
        "a value run here is an `IO` or the runner one holds, and `{}` is neither",
        io.ty.to_string()
    );
    run_ios_runner(gc, io)
}

/// Runs the action held by a value of type `IO a` and returns its result.
pub fn run_io<'b, 'm, 'c>(gc: &mut Generator<'c, 'm>, io: &Object<'c>) -> Object<'c> {
    let res_ty = io.ty.collect_type_arguments().into_iter().next().unwrap();
    let runner = io.extract_field(gc, 0);
    let runner_ty = type_arrow(
        make_iostate_ty(),
        make_tuple_ty(vec![make_iostate_ty(), res_ty.clone()]),
    );
    let runner_obj = Object::new(runner, runner_ty, gc);
    run_ios_runner(gc, &runner_obj)
}

/// Runs a value of type `IOState -> (IOState, a)` on a fresh `IOState`, and returns the `a`.
pub fn run_ios_runner<'b, 'm, 'c>(gc: &mut Generator<'c, 'm>, runner: &Object<'c>) -> Object<'c> {
    let ios = create_obj(make_iostate_ty(), &vec![], None, gc, Some("iostate"));
    let ios_res = gc.apply_lambda(runner.clone(), vec![ios], false).unwrap();
    split_ios_result(gc, &ios_res).1
}

/// The two fields of a value of type `(IOState, a)`.
fn split_ios_result<'c, 'm>(
    gc: &mut Generator<'c, 'm>,
    ios_res: &Object<'c>,
) -> (Object<'c>, Object<'c>) {
    let fields = ObjectFieldType::take_unboxed_struct_fields(gc, ios_res, &[0, 1]);
    (fields[0].clone(), fields[1].clone())
}

/// The builtin operation of `Std::mark_threaded`, which puts the reference counters of all values
/// reachable from the given value into multi-threaded mode and hands the value back.
#[derive(Clone, Serialize, Deserialize)]
pub struct MarkThreadedOp {
    /// The name the value to be marked is bound to in the scope of this body.
    var_name: FullName,
}

#[typetag::serde]
impl BuiltinOp for MarkThreadedOp {
    fn generate<'c, 'm>(&self, gc: &mut Generator<'c, 'm>, _ret_ty: &Arc<TypeNode>) -> Object<'c> {
        // `check_multi_threading_requirement` has already reported a program that reaches here
        // without multi-threading, where the source of the use is still known.
        assert!(gc.config.threaded);

        let obj = gc.get_scoped_obj(&self.var_name);
        gc.mark_threaded(obj.clone());
        obj
    }

    fn name(&self) -> String {
        format!("mark_threaded({})", self.var_name.to_string())
    }

    fn free_vars_mut(&mut self) -> Vec<&mut FullName> {
        vec![&mut self.var_name]
    }

    /// The value comes back unchanged.
    fn lambda_set_flow(&self, flow: &mut BuiltinFlow) {
        flow.same(&flow.operand(0), &flow.result());
    }

    fn result_prov(
        &self,
        result_ty: &Arc<TypeNode>,
        _arg_tys: &[Arc<TypeNode>],
        type_env: &TypeEnv,
    ) -> Provenance {
        // This op returns the object it was given, yet its result is `Unknown` and its argument is
        // consumed, and it must stay that way. Unique-check elimination drops a check on the strength
        // of a value being uniquely owned, which for a value another thread can reach is only sound
        // because a threaded value can never be held through a `Fresh` handle: of the ways to make a
        // value threaded, this op, `boxed_from_retained_ptr` and `unpack_from_thread` hand back an
        // `Unknown` one, and `pack_for_thread` hands back no handle at all, only a pointer.
        // Declaring the argument a passthrough would break that on both counts, since it also declares
        // the argument unconsumed: the caller would keep a `Fresh` handle to an object it has just
        // published to other threads, and a write through that handle would race.
        Provenance::uniform(result_ty, type_env, LeafOrigin::Unknown)
    }

    fn result_locality(
        &self,
        result_ty: &Arc<TypeNode>,
        _arg_tys: &[Arc<TypeNode>],
        type_env: &TypeEnv,
    ) -> ExtShape {
        // A door out of the local state: it marks the argument's whole graph threaded.
        ExtShape::always(result_ty, type_env)
    }

    fn published_operand(&self) -> Option<usize> {
        Some(0)
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

/// Expression and type of `Std::mark_threaded : a -> a`.
pub fn mark_threaded_function() -> (Arc<ExprNode>, QualType) {
    const TYPE_NAME: &str = "a";
    const VAR_NAME: &str = "x";
    let obj_type = type_tyvar_star(TYPE_NAME);
    let qual_ty = QualType::from_type(type_arrow(obj_type.clone(), obj_type.clone()));
    let expr = expr_abs(
        vec![var_local(VAR_NAME)],
        expr_builtin(
            Box::new(MarkThreadedOp {
                var_name: FullName::local(VAR_NAME),
            }),
            obj_type,
            None,
        ),
        None,
    );
    (expr, qual_ty)
}

// `infinity` built-in value
pub fn infinity_value(type_name: &str) -> (Arc<ExprNode>, QualType) {
    let ty = make_floating_ty(type_name).unwrap();
    let expr = expr_builtin(
        Box::new(FloatLitOp { val: f64::INFINITY }),
        ty.clone(),
        None,
    );
    let qual_ty = QualType::from_type(ty);
    (expr, qual_ty)
}

// `quiet_nan` built-in value
pub fn quiet_nan_value(type_name: &str) -> (Arc<ExprNode>, QualType) {
    let quiet_nan_bits = u64::MAX ^ (1 << 63);
    let nan_val: f64 = f64::from_bits(quiet_nan_bits);

    let ty = make_floating_ty(type_name).unwrap();
    let expr = expr_builtin(Box::new(FloatLitOp { val: nan_val }), ty.clone(), None);
    let qual_ty = QualType::from_type(ty);
    (expr, qual_ty)
}

const UNARY_OPERATOR_RHS_NAME: &str = "rhs";

pub fn unary_opeartor_instance(
    trait_id: TraitId,
    method_name: &Name,
    operand_ty: Arc<TypeNode>,
    result_ty: Arc<TypeNode>,
    op: Box<dyn BuiltinOp>,
) -> TraitImpl {
    TraitImpl {
        qual_pred: QualPred {
            pred_constraints: vec![],
            eq_constraints: vec![],
            kind_constraints: vec![],
            predicate: Predicate::make(trait_id, operand_ty),
        },
        members: make_map([(
            method_name.to_string(),
            expr_abs(
                vec![var_local(UNARY_OPERATOR_RHS_NAME)],
                expr_builtin(op, result_ty, None),
                None,
            ),
        )]),
        member_lhs_srcs: Map::default(),
        assoc_types: Map::default(),
        define_module: STD_NAME.to_string(),
        source: None,
        is_user_defined: false,
        member_sigs: Map::default(),
    }
}

const BINARY_OPERATOR_LHS_NAME: &str = "lhs";
const BINARY_OPERATOR_RHS_NAME: &str = "rhs";

pub fn binary_opeartor_instance(
    trait_id: TraitId,
    method_name: &Name,
    operand_ty: Arc<TypeNode>,
    result_ty: Arc<TypeNode>,
    op: Box<dyn BuiltinOp>,
) -> TraitImpl {
    TraitImpl {
        qual_pred: QualPred {
            pred_constraints: vec![],
            eq_constraints: vec![],
            kind_constraints: vec![],
            predicate: Predicate::make(trait_id, operand_ty),
        },
        members: make_map([(
            method_name.to_string(),
            expr_abs(
                vec![var_local(BINARY_OPERATOR_LHS_NAME)],
                expr_abs(
                    vec![var_local(BINARY_OPERATOR_RHS_NAME)],
                    expr_builtin(op, result_ty, None),
                    None,
                ),
                None,
            ),
        )]),
        member_lhs_srcs: Map::default(),
        assoc_types: Map::default(),
        define_module: STD_NAME.to_string(),
        source: None,
        is_user_defined: false,
        member_sigs: Map::default(),
    }
}

pub const EQ_TRAIT_NAME: &str = "Eq";
pub const EQ_TRAIT_EQ_NAME: &str = "eq";

pub fn eq_trait_id() -> TraitId {
    TraitId {
        name: FullName::from_strs(&[STD_NAME], EQ_TRAIT_NAME),
    }
}

/// Integer equality: the `Std::Eq` instance of the integer types.
#[derive(Clone, Serialize, Deserialize)]
pub struct IntEqOp {
    lhs_name: FullName,
    rhs_name: FullName,
}

#[typetag::serde]
impl BuiltinOp for IntEqOp {
    fn generate<'c, 'm>(&self, gc: &mut Generator<'c, 'm>, _ty: &Arc<TypeNode>) -> Object<'c> {
        let lhs_obj = gc.get_scoped_obj(&self.lhs_name);
        let rhs_obj = gc.get_scoped_obj(&self.rhs_name);
        let lhs_val = lhs_obj.extract_field(gc, 0).into_int_value();
        let rhs_val = rhs_obj.extract_field(gc, 0).into_int_value();
        let value = gc
            .builder()
            .build_int_compare(IntPredicate::EQ, lhs_val, rhs_val, EQ_TRAIT_EQ_NAME)
            .unwrap();
        let value = gc
            .builder()
            .build_int_z_extend(value, gc.context.i8_type(), "eq")
            .unwrap();
        let obj = create_obj(
            make_bool_ty(),
            &vec![],
            None,
            gc,
            Some(&format!("{} lhs rhs", EQ_TRAIT_EQ_NAME)),
        );
        obj.insert_field(gc, 0, value)
    }

    fn name(&self) -> String {
        format!(
            "int_eq({}, {})",
            self.lhs_name.to_string(),
            self.rhs_name.to_string()
        )
    }

    fn free_vars_mut(&mut self) -> Vec<&mut FullName> {
        vec![&mut self.lhs_name, &mut self.rhs_name]
    }

    fn result_locality(
        &self,
        result_ty: &Arc<TypeNode>,
        arg_tys: &[Arc<TypeNode>],
        type_env: &TypeEnv,
    ) -> ExtShape {
        ExtShape::fresh_holding(result_ty, arg_tys, type_env)
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

pub fn eq_trait_instance_int(ty: Arc<TypeNode>) -> TraitImpl {
    binary_opeartor_instance(
        eq_trait_id(),
        &EQ_TRAIT_EQ_NAME.to_string(),
        ty,
        make_bool_ty(),
        Box::new(IntEqOp {
            lhs_name: FullName::local(BINARY_OPERATOR_LHS_NAME),
            rhs_name: FullName::local(BINARY_OPERATOR_RHS_NAME),
        }),
    )
}

/// Compares two `Ptr` values for equality of the addresses they hold, and returns a `Bool`.
#[derive(Clone, Serialize, Deserialize)]
pub struct PtrEqOp {
    /// The local binding holding the left operand.
    lhs_name: FullName,
    /// The local binding holding the right operand.
    rhs_name: FullName,
}

#[typetag::serde]
impl BuiltinOp for PtrEqOp {
    fn generate<'c, 'm>(&self, gc: &mut Generator<'c, 'm>, _ty: &Arc<TypeNode>) -> Object<'c> {
        let lhs_obj = gc.get_scoped_obj(&self.lhs_name);
        let rhs_obj = gc.get_scoped_obj(&self.rhs_name);
        let lhs_val = lhs_obj.extract_field(gc, 0).into_pointer_value();
        let rhs_val = rhs_obj.extract_field(gc, 0).into_pointer_value();
        let value = gc
            .builder()
            .build_int_compare(IntPredicate::EQ, lhs_val, rhs_val, EQ_TRAIT_EQ_NAME)
            .unwrap();
        let value = gc
            .builder()
            .build_int_z_extend(value, gc.context.i8_type(), "eq_of_ptr")
            .unwrap();
        let obj = create_obj(
            make_bool_ty(),
            &vec![],
            None,
            gc,
            Some(&format!("{} lhs rhs", EQ_TRAIT_EQ_NAME)),
        );
        obj.insert_field(gc, 0, value)
    }

    fn name(&self) -> String {
        format!(
            "ptr_eq({}, {})",
            self.lhs_name.to_string(),
            self.rhs_name.to_string()
        )
    }

    fn free_vars_mut(&mut self) -> Vec<&mut FullName> {
        vec![&mut self.lhs_name, &mut self.rhs_name]
    }

    fn result_locality(
        &self,
        result_ty: &Arc<TypeNode>,
        arg_tys: &[Arc<TypeNode>],
        type_env: &TypeEnv,
    ) -> ExtShape {
        ExtShape::fresh_holding(result_ty, arg_tys, type_env)
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

pub fn eq_trait_instance_ptr(ty: Arc<TypeNode>) -> TraitImpl {
    binary_opeartor_instance(
        eq_trait_id(),
        &EQ_TRAIT_EQ_NAME.to_string(),
        ty,
        make_bool_ty(),
        Box::new(PtrEqOp {
            lhs_name: FullName::local(BINARY_OPERATOR_LHS_NAME),
            rhs_name: FullName::local(BINARY_OPERATOR_RHS_NAME),
        }),
    )
}

/// Floating-point equality: the `Std::Eq` instance of the floating-point types.
#[derive(Clone, Serialize, Deserialize)]
pub struct FloatEqOp {
    lhs_name: FullName,
    rhs_name: FullName,
}

#[typetag::serde]
impl BuiltinOp for FloatEqOp {
    fn generate<'c, 'm>(&self, gc: &mut Generator<'c, 'm>, _ty: &Arc<TypeNode>) -> Object<'c> {
        let lhs_obj = gc.get_scoped_obj(&self.lhs_name);
        let rhs_obj = gc.get_scoped_obj(&self.rhs_name);
        let lhs_val = lhs_obj.extract_field(gc, 0).into_float_value();
        let rhs_val = rhs_obj.extract_field(gc, 0).into_float_value();
        let value = gc
            .builder()
            .build_float_compare(FloatPredicate::OEQ, lhs_val, rhs_val, EQ_TRAIT_EQ_NAME)
            .unwrap();
        let value = gc
            .builder()
            .build_int_z_extend(value, gc.context.i8_type(), "eq_of_float")
            .unwrap();
        let obj = create_obj(
            make_bool_ty(),
            &vec![],
            None,
            gc,
            Some(&format!("{} lhs rhs", EQ_TRAIT_EQ_NAME)),
        );
        obj.insert_field(gc, 0, value)
    }

    fn name(&self) -> String {
        format!(
            "float_eq({}, {})",
            self.lhs_name.to_string(),
            self.rhs_name.to_string()
        )
    }

    fn free_vars_mut(&mut self) -> Vec<&mut FullName> {
        vec![&mut self.lhs_name, &mut self.rhs_name]
    }

    fn result_locality(
        &self,
        result_ty: &Arc<TypeNode>,
        arg_tys: &[Arc<TypeNode>],
        type_env: &TypeEnv,
    ) -> ExtShape {
        ExtShape::fresh_holding(result_ty, arg_tys, type_env)
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

pub fn eq_trait_instance_float(ty: Arc<TypeNode>) -> TraitImpl {
    binary_opeartor_instance(
        eq_trait_id(),
        &EQ_TRAIT_EQ_NAME.to_string(),
        ty,
        make_bool_ty(),
        Box::new(FloatEqOp {
            lhs_name: FullName::local(BINARY_OPERATOR_LHS_NAME),
            rhs_name: FullName::local(BINARY_OPERATOR_RHS_NAME),
        }),
    )
}

pub const LESS_THAN_TRAIT_NAME: &str = "LessThan";
pub const LESS_THAN_TRAIT_LT_NAME: &str = "less_than";

pub fn less_than_trait_id() -> TraitId {
    TraitId {
        name: FullName::from_strs(&[STD_NAME], LESS_THAN_TRAIT_NAME),
    }
}

/// Integer comparison: the `Std::LessThan` instance of the integer types.
#[derive(Clone, Serialize, Deserialize)]
pub struct IntLessThanOp {
    lhs_name: FullName,
    rhs_name: FullName,
}

impl IntLessThanOp {
    /// Whether the integer bound to `lhs_name` is less than the one bound to `rhs_name`.
    pub fn new(lhs_name: FullName, rhs_name: FullName) -> IntLessThanOp {
        IntLessThanOp { lhs_name, rhs_name }
    }
}

#[typetag::serde]
impl BuiltinOp for IntLessThanOp {
    fn generate<'c, 'm>(&self, gc: &mut Generator<'c, 'm>, _ty: &Arc<TypeNode>) -> Object<'c> {
        let lhs_obj = gc.get_scoped_obj(&self.lhs_name);
        let rhs_obj = gc.get_scoped_obj(&self.rhs_name);
        let lhs_val = lhs_obj.extract_field(gc, 0).into_int_value();
        let rhs_val: IntValue = rhs_obj.extract_field(gc, 0).into_int_value();

        let is_signed = lhs_obj.ty.is_signed_integer();

        let value = gc
            .builder()
            .build_int_compare(
                if is_signed {
                    IntPredicate::SLT
                } else {
                    IntPredicate::ULT
                },
                lhs_val,
                rhs_val,
                LESS_THAN_TRAIT_LT_NAME,
            )
            .unwrap();
        let value = gc
            .builder()
            .build_int_z_extend(value, gc.context.i8_type(), LESS_THAN_TRAIT_LT_NAME)
            .unwrap();
        let obj = create_obj(
            make_bool_ty(),
            &vec![],
            None,
            gc,
            Some(&format!("{} lhs rhs", LESS_THAN_TRAIT_LT_NAME)),
        );
        obj.insert_field(gc, 0, value)
    }

    fn name(&self) -> String {
        format!(
            "int_lt({}, {})",
            self.lhs_name.to_string(),
            self.rhs_name.to_string()
        )
    }

    fn free_vars_mut(&mut self) -> Vec<&mut FullName> {
        vec![&mut self.lhs_name, &mut self.rhs_name]
    }

    fn result_locality(
        &self,
        result_ty: &Arc<TypeNode>,
        arg_tys: &[Arc<TypeNode>],
        type_env: &TypeEnv,
    ) -> ExtShape {
        ExtShape::fresh_holding(result_ty, arg_tys, type_env)
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

pub fn less_than_trait_instance_int(ty: Arc<TypeNode>) -> TraitImpl {
    binary_opeartor_instance(
        less_than_trait_id(),
        &LESS_THAN_TRAIT_LT_NAME.to_string(),
        ty,
        make_bool_ty(),
        Box::new(IntLessThanOp::new(
            FullName::local(BINARY_OPERATOR_LHS_NAME),
            FullName::local(BINARY_OPERATOR_RHS_NAME),
        )),
    )
}

/// Floating-point comparison: the `Std::LessThan` instance of the floating-point types.
#[derive(Clone, Serialize, Deserialize)]
pub struct FloatLessThanOp {
    lhs_name: FullName,
    rhs_name: FullName,
}

#[typetag::serde]
impl BuiltinOp for FloatLessThanOp {
    fn generate<'c, 'm>(&self, gc: &mut Generator<'c, 'm>, _ty: &Arc<TypeNode>) -> Object<'c> {
        let lhs = gc.get_scoped_obj(&self.lhs_name);
        let rhs = gc.get_scoped_obj(&self.rhs_name);
        let lhs_val = lhs.extract_field(gc, 0).into_float_value();
        let rhs_val = rhs.extract_field(gc, 0).into_float_value();
        let value = gc
            .builder()
            .build_float_compare(
                FloatPredicate::OLT,
                lhs_val,
                rhs_val,
                LESS_THAN_TRAIT_LT_NAME,
            )
            .unwrap();
        let value = gc
            .builder()
            .build_int_z_extend(value, gc.context.i8_type(), LESS_THAN_TRAIT_LT_NAME)
            .unwrap();
        let obj = create_obj(
            make_bool_ty(),
            &vec![],
            None,
            gc,
            Some(&format!("{} lhs rhs", LESS_THAN_TRAIT_LT_NAME)),
        );
        obj.insert_field(gc, 0, value)
    }

    fn name(&self) -> String {
        format!(
            "float_lt({}, {})",
            self.lhs_name.to_string(),
            self.rhs_name.to_string()
        )
    }

    fn free_vars_mut(&mut self) -> Vec<&mut FullName> {
        vec![&mut self.lhs_name, &mut self.rhs_name]
    }

    fn result_locality(
        &self,
        result_ty: &Arc<TypeNode>,
        arg_tys: &[Arc<TypeNode>],
        type_env: &TypeEnv,
    ) -> ExtShape {
        ExtShape::fresh_holding(result_ty, arg_tys, type_env)
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

pub fn less_than_trait_instance_float(ty: Arc<TypeNode>) -> TraitImpl {
    binary_opeartor_instance(
        less_than_trait_id(),
        &LESS_THAN_TRAIT_LT_NAME.to_string(),
        ty,
        make_bool_ty(),
        Box::new(FloatLessThanOp {
            lhs_name: FullName::local(BINARY_OPERATOR_LHS_NAME),
            rhs_name: FullName::local(BINARY_OPERATOR_RHS_NAME),
        }),
    )
}

pub const LESS_THAN_OR_EQUAL_TO_TRAIT_NAME: &str = "LessThanOrEq";
pub const LESS_THAN_OR_EQUAL_TO_TRAIT_OP_NAME: &str = "less_than_or_eq";

pub fn less_than_or_equal_to_trait_id() -> TraitId {
    TraitId {
        name: FullName::from_strs(&[STD_NAME], LESS_THAN_OR_EQUAL_TO_TRAIT_NAME),
    }
}

/// Integer comparison: the `Std::LessThanOrEq` instance of the integer types.
#[derive(Clone, Serialize, Deserialize)]
pub struct IntLessThanOrEqOp {
    lhs_name: FullName,
    rhs_name: FullName,
}

impl IntLessThanOrEqOp {
    /// Whether the integer bound to `lhs_name` is at most the one bound to `rhs_name`.
    pub fn new(lhs_name: FullName, rhs_name: FullName) -> IntLessThanOrEqOp {
        IntLessThanOrEqOp { lhs_name, rhs_name }
    }
}

#[typetag::serde]
impl BuiltinOp for IntLessThanOrEqOp {
    fn generate<'c, 'm>(&self, gc: &mut Generator<'c, 'm>, _ty: &Arc<TypeNode>) -> Object<'c> {
        let lhs = gc.get_scoped_obj(&self.lhs_name);
        let rhs = gc.get_scoped_obj(&self.rhs_name);
        let is_signed = lhs.ty.is_signed_integer();
        let lhs_val = lhs.extract_field(gc, 0).into_int_value();
        let rhs_val = rhs.extract_field(gc, 0).into_int_value();
        let value = gc
            .builder()
            .build_int_compare(
                if is_signed {
                    IntPredicate::SLE
                } else {
                    IntPredicate::ULE
                },
                lhs_val,
                rhs_val,
                LESS_THAN_OR_EQUAL_TO_TRAIT_OP_NAME,
            )
            .unwrap();
        let value = gc
            .builder()
            .build_int_z_extend(
                value,
                gc.context.i8_type(),
                LESS_THAN_OR_EQUAL_TO_TRAIT_OP_NAME,
            )
            .unwrap();
        let obj = create_obj(
            make_bool_ty(),
            &vec![],
            None,
            gc,
            Some(&format!("{} lhs rhs", LESS_THAN_OR_EQUAL_TO_TRAIT_OP_NAME)),
        );
        obj.insert_field(gc, 0, value)
    }

    fn name(&self) -> String {
        format!(
            "int_leq({}, {})",
            self.lhs_name.to_string(),
            self.rhs_name.to_string()
        )
    }

    fn free_vars_mut(&mut self) -> Vec<&mut FullName> {
        vec![&mut self.lhs_name, &mut self.rhs_name]
    }

    fn result_locality(
        &self,
        result_ty: &Arc<TypeNode>,
        arg_tys: &[Arc<TypeNode>],
        type_env: &TypeEnv,
    ) -> ExtShape {
        ExtShape::fresh_holding(result_ty, arg_tys, type_env)
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

pub fn less_than_or_equal_to_trait_instance_int(ty: Arc<TypeNode>) -> TraitImpl {
    binary_opeartor_instance(
        less_than_or_equal_to_trait_id(),
        &LESS_THAN_OR_EQUAL_TO_TRAIT_OP_NAME.to_string(),
        ty,
        make_bool_ty(),
        Box::new(IntLessThanOrEqOp::new(
            FullName::local(BINARY_OPERATOR_LHS_NAME),
            FullName::local(BINARY_OPERATOR_RHS_NAME),
        )),
    )
}

/// Floating-point comparison: the `Std::LessThanOrEq` instance of the floating-point types.
#[derive(Clone, Serialize, Deserialize)]
pub struct FloatLessThanOrEqOp {
    lhs_name: FullName,
    rhs_name: FullName,
}

#[typetag::serde]
impl BuiltinOp for FloatLessThanOrEqOp {
    fn generate<'c, 'm>(&self, gc: &mut Generator<'c, 'm>, _ty: &Arc<TypeNode>) -> Object<'c> {
        let lhs = gc.get_scoped_obj(&self.lhs_name);
        let rhs = gc.get_scoped_obj(&self.rhs_name);
        let lhs_val = lhs.extract_field(gc, 0).into_float_value();
        let rhs_val = rhs.extract_field(gc, 0).into_float_value();
        let value = gc
            .builder()
            .build_float_compare(
                FloatPredicate::OLE,
                lhs_val,
                rhs_val,
                LESS_THAN_OR_EQUAL_TO_TRAIT_OP_NAME,
            )
            .unwrap();
        let value = gc
            .builder()
            .build_int_z_extend(
                value,
                gc.context.i8_type(),
                LESS_THAN_OR_EQUAL_TO_TRAIT_OP_NAME,
            )
            .unwrap();
        let obj = create_obj(
            make_bool_ty(),
            &vec![],
            None,
            gc,
            Some(&format!("{} lhs rhs", LESS_THAN_OR_EQUAL_TO_TRAIT_OP_NAME)),
        );
        obj.insert_field(gc, 0, value)
    }

    fn name(&self) -> String {
        format!(
            "float_leq({}, {})",
            self.lhs_name.to_string(),
            self.rhs_name.to_string()
        )
    }

    fn free_vars_mut(&mut self) -> Vec<&mut FullName> {
        vec![&mut self.lhs_name, &mut self.rhs_name]
    }

    fn result_locality(
        &self,
        result_ty: &Arc<TypeNode>,
        arg_tys: &[Arc<TypeNode>],
        type_env: &TypeEnv,
    ) -> ExtShape {
        ExtShape::fresh_holding(result_ty, arg_tys, type_env)
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

pub fn less_than_or_equal_to_trait_instance_float(ty: Arc<TypeNode>) -> TraitImpl {
    binary_opeartor_instance(
        less_than_or_equal_to_trait_id(),
        &LESS_THAN_OR_EQUAL_TO_TRAIT_OP_NAME.to_string(),
        ty,
        make_bool_ty(),
        Box::new(FloatLessThanOrEqOp {
            lhs_name: FullName::local(BINARY_OPERATOR_LHS_NAME),
            rhs_name: FullName::local(BINARY_OPERATOR_RHS_NAME),
        }),
    )
}

pub const ADD_TRAIT_NAME: &str = "Add";
pub const ADD_TRAIT_ADD_NAME: &str = "add";

pub fn add_trait_id() -> TraitId {
    TraitId {
        name: FullName::from_strs(&[STD_NAME], ADD_TRAIT_NAME),
    }
}

/// The LLVM intrinsic performing an addition and reporting whether the result left the range of
/// the signed integer type, as `{ iN, i1 }`.
const SIGNED_ADD_WITH_OVERFLOW: &str = "llvm.sadd.with.overflow";
/// The LLVM intrinsic performing a subtraction and reporting whether the result left the range of
/// the signed integer type, as `{ iN, i1 }`.
const SIGNED_SUB_WITH_OVERFLOW: &str = "llvm.ssub.with.overflow";
/// The LLVM intrinsic performing a multiplication and reporting whether the result left the range
/// of the signed integer type, as `{ iN, i1 }`.
const SIGNED_MUL_WITH_OVERFLOW: &str = "llvm.smul.with.overflow";

/// An arithmetic operation the code generator emits for an integer type.
///
/// `Negate` negates its right operand; its left operand is the zero that operand is subtracted
/// from, since a negation is emitted as a subtraction from zero.
#[derive(Clone, Copy)]
enum IntegerArithmetic {
    /// `Add::add`, the infix `+`.
    Add,
    /// `Sub::sub`, the infix `-`.
    Subtract,
    /// `Mul::mul`, the infix `*`.
    Multiply,
    /// `Neg::neg`, the prefix `-`.
    Negate,
    /// `Div::div`, the infix `/`, whose quotient truncates toward zero.
    Divide,
    /// `Rem::rem`, the infix `%`, whose result carries the sign of the dividend.
    Remainder,
}

impl IntegerArithmetic {
    /// The word a report calls this operation by.
    fn reported_as(self) -> &'static str {
        match self {
            Self::Add => "addition",
            Self::Subtract => "subtraction",
            Self::Multiply => "multiplication",
            Self::Negate => "negation",
            Self::Divide => "division",
            Self::Remainder => "remainder",
        }
    }

    /// Whether this operation divides. LLVM offers no intrinsic reporting the overflow of `Divide`
    /// and `Remainder`, so those two are checked by comparing their operands.
    fn is_division(self) -> bool {
        matches!(self, Self::Divide | Self::Remainder)
    }

    /// The LLVM intrinsic that performs this operation and reports whether the result left the
    /// range of the signed integer type.
    ///
    /// A division carries no such intrinsic: `build_division_overflow_check` compares its operands
    /// against the one pair that overflows instead.
    fn reporting_intrinsic(self) -> &'static str {
        match self {
            Self::Add => SIGNED_ADD_WITH_OVERFLOW,
            Self::Subtract | Self::Negate => SIGNED_SUB_WITH_OVERFLOW,
            Self::Multiply => SIGNED_MUL_WITH_OVERFLOW,
            Self::Divide | Self::Remainder => unreachable!(
                "`{}` is checked by comparing its operands, not by an intrinsic",
                self.reported_as()
            ),
        }
    }
}

/// Emit `operation` on `lhs` and `rhs` at the integer type `ty`: the instruction that performs it,
/// or, where `--check-integer-operations` asks for a signed result to be checked, the intrinsic that
/// ends the program when the result leaves the range of the type.
///
/// # Arguments
/// * `name` - the name the result carries in the generated code.
fn build_integer_arithmetic<'c, 'm>(
    gc: &mut Generator<'c, 'm>,
    operation: IntegerArithmetic,
    lhs: IntValue<'c>,
    rhs: IntValue<'c>,
    ty: &Arc<TypeNode>,
    name: &str,
) -> IntValue<'c> {
    if matches!(operation, IntegerArithmetic::Negate) {
        // The constant zero of an integer type is its null value, at every width.
        assert!(
            lhs.is_const() && lhs.is_null(),
            "a negation subtracts its operand from zero, and `{:?}` is not zero",
            lhs
        );
    }
    // Only a signed type has a range an operation can leave: an unsigned one is taken modulo two
    // to its width, so every result is a value of the type.
    let is_signed = ty.expect_toplevel_tycon().is_signed_integer();
    if is_signed && gc.config.checks_integer_operations() {
        if operation.is_division() {
            // A division carries no intrinsic reporting the overflow, so the check stands in front
            // of the instruction rather than replacing it.
            build_division_overflow_check(gc, operation, lhs, rhs, ty);
        } else {
            return build_checked_signed_arithmetic(gc, operation, lhs, rhs, ty, name);
        }
    }
    // Addition, subtraction, multiplication and negation are one instruction for both signednesses,
    // since a value of either is held in two's complement. A division is not.
    let builder = gc.builder();
    match operation {
        IntegerArithmetic::Add => builder.build_int_add(lhs, rhs, name),
        IntegerArithmetic::Subtract => builder.build_int_sub(lhs, rhs, name),
        IntegerArithmetic::Multiply => builder.build_int_mul(lhs, rhs, name),
        IntegerArithmetic::Negate => builder.build_int_neg(rhs, name),
        IntegerArithmetic::Divide if is_signed => builder.build_int_signed_div(lhs, rhs, name),
        IntegerArithmetic::Divide => builder.build_int_unsigned_div(lhs, rhs, name),
        IntegerArithmetic::Remainder if is_signed => builder.build_int_signed_rem(lhs, rhs, name),
        IntegerArithmetic::Remainder => builder.build_int_unsigned_rem(lhs, rhs, name),
    }
    .unwrap()
}

/// Emit `operation` on `lhs` and `rhs`, ending the program where the mathematical result leaves the
/// range of the signed integer type `ty`.
///
/// # Arguments
/// * `name` - the name the result carries in the generated code.
///
/// # Examples
/// `build_checked_signed_arithmetic(gc, IntegerArithmetic::Add, x, y, i64_ty, "add")` emits the sum
/// of `x` and `y`, and a call ending the program with `I64 addition, with <x> and <y>` where the
/// sum leaves `I64`.
fn build_checked_signed_arithmetic<'c, 'm>(
    gc: &mut Generator<'c, 'm>,
    operation: IntegerArithmetic,
    lhs: IntValue<'c>,
    rhs: IntValue<'c>,
    ty: &Arc<TypeNode>,
    name: &str,
) -> IntValue<'c> {
    let intrinsic_fn =
        gc.intrinsic_function(operation.reporting_intrinsic(), &[lhs.get_type().into()]);
    let result_and_overflow = gc
        .builder()
        .build_call(intrinsic_fn, &[lhs.into(), rhs.into()], name)
        .unwrap()
        .try_as_basic_value()
        .unwrap_basic()
        .into_struct_value();
    let overflowed = gc
        .builder()
        .build_extract_value(result_and_overflow, 1, "signed_overflowed")
        .unwrap()
        .into_int_value();
    build_report_signed_overflow(gc, overflowed, operation, lhs, rhs, ty);
    gc.builder()
        .build_extract_value(result_and_overflow, 0, name)
        .unwrap()
        .into_int_value()
}

/// Emit the check that ends the program when `operation` divides the least value of the signed
/// integer type `ty` by -1. That is the one pair a division and a remainder are undefined at: the
/// quotient is one past the greatest value of the type.
///
/// `build_integer_arithmetic` reaches this only when the program asks for its integer operations to
/// be checked, so the check is emitted unconditionally here.
fn build_division_overflow_check<'c, 'm>(
    gc: &mut Generator<'c, 'm>,
    operation: IntegerArithmetic,
    lhs: IntValue<'c>,
    rhs: IntValue<'c>,
    ty: &Arc<TypeNode>,
) {
    let int_ty = lhs.get_type();
    let least = const_int_u128(int_ty, 1u128 << (int_ty.get_bit_width() - 1));
    let is_least = gc
        .builder()
        .build_int_compare(IntPredicate::EQ, lhs, least, "is_least_of_type")
        .unwrap();
    let is_minus_one = gc
        .builder()
        .build_int_compare(
            IntPredicate::EQ,
            rhs,
            int_ty.const_all_ones(),
            "is_minus_one",
        )
        .unwrap();
    let overflowed = gc
        .builder()
        .build_and(is_least, is_minus_one, "signed_division_overflowed")
        .unwrap();
    build_report_signed_overflow(gc, overflowed, operation, lhs, rhs, ty);
}

/// Emit the call that ends the program when `faulted` holds, reporting `operation` on the integer
/// type `ty` together with the `operands` it was performed on.
///
/// The report names the operation as `<type> <operation>`, and carries each operand widened to the
/// 128 bits the runtime takes, split into its low and its high 64 bits. The widening and the report
/// both read an operand under the sign of `ty`, so a negative operand of a signed type reads as that
/// negative number rather than as the bit pattern the check saw, and an operand of an unsigned type
/// as the magnitude its bits hold.
///
/// # Arguments
/// * `runtime_fn` — the runtime function that writes the report and ends the program. It takes the
///   operation's name, whether the operands are read as signed, and then the low and the high 64
///   bits of each operand.
/// * `bb_name` — what the pair of basic blocks the check branches between is called in the emitted
///   code.
///
/// # Examples
/// A sum of `I64::maximum` and 1 reaching this ends the program with `I64 addition, with
/// 9223372036854775807 and 1`.
fn build_abort_on_integer_operation<'c, 'm>(
    gc: &mut Generator<'c, 'm>,
    faulted: IntValue<'c>,
    ty: &Arc<TypeNode>,
    operation: &str,
    runtime_fn: &str,
    operands: &[IntValue<'c>],
    bb_name: &str,
) {
    let reported_operation = format!("{} {}", ty.expect_toplevel_tycon().name.name, operation);
    let reported_operation_ptr = gc.add_global_string(&reported_operation).as_pointer_value();
    let i64_ty = gc.context.i64_type();
    let i128_ty = gc.context.i128_type();
    let is_signed = ty.is_signed_integer();
    // The report reads every operand back under the sign of `ty`, so it is told that sign: an
    // operand of an unsigned type fills all its bits, and reading it as signed would report a
    // number its own type cannot hold.
    let operands_are_signed = gc.context.i32_type().const_int(is_signed as u64, false);
    let mut args: Vec<BasicMetadataValueEnum<'c>> =
        vec![reported_operation_ptr.into(), operands_are_signed.into()];
    for operand in operands {
        assert!(
            operand.get_type().get_bit_width() <= 128,
            "the report takes operands of 128 bits, and this one is {} bits wide",
            operand.get_type().get_bit_width()
        );
        let widened = if is_signed {
            gc.builder()
                .build_int_s_extend_or_bit_cast(*operand, i128_ty, "reported_operand")
        } else {
            gc.builder()
                .build_int_z_extend_or_bit_cast(*operand, i128_ty, "reported_operand")
        }
        .unwrap();
        let low = gc
            .builder()
            .build_int_truncate(widened, i64_ty, "reported_operand_low")
            .unwrap();
        let high = gc
            .builder()
            .build_right_shift(
                widened,
                i128_ty.const_int(64, false),
                false,
                "reported_operand_high",
            )
            .unwrap();
        let high = gc
            .builder()
            .build_int_truncate(high, i64_ty, "reported_operand_high")
            .unwrap();
        args.push(low.into());
        args.push(high.into());
    }
    build_abort_if(gc, faulted, runtime_fn, &args, bb_name);
}

/// Emit the call that reports an arithmetic operation on the signed integer type `ty` whose result
/// left the range of that type and ends the program, taken where `overflowed` holds.
///
/// The report names both operands, so a reader of it sees the pair the operation was performed on.
fn build_report_signed_overflow<'c, 'm>(
    gc: &mut Generator<'c, 'm>,
    overflowed: IntValue<'c>,
    operation: IntegerArithmetic,
    lhs: IntValue<'c>,
    rhs: IntValue<'c>,
    ty: &Arc<TypeNode>,
) {
    build_abort_on_integer_operation(
        gc,
        overflowed,
        ty,
        operation.reported_as(),
        RUNTIME_SIGNED_OVERFLOW,
        &[lhs, rhs],
        "signed_overflow",
    );
}

/// Integer addition: the `Std::Add` instance of the integer types.
#[derive(Clone, Serialize, Deserialize)]
pub struct IntAddOp {
    lhs_name: FullName,
    rhs_name: FullName,
}

#[typetag::serde]
impl BuiltinOp for IntAddOp {
    fn generate<'c, 'm>(&self, gc: &mut Generator<'c, 'm>, _ty: &Arc<TypeNode>) -> Object<'c> {
        let lhs = gc.get_scoped_obj(&self.lhs_name);
        let rhs = gc.get_scoped_obj(&self.rhs_name);
        let lhs_val = lhs.extract_field(gc, 0).into_int_value();
        let rhs_val = rhs.extract_field(gc, 0).into_int_value();
        let value = build_integer_arithmetic(
            gc,
            IntegerArithmetic::Add,
            lhs_val,
            rhs_val,
            &lhs.ty,
            ADD_TRAIT_ADD_NAME,
        );
        let obj = create_obj(
            lhs.ty.clone(),
            &vec![],
            None,
            gc,
            Some(&format!("{} lhs rhs", ADD_TRAIT_ADD_NAME)),
        );
        obj.insert_field(gc, 0, value)
    }

    fn name(&self) -> String {
        format!(
            "int_add({}, {})",
            self.lhs_name.to_string(),
            self.rhs_name.to_string()
        )
    }

    fn free_vars_mut(&mut self) -> Vec<&mut FullName> {
        vec![&mut self.lhs_name, &mut self.rhs_name]
    }

    fn result_locality(
        &self,
        result_ty: &Arc<TypeNode>,
        arg_tys: &[Arc<TypeNode>],
        type_env: &TypeEnv,
    ) -> ExtShape {
        ExtShape::fresh_holding(result_ty, arg_tys, type_env)
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

pub fn add_trait_instance_int(ty: Arc<TypeNode>) -> TraitImpl {
    binary_opeartor_instance(
        add_trait_id(),
        &ADD_TRAIT_ADD_NAME.to_string(),
        ty.clone(),
        ty,
        Box::new(IntAddOp {
            lhs_name: FullName::local(BINARY_OPERATOR_LHS_NAME),
            rhs_name: FullName::local(BINARY_OPERATOR_RHS_NAME),
        }),
    )
}

/// Floating-point addition: the `Std::Add` instance of the floating-point types.
#[derive(Clone, Serialize, Deserialize)]
pub struct FloatAddOp {
    lhs_name: FullName,
    rhs_name: FullName,
}

#[typetag::serde]
impl BuiltinOp for FloatAddOp {
    fn generate<'c, 'm>(&self, gc: &mut Generator<'c, 'm>, _ty: &Arc<TypeNode>) -> Object<'c> {
        let lhs = gc.get_scoped_obj(&self.lhs_name);
        let rhs = gc.get_scoped_obj(&self.rhs_name);
        let lhs_val = lhs.extract_field(gc, 0).into_float_value();
        let rhs_val = rhs.extract_field(gc, 0).into_float_value();
        let value = gc
            .builder()
            .build_float_add(lhs_val, rhs_val, ADD_TRAIT_ADD_NAME)
            .unwrap();
        let obj = create_obj(
            lhs.ty.clone(),
            &vec![],
            None,
            gc,
            Some(&format!("{} lhs rhs", ADD_TRAIT_ADD_NAME)),
        );
        obj.insert_field(gc, 0, value)
    }

    fn name(&self) -> String {
        format!(
            "float_add({}, {})",
            self.lhs_name.to_string(),
            self.rhs_name.to_string()
        )
    }

    fn free_vars_mut(&mut self) -> Vec<&mut FullName> {
        vec![&mut self.lhs_name, &mut self.rhs_name]
    }

    fn result_locality(
        &self,
        result_ty: &Arc<TypeNode>,
        arg_tys: &[Arc<TypeNode>],
        type_env: &TypeEnv,
    ) -> ExtShape {
        ExtShape::fresh_holding(result_ty, arg_tys, type_env)
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

pub fn add_trait_instance_float(ty: Arc<TypeNode>) -> TraitImpl {
    binary_opeartor_instance(
        add_trait_id(),
        &ADD_TRAIT_ADD_NAME.to_string(),
        ty.clone(),
        ty,
        Box::new(FloatAddOp {
            lhs_name: FullName::local(BINARY_OPERATOR_LHS_NAME),
            rhs_name: FullName::local(BINARY_OPERATOR_RHS_NAME),
        }),
    )
}

pub const SUBTRACT_TRAIT_NAME: &str = "Sub";
pub const SUBTRACT_TRAIT_SUBTRACT_NAME: &str = "sub";

pub fn subtract_trait_id() -> TraitId {
    TraitId {
        name: FullName::from_strs(&[STD_NAME], SUBTRACT_TRAIT_NAME),
    }
}

/// Integer subtraction: the `Std::Sub` instance of the integer types.
#[derive(Clone, Serialize, Deserialize)]
pub struct IntSubOp {
    lhs_name: FullName,
    rhs_name: FullName,
}

#[typetag::serde]
impl BuiltinOp for IntSubOp {
    fn generate<'c, 'm>(&self, gc: &mut Generator<'c, 'm>, _ty: &Arc<TypeNode>) -> Object<'c> {
        let lhs = gc.get_scoped_obj(&self.lhs_name);
        let rhs = gc.get_scoped_obj(&self.rhs_name);
        let lhs_val = lhs.extract_field(gc, 0).into_int_value();
        let rhs_val = rhs.extract_field(gc, 0).into_int_value();
        let value = build_integer_arithmetic(
            gc,
            IntegerArithmetic::Subtract,
            lhs_val,
            rhs_val,
            &lhs.ty,
            SUBTRACT_TRAIT_SUBTRACT_NAME,
        );
        let obj = create_obj(
            lhs.ty.clone(),
            &vec![],
            None,
            gc,
            Some(&format!("{} lhs rhs", SUBTRACT_TRAIT_SUBTRACT_NAME)),
        );
        obj.insert_field(gc, 0, value)
    }

    fn name(&self) -> String {
        format!(
            "int_sub({}, {})",
            self.lhs_name.to_string(),
            self.rhs_name.to_string()
        )
    }

    fn free_vars_mut(&mut self) -> Vec<&mut FullName> {
        vec![&mut self.lhs_name, &mut self.rhs_name]
    }

    fn result_locality(
        &self,
        result_ty: &Arc<TypeNode>,
        arg_tys: &[Arc<TypeNode>],
        type_env: &TypeEnv,
    ) -> ExtShape {
        ExtShape::fresh_holding(result_ty, arg_tys, type_env)
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

pub fn subtract_trait_instance_int(ty: Arc<TypeNode>) -> TraitImpl {
    binary_opeartor_instance(
        subtract_trait_id(),
        &SUBTRACT_TRAIT_SUBTRACT_NAME.to_string(),
        ty.clone(),
        ty,
        Box::new(IntSubOp {
            lhs_name: FullName::local(BINARY_OPERATOR_LHS_NAME),
            rhs_name: FullName::local(BINARY_OPERATOR_RHS_NAME),
        }),
    )
}

/// Floating-point subtraction: the `Std::Sub` instance of the floating-point types.
#[derive(Clone, Serialize, Deserialize)]
pub struct FloatSubOp {
    lhs_name: FullName,
    rhs_name: FullName,
}

#[typetag::serde]
impl BuiltinOp for FloatSubOp {
    fn generate<'c, 'm>(&self, gc: &mut Generator<'c, 'm>, _ty: &Arc<TypeNode>) -> Object<'c> {
        let lhs = gc.get_scoped_obj(&self.lhs_name);
        let rhs = gc.get_scoped_obj(&self.rhs_name);
        let lhs_val = lhs.extract_field(gc, 0).into_float_value();
        let rhs_val = rhs.extract_field(gc, 0).into_float_value();
        let value = gc
            .builder()
            .build_float_sub(lhs_val, rhs_val, SUBTRACT_TRAIT_SUBTRACT_NAME)
            .unwrap();
        let obj = create_obj(
            lhs.ty.clone(),
            &vec![],
            None,
            gc,
            Some(&format!("{} lhs rhs", SUBTRACT_TRAIT_SUBTRACT_NAME)),
        );
        obj.insert_field(gc, 0, value)
    }

    fn name(&self) -> String {
        format!(
            "float_sub({}, {})",
            self.lhs_name.to_string(),
            self.rhs_name.to_string()
        )
    }

    fn free_vars_mut(&mut self) -> Vec<&mut FullName> {
        vec![&mut self.lhs_name, &mut self.rhs_name]
    }

    fn result_locality(
        &self,
        result_ty: &Arc<TypeNode>,
        arg_tys: &[Arc<TypeNode>],
        type_env: &TypeEnv,
    ) -> ExtShape {
        ExtShape::fresh_holding(result_ty, arg_tys, type_env)
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

pub fn subtract_trait_instance_float(ty: Arc<TypeNode>) -> TraitImpl {
    binary_opeartor_instance(
        subtract_trait_id(),
        &SUBTRACT_TRAIT_SUBTRACT_NAME.to_string(),
        ty.clone(),
        ty,
        Box::new(FloatSubOp {
            lhs_name: FullName::local(BINARY_OPERATOR_LHS_NAME),
            rhs_name: FullName::local(BINARY_OPERATOR_RHS_NAME),
        }),
    )
}

pub const MULTIPLY_TRAIT_NAME: &str = "Mul";
pub const MULTIPLY_TRAIT_MULTIPLY_NAME: &str = "mul";

pub fn multiply_trait_id() -> TraitId {
    TraitId {
        name: FullName::from_strs(&[STD_NAME], MULTIPLY_TRAIT_NAME),
    }
}

/// Integer multiplication: the `Std::Mul` instance of the integer types.
#[derive(Clone, Serialize, Deserialize)]
pub struct IntMulOp {
    lhs_name: FullName,
    rhs_name: FullName,
}

#[typetag::serde]
impl BuiltinOp for IntMulOp {
    fn generate<'c, 'm>(&self, gc: &mut Generator<'c, 'm>, _ty: &Arc<TypeNode>) -> Object<'c> {
        let lhs = gc.get_scoped_obj(&self.lhs_name);
        let rhs = gc.get_scoped_obj(&self.rhs_name);
        let lhs_val = lhs.extract_field(gc, 0).into_int_value();
        let rhs_val = rhs.extract_field(gc, 0).into_int_value();
        let value = build_integer_arithmetic(
            gc,
            IntegerArithmetic::Multiply,
            lhs_val,
            rhs_val,
            &lhs.ty,
            MULTIPLY_TRAIT_MULTIPLY_NAME,
        );
        let obj = create_obj(
            lhs.ty.clone(),
            &vec![],
            None,
            gc,
            Some(&format!("{} lhs rhs", MULTIPLY_TRAIT_MULTIPLY_NAME)),
        );
        obj.insert_field(gc, 0, value)
    }

    fn name(&self) -> String {
        format!(
            "int_mul({}, {})",
            self.lhs_name.to_string(),
            self.rhs_name.to_string()
        )
    }

    fn free_vars_mut(&mut self) -> Vec<&mut FullName> {
        vec![&mut self.lhs_name, &mut self.rhs_name]
    }

    fn result_locality(
        &self,
        result_ty: &Arc<TypeNode>,
        arg_tys: &[Arc<TypeNode>],
        type_env: &TypeEnv,
    ) -> ExtShape {
        ExtShape::fresh_holding(result_ty, arg_tys, type_env)
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

pub fn multiply_trait_instance_int(ty: Arc<TypeNode>) -> TraitImpl {
    binary_opeartor_instance(
        multiply_trait_id(),
        &MULTIPLY_TRAIT_MULTIPLY_NAME.to_string(),
        ty.clone(),
        ty,
        Box::new(IntMulOp {
            lhs_name: FullName::local(BINARY_OPERATOR_LHS_NAME),
            rhs_name: FullName::local(BINARY_OPERATOR_RHS_NAME),
        }),
    )
}

/// Floating-point multiplication: the `Std::Mul` instance of the floating-point types.
#[derive(Clone, Serialize, Deserialize)]
pub struct FloatMulOp {
    lhs_name: FullName,
    rhs_name: FullName,
}

#[typetag::serde]
impl BuiltinOp for FloatMulOp {
    fn generate<'c, 'm>(&self, gc: &mut Generator<'c, 'm>, _ty: &Arc<TypeNode>) -> Object<'c> {
        let lhs = gc.get_scoped_obj(&self.lhs_name);
        let rhs = gc.get_scoped_obj(&self.rhs_name);
        let lhs_val = lhs.extract_field(gc, 0).into_float_value();
        let rhs_val = rhs.extract_field(gc, 0).into_float_value();
        let value = gc
            .builder()
            .build_float_mul(lhs_val, rhs_val, MULTIPLY_TRAIT_MULTIPLY_NAME)
            .unwrap();
        let obj = create_obj(
            lhs.ty.clone(),
            &vec![],
            None,
            gc,
            Some(&format!("{} lhs rhs", MULTIPLY_TRAIT_MULTIPLY_NAME)),
        );
        obj.insert_field(gc, 0, value)
    }

    fn name(&self) -> String {
        format!(
            "float_mul({}, {})",
            self.lhs_name.to_string(),
            self.rhs_name.to_string()
        )
    }

    fn free_vars_mut(&mut self) -> Vec<&mut FullName> {
        vec![&mut self.lhs_name, &mut self.rhs_name]
    }

    fn result_locality(
        &self,
        result_ty: &Arc<TypeNode>,
        arg_tys: &[Arc<TypeNode>],
        type_env: &TypeEnv,
    ) -> ExtShape {
        ExtShape::fresh_holding(result_ty, arg_tys, type_env)
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

pub fn multiply_trait_instance_float(ty: Arc<TypeNode>) -> TraitImpl {
    binary_opeartor_instance(
        multiply_trait_id(),
        &MULTIPLY_TRAIT_MULTIPLY_NAME.to_string(),
        ty.clone(),
        ty,
        Box::new(FloatMulOp {
            lhs_name: FullName::local(BINARY_OPERATOR_LHS_NAME),
            rhs_name: FullName::local(BINARY_OPERATOR_RHS_NAME),
        }),
    )
}

pub const DIVIDE_TRAIT_NAME: &str = "Div";
pub const DIVIDE_TRAIT_DIVIDE_NAME: &str = "div";

pub fn divide_trait_id() -> TraitId {
    TraitId {
        name: FullName::from_strs(&[STD_NAME], DIVIDE_TRAIT_NAME),
    }
}

/// Integer division: the `Std::Div` instance of the integer types.
#[derive(Clone, Serialize, Deserialize)]
pub struct IntDivOp {
    lhs_name: FullName,
    rhs_name: FullName,
}

#[typetag::serde]
impl BuiltinOp for IntDivOp {
    fn generate<'c, 'm>(&self, gc: &mut Generator<'c, 'm>, _ty: &Arc<TypeNode>) -> Object<'c> {
        let lhs = gc.get_scoped_obj(&self.lhs_name);
        let rhs = gc.get_scoped_obj(&self.rhs_name);
        let lhs_val = lhs.extract_field(gc, 0).into_int_value();
        let rhs_val = rhs.extract_field(gc, 0).into_int_value();

        let value = build_integer_arithmetic(
            gc,
            IntegerArithmetic::Divide,
            lhs_val,
            rhs_val,
            &lhs.ty,
            DIVIDE_TRAIT_DIVIDE_NAME,
        );
        let obj = create_obj(
            lhs.ty.clone(),
            &vec![],
            None,
            gc,
            Some(&format!("{} lhs rhs", DIVIDE_TRAIT_DIVIDE_NAME)),
        );
        obj.insert_field(gc, 0, value)
    }

    fn name(&self) -> String {
        format!(
            "int_div({}, {})",
            self.lhs_name.to_string(),
            self.rhs_name.to_string()
        )
    }

    fn free_vars_mut(&mut self) -> Vec<&mut FullName> {
        vec![&mut self.lhs_name, &mut self.rhs_name]
    }

    fn result_locality(
        &self,
        result_ty: &Arc<TypeNode>,
        arg_tys: &[Arc<TypeNode>],
        type_env: &TypeEnv,
    ) -> ExtShape {
        ExtShape::fresh_holding(result_ty, arg_tys, type_env)
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

pub fn divide_trait_instance_int(ty: Arc<TypeNode>) -> TraitImpl {
    binary_opeartor_instance(
        divide_trait_id(),
        &DIVIDE_TRAIT_DIVIDE_NAME.to_string(),
        ty.clone(),
        ty,
        Box::new(IntDivOp {
            lhs_name: FullName::local(BINARY_OPERATOR_LHS_NAME),
            rhs_name: FullName::local(BINARY_OPERATOR_RHS_NAME),
        }),
    )
}

/// Floating-point division: the `Std::Div` instance of the floating-point types.
#[derive(Clone, Serialize, Deserialize)]
pub struct FloatDivOp {
    lhs_name: FullName,
    rhs_name: FullName,
}

#[typetag::serde]
impl BuiltinOp for FloatDivOp {
    fn generate<'c, 'm>(&self, gc: &mut Generator<'c, 'm>, _ty: &Arc<TypeNode>) -> Object<'c> {
        let lhs = gc.get_scoped_obj(&self.lhs_name);
        let rhs = gc.get_scoped_obj(&self.rhs_name);
        let lhs_val = lhs.extract_field(gc, 0).into_float_value();
        let rhs_val = rhs.extract_field(gc, 0).into_float_value();
        let value = gc
            .builder()
            .build_float_div(lhs_val, rhs_val, DIVIDE_TRAIT_DIVIDE_NAME)
            .unwrap();
        let obj = create_obj(
            lhs.ty.clone(),
            &vec![],
            None,
            gc,
            Some(&format!("{} lhs rhs", DIVIDE_TRAIT_DIVIDE_NAME)),
        );
        obj.insert_field(gc, 0, value)
    }

    fn name(&self) -> String {
        format!(
            "float_div({}, {})",
            self.lhs_name.to_string(),
            self.rhs_name.to_string()
        )
    }

    fn free_vars_mut(&mut self) -> Vec<&mut FullName> {
        vec![&mut self.lhs_name, &mut self.rhs_name]
    }

    fn result_locality(
        &self,
        result_ty: &Arc<TypeNode>,
        arg_tys: &[Arc<TypeNode>],
        type_env: &TypeEnv,
    ) -> ExtShape {
        ExtShape::fresh_holding(result_ty, arg_tys, type_env)
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

pub fn divide_trait_instance_float(ty: Arc<TypeNode>) -> TraitImpl {
    binary_opeartor_instance(
        divide_trait_id(),
        &DIVIDE_TRAIT_DIVIDE_NAME.to_string(),
        ty.clone(),
        ty,
        Box::new(FloatDivOp {
            lhs_name: FullName::local(BINARY_OPERATOR_LHS_NAME),
            rhs_name: FullName::local(BINARY_OPERATOR_RHS_NAME),
        }),
    )
}

pub const REMAINDER_TRAIT_NAME: &str = "Rem";
pub const REMAINDER_TRAIT_REMAINDER_NAME: &str = "rem";

pub fn remainder_trait_id() -> TraitId {
    TraitId {
        name: FullName::from_strs(&[STD_NAME], REMAINDER_TRAIT_NAME),
    }
}

/// Integer remainder: the `Std::Rem` instance of the integer types.
#[derive(Clone, Serialize, Deserialize)]
pub struct IntRemOp {
    lhs_name: FullName,
    rhs_name: FullName,
}

#[typetag::serde]
impl BuiltinOp for IntRemOp {
    fn generate<'c, 'm>(&self, gc: &mut Generator<'c, 'm>, _ty: &Arc<TypeNode>) -> Object<'c> {
        let lhs = gc.get_scoped_obj(&self.lhs_name);
        let rhs = gc.get_scoped_obj(&self.rhs_name);
        let lhs_val = lhs.extract_field(gc, 0).into_int_value();
        let rhs_val = rhs.extract_field(gc, 0).into_int_value();

        let value = build_integer_arithmetic(
            gc,
            IntegerArithmetic::Remainder,
            lhs_val,
            rhs_val,
            &lhs.ty,
            REMAINDER_TRAIT_REMAINDER_NAME,
        );
        let obj = create_obj(
            lhs.ty.clone(),
            &vec![],
            None,
            gc,
            Some(&format!("{}(lhs, rhs)", REMAINDER_TRAIT_REMAINDER_NAME)),
        );
        obj.insert_field(gc, 0, value)
    }

    fn name(&self) -> String {
        format!(
            "int_rem({}, {})",
            self.lhs_name.to_string(),
            self.rhs_name.to_string()
        )
    }

    fn free_vars_mut(&mut self) -> Vec<&mut FullName> {
        vec![&mut self.lhs_name, &mut self.rhs_name]
    }

    fn result_locality(
        &self,
        result_ty: &Arc<TypeNode>,
        arg_tys: &[Arc<TypeNode>],
        type_env: &TypeEnv,
    ) -> ExtShape {
        ExtShape::fresh_holding(result_ty, arg_tys, type_env)
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

pub fn remainder_trait_instance_int(ty: Arc<TypeNode>) -> TraitImpl {
    binary_opeartor_instance(
        remainder_trait_id(),
        &REMAINDER_TRAIT_REMAINDER_NAME.to_string(),
        ty.clone(),
        ty,
        Box::new(IntRemOp {
            lhs_name: FullName::local(BINARY_OPERATOR_LHS_NAME),
            rhs_name: FullName::local(BINARY_OPERATOR_RHS_NAME),
        }),
    )
}

pub const NEGATE_TRAIT_NAME: &str = "Neg";
pub const NEGATE_TRAIT_NEGATE_NAME: &str = "neg";

pub fn negate_trait_id() -> TraitId {
    TraitId {
        name: FullName::from_strs(&[STD_NAME], NEGATE_TRAIT_NAME),
    }
}

/// Integer negation: the `Std::Neg` instance of the integer types.
#[derive(Clone, Serialize, Deserialize)]
pub struct IntNegOp {
    rhs_name: FullName,
}

#[typetag::serde]
impl BuiltinOp for IntNegOp {
    fn generate<'c, 'm>(&self, gc: &mut Generator<'c, 'm>, _ty: &Arc<TypeNode>) -> Object<'c> {
        let rhs = gc.get_scoped_obj(&self.rhs_name);
        let rhs_val = rhs.extract_field(gc, 0).into_int_value();
        let zero = rhs_val.get_type().const_zero();
        let value = build_integer_arithmetic(
            gc,
            IntegerArithmetic::Negate,
            zero,
            rhs_val,
            &rhs.ty,
            NEGATE_TRAIT_NEGATE_NAME,
        );
        let obj = create_obj(
            rhs.ty.clone(),
            &vec![],
            None,
            gc,
            Some(&format!("{} rhs", NEGATE_TRAIT_NEGATE_NAME)),
        );
        obj.insert_field(gc, 0, value)
    }

    fn name(&self) -> String {
        format!("int_neg({})", self.rhs_name.to_string())
    }

    fn free_vars_mut(&mut self) -> Vec<&mut FullName> {
        vec![&mut self.rhs_name]
    }

    fn result_locality(
        &self,
        result_ty: &Arc<TypeNode>,
        arg_tys: &[Arc<TypeNode>],
        type_env: &TypeEnv,
    ) -> ExtShape {
        ExtShape::fresh_holding(result_ty, arg_tys, type_env)
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

pub fn negate_trait_instance_int(ty: Arc<TypeNode>) -> TraitImpl {
    unary_opeartor_instance(
        negate_trait_id(),
        &NEGATE_TRAIT_NEGATE_NAME.to_string(),
        ty.clone(),
        ty,
        Box::new(IntNegOp {
            rhs_name: FullName::local(UNARY_OPERATOR_RHS_NAME),
        }),
    )
}

/// Floating-point negation: the `Std::Neg` instance of the floating-point types.
#[derive(Clone, Serialize, Deserialize)]
pub struct FloatNegOp {
    rhs_name: FullName,
}

#[typetag::serde]
impl BuiltinOp for FloatNegOp {
    fn generate<'c, 'm>(&self, gc: &mut Generator<'c, 'm>, _ty: &Arc<TypeNode>) -> Object<'c> {
        let rhs = gc.get_scoped_obj(&self.rhs_name);
        let rhs_val = rhs.extract_field(gc, 0).into_float_value();

        let value = gc
            .builder()
            .build_float_neg(rhs_val, NEGATE_TRAIT_NEGATE_NAME)
            .unwrap();
        let obj = create_obj(
            rhs.ty.clone(),
            &vec![],
            None,
            gc,
            Some(&format!("{} rhs", NEGATE_TRAIT_NEGATE_NAME)),
        );
        obj.insert_field(gc, 0, value)
    }

    fn name(&self) -> String {
        format!("float_neg({})", self.rhs_name.to_string())
    }

    fn free_vars_mut(&mut self) -> Vec<&mut FullName> {
        vec![&mut self.rhs_name]
    }

    fn result_locality(
        &self,
        result_ty: &Arc<TypeNode>,
        arg_tys: &[Arc<TypeNode>],
        type_env: &TypeEnv,
    ) -> ExtShape {
        ExtShape::fresh_holding(result_ty, arg_tys, type_env)
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

pub fn negate_trait_instance_float(ty: Arc<TypeNode>) -> TraitImpl {
    unary_opeartor_instance(
        negate_trait_id(),
        &NEGATE_TRAIT_NEGATE_NAME.to_string(),
        ty.clone(),
        ty,
        Box::new(FloatNegOp {
            rhs_name: FullName::local(UNARY_OPERATOR_RHS_NAME),
        }),
    )
}

pub const NOT_TRAIT_NAME: &str = "Not";
pub const NOT_TRAIT_OP_NAME: &str = "not";

pub fn not_trait_id() -> TraitId {
    TraitId {
        name: FullName::from_strs(&[STD_NAME], NOT_TRAIT_NAME),
    }
}

/// Negates a `Std::Bool`, the implementation of `Std::Not::not` for it.
#[derive(Clone, Serialize, Deserialize)]
pub struct BoolNegOp {
    /// The local binding holding the value to negate.
    rhs_name: FullName,
}

#[typetag::serde]
impl BuiltinOp for BoolNegOp {
    fn generate<'c, 'm>(&self, gc: &mut Generator<'c, 'm>, _ty: &Arc<TypeNode>) -> Object<'c> {
        let rhs = gc.get_scoped_obj(&self.rhs_name);
        let rhs_val = rhs.extract_field(gc, 0).into_int_value();

        let bool_ty = gc.context.i8_type();
        let false_val = bool_ty.const_zero();
        let value = gc
            .builder()
            .build_int_compare(IntPredicate::EQ, rhs_val, false_val, NOT_TRAIT_OP_NAME)
            .unwrap();
        let value = gc
            .builder()
            .build_int_z_extend(value, bool_ty, NOT_TRAIT_OP_NAME)
            .unwrap();
        let obj = create_obj(
            make_bool_ty(),
            &vec![],
            None,
            gc,
            Some(&format!("{} rhs", NOT_TRAIT_OP_NAME)),
        );
        obj.insert_field(gc, 0, value)
    }

    fn name(&self) -> String {
        format!("bool_neg({})", self.rhs_name.to_string())
    }

    fn free_vars_mut(&mut self) -> Vec<&mut FullName> {
        vec![&mut self.rhs_name]
    }

    fn result_locality(
        &self,
        result_ty: &Arc<TypeNode>,
        arg_tys: &[Arc<TypeNode>],
        type_env: &TypeEnv,
    ) -> ExtShape {
        ExtShape::fresh_holding(result_ty, arg_tys, type_env)
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

pub fn not_trait_instance_bool() -> TraitImpl {
    unary_opeartor_instance(
        not_trait_id(),
        &NOT_TRAIT_OP_NAME.to_string(),
        make_bool_ty(),
        make_bool_ty(),
        Box::new(BoolNegOp {
            rhs_name: FullName::local(UNARY_OPERATOR_RHS_NAME),
        }),
    )
}

pub fn boxed_trait_instance(ty: &Arc<TypeNode>) -> TraitImpl {
    let trait_id = make_boxed_trait();
    TraitImpl {
        qual_pred: QualPred {
            pred_constraints: vec![],
            eq_constraints: vec![],
            kind_constraints: vec![],
            predicate: Predicate::make(trait_id, ty.clone()),
        },
        members: Map::default(),
        member_lhs_srcs: Map::default(),
        assoc_types: Map::default(),
        define_module: STD_NAME.to_string(),
        source: None,
        is_user_defined: false,
        member_sigs: Map::default(),
    }
}
