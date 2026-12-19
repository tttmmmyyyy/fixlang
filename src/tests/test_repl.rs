// ==================== Integration Tests ====================
// These tests drive `fix repl` with its standard input piped, the way a script would. The REPL
// reads the inputs line by line then, and writes no prompt.

#[cfg(test)]
mod integration_tests {
    use crate::tests::test_util::{copy_dir_recursive, fix_command};
    use std::fs;
    use std::io::{ErrorKind, Write};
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
        // A REPL that ends before reading its inputs, as one whose project fails to load does,
        // closes the pipe while they are written.
        match child.stdin.take().unwrap().write_all(inputs.as_bytes()) {
            Err(e) if e.kind() != ErrorKind::BrokenPipe => {
                panic!("Failed to write the inputs: {}", e)
            }
            _ => {}
        }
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

    /// Verifies that a line of the standard input is an input: an expression cut off at the end of
    /// its line is reported, and `let` bindings hold for the line they are written in alone.
    #[test]
    fn test_repl_reads_a_line_as_an_input() {
        let env = setup_test_env();
        let output = run_repl(
            env.path(),
            env.path(),
            &["--no-project"],
            "(1 +\n2\nlet x = 10; x * x\nx\n",
        );
        let stderr = stderr_of(&output);
        assert_eq!(stdout_of(&output), "2\n100\n", "{}", stderr);
        assert!(stderr.contains("1 | (1 +\n  |     ^"), "{}", stderr);
        assert!(stderr.contains("Unknown name `x`"), "{}", stderr);
    }

    /// Verifies that an input of white space and comments alone does nothing, and that the session
    /// goes on after it.
    #[test]
    fn test_repl_does_nothing_for_a_blank_input() {
        let env = setup_test_env();
        let output = run_repl(
            env.path(),
            env.path(),
            &["--no-project"],
            "\n   \n// a memo\n/* a memo */\n1 + 1\n",
        );
        let stderr = stderr_of(&output);
        assert_eq!(stdout_of(&output), "2\n", "{}", stderr);
        assert!(!stderr.contains("error"), "{}", stderr);
    }

    /// Verifies that a definition and an import statement without their `;` are reported at the
    /// end of the input and left out of the session.
    #[test]
    fn test_repl_reports_a_statement_without_its_semicolon() {
        let env = setup_test_env();
        let output = run_repl(
            env.path(),
            env.path(),
            &["--no-project"],
            "x : I64 = 1\nimport Std::{IO}\n:show\nx\n",
        );
        let stderr = stderr_of(&output);
        assert_eq!(stdout_of(&output), "", "{}", stderr);
        assert!(
            stderr.contains("1 | x : I64 = 1\n  |            ^"),
            "{}",
            stderr
        );
        assert!(
            stderr.contains("1 | import Std::{IO}\n  |                 ^"),
            "{}",
            stderr
        );
        assert!(stderr.contains("Unknown name `x`"), "{}", stderr);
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
            "sq : I64 -> I64 = |n| n * n;\n\
             f : I64 -> I64 = |n| sq(n) + 1;\n\
             sq : I64 -> I64 = |n| n * n * n;\n\
             f(3)\n\
             sq(3)\n\
             :show\n",
        );
        assert_eq!(
            stdout_of(&output),
            "10\n27\nf : I64 -> I64\nsq : I64 -> I64\n",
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
            "sq : I64 -> I64 = |n| n * n;\n\
             sq : I64 -> I64 = |n| n + \"a\";\n\
             import Nowhere;\n\
             sq(3)\n\
             :show\n",
        );
        let stderr = stderr_of(&output);
        assert_eq!(stdout_of(&output), "9\nsq : I64 -> I64\n", "{}", stderr);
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
            "a : I64 = 0; b : I64 = 41;\n:show\n",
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
            "import Std::{IO};\nsq : I64 -> I64 = |n| n * n;\n:reset\n:show\nsq(3)\n:quit\n1 + 1\n",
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
            "import Main;\nmain\nimport Geometry;\n",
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

