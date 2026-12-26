// Builds for the WebAssembly target `wasm32-unknown-emscripten`: the files `fix build` writes, and
// how `fix run` and `fix test` run the program in Node.
//
// These tests need `emcc` and `node` on the `PATH`. The `wasm` job of the CI installs them; the
// `test` job skips this module.

use crate::target_triple::WASM32_EMSCRIPTEN_TRIPLE;
use crate::tests::test_util::{assert_failed_with, fix_command, run_fix};
use std::env;
use std::fs::{self, Permissions};
use std::io::Write;
use std::path::Path;
use std::process::{Command, Output, Stdio};
use tempfile::TempDir;

/// A temporary directory holding `main.fix` with `source`, for a test to build in.
fn project_with_main(source: &str) -> TempDir {
    let dir = TempDir::new().expect("Failed to create a temporary directory");
    fs::write(dir.path().join("main.fix"), source).expect("Failed to write main.fix");
    dir
}

/// A temporary directory holding a project whose `main.fix` is `HELLO`, with a project file whose
/// `[build]` table lists `main.fix` and goes on with `build_fields`.
fn project_with_build_fields(build_fields: &str) -> TempDir {
    let dir = project_with_main(HELLO);
    fs::write(
        dir.path().join("fixproj.toml"),
        format!(
            "[general]\nname = \"wasmtest\"\nversion = \"0.1.0\"\n\n[build]\nfiles = [\"main.fix\"]\n{}",
            build_fields
        ),
    )
    .expect("Failed to write fixproj.toml");
    dir
}

