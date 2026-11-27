//! The state a REPL session builds up, and the programs it assembles from it.
//!
//! Each input is compiled as a module of its own, `Repl.Input<n>`, assembled around the text the
//! user typed. A module imports, by name, the newest definition of each name the session holds,
//! from the module that defines it. A definition typed again under a name already defined is the
//! newest from then on, and the modules typed before it keep importing the one they were compiled
//! against.

use crate::ast::expr::Expr;
use crate::ast::name::{FullName, Name};
use crate::ast::program::{BodyLocation, Program, TypedExpr};
use crate::ast::types::TypeNode;
use crate::commands::run::with_temporary_executable;
use crate::configuration::{
    Configuration, DiagnosticsConfig, FixOptimizationLevel, GeneratedSources, SubCommand,
};
use crate::constants::MAIN_FUNCTION_NAME;
use crate::elaboration::elaborate_via_config;
use crate::error::{DiagnosticStyle, Error, Errors};
use crate::hash::md5_hex;
use crate::misc::{save_temporary_source, Map, Set};
use crate::parse::parser::ModuleRenaming;
use crate::parse::sourcefile::{Insertion, LineOrigin, SourceFile, SourceOrigin};
use std::mem;
use std::ops::Range;
use std::path::PathBuf;
use std::process::{ExitStatus, Stdio};
use std::sync::Arc;

/// The prefix of the names of the modules a session compiles what the user typed as.
const REPL_MODULE_PREFIX: &str = "Repl.Input";


/// The sources a build of the REPL compiles beside the program's own: the module of each
/// definition the session holds, and the module of the input being compiled.
#[derive(Clone)]
pub struct ReplBuild {
    /// The modules of the definitions the session holds, in the order they were typed.
    definitions: Vec<SourceFile>,
    /// The module of the input being compiled.
    input: SourceFile,
    /// The value the program runs: the `main` of the input's module.
    entry: FullName,
}

impl ReplBuild {
    /// The sources the build adds to the program. Each declares the name it is compiled under.
    pub fn sources(&self) -> Vec<(SourceFile, Option<ModuleRenaming>)> {
        self.definitions
            .iter()
            .chain(std::iter::once(&self.input))
            .map(|source| (source.clone(), None))
            .collect()
    }

    /// The value the program runs.
    pub fn entry(&self) -> FullName {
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
    /// The module it is compiled in.
    source: SourceFile,
}

/// What a session holds between the inputs.
pub struct Session {
    /// The configuration every build of the session starts from: the settings of the project the
    /// session loaded, at the optimization level the user chose.
    base_config: Configuration,
    /// The directory the programs the session runs are run in: the one the REPL was started in.
    run_dir: PathBuf,
    /// The import statements typed so far, in order, each without the `;` that ends it.
    imports: Vec<String>,
    /// Every definition typed so far, in order, the ones a later definition of the same name hides
    /// included.
    definitions: Vec<Definition>,
    /// The number the module of the next input is named after.
    next_input: usize,
    /// The files holding what the user typed, which a diagnostic quotes without naming them.
    typed_files: Set<PathBuf>,
}

impl Session {
    /// A session holding nothing yet, which builds under `base_config` and runs the programs it
    /// builds in `run_dir`.
    pub fn new(base_config: Configuration, run_dir: PathBuf) -> Session {
        Session {
            base_config,
            run_dir,
            imports: vec![],
            definitions: vec![],
            next_input: 1,
            typed_files: Set::default(),
        }
    }

