use crate::{
    ast::type_env::TypeEnv,
    commands::run::{program_end_report, run},
    configuration::{Configuration, DeprecationMode, OutputFileType, ValgrindTool},
    constants::{COMPILER_TEST_WORKING_PATH, FIX_CONFIG_FILE_NAME},
    env_vars::MAX_OPT_LEVEL_VAR,
    error::{panic_if_err, panic_with_msg, Errors},
    generator::Generator,
    misc::{save_temporary_source, Map},
    parse::parser::check_grammar_accepts,
    target_triple::BuildTarget,
};
use colored::control;
use git2::{IndexAddOption, Repository, Signature};
use inkwell::{
    context::Context, memory_buffer::MemoryBuffer, module::Module, targets::TargetMachine,
};
use std::{
    env,
    ffi::OsString,
    fs::{self, remove_file, File},
    io,
    path::{Path, PathBuf},
    process::{Child, Command, ExitStatus, Output, Stdio},
    sync::{Arc, Once},
    thread::sleep,
    time::{Duration, Instant},
};
use tempfile::TempDir;

/// Guards the one `cargo build` of the `fix` binary a test process runs.
static BUILD_FIX: Once = Once::new();

/// Build the `fix` binary in release mode. Incremental compilation makes this a
/// fast freshness check once the binary is already built, so it is cheap for
/// every test to call. Thread-safe and builds at most once per test process:
/// the first caller runs `cargo build`, and every concurrent caller blocks in
/// `call_once` until that build finishes, so once this returns the binary at
/// `fix_binary_path()` is fully written and safe to execute.
fn build_fix() {
    BUILD_FIX.call_once(|| {
        let output = Command::new("cargo")
            .arg("build")
            .arg("--release")
            .output()
            .expect("Failed to run cargo build --release");

        if !output.status.success() {
            eprintln!("{}", String::from_utf8_lossy(&output.stderr));
            panic!("Failed to build fix in release mode");
        }
    });
}

