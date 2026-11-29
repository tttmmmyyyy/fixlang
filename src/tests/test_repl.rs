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

    /// The standard output of `output`, as text.
    fn stdout_of(output: &Output) -> String {
        String::from_utf8_lossy(&output.stdout).to_string()
    }

    /// The standard error of `output`, as text.
    fn stderr_of(output: &Output) -> String {
        String::from_utf8_lossy(&output.stderr).to_string()
    }

    /// Verifies that a value whose type implements `ToString` is printed, and that an `IO ()`
    /// action is run.
    #[test]
    fn test_repl_prints_values_and_runs_actions() {
        let env = setup_test_env();
        let output = run_repl(
            env.path(),
            env.path(),
            &["--no-project"],
            "1 + 2 * 3\n\"abc\"\nprintln(\"hello\")\n",
        );
        assert_eq!(
            stdout_of(&output),
            "7\nabc\nhello\n",
            "{}",
            stderr_of(&output)
        );
    }

    /// Verifies that an expression whose `let` has no body yet is read on over the next lines, and
    /// that its bindings are unknown to the next input.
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

    /// Verifies that a definition typed again hides the earlier one for later inputs and `:show`,
    /// while a definition typed before it keeps using the earlier one.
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

    /// Verifies that a definition or an import statement that fails to compile is reported and left
    /// out of the session, so that the inputs after it see what was there before.
    #[test]
    fn test_repl_leaves_out_what_fails_to_compile() {
        let env = setup_test_env();
        let output = run_repl(
            env.path(),
            env.path(),
            &["--no-project"],
            "sq : I64 -> I64 = |n| n * n\n\
             sq : I64 -> I64 = |n| n + \"a\"\n\
             import Nowhere\n\
             sq(3)\n\
             :show\n",
        );
        let stderr = stderr_of(&output);
        assert_eq!(
            stdout_of(&output),
            "9\nsq : I64 -> I64 = |n| n * n;\n",
            "{}",
            stderr
        );
        assert_eq!(stderr.matches("error:").count(), 2, "{}", stderr);
    }

    /// Verifies that an input defining a second global value after the first is reported and left
    /// out of the session.
    #[test]
    fn test_repl_reports_an_input_defining_two_values() {
        let env = setup_test_env();
        let output = run_repl(
            env.path(),
            env.path(),
            &["--no-project"],
            "a : I64 = 0; b : I64 = 41\n:show\n",
        );
        let stderr = stderr_of(&output);
        assert_eq!(stdout_of(&output), "", "{}", stderr);
        assert!(
            stderr.contains("An input defines one global value."),
            "{}",
            stderr
        );
    }

    /// Verifies that `:reset` forgets the definitions and the import statements, and that `:quit`
    /// ends the session before the inputs after it.
    #[test]
    fn test_repl_forgets_everything_on_reset_and_ends_on_quit() {
        let env = setup_test_env();
        let output = run_repl(
            env.path(),
            env.path(),
            &["--no-project"],
            "import Std::{IO}\nsq : I64 -> I64 = |n| n * n\n:reset\n:show\nsq(3)\n:quit\n1 + 1\n",
        );
        let stderr = stderr_of(&output);
        assert_eq!(stdout_of(&output), "", "{}", stderr);
        assert!(stderr.contains("Unknown name `sq`"), "{}", stderr);
    }

    /// Verifies that the project in the directory the REPL is started in is loaded in place of the
    /// one `repl_project` names.
    #[test]
    fn test_repl_prefers_the_project_it_is_started_in() {
        let env = setup_test_env();
        fs::write(
            env.path().join(".fixconfig.toml"),
            "repl_project = \"library\"\n",
        )
        .unwrap();
        let output = run_repl(
            &env.path().join("app"),
            env.path(),
            &[],
            "import Main\nmain\nimport Geometry\n",
        );
        let stderr = stderr_of(&output);
        assert_eq!(
            stdout_of(&output),
            "the main of the project\n",
            "{}",
            stderr
        );
        assert!(
            stderr.contains("Cannot find module `Geometry`"),
            "{}",
            stderr
        );
    }

    /// Verifies that an error is quoted at the line and the column the user typed, without the text
    /// the REPL wraps around the input or the file it saved the input in, and that the session goes
    /// on.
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

    /// Verifies that a value that is neither an `IO` action nor of a type implementing `ToString`
    /// is reported with its type.
    #[test]
    fn test_repl_reports_a_value_it_cannot_evaluate() {
        let env = setup_test_env();
        let output = run_repl(
            env.path(),
            env.path(),
            &["--no-project"],
            "|x| x + 1\nStd::IO::stdout\n",
        );
        let stderr = stderr_of(&output);
        assert!(
            stderr.contains("A value of type `Std::I64 -> Std::I64` cannot be evaluated"),
            "{}",
            stderr
        );
        assert!(
            stderr.contains("A value of type `Std::IO::IOHandle` cannot be evaluated"),
            "{}",
            stderr
        );
    }

    /// Verifies that an `IO` action whose result type implements `ToString` is run and its result
    /// printed, and that a `()` result is left unprinted.
    #[test]
    fn test_repl_prints_the_result_of_an_io_action() {
        let env = setup_test_env();
        let output = run_repl(
            env.path(),
            env.path(),
            &["--no-project"],
            "pure(5) : IO I64\nprintln(\"x\")\n",
        );
        assert_eq!(stdout_of(&output), "5\nx\n", "{}", stderr_of(&output));
    }

    /// Verifies that the program reads an empty standard input, so that reading a line gives the
    /// empty string and the next input is still read from the REPL's input.
    #[test]
    fn test_repl_runs_a_program_with_an_empty_standard_input() {
        let env = setup_test_env();
        let output = run_repl(
            env.path(),
            env.path(),
            &["--no-project"],
            "read_line(stdin).try(exit_with_msg(1))\n1 + 1\n",
        );
        assert_eq!(stdout_of(&output), "\n2\n", "{}", stderr_of(&output));
    }

    /// Verifies that a program exiting with a status other than 0 has the status printed.
    #[test]
    fn test_repl_reports_the_exit_status_of_a_program() {
        let env = setup_test_env();
        let output = run_repl(
            env.path(),
            env.path(),
            &["--no-project"],
            "exit(3) : IO ()\n",
        );
        assert!(
            stderr_of(&output).contains("The program ended with exit status: 3."),
            "{}",
            stderr_of(&output)
        );
    }

    /// Verifies that the name in the expression of a definition refers to that definition itself,
    /// even where an earlier definition of the name exists.
    #[test]
    fn test_repl_redefines_a_recursive_function() {
        let env = setup_test_env();
        let output = run_repl(
            env.path(),
            env.path(),
            &["--no-project"],
            "fact : I64 -> I64 = |n| 0\n\
             fact : I64 -> I64 = |n| if n == 0 { 1 } else { n * fact(n - 1) }\n\
             fact(5)\n",
        );
        assert_eq!(stdout_of(&output), "120\n", "{}", stderr_of(&output));
    }

    /// Verifies that an `IO` action whose result type is a free type variable is run.
    #[test]
    fn test_repl_runs_an_io_action_whose_result_type_is_left_free() {
        let env = setup_test_env();
        let output = run_repl(env.path(), env.path(), &["--no-project"], "exit(3)\n");
        assert!(
            stderr_of(&output).contains("The program ended with exit status: 3."),
            "{}",
            stderr_of(&output)
        );
    }

    /// Verifies that an `IO` action whose result type does not implement `ToString` is run, and its
    /// result dropped without an error.
    #[test]
    fn test_repl_runs_an_io_action_whose_result_cannot_be_printed() {
        let env = setup_test_env();
        let output = run_repl(
            env.path(),
            env.path(),
            &["--no-project"],
            "println(\"ran\").map(|_| stdout)\n",
        );
        assert_eq!(stdout_of(&output), "ran\n", "{}", stderr_of(&output));
        assert!(
            !stderr_of(&output).contains("error"),
            "{}",
            stderr_of(&output)
        );
    }

    /// Verifies that an error on the second line of an input is quoted at that line.
    #[test]
    fn test_repl_reports_an_error_on_a_later_line_of_an_input() {
        let env = setup_test_env();
        let output = run_repl(
            env.path(),
            env.path(),
            &["--no-project"],
            "let x = 1;\nx + y\n",
        );
        let stderr = stderr_of(&output);
        assert!(stderr.contains("Unknown name `y`"), "{}", stderr);
        assert!(stderr.contains("2 | x + y\n  |     ^"), "{}", stderr);
    }

    /// Verifies that a value the user defines as `repl_main` is used as typed, and the REPL gives
    /// its own entry another name.
    #[test]
    fn test_repl_names_its_entry_apart_from_a_value_typed() {
        let env = setup_test_env();
        let output = run_repl(
            env.path(),
            env.path(),
            &["--no-project"],
            "repl_main : IO () = println(\"typed\")\nrepl_main\n",
        );
        assert_eq!(stdout_of(&output), "typed\n", "{}", stderr_of(&output));
    }

    /// Verifies that a warning in an input is reported, and that a warning in a definition is
    /// reported once, when the definition is typed.
    #[test]
    fn test_repl_reports_the_warnings_of_what_was_typed() {
        let env = setup_test_env();
        let output = run_repl(
            env.path(),
            env.path(),
            &["--no-project"],
            "[1, 2].get_size\nn : I64 = [1].get_size\nn + 1\n",
        );
        let stderr = stderr_of(&output);
        assert_eq!(stdout_of(&output), "2\n2\n", "{}", stderr);
        assert_eq!(stderr.matches("is deprecated").count(), 2, "{}", stderr);
    }

    /// Verifies that a warning in a source of the project is not reported.
    #[test]
    fn test_repl_reports_no_warning_of_the_project() {
        let env = setup_test_env();
        let project = env.path().join("warned");
        fs::create_dir(&project).unwrap();
        fs::write(
            project.join("fixproj.toml"),
            "[general]\nname = \"warned\"\nversion = \"0.1.0\"\n\n[build]\nfiles = [\"lib.fix\"]\n",
        )
        .unwrap();
        fs::write(
            project.join("lib.fix"),
            "module Lib;\nsize : I64 = [1, 2, 3].get_size;\n",
        )
        .unwrap();
        let output = run_repl(&project, env.path(), &[], "import Lib\nsize\n");
        let stderr = stderr_of(&output);
        assert_eq!(stdout_of(&output), "3\n", "{}", stderr);
        assert!(!stderr.contains("is deprecated"), "{}", stderr);
    }

    /// Verifies that an import statement ending in a line comment holds for later inputs, and that
    /// `:show` writes its `;` before the comment.
    #[test]
    fn test_repl_keeps_an_import_a_line_comment_ends() {
        let env = setup_test_env();
        let output = run_repl(
            env.path(),
            env.path(),
            &["--no-project"],
            "import Std::{IO, I64, ToString} // what the inputs use\n3\n:show\n",
        );
        assert_eq!(
            stdout_of(&output),
            "3\nimport Std::{IO, I64, ToString}; // what the inputs use\n",
            "{}",
            stderr_of(&output)
        );
    }

    /// Verifies that the `main` of the loaded project can be imported and run.
    #[test]
    fn test_repl_runs_the_main_of_a_project() {
        let env = setup_test_env();
        let app = env.path().join("app");
        let output = run_repl(
            env.path(),
            env.path(),
            &["--project", app.to_str().unwrap()],
            "import Main\nmain\n",
        );
        assert_eq!(
            stdout_of(&output),
            "the main of the project\n",
            "{}",
            stderr_of(&output)
        );
    }

    /// Verifies that a value the user defines as `main` can be run.
    #[test]
    fn test_repl_runs_a_main_typed() {
        let env = setup_test_env();
        let output = run_repl(
            env.path(),
            env.path(),
            &["--no-project"],
            "main : IO () = println(\"typed\")\nmain\n",
        );
        assert_eq!(stdout_of(&output), "typed\n", "{}", stderr_of(&output));
    }

    /// Verifies that `:type` prints the type of an expression.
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

    /// Verifies that `:type` prints a polymorphic value's type with its type variables generalized
    /// under their constraints.
    #[test]
    fn test_repl_generalizes_the_type_variables_of_a_type() {
        let env = setup_test_env();
        let output = run_repl(
            env.path(),
            env.path(),
            &["--no-project"],
            ":type to_string\n",
        );
        assert_eq!(
            stdout_of(&output),
            "[a : Std::ToString] a -> Std::String\n",
            "{}",
            stderr_of(&output)
        );
    }

    /// Verifies that `--project` loads the project in the directory it names.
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

    /// Verifies that, started outside a project, the REPL loads the project `repl_project` names,
    /// reading a relative path from the home directory.
    #[test]
    fn test_repl_loads_the_project_the_configuration_file_names() {
        let env = setup_test_env();
        // A relative path is read from the home directory.
        fs::write(
            env.path().join(".fixconfig.toml"),
            "repl_project = \"library\"\n",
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

    /// A copy of the project `library` whose source fails to type-check, in the directory
    /// `broken` of `env`.
    fn broken_project(env: &TempDir) -> PathBuf {
        let broken = env.path().join("broken");
        copy_dir_recursive(&env.path().join("library"), &broken).unwrap();
        fs::write(
            broken.join("lib.fix"),
            "module Geometry;\nsquare_area : I64 -> I64 = |side| side + \"a\";\n",
        )
        .unwrap();
        broken
    }

    /// Verifies that the REPL started in a project that fails to load reports it and loads the
    /// project `repl_project` names.
    #[test]
    fn test_repl_loads_the_configured_project_in_place_of_one_that_fails_to_load() {
        let env = setup_test_env();
        let broken = broken_project(&env);
        fs::write(
            env.path().join(".fixconfig.toml"),
            "repl_project = \"library\"\n",
        )
        .unwrap();
        let output = run_repl(
            &broken,
            env.path(),
            &[],
            "import Geometry\nsquare_area(3)\n",
        );
        let stderr = stderr_of(&output);
        assert_eq!(stdout_of(&output), "9\n", "{}", stderr);
        assert!(
            stderr.contains("fails to load, so the REPL goes on without it."),
            "{}",
            stderr
        );
    }

    /// Verifies that the REPL started in a project that fails to load, with no `repl_project`,
    /// starts with no project.
    #[test]
    fn test_repl_starts_with_no_project_in_place_of_one_that_fails_to_load() {
        let env = setup_test_env();
        let broken = broken_project(&env);
        let output = run_repl(&broken, env.path(), &[], "1 + 2\n");
        let stderr = stderr_of(&output);
        assert_eq!(stdout_of(&output), "3\n", "{}", stderr);
        assert!(
            stderr.contains("No project is loaded, so only `Std` is available."),
            "{}",
            stderr
        );
    }

    /// Verifies that the REPL told to load a project that fails to load reports its errors and
    /// ends.
    #[test]
    fn test_repl_ends_where_the_project_it_is_told_to_load_fails_to_load() {
        let env = setup_test_env();
        let broken = broken_project(&env);
        let output = run_repl(
            env.path(),
            env.path(),
            &["--project", broken.to_str().unwrap()],
            "1 + 2\n",
        );
        let stderr = stderr_of(&output);
        assert!(!output.status.success(), "{}", stderr);
        assert_eq!(stdout_of(&output), "", "{}", stderr);
        assert!(stderr.contains("found `Std::String`"), "{}", stderr);
    }

    /// Verifies that a program runs in the directory the REPL was started in, even where the
    /// project is loaded from another directory, so that a relative file path is read from there.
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

    /// The input that writes `content` to the file at `path`, for a test that edits the project
    /// during a session.
    fn write_file_input(path: &Path, content: &str) -> String {
        format!(
            "write_file_string({:?}, {:?}).try(exit_with_msg(1))\n",
            path.to_str().unwrap(),
            content
        )
    }

    /// Verifies that `:reload` reads an edited project file, so that a source it adds can be
    /// imported.
    #[test]
    fn test_repl_reads_the_project_file_again_on_reload() {
        let env = setup_test_env();
        let library = env.path().join("library");
        fs::write(
            library.join("more.fix"),
            "module More;\n\ncube_volume : I64 -> I64 = |side| side * side * side;\n",
        )
        .unwrap();
        let project_file = library.join("fixproj.toml");
        let modified = fs::read_to_string(&project_file).unwrap().replace(
            "files = [\"lib.fix\"]",
            "files = [\"lib.fix\", \"more.fix\"]",
        );
        let output = run_repl(
            env.path(),
            env.path(),
            &["--project", library.to_str().unwrap()],
            &format!(
                "{}:reload\nimport More\ncube_volume(2)\n",
                write_file_input(&project_file, &modified)
            ),
        );
        assert_eq!(stdout_of(&output), "8\n", "{}", stderr_of(&output));
    }

    /// Verifies that the session compiles the sources of the project as it read them, so that an
    /// edit to a source holds from the `:reload` after it on.
    #[test]
    fn test_repl_holds_the_project_it_read_until_it_is_reloaded() {
        let env = setup_test_env();
        let library = env.path().join("library");
        let output = run_repl(
            env.path(),
            env.path(),
            &["--project", library.to_str().unwrap()],
            &format!(
                "import Geometry\n{}square_area(3)\n:reload\nsquare_area(3)\n",
                write_file_input(
                    &library.join("lib.fix"),
                    "module Geometry;\nsquare_area : I64 -> I64 = |side| side * side * 10;\n"
                )
            ),
        );
        assert_eq!(stdout_of(&output), "9\n90\n", "{}", stderr_of(&output));
    }

    /// Verifies that a source of the project renamed during a session leaves the session compiling
    /// the project as it read it, a definition and `:type` included.
    #[test]
    fn test_repl_compiles_the_project_it_read_after_a_source_is_renamed() {
        let env = setup_test_env();
        let library = env.path().join("library");
        let output = run_repl(
            env.path(),
            env.path(),
            &["--project", library.to_str().unwrap()],
            &format!(
                "import Geometry\n\
                 {:?}.borrow_c_str_io(|from| {:?}.borrow_c_str_io(|to| \
                 FFI_CALL_IO[I32 rename(Ptr, Ptr), from, to])).forget\n\
                 area : I64 = square_area(4)\n\
                 area\n\
                 :type square_area\n",
                library.join("lib.fix").to_str().unwrap(),
                library.join("renamed.fix").to_str().unwrap()
            ),
        );
        assert_eq!(
            stdout_of(&output),
            "16\nStd::I64 -> Std::I64\n",
            "{}",
            stderr_of(&output)
        );
    }

    /// Verifies that a reload whose project fails to compile leaves the session with the project it
    /// read before.
    #[test]
    fn test_repl_keeps_the_project_it_read_before_a_failed_reload() {
        let env = setup_test_env();
        let library = env.path().join("library");
        let output = run_repl(
            env.path(),
            env.path(),
            &["--project", library.to_str().unwrap()],
            &format!(
                "import Geometry\n{}:reload\nsquare_area(3)\n",
                write_file_input(
                    &library.join("lib.fix"),
                    "module Geometry;\nsquare_area : I64 -> I64 = |side| side +;\n"
                )
            ),
        );
        let stderr = stderr_of(&output);
        assert_eq!(stdout_of(&output), "9\n", "{}", stderr);
        assert!(
            stderr.contains("The project was not reloaded."),
            "{}",
            stderr
        );
    }

    /// Verifies that a reload removes a definition that no longer compiles and a definition that
    /// uses it, and keeps a definition typed after them that uses neither.
    #[test]
    fn test_repl_removes_what_no_longer_compiles_on_reload() {
        let env = setup_test_env();
        let library = env.path().join("library");
        let output = run_repl(
            env.path(),
            env.path(),
            &["--project", library.to_str().unwrap()],
            &format!(
                "import Geometry\n\
                 area : I64 -> I64 = |n| square_area(n) + 1\n\
                 twice : I64 -> I64 = |n| area(n) * 2\n\
                 kept : I64 = 5\n\
                 {}:reload\nkept\n:show\n",
                write_file_input(
                    &library.join("lib.fix"),
                    "module Geometry;\nrectangle_area : I64 -> I64 -> I64 = |w, h| w * h;\n"
                )
            ),
        );
        let stderr = stderr_of(&output);
        assert_eq!(
            stdout_of(&output),
            "5\nimport Geometry;\nkept : I64 = 5;\n",
            "{}",
            stderr
        );
        assert!(
            stderr.contains("The definition of `area` is removed."),
            "{}",
            stderr
        );
        assert!(
            stderr.contains("The definition of `twice` is removed."),
            "{}",
            stderr
        );
    }

    /// Verifies that a reload removes a definition that would refer to a value of the project in
    /// place of a definition the reload removed.
    #[test]
    fn test_repl_removes_a_definition_whose_reference_a_reload_changes() {
        let env = setup_test_env();
        let library = env.path().join("library");
        let output = run_repl(
            env.path(),
            env.path(),
            &["--project", library.to_str().unwrap()],
            &format!(
                "import Geometry\n\
                 f : I64 -> I64 = |n| square_area(n)\n\
                 y : I64 = f(3)\n\
                 {}:reload\n:show\n",
                write_file_input(
                    &library.join("lib.fix"),
                    "module Geometry;\nf : I64 -> I64 = |n| n + 1000;\n"
                )
            ),
        );
        let stderr = stderr_of(&output);
        assert_eq!(stdout_of(&output), "import Geometry;\n", "{}", stderr);
        assert!(
            stderr.contains("The definition no longer refers to the definition of `f`."),
            "{}",
            stderr
        );
    }

    /// Verifies that a reload checks an import statement beside the definitions typed before it, so
    /// that an import naming the module of one of them is kept.
    #[test]
    fn test_repl_keeps_an_import_of_a_definition_typed_before_it_on_reload() {
        let env = setup_test_env();
        let library = env.path().join("library");
        let output = run_repl(
            env.path(),
            env.path(),
            &["--project", library.to_str().unwrap()],
            &format!(
                "import Geometry\n\
                 foo : I64 = 1\n\
                 import Repl.Input3::{{foo}}\n\
                 bad : I64 = square_area(2)\n\
                 {}:reload\n:show\n",
                write_file_input(
                    &library.join("lib.fix"),
                    "module Geometry;\narea : I64 -> I64 = |s| s * s;\n"
                )
            ),
        );
        let stderr = stderr_of(&output);
        assert_eq!(
            stdout_of(&output),
            "import Geometry;\nimport Repl.Input3::{foo};\nfoo : I64 = 1;\n",
            "{}",
            stderr
        );
    }

    /// Verifies that `:reload` in a session loading no project is reported.
    #[test]
    fn test_repl_reports_a_reload_without_a_project() {
        let env = setup_test_env();
        let output = run_repl(env.path(), env.path(), &["--no-project"], ":reload\n");
        let stderr = stderr_of(&output);
        assert!(
            stderr.contains("No project is loaded, so there is nothing to reload."),
            "{}",
            stderr
        );
    }

    /// Verifies that an input cut off by the end of the standard input is reported.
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

    /// Verifies that an input defining a type or a trait alias after the global value it defines is
    /// reported and left out of the session.
    #[test]
    fn test_repl_reports_an_input_defining_a_type_or_a_trait_alias_beside_a_value() {
        let env = setup_test_env();
        let output = run_repl(
            env.path(),
            env.path(),
            &["--no-project"],
            "a : I64 = 0; type T = unbox struct { x : I64 }\n\
             b : I64 = 0; trait Shown = ToString\n\
             :show\n",
        );
        let stderr = stderr_of(&output);
        assert_eq!(stdout_of(&output), "", "{}", stderr);
        assert_eq!(
            stderr.matches("An input defines one global value.").count(),
            2,
            "{}",
            stderr
        );
    }

    /// Verifies that `:type` with no expression is reported as such, and that the session goes on.
    #[test]
    fn test_repl_reports_a_type_command_without_an_expression() {
        let env = setup_test_env();
        let output = run_repl(env.path(), env.path(), &["--no-project"], ":type\n1 + 1\n");
        let stderr = stderr_of(&output);
        assert_eq!(stdout_of(&output), "2\n", "{}", stderr);
        assert!(stderr.contains("`:type` takes an expression"), "{}", stderr);
    }

    /// Verifies that a reload whose project parses but fails to type-check leaves the session with
    /// the project it read before and with the import statements and the definitions it held.
    #[test]
    fn test_repl_keeps_what_it_held_when_the_project_reloaded_fails_to_type_check() {
        let env = setup_test_env();
        let library = env.path().join("library");
        let output = run_repl(
            env.path(),
            env.path(),
            &["--project", library.to_str().unwrap()],
            &format!(
                "import Geometry\narea : I64 = square_area(3)\n{}:reload\narea + square_area(1)\n",
                write_file_input(
                    &library.join("lib.fix"),
                    "module Geometry;\nsquare_area : I64 -> I64 = |side| side + \"a\";\n"
                )
            ),
        );
        let stderr = stderr_of(&output);
        assert_eq!(stdout_of(&output), "10\n", "{}", stderr);
        assert!(
            stderr.contains("The project was not reloaded."),
            "{}",
            stderr
        );
    }

    /// Verifies that a reload removes an import statement that no longer compiles and a definition
    /// that uses it, and keeps a definition typed after the import that does not use it.
    #[test]
    fn test_repl_removes_an_import_that_no_longer_compiles_on_reload() {
        let env = setup_test_env();
        let library = env.path().join("library");
        let output = run_repl(
            env.path(),
            env.path(),
            &["--project", library.to_str().unwrap()],
            &format!(
                "import Geometry\n\
                 area : I64 = square_area(2)\n\
                 kept : I64 = 5\n\
                 {}:reload\nkept\n:show\n",
                write_file_input(
                    &library.join("lib.fix"),
                    "module Shapes;\nsquare_area : I64 -> I64 = |side| side * side;\n"
                )
            ),
        );
        let stderr = stderr_of(&output);
        assert_eq!(stdout_of(&output), "5\nkept : I64 = 5;\n", "{}", stderr);
        assert!(
            stderr.contains("`import Geometry` is removed."),
            "{}",
            stderr
        );
        assert!(
            stderr.contains("The definition of `area` is removed."),
            "{}",
            stderr
        );
    }
}