    /// Replaces the configuration the builds start from, as reading the project again gives it,
    /// keeping the optimization level the user chose.
    pub fn replace_base_config(&mut self, mut config: Configuration) {
        config.set_fix_opt_level(self.base_config.fix_opt_level());
        self.base_config = config;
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

    /// The style the session renders diagnostics in: an excerpt of what the user typed is quoted
    /// without the name of the file the session saved it in.
    pub fn diagnostic_style(&self) -> DiagnosticStyle {
        DiagnosticStyle {
            unnamed_files: Arc::new(self.typed_files.clone()),
        }
    }

    /// The import statements and the definitions a new input sees, as source text, one per line.
    pub fn visible_source(&self) -> String {
        let visible = self.visible_definitions();
        self.imports
            .iter()
            .map(|import| format!("{};", import))
            .chain(
                self.definitions
                    .iter()
                    .enumerate()
                    .filter(|(index, definition)| visible.get(&definition.name) == Some(index))
                    .map(|(_, definition)| format!("{};", definition.text)),
            )
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// Evaluates the expression `text`: prints its value where its type implements `ToString`,
    /// and runs it where it is an `IO` action. Any other value is reported as an error.
    ///
    /// The program printing the value is built first, which is what most inputs ask for. Where its
    /// errors all lie in what the session wrote around the expression, the expression is sound
    /// and its type is what fails to implement `ToString`, so the type decides what is done next.
    pub fn evaluate(&mut self, text: &str) -> Result<(), Errors> {
        let printed =
            self.assemble_main(text, "::Std::IO::println(::Std::ToString::to_string(repl_value))")?;
        match self.build_and_run(&printed) {
            Ok(()) => return Ok(()),
            Err(errors) if printed.errors_lie_around_typed_text(&errors) => {}
            Err(errors) => return Err(errors),
        }
        let ty = self.type_of(text)?;
        if !ty.is_io() {
            return Err(Errors::from_msg(format!(
                "A value of type `{}` cannot be printed, since the type does not implement \
                 `ToString`.",
                ty.to_string_normalize()
            )));
        }
        let run = self.assemble_main(text, "::Std::Functor::forget(repl_value)")?;
        self.build_and_run(&run)
    }

    /// The type of the expression `text`.
    pub fn type_of(&mut self, text: &str) -> Result<Arc<TypeNode>, Errors> {
        let assembled = self.assemble_main(text, "::Std::Monad::pure()")?;
        let (mut program, config) = self.check(&assembled)?;
        let main = BodyLocation {
            val_name: assembled.main(),
            impl_idx: None,
        };
        let typechecker = program.create_typechecker(&config);
        let typed = program.typed_body(&main, &typechecker)?;
        Ok(type_of_bound_value(&typed))
    }

    /// Checks the definition `text` of `name` and adds it to the session, where it hides any
    /// definition of `name` typed before it.
    pub fn define(&mut self, name: &Name, text: &str) -> Result<(), Errors> {
        let assembled = self.assemble(text, "", ";")?;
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
        // defines a `main` beside the import.
        let assembled = self.assemble(
            text,
            "",
            &format!("; {} : ::Std::IO () = ::Std::Monad::pure();", MAIN_FUNCTION_NAME),
        )?;
        self.check(&assembled)?;
        self.imports.push(text.to_string());
        Ok(())
    }

    /// For each name a definition of the session defines, the index in `definitions` of the newest
    /// definition of it.
    fn visible_definitions(&self) -> Map<Name, usize> {
        let mut visible = Map::default();
        for (index, definition) in self.definitions.iter().enumerate() {
            visible.insert(definition.name.clone(), index);
        }
        visible
    }

    /// The module whose `main` binds the value of the expression `typed` to `repl_value` and then
    /// runs `action`, an `IO ()` that may read `repl_value`.
    fn assemble_main(&mut self, typed: &str, action: &str) -> Result<Assembled, Errors> {
        self.assemble(
            typed,
            &format!(
                "{} : ::Std::IO () = let repl_value = (",
                MAIN_FUNCTION_NAME
            ),
            &format!("); {};", action),
        )
    }

    /// The source of a new module, assembled around `typed`: the module declaration, the import
    /// statements the session holds, the imports of the definitions a new input sees, and `head`,
    /// all written into the head of the first typed line, the typed lines, and `tail` on a line of
    /// its own after them.
    ///
    /// The source carries the typed text as its origin, so a diagnostic in it is reported at the
    /// line and the column of the typed text.
    ///
    /// # Examples
    ///
    /// With `sq` defined in `Repl.Input1`, the expression `sq(3)` and the `head` and `tail` of
    /// `assemble_main` give the source
    ///
    /// ```text
    /// module Repl.Input2; import Repl.Input1::{sq}; main : ::Std::IO () = let repl_value = (sq(3)
    /// ); ::Std::Monad::pure();
    /// ```
    fn assemble(&mut self, typed: &str, head: &str, tail: &str) -> Result<Assembled, Errors> {
        let typed_source = save_temporary_source(typed, "repl_input")?;
        self.typed_files.insert(typed_source.file_path.clone());

        let module = format!("{}{}", REPL_MODULE_PREFIX, self.next_input);
        self.next_input += 1;
        let mut header = format!("module {}; ", module);
        for import in &self.imports {
            header += &format!("{}; ", import);
        }
        let visible = self.visible_definitions();
        let mut imported: Map<&Name, Vec<&Name>> = Map::default();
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
            header += &format!("import {}::{{{}}}; ", module, names);
        }
        header += head;

        let typed_lines = typed.lines().collect::<Vec<_>>();
        let mut lines = vec![LineOrigin::Taken {
            shift: 0,
            inserted: Some(Insertion {
                column: 1,
                width: header.chars().count(),
            }),
        }];
        lines.extend((1..typed_lines.len()).map(|_| LineOrigin::Taken {
            shift: 0,
            inserted: None,
        }));
        let last_line_width = typed_lines.last().map_or(0, |line| line.chars().count());
        lines.push(LineOrigin::Written {
            column: last_line_width + 1,
            width: 1,
        });
        let origin = SourceOrigin {
            file_path: typed_source.file_path.clone(),
            first_line: 1,
            lines,
        };

        let content = format!("{}{}\n{}\n", header, typed, tail);
        // The source is saved under a name the origin decides, so that a source read back from a
        // cache, which carries its path, finds this content and this origin at that path.
        let origin_text =
            serde_json::to_string(&origin).expect("a `SourceOrigin` is written as JSON");
        let file_name = format!("repl.{}", md5_hex(&origin_text));
        let source = save_temporary_source(&content, &file_name)?.with_origin(origin);
        Ok(Assembled {
            module,
            source,
            typed: header.len()..header.len() + typed.len(),
        })
    }

    /// The configuration of a build of the subcommand `subcommand` that compiles `assembled`
    /// beside the definitions the session holds.
    fn config_of(&self, assembled: &Assembled, subcommand: SubCommand) -> Configuration {
        let mut config = self.base_config.clone();
        config.subcommand = subcommand;
        config.diagnostic_style = self.diagnostic_style();
        config.generated_sources = Some(GeneratedSources::Repl(ReplBuild {
            definitions: self
                .definitions
                .iter()
                .map(|definition| definition.source.clone())
                .collect(),
            input: assembled.source.clone(),
            entry: assembled.main(),
        }));
        config
    }

    /// Type-checks `assembled` and answers with the program, its warnings written to the standard
    /// error, and the configuration it was checked under.
    fn check(&self, assembled: &Assembled) -> Result<(Program, Configuration), Errors> {
        let diagnostics = DiagnosticsConfig {
            files: vec![assembled.source.file_path.clone()],
            ..DiagnosticsConfig::default()
        };
        let config = self.config_of(assembled, SubCommand::Diagnostics(diagnostics));
        let mut program = elaborate_via_config(&config)?;
        if program.deferred_errors.has_error() {
            return Err(mem::replace(&mut program.deferred_errors, Errors::empty()));
        }
        program.flush_warnings_to_stderr(&config.diagnostic_style);
        Ok((program, config))
    }

    /// Builds the program running the `main` of `assembled`, and runs it in the directory the REPL
    /// was started in, with the terminal's streams attached.
    fn build_and_run(&self, assembled: &Assembled) -> Result<(), Errors> {
        let config = self.config_of(assembled, SubCommand::Run);
        let status = with_temporary_executable(config, |config, exec_path| {
            let exec_path = config.compilation_directory.join(exec_path);
            let mut command = config.program_run_command(&exec_path)?;
            command
                .current_dir(&self.run_dir)
                .stdin(Stdio::inherit())
                .stdout(Stdio::inherit())
                .stderr(Stdio::inherit());
            Ok(command.status())
        })?;
        match status {
            Ok(status) => {
                report_signal(status);
                Ok(())
            }
            Err(e) => Err(Errors::from_msg(format!("Failed to run the program: {}", e))),
        }
    }
}

/// A module a session assembled around what the user typed.
struct Assembled {
    /// The name of the module.
    module: Name,
    /// The source of the module.
    source: SourceFile,
    /// The bytes of the source that hold the typed text.
    typed: Range<usize>,
}

impl Assembled {
    /// The `main` the module defines, where it was assembled by `Session::assemble_main`.
    fn main(&self) -> FullName {
        FullName::from_strs(&[&self.module], MAIN_FUNCTION_NAME)
    }

    /// Whether `errors` points at least once into this module, and only at what the session wrote
    /// around the typed text there.
    fn errors_lie_around_typed_text(&self, errors: &Errors) -> bool {
        let mut spans = errors
            .errors()
            .flat_map(|error| error.srcs.iter().map(|(_, span)| span))
            .peekable();
        spans.peek().is_some()
            && spans.all(|span| {
                span.input == self.source
                    && (span.end <= self.typed.start || span.start >= self.typed.end)
            })
    }
}

/// The type of the value bound to `repl_value` by `main`, the type-checked `main` of a module
/// `Session::assemble_main` assembled.
fn type_of_bound_value(main: &TypedExpr) -> Arc<TypeNode> {
    let Expr::Let(_, bound, _) = &*main.expr.expr else {
        unreachable!("the `main` `Session::assemble_main` assembles begins with a `let`");
    };
    bound
        .type_
        .clone()
        .expect("a type-checked expression has a type")
}

/// Reports a program that a signal ended. A program that exits with a status of its own has said
/// what it had to say.
fn report_signal(status: ExitStatus) {
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        if let Some(signal) = status.signal() {
            eprintln!("The program was ended by signal {}.", signal);
        }
    }
}
