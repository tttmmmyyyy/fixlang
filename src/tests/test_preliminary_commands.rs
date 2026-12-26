//! Which subcommands run the `preliminary_commands` of a project and of its dependencies. `fix
//! build`, `fix run` and `fix test` run them without asking; `fix check`, `fix deps add`, `fix deps
//! install`, `fix deps update`, `fix docs`, `fix edit explicit-import` and the language server run
//! none.

use crate::target_triple::WASM32_EMSCRIPTEN_TRIPLE;
use crate::tests::test_lsp::lsp_client::LspClient;
use crate::tests::test_util::{
    assert_failed, assert_failed_with, assert_succeeded, create_git_repo, run_fix,
};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;
use tempfile::TempDir;

/// The argv of a preliminary command that creates `marker`, written as a TOML array literal.
fn touch_command(marker: &Path) -> String {
    format!("[\"touch\", \"{}\"]", marker.display())
}

/// Writes into `dir` a project named `name` whose `build` section lists `build_commands` and whose
/// `build.test` section lists `test_commands`, each a TOML array literal of argvs. `extra` is
/// appended to the project file.
fn write_project(dir: &Path, name: &str, build_commands: &str, test_commands: &str, extra: &str) {
    fs::write(
        dir.join("fixproj.toml"),
        format!(
            "[general]\nname = \"{name}\"\nversion = \"0.1.0\"\nfix_version = \"*\"\n\n\
             [build]\nfiles = [\"main.fix\"]\npreliminary_commands = {build_commands}\n\n\
             [build.test]\nfiles = [\"test.fix\"]\npreliminary_commands = {test_commands}\n{extra}",
        ),
    )
    .unwrap();
    fs::write(
        dir.join("main.fix"),
        "module Main;\n\nmain : IO ();\nmain = println(\"ok\");\n",
    )
    .unwrap();
    fs::write(
        dir.join("test.fix"),
        "module Test;\n\ntest : IO ();\ntest = println(\"testing\");\n",
    )
    .unwrap();
}

/// Writes into `root/dep-repo` a git repository holding a project `dep`, whose module `Dep` defines
/// `greet`, and whose project file lists a preliminary command creating `marker`. Returns the
/// repository's path.
fn create_dependency_repo(root: &Path, marker: &Path) -> PathBuf {
    let repo = root.join("dep-repo");
    fs::create_dir(&repo).unwrap();
    create_git_repo(
        &repo,
        &[
            (
                "fixproj.toml",
                &format!(
                    "[general]\nname = \"dep\"\nversion = \"0.1.0\"\nfix_version = \"*\"\n\n\
                     [build]\nfiles = [\"lib.fix\"]\npreliminary_commands = [{}]\n",
                    touch_command(marker)
                ),
            ),
            (
                "lib.fix",
                "module Dep;\n\ngreet : IO ();\ngreet = println(\"hi\");\n",
            ),
        ],
    );
    repo
}

/// Writes into `root` a git repository whose project lists a preliminary command creating a marker
/// file, and into `root/proj` a project that depends on it and lists no command. Returns the
/// project directory and the marker's path.
fn project_with_git_dependency(root: &Path) -> (PathBuf, PathBuf) {
    let marker = root.join("dep-ran");
    let repo = create_dependency_repo(root, &marker);
    let proj = root.join("proj");
    fs::create_dir(&proj).unwrap();
    write_project(
        &proj,
        "root",
        "[]",
        "[]",
        &format!(
            "\n[[dependencies]]\nname = \"dep\"\ngit = {{ url = \"file://{}\" }}\n",
            repo.display()
        ),
    );
    (proj, marker)
}