/// Runs `fix <args>` in `dir` with `main.fix` as the source, for the WebAssembly target, feeding
/// `stdin` to the program. `args` begins with the subcommand.
fn fix_for_wasm(dir: &Path, args: &[&str], stdin: &str) -> Output {
    let mut child = fix_command()
        .arg(args[0])
        .args(["--target", WASM32_EMSCRIPTEN_TRIPLE, "-f", "main.fix"])
        .args(&args[1..])
        .current_dir(dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("Failed to run fix");
    child
        .stdin
        .take()
        .unwrap()
        .write_all(stdin.as_bytes())
        .unwrap();
    child.wait_with_output().expect("Failed to wait for fix")
}

/// Fails the test with what `fix` printed unless it exited with status 0.
fn assert_success(output: &Output, what: &str) {
    assert!(
        output.status.success(),
        "{} failed with {}.\nstdout:\n{}\nstderr:\n{}",
        what,
        output.status,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

/// Fails the test unless `fix run <options> -O <level>`, run in `dir` for the WebAssembly target,
/// succeeds and prints `expected` at each of `levels`.
fn assert_run_prints_at_levels(dir: &Path, options: &[&str], levels: &[&str], expected: &str) {
    for level in levels {
        let args = [&["run"], options, &["-O", level]].concat();
        let command = format!("fix {}", args.join(" "));
        let output = fix_for_wasm(dir, &args, "");
        assert_success(&output, &command);
        assert_eq!(
            String::from_utf8_lossy(&output.stdout),
            expected,
            "{}",
            command
        );
    }
}

/// The standard output of the JavaScript at `js`, run by Node in `dir`.
fn node_stdout(dir: &Path, js: &str) -> String {
    let output = Command::new("node")
        .arg(js)
        .current_dir(dir)
        .output()
        .expect("Failed to run node");
    assert_success(&output, &format!("node {}", js));
    String::from_utf8_lossy(&output.stdout).to_string()
}

const HELLO: &str = r#"module Main;

main : IO ();
main = println("Hello, wasm!");
"#;

/// `fix build` writes `a.out.js` and `a.out.wasm` by default, and Node runs the program from them.
#[test]
fn test_build_writes_javascript_and_wasm_that_node_runs() {
    let dir = project_with_main(HELLO);
    assert_success(&fix_for_wasm(dir.path(), &["build"], ""), "fix build");
    assert!(dir.path().join("a.out.wasm").is_file());
    assert_eq!(node_stdout(dir.path(), "a.out.js"), "Hello, wasm!\n");
}

/// `-o` names the file of the kind `--wasm-output` chooses as it is given, and the other files are
/// named after it without its extension.
#[test]
fn test_wasm_output_kinds_name_their_files_after_the_output_path() {
    let dir = project_with_main(HELLO);
    assert_success(
        &fix_for_wasm(
            dir.path(),
            &["build", "--wasm-output", "html", "-o", "app.html"],
            "",
        ),
        "fix build --wasm-output html",
    );
    for file in ["app.html", "app.js", "app.wasm"] {
        assert!(dir.path().join(file).is_file(), "{} is written", file);
    }
    assert_eq!(node_stdout(dir.path(), "app.js"), "Hello, wasm!\n");

    assert_success(
        &fix_for_wasm(
            dir.path(),
            &["build", "--wasm-output", "node", "-o", "tool"],
            "",
        ),
        "fix build --wasm-output node",
    );
    assert!(dir.path().join("tool.wasm").is_file());
    assert_eq!(node_stdout(dir.path(), "tool"), "Hello, wasm!\n");
}

/// `fix run` gives the program its arguments, standard input and the files of the machine, and
/// exits with the status the program exits with. The environment reaches the program as well, which
/// `test_fix_test_runs_the_tests_in_node` relies on: `fix test` names the test to run in it.
#[test]
fn test_run_gives_the_program_what_a_native_program_has() {
    let dir = project_with_main(
        r#"module Main;

main : IO ();
main = (
    let args = *IO::get_args;
    println("args: " + args.get_sub(1, args.@size).to_string);;
    let line = *read_line(stdin).try(|e| eprintln(e) ;; pure(""));
    println("stdin: " + line.strip_last_newlines);;
    let text = *read_file_string("input.txt").try(|e| eprintln(e) ;; pure(""));
    println("file: " + text);;
    exit(3)
);
"#,
    );
    fs::write(dir.path().join("input.txt"), "on disk").unwrap();
    let output = fix_for_wasm(dir.path(), &["run", "--", "a", "b"], "typed\n");
    assert_eq!(
        String::from_utf8_lossy(&output.stdout),
        "args: [a, b]\nstdin: typed\nfile: on disk\n",
        "stderr:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(output.status.code(), Some(3));
}

/// `fix run -o` keeps every file of the program under the path it names, and they still run where
/// they are kept.
#[test]
fn test_run_keeps_every_file_of_the_program() {
    let dir = project_with_main(HELLO);
    assert_success(
        &fix_for_wasm(dir.path(), &["run", "-o", "kept.js"], ""),
        "fix run -o kept.js",
    );
    assert!(dir.path().join("kept.wasm").is_file());
    assert_eq!(node_stdout(dir.path(), "kept.js"), "Hello, wasm!\n");
}

/// `fix test` runs a passing test as passed and a failing one as failed.
#[test]
fn test_fix_test_runs_the_tests_in_node() {
    for (assertion, passes) in [
        ("assert_eq(|_|\"\", 42, 6 * 7)", true),
        ("assert_eq(|_|\"\", 1, 2)", false),
    ] {
        let dir = project_with_build_fields(&format!(
            "target = \"{}\"\n\n[build.test]\nfiles = [\"test.fix\"]\n",
            WASM32_EMSCRIPTEN_TRIPLE
        ));
        fs::write(
            dir.path().join("test.fix"),
            format!("module Test;\n\ntest : IO ();\ntest = {};\n", assertion),
        )
        .unwrap();
        let output = fix_command()
            .arg("test")
            .current_dir(dir.path())
            .output()
            .expect("Failed to run fix test");
        assert_eq!(
            output.status.success(),
            passes,
            "`{}`\nstdout:\n{}\nstderr:\n{}",
            assertion,
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }
}

/// The C types of `Std::FFI` are those of the target: `CLong` and `CSizeT` are 32 bits wide.
#[test]
fn test_c_types_follow_the_target() {
    let dir = project_with_main(
        r#"module Main;

main : IO ();
main = (
    let long : CLong = 2_I32;
    let size : CSizeT = 3_U32;
    println((long.i64 + size.i64).to_string)
);
"#,
    );
    let output = fix_for_wasm(dir.path(), &["run"], "");
    assert_success(&output, "fix run");
    assert_eq!(String::from_utf8_lossy(&output.stdout), "5\n");
}

/// An array of more bytes than one allocation may ask for on WebAssembly is stopped by the capacity
/// check, which names its capacity. Its 2.4 GB are within what 32-bit addresses reach, so it is the
/// limit of the target that stops it.
#[test]
fn test_a_capacity_beyond_the_largest_allocation_stops_the_program() {
    let dir = project_with_main(
        r#"module Main;

main : IO ();
main = (
    let n = *pure(300000000);
    let array = Array::fill(n, 0_I64);
    println(array.@(n - 1).to_string)
);
"#,
    );
    let output = fix_for_wasm(dir.path(), &["run"], "");
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("300000000"),
        "the report names the capacity that does not fit:\n{}",
        stderr
    );
}

/// An allocation the memory cannot supply stops the program before it uses what it asked for. Each
/// of the two arrays takes 1.2 GB, which fits in the 2 GiB a program for WebAssembly may grow its
/// memory to, and the two together do not.
#[test]
fn test_an_allocation_the_memory_cannot_supply_stops_the_program() {
    let dir = project_with_main(
        r#"module Main;

main : IO ();
main = (
    let n = *pure(150000000);
    let first = Array::empty(n).push_back(1_I64);
    let second = Array::empty(n).push_back(2_I64);
    println("allocated: " + (first.@(0) + second.@(0)).to_string)
);
"#,
    );
    let output = fix_for_wasm(dir.path(), &["run"], "");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        !output.status.success() && !stdout.contains("allocated"),
        "the program stops before it uses the array:\n{}{}",
        stdout,
        String::from_utf8_lossy(&output.stderr)
    );
}

/// A library Emscripten provides, named in the project file, is linked into the program.
#[test]
fn test_a_library_emscripten_provides_is_linked() {
    let dir = project_with_build_fields(&format!(
        "target = \"{}\"\ndynamic_links = [\"m\"]\n",
        WASM32_EMSCRIPTEN_TRIPLE
    ));
    let output = fix_command()
        .arg("run")
        .current_dir(dir.path())
        .output()
        .expect("Failed to run fix run");
    assert_success(&output, "fix run linking libm");
    assert_eq!(String::from_utf8_lossy(&output.stdout), "Hello, wasm!\n");
}

/// A project and a library it depends on, each with C code, build for this machine and for
/// WebAssembly from the same project files: each build compiles the C code with the compiler of its
/// target, as the section of the target asks.
#[test]
fn test_c_code_is_built_for_the_target_of_the_build() {
    let dir = TempDir::new().unwrap();
    // The settings of a project whose `lib.c` is compiled into an object file for this machine, and
    // into a static library for WebAssembly.
    let c_code_settings = |library: &str| {
        format!(
            r#"
[build.native]
preliminary_commands = [["gcc", "-c", "lib.c", "-o", "lib.native.o"]]
objects = ["lib.native.o"]

[build.wasm]
preliminary_commands = [["emcc", "-c", "lib.c", "-o", "lib.wasm.o"]]

[build.wasm32-unknown-emscripten]
preliminary_commands = [["emar", "rcs", "lib{library}.a", "lib.wasm.o"]]
library_paths = ["."]
static_links = ["{library}"]
"#
        )
    };
    let c_code = |function: &str| {
        format!(
            "#ifdef __EMSCRIPTEN__\n#define COMPILER \"emcc\"\n#else\n#define COMPILER \"gcc\"\n\
             #endif\nconst char *{function}(void) {{ return COMPILER; }}\n"
        )
    };
    let general = |name: &str| format!("[general]\nname = \"{name}\"\nversion = \"0.1.0\"\n\n");
    for (path, content) in [
        (
            "dep/fixproj.toml",
            general("dep") + "[build]\nfiles = [\"dep.fix\"]\n" + &c_code_settings("dep"),
        ),
        (
            "dep/dep.fix",
            r#"module Dep;

dep_compiler : IO String;
dep_compiler = FFI_CALL_IO[Ptr dep_compiler()].bind(unsafe_from_c_str_ptr_io);
"#
            .to_string(),
        ),
        ("dep/lib.c", c_code("dep_compiler")),
        (
            "app/fixproj.toml",
            general("app")
                + "[build]\nfiles = [\"main.fix\"]\n"
                + &c_code_settings("app")
                + "\n[[dependencies]]\nname = \"dep\"\npath = \"../dep\"\n",
        ),
        (
            "app/main.fix",
            r#"module Main;

import Dep;

main : IO ();
main = (
    let app = *FFI_CALL_IO[Ptr app_compiler()].bind(unsafe_from_c_str_ptr_io);
    println(app + ", " + *dep_compiler)
);
"#
            .to_string(),
        ),
        ("app/lib.c", c_code("app_compiler")),
    ] {
        let path = dir.path().join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, content).unwrap();
    }

    for (options, expected) in [
        (vec![], "gcc, gcc\n"),
        (vec!["--target", WASM32_EMSCRIPTEN_TRIPLE], "emcc, emcc\n"),
    ] {
        let args = [vec!["run"], options].concat();
        let output = run_fix(&dir.path().join("app"), &args);
        assert_success(&output, &format!("fix {}", args.join(" ")));
        assert_eq!(String::from_utf8_lossy(&output.stdout), expected);
    }
}

/// The `target` of the project file picks the sections read from it and from the project file of a
/// dependency: `fix test` for WebAssembly reads `[build]`, `[build.wasm]`, the section named after
/// the triple and `[build.test]`, in this order, and of the dependency all but the last.
#[test]
fn test_the_target_of_the_project_file_picks_the_sections() {
    let dir = TempDir::new().unwrap();
    // A command that adds `line` to the `log.txt` of its project.
    let log = |line: &str| {
        format!("preliminary_commands = [[\"sh\", \"-c\", \"echo {line} >> log.txt\"]]\n")
    };
    let project_file = |name: &str, build_fields: &str| {
        format!(
            "[general]\nname = \"{name}\"\nversion = \"0.1.0\"\n\n[build]\n{build_fields}{}\n\
             [build.native]\n{}\n[build.wasm]\n{}\n[build.{WASM32_EMSCRIPTEN_TRIPLE}]\n{}\n\
             [build.test]\nfiles = [\"test.fix\"]\n{}",
            log("build"),
            log("native"),
            log("wasm"),
            log("triple"),
            log("test"),
        )
    };
    let (dep, app) = (dir.path().join("dep"), dir.path().join("app"));
    fs::create_dir(&dep).unwrap();
    fs::create_dir(&app).unwrap();
    fs::write(
        dep.join("fixproj.toml"),
        project_file("dep", "files = [\"dep.fix\"]\n"),
    )
    .unwrap();
    fs::write(
        dep.join("dep.fix"),
        "module Dep;\n\nvalue : I64;\nvalue = 1;\n",
    )
    .unwrap();
    fs::write(
        app.join("fixproj.toml"),
        project_file(
            "app",
            &format!("files = []\ntarget = \"{WASM32_EMSCRIPTEN_TRIPLE}\"\n"),
        ) + "\n[[dependencies]]\nname = \"dep\"\npath = \"../dep\"\n",
    )
    .unwrap();
    fs::write(
        app.join("test.fix"),
        "module Test;\n\ntest : IO ();\ntest = println(\"testing\");\n",
    )
    .unwrap();

    assert_success(&run_fix(&app, &["test"]), "fix test");
    for (project, expected) in [
        (&app, vec!["build", "wasm", "triple", "test"]),
        (&dep, vec!["build", "wasm", "triple"]),
    ] {
        // A command runs twice in a row (fixlang issue #667), so its repeated lines count as one.
        let log = fs::read_to_string(project.join("log.txt")).unwrap();
        let mut sections: Vec<&str> = log.lines().collect();
        sections.dedup();
        assert_eq!(sections, expected, "{}", project.display());
    }
}

/// A build for WebAssembly that links an object file or a library compiled for this machine fails,
/// and the error tells how to compile it.
#[test]
fn test_linking_code_compiled_for_this_machine_tells_how_to_compile_it() {
    for link_fields in [
        "objects = [\"lib.o\"]\n",
        "library_paths = [\".\"]\nstatic_links = [\"one\"]\n",
    ] {
        let dir = project_with_build_fields(&format!(
            "preliminary_commands = [\n\
             [\"gcc\", \"-c\", \"lib.c\", \"-o\", \"lib.o\"],\n\
             [\"ar\", \"rcs\", \"libone.a\", \"lib.o\"],\n]\n{link_fields}"
        ));
        fs::write(dir.path().join("lib.c"), "int one(void) { return 1; }\n").unwrap();
        fs::write(
            dir.path().join("main.fix"),
            "module Main;\n\nmain : IO ();\nmain = println(FFI_CALL[CInt one()].to_string);\n",
        )
        .unwrap();
        assert_failed_with(
            &run_fix(dir.path(), &["build", "--target", WASM32_EMSCRIPTEN_TRIPLE]),
            "have to be compiled with `emcc`",
            &format!("`fix build` should fail to link the code of:\n{link_fields}"),
        );
    }
}

/// A setting a WebAssembly program cannot carry out is an error, and one for examining the program
/// is dropped with a warning.
#[test]
fn test_settings_the_target_lacks() {
    let dir = project_with_main(HELLO);
    let output = fix_for_wasm(dir.path(), &["build", "--threaded"], "");
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("`threaded`"));

    let output = fix_for_wasm(dir.path(), &["run", "--backtrace"], "");
    assert_success(&output, "fix run --backtrace");
    assert!(String::from_utf8_lossy(&output.stderr).contains("`backtrace`"));
}

/// The JavaScript `fix build` writes by default runs the program with a file system kept in memory,
/// which holds none of the files of the machine.
#[test]
fn test_the_default_output_keeps_the_files_of_the_machine_away() {
    let dir = project_with_main(
        r#"module Main;

main : IO ();
main = (
    let text = *read_file_string("input.txt").try(|_| pure("<none>"));
    println("file: " + text)
);
"#,
    );
    fs::write(dir.path().join("input.txt"), "on disk").unwrap();
    assert_success(&fix_for_wasm(dir.path(), &["build"], ""), "fix build");
    assert_eq!(node_stdout(dir.path(), "a.out.js"), "file: <none>\n");
}

/// A program built as the default kind and run by Node gets the environment variables of the Node
/// process, and no others: `LOGNAME` is one Emscripten gives a program by itself.
#[test]
fn test_the_default_output_hands_the_program_the_environment_of_node() {
    let dir = project_with_main(
        r#"module Main;

main : IO ();
main = (
    print_variable("FIX_WASM_TEST_VAR");;
    print_variable("LOGNAME")
);

print_variable : String -> IO ();
print_variable = |name| (
    let value = *name.borrow_c_str_io(|name| FFI_CALL_IO[Ptr getenv(Ptr), name]);
    if value == nullptr { println("unset") };
    println(String::unsafe_from_c_str_ptr(value))
);
"#,
    );
    assert_success(&fix_for_wasm(dir.path(), &["build"], ""), "fix build");
    let output = Command::new("node")
        .arg("a.out.js")
        .env("FIX_WASM_TEST_VAR", "from node")
        .env_remove("LOGNAME")
        .current_dir(dir.path())
        .output()
        .expect("Failed to run node");
    assert_success(&output, "node a.out.js");
    assert_eq!(
        String::from_utf8_lossy(&output.stdout),
        "from node\nunset\n"
    );
}

/// An output path with the name of a file written beside it is an error, whichever command writes
/// the file.
#[test]
fn test_an_output_path_naming_a_file_written_beside_it_is_an_error() {
    let dir = project_with_main(HELLO);
    for args in [
        &["build", "-o", "app.wasm"][..],
        &["build", "--wasm-output", "html", "-o", "app.js"],
        &["run", "-o", "app.wasm"],
    ] {
        let output = fix_for_wasm(dir.path(), args, "");
        let stderr = String::from_utf8_lossy(&output.stderr);
        let name = args.last().unwrap();
        assert!(
            !output.status.success() && stderr.contains(&format!("The output file `{}`", name)),
            "`fix {}` reports the name:\n{}",
            args.join(" "),
            stderr
        );
        assert!(!dir.path().join(name).exists());
    }
}

/// A build with `-g` keeps the debug information in the `.wasm` file.
#[test]
fn test_debug_information_reaches_the_wasm_file() {
    let dir = project_with_main(HELLO);
    assert_success(
        &fix_for_wasm(dir.path(), &["build", "-g"], ""),
        "fix build -g",
    );
    let wasm = fs::read(dir.path().join("a.out.wasm")).unwrap();
    let section = b".debug_info";
    assert!(
        wasm.windows(section.len()).any(|bytes| bytes == section),
        "the `.wasm` file has a `.debug_info` section"
    );
}

/// `fix run` hands on the bytes the program writes to standard output as they are, whether they end
/// in a newline and whether they are text. The program opens no file, so nothing in it asks emcc
/// for a file system.
#[test]
fn test_run_hands_on_the_bytes_of_the_standard_output() {
    let dir = project_with_main(
        r#"module Main;

main : IO ();
main = write_bytes(stdout, [65_U8, 255_U8, 0_U8, 66_U8, 128_U8, 10_U8, 67_U8]).try(eprintln);
"#,
    );
    let output = fix_for_wasm(dir.path(), &["run"], "");
    assert_success(&output, "fix run");
    assert_eq!(output.stdout, [65, 255, 0, 66, 128, 10, 67]);
}

/// A recursion that is not a tail call goes as deep as an ordinary program needs: this one takes
/// more than the 64 KiB of stack Emscripten gives a program by default.
///
/// Node limits the depth of the calls as well, by a stack of its own. The result is wide, so that
/// the recursion takes the 64 KiB at a depth Node allows at every optimization level.
#[test]
fn test_a_recursion_has_the_stack_of_a_native_program() {
    let dir = project_with_main(
        r#"module Main;

main : IO ();
main = (
    let (sum, count, _, _, _, _, _, _) = *pure(sum_and_count(2000));
    println(sum.to_string + " " + count.to_string)
);

sum_and_count : I64 -> (I64, I64, I64, I64, I64, I64, I64, I64);
sum_and_count = |n| (
    if n == 0 { (0, 0, 0, 0, 0, 0, 0, 0) };
    let (sum, count, a, b, c, d, e, f) = sum_and_count(n - 1);
    (sum + n, count + 1, f, a + n, b, c + n, d, e + n)
);
"#,
    );
    let output = fix_for_wasm(dir.path(), &["run"], "");
    assert_success(&output, "fix run");
    assert_eq!(String::from_utf8_lossy(&output.stdout), "2001000 2000\n");
}

/// A tail recursion a million calls deep finishes at every optimization level. The recursion goes
/// through three functions calling one another, through a function read out of a struct with a
/// result returned as a value and with one written through a pointer, and through the `bind` of
/// `IO`. The step it recurses by comes from the command line, so no pass can work out the recursion
/// while it compiles.
#[test]
fn test_a_tail_recursion_runs_in_constant_stack_at_every_level() {
    let dir = project_with_main(
        r#"module Main;

is_multiple_of_three : I64 -> I64 -> Bool;
is_multiple_of_three = |k, n| if n <= 0 { true } else { leaves_two(k, n - k) };

leaves_one : I64 -> I64 -> Bool;
leaves_one = |k, n| if n <= 0 { false } else { is_multiple_of_three(k, n - k) };

leaves_two : I64 -> I64 -> Bool;
leaves_two = |k, n| if n <= 0 { false } else { leaves_one(k, n - k) };

type Counter a = box struct { f : Counter a -> Counter a -> I64 -> a };

count : Counter a -> Counter a -> I64 -> a;
count = |a, b, n| (a.@f)(a, b, n);

count_down_by : I64 -> (I64 -> a) -> Counter a;
count_down_by = |k, finish| Counter { f : |me, other, n|
    if n <= 0 { finish(n) } else { count(other, me, n - k) }
};

count_in_io : I64 -> I64 -> I64 -> IO I64;
count_in_io = |k, n, acc| (
    if n <= 0 { pure(acc) };
    let _ = *pure(0);
    count_in_io(k, n - k, acc + 1)
);

main : IO ();
main = (
    let k = (*IO::get_args).@size;
    let n = 1000000 * k;
    println(is_multiple_of_three(k, n - k).to_string);;
    let narrow = count_down_by(k, |n| n + 7);
    println(count(narrow, narrow, n).to_string);;
    let wide = count_down_by(k, |n| (n, 1.5, "wide"));
    let (a, b, c) = count(wide, wide, n);
    println(a.to_string + " " + b.to_string + " " + c);;
    println((*count_in_io(k, n, 0)).to_string)
);
"#,
    );
    assert_run_prints_at_levels(
        dir.path(),
        &[],
        &["none", "basic", "max", "experimental"],
        "true\n7\n0 1.5 wide\n1000000\n",
    );
}

/// A tail recursion runs in constant stack in a build with debug information too. The program
/// recurses through the `bind` of `IO`, whose continuation takes a value of no size.
#[test]
fn test_a_tail_recursion_runs_in_constant_stack_with_debug_information() {
    let dir = project_with_main(
        r#"module Main;

count_in_io : I64 -> I64 -> I64 -> IO I64;
count_in_io = |k, n, acc| (
    if n <= 0 { pure(acc) };
    let _ = *pure(0);
    count_in_io(k, n - k, acc + 1)
);

main : IO ();
main = (
    let k = (*IO::get_args).@size;
    println((*count_in_io(k, 1000000 * k, 0)).to_string)
);
"#,
    );
    assert_run_prints_at_levels(
        dir.path(),
        &["-g"],
        &["none", "basic", "max", "experimental"],
        "1000000\n",
    );
}

/// A tail call runs in constant stack when the function it calls takes more arguments than the one
/// that makes it, however many they are.
#[test]
fn test_a_tail_call_passing_more_arguments_runs_in_constant_stack() {
    let dir = project_with_main(
        r#"module Main;

few : I64 -> I64 -> I64 -> I64;
few = |k, n, a| (
    if n <= 0 { a };
    many(k, n - k, a, n, n + 1, n + 2, n + 3, n + 4, n + 5, n + 6, n + 7, n + 8)
);

many : I64 -> I64 -> I64 -> I64 -> I64 -> I64 -> I64 -> I64 -> I64 -> I64 -> I64 -> I64 -> I64;
many = |k, n, a, b, c, d, e, f, g, h, i, j| (
    let sum = (a + b + 2 * c + 3 * d + 4 * e + 5 * f + 6 * g + 7 * h + 8 * i + 9 * j) % 1000003;
    if n <= 0 { sum };
    few(k, n - k, sum)
);

main : IO ();
main = (
    let k = (*IO::get_args).@size;
    println(few(k, 1000000 * k, 0).to_string)
);
"#,
    );
    // What `few` and `many` compute, in a loop.
    let mut sum = 0i64;
    let mut n = 1000000i64;
    while n > 0 {
        let weighted: i64 = (1..=8).map(|i| (i + 1) * (n + i)).sum();
        sum = (sum + n + weighted) % 1000003;
        n -= 2;
    }
    assert_run_prints_at_levels(dir.path(), &[], &["none", "max"], &format!("{}\n", sum));
}

/// Two functions calling each other in tail position run in constant stack when each takes a wide
/// value in place, through the buffer its result is written to (`Generator::in_out_param_index`).
#[test]
fn test_mutual_tail_calls_with_a_wide_argument_run_in_constant_stack() {
    let dir = project_with_main(
        r#"module Main;

type Wide = unbox struct { a : I64, b : I64, c : I64, d : I64, e : I64, f : I64, g : I64, h : I64 };

rotate : I64 -> Wide -> Wide;
rotate = |addend, w| Wide {
    a : w.@b, b : w.@c, c : w.@d, d : w.@e, e : w.@f, f : w.@g, g : w.@h, h : w.@a + addend
};

even : I64 -> I64 -> Wide -> Wide;
even = |k, n, w| if n <= 0 { w } else { odd(k, n - k, rotate(1, w)) };

odd : I64 -> I64 -> Wide -> Wide;
odd = |k, n, w| if n <= 0 { w } else { even(k, n - k, rotate(2, w)) };

main : IO ();
main = (
    let k = (*IO::get_args).@size;
    let w = even(k, 1000000 * k, Wide { a : 0, b : 1, c : 2, d : 3, e : 4, f : 5, g : 6, h : 7 });
    println([w.@a, w.@b, w.@c, w.@d, w.@e, w.@f, w.@g, w.@h].to_string)
);
"#,
    );
    // A million steps rotate the eight fields 125000 times around, adding 1 to every other one
    // and 2 to the rest each time.
    assert_run_prints_at_levels(
        dir.path(),
        &[],
        &["none", "max"],
        "[125000, 250001, 125002, 250003, 125004, 250005, 125006, 250007]\n",
    );
}

/// `fix run` runs the program in a directory whose `package.json` has Node read JavaScript files as
/// ES modules.
#[test]
fn test_run_inside_a_package_of_es_modules() {
    let dir = project_with_main(HELLO);
    fs::write(dir.path().join("package.json"), "{\"type\": \"module\"}\n").unwrap();
    for args in [&["run"][..], &["run", "-o", "hello"]] {
        let output = fix_for_wasm(dir.path(), args, "");
        assert_success(&output, &format!("fix {}", args.join(" ")));
        assert_eq!(String::from_utf8_lossy(&output.stdout), "Hello, wasm!\n");
    }
}

/// A build for the host ignores the `wasm_output` of the project file, which a build given
/// `--target` follows, and rejects `--wasm-output`.
#[test]
fn test_a_build_for_the_host_ignores_the_output_kind_of_the_project_file() {
    let dir = project_with_build_fields("wasm_output = \"html\"\n");
    let build = |args: &[&str]| {
        fix_command()
            .arg("build")
            .args(args)
            .current_dir(dir.path())
            .output()
            .expect("Failed to run fix build")
    };

    assert_success(&build(&["-o", "native"]), "fix build");
    let output = Command::new(dir.path().join("native"))
        .output()
        .expect("Failed to run the native program");
    assert_eq!(String::from_utf8_lossy(&output.stdout), "Hello, wasm!\n");

    assert_success(
        &build(&["--target", WASM32_EMSCRIPTEN_TRIPLE, "-o", "app.html"]),
        "fix build --target",
    );
    assert!(dir.path().join("app.js").exists());

    let output = build(&["--wasm-output", "js"]);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        !output.status.success() && stderr.contains("`--wasm-output` is given to a build"),
        "the build rejects the option:\n{}",
        stderr
    );
}

