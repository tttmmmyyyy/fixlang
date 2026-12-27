pub const NAMESPACE_SEPARATOR: &str = "::";
pub const MODULE_SEPARATOR: &str = ".";

pub const STD_NAME: &str = "Std";
pub const FFI_NAME: &str = "FFI";
pub const IO_NAME: &str = "IO";
/// The field of `Std::IO` holding the action, a function taking an `IOState` to the state after the
/// action and the action's result.
pub const IO_DATA_NAME: &str = "runner";
/// The `Std` value that puts the values reachable from a value into multi-threaded mode.
pub const MARK_THREADED_NAME: &str = "mark_threaded";
/// The `Std::FFI` value that puts the values reachable from a value into multi-threaded mode and
/// gives a pointer through which another thread takes the value.
pub const PACK_FOR_THREAD_NAME: &str = "pack_for_thread";
/// The `Std::FFI` value `Std::FFI::pack_for_thread` is written with.
pub const PACK_FOR_THREAD_IOS_NAME: &str = "_pack_for_thread_ios";
pub const PTR_NAME: &str = "Ptr";
pub const U8_NAME: &str = "U8";
pub const I8_NAME: &str = "I8";
pub const U16_NAME: &str = "U16";
pub const I16_NAME: &str = "I16";
pub const I32_NAME: &str = "I32";
pub const U32_NAME: &str = "U32";
pub const I64_NAME: &str = "I64";
pub const U64_NAME: &str = "U64";
pub const I128_NAME: &str = "I128";
pub const U128_NAME: &str = "U128";
pub const F32_NAME: &str = "F32";
pub const F64_NAME: &str = "F64";
pub const ARROW_NAME: &str = "Arrow";

pub const C_CHAR_NAME: &str = "CChar";
pub const C_UNSIGNED_CHAR_NAME: &str = "CUnsignedChar";
pub const C_SHORT_NAME: &str = "CShort";
pub const C_UNSIGNED_SHORT_NAME: &str = "CUnsignedShort";
pub const C_INT_NAME: &str = "CInt";
pub const C_UNSIGNED_INT_NAME: &str = "CUnsignedInt";
pub const C_LONG_NAME: &str = "CLong";
pub const C_UNSIGNED_LONG_NAME: &str = "CUnsignedLong";
pub const C_LONG_LONG_NAME: &str = "CLongLong";
pub const C_UNSIGNED_LONG_LONG_NAME: &str = "CUnsignedLongLong";
pub const C_SIZE_T_NAME: &str = "CSizeT";
pub const C_FLOAT_NAME: &str = "CFloat";
pub const C_DOUBLE_NAME: &str = "CDouble";

pub const IOSTATE_NAME: &str = "IOState";
pub const BOOL_NAME: &str = "Bool";
pub const ARRAY_NAME: &str = "Array";
pub const PUNCHED_ARRAY_NAME: &str = "PunchedArray";
pub const LAZY_NAME: &str = "Lazy";
pub const FUNCTOR_NAME: &str = "Functor";
pub const TUPLE_NAME: &str = "Tuple";
pub const DESTRUCTOR_NAME: &str = "Destructor";
pub const DESTRUCTOR_OBJECT_VALUE_FIELD_IDX: u32 = 0;
pub const DESTRUCTOR_OBJECT_DTOR_FIELD_IDX: u32 = 1;
pub const STRING_NAME: &str = "String";
pub const MONAD_NAME: &str = "Monad";
pub const CONST_NAME: &str = "Const";
pub const MONAD_BIND_NAME: &str = "bind";
pub const COMPOSE_FUNCTION_NAME: &str = "compose";
/// The name of the Fix value a program starts from: `Main::main`, of type `IO ()`. It holds the
/// same string as `C_ENTRY_POINT_NAME`, which names the C function of the object file.
pub const MAIN_FUNCTION_NAME: &str = "main";
/// The name of the module whose namespace holds the entry point `Main::main`.
pub const MAIN_MODULE_NAME: &str = "Main";
/// The name of the entry point in the object file: the function the C runtime calls once it has set
/// the process up, which the compiler generates to run the program's `IO` action.
pub const C_ENTRY_POINT_NAME: &str = "main";
/// The name of the value `Test::test`, of type `IO ()`, which `fix test` runs as a test without a
/// `TEST[...]` pragma naming it.
pub const TEST_FUNCTION_NAME: &str = "test";
/// The name of the module whose namespace holds `Test::test`.
pub const TEST_MODULE_NAME: &str = "Test";
/// The name of the module a Fix example of a comment is written as. Its `main : IO ()` is what
/// `fix test` starts the example from.
pub const DOC_TEST_MODULE_NAME: &str = "DocTest";
/// The environment variable that tells a program built from several tests which of them to run, by
/// its index among them.
pub const TEST_INDEX_ENV_VAR: &str = "FIX_TEST_INDEX";
/// The mark that has `fix test` report a test as ignored without building it, which a Fix example
/// takes in its info string, as in ```` ```fix,ignore ````, and a `TEST[...]` pragma after the
/// value it names, as in `TEST[f, ignore];`.
pub const TEST_IGNORE_MARK: &str = "ignore";
/// The boxed struct `Std::Box` wrapping one value.
pub const BOX_NAME: &str = "Box";
pub const BOXED_TRAIT_NAME: &str = "Boxed";
pub const WITH_RETAINED_NAME: &str = "with_retained";
#[allow(unused)]
pub const ARRAY_ACT_NAME: &str = "act";
pub const BUILTIN_ACT_NAME: &str = "_unsafe_act_bounds_unchecked";
pub const INDEXABLE_TRAIT_NAME: &str = "Indexable";
pub const INDEXABLE_TRAIT_ACT_NAME: &str = "act_at_index";

