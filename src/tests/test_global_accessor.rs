use crate::env_vars::MAX_OPT_LEVEL_VAR;
use crate::tests::test_util::{
    assert_global_read_from_many_units_is_held_once,
    assert_global_read_many_times_builds_in_little_memory, build_program, build_run_and_read_rc_ir,
    emitted_llvm_ir, emitted_llvm_ir_modules, fix_build_source_command, llvm_function_bodies,
    EmittedIr,
};
use std::path::Path;
use std::process::Command;
use tempfile::TempDir;

/// A program with two globals the compiler decides differently about.
///
/// `table` is read from a loop, so its accessor is shared and its initializer is long enough that
/// an inlining decided by size would leave the accessor a call. `read_once` is read from one place.
const TWO_GLOBALS_SOURCE: &str = r#"
    module Main;

    // The characters the table's initializer reads.
    alphabet : Array U8;
    alphabet = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/".get_bytes;

    // A table built by a fold over another global.
    table : Array I64;
    table = Iterator::range(0, 256).fold(Array::fill(256, 3), |i, entries|
        entries.set(alphabet.@(i.bit_and(63)).to_I64, 3)
    );

    read_once : I64;
    read_once = Iterator::range(0, 256).fold(0, |i, acc| acc + i * 3);

    main : IO ();
    main = (
        let total = Iterator::range(0, 1000).fold(0, |i, total| total + table.@(i.bit_and(255)));
        println((total + read_once).to_string)
    );
"#;

/// The accessor of `table`, as the emitted LLVM IR quotes its name.
const TABLE_ACCESSOR: &str = "@\"Get#Main::table#";

/// The function computing the value of `table`, as the emitted LLVM IR quotes its name.
const TABLE_INITIALIZER: &str = "@\"InitValue#Main::table#";

/// The storage holding the value of `table`, as the emitted LLVM IR quotes its name.
const TABLE_STORAGE: &str = "@\"GlobalVar#Main::table#";

/// The flag the threads share, saying whether `table` has been initialized, as the emitted LLVM IR
/// quotes its name.
const TABLE_FLAG: &str = "@\"InitFlag#Main::table#";

/// The accessor of `read_once`, as the emitted LLVM IR quotes its name.
const READ_ONCE_ACCESSOR: &str = "@\"Get#Main::read_once#";

/// The function computing the value of `read_once`, as the emitted LLVM IR quotes its name.
const READ_ONCE_INITIALIZER: &str = "@\"InitValue#Main::read_once#";

/// A program whose global is read by the C function an `FFI_EXPORT` statement builds.
///
/// `counter` is read by `main` and by the exported C function. The exported function is emitted
/// after every symbol of the program is, so its read arrives after the rest.
const EXPORTED_GLOBAL_SOURCE: &str = r#"
    module Main;

    counter : I64;
    counter = Iterator::range(0, 256).fold(0, |i, acc| acc + i * 3);
    FFI_EXPORT[counter, c_counter];

    main : IO ();
    main = println(counter.to_string);
"#;

/// The name the compiler gives the accessor of `counter`, as the emitted LLVM IR quotes it.
const COUNTER_ACCESSOR: &str = "@\"Get#Main::counter#";

/// Build `source` with `--emit-llvm` in a directory of its own, and return that directory.
///
/// The build works at `-O max` whatever level the suite runs at, which is where a program is
/// divided into compilation units optimized one by one. `build_args` go on the build command.
fn build_emitting_llvm_ir(source: &str, build_args: &[&str]) -> TempDir {
    let temp_dir = TempDir::new().expect("Failed to create temp directory");
    let dir = temp_dir.path();
    let build = fix_build_source_command(dir, source, "max")
        .env(MAX_OPT_LEVEL_VAR, "max")
        .arg("--emit-llvm")
        .args(build_args)
        .output()
        .expect("Failed to execute fix build");
    assert!(
        build.status.success(),
        "the build should succeed.\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&build.stdout),
        String::from_utf8_lossy(&build.stderr),
    );
    temp_dir
}

