//! What `fix clean` removes and runs: the contents of `.fixlang`, then the `cleanup_commands` of the
//! project file, in the project directory.

use crate::tests::test_util::{assert_failed_with, assert_succeeded, run_fix};
use std::fs;
use std::path::Path;
use tempfile::TempDir;

/// Writes into `dir` a project whose `preliminary_commands` create `lib.o` in the project
/// directory, with `clean_section` appended to its project file.
fn write_project(dir: &Path, clean_section: &str) {
    fs::write(
        dir.join("fixproj.toml"),
        format!(
            "[general]\nname = \"proj\"\nversion = \"0.1.0\"\nfix_version = \"*\"\n\n\
             [build]\nfiles = [\"main.fix\"]\npreliminary_commands = [[\"touch\", \"lib.o\"]]\n\n\
             {clean_section}",
        ),
    )
    .unwrap();
    fs::write(
        dir.join("main.fix"),
        "module Main;\n\nmain : IO ();\nmain = println(\"ok\");\n",
    )
    .unwrap();
}

/// Verifies that `fix clean` runs the `cleanup_commands` in the project directory once `.fixlang`
/// is gone, so that they remove what the `preliminary_commands` made outside it.
#[test]
fn clean_runs_the_cleanup_commands_after_removing_dot_fixlang() {
    let dir = TempDir::new().unwrap();
    write_project(
        dir.path(),
        "[clean]\ncleanup_commands = [[\"sh\", \"-c\", \"test ! -e .fixlang/cache\"], [\"rm\", \"lib.o\"]]\n",
    );
    assert_succeeded(
        &run_fix(dir.path(), &["build"]),
        "`fix build` should succeed.",
    );
    assert!(dir.path().join("lib.o").exists());
    assert!(dir.path().join(".fixlang").join("cache").exists());

    assert_succeeded(
        &run_fix(dir.path(), &["clean"]),
        "`fix clean` should succeed.",
    );
    assert!(
        !dir.path().join("lib.o").exists(),
        "`fix clean` did not run the cleanup command"
    );
}

/// Verifies that a cleanup command that fails makes `fix clean` fail, and that the commands after
/// it do not run.
#[test]
fn clean_fails_with_a_failing_cleanup_command() {
    let dir = TempDir::new().unwrap();
    write_project(
        dir.path(),
        "[clean]\ncleanup_commands = [[\"false\"], [\"touch\", \"after\"]]\n",
    );
    assert_failed_with(
        &run_fix(dir.path(), &["clean"]),
        "Command \"false\" failed with exit code 1.",
        "`fix clean` should report the failing command.",
    );
    assert!(
        !dir.path().join("after").exists(),
        "`fix clean` ran a command after the failing one"
    );
}

/// Verifies that `fix clean` removes `.fixlang` in a directory with no project file.
#[test]
fn clean_without_a_project_file_removes_dot_fixlang() {
    let dir = TempDir::new().unwrap();
    fs::create_dir_all(dir.path().join(".fixlang").join("cache")).unwrap();
    assert_succeeded(
        &run_fix(dir.path(), &["clean"]),
        "`fix clean` should succeed.",
    );
    assert!(!dir.path().join(".fixlang").exists());
}

/// Verifies that `fix clean` removes `.fixlang` when the project file cannot be parsed, runs no
/// cleanup command, and reports the project file.
#[test]
fn clean_with_a_broken_project_file_removes_dot_fixlang_and_reports_it() {
    let dir = TempDir::new().unwrap();
    write_project(
        dir.path(),
        "[clean]\ncleanup_commands = [[\"touch\", \"ran\"]]\nunknown_field = 1\n",
    );
    fs::create_dir_all(dir.path().join(".fixlang").join("cache")).unwrap();
    assert_failed_with(
        &run_fix(dir.path(), &["clean"]),
        "Failed to parse file \"fixproj.toml\"",
        "`fix clean` should report the project file.",
    );
    assert!(!dir.path().join(".fixlang").exists());
    assert!(
        !dir.path().join("ran").exists(),
        "`fix clean` ran a cleanup command of a project file it could not parse"
    );
}

/// Verifies that a cleanup command with no program is reported as an error of the project file.
#[test]
fn clean_rejects_an_empty_cleanup_command() {
    let dir = TempDir::new().unwrap();
    write_project(dir.path(), "[clean]\ncleanup_commands = [[]]\n");
    assert_failed_with(
        &run_fix(dir.path(), &["clean"]),
        "a command is empty.",
        "`fix clean` should reject the empty command.",
    );
}

