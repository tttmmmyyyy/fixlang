//! Code generation into an LLVM module: the `Generator` holding the state of the module being
//! written, and the `Object` a Fix value takes while it is generated.

use crate::ast::name::FullName;
use crate::ast::name::Name;
use crate::ast::type_env::TypeEnv;
use crate::ast::types::type_tycon;
use crate::ast::types::TyCon;
use crate::ast::types::TypeNode;
use crate::configuration::Configuration;
use crate::constants::RefcntState;
use crate::constants::TraverserWorkType;
use crate::constants::BOXED_TYPE_DATA_IDX;
use crate::constants::CLOSURE_CAPTURE_IDX;
use crate::constants::CLOSURE_FUNPTR_IDX;
use crate::constants::DESTRUCTOR_OBJECT_DTOR_FIELD_IDX;
use crate::constants::DESTRUCTOR_OBJECT_VALUE_FIELD_IDX;
use crate::constants::DYNAMIC_OBJ_CAP_IDX;
use crate::constants::DYNAMIC_OBJ_TRAVARSER_IDX;
use crate::constants::SYMBOL_VERSION_SEPARATOR;
use crate::constants::SYMBOL_VERSION_SEPARATOR_SUBSTITUTE;
use crate::constants::{ARRAY_BUF_ALIGNMENT, STORAGE_BUF_IDX};
use crate::error::panic_with_msg;
use crate::ffi::{c_abi_extends_narrow_integers, promote_through_ellipsis, CSignature};
use crate::fixstd::builtin::make_array_storage_ty;
use crate::fixstd::builtin::make_dynamic_object_ty;
use crate::fixstd::builtin::run_io_or_ios_runner;
use crate::fixstd::runtime::RUNTIME_STOP;
use crate::hash::HashSource;
use crate::misc::flatten_opt;
use crate::misc::Map;
use crate::misc::Set;
use crate::object::array_storage_buf_padding;
use crate::object::array_storage_is_aligned;
use crate::object::build_abort_if;
use crate::object::build_free_boxed;
use crate::object::control_block_type;
use crate::object::create_traverser;
use crate::object::get_array_storage;
use crate::object::lambda_function_type;
use crate::object::lambda_return_part_types;
use crate::object::occupies_no_storage;
use crate::object::refcnt_state_type;
use crate::object::refcnt_type;
use crate::object::traverser_type;
use crate::object::traverser_work_type;
use crate::object::ty_to_debug_embedded_ty;
use crate::object::ty_to_object_ty;
use crate::object::ControlBlockField;
use crate::object::ObjectFieldType;
use crate::parse::sourcefile::SourceFile;
use crate::parse::sourcefile::Span;
use crate::rc_ir::ast::RcFunc;
use crate::rc_ir::ast::RcState;
use crate::return_abi::{
    lambda_calling_convention_of_target, return_registers_of_target, returns_through_out_pointer,
    ReturnRegisters,
};
use crate::target_triple::{pointer_bits_of_target, target_is_darwin};
use crate::tbaa::{MemoryRegion, TbaaTags};
use crate::uniqueness_trace::{TracedAnswer, UniquenessCheck};
use inkwell::builder::Builder;
use inkwell::context::Context;
use inkwell::llvm_sys::core::LLVMBuildFreeze;
use inkwell::llvm_sys::debuginfo::LLVMMetadataReplaceAllUsesWith;
use inkwell::module::Module;
use inkwell::types::BasicTypeEnum;
use inkwell::types::IntType;
use inkwell::types::StructType;
use inkwell::values::ArrayValue;
use inkwell::values::AsValueRef;
use inkwell::values::BasicValue;
use inkwell::values::BasicValueEnum;
use inkwell::values::FunctionValue;
use inkwell::values::GlobalValue;
use inkwell::values::InstructionOpcode;
use inkwell::values::InstructionValue;
use inkwell::values::IntValue;
use inkwell::values::PhiValue;
use inkwell::values::PointerValue;
use inkwell::values::ValueKind;
use inkwell::AddressSpace;
use inkwell::AtomicOrdering;
use inkwell::AtomicRMWBinOp;
use inkwell::GlobalVisibility;
use inkwell::IntPredicate;
use inkwell::{
    attributes::{Attribute, AttributeLoc},
    basic_block::BasicBlock,
    debug_info::{
        AsDIScope, DICompileUnit, DIDerivedType, DIFile, DIScope, DISubprogram, DIType,
        DWARFEmissionKind, DWARFSourceLanguage, DebugInfoBuilder,
    },
    intrinsics::Intrinsic,
    module::{FlagBehavior, Linkage},
    targets::{TargetData, TargetMachine},
    types::{AnyType, BasicMetadataTypeEnum, BasicType, FunctionType},
    values::{BasicMetadataValueEnum, CallSiteValue},
};
use std::ffi::CString;
use std::{cell::RefCell, iter::successors, sync::Arc};

/// A value bound to a name in the current scope.
#[derive(Clone)]
pub struct ScopedValue<'c> {
    /// Where reading the name finds its value: a local object already in registers, or the getter
    /// function of a global.
    accessor: ValueAccessor<'c>,
    /// Whether `get_scoped_obj` retains the value's boxed subobjects when reading it. True only for
    /// unboxed globals, which keep their own reference and hand out another one on each read; a
    /// boxed global is moved out on read, and local values are reference-counted by explicit RC-IR
    /// nodes. The subobjects of a global are global, so the retain counts nothing.
    retain_on_read: bool,
}

/// How a scoped value's `Object` is obtained: an in-register local object, or a global read through
/// its getter function.
#[derive(Clone)]
pub enum ValueAccessor<'c> {
    /// The object itself, held in the registers of the function being generated.
    Local(Object<'c>),
    /// The getter function of a global, and the Fix type of the value it answers with.
    Global(FunctionValue<'c>, Arc<TypeNode>),
}

impl<'c> ValueAccessor<'c> {
    /// The Fix type of the value this accessor names. Reading the type generates no code.
    pub fn ty(&self) -> Arc<TypeNode> {
        match self {
            ValueAccessor::Local(obj) => obj.ty.clone(),
            ValueAccessor::Global(_, ty) => ty.clone(),
        }
    }

    /// The object this accessor names: a local's object as it stands, or the value a global's
    /// getter returns. A global of func type is the function itself, so its address is taken
    /// without a call.
    pub fn get<'m>(&self, gc: &mut Generator<'c, 'm>) -> Object<'c> {
        match self {
            ValueAccessor::Local(obj) => obj.clone(),
            ValueAccessor::Global(fun, ty) => {
                let val = if ty.is_func() {
                    fun.as_global_value().as_basic_value_enum()
                } else {
                    let call = gc
                        .builder()
                        .build_call(fun.clone(), &[], "get_global_obj")
                        .unwrap()
                        .try_as_basic_value();
                    match call {
                        ValueKind::Basic(val) => val,
                        // A global whose value takes no bytes is read through a void accessor
                        // (see `declare_program_global`), and its type holds one value.
                        ValueKind::Instruction(_) => {
                            // An accessor whose value occupies no storage returns nothing.
                            let embedded_ty = ty.get_embedded_type(gc);
                            assert_eq!(
                                gc.sizeof(&embedded_ty),
                                0,
                                "the accessor of `{}` returns nothing, so the value it names \
                                 occupies no storage",
                                ty.to_string(),
                            );
                            Generator::zero_sized_value(embedded_ty)
                        }
                    }
                };
                Object::new(val, ty.clone(), gc)
            }
        }
    }
}

/// A Fix value being generated, living in LLVM registers, together with the Fix type that gives it
/// its layout and reference-counting behavior.
#[derive(Clone)]
pub struct Object<'c> {
    /// The object's value, held as the list of parts it splits into, in `type_parts` order. A boxed
    /// object is the single heap pointer, a func the single function pointer, an unboxed scalar
    /// the value itself; an unbox struct is its fields spread out here rather than kept as one
    /// aggregate, so a loop-carried field (an `Array`'s `@size`) stays visible to LLVM instead of
    /// hiding inside an aggregate phi. A struct too wide to split is one part holding the whole
    /// aggregate. The aggregate is reassembled on demand by `value`, only at memory and ABI
    /// boundaries.
    parts: Vec<BasicValueEnum<'c>>,
    /// The Fix type of the value, which decides how it is laid out and what retaining, releasing
    /// and marking it reach.
    pub ty: Arc<TypeNode>,
}

impl<'c> Object<'c> {
    /// Construct an object from its assembled value: the heap pointer of a boxed object, the
    /// function pointer of a func, or the embedded value of an unboxed one. The value is split
    /// into parts on the way in.
    pub fn new<'m>(
        value: BasicValueEnum<'c>,
        ty: Arc<TypeNode>,
        gc: &mut Generator<'c, 'm>,
    ) -> Self {
        assert!(ty.is_ground());
        if gc.config.develop_mode && ty.is_unbox(gc.type_env()) && !ty.is_func() {
            let embed_ty = ty.get_embedded_type(gc);
            assert_eq!(embed_ty, value.get_type());
        }
        let parts = gc.value_parts(value);
        Object { parts, ty }
    }

    /// Construct an object directly from its parts, in `type_parts` order. This is the fast path at
    /// ABI and phi boundaries, where the parts are already in hand and reforming the aggregate only
    /// to split it again in `new` would be wasted work.
    pub fn from_parts<'m>(
        parts: Vec<BasicValueEnum<'c>>,
        ty: Arc<TypeNode>,
        gc: &mut Generator<'c, 'm>,
    ) -> Self {
        assert!(ty.is_ground());
        if gc.config.develop_mode {
            let embed_ty = ty.get_embedded_type(gc);
            let part_tys = gc.type_parts(embed_ty);
            assert_eq!(
                parts.len(),
                part_tys.len(),
                "Object::from_parts part count disagrees with type_parts"
            );
            for (part, part_ty) in parts.iter().zip(part_tys.iter()) {
                assert_eq!(part.get_type(), *part_ty);
            }
        }
        Object { parts, ty }
    }

    /// The parts of this object, in `type_parts` order.
    pub fn parts(&self) -> &[BasicValueEnum<'c>] {
        &self.parts
    }

    /// The object's parts as call arguments, for a callee that takes the object split into them.
    pub fn part_call_args(&self) -> Vec<BasicMetadataValueEnum<'c>> {
        self.parts.iter().map(|v| (*v).into()).collect()
    }

    /// Reassemble the object's value from its parts. Free for a boxed object, a func, an unboxed
    /// scalar, or a struct too wide to split (the single part is returned as is); a split unbox
    /// struct is rebuilt with one `insertvalue` per field, which SROA folds away wherever the
    /// aggregate is not truly needed.
    pub fn value<'m>(&self, gc: &mut Generator<'c, 'm>) -> BasicValueEnum<'c> {
        if self.ty.is_box(gc.type_env()) || self.ty.is_func() {
            return self.parts[0];
        }
        let embedded = self.ty.get_embedded_type(gc);
        let mut parts = self.parts.iter().copied();
        let value = gc.assemble_from_parts(embedded, &mut parts);
        assert!(
            parts.next().is_none(),
            "a value of `{}` was assembled from fewer parts than the object holds",
            self.ty.to_string()
        );
        value
    }

    /// An object of type `ty` whose value is `poison`, for an unreachable point that still has to
    /// produce a value of the type.
    ///
    /// A poison is one value for all of its readers, so LLVM may merge two reads of it or duplicate
    /// one. LLVM's other undefined constant, `undef`, may give a different value at each use. This
    /// code chooses between the two, since LLVM may weaken a poison into an `undef` and never the
    /// reverse.
    pub fn poison<'m>(ty: Arc<TypeNode>, gc: &mut Generator<'c, 'm>) -> Self {
        let val = if ty.is_unbox(gc.type_env()) {
            ty.get_struct_type(gc).get_poison().as_basic_value_enum()
        } else {
            gc.context
                .ptr_type(AddressSpace::from(0))
                .get_poison()
                .as_basic_value_enum()
        };
        Object::new(val, ty.clone(), gc)
    }

    /// Whether this object is carried as its value itself, laid out in registers or in the frame
    /// holding it.
    pub fn is_unbox(&self, type_env: &TypeEnv) -> bool {
        self.ty.is_unbox(type_env)
    }

    /// Whether this object is carried as a pointer to a heap allocation with a control block, which
    /// is what reference counting acts on.
    pub fn is_box(&self, type_env: &TypeEnv) -> bool {
        self.ty.is_box(type_env)
    }

    /// Whether this object is a func, carried as the bare function pointer: it captures nothing,
    /// so it has no struct to extract fields from and nothing to reference-count.
    pub fn is_func(&self) -> bool {
        self.ty.is_func()
    }

    /// Whether this object is a `#DynamicObject`, the boxed object a closure keeps its captured
    /// values in. Its fields vary with the closure, so its layout follows from the capture types
    /// passed to `ty_to_object_ty` rather than from its type alone, and it carries its own traverse
    /// function to drive those captures' lifetimes.
    pub fn is_dynamic_object(&self) -> bool {
        self.ty.is_dynamic()
    }

    /// Whether this object is carried as one aggregate rather than split into its fields' parts, so
    /// that its single part holds the whole struct (see `Generator::is_carried_whole`).
    pub fn is_carried_whole<'m>(&self, gc: &mut Generator<'c, 'm>) -> bool {
        let embedded = self.ty.get_embedded_type(gc);
        gc.is_carried_whole(embedded)
    }

    /// Whether this object is a `Std::FFI::Destructor`, which runs the destructor function it holds
    /// over its value as it is destroyed.
    pub fn is_destructor_object(&self) -> bool {
        self.ty.is_destructor_object()
    }

    /// The debug-info type describing this object where it is embedded in another value.
    pub fn debug_embedded_ty<'m>(&self, gc: &mut Generator<'c, 'm>) -> DIType<'c> {
        ty_to_debug_embedded_ty(self.ty.clone(), gc)
    }

    /// The LLVM struct this object is laid out as: the struct held inline for an unboxed object, the
    /// struct pointed to for a boxed one.
    pub fn struct_ty<'m>(&self, gc: &mut Generator<'c, 'm>) -> StructType<'c> {
        assert!(!self.is_func());
        self.ty.get_struct_type(gc)
    }

    /// The address of field `field_idx` within the heap block of this boxed object.
    pub fn gep_boxed<'m>(&self, gc: &mut Generator<'c, 'm>, field_idx: u32) -> PointerValue<'c> {
        let struct_ty = self.struct_ty(gc);
        self.ptr_to_field_as(gc, struct_ty, field_idx)
    }

    /// The address of the control block of this boxed object, which its layout begins with.
    pub fn ptr_to_control_block<'m>(&self, gc: &mut Generator<'c, 'm>) -> PointerValue<'c> {
        assert!(self.ty.is_box(gc.type_env()));
        self.value(gc).into_pointer_value()
    }

    /// The value of field `field_idx`, sliced out of the parts of an unboxed object or loaded from
    /// the heap block of a boxed one.
    ///
    /// The field is addressed by the layout the object's type alone gives, which asks for a struct:
    /// a func is carried as its bare function pointer, and a `#DynamicObject`'s captured values
    /// lie beyond the fields its type names, so a capture is read by `extract_field_as` under the
    /// struct type the capture types build.
    pub fn extract_field<'m>(
        &self,
        gc: &mut Generator<'c, 'm>,
        field_idx: u32,
    ) -> BasicValueEnum<'c> {
        assert!(!self.is_func());
        if self.is_unbox(&gc.type_env) {
            if self.is_carried_whole(gc) {
                return gc
                    .builder()
                    .build_extract_value(self.parts[0].into_struct_value(), field_idx, "field")
                    .unwrap();
            }
            // The object's parts already hold the field, spread across a contiguous range; slice
            // that range and reassemble the field's value. The field lives directly in the parts,
            // so they stay independent for LLVM.
            let struct_ty = self.ty.get_embedded_type(gc).into_struct_type();
            let (off, cnt) = gc.field_part_range(struct_ty, field_idx);
            let field_ty = struct_ty.get_field_type_at_index(field_idx).unwrap();
            let mut parts = self.parts[off..off + cnt].iter().copied();
            gc.assemble_from_parts(field_ty, &mut parts)
        } else {
            // When the object is boxed,
            let struct_ty = self.struct_ty(gc);
            self.extract_field_as(gc, struct_ty, field_idx)
        }
    }

    /// The value of field `field_idx` of this boxed object, loaded under the struct layout `ty`
    /// rather than the one the object's own type gives. A `#DynamicObject` is read this way: `ty`
    /// is built from the types of the values it captures, which is what puts its fields at their
    /// offsets.
    pub fn extract_field_as<'m>(
        &self,
        gc: &mut Generator<'c, 'm>,
        ty: StructType<'c>,
        field_idx: u32,
    ) -> BasicValueEnum<'c> {
        assert!(self.is_box(&gc.type_env));
        let ptr_to_field = self.ptr_to_field_as(gc, ty, field_idx);
        let field_ty = ty.get_field_type_at_index(field_idx).unwrap();
        gc.build_load(MemoryRegion::Data, field_ty, ptr_to_field, "field")
    }

    /// Extract a field of an object as an `Object`, keeping its value in the part domain: for an
    /// unbox object the field's parts are sliced straight out with no aggregate formed, so a struct
    /// field never round-trips through an `insertvalue`/`extractvalue` that a later pass could sink
    /// into an aggregate phi. `field_ty` is the field's Fix type; for a boxed object the field is
    /// loaded from the heap and its (materialized) value split back into parts. The field is
    /// moved out, not retained.
    pub fn extract_field_object<'m>(
        &self,
        gc: &mut Generator<'c, 'm>,
        field_idx: u32,
        field_ty: Arc<TypeNode>,
    ) -> Object<'c> {
        assert!(!self.is_func());
        if self.is_unbox(&gc.type_env) {
            if self.is_carried_whole(gc) {
                let field_val = self.extract_field(gc, field_idx);
                return Object::new(field_val, field_ty, gc);
            }
            let struct_ty = self.ty.get_embedded_type(gc).into_struct_type();
            let (off, cnt) = gc.field_part_range(struct_ty, field_idx);
            Object::from_parts(self.parts[off..off + cnt].to_vec(), field_ty, gc)
        } else {
            let struct_ty = self.struct_ty(gc);
            let field_val = self.extract_field_as(gc, struct_ty, field_idx);
            Object::new(field_val, field_ty, gc)
        }
    }

    /// This object with `val` in field `field_idx`: spliced into the parts of an unboxed object, or
    /// stored into the heap block of a boxed one.
    ///
    /// The field is addressed by the layout the object's type alone gives, which asks for a struct:
    /// a func is carried as its bare function pointer, and a `#DynamicObject`'s captured values
    /// lie beyond the fields its type names, so a capture is written by `insert_field_as` under the
    /// struct type the capture types build.
    pub fn insert_field<'m, V>(
        mut self,
        gc: &mut Generator<'c, 'm>,
        field_idx: u32,
        val: V,
    ) -> Object<'c>
    where
        V: BasicValue<'c>,
    {
        assert!(!self.is_func());
        if self.is_unbox(&gc.type_env) {
            if self.is_carried_whole(gc) {
                self.parts[0] = gc
                    .builder()
                    .build_insert_value(
                        self.parts[0].into_struct_value(),
                        val,
                        field_idx,
                        "set_field",
                    )
                    .unwrap()
                    .as_basic_value_enum();
                return self;
            }
            // Swap the field's parts in place: split the new field value into its own parts and
            // splice them over the range this field occupies, leaving every other field's parts
            // untouched and never materializing an aggregate.
            let struct_ty = self.ty.get_embedded_type(gc).into_struct_type();
            let (off, cnt) = gc.field_part_range(struct_ty, field_idx);
            let new_parts = gc.value_parts(val.as_basic_value_enum());
            assert_eq!(new_parts.len(), cnt);
            self.parts.splice(off..off + cnt, new_parts);
        } else {
            // When the object is boxed,
            let struct_ty = self.struct_ty(gc);
            self.insert_field_as(gc, struct_ty, field_idx, val);
        }
        self
    }

    /// Insert an `Object` into a field, keeping the value in the part domain: for an unbox object the
    /// source object's parts are spliced straight into the field's range with no aggregate formed on
    /// either side. For a boxed object the field is stored to the heap, where the value must be
    /// materialized. The counterpart of `extract_field_object`.
    pub fn insert_field_object<'m>(
        mut self,
        gc: &mut Generator<'c, 'm>,
        field_idx: u32,
        field: &Object<'c>,
    ) -> Object<'c> {
        assert!(!self.is_func());
        if self.is_unbox(&gc.type_env) {
            if self.is_carried_whole(gc) {
                let val = field.value(gc);
                return self.insert_field(gc, field_idx, val);
            }
            let struct_ty = self.ty.get_embedded_type(gc).into_struct_type();
            let (off, cnt) = gc.field_part_range(struct_ty, field_idx);
            assert_eq!(field.parts().len(), cnt);
            self.parts
                .splice(off..off + cnt, field.parts().iter().copied());
        } else {
            let val = field.value(gc);
            let struct_ty = self.struct_ty(gc);
            self.insert_field_as(gc, struct_ty, field_idx, val);
        }
        self
    }

    /// Store `value` into field `field_idx` of this boxed object, under the struct layout `ty`
    /// rather than the one the object's own type gives. A `#DynamicObject` is written this way:
    /// `ty` is built from the types of the values it captures, which is what puts its fields at
    /// their offsets.
    pub fn insert_field_as<'m, V>(
        &self,
        gc: &mut Generator<'c, 'm>,
        ty: StructType<'c>,
        field_idx: u32,
        value: V,
    ) where
        V: BasicValue<'c>,
    {
        assert!(self.is_box(&gc.type_env));
        let ptr_to_field = self.ptr_to_field_as(gc, ty, field_idx);
        gc.build_store(MemoryRegion::Data, ptr_to_field, value);
    }

    /// The traverser function a `#DynamicObject` carries, which is what drives the lifetimes of the
    /// values it captures: their types vary with the closure, so the object holds its traverser
    /// instead of one generated for its type.
    pub fn extract_trav_from_dynamic<'m>(&self, gc: &mut Generator<'c, 'm>) -> PointerValue<'c> {
        assert!(self.ty.is_dynamic());
        self.extract_field(gc, DYNAMIC_OBJ_TRAVARSER_IDX)
            .into_pointer_value()
    }

    /// Whether this boxed object's pointer is null, which the capture object of a closure that
    /// captures nothing is.
    pub fn is_null<'m>(&self, gc: &mut Generator<'c, 'm>) -> IntValue<'c> {
        assert!(self.is_box(gc.type_env()));
        let ptr = self.value(gc).into_pointer_value();
        gc.builder().build_is_null(ptr, "is_null").unwrap()
    }

    /// The address of field `field_idx` within the heap block of this boxed object, under the
    /// struct layout `ty` rather than the one the object's own type gives.
    pub fn ptr_to_field_as<'m>(
        &self,
        gc: &mut Generator<'c, 'm>,
        ty: StructType<'c>,
        field_idx: u32,
    ) -> PointerValue<'c> {
        assert!(self.is_box(&gc.type_env));
        // A boxed object's own fields begin after its control block, which
        // `Generator::get_refcnt_ptr`, `Generator::get_refcnt_state_ptr` and
        // `build_gep_alloc_offset` address instead. The control block and the fields lie in
        // separate regions of memory, and the tag each access carries rests on that
        // (see `MemoryRegion`).
        assert!(
            field_idx >= BOXED_TYPE_DATA_IDX,
            "field {} of a boxed object lies in its control block",
            field_idx
        );
        let ptr = self.value(gc).into_pointer_value();
        gc.builder()
            .build_struct_gep(ty, ptr, field_idx, "gep2field")
            .unwrap()
    }
}