/// The generated module that defines the function whose name starts with `name`.
///
/// A compilation unit is optimized on its own, so what LLVM decides about a function is decided in
/// the module defining it: that module holds the function's callers, and it numbers the attribute
/// groups the function's own signature names.
fn module_defining(dir: &Path, name: &str) -> String {
    let mut modules = emitted_llvm_ir_modules(dir, EmittedIr::BeforeOptimization)
        .into_iter()
        .filter(|ir| {
            ir.lines()
                .any(|line| line.starts_with("define ") && line.contains(name))
        })
        .collect::<Vec<_>>();
    assert_eq!(
        modules.len(),
        1,
        "one compilation unit should define `{}`, and {} do",
        name,
        modules.len()
    );
    modules.remove(0)
}

/// The single body of the function whose name starts with `name`, out of `ir`.
fn sole_body(ir: &str, name: &str) -> String {
    let bodies = llvm_function_bodies(ir, name);
    assert_eq!(bodies.len(), 1, "the build should emit one `{}`", name);
    bodies[0].clone()
}

/// Whether the function whose name starts with `name` carries the `noinline` attribute.
fn is_kept_out_of_its_callers(ir: &str, name: &str) -> bool {
    let signature = sole_body(ir, name)
        .lines()
        .next()
        .expect("a function body starts with its signature")
        .to_string();
    let Some(group) = signature
        .rsplit_once(')')
        .and_then(|(_, rest)| rest.split_whitespace().next())
        .filter(|group| group.starts_with('#'))
    else {
        // A function carrying no attribute at all is printed without an attribute group, so it
        // carries no `noinline`.
        return false;
    };
    let group_line = format!("attributes {} =", group);
    let attributes = ir
        .lines()
        .find(|line| line.starts_with(&group_line))
        .unwrap_or_else(|| panic!("the emitted IR should define `{}`", group_line));
    attributes.contains("noinline")
}

/// The lines of `ir` that call the function whose name starts with `name`.
fn calls_to<'a>(ir: &'a str, name: &str) -> Vec<&'a str> {
    ir.lines()
        .filter(|line| line.contains("call") && line.contains(name))
        .collect()
}

/// How many times `ir` calls the function whose name starts with `name`.
fn count_calls_to(ir: &str, name: &str) -> usize {
    calls_to(ir, name).len()
}

/// Assert that the optimized IR of the build in `dir` holds no call to `accessor`, the accessor of
/// the global named `global`.
fn assert_reading_costs_no_call(dir: &Path, accessor: &str, global: &str) {
    let optimized_ir = emitted_llvm_ir(dir, EmittedIr::AfterOptimization);
    let remaining_calls = calls_to(&optimized_ir, accessor);
    assert!(
        remaining_calls.is_empty(),
        "reading `{}` should cost no call, and the optimized IR holds {}:\n{}",
        global,
        remaining_calls.len(),
        remaining_calls.join("\n")
    );
}

/// The initializer of a global read from many places is a function of its own, which is left there.
///
/// Reading a global tests an initialization flag and loads the storage — four instructions on
/// x86-64. An accessor holding the initializer as well is as large as the initializer, and an
/// inlining decided by size leaves it a call: one per read, with the flag test and the load stuck
/// in the loop behind it. An accessor whose initializer is elsewhere is small enough to be placed
/// at every reader without being asked.
///
/// The accessor is the initializer's only caller, so an inliner reaching the initializer would fold
/// it straight back in.
#[test]
pub fn test_the_initializer_of_a_shared_global_sits_outside_the_accessor() {
    let temp_dir = build_emitting_llvm_ir(TWO_GLOBALS_SOURCE, &[]);
    let ir = module_defining(temp_dir.path(), TABLE_INITIALIZER);

    // The readers the decision rests on.
    assert!(
        count_calls_to(&ir, TABLE_ACCESSOR) > 1,
        "the program should read `table` from more than one place"
    );

    let accessor = sole_body(&ir, TABLE_ACCESSOR);
    assert!(
        accessor.contains(TABLE_INITIALIZER),
        "the accessor should call the initializer, and its body is:\n{}",
        accessor
    );
    assert!(
        is_kept_out_of_its_callers(&ir, TABLE_INITIALIZER),
        "the initializer of `table` should stay out of the accessor"
    );
}

