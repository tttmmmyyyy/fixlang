use crate::configuration::OutputFileType;
use crate::constants::{
    C_ENTRY_POINT_NAME, GLOBAL_VAR_NAME_ARGC, GLOBAL_VAR_NAME_ARGV, INIT_FLAG_BITS,
    INIT_FLAG_INITIALIZED, INIT_FLAG_INITIALIZING, INIT_FLAG_UNINITIALIZED,
};
use crate::generator::Generator;
use crate::constants::ARRAY_STORAGE_ALLOC_SLACK;
use crate::object::{
    build_array_storage_alloc_offset, build_array_storage_is_aligned, build_gep_within_allocation,
    int_type_of_bits, read_alloc_offset, write_alloc_offset,
};
use crate::tbaa::MemoryRegion;
use inkwell::attributes::AttributeLoc;
use inkwell::context::Context;
use inkwell::module::Linkage;
use inkwell::types::{BasicMetadataTypeEnum, FunctionType, IntType};
use inkwell::values::{BasicValue, FunctionValue};
use inkwell::{AddressSpace, AtomicOrdering, IntPredicate};

/// The runtime function that ends the program where a check has failed, writing the C string it
/// takes to standard error as the report. It returns to no one.
pub const RUNTIME_STOP: &str = "fixruntime_stop";
/// The runtime function that reports an array index outside the array and ends the program. It
/// takes the index and the size, and returns to no one.
pub const RUNTIME_INDEX_OUT_OF_RANGE: &str = "fixruntime_index_out_of_range";
/// The runtime function that reports a negative array size or capacity and ends the program. It
/// takes the size, and returns to no one.
pub const RUNTIME_NEGATIVE_ARRAY_SIZE: &str = "fixruntime_negative_array_size";
/// The runtime function that reports an array capacity beyond what an element buffer can hold and
/// ends the program. It takes the capacity, and returns to no one.
pub const RUNTIME_ARRAY_SIZE_OVERFLOW: &str = "fixruntime_array_size_overflow";
/// The runtime function that reports arithmetic whose result left the range of its signed integer
/// type, and ends the program. It takes the operation's name, whether its operands are read as
/// signed, and its two operands widened to 128 bits, each as its low 64 bits followed by its high 64
/// bits, and returns to no one.
pub const RUNTIME_SIGNED_OVERFLOW: &str = "fixruntime_signed_overflow";
/// The runtime function that reports a shift whose amount is outside the range the shift is defined
/// on, and ends the program. It takes the operation's name, whether the amount is read as signed,
/// and the amount widened to 128 bits, as its low 64 bits followed by its high 64 bits, and returns
/// to no one.
pub const RUNTIME_SHIFT_AMOUNT_OUT_OF_RANGE: &str = "fixruntime_shift_amount_out_of_range";
/// The runtime function that reports a floating-point value whose truncation lies outside the range
/// of the integer type it is converted to, and ends the program. It takes the conversion's name and
/// the value widened to `double`, and returns to no one.
pub const RUNTIME_FLOAT_TO_INTEGER_OUT_OF_RANGE: &str = "fixruntime_float_to_integer_out_of_range";
/// libc `sprintf`, which writes a formatted value into a buffer the caller provides.
pub const RUNTIME_SPRINTF: &str = "sprintf";
/// The runtime function a `--threaded` build initializes each global value through. It takes the
/// global's initialization flag and a function of no arguments that stores the value, runs that
/// function in the first thread to call it, and returns in every thread once the value is stored.
pub const RUNTIME_RUN_ONCE: &str = "fixruntime_run_once";
/// libc `sched_yield`, which gives up the processor to another thread.
pub const RUNTIME_SCHED_YIELD: &str = "sched_yield";
/// The runtime function giving the number of command line arguments the program was started with.
pub const RUNTIME_GET_ARGC: &str = "fixruntime_get_argc";
/// The runtime function giving the command line argument at an index, as a C string.
pub const RUNTIME_GET_ARGV: &str = "fixruntime_get_argv";
/// libc `malloc`, declared here with a 64-bit size parameter.
///
/// inkwell's `build_malloc` / `build_array_malloc` wrap LLVM's `CallInst::CreateMalloc`, which
/// declares `malloc` with an i32 size parameter and truncates the size before the call, breaking
/// allocations of 4 GiB and more.
pub const RUNTIME_MALLOC: &str = "malloc";

