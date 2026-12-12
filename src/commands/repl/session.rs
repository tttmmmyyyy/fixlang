//! The state a REPL session builds up, and the programs it assembles from it.
//!
//! Each input is compiled as a module of its own, `Repl.Input<n>`. The text the user typed is parsed
//! alone, as an expression, a definition or an import statement, and the module is made around the
//! tree it is parsed into. A module imports, by name, the newest definition of each name the session
//! holds, from the module that defines it. A definition typed again under a name already defined is
//! the newest from then on, and the modules typed before it keep importing the one they were
//! compiled against.

use crate::ast::expr::{expr_abs, expr_app, expr_var, var_local, ExprNode};
use crate::ast::import::ImportStatement;
use crate::ast::name::{FullName, Name};
use crate::ast::program::{BodyLocation, GlobalValueDefn, ModuleInfo, Program};
use crate::ast::qual_type::QualType;
use crate::ast::traits::KindSignature;
use crate::ast::types::{kind_star, normalizing_substitution, Scheme};
use crate::commands::repl::check_has_project;
use crate::commands::run::{program_end_report, program_run_failure_report, TemporaryExecutable};
use crate::configuration::{
    Configuration, DiagnosticsConfig, FixOptimizationLevel, GeneratedSources, SubCommand,
};
use crate::constants::{ERR_CANNOT_INFER_TYPE, FUNCTOR_NAME, IO_NAME, MONAD_BIND_NAME, MONAD_NAME};
use crate::elaboration::desugar_opaque::SchemeToDeclare;
use crate::elaboration::name_resolution::NameResolutionEnv;
use crate::elaboration::typecheck::TypeCheckContext;
use crate::elaboration::{elaborate_via_config, parse_source_files};
use crate::error::{Error, Errors};
use crate::fixstd::builtin::{expr_unit, make_io_unit_ty};
use crate::hash::HashSource;
use crate::misc::{save_assembled_source, save_temporary_source, Map};
use crate::parse::parser::{
    parse_repl_definition, parse_repl_expression, parse_repl_import, parse_repl_untyped_definition,
    ReplModule,
};
use crate::parse::sourcefile::{LineOrigin, SourceFile, SourceOrigin, Span};
use std::iter;
use std::path::PathBuf;
use std::process::{ExitStatus, Stdio};
use std::sync::Arc;

/// The prefix of the names of the modules a session compiles what the user typed as.
const REPL_MODULE_PREFIX: &str = "Repl.Input";

/// The name of the value a program of the session runs. Where the text the user typed contains
/// this name, the value takes the first name among this name with `1`, `2`, ... appended that the
/// text does not contain.
const ENTRY_NAME: &str = "repl_main";

/// The modules a build of the REPL compiles beside the program's own: the module of each definition
/// the session holds, and the module of the input being compiled.
#[derive(Clone)]
pub struct ReplBuild {
    /// The modules of the definitions the session holds, in the order they were typed.
    definitions: Vec<Arc<Assembled>>,
    /// The module of the input being compiled.
    input: Arc<Assembled>,
}

impl ReplBuild {
    /// The modules the build compiles.
    fn modules(&self) -> impl Iterator<Item = &Arc<Assembled>> {
        self.definitions.iter().chain(iter::once(&self.input))
    }

    /// The programs of the modules the build adds to the program.
    pub fn programs(&self) -> impl Iterator<Item = Program> + '_ {
        self.modules().map(|assembled| assembled.program.clone())
    }

    /// The sources of the modules the build adds to the program.
    pub fn source_files(&self) -> Vec<SourceFile> {
        self.modules()
            .map(|assembled| assembled.source.clone())
            .collect()
    }

    /// The value the program runs, for a build that runs one.
    pub fn entry(&self) -> Option<FullName> {
        self.input.entry.clone()
    }

    /// Whether the build reports the warning `warning`: one in the input being compiled. The
    /// warnings of a definition were reported when it was typed.
    pub fn reports_warning(&self, warning: &Error) -> bool {
        warning
            .srcs
            .iter()
            .any(|(_, span)| span.input == self.input.source)
    }
}

/// A global value definition the user typed.
struct Definition {
    /// The name it defines.
    name: Name,
    /// Its type: the type the user wrote, or the type inferred for it where the user wrote none.
    ty: String,
    /// The module it is compiled in.
    assembled: Arc<Assembled>,
}