/// The initializer of a global read from one place is left in the accessor.
///
/// It has one place to be either way, and the place that costs nothing is the one the reader can
/// see: what the initializer knows — the length of an array, the shape of a structure — reaches the
/// code that reads the global, where it takes bounds checks out of loops.
#[test]
pub fn test_the_initializer_of_a_global_read_once_stays_where_its_reader_sees_it() {
    let temp_dir = build_emitting_llvm_ir(TWO_GLOBALS_SOURCE, &[]);
    let ir = module_defining(temp_dir.path(), READ_ONCE_INITIALIZER);

    // The reader the decision rests on.
    assert_eq!(
        count_calls_to(&ir, READ_ONCE_ACCESSOR),
        1,
        "the program should read `read_once` from one place"
    );

    assert!(
        !is_kept_out_of_its_callers(&ir, READ_ONCE_INITIALIZER),
        "the initializer of `read_once` should be free to join the accessor"
    );
}

/// A reader of a global sees every write to the global's storage and flag.
///
/// This is what lets a reader lift its reads out of a loop. The reads are of two module-level
/// variables, and the call to the initializer sits between them in the reader's loop: a reader that
/// could not see the writes would have to assume that call performs them, and read the flag and the
/// storage again on every turn.
#[test]
pub fn test_a_reader_of_a_global_sees_every_write_to_it() {
    let temp_dir = build_emitting_llvm_ir(TWO_GLOBALS_SOURCE, &[]);
    let ir = module_defining(temp_dir.path(), TABLE_INITIALIZER);
    let accessor = sole_body(&ir, TABLE_ACCESSOR);

    for variable in [TABLE_STORAGE, TABLE_FLAG] {
        let count_writes_in = |text: &str| {
            text.lines()
                .filter(|line| line.trim_start().starts_with("store") && line.contains(variable))
                .count()
        };
        let writes_in_module = count_writes_in(&ir);
        assert!(
            writes_in_module > 0,
            "the program should write `{}`",
            variable
        );
        assert_eq!(
            count_writes_in(&accessor),
            writes_in_module,
            "every write to `{}` should be in the accessor, and {} of the {} are:\n{}",
            variable,
            count_writes_in(&accessor),
            writes_in_module,
            accessor
        );
    }
}

/// A global read inside a loop is read without a call.
///
/// A read of `table` goes through its accessor, twice per element: the bounds check reads the
/// length and the element read reads the pointer. The property is read off the emitted LLVM IR: it
/// is about the code the build emits, and a program cannot observe a call it does not make.
///
/// This is the requirement itself, stated apart from the mechanism that meets it: a compiler
/// reaching `table` some other way would keep this test green.
#[test]
pub fn test_reading_a_global_in_a_loop_costs_no_call() {
    let temp_dir = build_emitting_llvm_ir(TWO_GLOBALS_SOURCE, &[]);
    let dir = temp_dir.path();

    // The generated IR holds the calls the optimized IR is then checked for: a program reaching
    // `table` some other way would satisfy that check for free.
    let generated_ir = emitted_llvm_ir(dir, EmittedIr::BeforeOptimization);
    assert!(
        count_calls_to(&generated_ir, TABLE_ACCESSOR) > 0,
        "the program should read `table` through its accessor"
    );

    assert_reading_costs_no_call(dir, TABLE_ACCESSOR, "table");
}

/// A global read from a compilation unit that does not own it is read without a call.
///
/// `counter` is read from two units: `Main::main` reads it in the unit its own code is compiled in,
/// and the C function `FFI_EXPORT` builds reads it in the unit that carries the exported C
/// functions and the program's entry point, which holds no symbol of the program. The reading unit
/// is given a copy of the accessor — the flag test and the load, with the initializer left where
/// the owning unit computes it — so a read across a unit boundary costs what a read within one
/// does.
#[test]
pub fn test_a_global_read_from_another_unit_costs_no_call() {
    let temp_dir = build_emitting_llvm_ir(EXPORTED_GLOBAL_SOURCE, &[]);
    let dir = temp_dir.path();

    // The readers the property is about: a unit reading `counter` without a reader in another unit
    // would satisfy the check below for free.
    let reading_units = emitted_llvm_ir_modules(dir, EmittedIr::BeforeOptimization)
        .iter()
        .filter(|ir| count_calls_to(ir, COUNTER_ACCESSOR) > 0)
        .count();
    assert_eq!(
        reading_units, 2,
        "`counter` should be read from the unit holding `Main::main` and from the unit holding the \
         exported C function"
    );

    assert_reading_costs_no_call(dir, COUNTER_ACCESSOR, "counter");
}

