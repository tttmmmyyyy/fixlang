use crate::ast::name::FullName;
use crate::ast::program::Program;
use crate::commands::run::{program_end_report, program_run_failure_report, TemporaryExecutable};
use crate::configuration::{Configuration, UserSourceFiles};
use crate::constants::TEST_INDEX_ENV_VAR;
use crate::doc_test::{collect_examples, ExampleTask, FixExample};
use crate::elaboration::load_source_files;
use crate::error::{panic_if_err, Errors};
use crate::misc::info_msg;
use crate::parse::sourcefile::Span;
use crate::test_build::{
    check_doc_test_module_names_are_free, test_function_full_name, BuiltTest, TestBuild,
};
use colored::Colorize;
use std::io::{self, Read};
use std::iter;
use std::mem::take;
use std::path::Path;
use std::process::{self, Command, ExitStatus, Stdio};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::Mutex;
use std::thread;
use std::time::{Duration, Instant};

/// Which kinds of test `fix test` runs, as the options `--doc` and `--no-doc` select.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum TestSelection {
    /// Every kind.
    All,
    /// `Test::test` and the values the `TEST[...]` pragmas name, which `--no-doc` selects.
    Declared,
    /// The Fix examples of the comments, which `--doc` selects.
    DocTests,
}

impl TestSelection {
    /// Whether the selection runs the tests of the kind `kind`.
    fn includes(self, kind: TestKind) -> bool {
        match self {
            TestSelection::All => true,
            TestSelection::Declared => kind == TestKind::Declared,
            TestSelection::DocTests => kind == TestKind::DocTest,
        }
    }
}

/// The options of `fix test` that choose the tests and how they run.
pub struct TestOptions {
    /// The kinds of test that run.
    pub selection: TestSelection,
    /// The texts the `--filter` options give. Where there is one, a test runs when its name
    /// contains one of them, or, where `exact` holds, is one of them.
    pub filters: Vec<String>,
    /// Whether a filter selects the test of its name alone, as `--exact` asks.
    pub exact: bool,
    /// How many tests run at once.
    pub threads: usize,
    /// Whether what the passed tests wrote is shown as well, as `--show-output` asks.
    pub show_output: bool,
}

impl TestOptions {
    /// Whether the `--filter` options let the test `test` run.
    fn filters_pass(&self, test: &TestCase) -> bool {
        self.filters.is_empty()
            || self.filters.iter().any(|filter| match self.exact {
                true => test.name == *filter,
                false => test.name.contains(filter.as_str()),
            })
    }
}

/// A kind of test, which the summary counts on a line of its own.
#[derive(Clone, Copy, PartialEq, Eq)]
enum TestKind {
    /// `Test::test`, or a value a `TEST[...]` pragma names.
    Declared,
    /// A Fix example of a comment.
    DocTest,
}

impl TestKind {
    /// Every kind, in the order the summary counts them.
    const ALL: [TestKind; 2] = [TestKind::Declared, TestKind::DocTest];

    /// The words the progress line of a test of this kind begins with.
    fn line_head(self) -> &'static str {
        match self {
            TestKind::Declared => "test",
            TestKind::DocTest => "doc test",
        }
    }

    /// The words the summary counts the tests of this kind under.
    fn summary_head(self) -> &'static str {
        match self {
            TestKind::Declared => "tests",
            TestKind::DocTest => "doc tests",
        }
    }
}

/// A test `fix test` can run.
pub struct TestCase {
    /// The kind of the test, which decides how its progress line begins and which line of the
    /// summary counts it.
    kind: TestKind,
    /// The name the test is reported under, which `--filter` is matched against: the full name of
    /// the value a declared test runs, and the place of a Fix example (see `FixExample::location`).
    name: String,
    /// Where the test is declared, which the heading of what it wrote shows beside its name: the
    /// `TEST[...]` pragma, or the declaration of `Test::test`. A Fix example is named by its place
    /// and has none.
    declared_at: Option<String>,
    /// What `fix test` does with the test.
    task: TestTask,
}

/// What `fix test` does with a test.
enum TestTask {
    /// Builds the test `test`, and runs it where `run` is true. A Fix example marked `no_run` is
    /// built and not run.
    Build { test: BuiltTest, run: bool },
    /// Nothing, which is what the mark `ignore` asks for.
    Ignore,
}