impl Definition {
    /// The line `:show` lists the definition by, `name : type`.
    fn line(&self) -> String {
        format!("{} : {}", self.name, self.ty)
    }
}

/// An import statement the user typed.
struct Import {
    /// What the user typed.
    text: String,
    /// The statement parsed from `text`.
    statement: ImportStatement,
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
    /// The text that tells the evaluation apart from the others.
    fn label(self) -> &'static str {
        match self {
            Evaluation::Print => "print",
            Evaluation::Run => "run",
            Evaluation::RunAndPrint => "run and print",
            Evaluation::RunAndForget => "run and forget",
        }
    }

    /// The `IO ()` that does with `expr` what the evaluation says. Everything it adds to `expr` is
    /// named by absolute path and spans `expr`.
    fn wrap(self, expr: Arc<ExprNode>) -> Arc<ExprNode> {
        let src = expr.source.clone();
        let apply = |function: FullName, args: Vec<Arc<ExprNode>>| {
            args.into_iter()
                .fold(expr_var(function, src.clone()), |applied, arg| {
                    expr_app(applied, vec![arg], src.clone())
                })
        };
        let print = |value| apply(println_name(), vec![apply(to_string_name(), vec![value])]);
        match self {
            Evaluation::Print => print(expr),
            Evaluation::Run => expr,
            Evaluation::RunAndPrint => {
                let result = var_local("repl_value");
                let printed = print(expr_var(result.name.clone(), src.clone()));
                let printer = expr_abs(vec![result], printed, src.clone());
                apply(bind_name(), vec![printer, expr])
            }
            Evaluation::RunAndForget => apply(forget_name(), vec![expr]),
        }
    }
}

/// The name of `Std::IO::println`.
fn println_name() -> FullName {
    FullName::absolute_std(IO_NAME, "println")
}

/// The name of `Std::ToString::to_string`.
fn to_string_name() -> FullName {
    FullName::absolute_std("ToString", "to_string")
}

/// The name of `Std::Monad::bind`.
fn bind_name() -> FullName {
    FullName::absolute_std(MONAD_NAME, MONAD_BIND_NAME)
}

/// The name of `Std::Monad::pure`.
fn pure_name() -> FullName {
    FullName::absolute_std(MONAD_NAME, "pure")
}

/// The name of `Std::Functor::forget`.
fn forget_name() -> FullName {
    FullName::absolute_std(FUNCTOR_NAME, "forget")
}