/// The local variables in scope at the point being generated. Globals are held separately, in
/// `Generator::declared_globals`.
#[derive(Default)]
pub struct Scope<'c> {
    /// Bindings of each name, innermost last: a lookup sees the last one pushed, so a binding
    /// shadows the outer bindings of the same name for as long as it lives.
    data: Map<FullName, Vec<ScopedValue<'c>>>,
}

impl<'c> Scope<'c> {
    /// Bind `var` to `obj`, shadowing whatever the name is bound to until the binding is popped.
    fn push_local(self: &mut Self, var: &FullName, obj: &Object<'c>) {
        // TODO: add assertion that var is local (or change var to Name).
        self.data.entry(var.clone()).or_default().push(ScopedValue {
            accessor: ValueAccessor::Local(obj.clone()),
            retain_on_read: false,
        });
    }

    /// Drop the innermost binding of `var`, revealing the binding it shadowed.
    fn pop_local(&mut self, var: &FullName) {
        // TODO: add assertion that var is local (or change var to Name).
        let bindings = self.data.get_mut(var).unwrap();
        bindings.pop();
        if bindings.is_empty() {
            self.data.remove(var);
        }
    }

    /// The value `var` is currently bound to, which is the innermost of its bindings: a shadowed
    /// binding is seen again once the binding shadowing it is popped.
    pub fn get(&self, var: &FullName) -> ScopedValue<'c> {
        self.data.get(var).unwrap().last().unwrap().clone()
    }
}

/// The state of code generation for one LLVM module: the module being written, where in it the next
/// instruction goes, what is in scope there, and the caches shared across the whole module.
pub struct Generator<'c, 'm> {
    /// The LLVM context every type and value built here belongs to.
    pub context: &'c Context,
    /// The LLVM module being written.
    pub module: &'m Module<'c>,
    /// Stack of builders; the innermost is where instructions are appended. Generating a nested
    /// function pushes a builder of its own and pops it on the way out.
    builders: Arc<RefCell<Vec<Arc<Builder<'c>>>>>,
    /// Stack of local scopes, one per function body being generated. A local name is looked up in
    /// the innermost scope alone.
    scope: Arc<RefCell<Vec<Scope<'c>>>>,
    /// The debug info builder and compile unit, present where the module is built with debug info.
    debug_info: Option<(DebugInfoBuilder<'c>, DICompileUnit<'c>)>,
    /// Stack of debug scopes matching the function bodies being generated. `None` where the code
    /// being generated has no known source, in which case no debug location is emitted.
    debug_scope: Arc<RefCell<Vec<Option<DIScope<'c>>>>>,
    /// Stack of source spans; the innermost is the location instructions are attributed to. `None`
    /// where the code being generated has no known source.
    debug_location: Vec<Option<Span>>,
    /// The value of each global symbol the module has reached so far, by name. A global enters this
    /// map when code generation first asks for it (`get_or_declare_global`), which is also where it
    /// is declared, so the module declares the globals it uses and no others.
    declared_globals: Map<FullName, ScopedValue<'c>>,
    /// The type of every global symbol of the program, by name — every compilation unit's, since a
    /// unit's code calls into the others. It is what a global is declared from on first use.
    global_types: Arc<Map<FullName, Arc<TypeNode>>>,
    /// The names some compilation unit publishes to the linker, over the whole program
    /// (`DividedProgram::published`). A name this module defines and does not hold a copy of is
    /// published exactly when it is in here.
    published_names: Arc<Set<FullName>>,
    /// The functions this module holds a copy of for its own calls, whose home is another unit. A
    /// copy is internal however the original is published, so that a call here reaches the copy and
    /// the linker sees one definition of the name.
    imported: Arc<Set<FullName>>,
    /// The globals a unit other than the one owning them reads. The owner publishes their storage,
    /// their initialization flag and the function computing them, and a reader declares the three
    /// and carries a copy of the accessor alone, so that one value is computed once and every read
    /// of it still inlines. In a `--threaded` build, the reader also defines the thread-local flag its
    /// accessor tests.
    pub(crate) shared_globals: Arc<Set<FullName>>,
    /// Type definitions of the program, used to resolve a Fix type to its layout.
    type_env: TypeEnv,
    /// Layout of the target the module is compiled for: sizes, alignments and struct offsets.
    pub target_data: TargetData,
    /// How many registers of each class the target returns a value in, read once from the module's
    /// triple. `returns_through_out_pointer` needs it for every function type built.
    return_registers: ReturnRegisters,
    /// The convention every Fix lambda in this module is defined and called with, read once from the
    /// module's triple.
    lambda_calling_convention: u32,
    /// Whether the C ABI of the module's target extends a narrow integer at a call, read once from
    /// the module's triple.
    c_abi_extends_narrow_integers: bool,
    /// The configuration the program is being built under.
    pub config: Configuration,
    /// The global constant emitted for each Rust string embedded in the module, keyed by the string,
    /// so that one string is emitted once.
    global_strings: Map<String, GlobalValue<'c>>,
    /// The constant `#ArrayStorage` emitted for each array of elements a literal asks for, keyed by
    /// its name, with the elements it holds, so that literals of equal elements name one storage.
    global_array_storages: Map<String, (ArrayValue<'c>, PointerValue<'c>)>,
    /// Debug type built for each Fix type, so a type is described once and shared across every
    /// reference to it.
    di_type_cache: Map<Arc<TypeNode>, DIType<'c>>,
    /// Placeholder node for each Fix type whose debug type is mid-construction. A reference to the
    /// type reached while building it (as a recursive type refers to itself) resolves to the
    /// placeholder, which is replaced by the finished type once construction completes. Without it,
    /// describing a recursive type would recurse forever.
    di_type_placeholders: Map<Arc<TypeNode>, DIDerivedType<'c>>,
    /// The LLVM struct each Fix type is laid out as. Laying a type out walks every type it is built
    /// from, so a type reached from many places -- a field type repeated across a struct, a struct
    /// nested several levels deep -- would otherwise be laid out once per path that reaches it.
    struct_types: Map<Arc<TypeNode>, StructType<'c>>,
    /// The LLVM type each Fix type takes where it is embedded in another value, kept for the reason
    /// given at `struct_types`.
    embedded_types: Map<Arc<TypeNode>, BasicTypeEnum<'c>>,
    /// The out-pointer buffer of each Fix type returned through one.
    out_pointer_buffers: Map<Arc<TypeNode>, StructType<'c>>,
    /// The RC function whose body is being generated. Set between `enter_rc_function` and
    /// `leave_rc_function`, and `None` everywhere else.
    current_rc_function: Option<CurrentRcFunction<'c>>,
    /// While a builtin op is being generated in develop mode, that op's name and whether it
    /// declared that it applies one of its operands (`BuiltinOp::applies_a_function_operand`).
    /// `None` outside such an op, and outside develop mode, where nothing is checked.
    pub(crate) generating_builtin_op: Option<(String, bool)>,
    /// The `!tbaa` tag of each region of memory, put on every load, store and atomic
    /// read-modify-write the code generator emits.
    tbaa: TbaaTags<'c>,
}

/// The lifetime of the builder `push_builder` pushed. Code generated while it is alive is written
/// through that builder, and dropping it makes the builder underneath current again.
pub struct PopBuilderGuard<'c> {
    /// The stack the builder was pushed onto, shared with the `Generator` that owns it.
    builders: Arc<RefCell<Vec<Arc<Builder<'c>>>>>,
}

impl<'c> Drop for PopBuilderGuard<'c> {
    /// Makes the builder underneath the pushed one current again.
    fn drop(&mut self) {
        self.builders.borrow_mut().pop().unwrap();
    }
}

/// The lifetime of the variable scope `push_scope` pushed. A local bound while it is alive is bound
/// in that scope, and dropping it takes those locals out of scope.
pub struct PopScopeGuard<'c> {
    /// The stack the scope was pushed onto, shared with the `Generator` that owns it.
    scope: Arc<RefCell<Vec<Scope<'c>>>>,
}

impl<'c> Drop for PopScopeGuard<'c> {
    /// Takes the locals bound in the pushed scope out of scope.
    fn drop(&mut self) {
        self.scope.borrow_mut().pop();
    }
}

/// The lifetime of the debug scope `push_debug_scope` pushed. Instructions generated while it is
/// alive belong to that debug scope, and dropping it returns to the debug scope underneath.
pub struct PopDebugScopeGuard<'c> {
    /// The stack the debug scope was pushed onto, shared with the `Generator` that owns it.
    scope: Arc<RefCell<Vec<Option<DIScope<'c>>>>>,
}

impl<'c> Drop for PopDebugScopeGuard<'c> {
    /// Returns to the debug scope underneath the pushed one.
    fn drop(&mut self) {
        self.scope.borrow_mut().pop();
    }
}

/// The name code generation gives the buffer a call's wide result travels in.
pub const OUT_POINTER_BUFFER_NAME: &str = "out@call_lambda";

/// The pointer a call's wide result is written through, and which frame the buffer it names
/// belongs to (see `return_abi`).
///
/// They differ in what the caller may do with the buffer. One it allocated itself, so it reads the
/// result back out of it and bounds how long it holds one. One it inherited names an ancestor's
/// buffer, which outlives this frame: forwarded to a tail call, its contents are the ancestor's to
/// take; lent to any other call, this function reads the result back and later writes its own
/// result over it.
#[derive(Clone, Copy)]
enum OutPointer<'c> {
    /// A buffer this function allocated in its entry block.
    Own(PointerValue<'c>),
    /// This function's own out-pointer, forwarded to a call in tail position.
    Inherited(PointerValue<'c>),
    /// This function's own out-pointer, lent to a call in another position whose result has this
    /// function's result type.
    ///
    /// The buffer holds nothing this function still needs: its in-out parameter, if it has one, is
    /// read out of the buffer on entry (see `enter_rc_function`), before any call is made, and its
    /// own result is written there only as it returns.
    Lent(PointerValue<'c>),
}

impl<'c> OutPointer<'c> {
    /// The pointer to pass the call, whichever frame the buffer belongs to.
    fn ptr(&self) -> PointerValue<'c> {
        match self {
            OutPointer::Own(ptr) | OutPointer::Inherited(ptr) | OutPointer::Lent(ptr) => *ptr,
        }
    }
}

/// What code generation in the body of an RC function needs to know about that function.
struct CurrentRcFunction<'c> {
    /// The name the function is defined and called under.
    name: FullName,
    /// The LLVM function the body is generated into.
    function: FunctionValue<'c>,
    /// The Fix type of the function's result.
    result_ty: Arc<TypeNode>,
    /// Where a self tail call goes instead of calling, for a func with an in-out parameter (see
    /// `Generator::in_out_param_index`): the block after the entry, and the phis there that carry
    /// the parts of every parameter in order.
    ///
    /// A self tail call of any other function passes its arguments as parts, and LLVM's
    /// `tailcallelim` turns it into a loop carrying them. An in-out argument travels through the
    /// buffer instead, so the loop `tailcallelim` makes would store it to the buffer and load it
    /// back on every turn.
    ///
    /// A call names the function it calls only when that function is a func, so the body of a
    /// closure never calls itself by name and gets no loop.
    self_tail_call_loop: Option<(BasicBlock<'c>, Vec<PhiValue<'c>>)>,
}

impl<'c, 'm> Generator<'c, 'm> {
    /// The `#ArrayStorage` of elements of type `elem_ty` holding `elements`, emitted as a constant in
    /// the program's data.
    ///
    /// Its control block says `RefcntState::GLOBAL`, which takes the object out of reference counting
    /// altogether: it is never retained, released nor freed, and every check of whether it is uniquely
    /// held answers no, so a write to one of its elements copies it first. That is what lets it sit in
    /// read-only memory, and what keeps `AllocOffset` at zero — nothing ever steps back from the object
    /// to the base of what holds it.
    ///
    /// A storage wide enough for the heap to align starts its elements on `ARRAY_BUF_ALIGNMENT` here
    /// too: the constant carries padding ahead of the control block, which puts the elements on the
    /// boundary.
    ///
    /// The storage is named after `elem_ty` and `contents`, and the program keeps one storage of
    /// each name: a compilation unit defines a name once, and the linker keeps one of the
    /// definitions the units make of it. A unit therefore defines the storage it reads, so that
    /// LLVM sees the elements, without the program carrying one copy per unit.
    ///
    /// # Arguments
    /// * `elem_ty` - The type of the elements, which holds no boxed part.
    /// * `elements` - The elements, each of the type `elem_ty` is embedded as.
    /// * `contents` - What the elements are made from, such as the literals written: two calls with
    ///   equal `elem_ty` and `contents` pass equal `elements`.
    pub fn add_global_array_storage(
        &mut self,
        elem_ty: &Arc<TypeNode>,
        elements: ArrayValue<'c>,
        contents: &HashSource,
    ) -> PointerValue<'c> {
        // The field the storage itself sits in; the padding is the field ahead of it.
        const STORAGE_IDX: u32 = 1;

        assert!(
            elem_ty.is_fully_unboxed(self.type_env()),
            "a constant `#ArrayStorage` holds `{}`, which has a boxed part that reference counting \
             would never release",
            elem_ty.to_string()
        );
        let mut name_source = contents.clone();
        name_source.push_text(&elem_ty.to_string());
        let name = format!("GlobalArrayStorage#{}", name_source.finish());
        if let Some((defined_elements, ptr)) = self.global_array_storages.get(&name) {
            assert!(
                *defined_elements == elements,
                "two constant `#ArrayStorage`s of `{}` named `{}` hold different elements",
                elem_ty.to_string(),
                name
            );
            return *ptr;
        }
        let context = self.context;

        // The bytes the heap lays ahead of the elements, read off the type the heap builds.
        let header_size = make_array_storage_ty(elem_ty.clone())
            .get_object_type(&vec![], self.type_env())
            .element_buffer_layout(self)
            .header_size;
        let sizeof = header_size + self.target_data.get_abi_size(&elements.get_type());
        let is_aligned = array_storage_is_aligned(sizeof);
        let padding = if is_aligned {
            array_storage_buf_padding(header_size)
        } else {
            0
        };