impl TestCase {
    /// The test of the Fix example `example`.
    pub fn of_example(example: &FixExample) -> Self {
        TestCase {
            kind: TestKind::DocTest,
            name: example.location(),
            declared_at: None,
            task: match &example.task {
                ExampleTask::Run(source) => TestTask::Build {
                    test: BuiltTest::Example(source.clone()),
                    run: true,
                },
                ExampleTask::Compile(source) => TestTask::Build {
                    test: BuiltTest::Example(source.clone()),
                    run: false,
                },
                ExampleTask::Ignore => TestTask::Ignore,
            },
        }
    }

    /// The test that runs the global value `value`, which the source at `declared_at` declares as
    /// a test, and marks `ignore` where `ignore` is true.
    fn of_value(value: &FullName, declared_at: &Option<Span>, ignore: bool) -> Self {
        TestCase {
            kind: TestKind::Declared,
            name: value.to_string(),
            declared_at: declared_at.as_ref().map(Span::file_and_line),
            task: match ignore {
                true => TestTask::Ignore,
                false => TestTask::Build {
                    test: BuiltTest::Value(value.clone()),
                    run: true,
                },
            },
        }
    }
}

/// What became of a test `fix test` tested.
pub enum TestOutcome {
    /// The test did what its task asks: it compiled, and where it was run, it exited with status 0.
    /// The string is what the test wrote, which is empty where it was not run.
    Passed(String),
    /// The test failed, for the reason given: the compile errors, or how the program ended and
    /// what it wrote.
    Failed(String),
    /// The test is marked `ignore`, so nothing was done with it.
    Ignored,
}

/// Runs the tests `options` select and exits the `fix` process, with a status other than 0 when a
/// test failed.
///
/// The tests are those of the files the user writes (see `Configuration::root_source_files`):
/// `Test::test`, the values the `TEST[...]` pragmas name, and the Fix examples of the comments.
/// Each test runs in a process of its own, given the arguments `config.run_program_args` carries,
/// and what it writes is collected and shown where it fails, and also where it passes when
/// `options.show_output` holds. A progress line reports each test as it ends, and what the tests
/// wrote and the counts follow once every test has ended.
///
/// Where `config.out_file_path` names a path, the one test the options select is built alone, and
/// its executable is kept at that path.
pub fn test_command(mut config: Configuration, options: TestOptions) {
    let program = panic_if_err(load_source_files(&config));
    // The modules a build adds have names reserved for them (see `is_reserved_module_name`).
    panic_if_err(check_doc_test_module_names_are_free(&program));
    let tests = panic_if_err(collect_tests(&program, &config, options.selection))
        .into_iter()
        .filter(|test| options.filters_pass(test))
        .collect::<Vec<_>>();
    if tests.is_empty() {
        panic_if_err::<()>(Err(no_test_error(&options)));
    }

    let args = take(&mut config.run_program_args);
    let mut report = Report::new(&tests);
    let result = match config.out_file_path.take() {
        Some(out_path) => {
            test_keeping_executable(config, &tests, &args, &out_path, |index, outcome| {
                report.add(index, outcome)
            })
        }
        None => run_tests(&config, &tests, &args, options.threads, |index, outcome| {
            report.add(index, outcome)
        }),
    };
    panic_if_err(result);
    let passed = report.finish(options.selection, options.show_output);
    process::exit(if passed { 0 } else { 1 });
}

/// The tests of the kinds `selection` includes in the user's files of `config` (see
/// `UserSourceFiles`), which `program` is loaded from among other files, in the order `fix test`
/// shows what they wrote in: `Test::test`, the values the `TEST[...]` pragmas name, and the Fix
/// examples of the comments. The tests of each kind are ordered by the file and then by where they
/// stand in it. The Fix examples are read only where `selection` includes them, so an error in the
/// info string of an example stops only a run that includes the examples.
fn collect_tests(
    program: &Program,
    config: &Configuration,
    selection: TestSelection,
) -> Result<Vec<TestCase>, Errors> {
    let mut tests = vec![];
    if selection.includes(TestKind::Declared) {
        tests.extend(declared_tests(program, &UserSourceFiles::of(config)));
    }
    if selection.includes(TestKind::DocTest) {
        tests.extend(
            collect_examples(program, &config.root_source_files)?
                .iter()
                .map(TestCase::of_example),
        );
    }
    Ok(tests)
}