/// Absolute path to the directory holding this worktree's freshly built `fix`
/// binary. Honors `CARGO_TARGET_DIR`; otherwise the crate's own `target`
/// directory. Because each git worktree compiles into its own target
/// directory, this resolves to a different binary per worktree — so tests
/// running concurrently in several worktrees exercise their own build and
/// never share an install location.
fn fix_binary_dir() -> PathBuf {
    let target_dir = env::var_os("CARGO_TARGET_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("target"));
    target_dir.join("release")
}

/// Absolute path to this worktree's freshly built `fix` binary.
fn fix_binary_path() -> PathBuf {
    fix_binary_dir().join("fix")
}

/// `PATH` with `dir` in front, so a command looked up by name is found in `dir` first.
pub fn path_env_with_dir_in_front(dir: PathBuf) -> OsString {
    let mut dirs = vec![dir];
    if let Some(path) = env::var_os("PATH") {
        dirs.extend(env::split_paths(&path));
    }
    env::join_paths(dirs).expect("The directory path contains a path separator.")
}

/// A `Command` that runs this worktree's freshly built `fix` binary by absolute
/// path. Building is triggered (once) first, so the returned command always
/// targets a complete binary. The absolute path pins the run to the binary the
/// test just built; the `fix` on `PATH` is one a parallel worktree may be
/// overwriting.
pub fn fix_command() -> Command {
    build_fix();
    let mut command = Command::new(fix_binary_path());
    // A test project may look `fix` up by name from its own subprocess (e.g. cp-library's IO test
    // runs `fix run` on a generated program), and such a lookup has to find the binary under test.
    command.env("PATH", path_env_with_dir_in_front(fix_binary_dir()));
    command
}

/// A `fix_command` that takes `home` for the home directory of the user, so that the configuration
/// file it reads and the caches it keeps for the user are the test's own.
pub fn fix_command_in_home(home: &Path) -> Command {
    let mut command = fix_command();
    command
        .env("HOME", home)
        .env("XDG_CACHE_HOME", home.join(".cache"));
    command
}

/// Makes `home` a home directory whose configuration file names the registry at `registry`, a URL
/// or a path.
pub fn write_home_with_registry(home: &Path, registry: &str) {
    fs::create_dir_all(home).expect("Failed to create the home directory");
    fs::write(
        home.join(FIX_CONFIG_FILE_NAME),
        format!("registries = [\"{}\"]\n", registry),
    )
    .expect("Failed to write the configuration file");
}

/// The text of a registry file that lists the project `name` at the git repository `git`.
pub fn registry_listing(name: &str, git: &str) -> String {
    format!("[[projects]]\nname = \"{}\"\ngit = \"{}\"\n", name, git)
}

/// A `fix <subcommand>` command that works at `opt_level`, whatever level the suite is being run
/// at. Use this for a test whose subject is a level: an optimization the compiler performs there, a
/// program shape only that level produces, or a build that has to be reachable at it.
///
/// The suite runs under the level `MAX_OPT_LEVEL_VAR` names, and that level caps the one `-O` asks
/// for, so the variable is pinned to `opt_level` beside the argument. `-O` belongs to the
/// subcommand, so the returned command carries `subcommand` with the level after it.
pub fn fix_command_at_opt_level(subcommand: &str, opt_level: &str) -> Command {
    let mut command = fix_command();
    command
        .arg(subcommand)
        .args(["-O", opt_level])
        .env(MAX_OPT_LEVEL_VAR, opt_level);
    command
}

/// A `fix build` command for a Fix source generated by a test, which is written into `dir` and
/// compiled at `opt_level`. The command runs in `dir`, so the compiler's working files land beside
/// the source. Use this for a test that drives the `fix` binary itself.
///
/// The returned command is ready to spawn, and the caller adds what it needs on top — an output
/// path, redirected streams. The compiler itself is built while this command is constructed, so a
/// caller that times the spawn measures the build of `source` alone.
pub fn fix_build_source_command(dir: &Path, source: &str, opt_level: &str) -> Command {
    let src_path = dir.join("generated.fix");
    fs::write(&src_path, source).expect("Failed to write the generated source file");
    let mut command = fix_command_at_opt_level("build", opt_level);
    command.arg("--file").arg(&src_path).current_dir(dir);
    command
}

/// Builds `source` at `opt_level` with `build_args` on the build command, returning the temporary
/// directory the build ran in and the path of the program it produced. The directory holds the
/// program, so the caller keeps it alive for as long as the program is to be run.
///
/// Fails the test unless the build succeeds, and — where `timeout` is given — unless it finishes
/// within it. `description` names what is being compiled, as a phrase that reads after
/// "compiling", e.g. "a chain of 2400 `let`s".
pub fn build_program(
    source: &str,
    opt_level: &str,
    build_args: &[&str],
    timeout: Option<Duration>,
    description: &str,
) -> (TempDir, PathBuf) {
    build_program_running(source, opt_level, build_args, description, |command| {
        let mut child = command.spawn().expect("Failed to execute fix build");
        match timeout {
            Some(timeout) => {
                wait_within(&mut child, timeout, &format!("compiling {}", description))
            }
            None => child.wait().expect("Failed to wait for fix build"),
        }
    })
}

/// Builds `source` at `opt_level` as `build_program` does, with no timeout, and returns with the
/// directory and the program the number of instructions the build executed in user space, over the
/// `fix build` process and every thread it starts. The count is `None` where the machine does not
/// let the test take it: on a system other than Linux, or where `perf_event_paranoid` forbids it.
///
/// Use this for a test whose subject is how much work a build does. The count stays where it is on
/// a loaded or a slower machine, where the time of the same build moves severalfold.
pub fn build_program_counting_instructions(
    source: &str,
    opt_level: &str,
    description: &str,
) -> (TempDir, PathBuf, Option<u64>) {
    let mut instructions = None;
    let (temp_dir, program_path) =
        build_program_running(source, opt_level, &[], description, |command| {
            let (status, count) = count_instructions(|| {
                command
                    .spawn()
                    .expect("Failed to execute fix build")
                    .wait()
                    .expect("Failed to wait for fix build")
            });
            instructions = count;
            status
        });
    (temp_dir, program_path, instructions)
}

/// Builds `source` as `build_program` describes, handing the build command to `run`, which spawns
/// it, waits for it, and returns its exit status.
fn build_program_running(
    source: &str,
    opt_level: &str,
    build_args: &[&str],
    description: &str,
    run: impl FnOnce(&mut Command) -> ExitStatus,
) -> (TempDir, PathBuf) {
    let temp_dir = TempDir::new().expect("Failed to create temp directory");
    let program_path = temp_dir.path().join("program");

    // The compiler's diagnostics go to a file, which is read once the child has exited. A pipe
    // left unread that long fills its buffer and blocks the very build being timed.
    let log_path = temp_dir.path().join("build.log");
    let log = File::create(&log_path).expect("Failed to create the build log");
    let log_for_stderr = log
        .try_clone()
        .expect("Failed to clone the build log handle");

    let mut command = fix_build_source_command(temp_dir.path(), source, opt_level);
    command
        .arg("-o")
        .arg(&program_path)
        .args(build_args)
        .stdout(Stdio::from(log))
        .stderr(Stdio::from(log_for_stderr));
    let status = run(&mut command);
    assert!(
        status.success(),
        "compiling {} failed: {}\n{}",
        description,
        status,
        fs::read_to_string(&log_path).expect("Failed to read the build log")
    );

    (temp_dir, program_path)
}

/// Runs `work` and returns its result together with the instructions executed in user space by the
/// calling thread and by every process and thread it starts within `work`, or `None` where the
/// machine does not let the count be taken. A child adds its count once it has exited, so `work`
/// waits for the children whose instructions are to be counted.
#[cfg(target_os = "linux")]
fn count_instructions<T>(work: impl FnOnce() -> T) -> (T, Option<u64>) {
    use perf_event::{events::Hardware, Builder};
    let mut builder = Builder::new().kind(Hardware::INSTRUCTIONS);
    builder.inherit(true);
    let mut counter = match builder.build() {
        Ok(counter) => counter,
        Err(_) => return (work(), None),
    };
    counter
        .enable()
        .expect("Failed to enable the instruction counter");
    let result = work();
    counter
        .disable()
        .expect("Failed to disable the instruction counter");
    let count = counter
        .read()
        .expect("Failed to read the instruction counter");
    (result, Some(count))
}

/// Runs `work`. Counting instructions takes Linux's performance counters, so the count is `None`.
#[cfg(not(target_os = "linux"))]
fn count_instructions<T>(work: impl FnOnce() -> T) -> (T, Option<u64>) {
    (work(), None)
}

/// Builds, at `-O max` with each function in a compilation unit of its own, a program in which
/// twelve exported functions read the global `global` defines, and asserts that the program holds
/// what the global holds once: it takes less than twice `held_bytes`. Each unit reading the global
/// defines its storage, so that the unit sees what it holds, and the linker keeps one of those
/// definitions.
///
/// The program's own code counts toward the bound as well, so `held_bytes` has to be much larger
/// than the code: a few hundred kilobytes or more.
///
/// # Arguments
/// * `global` - the declaration and the definition of the global the readers read.
/// * `reader_body` - the body of a reader, an `I64 -> I64` function, given a stride that differs
///   per reader, so that no two readers are the same function.
/// * `description` - what is being compiled, as a phrase that reads after "compiling".
pub fn assert_global_read_from_many_units_is_held_once(
    global: &str,
    reader_body: impl Fn(usize) -> String,
    held_bytes: u64,
    description: &str,
) {
    const READER_COUNT: usize = 12;
    // Each reader is exported, so that it keeps a unit of its own at `--cu-size 1`.
    let readers = (0..READER_COUNT)
        .map(|k| {
            format!(
                "reader{k} : I64 -> I64;\n\
                 reader{k} = {body};\n\
                 FFI_EXPORT[reader{k}, fixtest_reader{k}];\n",
                body = reader_body(k + 3)
            )
        })
        .collect::<Vec<_>>()
        .join("\n");
    let source = format!(
        "module Main;\n\
         \n\
         {global}\n\
         \n\
         {readers}\n\
         main : IO ();\n\
         main = println(reader0(1).to_string);\n"
    );
    let (_temp_dir, program) =
        build_program(&source, "max", &["--cu-size", "1"], None, description);
    let program_bytes = fs::metadata(&program)
        .expect("Failed to read the size of the program")
        .len();
    assert!(
        program_bytes < 2 * held_bytes,
        "compiling {}: the program takes {} bytes, which holds the global's {} bytes more than \
         once",
        description,
        program_bytes,
        held_bytes
    );
}

/// Builds `source` at `opt_level` and runs the program it produces, returning what the program
/// printed with the surrounding whitespace removed. Fails the test unless the build finishes
/// within `timeout` and both the build and the program exit successfully.
///
/// Use this for a test whose subject is how long a build takes: the deadline turns a compiler that
/// has become superlinear in the shape being compiled into a failure, where waiting for it out
/// would occupy the machine for as long as the shape takes.
///
/// # Arguments
/// * `description` — what is being compiled, as a phrase that reads after "compiling": it is what
///   a failure names, e.g. "a chain of 2400 `let`s".
pub fn build_within_and_run(
    source: &str,
    opt_level: &str,
    timeout: Duration,
    description: &str,
) -> String {
    let (_temp_dir, program_path) =
        build_program(source, opt_level, &[], Some(timeout), description);
    run_program(&program_path, description)
}

/// Builds `source` at `opt_level` in fewer than `max_instructions` instructions, as
/// `build_program_counting_instructions` counts them, runs the program, and returns what it printed
/// on stdout with the surrounding whitespace removed. Where the machine does not let the test count
/// instructions, the bound goes unchecked, and the test says so on stderr.
///
/// Use this for a test whose subject is how much work a build does.
///
/// # Arguments
/// * `description` — what is being compiled, as a phrase that reads after "compiling": it is what
///   a failure names, e.g. "a chain of 2400 `let`s".
pub fn build_within_instructions_and_run(
    source: &str,
    opt_level: &str,
    max_instructions: u64,
    description: &str,
) -> String {
    let (_temp_dir, program_path, instructions) =
        build_program_counting_instructions(source, opt_level, description);
    match instructions {
        Some(instructions) => assert!(
            instructions < max_instructions,
            "compiling {} executed {} instructions, beyond the bound of {}",
            description,
            instructions,
            max_instructions
        ),
        None => eprintln!(
            "compiling {}: this machine does not let the test count instructions, so the bound \
             went unchecked",
            description
        ),
    }
    run_program(&program_path, description)
}

/// Runs the program at `program_path`, compiled from what `description` names, and returns what it
/// printed on stdout with the surrounding whitespace removed. Fails the test unless it exits
/// successfully.
fn run_program(program_path: &Path, description: &str) -> String {
    let output = Command::new(program_path)
        .output()
        .expect("Failed to run the compiled program");
    assert!(
        output.status.success(),
        "the program compiled from {} exited with {}",
        description,
        output.status
    );
    String::from_utf8_lossy(&output.stdout).trim().to_string()
}

/// Builds `source` at `opt_level` with the RC IR dumped, runs the program, and returns the RC IR of
/// every module.
///
/// Running the program is what keeps the dump honest: what a test asserts on then comes off a build
/// that is known to answer correctly.
///
/// # Arguments
/// * `opt_level` - the level to build at, which decides which optimizations the dump shows.
/// * `expected_output` - what the program prints on stdout, with the surrounding whitespace removed.
/// * `description` - what is being compiled, as a phrase that reads after "compiling".
pub fn build_run_and_read_rc_ir(
    source: &str,
    opt_level: &str,
    expected_output: &str,
    description: &str,
) -> String {
    let (temp_dir, program_path) = build_program(
        source,
        opt_level,
        &["--emit-rc-ir", "all"],
        Some(Duration::from_secs(600)),
        description,
    );

    let output = Command::new(&program_path)
        .output()
        .expect("Failed to run the compiled program");
    assert!(
        output.status.success(),
        "the program compiled from {} exited with {}",
        description,
        output.status
    );
    assert_eq!(
        String::from_utf8_lossy(&output.stdout).trim(),
        expected_output,
        "the program compiled from {} should answer the same at -O {}",
        description,
        opt_level
    );

    read_rc_ir_dump(temp_dir.path())
}

/// Builds the project in `project_dir` at the `max` optimization level with `--emit-rc-ir <filter>`,
/// and returns the dump the build wrote to `dump_file` under `.fixlang/`. Fails the test when the
/// build fails.
///
/// The dump comes back without the marker `[in_range]` of an operation whose range check is
/// dropped, so that a test about another property of an operation finds it by one name.
pub fn build_project_and_read_rc_ir(project_dir: &Path, filter: &str, dump_file: &str) -> String {
    let output = fix_command_at_opt_level("build", "max")
        .arg("--emit-rc-ir")
        .arg(filter)
        .current_dir(project_dir)
        .output()
        .expect("Failed to execute fix build --emit-rc-ir");

    assert_succeeded(&output, "fix build --emit-rc-ir should succeed.");
    read_rc_ir_dump_file(project_dir, dump_file).replace("[in_range]", "")
}

/// Builds the project in `project_dir` at `opt_level` with the RC IR dumped, runs the program, and
/// returns the RC IR of every module.
///
/// Running the program is what keeps the dump honest: what a test asserts on then comes off a build
/// that is known to answer correctly.
///
/// # Arguments
/// * `opt_level` - the level to build at, which decides which optimizations the dump shows.
/// * `expected_output` - what the program prints on stdout, with the surrounding whitespace removed.
pub fn build_project_run_and_read_rc_ir(
    project_dir: &Path,
    opt_level: &str,
    expected_output: &str,
) -> String {
    let build = fix_command_at_opt_level("build", opt_level)
        .args(["--emit-rc-ir", "all"])
        .current_dir(project_dir)
        .output()
        .expect("Failed to execute fix build");
    assert_succeeded(
        &build,
        &format!("the build should succeed at -O {}.", opt_level),
    );

    let run = Command::new(project_dir.join("a.out"))
        .current_dir(project_dir)
        .output()
        .expect("Failed to execute the built program");
    assert!(
        run.status.success(),
        "the built program should run cleanly at -O {}, but exited with {}.\nstderr: {}",
        opt_level,
        run.status,
        String::from_utf8_lossy(&run.stderr),
    );
    assert_eq!(
        String::from_utf8_lossy(&run.stdout).trim(),
        expected_output,
        "the program should answer the same at -O {}",
        opt_level
    );

    read_rc_ir_dump(project_dir)
}

/// The RC IR of every module, read out of the dump a build with `--emit-rc-ir all` left in `dir`.
pub fn read_rc_ir_dump(dir: &Path) -> String {
    read_rc_ir_dump_file(dir, "rc_ir.post.txt")
}

/// The dump `dump_file` that a build with `--emit-rc-ir` left under `.fixlang/` in `dir`.
fn read_rc_ir_dump_file(dir: &Path, dump_file: &str) -> String {
    let dump_path = dir.join(".fixlang").join(dump_file);
    fs::read_to_string(&dump_path)
        .unwrap_or_else(|e| panic!("failed to read {}: {}", dump_path.display(), e))
}

/// Every function of an RC IR dump whose signature line names `name_part`: that line and the lines
/// under it, up to the line that opens the next function or global.
///
/// A dump names a function with `fn ` and a global with `global `, and the last function of a dump
/// is followed by the globals, so both open a new item and both end the one before.
pub fn rc_ir_function_bodies(dump: &str, name_part: &str) -> Vec<String> {
    rc_ir_function_bodies_naming_all(dump, &[name_part])
}

/// Every function of an RC IR dump whose signature line contains each of `name_parts`, delimited
/// as `rc_ir_function_bodies` delimits it.
pub fn rc_ir_function_bodies_naming_all(dump: &str, name_parts: &[&str]) -> Vec<String> {
    let mut bodies = vec![];
    let mut current_body: Option<Vec<&str>> = None;
    for line in dump.lines() {
        if line.starts_with("fn ") || line.starts_with("global ") {
            if let Some(body) = current_body.take() {
                bodies.push(body.join("\n"));
            }
            current_body = (line.starts_with("fn ")
                && name_parts.iter().all(|part| line.contains(part)))
            .then(Vec::new);
        }
        if let Some(body) = current_body.as_mut() {
            body.push(line);
        }
    }
    if let Some(body) = current_body {
        bodies.push(body.join("\n"));
    }
    bodies
}

/// The text of an RC IR dump line from the `=` to the first opening parenthesis, where it holds no
/// space: the function a call names, or the name of a `Builtin` op spelled with its operands.
///
/// # Examples
/// `rc_ir_callee_of("let t = Main::tally#borrowB(arr, i)")` yields `Some("Main::tally#borrowB")`, and
/// a line binding `closure f[c]` yields `None`.
pub fn rc_ir_callee_of(line: &str) -> Option<&str> {
    let (_, rhs) = line.split_once(" = ")?;
    let (callee, _) = rhs.split_once('(')?;
    (!callee.contains(' ')).then_some(callee)
}

/// Whether the RC IR function `body`, as `rc_ir_function_bodies` gives it, builds no closure that
/// stores something. A closure that captures nothing carries a null capture pointer and allocates
/// nothing, so it passes.
pub fn builds_no_closure_storing_anything(body: &str) -> bool {
    body.lines()
        .filter(|line| line.contains("= closure "))
        .all(|line| line.trim_end().ends_with("[]"))
}

/// Builds `source` at `opt_level` with `build_args` on the build command, runs the program it
/// produces, and returns what the program printed with the surrounding whitespace removed. Fails
/// the test unless the program exits successfully within `timeout`.
///
/// Use this for a test whose subject is how long the compiled program runs: the deadline turns
/// generated code that has become superlinear in the shape of the value it works on into a
/// failure, where waiting for it out would occupy the machine for as long as that shape takes.
///
/// # Arguments
/// * `description` — what is being run, as a phrase that reads after "running": it is what a
///   failure names, e.g. "a value whose 41 objects are reached by 2^40 paths".
pub fn build_and_run_within(
    source: &str,
    opt_level: &str,
    build_args: &[&str],
    timeout: Duration,
    description: &str,
) -> String {
    let (temp_dir, program_path) = build_program(source, opt_level, build_args, None, description);

    // The program's output goes to a file, which is read once it has exited. A pipe left unread
    // that long fills its buffer and blocks the very run being timed.
    let output_path = temp_dir.path().join("program.out");
    let output_file = File::create(&output_path).expect("Failed to create the program output file");
    let mut child = Command::new(&program_path)
        .stdout(Stdio::from(output_file))
        .spawn()
        .expect("Failed to run the compiled program");
    let status = wait_within(&mut child, timeout, &format!("running {}", description));
    assert!(
        status.success(),
        "running {} exited with {}",
        description,
        status
    );
    fs::read_to_string(&output_path)
        .expect("Failed to read the program output file")
        .trim()
        .to_string()
}

/// Which of a build's emitted LLVM IR files to read. The selection reads the file names
/// `Configuration::get_output_llvm_ir_path` gives them.
pub enum EmittedIr {
    /// Every module, as the code generator wrote it and as the pass pipeline left it.
    All,
    /// Each module as the code generator wrote it, before the LLVM pass pipeline ran.
    BeforeOptimization,
    /// Each module as the LLVM pass pipeline left it.
    AfterOptimization,
}

impl EmittedIr {
    /// Whether a file of the build directory named `name` is one this selection reads.
    fn selects(&self, name: &str) -> bool {
        let is_generated = name.ends_with(".ll") && !name.ends_with("_optimized.ll");
        match self {
            EmittedIr::All => name.ends_with(".ll"),
            EmittedIr::BeforeOptimization => is_generated,
            EmittedIr::AfterOptimization => name.ends_with("_optimized.ll"),
        }
    }
}

/// The LLVM IR a `--emit-llvm` build wrote into `dir`, one string per module, in file-name order.
///
/// A build names its files after the compilation units it produced, so the files an earlier build
/// left in the same directory survive it. Give each build a directory of its own where the IR is to
/// be attributed to it.
///
/// Each compilation unit is optimized on its own, so what LLVM decides is decided within one
/// module: a module numbers its attribute groups for itself, and a unit reading a global another
/// unit owns carries a copy of that global's accessor. A test reading either takes the module it
/// means out of this.
pub fn emitted_llvm_ir_modules(dir: &Path, which: EmittedIr) -> Vec<String> {
    let mut paths = fs::read_dir(dir)
        .expect("Failed to read the build directory")
        .filter_map(|entry| {
            let path = entry.expect("Failed to read a directory entry").path();
            let name = path.file_name()?.to_str()?.to_string();
            which.selects(&name).then_some(path)
        })
        .collect::<Vec<_>>();
    paths.sort();
    assert!(
        !paths.is_empty(),
        "the build emitted no LLVM IR in {}",
        dir.display()
    );
    paths
        .iter()
        .map(|path| fs::read_to_string(path).expect("Failed to read an emitted LLVM IR file"))
        .collect()
}

/// The LLVM IR a `--emit-llvm` build wrote into `dir`, the modules concatenated in file-name order.
pub fn emitted_llvm_ir(dir: &Path, which: EmittedIr) -> String {
    emitted_llvm_ir_modules(dir, which).join("\n")
}

/// The LLVM IR the code generator wrote for `source`, compiled at `opt_level`, before the LLVM pass
/// pipeline ran over it, one string per module. Fails the test unless the build succeeds.
///
/// Use this for a property of the code the compiler emits. The optimized module also holds code
/// LLVM itself introduced, which such a test would take for the compiler's own work. A module
/// numbers its metadata for itself, so a test that resolves a `!N` name reads one module of this.
///
/// # Arguments
/// * `build_args` — further options for the build command, such as `--threaded`, which decide what
///   the code generator emits.
pub fn generated_llvm_ir_modules(
    source: &str,
    opt_level: &str,
    build_args: &[&str],
) -> Vec<String> {
    let temp_dir = TempDir::new().expect("Failed to create temp directory");
    let dir = temp_dir.path();
    let build = fix_build_source_command(dir, source, opt_level)
        .arg("--emit-llvm")
        .args(build_args)
        .output()
        .expect("Failed to execute fix build");
    assert!(
        build.status.success(),
        "the build should succeed.\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&build.stdout),
        String::from_utf8_lossy(&build.stderr),
    );
    emitted_llvm_ir_modules(dir, EmittedIr::BeforeOptimization)
}

/// The LLVM IR the code generator wrote for `source`, compiled at `opt_level`, before the LLVM pass
/// pipeline ran over it, the modules concatenated in file-name order.
pub fn generated_llvm_ir(source: &str, opt_level: &str) -> String {
    generated_llvm_ir_modules(source, opt_level, &[]).join("\n")
}

/// The name of the first local value in `text`, as LLVM writes one: `%name`, or `%"name"` when the
/// name holds a character that a plain identifier cannot.
///
/// # Examples
/// `first_local_value("(ptr %x, i64 3)")` is `Some("%x")`, and
/// `first_local_value("(ptr %\"a@b\", i64 3)")` is `Some("%\"a@b\"")`.
pub fn first_local_value(text: &str) -> Option<&str> {
    let start = text.find('%')?;
    let rest = &text[start + 1..];
    let length = match rest.strip_prefix('"') {
        Some(quoted) => quoted.find('"')? + 2,
        None => rest
            .find(|c: char| !(c.is_alphanumeric() || c == '_' || c == '.'))
            .unwrap_or(rest.len()),
    };
    Some(&text[start..start + 1 + length])
}

/// Whether `text` names the local value `name`. The name has to stand whole: a longer name that
/// begins with `name` belongs to another value.
pub fn names_local_value(text: &str, name: &str) -> bool {
    text.match_indices(name).any(|(at, _)| {
        text[at + name.len()..]
            .chars()
            .next()
            .is_none_or(|c| !(c.is_alphanumeric() || c == '_' || c == '.'))
    })
}

/// The bodies of the LLVM functions of `ir` whose names contain `name_part`, one string each.
pub fn llvm_function_bodies(ir: &str, name_part: &str) -> Vec<String> {
    let mut bodies = vec![];
    let mut current_body: Option<Vec<&str>> = None;
    for line in ir.lines() {
        if line.starts_with("define ") {
            current_body = line.contains(name_part).then(Vec::new);
        }
        if let Some(body) = current_body.as_mut() {
            body.push(line);
        }
        if line == "}" {
            if let Some(body) = current_body.take() {
                bodies.push(body.join("\n"));
            }
        }
    }
    bodies
}

#[cfg(test)]
mod tests {
    use super::EmittedIr;

    /// A build writes each module twice, once as generated and once as optimized, under names that
    /// differ only by a suffix. The selection reads them apart, and that is pinned here: a selection
    /// that quietly widened would let a test asserting the absence of something in the generated
    /// code pass on the optimized code instead.
    #[test]
    fn test_emitted_ir_selects_by_the_optimization_suffix() {
        let generated = "Module-0123abcd.ll";
        let optimized = "Module-0123abcd_optimized.ll";
        let source_file = "generated.fix";

        assert!(EmittedIr::All.selects(generated) && EmittedIr::All.selects(optimized));
        assert!(!EmittedIr::All.selects(source_file));

        assert!(EmittedIr::BeforeOptimization.selects(generated));
        assert!(!EmittedIr::BeforeOptimization.selects(optimized));
        assert!(!EmittedIr::BeforeOptimization.selects(source_file));

        assert!(EmittedIr::AfterOptimization.selects(optimized));
        assert!(!EmittedIr::AfterOptimization.selects(generated));
        assert!(!EmittedIr::AfterOptimization.selects(source_file));
    }
}

/// Builds `source` at `opt_level` and returns the highest resident memory the compiler held, in
/// bytes, or `None` where the platform does not report it (the figure is read from `/proc`, so only
/// Linux answers). Fails the test unless the build finishes within `timeout` and exits successfully.
///
/// # Arguments
/// * `description` — what is being compiled, as a phrase that reads after "compiling": it is what a
///   failure names, e.g. "a nest of 256 matches".
fn build_peak_memory(
    source: &str,
    opt_level: &str,
    timeout: Duration,
    description: &str,
) -> Option<u64> {
    let temp_dir = TempDir::new().expect("Failed to create temp directory");

    // The compiler's diagnostics go to a file, which is read once the child has exited. A pipe left
    // unread that long fills its buffer and blocks the build being measured.
    let log_path = temp_dir.path().join("build.log");
    let log = File::create(&log_path).expect("Failed to create the build log");
    let log_for_stderr = log
        .try_clone()
        .expect("Failed to clone the build log handle");

    let mut command = fix_build_source_command(temp_dir.path(), source, opt_level);
    command
        .arg("-o")
        .arg(temp_dir.path().join("program"))
        .stdout(Stdio::from(log))
        .stderr(Stdio::from(log_for_stderr));
    let mut child = command.spawn().expect("Failed to execute fix build");

    // The kernel keeps the high-water mark, so the last reading before the compiler exits is its
    // peak. Reading often enough that the final stretch is short keeps that reading close to it.
    let deadline = Instant::now() + timeout;
    let mut peak = None;
    let status = loop {
        peak = peak_resident_bytes(child.id()).or(peak);
        if let Some(status) = child.try_wait().expect("Failed to poll the child process") {
            break status;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            panic!(
                "compiling {} did not finish within {} seconds",
                description,
                timeout.as_secs()
            );
        }
        sleep(Duration::from_millis(10));
    };
    assert!(
        status.success(),
        "compiling {} failed: {}\n{}",
        description,
        status,
        fs::read_to_string(&log_path).expect("Failed to read the build log")
    );
    peak
}

/// Builds `source` at `opt_level` and asserts that the compiler held less than `bound` bytes of
/// resident memory. The figure is read from `/proc`, so the assertion runs on Linux alone. Fails the
/// test unless the build finishes within `timeout` and exits successfully.
///
/// Use this for a test whose subject is how much memory a build takes: a compiler that builds a term
/// it goes on to discard shows it here, where the time it takes may stay within the noise of the code
/// generation around it.
///
/// # Arguments
/// * `description` — what is being compiled, as a phrase that reads after "compiling": it is what a
///   failure names, e.g. "a nest of 256 matches".
pub fn assert_build_peak_memory_below(
    source: &str,
    opt_level: &str,
    timeout: Duration,
    bound: u64,
    description: &str,
) {
    let Some(peak) = build_peak_memory(source, opt_level, timeout, description) else {
        return;
    };
    assert!(
        peak < bound,
        "compiling {} held {} MB, over the {} MB this shape is allowed",
        description,
        peak / (1024 * 1024),
        bound / (1024 * 1024)
    );
}

/// Builds, at `-O max`, a program whose `main` sums `read_count` reads of the global `global`
/// defines, and asserts that the compiler held less than 1500 MB of resident memory. The figure is
/// read from `/proc`, so the assertion runs on Linux alone.
///
/// # Arguments
/// * `global` - the declaration and the definition of the global the reads read.
/// * `read` - a read, an `I64` expression of the program's argument count `n`, given a stride that
///   differs per read, so that no two reads are the same expression.
/// * `description` - what is being compiled, as a phrase that reads after "compiling".
pub fn assert_global_read_many_times_builds_in_little_memory(
    global: &str,
    read: impl Fn(usize) -> String,
    read_count: usize,
    description: &str,
) {
    let reads = (0..read_count)
        .map(|k| read(k + 3))
        .collect::<Vec<_>>()
        .join(" + ");
    let source = format!(
        "module Main;\n\
         \n\
         {global}\n\
         \n\
         main : IO ();\n\
         main = (let n = (*get_args).@size; println(({reads}).to_string));\n"
    );
    assert_build_peak_memory_below(
        &source,
        "max",
        Duration::from_secs(120),
        1500 * 1024 * 1024,
        description,
    );
}

/// The highest resident memory the process `pid` has held, in bytes, read from `/proc/<pid>/status`.
/// `None` where that file does not exist — the process has exited, or the platform has no `/proc`.
fn peak_resident_bytes(pid: u32) -> Option<u64> {
    let status = fs::read_to_string(format!("/proc/{}/status", pid)).ok()?;
    let line = status.lines().find(|line| line.starts_with("VmHWM:"))?;
    // `VmHWM:	  123456 kB`
    let kilobytes: u64 = line.split_whitespace().nth(1)?.parse().ok()?;
    Some(kilobytes * 1024)
}

/// Waits for `child` to exit and returns its status, killing it and failing the test once `timeout`
/// has passed. `description` names what was being waited for, and is what the failure reports.
pub fn wait_within(child: &mut Child, timeout: Duration, description: &str) -> ExitStatus {
    let deadline = Instant::now() + timeout;
    loop {
        if let Some(status) = child.try_wait().expect("Failed to poll the child process") {
            return status;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            panic!(
                "{} did not finish within {} seconds",
                description,
                timeout.as_secs()
            );
        }
        sleep(Duration::from_millis(50));
    }
}

/// Compiles the program made of the modules `sources` under `config` and runs it. The outer
/// `Result` reports the compilation, and the inner one the spawning of the compiled program.
fn run_sources(
    sources: &[&str],
    mut config: Configuration,
) -> Result<Result<Output, io::Error>, Errors> {
    const SOURCE_FILE_NAME: &str = "main_run";
    for source in sources {
        let saved_source = save_temporary_source(source, SOURCE_FILE_NAME)?;
        config.add_user_source_file(saved_source.file_path);
    }
    fit_to_test_target(&mut config)?;
    run(config, false)
}

/// The environment variable naming the target `run_sources`, `test_files_in_directory` and the
/// helpers over them build their programs for, as a target triple. Without it they build for the
/// host. The `wasm` job of the CI sets it, over the test files `tools/wasm_test_modules.sh` lists.
const TEST_TARGET_VAR: &str = "FIX_TEST_TARGET";

/// The target `TEST_TARGET_VAR` names.
fn test_target() -> BuildTarget {
    match env::var(TEST_TARGET_VAR) {
        Ok(triple) => panic_if_err(BuildTarget::from_triple(&triple)),
        Err(_) => BuildTarget::Host,
    }
}

/// Whether the programs of the tests are built for WebAssembly, where the calling test has nothing
/// to check. The test returns at once when it is. `reason` says what the test needs that a build
/// for WebAssembly lacks, and is printed for a reader of the test's output.
///
/// A test that reads the host's code generator inside the test process asks this too: LLVM takes its
/// options once per process, and those of the two targets differ.
pub fn skipped_on_wasm(reason: &str) -> bool {
    let skipped = test_target() == BuildTarget::Wasm32Emscripten;
    if skipped {
        eprintln!("skipped on WebAssembly: {}", reason);
    }
    skipped
}

/// Points `config` at the target `TEST_TARGET_VAR` names. A setting the target does not support is
/// an error, as it is for `fix build`, except for memcheck, which is turned off.
fn fit_to_test_target(config: &mut Configuration) -> Result<(), Errors> {
    let target = test_target();
    if target == BuildTarget::Host {
        return Ok(());
    }
    config.set_target(target);
    config.set_valgrind(ValgrindTool::None);
    config.finish_settings()
}

/// Compiles `source` under `config` and runs the resulting program. The outer `Result` reports the
/// compilation, and the inner one the spawning of the compiled program.
fn run_source(source: &str, config: Configuration) -> Result<Result<Output, io::Error>, Errors> {
    run_sources(&[source], config)
}

/// A configuration that runs the built program under `tool`.
pub fn config_with_valgrind(tool: ValgrindTool) -> Configuration {
    let mut config = Configuration::develop_mode();
    config.set_valgrind(tool);
    config
}

/// A configuration with `--check-integer-operations` on, which stops the program on a signed
/// integer overflow, on a shift by an amount outside the width of its type, or on a conversion of
/// a floating-point value to an integer type that does not hold it.
pub fn integer_operations_checked_config() -> Configuration {
    let mut config = Configuration::develop_mode();
    config.check_integer_operations = true;
    config
}

/// A configuration that asks for the integer-operation checks and then leaves out every check that
/// ends the program, as `--check-integer-operations --no-runtime-check` does.
pub fn integer_operations_checked_no_runtime_check_config() -> Configuration {
    let mut config = integer_operations_checked_config();
    config.no_runtime_check = true;
    config
}

/// The path of the file `<name>.<extension>` in the directory where the tests write their files,
/// creating that directory if it does not exist yet.
pub fn working_file_path(name: &str, extension: &str) -> String {
    fs::create_dir_all(COMPILER_TEST_WORKING_PATH).unwrap();
    format!("{}/{}.{}", COMPILER_TEST_WORKING_PATH, name, extension)
}

/// The signal `abort` stops a program with.
pub const SIGABRT: i32 = 6;

/// A configuration whose runtime checks are on, so that the checks that stop a program are part
/// of it.
pub fn runtime_checked_config() -> Configuration {
    let mut config = Configuration::develop_mode();
    config.no_runtime_check = false;
    config
}

/// Runs `body` under `config` as the body of a program that binds `zero` to a `Std::I64` the
/// compiler cannot fold, and fails the test unless the program exits with code 0.
pub fn test_with_a_runtime_zero(body: &str, config: Configuration) {
    test_source(&source_with_a_runtime_zero(body), config);
}

/// Runs `body` as the body of a program that binds `zero` to a `Std::I64` the compiler cannot fold,
/// under a configuration that asks for the integer-operation checks, and asserts that the program
/// stops with a report containing `report`.
pub fn assert_the_check_stops_running(body: &str, report: &str) {
    test_source_fail(
        &source_with_a_runtime_zero(body),
        integer_operations_checked_config(),
        report,
    );
}

/// A program whose `main` binds `zero` to a `Std::I64` that is 0 at run time and that no
/// optimization level can fold, and runs `body` after it.
///
/// An operand built from `zero` reaches the code generator as a value, so the value a case names
/// is the one the instruction receives. An operand written as a literal is folded long before
/// that, and the instruction then answers at compile time whatever the folding chose.
///
/// The program states nothing about what `get_args` answered. An assertion on `args.@size` hands
/// the optimizer that size on every path below it, which folds `zero` and with it everything the
/// body builds from it — the test then measures the folding rather than the emitted instruction.
/// The number of arguments is the caller's to control, and `run_sources` passes none.
pub fn source_with_a_runtime_zero(body: &str) -> String {
    format!(
        r#"
        module Main;
        main : IO ();
        main = (
            let args = *get_args;
            let zero = args.@size - 1;
            {}
            pure()
        );
    "#,
        body
    )
}

/// Compiles `source` under `config` and runs it, failing the test unless it exits with code 0. The
/// program's stdout and stderr are forwarded to the test's stderr, so a failing run shows what it
/// printed.
pub fn test_source(source: &str, config: Configuration) {
    test_sources(&[source], config);
}

/// Compiles the modules `sources` into one program under `config` and runs it, failing the test
/// unless it exits with code 0. The program's stdout and stderr are forwarded to the test's stderr,
/// so a failing run shows what it printed.
pub fn test_sources(sources: &[&str], config: Configuration) {
    let compile_result = run_sources(sources, config);
    let spawn_result = panic_if_err(compile_result);
    let output = spawn_result.unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    if !stdout.is_empty() {
        eprintln!("{}", stdout);
    }
    if !stderr.is_empty() {
        eprintln!("{}", stderr);
    }
    if !output.status.success() {
        panic_with_msg(&program_end_report(output.status));
    }
}

/// Compile and run `source`, returning the process output. Panics if compilation fails or the
/// program cannot be spawned. Use this to assert on the program's stdout / stderr.
pub fn run_source_capture(source: &str, config: Configuration) -> Output {
    panic_if_err(run_source(source, config)).unwrap()
}

/// Compiles `source` under `config`, runs it, and asserts that what it prints on stdout, with the
/// surrounding whitespace removed, is `expected`.
pub fn assert_source_prints(source: &str, config: Configuration, expected: &str) {
    let output = run_source_capture(source, config);
    assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), expected);
}

