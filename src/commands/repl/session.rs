//! The state a REPL session builds up, and the programs it assembles from it.
//!
//! Each input is compiled as a module of its own, `Repl.Input<n>`, assembled around the text the
//! user typed. A module imports, by name, the newest definition of each name the session holds,
//! from the module that defines it. A definition typed again under a name already defined is the
//! newest from then on, and the modules typed before it keep importing the one they were compiled
//! against.

use crate::ast::name::{FullName, Name};
use crate::ast::program::{BodyLocation, Program};
use crate::ast::types::Scheme;
use crate::commands::run::with_temporary_executable;
use crate::configuration::{
    Configuration, DiagnosticsConfig, FixOptimizationLevel, GeneratedSources, SubCommand,
};
use crate::constants::PROJECT_FILE_PATH;
use crate::elaboration::elaborate_via_config;
use crate::error::{Error, Errors};
use crate::fixstd::stdlib::make_std_mod;
use crate::misc::{save_assembled_source, save_temporary_source, Map, Set};
use crate::parse::lexer::{lex_tokens, LexTokenKind};
use crate::parse::parser::{parse_file_path, ModuleRenaming};
use crate::parse::sourcefile::{LineOrigin, SourceFile, SourceOrigin};
use std::fs;
use std::iter;
use std::mem;
#[cfg(unix)]
use std::os::unix::process::ExitStatusExt;
use std::path::PathBuf;
use std::process::{ExitStatus, Stdio};
use std::sync::Arc;
use std::time::SystemTime;

/// The prefix of the names of the modules a session compiles what the user typed as.
const REPL_MODULE_PREFIX: &str = "Repl.Input";

/// The name of the value a program of the session runs. Where a value the program can see already
/// has this name, the value takes the first name not taken among this name with `1`, `2`, ...
/// appended.
const ENTRY_NAME: &str = "repl_main";

/// The sources a build of the REPL compiles beside the program's own: the module of each
/// definition the session holds, and the module of the input being compiled.
#[derive(Clone)]
pub struct ReplBuild {
    /// The modules of the definitions the session holds, in the order they were typed.
    definitions: Vec<SourceFile>,
    /// The module of the input being compiled.
    input: SourceFile,
    /// The value the program runs, which the input's module defines, for a build that runs one.
    entry: Option<FullName>,
}

impl ReplBuild {
    /// The sources the build adds to the program. Each declares the name it is compiled under.
    pub fn sources(&self) -> Vec<(SourceFile, Option<ModuleRenaming>)> {
        self.definitions
            .iter()
            .chain(iter::once(&self.input))
            .map(|source| (source.clone(), None))
            .collect()
    }

    /// The value the program runs, for a build that runs one.
    pub fn entry(&self) -> Option<FullName> {
        self.entry.clone()
    }

    /// Whether the build reports the warning `warning`: one in the input being compiled. The
    /// warnings of a definition were reported when it was typed.
    pub fn reports_warning(&self, warning: &Error) -> bool {
        warning
            .srcs
            .iter()
            .any(|(_, span)| span.input == self.input)
    }
}

/// A global value definition the user typed.
struct Definition {
    /// The name it defines.
    name: Name,
    /// The name of the module it is compiled in.
    module: Name,
    /// What the user typed, without the `;` that ends it.
    text: String,
    /// The source of the module it is compiled in.
    source: SourceFile,
}

/// The program a session builds to evaluate an expression, by what it does with the value.
#[derive(Clone, Copy)]
enum Evaluation {
    /// Prints the value.
    Print,
    /// Runs the value, an `IO ()`, or an `IO a` that leaves `a` free.
    Run,
    /// Runs the value, an `IO` action, and prints its result.
    RunAndPrint,
    /// Runs the value, an `IO` action, and drops its result.
    RunAndForget,
}

impl Evaluation {
    /// The text written before and after the expression, which together make it the body of an
    /// `IO ()`.
    fn wrapping(self) -> (&'static str, &'static str) {
        match self {
            Evaluation::Print => ("::Std::IO::println(::Std::ToString::to_string(", "))"),
            Evaluation::Run => ("(", ")"),
            Evaluation::RunAndPrint => (
                "::Std::Monad::bind(|repl_value| \
                 ::Std::IO::println(::Std::ToString::to_string(repl_value)), (",
                "))",
            ),
            Evaluation::RunAndForget => ("::Std::Functor::forget(", ")"),
        }
    }
}

