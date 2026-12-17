//! Tests of how `fix test` finds, runs and reports its tests: the values the `TEST[...]` pragma
//! declares, `Test::test`, and the Fix examples of the comments.

use crate::constants::TEST_INDEX_ENV_VAR;
use crate::tests::test_util::{fix_test, project_dir, run_fix, streams};
use std::fs;
use std::process::Command;
use tempfile::TempDir;

/// A module `Lib` declaring three tests: one that passes, one in a namespace that fails after
/// writing to the standard output and to the standard error, and one marked `ignore` that would
/// fail if it ran.
const LIB_WITH_TESTS: &str = r#"module Lib;

double : I64 -> I64;
double = |x| 2 * x;

double_is_even : IO ();
double_is_even = assert_eq(|_|"", double(3) % 2, 0);
TEST[double_is_even];

namespace Checks {
    double_of_two : IO ();
    double_of_two = (
        println("checking double(2)");;
        eprintln("about to assert");;
        assert_eq(|_|"double(2) is 4", double(2), 5)
    );
    TEST[double_of_two];

    never_run : IO ();
    never_run = undefined("an ignored test runs");
    TEST[never_run, ignore];
}
"#;

/// Each value a `TEST[...]` pragma names runs as a test of its own and is reported under its full
/// name: a failing test leaves the others running, what it wrote to its two streams is shown under
/// a heading naming where its pragma stands, after every test has ended, and a test marked `ignore`
/// is reported as ignored without running.
#[test]
fn test_declared_tests_run_and_are_reported_one_by_one() {
    let dir = project_dir(&[("lib.fix", LIB_WITH_TESTS)], &[]);
    let output = fix_test(&dir, &[]);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        !output.status.success(),
        "fix test fails\n{}",
        streams(&output)
    );
    for line in [
        "test Lib::double_is_even ... ok",
        "test Lib::Checks::double_of_two ... FAILED",
        "test Lib::Checks::never_run ... ignored",
        "---- Lib::Checks::double_of_two (lib.fix:17) ----",
        "checking double(2)\n",
        "about to assert\n",
        "double(2) is 4",
        "failures:\n    Lib::Checks::double_of_two\n",
        "test result:   1 passed, 1 failed, 1 ignored.\n    \
         tests:     1 passed, 1 failed, 1 ignored.\n    \
         doc tests: 0 passed, 0 failed, 0 ignored.\n",
    ] {
        assert!(
            stderr.contains(line),
            "`fix test` reports `{}`\n{}",
            line,
            streams(&output)
        );
    }
    assert!(
        !stderr.contains("an ignored test runs"),
        "the test marked `ignore` does not run\n{}",
        streams(&output)
    );
    let last_progress_line = stderr.rfind(" ... ").expect("`fix test` reports the tests");
    assert!(
        stderr.find("---- ").unwrap() > last_progress_line,
        "the failure is shown after every test has ended\n{}",
        streams(&output)
    );
}

/// `--filter` runs the tests whose names contain its text, or any of its texts where it is given
/// more than once, and a filter that no test matches is an error.
#[test]
fn test_filter_selects_the_tests_by_their_names() {
    let dir = project_dir(&[("lib.fix", LIB_WITH_TESTS)], &[]);
    let output = fix_test(&dir, &["--filter", "double_is", "--filter", "never"]);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success()
            && stderr.contains("test Lib::double_is_even ... ok")
            && stderr.contains("test Lib::Checks::never_run ... ignored")
            && !stderr.contains("double_of_two"),
        "the tests matching one of the filters run, and the other test does not\n{}",
        streams(&output)
    );

    let output = fix_test(&dir, &["--filter", "nothing_matches"]);
    assert!(
        !output.status.success()
            && String::from_utf8_lossy(&output.stderr)
                .contains("No test name contains `nothing_matches`."),
        "a filter no test matches is an error\n{}",
        streams(&output)
    );
}

/// `--exact` is an error without `--filter`, and no test runs.
#[test]
fn test_exact_without_a_filter_is_an_error() {
    let lib = r#"module Lib;

passes : IO ();
passes = pure();
TEST[passes];
"#;
    let dir = project_dir(&[("lib.fix", lib)], &[]);
    let output = fix_test(&dir, &["--exact"]);
    assert!(
        !output.status.success() && !String::from_utf8_lossy(&output.stderr).contains(" ... "),
        "`--exact` without `--filter` is an error, and no test runs\n{}",
        streams(&output)
    );
}