/// Verify that the parser rejects `source` (parse-level rejection: the
/// pest grammar, and the names it rejects right after the parse). Use
/// this for negative tests that want to assert "the parser rejects this
/// construct" without going through later elaboration / typecheck
/// stages.
pub fn assert_grammar_rejects(source: &str) {
    if check_grammar_accepts(source).is_ok() {
        panic_with_msg(&format!(
            "Grammar was expected to reject the source but accepted it.\nSource:\n{}",
            source
        ));
    }
}

/// Verify that the parser accepts `source`: the pest grammar, and the names it rejects right after
/// the parse. Use this for a positive parser regression test that only needs the source to parse,
/// without compiling or running it.
pub fn assert_grammar_accepts(source: &str) {
    if let Err(e) = check_grammar_accepts(source) {
        panic_with_msg(&format!(
            "Grammar was expected to accept the source but rejected it: {}\nSource:\n{}",
            e, source
        ));
    }
}

/// Compiles `source` under `config` and runs it, and returns the user-visible diagnostic text of
/// the failure. Asserts that compilation and execution did not succeed; panics if they did.
pub fn run_source_assert_failed(source: &str, config: Configuration) -> String {
    run_sources_assert_failed(&[source], config)
}

/// Compiles `source` in development mode with every use of a deprecated value made an error, and
/// returns the report. Asserts that the compilation failed.
pub fn deprecation_report(source: &str) -> String {
    let mut config = Configuration::develop_mode();
    config.deprecation_mode = DeprecationMode::Deny;
    run_source_assert_failed(source, config)
}

