#[cfg(unix)]
mod tests {
    use crate::{
        commands::run::run,
        configuration::Configuration,
        error::panic_if_err,
        misc::save_temporary_source,
        tests::test_util::{fix_command, SIGABRT},
    };
    use std::fs;
    use std::os::unix::process::ExitStatusExt;
    use tempfile::TempDir;

    #[test]
    fn test_signal_number_on_abort() {
        // A Fix program that calls `undefined`, which aborts the program.
        let source = r#"
            module Main;
            main : IO ();
            main = println(undefined("reached"));
        "#;
        let src = match save_temporary_source(source, "test_signal") {
            Ok(src) => src,
            Err(e) => panic!("Failed to save temporary source: {}", e),
        };
        let mut config = Configuration::develop_mode();
        config.add_user_source_file(src.file_path);
        let res = panic_if_err(run(config, false));
        let output = res.expect("Failed to run the program");

        // The process should have been terminated by a signal, so code() should be None.
        assert!(
            output.status.code().is_none(),
            "Expected process to be terminated by signal, but got exit code: {:?}",
            output.status.code()
        );

        // The signal should be SIGABRT.
        let signal = output.status.signal();
        assert_eq!(
            signal,
            Some(SIGABRT),
            "Expected SIGABRT, but got signal: {:?}",
            signal
        );
    }

    /// Verifies that `fix run` reports a program a signal ends with the signal, in the wording
    /// `fix test` uses.
    #[test]
    fn test_fix_run_reports_a_program_a_signal_ends() {
        let temp = TempDir::new().unwrap();
        fs::write(
            temp.path().join("main.fix"),
            "module Main;\n\nmain : IO ();\nmain = println(undefined(\"reached\"));\n",
        )
        .unwrap();
        let output = fix_command()
            .args(["run", "--file", "main.fix"])
            .current_dir(temp.path())
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            stderr.contains("The program ended with signal: 6 (SIGABRT)"),
            "{}",
            stderr
        );
    }
}