/// What a session holds between the inputs.
pub struct Session {
    /// Whether the session loads the project in the current directory.
    loads_project: bool,
    /// The optimization level the session started at.
    start_opt_level: FixOptimizationLevel,
    /// The configuration every build of the session starts from: the settings of the project the
    /// session loaded, at the optimization level the user chose, and the programs parsed from the
    /// project's sources when the session read them.
    base_config: Configuration,
    /// The directory the programs the session runs are run in: the one the REPL was started in.
    run_dir: PathBuf,
    /// The import statements typed so far, in the order they were typed.
    imports: Vec<Import>,
    /// The definitions typed so far, in the order they were typed, the ones a later definition of
    /// the same name hides included.
    definitions: Vec<Definition>,
    /// The number the next module the session makes is named after.
    next_module_number: usize,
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
        let base_config = read_base_config(loads_project)?;
        let mut session = Session::started(loads_project, opt_level, base_config, run_dir);
        session.check_project()?;
        Ok(session)
    }

    /// A session holding nothing yet, which builds at `opt_level` from `base_config`, read from the
    /// project in the current directory where `loads_project` holds, and runs the programs it
    /// builds in `run_dir`.
    fn started(
        loads_project: bool,
        opt_level: FixOptimizationLevel,
        mut base_config: Configuration,
        run_dir: PathBuf,
    ) -> Session {
        base_config.set_fix_opt_level(opt_level);
        Session {
            loads_project,
            start_opt_level: opt_level,
            base_config,
            run_dir,
            imports: vec![],
            definitions: vec![],
            next_module_number: 1,
        }
    }

    /// Whether the session loads a project.
    pub fn loads_project(&self) -> bool {
        self.loads_project
    }

    /// Builds the programs from here on at `level`.
    pub fn set_opt_level(&mut self, level: FixOptimizationLevel) {
        self.base_config.set_fix_opt_level(level);
    }

    /// Returns the session to the state it started in: forgets every import statement and
    /// definition, returns to the optimization level it started at, and reads the project again,
    /// its project file and its sources. Where the project is gone or fails to compile, the session
    /// keeps the project it read before, and answers with the errors.
    pub fn reset(&mut self) -> Result<(), Errors> {
        let project_check = if self.loads_project {
            check_has_project(&self.base_config.compilation_directory)
        } else {
            Ok(())
        };
        let restarted = project_check.and_then(|()| {
            Session::new(
                self.loads_project,
                self.start_opt_level,
                self.run_dir.clone(),
            )
        });
        match restarted {
            Ok(session) => {
                *self = session;
                Ok(())
            }
            Err(errors) => {
                *self = Session::started(
                    self.loads_project,
                    self.start_opt_level,
                    self.base_config.clone(),
                    self.run_dir.clone(),
                );
                Err(errors)
            }
        }
    }

    /// The import statements a new input sees, as typed, and the names and the types of the
    /// definitions it sees, as `name : type`, one per line.
    pub fn scope_listing(&self) -> String {
        let scope = self.scope(None);
        self.imports
            .iter()
            .map(|import| import.text.clone())
            .chain(
                self.definitions
                    .iter()
                    .filter(|definition| {
                        scope.definitions.get(&definition.name)
                            == Some(definition.assembled.module())
                    })
                    .map(Definition::line),
            )
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// Evaluates the expression `text`: prints its value where its type implements `ToString`,
    /// and runs it where it is an `IO` action, printing the result where the result's type
    /// implements `ToString` and is not `()`. Any other value is reported as an error: where a type
    /// annotation is what it lacks to be printed, with the error the compiler reports for a type it
    /// cannot infer.
    ///
    /// The program printing the value is built first, which is what most inputs ask for. Where it
    /// fails to build, the type of the expression decides what is done next.
    pub fn evaluate(&mut self, text: &str) -> Result<(), Errors> {
        let print_module = self.assemble_evaluation(text, Evaluation::Print)?;
        let print_errors = match self.build_and_run(&print_module) {
            Ok(()) => return Ok(()),
            Err(errors) => errors,
        };
        let (program, scheme) = self.type_of(text)?;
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
        let type_is_undetermined = print_errors
            .errors()
            .any(|error| error.code == Some(ERR_CANNOT_INFER_TYPE));
        if type_is_undetermined || self.type_checks(&print_module) {
            return Err(print_errors);
        }
        Err(Errors::from_msg(format!(
            "A value of type `{}` cannot be evaluated. Only an `IO` action or a value whose type \
             implements `ToString` can be evaluated.",
            scheme_to_print(&program, scheme).to_string_normalize()
        )))
    }

    /// The scheme of the expression `text`, with every type variable it leaves generalized, and the
    /// program it is inferred in.
    fn type_of(&mut self, text: &str) -> Result<(Program, Arc<Scheme>), Errors> {
        let assembled = self.assemble_evaluation(text, Evaluation::Run)?;
        self.infer_entry(&assembled, Program::infer_body_scheme)
    }

    /// The type `:type` prints of the expression `text` (see `scheme_to_print`).
    pub fn type_to_print(&mut self, text: &str) -> Result<String, Errors> {
        let (program, scheme) = self.type_of(text)?;
        Ok(scheme_to_print(&program, scheme).to_string_normalize())
    }

    /// The scheme `infer` infers of the body of the entry of `assembled`, and the program it is
    /// inferred in.
    fn infer_entry(
        &self,
        assembled: &Arc<Assembled>,
        infer: impl FnOnce(
            &Program,
            &BodyLocation,
            &Arc<NameResolutionEnv>,
            &TypeCheckContext,
        ) -> Result<Arc<Scheme>, Errors>,
    ) -> Result<(Program, Arc<Scheme>), Errors> {
        // The inference ignores the declared type of the entry, so the program is elaborated with
        // no body checked.
        let program = self.elaborate(assembled, vec![])?;
        let entry_loc = BodyLocation {
            val_name: assembled.entry.clone().unwrap(),
            impl_idx: None,
        };
        let typechecker = program.create_typechecker(&self.config_of(&assembled, SubCommand::Run));
        let scheme = infer(
            &program,
            &entry_loc,
            &program.create_name_resolution_env(),
            &typechecker,
        )?;
        Ok((program, scheme))
    }

    /// Checks the definition `text` of `name` and adds it to the session, where it hides any
    /// definition of `name` typed before it. Answers with the line `:show` lists the definition by.
    ///
    /// # Arguments
    /// * `ty` — the type `text` writes, or `None` where `text` is written without its type. The
    ///   definition then takes the type `:type` prints of its body, in which `name` has the type of
    ///   the body.
    ///
    /// The module of the definition imports none of the earlier definitions of `name`, so that a
    /// use of `name` in `text` is the definition itself, as in a Fix source.
    pub fn define(&mut self, name: &Name, ty: Option<&str>, text: &str) -> Result<String, Errors> {
        let (shown_ty, inferred_ty) = match ty {
            Some(ty) => (ty.to_string(), None),
            None => {
                let scheme = self.definition_scheme(name, text)?;
                (scheme.to_string_normalize(), Some(declared_type(&scheme)))
            }
        };
        let module = self.new_module_name();
        let scope = self.scope(Some(name));
        let source = save_input(text, &module, &scope, "definition")?;
        let program = match inferred_ty {
            None => {
                parse_repl_definition(source.clone(), scope.module(&module), &self.base_config)?
            }
            Some(ty) => {
                let (mut program, defn) = parse_repl_untyped_definition(
                    source.clone(),
                    scope.module(&module),
                    &self.base_config,
                )?;
                add_value_of_type(&mut program, defn, ty)?;
                program
            }
        };
        check_defines_one_value(&program)?;
        let assembled = assemble_without_entry(program, source);
        self.check_reporting_warnings(&assembled)?;
        let definition = Definition {
            name: name.clone(),
            ty: shown_ty,
            assembled,
        };
        let line = definition.line();
        self.definitions.push(definition);
        Ok(line)
    }

    /// The scheme of the definition `text` of `name`, written without its type: the scheme of its
    /// body, with every type variable it leaves generalized, written as a type signature writes it
    /// (see `Program::scheme_to_declare`). While the scheme is inferred, `name` in the body has one
    /// type, the type of the body, as in a recursive `let` of ML.
    fn definition_scheme(&mut self, name: &Name, text: &str) -> Result<Arc<Scheme>, Errors> {
        let module = self.new_module_name();
        let scope = self.scope(Some(name));
        let source = save_input(text, &module, &scope, "definition type")?;
        let (program, defn) = parse_repl_untyped_definition(
            source.clone(),
            scope.module(&module),
            &self.base_config,
        )?;
        let calls_itself = refers_to(&defn.expr, name);
        let src = defn.expr.source.clone();
        let body_of_itself = expr_abs(vec![var_local(name)], defn.expr, src);
        let assembled = assemble_running(program, source, entry_name(text), body_of_itself)?;
        let (program, scheme) =
            self.infer_entry(&assembled, Program::infer_body_fixed_point_scheme)?;
        let inferred = scheme.to_string_normalize();
        let msg = match program.scheme_to_declare(&scheme) {
            SchemeToDeclare::Writable {
                opaque_tycons_replaced: true,
                ..
            } if calls_itself => format!(
                "`{}` calls itself, and its type, `{}`, holds an opaque type of another value, so a \
                 definition cannot declare it.",
                name, inferred
            ),
            SchemeToDeclare::Writable { scheme, .. } => return Ok(scheme),
            SchemeToDeclare::TakesOpaqueType => format!(
                "The type of `{}`, `{}`, takes an opaque type as an argument, so a definition \
                 cannot declare it.",
                name, inferred
            ),
        };
        Err(Errors::from_msg(msg))
    }

    /// Checks the import statement `text` and adds it to the session.
    pub fn import(&mut self, text: &str) -> Result<(), Errors> {
        let module = self.new_module_name();
        let scope = self.scope(None);
        let source = save_input(text, &module, &scope, "import")?;
        let (program, statement) =
            parse_repl_import(source.clone(), scope.module(&module), &self.base_config)?;
        let assembled = assemble_idle(program, source)?;
        self.check_reporting_warnings(&assembled)?;
        self.imports.push(Import {
            text: text.to_string(),
            statement,
        });
        Ok(())
    }

    /// Type-checks the sources of the project the session loads, in a session that holds no import
    /// statement and no definition, so that the errors are the project's own.
    fn check_project(&mut self) -> Result<(), Errors> {
        assert!(
            self.imports.is_empty() && self.definitions.is_empty(),
            "the project is checked in a session holding imports or definitions"
        );
        if !self.loads_project {
            return Ok(());
        }
        let module = self.new_module_name();
        let scope = self.scope(None);
        let source = save_input("", &module, &scope, "project")?;
        let program =
            Program::single_module(ModuleInfo::new(module.clone(), Span::beginning_of(&source)));
        let assembled = assemble_idle(program, source)?;
        self.elaborate(&assembled, self.base_config.root_source_files.clone())?;
        Ok(())
    }

    /// What a new input sees: the import statements the session holds, and for each name a
    /// definition of the session defines, other than `hidden`, the module of the newest definition
    /// of it.
    fn scope(&self, hidden: Option<&Name>) -> Scope<'_> {
        let mut definitions = Map::default();
        for definition in &self.definitions {
            if Some(&definition.name) != hidden {
                definitions.insert(
                    definition.name.clone(),
                    definition.assembled.module().clone(),
                );
            }
        }
        Scope {
            imports: &self.imports,
            definitions,
        }
    }

    /// The module whose entry evaluates the expression `typed` as `evaluation` says. It sees the
    /// import statements the session holds and the newest definition of each name.
    fn assemble_evaluation(
        &mut self,
        typed: &str,
        evaluation: Evaluation,
    ) -> Result<Arc<Assembled>, Errors> {
        let module = self.new_module_name();
        let scope = self.scope(None);
        let source = save_input(typed, &module, &scope, evaluation.label())?;
        let (program, expr) =
            parse_repl_expression(source.clone(), scope.module(&module), &self.base_config)?;
        assemble_running(program, source, entry_name(typed), evaluation.wrap(expr))
    }

    /// The name of the module of a new input, one no module of the session and no module of the
    /// sources it loads has.
    fn new_module_name(&mut self) -> Name {
        loop {
            let module = format!("{}{}", REPL_MODULE_PREFIX, self.next_module_number);
            self.next_module_number += 1;
            let loaded = self
                .base_config
                .parsed_source_files
                .values()
                .flat_map(|program| &program.modules)
                .any(|info| info.name == module);
            if !loaded {
                return module;
            }
        }
    }

    /// The configuration of a build of the subcommand `subcommand` that compiles `assembled`
    /// beside the definitions the session holds.
    fn config_of(&self, assembled: &Arc<Assembled>, subcommand: SubCommand) -> Configuration {
        let mut config = self.base_config.clone();
        config.subcommand = subcommand;
        config.generated_sources = Some(GeneratedSources::Repl(ReplBuild {
            definitions: self
                .definitions
                .iter()
                .map(|definition| definition.assembled.clone())
                .collect(),
            input: assembled.clone(),
        }));
        config
    }

    /// Elaborates the program compiling `assembled`, type-checking the bodies of the modules in
    /// `files`, and answers with the program, or with the errors the check found.
    fn elaborate(
        &self,
        assembled: &Arc<Assembled>,
        files: Vec<PathBuf>,
    ) -> Result<Program, Errors> {
        let diagnostics = DiagnosticsConfig {
            files,
            ..DiagnosticsConfig::default()
        };
        let config = self.config_of(assembled, SubCommand::Diagnostics(diagnostics));
        let mut program = elaborate_via_config(&config)?;
        program.deferred_errors.to_result()?;
        Ok(program)
    }

    /// Type-checks `assembled`, and writes the warnings found in it to the standard error.
    fn check_reporting_warnings(&self, assembled: &Arc<Assembled>) -> Result<(), Errors> {
        self.type_check(assembled)?.flush_warnings_to_stderr();
        Ok(())
    }

    /// Type-checks `assembled`, and answers with the program checked.
    fn type_check(&self, assembled: &Arc<Assembled>) -> Result<Program, Errors> {
        self.elaborate(assembled, vec![assembled.source.file_path.clone()])
    }

    /// Whether `assembled` type-checks.
    fn type_checks(&self, assembled: &Arc<Assembled>) -> bool {
        self.type_check(assembled).is_ok()
    }

    /// Builds the program running the entry of `assembled`, and runs it in the directory the REPL
    /// was started in, with an empty standard input and the terminal's outputs.
    fn build_and_run(&self, assembled: &Arc<Assembled>) -> Result<(), Errors> {
        let config = self.config_of(assembled, SubCommand::Run);
        let status = TemporaryExecutable::build(config)?
            .command()?
            .current_dir(&self.run_dir)
            .stdin(Stdio::null())
            .stdout(Stdio::inherit())
            .stderr(Stdio::inherit())
            .status();
        match status {
            Ok(status) => {
                report_status(status);
                Ok(())
            }
            Err(e) => Err(Errors::from_msg(program_run_failure_report(&e))),
        }
    }
}