/// What a session holds between the inputs.
pub struct Session {
    /// Whether the session loads the project in the current directory.
    loads_project: bool,
    /// The configuration every build of the session starts from: the settings of the project the
    /// session loaded, at the optimization level the user chose.
    base_config: Configuration,
    /// The modification time the project file had when `base_config` was read from it.
    project_file_modified: Option<SystemTime>,
    /// The names of the values `Std` declares.
    std_value_names: Set<Name>,
    /// The directory the programs the session runs are run in: the one the REPL was started in.
    run_dir: PathBuf,
    /// The import statements typed so far, in order, each without the `;` that ends it.
    imports: Vec<String>,
    /// Every definition typed so far, in order, the ones a later definition of the same name hides
    /// included.
    definitions: Vec<Definition>,
    /// The number the module of the next input is named after.
    next_input: usize,
}

impl Session {
    /// A session holding nothing yet, which builds at `opt_level` the project in the current
    /// directory where `loads_project` holds, and runs the programs it builds in `run_dir`.
    pub fn new(
        loads_project: bool,
        opt_level: FixOptimizationLevel,
        run_dir: PathBuf,
    ) -> Result<Session, Errors> {
        let (mut base_config, project_file_modified) = read_base_config(loads_project)?;
        base_config.set_fix_opt_level(opt_level);
        let std_value_names = value_names(&make_std_mod(&base_config)?);
        Ok(Session {
            loads_project,
            base_config,
            project_file_modified,
            std_value_names,
            run_dir,
            imports: vec![],
            definitions: vec![],
            next_input: 1,
        })
    }

    /// Reads the project file again where it was modified since it was read, keeping the
    /// optimization level the user chose. Every build reads the sources of the project anew.
    pub fn read_project_file_if_modified(&mut self) -> Result<(), Errors> {
        if !self.loads_project || project_file_modified()? == self.project_file_modified {
            return Ok(());
        }
        let (mut config, modified) = read_base_config(true)?;
        config.set_fix_opt_level(self.base_config.fix_opt_level());
        self.base_config = config;
        self.project_file_modified = modified;
        Ok(())
    }

    /// Builds the programs from here on at `level`.
    pub fn set_opt_level(&mut self, level: FixOptimizationLevel) {
        self.base_config.set_fix_opt_level(level);
    }

    /// Forgets every import statement and definition typed so far.
    pub fn reset(&mut self) {
        self.imports.clear();
        self.definitions.clear();
    }