    /// Verifies that a value whose type is not determined is reported with the error the compiler
    /// reports for a type it cannot infer, and is printed once its type is written.
    #[test]
    fn test_repl_reports_a_value_whose_type_is_not_determined() {
        let env = setup_test_env();
        let output = run_repl(
            env.path(),
            env.path(),
            &["--no-project"],
            "[]\nOption::none()\npure()\n[] : Array I64\n",
        );
        let stderr = stderr_of(&output);
        for ty in ["Std::Array #1", "() -> Std::Option #1", "() -> #1 ()"] {
            let report = format!(
                "Cannot infer the type of this expression: inferred as `{}`, but the type variable `#1` is unresolved.",
                ty
            );
            assert!(stderr.contains(&report), "{}", stderr);
        }
        assert!(!stderr.contains("cannot be evaluated"), "{}", stderr);
        assert_eq!(stdout_of(&output), "[]\n", "{}", stderr);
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
            "fact : I64 -> I64 = |n| 0;\n\
             fact : I64 -> I64 = |n| if n == 0 { 1 } else { n * fact(n - 1) };\n\
             fact(5)\n",
        );
        assert_eq!(stdout_of(&output), "120\n", "{}", stderr_of(&output));
    }

    /// Verifies that the name in the expression of a definition written without its type refers to
    /// that definition itself, even where an earlier definition of the name exists.
    #[test]
    fn test_repl_redefines_a_recursive_function_without_its_type() {
        let env = setup_test_env();
        let output = run_repl(
            env.path(),
            env.path(),
            &["--no-project"],
            "fact : I64 -> I64 = |n| 0;\n\
             fact = |n| if n == 0 { 1 } else { n * fact(n - 1) };\n\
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

    /// Verifies that a value the user defines as `repl_main` is used as typed, and the REPL gives
    /// its own entry another name.
    #[test]
    fn test_repl_names_its_entry_apart_from_a_value_typed() {
        let env = setup_test_env();
        let output = run_repl(
            env.path(),
            env.path(),
            &["--no-project"],
            "repl_main : IO () = println(\"typed\");\nrepl_main\n",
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
            "[1, 2].get_size\nn : I64 = [1].get_size;\nn + 1\n",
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
        let output = run_repl(&project, env.path(), &[], "import Lib;\nsize\n");
        let stderr = stderr_of(&output);
        assert_eq!(stdout_of(&output), "3\n", "{}", stderr);
        assert!(!stderr.contains("is deprecated"), "{}", stderr);
    }

    /// Verifies that a project with modules named as the REPL names the modules of the inputs is
    /// loaded, and that its modules and the inputs are both used.
    #[test]
    fn test_repl_loads_a_project_with_modules_named_as_the_inputs() {
        let env = setup_test_env();
        let project = env.path().join("named");
        fs::create_dir(&project).unwrap();
        fs::write(
            project.join("fixproj.toml"),
            "[general]\nname = \"named\"\nversion = \"0.1.0\"\n\n[build]\nfiles = [\"one.fix\", \"two.fix\"]\n",
        )
        .unwrap();
        fs::write(
            project.join("one.fix"),
            "module Repl.Input1;\nfirst : I64 = 1;\n",
        )
        .unwrap();
        fs::write(
            project.join("two.fix"),
            "module Repl.Input2;\nsecond : I64 = 2;\n",
        )
        .unwrap();
        let output = run_repl(
            &project,
            env.path(),
            &[],
            "import Repl.Input1;\nimport Repl.Input2;\nthree : I64 = first + second;\nthree\n",
        );
        let stderr = stderr_of(&output);
        assert_eq!(stdout_of(&output), "3\n", "{}", stderr);
    }

    /// Verifies that an import statement ending in a line comment holds for later inputs, and that
    /// `:show` writes it as typed.
    #[test]
    fn test_repl_keeps_an_import_a_line_comment_ends() {
        let env = setup_test_env();
        let output = run_repl(
            env.path(),
            env.path(),
            &["--no-project"],
            "import Std::{IO, I64, ToString}; // what the inputs use\n3\n:show\n",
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
            "import Main;\nmain\n",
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
            "main : IO () = println(\"typed\");\nmain\n",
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

    /// Verifies that `:type` reports an error, as evaluating does, for an expression whose type is
    /// known but which has a part whose type is not, such as `[].get_size`.
    #[test]
    fn test_repl_reports_an_expression_with_an_undetermined_part_given_to_the_type_command() {
        let env = setup_test_env();
        let output = run_repl(
            env.path(),
            env.path(),
            &["--no-project"],
            ":type [].get_size\n",
        );
        let stderr = stderr_of(&output);
        assert!(
            stderr.contains("Cannot infer the type of this expression"),
            "{}",
            stderr
        );
        assert_eq!(stdout_of(&output), "", "{}", stderr);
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
            "import Geometry;\nsquare_area(7)\n",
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
            "import Geometry;\nsquare_area(3)\n",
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
            "import Geometry;\nsquare_area(3)\n",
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

    /// Verifies that the REPL told to load the project of a directory that has no project file, or
    /// that does not exist, reports it and ends, and creates nothing there.
    #[test]
    fn test_repl_ends_where_the_directory_it_is_told_has_no_project() {
        let env = setup_test_env();
        let empty = env.path().join("empty");
        fs::create_dir(&empty).unwrap();
        for dir in ["empty", "nothing"] {
            let output = run_repl(env.path(), env.path(), &["--project", dir], "1 + 2\n");
            let stderr = stderr_of(&output);
            assert!(!output.status.success(), "{}", stderr);
            assert_eq!(stdout_of(&output), "", "{}", stderr);
            let report = format!(
                "There is no project in \"{0}\": \"{0}/fixproj.toml\" does not exist.",
                dir
            );
            assert!(stderr.contains(&report), "{}", stderr);
        }
        assert_eq!(fs::read_dir(&empty).unwrap().count(), 0);
        assert!(!env.path().join("nothing").exists());
    }

    /// Verifies that the REPL starts with no project where `repl_project` names a directory that
    /// has no project file, or that does not exist, and reports it without pointing at
    /// `fix check`.
    #[test]
    fn test_repl_starts_with_no_project_where_the_configured_directory_has_none() {
        let env = setup_test_env();
        let empty = env.path().join("empty");
        fs::create_dir(&empty).unwrap();
        for dir in ["empty", "nothing"] {
            fs::write(
                env.path().join(".fixconfig.toml"),
                format!("repl_project = \"{}\"\n", dir),
            )
            .unwrap();
            let output = run_repl(env.path(), env.path(), &[], "1 + 2\n");
            let stderr = stderr_of(&output);
            assert_eq!(stdout_of(&output), "3\n", "{}", stderr);
            let report = format!(
                "There is no project in \"{}\", so the REPL goes on without it.",
                env.path().join(dir).to_string_lossy()
            );
            assert!(stderr.contains(&report), "{}", stderr);
            assert!(!stderr.contains("fix check"), "{}", stderr);
        }
        assert_eq!(fs::read_dir(&empty).unwrap().count(), 0);
    }

    /// Verifies that `:reset` reports a project whose project file is gone, and keeps the project
    /// read before.
    #[test]
    fn test_repl_keeps_the_project_it_read_before_when_the_project_file_is_gone() {
        let env = setup_test_env();
        let library = env.path().join("library");
        let project_file = library.join("fixproj.toml");
        let output = run_repl(
            env.path(),
            env.path(),
            &["--project", library.to_str().unwrap()],
            &format!(
                "\"rm {}\".borrow_c_str_io(|cmd| FFI_CALL_IO[CInt system(Ptr), cmd]).forget\n\
                 :reset\nimport Geometry;\nsquare_area(3)\n",
                project_file.to_string_lossy()
            ),
        );
        let stderr = stderr_of(&output);
        assert!(!project_file.exists(), "{}", stderr);
        assert_eq!(stdout_of(&output), "9\n", "{}", stderr);
        assert!(
            stderr.contains("There is no project in ")
                && stderr.contains("the REPL goes on with the version read before."),
            "{}",
            stderr
        );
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
            "text : String = read_file_string(\"data.txt\").try(exit_with_msg(1)).unsafe_perform;\n\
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

    /// Verifies that `:reset` reads an edited project file, so that a source it adds can be
    /// imported.
    #[test]
    fn test_repl_reads_the_project_file_again_on_reset() {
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
                "{}:reset\nimport More;\ncube_volume(2)\n",
                write_file_input(&project_file, &modified)
            ),
        );
        assert_eq!(stdout_of(&output), "8\n", "{}", stderr_of(&output));
    }

    /// Verifies that the session compiles the sources of the project as it read them, so that an
    /// edit to a source holds from the `:reset` after it on.
    #[test]
    fn test_repl_holds_the_project_it_read_until_it_is_reset() {
        let env = setup_test_env();
        let library = env.path().join("library");
        let output = run_repl(
            env.path(),
            env.path(),
            &["--project", library.to_str().unwrap()],
            &format!(
                "import Geometry;\n{}square_area(3)\n:reset\nimport Geometry;\nsquare_area(3)\n",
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
                "import Geometry;\n\
                 {:?}.borrow_c_str_io(|from| {:?}.borrow_c_str_io(|to| \
                 FFI_CALL_IO[I32 rename(Ptr, Ptr), from, to])).forget\n\
                 area : I64 = square_area(4);\n\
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

    /// Verifies that a `:reset` whose project parses but fails to type-check, or fails to parse,
    /// forgets what was typed and leaves the session with the project it read before.
    #[test]
    fn test_repl_keeps_the_project_it_read_before_when_a_reset_fails_to_read_it() {
        for body in ["side +", "side + \"a\""] {
            let env = setup_test_env();
            let library = env.path().join("library");
            let output = run_repl(
                env.path(),
                env.path(),
                &["--project", library.to_str().unwrap()],
                &format!(
                    "import Geometry;\narea : I64 = 1;\n{}:reset\n:show\nimport Geometry;\nsquare_area(3)\n",
                    write_file_input(
                        &library.join("lib.fix"),
                        &format!(
                            "module Geometry;\nsquare_area : I64 -> I64 = |side| {};\n",
                            body
                        )
                    )
                ),
            );
            let stderr = stderr_of(&output);
            assert_eq!(stdout_of(&output), "9\n", "{}", stderr);
            assert!(
                stderr.contains("the REPL goes on with the version read before."),
                "{}",
                stderr
            );
        }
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
            "a : I64 = 0; type T = unbox struct { x : I64 };\n\
             b : I64 = 0; trait Shown = ToString;\n\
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

    /// Verifies that a command which takes no argument, given one, is reported and does nothing:
    /// `:q now` leaves the session running.
    #[test]
    fn test_repl_reports_an_argument_to_a_command_without_one() {
        let env = setup_test_env();
        let output = run_repl(
            env.path(),
            env.path(),
            &["--no-project"],
            "x : I64 = 1;\n:reset now\n:show x\n:q now\nx\n",
        );
        let stderr = stderr_of(&output);
        assert_eq!(stdout_of(&output), "1\n", "{}", stderr);
        for command in [":reset", ":show", ":q"] {
            assert!(
                stderr.contains(&format!("`{}` takes no argument.", command)),
                "{}",
                stderr
            );
        }
    }

    /// Verifies that a type signature alone is reported with the forms a definition takes, and that
    /// it defines nothing.
    #[test]
    fn test_repl_reports_a_type_signature_alone() {
        let env = setup_test_env();
        let output = run_repl(
            env.path(),
            env.path(),
            &["--no-project"],
            "sq : I64 -> I64;\nsq\n1\n",
        );
        let stderr = stderr_of(&output);
        assert!(
            stderr.contains(
                "Write a definition as `name = expression;` or `name : type = expression;`."
            ),
            "{}",
            stderr
        );
        assert!(stderr.contains("Unknown name `sq`."), "{}", stderr);
        assert_eq!(stdout_of(&output), "1\n", "{}", stderr);
    }

    /// Verifies that a definition written without its type takes the type `:type` gives its body,
    /// its type variables generalized, so that it is used at several types, including a type
    /// variable of a kind other than `*`.
    #[test]
    fn test_repl_infers_the_type_of_a_definition_written_without_it() {
        let env = setup_test_env();
        let output = run_repl(
            env.path(),
            env.path(),
            &["--no-project"],
            "sq = |n| n * n;\nret = |x| pure(x);\n:show\nsq(3)\nsq(1.5)\nret(4) : IO I64\n",
        );
        assert_eq!(
            stdout_of(&output),
            "sq : [a : Std::Mul] a -> a\nret : [b : Std::Monad] a -> b a\n9\n2.25\n4\n",
            "{}",
            stderr_of(&output)
        );
    }

    /// Verifies that a definition written without its type calls itself, the name in its body
    /// having the type of the body.
    #[test]
    fn test_repl_lets_a_definition_without_its_type_call_itself() {
        let env = setup_test_env();
        let output = run_repl(
            env.path(),
            env.path(),
            &["--no-project"],
            "fact = |n| if n == 0 { 1 } else { n * fact(n - 1) };\n:show\nfact(10)\n",
        );
        assert_eq!(
            stdout_of(&output),
            "fact : Std::I64 -> Std::I64\n3628800\n",
            "{}",
            stderr_of(&output)
        );
    }

    /// Verifies that a name in the body of a definition written without its type is resolved among
    /// the definition itself and the other global values by type, as in a definition whose type is
    /// written: `sum` resolves to `Std::Iterator::sum`, since the definition itself cannot take an
    /// iterator, and `to_string`, which both fit, is reported as ambiguous.
    #[test]
    fn test_repl_resolves_a_name_of_a_definition_without_its_type_among_the_globals() {
        let env = setup_test_env();
        let output = run_repl(
            env.path(),
            env.path(),
            &["--no-project"],
            "sum = |n| range(0, n).sum;
to_string = |x| x.to_string;
Input1::sum(4)
",
        );
        let stderr = stderr_of(&output);
        assert!(
            stderr.contains(
                "Name `to_string` is ambiguous: there are `Repl.Input2::to_string`, \
                 `Std::ToString::to_string`."
            ),
            "{}",
            stderr
        );
        assert_eq!(stdout_of(&output), "6\n", "{}", stderr);
        assert!(stderr.contains("sum : Std::I64 -> Std::I64"), "{}", stderr);
    }

    /// Verifies that a definition written without its type, a part of whose body has a type left
    /// undetermined, is reported as `:type` reports the body, and defines nothing.
    #[test]
    fn test_repl_reports_a_definition_whose_type_is_not_determined() {
        let env = setup_test_env();
        let output = run_repl(
            env.path(),
            env.path(),
            &["--no-project"],
            "n = [].get_size;\nn\n1\n",
        );
        let stderr = stderr_of(&output);
        assert!(
            stderr.contains("Cannot infer the type of this expression"),
            "{}",
            stderr
        );
        assert!(stderr.contains("Unknown name `n`."), "{}", stderr);
        assert_eq!(stdout_of(&output), "1\n", "{}", stderr);
    }

    /// Verifies that the type inferred for a definition reaches the types and the traits it names
    /// whatever the user imports of `Std`.
    #[test]
    fn test_repl_infers_a_type_naming_what_is_not_imported() {
        let env = setup_test_env();
        let output = run_repl(
            env.path(),
            env.path(),
            &["--no-project"],
            "import Std::{IO};\ntwo = 1 + 1;\nsq = |n| n * n;\n:show\nsq(two)\n",
        );
        assert_eq!(
            stdout_of(&output),
            "import Std::{IO};\ntwo : Std::I64\nsq : [a : Std::Mul] a -> a\n4\n",
            "{}",
            stderr_of(&output)
        );
    }

    /// Verifies that a definition is answered with its type, the type written where the definition
    /// writes one and the inferred type where it does not.
    #[test]
    fn test_repl_prints_the_type_of_a_definition() {
        let env = setup_test_env();
        let output = run_repl(
            env.path(),
            env.path(),
            &["--no-project"],
            "x : I64 = 1;\nsq = |n| n * n;\n",
        );
        let stderr = stderr_of(&output);
        assert!(stderr.contains("\nx : I64\n"), "{}", stderr);
        assert!(
            stderr.contains("\nsq : [a : Std::Mul] a -> a\n"),
            "{}",
            stderr
        );
    }

    /// Verifies that the opaque types of other values in the type inferred for a definition are
    /// declared as opaque type variables carrying their constraints, the associated types of an
    /// opaque type reduced and an opaque type brought in by a constraint declared as well, and that
    /// `:type` writes them in the same way.
    #[test]
    fn test_repl_declares_the_opaque_types_in_the_type_of_a_definition() {
        let env = setup_test_env();
        let output = run_repl(
            env.path(),
            env.path(),
            &["--no-project"],
            "xs = range(0, 4).map(|i| i * i);\n\
             zs = range(0, 2).zip(range(5, 7));\n\
             nn = range(0, 2).map(|_| range(0, 2));\n\
             :show\n\
             xs.to_array\n\
             zs.to_array\n\
             nn.map(|it| it.to_array).to_array\n\
             :type range(0, 3)\n",
        );
        assert_eq!(
            stdout_of(&output),
            "xs : [?a : Std::Iterator, Std::Iterator::Item ?a = Std::I64] ?a\n\
             zs : [?a : Std::Iterator, Std::Iterator::Item ?a = (Std::I64, Std::I64)] ?a\n\
             nn : [?a : Std::Iterator, ?b : Std::Iterator, Std::Iterator::Item ?a = ?b, \
             Std::Iterator::Item ?b = Std::I64] ?a\n\
             [0, 1, 4, 9]\n\
             [(0, 5), (1, 6)]\n\
             [[0, 1], [0, 1]]\n\
             [?a : Std::Iterator, Std::Iterator::Item ?a = Std::I64] ?a\n",
            "{}",
            stderr_of(&output)
        );
    }

    /// Verifies that `:type` and the type a definition declares write the trait constraints on an
    /// associated type of an opaque type as the signature of the value it comes from writes them,
    /// on the associated type, and that a use site asking more of it is reported with the
    /// associated type.
    #[test]
    fn test_repl_writes_a_trait_constraint_on_an_associated_type_of_an_opaque_type() {
        let env = setup_test_env();
        let output = run_repl(
            env.path(),
            env.path(),
            &["--no-project"],
            "nested : [?it : Iterator, Item ?it : Iterator, Item (Item ?it) : ToString] I64 -> ?it = |n| range(0, n).map(|k| range(0, k));\n\
             :type nested(3)\n\
             ys = nested(3);\n\
             ys.map(|it| it.map(to_string).join(\"+\")).join(\",\")\n\
             ys.map(|it| it.map(|x| x + 1).to_array).to_array\n",
        );
        let stderr = stderr_of(&output);
        assert_eq!(
            stdout_of(&output),
            "[?a : Std::Iterator, Std::Iterator::Item (Std::Iterator::Item ?a) : Std::ToString, \
             Std::Iterator::Item ?a : Std::Iterator] ?a\n\
             ,0,0+1\n",
            "{}",
            stderr
        );
        assert!(
            stderr.contains(
                "ys : [?a : Std::Iterator, Std::Iterator::Item (Std::Iterator::Item ?a) : \
                 Std::ToString, Std::Iterator::Item ?a : Std::Iterator] ?a"
            ),
            "{}",
            stderr
        );
        assert!(
            stderr.contains(
                "`Std::Iterator::Item (Std::Iterator::Item Repl.Input3::ys::?a) : Std::Add` cannot \
                 be deduced."
            ),
            "{}",
            stderr
        );
    }

    /// Verifies that an associated type of an opaque type reaching the type of a definition along
    /// two paths stays one type: the definition declares it as one opaque type variable, given by
    /// both equalities, and the two values of it compare.
    #[test]
    fn test_repl_keeps_an_associated_type_of_an_opaque_type_reached_twice_as_one_type() {
        let env = setup_test_env();
        let output = run_repl(
            env.path(),
            env.path(),
            &["--no-project"],
            "numbers : [?it : Iterator, Item ?it : ToString] I64 -> ?it = |n| range(0, n);\n\
             rep : [?it : Iterator, Item ?it = a] a -> ?it = |x| range(0, 2).map(|_| x);\n\
             rep2 : [?it : Iterator, Item ?it = a] a -> ?it = |x| range(0, 3).map(|_| x);\n\
             zs = (rep(numbers(3).advance.as_some.@1), rep2(numbers(3).advance.as_some.@1));\n\
             [zs.@0.advance.as_some.@1, zs.@1.advance.as_some.@1].map(to_string)\n",
        );
        let stderr = stderr_of(&output);
        assert!(
            stderr.contains(
                "zs : [?a : Std::Iterator, ?b : Std::Iterator, ?c : Std::ToString, \
                 Std::Iterator::Item ?a = ?c, Std::Iterator::Item ?b = ?c] (?a, ?b)"
            ),
            "{}",
            stderr
        );
        assert_eq!(stdout_of(&output), "[0, 0]\n", "{}", stderr);
    }

    /// Verifies that a definition whose type holds an associated type of an opaque type beside the
    /// opaque type keeps the two related: the element the iterator yields and the element held
    /// beside it are one type.
    #[test]
    fn test_repl_relates_an_associated_type_of_an_opaque_type_held_beside_it() {
        let env = setup_test_env();
        let output = run_repl(
            env.path(),
            env.path(),
            &["--no-project"],
            "numbers : [?it : Iterator, Item ?it : ToString] I64 -> ?it = |n| range(0, n);\n\
             w = (numbers(3), numbers(3).advance.as_some.@1);\n\
             [w.@0.advance.as_some.@1, w.@1].map(to_string)\n",
        );
        assert_eq!(stdout_of(&output), "[0, 0]\n", "{}", stderr_of(&output));
    }

    /// Verifies that a definition whose type holds a type built from an associated type of an
    /// opaque type keeps the trait constraint on that associated type inside the built type: the
    /// elements of the array the iterator yields are shown.
    #[test]
    fn test_repl_keeps_a_trait_constraint_on_an_associated_type_of_an_opaque_type_inside_a_type() {
        let env = setup_test_env();
        let output = run_repl(
            env.path(),
            env.path(),
            &["--no-project"],
            "numbers : [?it : Iterator, Item ?it : ToString] I64 -> ?it = |n| range(0, n);\n\
             arr : [?it : Iterator, Item ?it = Array a] a -> ?it = |x| range(0, 2).map(|_| [x]);\n\
             v = arr(numbers(3).advance.as_some.@1);\n\
             v.advance.as_some.@1.map(to_string)\n",
        );
        assert_eq!(stdout_of(&output), "[0]\n", "{}", stderr_of(&output));
    }

    /// Verifies that the type `:type` writes for a function asking that the elements of its
    /// argument be the hidden elements of another value keeps that request as an equality, and
    /// that a call passing other elements is rejected.
    #[test]
    fn test_repl_keeps_an_equality_with_an_associated_type_of_an_opaque_type_on_a_type_variable() {
        let env = setup_test_env();
        let output = run_repl(
            env.path(),
            env.path(),
            &["--no-project"],
            "numbers : [?it : Iterator, Item ?it : ToString] I64 -> ?it = |n| range(0, n);\n\
             :type |it| [it.advance.as_some.@1, numbers(3).advance.as_some.@1].map(to_string)\n\
             (|it| [it.advance.as_some.@1, numbers(3).advance.as_some.@1].map(to_string))(range(0, 5))\n",
        );
        let stderr = stderr_of(&output);
        assert_eq!(
            stdout_of(&output),
            "[?a : Std::ToString, a : Std::Iterator, Std::Iterator::Item a = ?a] a -> Std::Array \
             Std::String\n",
            "{}",
            stderr
        );
        assert!(
            stderr.contains(
                "`Std::I64` and `Std::Iterator::Item Repl.Input1::numbers::?it` do not match"
            ),
            "{}",
            stderr
        );
    }

    /// Verifies that, in the type inferred for a definition, each distinct application of the
    /// opaque type of a generic function to type arguments is declared as an opaque type variable
    /// whose constraints use the definition's own type variables, and that a definition built from
    /// earlier definitions written without their types declares the opaque types they bring in.
    #[test]
    fn test_repl_declares_an_opaque_type_applied_to_type_arguments() {
        let env = setup_test_env();
        let output = run_repl(
            env.path(),
            env.path(),
            &["--no-project"],
            "g = |x, y| (Array::to_iter(x), Array::to_iter(y));\n\
             h = |x| (Array::to_iter(x), Array::to_iter([1]));\n\
             w = |x, y| [Array::to_iter(x), Array::to_iter(y)];\n\
             xs = range(0, 3).map(|i| range(0, i));\n\
             ys = xs.flatten;\n\
             :show\n\
             g([1], [\"a\"]).@1.to_array\n\
             h([\"x\"]).@0.to_array\n\
             w([5], [6]).@(1).to_array\n\
             ys.to_array\n",
        );
        assert_eq!(
            stdout_of(&output),
            "g : [?a : Std::Iterator, ?b : Std::Iterator, Std::Iterator::Item ?a = a, \
             Std::Iterator::Item ?b = b] Std::Array a -> Std::Array b -> (?a, ?b)\n\
             h : [?a : Std::Iterator, ?b : Std::Iterator, Std::Iterator::Item ?a = a, \
             Std::Iterator::Item ?b = Std::I64] Std::Array a -> (?a, ?b)\n\
             w : [?a : Std::Iterator, Std::Iterator::Item ?a = a] Std::Array a -> Std::Array a -> \
             Std::Array ?a\n\
             xs : [?a : Std::Iterator, ?b : Std::Iterator, Std::Iterator::Item ?a = ?b, \
             Std::Iterator::Item ?b = Std::I64] ?a\n\
             ys : [?a : Std::Iterator, Std::Iterator::Item ?a = Std::I64] ?a\n\
             [a]\n[x]\n[6]\n[0, 0, 1]\n",
            "{}",
            stderr_of(&output)
        );
    }

    /// Verifies that an opaque type of a kind other than `*` in the type inferred for a definition
    /// is declared as an opaque type variable of that kind.
    #[test]
    fn test_repl_declares_an_opaque_type_of_a_higher_kind() {
        let env = setup_test_env();
        let app = env.path().join("app");
        let output = run_repl(
            &app,
            env.path(),
            &[],
            "import Main;\nhalf = |x| safe_div(x, 2);\nlet _ = half(8); 3\n",
        );
        let stderr = stderr_of(&output);
        assert!(
            stderr.contains("half : [?a : Std::Monad] Std::I64 -> ?a Std::I64"),
            "{}",
            stderr
        );
        assert_eq!(stdout_of(&output), "3\n", "{}", stderr);
    }

    /// Verifies that a definition written without its type declares an opaque type of another value
    /// wherever it stands in the inferred type: in an argument, where a value flows in, in the
    /// argument of an argument, where a value flows out, and in both at once, where the value the
    /// definition gives out can be passed back to it. `:type` prints the type a definition declares.
    #[test]
    fn test_repl_declares_an_opaque_type_in_an_argument() {
        let env = setup_test_env();
        let output = run_repl(
            env.path(),
            env.path(),
            &["--no-project"],
            "h = |x| [x, range(0, 3)].@size;\n\
             :type |x| [x, range(0, 3)].@size\n\
             k = |f| f(range(0, 3));\n\
             k(|it| it.to_array)\n\
             p = let r = range(0, 3); (r, |x| (if true { x } else { r }).sum);\n\
             let (it, sum) = p; sum(it)\n",
        );
        let stderr = stderr_of(&output);
        for declared in [
            "h : [?a : Std::Iterator, Std::Iterator::Item ?a = Std::I64] ?a -> Std::I64",
            "k : [?a : Std::Iterator, Std::Iterator::Item ?a = Std::I64] (?a -> a) -> a",
            "p : [?a : Std::Iterator, Std::Iterator::Item ?a = Std::I64] (?a, ?a -> Std::I64)",
        ] {
            assert!(stderr.contains(declared), "{}", stderr);
        }
        assert_eq!(
            stdout_of(&output),
            "[?a : Std::Iterator, Std::Iterator::Item ?a = Std::I64] ?a -> Std::I64\n[0, 1, 2]\n3\n",
            "{}",
            stderr
        );
    }

    /// Verifies that a definition written without its type that calls itself, and whose inferred
    /// type holds an opaque type of another value, declares that type when the value of the opaque
    /// type does not come from the recursive call.
    #[test]
    fn test_repl_lets_a_definition_calling_itself_hold_an_opaque_type() {
        let env = setup_test_env();
        let output = run_repl(
            env.path(),
            env.path(),
            &["--no-project"],
            "f = |n| if n == 0 { (0, range(0, 1)) } else { (f(n - 1).@0 + 1, range(0, n)) };\n\
             f(3).@1.to_array\n",
        );
        let stderr = stderr_of(&output);
        assert!(
            stderr.contains(
                "f : [?a : Std::Iterator, Std::Iterator::Item ?a = Std::I64] Std::I64 -> \
                 (Std::I64, ?a)"
            ),
            "{}",
            stderr
        );
        assert_eq!(stdout_of(&output), "[0, 1, 2]\n", "{}", stderr);
    }

    /// Verifies that a definition written without its type, which returns as its opaque type the
    /// value its recursive call returns, is reported with the error the same definition gets with
    /// its type written, and defines nothing.
    #[test]
    fn test_repl_reports_a_definition_giving_out_its_own_opaque_type() {
        let env = setup_test_env();
        let output = run_repl(
            env.path(),
            env.path(),
            &["--no-project"],
            "g = |n| if n == 0 { range(0, 2) } else { g(n - 1) };\ng\n",
        );
        let stderr = stderr_of(&output);
        assert!(
            stderr.contains("`Repl.Input1::g::?a` and `Std::Iterator::range::?it` do not match."),
            "{}",
            stderr
        );
        assert!(stderr.contains("Unknown name `g`."), "{}", stderr);
    }

    /// Verifies that a definition written without its type, whose inferred type breaks a rule of
    /// type signatures, is reported with the rule, and defines nothing: an opaque type variable
    /// standing only in an associated type, and an equality whose right side is an opaque type
    /// variable while its left side applies the associated type to a type variable that is not
    /// opaque.
    #[test]
    fn test_repl_reports_a_definition_whose_type_no_signature_can_declare() {
        let env = setup_test_env();
        let output = run_repl(
            env.path(),
            env.path(),
            &["--no-project"],
            "mk : [?it : Iterator] I64 -> ?it = |n| range(0, n);\n\
             y = mk(3).advance.as_some.@1;\n\
             h = |it| let x = it.advance.as_some.@1; let _ = if true { x } else { range(0, 1) }; x;\n\
             :show\n",
        );
        let stderr = stderr_of(&output);
        assert!(
            stderr.contains(
                "A type signature cannot declare the type of `y`, \
                 `[?a : Std::Iterator] Std::Iterator::Item ?a`: Type variable `?a` is not fixed \
                 by this type signature, which makes it ambiguous. NOTE: `?a` must appear outside \
                 of any associated type application."
            ),
            "{}",
            stderr
        );
        assert!(
            stderr.contains(
                "A type signature cannot declare the type of `h`, `[?a : Std::Iterator, \
                 a : Std::Iterator, Std::Iterator::Item ?a = Std::I64, Std::Iterator::Item a = ?a] \
                 a -> ?a`: The first argument of the left side of an equality \
                 constraint involving an opaque type should be an opaque type."
            ),
            "{}",
            stderr
        );
        assert_eq!(
            stdout_of(&output),
            "mk : [?it : Iterator] I64 -> ?it\n",
            "{}",
            stderr
        );
    }

    /// Verifies that an input defining a value without its type and then something more — a
    /// definition of the same name with its type, or a pragma on the value — is reported as an
    /// input defining more than one global value, and that the session goes on.
    #[test]
    fn test_repl_reports_an_untyped_definition_followed_by_more_definitions() {
        let env = setup_test_env();
        let output = run_repl(
            env.path(),
            env.path(),
            &["--no-project"],
            "f = 1; f : I64 = 2;\n\
             f = 1; DEPRECATED[f, \"x\"];\n\
             1\n",
        );
        let stderr = stderr_of(&output);
        assert_eq!(
            stderr
                .matches(
                    "An input defines one global value. Type each of the others as an input of its \
                     own."
                )
                .count(),
            2,
            "{}",
            stderr
        );
        assert_eq!(stdout_of(&output), "1\n", "{}", stderr);
    }

    /// Verifies that a definition written without its type, whose inferred type holds a generalized
    /// variable only in the arguments of an opaque type of another value, is reported as it would
    /// be with its type written, and that the session goes on.
    #[test]
    fn test_repl_reports_a_definition_whose_variable_stands_only_in_an_opaque_type() {
        let env = setup_test_env();
        let output = run_repl(
            env.path(),
            env.path(),
            &["--no-project"],
            "z = Iterator::generate([], |_| none());\n1\n",
        );
        let stderr = stderr_of(&output);
        assert!(
            stderr.contains("`#1` is the element type of `[]`."),
            "{}",
            stderr
        );
        assert_eq!(stdout_of(&output), "1\n", "{}", stderr);
    }

    /// Verifies that a definition written without its type, whose inferred type nests associated
    /// types or equates one associated type with another, declares that type with the associated
    /// types in its constraints.
    #[test]
    fn test_repl_declares_nested_and_equated_associated_types() {
        let env = setup_test_env();
        let output = run_repl(
            env.path(),
            env.path(),
            &["--no-project"],
            "e = |it| it.advance.as_some.@1.advance.map(|(_, x)| x + 1);\n\
             q = |x, y| [x.advance.as_some.@1, y.advance.as_some.@1];\n\
             e([range(0, 2), range(5, 7)].to_iter).as_some\n\
             q(range(0, 2), [7].to_iter)\n",
        );
        let stderr = stderr_of(&output);
        for declared in [
            "e : [Std::Iterator::Item a : Std::Iterator, a : Std::Iterator, \
             Std::Iterator::Item (Std::Iterator::Item a) = Std::I64] a -> Std::Option Std::I64",
            "q : [a : Std::Iterator, b : Std::Iterator, \
             Std::Iterator::Item b = Std::Iterator::Item a] a -> b -> \
             Std::Array (Std::Iterator::Item a)",
        ] {
            assert!(stderr.contains(declared), "{}", stderr);
        }
        assert_eq!(stdout_of(&output), "1\n[0, 7]\n", "{}", stderr);
    }

    /// Verifies that the type of an expression is reported as an error where a trait constraint it
    /// requires cannot be deduced under the equalities of that type: on an associated type of an
    /// opaque type that its constraints give no type, by `:type` and by a definition written
    /// without its type alike, and on the type an equality gives an associated type.
    #[test]
    fn test_repl_reports_a_constraint_undeducible_under_the_equalities_of_a_type() {
        let env = setup_test_env();
        let output = run_repl(
            env.path(),
            env.path(),
            &["--no-project"],
            "hid : [?it : Iterator] a -> ?it = |x| range(0, 3);\n\
             :type |x| hid(x).advance.map(|(_, y)| y.to_string)\n\
             g = |x| let it = hid(x); (it, it.advance.map(|(_, y)| y.to_string));\n\
             :type |it| let x = it.advance.as_some.@1; let _ = x.to_string; x(1) + 0\n\
             g\n",
        );
        let stderr = stderr_of(&output);
        assert_eq!(
            stderr
                .matches(
                    "`Std::Iterator::Item (Repl.Input1::hid::?it #1) : Std::ToString` is required \
                     in the type inference of this expression but cannot be deduced from \
                     assumptions."
                )
                .count(),
            2,
            "{}",
            stderr
        );
        assert!(
            stderr.contains(
                "`Std::I64 -> Std::I64 : Std::ToString` is required in the type inference of this \
                 expression but cannot be deduced from assumptions."
            ),
            "{}",
            stderr
        );
        assert!(stderr.contains("Unknown name `g`."), "{}", stderr);
        assert_eq!(stdout_of(&output), "", "{}", stderr);
    }

    /// Verifies that `:type` and a definition written without its type leave out of the type a
    /// trait constraint that the equalities of the type reduce to one on a type implementing the
    /// trait, as a type signature leaves it out.
    #[test]
    fn test_repl_drops_a_constraint_the_equalities_of_a_type_settle() {
        let env = setup_test_env();
        let output = run_repl(
            env.path(),
            env.path(),
            &["--no-project"],
            ":type |it| let x = it.advance.as_some.@1; let _ = x.to_string; x + 0\n\
             k = |it| let x = it.advance.as_some.@1; let _ = x.to_string; x + 0;\n\
             :show\n\
             k(range(3, 5))\n",
        );
        assert_eq!(
            stdout_of(&output),
            "[a : Std::Iterator, Std::Iterator::Item a = Std::I64] a -> Std::I64\n\
             k : [a : Std::Iterator, Std::Iterator::Item a = Std::I64] a -> Std::I64\n\
             3\n",
            "{}",
            stderr_of(&output)
        );
    }

    /// Verifies that a definition written without its type, whose inferred type equates the
    /// associated types of two type variables and applies the associated type to that type again,
    /// is declared and evaluated.
    #[test]
    fn test_repl_declares_a_type_equating_two_associated_types_applied_again() {
        let env = setup_test_env();
        let output = run_repl(
            env.path(),
            env.path(),
            &["--no-project"],
            "c = |x, y| let p = x.advance.as_some.@1; let r = y.advance.as_some.@1; \
             let _ = [p, r]; p.advance.as_some.@1;\n\
             c([range(0, 2)].to_iter, [range(3, 4)].to_iter)\n",
        );
        assert_eq!(stdout_of(&output), "0\n", "{}", stderr_of(&output));
    }

    /// Verifies that a definition written without its type is reported with an equality that cannot
    /// be deduced, written in the report's own names for type variables, when the equalities of its
    /// type reduce a constraint to one on a type whose instance states an equality.
    #[test]
    fn test_repl_reports_an_equality_an_instance_asks_for_under_the_equalities_of_a_type() {
        let env = setup_test_env();
        let output = run_repl(
            env.path(),
            env.path(),
            &["--no-project"],
            "f = |x| let e = x.advance.as_some.@1; let j : Iterator::IntersperseIterator _ _ = e; \
             (j, e.advance);\n",
        );
        let stderr = stderr_of(&output);
        assert!(
            stderr.contains(
                "`Std::Iterator::Item #1 = #2` is required in the type inference of this expression \
                 but cannot be deduced from assumptions."
            ),
            "{}",
            stderr
        );
    }

    /// Verifies that the type printed for a definition written without its type signs the kind of
    /// a type variable whose kind no trait constraint gives, so that writing the printed type back
    /// declares the same type.
    #[test]
    fn test_repl_prints_the_kind_of_a_higher_kinded_variable_of_a_definition() {
        let env = setup_test_env();
        let output = run_repl(
            env.path(),
            env.path(),
            &["--no-project"],
            "app : [f : * -> *] f I64 -> f I64 = |x| x;\n\
             p = app;\n\
             p2 : [a : *->*] a Std::I64 -> a Std::I64 = app;\n\
             p2(some(3)).as_some\n",
        );
        let stderr = stderr_of(&output);
        assert!(
            stderr.contains("p : [a : *->*] a Std::I64 -> a Std::I64"),
            "{}",
            stderr
        );
        assert_eq!(stdout_of(&output), "3\n", "{}", stderr);
    }

    /// Verifies that a trait constraint on an associated type in the type inferred for a
    /// definition is declared on that associated type.
    #[test]
    fn test_repl_declares_a_constraint_on_an_associated_type() {
        let env = setup_test_env();
        let output = run_repl(
            env.path(),
            env.path(),
            &["--no-project"],
            "s = |it| it.advance.map(|(_, x)| x.to_string);\n:show\ns(range(4, 9)).as_some\n",
        );
        assert_eq!(
            stdout_of(&output),
            "s : [Std::Iterator::Item a : Std::ToString, a : Std::Iterator] a -> \
             Std::Option Std::String\n4\n",
            "{}",
            stderr_of(&output)
        );
    }

    /// Verifies that the error for a value that cannot be evaluated writes its type as `:type`
    /// prints it.
    #[test]
    fn test_repl_reports_an_iterator_it_cannot_evaluate_by_the_type_type_prints() {
        let env = setup_test_env();
        let output = run_repl(env.path(), env.path(), &["--no-project"], "range(0, 3)\n");
        let stderr = stderr_of(&output);
        assert!(
            stderr.contains(
                "A value of type `[?a : Std::Iterator, Std::Iterator::Item ?a = Std::I64] ?a` \
                 cannot be evaluated."
            ),
            "{}",
            stderr
        );
    }

    /// Verifies that an input defining a second global value after a definition written without
    /// its type is reported and left out of the session.
    #[test]
    fn test_repl_reports_an_input_defining_a_value_after_one_written_without_its_type() {
        let env = setup_test_env();
        let output = run_repl(
            env.path(),
            env.path(),
            &["--no-project"],
            "a = 0; b : I64 = 41;\n:show\n",
        );
        let stderr = stderr_of(&output);
        assert_eq!(stdout_of(&output), "", "{}", stderr);
        assert!(
            stderr.contains("An input defines one global value."),
            "{}",
            stderr
        );
    }

    /// Verifies that the name a definition written without its type calls in its body has one type
    /// while the type is inferred, so that a call of it at `I64` fixes the type of the definition.
    #[test]
    fn test_repl_gives_a_definition_without_its_type_one_type_in_its_body() {
        let env = setup_test_env();
        let output = run_repl(
            env.path(),
            env.path(),
            &["--no-project"],
            "p = |x| if true { x } else { p(1) };\n:show\n",
        );
        assert_eq!(
            stdout_of(&output),
            "p : Std::I64 -> Std::I64\n",
            "{}",
            stderr_of(&output)
        );
    }

    /// Verifies that an opaque type standing twice in the type inferred for a definition is
    /// declared as one opaque type variable, so that the two values of that type remain of one
    /// type.
    #[test]
    fn test_repl_declares_an_opaque_type_standing_twice_as_one_variable() {
        let env = setup_test_env();
        let output = run_repl(
            env.path(),
            env.path(),
            &["--no-project"],
            "ps = (range(0, 2), range(3, 5));\n:show\n[ps.@0, ps.@1].map(to_array)\n",
        );
        assert_eq!(
            stdout_of(&output),
            "ps : [?a : Std::Iterator, Std::Iterator::Item ?a = Std::I64] (?a, ?a)\n\
             [[0, 1], [3, 4]]\n",
            "{}",
            stderr_of(&output)
        );
    }

    /// Verifies that a definition written without its type declares the equalities its type
    /// variables have to satisfy.
    #[test]
    fn test_repl_infers_the_equalities_of_the_type_of_a_definition() {
        let env = setup_test_env();
        let output = run_repl(
            env.path(),
            env.path(),
            &["--no-project"],
            "h = |it| it.advance.map(|(_, x)| (x : I64));\n:show\nh(range(4, 9)).as_some\n",
        );
        assert_eq!(
            stdout_of(&output),
            "h : [a : Std::Iterator, Std::Iterator::Item a = Std::I64] a -> Std::Option Std::I64\n\
             4\n",
            "{}",
            stderr_of(&output)
        );
    }

    /// Verifies that `:` followed by a name that is not a command is reported with a pointer to
    /// `:help`, and that the session goes on.
    #[test]
    fn test_repl_reports_a_name_that_is_not_a_command() {
        let env = setup_test_env();
        let output = run_repl(
            env.path(),
            env.path(),
            &["--no-project"],
            "x : I64 = 1;\n:foo\nx\n",
        );
        let stderr = stderr_of(&output);
        assert!(
            stderr.contains("`:foo` is not a command. Type `:help` for the commands."),
            "{}",
            stderr
        );
        assert_eq!(stdout_of(&output), "1\n", "{}", stderr);
    }

    /// Verifies that an input is parsed alone: one that closes a bracket it did not open, as an
    /// expression and after `:type`, and an import statement with a definition after it, are
    /// reported at the position typed and left out of the session.
    #[test]
    fn test_repl_parses_an_input_alone() {
        let env = setup_test_env();
        let output = run_repl(
            env.path(),
            env.path(),
            &["--no-project"],
            "\"a\") + (\"b\"\n:type 1) + (2\nimport Std::{I64}; x : I64 = 1\n:show\n",
        );
        let stderr = stderr_of(&output);
        assert_eq!(stdout_of(&output), "", "{}", stderr);
        for quoted in [
            "1 | \"a\") + (\"b\"\n  |    ^",
            "1 | 1) + (2\n  |  ^",
            "1 | import Std::{I64}; x : I64 = 1\n  |                    ^",
        ] {
            assert!(stderr.contains(quoted), "{}", stderr);
        }
    }

    /// Verifies that a `;` after an expression is reported, and that a `;;` runs the action after
    /// it.
    #[test]
    fn test_repl_reports_a_semicolon_after_an_expression() {
        let env = setup_test_env();
        let output = run_repl(
            env.path(),
            env.path(),
            &["--no-project"],
            "1 + 2;\n:type 1 + 2; // three\nprintln(\"a\");; println(\"b\")\n",
        );
        let stderr = stderr_of(&output);
        assert_eq!(stdout_of(&output), "a\nb\n", "{}", stderr);
        for quoted in ["1 | 1 + 2;\n  |      ^", "1 | 1 + 2; // three\n  |      ^"] {
            assert!(stderr.contains(quoted), "{}", stderr);
        }
    }

    /// Verifies that a definition and an import statement are read with the comments in and after
    /// them, and that `:show` writes the import statement as typed and the name and the type of
    /// each definition.
    #[test]
    fn test_repl_reads_a_statement_with_its_comments() {
        let env = setup_test_env();
        let statements = "import Std::{I64, Add, IO, ToString}; // used\n\
                          x : I64 = 1 /* a memo */ + 2;\n\
                          y : I64 = x; /* another */\n";
        let output = run_repl(
            env.path(),
            env.path(),
            &["--no-project"],
            &format!("{}:show\ny\n", statements),
        );
        let stderr = stderr_of(&output);
        assert_eq!(
            stdout_of(&output),
            "import Std::{I64, Add, IO, ToString}; // used\nx : I64\ny : I64\n3\n",
            "{}",
            stderr
        );
    }

    /// Verifies that a `*` is bound within the expression typed, so that an expression is evaluated
    /// at the type `:type` gives it.
    #[test]
    fn test_repl_binds_within_the_expression_typed() {
        let env = setup_test_env();
        let output = run_repl(
            env.path(),
            env.path(),
            &["--no-project"],
            "three : IO I64 = pure(3);\n*three + 1\n:type *three + 1\npure(*three + 1)\n",
        );
        let stderr = stderr_of(&output);
        assert_eq!(stdout_of(&output), "4\n", "{}", stderr);
        assert_eq!(
            stderr
                .matches("error: `Std::IO #1 : Std::Add` cannot be deduced.")
                .count(),
            2,
            "{}",
            stderr
        );
    }

    /// Verifies that one text is compiled anew where the import statements before it name other
    /// items of the same modules, in the sessions on one project, which share the caches.
    #[test]
    fn test_repl_compiles_one_text_anew_where_what_it_imports_differs() {
        let env = setup_test_env();
        let library = env.path().join("library");
        for (file, module, value) in [("a.fix", "A", 1), ("b.fix", "B", 2)] {
            let source = format!("module {};\nv : I64 = {};\nw : I64 = 0;\n", module, value);
            fs::write(library.join(file), source).unwrap();
        }
        let project_file = library.join("fixproj.toml");
        let modified = fs::read_to_string(&project_file)
            .unwrap()
            .replace("[\"lib.fix\"]", "[\"lib.fix\", \"a.fix\", \"b.fix\"]");
        fs::write(&project_file, modified).unwrap();
        for (inputs, expected) in [
            ("import A::{v};\nimport B::{w};\nv\n", "1\n"),
            ("import A::{w};\nimport B::{v};\nv\n", "2\n"),
        ] {
            let output = run_repl(
                env.path(),
                env.path(),
                &["--project", library.to_str().unwrap()],
                inputs,
            );
            assert_eq!(stdout_of(&output), expected, "{}", stderr_of(&output));
        }
    }

    /// Verifies that values the user defines under the names the REPL applies to an expression, and
    /// an import statement that leaves them out of `Std`, change nothing in how it is evaluated.
    #[test]
    fn test_repl_evaluates_apart_from_the_names_in_scope() {
        let env = setup_test_env();
        let output = run_repl(
            env.path(),
            env.path(),
            &["--no-project"],
            "three : IO I64 = pure(3);\n\
             action : IO () = println(\"ran\");\n\
             println : I64 = 1;\nbind : I64 = 1;\nto_string : I64 = 1;\nforget : I64 = 1;\n\
             import Std::{I64, String};\n\
             40 + 2\nthree\naction\n\"text\"\n",
        );
        assert_eq!(
            stdout_of(&output),
            "42\n3\nran\ntext\n",
            "{}",
            stderr_of(&output)
        );
    }

    /// Verifies that the names the REPL writes into the program around an expression stay out of
    /// the names the expression reaches: with an import statement that leaves `to_string` out of
    /// `Std`, the expression `to_string(5)`, which the REPL prints through `to_string`, is reported
    /// as naming nothing.
    #[test]
    fn test_repl_keeps_the_names_it_writes_out_of_the_expression() {
        let env = setup_test_env();
        let output = run_repl(
            env.path(),
            env.path(),
            &["--no-project"],
            "import Std::{I64, String, IO};\nto_string(5)\n1 + 1\n",
        );
        let stderr = stderr_of(&output);
        assert!(stderr.contains("Unknown name `to_string`."), "{}", stderr);
        assert_eq!(stdout_of(&output), "2\n", "{}", stderr);
    }

    /// Verifies that a program a signal ends has the signal reported, and that the session goes on.
    #[test]
    fn test_repl_reports_the_signal_that_ends_a_program() {
        let env = setup_test_env();
        let output = run_repl(
            env.path(),
            env.path(),
            &["--no-project"],
            "println(undefined(\"reached\"))\n1 + 1\n",
        );
        let stderr = stderr_of(&output);
        assert!(
            stderr.contains("The program ended with signal: 6 (SIGABRT)"),
            "{}",
            stderr
        );
        assert_eq!(stdout_of(&output), "2\n", "{}", stderr);
    }

    /// Verifies that an `IOFail` value is reported as a value that cannot be evaluated, and is not
    /// run.
    #[test]
    fn test_repl_does_not_run_an_iofail_value() {
        let env = setup_test_env();
        let output = run_repl(
            env.path(),
            env.path(),
            &["--no-project"],
            "lift(println(\"ran\")) : IOFail ()\n",
        );
        let stderr = stderr_of(&output);
        assert_eq!(stdout_of(&output), "", "{}", stderr);
        assert!(
            stderr.contains("A value of type `Std::IO::IOFail ()` cannot be evaluated"),
            "{}",
            stderr
        );
    }

    /// Verifies that the REPL started outside a project, with no `repl_project`, starts with no
    /// project and shows how to write `repl_project`.
    #[test]
    fn test_repl_shows_how_to_name_a_project_where_none_is_configured() {
        let env = setup_test_env();
        let elsewhere = env.path().join("elsewhere");
        fs::create_dir(&elsewhere).unwrap();
        let output = run_repl(&elsewhere, env.path(), &[], "1 + 2\n");
        let stderr = stderr_of(&output);
        assert_eq!(stdout_of(&output), "3\n", "{}", stderr);
        assert!(
            stderr
                .lines()
                .any(|line| line.starts_with("HINT:") && line.contains("repl_project")),
            "{}",
            stderr
        );
    }

    /// Verifies that the REPL keeps its build files out of the directory it was started in, with a
    /// project loaded from another directory and with no project.
    #[test]
    fn test_repl_creates_nothing_in_the_directory_it_was_started_in() {
        let env = setup_test_env();
        let library = env.path().join("library");
        let elsewhere = env.path().join("elsewhere");
        fs::create_dir(&elsewhere).unwrap();
        for args in [
            vec!["--project", library.to_str().unwrap()],
            vec!["--no-project"],
        ] {
            let output = run_repl(&elsewhere, env.path(), &args, "1 + 2\n");
            assert_eq!(stdout_of(&output), "3\n", "{}", stderr_of(&output));
            assert_eq!(fs::read_dir(&elsewhere).unwrap().count(), 0, "{:?}", args);
        }
    }

    /// Verifies that `:type` prints the equalities a type variable of the type has to satisfy.
    #[test]
    fn test_repl_prints_the_equalities_of_a_type() {
        let env = setup_test_env();
        let output = run_repl(
            env.path(),
            env.path(),
            &["--no-project"],
            ":type |it| it.advance.map(|(_, x)| x + 1)\n",
        );
        assert!(
            stdout_of(&output).contains("Std::Iterator::Item a = Std::I64"),
            "{}",
            stderr_of(&output)
        );
    }
}