/// `Test::test` and the values the `TEST[...]` pragmas name, among the global values of `program`
/// declared in `user_files`, in that order.
fn declared_tests(program: &Program, user_files: &UserSourceFiles) -> Vec<TestCase> {
    // The parser gives each `TEST[...]` pragma and each type signature its span.
    let in_user_files = |span: &Option<Span>| {
        let span = span
            .as_ref()
            .expect("a pragma or a declaration of a source has a span");
        user_files.contains_span(span)
    };

    let mut statements = program
        .test_statements
        .iter()
        .filter(|statement| in_user_files(&statement.src))
        .collect::<Vec<_>>();
    statements.sort_by(|lhs, rhs| lhs.src.cmp(&rhs.src));

    let mut tests = vec![];
    let test_function = test_function_full_name();
    if let Some(gv) = program.global_values.get(&test_function) {
        let named_by_pragma = statements
            .iter()
            .any(|statement| statement.target.name == test_function);
        if !named_by_pragma && in_user_files(&gv.decl_src) {
            tests.push(TestCase::of_value(&test_function, &gv.decl_src, false));
        }
    }
    for statement in statements {
        tests.push(TestCase::of_value(
            &statement.target.name,
            &statement.src,
            statement.ignore,
        ));
    }
    tests
}

/// The number of tests `fix test` runs at once where `--test-threads` is not given: the number of
/// CPUs, as the compiler counts them for its own worker threads.
pub fn default_test_threads() -> usize {
    num_cpus::get()
}

/// The error `fix test` reports where `options` select no test.
fn no_test_error(options: &TestOptions) -> Errors {
    if options.filters.is_empty() {
        return Errors::from_msg(
            "There are no tests to run.\n\
             HINT: `fix test` runs `Test::test`, the values specified by `TEST[...]`, and the Fix \
             examples in comments. The files that contain them must be listed in the `build` or \
             `build.test` section of the project file."
                .to_string(),
        );
    }
    let filters = options
        .filters
        .iter()
        .map(|filter| format!("`{}`", filter))
        .collect::<Vec<_>>()
        .join(" or ");
    Errors::from_msg(match options.exact {
        true => format!(
            "No test is named {}.\n\
             HINT: With `--exact`, specify the full name of a test, such as `Lib::parse_empty` or \
             `lib.fix:12`.",
            filters
        ),
        false => format!(
            "No test name contains {}.\n\
             HINT: Specify all or part of a test name, such as `Lib::parse_empty` or \
             `lib.fix:12`.",
            filters
        ),
    })
}