/// What a module the session assembles sees beside what it defines.
struct Scope<'a> {
    /// The import statements it holds, in the order they were typed.
    imports: &'a [Import],
    /// For each name of a definition it sees, the module of that definition.
    definitions: Map<Name, Name>,
}

impl Scope<'_> {
    /// The definitions, each as its name and its module, in the order of their names.
    fn sorted_definitions(&self) -> Vec<(&Name, &Name)> {
        let mut definitions = self.definitions.iter().collect::<Vec<_>>();
        definitions.sort();
        definitions
    }

    /// Adds to `made_from` what `Scope::module` reads of the scope.
    fn push_to(&self, made_from: &mut HashSource) {
        made_from.push_list(self.imports.iter().map(|import| &import.text));
        for (name, module) in self.sorted_definitions() {
            made_from.push_text(name);
            made_from.push_text(module);
        }
    }

    /// The module `module`, which sees the scope.
    fn module(&self, module: &Name) -> ReplModule {
        let definitions = self
            .sorted_definitions()
            .into_iter()
            .map(|(name, defined_in)| {
                let value = FullName::from_strs(&[defined_in], name);
                ImportStatement::import_to_use(module.clone(), value)
            });
        let imports = self.imports.iter().map(|import| ImportStatement {
            importer: module.clone(),
            ..import.statement.clone()
        });
        ReplModule {
            name: module.clone(),
            imports: imports.chain(definitions).collect(),
        }
    }
}

