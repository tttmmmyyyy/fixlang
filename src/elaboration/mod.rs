pub mod check_holes;
pub mod desugar_opaque;
pub mod name_resolution;
pub mod report_tyvar_names;
pub mod typecheck;
pub mod typecheckcache;
pub mod typed_modules;

use crate::ast::program::Program;
use crate::configuration::{
    Configuration, GeneratedSources, OutputFileType, SubCommand, TypeCheckStore,
};
use crate::error::Errors;
use crate::fixstd::stdlib::{make_std_mod, make_tuple_traits_mod};
use crate::parse::parser::parse_file_path;
use crate::tool::stopwatch::StopWatch;
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};

/// Perform validations and type checking on the program, and return the updated program.
/// Changes made to the program include instantiation of symbols and setting of entry points.
fn elaborate(mut program: Program, config: &Configuration) -> Result<Program, Errors> {
    let _sw = StopWatch::new("check_program", config.verbose);

    // Add tuple definitions.
    program.add_tuple_defns();

    // Add trait implementations for tuples such as ToString or Eq.
    program.link(
        make_tuple_traits_mod(&program.used_tuple_sizes, &config)?,
        true,
    )?;

    // Validate export statements.
    program.validate_export_statements(config.output_file_type)?;

    // Identify `DEPRECATED[...]` targets and attach `DeprecationInfo` to
    // matching global values / trait members. Run before
    // `create_trait_member_symbols` so that trait-member deprecation
    // propagates naturally into the per-impl `GlobalValue`s.
    program.identify_deprecation_targets()?;

    // Calculate list of type constructors.
    program.calculate_type_env()?;

    // Validate name confliction between types, traits and global values.
    program.validate_capital_name_confliction()?;

    // Infer namespaces of traits and types that appear in declarations and associated type implementations.
    program.resolve_namespace_not_in_expr()?;

    // Resolve type aliases that appear in declarations and associated type implementations.
    program.resolve_type_aliases_not_in_expr()?;

    // Validate user-defined types.
    program.validate_type_defns()?;

    // Add struct / union methods
    program.add_methods()?;

    // Add `Std::Boxed` trait implementations.
    program.add_boxed_impls()?;

    // Validate the traits, the trait aliases and the trait implementations, structurally.
    program.validate_trait_env_structure()?;

    // Create symbols.
    program.create_trait_member_symbols()?;

    // Validate constraints of global value type.
    program.validate_global_value_type_constraints()?;

    // Check that each `TEST[...]` pragma names a global value. Runs before
    // `validate_import_statements`, which would otherwise report a missing value at the reference
    // the program built by `fix test` makes to it, and after `add_methods` and
    // `create_trait_member_symbols`, which add global values.
    program.validate_test_statement_names()?;

    // Check if all items referred in import statements are defined.
    // This check should be done after `add_methods` and `create_trait_member_symbols`.
    program.validate_import_statements()?;

    // Set and check kinds that appear in type signatures.
    // NOTE: kinds of type variables appearing in type annotations in expressions are set at the
    // type inference stage.
    program.set_kinds()?;

    // Check that no two implementations of one trait can apply to the same type.
    // Runs after `set_kinds`, since which types an instance head denotes depends on the kinds of
    // the type variables in it.
    program.validate_overlapping_instances()?;

    // Check that each value a `TEST[...]` pragma names has type `IO ()`. Runs after the namespaces
    // and the type aliases in the declarations are resolved, since it compares the declared types.
    program.validate_test_statement_types()?;

    // Check that each test the program runs has type `IO ()`. Runs before the bodies are
    // type-checked, since that check reports a test of another type as an error in the source of the
    // dispatcher.
    if let Some(GeneratedSources::Tests(test_build)) = &config.generated_sources {
        test_build.validate_test_types(&program)?;
    }

    // If typechecking is not needed, return here.
    if !config.subcommand.typecheck() {
        assert!(!config.subcommand.build_binary());
        return Ok(program);
    }

    // Desugar opaque type variables before type-checking, reporting first an implementation whose
    // type signature disagrees with the declaration of a trait member that has an opaque type.
    program.desugar_opaque_types(config)?;

    let typechecker = program.create_typechecker(config);

    // When running diagnostics, perform type checking of target modules and return here.
    if let SubCommand::Diagnostics(diag_config) = &config.subcommand {
        let _sw = StopWatch::new("typecheck", config.verbose);
        let target_module_names = program.modules_from_files(&diag_config.files)?;
        let mut errors = Errors::empty();
        match &config.type_check_store {
            TypeCheckStore::TypedModules => {
                assert!(diag_config.target_symbols.is_none());
                errors.eat_err(program.check_bodies_through_typed_modules(
                    &typechecker,
                    &target_module_names,
                    config,
                ));
            }
            TypeCheckStore::InMemory(cache) => {
                errors.eat_err(program.check_bodies_through_memory_cache(
                    &typechecker,
                    &target_module_names,
                    diag_config.target_symbols.as_deref(),
                    cache,
                    config,
                ));
            }
        }
        program.deferred_errors.append(errors);
        program
            .deferred_errors
            .append(program.collect_diagnostics_of_typed_program(config));
        return Ok(program);
    }

    // Perform namespace resolution and type-checking for all modules upfront.
    // This ensures opaque type resolutions are available before instantiation.
    {
        let _sw = StopWatch::new("typecheck", config.verbose);
        let all_module_names: Vec<_> = program.modules.iter().map(|m| m.name.clone()).collect();
        assert!(matches!(
            config.type_check_store,
            TypeCheckStore::TypedModules
        ));
        program.check_bodies_through_typed_modules(&typechecker, &all_module_names, config)?;
    }

    program
        .deferred_errors
        .append(program.collect_diagnostics_of_typed_program(config));

    // Instantiate the value the entry point runs.
    match config.output_file_type {
        OutputFileType::Executable => {
            program.instantiate_entry_io_value(&typechecker, &config.entry_io_value_name())?
        }
        OutputFileType::DynamicLibrary => {}
    };

    // Instantiate all exported values and values called from them.
    program.instantiate_exported_values(&typechecker)?;

    // Reject an `FFI_CALL` naming a C function it cannot name, now that every exported value carries
    // the type it is exported at, and before code generation puts one function under the name.
    program.validate_c_function_calls()?;

    // Reject a value whose type has no layout, now that the program's types are instantiated and
    // before code generation walks the fields of any of them.
    program.validate_layouts()?;

    Ok(program)
}