/// With `--exact`, `--filter` selects the test whose name is the text, leaving out a test whose name
/// contains it, and it is an error where no test has the name.
#[test]
fn test_exact_filter_selects_the_test_of_the_name() {
    let lib = r#"module Lib;

parse : IO ();
parse = pure();
TEST[parse];

parse_empty : IO ();
parse_empty = undefined("a test whose name contains the text runs");
TEST[parse_empty];
"#;
    let dir = project_dir(&[("lib.fix", lib)], &[]);
    let output = fix_test(&dir, &["--filter", "Lib::parse", "--exact"]);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success()
            && stderr.contains("test Lib::parse ... ok")
            && !stderr.contains("parse_empty"),
        "the test of the name runs alone\n{}",
        streams(&output)
    );

    let output = fix_test(&dir, &["--filter", "parse", "--exact"]);
    assert!(
        !output.status.success()
            && String::from_utf8_lossy(&output.stderr).contains("No test is named `parse`."),
        "a filter naming no test is an error\n{}",
        streams(&output)
    );
}

/// `--doc` leaves the declared tests out and `--no-doc` leaves the Fix examples out, and the counts
/// of the summary cover the kinds that run.
#[test]
fn test_doc_options_select_the_kinds_of_test() {
    let lib = r#"module Lib;

// ```fix
// assert_eq(|_|"", value, 1)
// ```
value : I64;
value = 1;

value_is_one : IO ();
value_is_one = assert_eq(|_|"", value, 1);
TEST[value_is_one];
"#;
    let dir = project_dir(&[("lib.fix", lib)], &[]);

    let output = fix_test(&dir, &["--doc"]);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success()
            && stderr.contains("doc test lib.fix:3 ... ok")
            && !stderr.contains("value_is_one")
            && stderr.contains("    doc tests: 1 passed")
            && !stderr.contains("    tests:"),
        "`--doc` runs the example alone and counts the examples alone\n{}",
        streams(&output)
    );

    let output = fix_test(&dir, &["--no-doc"]);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success()
            && stderr.contains("test Lib::value_is_one ... ok")
            && !stderr.contains("doc test")
            && stderr.contains("    tests:   1 passed")
            && !stderr.contains("doc tests:"),
        "`--no-doc` runs the declared test alone and counts the declared tests alone\n{}",
        streams(&output)
    );
}

/// `Test::test` is a test without a `TEST[...]` pragma naming it, and a pragma naming it does not
/// make it run twice.
#[test]
fn test_test_function_named_by_a_pragma_runs_once() {
    let test = "module Test;\ntest : IO ();\ntest = pure();\nTEST[test];\n";
    let dir = project_dir(
        &[("lib.fix", "module Lib;\nvalue : I64 = 1;\n")],
        &[("test.fix", test)],
    );
    let output = fix_test(&dir, &[]);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success()
            && stderr.matches("test Test::test ... ok").count() == 1
            && stderr.contains("test result:   1 passed, 0 failed, 0 ignored."),
        "`Test::test` runs once\n{}",
        streams(&output)
    );
}

/// The arguments after `--` reach every test: a declared test and a Fix example.
#[test]
fn test_arguments_reach_every_test() {
    let lib = r#"module Lib;

// ```fix
// let args = *IO::get_args;
// assert(|_|"the example gets the argument", args.find_by(|arg| arg == "hello").is_some)
// ```
gets_the_argument : IO ();
gets_the_argument = (
    let args = *IO::get_args;
    assert(|_|"the test gets the argument", args.find_by(|arg| arg == "hello").is_some)
);
TEST[gets_the_argument];
"#;
    let dir = project_dir(&[("lib.fix", lib)], &[]);
    let output = fix_test(&dir, &["--", "hello"]);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success()
            && stderr.contains("test Lib::gets_the_argument ... ok")
            && stderr.contains("doc test lib.fix:3 ... ok"),
        "both tests get the argument\n{}",
        streams(&output)
    );
}