/// `realloc`, declared with an i64 size parameter for the same reason as
/// `RUNTIME_MALLOC`: it resizes a single malloc block in place when it can, so
/// growing a uniquely owned array's capacity avoids copying its elements.
pub const RUNTIME_REALLOC: &str = "realloc";

/// The runtime function that moves a uniquely held `#ArrayStorage` to a block of a larger capacity.
/// It takes the storage, the new capacity, the number of elements the storage holds, the bytes ahead
/// of its element buffer and the bytes one element takes there, and returns the storage's new
/// address. See `build_grow_array_storage_function`.
pub const RUNTIME_GROW_ARRAY_STORAGE: &str = "fixruntime_grow_array_storage";
/// The prefix under which the compiler names the runtime's own functions, and the globals holding
/// `argc` and `argv`.
pub const RUNTIME_NAME_PREFIX: &str = "fixruntime_";

/// Why the C function name `name` is one the compiler writes the body of when it builds an `output`
/// artifact, phrased to follow "cannot be the name of ...: "; `None` where the program is free to
/// define the function itself.
///
/// A module holds one function under a name, and LLVM renames whichever of two definitions arrives
/// second rather than reporting them. So where the compiler writes a body, a program that writes
/// one too gets a silently renamed function and a program that does not do what it says.
///
/// A C function the compiler only *calls* is not here. Supplying that definition is what linking an
/// object file of one's own does, and it reaches the same place: the compiler emits a call to an
/// undefined symbol either way, and the linker binds it to whatever definition the program brings.
/// Interposing on the C library is therefore the program's to do, and `Document.md` says what it
/// costs.
///
/// # Arguments
/// * `output` — what is being built. The entry point is written into an executable alone, so a
///   dynamic library is free to carry a `main` of its own.
pub fn compiler_defined_c_function_reason(name: &str, output: OutputFileType) -> Option<String> {
    if name == C_ENTRY_POINT_NAME && output == OutputFileType::Executable {
        return Some(
            "it is the entry point of the program, which the compiler defines".to_string(),
        );
    }
    if name.starts_with(RUNTIME_NAME_PREFIX) {
        return Some(format!(
            "a name beginning with `{}` belongs to the Fix runtime",
            RUNTIME_NAME_PREFIX
        ));
    }
    None
}

/// Emits the runtime support functions into the module: their declarations when
/// `mode` is `Declare`, the bodies of the ones implemented here when it is `Implement`.
pub fn build_runtime<'c, 'm>(gc: &mut Generator<'c, 'm>, mode: BuildMode) {
    let i64_ty = gc.context.i64_type();
    let ptr_ty = gc.context.ptr_type(AddressSpace::from(0));
    declare_noreturn_runtime_function(gc, mode, RUNTIME_STOP, &[ptr_ty.into()]);
    declare_noreturn_runtime_function(
        gc,
        mode,
        RUNTIME_INDEX_OUT_OF_RANGE,
        &[i64_ty.into(), i64_ty.into()],
    );
    declare_noreturn_runtime_function(gc, mode, RUNTIME_NEGATIVE_ARRAY_SIZE, &[i64_ty.into()]);
    declare_noreturn_runtime_function(gc, mode, RUNTIME_ARRAY_SIZE_OVERFLOW, &[i64_ty.into()]);
    let i32_ty = gc.context.i32_type();
    declare_noreturn_runtime_function(
        gc,
        mode,
        RUNTIME_SIGNED_OVERFLOW,
        &[
            ptr_ty.into(),
            i32_ty.into(),
            i64_ty.into(),
            i64_ty.into(),
            i64_ty.into(),
            i64_ty.into(),
        ],
    );
    declare_noreturn_runtime_function(
        gc,
        mode,
        RUNTIME_SHIFT_AMOUNT_OUT_OF_RANGE,
        &[ptr_ty.into(), i32_ty.into(), i64_ty.into(), i64_ty.into()],
    );
    declare_noreturn_runtime_function(
        gc,
        mode,
        RUNTIME_FLOAT_TO_INTEGER_OUT_OF_RANGE,
        &[ptr_ty.into(), gc.context.f64_type().into()],
    );
    build_sprintf_function(gc, mode);
    if gc.config.threaded {
        build_run_once_function(gc, mode);
    }
    build_get_argc_function(gc, mode);
    build_get_argv_function(gc, mode);
    declare_allocator_function(gc, mode, RUNTIME_MALLOC, &[i64_ty.into()]);
    declare_allocator_function(gc, mode, RUNTIME_REALLOC, &[ptr_ty.into(), i64_ty.into()]);
    build_grow_array_storage_function(gc, mode);
}