/// Verifies that `fix build` runs the commands of the `build` section and none of the `build.test`
/// section.
#[test]
fn build_runs_the_build_section_commands() {
    let dir = TempDir::new().unwrap();
    let build_marker = dir.path().join("build-ran");
    let test_marker = dir.path().join("test-ran");
    write_project(
        dir.path(),
        "proj",
        &format!("[{}]", touch_command(&build_marker)),
        &format!("[{}]", touch_command(&test_marker)),
        "",
    );
    assert_succeeded(
        &run_fix(dir.path(), &["build"]),
        "`fix build` should succeed.",
    );
    assert!(build_marker.exists(), "`fix build` did not run the command");
    assert!(
        !test_marker.exists(),
        "`fix build` ran a command of the `build.test` section"
    );
}

/// Verifies that `fix test` runs the commands of both the `build` and the `build.test` sections.
#[test]
fn test_runs_the_commands_of_both_sections() {
    let dir = TempDir::new().unwrap();
    let build_marker = dir.path().join("build-ran");
    let test_marker = dir.path().join("test-ran");
    write_project(
        dir.path(),
        "proj",
        &format!("[{}]", touch_command(&build_marker)),
        &format!("[{}]", touch_command(&test_marker)),
        "",
    );
    assert_succeeded(
        &run_fix(dir.path(), &["test"]),
        "`fix test` should succeed.",
    );
    assert!(build_marker.exists());
    assert!(test_marker.exists());
}

/// Verifies that `fix build` runs the commands a git dependency lists, without asking for approval.
#[test]
fn build_runs_the_commands_of_a_git_dependency() {
    let dir = TempDir::new().unwrap();
    let (proj, marker) = project_with_git_dependency(dir.path());
    assert_succeeded(&run_fix(&proj, &["build"]), "`fix build` should succeed.");
    assert!(
        marker.exists(),
        "`fix build` did not run the dependency's command"
    );
}

/// Verifies that `--allow-preliminary-commands` is still accepted, prints a warning, and leaves the
/// commands to run.
#[test]
fn allow_preliminary_commands_is_accepted_with_a_warning() {
    let dir = TempDir::new().unwrap();
    let marker = dir.path().join("ran");
    write_project(
        dir.path(),
        "proj",
        &format!("[{}]", touch_command(&marker)),
        "[]",
        "",
    );
    let output = run_fix(dir.path(), &["build", "--allow-preliminary-commands"]);
    assert_succeeded(
        &output,
        "`fix build --allow-preliminary-commands` should succeed.",
    );
    assert!(marker.exists());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("`--allow-preliminary-commands` has no effect"),
        "stderr: {}",
        stderr
    );
}

/// Verifies that `fix check` runs no command of either section.
#[test]
fn check_runs_no_command() {
    let dir = TempDir::new().unwrap();
    let marker = dir.path().join("ran");
    write_project(
        dir.path(),
        "proj",
        &format!("[{}]", touch_command(&marker)),
        &format!("[{}]", touch_command(&marker)),
        "",
    );
    assert_succeeded(
        &run_fix(dir.path(), &["check"]),
        "`fix check` should succeed.",
    );
    assert!(!marker.exists(), "`fix check` ran a preliminary command");
}

/// Verifies that `fix deps update`, `fix deps install`, `fix check` and `fix docs` run no command
/// of a git dependency.
#[test]
fn subcommands_that_build_nothing_run_no_command_of_a_git_dependency() {
    let dir = TempDir::new().unwrap();
    let (proj, marker) = project_with_git_dependency(dir.path());
    assert_succeeded(
        &run_fix(&proj, &["deps", "update"]),
        "`fix deps update` should succeed.",
    );
    // `fix clean` leaves the lock file, so that `fix deps install` clones the dependency afresh.
    assert_succeeded(&run_fix(&proj, &["clean"]), "`fix clean` should succeed.");
    assert_succeeded(
        &run_fix(&proj, &["deps", "install"]),
        "`fix deps install` should succeed.",
    );
    assert_succeeded(&run_fix(&proj, &["check"]), "`fix check` should succeed.");
    assert_succeeded(
        &run_fix(&proj, &["docs", "-o", "out"]),
        "`fix docs` should succeed.",
    );
    assert!(
        !marker.exists(),
        "a subcommand that builds nothing ran the dependency's command"
    );
}