// Array methods.
pub const ARRAY_UNSAFE_GET_BOUNDS_UNCHECKED: &str = "unsafe_get_bounds_unchecked";
pub const ARRAY_CHECK_RANGE: &str = "_check_range";
pub const ARRAY_CHECK_SIZE: &str = "_check_size";
pub const ARRAY_UNSAFE_EMPTY_NAME: &str = "_unsafe_empty_capacity_unchecked";

// Structure methods.
/// The head of the name of a struct field's getter, which reads the field out of a value: the
/// getter of the field `x` is named `@x`, in the namespace of the struct the field belongs to.
pub const STRUCT_GETTER_SYMBOL: &str = "@";
pub const STRUCT_SETTER_SYMBOL: &str = "set_";
pub const STRUCT_MODIFIER_SYMBOL: &str = "mod_";
pub const STRUCT_ACT_SYMBOL: &str = "act_";
/// What the name of each accessor the compiler defines for a struct field writes before the
/// field's name: `@x`, `set_x`, `mod_x` and `act_x` for the field `x`.
pub const STRUCT_ACCESSOR_PREFIXES: [&str; 4] = [
    STRUCT_GETTER_SYMBOL,
    STRUCT_SETTER_SYMBOL,
    STRUCT_MODIFIER_SYMBOL,
    STRUCT_ACT_SYMBOL,
];

// The spelling of a Fix name in an object file's symbol table.
/// The character an object file's symbol table cannot hold. ELF reads it in a symbol name as the
/// separator of `symbol@version`, so GNU ld refuses a symbol carrying one while it builds the
/// dynamic symbol table of a shared library. A Fix name carries one wherever it names a field
/// getter (`STRUCT_GETTER_SYMBOL`).
pub const SYMBOL_VERSION_SEPARATOR: &str = "@";

/// What `SYMBOL_VERSION_SEPARATOR` is written as in a symbol table. `$` is legal there, and no Fix
/// name contains it, so the two spellings stand for the same set of names.
pub const SYMBOL_VERSION_SEPARATOR_SUBSTITUTE: &str = "$";

// Union methods.
pub const UNION_AS_SYMBOL: &str = "as_";
pub const UNION_IS_SYMBOL: &str = "is_";
pub const UNION_MOD_SYMBOL: &str = "mod_";
/// What the name of each accessor the compiler defines for a union variant writes before the
/// variant's name: the constructor `v`, written as the variant's name alone, and `as_v`, `is_v` and
/// `mod_v` for the variant `v`.
pub const UNION_ACCESSOR_PREFIXES: [&str; 4] =
    ["", UNION_AS_SYMBOL, UNION_IS_SYMBOL, UNION_MOD_SYMBOL];

