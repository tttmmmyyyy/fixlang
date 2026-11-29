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
use crate::commands::run::{program_end_report, with_temporary_executable};
use crate::configuration::{
    Configuration, DiagnosticsConfig, FixOptimizationLevel, GeneratedSources, SubCommand,
};
use crate::elaboration::{elaborate_via_config, parse_source_files};
use crate::error::{Error, Errors};
use crate::misc::{save_assembled_source, save_temporary_source, Map, Set};
use crate::parse::lexer::{lex_tokens, LexTokenKind};
use crate::parse::parser::{parse_source_file, ModuleRenaming};
use crate::parse::sourcefile::{LineOrigin, SourceFile, SourceOrigin};
use std::iter;
use std::mem;
use std::path::PathBuf;
use std::process::{ExitStatus, Stdio};
use std::sync::Arc;

/// The prefix of the names of the modules a session compiles what the user typed as.
const REPL_MODULE_PREFIX: &str = "Repl.Input";

/// The name of the value a program of the session runs. Where the text the user typed contains
/// this name, the value takes the first name among this name with `1`, `2`, ... appended that the
/// text does not contain.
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
    /// What the user typed, without the `;` that ends it.
    text: String,
    /// The module it is compiled in.
    assembled: Assembled,
    /// The global values its expression refers to, by their full names.
    references: Set<FullName>,
}

/// An input the session holds for the inputs after it.
enum Statement {
    /// An import statement, without the `;` that ends it.
    Import(String),
    /// A global value definition.
    Definition(Definition),
}

/// An import statement or a definition that a reload removed from the session.
pub enum Removed {
    /// The import statement `text`, without the `;` that ends it, and the errors it compiles with
    /// against the project read again.
    Import { text: String, errors: Errors },
    /// The definition of the name `name`, and the errors it compiles with against the project read
    /// again.
    Definition { name: Name, errors: Errors },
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
    /// session loaded, at the optimization level the user chose, and the programs parsed from the
    /// project's sources when the session read them.
    base_config: Configuration,
    /// The directory the programs the session runs are run in: the one the REPL was started in.
    run_dir: PathBuf,
    /// The import statements and the definitions typed so far, in the order they were typed, the
    /// definitions a later definition of the same name hides included.
    statements: Vec<Statement>,
    /// The number the module of the next input is named after.
    next_input_number: usize,
}

impl Session {
    /// A session holding nothing yet, which builds at `opt_level` the project in the current
    /// directory where `loads_project` holds, and runs the programs it builds in `run_dir`. The
    /// project is read here, and its sources are type-checked.
    pub fn new(
        loads_project: bool,
        opt_level: FixOptimizationLevel,
        run_dir: PathBuf,
    ) -> Result<Session, Errors> {
        let mut base_config = read_base_config(loads_project)?;
        base_config.set_fix_opt_level(opt_level);
        let mut session = Session {
            loads_project,
            base_config,
            run_dir,
            statements: vec![],
            next_input_number: 1,
        };
        session.check_project()?;
        Ok(session)
    }

    /// Reads the project again, its project file and its sources, keeping the optimization level
    /// the user chose. Then checks the import statements and the definitions the session holds
    /// against it, in the order they were typed, and removes each that no longer compiles, or that
    /// now refers to another value than it did. A definition that sees one removed is compiled
    /// without it, so it is removed as well where it uses it.
    ///
    /// Answers with what was removed. Where the project read again fails to compile, the session
    /// keeps everything it held, and answers with the errors.
    ///
    /// # Panics
    /// Where the session loads no project.
    pub fn reload(&mut self) -> Result<Vec<Removed>, Errors> {
        assert!(
            self.loads_project,
            "a session loading no project is reloaded"
        );
        let mut config = read_base_config(true)?;
        config.set_fix_opt_level(self.base_config.fix_opt_level());
        let previous_config = mem::replace(&mut self.base_config, config);
        let statements = mem::take(&mut self.statements);
        if let Err(errors) = self.check_project() {
            self.base_config = previous_config;
            self.statements = statements;
            return Err(errors);
        }
        self.statements = statements;
        if self.everything_held_compiles_unchanged() {
            return Ok(vec![]);
        }
        Ok(self.remove_what_no_longer_compiles())
    }