/// Tests run at once: each of two tests writes a file and waits for the file the other writes, so
/// both pass only when they run at the same time.
#[test]
fn test_tests_run_at_once() {
    let lib = r#"module Lib;

// Writes the file `mine`, and waits for the file `theirs` to be written.
meet : Path -> Path -> IO ();
meet = |mine, theirs| (
    write_file_string(mine, "").try(|err| undefined(err));;
    wait_for(theirs, 3000)
);

// Waits for the file `path` to be written, looking for it `tries` times, 10 milliseconds apart.
wait_for : Path -> I64 -> IO ();
wait_for = |path, tries| (
    if tries == 0 { undefined("the other test does not run at the same time") };
    let found = *read_file_string(path).to_result;
    if found.is_ok { pure() };
    let _ = *FFI_CALL_IO[CInt usleep(CUnsignedInt), 10000.to_CUnsignedInt];
    wait_for(path, tries - 1)
);

first : IO ();
first = meet("first.txt", "second.txt");
TEST[first];

second : IO ();
second = meet("second.txt", "first.txt");
TEST[second];
"#;
    let dir = project_dir(&[("lib.fix", lib)], &[]);
    let output = fix_test(&dir, &["--test-threads", "2"]);
    assert!(
        output.status.success()
            && String::from_utf8_lossy(&output.stderr)
                .contains("test result:   2 passed, 0 failed, 0 ignored."),
        "the two tests meet\n{}",
        streams(&output)
    );
}

/// A test is reported once its process exits, while a process it started holds its output open:
/// the test starts a shell that writes the file `done` 20 seconds later, and `fix test` reports
/// the test before the file is written.
#[test]
fn test_a_test_is_reported_when_its_process_exits() {
    let lib = r#"module Lib;

leaves_a_process : IO ();
leaves_a_process = (
    let status = *"(sleep 20; touch done) &".borrow_c_str_io(|command| FFI_CALL_IO[CInt system(Ptr), command]);
    assert_eq(|_|"the shell starts", status, 0.to_CInt)
);
TEST[leaves_a_process];
"#;
    let dir = project_dir(&[("lib.fix", lib)], &[]);
    let output = fix_test(&dir, &[]);
    assert!(
        output.status.success()
            && String::from_utf8_lossy(&output.stderr)
                .contains("test Lib::leaves_a_process ... ok")
            && !dir.path().join("done").exists(),
        "the test is reported before the process it started ends\n{}",
        streams(&output)
    );
}

/// A test sees the environment `fix test` was started in: the program of the tests reads from an
/// environment variable which test to run, and removes the variable before the test runs.
#[test]
fn test_a_test_sees_the_environment_fix_test_was_started_in() {
    let lib = format!(
        r#"module Lib;

sees_no_index : IO ();
sees_no_index = (
    let value = *"{var}".borrow_c_str_io(|name| FFI_CALL_IO[Ptr getenv(Ptr), name]);
    assert_eq(|_|"the variable is removed", value, nullptr)
);
TEST[sees_no_index];

passes : IO ();
passes = pure();
TEST[passes];
"#,
        var = TEST_INDEX_ENV_VAR
    );
    let dir = project_dir(&[("lib.fix", &lib)], &[]);
    let output = fix_test(&dir, &[]);
    assert!(
        output.status.success()
            && String::from_utf8_lossy(&output.stderr).contains("test Lib::sees_no_index ... ok"),
        "the test does not see the variable\n{}",
        streams(&output)
    );
}

/// Verifies that the program of the tests, started without the environment variable that chooses
/// the test, exits with status 1 and names the variable in its message. A test starts the program it
/// runs in again, after the variable has been removed, and records the exit status.
#[test]
fn test_program_of_the_tests_exits_with_status_1_without_a_test_index() {
    let lib = r#"module Lib;

runs_its_program_again : IO ();
runs_its_program_again = (
    let program = (*get_arg(0)).as_some;
    let command = "'" + program + "' > again.txt 2>&1; echo $? > status.txt";
    let status = *command.borrow_c_str_io(|command| FFI_CALL_IO[CInt system(Ptr), command]);
    assert_eq(|_|"the shell runs the command", status, 0.to_CInt)
);
TEST[runs_its_program_again];

passes : IO ();
passes = pure();
TEST[passes];
"#;
    let dir = project_dir(&[("lib.fix", lib)], &[]);
    let output = fix_test(&dir, &[]);
    let again_output = fs::read_to_string(dir.path().join("again.txt")).unwrap_or_default();
    let again_status = fs::read_to_string(dir.path().join("status.txt")).unwrap_or_default();
    assert!(
        output.status.success()
            && again_status.trim() == "1"
            && again_output.contains(TEST_INDEX_ENV_VAR),
        "the program run again exits with status 1 and names the variable\nstatus.txt: {}\nagain.txt:\n{}\n{}",
        again_status,
        again_output,
        streams(&output)
    );
}