/// A target or a kind of WebAssembly output the project file names that the compiler does not know
/// is an error naming it.
#[test]
fn test_an_unknown_target_or_output_kind_in_the_project_file_is_an_error() {
    for (build_fields, unknown) in [
        (
            "target = \"wasm64-unknown-emscripten\"\n",
            "wasm64-unknown-emscripten",
        ),
        (
            "target = \"wasm32-unknown-emscripten\"\nwasm_output = \"wasi\"\n",
            "wasi",
        ),
    ] {
        let dir = project_with_build_fields(build_fields);
        let output = fix_command()
            .arg("build")
            .current_dir(dir.path())
            .output()
            .expect("Failed to run fix build");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            !output.status.success() && stderr.contains(&format!("`{}`", unknown)),
            "the build fails naming `{}`:\n{}",
            unknown,
            stderr
        );
    }
}

/// A build for WebAssembly stops with an error naming the release of the `emcc` on the `PATH` when
/// that release is older than the one the compiler is tested with.
#[test]
fn test_an_emcc_older_than_the_tested_release_is_an_error() {
    use std::os::unix::fs::PermissionsExt;

    let dir = project_with_main(HELLO);
    let bin = TempDir::new().unwrap();
    let emcc = bin.path().join("emcc");
    fs::write(
        &emcc,
        "#!/bin/sh\necho 'emcc (Emscripten gcc/clang-like replacement + linker emulating GNU ld) 3.1.0 (0000000)'\n",
    )
    .unwrap();
    fs::set_permissions(&emcc, Permissions::from_mode(0o755)).unwrap();
    let path = format!("{}:{}", bin.path().display(), env::var("PATH").unwrap());
    let output = fix_command()
        .args([
            "build",
            "--target",
            WASM32_EMSCRIPTEN_TRIPLE,
            "-f",
            "main.fix",
        ])
        .env("PATH", path)
        .current_dir(dir.path())
        .output()
        .expect("Failed to run fix build");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        !output.status.success() && stderr.contains("3.1.0"),
        "the build fails naming the release found:\n{}",
        stderr
    );
}

/// The REPL checks the settings of the project it loads against the target, as a build does: a
/// project for WebAssembly that asks for threads fails to load.
#[test]
fn test_the_repl_rejects_a_setting_the_target_cannot_carry_out() {
    let dir = project_with_build_fields(&format!(
        "target = \"{}\"\nthreaded = true\n",
        WASM32_EMSCRIPTEN_TRIPLE
    ));
    let output = fix_command()
        .arg("repl")
        .current_dir(dir.path())
        .env("HOME", dir.path())
        .env("XDG_CACHE_HOME", dir.path().join(".cache"))
        .stdin(Stdio::null())
        .output()
        .expect("Failed to run fix repl");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("fails to load"),
        "the REPL reports that the project fails to load:\n{}",
        stderr
    );
}