/// Read the whole file at `path` as a string.
/// The error carries a message naming the path and the reason it could not be read.
pub fn read_file(path: &Path) -> Result<String, String> {
    let mut file = match File::open(&path) {
        Err(why) => {
            return Err(format!(
                "Couldn't open \"{}\": {}",
                path.to_string_lossy().to_string(),
                why
            ))
        }
        Ok(file) => file,
    };
    let mut content = String::new();
    match file.read_to_string(&mut content) {
        Err(why) => {
            return Err(format!(
                "Couldn't read \"{}\": {}",
                path.to_string_lossy().to_string(),
                why
            ))
        }
        Ok(_) => (),
    }
    Ok(content)
}

/// The program of each file `config.source_files` names: the one `config.parsed_source_files`
/// holds for the file, or else the one parsed from the file.
///
/// # Returns
/// The files that parse, in the order `config.source_files` names them, each with its program,
/// together with the errors of the files that fail to parse. A file the projects list that is
/// missing is the error of the whole call.
pub fn parse_source_files(
    config: &Configuration,
) -> Result<(Vec<(PathBuf, Program)>, Errors), Errors> {
    config.check_listed_source_files_exist()?;
    let mut parsed_programs = vec![];
    let mut errors = Errors::empty();
    for file_path in config.source_files() {
        let parse_result = match config.parsed_source_files.get(file_path) {
            Some(parsed) => Ok(parsed.clone()),
            None => parse_file_path(file_path.clone(), config),
        };
        errors.eat_err_or(parse_result, |parsed_program| {
            parsed_programs.push((file_path.clone(), parsed_program))
        });
    }
    Ok((parsed_programs, errors))
}

