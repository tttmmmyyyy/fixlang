#[cfg(test)]
mod integration_tests {
    use crate::tests::test_util::{copy_dir_recursive, fix_command};
    use std::path::PathBuf;
    use std::process::{Command, Stdio};
    use tempfile::TempDir;

    fn get_test_cases_dir() -> PathBuf {
        let mut path = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        path.push("src/tests/test_check/cases");
        path
    }

    fn setup_test_env(case_name: &str) -> (TempDir, PathBuf) {
        let temp_dir = TempDir::new().expect("Failed to create temp directory");
        let src = get_test_cases_dir().join(case_name);
        let dst = temp_dir.path().join(case_name);
        copy_dir_recursive(&src, &dst).expect("Failed to copy test case");
        (temp_dir, dst)
    }

    #[test]
    fn test_check_valid_project() {
        let (_temp_dir, project_dir) = setup_test_env("valid_project");

        let output = fix_command()
            .arg("check")
            .current_dir(&project_dir)
            .output()
            .expect("Failed to execute fix check");

        if !output.status.success() {
            eprintln!("fix check failed:");
            eprintln!("stdout: {}", String::from_utf8_lossy(&output.stdout));
            eprintln!("stderr: {}", String::from_utf8_lossy(&output.stderr));
            panic!("fix check should succeed on a valid project");
        }
    }