/// Tests `tests` under `config` and beside the sources `config` names, and hands `report` the index
/// in `tests` of each test with its outcome, as the outcome is known. The tests that run, run
/// `threads` at a time, each in a process of its own given the arguments `args`.
///
/// The tests are built together into one program, which is run once for each test to run (see
/// `TestBuild::dispatching`). Where that program fails to build and holds Fix examples, the sources
/// are built with the declared tests and without the examples. If they fail to build too, the error
/// is the sources': it is returned, and no test that would be built is reported. Otherwise each
/// example is built alone, which reports what is wrong with each, and the declared tests run from
/// the program of the sources. Where the program holds no example, the error of its build is
/// returned.
pub fn run_tests(
    config: &Configuration,
    tests: &[TestCase],
    args: &[String],
    threads: usize,
    mut report: impl FnMut(usize, TestOutcome),
) -> Result<(), Errors> {
    // Each test to build by its index, with whether it is run.
    let mut built = vec![];
    let mut ignored = vec![];
    for (index, test) in tests.iter().enumerate() {
        match &test.task {
            TestTask::Build { test, run } => built.push((index, test.clone(), *run)),
            TestTask::Ignore => ignored.push(index),
        }
    }
    let mut executables = vec![];
    let mut runs = vec![];
    // Builds the tests `tests` in one program, and adds the runs of those to run by it.
    let mut build_dispatching = |tests: Vec<(usize, BuiltTest, bool)>| -> Result<(), Errors> {
        let build =
            TestBuild::dispatching(tests.iter().map(|(_, test, _)| test.clone()).collect())?;
        executables.push(TemporaryExecutable::build(
            config.with_test_build(build),
            None,
        )?);
        for (dispatch_index, (index, _, to_run)) in tests.into_iter().enumerate() {
            if to_run {
                runs.push(Run {
                    test_index: index,
                    executable_index: executables.len() - 1,
                    dispatch_index: Some(dispatch_index),
                });
            } else {
                report(index, TestOutcome::Passed(String::new()));
            }
        }
        Ok(())
    };

    let has_examples = built
        .iter()
        .any(|(_, test, _)| matches!(test, BuiltTest::Example(_)));
    match build_dispatching(built.clone()) {
        Ok(()) => {}
        Err(errors) if !has_examples => return Err(errors),
        Err(_) => {
            let (values, examples): (Vec<_>, Vec<_>) = built
                .into_iter()
                .partition(|(_, test, _)| matches!(test, BuiltTest::Value(_)));
            build_dispatching(values)?;
            if examples.len() > 1 {
                info_msg(
                    "One of the Fix examples (i.e., the code blocks marked `fix` in the comments) \
                     does not compile, so the examples will be compiled one by one. This may take \
                     longer than usual.",
                );
            }
            for (index, example, to_run) in examples {
                let BuiltTest::Example(source) = example else {
                    unreachable!("the tests left after the values are the examples")
                };
                match TemporaryExecutable::build(
                    config.with_test_build(TestBuild::of_example(source, false)),
                    None,
                ) {
                    Err(errors) => report(index, TestOutcome::Failed(errors.to_string())),
                    Ok(_) if !to_run => report(index, TestOutcome::Passed(String::new())),
                    Ok(executable) => {
                        executables.push(executable);
                        runs.push(Run {
                            test_index: index,
                            executable_index: executables.len() - 1,
                            dispatch_index: None,
                        });
                    }
                }
            }
        }
    }

    // The sources have built, so the ignored tests are reported beside the tests that run.
    for index in ignored {
        report(index, TestOutcome::Ignored);
    }
    run_in_parallel(&executables, &runs, args, threads, report);
    Ok(())
}

/// A run of a test by one of the executables built.
struct Run {
    /// The index of the test.
    test_index: usize,
    /// The index of the executable among those built.
    executable_index: usize,
    /// The index the dispatcher of the executable runs the test by, or `None` where the executable
    /// has no dispatcher and runs the test alone.
    dispatch_index: Option<usize>,
}

/// Runs each run of `runs` by the executables `executables`, `threads` at a time, giving each the
/// arguments `args`, and hands `report` the index of its test with its outcome, in the order the
/// runs end.
fn run_in_parallel(
    executables: &[TemporaryExecutable],
    runs: &[Run],
    args: &[String],
    threads: usize,
    mut report: impl FnMut(usize, TestOutcome),
) {
    assert!(threads > 0, "the tests run on at least one thread");
    // The commands are made here, so that the threads below share the commands alone.
    let commands = runs
        .iter()
        .map(|run| {
            let command = run_command(&executables[run.executable_index], run.dispatch_index, args)
                .map_err(|errors| errors.to_string());
            (run.test_index, command)
        })
        .collect::<Vec<_>>();
    let commands = Mutex::new(commands.into_iter());
    let (sender, receiver) = mpsc::channel();
    thread::scope(|scope| {
        for _ in 0..threads.min(runs.len()) {
            let sender = sender.clone();
            let commands = &commands;
            scope.spawn(move || loop {
                let Some((index, command)) = commands.lock().unwrap().next() else {
                    break;
                };
                let outcome = match command {
                    Ok(command) => run_outcome(command),
                    Err(failure) => TestOutcome::Failed(failure),
                };
                sender
                    .send((index, outcome))
                    .expect("the outcomes are received until every run has ended");
            });
        }
        // The loop below ends once every thread has dropped its sender.
        drop(sender);
        for (index, outcome) in receiver {
            report(index, outcome);
        }
    });
}

