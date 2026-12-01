//! The programs `fix test` builds to run its tests.
//!
//! `fix test` builds the tests of a program into one program where it can: the values the
//! `TEST[...]` pragmas name, `Test::test`, and the Fix examples of the comments. The program holds a
//! dispatcher, whose `main` runs the test whose index an environment variable gives, so that each
//! test runs in a process of its own.

use crate::{
    ast::{
        name::{FullName, Name},
        program::Program,
    },
    constants::{
        DOC_TEST_MODULE_NAME, MAIN_FUNCTION_NAME, TEST_FUNCTION_NAME, TEST_INDEX_ENV_VAR,
        TEST_MODULE_NAME,
    },
    error::{Error, Errors},
    fixstd::builtin::make_io_unit_ty,
    hash::md5_hex,
    misc::save_temporary_source,
    parse::{parser::ModuleRenaming, sourcefile::SourceFile},
};
use std::iter;
use std::slice;

/// What a build of `fix test` compiles beside the sources of the program, and the value the program
/// runs.
#[derive(Clone)]
pub struct TestBuild {
    /// The Fix examples, each with the name of the module it is compiled as.
    examples: Vec<ExampleModule>,
    /// What the entry point of the program runs.
    entry: TestEntry,
    /// Whether the build reports the warnings that lie outside its examples.
    reports_source_warnings: bool,
}

/// What the entry point of a program `fix test` builds runs.
#[derive(Clone)]
enum TestEntry {
    /// One test, the value of type `IO ()` that is the entry point of the program.
    Alone(FullName),
    /// Several tests, one in each run, which the module `DocTest.Dispatcher` chooses.
    Dispatched {
        /// The values of type `IO ()` the dispatcher runs, one for each test, in the order the
        /// tests were given: a value the sources declare, or the `main` of an example.
        values: Vec<FullName>,
        /// The source of the module whose `main` runs the value whose index in `values` the
        /// environment variable `TEST_INDEX_ENV_VAR` gives.
        dispatcher: SourceFile,
    },
}

/// A test `fix test` builds: a value the sources declare as a test, or a Fix example.
#[derive(Clone)]
pub enum BuiltTest {
    /// A value of type `IO ()` the sources declare as a test.
    Value(FullName),
    /// The Fix example whose source is this.
    Example(SourceFile),
}

/// A Fix example as a build compiles it.
#[derive(Clone)]
struct ExampleModule {
    /// The source assembled from the example, which declares the module `DocTest`.
    source: SourceFile,
    /// The name the module is compiled as.
    name: Name,
}

impl ExampleModule {
    /// The `main` the example defines.
    fn main(&self) -> FullName {
        FullName::from_strs(&[&self.name], MAIN_FUNCTION_NAME)
    }
}

/// The name of the module whose `main` runs one of the tests a build holds.
const DISPATCHER_MODULE_NAME: &str = "DocTest.Dispatcher";