/// The flag a thread keeps for `table`, as the emitted LLVM IR quotes its name.
const TABLE_THREAD_FLAG: &str = "@\"ThreadInitFlag#Main::table#";

/// The accessors of `table` in the IR the build in `dir` generated, one per unit reading it.
fn table_accessors(dir: &Path) -> Vec<String> {
    let ir = emitted_llvm_ir(dir, EmittedIr::BeforeOptimization);
    let accessors = llvm_function_bodies(&ir, TABLE_ACCESSOR);
    assert!(
        !accessors.is_empty(),
        "the build should emit an accessor of `table`"
    );
    accessors
}

/// Builds `TWO_GLOBALS_SOURCE` with `--threaded`, as an executable and as a dynamic library, and
/// returns the directories holding the LLVM IR the two builds emitted.
fn threaded_builds() -> Vec<TempDir> {
    // A dynamic library holds what its exported functions reach.
    let library_source = format!(
        "{}{}",
        TWO_GLOBALS_SOURCE,
        r#"
    entry : I64 -> I64;
    entry = |n| Iterator::range(0, n).fold(read_once, |i, acc| acc + table.@(i.bit_and(255)));
    FFI_EXPORT[entry, c_entry];
"#
    );
    [
        (TWO_GLOBALS_SOURCE, "exe"),
        (library_source.as_str(), "dylib"),
    ]
    .iter()
    .map(|(source, output_type)| {
        build_emitting_llvm_ir(source, &["--threaded", "--output-type", output_type])
    })
    .collect()
}

/// Reading a global in a loop costs a multi-threaded program no synchronization.
///
/// LLVM moves no acquire load out of a loop, so a reader testing the flag the threads share tests it
/// on every turn, and the test keeps LLVM from lifting what comes after it. The flag each thread
/// keeps is read by an ordinary load, which LLVM lifts out.
#[test]
pub fn test_reading_a_global_in_a_loop_of_a_threaded_program_costs_no_synchronization() {
    for temp_dir in threaded_builds() {
        for accessor in table_accessors(temp_dir.path()) {
            assert!(
                accessor.contains(TABLE_THREAD_FLAG),
                "the accessor should test the flag of the running thread, and its body is:\n{}",
                accessor
            );
            assert!(
                !accessor.contains("load atomic"),
                "the accessor should read nothing atomically, and its body is:\n{}",
                accessor
            );
        }

        // Nothing in the optimized program reads the flag the threads share, apart from the runtime
        // function the first read in each thread calls, which takes it as an argument.
        let optimized_ir = emitted_llvm_ir(temp_dir.path(), EmittedIr::AfterOptimization);
        let shared_flag_reads: Vec<_> = optimized_ir
            .lines()
            .filter(|line| line.contains("load") && line.contains(TABLE_FLAG))
            .collect();
        assert!(
            shared_flag_reads.is_empty(),
            "no reader should read the shared flag of `table`:\n{}",
            shared_flag_reads.join("\n")
        );
    }
}

/// A thread that has found a global initialized says so in the flag it keeps.
///
/// The accessor tests that flag, so a thread that left it unset would call
/// `fixruntime_run_once` at every read of the global.
#[test]
pub fn test_a_thread_sets_its_flag_once_it_has_found_a_global_initialized() {
    for temp_dir in threaded_builds() {
        for accessor in table_accessors(temp_dir.path()) {
            let after_call = accessor
                .split_once("@fixruntime_run_once(")
                .map(|(_, after_call)| after_call)
                .unwrap_or_else(|| {
                    panic!(
                        "the accessor should call `fixruntime_run_once`, and its body is:\n{}",
                        accessor
                    )
                });
            assert!(
                after_call
                    .lines()
                    .any(|line| line.trim_start().starts_with("store")
                        && line.contains(TABLE_THREAD_FLAG)),
                "the accessor should set the flag of the running thread after the call, and its \
                 body is:\n{}",
                accessor
            );
        }
    }
}