/// The command that runs the test the executable `executable` runs by the index `dispatch_index`,
/// or the one test it runs where it has no dispatcher, given the arguments `args`.
fn run_command(
    executable: &TemporaryExecutable,
    dispatch_index: Option<usize>,
    args: &[String],
) -> Result<Command, Errors> {
    let mut command = executable.command()?;
    command.args(args);
    if let Some(index) = dispatch_index {
        command.env(TEST_INDEX_ENV_VAR, index.to_string());
    }
    Ok(command)
}

/// Runs `command`, the program of a test, and returns its outcome with what the program wrote:
/// passed where the program exited with status 0, and failed otherwise, with how it ended.
fn run_outcome(command: Command) -> TestOutcome {
    match run_collecting_output(command) {
        Err(e) => TestOutcome::Failed(program_run_failure_report(&e)),
        Ok((status, output)) => {
            let output = String::from_utf8_lossy(&output).into_owned();
            match status.success() {
                true => TestOutcome::Passed(output),
                false => TestOutcome::Failed(format!("{}\n{}", program_end_report(status), output)),
            }
        }
    }
}

/// How long `run_collecting_output` keeps reading the output of a program after it has exited. A
/// process the program started can hold the pipe open after the program has exited, and what it
/// writes after this time is left out of the output.
const OUTPUT_GRACE_PERIOD: Duration = Duration::from_millis(100);

/// Runs `command` with no standard input, and returns how it ended and what it wrote to its
/// standard output and its standard error. The two are written into one pipe, so what they hold
/// stands in the order the program wrote it.
///
/// The run ends when the program exits. The output is what reached the pipe until the pipe closed,
/// or until `OUTPUT_GRACE_PERIOD` after the exit where a process the program started keeps it open.
/// The pipe is read on a thread of its own, so the output the program wrote just before it exited
/// is left out too where that thread is not scheduled within `OUTPUT_GRACE_PERIOD`.
fn run_collecting_output(mut command: Command) -> io::Result<(ExitStatus, Vec<u8>)> {
    let (mut reader, writer) = io::pipe()?;
    command
        .stdin(Stdio::null())
        .stdout(writer.try_clone()?)
        .stderr(writer);
    let mut child = command.spawn()?;
    // The command holds the write ends it handed the program, and dropping it closes them, so that
    // the reader below sees the end of the pipe once the processes holding it have closed theirs.
    drop(command);
    // The reader runs on a thread of its own, so that it can be left behind while a process the
    // program started holds the pipe open; it ends when that process closes the pipe.
    let (sender, receiver) = mpsc::channel();
    thread::spawn(move || {
        let mut chunk = [0u8; 4096];
        loop {
            let read = match reader.read(&mut chunk) {
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                read => read,
            };
            let end = matches!(read, Ok(0) | Err(_));
            if sender.send(read.map(|n| chunk[..n].to_vec())).is_err() || end {
                break;
            }
        }
    });
    let status = child.wait()?;
    let deadline = Instant::now() + OUTPUT_GRACE_PERIOD;
    let mut output = vec![];
    // The deadline is checked before each chunk, since `recv_timeout` hands over a chunk already
    // queued however late it is called.
    while let Some(left) = deadline.checked_duration_since(Instant::now()) {
        let read = match receiver.recv_timeout(left) {
            Ok(read) => read,
            Err(RecvTimeoutError::Timeout) => break,
            Err(RecvTimeoutError::Disconnected) => {
                unreachable!("the reader sends the end of the pipe before it stops")
            }
        };
        match read? {
            chunk if chunk.is_empty() => break,
            chunk => output.extend(chunk),
        }
    }
    Ok((status, output))
}