impl TestBuild {
    /// The build of the tests `tests` in one program. A run of it runs the test whose position in
    /// `tests` the environment variable `TEST_INDEX_ENV_VAR` gives.
    ///
    /// Each example is compiled as a module `DocTest.Example<hash>.DocTest`, where `<hash>` is
    /// taken from the path of its source. The path is decided by where the example stands and what
    /// it holds, so an example keeps its name as other examples come and go, and the caches keyed
    /// by the names of what it defines still answer for it. The name ends in `DocTest`, so a path
    /// the example writes relative, such as `DocTest::helper`, reaches the module as it reaches
    /// the module `DocTest` (see `NameSpace::is_suffix_of`). The parser renames the module at each
    /// place the source names it (see `ModuleRenaming`).
    ///
    /// # Examples
    /// An example whose source is at `.fixlang/tmp/src/doc_test.<origin>.<content>.fix` is
    /// compiled as a module such as `DocTest.Example3f9c0a1b2d4e5f60.DocTest`.
    pub fn dispatching(tests: Vec<BuiltTest>) -> Result<Self, Errors> {
        let mut examples = vec![];
        let mut values = vec![];
        for test in tests {
            match test {
                BuiltTest::Value(value) => values.push(value),
                BuiltTest::Example(source) => {
                    let hash = md5_hex(&source.file_path.to_string_lossy());
                    let example = ExampleModule {
                        name: format!("{0}.Example{1}.{0}", DOC_TEST_MODULE_NAME, &hash[..16]),
                        source,
                    };
                    values.push(example.main());
                    examples.push(example);
                }
            }
        }
        assert!(
            examples
                .iter()
                .map(|example| example.name.as_str())
                .chain(iter::once(DISPATCHER_MODULE_NAME))
                .all(is_reserved_module_name),
            "the modules a build adds have reserved names"
        );
        let dispatcher = save_temporary_source(&dispatcher_source(&values), "test_dispatcher")?;
        Ok(TestBuild {
            examples,
            entry: TestEntry::Dispatched { values, dispatcher },
            reports_source_warnings: true,
        })
    }

    /// The build of the test `test` the sources declare alone, whose entry point is `test`.
    pub fn of_value(test: FullName) -> Self {
        TestBuild {
            examples: vec![],
            entry: TestEntry::Alone(test),
            reports_source_warnings: true,
        }
    }

    /// The build of the Fix example whose source is `source` alone, compiled as the module
    /// `DocTest`, whose entry point is `DocTest::main`. `reports_source_warnings` tells whether
    /// the build reports the warnings that lie outside the example: a build made after the sources
    /// were built and reported their warnings leaves them out, so that each is reported once.
    pub fn of_example(source: SourceFile, reports_source_warnings: bool) -> Self {
        let example = ExampleModule {
            source,
            name: DOC_TEST_MODULE_NAME.to_string(),
        };
        TestBuild {
            entry: TestEntry::Alone(example.main()),
            examples: vec![example],
            reports_source_warnings,
        }
    }

    /// Whether the build reports the warning `warning`.
    pub fn reports_warning(&self, warning: &Error) -> bool {
        self.reports_source_warnings
            || warning.srcs.iter().any(|(_, span)| {
                self.examples
                    .iter()
                    .any(|example| span.input == example.source)
            })
    }

    /// Checks that each test the program can run is declared at type `IO ()`. A test of a more
    /// general type, such as `[m : Monad] m ()`, is rejected too, although the dispatcher could run
    /// it as an `IO ()`: a test is accepted or rejected alike whether it is built with other tests
    /// or alone.
    ///
    /// # Arguments
    /// * `program` - The program of the build, with the namespaces and the type aliases in its
    ///   declarations resolved.
    pub fn validate_test_types(&self, program: &Program) -> Result<(), Errors> {
        let mut errors = Errors::empty();
        for value in self.values() {
            let reason =
                (*value == test_function_full_name()).then_some("is run as a test by `fix test`");
            errors.eat_err(program.check_value_has_type(value, &make_io_unit_ty(), reason, &None));
        }
        errors.to_result()
    }

    /// The values of the tests the program can run.
    fn values(&self) -> &[FullName] {
        match &self.entry {
            TestEntry::Dispatched { values, .. } => values,
            TestEntry::Alone(value) => slice::from_ref(value),
        }
    }

    /// The sources the build adds to the program, each with the renaming its module is compiled
    /// under.
    pub fn sources(&self) -> Vec<(SourceFile, Option<ModuleRenaming>)> {
        let examples = self.examples.iter().map(|example| {
            let renaming = ModuleRenaming {
                written: DOC_TEST_MODULE_NAME.to_string(),
                compiled: example.name.clone(),
            };
            (example.source.clone(), Some(renaming))
        });
        let dispatcher = match &self.entry {
            TestEntry::Dispatched { dispatcher, .. } => Some((dispatcher.clone(), None)),
            TestEntry::Alone(_) => None,
        };
        examples.chain(dispatcher).collect()
    }