/// Compiles the modules `sources` into one program under `config`, runs it, and returns the
/// user-visible diagnostic text. Asserts that compilation and execution did not succeed; panics if
/// they did.
///
/// # Returns
/// One of:
///   - the rendered `Errors` if the elaborator returned `Err`;
///   - the `io::Error` string if the child process couldn't even spawn;
///   - the captured stderr from the child process otherwise.
fn run_sources_assert_failed(sources: &[&str], config: Configuration) -> String {
    // The callers compare the message as plain text, also where the tests run in a terminal.
    control::set_override(false);
    let compile_result = run_sources(sources, config);
    match compile_result {
        Err(errs) => errs.to_string(),
        Ok(Err(e)) => e.to_string(),
        Ok(Ok(output)) => {
            if output.status.code() == Some(0) {
                panic_with_msg("The source code was expected to fail, but succeeded.");
            }
            String::from_utf8_lossy(&output.stderr).to_string()
        }
    }
}

/// Compiles and runs `source`, and asserts that it fails with a diagnostic that leaves out
/// `excluded_errmsg`. Use this to confirm that a permissive feature still lets a genuine error
/// through.
pub fn test_source_fail_excludes(source: &str, config: Configuration, excluded_errmsg: &str) {
    let errmsg = run_source_assert_failed(source, config);
    assert!(
        !errmsg.contains(excluded_errmsg),
        "Error message unexpectedly contained excluded text.\nShould not include:\n{}\n\nActual message:\n{}",
        excluded_errmsg,
        errmsg
    );
}