/// Assert that the RC IR dump opens no global of its own under `name`.
///
/// A body put at each of the names that read it leaves the program nothing left to keep, so the
/// dump declares no global there.
fn assert_no_global_is_kept_for(dump: &str, name: &str) {
    let standing_globals = globals_kept_for(dump, name);
    assert!(
        standing_globals.is_empty(),
        "`{}` should cost no global of its own, and the dump opens {}:\n{}",
        name,
        standing_globals.join("\n"),
        dump
    );
}

/// Assert that the RC IR dump opens a global of its own under `name`.
fn assert_a_global_is_kept_for(dump: &str, name: &str) {
    assert!(
        !globals_kept_for(dump, name).is_empty(),
        "a global should be kept for `{}`, and the dump is:\n{}",
        name,
        dump
    );
}

/// The lines of the RC IR dump that open a global whose name contains `name`.
fn globals_kept_for<'a>(dump: &'a str, name: &str) -> Vec<&'a str> {
    dump.lines()
        .filter(|line| line.starts_with("global ") && line.contains(name))
        .collect()
}

/// A program that names one global string from three places.
///
/// A string literal evaluates to an array whose storage is a constant in the program's data, so a
/// copy of the literal where the global is named costs what naming it costs.
const STRING_GLOBAL_SOURCE: &str = r#"
    module Main;

    greeting : String;
    greeting = "hello";

    first : I64;
    first = greeting.get_bytes.get_size;

    second : I64;
    second = greeting.get_bytes.@(0).to_I64;

    third : I64;
    third = greeting.get_bytes.@(1).to_I64;

    main : IO ();
    main = println((first + second + third).to_string);
"#;

/// The literal's construction, as the RC IR dump names it.
const GREETING_BUF: &str = "string_buf(\"hello\")";

/// The global the program names, as the RC IR dump spells it, before the suffix the compiler adds.
const GREETING_GLOBAL: &str = "Main::greeting";

/// A global whose body is a string literal is put at every name.
///
/// The literal reads its bytes out of a constant in the program's data, so a copy of it at each
/// name allocates nothing. Reading a global tests an initialization flag and loads the storage on
/// every read.
#[test]
fn test_a_global_string_literal_is_put_at_every_name() {
    let dump = build_run_and_read_rc_ir(
        STRING_GLOBAL_SOURCE,
        "max",
        "211",
        "a global string named from three places",
    );

    let constructions = dump.matches(GREETING_BUF).count();
    assert!(
        constructions > 1,
        "`{}` should be at each of the three names of `{}`, and the dump holds {}:\n{}",
        GREETING_BUF,
        GREETING_GLOBAL,
        constructions,
        dump
    );

    assert_no_global_is_kept_for(&dump, GREETING_GLOBAL);
}

/// A global string literal read from many compilation units is held once by the program, as a
/// literal put at each name has to be for the copies to cost nothing.
#[test]
fn test_a_global_string_literal_read_from_many_compilation_units_is_held_once() {
    const LITERAL_BYTES: usize = 160000;
    let literal = "0123456789".repeat(LITERAL_BYTES / 10);
    assert_global_read_from_many_units_is_held_once(
        &format!("text : String;\ntext = \"{literal}\";"),
        |step| format!("|i| text.get_bytes.@((i * {step}) % {LITERAL_BYTES}).i64"),
        LITERAL_BYTES as u64,
        "a global string literal read from many compilation units",
    );
}

