use crate::commands::build::build;
use crate::configuration::{Configuration, OutputFileType};
use crate::constants::{DOT_FIXLANG, RUN_PATH};
use crate::error::{panic_if_err, panic_with_msg, Errors};
use crate::project_fs::remove_inside_dot_fixlang;
use rand::{thread_rng, Rng};
use std::fs;
use std::io;
use std::mem;
use std::path::{Path, PathBuf};
use std::process::{self, ExitStatus, Output, Stdio};

/// Builds the program as an executable under `RUN_PATH` and runs it, passing it the arguments
/// `config.run_program_args` carries. The executable is then moved to the path
/// `config.out_file_path` names, and removed when the settings name no path.
///
/// # Arguments
///
/// * `inherit_streams` - Hands the program the standard streams of the `fix` process, so that it
///   reads from the terminal and writes to it as it runs. Otherwise its output is collected into
///   the returned `Output`.
///
/// # Returns
///
/// The outer result reports what went wrong while building the program, and the inner one what
/// went wrong while starting the built executable.
pub fn run(
    config: Configuration,
    inherit_streams: bool,
) -> Result<Result<Output, io::Error>, Errors> {
    with_temporary_executable(config, |config, exec_path| {
        let mut com = config.program_run_command(exec_path)?;
        for arg in &config.run_program_args {
            com.arg(arg);
        }
        if inherit_streams {
            com.stdout(Stdio::inherit())
                .stdin(Stdio::inherit())
                .stderr(Stdio::inherit());
        }
        Ok(com.output())
    })
}

/// Builds the program as `run` does, without running it. The executable is then moved to the path
/// `config.out_file_path` names, and removed when the settings name no path.
pub fn build_executable(config: Configuration) -> Result<(), Errors> {
    with_temporary_executable(config, |_config, _exec_path| Ok(()))
}

/// Builds the program as an executable under `RUN_PATH` and hands `use_executable` the settings it
/// was built with and its path. The executable is then moved to the path `config.out_file_path`
/// names, and removed when the settings name no path.
pub fn with_temporary_executable<T>(
    mut config: Configuration,
    use_executable: impl FnOnce(&Configuration, &Path) -> Result<T, Errors>,
) -> Result<T, Errors> {
    // The kind of the output file describes what `fix build` produces, so the settings that name a
    // dynamic library reach `fix build` alone (`ProjectFile::set_config`, `set_config_from_args`).
    // A shared object put here would be handed to the operating system as a program to execute.
    assert!(
        matches!(config.output_file_type, OutputFileType::Executable),
        "a run builds an executable, which is what it then runs"
    );

    fs::create_dir_all(DOT_FIXLANG)
        .expect(format!("Failed to create \"{}\" directory.", DOT_FIXLANG).as_str());
    fs::create_dir_all(RUN_PATH)
        .expect(format!("Failed to create \"{}\" directory.", RUN_PATH).as_str());

    // For parallel execution, use different file name for each execution.
    let exec_path = PathBuf::from(RUN_PATH).join(format!("a{}.out", thread_rng().gen::<u64>()));
    let user_specified_out_path = mem::replace(&mut config.out_file_path, Some(exec_path.clone()));

    config.validate_run_settings()?;

    // Build executable file.
    build(&mut config)?;

    let result = use_executable(&config, &exec_path);

    // Clean up the temporary executable file.
    match user_specified_out_path {
        Some(out_path) => {
            // Move the temporary executable file to the specified output file.
            if let Err(e) = fs::rename(&exec_path, &out_path) {
                let _ = remove_inside_dot_fixlang(&exec_path); // Ignore the error.
                panic_with_msg(&format!(
                    "Failed to rename \"{}\" to \"{}\": {}",
                    exec_path.display(),
                    out_path.display(),
                    e
                ));
            }
        }
        None => {
            // If the output file is not specified, remove the temporary executable file.
            let _ = remove_inside_dot_fixlang(&exec_path); // Ignore the error.
        }
    }

    result
}

/// Builds the program, runs it with the terminal's streams attached, and exits the `fix` process
/// with the status the program returned. A program that a signal ends aborts `fix` instead.
pub fn run_command(config: &Configuration) {
    let output = run(config.clone(), true);
    let output = panic_if_err(output);

    if let Err(e) = output {
        panic_with_msg(&program_run_failure_report(&e));
    }
    let output = output.unwrap();

    match output.status.code() {
        Some(code) => process::exit(code),
        None => panic_with_msg(&program_end_report(output.status)),
    }
}

/// The sentence reporting that a program ended with `status`, a status other than success.
///
/// # Examples
/// The exit status 3 gives `The program ended with exit status: 3.`, and the signal 11 gives
/// `The program ended with signal: 11 (SIGSEGV).`
pub fn program_end_report(status: ExitStatus) -> String {
    format!("The program ended with {}.", status)
}

/// The message reporting that a built program could not be run, with `error`, the error the
/// attempt to start it gave.
pub fn program_run_failure_report(error: &io::Error) -> String {
    format!("Failed to run the program: {}", error)
}
