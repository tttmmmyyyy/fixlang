// ==================== Integration Tests ====================
// These tests drive `fix repl` with its standard input piped, the way a script would. The REPL
// reads the inputs line by line then, and writes no prompt.

#[cfg(test)]
mod integration_tests {
    use crate::tests::test_util::{copy_dir_recursive, fix_command};
    use std::fs;
    use std::io::Write;
    use std::path::{Path, PathBuf};
    use std::process::{Output, Stdio};
    use tempfile::TempDir;

    /// The directory of the projects the tests load.
    fn test_cases_dir() -> PathBuf {
        let mut path = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        path.push("src/tests/test_repl/cases");
        path
    }

    /// A temporary directory holding a copy of the test projects.
    fn setup_test_env() -> TempDir {
        let temp_dir = TempDir::new().expect("Failed to create temp directory");
        copy_dir_recursive(&test_cases_dir(), &temp_dir.path().to_path_buf())
            .expect("Failed to copy test cases");
        temp_dir
    }

    /// Runs `fix repl` with `args` in `dir`, typing `inputs` into it, with `home` as the home
    /// directory, so that the configuration file and the caches of the REPL are the test's own.
    fn run_repl(dir: &Path, home: &Path, args: &[&str], inputs: &str) -> Output {
        let mut child = fix_command()
            .arg("repl")
            .args(args)
            .current_dir(dir)
            .env("HOME", home)
            .env("XDG_CACHE_HOME", home.join(".cache"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("Failed to start fix repl");
        child
            .stdin
            .take()
            .unwrap()
            .write_all(inputs.as_bytes())
            .expect("Failed to write the inputs");
        child.wait_with_output().expect("Failed to run fix repl")
    }

    fn stdout_of(output: &Output) -> String {
        String::from_utf8_lossy(&output.stdout).to_string()
    }

    fn stderr_of(output: &Output) -> String {
        String::from_utf8_lossy(&output.stderr).to_string()
    }

    #[test]
    fn test_repl_prints_values_and_runs_actions() {
        let env = setup_test_env();
        let output = run_repl(
            env.path(),
            env.path(),
            &["--no-project"],
            "1 + 2 * 3\n\"abc\"\nprintln(\"hello\")\n",
        );
        assert_eq!(stdout_of(&output), "7\nabc\nhello\n", "{}", stderr_of(&output));
    }

    #[test]
    fn test_repl_reads_an_expression_over_several_lines() {
        let env = setup_test_env();
        let output = run_repl(
            env.path(),
            env.path(),
            &["--no-project"],
            "let x = 10;\nlet y = x * 3;\nx + y\nx\n",
        );
        assert_eq!(stdout_of(&output), "40\n", "{}", stderr_of(&output));
        // The `let` bindings hold for the expression they are written in alone.
        assert!(
            stderr_of(&output).contains("Unknown name `x`"),
            "{}",
            stderr_of(&output)
        );
    }

    #[test]
    fn test_repl_keeps_definitions_and_a_redefinition_hides_the_earlier_one() {
        let env = setup_test_env();
        let output = run_repl(
            env.path(),
            env.path(),
            &["--no-project"],
            "sq : I64 -> I64 = |n| n * n\n\
             f : I64 -> I64 = |n| sq(n) + 1\n\
             sq : I64 -> I64 = |n| n * n * n\n\
             f(3)\n\
             sq(3)\n\
             :show\n",
        );
        assert_eq!(
            stdout_of(&output),
            "10\n27\nf : I64 -> I64 = |n| sq(n) + 1;\nsq : I64 -> I64 = |n| n * n * n;\n",
            "{}",
            stderr_of(&output)
        );
    }

    #[test]
    fn test_repl_reports_an_error_at_the_position_typed() {
        let env = setup_test_env();
        let output = run_repl(env.path(), env.path(), &["--no-project"], "1 + y\n2\n");
        let stderr = stderr_of(&output);
        assert!(stderr.contains("Unknown name `y`"), "{}", stderr);
        assert!(stderr.contains("1 | 1 + y\n  |     ^"), "{}", stderr);
        // The source the REPL wraps the input in is not shown, and neither is the file it saved
        // the input in.
        assert!(!stderr.contains("repl_value"), "{}", stderr);
        assert!(!stderr.contains(".fixlang"), "{}", stderr);
        // The session goes on after the error.
        assert_eq!(stdout_of(&output), "2\n");
    }

    #[test]
    fn test_repl_reports_a_value_it_cannot_print() {
        let env = setup_test_env();
        let output = run_repl(
            env.path(),
            env.path(),
            &["--no-project"],
            "|x| x + 1\nStd::IO::stdout\n",
        );
        let stderr = stderr_of(&output);
        assert!(
            stderr.contains("A value of type `Std::I64 -> Std::I64` cannot be printed"),
            "{}",
            stderr
        );
        assert!(
            stderr.contains("A value of type `Std::IO::IOHandle` cannot be printed"),
            "{}",
            stderr
        );
    }

    #[test]
    fn test_repl_prints_the_type_of_an_expression() {
        let env = setup_test_env();
        let output = run_repl(env.path(), env.path(), &["--no-project"], ":type [1, 2]\n");
        assert_eq!(
            stdout_of(&output),
            "Std::Array Std::I64\n",
            "{}",
            stderr_of(&output)
        );
    }

    #[test]
    fn test_repl_loads_the_project_it_is_told_to() {
        let env = setup_test_env();
        let library = env.path().join("library");
        let output = run_repl(
            env.path(),
            env.path(),
            &["--project", library.to_str().unwrap()],
            "import Geometry\nsquare_area(7)\n",
        );
        assert_eq!(stdout_of(&output), "49\n", "{}", stderr_of(&output));
    }

    #[test]
    fn test_repl_loads_the_project_the_configuration_file_names() {
        let env = setup_test_env();
        let library = env.path().join("library");
        fs::write(
            env.path().join(".fixconfig.toml"),
            format!("repl_project = {:?}\n", library.to_str().unwrap()),
        )
        .unwrap();
        let elsewhere = env.path().join("elsewhere");
        fs::create_dir(&elsewhere).unwrap();
        let output = run_repl(
            &elsewhere,
            env.path(),
            &[],
            "import Geometry\nsquare_area(3)\n",
        );
        assert_eq!(stdout_of(&output), "9\n", "{}", stderr_of(&output));
    }

    #[test]
    fn test_repl_runs_a_program_in_the_directory_it_was_started_in() {
        let env = setup_test_env();
        let library = env.path().join("library");
        let elsewhere = env.path().join("elsewhere");
        fs::create_dir(&elsewhere).unwrap();
        fs::write(elsewhere.join("data.txt"), "a\nb\nc\n").unwrap();
        let output = run_repl(
            &elsewhere,
            env.path(),
            &["--project", library.to_str().unwrap()],
            "text : String = read_file_string(\"data.txt\").try(exit_with_msg(1)).unsafe_perform\n\
             text.get_size\n",
        );
        assert_eq!(stdout_of(&output), "6\n", "{}", stderr_of(&output));
    }

    #[test]
    fn test_repl_reports_an_input_the_end_of_the_standard_input_cuts_off() {
        let env = setup_test_env();
        let output = run_repl(env.path(), env.path(), &["--no-project"], "(1 +\n");
        assert!(
            stderr_of(&output).contains("The input ends before it is complete."),
            "{}",
            stderr_of(&output)
        );
    }
}