/// A global string literal of a megabyte, read a hundred times by `main`, builds in memory that
/// does not grow with the literal. The literal is put at each of the hundred places, and the
/// optimizer copies an operation wherever it copies or rewrites the expression holding it, so a
/// copy of the literal's operation that copies its bytes holds them once per copy, several
/// gigabytes in all.
#[test]
fn test_a_long_global_string_literal_read_many_times_builds_in_little_memory() {
    const LITERAL_BYTES: usize = 1000000;
    const READS: usize = 100;
    let literal = "0123456789".repeat(LITERAL_BYTES / 10);
    assert_global_read_many_times_builds_in_little_memory(
        &format!("text : String;\ntext = \"{literal}\";"),
        |step| format!("text.get_bytes.@((n * {step}) % {LITERAL_BYTES}).i64"),
        READS,
        &format!(
            "a {}-byte global string literal read {} times",
            LITERAL_BYTES, READS
        ),
    );
}

/// A program that names two globals whose bodies are literals from two places each.
///
/// An integer and a floating-point literal evaluate to a value held in a register, so a copy of the
/// literal where the global is named costs what naming it costs.
const SCALAR_GLOBALS_SOURCE: &str = r#"
    module Main;

    answer : I64;
    answer = 42;

    ratio : F64;
    ratio = 1.5;

    doubled : I64;
    doubled = answer * 2;

    raised : I64;
    raised = answer + 1;

    scaled : F64;
    scaled = ratio * 2.0;

    halved : F64;
    halved = ratio / 2.0;

    main : IO ();
    main = println((doubled + raised + (scaled + halved).to_I64).to_string);
"#;

/// The globals of `SCALAR_GLOBALS_SOURCE` whose bodies are literals, each beside the construction of
/// its literal as the RC IR dump names it.
const SCALAR_GLOBALS: [(&str, &str); 2] =
    [("Main::answer", "int(42)"), ("Main::ratio", "float(1.5)")];

/// A global whose body is a scalar literal is put at every name.
///
/// Its value is held in a register, so a copy of the literal at each name costs what the name
/// costs. Reading a global tests an initialization flag and loads the storage on every read.
#[test]
fn test_a_global_scalar_literal_is_put_at_every_name() {
    let dump = build_run_and_read_rc_ir(
        SCALAR_GLOBALS_SOURCE,
        "max",
        "130",
        "two global scalar literals named from two places each",
    );

    for (global, literal) in SCALAR_GLOBALS {
        let constructions = dump.matches(literal).count();
        assert!(
            constructions > 1,
            "`{}` should be at each of the two names of `{}`, and the dump holds {}:\n{}",
            literal,
            global,
            constructions,
            dump
        );

        assert_no_global_is_kept_for(&dump, global);
    }
}

/// A program reading two literal globals each through a global standing for it, as an operand of
/// a builtin operation.
///
/// `answer_alias + 1` puts the body of `answer_alias`, which is the name `answer`, where the body of
/// `Std::Add::add` reads its second argument; the bytes of `greeting_alias` reach the operation
/// reading an array's size the same way.
const ALIASED_LITERALS_SOURCE: &str = r#"
    module Main;

    answer : I64;
    answer = 42;

    answer_alias : I64;
    answer_alias = answer;

    greeting : String;
    greeting = "hello";

    greeting_alias : String;
    greeting_alias = greeting;

    main : IO ();
    main = println((1 + answer_alias + greeting_alias.get_bytes.@size).to_string);
"#;

/// A global whose body is a literal is put where a builtin operation reads it as an operand.
///
/// Reading a global tests an initialization flag and loads the storage on every read, which in a
/// loop keeps LLVM from folding the read away.
#[test]
fn test_a_global_literal_read_by_a_builtin_operation_is_put_there() {
    let dump = build_run_and_read_rc_ir(
        ALIASED_LITERALS_SOURCE,
        "max",
        "49",
        "two literal globals read as operands through globals standing for them",
    );

    for global in ["Main::answer", "Main::greeting"] {
        assert_no_global_is_kept_for(&dump, global);
    }
}

/// A program reading, in a loop, a field of a global whose initializer builds a structure out of a
/// literal global.
///
/// The structure literal `Wrapped { v : seven }` holds the name `seven` as an operand of the
/// operation building the structure, and the field read takes it out of there.
const LITERAL_IN_A_GLOBAL_STRUCTURE_SOURCE: &str = r#"
    module Main;

    type Wrapped = struct { v : I64 };

    seven : I64;
    seven = 7;

    wrapped : Wrapped;
    wrapped = Wrapped { v : seven };

    main : IO ();
    main = println(range(0, 1000).fold(0, |_, acc| acc + wrapped.@v).to_string);
