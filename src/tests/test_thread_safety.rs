//! Whether a multi-threaded program shares values between threads safely, checked by
//! ThreadSanitizer.
//!
//! `Std::FFI::pack_for_thread` is what puts a value's reference count into the mode that updates it
//! atomically, and the promise is that a program which hands its values to other threads through it
//! has no data race in its reference counting. Each of the `hammer`, `hammer_unboxed` and
//! `hammer_closure` programs shares one value with eight threads, and ThreadSanitizer reports
//! whether the promise held. Each one's control hands the value over through
//! `Std::FFI::boxed_to_retained_ptr` instead, and ThreadSanitizer has to report a race there: a
//! check that cannot fail says nothing about the runs where it passes.
//!
//! A global value is computed on its first read, and the promise is that the threads reading it see
//! it computed once and read it whole. The `first_read` program reads one global value from two
//! groups of eight threads: one group arrives while the initializer is running and waits for it, and
//! the other reads the value after the initializer has finished, with nothing but the global's
//! accessor ordering its read after the initializing thread's writes.

use crate::configuration::{Configuration, OutputFileType, Sanitizer, ValgrindTool};
use crate::error::panic_if_err;
use crate::misc::{function_name, platform_thread_sanitizer_supported};
use crate::tests::test_util::{
    assert_succeeded, copy_dir_recursive, fix_command, fix_command_at_opt_level,
};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use tempfile::TempDir;

/// The argument that asks a program sharing a value with eight threads to hand the value over the
/// way the language says to.
const MARK_ARGUMENT: &str = "mark";

/// What a program sharing a value with eight threads prints once the threads have finished with
/// the value.
const EXPECTED_OUTPUT: &str = "ok";

/// The project that shares one value with eight threads.
const HAMMER_PROJECT: &str = "hammer";

/// The project that reads one global value from threads arriving during and after its
/// initialization.
const FIRST_READ_PROJECT: &str = "first_read";

/// Copies the harness projects into a temporary directory and returns it with the path of the
/// project `project` inside it.
fn setup_test_env(project: &str) -> (TempDir, PathBuf) {
    let temp_dir = TempDir::new().expect("Failed to create temp directory");
    let cases = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/tests/test_thread_safety/cases");
    copy_dir_recursive(&cases, &temp_dir.path().to_path_buf()).expect("Failed to copy test cases");
    let project_dir = temp_dir.path().join(project);
    (temp_dir, project_dir)
}

/// The command that builds the project at `project_dir` at `opt_level` under the sanitizer named by
/// `sanitizer` and runs it with `program_args`, through `fix run`.
///
/// Going through `fix run` puts the compiler's own way of starting an instrumented program under
/// test: the sanitizer maps its shadow memory to addresses derived from the program's own, so it
/// needs the address space laid out the same way on every run, and `fix run` is what arranges that.
fn harness_command(
    project_dir: &Path,
    opt_level: &str,
    sanitizer: &str,
    program_args: &[&str],
) -> Command {
    let mut command = fix_command();
    command
        .arg("run")
        .arg("-O")
        .arg(opt_level)
        .arg("--sanitize")
        .arg(sanitizer);
    if !program_args.is_empty() {
        command.arg("--").args(program_args);
    }
    command.current_dir(project_dir);
    command
}

/// Builds the project at `project_dir` at `opt_level` under the sanitizer named by `sanitizer`,
/// runs it with `program_args` through `fix run`, and returns what it produced.
fn run_harness(
    project_dir: &Path,
    opt_level: &str,
    sanitizer: &str,
    program_args: &[&str],
) -> Output {
    harness_command(project_dir, opt_level, sanitizer, program_args)
        .output()
        .expect("Failed to execute fix run")
}

/// Builds the project at `project_dir` at `opt_level` under ThreadSanitizer, runs it with
/// `program_args` through `fix run`, and returns what it produced, for a program expected to race.
///
/// ThreadSanitizer stops the program at the first race it reports: a race on a reference count can
/// free an object another thread still uses, and the program may then run on without end.
fn run_racing_harness(project_dir: &Path, opt_level: &str, program_args: &[&str]) -> Output {
    harness_command(project_dir, opt_level, "thread", program_args)
        .env("TSAN_OPTIONS", "halt_on_error=1")
        .output()
        .expect("Failed to execute fix run")
}