/// A library that calls the C functions `getenv` and `unsetenv` at signatures of its own has its
/// tests run: the program the tests are built into reads and removes the variable naming which test
/// to run without declaring `getenv` or `unsetenv` itself.
#[test]
fn test_tests_of_a_library_declaring_getenv_and_unsetenv_its_own_way() {
    let lib = r#"module Lib;

// Whether the environment variable `PATH` is set.
//
// ```fix
// assert_eq(|_|"", *path_is_set, true)
// ```
path_is_set : IO Bool = (
    let value = *"PATH".borrow_c_str_io(|name| FFI_CALL_IO[U64 getenv(Ptr), name]);
    pure(value != 0_U64)
);

// Removes the environment variable `FIX_UNUSED_VARIABLE`.
remove_unused_variable : IO () =
    "FIX_UNUSED_VARIABLE".borrow_c_str_io(|name| FFI_CALL_IO[() unsetenv(Ptr), name]);
TEST[remove_unused_variable];
"#;
    let dir = project_dir(&[("lib.fix", lib)], &[]);
    let output = fix_test(&dir, &[]);
    assert!(
        output.status.success()
            && String::from_utf8_lossy(&output.stderr)
                .contains("test result:   2 passed, 0 failed, 0 ignored."),
        "the tests pass\n{}",
        streams(&output)
    );
}

/// The program `fix test` builds to run the declared tests uses nothing deprecated, so the tests of a
/// project that uses nothing deprecated pass under `--deny-deprecated`, with no warning.
#[test]
fn test_declared_tests_pass_under_deny_deprecated() {
    let lib = r#"module Lib;

passes : IO ();
passes = pure();
TEST[passes];
"#;
    let dir = project_dir(&[("lib.fix", lib)], &[]);
    let output = fix_test(&dir, &["--deny-deprecated"]);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success()
            && stderr.contains("test Lib::passes ... ok")
            && !stderr.to_lowercase().contains("deprecated"),
        "the test passes, and nothing is reported deprecated\n{}",
        streams(&output)
    );
}

/// `-o` builds the one test the options select, runs it, and keeps its executable, which runs the
/// test. It is an error where the options select several tests, or one marked `ignore`.
#[test]
fn test_output_option_keeps_the_executable_of_one_test() {
    let dir = project_dir(&[("lib.fix", LIB_WITH_TESTS)], &[]);
    let kept = dir.path().join("kept.out");
    let kept_arg = kept.to_str().unwrap();

    let output = fix_test(&dir, &["--filter", "double_is_even", "-o", kept_arg]);
    assert!(
        output.status.success()
            && String::from_utf8_lossy(&output.stderr).contains("test Lib::double_is_even ... ok"),
        "the selected test runs and passes\n{}",
        streams(&output)
    );
    let status = Command::new(&kept)
        .status()
        .expect("the executable is kept");
    assert!(status.success(), "the kept executable runs the test");

    fs::remove_file(&kept).expect("the executable is removable");
    let output = fix_test(&dir, &["-o", kept_arg]);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        !output.status.success()
            && stderr.contains("`-o` requires exactly one test, but 3 tests are selected.")
            && stderr.contains("HINT: Select one by name, for example: `fix test --filter Lib::double_is_even --exact -o")
            && !stderr.contains(" ... "),
        "`-o` with several tests is an error, and no test runs\n{}",
        streams(&output)
    );

    let output = fix_test(&dir, &["--filter", "never_run", "-o", kept_arg]);
    assert!(
        !output.status.success()
            && String::from_utf8_lossy(&output.stderr)
                .contains("`-o` cannot be used with the ignored test `Lib::Checks::never_run`."),
        "`-o` with an ignored test is an error\n{}",
        streams(&output)
    );
    assert!(
        !kept.exists(),
        "no executable is kept where no test is built"
    );
}

/// `-o` keeps the executable of a test that fails too, and the executable run by itself fails as
/// the test does.
#[test]
fn test_output_option_keeps_the_executable_of_a_failing_test() {
    let dir = project_dir(&[("lib.fix", LIB_WITH_TESTS)], &[]);
    let kept = dir.path().join("kept.out");
    let kept_arg = kept.to_str().unwrap();
    let output = fix_test(&dir, &["--filter", "double_of_two", "-o", kept_arg]);
    assert!(
        !output.status.success()
            && String::from_utf8_lossy(&output.stderr)
                .contains("test Lib::Checks::double_of_two ... FAILED"),
        "the selected test runs and fails\n{}",
        streams(&output)
    );
    let output = Command::new(&kept)
        .output()
        .expect("the executable is kept");
    assert!(
        !output.status.success()
            && String::from_utf8_lossy(&output.stdout).contains("checking double(2)"),
        "the kept executable runs the test, which fails\n{}",
        streams(&output)
    );
}