/// Which part of a runtime function a call in `build_runtime` emits.
///
/// The runtime functions split into two groups: those provided externally (by
/// the C runtime, e.g. `malloc`), which need only a declaration, and those
/// implemented in this module (e.g. `fixruntime_get_argc`), which also
/// need a body. Each build pass runs once in `Declare` mode and once in
/// `Implement` mode.
#[derive(PartialEq, Eq, Debug, Copy, Clone)]
pub enum BuildMode {
    /// Add the function's declaration (signature) to the module.
    Declare,
    /// Emit the body of a function that this module implements itself.
    Implement,
}

/// Declare a runtime function that ends the program: it takes `param_types`, returns nothing, and
/// is marked `noreturn` so LLVM knows control never continues past a call to it.
///
/// Without `noreturn`, a bounds-check failure path (which calls the function and then flows to a
/// merge) keeps contributing a `poison` value to the merge, forcing an aggregate phi that hides the
/// array size and defeats bounds-check elimination.
///
/// The functions declared here are the ones `runtime.c` defines with `FIXRUNTIME_STOPS` and without
/// `static`, and the two sets must stay the same.
fn declare_noreturn_runtime_function<'c, 'm>(
    gc: &Generator<'c, 'm>,
    mode: BuildMode,
    name: &str,
    param_types: &[BasicMetadataTypeEnum<'c>],
) {
    let fn_ty = gc.context.void_type().fn_type(param_types, false);
    let Some(func) = declare_external_runtime_function(gc, mode, name, fn_ty) else {
        return;
    };
    gc.add_enum_attribute(func, "noreturn", AttributeLoc::Function);
}

/// Declare the runtime function `name` of type `fn_ty`, whose body the program links against rather
/// than this module writing it.
///
/// Returns the declaration this call added, for the caller to put attributes on. It is `None` where
/// nothing was added: outside `Declare` mode, and where the module already holds the name, which the
/// caller's attributes are on already.
fn declare_external_runtime_function<'c, 'm>(
    gc: &Generator<'c, 'm>,
    mode: BuildMode,
    name: &str,
    fn_ty: FunctionType<'c>,
) -> Option<FunctionValue<'c>> {
    if mode != BuildMode::Declare {
        return None;
    }
    if gc.module.get_function(name).is_some() {
        return None;
    }
    Some(gc.module.add_function(name, fn_ty, None))
}

/// Prepare the runtime function `name` of type `fn_ty`, which this module implements itself: in
/// `Declare` mode add its declaration, in `Implement` mode look the declaration up.
///
/// Returns the function whose body the caller is to emit, and `None` in `Declare` mode, where there
/// is no body to emit yet.
fn declare_or_lookup_runtime_function<'c, 'm>(
    gc: &Generator<'c, 'm>,
    mode: BuildMode,
    name: &str,
    fn_ty: FunctionType<'c>,
) -> Option<FunctionValue<'c>> {
    match mode {
        BuildMode::Declare => {
            if gc.module.get_function(name).is_none() {
                gc.module.add_function(name, fn_ty, Some(Linkage::External));
            }
            None
        }
        BuildMode::Implement => Some(
            gc.module
                .get_function(name)
                .unwrap_or_else(|| panic!("Runtime function {} is not declared", name)),
        ),
    }
}

