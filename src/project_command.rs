//! The commands a project file lists to run in its project directory: the `preliminary_commands`,
//! run before compilation, and the `cleanup_commands`, run by `fix clean`.

use crate::{
    constants::PRELIMINARY_BUILD_LD_FLAGS, error::Errors, misc::split_string_by_unquoted_spaces,
};
use serde::de::Error as _;
use serde::de::{SeqAccess, Visitor};
use serde::{Deserialize, Deserializer};
use std::fmt;
use std::io;
use std::path::PathBuf;
use std::process::Command;

/// A command as a project file writes it: the program to run, followed by its arguments.
///
/// Reading one from a project file rejects an empty array, so a value holds at least the program.
#[derive(Clone)]
pub struct CommandLine(Vec<String>);

impl<'de> Deserialize<'de> for CommandLine {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        // The array is read through a visitor so that the error for an empty one is raised while
        // that array is read, which is what makes the error point at it.
        struct CommandLineVisitor;
        impl<'de> Visitor<'de> for CommandLineVisitor {
            type Value = CommandLine;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(f, "an array of the program to run and its arguments")
            }
            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<CommandLine, A::Error> {
                let mut argv = vec![];
                while let Some(arg) = seq.next_element::<String>()? {
                    argv.push(arg);
                }
                if argv.is_empty() {
                    return Err(A::Error::custom(
                        "a command is empty.\nHINT: Write the program to run followed by its arguments, as in `[\"make\", \"lib.o\"]`.",
                    ));
                }
                Ok(CommandLine(argv))
            }
        }
        deserializer.deserialize_seq(CommandLineVisitor)
    }
}

/// The command as it is shown in a message: its program and arguments joined by spaces.
impl fmt::Display for CommandLine {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0.join(" "))
    }
}

/// A command a project file lists, one argv of its `preliminary_commands` or `cleanup_commands`.
#[derive(Clone)]
pub struct ProjectCommand {
    /// Absolute path of the directory of the project that lists the command, where it runs.
    work_dir: PathBuf,
    /// The program to run and its arguments.
    command: CommandLine,
}

impl ProjectCommand {
    /// The command `command`, to run in `work_dir`, the absolute path of its project directory.
    pub fn new(work_dir: PathBuf, command: CommandLine) -> Self {
        ProjectCommand { work_dir, command }
    }

    /// Runs this command to completion. Fails when the process does not start or exits with a
    /// nonzero status.
    pub fn run(&self) -> Result<(), Errors> {
        let status = self.process().status().map_err(|e| self.run_failure(e))?;
        if !status.success() {
            return Err(Errors::from_msg(format!(
                "Command \"{}\" failed with exit code {}.",
                self.command,
                status.code().unwrap_or(-1)
            )));
        }
        Ok(())
    }

    /// Runs this command to completion, and returns the linker flags its standard output gives on
    /// `fix.ld_flags=...` lines. Fails when the process does not start or exits with a nonzero
    /// status.
    ///
    /// # Examples
    /// A command printing `fix.ld_flags=-L/opt/lib -lfoo` returns `["-L/opt/lib", "-lfoo"]`.
    pub fn run_reading_ld_flags(&self) -> Result<Vec<String>, Errors> {
        self.run()?;

        // Run the command a second time to read its standard output.
        let output = self.process().output().map_err(|e| self.run_failure(e))?;

        let stdout = String::from_utf8_lossy(&output.stdout);
        Ok(stdout
            .lines()
            .filter_map(|line| line.strip_prefix(PRELIMINARY_BUILD_LD_FLAGS))
            .flat_map(|flags| split_string_by_unquoted_spaces(flags.trim()))
            .collect())
    }

    /// The process this command starts, in its project directory.
    fn process(&self) -> Command {
        let mut process = Command::new(&self.command.0[0]);
        process
            .args(&self.command.0[1..])
            .current_dir(&self.work_dir);
        process
    }

    /// The error reporting that this command failed to start, with the cause `e`.
    fn run_failure(&self, e: io::Error) -> Errors {
        Errors::from_msg(format!(
            "Failed to run command \"{}\": {:?}",
            self.command, e
        ))
    }
}