/// How many reports ThreadSanitizer wrote to `output`, of any kind. A race on a reference count is
/// reported as a data race, or as a use after free when one of the two accesses is the `free` of
/// the object, and a racing run halted at its first report may have written only the latter.
fn thread_sanitizer_reports(output: &Output) -> usize {
    String::from_utf8_lossy(&output.stderr)
        .matches("WARNING: ThreadSanitizer: ")
        .count()
}

/// Whether an instrumented program can run on this platform, printing that `test_name` was skipped
/// when it cannot.
fn skip_unless_thread_sanitizer_available(test_name: &str) -> bool {
    if platform_thread_sanitizer_supported() {
        return true;
    }
    eprintln!(
        "Skipping {}: ThreadSanitizer is not available on this platform.",
        test_name
    );
    false
}

/// Builds the program in the case `project` at `opt_level` and asks ThreadSanitizer about both of its
/// runs: with `MARK_ARGUMENT` the program hands its value to the threads through
/// `Std::FFI::pack_for_thread`, and without it through `Std::FFI::boxed_to_retained_ptr`.
fn assert_shared_reference_counting_is_race_free(project: &str, opt_level: &str) {
    let (_temp_dir, project_dir) = setup_test_env(project);

    // The program the language asks for: every thread reaches the value through
    // `Std::FFI::pack_for_thread`, so the counts are updated atomically and nothing races.
    let marked = run_harness(&project_dir, opt_level, "thread", &[MARK_ARGUMENT]);
    assert_eq!(
        thread_sanitizer_reports(&marked),
        0,
        "counting a value handed over through `Std::FFI::pack_for_thread` should race nowhere at \
         -O {}.\
         \nstderr: {}",
        opt_level,
        String::from_utf8_lossy(&marked.stderr)
    );
    assert!(
        marked.status.success()
            && String::from_utf8_lossy(&marked.stdout).contains(EXPECTED_OUTPUT),
        "the program should run to completion at -O {}.\nstdout: {}\nstderr: {}",
        opt_level,
        String::from_utf8_lossy(&marked.stdout),
        String::from_utf8_lossy(&marked.stderr),
    );

    // The same program handing the value over through `Std::FFI::boxed_to_retained_ptr`, which leaves
    // it in single-threaded mode. A race reported here is what gives the run above its weight.
    let unmarked = run_racing_harness(&project_dir, opt_level, &[]);
    assert!(
        thread_sanitizer_reports(&unmarked) > 0,
        "sharing a value that was never handed over through `Std::FFI::pack_for_thread` should be \
         reported at -O {}, and nothing was.\nstdout: {}\nstderr: {}",
        opt_level,
        String::from_utf8_lossy(&unmarked.stdout),
        String::from_utf8_lossy(&unmarked.stderr),
    );
}

/// Verifies that a value handed to eight threads through `Std::FFI::pack_for_thread` is counted
/// without a race in a build with the optimizations off.
#[test]
fn test_shared_reference_counting_is_race_free_unoptimized() {
    if !skip_unless_thread_sanitizer_available(function_name!()) {
        return;
    }
    assert_shared_reference_counting_is_race_free(HAMMER_PROJECT, "none");
}

/// Verifies that the same sharing stays race-free at `-O max`, where the optimizations that elide a
/// reference count run -- the uniqueness checks specialization removes, the counting
/// borrow-ification cancels -- so a mistake in one of them shows up as a race the unoptimized build
/// never sees.
#[test]
fn test_shared_reference_counting_is_race_free_optimized() {
    if !skip_unless_thread_sanitizer_available(function_name!()) {
        return;
    }
    assert_shared_reference_counting_is_race_free(HAMMER_PROJECT, "max");
}

/// The project that shares one box holding an unboxed pair with eight threads.
const HAMMER_UNBOXED_PROJECT: &str = "hammer_unboxed";