/// Compiles and runs `source`, and asserts that it fails with a diagnostic containing
/// `included_errmsg`.
pub fn test_source_fail(source: &str, config: Configuration, included_errmsg: &str) {
    test_sources_fail(&[source], config, included_errmsg);
}

/// Compiles the modules `sources` into one program and runs it, and asserts that it fails with a
/// diagnostic containing `included_errmsg`.
pub fn test_sources_fail(sources: &[&str], config: Configuration, included_errmsg: &str) {
    let errmsg = run_sources_assert_failed(sources, config);
    assert!(errmsg.contains(included_errmsg),
        "Error message did not contain expected text.\nExpected to include:\n{}\n\nActual message:\n{}", included_errmsg, errmsg);
}

/// Whether `path` names a Fix source file.
fn is_fix_source(path: &Path) -> bool {
    path.extension().is_some_and(|extension| extension == "fix")
}

/// Runs each `*.fix` file directly under `dir` as a Fix program of its own, and each subdirectory of
/// `dir` as one Fix program made of all the `*.fix` files it contains. Hidden subdirectories are
/// skipped. Fails the test unless every program exits with code 0.
pub fn test_files_in_directory(dir: &Path) {
    let entries = fs::read_dir(dir).unwrap();
    for entry in entries {
        let path = entry.unwrap().path();
        let mut config = Configuration::develop_mode();
        if path.is_dir() {
            // Skip hidden directories.
            if path.file_name().unwrap().to_str().unwrap().starts_with(".") {
                continue;
            }

            // A subdirectory is one Fix program made of the "*.fix" files it holds.
            let files = fs::read_dir(&path).unwrap();
            for file in files {
                let file = file.unwrap().path();
                if !is_fix_source(&file) {
                    continue;
                }
                config.add_user_source_file(file);
            }
        } else {
            // A "*.fix" file directly under the directory is a Fix program of its own.
            if !is_fix_source(&path) {
                continue;
            }
            config.add_user_source_file(path.clone());
        }
        println!("[{}]:", path.to_string_lossy().to_string());
        panic_if_err(fit_to_test_target(&mut config));
        let compile_result = run(config, false);
        let spawn_result = panic_if_err(compile_result);
        let output = spawn_result.unwrap();
        let code = output.status.code().unwrap();
        assert_eq!(code, 0);
        remove_file("test_process_text_file.txt").unwrap_or(());
    }
}