    /// Checks the import statements and the definitions the session holds, in the order they were
    /// typed, removes each that no longer compiles or that now refers to another value than it
    /// did, and answers with what was removed. Each is checked beside those kept before it.
    fn remove_what_no_longer_compiles(&mut self) -> Vec<Removed> {
        let mut removed = vec![];
        for statement in mem::take(&mut self.statements) {
            match statement {
                Statement::Import(text) => match self
                    .assemble_beside_idle_entry(Some(&text))
                    .and_then(|assembled| self.type_check(&assembled))
                {
                    Ok(_) => self.statements.push(Statement::Import(text)),
                    Err(errors) => removed.push(Removed::Import { text, errors }),
                },
                Statement::Definition(mut definition) => {
                    match self.recheck_definition(&mut definition) {
                        Ok(()) => self.statements.push(Statement::Definition(definition)),
                        Err(errors) => removed.push(Removed::Definition {
                            name: definition.name,
                            errors,
                        }),
                    }
                }
            }
        }
        removed
    }

    /// Whether the session loads a project.
    pub fn loads_project(&self) -> bool {
        self.loads_project
    }

    /// Builds the programs from here on at `level`.
    pub fn set_opt_level(&mut self, level: FixOptimizationLevel) {
        self.base_config.set_fix_opt_level(level);
    }

    /// Forgets every import statement and definition typed so far.
    pub fn reset(&mut self) {
        self.statements.clear();
    }