/// A module a session assembled around what the user typed.
struct Assembled {
    /// The entry the module defines, if it defines one.
    entry: Option<FullName>,
    /// The source the typed text is parsed from.
    source: SourceFile,
    /// The program of the module, which holds that one module.
    program: Program,
}

impl Assembled {
    /// The name of the module.
    fn module(&self) -> &Name {
        only_module(&self.program)
    }
}

/// The name of the one module `program`, a program the session parsed from what the user typed,
/// holds.
fn only_module(program: &Program) -> &Name {
    assert_eq!(
        program.modules.len(),
        1,
        "a program parsed from what the user typed holds one module"
    );
    &program.modules[0].name
}

/// Saves `typed`, what the user typed, as the source of the module `module`, which sees `scope`
/// and which `kind` tells from the other modules made from one text.
///
/// The caches name a module by the path and the content of its source, so the path is named after
/// everything else the module is made from.
///
/// The source carries the typed text as its origin, so a diagnostic in it is reported at the line
/// and the column of the typed text, and one past its end is reported at the end of it.
fn save_input(typed: &str, module: &Name, scope: &Scope, kind: &str) -> Result<SourceFile, Errors> {
    let typed_source = save_temporary_source(typed, "repl_input")?;
    // An origin has a line, which the empty text has as well.
    let line_count = typed.lines().count().max(1);
    let origin = SourceOrigin {
        file_path: typed_source.file_path.clone(),
        names_file: false,
        first_line: 1,
        lines: vec![
            LineOrigin::Taken {
                shift: 0,
                inserted: None,
            };
            line_count
        ],
    };
    let mut made_from = HashSource::default();
    made_from.push_text(module);
    made_from.push_text(kind);
    scope.push_to(&mut made_from);
    save_assembled_source(typed, &format!("repl.{}", made_from.finish()), origin)
}