/// Verifies that `fix edit explicit-import` runs no command of the project or of its git
/// dependency, which it installs to check the program.
#[test]
fn edit_explicit_import_runs_no_command() {
    let dir = TempDir::new().unwrap();
    let marker = dir.path().join("ran");
    let repo = create_dependency_repo(dir.path(), &marker);
    let proj = dir.path().join("proj");
    fs::create_dir(&proj).unwrap();
    let commands = format!("[{}]", touch_command(&marker));
    write_project(
        &proj,
        "root",
        &commands,
        &commands,
        &format!(
            "\n[[dependencies]]\nname = \"dep\"\ngit = {{ url = \"file://{}\" }}\n",
            repo.display()
        ),
    );
    // A program that calls the dependency, so that `fix edit explicit-import` elaborates it.
    fs::write(
        proj.join("main.fix"),
        "module Main;\n\nimport Dep;\n\nmain : IO ();\nmain = Dep::greet;\n",
    )
    .unwrap();

    assert_succeeded(
        &run_fix(&proj, &["edit", "explicit-import"]),
        "`fix edit explicit-import` should succeed.",
    );
    assert!(
        !marker.exists(),
        "`fix edit explicit-import` ran a preliminary command"
    );
}

/// Verifies that a command exiting with a nonzero status fails `fix build`.
#[test]
fn a_failing_command_fails_the_build() {
    let dir = TempDir::new().unwrap();
    write_project(dir.path(), "proj", "[[\"false\"]]", "[]", "");
    assert_failed(
        &run_fix(dir.path(), &["build"]),
        "`fix build` succeeded although a preliminary command failed",
    );
}

/// Verifies that the commands of one section run in the order the project file lists them.
#[test]
fn commands_run_in_the_order_the_project_file_lists_them() {
    let dir = TempDir::new().unwrap();
    let log = dir.path().join("log");
    let append = |word: &str| format!("[\"sh\", \"-c\", \"echo {} >> '{}'\"]", word, log.display());
    write_project(
        dir.path(),
        "proj",
        &format!("[{}, {}]", append("first"), append("second")),
        "[]",
        "",
    );
    assert_succeeded(
        &run_fix(dir.path(), &["build"]),
        "`fix build` should succeed.",
    );
    // Consecutive repeats are merged, since a command runs twice (#949): the order is what this
    // test pins.
    let mut lines: Vec<String> = fs::read_to_string(&log)
        .unwrap()
        .lines()
        .map(String::from)
        .collect();
    lines.dedup();
    assert_eq!(lines, ["first", "second"]);
}

/// Verifies that the language server, elaborating a project with a git dependency, runs no command
/// of that dependency.
#[test]
fn the_language_server_runs_no_command_of_a_git_dependency() {
    let dir = TempDir::new().unwrap();
    let (proj, marker) = project_with_git_dependency(dir.path());
    // A program that calls the dependency, so that a pass reporting nothing is one that read the
    // dependency's project file.
    fs::write(
        proj.join("main.fix"),
        "module Main;\n\nimport Dep;\n\nmain : IO ();\nmain = Dep::greet;\n",
    )
    .unwrap();
    let mut client = LspClient::new(&proj).expect("Failed to start LSP");
    client
        .initialize(&proj, Duration::from_secs(5))
        .expect("Failed to initialize LSP");
    client
        .open_document(Path::new("main.fix"))
        .expect("Failed to open main.fix");
    client.save_and_wait_for_a_pass(Path::new("main.fix"));
    client
        .verify_no_diagnostics()
        .expect("the project is expected to elaborate with its dependency");
    client.shutdown().expect("Failed to shut down LSP");
    assert!(
        !marker.exists(),
        "the language server ran the dependency's command"
    );
}