        let control_block = control_block_type(self).const_named_struct(
            &ControlBlockField::ALL
                .iter()
                .map(|field| {
                    let value = match field {
                        ControlBlockField::Refcnt => 1,
                        ControlBlockField::RefcntState => RefcntState::GLOBAL.value() as u64,
                        ControlBlockField::AllocOffset => 0,
                    };
                    field.ty(context).const_int(value, false).into()
                })
                .collect::<Vec<BasicValueEnum<'c>>>(),
        );
        let storage = context.const_struct(&[control_block.into(), elements.into()], false);
        // The code reading the elements finds them `header_size` bytes into the storage, where the
        // heap puts them.
        assert_eq!(
            self.target_data
                .offset_of_element(&storage.get_type(), STORAGE_BUF_IDX),
            Some(header_size),
            "a constant `#ArrayStorage` of `{}` lays its elements out where the heap does not",
            elem_ty.to_string()
        );
        let padded_storage = context.const_struct(
            &[
                context
                    .i8_type()
                    .const_array(&vec![context.i8_type().const_zero(); padding as usize])
                    .into(),
                storage.into(),
            ],
            false,
        );
        // LLVM decides where the storage sits in the padded constant, and the elements start
        // `header_size` bytes into the storage. The alignment declared below is a claim about those
        // elements, so it holds only where those two together put them on the boundary.
        if is_aligned {
            let buf_offset = self
                .target_data
                .offset_of_element(&padded_storage.get_type(), STORAGE_IDX)
                .expect("the padded constant holds the storage after the padding")
                + header_size;
            assert_eq!(
                buf_offset % ARRAY_BUF_ALIGNMENT,
                0,
                "a global `#ArrayStorage` of {} bytes starts its elements {} bytes into the constant, off the {}-byte boundary",
                sizeof,
                buf_offset,
                ARRAY_BUF_ALIGNMENT
            );
        }
        let global = self
            .module
            .add_global(padded_storage.get_type(), None, &name);
        global.set_initializer(&padded_storage);
        global.set_constant(true);
        global.set_unnamed_addr(true);
        // Every unit reading the storage defines it, and the linker keeps one definition of the
        // name. A COMDAT group of its own lets the linker drop the others' bytes as well; Mach-O has
        // no COMDAT, and its linker folds the weak definitions of one name by itself.
        global.set_linkage(Linkage::LinkOnceODR);
        // Hidden keeps the name inside the program, which lets the code address the storage as
        // directly as it addresses an internal constant.
        global.set_visibility(GlobalVisibility::Hidden);
        if !target_is_darwin(&self.module.get_triple().as_str().to_string_lossy()) {
            global.set_comdat(self.module.get_or_insert_comdat(&name));
        }
        // A definition the linker may replace from another unit keeps the alignment it is given,
        // where LLVM raises an internal one to the type's preferred alignment, so it is given that.
        global.set_alignment(if is_aligned {
            ARRAY_BUF_ALIGNMENT as u32
        } else {
            self.target_data.get_preferred_alignment_of_global(&global)
        });
        // A constant address, so that every place naming this storage names the same one without an
        // instruction of its own.
        let i32_ty = context.i32_type();
        let ptr = unsafe {
            global.as_pointer_value().const_in_bounds_gep(
                padded_storage.get_type(),
                &[
                    i32_ty.const_zero(),
                    i32_ty.const_int(STORAGE_IDX as u64, false),
                ],
            )
        };
        self.global_array_storages.insert(name, (elements, ptr));
        ptr
    }

    /// The module-level constant holding `s` as a null-terminated string. One constant is created
    /// per distinct string, and every later call for that string returns it again.
    pub fn add_global_string(&mut self, s: &str) -> GlobalValue<'c> {
        if let Some(val) = self.global_strings.get(s) {
            return val.clone();
        }
        let gv = self
            .builder()
            .build_global_string_ptr(s, "global_string")
            .unwrap();
        self.global_strings.insert(s.to_string(), gv);
        gv
    }

    /// A stack slot holding a value of `ty`, allocated in the entry block of the function being
    /// generated so that the allocation happens once however often control reaches the code asking
    /// for it. The builder is left where it stood.
    pub fn build_alloca_at_entry<T: BasicType<'c>>(
        &mut self,
        ty: T,
        name: &str,
    ) -> PointerValue<'c> {
        let current_bb = self.builder().get_insert_block().unwrap();
        let first_bb = self.current_function().get_first_basic_block().unwrap();
        match first_bb.get_first_instruction() {
            Some(first_inst) => self.builder().position_before(&first_inst),
            None => self.builder().position_at_end(first_bb),
        }
        let ptr = self.builder().build_alloca(ty, name).unwrap();
        self.builder().position_at_end(current_bb);
        self.reset_debug_location();
        ptr
    }

    /// State that the allocation `ptr` names begins to hold a value here.
    ///
    /// An allocation LLVM is told nothing about holds a value for the whole of the function that
    /// makes it. What it holds then has to survive everything that follows, so a function that
    /// fills it again on every turn of a loop carries its contents from one turn into the next.
    fn build_lifetime_start(&self, ptr: PointerValue<'c>) {
        self.build_lifetime_marker("llvm.lifetime.start", ptr);
    }

    /// State that the allocation `ptr` names stops holding the value it held.
    ///
    /// This closes what `build_lifetime_start` opened: the memory holds a value between the two,
    /// and holds nothing outside them.
    fn build_lifetime_end(&self, ptr: PointerValue<'c>) {
        self.build_lifetime_marker("llvm.lifetime.end", ptr);
    }

    /// Emit the lifetime intrinsic `intrinsic_name` over the allocation at `ptr`.
    ///
    /// The marker covers the whole of that allocation, which is what the `alloca` naming `ptr`
    /// reserved.
    fn build_lifetime_marker(&self, intrinsic_name: &str, ptr: PointerValue<'c>) {
        assert!(
            ptr.as_instruction()
                .is_some_and(|inst| inst.get_opcode() == InstructionOpcode::Alloca),
            "`{}` bounds an allocation, and `{:?}` is not one",
            intrinsic_name,
            ptr
        );
        let ptr_ty = self.context.ptr_type(AddressSpace::from(0));
        let func = self.intrinsic_function(intrinsic_name, &[ptr_ty.into()]);
        self.builder().build_call(func, &[ptr.into()], "").unwrap();
    }

    /// The declaration of the LLVM intrinsic `name` in this module, instantiated at `overload_tys`.
    ///
    /// An overloaded intrinsic names one function per instantiation, so the types it is overloaded
    /// on decide which of them this is; an intrinsic that takes none is asked for with an empty
    /// list. LLVM knows the intrinsics by name, so a name it does not know is a mistake in the
    /// compiler rather than in the program being compiled.
    pub(crate) fn intrinsic_function(
        &self,
        name: &str,
        overload_tys: &[BasicTypeEnum<'c>],
    ) -> FunctionValue<'c> {
        let intrinsic = Intrinsic::find(name).unwrap_or_else(|| panic!("LLVM has no `{}`", name));
        intrinsic
            .get_declaration(&self.module, overload_tys)
            .unwrap_or_else(|| panic!("LLVM cannot declare `{}` at the types given", name))
    }

    /// The type definitions of the program, which a Fix type is resolved to its layout through.
    pub fn type_env(&self) -> &TypeEnv {
        &self.type_env
    }

    /// The LLVM struct a value of `ty` is laid out as.
    pub fn struct_type_of(&mut self, ty: &Arc<TypeNode>) -> StructType<'c> {
        if let Some(struct_ty) = self.struct_types.get(ty) {
            return *struct_ty;
        }
        let object_ty = ty_to_object_ty(ty, &vec![], self.type_env());
        let struct_ty = object_ty.to_struct_type(self);
        self.assert_storage_answers_agree(ty, struct_ty.into());
        self.struct_types.insert(ty.clone(), struct_ty);
        struct_ty
    }

    /// Asserts that `TypeNode::occupies_no_storage`, which answers on the Fix type, says what LLVM
    /// says of `llvm_ty`, the type a value of `ty` is laid out as.
    ///
    /// A capture the two disagree about is left out of the closure that carried it while its reader
    /// still reads the slot, so the two parting is a miscompilation with no diagnostic. The walk
    /// costs what laying the type out costs, and the two callers lay each type out once, so this
    /// runs under `develop_mode` and the test suite is what asks it.
    fn assert_storage_answers_agree(&self, ty: &Arc<TypeNode>, llvm_ty: BasicTypeEnum<'c>) {
        if !self.config.develop_mode {
            return;
        }
        let fix_says = occupies_no_storage(ty, self.type_env());
        let llvm_says = self.is_zero_sized(llvm_ty);
        assert_eq!(
            fix_says,
            llvm_says,
            "`{}` occupies {} storage as a Fix type and {} as an LLVM type",
            ty.to_string(),
            if fix_says { "no" } else { "some" },
            if llvm_says { "none" } else { "some" },
        );
    }

    /// The LLVM type a value of `ty` takes where it is embedded in another value: the struct it is
    /// laid out as when it is unboxed, a pointer when it is boxed.
    pub fn embedded_type_of(&mut self, ty: &Arc<TypeNode>) -> BasicTypeEnum<'c> {
        if let Some(embedded_ty) = self.embedded_types.get(ty) {
            return *embedded_ty;
        }
        let object_ty = ty_to_object_ty(ty, &vec![], self.type_env());
        let embedded_ty = object_ty.to_embedded_type(self);
        self.assert_storage_answers_agree(ty, embedded_ty);
        self.embedded_types.insert(ty.clone(), embedded_ty);
        embedded_ty
    }

    /// The buffer a lambda returning `ret_ty` writes its result through, as the flat struct of the
    /// parts the result would otherwise have been returned in.
    ///
    /// The struct is named after the type, so the module writes the parts out once, at the name's
    /// definition. An anonymous struct is written out in full at every instruction that names it,
    /// and the buffer is named by one instruction per part at both ends of a call, which puts the
    /// module's text in the square of the part count.
    pub fn out_pointer_buffer_type(
        &mut self,
        ret_ty: &Arc<TypeNode>,
        part_tys: &[BasicTypeEnum<'c>],
    ) -> StructType<'c> {
        if let Some(buf_ty) = self.out_pointer_buffers.get(ret_ty) {
            let buf_ty = *buf_ty;
            // One buffer serves every writer and reader of a type's result, so they must all name
            // the same parts; disagreeing lists would put the two ends of a call at different
            // offsets. Checked under develop mode (the unit tests).
            if self.config.develop_mode {
                assert_eq!(
                    buf_ty.get_field_types().as_slice(),
                    part_tys,
                    "`{}` reached its out-pointer buffer with two different part lists",
                    ret_ty.to_string()
                );
            }
            return buf_ty;
        }
        let buf_ty = self
            .context
            .opaque_struct_type(&format!("out.{}", ret_ty.to_string()));
        buf_ty.set_body(part_tys, false);
        self.out_pointer_buffers.insert(ret_ty.clone(), buf_ty);
        buf_ty
    }

    /// The number of bytes a value of `ty` occupies on the target, padding included.
    pub fn sizeof(&mut self, ty: &dyn AnyType<'c>) -> u64 {
        self.target_data.get_bit_size(ty) / 8
    }

    /// The minimum alignment required to store or load a value of this type; an empty aggregate is 1.
    pub fn abi_alignment(&mut self, ty: &dyn AnyType<'c>) -> u64 {
        self.target_data.get_abi_alignment(ty) as u64
    }

    /// The number of bytes a pointer occupies on the target. It agrees with
    /// `pointer_bits_of_target`, which gives `CNumericTypes::of_target` the width of `size_t`
    /// before any module exists.
    pub fn ptr_size(&mut self) -> u64 {
        let ptr_ty = self.context.ptr_type(AddressSpace::from(0));
        let ptr_bits = self.target_data.get_bit_size(&ptr_ty);
        let triple = self
            .module
            .get_triple()
            .as_str()
            .to_string_lossy()
            .to_string();
        assert_eq!(
            ptr_bits as usize,
            pointer_bits_of_target(&triple),
            "the data layout and `pointer_bits_of_target` disagree on the width of a pointer on {}",
            triple
        );
        ptr_bits / 8
    }

    /// The C type `size_t` of the target, an unsigned integer as wide as a pointer, which the C
    /// allocator takes its sizes in.
    pub fn size_t_type(&self) -> IntType<'c> {
        self.context.ptr_sized_int_type(&self.target_data, None)
    }

    /// An empty LLVM module called `name`, carrying the triple and data layout of `target_machine`
    /// so that the types built in it get that target's sizes, alignments and offsets.
    pub fn create_module(
        name: &str,
        ctx: &'c Context,
        target_machine: &TargetMachine,
    ) -> Module<'c> {
        let module = ctx.create_module(name);
        module.set_triple(&target_machine.get_triple());
        module.set_data_layout(&target_machine.get_target_data().get_data_layout());
        module
    }

    /// The state for generating `module`, holding one empty builder and one empty scope, with the
    /// return ABI and calling convention read from the module's target triple.
    ///
    /// # Arguments
    /// * `global_types` — the type of every global symbol of the program, which a global is
    ///   declared from the first time this module reaches it.
    /// * `published_names` — the names some compilation unit publishes to the linker, over the
    ///   whole program.
    /// * `imported` — the names whose home is another unit and which this module holds a copy of
    ///   for its own calls.
    /// * `shared_globals` — the globals a unit other than the one owning them reads.
    pub fn new(
        ctx: &'c Context,
        module: &'m Module<'c>,
        target_data: TargetData,
        config: Configuration,
        type_env: TypeEnv,
        global_types: Arc<Map<FullName, Arc<TypeNode>>>,
        published_names: Arc<Set<FullName>>,
        imported: Arc<Set<FullName>>,
        shared_globals: Arc<Set<FullName>>,
    ) -> Self {
        let triple = module.get_triple().as_str().to_string_lossy().to_string();
        let gc = Self {
            context: ctx,
            module,
            builders: Arc::new(RefCell::new(vec![Arc::new(ctx.create_builder())])),
            scope: Arc::new(RefCell::new(vec![Default::default()])),
            debug_scope: Arc::new(RefCell::new(vec![])),
            debug_info: Default::default(),
            debug_location: vec![],
            declared_globals: Default::default(),
            global_types,
            published_names,
            imported,
            shared_globals,
            type_env,
            target_data: target_data,
            return_registers: return_registers_of_target(&triple),
            lambda_calling_convention: lambda_calling_convention_of_target(&triple),
            c_abi_extends_narrow_integers: c_abi_extends_narrow_integers(&triple),
            config,
            global_strings: Map::default(),
            global_array_storages: Map::default(),
            di_type_cache: Map::default(),
            di_type_placeholders: Map::default(),
            struct_types: Map::default(),
            embedded_types: Map::default(),
            out_pointer_buffers: Map::default(),
            current_rc_function: None,
            generating_builtin_op: None,
            tbaa: TbaaTags::new(ctx),
        };
        gc
    }

    /// Opens the debug information of this module: the builder every debug entity is emitted
    /// through, and the compilation unit they all belong to, whose directory is the one the build
    /// runs in.
    pub fn create_debug_info(&mut self) {
        let debug_metadata_version = self.context.i32_type().const_int(3, false);
        self.module.add_basic_value_flag(
            "Debug Info Version",
            FlagBehavior::Warning,
            debug_metadata_version,
        );
        // The compilation directory reaches the generated code here alone, which
        // `Configuration::object_generation_hash` rests on: it covers the directory for a build
        // with debug information and leaves it out of the key of any other build.
        let compilation_directory = self.config.compilation_directory.clone();
        let (dib, dicu) = self.module.create_debug_info_builder(
            true,
            DWARFSourceLanguage::C,
            "NA",
            compilation_directory.to_str().unwrap(),
            "fix",
            false,
            "",
            0,
            "",
            DWARFEmissionKind::Full,
            0,
            false,
            false,
            "",
            "",
        );
        self.debug_info = Some((dib, dicu));
    }

    /// The builder instructions are appended through, which is the innermost one pushed.
    pub fn builder(&self) -> Arc<Builder<'c>> {
        self.builders.borrow().last().unwrap().clone()
    }

    /// Emit a load of `ty` from `ptr`, an access into `region`, naming the loaded value `name` in
    /// the emitted code.
    pub fn build_load<T: BasicType<'c>>(
        &self,
        region: MemoryRegion,
        ty: T,
        ptr: PointerValue<'c>,
        name: &str,
    ) -> BasicValueEnum<'c> {
        let loaded = self.builder().build_load(ty, ptr, name).unwrap();
        self.tbaa.tag_access(
            loaded
                .as_instruction_value()
                .expect("a load is an instruction"),
            region,
        );
        loaded
    }

    /// Emit a load of `ty` from `ptr` under `ordering`, an access into `region`, naming the loaded
    /// value `name` in the emitted code. A `None` ordering gives the plain load `build_load` emits.
    pub fn build_load_ordered<T: BasicType<'c>>(
        &self,
        region: MemoryRegion,
        ty: T,
        ptr: PointerValue<'c>,
        ordering: Option<AtomicOrdering>,
        name: &str,
    ) -> BasicValueEnum<'c> {
        let loaded = self.build_load(region, ty, ptr, name);
        if let Some(ordering) = ordering {
            loaded
                .as_instruction_value()
                .expect("a load is an instruction")
                .set_atomic_ordering(ordering)
                .expect("a load takes an atomic ordering");
        }
        loaded
    }

    /// Emit a store of `value` through `ptr`, an access into `region`, and return the store.
    pub fn build_store<V: BasicValue<'c>>(
        &self,
        region: MemoryRegion,
        ptr: PointerValue<'c>,
        value: V,
    ) -> InstructionValue<'c> {
        let store = self.builder().build_store(ptr, value).unwrap();
        self.tbaa.tag_access(store, region);
        store
    }

    /// Emit an atomic read-modify-write of `value` through `ptr` under `ordering`, an access into
    /// `region`, and yield the value the location held before it.
    pub fn build_atomicrmw(
        &self,
        region: MemoryRegion,
        operation: AtomicRMWBinOp,
        ptr: PointerValue<'c>,
        value: IntValue<'c>,
        ordering: AtomicOrdering,
    ) -> IntValue<'c> {
        let old = self
            .builder()
            .build_atomicrmw(operation, ptr, value, ordering)
            .unwrap();
        self.tbaa.tag_access(
            old.as_instruction_value()
                .expect("an atomic read-modify-write is an instruction"),
            region,
        );
        old
    }

    /// Write the code that follows through a builder of its own, so that generating a nested
    /// function leaves the position of the code around it as it was. The returned guard makes the
    /// builder underneath current again when it is dropped.
    pub fn push_builder(&mut self) -> PopBuilderGuard<'c> {
        self.builders
            .borrow_mut()
            .push(Arc::new(self.context.create_builder()));
        PopBuilderGuard {
            builders: self.builders.clone(),
        }
    }

    /// The function `name` of this module, defined with internal linkage by the first request for
    /// it. That request computes the function's type with `fn_ty` and lets `build_body` write the
    /// body, starting at the entry block and through a builder of its own; `build_body` writes the
    /// returns. Every later request returns the function already defined, so `build_body` runs once
    /// per module.
    pub fn get_or_define_internal_function(
        &mut self,
        name: &str,
        fn_ty: impl FnOnce(&mut Self) -> FunctionType<'c>,
        build_body: impl FnOnce(&mut Self, FunctionValue<'c>),
    ) -> FunctionValue<'c> {
        if let Some(func) = self.module.get_function(name) {
            return func;
        }
        let fn_ty = fn_ty(self);
        let func = self
            .module
            .add_function(name, fn_ty, Some(Linkage::Internal));
        let _builder_guard = self.push_builder();
        let entry_bb = self.context.append_basic_block(func, "entry");
        self.builder().position_at_end(entry_bb);
        build_body(self, func);
        func
    }

    /// Register `function` as what this module reads the global `name`, of Fix type `ty`, through:
    /// the lambda itself for a func global, and the accessor function for any other. A name
    /// registered twice aborts the compiler, since the second registration would decide which of
    /// two definitions every later read reaches.
    pub fn add_global_object(
        &mut self,
        name: FullName,
        function: FunctionValue<'c>,
        ty: Arc<TypeNode>,
    ) {
        if self.declared_globals.contains_key(&name) {
            panic_with_msg(&format!("Duplicate symbol: {}", name.to_string()));
        } else {
            // A boxed global is moved out when read, so it needs no retain; an unboxed global keeps
            // its own reference, so reading it retains its boxed subobjects.
            let retain_on_read = !ty.is_box(self.type_env());
            self.declared_globals.insert(
                name.clone(),
                ScopedValue {
                    accessor: ValueAccessor::Global(function, ty),
                    retain_on_read,
                },
            );
        }
    }

    /// Open the scope the locals of a function body being generated are bound in. A local name is
    /// looked up in the innermost scope alone, so a body sees its own locals and the globals. The
    /// returned guard closes the scope when it is dropped.
    pub fn push_scope(&mut self) -> PopScopeGuard<'c> {
        self.scope.borrow_mut().push(Default::default());
        PopScopeGuard {
            scope: self.scope.clone(),
        }
    }

    /// Enters `scope` as the debug scope the code generated from here on belongs to, carrying no
    /// source location inside it yet. The returned guard leaves the scope when it is dropped.
    pub fn push_debug_scope(&mut self, scope: Option<DIScope<'c>>) -> PopDebugScopeGuard<'c> {
        self.debug_scope.borrow_mut().push(scope);
        self.push_debug_location(None);
        PopDebugScopeGuard {
            scope: self.debug_scope.clone(),
        }
    }

    /// The debug scope the code being generated belongs to. It is `None` where that code has no
    /// known source, and instructions generated there carry no debug location.
    pub fn debug_scope(&self) -> Option<DIScope<'c>> {
        flatten_opt(self.debug_scope.borrow().last().cloned())
    }

    /// The value `var` names: its innermost local binding, or the global of that name, which the
    /// module declares here if it has not reached it yet.
    pub fn get_scoped_value(&mut self, var: &FullName) -> ScopedValue<'c> {
        if var.is_local() {
            self.scope.borrow().last().unwrap().get(var)
        } else {
            self.get_or_declare_global(var)
        }
    }

    /// The value the global `var` is reached through, declared here on the module's first use of it.
    /// Declaring on use is what keeps a module's declarations to the globals its code reaches: the
    /// program's globals number in the hundreds and a module calls a handful of them.
    fn get_or_declare_global(&mut self, var: &FullName) -> ScopedValue<'c> {
        if let Some(value) = self.declared_globals.get(var).cloned() {
            return value;
        }
        self.declare_program_global(var)
            .unwrap_or_else(|| panic!("global not found in codegen: `{}`", var.to_string()));
        self.declared_globals[var].clone()
    }

    /// The object `name` is bound to, handed over as it stands: the reference counts are left
    /// untouched, so the caller owns whatever reference the binding already carried.
    pub fn get_scoped_obj_noretain(&mut self, var: &FullName) -> Object<'c> {
        self.get_scoped_value(var).accessor.get(self)
    }

    /// The Fix type of the value `var` is bound to. Reading the type generates no code, so an
    /// operation can ask it before it decides how to read the value.
    pub fn get_scoped_type(&mut self, var: &FullName) -> Arc<TypeNode> {
        self.get_scoped_value(var).accessor.ty()
    }

    /// The object `var` is bound to, as a reference the caller owns.
    ///
    /// Reading a value whose `retain_on_read` is set retains its boxed subobjects, which is what an
    /// unboxed global asks for: the global keeps its own reference, so a read hands out another one.
    /// Those subobjects are global, so the retain counts nothing and development mode checks that
    /// they are. Every other read is plain.
    pub fn get_scoped_obj(&mut self, var: &FullName) -> Object<'c> {
        let val = self.get_scoped_value(var);
        let obj = val.accessor.get(self);
        if val.retain_on_read {
            let one = self.context.i64_type().const_int(1, false);
            // The subobjects of an unboxed global are marked global, so the retain counts nothing.
            self.build_retain(obj.clone(), one, RcState::Global);
        }
        obj
    }

    /// The value of field `field_idx` of the object `var` is bound to, read the way
    /// `get_scoped_obj` reads it.
    pub fn get_scoped_obj_field(
        self: &mut Self,
        var: &FullName,
        field_idx: u32,
    ) -> BasicValueEnum<'c> {
        let obj = self.get_scoped_obj(var);
        obj.extract_field(self, field_idx)
    }

    /// Bind `var` to `obj` in the innermost scope, shadowing any binding `var` already has there.
    pub fn scope_push(self: &mut Self, var: &FullName, obj: &Object<'c>) {
        self.scope
            .borrow_mut()
            .last_mut()
            .unwrap()
            .push_local(var, obj)
    }

    /// Drop the innermost binding of `var`, revealing the binding it shadowed.
    pub fn scope_pop(self: &mut Self, var: &FullName) {
        self.scope.borrow_mut().last_mut().unwrap().pop_local(var);
    }

    /// The address of `field` in the control block of the boxed object at `obj_ptr`.
    pub fn get_control_block_field_ptr(
        &self,
        obj_ptr: PointerValue<'c>,
        field: ControlBlockField,
    ) -> PointerValue<'c> {
        self.builder()
            .build_struct_gep(
                control_block_type(self),
                obj_ptr,
                field.index(),
                field.pointer_name(),
            )
            .unwrap()
    }

    /// The pointer to the reference count in the control block of the boxed object at `obj_ptr`.
    pub fn get_refcnt_ptr(&self, obj_ptr: PointerValue<'c>) -> PointerValue<'c> {
        self.get_control_block_field_ptr(obj_ptr, ControlBlockField::Refcnt)
    }

    /// Whether the object's reference count is one, read in the current block.
    ///
    /// `acquire` makes the load an acquire one, which is what an object in the threaded state needs:
    /// the writes a unique answer licences must be ordered after the reads the other holders did
    /// before releasing the object. Keep the acquire on the load itself: ThreadSanitizer draws no
    /// happens-before edge from a standalone `fence acquire`, so an acquire moved into one leaves
    /// the code correct while making the race detector report the writes that follow as racing.
    ///
    /// `name_suffix` distinguishes the emitted values from those of the other counts a function
    /// reads.
    fn build_is_refcnt_one(
        &mut self,
        obj_ptr: PointerValue<'c>,
        acquire: bool,
        name_suffix: &str,
    ) -> IntValue<'c> {
        let ptr_to_refcnt = self.get_refcnt_ptr(obj_ptr);
        let refcnt = self
            .build_load_ordered(
                MemoryRegion::Refcnt,
                refcnt_type(self.context),
                ptr_to_refcnt,
                acquire.then_some(AtomicOrdering::Acquire),
                &format!("refcnt{}", name_suffix),
            )
            .into_int_value();
        let one = refcnt_type(self.context).const_int(1, false);
        self.builder()
            .build_int_compare(
                IntPredicate::EQ,
                refcnt,
                one,
                &format!("is_unique{}", name_suffix),
            )
            .unwrap()
    }

    /// Branch on whether `value` is uniquely owned, returning the block for each answer. The
    /// reference count read is the value's own, or for an array, its storage's.
    ///
    /// A global object is never unique, so the count is read only after the state says the object
    /// is local. Where `state` says so already, the state is not read and the global case does not
    /// exist — the check becomes the comparison against one alone.
    ///
    /// `check` says what the check is for, which decides whether the uniqueness trace counts it
    /// (`build_uniqueness_fingerprint`).
    pub fn build_branch_by_is_unique(
        self: &mut Generator<'c, 'm>,
        value: &Object<'c>,
        state: RcState,
        check: UniquenessCheck<'c>,
    ) -> (BasicBlock<'c>, BasicBlock<'c>) {
        let current_func = self.current_function();
        let obj_ptr = if value.ty.is_array() {
            get_array_storage(self, value)
                .value(self)
                .into_pointer_value()
        } else {
            value.value(self).into_pointer_value()
        };
        let fingerprint = match check {
            UniquenessCheck::Write(replaced) => self.build_uniqueness_fingerprint(value, replaced),
            UniquenessCheck::Question => None,
        };

        let unique_bb = self.context.append_basic_block(current_func, "unique_bb");
        let shared_bb = self.context.append_basic_block(current_func, "shared_bb");
        // The block a local or threaded object found shared jumps to. A build tracing uniqueness
        // counts that answer here, apart from a global object's, and then jumps on to `shared_bb`.
        let found_shared_bb = if fingerprint.is_some() {
            self.context
                .append_basic_block(current_func, "found_shared_bb")
        } else {
            shared_bb
        };

        // Branch by refcnt_state.
        let (local_bb, threaded_bb, global_bb) = self.build_branch_by_refcnt_state(obj_ptr, state);

        // Implement local_bb.
        self.builder().position_at_end(local_bb);
        // Jump to shared_bb if refcnt > 1.
        let is_unique = self.build_is_refcnt_one(obj_ptr, false, "");
        self.builder()
            .build_conditional_branch(is_unique, unique_bb, found_shared_bb)
            .unwrap();

        // Implement threaded_bb.
        if let Some(threaded_bb) = threaded_bb {
            let unique_threaded_bb = self
                .context
                .append_basic_block(current_func, "unique_threaded_bb");

            self.builder().position_at_end(threaded_bb);
            // Jump to shared_bb if refcnt > 1.
            let is_unique = self.build_is_refcnt_one(obj_ptr, true, "");
            self.builder()
                .build_conditional_branch(is_unique, unique_threaded_bb, found_shared_bb)
                .unwrap();

            // Implement unique_threaded_bb.
            self.builder().position_at_end(unique_threaded_bb);
            // A unique object has one holder, so its count is updated without atomics. Marking
            // rests on this too: `build_mark_boxed_with` ends its traversal at an object carrying
            // the mark, and a threaded object is returned to the local state here before a write
            // in place gives it a child of its own.
            self.set_refcnt_state(obj_ptr, RefcntState::LOCAL);
            // And jump to unique_bb.
            self.builder()
                .build_unconditional_branch(unique_bb)
                .unwrap();
        }

        // Implement global_bb.
        if let Some(global_bb) = global_bb {
            self.builder().position_at_end(global_bb);
            self.build_trace_uniqueness(fingerprint, TracedAnswer::Global);
            // Jump to shared_bb.
            self.builder()
                .build_unconditional_branch(shared_bb)
                .unwrap();
        }

        if fingerprint.is_some() {
            self.builder().position_at_end(found_shared_bb);
            self.build_trace_uniqueness(fingerprint, TracedAnswer::Shared);
            self.builder()
                .build_unconditional_branch(shared_bb)
                .unwrap();
        }
        // Count the unique answer at the head of its block, which the caller goes on to fill.
        self.builder().position_at_end(unique_bb);
        self.build_trace_uniqueness(fingerprint, TracedAnswer::Unique);

        (unique_bb, shared_bb)
    }

    /// Load the object's reference-count state and branch on it, returning the block to emit each
    /// case in: the local one, the threaded one (only in a threaded build), and the global one.
    ///
    /// Where `state` says the object is known local, no state is loaded and no branch is built: the
    /// local case is emitted in the current block and the other two blocks do not exist.
    pub fn build_branch_by_refcnt_state(
        self: &mut Generator<'c, 'm>,
        obj_ptr: PointerValue<'c>,
        state: RcState,
    ) -> (
        BasicBlock<'c>,
        Option<BasicBlock<'c>>,
        Option<BasicBlock<'c>>,
    ) {
        if !state.dispatches() {
            self.build_assert_refcnt_state_local(obj_ptr);
            // The caller is positioned where the operation goes, which is where its local case goes.
            return (self.builder().get_insert_block().unwrap(), None, None);
        }
        // Load refcnt_state.
        let current_func = self.current_function();
        let refcnt_state = self.build_load_refcnt_state(obj_ptr, "refcnt_state");

        // Add three basic blocks.
        let local_bb = self.context.append_basic_block(current_func, "local_bb");
        let mut threaded_bb: Option<BasicBlock<'_>> = None;
        let global_bb = self.context.append_basic_block(current_func, "global_bb");

        if !self.config.threaded {
            // In single-threaded program,

            // Check refcnt_state and jump to local_bb if the object is local.
            let is_refcnt_state_local = self.build_compare_refcnt_state(
                refcnt_state,
                IntPredicate::EQ,
                RefcntState::LOCAL,
                "is_refcnt_state_local",
            );
            self.builder()
                .build_conditional_branch(is_refcnt_state_local, local_bb, global_bb)
                .unwrap();
        } else {
            // In multi-threaded program,
            threaded_bb = Some(self.context.append_basic_block(current_func, "threaded_bb"));
            let threaded_bb = threaded_bb.unwrap();

            let nonlocal_bb = self.context.append_basic_block(current_func, "nonlocal_bb");

            let is_refcnt_state_local = self.build_compare_refcnt_state(
                refcnt_state,
                IntPredicate::EQ,
                RefcntState::LOCAL,
                "is_refcnt_state_local",
            );
            self.builder()
                .build_conditional_branch(is_refcnt_state_local, local_bb, nonlocal_bb)
                .unwrap();

            // Implement nonlocal_bb.
            self.builder().position_at_end(nonlocal_bb);
            let is_refcnt_state_threaded = self.build_compare_refcnt_state(
                refcnt_state,
                IntPredicate::EQ,
                RefcntState::THREADED,
                "is_refcnt_state_threaded",
            );
            self.builder()
                .build_conditional_branch(is_refcnt_state_threaded, threaded_bb, global_bb)
                .unwrap();
        }
        (local_bb, threaded_bb, Some(global_bb))
    }

    /// Abort when the boxed object at `obj_ptr` is not in the local reference-counting state.
    ///
    /// It stands in place of the state dispatch a `RcState::Local` annotation removes, so a wrong
    /// annotation stops at the operation that made it instead of corrupting a reference count
    /// somewhere else. Locality inference rests on a hand-written declaration per builtin
    /// operation, and this is the only check on those: the whole test suite is built in develop
    /// mode, so every annotated site is verified dynamically on every test program.
    ///
    /// The check belongs in every state dispatch, so that no annotated site goes unchecked.
    fn build_assert_refcnt_state_local(&mut self, obj_ptr: PointerValue<'c>) {
        self.build_assert_refcnt_state(obj_ptr, RefcntState::LOCAL, "local");
    }

    /// Abort when the boxed object at `obj_ptr` is not in the global reference-counting state.
    ///
    /// It stands in place of the count a `RcState::Global` annotation removes: a count dropped from
    /// an object that is counted would free it early or leak it, far from the operation.
    fn build_assert_refcnt_state_global(&mut self, obj_ptr: PointerValue<'c>) {
        self.build_assert_refcnt_state(obj_ptr, RefcntState::GLOBAL, "global");
    }

    /// Abort, in compiler development mode, when the boxed object at `obj_ptr` is not in the
    /// `expected` reference-counting state. `state_name` names the state in the emitted values and
    /// in the message the program stops with.
    fn build_assert_refcnt_state(
        &mut self,
        obj_ptr: PointerValue<'c>,
        expected: RefcntState,
        state_name: &str,
    ) {
        if !self.config.develop_mode {
            return;
        }
        let refcnt_state =
            self.build_load_refcnt_state(obj_ptr, &format!("refcnt_state@assert_{}", state_name));
        let is_expected = self.build_compare_refcnt_state(
            refcnt_state,
            IntPredicate::EQ,
            expected,
            &format!("is_refcnt_state_{}@assert", state_name),
        );
        let is_unexpected = self
            .builder()
            .build_not(
                is_expected,
                &format!("is_refcnt_state_not_{}@assert", state_name),
            )
            .unwrap();
        let message = format!(
            "A reference-counting operation inferred {0} reached a non-{0} object.\n",
            state_name
        );
        self.build_panic_if(is_unexpected, &format!("assert_{}", state_name), &message);
    }

    /// Print `message` and stop the program where `cond` holds; where `cond` fails, the program
    /// carries on.
    ///
    /// The builder is left in the block control reaches where `cond` fails, so what follows is
    /// emitted there.
    pub fn build_panic_if(&mut self, cond: IntValue<'c>, bb_name: &str, message: &str) {
        let message_ptr = self.add_global_string(message).as_pointer_value();
        build_abort_if(
            self,
            cond,
            RUNTIME_STOP,
            &[message_ptr.into()],
            &format!("panic@{}", bb_name),
        );
    }

    /// Abort, in compiler development mode, when the object at `obj_ptr` is shared where the
    /// uniqueness analysis proved it unique.
    ///
    /// Dropping the check that clones a shared container is what makes an in-place write legal, so
    /// a wrong proof turns a value another holder can see into one this code overwrites. The check
    /// the proof removed is the observation that would have caught it, so it is made again here,
    /// where a violated proof stops at the write rather than at whatever reads the value later.
    ///
    /// It reads the count the way `build_branch_by_is_unique` does, so that it answers as the check
    /// it stands in for would: a global object is shared whatever its count says, and a threaded
    /// one is read by an acquire load, which is also what keeps this check from being a race of its
    /// own. It leaves the state as it found it, the operation it guards having none of its own to
    /// mark.
    ///
    /// The object's state is read at run time. An op declares the uniqueness check it emits through
    /// `BuiltinOp::unique_check_operand`, and it withdraws that declaration exactly where the proof
    /// was accepted, which is where this check stands; a locality annotation resting on the
    /// withdrawn declaration therefore says nothing about the object here.
    ///
    /// Development mode only: this restores the cost the proof exists to remove.
    pub fn build_assert_unique(&mut self, obj_ptr: PointerValue<'c>) {
        if !self.config.develop_mode {
            return;
        }
        let current_func = self.current_function();
        let unique_bb = self
            .context
            .append_basic_block(current_func, "unique_bb@assert_unique");
        let shared_bb = self
            .context
            .append_basic_block(current_func, "shared_bb@assert_unique");

        let (local_bb, threaded_bb, global_bb) =
            self.build_branch_by_refcnt_state(obj_ptr, RcState::Unknown);

        // Implement local_bb: read the count and compare it against one.
        self.builder().position_at_end(local_bb);
        let is_unique = self.build_is_refcnt_one(obj_ptr, false, "@assert_unique");
        self.builder()
            .build_conditional_branch(is_unique, unique_bb, shared_bb)
            .unwrap();

        // Implement threaded_bb: the same, reading the count atomically.
        if let Some(threaded_bb) = threaded_bb {
            self.builder().position_at_end(threaded_bb);
            let is_unique = self.build_is_refcnt_one(obj_ptr, true, "@assert_unique");
            self.builder()
                .build_conditional_branch(is_unique, unique_bb, shared_bb)
                .unwrap();
        }

        // Implement global_bb: a global object is shared, so the proof is wrong wherever it names
        // one.
        let global_bb =
            global_bb.expect("the state is read under `RcState::Unknown`, so a global arm exists.");
        self.builder().position_at_end(global_bb);
        self.builder()
            .build_unconditional_branch(shared_bb)
            .unwrap();

        self.builder().position_at_end(shared_bb);
        self.panic("A value proven uniquely owned was reached while shared.");
        self.builder()
            .build_unconditional_branch(unique_bb)
            .unwrap();

        self.builder().position_at_end(unique_bb);
    }

    /// Emit code stopping the program where `idx` falls outside `[0, size)`, though bounds-check
    /// elimination proved it in range and dropped the check. Emits nothing outside compiler
    /// development mode, since this restores the cost the proof exists to remove.
    pub fn build_assert_in_range(&mut self, size: IntValue<'c>, idx: IntValue<'c>) {
        if !self.config.develop_mode {
            return;
        }
        let current_func = self.current_function();
        let in_range_bb = self
            .context
            .append_basic_block(current_func, "in_range_bb@assert_in_range");
        let out_of_range_bb = self
            .context
            .append_basic_block(current_func, "out_of_range_bb@assert_in_range");
        let is_in_range = self
            .builder()
            .build_int_compare(IntPredicate::ULT, idx, size, "is_in_range@assert_in_range")
            .unwrap();
        self.builder()
            .build_conditional_branch(is_in_range, in_range_bb, out_of_range_bb)
            .unwrap();

        self.builder().position_at_end(out_of_range_bb);
        self.panic("An index proven in range was reached while out of range.");
        self.builder()
            .build_unconditional_branch(in_range_bb)
            .unwrap();

        self.builder().position_at_end(in_range_bb);
    }

    /// The pointer to the reference-count state in the control block of the boxed object at
    /// `obj_ptr`.
    pub fn get_refcnt_state_ptr(&self, obj_ptr: PointerValue<'c>) -> PointerValue<'c> {
        self.get_control_block_field_ptr(obj_ptr, ControlBlockField::RefcntState)
    }

    /// The code pointer to call a lambda through: the function pointer field of a closure, or the
    /// value itself when the lambda is a func.
    fn get_lambda_func_ptr(&mut self, obj: Object<'c>) -> PointerValue<'c> {
        // Get the pointer value.
        if obj.ty.is_arrow() {
            obj.extract_field(self, CLOSURE_FUNPTR_IDX)
                .into_pointer_value()
        } else if obj.ty.is_func() {
            obj.value(self).into_pointer_value()
        } else {
            panic!()
        }
    }

    /// Call the lambda `fun` on `args`, which are its arguments in order and are consumed by the
    /// call.
    ///
    /// # Arguments
    /// * `tail` — build the call in tail position, where the callee's result is returned from the
    ///   function being generated instead of being handed back.
    ///
    /// # Returns
    /// The result of the call, and `None` in tail position, where the call ends the function and
    /// there is nothing left to generate.
    pub fn apply_lambda(
        &mut self,
        fun: Object<'c>,
        args: Vec<Object<'c>>,
        tail: bool,
    ) -> Option<Object<'c>> {
        // A builtin op that applies a function has to declare it. The code generated here calls the
        // operand as a closure, and the declaration has the lambda set inference make the operand's
        // own slot Dynamic, so that the values it holds are closures.
        if let Some((name, declares)) = &self.generating_builtin_op {
            assert!(
                declares,
                "the builtin op `{}` applies a function without declaring \
                 `BuiltinOp::applies_a_function_operand`",
                name
            );
        }

        let src_tys = fun.ty.get_lambda_srcs();
        let ret_ty = fun.ty.get_lambda_dst();

        // Validate arguments.
        assert!(fun.ty.is_arrow() || fun.ty.is_func());
        assert_eq!(args.len(), src_tys.len());
        for i in 0..args.len() {
            assert_eq!(args[i].ty, src_tys[i])
        }

        // Get function.
        let func_ptr = self.get_lambda_func_ptr(fun.clone());
        let func_ty = lambda_function_type(&fun.ty, self);

        // A tail call returns what this function returns, so the two signatures agree on how the
        // result travels: both return it by value, or both take an out-pointer and return `void`.
        // Everything below leans on that — the forwarded out-pointer names this function's own
        // buffer, and the callee's result is returned verbatim. Checked under develop mode (the unit
        // tests).
        if tail && self.config.develop_mode {
            let func = self.current_function();
            assert_eq!(
                func.get_type().get_return_type(),
                func_ty.get_return_type(),
                "the tail call in `{}` returns something other than what it returns",
                func.get_name().to_str().unwrap()
            );
        }

        // Call function pointer with the out-pointer if the result is too wide for the return
        // registers, then the arguments, then CAP if closure. Each unbox-struct argument is
        // split into its parts to match the signature (see
        // `lambda_function_type`), except the in-out argument, which is stored into the buffer
        // the out-pointer names.
        let ret_part_tys = lambda_return_part_types(&fun.ty, self);
        let in_out = self.in_out_param_index(&fun.ty);
        let out_ptr = self
            .returns_through_out_pointer(&ret_part_tys)
            .then(|| self.build_out_pointer_argument(&fun.ty, tail));
        if let Some(OutPointer::Own(ptr)) = out_ptr {
            // The buffer holds the result from the call that writes it to the read that takes it
            // back out, and no longer. Saying so is what keeps a caller that reaches this call on
            // every turn of a loop from carrying the buffer's contents into the next turn.
            self.build_lifetime_start(ptr);
        }
        if let Some(i) = in_out {
            let out_ptr =
                out_ptr.expect("a lambda with an in-out parameter returns through an out-pointer");
            self.store_out_pointer_buffer(out_ptr.ptr(), &args[i]);
        }
        let mut call_args: Vec<BasicMetadataValueEnum> = vec![];
        if let Some(out_ptr) = out_ptr {
            call_args.push(out_ptr.ptr().into());
        }
        for (i, arg) in args.iter().enumerate() {
            if Some(i) == in_out {
                continue;
            }
            for part in arg.parts() {
                call_args.push((*part).into());
            }
        }
        if fun.ty.is_arrow() {
            call_args.push(fun.extract_field(self, CLOSURE_CAPTURE_IDX).into());
        }

        let call_site = self
            .builder()
            .build_indirect_call(func_ty, func_ptr, &call_args, "call_lambda")
            .unwrap();
        call_site.set_call_convention(self.lambda_calling_convention());
        // `tail` asserts that the callee reaches no alloca of this function, which a call handed a
        // buffer allocated here does.
        let passes_own_buffer = matches!(out_ptr, Some(OutPointer::Own(_)));
        call_site.set_tail_call(!passes_own_buffer);
        let call_result = call_site.try_as_basic_value().basic();
        if tail {
            // The callee's flat return value already has this function's return type (a tail call
            // returns what its caller returns), so forward it verbatim without unpacking and repacking.
            // A callee writing through the out-pointer returned `void` and has already filled this
            // function's own buffer, which the forwarded pointer named.
            match call_result {
                Some(v) => self.builder().build_return(Some(&v)).unwrap(),
                None => self.builder().build_return(None).unwrap(),
            };
            return None;
        }
        match out_ptr {
            Some(OutPointer::Own(ptr)) => {
                let ret_obj = self.load_out_pointer_buffer(ptr, &ret_part_tys, ret_ty);
                self.build_lifetime_end(ptr);
                Some(ret_obj)
            }
            Some(OutPointer::Lent(ptr)) => {
                Some(self.load_out_pointer_buffer(ptr, &ret_part_tys, ret_ty))
            }
            Some(OutPointer::Inherited(_)) => {
                unreachable!("a forwarded out-pointer is passed to a tail call alone")
            }
            None => Some(self.unpack_return(call_result, ret_ty)),
        }
    }

    /// Generate a tail call of `callee` on `args` as a branch back to the head of the body being
    /// generated, where `callee` names that body's function and the function has a loop for its self
    /// tail calls (see `CurrentRcFunction::self_tail_call_loop`). Says whether it did.
    pub(crate) fn build_self_tail_call_branch(
        &mut self,
        callee: &FullName,
        args: &[Object<'c>],
    ) -> bool {
        let Some(current) = self.current_rc_function() else {
            return false;
        };
        if current.name != *callee {
            return false;
        }
        let Some((head, phis)) = current.self_tail_call_loop.clone() else {
            return false;
        };
        let values: Vec<BasicValueEnum<'c>> =
            args.iter().flat_map(|arg| arg.parts().to_vec()).collect();
        assert_eq!(
            values.len(),
            phis.len(),
            "a self tail call of `{}` passes other values than the function takes",
            callee.to_string()
        );
        let from = self.builder().get_insert_block().unwrap();
        for (phi, value) in phis.iter().zip(values.iter()) {
            phi.add_incoming(&[(value, from)]);
        }
        self.builder().build_unconditional_branch(head).unwrap();
        true
    }

    /// The pointer to pass as a call's out-pointer argument, and which frame the buffer it names
    /// belongs to. In tail position it is this function's own out-pointer: a tail call returns what
    /// its caller returns, so the two share a return type and hence this ABI, and the buffer belongs
    /// to an ancestor frame that outlives the frame being replaced.
    ///
    /// Elsewhere it is a buffer the caller reads back with `load_out_pointer_buffer`. A call of a
    /// lambda of type `fn_ty` that takes an in-out argument, and whose result has the type of this
    /// function's result, gets this function's own out-pointer, so that a value updated down a
    /// chain of calls stays in the one buffer the outermost caller made. Any other call gets a fresh
    /// buffer in this function's entry block: once the call is inlined, LLVM replaces a buffer of
    /// this frame with registers, while it has to keep an inherited one in memory.
    fn build_out_pointer_argument(&mut self, fn_ty: &Arc<TypeNode>, tail: bool) -> OutPointer<'c> {
        if tail {
            return OutPointer::Inherited(self.own_out_pointer());
        }
        let ret_ty = fn_ty.get_lambda_dst();
        let returns_own_result_ty = self
            .current_rc_function()
            .is_some_and(|current| current.result_ty == ret_ty);
        if returns_own_result_ty && self.in_out_param_index(fn_ty).is_some() {
            return OutPointer::Lent(self.own_out_pointer());
        }
        let ret_part_tys = lambda_return_part_types(fn_ty, self);
        let buf_ty = self.out_pointer_buffer_type(&ret_ty, &ret_part_tys);
        OutPointer::Own(self.build_alloca_at_entry(buf_ty, OUT_POINTER_BUFFER_NAME))
    }

    /// The out-pointer parameter of the function being generated, the buffer its result is written
    /// through. A function whose result goes through an out-pointer returns `void` and takes the
    /// pointer before every other parameter (see `lambda_function_type`). Checked under develop mode
    /// (the unit tests).
    fn own_out_pointer(&self) -> PointerValue<'c> {
        let func = self.current_function();
        if self.config.develop_mode {
            assert!(
                func.get_type().get_return_type().is_none() && func.count_params() >= 1,
                "`{}` returns through an out-pointer: it must return `void` and take it first",
                func.get_name().to_str().unwrap()
            );
        }
        func.get_nth_param(0).unwrap().into_pointer_value()
    }

    /// Read back the parts of type `ret_part_tys` a callee wrote through the out-pointer, as the
    /// object of type `ret_ty` it returned (see `out_pointer_buffer_type`).
    fn load_out_pointer_buffer(
        &mut self,
        out_ptr: PointerValue<'c>,
        ret_part_tys: &[BasicTypeEnum<'c>],
        ret_ty: Arc<TypeNode>,
    ) -> Object<'c> {
        let buf_ty = self.out_pointer_buffer_type(&ret_ty, ret_part_tys);
        let parts: Vec<BasicValueEnum<'c>> = ret_part_tys
            .iter()
            .enumerate()
            .map(|(i, part_ty)| {
                let part_ptr = self
                    .builder()
                    .build_struct_gep(buf_ty, out_ptr, i as u32, "out_part_ptr")
                    .unwrap();
                self.build_load(MemoryRegion::OutBuffer, *part_ty, part_ptr, "load_out_part")
            })
            .collect();
        Object::from_parts(parts, ret_ty, self)
    }

    /// Write the parts of `obj` into the out-pointer buffer of its type at `out_ptr`, as a result
    /// is written there for the caller to read back (see `out_pointer_buffer_type`).
    fn store_out_pointer_buffer(&mut self, out_ptr: PointerValue<'c>, obj: &Object<'c>) {
        let parts: Vec<BasicValueEnum<'c>> = obj.parts().to_vec();
        let part_tys: Vec<BasicTypeEnum<'c>> = parts.iter().map(|p| p.get_type()).collect();
        let buf_ty = self.out_pointer_buffer_type(&obj.ty, &part_tys);
        for (i, part) in parts.iter().enumerate() {
            let part_ptr = self
                .builder()
                .build_struct_gep(buf_ty, out_ptr, i as u32, "out_part_ptr")
                .unwrap();
            self.build_store(MemoryRegion::OutBuffer, part_ptr, *part);
        }
    }

    /// The fewest parts a parameter must have to be passed in place (see `in_out_param_index`).
    ///
    /// Passing in place costs the callee a load per part on entry, which LLVM counts against
    /// inlining the callee, and saves the copies a chain of calls makes of the parts. The
    /// eight-part loop states of LangArena's `Compress::ArithEncode` and `Maze::Generator` run 8%
    /// and 2.5% fewer instructions passed in place, so a value above 8 costs them that.
    const IN_OUT_MIN_PARTS: usize = 8;

    /// The parameter of a lambda of type `fn_ty` that is passed in place, through the buffer its
    /// result is written to: the first parameter of the result's type with at least
    /// `IN_OUT_MIN_PARTS` parts, when the result is returned through an out-pointer.
    ///
    /// The caller stores the argument into the buffer it passes as the out-pointer, the callee
    /// reads it from there on entry, and the callee's result is written over it. A function that
    /// updates a wide value and hands it on then passes one pointer down a chain of calls, where
    /// passing the parts would copy each of them into every callee and back out of its result.
    ///
    /// The choice reads the type alone, so that a call through a function value, which knows
    /// nothing of the function but its type, passes the arguments as the function takes them.
    pub fn in_out_param_index(&mut self, fn_ty: &Arc<TypeNode>) -> Option<usize> {
        let ret_part_tys = lambda_return_part_types(fn_ty, self);
        if !self.returns_through_out_pointer(&ret_part_tys) {
            return None;
        }
        let ret_ty = fn_ty.get_lambda_dst();
        fn_ty.get_lambda_srcs().iter().position(|src| {
            *src == ret_ty && {
                let embedded = src.get_embedded_type(self);
                self.type_parts(embedded).len() >= Self::IN_OUT_MIN_PARTS
            }
        })
    }

    /// Start the body of `func`, generated into `fn_val`, in its entry block: bind its parameters,
    /// and the capture pointer of a closure, in the current scope.
    ///
    /// Each parameter arrives as its parts (see `lambda_function_type`), which are exactly an
    /// object's parts and become its `Object` directly. The capture pointer follows all of them,
    /// and the out-pointer of a wide result precedes them. The in-out parameter is read out of the
    /// buffer the out-pointer names (see `in_out_param_index`); a func with one then branches to
    /// the head of its body, where its self tail calls come back to (see
    /// `CurrentRcFunction::self_tail_call_loop`).
    ///
    /// The body ends with `leave_rc_function`.
    pub(crate) fn enter_rc_function(&mut self, func: &RcFunc, fn_val: FunctionValue<'c>) {
        assert!(
            self.current_rc_function.is_none(),
            "the body of an RC function started inside another"
        );
        let ret_part_tys = lambda_return_part_types(&func.fn_ty, self);
        let in_out = self.in_out_param_index(&func.fn_ty);
        let mut next_param = if self.returns_through_out_pointer(&ret_part_tys) {
            1u32
        } else {
            0u32
        };
        let mut param_parts: Vec<Vec<BasicValueEnum<'c>>> = vec![];
        for (i, param) in func.params.iter().enumerate() {
            let embedded = param.ty.get_embedded_type(self);
            let part_tys = self.type_parts(embedded);
            if Some(i) == in_out {
                let out_ptr = self.own_out_pointer();
                let obj = self.load_out_pointer_buffer(out_ptr, &part_tys, param.ty.clone());
                param_parts.push(obj.parts().to_vec());
                continue;
            }
            let part_count = part_tys.len() as u32;
            param_parts.push(
                (0..part_count)
                    .map(|k| fn_val.get_nth_param(next_param + k).unwrap())
                    .collect(),
            );
            next_param += part_count;
        }

        // The parameters consumed here must exhaust the function's parameters. A mismatch means
        // the call site (`apply_lambda`) and the signature (`lambda_function_type`) disagree on
        // the split. Checked under develop mode (the unit tests).
        if self.config.develop_mode {
            let expected = next_param + if func.capture.is_some() { 1 } else { 0 };
            assert_eq!(
                expected,
                fn_val.count_params(),
                "the parameters of `{}` disagree with the split of its arguments",
                func.name.name.to_string()
            );
        }

        let self_tail_call_loop = (in_out.is_some() && func.capture.is_none())
            .then(|| self.build_self_tail_call_head(&mut param_parts));
        self.current_rc_function = Some(CurrentRcFunction {
            name: func.name.name.clone(),
            function: fn_val,
            result_ty: func.fn_ty.get_lambda_dst(),
            self_tail_call_loop,
        });
        for (param, parts) in func.params.iter().zip(param_parts) {
            let obj = Object::from_parts(parts, param.ty.clone(), self);
            self.scope_push(&param.name, &obj);
        }
        if let Some(cap) = &func.capture {
            let val = fn_val.get_nth_param(next_param).unwrap();
            let obj = Object::new(val, cap.ty.clone(), self);
            self.scope_push(&cap.name, &obj);
        }
    }

    /// End the body `enter_rc_function` started.
    pub(crate) fn leave_rc_function(&mut self) {
        self.current_rc_function = None;
    }

    /// Branch from the entry block to a new block heading the body, where a phi stands in for each
    /// of `param_parts`, and return that block and the phis in the same order. The values are
    /// replaced by their phis, which take them as their value from the entry block.
    fn build_self_tail_call_head(
        &mut self,
        param_parts: &mut [Vec<BasicValueEnum<'c>>],
    ) -> (BasicBlock<'c>, Vec<PhiValue<'c>>) {
        let entry = self.builder().get_insert_block().unwrap();
        let head = self
            .context
            .append_basic_block(self.current_function(), "self_tail_call_head");
        self.builder().build_unconditional_branch(head).unwrap();
        self.builder().position_at_end(head);
        let mut phis = vec![];
        for value in param_parts.iter_mut().flatten() {
            let phi = self.builder().build_phi(value.get_type(), "param").unwrap();
            phi.add_incoming(&[(&*value, entry)]);
            *value = phi.as_basic_value();
            phis.push(phi);
        }
        (head, phis)
    }

    /// The RC function whose body the builder is in, or `None` where it is in no such body, such as
    /// a function a builtin op generates for itself.
    fn current_rc_function(&self) -> Option<&CurrentRcFunction<'c>> {
        let current = self.current_rc_function.as_ref()?;
        (current.function == self.current_function()).then_some(current)
    }

    /// Whether a function returning `part_tys` takes an out-pointer for its result on this module's
    /// target (see `return_abi`).
    pub fn returns_through_out_pointer(&self, part_tys: &[BasicTypeEnum<'c>]) -> bool {
        returns_through_out_pointer(part_tys, self.return_registers)
    }

    /// The convention every Fix lambda in this module is defined and called with (see `return_abi`).
    pub fn lambda_calling_convention(&self) -> u32 {
        self.lambda_calling_convention
    }

    /// The function the builder is positioned in, which is the one being generated.
    pub fn current_function(&self) -> FunctionValue<'c> {
        self.builder()
            .get_insert_block()
            .unwrap()
            .get_parent()
            .unwrap()
    }

    /// The value of a type that occupies no storage, written as the zero of that type.
    ///
    /// The constant leaves no bit undefined, so a function boundary carrying such a value can state
    /// that every bit of it is written.
    pub fn zero_sized_value(ty: BasicTypeEnum<'c>) -> BasicValueEnum<'c> {
        ty.const_zero()
    }

    /// Whether `ty` occupies no storage, such as an empty union's `[0 x i8]` payload. A zero-sized
    /// value carries no information, so the part helpers drop it: it yields no part (no phi, no ABI
    /// slot) and is rebuilt as the zero of its type. A phi of a zero-sized aggregate also crashes
    /// LLVM's AArch64 GlobalISel, so dropping it keeps `-O none` codegen valid there.
    pub(crate) fn is_zero_sized(&self, ty: BasicTypeEnum<'c>) -> bool {
        self.target_data.get_bit_size(&ty) == 0
    }

    /// Whether `ty` holds more than `limit` scalars, counting through nested structs. A non-struct
    /// type is as many scalars as it is parts under `leaf_parts` -- an array is one, however many
    /// elements it holds -- and a zero-sized type is none; see `MAX_SPLIT_SCALARS` for what that
    /// count is of.
    ///
    /// A type whose fields nest holds a number of scalars exponential in the nesting depth, so the
    /// count stops as soon as it settles the answer: counting the rest would cost what the limit is
    /// there to bound.
    fn holds_more_scalars_than(&self, ty: BasicTypeEnum<'c>, limit: usize) -> bool {
        self.scalar_count_until_over(ty, limit) > limit
    }

    /// The number of scalars `ty` holds, or some number above `limit` once the count passes it: the
    /// descent stops as soon as the limit is settled.
    fn scalar_count_until_over(&self, ty: BasicTypeEnum<'c>, limit: usize) -> usize {
        if self.is_zero_sized(ty) {
            return 0;
        }
        match ty {
            BasicTypeEnum::StructType(st) => {
                let mut count = 0;
                for i in 0..st.count_fields() {
                    if count > limit {
                        break;
                    }
                    count +=
                        self.scalar_count_until_over(st.get_field_type_at_index(i).unwrap(), limit);
                }
                count
            }
            _ => self.leaf_parts(ty).len(),
        }
    }

    /// Whether a value of `ty` is carried as one aggregate rather than split into the parts of its
    /// fields: it holds more scalars than `Configuration::max_split_scalars`.
    ///
    /// A value of one scalar is carried as that scalar however low the limit is set: there is no
    /// aggregate to keep together, and a func is carried as its bare function pointer rather than
    /// as the one-field struct it is laid out as.
    pub fn is_carried_whole(&self, ty: BasicTypeEnum<'c>) -> bool {
        let limit = self.config.max_split_scalars.max(1);
        matches!(ty, BasicTypeEnum::StructType(_))
            && !self.is_zero_sized(ty)
            && self.holds_more_scalars_than(ty, limit)
    }

    /// Split an embedded type into the parts a value of it is carried as: the scalars of its nested
    /// structs, except that a struct wide enough for `is_carried_whole` is one part of its own. A
    /// non-struct type is the parts `leaf_parts` gives it, and a zero-sized type is none.
    ///
    /// Splitting an unbox struct across a function boundary, rather than passing one aggregate, keeps
    /// a loop-carried field (such as an `Array`'s `@size`) visible to LLVM's value analyses: the
    /// recursive `fold`/`loop` tail call then carries scalar phis instead of an opaque aggregate phi,
    /// so the per-element bounds check folds away and the loop vectorizes. The limit is what stops a
    /// deeply nested type from paying one LLVM value per scalar; see `Configuration::max_split_scalars`.
    pub fn type_parts(&self, ty: BasicTypeEnum<'c>) -> Vec<BasicTypeEnum<'c>> {
        if self.is_carried_whole(ty) {
            return vec![ty];
        }
        self.split_type_parts(ty)
    }

    /// The parts of a type the caller has found to be split. Its fields are split as well, so the
    /// descent asks no further: a struct holds the scalars of its fields and no fewer, so a field of
    /// a type within the limit is within it too.
    fn split_type_parts(&self, ty: BasicTypeEnum<'c>) -> Vec<BasicTypeEnum<'c>> {
        if self.is_zero_sized(ty) {
            return vec![];
        }
        match ty {
            BasicTypeEnum::StructType(st) => (0..st.count_fields())
                .flat_map(|i| self.split_type_parts(st.get_field_type_at_index(i).unwrap()))
                .collect(),
            _ => self.leaf_parts(ty),
        }
    }

    /// The parts a value of the non-struct type `ty` is carried as: the value itself, except that an
    /// integer wider than 64 bits is its 64-bit words, least significant first. An `i128` is two
    /// `i64`s.
    ///
    /// No Fix function then takes a bare `i128` argument. Since LLVM 18, the x86-64 backend can
    /// miscompile a call to a `tailcc` function, as a Fix function is there, that takes a bare
    /// `i128` on the stack, and the program crashes after the call returns
    /// (https://github.com/llvm/llvm-project/issues/105223). An `i128` inside an array or a struct
    /// argument does not trigger it, so a part carried whole and a union's payload buffer keep
    /// theirs.
    fn leaf_parts(&self, ty: BasicTypeEnum<'c>) -> Vec<BasicTypeEnum<'c>> {
        match Self::wide_integer_words(ty) {
            Some(words) => vec![self.context.i64_type().into(); words],
            None => vec![ty],
        }
    }

    /// The number of 64-bit words an integer of `ty` is split into as parts, and `None` for a type
    /// carried as one part.
    fn wide_integer_words(ty: BasicTypeEnum<'c>) -> Option<usize> {
        match ty {
            BasicTypeEnum::IntType(it) if it.get_bit_width() > 64 => {
                Some((it.get_bit_width() as usize).div_ceil(64))
            }
            _ => None,
        }
    }

    /// The number of parts `ty` splits into under `type_parts`, without allocating the list of their
    /// types.
    pub fn part_count(&self, ty: BasicTypeEnum<'c>) -> usize {
        if self.is_carried_whole(ty) {
            return 1;
        }
        self.split_part_count(ty)
    }

    /// The part count of a type the caller has found to be split; see `split_type_parts`.
    fn split_part_count(&self, ty: BasicTypeEnum<'c>) -> usize {
        if self.is_zero_sized(ty) {
            return 0;
        }
        match ty {
            BasicTypeEnum::StructType(st) => (0..st.count_fields())
                .map(|i| self.split_part_count(st.get_field_type_at_index(i).unwrap()))
                .sum(),
            _ => Self::wide_integer_words(ty).unwrap_or(1),
        }
    }

    /// The half-open range `[offset, offset + count)` of parts that field `field_idx` of `struct_ty`
    /// occupies within the struct's part list, so a split value can address one field without
    /// materializing the aggregate. `offset` is the part count of the preceding fields. A struct
    /// carried whole has no such range -- its fields live inside its one part -- so this is for a
    /// struct `is_carried_whole` rejects.
    pub fn field_part_range(&self, struct_ty: StructType<'c>, field_idx: u32) -> (usize, usize) {
        let offset: usize = (0..field_idx)
            .map(|i| self.part_count(struct_ty.get_field_type_at_index(i).unwrap()))
            .sum();
        let count = self.part_count(struct_ty.get_field_type_at_index(field_idx).unwrap());
        (offset, count)
    }

    /// The parts a value is carried as, in the order of `type_parts` on its type, emitting an
    /// `extractvalue` per struct field at the current insert position. A zero-sized value yields no
    /// part, and a value carried whole is one part already.
    pub fn value_parts(&self, val: BasicValueEnum<'c>) -> Vec<BasicValueEnum<'c>> {
        if self.is_carried_whole(val.get_type()) {
            return vec![val];
        }
        self.split_value_parts(val)
    }

    /// The parts of a value whose type the caller has found to be split; see `split_type_parts`.
    fn split_value_parts(&self, val: BasicValueEnum<'c>) -> Vec<BasicValueEnum<'c>> {
        if self.is_zero_sized(val.get_type()) {
            return vec![];
        }
        match val {
            BasicValueEnum::StructValue(sv) => (0..sv.get_type().count_fields())
                .flat_map(|i| {
                    let field = self
                        .builder()
                        .build_extract_value(sv, i, "split_part")
                        .unwrap();
                    self.split_value_parts(field)
                })
                .collect(),
            BasicValueEnum::IntValue(iv) => match Self::wide_integer_words(iv.get_type().into()) {
                Some(words) => (0..words)
                    .map(|word| {
                        let shifted = self
                            .builder()
                            .build_right_shift(
                                iv,
                                iv.get_type().const_int(64 * word as u64, false),
                                false,
                                "split_word",
                            )
                            .unwrap();
                        self.builder()
                            .build_int_truncate(shifted, self.context.i64_type(), "split_word")
                            .unwrap()
                            .as_basic_value_enum()
                    })
                    .collect(),
                None => vec![val],
            },
            _ => vec![val],
        }
    }

    /// Reassemble a value of `ty` from a part iterator produced in `type_parts` order, emitting an
    /// `insertvalue` per struct field. The inverse of `value_parts`. A zero-sized type consumes
    /// no part and is rebuilt as the zero of its type; a type carried whole consumes the one part
    /// that is its value.
    pub fn assemble_from_parts(
        &self,
        ty: BasicTypeEnum<'c>,
        parts: &mut impl Iterator<Item = BasicValueEnum<'c>>,
    ) -> BasicValueEnum<'c> {
        if self.is_carried_whole(ty) {
            return parts.next().expect("too few parts to assemble the value");
        }
        self.assemble_split_parts(ty, parts)
    }

    /// Reassemble a value whose type the caller has found to be split; see `split_type_parts`.
    fn assemble_split_parts(
        &self,
        ty: BasicTypeEnum<'c>,
        parts: &mut impl Iterator<Item = BasicValueEnum<'c>>,
    ) -> BasicValueEnum<'c> {
        if self.is_zero_sized(ty) {
            return Self::zero_sized_value(ty);
        }
        match ty {
            BasicTypeEnum::StructType(st) => {
                let mut val = st.get_poison();
                for i in 0..st.count_fields() {
                    let field_ty = st.get_field_type_at_index(i).unwrap();
                    let field = self.assemble_split_parts(field_ty, parts);
                    val = self
                        .builder()
                        .build_insert_value(val, field, i, "assemble_part")
                        .unwrap()
                        .into_struct_value();
                }
                val.as_basic_value_enum()
            }
            BasicTypeEnum::IntType(it) if Self::wide_integer_words(ty).is_some() => {
                let words = Self::wide_integer_words(ty).unwrap();
                let mut val = it.const_zero();
                for word in 0..words {
                    let part = parts.next().expect("too few parts to assemble the value");
                    let widened = self
                        .builder()
                        .build_int_z_extend(part.into_int_value(), it, "assemble_word")
                        .unwrap();
                    let shifted = self
                        .builder()
                        .build_left_shift(
                            widened,
                            it.const_int(64 * word as u64, false),
                            "assemble_word",
                        )
                        .unwrap();
                    val = self
                        .builder()
                        .build_or(val, shifted, "assemble_word")
                        .unwrap();
                }
                val.as_basic_value_enum()
            }
            _ => parts.next().expect("too few parts to assemble the value"),
        }
    }

    /// Merge objects of one type across predecessor edges as one phi per part, rather than as a
    /// single aggregate phi. LLVM's value analyses see through the per-part phis where they cannot see
    /// through an aggregate one, so a loop-carried field (an `Array`'s `@size`) exposed this way lets
    /// the bounds check fold and the loop vectorize. Each incoming object holds its parts directly, so
    /// no aggregate is ever formed here. Every incoming's parts must be available on its edge (defined
    /// in, or dominating, its predecessor block), and every predecessor must already have its
    /// terminator; the phis are placed at the current insert block.
    ///
    /// A zero-sized part (an empty union's `[0 x i8]` payload) never reaches here: `parts()` excludes
    /// it, since `value_parts` drops it. So no per-part phi is ever a zero-sized one
    /// (which would crash AArch64 GlobalISel), and a wholly zero-sized value has no part and merges
    /// to an empty object with no phi at all — the zero-sized part is rebuilt on materialization.
    pub fn build_object_phi(
        &mut self,
        incomings: &[(Object<'c>, BasicBlock<'c>)],
        name: &str,
    ) -> Object<'c> {
        let ty = incomings[0].0.ty.clone();
        let part_count = incomings[0].0.parts().len();
        // Every incoming merges an object of the same type, so their parts line up one-to-one.
        // Checked under develop mode (the unit tests).
        if self.config.develop_mode {
            for (obj, _) in incomings {
                assert_eq!(obj.ty, ty, "build_object_phi incomings must share one type");
                assert_eq!(
                    obj.parts().len(),
                    part_count,
                    "build_object_phi incomings must share one part count"
                );
            }
        }
        // One phi per part, built consecutively so the block's phis stay contiguous at its top.
        let part_phis: Vec<BasicValueEnum<'c>> = (0..part_count)
            .map(|j| {
                let part_ty = incomings[0].0.parts()[j].get_type();
                let phi = self.builder().build_phi(part_ty, name).unwrap();
                for (obj, bb) in incomings {
                    phi.add_incoming(&[(&obj.parts()[j], *bb)]);
                }
                phi.as_basic_value()
            })
            .collect();
        Object::from_parts(part_phis, ty, self)
    }

    /// Define (once per module) and call the per-type RC helper `<prefix>_<digest>` for `obj`,
    /// where `<digest>` is `TypeNode::digest` of its type. The object is passed as its parts rather
    /// than as one aggregate (see `lambda_function_type`), so no aggregate is materialized across
    /// the call; `build_body` emits the retain / release / mark work on the object reassembled from
    /// those parts inside the helper.
    fn emit_rc_helper_call(
        &mut self,
        obj: Object<'c>,
        prefix: &str,
        call_name: &str,
        build_body: impl FnOnce(&mut Self, Object<'c>),
    ) {
        let func_name = format!("{}_{}", prefix, obj.ty.digest());
        let func = self.get_or_define_internal_function(
            &func_name,
            |gc| {
                let embedded = obj.ty.get_embedded_type(gc);
                let param_tys = gc
                    .type_parts(embedded)
                    .iter()
                    .map(|t| (*t).into())
                    .collect::<Vec<BasicMetadataTypeEnum>>();
                gc.context.void_type().fn_type(&param_tys, false)
            },
            |gc, func| {
                let obj = Object::from_parts(func.get_params(), obj.ty.clone(), gc);
                build_body(gc, obj);
                gc.builder().build_return(None).unwrap();
            },
        );

        let args = obj.part_call_args();
        self.builder().build_call(func, &args, call_name).unwrap();
    }

    /// Retain `obj`: increment the reference count of every boxed object it owns, once.
    pub fn retain(&mut self, obj: Object<'c>, state: RcState) {
        let one = self.context.i64_type().const_int(1, false);
        let prefix = format!("retain{}", state.name_suffix());
        self.emit_rc_helper_call(obj, &prefix, "call_retain", move |gc, obj| {
            gc.build_retain(obj, one, state);
        });
    }

    /// Emit `body` where the boxed object is known to be non-null. A dynamic object can be null, so
    /// the body goes on the non-null side of a null check and control rejoins after it; any other
    /// boxed object is never null, so the body is emitted where the caller stands.
    ///
    /// # Arguments
    /// * `name_suffix` — suffix distinguishing the two basic blocks the null check adds from those
    ///   of another null check in the same function.
    fn build_if_nonnull(
        &mut self,
        obj: &Object<'c>,
        name_suffix: &str,
        body: impl FnOnce(&mut Self),
    ) {
        if !obj.is_dynamic_object() {
            body(self);
            return;
        }
        let current_func = self.current_function();
        let nonnull_bb = self
            .context
            .append_basic_block(current_func, &format!("nonnull_bb@{}", name_suffix));
        let cont_bb = self
            .context
            .append_basic_block(current_func, &format!("cont_bb@{}", name_suffix));

        // Branch to `nonnull_bb` if the object is not null.
        let is_null = obj.is_null(self);
        self.builder()
            .build_conditional_branch(is_null, cont_bb, nonnull_bb)
            .unwrap();

        self.builder().position_at_end(nonnull_bb);
        body(self);
        self.builder().build_unconditional_branch(cont_bb).unwrap();
        self.builder().position_at_end(cont_bb);
    }

    /// Retain an object `amount` times: every boxed leaf reached has its reference count increased
    /// by `amount`, an i64 count.
    pub fn build_retain(&mut self, obj: Object<'c>, amount: IntValue<'c>, state: RcState) {
        if obj.is_box(self.type_env()) {
            self.build_if_nonnull(&obj, "retain", |gc| {
                // Increment the reference count of the (now known non-null) boxed object.
                gc.retain_nonnull_boxed(&obj, amount, state);
            });
        } else {
            // When the object is unboxed,
            let obj_type = ty_to_object_ty(&obj.ty, &vec![], self.type_env());
            for (i, ft) in obj_type.field_types.iter().enumerate() {
                match ft {
                    ObjectFieldType::ControlBlock => unreachable!(),
                    ObjectFieldType::TraverseFunction => unreachable!(),
                    ObjectFieldType::LambdaFunction(_) => {}
                    ObjectFieldType::Ptr => {}
                    ObjectFieldType::Integer { .. } => {}
                    ObjectFieldType::F32 => {}
                    ObjectFieldType::F64 => {}
                    ObjectFieldType::SubObject(subty, is_punched) => {
                        if *is_punched {
                            continue;
                        }
                        let subval = obj.extract_field(self, i as u32);
                        let subobj = Object::new(subval, subty.clone(), self);
                        if is_const_one(amount) {
                            self.retain(subobj, state);
                        } else {
                            self.build_retain(subobj, amount, state);
                        }
                    }
                    // The storage buffer appears only inside the boxed `#ArrayStorage`, whose retain
                    // bumps its control block rather than descending into fields, so it is never
                    // reached here.
                    ObjectFieldType::ArrayStorageBuf(_) => unreachable!(),
                    ObjectFieldType::UnionBuf(_) => {
                        ObjectFieldType::retain_union(self, obj.clone(), amount, state);
                    }
                    ObjectFieldType::UnionTag => {}
                }
            }
        }
    }

    /// Increment by `amount` the reference count of a boxed object, in the way its refcount state
    /// calls for. The caller guarantees the object is a non-null boxed pointer (e.g. a non-empty
    /// capture object).
    pub(crate) fn retain_nonnull_boxed(
        &mut self,
        obj: &Object<'c>,
        amount: IntValue<'c>,
        state: RcState,
    ) {
        let obj_ptr = obj.value(self).into_pointer_value();
        if state == RcState::Global {
            self.build_assert_refcnt_state_global(obj_ptr);
            return;
        }
        // The refcount is narrower than the i64 count, so bring the amount to its width. A constant
        // 1 folds to a constant, leaving the single-retain code unchanged.
        let amount = self
            .builder()
            .build_int_truncate(amount, refcnt_type(self.context), "retain_amount")
            .unwrap();
        if !state.dispatches() {
            // A local object is counted in place: no state load, no branch, no continuation block.
            self.build_assert_refcnt_state_local(obj_ptr);
            let ptr_to_refcnt = self.get_refcnt_ptr(obj_ptr);
            let old_refcnt = self
                .build_load(
                    MemoryRegion::Refcnt,
                    refcnt_type(self.context),
                    ptr_to_refcnt,
                    "",
                )
                .into_int_value();
            let new_refcnt = self
                .builder()
                .build_int_nsw_add(old_refcnt, amount, "")
                .unwrap();
            self.build_store(MemoryRegion::Refcnt, ptr_to_refcnt, new_refcnt);
            return;
        }
        let current_func = self.current_function();
        let cont_bb = self
            .context
            .append_basic_block(current_func, "cont_bb@retain_nonnull");

        // Branch by refcnt_state.
        let (local_bb, threaded_bb, global_bb) = self.build_branch_by_refcnt_state(obj_ptr, state);

        // In `local_bb`, increment refcnt and jump to `cont_bb`.
        self.builder().position_at_end(local_bb);
        let ptr_to_refcnt = self.get_refcnt_ptr(obj_ptr);
        let old_refcnt_local = self
            .build_load(
                MemoryRegion::Refcnt,
                refcnt_type(self.context),
                ptr_to_refcnt,
                "",
            )
            .into_int_value();
        let new_refcnt = self
            .builder()
            .build_int_nsw_add(old_refcnt_local, amount, "")
            .unwrap();
        self.build_store(MemoryRegion::Refcnt, ptr_to_refcnt, new_refcnt);
        self.builder().build_unconditional_branch(cont_bb).unwrap();

        // In `threaded_bb`, increment refcnt atomically and jump to `cont_bb`. An increment hands
        // nothing over to another thread and reads nothing another thread wrote, so it carries no
        // ordering of its own.
        if let Some(threaded_bb) = threaded_bb {
            self.builder().position_at_end(threaded_bb);
            let ptr_to_refcnt = self.get_refcnt_ptr(obj_ptr);
            let _old_refcnt_threaded = self.build_atomicrmw(
                MemoryRegion::Refcnt,
                AtomicRMWBinOp::Add,
                ptr_to_refcnt,
                amount,
                AtomicOrdering::Monotonic,
            );
            self.builder().build_unconditional_branch(cont_bb).unwrap();
        }

        // In `global_bb`, there is no refcount to update; jump to `cont_bb`.
        self.builder()
            .position_at_end(global_bb.expect("the runtime dispatch always has a global case"));
        self.builder().build_unconditional_branch(cont_bb).unwrap();

        self.builder().position_at_end(cont_bb);
    }

    /// Perform a traverser's work on a non-null boxed object, processing the references it owns
    /// with the traverser generated for its type.
    fn build_traverser_work_nonnull_boxed(
        &mut self,
        obj: &Object<'c>,
        work: TraverserWorkType,
        state: RcState,
    ) {
        let obj_for_refs = obj.clone();
        self.build_traverser_work_nonnull_boxed_with(obj, work, state, move |gc| {
            gc.traverse_boxed_refs(&obj_for_refs, work)
        });
    }

    /// Perform a traverser's work on a non-null boxed object, calling `traverse_refs` to process
    /// the references it owns. `traverse_refs` stands where the traverser generated for the
    /// object's type would: on the release path once the count reaches zero, and on a mark path
    /// once the object itself is marked.
    ///
    /// # Arguments
    /// * `state` — what is known of the object's refcount state, which the release path dispatches
    ///   on. A mark reads the state from the object itself, whatever the caller knows of it.
    pub(crate) fn build_traverser_work_nonnull_boxed_with(
        &mut self,
        obj: &Object<'c>,
        work: TraverserWorkType,
        state: RcState,
        traverse_refs: impl FnOnce(&mut Self),
    ) {
        if work != TraverserWorkType::release() {
            self.build_mark_boxed_with(obj, work, traverse_refs);
            return;
        }
        // A `Std::FFI::Destructor` runs its destructor function on the way out, before the
        // references it holds are released. The count reaching zero is what picks the thread that
        // runs it, so it runs exactly once however many threads release the object at the same
        // moment.
        if obj.is_destructor_object() {
            let destructor = obj.clone();
            self.build_release_boxed_with(obj, state, move |gc| {
                gc.build_run_destructor(&destructor);
                traverse_refs(gc);
            });
            return;
        }
        self.build_release_boxed_with(obj, state, traverse_refs);
    }

    /// Run a `Std::FFI::Destructor` object's destructor function on the resource it holds, leaving
    /// what the run returns in the value field for the release that follows.
    fn build_run_destructor(&mut self, obj: &Object<'c>) {
        let fields = &obj.ty.toplevel_tycon_info(self.type_env()).fields;
        assert_eq!(
            [
                fields[DESTRUCTOR_OBJECT_VALUE_FIELD_IDX as usize]
                    .name
                    .as_str(),
                fields[DESTRUCTOR_OBJECT_DTOR_FIELD_IDX as usize]
                    .name
                    .as_str(),
            ],
            ["_value", "_dtor"],
            "`{}` holds its fields in an order the field indices do not name.",
            obj.ty.to_string(),
        );
        // The function applied below comes out of the object's field, not from an operand of
        // whatever operation this release sits inside, so the declaration `apply_lambda` checks
        // says nothing about it. Every release path can reach here.
        let outer_op = self.generating_builtin_op.take();
        let value =
            ObjectFieldType::move_out_struct_field(self, obj, DESTRUCTOR_OBJECT_VALUE_FIELD_IDX);
        let dtor =
            ObjectFieldType::move_out_struct_field(self, obj, DESTRUCTOR_OBJECT_DTOR_FIELD_IDX);
        // The application consumes a reference to the destructor function, and the field keeps the
        // one that the release of the object's own references drops.
        let one = self.context.i64_type().const_int(1, false);
        self.build_retain(dtor.clone(), one, RcState::Unknown);
        let io_act = self.apply_lambda(dtor, vec![value], false).unwrap();
        let res = run_io_or_ios_runner(self, &io_act);
        ObjectFieldType::move_into_struct_field(
            self,
            obj.clone(), // Since `obj` is boxed, it is ok to clone it and discard the result of `move_into_struct_field`.
            DESTRUCTOR_OBJECT_VALUE_FIELD_IDX,
            &res,
        );
        self.generating_builtin_op = outer_op;
    }

    /// Perform `work` — release, mark-global or mark-threaded — on `obj` itself: on its own count
    /// where it is boxed, and on the boxed objects it holds where it is not. What it owns is
    /// reached through the traverser generated for its type, which `build_traverse` writes.
    pub fn build_traverser_work(
        &mut self,
        obj: Object<'c>,
        work: TraverserWorkType,
        state: RcState,
    ) {
        if obj.is_box(self.type_env()) {
            self.build_if_nonnull(&obj, "traverser_work", |gc| {
                gc.build_traverser_work_nonnull_boxed(&obj, work, state);
            });
        } else if obj.is_func() {
            // Nothing to do for a func.
        } else {
            // Unboxed case (includes a lambda object).
            match create_traverser(&obj.ty, &vec![], self, Some(work), state) {
                Some(trav) => {
                    // Pass the object as its parts, matching `traverser_type`.
                    let args = obj.part_call_args();
                    self.builder()
                        .build_call(trav, &args, "call_traverser_of_unboxed")
                        .unwrap();
                }
                // A fully unboxed type holds no reference anywhere in it, so `create_traverser`
                // declines it and there is nothing here to traverse.
                None => {}
            }
        }
    }

    /// Traverse a non-null boxed object's owned references (its elements / fields) for `work`
    /// (release / mark). A dynamic object carries its traverser and is called through it; any other
    /// object is traversed by the function generated for its type.
    fn traverse_boxed_refs(&mut self, obj: &Object<'c>, work: TraverserWorkType) {
        let obj_ptr = obj.value(self).into_pointer_value();
        if obj.is_dynamic_object() {
            let trav = obj.extract_trav_from_dynamic(self);
            let trav_ty = traverser_type(self, &obj.ty, true);
            self.builder()
                .build_indirect_call(
                    trav_ty,
                    trav,
                    &[
                        obj_ptr.into(),
                        traverser_work_type(self.context)
                            .const_int(work.0 as u64, false)
                            .into(),
                    ],
                    "call_trav",
                )
                .unwrap();
        } else {
            // A boxed object always has a traverser: `create_traverser` declines only a dynamic
            // object without a capture and a fully unboxed type.
            // The children of a boxed object are traversed when its count reaches zero, and what
            // is known about the object itself says nothing about them, so they keep the dispatch.
            let trav = create_traverser(&obj.ty, &vec![], self, Some(work), RcState::Unknown)
                .unwrap_or_else(|| {
                    panic!("No traverser for the boxed type {}.", obj.ty.to_string())
                });
            self.builder()
                .build_call(trav, &[obj_ptr.into()], "call_trav")
                .unwrap();
        }
    }

    /// Release a non-null boxed object, emitting `traverse_refs` to release the references it owns
    /// once the refcount reaches zero, before the object is freed.
    fn build_release_boxed_with(
        &mut self,
        obj: &Object<'c>,
        state: RcState,
        traverse_refs: impl FnOnce(&mut Self),
    ) {
        // Get pointer to the object.
        let obj_ptr = obj.value(self).into_pointer_value();
        if state == RcState::Global {
            self.build_assert_refcnt_state_global(obj_ptr);
            return;
        }

        // Branch by refcnt_state.
        let current_func = self.current_function();
        let (local_bb, threaded_bb, global_bb) = self.build_branch_by_refcnt_state(obj_ptr, state);
        let destruction_bb = self
            .context
            .append_basic_block(current_func, "destruction_bb");
        let end_bb = self
            .context
            .append_basic_block(current_func, "end_release_bb");

        // Implement local_bb.
        self.builder().position_at_end(local_bb);
        let ptr_to_refcnt = self.get_refcnt_ptr(obj_ptr);

        // Decrement refcnt.
        let old_refcnt = self
            .build_load(
                MemoryRegion::Refcnt,
                refcnt_type(self.context),
                ptr_to_refcnt,
                "",
            )
            .into_int_value();
        let new_refcnt = self
            .builder()
            .build_int_nsw_sub(
                old_refcnt,
                refcnt_type(self.context).const_int(1, false).into(),
                "",
            )
            .unwrap();
        self.build_store(MemoryRegion::Refcnt, ptr_to_refcnt, new_refcnt);

        // Branch to `destruction_bb` if old_refcnt is one.
        let is_refcnt_one = self
            .builder()
            .build_int_compare(
                IntPredicate::EQ,
                old_refcnt,
                refcnt_type(self.context).const_int(1, false),
                "is_refcnt_one",
            )
            .unwrap();
        self.builder()
            .build_conditional_branch(is_refcnt_one, destruction_bb, end_bb)
            .unwrap();

        // Implement threaded_bb.
        if threaded_bb.is_some() {
            let threaded_bb = threaded_bb.unwrap();

            self.builder().position_at_end(threaded_bb);
            let ptr_to_refcnt = self.get_refcnt_ptr(obj_ptr);
            // Decrement refcnt atomically. The decrement acquires as well as releases, so that the
            // thread that brings the count to zero sees every write the other holders made. Keep
            // the acquire in the read-modify-write: ThreadSanitizer draws no happens-before edge
            // from a standalone `fence acquire`, so an acquire moved into one on the way to
            // destruction leaves the code correct while making the race detector report the
            // destructor's reads as racing with those writes. The acquire is free on x86-64, where
            // a `lock`-prefixed read-modify-write already orders both ways; on AArch64 it costs an
            // acquire on every decrement and saves a `dmb` on the destruction path.
            let old_refcnt = self.build_atomicrmw(
                MemoryRegion::Refcnt,
                AtomicRMWBinOp::Sub,
                ptr_to_refcnt,
                refcnt_type(self.context).const_int(1, false),
                AtomicOrdering::AcquireRelease,
            );

            // Destroy the object if old_refcnt is one. The decrement carries the ordering the
            // destruction needs, so this path branches into `destruction_bb` directly, as the
            // other modes do.
            let is_refcnt_one = self
                .builder()
                .build_int_compare(
                    IntPredicate::EQ,
                    old_refcnt,
                    refcnt_type(self.context).const_int(1, false),
                    "is_refcnt_one",
                )
                .unwrap();
            self.builder()
                .build_conditional_branch(is_refcnt_one, destruction_bb, end_bb)
                .unwrap();
        }

        // Implement `destruction_bb`
        self.builder().position_at_end(destruction_bb);

        // Release the object's owned references, then free it.
        traverse_refs(self);
        build_free_boxed(self, obj_ptr, &obj.ty);
        self.builder().build_unconditional_branch(end_bb).unwrap();

        // Implement global_bb.
        if let Some(global_bb) = global_bb {
            self.builder().position_at_end(global_bb);
            self.builder().build_unconditional_branch(end_bb).unwrap();
        }

        self.builder().position_at_end(end_bb);
    }

    /// Mark a boxed object, and through `traverse_refs` every object it owns.
    ///
    /// An object that already carries the mark ends the traversal there, since it owns only
    /// objects carrying the mark or a stronger one. Each object is therefore marked once: the work
    /// is proportional to the objects a value holds, even where one of them is reached along many
    /// paths, and the traversal terminates on a cyclic graph.
    ///
    /// A marked object owns only marked objects because a write in place is the only way it gains
    /// a child, and such a write reaches a marked object through `build_branch_by_is_unique`: a
    /// global object leaves that check as shared and is cloned, and a threaded one is returned to
    /// the local state there. That check stays in place for a value made threaded, since no handle
    /// to a threaded value is uniquely owned as far as unique-check elimination knows, and it drops
    /// a check only on such a value: `Std::mark_threaded` and `Std::FFI::unpack_from_thread` hand
    /// the value back with an `Unknown` provenance, and `Std::FFI::pack_for_thread` hands back only
    /// a pointer (see `MarkThreadedOp::result_prov`).
    fn build_mark_boxed_with(
        &mut self,
        obj: &Object<'c>,
        work: TraverserWorkType,
        traverse_refs: impl FnOnce(&mut Self),
    ) {
        assert!(
            work == TraverserWorkType::mark_global() || work == TraverserWorkType::mark_threaded()
        );
        let marks_global = work == TraverserWorkType::mark_global();

        // Get pointer to the object.
        let obj_ptr = obj.value(self).into_pointer_value();

        let current_func = self.current_function();
        let mark_bb = self
            .context
            .append_basic_block(current_func, "mark_bb@mark_boxed");
        let cont_bb = self
            .context
            .append_basic_block(current_func, "cont_bb@mark_boxed");

        // Load refcnt state.
        let refcnt_state = self.build_load_refcnt_state(obj_ptr, "refcnt_state");

        // Branch by whether or not the object carries the mark. A state covers every state below
        // it, so the object carries the mark where its state reaches the marked one.
        let mark_state = if marks_global {
            RefcntState::GLOBAL
        } else {
            RefcntState::THREADED
        };
        let is_marked = self.build_compare_refcnt_state(
            refcnt_state,
            IntPredicate::UGE,
            mark_state,
            "is_marked",
        );
        self.builder()
            .build_conditional_branch(is_marked, cont_bb, mark_bb)
            .unwrap();

        // Implement mark_bb: mark the object itself, then the objects it owns.
        self.builder().position_at_end(mark_bb);
        self.set_refcnt_state(obj_ptr, mark_state);
        traverse_refs(self);
        self.builder().build_unconditional_branch(cont_bb).unwrap();

        // Set builder's position as preparation for following implementation.
        self.builder().position_at_end(cont_bb);
    }

    /// Release `obj`: decrement the reference count of every boxed object it owns, destroying the
    /// ones whose count reaches zero.
    pub fn release(&mut self, obj: Object<'c>, state: RcState) {
        let prefix = format!("release{}", state.name_suffix());
        self.emit_rc_helper_call(obj, &prefix, "call_release", move |gc, obj| {
            gc.build_traverser_work(obj, TraverserWorkType::release(), state);
        });
    }

    /// Decrement the reference count of a boxed object, releasing what it owns and freeing it
    /// where the count reaches zero. The caller guarantees the object is a non-null boxed pointer.
    pub(crate) fn release_nonnull_boxed(&mut self, obj: &Object<'c>, state: RcState) {
        self.build_traverser_work_nonnull_boxed(obj, TraverserWorkType::release(), state)
    }

    /// Put every boxed object `obj` owns into the global refcount state, in which an object is
    /// neither retained, released nor freed, so that it lives for the rest of the program.
    pub fn mark_global(&mut self, obj: Object<'c>) {
        self.emit_rc_helper_call(obj, "mark_global", "call_mark_global", |gc, obj| {
            gc.build_traverser_work(obj, TraverserWorkType::mark_global(), RcState::Unknown);
        });
    }

    /// Put every boxed object `obj` owns into the threaded refcount state, where a reference count
    /// is updated atomically, so that an object can be held by several threads at once. An object
    /// already in the global state keeps it.
    pub fn mark_threaded(&mut self, obj: Object<'c>) {
        self.emit_rc_helper_call(obj, "mark_threaded", "call_mark_threaded", |gc, obj| {
            gc.build_traverser_work(obj, TraverserWorkType::mark_threaded(), RcState::Unknown);
        });
    }

    /// Load the reference-count state of the boxed object at `obj_ptr`, naming the loaded value
    /// `name` in the emitted code.
    fn build_load_refcnt_state(&mut self, obj_ptr: PointerValue<'c>, name: &str) -> IntValue<'c> {
        let refcnt_state_ptr = self.get_refcnt_state_ptr(obj_ptr);
        self.build_load(
            MemoryRegion::RefcntState,
            refcnt_state_type(self.context),
            refcnt_state_ptr,
            name,
        )
        .into_int_value()
    }

    /// Compare a loaded reference-count state against `state` under `predicate`, naming the result
    /// `name` in the emitted code.
    fn build_compare_refcnt_state(
        &self,
        refcnt_state: IntValue<'c>,
        predicate: IntPredicate,
        state: RefcntState,
        name: &str,
    ) -> IntValue<'c> {
        self.builder()
            .build_int_compare(
                predicate,
                refcnt_state,
                refcnt_state_type(self.context).const_int(state.value() as u64, false),
                name,
            )
            .unwrap()
    }

    /// Put the boxed object at `ptr` alone into `state`, leaving the objects it owns as they are.
    pub(crate) fn set_refcnt_state(&mut self, ptr: PointerValue<'c>, state: RefcntState) {
        let ptr_refcnt_state: PointerValue<'_> = self.get_refcnt_state_ptr(ptr);
        self.build_store(
            MemoryRegion::RefcntState,
            ptr_refcnt_state,
            refcnt_state_type(self.context).const_int(state.value() as u64, false),
        );
    }

    /// Emit code stopping the program with `string` as the report written to stderr.
    pub fn panic(&mut self, string: &str) {
        let string_ptr = self.add_global_string(string).as_pointer_value();
        self.call_runtime(RUNTIME_STOP, &[string_ptr.into()]);
    }

    /// Emit a call to the runtime function named `func_name`, which the module must already
    /// declare.
    pub fn call_runtime(
        &self,
        func_name: &str,
        args: &[BasicMetadataValueEnum<'c>],
    ) -> CallSiteValue<'c> {
        let func = self
            .module
            .get_function(func_name)
            .unwrap_or_else(|| panic!("Runtime function not found: {}", func_name));
        self.builder()
            .build_call(func, args, "call_runtime")
            .unwrap()
    }

    /// Return `obj` from the function being generated when `tail` is set, and hand it back
    /// otherwise, so that a body ending in a value can be generated the same way in both positions.
    ///
    /// # Returns
    /// The object, and `None` in tail position, where it has been returned already.
    pub fn build_tail(&mut self, obj: Object<'c>, tail: bool) -> Option<Object<'c>> {
        if tail {
            self.build_return_object(obj);
            None
        } else {
            Some(obj)
        }
    }

    /// Return `obj` from the current function under the split return ABI (see
    /// `lambda_function_type`): its parts are packed into the flat return value — `void` for none, the
    /// bare part for one, a flat struct built with one `insertvalue` per part for several. Parts too
    /// wide for the return registers are stored through the function's out-pointer instead.
    pub fn build_return_object(&mut self, obj: Object<'c>) {
        let parts: Vec<BasicValueEnum<'c>> = obj.parts().to_vec();
        let part_tys: Vec<BasicTypeEnum<'c>> = parts.iter().map(|p| p.get_type()).collect();
        if self.returns_through_out_pointer(&part_tys) {
            let out_ptr = self.own_out_pointer();
            self.store_out_pointer_buffer(out_ptr, &obj);
            self.builder().build_return(None).unwrap();
            return;
        }
        match parts.len() {
            0 => {
                self.builder().build_return(None).unwrap();
            }
            1 => {
                self.builder().build_return(Some(&parts[0])).unwrap();
            }
            _ => {
                let struct_ty = self.context.struct_type(&part_tys, false);
                let mut val = struct_ty.get_poison();
                for (i, part) in parts.iter().enumerate() {
                    val = self
                        .builder()
                        .build_insert_value(val, *part, i as u32, "pack_return")
                        .unwrap()
                        .into_struct_value();
                }
                self.builder().build_return(Some(&val)).unwrap();
            }
        }
    }

    /// Reconstruct the object a call returns under the split return ABI: a `void` result carries no
    /// part, a single part is the result itself, and several are the fields of the flat struct it
    /// returned. Which of the three applies follows from the return type's part count, which the
    /// shape of the returned value would answer wrongly for a type carried whole. The inverse of
    /// `build_return_object`.
    pub fn unpack_return(
        &mut self,
        call_result: Option<BasicValueEnum<'c>>,
        ret_ty: Arc<TypeNode>,
    ) -> Object<'c> {
        let embedded = ret_ty.get_embedded_type(self);
        let parts: Vec<BasicValueEnum<'c>> = match call_result {
            None => {
                assert_eq!(
                    self.part_count(embedded),
                    0,
                    "a call answering with nothing returns `{}`, which is carried in parts",
                    ret_ty.to_string()
                );
                vec![]
            }
            Some(single_part) if self.part_count(embedded) == 1 => vec![single_part],
            Some(packed) => {
                let packed = packed.into_struct_value();
                (0..packed.get_type().count_fields())
                    .map(|i| {
                        self.builder()
                            .build_extract_value(packed, i, "unpack_return")
                            .unwrap()
                    })
                    .collect()
            }
        };
        Object::from_parts(parts, ret_ty, self)
    }

    /// Whether the global `name` is published to the linker, which it is when another unit reaches
    /// it and this module is the one defining it rather than one holding a copy. Every other global
    /// is internal to the unit defining it, and no other unit declares it, so LLVM optimizes it
    /// knowing every call it has.
    ///
    /// `DividedProgram::published_here` answers this for the names a unit defines, and the digest
    /// naming the unit's object file reads it from there.
    fn published_to_the_linker(&self, name: &FullName) -> bool {
        !self.imported.contains(name) && self.published_names.contains(name)
    }

    /// Add the LLVM function a Fix lambda of type `fn_ty` compiles into, under `name`, and return it.
    /// An uncurried function is one of the program's globals, so it is external where another
    /// compilation unit reaches it by name; a closure function is internal to the unit that lifted
    /// it, so LLVM resolves a collision between two such names by renaming one of them.
    ///
    /// An uncurried function is also registered as the value of `name`, because the bodies that
    /// call it read it by name. Registering here is what leaves no way to declare one and reach it
    /// through a name that resolves to nothing.
    ///
    /// The linkage decided here is also what decides the RC IR's reachability roots: a function
    /// another unit may call has to be one dead-code elimination keeps. `divide_among_units` takes a
    /// unit's roots from `DividedProgram::published_here`, which is what `published_to_the_linker`
    /// reads here, so narrowing the condition below narrows the root set with it.
    pub fn declare_lambda_function(
        &mut self,
        fn_ty: &Arc<TypeNode>,
        name: &FullName,
    ) -> FunctionValue<'c> {
        let llvm_fn_ty = lambda_function_type(fn_ty, self);
        let linkage = if fn_ty.is_func() && self.published_to_the_linker(name) {
            Linkage::External
        } else {
            Linkage::Internal
        };
        let func =
            self.module
                .add_function(&object_file_symbol_name(name), llvm_fn_ty, Some(linkage));
        func.set_call_conventions(self.lambda_calling_convention());
        self.add_out_pointer_attributes(func, fn_ty);
        if fn_ty.is_func() {
            self.add_global_object(name.clone(), func, fn_ty.clone());
        }
        func
    }

    /// State what the out-pointer of `func`, a lambda of type `fn_ty`, names, if its result is
    /// returned through one: a buffer of the result's size (`dereferenceable`) that no other pointer
    /// reaches while the function runs (`noalias`).
    ///
    /// The buffer is a stack slot of the caller or of an ancestor that passed the pointer on, and
    /// nothing but the callee chain that pointer was handed to touches it until the call returns.
    /// With that stated, LLVM tells the accesses to the buffer, which hold a value passed in place
    /// (see `in_out_param_index`), from every other access the function makes.
    fn add_out_pointer_attributes(&mut self, func: FunctionValue<'c>, fn_ty: &Arc<TypeNode>) {
        let ret_part_tys = lambda_return_part_types(fn_ty, self);
        if !self.returns_through_out_pointer(&ret_part_tys) {
            return;
        }
        let buf_ty = self.out_pointer_buffer_type(&fn_ty.get_lambda_dst(), &ret_part_tys);
        let out_ptr = AttributeLoc::Param(0);
        self.add_enum_attribute(func, "noalias", out_ptr);
        let size = self.target_data.get_abi_size(&buf_ty);
        func.add_attribute(
            out_ptr,
            self.context
                .create_enum_attribute(enum_attribute_kind_id("dereferenceable"), size),
        );
    }

    /// Declare the function the program's global `name` is obtained through, register it as that
    /// global's value, and return it. A global of func type is the lambda's own function; any
    /// other global is reached through an accessor function taking no argument and returning its
    /// value.
    ///
    /// The signature is built from the program's global types, which is what makes this the only way
    /// to declare a global: the module that defines one and every module that calls into it read the
    /// same entry, so a global has one signature everywhere it is declared. That agreement is load
    /// bearing and unchecked — an accessor is reached by a direct call, so a module that declared it
    /// to return a value while the defining module returns none reads an undefined value, and neither
    /// the LLVM verifier nor the linker looks at it.
    pub fn declare_program_global(&mut self, name: &FullName) -> Option<FunctionValue<'c>> {
        let ty = self.global_types.get(name).cloned()?;
        if ty.is_func() {
            return Some(self.declare_lambda_function(&ty, name));
        }
        let acc_fn_name = global_accessor_name(name);
        let embedded_ty = ty.get_embedded_type(self);
        let acc_fn_ty = if self.sizeof(&embedded_ty) == 0 {
            self.context.void_type().fn_type(&[], false)
        } else {
            embedded_ty.fn_type(&[], false)
        };
        // The accessor is internal wherever it is: a unit reading a global carries one of its own,
        // so no unit reaches another's. `assert_each_unit_serves_the_globals_it_reads` checks that
        // as the program is divided.
        let acc_fn = self
            .module
            .add_function(&acc_fn_name, acc_fn_ty, Some(Linkage::Internal));
        self.add_global_object(name.clone(), acc_fn, ty);
        Some(acc_fn)
    }

    /// Give `func`, whose body is about to be emitted, its debug-info subprogram and open that
    /// subprogram as the debug scope the body is generated under. The returned guard closes the
    /// scope when it is dropped; it is `None` when the build carries no debug info.
    ///
    /// Attaching the subprogram here, where the body is created, is what keeps it off a function
    /// that has none: LLVM's verifier rejects a `!dbg` attachment on a bodyless declaration, and a
    /// module declares every global it refers to but defines only its own.
    pub fn push_debug_subprogram(
        &mut self,
        func: FunctionValue<'c>,
        span: Option<Span>,
    ) -> Option<PopDebugScopeGuard<'c>> {
        if !self.has_di() {
            return None;
        }
        let fn_name = func.get_name().to_str().unwrap().to_string();
        let subprogram = self.create_debug_subprogram(&fn_name, span);
        func.set_subprogram(subprogram);
        Some(self.push_debug_scope(Some(subprogram.as_debug_info_scope())))
    }

    /// The debug-info subprogram describing the function that carries the symbol name `fn_name`
    /// and is defined at `span`. A function whose source is unknown is recorded at line 0 of the
    /// file that stands for an unknown source.
    fn create_debug_subprogram(&self, fn_name: &str, span: Option<Span>) -> DISubprogram<'c> {
        let (di_builder, di_compile_unit) = self.debug_info.as_ref().unwrap();
        let line_no = if let Some(span) = span.as_ref() {
            span.start_line_no()
        } else {
            0
        };
        let file = self.create_di_file(span.map(|s| s.input));
        let subroutine_type = di_builder.create_subroutine_type(file, None, &[], 0);
        di_builder.create_function(
            di_compile_unit.as_debug_info_scope(),
            fn_name,
            None,
            file,
            line_no as u32,
            subroutine_type,
            true,
            true,
            line_no as u32,
            0,
            false,
        )
    }

    /// Attributes the instructions generated from here on to `span`, until `pop_debug_location`
    /// brings back the location that was current before. `None` leaves them without a line of
    /// their own.
    pub fn push_debug_location(&mut self, span: Option<Span>) {
        self.debug_location.push(span.clone());
        self.set_debug_location(span);
    }

    /// Drops the location pushed last, so the instructions generated from here on carry the one
    /// that was current before it.
    pub fn pop_debug_location(&mut self) {
        self.debug_location.pop();
        self.reset_debug_location();
    }

    /// Attributes the instructions the builder appends from now on to `span`, within the debug
    /// scope the code being generated belongs to. Where it belongs to no debug scope, those
    /// instructions carry no location at all.
    pub fn set_debug_location(&mut self, span: Option<Span>) {
        if let Some(debug_scope) = self.debug_scope() {
            let (line, col) = if let Some(span) = span.as_ref() {
                span.start_line_col()
            } else {
                (0, 0)
            };
            let loc = self.get_di_builder().create_debug_location(
                self.context,
                line as u32,
                col as u32,
                debug_scope,
                None,
            );
            self.builder().set_current_debug_location(loc);
        } else {
            self.builder().unset_current_debug_location();
        }
    }

    /// Attributes the instructions the builder appends from now on to the innermost span still
    /// pushed, which is the location moving the builder within a function has to restore.
    pub fn reset_debug_location(&mut self) {
        self.set_debug_location(flatten_opt(self.debug_location.last().cloned()));
    }

    /// Emit a call to a C function from already-evaluated argument objects and a pre-allocated
    /// return object. Each argument is marshalled to its C scalar (field 0), the function is called,
    /// and the result is written back into the return object (field 1 of the `(IOState, ret)` tuple
    /// when `is_io`, else field 0). A void return writes nothing.
    pub fn build_ffi_call_core(
        &mut self,
        mut ret_obj: Object<'c>,
        fun_name: &Name,
        ret_tycon: &Arc<TyCon>,
        param_tys: &Vec<Arc<TyCon>>,
        is_var_args: bool,
        arg_objs: Vec<Object<'c>>,
        is_io: bool,
    ) -> Object<'c> {
        assert!(
            is_var_args || arg_objs.len() == param_tys.len(),
            "a call of a C function that is not variadic passes one argument per declared parameter"
        );

        // Get c function
        let c_fun = CSignature::of_ffi_call(ret_tycon, param_tys, is_var_args)
            .get_or_declare_in_module(fun_name, self);

        // Get argument values. An argument past the declared parameters travels through `...`, where
        // C widens it before the function reads it.
        let args_vals = arg_objs
            .iter()
            .enumerate()
            .map(|(i, arg_obj)| {
                let val = arg_obj.extract_field(self, 0);
                if i < param_tys.len() {
                    val.into()
                } else {
                    promote_through_ellipsis(val, &arg_obj.ty, self).into()
                }
            })
            .collect::<Vec<_>>();

        // Call c function
        let call_site = self
            .builder()
            .build_call(c_fun, &args_vals, &format!("FFI_CALL({})", fun_name))
            .unwrap();
        match call_site.try_as_basic_value() {
            ValueKind::Basic(ret_c_val) => {
                // What the C function returns is outside what Fix's types say, so fix its bits here.
                let ret_c_val = self.build_freeze(ret_c_val, "result@FFI_CALL");
                if is_io {
                    let ret_struct_ty = type_tycon(ret_tycon).get_struct_type(self);
                    let ret_struct_val = ret_struct_ty.get_poison();
                    let ret_struct_val = self
                        .builder()
                        .build_insert_value(ret_struct_val, ret_c_val, 0, "")
                        .unwrap();
                    ret_obj = ret_obj.insert_field(self, 1, ret_struct_val);
                } else {
                    ret_obj = ret_obj.insert_field(self, 0, ret_c_val);
                }
            }
            // A C function declared to return `void` answers with no value, which leaves the
            // return object holding the `()` the call produces.
            ValueKind::Instruction(_) => {}
        }

        ret_obj
    }

    /// Project the captured value at `cap_idx` out of a closure's capture object `cap_name`,
    /// retaining it (a retain-getter).
    ///
    /// # Arguments
    /// * `cap_tys` — the types of all the captured values, which give the capture object its struct
    ///   layout.
    /// * `result_ty` — the type of the projected value.
    pub fn build_capture_project(
        &mut self,
        cap_name: &FullName,
        cap_idx: usize,
        cap_tys: &Vec<Arc<TypeNode>>,
        result_ty: &Arc<TypeNode>,
        state: RcState,
    ) -> Object<'c> {
        let cap_obj = self.get_scoped_obj_noretain(cap_name);
        let cap_obj_ty = make_dynamic_object_ty().get_object_type(cap_tys, self.type_env());
        let cap_obj_struct_ty = cap_obj_ty.to_struct_type(self);
        let cap_val = cap_obj.extract_field_as(
            self,
            cap_obj_struct_ty,
            cap_idx as u32 + DYNAMIC_OBJ_CAP_IDX,
        );
        let obj = Object::new(cap_val, result_ty.clone(), self);
        let one = self.context.i64_type().const_int(1, false);
        self.build_retain(obj.clone(), one, state);
        obj
    }

    /// Whether this module is being built with debug information.
    pub fn has_di(&self) -> bool {
        self.debug_info.is_some()
    }

    /// The builder every debug entity of this module is emitted through. The module is expected to
    /// be built with debug information.
    pub fn get_di_builder(&self) -> &DebugInfoBuilder<'c> {
        &self.debug_info.as_ref().unwrap().0
    }

    /// The compilation unit every debug entity of this module belongs to. The module is expected
    /// to be built with debug information.
    pub fn get_di_compile_unit(&self) -> &DICompileUnit<'c> {
        &self.debug_info.as_ref().unwrap().1
    }

    /// Closes the debug information of this module, resolving what was left open while it was
    /// written, once every subprogram is checked to sit on a function the module defines. A module
    /// built without debug information passes through.
    pub fn finalize_di(&self) {
        if self.has_di() {
            self.assert_no_subprogram_on_declaration();
            self.get_di_builder().finalize();
        }
    }

    /// A debug-info subprogram belongs to a function this module defines. LLVM's verifier rejects
    /// one attached to a function this module only declares, reporting every offending function at
    /// once and naming no cause; this says which function took a subprogram it should not have, at
    /// the point the attachment is still attributable to the code that made it. See
    /// `push_debug_subprogram`, which is where a subprogram is attached.
    fn assert_no_subprogram_on_declaration(&self) {
        for func in self.module.get_functions() {
            if func.count_basic_blocks() == 0 && func.get_subprogram().is_some() {
                panic_with_msg(&format!(
                    "the declaration of `{}` carries a debug info subprogram",
                    func.get_name().to_str().unwrap()
                ));
            }
        }
    }

    /// A symbol this module defines is one an object file's symbol table can hold, which is the
    /// spelling `object_file_symbol_name` gives a Fix name. A symbol carrying
    /// `SYMBOL_VERSION_SEPARATOR` is read by the linker as `symbol@version`, and stops it from
    /// building the dynamic symbol table of a shared library, so this names the offending symbol at
    /// the module that minted it, in every build whatever its output type.
    ///
    /// What the module only declares is left out: the C function `FFI_CALL` names is spelled as the
    /// library spells it, a version specifier included.
    pub fn assert_defined_symbols_fit_a_symbol_table(&self) {
        let defined_function_symbols = self
            .module
            .get_functions()
            .filter(|func| func.count_basic_blocks() > 0)
            .map(|func| func.get_name().to_str().unwrap().to_string());
        let defined_global_symbols = self
            .module
            .get_globals()
            .filter(|global| global.get_initializer().is_some())
            .map(|global| global.get_name().to_str().unwrap().to_string());
        for symbol in defined_function_symbols.chain(defined_global_symbols) {
            if symbol.contains(SYMBOL_VERSION_SEPARATOR) {
                panic_with_msg(&format!(
                    "the symbol `{}` carries `{}`, which a symbol table cannot hold",
                    symbol, SYMBOL_VERSION_SEPARATOR
                ));
            }
        }
    }

    /// The debug info record of the file `src` lives in. A source that is unknown is recorded as
    /// the file `<unknown source>`, so every debug entity has a file to point at.
    pub fn create_di_file(&self, src: Option<SourceFile>) -> DIFile<'c> {
        if let Some(src) = src {
            self.get_di_builder()
                .create_file(&src.get_file_name(), &src.get_file_dir())
        } else {
            self.get_di_builder().create_file("<unknown source>", "")
        }
    }

    /// Return the debug type describing `ty`, building it with `build` only on the first request
    /// and caching the result. A recursive type refers to itself, so `build` may ask for the same
    /// `ty` again before it returns; that inner request resolves to a placeholder node which this
    /// method replaces with the finished type once `build` completes, breaking what would otherwise
    /// be unbounded recursion.
    pub fn get_or_build_di_type(
        &mut self,
        ty: &Arc<TypeNode>,
        build: impl FnOnce(&mut Self) -> DIType<'c>,
    ) -> DIType<'c> {
        if let Some(cached) = self.di_type_cache.get(ty) {
            return *cached;
        }
        if let Some(placeholder) = self.di_type_placeholders.get(ty) {
            return placeholder.as_type();
        }
        let placeholder = unsafe {
            self.get_di_builder()
                .create_placeholder_derived_type(self.context)
        };
        self.di_type_placeholders.insert(ty.clone(), placeholder);
        let real = build(self);
        // inkwell's safe `replace_placeholder_derived_type` only accepts a derived type as the
        // replacement, but a struct's debug type is a composite type, so replace through the C API
        // that inkwell itself wraps.
        unsafe {
            LLVMMetadataReplaceAllUsesWith(placeholder.as_mut_ptr(), real.as_mut_ptr());
        }
        self.di_type_placeholders.remove(ty);
        self.di_type_cache.insert(ty.clone(), real);
        real
    }

    /// Records the local named `name`, holding `obj`, as a variable a debugger can inspect by that
    /// name: the value is stored into a stack slot of its own, and the debug information declares
    /// that slot to be the variable.
    pub fn create_debug_local_variable(&mut self, name: &Name, obj: &Object<'c>) {
        // Push the value on the stack.
        let obj_val = obj.value(self);
        let storage =
            self.build_alloca_at_entry(obj_val.get_type(), "alloca@create_debug_local_variable");
        self.build_store(MemoryRegion::Data, storage, obj_val);

        let embed_ty = obj.debug_embedded_ty(self);
        let loc_var = self.get_di_builder().create_auto_variable(
            self.debug_scope().unwrap(),
            &name.to_string(),
            self.create_di_file(None), // TODO: give more good source location.
            0, // TODO: give more good source location. Should show defined location?
            embed_ty,
            true,
            0,
            0, // TODO: What is this?
        );
        self.get_di_builder().insert_declare_at_end(
            storage,
            Some(loc_var),
            None,
            self.builder().get_current_debug_location().unwrap(),
            self.builder().get_insert_block().unwrap(),
        );
    }

    /// The bits of `val` read as a value of `to_ty`. The two types may differ in size, in which case
    /// the value travels through a stack slot wide enough for both.
    pub fn bit_cast(
        &mut self,
        val: BasicValueEnum<'c>,
        to_ty: BasicTypeEnum<'c>,
    ) -> BasicValueEnum<'c> {
        let (from_ty, to_ty) = (val.get_type(), to_ty);
        if from_ty == to_ty {
            return val;
        }
        // If the types are not equal, we need to use alloca to bit cast.
        let (from_size, to_size) = (self.sizeof(&from_ty), self.sizeof(&to_ty));
        let larger_ty = if from_size > to_size { from_ty } else { to_ty };
        let ptr = self.build_alloca_at_entry(larger_ty, "alloca@bit_cast");
        // Where the store of `val` leaves a byte the load reads -- a wider `to_ty`, or padding
        // inside `from_ty` -- writing zero over the slot first puts a value in that byte. The zero
        // is written as an array of bytes, so that the padding of `larger_ty` is written too.
        if from_size < to_size || self.has_padding(from_ty) {
            let slot_bytes_ty = self
                .context
                .i8_type()
                .array_type(self.sizeof(&larger_ty) as u32);
            self.build_store(MemoryRegion::Data, ptr, slot_bytes_ty.const_zero());
        }
        self.build_store(MemoryRegion::Data, ptr, val);
        self.build_load(MemoryRegion::Data, to_ty, ptr, "bit_cast")
    }

    /// `val` with its undefined bits fixed: one value that answers the same to every read of it.
    ///
    /// A value reaching the program from outside what Fix's types cover -- a C function's result --
    /// can carry bits LLVM holds to be undefined, and a read of such a bit may answer differently
    /// each time. Freezing chooses one answer and holds it for every reader, so the value can be
    /// stated to hold no undefined bit at all.
    ///
    /// A `freeze` names a value rather than work the machine does, so it adds no machine code.
    pub fn build_freeze(&self, val: BasicValueEnum<'c>, name: &str) -> BasicValueEnum<'c> {
        // inkwell wraps no `freeze`, so reach the instruction through the C API it is built on.
        let name = CString::new(name).expect("an LLVM value name holds no NUL byte");
        unsafe {
            BasicValueEnum::new(LLVMBuildFreeze(
                self.builder().as_mut_ptr(),
                val.as_value_ref(),
                name.as_ptr(),
            ))
        }
    }

    /// Whether `ty` holds padding: a byte no field of it owns, which a store of a value of `ty`
    /// leaves as it was.
    ///
    /// A struct whose field is aligned past the end of the field before it holds such a byte, and
    /// so does an array of such a struct.
    fn has_padding(&mut self, ty: BasicTypeEnum<'c>) -> bool {
        match ty {
            BasicTypeEnum::StructType(st) => {
                let fields = st.get_field_types();
                let fields_size: u64 = fields.iter().map(|field| self.sizeof(field)).sum();
                fields_size != self.sizeof(&ty)
                    || fields.into_iter().any(|field| self.has_padding(field))
            }
            BasicTypeEnum::ArrayType(at) => {
                let element_ty = at.get_element_type();
                self.sizeof(&element_ty) * at.len() as u64 != self.sizeof(&ty)
                    || self.has_padding(element_ty)
            }
            // A scalar -- an integer, a float, a pointer -- is the bytes it occupies, so a store
            // of one writes all of them.
            _ => false,
        }
    }

    /// Add a named enum attribute (e.g. `noreturn`, `noalias`) to a function. Enum attributes
    /// must be created through their kind id; a string attribute of the same name is silently
    /// ignored by LLVM.
    pub fn add_enum_attribute(&self, func: FunctionValue<'c>, name: &str, loc: AttributeLoc) {
        let kind = enum_attribute_kind_id(name);
        func.add_attribute(loc, self.context.create_enum_attribute(kind, 0));
    }

    /// Mark a value crossing the C boundary as one the ABI extends to the unit it travels in, on a
    /// target whose C ABI makes that extension.
    ///
    /// A C compiler puts the extension on every such parameter and result there, and a Fix function
    /// reaching C carries it for the same reason: without it a C function reading the value takes
    /// whatever the bits above it happen to hold. On a target whose ABI leaves the bits to the
    /// reader, the attribute would promise what the other side never does, so it is left off.
    /// `CIntegerExtension` holds which values need one and why.
    ///
    /// Two descriptions a program writes of one C function agree on the extension at each position —
    /// that is what `Program::validate_c_function_calls` decides — so a position written twice in
    /// Fix source is written with the same attribute both times.
    pub fn add_c_integer_extension_attribute(
        &self,
        func: FunctionValue<'c>,
        loc: AttributeLoc,
        tycon: &TyCon,
    ) {
        if !self.c_abi_extends_narrow_integers {
            return;
        }
        let Some(extension) = tycon.c_integer_extension() else {
            return;
        };
        self.add_enum_attribute(func, extension.attribute_name(), loc);
    }

    /// Have every function in the module keep its frame pointer. macOS `backtrace()` walks the
    /// chain of frame pointers, so a frame that drops its own is a frame the backtrace stops at.
    pub fn add_frame_pointer_attribute_to_all_functions(&self) {
        for function in module_functions(self.module) {
            // Add "frame-pointer"="all" attribute to ensure frame pointers are always kept
            function.add_attribute(
                AttributeLoc::Function,
                self.context.create_string_attribute("frame-pointer", "all"),
            );
        }
    }
}