/// Compiles `c_src` with `compile_c_object`, links the resulting object file into the Fix program
/// `fix_src`, and runs it, failing the test unless it exits with code 0. `test_name` names the
/// intermediate C and object files, so each test that calls this needs a name of its own.
pub fn test_source_with_c(fix_src: &str, c_src: &str, test_name: &str) {
    test_source_with_c_under(fix_src, c_src, test_name, Configuration::develop_mode());
}

/// Does what `test_source_with_c` does, building the Fix program under `config`.
pub fn test_source_with_c_under(
    fix_src: &str,
    c_src: &str,
    test_name: &str,
    mut config: Configuration,
) {
    let _ = fs::create_dir_all(COMPILER_TEST_WORKING_PATH);
    let o_file_path = compile_c_object(
        c_src,
        &Path::new(COMPILER_TEST_WORKING_PATH).join(format!("{}.o", test_name)),
    );

    // Link the object file to the Fix program.
    config.object_files.push(o_file_path.clone());

    // Run the Fix program.
    test_source(&fix_src, config);

    // Remove the object file.
    let _ = fs::remove_file(o_file_path);
}

/// Compiles the C source `c_src` for the target of the tests, with `gcc` or `emcc`, into the object
/// file `object`, writing the source beside it with the extension `.c`, and answers the object's
/// path.
///
/// The object is optimized as a library a program links usually is. The bits a C function leaves
/// above a narrow integer are what an optimized build leaves there: at `-O0`, gcc for AArch64 widens
/// every narrow result and argument whether or not the ABI asks for it, which hides a Fix side that
/// reads those bits.
pub fn compile_c_object(c_src: &str, object: &Path) -> PathBuf {
    let c_file_path = object.with_extension("c");
    fs::write(&c_file_path, c_src).unwrap();
    let compiler = match test_target() {
        BuildTarget::Host => "gcc",
        BuildTarget::Wasm32Emscripten => "emcc",
    };
    let output = Command::new(compiler)
        .arg("-O2")
        .arg("-c")
        .arg("-o")
        .arg(object)
        .arg(&c_file_path)
        .output()
        .unwrap_or_else(|e| panic!("Failed to run {}: {}", compiler, e));
    assert!(
        output.status.success(),
        "{} failed on {}:\n{}",
        compiler,
        c_file_path.display(),
        String::from_utf8_lossy(&output.stderr)
    );
    object.to_path_buf()
}