/// Tests the one test of `tests` under `config`, built alone, and keeps the executable it was built
/// into at `out_path`. `report` is handed the index of the test with its outcome. Where the build
/// fails, the error is returned when it lies in the sources: for a declared test, and for a Fix
/// example when the sources fail to build without the example too. A Fix example that fails to
/// build where the sources build is reported as a failed test.
fn test_keeping_executable(
    config: Configuration,
    tests: &[TestCase],
    args: &[String],
    out_path: &Path,
    mut report: impl FnMut(usize, TestOutcome),
) -> Result<(), Errors> {
    let [test] = tests else {
        return Err(Errors::from_msg(format!(
            "`-o` requires exactly one test, but {} tests are selected.\n\
             HINT: Select one by name, for example: `fix test --filter {} --exact -o {}`.",
            tests.len(),
            tests[0].name,
            out_path.display()
        )));
    };
    let (built, to_run) = match &test.task {
        TestTask::Build { test, run } => (test, *run),
        TestTask::Ignore => {
            return Err(Errors::from_msg(format!(
                "`-o` cannot be used with the ignored test `{}`.",
                test.name
            )))
        }
    };
    let build = match built {
        BuiltTest::Value(value) => TestBuild::of_value(value.clone()),
        BuiltTest::Example(source) => TestBuild::of_example(source.clone(), true),
    };
    let executable = match TemporaryExecutable::build(config.with_test_build(build), Some(out_path))
    {
        Ok(executable) => executable,
        Err(errors) if matches!(built, BuiltTest::Value(_)) => return Err(errors),
        Err(errors) => {
            TemporaryExecutable::build(
                config.with_test_build(TestBuild::dispatching(vec![])?),
                None,
            )?;
            report(0, TestOutcome::Failed(errors.to_string()));
            return Ok(());
        }
    };
    let outcome = match to_run {
        false => TestOutcome::Passed(String::new()),
        true => match run_command(&executable, None, args) {
            Ok(command) => run_outcome(command),
            Err(errors) => TestOutcome::Failed(errors.to_string()),
        },
    };
    executable.keep_at(out_path);
    report(0, outcome);
    Ok(())
}

/// The outcomes of the tests `fix test` runs, which it reports as they are known and sums up once
/// every test has ended.
struct Report<'a> {
    /// The tests, in the order what they wrote is shown in.
    tests: &'a [TestCase],
    /// The outcome of each test of `tests`, at its index there, once it is known.
    outcomes: Vec<Option<TestOutcome>>,
}

/// How many tests passed, failed and were ignored.
#[derive(Default)]
struct Counts {
    passed: usize,
    failed: usize,
    ignored: usize,
}

impl Counts {
    /// The counts of `outcomes`.
    fn of<'b>(outcomes: impl Iterator<Item = &'b TestOutcome>) -> Self {
        let mut counts = Counts::default();
        for outcome in outcomes {
            match outcome {
                TestOutcome::Passed(_) => counts.passed += 1,
                TestOutcome::Failed(_) => counts.failed += 1,
                TestOutcome::Ignored => counts.ignored += 1,
            }
        }
        counts
    }

    /// The counts as the summary writes them, each padded on the left to the width of the same
    /// count of `total`. The tests `total` counts include these tests.
    ///
    /// # Examples
    /// Where `self` counts 3 passed, 1 failed and 0 ignored tests and `total` counts 12, 1 and 1,
    /// the result is `" 3 passed, 1 failed, 0 ignored"`.
    fn to_aligned_string(&self, total: &Counts) -> String {
        let align = |count: usize, total_count: usize| {
            assert!(
                count <= total_count,
                "{} tests of the {} counted",
                count,
                total_count
            );
            format!("{:>width$}", count, width = total_count.to_string().len())
        };
        format!(
            "{} passed, {} failed, {} ignored",
            align(self.passed, total.passed),
            align(self.failed, total.failed),
            align(self.ignored, total.ignored)
        )
    }
}

/// The lines that sum up a run of the tests: the counts of all of them, `total`, and those of each
/// kind in `counts_by_kind`. The counts of one column end at the same position.
///
/// # Examples
/// ```text
/// test result:   12 passed, 1 failed, 1 ignored.
///     tests:      9 passed, 0 failed, 1 ignored.
///     doc tests:  3 passed, 1 failed, 0 ignored.
/// ```
fn summary(total: &Counts, counts_by_kind: &[(TestKind, Counts)]) -> String {
    let rows = iter::once(("test result:".to_string(), total))
        .chain(
            counts_by_kind
                .iter()
                .map(|(kind, counts)| (format!("    {}:", kind.summary_head()), counts)),
        )
        .collect::<Vec<_>>();
    let head_width = rows.iter().map(|(head, _)| head.len()).max();
    let head_width = head_width.expect("the summary has the line counting all the tests");
    rows.iter()
        .map(|(head, counts)| {
            format!(
                "{:<head_width$} {}.\n",
                head,
                counts.to_aligned_string(total)
            )
        })
        .collect()
}