    /// The value the program runs: `main` of the dispatcher, or the one test of the build.
    pub fn entry(&self) -> FullName {
        match &self.entry {
            TestEntry::Dispatched { .. } => {
                FullName::from_strs(&[DISPATCHER_MODULE_NAME], MAIN_FUNCTION_NAME)
            }
            TestEntry::Alone(value) => value.clone(),
        }
    }
}

/// The source of the module `DocTest.Dispatcher`, whose `main` runs the value of `values` whose
/// index the environment variable `TEST_INDEX_ENV_VAR` gives. It removes the variable before it
/// runs the value, so that the test sees the environment it sees in a build of its own. When the
/// variable is not set, as when someone starts the program by hand, it reports that and exits with
/// status 1.
///
/// Each value is read inside a function, so that a run reads only the value it runs: a global value
/// is evaluated when it is first read, and the evaluation of a value of type `IO ()` can panic
/// before any I/O action of it runs.
fn dispatcher_source(values: &[FullName]) -> String {
    let entries = values
        .iter()
        .map(|value| format!("        |_| ::{}", value.to_string()))
        .collect::<Vec<_>>()
        .join(",\n");
    format!(
        r#"module {module};

{main} : IO () = (
    let value = *"{var}".borrow_c_str_io(|name| FFI_CALL_IO[Ptr fixruntime_getenv(Ptr), name]);
    if value == nullptr {{
        exit_with_msg(1, "The environment variable `{var}` is not set.")
    }};
    let index : I64 = (*String::unsafe_from_c_str_ptr_io(value)).from_string.as_ok;
    let res = *"{var}".borrow_c_str_io(|name| FFI_CALL_IO[CInt fixruntime_unsetenv(Ptr), name]);
    assert_eq(|_|"the environment variable {var} is removed", res, 0.to_CInt);;
    let entries : Array (() -> IO ()) = [
{entries}
    ];
    let entry = entries.@(index);
    entry()
);
"#,
        module = DISPATCHER_MODULE_NAME,
        main = MAIN_FUNCTION_NAME,
        var = TEST_INDEX_ENV_VAR,
        entries = entries,
    )
}

/// Whether `name` is a module name reserved for the modules a build of `fix test` adds: `DocTest`, or
/// a name beginning with `DocTest.`.
///
/// # Examples
/// `DocTest` and `DocTest.Dispatcher` are reserved, and `DocTests` and `Lib.DocTest` are not.
fn is_reserved_module_name(name: &str) -> bool {
    name == DOC_TEST_MODULE_NAME || name.starts_with(&format!("{}.", DOC_TEST_MODULE_NAME))
}

/// Reports a module of `program` whose name is reserved for the modules a build of `fix test` adds
/// (see `is_reserved_module_name`). A namespace, a type or a trait named `DocTest` stays free; an
/// example that refers to one of them by a name beginning with `DocTest` is reported as ambiguous,
/// with the absolute path that tells them apart.
pub fn check_doc_test_module_names_are_free(program: &Program) -> Result<(), Errors> {
    match program
        .modules
        .iter()
        .find(|module| is_reserved_module_name(&module.name))
    {
        Some(module) => Err(Errors::from_msg_srcs(
            format!(
                "The module name `{}` is reserved by `fix test`.\n\
                 HINT: Choose a name that is not `{}` and does not start with `{}.`.",
                module.name, DOC_TEST_MODULE_NAME, DOC_TEST_MODULE_NAME
            ),
            &[&Some(module.source.clone())],
        )),
        None => Ok(()),
    }
}

/// The name of `Test::test`, the value that is a test without a `TEST[...]` pragma.
pub fn test_function_full_name() -> FullName {
    FullName::from_strs(&[TEST_MODULE_NAME], TEST_FUNCTION_NAME)
}