/// Verifies that a cleanup command whose program cannot be started makes `fix clean` fail and
/// names the command.
#[test]
fn clean_fails_with_a_cleanup_command_that_cannot_start() {
    let dir = TempDir::new().unwrap();
    write_project(
        dir.path(),
        "[clean]\ncleanup_commands = [[\"fixtest-no-such-program\"], [\"touch\", \"after\"]]\n",
    );
    assert_failed_with(
        &run_fix(dir.path(), &["clean"]),
        "fixtest-no-such-program",
        "`fix clean` should report the command it could not run.",
    );
    assert!(
        !dir.path().join("after").exists(),
        "`fix clean` ran a command after the one it could not run"
    );
}

/// Verifies that `fix clean` runs no `cleanup_commands` of a dependency given by path.
#[test]
fn clean_runs_no_cleanup_command_of_a_dependency() {
    let dir = TempDir::new().unwrap();
    let dep = dir.path().join("dep");
    fs::create_dir(&dep).unwrap();
    fs::write(
        dep.join("fixproj.toml"),
        "[general]\nname = \"dep\"\nversion = \"0.1.0\"\nfix_version = \"*\"\n\n\
         [build]\nfiles = [\"lib.fix\"]\n\n\
         [clean]\ncleanup_commands = [[\"touch\", \"dep-ran\"]]\n",
    )
    .unwrap();
    fs::write(
        dep.join("lib.fix"),
        "module Dep;\n\ngreet : IO ();\ngreet = println(\"hi\");\n",
    )
    .unwrap();
    let proj = dir.path().join("proj");
    fs::create_dir(&proj).unwrap();
    write_project(
        &proj,
        "[clean]\ncleanup_commands = [[\"touch\", \"root-ran\"]]\n\n\
         [[dependencies]]\nname = \"dep\"\npath = \"../dep\"\n",
    );
    assert_succeeded(&run_fix(&proj, &["clean"]), "`fix clean` should succeed.");
    assert!(proj.join("root-ran").exists());
    assert!(
        !dep.join("dep-ran").exists(),
        "`fix clean` ran a cleanup command of the dependency"
    );
}

/// Verifies that the error for an empty command points at the empty command, not at the whole
/// list holding it.
#[test]
fn the_empty_command_error_points_at_the_empty_command() {
    let dir = TempDir::new().unwrap();
    write_project(dir.path(), "[clean]\ncleanup_commands = [[\"true\"], []]\n");
    let output = run_fix(dir.path(), &["check"]);
    let stderr = String::from_utf8_lossy(&output.stderr);
    // `cleanup_commands = [["true"], []]` is line 11, and its `[]` takes columns 31 and 32.
    assert!(
        stderr.contains("11:31-11:33"),
        "the error should point at `[]`.\nstderr: {}",
        stderr
    );
}

/// Verifies that a build accepts a dependency given by path whose project file has a `clean`
/// section, and runs none of its cleanup commands.
#[test]
fn a_build_accepts_a_dependency_with_a_clean_section() {
    let dir = TempDir::new().unwrap();
    let dep = dir.path().join("dep");
    fs::create_dir(&dep).unwrap();
    fs::write(
        dep.join("fixproj.toml"),
        "[general]\nname = \"dep\"\nversion = \"0.1.0\"\nfix_version = \"*\"\n\n\
         [build]\nfiles = [\"lib.fix\"]\n\n\
         [clean]\ncleanup_commands = [[\"touch\", \"dep-ran\"]]\n",
    )
    .unwrap();
    fs::write(
        dep.join("lib.fix"),
        "module Dep;\n\ngreet : IO ();\ngreet = println(\"hi\");\n",
    )
    .unwrap();
    let proj = dir.path().join("proj");
    fs::create_dir(&proj).unwrap();
    write_project(
        &proj,
        "[[dependencies]]\nname = \"dep\"\nversion = \"*\"\npath = \"../dep\"\n",
    );
    fs::write(
        proj.join("main.fix"),
        "module Main;\nimport Dep;\n\nmain : IO ();\nmain = Dep::greet;\n",
    )
    .unwrap();
    let output = run_fix(&proj, &["run"]);
    assert_succeeded(&output, "`fix run` should succeed.");
    assert_eq!(
        String::from_utf8_lossy(&output.stdout).lines().last(),
        Some("hi")
    );
    assert!(
        !dep.join("dep-ran").exists(),
        "a build ran a cleanup command"
    );
}