// Names used by compiler.
/// The name of the func type constructors, followed by the number of arguments: `#Func2` is the
/// func type of two arguments.
pub const FUNC_NAME: &str = "#Func";
pub const DYNAMIC_OBJECT_NAME: &str = "#DynamicObject";
/// The internal boxed type holding an array's refcount and raw element buffer. Like `#DynamicObject`,
/// its `#` prefix makes it un-nameable in source, so it cannot leak out of `Array`'s interface.
pub const ARRAY_STORAGE_NAME: &str = "#ArrayStorage";
pub const PARAM_NAME: &str = "#param";
pub const INSTANCIATED_NAME_SEPARATOR: &str = "#";
pub const STRUCT_PUNCH_SYMBOL: &str = "#punch_";
pub const STRUCT_PLUG_IN_SYMBOL: &str = "#plug_in_";
pub const PUNCHED_TYPE_SYMBOL: &str = "#PunchedAt";
/// The name standing for the captured environment of a lambda. Every lambda binds it implicitly, so
/// it is the one local name that the free variables of an expression leave out.
pub const CAP_NAME: &str = "#CAP";
/// The suffix, followed by a hash of how the lambda sets it is made for are represented, of a copy
/// of a symbol or of a type constructor that lambda set specialization makes.
pub const LS_COPY_SUFFIX: &str = "#ls";
/// The suffix, followed by the lambda's position among the lambdas of its symbol, of the global
/// function lambda set specialization lifts a lambda to.
pub const LS_LAM_SUFFIX: &str = "#ls_lam";
/// The prefix of the type constructor of the capture struct that lambda set specialization
/// represents a value of a set by, where the set's elements make one class.
pub const LS_CAP_PREFIX: &str = "#LsCap";
/// The name of the parameter through which a lambda lifted by lambda set specialization receives
/// its capture struct.
pub const LS_CAP_NAME: &str = "#ls_cap";
/// The prefix, followed by `@` and the union's hash, of the type constructor of the unboxed union
/// that lambda set specialization represents a value of a set by, where the set's elements make two
/// or more classes.
pub const LS_UNION_PREFIX: &str = "#LsUnion";
/// The prefix, followed by the variant's position, of the name of a variant of a union named with
/// `LS_UNION_PREFIX`.
pub const LS_VARIANT_PREFIX: &str = "v";
/// The local name lambda set specialization gives the capture struct a variant of a union named
/// with `LS_UNION_PREFIX` holds, both where the variant is built and in an arm matching it.
pub const LS_PAYLOAD_NAME: &str = "#ls_payload";
/// The local name lambda set specialization binds the function of a call to, where the function is
/// a value of a union named with `LS_UNION_PREFIX` that the call matches.
pub const LS_FUNC_NAME: &str = "#ls_func";
/// The local name lambda set specialization binds the argument of a call to, where the call matches
/// a value of a union named with `LS_UNION_PREFIX` and passes the argument in each arm.
pub const LS_ARG_NAME: &str = "#ls_arg";
/// The prefix, followed by the operand's position, of the local name lambda set specialization binds
/// an operand of a builtin to, where the operand names a global the rewritten program builds a
/// value for in place of reading it.
pub const LS_OPERAND_PREFIX: &str = "#ls_operand";
/// The local name lambda set specialization binds a value to that it evaluates and then leaves
/// unread: the capture struct of a call whose callee is known by name.
pub const LS_UNREAD_NAME: &str = "#ls_unread";
/// The prefix, followed by a counter, of the local names `decapture_scope_functions` binds.
pub const DECAPTURE_PREFIX: &str = "#decapture";
/// The prefix of the name `collapse_constructions` binds a field value to, so that a reader of the
/// struct is given a name rather than the expression that produced the value.
pub const BOUND_FIELD_PREFIX: &str = "#field";
/// The suffix, followed by a counter, of the global function the argument of an application of
/// `Std::fix` is lifted to.
pub const FIX_DEFUNCT_SUFFIX: &str = "#fix_defunct";
/// The suffix, followed by the number of arguments it takes, of an uncurried function of a global.
pub const UNCURRIED_FUNC_SUFFIX: &str = "#func";
/// The prefix of the type constructor naming a capture struct that `defunctionalize_fix` builds. The
/// struct carries the values that the argument of an application of `Std::fix` captures to the
/// global function that argument is lifted to.
pub const FIX_CAP_PREFIX: &str = "#FixCap";
/// The prefix, followed by a counter, of the parameter through which a function lifted from an
/// application of `Std::fix` receives its capture struct.
pub const FIX_CAP_PARAM_PREFIX: &str = "#fixcap";
/// The first character of a name the compiler generates that must not clash with any name the
/// source writes, such as `#a3` for a type variable the inference creates. No name the source
/// writes starts with it.
pub const GENERATED_NAME_PREFIX: char = '#';
/// The prefix of the type variable standing for the concrete type behind an opaque type. The rest of
/// the name is the name of the opaque type's TyCon, which the type checker reads back off it.
pub const WRAP_OPAQUE_TYVAR_PREFIX: &str = "#wrap_opaque_tyvar_";
/// The prefix of the name of a type variable the inference creates, followed by a number (`#a3`).
pub const INFERENCE_TYVAR_PREFIX: &str = "#a";
/// The prefix of the name of a type variable the compiler makes to stand for an associated type
/// application, followed by a number (`#app0`). No name the inference creates starts with it.
pub const APPLICATION_TYVAR_PREFIX: &str = "#app";
/// The prefix of the name of an opaque type variable the compiler makes to stand for an associated
/// type of an opaque type that a trait constraint is on, followed by a number (`?#app0`).
pub const OPAQUE_APPLICATION_TYVAR_PREFIX: &str = "?#app";
/// The name of the global generated in the namespace of each value whose signature has an opaque
/// type. It wraps the value's definition so that type inference records the concrete type behind the
/// opaque type; instantiation then removes the applications of it.
pub const WRAP_OPAQUE_FUNC_NAME: &str = "#wrap_opaque";