/// A preliminary command, as a TOML array literal, that writes to `file` a module `module_name`
/// defining `value_name : I64` as 42.
fn generate_module_command(file: &str, module_name: &str, value_name: &str) -> String {
    format!(
        "[\"sh\", \"-c\", \"printf 'module {module_name};\\\\n\\\\n{value_name} : I64;\\\\n{value_name} = 42;\\\\n' > {file}\"]"
    )
}

/// Verifies that the source files the commands write may be listed in both sections, and that
/// `fix run` and `fix test` build a project before any of those files exists.
#[test]
fn listed_sources_a_command_writes_are_built() {
    let dir = TempDir::new().unwrap();
    fs::write(
        dir.path().join("fixproj.toml"),
        format!(
            "[general]\nname = \"proj\"\nversion = \"0.1.0\"\nfix_version = \"*\"\n\n\
             [build]\nfiles = [\"main.fix\", \"gen.fix\"]\npreliminary_commands = [{}]\n\n\
             [build.test]\nfiles = [\"test.fix\", \"gen_test.fix\"]\npreliminary_commands = [{}]\n",
            generate_module_command("gen.fix", "Gen", "answer"),
            generate_module_command("gen_test.fix", "GenTest", "expected"),
        ),
    )
    .unwrap();
    fs::write(
        dir.path().join("main.fix"),
        "module Main;\n\nimport Gen;\n\nmain : IO ();\nmain = println(answer.to_string);\n",
    )
    .unwrap();
    fs::write(
        dir.path().join("test.fix"),
        "module Test;\n\nimport Gen;\nimport GenTest;\n\n\
         test : IO ();\ntest = assert_eq(|_| \"\", answer, expected);\n",
    )
    .unwrap();

    let output = run_fix(dir.path(), &["run"]);
    assert_succeeded(&output, "`fix run` should succeed.");
    assert_eq!(String::from_utf8_lossy(&output.stdout), "42\n");
    fs::remove_file(dir.path().join("gen.fix")).unwrap();
    assert_succeeded(
        &run_fix(dir.path(), &["test"]),
        "`fix test` should succeed.",
    );
}

/// Verifies that a git dependency may list a source file its command writes, and that the project
/// depending on it builds.
#[test]
fn a_listed_source_a_dependency_command_writes_is_built() {
    let dir = TempDir::new().unwrap();
    let repo = dir.path().join("dep-repo");
    fs::create_dir(&repo).unwrap();
    create_git_repo(
        &repo,
        &[(
            "fixproj.toml",
            &format!(
                "[general]\nname = \"dep\"\nversion = \"0.1.0\"\nfix_version = \"*\"\n\n\
                 [build]\nfiles = [\"gen.fix\"]\npreliminary_commands = [{}]\n",
                generate_module_command("gen.fix", "Dep", "answer")
            ),
        )],
    );
    let proj = dir.path().join("proj");
    fs::create_dir(&proj).unwrap();
    write_project(
        &proj,
        "root",
        "[]",
        "[]",
        &format!(
            "\n[[dependencies]]\nname = \"dep\"\ngit = {{ url = \"file://{}\" }}\n",
            repo.display()
        ),
    );
    fs::write(
        proj.join("main.fix"),
        "module Main;\n\nimport Dep;\n\nmain : IO ();\nmain = println(Dep::answer.to_string);\n",
    )
    .unwrap();

    let output = run_fix(&proj, &["run"]);
    assert_succeeded(&output, "`fix run` should succeed.");
    assert_eq!(String::from_utf8_lossy(&output.stdout), "42\n");
}

/// Verifies that a preliminary command with no program, in the `build` or the `build.test`
/// section, is reported as an error of the project file.
#[test]
fn an_empty_preliminary_command_is_an_error() {
    for (build_commands, test_commands) in [("[[]]", "[]"), ("[]", "[[]]")] {
        let dir = TempDir::new().unwrap();
        write_project(dir.path(), "proj", build_commands, test_commands, "");
        let output = run_fix(dir.path(), &["build"]);
        assert_failed(&output, "`fix build` should fail.");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            stderr.contains("a command is empty.") && !stderr.contains("panicked"),
            "`fix build` should report the empty command.\nstderr: {}",
            stderr
        );
    }
}