/// With a Fix example selected, `-o` reports a compile error of the sources once and runs no test,
/// as `fix test` does without `-o`, and reports an example that does not compile where the sources
/// do as a failed test.
#[test]
fn test_output_option_tells_a_compile_error_of_the_sources_from_one_of_an_example() {
    let lib = |value: &str, example: &str| {
        format!(
            "module Lib;\n\n// ```fix\n// {}\n// ```\nvalue : I64;\nvalue = {};\n",
            example, value
        )
    };
    let kept = "kept.out";

    let dir = project_dir(
        &[("lib.fix", &lib("\"one\"", "assert_eq(|_|\"\", value, 1)"))],
        &[],
    );
    let output = fix_test(&dir, &["--filter", "lib.fix:3", "-o", kept]);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        !output.status.success()
            && stderr
                .matches("Expected `Std::I64`, found `Std::String`.")
                .count()
                == 1
            && !stderr.contains(" ... "),
        "the error of the sources is reported once, and no test runs\n{}",
        streams(&output)
    );

    let dir = project_dir(
        &[("lib.fix", &lib("1", "assert_eq(|_|\"\", value, \"one\")"))],
        &[],
    );
    let output = fix_test(&dir, &["--filter", "lib.fix:3", "-o", kept]);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        !output.status.success()
            && stderr.contains("doc test lib.fix:3 ... FAILED")
            && stderr.contains("Expected `Std::I64`, found `Std::String`."),
        "the example that does not compile fails\n{}",
        streams(&output)
    );
}

/// A compile error in a value a `TEST[...]` pragma names is an error of the sources: it is reported
/// once, and no test runs.
#[test]
fn test_compile_error_of_a_declared_test_stops_every_test() {
    let lib = r#"module Lib;

passes : IO ();
passes = pure();
TEST[passes];

broken : IO ();
broken = assert_eq(|_|"", 1, "one");
TEST[broken];
"#;
    let dir = project_dir(&[("lib.fix", lib)], &[]);
    let output = fix_test(&dir, &[]);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        !output.status.success()
            && stderr
                .matches("Expected `Std::I64`, found `Std::String`.")
                .count()
                == 1
            && !stderr.contains(" ... "),
        "the error is reported once, and no test runs\n{}",
        streams(&output)
    );
}

/// The counts of the summary are aligned: each count is padded to the width of the same count in the
/// line of all the tests, and the words before the counts are padded to the longest of them. With
/// `--no-doc`, the line of the Fix examples is left out and its words do not widen the others.
#[test]
fn test_counts_of_the_summary_are_aligned() {
    let mut lib = "module Lib;\n\n// ```fix ignore\n// pure()\n// ```\n".to_string();
    for (prefix, body, mark) in [
        ("passes", "pure()", ""),
        ("fails", "undefined(\"the test fails\")", ""),
        ("skipped", "pure()", ", ignore"),
    ] {
        for index in 0..10 {
            let name = format!("{}{}", prefix, index);
            lib += &format!("{name} : IO ();\n{name} = {body};\nTEST[{name}{mark}];\n");
        }
    }
    let dir = project_dir(&[("lib.fix", &lib)], &[]);
    for (args, summary) in [
        (
            vec![],
            "\ntest result:   10 passed, 10 failed, 11 ignored.\n    \
             tests:     10 passed, 10 failed, 10 ignored.\n    \
             doc tests:  0 passed,  0 failed,  1 ignored.\n",
        ),
        (
            vec!["--no-doc"],
            "\ntest result: 10 passed, 10 failed, 10 ignored.\n    \
             tests:   10 passed, 10 failed, 10 ignored.\n",
        ),
    ] {
        let output = fix_test(&dir, &args);
        assert!(
            String::from_utf8_lossy(&output.stderr).ends_with(summary),
            "`fix test {}` ends with{}\n{}",
            args.join(" "),
            summary,
            streams(&output)
        );
    }
}