// Struct layout constants.
/// The index of the control block, the field a boxed object's layout begins with.
pub const CONTROL_BLOCK_IDX: u32 = 0;
/// The index at which a boxed object's own fields begin, after its control block.
pub const BOXED_TYPE_DATA_IDX: u32 = CONTROL_BLOCK_IDX + 1;
/// The index of a union's tag among the union's own fields. The fields of a boxed union begin at
/// `BOXED_TYPE_DATA_IDX`, which `first_field_idx` adds.
pub const UNION_TAG_IDX: u32 = 0;
/// The index of a union's payload buffer among the union's own fields, after the tag.
pub const UNION_DATA_IDX: u32 = UNION_TAG_IDX + 1;
/// The width of a union's tag, which holds the index of the variant the value was created as.
pub const UNION_TAG_BITS: u32 = 8;
/// How many variants a union may declare: the indices a tag of `UNION_TAG_BITS` bits tells apart.
pub const MAX_UNION_VARIANTS: usize = 1 << UNION_TAG_BITS;
/// How many capture structs a value of a lambda set represented by a capture struct or a union may
/// lay out in place (lambda set specialization). A set past it is represented by closures.
///
/// A set whose elements capture values of another set held in place lays out that set's capture
/// structs inside its own, once per class of its elements, so a chain of sets each of two classes
/// capturing the one before lays out twice as many at each step. The passes of the RC IR walk a type
/// once per capture struct it lays out (#1008), so without the bound their time doubles at each step
/// of such a chain.
///
/// The bound also limits the boxed leaves of a value. A set past the bound is represented by a
/// closure, and in each later set of the chain, every capture struct that captures that closure
/// holds it as a boxed leaf. A value of a later set therefore holds up to half the bound of boxed
/// leaves, and the provenance analysis copies every leaf of every variable in scope at each `match`
/// (#1015).
///
/// The bound can go once those passes walk a type in time linear in its declaration and the
/// provenance analysis copies only what a `match` arm changes.
pub const MAX_LS_IN_PLACE_CAPTURE_STRUCTS: u64 = 1 << 6;
/// How many words a value of a lambda set represented by a capture struct or a union may take, laid
/// out in place, where an array or a boxed struct or union stores the set's values (lambda set
/// specialization). Past it, the capture structs of the set's classes that take more than a word are
/// boxed.
///
/// Each element of an array, and each object of a boxed type, holds a value of its own laid out in
/// place. An array filled with one function capturing eight arrays would take 24 words per element
/// with an unboxed capture struct, and one word with a boxed one, whose captured values the elements
/// share.
pub const MAX_LS_STORED_VALUE_WORDS: usize = 4;
/// How many classes the elements of a lambda set represented by a union may make (lambda set
/// specialization), which is how many variants that union may have. A set past it is represented
/// by closures.
///
/// The time the passes of the RC IR spend on a value of a union grows faster than linearly in the
/// union's variants (#1009). A set of a few dozen classes, such as a table of functions chosen at
/// run time, would then build much more slowly as a union than as closures. The bound can go up
/// once those passes take linear time, up to `MAX_UNION_VARIANTS`.
pub const MAX_LS_UNION_VARIANTS: usize = 32;
const _: () = assert!(MAX_LS_UNION_VARIANTS <= MAX_UNION_VARIANTS);
/// How many lambdas a lambda set variable may hold during inference (lambda set specialization,
/// `Solver`), counted one for each time a lambda is recorded in the variable or in one unified with
/// it. A variable past it is made Dynamic, so its values are closures built at run time.
///
/// The bound keeps inference from taking time exponential in the length of a chain of functions
/// that return functions: where each function refers to the next from two places and returns
/// either result, what it returns holds twice the lambdas of what the next returns, and each
/// reference copies them all.
///
/// The value is a tuning value. The doubling of such a chain passes any bound within a few steps,
/// so the chain builds in the same time whether the bound is 32 or 1024. A small bound would make
/// closures of sets a capture struct or a union stands for: a variable's lambdas outnumber the
/// elements of its concrete set wherever several of them build the same values, as where a
/// function returns one of forty values that forty calls of one function build, which are forty
/// lambdas in the variable and one element in the set. A variable holding over a thousand lambdas
/// is one an ordinary program does not have.
pub const MAX_LS_VARIABLE_LAMBDAS: usize = 1024;
/// How many bodies of a component lambda set specialization may ask for (`specialize`), beyond
/// one for each reference (`Component::sites`) on the chains of references from the entry to the
/// component. The bodies of a component are the distinct lists of sets its copies give
/// `Component::body_params`.
///
/// A component is asked for one body per distinct way the functions its bodies depend on are given:
/// - A chain of functions, each handing the function it was given to the next, called from many
///   places with a lambda of its own each, asks every function of the chain for one body per place.
///   Each place is a reference on the way to the chain, so the bodies stay within the budget.
/// - A function called from `n` places with a lambda of its own each, that calls another from `m`
///   places, each with a lambda of its own wrapping the function it was given, asks the other for
///   `n * m` bodies. These go past the budget once they outnumber the `n + m` references by more
///   than `LS_COPY_BUDGET_BASE`.
/// - A function that calls the next function of a chain from two places, each with a lambda of its
///   own wrapping the function it was given, repeats that product at each step. The bodies a
///   function far down the chain is asked for grow exponentially with the length of the chain above
///   it, while the references on the way grow linearly, so the bodies pass the budget within a few
///   steps.
///
/// A component asked for more bodies than its budget is inferred again with closures for the
/// functions its bodies depend on (`infer`), so that it has one body and asks for no further
/// copies.
pub const LS_COPY_BUDGET_BASE: usize = 64;
/// The index of the function pointer among a closure's fields.
pub const CLOSURE_FUNPTR_IDX: u32 = 0;
/// The index, among a closure's fields, of the pointer to the captured values the function is
/// called with.
pub const CLOSURE_CAPTURE_IDX: u32 = CLOSURE_FUNPTR_IDX + 1;
/// How many fields a closure has: the function pointer and the capture.
pub const CLOSURE_FIELD_COUNT: usize = 2;