/// Verifies that the linker flags a preliminary command prints on a `fix.ld_flags=` line reach the
/// linker: the command builds a static library and names it there, and the program calls into it.
#[test]
fn the_ld_flags_a_command_prints_reach_the_linker() {
    let dir = TempDir::new().unwrap();
    fs::write(
        dir.path().join("lib.c"),
        "int fixtest_ld_flags_value(void) { return 42; }\n",
    )
    .unwrap();
    let build_commands = format!(
        "[[\"sh\", \"-c\", \"cc -c lib.c -o lib.o && ar rcs libfixtestldflags.a lib.o && echo 'fix.ld_flags=-L{} -lfixtestldflags'\"]]",
        dir.path().display()
    );
    write_project(dir.path(), "proj", &build_commands, "[]", "");
    fs::write(
        dir.path().join("main.fix"),
        "module Main;\n\nmain : IO ();\nmain = println(FFI_CALL[I32 fixtest_ld_flags_value()].to_string);\n",
    )
    .unwrap();
    let output = run_fix(dir.path(), &["run"]);
    assert_succeeded(&output, "`fix run` should succeed.");
    assert_eq!(
        String::from_utf8_lossy(&output.stdout).lines().last(),
        Some("42")
    );
}

/// Verifies that a build for this machine reads `[build.native]` after `[build]` and before
/// `[build.test]`, and leaves the sections of the other targets unread.
#[test]
fn a_native_build_reads_the_section_of_its_target() {
    let dir = TempDir::new().unwrap();
    let log = |line: &str| format!("[[\"sh\", \"-c\", \"echo {} >> log.txt\"]]", line);
    write_project(
        dir.path(),
        "proj",
        &log("build"),
        &log("test"),
        &format!(
            "\n[build.native]\npreliminary_commands = {}\n\
             \n[build.wasm]\npreliminary_commands = {}\n\
             \n[build.wasm32-unknown-emscripten]\npreliminary_commands = {}\n",
            log("native"),
            log("wasm"),
            log("triple"),
        ),
    );
    assert_succeeded(
        &run_fix(dir.path(), &["test"]),
        "`fix test` should succeed.",
    );
    // A command runs twice in a row (fixlang issue #667), so its repeated lines count as one.
    let log = fs::read_to_string(dir.path().join("log.txt")).unwrap();
    let mut sections: Vec<&str> = log.lines().collect();
    sections.dedup();
    assert_eq!(sections, ["build", "native", "test"]);
}