/// A `Test::test` of a type other than `IO ()` is reported at its declaration, whether it is built
/// with the other tests or by itself.
#[test]
fn test_test_function_of_a_type_other_than_io_unit_is_reported_at_its_declaration() {
    let test = "module Test;\n\ntest : I64;\ntest = 1;\n";
    let dir = project_dir(
        &[("lib.fix", "module Lib;\nvalue : I64 = 1;\n")],
        &[("test.fix", test)],
    );
    for args in [vec![], vec!["-o", "kept.out"]] {
        let output = fix_test(&dir, &args);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            !output.status.success()
                && stderr.contains(
                    "The value `Test::test` is run as a test by `fix test`, so it should have \
                     type `Std::IO ()`."
                )
                && stderr.contains("3 | test : I64;")
                && !stderr.contains("dispatcher"),
            "`fix test {}` reports the type of `Test::test` at its declaration\n{}",
            args.join(" "),
            streams(&output)
        );
    }
}

/// The tests a dependency declares are not run.
#[test]
fn test_tests_of_a_dependency_are_not_run() {
    let root = TempDir::new().expect("Failed to create temp directory");
    let dep_dir = root.path().join("dep");
    let main_dir = root.path().join("main");
    fs::create_dir_all(&dep_dir).unwrap();
    fs::create_dir_all(&main_dir).unwrap();
    fs::write(
        dep_dir.join("fixproj.toml"),
        "[general]\nname = \"dep\"\nversion = \"0.1.0\"\n\n[build]\nfiles = [\"dep.fix\"]\n",
    )
    .unwrap();
    fs::write(
        dep_dir.join("dep.fix"),
        "module Dep;\n\nfails : IO ();\nfails = undefined(\"the test of the dependency runs\");\n\
         TEST[fails];\n",
    )
    .unwrap();
    fs::write(
        main_dir.join("fixproj.toml"),
        "[general]\nname = \"main\"\nversion = \"0.1.0\"\n\n[build]\nfiles = [\"main.fix\"]\n\n\
         [[dependencies]]\nname = \"dep\"\npath = \"../dep\"\n",
    )
    .unwrap();
    fs::write(
        main_dir.join("main.fix"),
        "module Main;\nimport Dep;\n\npasses : IO ();\npasses = pure();\nTEST[passes];\n",
    )
    .unwrap();
    let output = run_fix(&main_dir, &["test"]);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success()
            && stderr.contains("test Main::passes ... ok")
            && !stderr.contains("Dep::fails"),
        "the test of the project runs, and that of the dependency does not\n{}",
        streams(&output)
    );
}

/// A `TEST[...]` pragma is checked wherever the program is compiled. `fix build` and `fix test`
/// report its errors at the pragma, and also at the declaration of a value of the wrong type and at
/// the other pragma naming the same value. The pragma is valid where it names a global value declared under where it is written, by
/// a relative path, at type `IO ()`, no other pragma names that value, and its mark is `ignore`.
#[test]
fn test_malformed_test_pragmas_are_rejected() {
    for (pragma, error, places) in [
        (
            "value : I64 = 1;\nTEST[value];",
            "The value `Main::value` is specified as a test by `TEST`, so it should have type `Std::IO ()`.",
            vec!["2 | value : I64 = 1;", "3 | TEST[value];"],
        ),
        (
            "TEST[missing];",
            "The value `Main::missing` specified by `TEST` was not found in `Main`.",
            vec!["2 | TEST[missing];"],
        ),
        (
            "ok : IO () = pure();\nTEST[ok];\nTEST[ok];",
            "The value `Main::ok` is specified by multiple `TEST` pragmas.",
            vec!["3 | TEST[ok];", "4 | TEST[ok];"],
        ),
        (
            "ok : IO () = pure();\nTEST[::Main::ok];",
            "`TEST` cannot take an absolute path.",
            vec!["3 | TEST[::Main::ok];"],
        ),
        (
            "ok : IO () = pure();\nTEST[ok, skip];",
            "`skip` is not a valid mark for `TEST`.",
            vec!["3 | TEST[ok, skip];"],
        ),
    ] {
        let main = format!("module Main;\n{}\nmain : IO () = pure();\n", pragma);
        let dir = project_dir(&[("main.fix", &main)], &[]);
        for subcommand in ["build", "test"] {
            let output = run_fix(dir.path(), &[subcommand]);
            let stderr = String::from_utf8_lossy(&output.stderr);
            assert!(
                !output.status.success()
                    && stderr.contains(error)
                    && places.iter().all(|place| stderr.contains(place)),
                "`fix {}` rejects\n{}\nwith `{}` at {:?}\n{}",
                subcommand,
                pragma,
                error,
                places,
                streams(&output)
            );
        }
    }
}