/// Declare `sprintf`, which takes the output buffer and the format string and goes on to take the
/// values the format names.
fn build_sprintf_function<'c, 'm>(gc: &Generator<'c, 'm>, mode: BuildMode) {
    let ptr_ty = gc.context.ptr_type(AddressSpace::from(0));
    let fn_ty = gc.context.i32_type().fn_type(
        &[
            ptr_ty.into(), /* output buffer */
            ptr_ty.into(), /* format */
        ],
        true,
    );
    declare_external_runtime_function(gc, mode, RUNTIME_SPRINTF, fn_ty);
}

/// The integer type of a global value's initialization flags, which hold one of the `INIT_FLAG_*`
/// values.
pub fn init_flag_type<'c>(context: &'c Context) -> IntType<'c> {
    int_type_of_bits(context, INIT_FLAG_BITS)
}

/// Build `fixruntime_run_once`, which takes a global value's initialization flag and the function
/// storing the value, and the declaration of `sched_yield` it calls. The function runs `init` in
/// the first thread to call it, and returns in every thread once `init` has returned in that one:
///
/// ```text
/// until flag, read with acquire ordering, is INIT_FLAG_INITIALIZED:
///     if compare-and-swap(flag: INIT_FLAG_UNINITIALIZED -> INIT_FLAG_INITIALIZING) succeeds:
///         init()
///         store INIT_FLAG_INITIALIZED into flag, with release ordering
///         return
///     sched_yield()
/// ```
///
/// The flag leaves `INIT_FLAG_UNINITIALIZED` at the compare-and-swap and never returns to it, so
/// one thread alone runs `init`. A thread finding the flag set reads it with acquire ordering, so
/// it sees what `init` stored before the release store set it. The compare-and-swap is relaxed: the
/// thread that wins it reads nothing another thread wrote.
///
/// The flag is read before the compare-and-swap is tried, so a thread that first reads the value
/// after another thread has computed it performs no write. An accessor tests a flag its thread has
/// for itself, so a thread calls this function once for each global it reads in each compilation
/// unit, and one call alone of all of those computes the value.
///
/// A thread that arrives while another runs `init` spins, calling `sched_yield` on each turn of the
/// loop. Two threads meet here only when both read a global value for the first time at once.
fn build_run_once_function<'c, 'm>(gc: &mut Generator<'c, 'm>, mode: BuildMode) {
    let ptr_ty = gc.context.ptr_type(AddressSpace::from(0));
    let sched_yield_ty = gc.context.i32_type().fn_type(&[], false);
    declare_external_runtime_function(gc, mode, RUNTIME_SCHED_YIELD, sched_yield_ty);
    let init_ty = gc.context.void_type().fn_type(&[], false);
    let fn_ty = gc
        .context
        .void_type()
        .fn_type(&[ptr_ty.into(), ptr_ty.into()], false);
    let Some(func) = declare_or_lookup_runtime_function(gc, mode, RUNTIME_RUN_ONCE, fn_ty) else {
        return;
    };
    // A global's accessor calls this only until the flag it tests is set.
    gc.add_enum_attribute(func, "cold", AttributeLoc::Function);
    gc.add_enum_attribute(func, "noinline", AttributeLoc::Function);
    let flag_ptr = func.get_nth_param(0).unwrap().into_pointer_value();
    flag_ptr.set_name("init_flag");
    let init = func.get_nth_param(1).unwrap().into_pointer_value();
    let flag_ty = init_flag_type(gc.context);

    let _builder_guard = gc.push_builder();
    let entry_bb = gc.context.append_basic_block(func, "entry");
    let check_bb = gc.context.append_basic_block(func, "check");
    let exchange_bb = gc.context.append_basic_block(func, "exchange");
    let init_bb = gc.context.append_basic_block(func, "initialize");
    let yield_bb = gc.context.append_basic_block(func, "yield");
    let done_bb = gc.context.append_basic_block(func, "done");

    gc.builder().position_at_end(entry_bb);
    gc.builder().build_unconditional_branch(check_bb).unwrap();

    gc.builder().position_at_end(check_bb);
    let flag = gc
        .build_load_ordered(
            MemoryRegion::Data,
            flag_ty,
            flag_ptr,
            Some(AtomicOrdering::Acquire),
            "flag",
        )
        .into_int_value();
    let initialized = gc
        .builder()
        .build_int_compare(
            IntPredicate::EQ,
            flag,
            flag_ty.const_int(INIT_FLAG_INITIALIZED, false),
            "initialized",
        )
        .unwrap();
    gc.builder()
        .build_conditional_branch(initialized, done_bb, exchange_bb)
        .unwrap();

    gc.builder().position_at_end(exchange_bb);
    let exchange = gc
        .builder()
        .build_cmpxchg(
            flag_ptr,
            flag_ty.const_int(INIT_FLAG_UNINITIALIZED, false),
            flag_ty.const_int(INIT_FLAG_INITIALIZING, false),
            AtomicOrdering::Monotonic,
            AtomicOrdering::Monotonic,
        )
        .unwrap();
    let won = gc
        .builder()
        .build_extract_value(exchange, 1, "won")
        .unwrap()
        .into_int_value();
    gc.builder()
        .build_conditional_branch(won, init_bb, yield_bb)
        .unwrap();

    gc.builder().position_at_end(init_bb);
    gc.builder()
        .build_indirect_call(init_ty, init, &[], "")
        .unwrap();
    gc.build_store(
        MemoryRegion::Data,
        flag_ptr,
        flag_ty.const_int(INIT_FLAG_INITIALIZED, false),
    )
    .set_atomic_ordering(AtomicOrdering::Release)
    .expect("a store takes release ordering");
    gc.builder().build_return(None).unwrap();

    gc.builder().position_at_end(yield_bb);
    gc.call_runtime(RUNTIME_SCHED_YIELD, &[]);
    gc.builder().build_unconditional_branch(check_bb).unwrap();

    gc.builder().position_at_end(done_bb);
    gc.builder().build_return(None).unwrap();
}