/// Load all source files specified in the configuration, together with the modules of its generated
/// sources, link them, and return the resulting `Program`.
pub fn load_source_files(config: &Configuration) -> Result<Program, Errors> {
    let (parsed_programs, mut errors) = parse_source_files(config)?;
    let mut parsed_programs = parsed_programs
        .into_iter()
        .map(|(_, parsed_program)| parsed_program)
        .collect::<Vec<_>>();

    // Create `Std` module.
    let mut program = make_std_mod(config)?;

    // Add the modules the subcommand assembled.
    for parse_result in config
        .generated_sources
        .iter()
        .flat_map(|generated_sources| generated_sources.programs(config))
    {
        errors.eat_err_or(parse_result, |parsed_program| {
            parsed_programs.push(parsed_program)
        });
    }

    if let SubCommand::Diagnostics(diag_config) = &config.subcommand {
        // If a parsing error occurs in diagnostics mode, delay the error and remove the root
        // project from modules, so that the diagnostic process that follows targets the dependent
        // projects alone. This gives the language server the information it needs for code
        // completion even when the root project has a parse error.
        if errors.has_error() {
            let mut dependency_programs = vec![];
            for parsed_program in parsed_programs {
                let target_module_names = parsed_program.modules_from_files(&diag_config.files)?;
                if target_module_names.is_empty() {
                    dependency_programs.push(parsed_program);
                }
            }
            parsed_programs = dependency_programs;
        }
        program.deferred_errors.append(errors);
    } else {
        // In usual compilation, raise the error.
        errors.to_result()?;
    }

    // Link all modules.
    for parsed_program in parsed_programs {
        program.link(parsed_program, false)?; // If an error occurs in linking, return the error.
    }

    // Resolve imports.
    program.check_imports()?;

    // Warn about an import that reaches a project the importing project does not declare.
    program
        .deferred_errors
        .append(program.collect_undeclared_dependency_diagnostics(config));

    Ok(program)
}

/// Load the program specified by the Configuration, perform validations and type checking.
pub fn elaborate_via_config(config: &Configuration) -> Result<Program, Errors> {
    let program = load_source_files(&config)?;
    let program = elaborate(program, config)?;
    Ok(program)
}

/// The release-mode configuration that builds `source` alone, with the compiler's work on
/// `num_threads` worker threads. The source is saved in the temporary directory under a name built
/// from `file_name`.
#[cfg(test)]
pub fn configuration_of_source(source: &str, file_name: &str, num_threads: usize) -> Configuration {
    use crate::{error::panic_if_err, misc::save_temporary_source};

    let mut config = panic_if_err(Configuration::release_mode(SubCommand::Build));
    config.num_worker_thread = num_threads;
    let saved = panic_if_err(save_temporary_source(source, file_name));
    config.add_user_source_file(saved.file_path);
    config
}

/// `source` elaborated in the compiler's own process at `-O max`, with the optimization passes on
/// `num_threads` worker threads, and the configuration it was elaborated with. The source is saved
/// in the temporary directory under a name built from `file_name`.
#[cfg(test)]
pub fn elaborate_at_max(
    source: &str,
    file_name: &str,
    num_threads: usize,
) -> (Program, Configuration) {
    use crate::{configuration::FixOptimizationLevel, error::panic_if_err};

    let mut config = configuration_of_source(source, file_name, num_threads);
    config.set_fix_opt_level(FixOptimizationLevel::Max);
    let prg = panic_if_err(elaborate_via_config(&config));
    (prg, config)
}