/// Verifies that each of the six settings for code written in other languages is taken from every
/// section a `fix test` build for this machine reads: `[build]`, `[build.native]` and
/// `[build.test]`. The test calls one C function for each setting of each section that links code,
/// which the command of that section compiles.
#[test]
fn every_section_a_build_reads_gives_every_setting_that_links_code() {
    let dir = TempDir::new().unwrap();
    // Compiles the C functions of the section `$1`: one in an object file for `objects`, one in an
    // object file for `ld_flags`, and one in each of two libraries.
    fs::write(
        dir.path().join("compile.sh"),
        r#"set -e
mkdir -p "$1_libs"
for setting in object flag static dynamic; do
    echo "int $1_$setting(void) { return 1; }" > "$1_$setting.c"
    cc -c "$1_$setting.c" -o "$1_$setting.o"
done
for setting in static dynamic; do
    rm -f "$1_libs/libfixtest_$1_$setting.a"
    ar rcs "$1_libs/libfixtest_$1_$setting.a" "$1_$setting.o"
done
"#,
    )
    .unwrap();
    let settings = |section: &str| {
        format!(
            r#"preliminary_commands = [["sh", "compile.sh", "{section}"]]
objects = ["{section}_object.o"]
static_links = ["fixtest_{section}_static"]
dynamic_links = ["fixtest_{section}_dynamic"]
library_paths = ["{section}_libs"]
ld_flags = ["{section}_flag.o"]
"#
        )
    };
    fs::write(
        dir.path().join("fixproj.toml"),
        format!(
            "[general]\nname = \"proj\"\nversion = \"0.1.0\"\n\n\
             [build]\nfiles = []\n{}\n[build.native]\n{}\n[build.test]\nfiles = [\"test.fix\"]\n{}",
            settings("build"),
            settings("native"),
            settings("test"),
        ),
    )
    .unwrap();
    let calls: Vec<String> = ["build", "native", "test"]
        .iter()
        .flat_map(|section| {
            ["object", "flag", "static", "dynamic"]
                .map(|setting| format!("FFI_CALL[CInt {section}_{setting}()]"))
        })
        .collect();
    fs::write(
        dir.path().join("test.fix"),
        format!(
            "module Test;\n\ntest : IO ();\ntest = assert_eq(|_|\"sum\", {}, 12.to_CInt);\n",
            calls.join(" + ")
        ),
    )
    .unwrap();

    assert_succeeded(
        &run_fix(dir.path(), &["test"]),
        "`fix test` should link the code of every section.",
    );
}

/// Verifies that the target a dependency's own project file names has no effect: a build for this
/// machine reads the `[build.native]` section of the dependency.
#[test]
fn the_target_a_dependency_names_does_not_pick_its_sections() {
    let dir = TempDir::new().unwrap();
    let (dep, proj) = (dir.path().join("dep"), dir.path().join("proj"));
    fs::create_dir(&dep).unwrap();
    fs::create_dir(&proj).unwrap();
    let native_marker = dir.path().join("native-ran");
    let wasm_marker = dir.path().join("wasm-ran");
    fs::write(
        dep.join("fixproj.toml"),
        format!(
            "[general]\nname = \"dep\"\nversion = \"0.1.0\"\n\n\
             [build]\nfiles = [\"dep.fix\"]\ntarget = \"{}\"\n\n\
             [build.native]\npreliminary_commands = [{}]\n\n\
             [build.wasm]\npreliminary_commands = [{}]\n",
            WASM32_EMSCRIPTEN_TRIPLE,
            touch_command(&native_marker),
            touch_command(&wasm_marker),
        ),
    )
    .unwrap();
    fs::write(
        dep.join("dep.fix"),
        "module Dep;\n\nvalue : I64;\nvalue = 1;\n",
    )
    .unwrap();
    write_project(
        &proj,
        "proj",
        "[]",
        "[]",
        "\n[[dependencies]]\nname = \"dep\"\npath = \"../dep\"\n",
    );

    assert_succeeded(&run_fix(&proj, &["build"]), "`fix build` should succeed.");
    assert!(
        native_marker.exists() && !wasm_marker.exists(),
        "`fix build` should read the `[build.native]` section of the dependency alone."
    );
}

/// Verifies that a sub-section of `[build]` that names no target, a setting the section of a target
/// does not take, and a section of a target under `[build.test]` are each an error naming it.
#[test]
fn a_section_or_a_setting_no_target_has_is_an_error() {
    for (section, unknown) in [
        ("[build.windows]\nobjects = []\n", "windows"),
        ("[build.native]\nthreaded = true\n", "threaded"),
        ("[build.wasm]\nthreaded = true\n", "threaded"),
        (
            "[build.wasm32-unknown-emscripten]\nthreaded = true\n",
            "threaded",
        ),
        ("[build.test.native]\nobjects = []\n", "native"),
    ] {
        let dir = TempDir::new().unwrap();
        write_project(dir.path(), "proj", "[]", "[]", &format!("\n{}", section));
        assert_failed_with(
            &run_fix(dir.path(), &["build"]),
            unknown,
            &format!("`fix build` should reject `{}` in:\n{}", unknown, section),
        );
    }
}