/// The index of the field of the unbox `Array` value that holds the pointer to its `#ArrayStorage`.
pub const ARRAY_STORAGE_IDX: u32 = 0;
/// The index of the field of the unbox `Array` value that holds how many elements the array has.
pub const ARRAY_SIZE_IDX: u32 = ARRAY_STORAGE_IDX + 1;
/// The index of the field of the unbox `Array` value that holds how many elements its storage has
/// room for.
pub const ARRAY_CAP_IDX: u32 = ARRAY_SIZE_IDX + 1;

/// The index of the field of the unbox `Std::PunchedArray` value that holds the array.
pub const PUNCHED_ARRAY_ARRAY_IDX: u32 = 0;
/// The index of the field of the unbox `Std::PunchedArray` value that holds the index of the slot
/// whose element was moved out of the array.
pub const PUNCHED_ARRAY_HOLE_IDX: u32 = PUNCHED_ARRAY_ARRAY_IDX + 1;

/// The index of the field of the internal `#ArrayStorage` object that holds its control block. The
/// object has this field and the element buffer; the size and the capacity are in the `Array` value
/// that owns it.
pub const STORAGE_CTRL_IDX: u32 = CONTROL_BLOCK_IDX;
/// The index of the field of the internal `#ArrayStorage` object that holds the raw element buffer.
pub const STORAGE_BUF_IDX: u32 = STORAGE_CTRL_IDX + 1;

/// The boundary a large array's element buffer starts on. A vectorized loop moves 32 bytes per
/// iteration, and an access that crosses a 64-byte cache line costs about 1.75 times one that does
/// not, so a buffer off this boundary makes every second vector access straddle a line.
pub const ARRAY_BUF_ALIGNMENT: u64 = 32;

/// The most bytes one allocation may ask for on any target. It is more than the address space of any
/// machine holds, so a `malloc` asked for as much fails. The check of an array's capacity stops the
/// program past it, so an array whose elements take memory has no more elements than this, whether or
/// not the back end leaves the allocation in.
pub const MAX_ALLOCATION_BYTES: u64 = 1 << 62;

/// The bytes an `#ArrayStorage` allocation carries on top of the object, so that the object can be
/// placed off the base of its block and land with its element buffer on `ARRAY_BUF_ALIGNMENT`. The
/// object is placed by less than the alignment, so this is the widest that distance can be.
pub const ARRAY_STORAGE_ALLOC_SLACK: u64 = ARRAY_BUF_ALIGNMENT - 1;

/// The `#ArrayStorage` allocation size, in bytes, from which the element buffer is worth aligning.
/// Below it the loop over the elements is too short for the alignment to pay for the bytes the
/// alignment costs, and such arrays are numerous enough that those bytes show up on their own.
pub const ARRAY_ALIGNED_ALLOC_THRESHOLD: u64 = 256;