impl<'a> Report<'a> {
    /// The report of `tests`, none of whose outcomes is known yet.
    fn new(tests: &'a [TestCase]) -> Self {
        Report {
            tests,
            outcomes: tests.iter().map(|_| None).collect(),
        }
    }

    /// Records `outcome` as the outcome of the test at `index` and writes its progress line.
    ///
    /// # Examples
    /// `test Lib::parse_empty ... ok`, and `doc test lib.fix:9 ... FAILED`
    fn add(&mut self, index: usize, outcome: TestOutcome) {
        let test = &self.tests[index];
        let status = match &outcome {
            TestOutcome::Passed(_) => "ok".green(),
            TestOutcome::Failed(_) => "FAILED".red(),
            TestOutcome::Ignored => "ignored".normal(),
        };
        eprintln!("{} {} ... {}", test.kind.line_head(), test.name, status);
        assert!(
            self.outcomes[index].is_none(),
            "the test {} is reported once",
            test.name
        );
        self.outcomes[index] = Some(outcome);
    }

    /// Writes, where `show_output` holds, what each passed test wrote and the names of the passed
    /// tests; then what each failed test wrote and the names of the failed tests; and then the
    /// counts of the tests: all of them, and those of each kind `selection` runs. Returns whether no
    /// test failed.
    fn finish(self, selection: TestSelection, show_output: bool) -> bool {
        let outcomes = self
            .tests
            .iter()
            .zip(&self.outcomes)
            .map(|(test, outcome)| {
                let outcome = outcome
                    .as_ref()
                    .unwrap_or_else(|| panic!("the test {} is reported", test.name));
                (test, outcome)
            })
            .collect::<Vec<_>>();
        // The tests whose outcomes `text_of` gives a text for, each with that text.
        let results = |text_of: fn(&TestOutcome) -> Option<&String>| {
            outcomes
                .iter()
                .filter_map(|(test, outcome)| Some((*test, text_of(outcome)?)))
                .collect::<Vec<_>>()
        };
        if show_output {
            write_results(
                "successes",
                &results(|outcome| match outcome {
                    TestOutcome::Passed(output) => Some(output),
                    _ => None,
                }),
            );
        }
        let failures = results(|outcome| match outcome {
            TestOutcome::Failed(failure) => Some(failure),
            _ => None,
        });
        write_results("failures", &failures);
        eprintln!();
        let total = Counts::of(outcomes.iter().map(|(_, outcome)| *outcome));
        let counts_by_kind = TestKind::ALL
            .into_iter()
            .filter(|kind| selection.includes(*kind))
            .map(|kind| {
                let counts = Counts::of(
                    outcomes
                        .iter()
                        .filter(|(test, _)| test.kind == kind)
                        .map(|(_, outcome)| *outcome),
                );
                (kind, counts)
            })
            .collect::<Vec<_>>();
        eprint!("{}", summary(&total, &counts_by_kind));
        failures.is_empty()
    }
}

/// Writes the section of the tests of `results`, each paired with the text to show for it: a block
/// headed by the name of the test for each nonempty text, and then the line `<section>:` and the
/// names of all the tests. Writes nothing where `results` is empty.
///
/// # Examples
/// ```text
///
/// ---- Lib::parse_empty (lib.fix:40) ----
/// The program ended with signal: 6 (SIGABRT) (core dumped).
/// Assertion failed!: parse("")
///
/// failures:
///     Lib::parse_empty
/// ```
fn write_results(section: &str, results: &[(&TestCase, &String)]) {
    if results.is_empty() {
        return;
    }
    for (test, text) in results.iter().filter(|(_, text)| !text.is_empty()) {
        eprintln!();
        match &test.declared_at {
            Some(declared_at) => eprintln!("---- {} ({}) ----", test.name, declared_at),
            None => eprintln!("---- {} ----", test.name),
        }
        eprintln!("{}", text.trim_end());
    }
    eprintln!();
    eprintln!("{}:", section);
    for (test, _) in results {
        eprintln!("    {}", test.name);
    }
}