/// The module of the program `program`, parsed from `source`, which defines no entry.
fn assemble_without_entry(program: Program, source: SourceFile) -> Arc<Assembled> {
    Arc::new(Assembled {
        entry: None,
        source,
        program,
    })
}

/// The module of the program `program`, parsed from `source`, which defines the entry `entry`
/// running `body`, an `IO ()`.
fn assemble_running(
    mut program: Program,
    source: SourceFile,
    entry: Name,
    body: Arc<ExprNode>,
) -> Result<Arc<Assembled>, Errors> {
    let module = only_module(&program).clone();
    let entry = FullName::from_strs(&[&module], &entry);
    let src = body.source.clone();
    let ty = QualType::from_type(make_io_unit_ty()).global_to_absolute();
    let written = ty
        .global_names()
        .into_iter()
        .chain(body.free_vars().into_iter().filter(FullName::is_absolute));
    import_written_names(&mut program, &module, written);
    program.add_global_value(entry.clone(), (body, ty), src.clone(), src, None)?;
    Ok(Arc::new(Assembled {
        entry: Some(entry),
        source,
        program,
    }))
}

/// Adds to `program`, which holds the module `module`, an import of each name of `written`, the
/// names the session writes by absolute path, so that they are reached whatever the user imports.
fn import_written_names(
    program: &mut Program,
    module: &Name,
    written: impl Iterator<Item = FullName>,
) {
    program.inject_abs_path_imports(module, written.map(|name| (name, vec![])).collect());
}