// The default for `Configuration::max_split_scalars`: the most scalars an unboxed value is split
// into and carried as separate LLVM values, above which it stays one aggregate wherever it is
// carried.
//
// A scalar here is one LLVM value: a struct contributes the scalars of its fields, an integer wider
// than 64 bits its 64-bit words, and everything else is one, an array included however many
// elements it holds. That is the quantity this limit
// exists to bound -- the LLVM values a Fix value occupies, which is what a union's payload buffer
// costs whatever its width. `return_abi.rs`'s `demand_of` counts the same array element by element,
// because it answers the other question: how many registers the return lowering asks for, and that
// lowering flattens an array into its elements.
//
// Splitting is what keeps a loop-carried field visible to LLVM (see `Generator::type_parts`), and
// the widest type in the benchmark suite holds 21 scalars, the widest across the minilib libraries
// 37, so this is well above what real code splits. Above it the count is what matters: a value of
// 4096 scalars costs one LLVM value per scalar at every function boundary it crosses, and the
// backend's per-block work grows faster than the count.
pub const MAX_SPLIT_SCALARS: usize = 128;

// The variant tags of `Std::Bool = unbox union { _false : (), _true : () }`.
pub const BOOL_FALSE_TAG: usize = 0;
pub const BOOL_TRUE_TAG: usize = 1;
// The fields of the result of `Std::unsafe_is_unique : a -> (Bool, a)`.
pub const IS_UNIQUE_FLAG_FIELD: usize = 0;
pub const IS_UNIQUE_VALUE_FIELD: usize = 1;

// Number of array elements claimed by array debug info. The element count of an array
// is only known at run time, which debug info cannot express here, so array debug types
// claim this fixed number of elements, and their byte sizes cover the claimed elements
// so that debuggers display them with values read from the target. See the array branch
// of `ObjectFieldType::to_debug_type` in object.rs and the debugging section of
// Document.md.
pub const DEBUG_ARRAY_ASSUMED_LEN: u64 = 100;

// Field layout of the `#DynamicObject` a closure keeps its captured values in: a control block, the
// traverse function that drives the captures' lifetimes, then the captures themselves. The captures
// vary with the closure, which is why the object carries its own traverse function.
pub const DYNAMIC_OBJ_TRAVARSER_IDX: u32 = CONTROL_BLOCK_IDX + 1;
pub const DYNAMIC_OBJ_CAP_IDX: u32 = DYNAMIC_OBJ_TRAVARSER_IDX + 1;

/// How the reference count of a boxed object is maintained, stored in a byte of its control block.
///
/// The values ascend with how far a state exempts an object from reference counting, and code
/// generation reads that order: `LOCAL` is counted, `THREADED` is counted atomically, and `GLOBAL`
/// is not counted at all, so a state covers every state below it. Marking asks exactly this
/// question — an object whose state already reaches the mark being made has nothing left to
/// receive, and neither has anything it owns.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub struct RefcntState(u8);

impl RefcntState {
    /// Reachable from one thread: the count is updated without atomics, and the object is freed
    /// when it reaches zero.
    pub const LOCAL: RefcntState = RefcntState(0);
    /// Reachable from several threads at once: the count is updated atomically.
    pub const THREADED: RefcntState = RefcntState(1);
    /// Exempt from counting: the object is neither retained, released nor freed, and lives for as
    /// long as the program does.
    pub const GLOBAL: RefcntState = RefcntState(2);

    /// The byte stored in the control block.
    pub fn value(self) -> u8 {
        self.0
    }
}

/// The order the states are compared in, which is what lets a comparison against one state answer
/// for the states beyond it.
const _: () = assert!(
    RefcntState::LOCAL.0 < RefcntState::THREADED.0
        && RefcntState::THREADED.0 < RefcntState::GLOBAL.0
);

/// The width of the reference count, which bounds the number of references to one object a program
/// can hold.
pub const REFCNT_BITS: u32 = 32;

/// The name of the LLVM module a compilation unit's code is generated into, before the unit's hash.
/// `--emit-llvm` names the file it writes after the module.
pub const UNIT_MODULE_NAME_PREFIX: &str = "Module-";

// Paths
pub const DOT_FIXLANG: &str = ".fixlang";
pub const RUN_PATH: &str = ".fixlang/run";
pub const TYPED_MODULES_PATH: &str = ".fixlang/cache/typed-modules";
pub const UNITS_CACHE_PATH: &str = ".fixlang/cache/units";
pub const INTERMEDIATE_PATH: &str = ".fixlang/intermediate";
pub const COMPILATION_UNITS_PATH: &str = ".fixlang/intermediate/units";
pub const TEMPORARY_SRC_PATH: &str = ".fixlang/tmp/src";
#[allow(unused)]
pub const COMPILER_TEST_WORKING_PATH: &str = ".fixlang/compiler_test";
pub const LOG_FILE_PATH: &str = ".fixlang/fix.log";
pub const PROJECT_FILE_PATH: &str = "fixproj.toml";
pub const SAMPLE_MAIN_FILE_PATH: &str = "main.fix";
pub const SAMPLE_TEST_FILE_PATH: &str = "test.fix";
pub const LOCK_FILE_PATH: &str = "fixdeps.lock";
pub const LOCK_FILE_TEST_PATH: &str = "fixdeps.test.lock";
pub const LOCK_FILE_LSP_PATH: &str = ".fixlang/fixdeps.lsp.lock";
pub const EXTERNAL_PROJ_INSTALL_PATH: &str = ".fixlang/deps";
pub const FIX_CONFIG_FILE_NAME: &str = ".fixconfig.toml";