"#;

/// A global whose body is a literal is put where the construction of a structure in another
/// global's initializer reads it as an operand.
#[test]
fn test_a_global_literal_built_into_a_global_structure_is_put_there() {
    let dump = build_run_and_read_rc_ir(
        LITERAL_IN_A_GLOBAL_STRUCTURE_SOURCE,
        "max",
        "7000",
        "a literal global read in a loop through a field of a global structure built from it",
    );

    assert_no_global_is_kept_for(&dump, "Main::seven");
}

/// A program whose `main` performs three IO actions.
const IO_ACTIONS_SOURCE: &str = r#"
    module Main;

    main : IO ();
    main = (
        println("one");;
        println("two");;
        println("three")
    );
"#;

/// The making of an `IOState`, as the RC IR dump names it.
const IOSTATE_CREATE: &str = "iostate_create";

/// The `Std` global that makes an `IOState`, as the RC IR dump spells it.
const IOSTATE_GLOBAL: &str = "Std::IO::IOState::_unsafe_create";

/// An `IOState` is made where it is used.
///
/// It is an unboxed value with no field, so making one allocates nothing and a copy of the making
/// at each name costs nothing. A global standing for it would put an initialization flag and a load
/// in front of the IO actions the program performs.
#[test]
fn test_an_iostate_is_made_where_it_is_used() {
    let dump = build_run_and_read_rc_ir(
        IO_ACTIONS_SOURCE,
        "max",
        "one\ntwo\nthree",
        "a program performing three IO actions",
    );

    // The making the property is about: a program that makes no `IOState` keeps none in a global.
    assert!(
        dump.contains(IOSTATE_CREATE),
        "the program should make an `IOState`, and the dump is:\n{}",
        dump
    );

    assert_no_global_is_kept_for(&dump, IOSTATE_GLOBAL);
}

/// A program reading, in a loop, globals whose values hold no boxed part and are built from
/// literals alone, next to globals that fall short of that in one way each.
///
/// The `built` globals are an empty structure, a structure of literals, a structure nested in
/// another, a structure naming another global, and a structure of seven fields, the widest that
/// `MAX_COMPLEXITY_OF_A_CONSTRUCTION_AT_EVERY_NAME` admits. Of the `kept` ones, `kept_boxed` is boxed, `kept_computed` computes a field,
/// `kept_operation` computes a field with one builtin operation, and `kept_wide` has one field more
/// than that widest structure.
const STRUCTURES_OF_LITERALS_SOURCE: &str = r#"
    module Main;

    type Empty = unbox struct {};
    type Pair = unbox struct { x : I64, y : F64 };
    type Nested = unbox struct { pair : Pair, z : U8, empty : Empty };
    type Boxed = box struct { x : I64 };

    type Seven = unbox struct { s0 : I64, s1 : I64, s2 : I64, s3 : I64, s4 : I64, s5 : I64, s6 : I64 };
    type Wide = unbox struct {
        w0 : I64, w1 : I64, w2 : I64, w3 : I64, w4 : I64, w5 : I64, w6 : I64, w7 : I64
    };

    trait a : Valued {
        value : a -> I64;
    }

    impl Empty : Valued {
        value = |_| 1;
    }

    built_empty : Empty;
    built_empty = Empty {};

    built_pair : Pair;
    built_pair = Pair { x : 2, y : 3.0 };

    built_nested : Nested;
    built_nested = Nested { pair : Pair { x : 4, y : 5.0 }, z : 6_U8, empty : Empty {} };

    built_naming : Nested;
    built_naming = Nested { pair : built_pair, z : 7_U8, empty : built_empty };

    kept_boxed : Boxed;
    kept_boxed = Boxed { x : 8 };

    built_seven : Seven;
    built_seven = Seven { s0 : 0, s1 : 1, s2 : 2, s3 : 3, s4 : 4, s5 : 5, s6 : 6 };

    kept_wide : Wide;
    kept_wide = Wide { w0 : 0, w1 : 1, w2 : 2, w3 : 3, w4 : 4, w5 : 5, w6 : 6, w7 : 7 };

    kept_computed : Pair;
    kept_computed = Pair { x : Iterator::range(0, 5).fold(0, |i, acc| acc + i), y : 0.0 };

    counted : I64;
    counted = Iterator::range(0, 5).fold(0, |i, acc| acc + i);

    kept_operation : Pair;
    kept_operation = Pair { x : counted + counted, y : 0.0 };

    main : IO ();
    main = (
        let total = Iterator::range(0, 1000).fold(0, |_, acc|
            acc + built_empty.value + built_pair.@x + built_nested.@pair.@x
            + built_naming.@z.to_I64 + built_naming.@pair.@y.to_I64
            + kept_boxed.@x + kept_wide.@w7 + built_seven.@s6 + kept_computed.@x + kept_operation.@x
        );
        println(total.to_string)
    );