    /// The import statements and the definitions a new input sees, as source text, one per line.
    pub fn visible_source(&self) -> String {
        let visible = self.visible_definitions(None);
        self.imports
            .iter()
            .chain(
                self.definitions
                    .iter()
                    .enumerate()
                    .filter(|(index, definition)| visible.get(&definition.name) == Some(index))
                    .map(|(_, definition)| &definition.text),
            )
            .map(|statement| ended_by_semicolon(statement))
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// Evaluates the expression `text`: prints its value where its type implements `ToString`,
    /// and runs it where it is an `IO` action, printing the result where the result's type
    /// implements `ToString` and is not `()`. Any other value is reported as an error.
    ///
    /// The program printing the value is built first, which is what most inputs ask for. Where it
    /// fails to build, the type of the expression decides what is done next.
    pub fn evaluate(&mut self, text: &str) -> Result<(), Errors> {
        let print_module = self.assemble_evaluation(text, Evaluation::Print)?;
        let print_errors = match self.build_and_run(&print_module) {
            Ok(()) => return Ok(()),
            Err(errors) => errors,
        };
        let scheme = self.type_of(text)?;
        if scheme.ty.is_io() {
            let result_ty = scheme.ty.collect_type_arguments().pop().unwrap();
            if result_ty.is_unit() || result_ty.is_tyvar() {
                let run_module = self.assemble_evaluation(text, Evaluation::Run)?;
                return self.build_and_run(&run_module);
            }
            let run_module = self.assemble_evaluation(text, Evaluation::RunAndPrint)?;
            return match self.build_and_run(&run_module) {
                Ok(()) => Ok(()),
                Err(_) if !self.type_checks(&run_module) => {
                    let run_module = self.assemble_evaluation(text, Evaluation::RunAndForget)?;
                    self.build_and_run(&run_module)
                }
                Err(errors) => Err(errors),
            };
        }
        if self.type_checks(&print_module) {
            return Err(print_errors);
        }
        Err(Errors::from_msg(format!(
            "A value of type `{}` cannot be evaluated. Only an `IO` action or a value whose type \
             implements `ToString` can be evaluated.",
            scheme.to_string_normalize()
        )))
    }

    /// The scheme of the expression `text`, with every type variable it leaves generalized.
    pub fn type_of(&mut self, text: &str) -> Result<Arc<Scheme>, Errors> {
        let assembled = self.assemble_evaluation(text, Evaluation::Run)?;
        // The inference ignores the declared type of the entry, whose body is the expression, so
        // the program is elaborated with no body checked.
        let program = self.elaborate(&assembled, vec![])?;
        let entry_loc = BodyLocation {
            val_name: assembled.entry().unwrap(),
            impl_idx: None,
        };
        let typechecker = program.create_typechecker(&self.config_of(&assembled, SubCommand::Run));
        program.infer_body_scheme(
            &entry_loc,
            &program.create_name_resolution_env(),
            &typechecker,
        )
    }

    /// Checks the definition `text` of `name` and adds it to the session, where it hides any
    /// definition of `name` typed before it.
    ///
    /// The module of the definition imports none of the earlier definitions of `name`, so that a
    /// use of `name` in `text` is the definition itself, as in a Fix source.
    pub fn define(&mut self, name: &Name, text: &str) -> Result<(), Errors> {
        let assembled = self.assemble(text, Some(name), "", &[";"], None)?;
        self.check(&assembled)?;
        self.definitions.push(Definition {
            name: name.clone(),
            module: assembled.module,
            text: text.to_string(),
            source: assembled.source,
        });
        Ok(())
    }

    /// Checks the import statement `text` and adds it to the session.
    pub fn import(&mut self, text: &str) -> Result<(), Errors> {
        // A module imports its own namespace, which has to hold an entity, so the module checked
        // defines the entry beside the import.
        let entry = self.entry_name()?;
        let entry_definition = format!("{} : ::Std::IO () = ::Std::Monad::pure();", entry);
        let assembled = self.assemble(text, None, "", &[";", &entry_definition], Some(entry))?;
        self.check(&assembled)?;
        self.imports.push(text.to_string());
        Ok(())
    }

    /// For each name a definition of the session defines, other than `hidden`, the index in
    /// `definitions` of the newest definition of it.
    fn visible_definitions(&self, hidden: Option<&Name>) -> Map<Name, usize> {
        let mut visible = Map::default();
        for (index, definition) in self.definitions.iter().enumerate() {
            if Some(&definition.name) != hidden {
                visible.insert(definition.name.clone(), index);
            }
        }
        visible
    }

    /// The name of the entry of a new module: `ENTRY_NAME`, or `ENTRY_NAME` with a number
    /// appended, chosen to differ from every value the program can see, so that no name the user
    /// writes refers to the entry.
    fn entry_name(&self) -> Result<Name, Errors> {
        let mut taken = self.std_value_names.clone();
        for file in self.base_config.source_files() {
            taken.extend(value_names(&parse_file_path(
                file.clone(),
                &self.base_config,
            )?));
        }
        taken.extend(
            self.definitions
                .iter()
                .map(|definition| definition.name.clone()),
        );
        Ok(iter::once(ENTRY_NAME.to_string())
            .chain((1..).map(|number| format!("{}{}", ENTRY_NAME, number)))
            .find(|name| !taken.contains(name))
            .unwrap())
    }

    /// The module whose entry evaluates the expression `typed` as `evaluation` says.
    fn assemble_evaluation(
        &mut self,
        typed: &str,
        evaluation: Evaluation,
    ) -> Result<Assembled, Errors> {
        let entry = self.entry_name()?;
        let (before, after) = evaluation.wrapping();
        self.assemble(
            typed,
            None,
            &format!("{} : ::Std::IO () = {}", entry, before),
            &[&format!("{};", after)],
            Some(entry),
        )
    }

    /// The source of a new module, assembled around `typed`, each part on lines of its own: the
    /// module declaration, the import statements the session holds, the imports of the
    /// definitions a new input sees other than those of `hidden`, `head`, the typed lines, and
    /// `tail`, one line each. `entry` names the entry the module defines, if it defines one.
    ///
    /// The source carries the typed text as its origin, so a diagnostic in it is reported at the
    /// line and the column of the typed text. A line the session wrote stands for the beginning of
    /// the typed text when it comes before it, and for the end of it when it comes after.
    ///
    /// # Examples
    ///
    /// With `sq` defined in `Repl.Input1`, the expression `sq(3)` evaluated by `Evaluation::Run`
    /// gives the source
    ///
    /// ```text
    /// module Repl.Input2;
    /// import Repl.Input1::{sq};
    /// repl_main : ::Std::IO () = (
    /// sq(3)
    /// );
    /// ```
    fn assemble(
        &mut self,
        typed: &str,
        hidden: Option<&Name>,
        head: &str,
        tail: &[&str],
        entry: Option<Name>,
    ) -> Result<Assembled, Errors> {
        let typed_source = save_temporary_source(typed, "repl_input")?;
        let module = format!("{}{}", REPL_MODULE_PREFIX, self.next_input);
        self.next_input += 1;

        let mut header = vec![format!("module {};", module)];
        for import in &self.imports {
            // The `;` is on a line of its own, so that a comment ending the statement leaves it.
            header.push(import.clone());
            header.push(";".to_string());
        }
        let mut imported: Map<&Name, Vec<&Name>> = Map::default();
        let visible = self.visible_definitions(hidden);
        for (name, index) in &visible {
            imported
                .entry(&self.definitions[*index].module)
                .or_default()
                .push(name);
        }
        let mut imported = imported.into_iter().collect::<Vec<_>>();
        imported.sort();
        for (module, mut names) in imported {
            names.sort();
            let names = names
                .iter()
                .map(|name| name.as_str())
                .collect::<Vec<_>>()
                .join(", ");
            header.push(format!("import {}::{{{}}};", module, names));
        }
        if !head.is_empty() {
            header.push(head.to_string());
        }

        let typed_lines = typed.lines().collect::<Vec<_>>();
        let last_line = typed_lines.len();
        let last_line_width = typed_lines.last().map_or(0, |line| line.chars().count());
        let origin = SourceOrigin {
            file_path: typed_source.file_path.clone(),
            names_file: false,
            lines: iter::repeat_n(
                LineOrigin::Written {
                    line: 1,
                    column: 1,
                    width: 1,
                },
                header.len(),
            )
            .chain((1..=last_line).map(|line| LineOrigin::Taken {
                line,
                shift: 0,
                inserted: None,
            }))
            .chain(iter::repeat_n(
                LineOrigin::Written {
                    line: last_line,
                    column: last_line_width + 1,
                    width: 1,
                },
                tail.len(),
            ))
            .collect(),
        };
        let lines = header
            .iter()
            .map(String::as_str)
            .chain(typed_lines)
            .chain(tail.iter().copied())
            .collect::<Vec<_>>();
        assert_eq!(
            lines.len(),
            origin.lines.len(),
            "an assembled input has a line for each line its origin records"
        );
        let source = save_assembled_source(&format!("{}\n", lines.join("\n")), "repl", origin)?;
        Ok(Assembled {
            module,
            entry,
            source,
        })
    }

    /// The configuration of a build of the subcommand `subcommand` that compiles `assembled`
    /// beside the definitions the session holds.
    fn config_of(&self, assembled: &Assembled, subcommand: SubCommand) -> Configuration {
        let mut config = self.base_config.clone();
        config.subcommand = subcommand;
        config.generated_sources = Some(GeneratedSources::Repl(ReplBuild {
            definitions: self
                .definitions
                .iter()
                .map(|definition| definition.source.clone())
                .collect(),
            input: assembled.source.clone(),
            entry: assembled.entry(),
        }));
        config
    }

    /// Elaborates the program compiling `assembled`, type-checking the bodies of the modules in
    /// `files`, and answers with the program, or with the errors the check found.
    fn elaborate(&self, assembled: &Assembled, files: Vec<PathBuf>) -> Result<Program, Errors> {
        let diagnostics = DiagnosticsConfig {
            files,
            ..DiagnosticsConfig::default()
        };
        let config = self.config_of(assembled, SubCommand::Diagnostics(diagnostics));
        let mut program = elaborate_via_config(&config)?;
        if program.deferred_errors.has_error() {
            return Err(mem::replace(&mut program.deferred_errors, Errors::empty()));
        }
        Ok(program)
    }

    /// Type-checks `assembled`, and writes the warnings found in it to the standard error.
    fn check(&self, assembled: &Assembled) -> Result<(), Errors> {
        let mut program = self.elaborate(assembled, vec![assembled.source.file_path.clone()])?;
        program.flush_warnings_to_stderr();
        Ok(())
    }

    /// Whether `assembled` type-checks.
    fn type_checks(&self, assembled: &Assembled) -> bool {
        self.elaborate(assembled, vec![assembled.source.file_path.clone()])
            .is_ok()
    }

    /// Builds the program running the entry of `assembled`, and runs it in the directory the REPL
    /// was started in, with an empty standard input and the terminal's outputs.
    fn build_and_run(&self, assembled: &Assembled) -> Result<(), Errors> {
        let config = self.config_of(assembled, SubCommand::Run);
        let status = with_temporary_executable(config, |config, exec_path| {
            let exec_path = config.compilation_directory.join(exec_path);
            let mut command = config.program_run_command(&exec_path)?;
            command
                .current_dir(&self.run_dir)
                .stdin(Stdio::null())
                .stdout(Stdio::inherit())
                .stderr(Stdio::inherit());
            Ok(command.status())
        })?;
        match status {
            Ok(status) => {
                report_status(status);
                Ok(())
            }
            Err(e) => Err(Errors::from_msg(format!(
                "Failed to run the program: {}",
                e
            ))),
        }
    }
}

/// A module a session assembled around what the user typed.
struct Assembled {
    /// The name of the module.
    module: Name,
    /// The name of the entry the module defines, if it defines one.
    entry: Option<Name>,
    /// The source of the module.
    source: SourceFile,
}

impl Assembled {
    /// The entry the module defines, if it defines one.
    fn entry(&self) -> Option<FullName> {
        self.entry
            .as_ref()
            .map(|entry| FullName::from_strs(&[&self.module], entry))
    }
}

/// The configuration the builds of a session start from, and when the project file it was read
/// from was last modified: the settings of the project in the current directory where
/// `loads_project` holds, with its dependencies installed, and the defaults otherwise.
fn read_base_config(loads_project: bool) -> Result<(Configuration, Option<SystemTime>), Errors> {
    let (mut config, modified) = if loads_project {
        // The time is read first, so that an edit made while the file is read is read again.
        let modified = project_file_modified()?;
        (
            Configuration::of_project_in_current_dir(SubCommand::Run)?,
            modified,
        )
    } else {
        (Configuration::release_mode(SubCommand::Run)?, None)
    };
    config.run_preliminary_commands()?;
    Ok((config, modified))
}

/// When the project file in the current directory was last modified.
fn project_file_modified() -> Result<Option<SystemTime>, Errors> {
    let metadata = fs::metadata(PROJECT_FILE_PATH).map_err(|e| {
        Errors::from_msg(format!("Failed to read \"{}\": {}", PROJECT_FILE_PATH, e))
    })?;
    Ok(metadata.modified().ok())
}

/// The names of the values `program` declares: its global values and the members of its traits.
fn value_names(program: &Program) -> Set<Name> {
    program
        .global_values
        .keys()
        .map(|name| name.name.clone())
        .chain(
            program
                .trait_env
                .traits
                .values()
                .flat_map(|trait_| trait_.members.iter().map(|member| member.name.clone())),
        )
        .collect()
}

/// The statement `statement` with the `;` that ends it, written before the line comment that ends
/// the statement, if one does.
///
/// # Examples
/// `ended_by_semicolon("import Std::{IO} // c")` is `"import Std::{IO}; // c"`.
fn ended_by_semicolon(statement: &str) -> String {
    let comment_start = lex_tokens(statement)
        .last()
        .filter(|token| {
            token.kind == LexTokenKind::Comment && statement[token.start..].starts_with("//")
        })
        .map(|token| token.start);
    match comment_start {
        Some(start) => format!("{}; {}", statement[..start].trim_end(), &statement[start..]),
        None => format!("{};", statement),
    }
}

/// Reports a program that a signal ended, or that exited with a status other than 0.
fn report_status(status: ExitStatus) {
    #[cfg(unix)]
    if let Some(signal) = status.signal() {
        eprintln!("The program was ended by signal {}.", signal);
    }
    if let Some(code) = status.code().filter(|code| *code != 0) {
        eprintln!("The program exited with status {}.", code);
    }
}