/// The functions `module` holds, defined and declared alike, in the order LLVM keeps them.
pub(crate) fn module_functions<'c>(module: &Module<'c>) -> impl Iterator<Item = FunctionValue<'c>> {
    successors(module.get_first_function(), |function| {
        function.get_next_function()
    })
}

/// The kind id LLVM knows the enum attribute `name` under.
///
/// An enum attribute is created from its kind id, and a name LLVM does not know yields kind id 0,
/// whose attribute every consumer ignores. Asking for an attribute that does nothing is a mistake
/// in the caller, so the lookup panics on it.
pub(crate) fn enum_attribute_kind_id(name: &str) -> u32 {
    let kind_id = Attribute::get_named_enum_kind_id(name);
    assert!(
        kind_id != 0,
        "LLVM does not know the enum attribute `{}`.",
        name
    );
    kind_id
}

/// Whether `v` is the integer constant 1. An integer the program computes at run time answers
/// `false`, whatever it turns out to hold.
pub(crate) fn is_const_one(v: IntValue) -> bool {
    v.get_zero_extended_constant() == Some(1)
}

/// The name under which the value `name` enters the symbol table of an object file.
///
/// A Fix name carries `SYMBOL_VERSION_SEPARATOR` wherever it names a field getter, and a symbol
/// table cannot hold that character, so it is written as `SYMBOL_VERSION_SEPARATOR_SUBSTITUTE`
/// here. Every symbol a Fix name reaches an object file under is written through this function,
/// which is what makes the module defining a value and the modules calling into it name it
/// identically.
///
/// # Examples
///
/// The getter of the field `x` of `Main::Point` is the Fix name `Main::Point::@x`, and enters a
/// symbol table as `Main::Point::$x`.
pub(crate) fn object_file_symbol_name(name: &FullName) -> String {
    let name = name.to_string();
    assert!(
        !name.contains(SYMBOL_VERSION_SEPARATOR_SUBSTITUTE),
        "the name `{}` carries `{}`, which stands for `{}` in a symbol table",
        name,
        SYMBOL_VERSION_SEPARATOR_SUBSTITUTE,
        SYMBOL_VERSION_SEPARATOR
    );
    name.replace(
        SYMBOL_VERSION_SEPARATOR,
        SYMBOL_VERSION_SEPARATOR_SUBSTITUTE,
    )
}

/// The name of the LLVM function through which the global `name`, of a type other than a func
/// type, is obtained. It is the name every module — the one defining the global and the ones
/// calling into it — declares and looks the accessor up under.
pub(crate) fn global_accessor_name(name: &FullName) -> String {
    format!("Get#{}", object_file_symbol_name(name))
}