/// Adds to `program`, the module of a definition, the value `defn` defines, of the type `ty`, a type
/// whose names are written by absolute path.
fn add_value_of_type(
    program: &mut Program,
    defn: GlobalValueDefn,
    ty: QualType,
) -> Result<(), Errors> {
    let module = only_module(program).clone();
    import_written_names(program, &module, ty.global_names().into_iter());
    program.add_global_value(defn.name, (defn.expr, ty), defn.src.clone(), defn.src, None)
}

/// The type a definition declares to have the scheme `scheme`: its generalized variables renamed
/// `a`, `b`, ... as `Scheme::to_string_normalize` writes them, each one of a kind other than `*`
/// with its kind signed, and every name in it written by absolute path.
fn declared_type(scheme: &Scheme) -> QualType {
    let kind_signs = scheme
        .gen_vars
        .iter()
        .filter(|var| var.kind != kind_star())
        .map(|var| KindSignature {
            tyvar: var.name.clone(),
            kind: var.kind.clone(),
            source: None,
        })
        .collect();
    let mut qual_type = QualType {
        preds: scheme.predicates.clone(),
        eqs: scheme.equalities.clone(),
        kind_signs,
        ty: scheme.ty.clone(),
    };
    normalizing_substitution(&scheme.gen_vars).substitute_qualtype(&mut qual_type);
    qual_type.global_to_absolute()
}

/// `scheme`, inferred in `program`, written as a type signature writes it where one can (see
/// `Program::scheme_to_declare`), so that the type the REPL prints of an expression is the type a
/// definition of it takes.
fn scheme_to_print(program: &Program, scheme: Arc<Scheme>) -> Arc<Scheme> {
    match program.scheme_to_declare(&scheme) {
        SchemeToDeclare::Writable {
            scheme: declared, ..
        } => declared,
        SchemeToDeclare::TakesOpaqueType => scheme,
    }
}

/// Whether `expr` refers to `name`, a name written without a namespace.
fn refers_to(expr: &Arc<ExprNode>, name: &Name) -> bool {
    expr.free_vars()
        .iter()
        .any(|var| var.namespace.names.is_empty() && &var.name == name)
}

/// The module of the program `program`, parsed from `source`, beside an entry that does nothing.
fn assemble_idle(program: Program, source: SourceFile) -> Result<Arc<Assembled>, Errors> {
    // A module imports its own namespace, which has to hold an entity, so a module defining nothing
    // else defines an entry.
    let src = Some(Span::beginning_of(&source));
    let pure = expr_var(pure_name(), src.clone());
    let body = expr_app(pure, vec![expr_unit().set_source(src.clone())], src);
    assemble_running(program, source, ENTRY_NAME.to_string(), body)
}

/// Checks that `program`, the module of a definition, defines one global value and nothing else, so
/// that the module holds no more than the session records of it.
fn check_defines_one_value(program: &Program) -> Result<(), Errors> {
    let trait_env = &program.trait_env;
    if program.global_values.len() == 1
        && program.type_defns.is_empty()
        && trait_env.traits.is_empty()
        && trait_env.impls.is_empty()
        && trait_env.aliases.data.is_empty()
        && program.export_statements.is_empty()
        && program.deprecation_statements.is_empty()
    {
        return Ok(());
    }
    Err(Errors::from_msg(
        "An input defines one global value. Type each of the others as an input of its own."
            .to_string(),
    ))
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

/// Reports a program that a signal ended, or that exited with a status other than 0.
fn report_status(status: ExitStatus) {
    if !status.success() {
        eprintln!("{}", program_end_report(status));
    }
}
