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
fn clean_runs_the_cleanup_commands_after_emptying_dot_fixlang() {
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

/// Verifies that `fix clean` empties `.fixlang` in a directory with no project file.
#[test]
fn clean_without_a_project_file_empties_dot_fixlang() {
    let dir = TempDir::new().unwrap();
    fs::create_dir_all(dir.path().join(".fixlang").join("cache")).unwrap();
    assert_succeeded(
        &run_fix(dir.path(), &["clean"]),
        "`fix clean` should succeed.",
    );
    assert!(!dir.path().join(".fixlang").exists());
}

/// Verifies that `fix clean` empties `.fixlang` when the project file cannot be parsed, runs no
/// cleanup command, and reports the project file.
#[test]
fn clean_with_a_broken_project_file_empties_dot_fixlang_and_reports_it() {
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