/// Verifies that one box holding an unboxed value, handed to eight threads through
/// `Std::FFI::pack_for_thread` and `Std::FFI::get_funptr_retain_for_thread`, is counted without a
/// race in a build with the optimizations off.
#[test]
fn test_shared_unboxed_value_is_race_free_unoptimized() {
    if !skip_unless_thread_sanitizer_available(function_name!()) {
        return;
    }
    assert_shared_reference_counting_is_race_free(HAMMER_UNBOXED_PROJECT, "none");
}

/// Verifies that the same sharing stays race-free at `-O max`.
#[test]
fn test_shared_unboxed_value_is_race_free_optimized() {
    if !skip_unless_thread_sanitizer_available(function_name!()) {
        return;
    }
    assert_shared_reference_counting_is_race_free(HAMMER_UNBOXED_PROJECT, "max");
}

/// The project that shares with eight threads a pair of two values: a closure that captures an
/// array, and an optional box.
const HAMMER_CLOSURE_PROJECT: &str = "hammer_closure";

/// Verifies that the values a closure captures and the payload of an unboxed union, handed to eight
/// threads inside one value through `Std::FFI::pack_for_thread`, are counted without a race in a
/// build with the optimizations off.
#[test]
fn test_shared_closure_and_union_are_race_free_unoptimized() {
    if !skip_unless_thread_sanitizer_available(function_name!()) {
        return;
    }
    assert_shared_reference_counting_is_race_free(HAMMER_CLOSURE_PROJECT, "none");
}

/// Verifies that the same sharing stays race-free at `-O max`.
#[test]
fn test_shared_closure_and_union_are_race_free_optimized() {
    if !skip_unless_thread_sanitizer_available(function_name!()) {
        return;
    }
    assert_shared_reference_counting_is_race_free(HAMMER_CLOSURE_PROJECT, "max");
}

/// Verifies that a build asking for the instrumentation carries it even after the same program was
/// built without it. The objects a build leaves behind are reused by the next build of the same
/// program, so the instrumentation has to be part of what names them; otherwise the checked build
/// would reuse the uninstrumented objects and report a clean run.
#[test]
fn test_instrumentation_is_not_taken_from_an_uninstrumented_build() {
    if !skip_unless_thread_sanitizer_available(function_name!()) {
        return;
    }
    let (_temp_dir, project_dir) = setup_test_env(HAMMER_PROJECT);

    // Warmed by the same subcommand the checked run uses: what names an object includes which
    // subcommand asked for it, so a build and a run never share one to begin with.
    let plain = run_harness(&project_dir, "none", "none", &[MARK_ARGUMENT]);
    assert!(
        plain.status.success(),
        "the run without instrumentation should succeed.\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&plain.stdout),
        String::from_utf8_lossy(&plain.stderr),
    );
    assert_eq!(
        thread_sanitizer_reports(&plain),
        0,
        "a program built without the instrumentation reports nothing, whatever it does.\nstderr: {}",
        String::from_utf8_lossy(&plain.stderr)
    );

    let checked = run_racing_harness(&project_dir, "none", &[]);
    assert!(
        thread_sanitizer_reports(&checked) > 0,
        "a build that asks for the instrumentation after one built without it should carry the \
         instrumentation, and this one reported nothing.\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&checked.stdout),
        String::from_utf8_lossy(&checked.stderr),
    );
}

/// Builds the `first_read` program at `opt_level` under the sanitizer named by `sanitizer`, runs it,
/// and asserts that it ran to completion with no race reported. The program itself checks that the
/// initializer ran once and that every thread read the whole value.
fn assert_first_read_from_threads_is_safe(opt_level: &str, sanitizer: &str) {
    let (_temp_dir, project_dir) = setup_test_env(FIRST_READ_PROJECT);
    let output = run_harness(&project_dir, opt_level, sanitizer, &[]);
    assert_eq!(
        thread_sanitizer_reports(&output),
        0,
        "reading a global value from threads during and after its initialization should race \
         nowhere at -O {}.\nstderr: {}",
        opt_level,
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        output.status.success(),
        "the program should run to completion at -O {}.\nstdout: {}\nstderr: {}",
        opt_level,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr),
    );
}