    #[test]
    fn test_check_type_error() {
        let (_temp_dir, project_dir) = setup_test_env("type_error_project");

        let output = fix_command()
            .arg("check")
            .current_dir(&project_dir)
            .output()
            .expect("Failed to execute fix check");

        assert!(
            !output.status.success(),
            "fix check should fail on a project with type errors"
        );

        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            stderr.contains("Expected `Std::I64`, found `Std::String`."),
            "Error message should name the two types that do not match, got: {}",
            stderr
        );
    }

    /// A source file listed in `fixproj.toml` that does not exist on disk
    /// must produce a clear error that points at the offending entry in the
    /// project file (here, `test.fix` in `[build.test]`), rather than an
    /// opaque, location-less "Failed to canonicalize path" message.
    #[test]
    fn test_check_missing_source_file() {
        let (_temp_dir, project_dir) = setup_test_env("missing_source_file_project");

        let output = fix_command()
            .arg("check")
            .current_dir(&project_dir)
            .output()
            .expect("Failed to execute fix check");

        assert!(
            !output.status.success(),
            "fix check should fail when a listed source file is missing"
        );

        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            stderr.contains("Source file \"test.fix\" does not exist."),
            "Error message should name the missing source file, got: {}",
            stderr
        );
        assert!(
            stderr.contains("fixproj.toml"),
            "Error should be located in the project file, got: {}",
            stderr
        );
    }

    /// The source locations `fix check` reports, in the order it reports them.
    fn reported_locations(project_dir: &PathBuf) -> Vec<String> {
        let output = fix_command()
            .arg("check")
            .current_dir(project_dir)
            .output()
            .expect("Failed to execute fix check");
        let stderr = String::from_utf8_lossy(&output.stderr);
        stderr
            .lines()
            .filter(|line| line.contains(" in \"main.fix\""))
            .map(|line| line.trim().to_string())
            .collect()
    }

    /// Type checking runs each value on a worker thread, and the workers finish in whatever order
    /// the machine gives them. The report a user reads must not follow that order: the same source
    /// gets the same report, run after run.
    #[test]
    fn test_check_reports_the_same_errors_every_run() {
        let (_temp_dir, project_dir) = setup_test_env("many_type_errors_project");

        let first = reported_locations(&project_dir);
        assert_eq!(
            first.len(),
            12,
            "each of the twelve values is reported, but the report is {:?}",
            first
        );

        for run in 2..=5 {
            let again = reported_locations(&project_dir);
            let mut sorted_first = first.clone();
            let mut sorted_again = again.clone();
            sorted_first.sort();
            sorted_again.sort();
            assert_eq!(
                sorted_again, sorted_first,
                "run {} reports a different set of errors: {:?}",
                run, again
            );
        }
    }

    #[test]
    fn test_check_detects_type_error_in_test_code() {
        let (_temp_dir, project_dir) = setup_test_env("test_type_error_project");

        let output = fix_command()
            .arg("check")
            .current_dir(&project_dir)
            .output()
            .expect("Failed to execute fix check");

        assert!(
            !output.status.success(),
            "fix check should fail when test code has type errors"
        );

        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            stderr.contains("Expected `Std::I64`, found `Std::String`."),
            "Error message should name the two types that do not match in test code, got: {}",
            stderr
        );
    }

    /// `fix check` should surface `DEPRECATED[...]` warnings to stderr
    /// even though the project compiles successfully.
    #[test]
    fn test_check_emits_deprecation_warning() {
        let (_temp_dir, project_dir) = setup_test_env("deprecated_warning_project");

        let output = fix_command()
            .arg("check")
            .current_dir(&project_dir)
            .output()
            .expect("Failed to execute fix check");

        assert!(
            output.status.success(),
            "fix check should succeed (warning-only): stderr={}",
            String::from_utf8_lossy(&output.stderr)
        );

        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            stderr.contains("warning")
                && stderr.contains("old_func")
                && stderr.contains("Use `new_func` instead."),
            "Expected deprecation warning in stderr, got: {}",
            stderr
        );
    }

    /// `--deny-deprecated` promotes the warning into a hard error and the
    /// build fails.
    #[test]
    fn test_build_deny_deprecated_promotes_to_error() {
        let (_temp_dir, project_dir) = setup_test_env("deprecated_warning_project");

        let output = fix_command()
            .arg("build")
            .arg("--deny-deprecated")
            .current_dir(&project_dir)
            .output()
            .expect("Failed to execute fix build");

        assert!(
            !output.status.success(),
            "fix build --deny-deprecated should fail: stderr={}",
            String::from_utf8_lossy(&output.stderr)
        );

        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            stderr.contains("error")
                && stderr.contains("old_func")
                && stderr.contains("Use `new_func` instead."),
            "Expected deprecation error in stderr, got: {}",
            stderr
        );
    }

    /// `--allow-deprecated` suppresses the warning and produces a clean
    /// build.
    #[test]
    fn test_build_allow_deprecated_suppresses_warning() {
        let (_temp_dir, project_dir) = setup_test_env("deprecated_warning_project");

        let output = fix_command()
            .arg("build")
            .arg("--allow-deprecated")
            .current_dir(&project_dir)
            .output()
            .expect("Failed to execute fix build");

        assert!(
            output.status.success(),
            "fix build --allow-deprecated should succeed: stderr={}",
            String::from_utf8_lossy(&output.stderr)
        );

        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            !stderr.contains("Use `new_func` instead."),
            "Expected no deprecation warning in stderr, got: {}",
            stderr
        );
    }

    /// A `DEPRECATED` trait member should warn when reached through a
    /// concrete impl: marking the trait member must propagate to each
    /// impl's derived `GlobalValue`.
    #[test]
    fn test_check_emits_trait_member_deprecation_warning() {
        let (_temp_dir, project_dir) = setup_test_env("deprecated_trait_warning_project");

        let output = fix_command()
            .arg("check")
            .current_dir(&project_dir)
            .output()
            .expect("Failed to execute fix check");

        assert!(
            output.status.success(),
            "fix check should succeed (warning-only): stderr={}",
            String::from_utf8_lossy(&output.stderr)
        );

        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            stderr.contains("warning")
                && stderr.contains("old_greet")
                && stderr.contains("Use `greet` instead."),
            "Expected trait-member deprecation warning in stderr, got: {}",
            stderr
        );
    }

    /// Deprecation diagnostics must scope to the *root* project. When a
    /// dependency internally calls one of its own deprecated symbols, that
    /// is the dependency author's problem, not the consumer's — `fix check`
    /// on the root project must succeed and emit no deprecation warning.
    /// Mirrors how rustc/swiftc/javac/etc. only flag deprecated uses in
    /// the unit currently being compiled.
    #[test]
    fn test_check_does_not_warn_on_dependency_internal_deprecated_use() {
        let (_temp_dir, project_dir) = setup_test_env("deprecated_in_dependency_project");

        let output = fix_command()
            .arg("check")
            .current_dir(&project_dir)
            .output()
            .expect("Failed to execute fix check");

        assert!(
            output.status.success(),
            "fix check should succeed: stderr={}",
            String::from_utf8_lossy(&output.stderr)
        );

        let stderr = String::from_utf8_lossy(&output.stderr);
        // The resolver prints the dep's project name (`dep-with-deprecated`)
        // to stderr, so we can't search for the literal word "deprecated"
        // here — assert on the symbol name and message text instead.
        assert!(
            !stderr.contains("old_helper") && !stderr.contains("Use `new_helper` instead."),
            "Did not expect a deprecation warning for a use that lives \
             inside a dependency, got: {}",
            stderr
        );
    }

    /// A struct pattern of the user's own code that leaves out fields without `_` is warned about,
    /// naming the fields and pointing at the pattern, and the check still succeeds. A pattern that
    /// ends with `_`, a pattern that names every field, and a pattern inside a dependency, which
    /// its user cannot edit, are not reported.
    #[test]
    fn test_check_warns_on_struct_pattern_leaving_out_fields() {
        let (_temp_dir, project_dir) = setup_test_env("pattern_field_warning_project");

        let output = fix_command()
            .arg("check")
            .current_dir(&project_dir)
            .output()
            .expect("Failed to execute fix check");

        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success(),
            "fix check should succeed (warning-only): stderr={}",
            stderr
        );
        assert!(
            stderr.contains("This pattern leaves out the fields `y`, `z` of struct `Main::S`.")
                && stderr.contains("leaves_out = |S { x }| x;"),
            "Expected a warning on the pattern of `leaves_out`, got: {}",
            stderr
        );
        assert_eq!(
            stderr.matches("This pattern leaves out").count(),
            1,
            "Expected the pattern of `leaves_out` alone to be reported, got: {}",
            stderr
        );
    }

    /// A struct pattern that leaves out fields without `_` is warned about wherever the user's code
    /// writes it: in an implementation of a trait member, in a `let`, in a `match` arm, inside
    /// another pattern, and in a value `main` does not use.
    #[test]
    fn test_check_warns_on_struct_pattern_leaving_out_fields_wherever_written() {
        let (_temp_dir, project_dir) = setup_test_env("pattern_field_warning_places_project");

        let output = fix_command()
            .arg("check")
            .current_dir(&project_dir)
            .output()
            .expect("Failed to execute fix check");

        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success(),
            "fix check should succeed (warning-only): stderr={}",
            stderr
        );
        for line in [
            "get_x = |S { x }| x;",
            "in_let = |s| let S { y } = s; y;",
            "in_match = |s| match s { S { x } => x };",
            "nested = |T { s : S { y }, name }| y;",
            "unused = |S { x }| x;",
        ] {
            assert!(
                stderr.contains(line),
                "Expected a warning on the pattern of `{}`, got: {}",
                line,
                stderr
            );
        }
        assert_eq!(
            stderr.matches("This pattern leaves out").count(),
            5,
            "Expected the five patterns alone to be reported, got: {}",
            stderr
        );
    }

    /// "Deprecated context" rule: a deprecated helper calling another
    /// deprecated helper should not produce a warning for that internal
    /// call. Only the use from non-deprecated code (here, `main`) warns.
    #[test]
    fn test_check_deprecated_context_suppresses_inner_warning() {
        let (_temp_dir, project_dir) = setup_test_env("deprecated_context_project");

        let output = fix_command()
            .arg("check")
            .current_dir(&project_dir)
            .output()
            .expect("Failed to execute fix check");

        assert!(
            output.status.success(),
            "fix check should succeed (warning-only): stderr={}",
            String::from_utf8_lossy(&output.stderr)
        );

        let stderr = String::from_utf8_lossy(&output.stderr);
        // `main` uses `old_a`: that call must warn.
        assert!(
            stderr.contains("Use `new_a` instead."),
            "Expected warning for `old_a` from main, got: {}",
            stderr
        );
        // `old_a`'s body uses `old_b`, but `old_a` is itself deprecated,
        // so the inner call must NOT warn.
        assert!(
            !stderr.contains("Use `new_b` instead."),
            "Inner call from `old_a` to `old_b` should be suppressed, got: {}",
            stderr
        );
    }

    /// In a terminal, the label of a hint is cyan and bold.
    #[test]
    fn test_hint_label_is_colored_in_a_terminal() {
        /// Runs the command in its arguments on a pseudo-terminal, copies what the terminal shows
        /// to stdout, and exits with the status of the command.
        const RUN_ON_PTY: &str = "import os, pty, sys; \
             sys.exit(os.waitstatus_to_exitcode(pty.spawn(sys.argv[1:])))";

        let (_temp_dir, project_dir) = setup_test_env("pattern_field_warning_project");
        let output = Command::new("python3")
            .args(["-c", RUN_ON_PTY])
            .arg(fix_command().get_program())
            .arg("check")
            .current_dir(&project_dir)
            .env_remove("NO_COLOR")
            .env_remove("CLICOLOR")
            .stdin(Stdio::null())
            .output()
            .expect("Failed to run fix check on a pseudo-terminal");

        let terminal = String::from_utf8_lossy(&output.stdout);
        assert!(
            terminal.contains("\u{1b}[1;36mhint\u{1b}[0m: "),
            "The label of the hint should be cyan and bold, got: {}",
            terminal
        );
    }
}