/// Build `fixruntime_get_argc`, which returns the number of command line arguments the program was
/// started with, together with the module-internal global variable holding that number, which the C
/// `main` function stores it into.
fn build_get_argc_function<'c, 'm>(gc: &mut Generator<'c, 'm>, mode: BuildMode) {
    let argc_gv_ty = gc.context.i32_type();
    let fn_ty = argc_gv_ty.fn_type(&[], false);
    let Some(func) = declare_or_lookup_runtime_function(gc, mode, RUNTIME_GET_ARGC, fn_ty) else {
        return;
    };
    // Add GLOBAL_VAR_NAME_ARGC global variable.
    let argc_gv = gc.module.add_global(argc_gv_ty, None, GLOBAL_VAR_NAME_ARGC);
    argc_gv.set_initializer(&argc_gv_ty.const_zero());
    argc_gv.set_linkage(Linkage::Internal);

    let bb = gc.context.append_basic_block(func, "entry");

    let _builder_guard = gc.push_builder();
    gc.builder().position_at_end(bb);
    let argc_ptr = gc
        .module
        .get_global(GLOBAL_VAR_NAME_ARGC)
        .unwrap()
        .as_basic_value_enum()
        .into_pointer_value();
    let argc = gc
        .build_load(MemoryRegion::Data, argc_gv_ty, argc_ptr, "argc")
        .into_int_value();
    gc.builder().build_return(Some(&argc)).unwrap();
}