/// Copies the directory `src` into `dst`, recursing into subdirectories and creating `dst` and its
/// subdirectories as needed.
pub fn copy_dir_recursive(src: &PathBuf, dst: &PathBuf) -> io::Result<()> {
    fs::create_dir_all(dst)?;
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let file_type = entry.file_type()?;
        let src_path = entry.path();
        let dst_path = dst.join(entry.file_name());

        if file_type.is_dir() {
            copy_dir_recursive(&src_path, &dst_path)?;
        } else {
            fs::copy(&src_path, &dst_path)?;
        }
    }
    Ok(())
}

/// Copies the case projects under `cases_dir` into a temporary directory and returns it with the
/// path of `project` inside it. The projects are copied together because they refer to each other
/// by relative path.
///
/// # Arguments
/// * `cases_dir` — the directory holding the case projects, relative to the crate root.
pub fn setup_case_projects(cases_dir: &str, project: &str) -> (TempDir, PathBuf) {
    let temp_dir = TempDir::new().expect("Failed to create temp directory");
    let cases = Path::new(env!("CARGO_MANIFEST_DIR")).join(cases_dir);
    copy_dir_recursive(&cases, &temp_dir.path().to_path_buf()).expect("Failed to copy test cases");
    let project_dir = temp_dir.path().join(project);
    (temp_dir, project_dir)
}

/// Makes `dir` a git repository whose one commit holds `files`, each given by its path inside `dir`
/// and its content, and answers the hash of that commit.
pub fn create_git_repo(dir: &Path, files: &[(&str, &str)]) -> String {
    let repo = Repository::init(dir).expect("Failed to initialize the repository");
    for (rel, content) in files {
        let path = dir.join(rel);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(path, content).unwrap();
    }
    let mut index = repo.index().unwrap();
    index
        .add_all(&["*"], IndexAddOption::DEFAULT, None)
        .unwrap();
    index.write().unwrap();
    let tree = repo.find_tree(index.write_tree().unwrap()).unwrap();
    let sig = Signature::now("Test", "test@example.com").unwrap();
    repo.commit(Some("HEAD"), &sig, &sig, "initial", &tree, &[])
        .unwrap()
        .to_string()
}

/// Runs `fix` with `args` in `project_dir`.
pub fn run_fix(project_dir: &Path, args: &[&str]) -> Output {
    fix_command()
        .args(args)
        .current_dir(project_dir)
        .output()
        .expect("Failed to execute fix")
}

/// The value of a `preliminary_commands` field whose one command adds `line` to the file
/// `logged_lines` reads, written as a TOML array literal.
pub fn log_commands(line: &str) -> String {
    format!("[[\"sh\", \"-c\", \"echo {} >> log.txt\"]]", line)
}

/// The lines the preliminary commands of `project_dir`, such as those of `log_commands`, added to its
/// `log.txt`, in the order they ran. A command runs twice in a row (fixlang issue #667), so its
/// repeated lines count as one.
pub fn logged_lines(project_dir: &Path) -> Vec<String> {
    let log = fs::read_to_string(project_dir.join("log.txt")).expect("Failed to read log.txt");
    let mut lines: Vec<String> = log.lines().map(String::from).collect();
    lines.dedup();
    lines
}

/// A temporary directory holding a project whose `build` section lists `build_files` and whose
/// `build.test` section lists `test_files`, each given as its path and its content.
pub fn project_dir(build_files: &[(&str, &str)], test_files: &[(&str, &str)]) -> TempDir {
    let dir = TempDir::new().expect("Failed to create temp directory");
    let list = |files: &[(&str, &str)]| {
        files
            .iter()
            .map(|(path, _)| format!("\"{}\"", path))
            .collect::<Vec<_>>()
            .join(", ")
    };
    let mut project_file = format!(
        "[general]\nname = \"test-case\"\nversion = \"0.1.0\"\n\n[build]\nfiles = [{}]\n",
        list(build_files)
    );
    if !test_files.is_empty() {
        project_file += &format!("\n[build.test]\nfiles = [{}]\n", list(test_files));
    }
    fs::write(dir.path().join("fixproj.toml"), project_file)
        .expect("Failed to write the project file");
    for (path, content) in build_files.iter().chain(test_files) {
        fs::write(dir.path().join(path), content).expect("Failed to write a source file");
    }
    dir
}

/// Runs `fix test` with `args` in `dir`.
pub fn fix_test(dir: &TempDir, args: &[&str]) -> Output {
    run_fix(dir.path(), &[&["test"], args].concat())
}