/// Where a Fix example does not compile, the example fails by itself, and `Test::test` and the
/// values the `TEST[...]` pragmas name still run, from the program of the sources.
#[test]
fn test_declared_tests_run_where_an_example_does_not_compile() {
    let lib = r#"module Lib;

// ```fix
// let x : I64 = "a string";
// pure()
// ```
value : I64;
value = 1;

value_is_one : IO ();
value_is_one = assert_eq(|_|"", value, 1);
TEST[value_is_one];
"#;
    let test = "module Test;\ntest : IO ();\ntest = pure();\n";
    let dir = project_dir(&[("lib.fix", lib)], &[("test.fix", test)]);
    let output = fix_test(&dir, &[]);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        !output.status.success()
            && stderr.contains("test Test::test ... ok")
            && stderr.contains("test Lib::value_is_one ... ok")
            && stderr.contains("doc test lib.fix:3 ... FAILED")
            && stderr.contains("test result:   2 passed, 1 failed, 0 ignored."),
        "the example fails, and the declared tests run and pass\n{}",
        streams(&output)
    );
}

/// The failures are shown in an order fixed by the tests, whatever order they end in: `Test::test`,
/// then the values the `TEST[...]` pragmas name, then the Fix examples.
#[test]
fn test_failures_are_shown_test_function_first_then_declared_tests_then_examples() {
    let lib = r#"module Lib;

// ```fix
// assert_eq(|_|"the example fails", 1, 2)
// ```
value : I64;
value = 1;

fails : IO ();
fails = assert_eq(|_|"the declared test fails", value, 2);
TEST[fails];
"#;
    let test = "module Test;\ntest : IO ();\ntest = assert_eq(|_|\"Test::test fails\", 1, 2);\n";
    let dir = project_dir(&[("lib.fix", lib)], &[("test.fix", test)]);
    let output = fix_test(&dir, &[]);
    assert!(
        String::from_utf8_lossy(&output.stderr)
            .contains("failures:\n    Test::test\n    Lib::fails\n    lib.fix:3\n"),
        "the failures are listed in the order of their kinds\n{}",
        streams(&output)
    );
}

/// `--show-output` shows what each passed test wrote under a heading naming it, in the order the
/// failures are shown in, and then lists every passed test under `successes:`, before the failures;
/// a passed test that wrote nothing gets no heading. Without the option, what a passed test wrote
/// is not shown.
#[test]
fn test_show_output_shows_what_the_passed_tests_wrote_before_the_failures() {
    let lib = r#"module Lib;

// ```fix
// println("the example writes")
// ```
value : I64;
value = 1;

writes : IO ();
writes = (println("first line");; println("second line"));
TEST[writes];

silent : IO ();
silent = pure();
TEST[silent];

fails : IO ();
fails = (println("before failing");; assert_eq(|_|"fails", value, 2));
TEST[fails];
"#;
    let dir = project_dir(&[("lib.fix", lib)], &[]);
    let output = fix_test(&dir, &["--show-output"]);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        !output.status.success()
            && stderr.contains(
                "\n---- Lib::writes (lib.fix:11) ----\n\
                 first line\n\
                 second line\n\
                 \n\
                 ---- lib.fix:3 ----\n\
                 the example writes\n\
                 \n\
                 successes:\n    \
                 Lib::writes\n    \
                 Lib::silent\n    \
                 lib.fix:3\n\
                 \n\
                 ---- Lib::fails (lib.fix:19) ----\n"
            )
            && stderr.contains("before failing")
            && stderr.contains("failures:\n    Lib::fails\n")
            && !stderr.contains("---- Lib::silent"),
        "the passed tests are shown before the failures\n{}",
        streams(&output)
    );

    let output = fix_test(&dir, &[]);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("before failing")
            && !stderr.contains("first line")
            && !stderr.contains("the example writes")
            && !stderr.contains("successes:"),
        "without `--show-output`, what the passed tests wrote is not shown\n{}",
        streams(&output)
    );
}

