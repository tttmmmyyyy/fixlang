use crate::commands::build::build;
use crate::configuration::{Configuration, OutputFileType, WasmOutput};
use crate::constants::{DOT_FIXLANG, RUN_PATH};
use crate::error::{panic_if_err, panic_with_msg, Errors};
use crate::project_fs::{remove_inside_dot_fixlang, replace_file};
use crate::target_triple::BuildTarget;
use rand::{thread_rng, Rng};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{self, Command, ExitStatus, Output, Stdio};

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
    mut config: Configuration,
    inherit_streams: bool,
) -> Result<Result<Output, io::Error>, Errors> {
    let user_specified_out_path = config.out_file_path.take();
    let executable = TemporaryExecutable::build(config, user_specified_out_path.as_deref())?;
    let config = executable.config();
    let mut com = executable.command()?;
    for arg in &config.run_program_args {
        com.arg(arg);
    }
    if inherit_streams {
        com.stdout(Stdio::inherit())
            .stdin(Stdio::inherit())
            .stderr(Stdio::inherit());
    }
    let output = com.output();
    if let Some(out_path) = user_specified_out_path {
        executable.keep_at(&out_path);
    }
    Ok(output)
}

/// The `package.json` put in `RUN_PATH`. Node reads a JavaScript file as a CommonJS script or as an
/// ES module by the nearest `package.json` above it. The JavaScript of a program built for
/// WebAssembly is a CommonJS script, and the project the program is built in may be a package of ES
/// modules.
const RUN_PACKAGE_JSON: &str = "{\"type\": \"commonjs\"}\n";

/// Writes `RUN_PACKAGE_JSON` in `RUN_PATH`, which has to exist.
fn write_run_package_json() -> Result<(), Errors> {
    let path = PathBuf::from(RUN_PATH).join("package.json");
    replace_file(&path, |tmp_path| fs::write(tmp_path, RUN_PACKAGE_JSON))
        .map_err(|e| Errors::from_msg(format!("Failed to write \"{}\": {}", path.display(), e)))
}

/// An executable built in a directory of its own under `RUN_PATH`, which is removed when the value
/// is dropped. The directory stays when it holds something else the build was asked to write, such
/// as the LLVM IR of `--emit-llvm`.
pub struct TemporaryExecutable {
    /// The settings the executable was built with, whose output path is the executable, inside
    /// `dir`.
    config: Configuration,
    /// The directory the build wrote into: the files of the executable, and what else the settings
    /// have the build write beside its output.
    dir: PathBuf,
}

impl TemporaryExecutable {
    /// Builds the program `config` describes as an executable in a new directory under `RUN_PATH`,
    /// so that builds running at the same time write different files.
    ///
    /// # Arguments
    /// * `kept_at` — the path `keep_at` will move the executable to, if it is to be kept. The
    ///   executable is built under its file name. A program built for WebAssembly is several files,
    ///   and its JavaScript names the `.wasm` file it loads, so the files are built under the names
    ///   they keep.
    ///
    /// A program built for WebAssembly is run by Node, so it is built as `WasmOutput::Node`
    /// whatever kind the settings name for `fix build`.
    pub fn build(mut config: Configuration, kept_at: Option<&Path>) -> Result<Self, Errors> {
        // The kind of the output file describes what `fix build` produces, so the settings that name
        // a dynamic library reach `fix build` alone (`ProjectFile::set_config`,
        // `set_config_from_args`). A shared object put here would be handed to the operating system
        // as a program to execute.
        assert!(
            matches!(config.output_file_type, OutputFileType::Executable),
            "a run builds an executable, which is what it then runs"
        );

        fs::create_dir_all(DOT_FIXLANG)
            .expect(format!("Failed to create \"{}\" directory.", DOT_FIXLANG).as_str());
        let dir = PathBuf::from(RUN_PATH).join(format!("a{}", thread_rng().gen::<u64>()));
        fs::create_dir_all(&dir)
            .expect(format!("Failed to create \"{}\" directory.", dir.display()).as_str());

        if config.target() == BuildTarget::Wasm32Emscripten {
            config.wasm_output = Some(WasmOutput::Node);
            write_run_package_json()?;
        }
        let name = match kept_at.and_then(|path| path.file_name()) {
            Some(name) => PathBuf::from(name),
            None => PathBuf::from(config.default_output_file_name()),
        };
        config.out_file_path = Some(dir.join(name));
        // The value is made before the build, so that dropping it removes what a failed build left.
        let executable = TemporaryExecutable { config, dir };
        executable.config.validate_run_settings()?;
        build(&executable.config)?;
        Ok(executable)
    }

    /// The settings the executable was built with.
    pub fn config(&self) -> &Configuration {
        &self.config
    }

    /// The path of the executable.
    fn path(&self) -> &Path {
        self.config
            .out_file_path
            .as_deref()
            .expect("`build` names the path of the executable")
    }

    /// The command that runs the executable with the run settings it was built with, from any
    /// directory.
    pub fn command(&self) -> Result<Command, Errors> {
        self.config
            .program_run_command(&self.config.compilation_directory.join(self.path()))
    }

    /// Moves the files of the executable to `out_path`, where they stay. `out_path` has the file
    /// name of the `kept_at` given to `build`.
    pub fn keep_at(self, out_path: &Path) {
        assert_eq!(
            self.path().file_name(),
            out_path.file_name(),
            "an executable is kept under the file name it was built under"
        );
        let sources = self.config.output_files(self.path());
        let destinations = self.config.output_files(out_path);
        for (source, destination) in sources.iter().zip(&destinations) {
            if let Err(e) = fs::rename(source, destination) {
                panic_with_msg(&format!(
                    "Failed to rename \"{}\" to \"{}\": {}",
                    source.display(),
                    destination.display(),
                    e
                ));
            }
        }
    }
}

impl Drop for TemporaryExecutable {
    fn drop(&mut self) {
        // The errors are ignored: a file that was moved away or never written is missing, and a
        // directory that holds something else is to stay.
        for file in self.config.output_files(self.path()) {
            let _ = remove_inside_dot_fixlang(&file);
        }
        let _ = fs::remove_dir(&self.dir);
    }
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