/// Build `fixruntime_get_argv`, which returns a pointer to the command line argument string at the
/// index it is given, together with the module-internal global variable holding the argument array,
/// which the C `main` function stores it into.
fn build_get_argv_function<'c, 'm>(gc: &mut Generator<'c, 'm>, mode: BuildMode) {
    let ptr_ty = gc.context.ptr_type(AddressSpace::from(0));
    let fn_ty = ptr_ty.fn_type(&[gc.context.i64_type().into()], false);
    let Some(func) = declare_or_lookup_runtime_function(gc, mode, RUNTIME_GET_ARGV, fn_ty) else {
        return;
    };

    // Add GLOBAL_VAR_NAME_ARGV global variable.
    let argv_gv = gc.module.add_global(ptr_ty, None, GLOBAL_VAR_NAME_ARGV);
    argv_gv.set_initializer(&ptr_ty.const_zero());
    argv_gv.set_linkage(Linkage::Internal);

    let bb = gc.context.append_basic_block(func, "entry");

    let _builder_guard = gc.push_builder();
    gc.builder().position_at_end(bb);
    let idx = func.get_first_param().unwrap().into_int_value();
    let argv_gv_ptr = gc
        .module
        .get_global(GLOBAL_VAR_NAME_ARGV)
        .unwrap()
        .as_basic_value_enum()
        .into_pointer_value();
    let argv_ptr = gc
        .build_load(MemoryRegion::Data, ptr_ty, argv_gv_ptr, "argv")
        .into_pointer_value();

    // Get argv[idx].
    // First, offset argv by idx * size_of_pointer.
    let ptr_int_ty = gc.context.ptr_sized_int_type(&gc.target_data, None);
    let argv_int = gc
        .builder()
        .build_ptr_to_int(argv_ptr, ptr_int_ty, "argv_int")
        .unwrap();
    let idx = gc
        .builder()
        .build_int_z_extend(idx, ptr_int_ty, "idx")
        .unwrap();
    let ptr_size = gc.ptr_size();
    let offset = gc
        .builder()
        .build_int_mul(idx, ptr_int_ty.const_int(ptr_size, false), "offset")
        .unwrap();
    let elem_int = gc
        .builder()
        .build_int_add(argv_int, offset, "elem_int")
        .unwrap();
    let elem_ptr = gc
        .builder()
        .build_int_to_ptr(elem_int, ptr_ty, "elem_ptr")
        .unwrap();

    // Then, load argv[idx] to get the pointer to the argument string.
    let arg_ptr = gc
        .build_load(MemoryRegion::Data, ptr_ty, elem_ptr, "arg_ptr")
        .into_pointer_value();
    gc.builder().build_return(Some(&arg_ptr)).unwrap();
}