/// Verifies that the threads reading a global value during and after its initialization run its
/// initializer once and each read the whole value.
#[test]
fn test_a_global_read_from_threads_is_initialized_once() {
    assert_first_read_from_threads_is_safe("max", "none");
}

/// Verifies that the threads reading a global value during and after its initialization see what
/// the initializing thread stored without a race, in a build with the optimizations off.
#[test]
fn test_a_global_read_from_threads_is_race_free_unoptimized() {
    if !skip_unless_thread_sanitizer_available(function_name!()) {
        return;
    }
    assert_first_read_from_threads_is_safe("none", "thread");
}

/// Verifies the same at `-O max`, where the accessor of the global is inlined into its readers.
#[test]
fn test_a_global_read_from_threads_is_race_free_optimized() {
    if !skip_unless_thread_sanitizer_available(function_name!()) {
        return;
    }
    assert_first_read_from_threads_is_safe("max", "thread");
}

/// Builds the C program of `project_dir` that opens the project's dynamic library, by `c_compiler`
/// under the sanitizer named by `sanitizer`, and returns the path of the program.
fn build_library_host(project_dir: &Path, c_compiler: &Path, sanitizer: &str) -> PathBuf {
    let mut compile = Command::new(c_compiler);
    if sanitizer != "none" {
        compile.arg(format!("-fsanitize={}", sanitizer));
    }
    // Linux keeps the loader in a library of its own.
    let link_arguments: &[&str] = if cfg!(target_os = "linux") {
        &["-ldl"]
    } else {
        &[]
    };
    let compiled = compile
        .args(["-o", "library_host", "library_host.c"])
        .args(link_arguments)
        .current_dir(project_dir)
        .output()
        .expect("Failed to execute the C compiler");
    assert_succeeded(&compiled, "the host program should be built.");
    project_dir.join("library_host")
}

/// Builds the `first_read` program at `-O max` as a dynamic library under the sanitizer named by
/// `sanitizer`, has a C program built by `c_compiler` open it and read its global value from
/// threads, and asserts that the C program ran to completion with no race reported.
fn assert_first_read_of_a_library_from_threads_is_safe(c_compiler: &Path, sanitizer: &str) {
    let (_temp_dir, project_dir) = setup_test_env(FIRST_READ_PROJECT);
    let build = fix_command_at_opt_level("build", "max")
        .args(["--output-type", "dylib"])
        .args(["--sanitize", sanitizer])
        .current_dir(&project_dir)
        .output()
        .expect("Failed to execute fix build");
    assert_succeeded(&build, "the library should be built.");
    let host = build_library_host(&project_dir, c_compiler, sanitizer);

    let mut config = Configuration::develop_mode();
    config.set_valgrind(ValgrindTool::None);
    panic_if_err(config.set_sanitizer(panic_if_err(Sanitizer::from_str(sanitizer))));
    let output = panic_if_err(config.program_run_command(&host))
        .arg(project_dir.join(OutputFileType::DynamicLibrary.default_file_name()))
        .output()
        .expect("Failed to execute the host program");
    assert_eq!(
        thread_sanitizer_reports(&output),
        0,
        "reading a global value of a library from threads should race nowhere.\nstderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_succeeded(&output, "the host program should run to completion.");
}

/// Verifies that the threads reading a global value of a dynamic library run its initializer once
/// and each read the whole value.
#[test]
fn test_a_global_of_a_library_read_from_threads_is_initialized_once() {
    assert_first_read_of_a_library_from_threads_is_safe(Path::new("gcc"), "none");
}

/// Verifies that the threads reading a global value of a dynamic library see what the initializing
/// thread stored without a race.
#[test]
fn test_a_global_of_a_library_read_from_threads_is_race_free() {
    if !skip_unless_thread_sanitizer_available(function_name!()) {
        return;
    }
    let llvm_prefix = option_env!("LLVM_SYS_221_PREFIX")
        .expect("the compiler is built with LLVM_SYS_221_PREFIX set");
    assert_first_read_of_a_library_from_threads_is_safe(
        &Path::new(llvm_prefix).join("bin/clang"),
        "thread",
    );
}