// Urls
pub const DEFAULT_REGISTRY: &str =
    "https://raw.githubusercontent.com/tttmmmyyyy/fixlang-registry/refs/heads/main/registry.toml";

// Optimization levels
pub const OPTIMIZATION_LEVEL_NONE: &str = "none";
pub const OPTIMIZATION_LEVEL_BASIC: &str = "basic";
pub const OPTIMIZATION_LEVEL_MAX: &str = "max";
pub const OPTIMIZATION_LEVEL_EXPERIMENTAL: &str = "experimental";

// Format of stdout of preliminary build commands.
pub const PRELIMINARY_BUILD_LD_FLAGS: &str = "fix.ld_flags=";

// Messages
pub const TRY_FIX_DEPS_UPDATE: &str = "Try `fix deps update` to update the lock file.";
pub const TRY_FIX_DEPS_UPDATE_TEST: &str =
    "Try `fix deps update --test` to update the test dependencies lock file.";

/// The work a traverser function performs on the boxed objects an object owns. The wrapped value is
/// one of the `TRAVERSER_WORK_*` codes, and is what the generated traverser receives as its work
/// argument when the work is chosen at run time.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct TraverserWorkType(pub u32);
impl TraverserWorkType {
    /// Drop one reference to each object reached, freeing an object whose count falls to zero.
    pub fn release() -> Self {
        Self(TRAVERSER_WORK_RELEASE)
    }
    /// Put each object reached into the global reference counting state, in which retains and
    /// releases leave it alone.
    pub fn mark_global() -> Self {
        Self(TRAVERSER_WORK_MARK_GLOBAL)
    }
    /// Put each object reached into the threaded reference counting state, in which retains and
    /// releases update its counter atomically.
    pub fn mark_threaded() -> Self {
        Self(TRAVERSER_WORK_MARK_THREADED)
    }
}
pub const TRAVERSER_WORK_RELEASE: u32 = 0;
pub const TRAVERSER_WORK_MARK_GLOBAL: u32 = 1;
pub const TRAVERSER_WORK_MARK_THREADED: u32 = 2;

#[allow(unused)]
pub const DW_ATE_ADDRESS: u32 = 1;
#[allow(unused)]
pub const DW_ATE_BOOLEAN: u32 = 2;
#[allow(unused)]
pub const DW_ATE_FLOAT: u32 = 4;
#[allow(unused)]
pub const DW_ATE_SIGNED: u32 = 5;
#[allow(unused)]
pub const DW_ATE_SIGNED_CHAR: u32 = 6;
#[allow(unused)]
pub const DW_ATE_UNSIGNED: u32 = 7;
#[allow(unused)]
pub const DW_ATE_UNSINGED_CHAR: u32 = 8;

/// The largest number of arguments of a func type `#Func{n}`, and so of an uncurried function.
pub const FUNC_ARGS_MAX: u32 = 100;
// The max size of tuples which are defined in any program.
// Any bigger tuples are defined on demand.
pub const TUPLE_SIZE_BASE: u32 = 3;
// Is tuple unboxed?
pub const TUPLE_UNBOX: bool = true;

/// The width in bits of a global value's initialization flags, which hold one of the `INIT_FLAG_*`
/// values. A global value has a flag the threads share, and, in a `--threaded` build, flags each
/// thread has for itself. A thread's flag says whether that thread has found the shared flag set.
pub const INIT_FLAG_BITS: u32 = 8;

/// The value of an initialization flag before the value of the global is stored, and of a thread's
/// flag until that thread has found it stored. A global's accessor reads a flag before it reads the
/// value.
pub const INIT_FLAG_UNINITIALIZED: u64 = 0;
/// The value of an initialization flag once the value of the global is stored, and of a thread's
/// flag once that thread has found it stored. The flag keeps it from then on.
pub const INIT_FLAG_INITIALIZED: u64 = 1;
/// The value of the flag the threads share while a thread of a `--threaded` build runs the function
/// storing the value of the global. `fixruntime_run_once` alone writes it.
pub const INIT_FLAG_INITIALIZING: u64 = 2;

pub const GLOBAL_VAR_NAME_ARGC: &str = "fixruntime_argc";
pub const GLOBAL_VAR_NAME_ARGV: &str = "fixruntime_argv";