/// Declares the C allocator `name`, which takes `param_types` and answers with a pointer, plus the
/// LLVM attributes needed for correct codegen around allocator calls.
///
/// The returned pointer does not alias any other pointer visible to the caller, so it is marked
/// `noalias`. For `realloc` that holds because the pointer passed in is dead from the call onward,
/// whether the block moved or was resized in place.
///
/// `nobuiltin` keeps LLVM from auto-inferring the full set of allocator attributes (`allockind`,
/// `allocsize`, `memory(inaccessiblemem: readwrite)`, ...) via TargetLibraryInfo. Those attributes
/// enable an aggressive CSE on loads around the allocator call that, in refcount-state-checking
/// inner loops, ends up spilling a working register. Measured impact: removing this attribute
/// regresses cp_lib_prime_list by +5.9% and cp_lib_lsegtree by +3.0% in wall clock (hyperfine, 30
/// runs each), with no benchmark in the speedtest suite measurably benefiting from builtin
/// recognition.
/// Build `fixruntime_grow_array_storage`, which gives a uniquely held `#ArrayStorage` a block of a
/// larger capacity with `realloc`, carrying the control block and the elements along when the
/// object has to sit at another distance from the base of the new block.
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
///
/// The parameters are the storage, the new capacity, the number of elements it holds, and the
/// layout of the storage around its element buffer (see `ElementBufferLayout`): the bytes ahead of
/// the buffer and the bytes one element takes. The layout depends on the element type alone, so
/// one function serves every array, and the caller passes constants.
fn build_grow_array_storage_function<'c, 'm>(gc: &mut Generator<'c, 'm>, mode: BuildMode) {
    let i64_ty = gc.context.i64_type();
    let ptr_ty = gc.context.ptr_type(AddressSpace::from(0));
    let fn_ty = ptr_ty.fn_type(
        &[
            ptr_ty.into(), /* storage */
            i64_ty.into(), /* new capacity */
            i64_ty.into(), /* number of elements */
            i64_ty.into(), /* bytes ahead of the element buffer */
            i64_ty.into(), /* bytes per element */
        ],
        false,
    );
    if mode == BuildMode::Declare {
        // The callers' code depends on the attributes, so they are on the declaration every unit
        // sees.
        if gc.module.get_function(RUNTIME_GROW_ARRAY_STORAGE).is_none() {
            let func =
                gc.module
                    .add_function(RUNTIME_GROW_ARRAY_STORAGE, fn_ty, Some(Linkage::External));
            gc.add_enum_attribute(func, "noinline", AttributeLoc::Function);
            gc.add_enum_attribute(func, "cold", AttributeLoc::Function);
        }
        return;
    }
    let func = gc
        .module
        .get_function(RUNTIME_GROW_ARRAY_STORAGE)
        .unwrap_or_else(|| panic!("Runtime function {} is not declared", RUNTIME_GROW_ARRAY_STORAGE));
    let _builder_guard = gc.push_builder();
    let entry_bb = gc.context.append_basic_block(func, "entry");
    gc.builder().position_at_end(entry_bb);
    let param = |i: u32| func.get_nth_param(i).unwrap();
    let storage_ptr = param(0).into_pointer_value();
    let new_cap = param(1).into_int_value();
    let len = param(2).into_int_value();
    let header_size = param(3).into_int_value();
    let elem_stride = param(4).into_int_value();

    let bytes_for = |gc: &mut Generator<'c, 'm>, count, name: &str| {
        let elems = gc.builder().build_int_mul(elem_stride, count, name).unwrap();
        gc.builder().build_int_add(header_size, elems, name).unwrap()
    };
    let sizeof = bytes_for(gc, new_cap, "sizeof");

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
        .build_call(realloc_fn, &[old_base.into(), alloc_size.into()], "new_base")
        .unwrap()
        .try_as_basic_value()
        .unwrap_basic()
        .into_pointer_value();
    let aligned_alloc_offset = build_array_storage_alloc_offset(gc, header_size, new_base);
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
    let live_bytes = bytes_for(gc, len, "live_bytes");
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

fn declare_allocator_function<'c, 'm>(
    gc: &Generator<'c, 'm>,
    mode: BuildMode,
    name: &str,
    param_types: &[BasicMetadataTypeEnum<'c>],
) {
    let fn_ty = gc
        .context
        .ptr_type(AddressSpace::from(0))
        .fn_type(param_types, false);
    let Some(func) = declare_external_runtime_function(gc, mode, name, fn_ty) else {
        return;
    };
    gc.add_enum_attribute(func, "noalias", AttributeLoc::Return);
    gc.add_enum_attribute(func, "nobuiltin", AttributeLoc::Function);
}

#[cfg(test)]
mod tests {
    use super::{
        compiler_defined_c_function_reason, RUNTIME_GET_ARGC, RUNTIME_MALLOC, RUNTIME_STOP,
    };
    use crate::configuration::OutputFileType;
    use crate::constants::C_ENTRY_POINT_NAME;

    /// The compiler writes the entry point into an executable alone, so that a dynamic library is
    /// free to carry a `main` of its own. The runtime's own names are the compiler's whatever is
    /// being built. The C library functions it calls belong to the program either way.
    #[test]
    fn test_which_c_names_the_compiler_writes_the_body_of() {
        assert!(
            compiler_defined_c_function_reason(C_ENTRY_POINT_NAME, OutputFileType::Executable)
                .is_some()
        );
        assert!(compiler_defined_c_function_reason(
            C_ENTRY_POINT_NAME,
            OutputFileType::DynamicLibrary
        )
        .is_none());
        for output in [OutputFileType::Executable, OutputFileType::DynamicLibrary] {
            assert!(compiler_defined_c_function_reason(RUNTIME_STOP, output).is_some());
            assert!(compiler_defined_c_function_reason(RUNTIME_GET_ARGC, output).is_some());
            assert!(compiler_defined_c_function_reason(RUNTIME_MALLOC, output).is_none());
            assert!(compiler_defined_c_function_reason("free", output).is_none());
            assert!(compiler_defined_c_function_reason("c_of_my_own", output).is_none());
        }
    }
}