/// With `-o`, `--show-output` shows what the one test wrote where it passes, as it does without
/// `-o`.
#[test]
fn test_show_output_with_output_option_shows_what_the_passed_test_wrote() {
    let lib = r#"module Lib;

writes : IO ();
writes = println("the test writes");
TEST[writes];
"#;
    let dir = project_dir(&[("lib.fix", lib)], &[]);
    let kept = dir.path().join("kept.out");
    let output = fix_test(&dir, &["--show-output", "-o", kept.to_str().unwrap()]);
    assert!(
        output.status.success()
            && String::from_utf8_lossy(&output.stderr).contains(
                "\n---- Lib::writes (lib.fix:5) ----\n\
                 the test writes\n\
                 \n\
                 successes:\n    \
                 Lib::writes\n"
            ),
        "the passed test is shown with what it wrote\n{}",
        streams(&output)
    );
}

/// Where a Fix example does not compile and the examples are built one by one, `--show-output`
/// shows what each passed test wrote under its own heading, as it does where they build together:
/// a declared test run by the program of the sources and an example built alone each show their
/// own output and the arguments after `--`, an example marked `no_run` is listed with no heading,
/// and an example or a test marked `ignore` is neither shown nor listed.
#[test]
fn test_show_output_where_the_examples_are_built_one_by_one() {
    let lib = r#"module Lib;

// ```fix
// println("example writes " + (*IO::get_args).@(1))
// ```
//
// ```fix no_run
// println("the no_run example runs")
// ```
//
// ```fix ignore
// println("the ignored example runs")
// ```
//
// ```fix
// println("broken" + 1)
// ```
value : I64;
value = 1;

writes : IO ();
writes = println("test writes " + (*IO::get_args).@(1));
TEST[writes];

ignored : IO ();
ignored = println("the ignored test runs");
TEST[ignored, ignore];
"#;
    let dir = project_dir(&[("lib.fix", lib)], &[]);
    let output = fix_test(&dir, &["--show-output", "--", "arg"]);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        !output.status.success()
            && stderr.contains("compiled one by one")
            && stderr.contains(
                "\n---- Lib::writes (lib.fix:23) ----\n\
                 test writes arg\n\
                 \n\
                 ---- lib.fix:3 ----\n\
                 example writes arg\n\
                 \n\
                 successes:\n    \
                 Lib::writes\n    \
                 lib.fix:3\n    \
                 lib.fix:7\n\
                 \n\
                 ---- lib.fix:15 ----\n"
            )
            && stderr.contains("failures:\n    lib.fix:15\n")
            && !stderr.contains(" runs\n"),
        "each passed test shows what it wrote under its own heading\n{}",
        streams(&output)
    );
}

/// The values the `TEST[...]` pragmas name are ordered by the paths of their files, whatever order
/// the project file lists the files in, and within a file by where their pragmas are written.
#[test]
fn test_declared_tests_are_ordered_by_the_path_of_the_file_and_then_by_the_position() {
    let a = r#"module Zeta;

zz : IO ();
zz = assert_eq(|_|"Zeta::zz fails", 1, 2);
TEST[zz];

aa : IO ();
aa = assert_eq(|_|"Zeta::aa fails", 1, 2);
TEST[aa];
"#;
    let b = r#"module Alpha;

fails : IO ();
fails = assert_eq(|_|"Alpha::fails fails", 1, 2);
TEST[fails];
"#;
    let dir = project_dir(&[("b.fix", b), ("a.fix", a)], &[]);
    let output = fix_test(&dir, &[]);
    assert!(
        String::from_utf8_lossy(&output.stderr)
            .contains("failures:\n    Zeta::zz\n    Zeta::aa\n    Alpha::fails\n"),
        "the failures of a.fix come first, in the order of their pragmas\n{}",
        streams(&output)
    );
}

/// A `TEST[...]` pragma names a value of a namespace nested inside the one the pragma is written
/// in, by a relative path through the nested namespace.
#[test]
fn test_pragma_names_a_value_of_an_inner_namespace_by_a_relative_path() {
    let lib = r#"module Lib;

namespace Checks {
    passes : IO ();
    passes = pure();
}
TEST[Checks::passes];
"#;
    let dir = project_dir(&[("lib.fix", lib)], &[]);
    let output = fix_test(&dir, &[]);
    assert!(
        output.status.success()
            && String::from_utf8_lossy(&output.stderr).contains("test Lib::Checks::passes ... ok"),
        "the value of the inner namespace runs as a test\n{}",
        streams(&output)
    );
}