pub const DEFAULT_COMPILATION_UNIT_SIZE: usize = 128;
pub const DEFAULT_COMPILATION_UNIT_SIZE_STR: &str = "128";

/// The `cu_size` that puts the whole program in one compilation unit, which `--cu-size inf` asks
/// for.
///
/// A boundary falls where the hash of an entry's name lands in a band one `cu_size` wide
/// (`misc::split_at_name_boundaries`), so a size this large leaves one unit for all but two of the
/// 2^64 hashes a name can take. `divide_program::divide_into_units` reads the value itself rather
/// than the band, so a program divided this way is one unit whatever its names hash to.
pub const WHOLE_PROGRAM_IN_ONE_UNIT: usize = usize::MAX;

/// What `--cu-size` is given to ask for `WHOLE_PROGRAM_IN_ONE_UNIT`.
pub const WHOLE_PROGRAM_IN_ONE_UNIT_STR: &str = "inf";

/// Stack size, in bytes, of each compiler worker thread. Parallel type checking, the optimization
/// passes rewriting each symbol, and per-unit code generation recurse over the user program's
/// expression tree, whose nesting depth (deeply nested `let` or `;;` chains) is unbounded, so a
/// worker needs far more stack than the default thread stack gives. The stack is reserved as
/// virtual address space and backed by physical memory only for the pages a thread actually
/// touches, so this large reservation costs real memory only in proportion to the recursion depth
/// reached.
pub const COMPILER_THREAD_STACK_SIZE: usize = 256 * 1024 * 1024;

/// The characters an identifier in a Fix source file may be built from, as one string.
pub fn chars_allowed_in_identifiers() -> String {
    // If you add a new character, please also update `name_char` in `grammar.pest`.
    let mut chars = String::new();
    chars.push_str("abcdefghijklmnopqrstuvwxyz");
    chars.push_str("ABCDEFGHIJKLMNOPQRSTUVWXYZ");
    chars.push_str("0123456789");
    chars.push_str("_@");
    chars
}

// Error codes.
pub const ERR_UNKNOWN_NAME: &str = "unknown-name";
pub const ERR_AMBIGUOUS_NAME: &str = "ambiguous-name";
pub const ERR_NO_VALUE_MATCH: &str = "no-value-match";
pub const ERR_MISSING_TRAIT_IMPL: &str = "missing-trait-impl";
/// The code of the error that a type variable in the type of an expression or a pattern is left
/// unresolved.
pub const ERR_CANNOT_INFER_TYPE: &str = "cannot-infer-type";
pub const ERR_MISSING_STRUCT_FIELD: &str = "missing-struct-field";
/// Diagnostic code emitted for each `Std::#hole` reference left in the
/// program after elaboration.
pub const ERR_HOLE: &str = "missing-expression";

/// Internal placeholder value generated by the parser when an expression
/// position is left empty (e.g. `let x = 10; ` with no body). Defined as
/// `Std::#hole : a`; the leading `#` keeps it disjoint from any name a
/// user can write (the `name` grammar rule does not accept `#`).
pub const HOLE_NAME: &str = "#hole";

/// Prefix of the local names the parser generates for `_` wildcard
/// patterns (e.g. `#wildcard0`). Each `_` binds a distinct name so that
/// multiple `_`s in one pattern do not collide; the leading `#` keeps
/// these names disjoint from any name a user can write (the `name`
/// grammar rule does not accept `#`). Pattern display renders such a
/// binder back as `_`.
pub const PATTERN_WILDCARD_VAR_PREFIX: &str = "#wildcard";

/// Prefix of the local names the parser generates for the result of a `*x` (e.g.
/// `#bind_result0`). `*x` becomes a bind whose function takes the result of `x`'s action in a
/// variable of such a name, and that variable stands where `*x` is written. The leading `#` keeps
/// these names disjoint from any name a user can write. A diagnostic about such a variable quotes
/// the `*x` it stands for.
pub const BIND_RESULT_VAR_PREFIX: &str = "#bind_result";

/// Prefix of the type-variable names the parser generates for `_` type
/// wildcards (e.g. `#typewildcard0`). Each `_` in a type annotation gets a
/// distinct name so that, for example, the two wildcards in `(_, _)` stay
/// independent; the leading `#` keeps these names disjoint from any type
/// variable a user can write. A wildcard stands only in the type annotation
/// of an expression or a pattern, and `validate_type_annotation` replaces
/// each such name with a fresh inference variable once it has checked the
/// annotation's kinds. `TypeNode::to_string` writes the name as `_`.
pub const TYPE_WILDCARD_VAR_PREFIX: &str = "#typewildcard";

// Formatting
pub const FORMAT_LINE_LIMIT: usize = 100;