/// The standard error of `output`, followed by its standard output, each under a line naming it.
pub fn streams(output: &Output) -> String {
    format!(
        "stderr:\n{}\nstdout:\n{}",
        String::from_utf8_lossy(&output.stderr),
        String::from_utf8_lossy(&output.stdout)
    )
}

/// Runs `fix test` with the options `args` in `project_dir`, keeping the executable of the one test
/// they select, and fails the test unless `fix test` passes. Then runs that executable in
/// `project_dir` and returns what it did.
///
/// `fix test` shows the standard output and the standard error of a test merged into one stream, so
/// a test reading either of them alone reads it from this run.
pub fn run_kept_test(project_dir: &Path, args: &[&str]) -> Output {
    let executable = project_dir.join("kept_test.out");
    let executable_arg = executable.to_str().expect("the path is UTF-8");
    let fix_args = [&["test", "-o", executable_arg], args].concat();
    assert_succeeded(
        &run_fix(project_dir, &fix_args),
        &format!("`fix {}` should succeed.", fix_args.join(" ")),
    );
    Command::new(&executable)
        .current_dir(project_dir)
        .output()
        .expect("Failed to run the executable `fix test` kept")
}

/// Runs `git` with `args` in `repo_dir`, and fails the test if it fails.
pub fn run_git(repo_dir: &Path, args: &[&str]) {
    let status = Command::new("git")
        .args(args)
        .current_dir(repo_dir)
        .status()
        .unwrap_or_else(|err| panic!("Failed to run `git {:?}`: {}", args, err));
    assert!(status.success(), "`git {:?}` failed", args);
}

/// The arguments a C program calling `dlopen` has on its link line. Linux keeps the loader in a
/// library of its own.
pub fn dlopen_link_arguments() -> &'static [&'static str] {
    if cfg!(target_os = "linux") {
        &["-ldl"]
    } else {
        &[]
    }
}

/// Asserts that `output` succeeded, quoting both streams otherwise.
///
/// # Arguments
/// * `what` — what the run was expected to do, so a failure says which expectation broke.
pub fn assert_succeeded(output: &Output, what: &str) {
    assert!(output.status.success(), "{}\n{}", what, streams(output));
}

/// Builds `project_dir` as a dynamic library at `opt_level`, passing `extra_args` to `fix build`, and
/// returns the path of the library.
///
/// The library is written under an absolute path, and a program linked against it records that
/// path: a Mach-O library is named by the path it is written under, and an ELF library without a
/// `SONAME` by the path on the link line. So the program finds the library from any working
/// directory. If the library named itself by `@rpath`, as #328 proposes, the program would find it
/// only through its run path, and each caller would have to give one.
pub fn build_library(project_dir: &Path, opt_level: &str, extra_args: &[&str]) -> PathBuf {
    assert!(
        project_dir.is_absolute(),
        "the library of {} would be named by a relative path",
        project_dir.display()
    );
    let library = project_dir.join(OutputFileType::DynamicLibrary.default_file_name());
    let output = fix_command_at_opt_level("build", opt_level)
        .arg("-o")
        .arg(&library)
        .args(extra_args)
        .current_dir(project_dir)
        .output()
        .expect("Failed to execute `fix build`");
    assert_succeeded(
        &output,
        &format!("`fix build -O {}` should build the library.", opt_level),
    );
    library
}

/// A temporary directory holding `source` as the whole of a project named `name`, ready to be
/// built in.
///
/// # Arguments
/// * `name` — the project's name, which the output file is named after.
/// * `source` — the Fix source, written as `main.fix`.
pub fn single_source_project_dir(name: &str, source: &str) -> TempDir {
    let dir = TempDir::new().expect("Failed to create temp directory");
    fs::write(dir.path().join("main.fix"), source).expect("Failed to write the source");
    fs::write(
        dir.path().join("fixproj.toml"),
        format!(
            "[general]\nname = \"{}\"\nversion = \"0.1.0\"\n\n[build]\nfiles = [\"main.fix\"]\n",
            name
        ),
    )
    .expect("Failed to write the project file");
    dir
}

/// Runs `command` in `dir` and answers what it wrote to its two streams, failing the test unless it
/// succeeded.
///
/// # Arguments
/// * `what` — the run as a failure message names it, as a noun phrase that completes "... should
///   succeed", so that a failure says which of a test's several runs it was.
pub fn run_in(command: &mut Command, dir: &Path, what: &str) -> String {
    let output = command
        .current_dir(dir)
        .output()
        .unwrap_or_else(|e| panic!("Failed to execute {}: {}", what, e));
    assert_succeeded(&output, &format!("{} should succeed.", what));
    streams(&output)
}

/// The name and content digest of every object file in `dir` that `keep` answers for, sorted by
/// name. Two builds that produced the same objects answer alike.
///
/// # Arguments
/// * `keep` — which file names to take, by the name alone.
pub fn object_digests(dir: &Path, keep: impl Fn(&str) -> bool) -> Vec<(String, String)> {
    let mut digests: Vec<(String, String)> = fs::read_dir(dir)
        .unwrap_or_else(|e| panic!("failed to read {}: {}", dir.display(), e))
        .map(|entry| entry.expect("failed to read a directory entry").path())
        .map(|path| path.file_name().unwrap().to_string_lossy().to_string())
        .filter(|name| name.ends_with(".o") && keep(name))
        .map(|name| {
            let path = dir.join(&name);
            let content = fs::read(&path)
                .unwrap_or_else(|e| panic!("failed to read {}: {}", path.display(), e));
            (name, format!("{:x}", md5::compute(content)))
        })
        .collect();
    digests.sort();
    digests
}

/// Asserts that `output` failed, quoting both streams otherwise.
///
/// # Arguments
/// * `what` — what the run was expected to be rejected for, so a passing run says which
///   expectation broke.
pub fn assert_failed(output: &Output, what: &str) {
    assert!(
        !output.status.success(),
        "{}\nstdout: {}\nstderr: {}",
        what,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr),
    );
}

/// Asserts that `output` failed with `report` somewhere in its standard error, quoting both
/// streams otherwise.
///
/// # Arguments
/// * `report` — what the run was expected to end with, so that a run failing for another reason
///   is caught rather than counted as the expected failure.
/// * `what` — what the run was expected to be rejected for, so a passing run says which
///   expectation broke.
pub fn assert_failed_with(output: &Output, report: &str, what: &str) {
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        !output.status.success() && stderr.contains(report),
        "{}\nstdout: {}\nstderr: {}",
        what,
        String::from_utf8_lossy(&output.stdout),
        stderr,
    );
}

/// A generator over `module` that resolves no global and is given none, for a test that reads what
/// the generator builds from types and signatures alone.
pub fn standalone_generator<'c, 'm>(
    context: &'c Context,
    module: &'m Module<'c>,
    target_machine: &TargetMachine,
    config: &Configuration,
    type_env: TypeEnv,
) -> Generator<'c, 'm> {
    Generator::new(
        context,
        module,
        target_machine.get_target_data(),
        config.clone(),
        type_env,
        Arc::new(Map::default()),
        Default::default(),
        Default::default(),
        Default::default(),
    )
}

/// The module the textual IR `ir` holds, set to the triple and the data layout of
/// `target_machine`, which LLVM's code generation and its cost model read off the module.
pub fn module_for_target<'ctx>(
    context: &'ctx Context,
    target_machine: &TargetMachine,
    ir: &str,
) -> Module<'ctx> {
    let buffer = MemoryBuffer::create_from_memory_range_copy(ir.as_bytes(), "test_ir");
    let module = context
        .create_module_from_ir(buffer)
        .expect("the test's IR should parse");
    module.set_triple(&target_machine.get_triple());
    module.set_data_layout(&target_machine.get_target_data().get_data_layout());
    module
}