"#;

/// A global holding a structure built from literals is built where it is used, as long as its value
/// holds no boxed part. One that allocates or computes is kept, since each copy would repeat that
/// work, and so is one wider than `MAX_COMPLEXITY_OF_A_CONSTRUCTION_AT_EVERY_NAME` admits.
#[test]
fn test_a_structure_of_literals_is_built_where_it_is_used() {
    let dump = build_run_and_read_rc_ir(
        STRUCTURES_OF_LITERALS_SOURCE,
        "max",
        "68000",
        "structures of literals read in a loop through globals",
    );

    for global in [
        "Main::built_empty",
        "Main::built_pair",
        "Main::built_nested",
        "Main::built_naming",
        "Main::built_seven",
    ] {
        assert_no_global_is_kept_for(&dump, global);
    }
    for global in [
        "Main::kept_boxed",
        "Main::kept_computed",
        "Main::kept_operation",
        "Main::kept_wide",
    ] {
        assert_a_global_is_kept_for(&dump, global);
    }
}

/// A program evaluating a global whose value has no bytes and whose initializer stops the program.
const EFFECTFUL_EMPTY_GLOBAL_SOURCE: &str = r#"
    module Main;

    type Empty = unbox struct {};

    stopping : Empty;
    stopping = undefined("stopped by the initializer");

    main : IO ();
    main = eval stopping; println("not reached");
"#;

/// The initializer of a global whose value has no bytes runs when the global is evaluated.
#[test]
fn test_the_initializer_of_a_global_with_no_bytes_runs() {
    let (_temp_dir, program_path) = build_program(
        EFFECTFUL_EMPTY_GLOBAL_SOURCE,
        "max",
        &[],
        None,
        "a global with no bytes whose initializer stops the program",
    );
    let run = Command::new(&program_path)
        .output()
        .expect("Failed to run the compiled program");
    assert!(
        !run.status.success(),
        "evaluating the global should stop the program"
    );
    let stderr = String::from_utf8_lossy(&run.stderr);
    assert!(
        stderr.contains("stopped by the initializer"),
        "the program should report what stopped it, and its stderr is:\n{}",
        stderr
    );
}

/// A global structure of twenty-nine literals, read four thousand times by `main`, builds in little
/// memory. A copy of the structure at each read would leave the passes after inlining holding
/// every field of every copy.
#[test]
fn test_a_wide_global_structure_read_many_times_builds_in_little_memory() {
    const FIELDS: usize = 29;
    const READS: usize = 4000;
    let declarations = (0..FIELDS)
        .map(|i| format!("w{i} : I64"))
        .collect::<Vec<_>>()
        .join(", ");
    let values = (0..FIELDS)
        .map(|i| format!("w{i} : {i}"))
        .collect::<Vec<_>>()
        .join(", ");
    assert_global_read_many_times_builds_in_little_memory(
        &format!(
            "type Wide = unbox struct {{ {declarations} }};\n\n\
             wide : Wide;\nwide = Wide {{ {values} }};"
        ),
        |step| format!("(wide.@w{} + n) * {step}", step % FIELDS),
        READS,
        &format!(
            "a global structure of {} literals read {} times",
            FIELDS, READS
        ),
    );
}