    /// The import statements and the definitions a new input sees, as source text, one per line.
    pub fn visible_source(&self) -> String {
        let scope = self.scope(None);
        self.imports()
            .chain(
                self.definitions()
                    .filter(|definition| {
                        scope.definitions.get(&definition.name)
                            == Some(&definition.assembled.module)
                    })
                    .map(|definition| &definition.text),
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
        let module = self.new_module_name();
        let assembled = assemble_definition(module, self.scope(Some(name)), text)?;
        self.check_defines_one_value(&assembled)?;
        let program = self.check_reporting_warnings(&assembled)?;
        let references = self.references(&program, &assembled, name)?;
        self.statements.push(Statement::Definition(Definition {
            name: name.clone(),
            text: text.to_string(),
            assembled,
            references,
        }));
        Ok(())
    }

    /// Checks the import statement `text` and adds it to the session.
    pub fn import(&mut self, text: &str) -> Result<(), Errors> {
        let assembled = self.assemble_beside_idle_entry(Some(text))?;
        self.check_reporting_warnings(&assembled)?;
        self.statements.push(Statement::Import(text.to_string()));
        Ok(())
    }

    /// The import statements the session holds, in the order they were typed.
    fn imports(&self) -> impl Iterator<Item = &String> {
        self.statements
            .iter()
            .filter_map(|statement| match statement {
                Statement::Import(text) => Some(text),
                Statement::Definition(_) => None,
            })
    }

    /// The definitions the session holds, in the order they were typed.
    fn definitions(&self) -> impl Iterator<Item = &Definition> {
        self.statements
            .iter()
            .filter_map(|statement| match statement {
                Statement::Import(_) => None,
                Statement::Definition(definition) => Some(definition),
            })
    }

    /// Checks that `assembled`, the module of a definition, defines one global value and nothing
    /// else, so that the module holds no more than the session records of it.
    fn check_defines_one_value(&self, assembled: &Assembled) -> Result<(), Errors> {
        let parsed = parse_source_file(assembled.source.clone(), &self.base_config)?;
        let trait_env = &parsed.trait_env;
        if parsed.global_values.len() == 1
            && parsed.type_defns.is_empty()
            && trait_env.traits.is_empty()
            && trait_env.impls.is_empty()
            && trait_env.aliases.data.is_empty()
        {
            return Ok(());
        }
        Err(Errors::from_msg(
            "An input defines one global value. Type each of the others as an input of its own."
                .to_string(),
        ))
    }

    /// The global values the expression of the definition `name`, compiled in `program` as
    /// `assembled`, refers to, by their full names.
    fn references(
        &self,
        program: &Program,
        assembled: &Assembled,
        name: &Name,
    ) -> Result<Set<FullName>, Errors> {
        let loc = BodyLocation {
            val_name: FullName::from_strs(&[&assembled.module], name),
            impl_idx: None,
        };
        let typechecker = program.create_typechecker(&self.config_of(assembled, SubCommand::Run));
        let checked =
            program.check_body(&loc, &program.create_name_resolution_env(), &typechecker)?;
        Ok(checked.te.expr.free_vars())
    }

    /// Type-checks the sources of the project the session loads, in a session that holds no import
    /// statement and no definition, so that the errors are the project's own.
    fn check_project(&mut self) -> Result<(), Errors> {
        assert!(
            self.statements.is_empty(),
            "the project is checked in a session holding imports or definitions"
        );
        if !self.loads_project {
            return Ok(());
        }
        let assembled = self.assemble_beside_idle_entry(None)?;
        self.elaborate(&assembled, self.base_config.root_source_files.clone())?;
        Ok(())
    }

    /// What a new input sees: the import statements the session holds, and for each name a
    /// definition of the session defines, other than `hidden`, the module of the newest definition
    /// of it.
    fn scope(&self, hidden: Option<&Name>) -> Scope {
        let mut definitions = Map::default();
        for definition in self.definitions() {
            if Some(&definition.name) != hidden {
                definitions.insert(definition.name.clone(), definition.assembled.module.clone());
            }
        }
        Scope {
            imports: self.imports().cloned().collect(),
            definitions,
        }
    }

    /// Whether every import statement and every definition the session holds compiles, and every
    /// definition refers to the values it referred to, checked in one program. A definition sees
    /// only the statements typed before it and declares its type, so that the whole compiles
    /// exactly where each compiles beside those typed before it.
    fn everything_held_compiles_unchanged(&mut self) -> bool {
        let Ok(assembled) = self.assemble_beside_idle_entry(None) else {
            return false;
        };
        let files = self
            .definitions()
            .map(|definition| &definition.assembled)
            .chain(iter::once(&assembled))
            .map(|assembled| assembled.source.file_path.clone())
            .collect();
        let Ok(program) = self.elaborate(&assembled, files) else {
            return false;
        };
        self.definitions().all(|definition| {
            self.references(&program, &definition.assembled, &definition.name)
                .is_ok_and(|references| references == definition.references)
        })
    }

    /// Type-checks `definition` against what the session holds, and checks that it refers to the
    /// values it referred to. Where the session no longer holds some of what the definition saw
    /// when it was typed, the definition is assembled again without it, under the module name it
    /// has.
    fn recheck_definition(&self, definition: &mut Definition) -> Result<(), Errors> {
        let seen = &definition.assembled.scope;
        let held_imports = self.imports().collect::<Set<_>>();
        let held_modules = self
            .definitions()
            .map(|held| &held.assembled.module)
            .collect::<Set<_>>();
        let scope = Scope {
            imports: seen
                .imports
                .iter()
                .filter(|import| held_imports.contains(import))
                .cloned()
                .collect(),
            definitions: seen
                .definitions
                .iter()
                .filter(|(_, module)| held_modules.contains(module))
                .map(|(name, module)| (name.clone(), module.clone()))
                .collect(),
        };
        if scope != *seen {
            definition.assembled =
                assemble_definition(definition.assembled.module.clone(), scope, &definition.text)?;
        }
        let program = self.type_check(&definition.assembled)?;
        let references = self.references(&program, &definition.assembled, &definition.name)?;
        let lost = definition
            .references
            .difference(&references)
            .map(describe_value)
            .collect::<Vec<_>>();
        if lost.is_empty() {
            return Ok(());
        }
        Err(Errors::from_msg(format!(
            "The definition no longer refers to {}.",
            lost.join(", ")
        )))
    }

    /// The module of the import statement `import`, where one is given, followed by an entry that
    /// does nothing.
    fn assemble_beside_idle_entry(&mut self, import: Option<&str>) -> Result<Assembled, Errors> {
        // A module imports its own namespace, which has to hold an entity, so the module defines
        // the entry beside the import.
        let typed = import.unwrap_or("");
        let entry = entry_name(typed);
        let entry_definition = format!("{} : ::Std::IO () = ::Std::Monad::pure();", entry);
        let tail = match import {
            Some(_) => vec![";", &entry_definition],
            None => vec![entry_definition.as_str()],
        };
        self.assemble_new_input(typed, "", &tail, Some(entry))
    }

    /// The module whose entry evaluates the expression `typed` as `evaluation` says.
    fn assemble_evaluation(
        &mut self,
        typed: &str,
        evaluation: Evaluation,
    ) -> Result<Assembled, Errors> {
        let entry = entry_name(typed);
        let (before, after) = evaluation.wrapping();
        self.assemble_new_input(
            typed,
            &format!("{} : ::Std::IO () = {}", entry, before),
            &[&format!("{};", after)],
            Some(entry),
        )
    }

    /// A new module, under a name no module of the session has, assembled around `typed` with
    /// `head` before it and `tail` after it. It sees the import statements the session holds and
    /// the newest definition of each name. `entry` names the entry the module defines, if it
    /// defines one.
    fn assemble_new_input(
        &mut self,
        typed: &str,
        head: &str,
        tail: &[&str],
        entry: Option<Name>,
    ) -> Result<Assembled, Errors> {
        let module = self.new_module_name();
        assemble(module, self.scope(None), typed, head, tail, entry)
    }

    /// The name of the module of a new input, one no module of the session has.
    fn new_module_name(&mut self) -> Name {
        let module = format!("{}{}", REPL_MODULE_PREFIX, self.next_input_number);
        self.next_input_number += 1;
        module
    }

    /// The configuration of a build of the subcommand `subcommand` that compiles `assembled`
    /// beside the definitions the session holds.
    fn config_of(&self, assembled: &Assembled, subcommand: SubCommand) -> Configuration {
        let mut config = self.base_config.clone();
        config.subcommand = subcommand;
        config.generated_sources = Some(GeneratedSources::Repl(ReplBuild {
            definitions: self
                .definitions()
                .map(|definition| definition.assembled.source.clone())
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

    /// Type-checks `assembled`, writes the warnings found in it to the standard error, and answers
    /// with the program checked.
    fn check_reporting_warnings(&self, assembled: &Assembled) -> Result<Program, Errors> {
        let mut program = self.type_check(assembled)?;
        program.flush_warnings_to_stderr();
        Ok(program)
    }

    /// Type-checks `assembled`, and answers with the program checked.
    fn type_check(&self, assembled: &Assembled) -> Result<Program, Errors> {
        self.elaborate(assembled, vec![assembled.source.file_path.clone()])
    }

    /// Whether `assembled` type-checks.
    fn type_checks(&self, assembled: &Assembled) -> bool {
        self.type_check(assembled).is_ok()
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

/// What a module the session assembles sees beside what it defines.
#[derive(Clone, PartialEq)]
struct Scope {
    /// The import statements it holds, in the order they were typed, each without the `;` that
    /// ends it.
    imports: Vec<String>,
    /// For each name of a definition it sees, the module of that definition.
    definitions: Map<Name, Name>,
}

/// A module a session assembled around what the user typed.
struct Assembled {
    /// The name of the module.
    module: Name,
    /// What the module sees beside what it defines.
    scope: Scope,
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

/// The source of the module `module`, assembled around `typed`, each part on lines of its own: the
/// module declaration, the import statements of `scope`, the imports of the definitions of
/// `scope`, `head`, the typed lines, and `tail`, one line each. `entry` names the entry the module
/// defines, if it defines one.
///
/// The source carries the typed text as its origin, so a diagnostic in it is reported at the line
/// and the column of the typed text. A line the session wrote stands for the beginning of the typed
/// text when it comes before it, and for the end of it when it comes after.
///
/// # Examples
///
/// With `sq` defined in `Repl.Input1`, the expression `sq(3)` evaluated by `Evaluation::Run` as the
/// module `Repl.Input2` gives the source
///
/// ```text
/// module Repl.Input2;
/// import Repl.Input1::{sq};
/// repl_main : ::Std::IO () = (
/// sq(3)
/// );
/// ```
fn assemble(
    module: Name,
    scope: Scope,
    typed: &str,
    head: &str,
    tail: &[&str],
    entry: Option<Name>,
) -> Result<Assembled, Errors> {
    let typed_source = save_temporary_source(typed, "repl_input")?;
    let mut header = vec![format!("module {};", module)];
    for import in &scope.imports {
        // The `;` is on a line of its own, so that a comment ending the statement leaves it.
        header.push(import.clone());
        header.push(";".to_string());
    }
    let mut imported: Map<&Name, Vec<&Name>> = Map::default();
    for (name, module) in &scope.definitions {
        imported.entry(module).or_default().push(name);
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
    // The tail is reported at the end of the typed text, which is the first column of the first
    // line when the text is empty.
    let end_line = typed_lines.len().max(1);
    let end_column = typed_lines.last().map_or(0, |line| line.chars().count()) + 1;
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
        .chain((1..=typed_lines.len()).map(|line| LineOrigin::Taken {
            line,
            shift: 0,
            inserted: None,
        }))
        .chain(iter::repeat_n(
            LineOrigin::Written {
                line: end_line,
                column: end_column,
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
        scope,
        entry,
        source,
    })
}

/// The module `module` of the definition `text`, which sees `scope`.
fn assemble_definition(module: Name, scope: Scope, text: &str) -> Result<Assembled, Errors> {
    assemble(module, scope, text, "", &[";"], None)
}

/// The configuration the builds of a session start from: the settings of the project in the
/// current directory where `loads_project` holds, with its dependencies installed and its sources
/// parsed, and the defaults otherwise.
fn read_base_config(loads_project: bool) -> Result<Configuration, Errors> {
    let mut config = if loads_project {
        Configuration::of_project_in_current_dir(SubCommand::Run)?
    } else {
        Configuration::release_mode(SubCommand::Run)?
    };
    config.run_preliminary_commands()?;
    let (parsed, mut errors) = parse_source_files(&config)?;
    errors.to_result()?;
    config.parsed_source_files = Arc::new(parsed.into_iter().collect());
    Ok(config)
}

/// The name of the entry of a module assembled around `typed`: `ENTRY_NAME`, or `ENTRY_NAME` with a
/// number appended, chosen so that `typed` does not contain it. A name `typed` does not contain is
/// one no name in `typed` refers to, and the program refers to the entry by its full name.
fn entry_name(typed: &str) -> Name {
    iter::once(ENTRY_NAME.to_string())
        .chain((1..).map(|number| format!("{}{}", ENTRY_NAME, number)))
        .find(|name| !typed.contains(name.as_str()))
        .unwrap()
}

/// The value of the full name `name`, as a message names it: a definition of the session by the
/// name it was typed with, and any other value by its full name.
///
/// # Examples
/// `Repl.Input3::f` is "the definition of `f`", and `Geometry::f` is "`Geometry::f`".
fn describe_value(name: &FullName) -> String {
    if name.module().starts_with(REPL_MODULE_PREFIX) {
        format!("the definition of `{}`", name.name)
    } else {
        format!("`{}`", name.to_string())
    }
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
    if !status.success() {
        eprintln!("{}", program_end_report(status));
    }
}
