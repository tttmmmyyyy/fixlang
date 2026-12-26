use crate::ast::name::FullName;
use crate::ast::program::Program;
use crate::build::cpu_features::{CpuFeatures, HostCpu, ValgrindCpu};
use crate::commands::repl::ReplBuild;
use crate::constants::{
    DEFAULT_COMPILATION_UNIT_SIZE, MAIN_FUNCTION_NAME, MAIN_MODULE_NAME, MAX_SPLIT_SCALARS,
    OPTIMIZATION_LEVEL_BASIC, OPTIMIZATION_LEVEL_EXPERIMENTAL, OPTIMIZATION_LEVEL_MAX,
    OPTIMIZATION_LEVEL_NONE, PROJECT_FILE_PATH,
};
use crate::elaboration::typecheckcache::SharedTypeCheckCache;
use crate::env_vars;
use crate::error::{panic_if_err, Error, Errors};
use crate::ffi::CNumericTypes;
use crate::hash::HashSource;
use crate::metafiles::project_file::{ProjectFile, ProjectName, ProjectOrigin};
use crate::misc::{
    path_relative_to, platform_thread_sanitizer_supported, platform_valgrind_supported,
    to_absolute_path, warn_msg, Map, Set,
};
use crate::parse::parser::parse_renamed_source_file;
use crate::parse::sourcefile::{SourceFile, Span};
use crate::project_command::ProjectCommand;
use crate::target_triple::BuildTarget;
use crate::test_build::TestBuild;
use build_time::build_time_utc;
use inkwell::OptimizationLevel;
use std::fmt;
use std::iter;
use std::process::Command;
use std::sync::{Arc, OnceLock};
use std::{
    env::{
        self,
        consts::{ARCH, OS},
    },
    path::{Path, PathBuf},
};

/// Passes run before the `default<O3>` rounds at the optimization levels built for speed.
///
/// Every loop a Fix program writes reaches LLVM as a function that calls itself in tail position,
/// so the loop optimizations have nothing to work on until those calls are loops. Turning them
/// into loops over the whole module first is worth 1.0% of the cycle counts of the fifty LangArena
/// benchmarks — `Brainfuck::Array` 27%, `Compress::HuffEncode` 17%, `Template::Parse` 5%,
/// `Distance::Jaro` 2.2% — against 2.0% back on `Maze::BFS` and 1.9% on `Etc::NeuralNet`.
const LLVM_HEAD_PASSES: [&str; 1] = ["function(tailcallelim)"];

/// The pass-pipeline string for one full LLVM optimization run.
const LLVM_O3_PIPELINE: &str = "default<O3>";

/// How many times `LLVM_O3_PIPELINE` runs at the optimization levels built for speed.
///
/// One run leaves work that a second and a third still find: over `benchmark/speedtest`, the
/// second run takes 2.2% of the instructions off and the third another 0.8%, reaching 21% on
/// `nbody`. A fourth run changes no case by a single instruction.
const LLVM_O3_RUNS_FOR_SPEED: usize = 3;

/// Passes run after the `default<O3>` rounds at the optimization levels built for speed.
///
/// Over the 124 cases of `benchmark/speedtest` run with `--langarena`, the two take 0.34% off the
/// instruction counts — `Graph::BFS` 15.8%, `Maze::Generator` 15.4%, `Graph::DFS` 11.7%,
/// `prime_table` 8.8% — against 20.3% back on `sort_stable` and 4.4% on `cp_z_algorithm`.
/// `LLVM_OPTIONS_OF_EVERY_BUILD` limits what `speculative-execution` hoists.
///
/// A pass here must leave a tail call followed directly by its `ret`, so that the backend can
/// compile the call as a jump. `pseudo-probe` inserts a probe between such a call and its `ret`:
/// an indirect tail call then becomes an ordinary call, and a recursion through a function value
/// overflows the stack (fixlang issue #806). Its gain on instruction counts comes from the probes
/// keeping a loop's exit block alive, and `LLVM_OPTIONS_OF_EVERY_BUILD` gets that gain without it.
const LLVM_TAIL_PASSES: [&str; 2] = ["speculative-execution", "loop-vectorize"];

/// The passes the optimization levels built for speed run over each generated module, in order:
/// `LLVM_HEAD_PASSES`, `LLVM_O3_RUNS_FOR_SPEED` runs of `LLVM_O3_PIPELINE`, then
/// `LLVM_TAIL_PASSES`.
///
/// `passes_optimizer.py` searches for a faster pipeline starting from this one, so its
/// `INITIAL_PASSES` spells the same list out; `test_passes_optimizer_starts_from_the_shipped_pipeline`
/// holds the two together.
pub(crate) fn llvm_passes_for_speed() -> Vec<String> {
    LLVM_HEAD_PASSES
        .iter()
        .map(|pass| pass.to_string())
        .chain(iter::repeat(LLVM_O3_PIPELINE.to_string()).take(LLVM_O3_RUNS_FOR_SPEED))
        .chain(LLVM_TAIL_PASSES.iter().map(|pass| pass.to_string()))
        .collect()
}

/// Options every build hands LLVM's option parser, ahead of `llvm_args`, so that an option in
/// `llvm_args` overrides them.
///
/// `-no-phi-elim-live-out-early-exit` keeps the copy of a value leaving a loop out of the loop. The
/// code generator deletes a block that holds nothing but a branch, which a loop's exit block often
/// is, and the copy the exit edge needs then lands at the end of the loop's last block, where it
/// runs on every iteration. LLVM's PHI elimination splits such an edge to give the copy a block of
/// its own, but by default it skips every edge whose copy it expects the register coalescer to
/// remove, and the coalescer does not always remove it. The option makes it split those edges too.
/// Over the 106 cases of `benchmark/speedtest` run with `--langarena`, it takes 0.22% off the
/// instruction counts — `Compress::HuffEncode` 7.4%, `Compress::ArithDecode` 4.4%, `Sort::Quick`
/// 3.5%, `Maze::BFS` 3.2% — against 1.05% back on `Compress::ArithEncode`.
/// `test_a_value_leaving_a_loop_is_copied_outside_it` checks that the option still has this effect.
///
/// `-spec-exec-max-speculation-cost=0` lets `speculative-execution` in `LLVM_TAIL_PASSES` hoist an
/// arm of a branch only when every instruction it would hoist is one the target executes for free,
/// such as a bitcast or an address folded into the instruction that uses it. The pass hoists the
/// instructions of an arm above the branch whatever the branch weights say, so at its default
/// limit a computation on a path that rarely runs, such as working out the new capacity of an array
/// that has to grow, runs every time the branch is reached (fixlang issue #1180). The free
/// instructions it still hoists are worth keeping: without the pass, the register allocation of
/// the loops around them changes, and one yukicoder solution runs 0.24% more instructions. Against
/// the default limit, the option takes 0.35% off the instruction counts of 48 yukicoder solutions
/// — No.1587 13.4% — with none going up. Over the 124 cases of `benchmark/speedtest` run with
/// `--langarena`, it takes 1.7% off `Template::Regex` against 1.3% back on `Template::Parse`, 0.3%
/// on `Etc::LogParser` and `Sort::Merge`, and 0.1% on `get_sub`.
/// `test_speculative_execution_hoists_only_what_costs_nothing` checks that the option still has
/// this effect.
const LLVM_OPTIONS_OF_EVERY_BUILD: [&str; 2] = [
    "-no-phi-elim-live-out-early-exit",
    "-spec-exec-max-speculation-cost=0",
];

/// Options every build for WebAssembly hands LLVM's option parser, after
/// `LLVM_OPTIONS_OF_EVERY_BUILD`.
///
/// `-fast-isel=false` makes `-O none` select instructions the way the other levels do. FastISel, the
/// selector LLVM uses by default at its lowest level, compiles every tail call for WebAssembly as an
/// ordinary call, and a deep tail recursion then overflows the stack.
const LLVM_OPTIONS_OF_WASM_BUILD: [&str; 1] = ["-fast-isel=false"];

/// The libraries a build for WebAssembly links by name: those Emscripten provides, whose names
/// `emcc` accepts as `-l` options.
const EMSCRIPTEN_LIBRARIES: [&str; 5] = ["c", "dl", "m", "pthread", "rt"];

/// The command that runs a program built for WebAssembly: Node, found on the `PATH`.
const NODE: &str = "node";

/// Checks that `NODE` runs, once per run of the compiler, so that a missing Node is reported by
/// name rather than as a program that failed to start.
fn check_node() -> Result<(), Errors> {
    static CHECKED: OnceLock<Result<(), String>> = OnceLock::new();
    CHECKED
        .get_or_init(|| {
            Command::new(NODE)
                .arg("--version")
                .output()
                .map(|_| ())
                .map_err(|e| {
                    format!(
                        "Failed to run `{}`: {}.\n\
                         HINT: A program built for WebAssembly runs in Node. Install Node so that \
                         `{}` is on the `PATH`.",
                        NODE, e, NODE
                    )
                })
        })
        .clone()
        .map_err(Errors::from_msg)
}

/// How a linked library is bound to the program.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum LinkType {
    /// The library is copied into the output at link time.
    Static,
    /// The library is resolved when the output is loaded.
    Dynamic,
}

/// What a build produces.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum OutputFileType {
    /// A program that can be run on its own.
    Executable,
    /// A shared library other programs link against.
    DynamicLibrary,
}

impl OutputFileType {
    /// Reads the kind an `output_type` setting or an `--output-type` option names.
    pub fn from_str(file_type: &str) -> Result<Self, Errors> {
        match file_type {
            "exe" => Ok(OutputFileType::Executable),
            "dylib" => Ok(OutputFileType::DynamicLibrary),
            _ => Err(Errors::from_msg(format!(
                "Unknown output file type: `{}`",
                file_type
            ))),
        }
    }

    /// The name this kind is written under in a project file and on the command line.
    pub fn to_str(&self) -> &'static str {
        match self {
            OutputFileType::Executable => "exe",
            OutputFileType::DynamicLibrary => "dylib",
        }
    }

    /// What a build of this kind calls its output file when the settings name no path for it. The
    /// name follows what the platform's linker and loader expect of the kind.
    pub fn default_file_name(&self) -> &'static str {
        match self {
            OutputFileType::Executable => {
                if OS == "windows" {
                    "a.exe"
                } else {
                    "a.out"
                }
            }
            OutputFileType::DynamicLibrary => {
                if OS == "windows" {
                    "lib.dll"
                } else if OS == "macos" {
                    "lib.dylib"
                } else {
                    "lib.so"
                }
            }
        }
    }
}

/// What a build for a WebAssembly target writes beside the `.wasm` file the code is in.
///
/// Each kind gives the program the file system of the place it runs in. Node has the files of the
/// machine, while a web browser has none: there, the program sees a file system Emscripten keeps in
/// memory, empty at the start.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum WasmOutput {
    /// The JavaScript that runs the program in Node, with the files of the machine. It runs in Node
    /// alone. `fix run` and `fix test` build this kind.
    Node,
    /// The JavaScript that loads the `.wasm` file and runs the program, in Node or in a web page
    /// that loads it, with a file system kept in memory.
    Js,
    /// The JavaScript, and an HTML page that runs it when a web browser opens the page.
    Html,
}

impl WasmOutput {
    /// Reads the kind a `wasm_output` setting or a `--wasm-output` option names.
    pub fn from_str(name: &str) -> Result<Self, Errors> {
        match name {
            "node" => Ok(WasmOutput::Node),
            "js" => Ok(WasmOutput::Js),
            "html" => Ok(WasmOutput::Html),
            _ => Err(Errors::from_msg(format!(
                "Unknown kind of WebAssembly output: `{}`. It is one of `node`, `js` and `html`.",
                name
            ))),
        }
    }

    /// The name this kind is written under in a project file and on the command line.
    pub fn to_str(&self) -> &'static str {
        match self {
            WasmOutput::Node => "node",
            WasmOutput::Js => "js",
            WasmOutput::Html => "html",
        }
    }

    /// The extension the file the settings name usually has, which its content calls for.
    pub fn extension(&self) -> &'static str {
        match self {
            WasmOutput::Node | WasmOutput::Js => "js",
            WasmOutput::Html => "html",
        }
    }

    /// What a build of this kind calls the file it writes when the settings name no path for it.
    pub fn default_file_name(&self) -> String {
        format!("a.out.{}", self.extension())
    }

    /// The files a build of this kind writes, given the path of the one the settings name. The
    /// others are named after that file without its extension, as emcc names them.
    ///
    /// # Examples
    /// For `out/prog.html`, `Html` writes `out/prog.html`, `out/prog.js` and `out/prog.wasm`; for
    /// `prog`, `Js` writes `prog` and `prog.wasm`.
    pub fn files(&self, out_path: &Path) -> Vec<PathBuf> {
        let mut files = vec![out_path.to_path_buf()];
        if *self == WasmOutput::Html {
            files.push(out_path.with_extension("js"));
        }
        files.push(out_path.with_extension("wasm"));
        files
    }
}

/// The valgrind tool the built program is run under in `run` mode.
#[derive(PartialEq, Eq, Clone, Copy)]
pub enum ValgrindTool {
    /// Run the program directly.
    None,
    /// Run under memcheck, which reports invalid memory accesses and leaks.
    MemCheck,
    // Currently, we cannot use DRD or helgrind because valgrind does not understand atomic operations.
    // In C/C++ program, we can use `ANNOTATE_HAPPENS_BEFORE` and `ANNOTATE_HAPPENS_AFTER` to tell helgrind happens-before relations,
    // but how can we do similar things in Fix?
}

impl fmt::Display for ValgrindTool {
    /// Writes the name the settings spell this tool with.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ValgrindTool::None => write!(f, "none"),
            ValgrindTool::MemCheck => write!(f, "memcheck"),
        }
    }
}

/// The sanitizer the generated program is instrumented with.
///
/// A build asks for at most one: the sanitizers that give a program shadow memory place it at
/// addresses derived from the program's own, so two of them cannot share a program.
#[derive(PartialEq, Eq, Clone, Copy)]
pub enum Sanitizer {
    /// Generate the program as it is built for use.
    None,
    /// Instrument every memory access so that ThreadSanitizer can report data races.
    Thread,
}

impl fmt::Display for Sanitizer {
    /// Writes the name `Sanitizer::to_str` gives.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.to_str())
    }
}

impl Sanitizer {
    /// What instrumenting a module for this sanitizer takes: the function attribute, which the
    /// optimization pipeline and the instrumentation passes both read, and the instrumentation
    /// passes, which run after that pipeline.
    ///
    /// The two travel together because a pass without its attribute rewrites nothing.
    pub fn instrumentation(&self) -> Option<(&'static str, &'static [&'static str])> {
        match self {
            Sanitizer::None => None,
            // The module pass registers the runtime's initializer; the function pass rewrites the
            // accesses.
            Sanitizer::Thread => Some(("sanitize_thread", &["tsan-module", "function(tsan)"])),
        }
    }

    /// Whether this platform can build and run a program instrumented with this sanitizer.
    pub fn platform_supported(&self) -> bool {
        match self {
            Sanitizer::None => true,
            Sanitizer::Thread => platform_thread_sanitizer_supported(),
        }
    }

    /// The name a `sanitize` setting spells this sanitizer with, which `Sanitizer::from_str` reads
    /// back.
    pub fn to_str(&self) -> &'static str {
        match self {
            Sanitizer::None => "none",
            Sanitizer::Thread => "thread",
        }
    }

    /// Reads the value a `sanitize` setting names, or reports the names there are.
    pub fn from_str(name: &str) -> Result<Sanitizer, Errors> {
        match name {
            "none" => Ok(Sanitizer::None),
            "thread" => Ok(Sanitizer::Thread),
            _ => Err(Errors::from_msg(format!(
                "Unknown sanitizer \"{}\". Available sanitizers are \"none\" and \"thread\".",
                name
            ))),
        }
    }
}

/// The subcommand of the `fix` command that the invocation selected, carrying the settings that
/// belong to that subcommand alone.
#[derive(Clone)]
pub enum SubCommand {
    /// Build the program and write it to the output file.
    Build,
    /// Build the program and run it.
    Run,
    /// Build the test program and run it.
    Test,
    /// Elaborate the source files and report the errors and warnings found in them, for the
    /// language server.
    Diagnostics(DiagnosticsConfig),
    /// Generate documentation for the modules.
    Docs(DocsConfig),
}

/// Which section of the project file a build reads its settings from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BuildConfigType {
    /// The `build` section.
    Build,
    /// The `build.test` sub-section, whose settings a test build uses in place of the ones the
    /// `build` section gives.
    Test,
}

impl Default for BuildConfigType {
    /// The settings of the `build` section.
    fn default() -> Self {
        BuildConfigType::Build
    }
}

impl SubCommand {
    /// Whether the build goes on to generate code and link a binary. Reporting diagnostics and
    /// generating documentation stop with the elaborated program in hand.
    pub fn build_binary(&self) -> bool {
        match self {
            SubCommand::Build => true,
            SubCommand::Run => true,
            SubCommand::Test => true,
            SubCommand::Diagnostics(_) => false,
            SubCommand::Docs(_) => false,
        }
    }

    /// Whether this subcommand produces the output file that the project file's `output` and
    /// `output_type` describe. `fix build` does; `fix run` and `fix test` build an executable in a
    /// temporary place and run it, and a `-o` given to them names where that executable is kept.
    pub fn produces_output_file(&self) -> bool {
        match self {
            SubCommand::Build => true,
            SubCommand::Run => false,
            SubCommand::Test => false,
            SubCommand::Diagnostics(_) => false,
            SubCommand::Docs(_) => false,
        }
    }

    /// Which section of the project file this subcommand's settings come from.
    pub fn build_mode(&self) -> BuildConfigType {
        match self {
            SubCommand::Build => BuildConfigType::Build,
            SubCommand::Run => BuildConfigType::Build,
            SubCommand::Test => BuildConfigType::Test,
            SubCommand::Diagnostics(_) => BuildConfigType::Test,
            SubCommand::Docs(docs_config) => docs_config.mode,
        }
    }

    /// Whether the source files are type-checked. Generating documentation reads the declarations
    /// alone, so it leaves the bodies unchecked.
    pub fn typecheck(&self) -> bool {
        match self {
            SubCommand::Build => true,
            SubCommand::Run => true,
            SubCommand::Test => true,
            SubCommand::Diagnostics(_) => true,
            SubCommand::Docs(_) => false,
        }
    }

    /// The name this subcommand is typed under on the command line.
    pub fn command_type_string(&self) -> &str {
        match self {
            SubCommand::Build => "build",
            SubCommand::Run => "run",
            SubCommand::Test => "test",
            SubCommand::Diagnostics(_) => "diagnostics",
            SubCommand::Docs(_) => "docs",
        }
    }
}

/// Where the results of type-checking the global values are kept.
#[derive(Clone)]
pub enum TypeCheckStore {
    /// One file for each module under `TYPED_MODULES_PATH`, which outlives the process
    /// (`elaboration::typed_modules`). A build reads back from it only the typed expressions
    /// instantiation asks for.
    TypedModules,
    /// A cache the caller holds, which lasts as long as the process holding it. The language server
    /// keeps one across the requests it answers.
    InMemory(SharedTypeCheckCache),
}

/// What the `diagnostics` subcommand reports on, and how far the compiler goes to report it.
#[derive(Clone, Default)]
pub struct DiagnosticsConfig {
    /// The source files the diagnostics are asked about. A diagnostic anchored in another file is
    /// left out of the report.
    pub files: Vec<PathBuf>,
    /// The content to parse for a source file, in place of what the file on disk holds. Where
    /// `parse_file_path` is given a path present here, the string beside it is parsed as that
    /// file's content.
    ///
    /// It is how the LSP elaborates a buffer the editor holds and the disk has not seen.
    pub live_source_overrides: Arc<Map<PathBuf, String>>,
    /// Restrict type-checking to this specific set of global value
    /// names. `None` keeps the default (every global declared in the
    /// target files). When set, only the listed globals' bodies are
    /// typechecked, while pre-typecheck stages (parse, kind/scheme
    /// elaboration, `create_trait_member_symbols`, …) still run for
    /// every module because a checked body may reference others'
    /// schemes.
    pub target_symbols: Option<Vec<FullName>>,
    /// Type-check in error-tolerant mode: when elaboration of a
    /// sub-expression fails, the typechecker substitutes a
    /// placeholder annotated with the expected type for that node
    /// and continues elaborating its siblings, so that one type
    /// error in part of a body (e.g. an `if` condition) does not
    /// blank out inferred types elsewhere in the same body.
    pub error_tolerant: bool,
}

/// What the `docs` subcommand documents, and where it writes the documentation.
#[derive(Clone, Default)]
pub struct DocsConfig {
    /// The modules to document, by name.
    pub modules: Vec<String>,
    /// Whether the documentation also covers the methods the compiler defines, such as a struct's
    /// field accessors.
    pub include_compiler_defined_methods: bool,
    /// Whether the documentation also covers the private items: those whose names, or the names of
    /// whose namespaces or modules, begin with `_`, and the implementations of private traits or for
    /// private types.
    pub include_private: bool,
    /// The directory the documentation is written into, as one `<module>.md` file per module.
    pub out_dir: PathBuf,
    /// Which section of the project file the settings for assembling the documented program are
    /// taken from.
    pub mode: BuildConfigType,
}

/// What one project contributes to a build: sources it is compiled from, and the dependencies its
/// project file declares for them.
///
/// Dependencies are resolved transitively, so the sources of a dependency's dependency are
/// compiled in as well, and every module of them can be imported by anyone. Recording which
/// project each source came from, beside what that project wrote down, is what lets
/// `Program::collect_undeclared_dependency_diagnostics` tell an import of a declared dependency
/// from an import of a project that merely happens to be linked in.
///
/// A project contributes its ordinary sources as one of these, and a test build takes its test
/// sources as another, since the test dependencies are declared for those alone.
#[derive(Clone)]
pub struct ProjectSources {
    /// The name of the project the sources come from, as its project file gives it.
    pub name: ProjectName,
    /// The version of that project, as its project file gives it.
    pub version: String,
    /// Where that project came from, which is what a dependency entry naming it writes.
    pub origin: ProjectOrigin,
    /// The projects declared as dependencies of these sources, by name.
    pub declared_dependencies: Set<ProjectName>,
    /// The source files.
    pub files: Vec<ListedSourceFile>,
}

/// A source file that a project file lists.
///
/// A preliminary command may write the file, so its existence is checked when the sources are read,
/// after the commands have run. An error of that check points at `listed_at`.
#[derive(Clone)]
pub struct ListedSourceFile {
    /// The file, resolved against the directory holding the project file.
    pub path: PathBuf,
    /// The file as the project file writes it.
    pub listed_as: PathBuf,
    /// The entry of the project file that lists the file.
    pub listed_at: Span,
}

impl ProjectSources {
    /// The dependency entry that declares this project, written as it goes into the project file
    /// of `importer` and ready to be pasted there. The version requirement names this project's
    /// own version, which every version semver-compatible with it satisfies.
    ///
    /// # Examples
    /// A project built from a directory beside the importing one is declared as
    /// ```toml
    /// [[dependencies]]
    /// name = "depb"
    /// version = "0.1.0"
    /// path = "../depb"
    /// ```
    pub fn dependency_entry(&self, importer: &ProjectSources) -> String {
        let origin_line = match &self.origin {
            ProjectOrigin::Local(dir) => {
                let dir = match &importer.origin {
                    ProjectOrigin::Local(importer_dir) => path_relative_to(dir, importer_dir),
                    ProjectOrigin::Git { .. } => dir.clone(),
                };
                format!("path = \"{}\"", dir.to_string_lossy())
            }
            ProjectOrigin::Git { url, .. } => format!("git = {{ url = \"{}\" }}", url),
        };
        format!(
            "[[dependencies]]\nname = \"{}\"\nversion = \"{}\"\n{}",
            self.name, self.version, origin_line
        )
    }
}

/// Everything one invocation of the `fix` command builds with: what to compile, how to optimize and
/// link it, what to produce, and how to run it. It is assembled from the command line and the
/// project file, and then read by every stage of the build.
///
/// `cache_hash_sources` sorts every field of this struct by what it reaches, and a field added here
/// is sorted there before this compiles. A field whose value changes the generated code belongs to
/// the hash deciding when a cached object file may be reused; one whose value changes what the
/// elaborated program is — the definitions the compiler supplies itself, or the types the parser
/// gives to what it reads — belongs to the hash deciding when a cached type-check result may be
/// reused.
#[derive(Clone)]
pub struct Configuration {
    /// The source files no project supplies: the ones a `--file` option names, and the ones a
    /// unit-test entry point builds a configuration around. The files the projects supply are in
    /// `project_sources`, and `source_files` answers with both.
    pub extra_source_files: Vec<PathBuf>,
    /// The source files the user writes: the root project's own files, the ones a `--file` option
    /// names, and the ones a unit-test entry point builds a configuration around. A diagnostic
    /// drawn on a use rather than on a definition — a deprecated value being called, an import
    /// that crosses an undeclared dependency — is reported where its span lies in one of these, so
    /// that what is reported is what the user can edit.
    ///
    /// Every one of these is compiled, so `source_files` covers them.
    pub root_source_files: Vec<PathBuf>,
    /// The sources every project contributes to the build, beside what that project declares for
    /// them, the root project and every dependency alike. `ProjectFile::set_config` adds them as it
    /// configures each project.
    pub project_sources: Vec<ProjectSources>,
    /// The sources a subcommand assembles and the build compiles beside the program's own. The
    /// value `GeneratedSources::entry` names is then the entry point of the program.
    pub generated_sources: Option<GeneratedSources>,
    /// Programs parsed from some of the files `source_files` names, by the path it names each by.
    /// A build links the program held for a file in place of parsing it, and parses the others as
    /// they stand on disk.
    pub parsed_source_files: Arc<Map<PathBuf, Program>>,
    /// Object files given to the build, linked into the program beside the ones compiled from the
    /// sources.
    pub object_files: Vec<PathBuf>,
    /// How hard the compiler works to make the program fast. An optimization asks for it through
    /// the `enable_*` method that names the level it runs from, and `set_fix_opt_level` holds it
    /// to the maximum the environment allows.
    fix_opt_level: FixOptimizationLevel,
    /// The libraries the program is linked against, each with the way it is linked.
    pub linked_libraries: Vec<(String, LinkType)>,
    /// The directories the linker searches for the linked libraries.
    pub library_search_paths: Vec<PathBuf>,
    /// Flags passed to the linker as they are written, beside the ones the build itself forms.
    pub ld_flags: Vec<String>,
    /// Whether the generated program carries debug information, which `-g` turns on.
    pub debug_info: bool,
    /// The directory the build runs in, read once when the configuration is created.
    ///
    /// `Generator::create_debug_info` writes it into the generated code as the directory of the
    /// compilation unit, and the file names the debug information carries beside it are relative,
    /// so a debugger resolves them against it. That is its one reader, which is what lets
    /// `object_generation_hash` cover it for a build with debug information alone.
    pub compilation_directory: PathBuf,
    /// Whether the build also writes the LLVM IR of each module it generates.
    pub emit_llvm: bool,
    /// Where the build writes what it produces, a path that names a file (`set_out_file_path`).
    /// `None` leaves the name to the build, which forms it from the kind of file it produces.
    pub out_file_path: Option<PathBuf>,
    /// The kind of file the build produces, an executable or a dynamic library. It reaches the
    /// generated code as well: a dynamic library is compiled with position-independent
    /// relocations, and an executable is the kind that carries the entry point.
    pub output_file_type: OutputFileType,
    /// Whether the program is built to run several threads, which makes its reference counting
    /// safe to share between them at the cost of speed.
    pub threaded: bool,
    /// Whether the build reports what it is doing as it goes, and how long each of its steps took.
    pub verbose: bool,
    /// The average number of entries — the top-level functions and the global values whose code is
    /// generated — one compilation unit holds. Where a unit ends is decided by the names of the
    /// entries it holds, so this sets how often a boundary falls rather than bounding a unit.
    /// Lowering it compiles more units in parallel and gives the linker more to do.
    ///
    /// `constants::WHOLE_PROGRAM_IN_ONE_UNIT` puts every entry in one unit, which gives up building
    /// the program a unit at a time and lets LLVM see every call it makes.
    pub cu_size: usize,
    /// The most scalars a value is split into and carried as separate LLVM values; a type holding
    /// more stays one aggregate (see `Generator::type_parts`). Lowering it brings narrower types
    /// under the same treatment.
    pub max_split_scalars: usize,
    /// The valgrind tool the built program is run under in `run` mode. Under any tool, the program
    /// is built with only the CPU features valgrind decodes.
    pub valgrind_tool: ValgrindTool,
    /// The sanitizer the generated program is instrumented with. Instrumenting is a property of the
    /// program that is built, so the project being built decides it, as it does the optimization
    /// level.
    pub sanitizer: Sanitizer,
    /// The target the program is built for. `set_target` sets it, together with the C numeric
    /// types that follow from it.
    target: BuildTarget,
    /// What a build for a WebAssembly target writes, where the settings name it. `None` writes
    /// `WasmOutput::Js`. A build for the host does not read it, so that a project file can keep the
    /// kind for the builds that name a WebAssembly target on the command line.
    pub wasm_output: Option<WasmOutput>,
    /// The C numeric types of the target, which the `Std::FFI` type aliases such as `CChar` are
    /// defined from.
    pub c_numeric_types: CNumericTypes,
    /// The CPU of the machine the compiler runs on. The build generates code for the CPU
    /// `target_cpu_name` and `target_cpu_features` derive from it, so the object files a build
    /// produces hold only instructions this CPU has.
    pub host_cpu: HostCpu,
    /// Regex patterns of the CPU features the generated code leaves unused. A feature the host
    /// supports and no pattern matches is used, unless the program runs under valgrind and
    /// `ValgrindCpu` leaves the feature out.
    pub disable_cpu_features_regex: Vec<String>,
    /// Options handed to LLVM's own option parser before any code is generated, written as LLVM
    /// writes them. They reach settings the C API leaves out — among them the boundary a loop's
    /// code starts on, which moves how fast the CPU runs it. LLVM ignores an option it does not
    /// know, so a build that gives one has to check that the setting was made. LLVM reads them after
    /// the options the compiler gives by itself (`llvm_options`), so they override those.
    pub llvm_args: Vec<String>,
    /// The subcommand of the `fix` command this configuration was assembled for, which decides
    /// what the build produces and how the entry point is implemented.
    pub subcommand: SubCommand,
    /// The commands `fixproj.toml` asks to be run before the build, those of the root project and
    /// of every dependency.
    pub preliminary_commands: Vec<ProjectCommand>,
    /// Where the results of type-checking the global values are kept, so that a value whose sources
    /// are unchanged is served rather than checked again.
    pub type_check_store: TypeCheckStore,
    /// How many threads the compiler itself runs its work over.
    pub num_worker_thread: usize,
    /// The arguments the built program is given in `run` mode.
    pub run_program_args: Vec<String>,
    /// LLVM passes to run in place of the ones the optimization level implies.
    /// Used only for compiler development.
    pub llvm_passes_override: Option<Vec<String>>,
    /// Emit symbols at each step of optimization.
    /// Used only for compiler development.
    pub emit_symbols: bool,
    /// Dump the RC IR of the named module's symbols (`all` = every module) to a file under
    /// `.fixlang/`. `None` dumps nothing. Used only for compiler development.
    pub emit_rc_ir: Option<String>,
    /// Run the compiler's own consistency checks — the RC IR validator and the assertions in the
    /// code generator — and turn an internal error into a panic.
    pub develop_mode: bool,
    /// Build the program to count how often each operation that writes into a value found the value
    /// unique and wrote in place, or found it shared and copied it. The counts are keyed by a
    /// fingerprint of the value's contents (`Generator::build_uniqueness_fingerprint`). When the
    /// program exits, it appends the counts to the file the environment variable
    /// `FIX_UNIQUENESS_TRACE` names. Used only for compiler development.
    pub trace_uniqueness: bool,
    /// Enable backtrace support: keep frame pointers and link the backtrace library.
    pub backtrace: bool,
    /// Leave the run-time checks, such as the array bounds check, out of the program.
    pub no_runtime_check: bool,
    /// Stop the program on a signed integer overflow, on a shift by an amount outside the width
    /// of its type, or on a conversion of a floating-point value to an integer type that does not
    /// hold it. The overflow check covers `+`, `-`, `*`, unary `-`, `/` and `%` on a signed type;
    /// unsigned arithmetic wraps instead of overflowing, so it is never checked. The shift check
    /// covers every integer type, and the conversion check every conversion from `F32` and `F64`
    /// to an integer type.
    pub check_integer_operations: bool,
    /// Compile `eval {side}; {main}` as `{main}`, so that the effect of `{side}` is left out of the
    /// program. `eval` otherwise instructs the compiler to evaluate `{side}`.
    pub skip_eval: bool,
    /// How `DEPRECATED` warnings are handled. See `DeprecationMode`.
    pub deprecation_mode: DeprecationMode,
}

/// Sources a subcommand assembles, which a build compiles beside the program's own, together with
/// the value the program then runs.
#[derive(Clone)]
pub enum GeneratedSources {
    /// The tests a build of `fix test` runs.
    Tests(TestBuild),
    /// The modules the REPL assembles from what the user typed.
    Repl(ReplBuild),
}

impl GeneratedSources {
    /// The programs of the modules the build adds to the program, or for each module that fails to
    /// parse, its errors.
    pub fn programs(&self, config: &Configuration) -> Vec<Result<Program, Errors>> {
        match self {
            GeneratedSources::Tests(tests) => tests
                .sources()
                .into_iter()
                .map(|(source, renaming)| parse_renamed_source_file(source, renaming, config))
                .collect(),
            GeneratedSources::Repl(repl) => repl.programs().map(Ok).collect(),
        }
    }

    /// The sources of the modules the build adds to the program.
    pub fn source_files(&self) -> Vec<SourceFile> {
        match self {
            GeneratedSources::Tests(tests) => tests
                .sources()
                .into_iter()
                .map(|(source, _)| source)
                .collect(),
            GeneratedSources::Repl(repl) => repl.source_files(),
        }
    }

    /// The value of type `IO ()` the program runs, where the sources name one. Sources compiled
    /// only to be type-checked may name none.
    pub fn entry(&self) -> Option<FullName> {
        match self {
            GeneratedSources::Tests(tests) => Some(tests.entry()),
            GeneratedSources::Repl(repl) => repl.entry(),
        }
    }

    /// Whether the build reports the warning `warning`.
    pub fn reports_warning(&self, warning: &Error) -> bool {
        match self {
            GeneratedSources::Tests(tests) => tests.reports_warning(warning),
            GeneratedSources::Repl(repl) => repl.reports_warning(warning),
        }
    }
}

/// How the compiler reacts to a use of a deprecated item.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum DeprecationMode {
    /// Emit a warning (default).
    Warn,
    /// Suppress the warning entirely.
    Allow,
    /// Promote the warning to an error.
    Deny,
}

impl Default for DeprecationMode {
    /// The compiler defaults to warning on deprecated uses; flags can override.
    fn default() -> Self {
        DeprecationMode::Warn
    }
}

/// How hard the compiler works to make the program fast, trading compile time for run time. The
/// variants are ordered, so a pass can turn itself on from a given level up.
///
/// Every level compiles a call of a Fix function in tail position as a jump, so a tail-recursive
/// loop runs in constant stack whichever level builds it. A level decides how fast the program
/// runs, never whether it overflows the stack.
#[derive(PartialEq, Eq, Clone, Copy, PartialOrd, Ord)]
pub enum FixOptimizationLevel {
    /// For debugging: no optimization pass runs, and code generation works at LLVM's lowest level.
    None,
    /// Runs LLVM's optimization pipeline once, and some of the compiler's own optimizations.
    Basic,
    /// For fast execution.
    Max,
    /// Adds the optimizations that are still unstable.
    Experimental,
}

impl fmt::Display for FixOptimizationLevel {
    /// Writes the level under the name `--opt-level` accepts for it.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            FixOptimizationLevel::None => write!(f, "{}", OPTIMIZATION_LEVEL_NONE),
            FixOptimizationLevel::Basic => write!(f, "{}", OPTIMIZATION_LEVEL_BASIC),
            FixOptimizationLevel::Max => write!(f, "{}", OPTIMIZATION_LEVEL_MAX),
            FixOptimizationLevel::Experimental => write!(f, "{}", OPTIMIZATION_LEVEL_EXPERIMENTAL),
        }
    }
}

impl FixOptimizationLevel {
    /// The level `--opt-level` spells `opt_level`, the inverse of `Display`.
    pub fn from_str(opt_level: &str) -> Option<Self> {
        match opt_level {
            OPTIMIZATION_LEVEL_NONE => Some(FixOptimizationLevel::None),
            OPTIMIZATION_LEVEL_BASIC => Some(FixOptimizationLevel::Basic),
            OPTIMIZATION_LEVEL_MAX => Some(FixOptimizationLevel::Max),
            OPTIMIZATION_LEVEL_EXPERIMENTAL => Some(FixOptimizationLevel::Experimental),
            _ => None,
        }
    }
}

impl Configuration {
    /// The configuration a run of `subcommand` starts from, which the command line and the project
    /// file then override. The optimization level comes from the environment and the C numeric
    /// types from the target triple; every other setting takes its default.
    fn new(subcommand: SubCommand) -> Result<Self, Errors> {
        Ok(Configuration {
            subcommand,
            extra_source_files: vec![],
            root_source_files: vec![],
            project_sources: vec![],
            generated_sources: None,
            parsed_source_files: Arc::default(),
            object_files: vec![],
            fix_opt_level: env_vars::get_max_opt_level(),
            linked_libraries: vec![],
            ld_flags: vec![],
            debug_info: false,
            compilation_directory: env::current_dir().map_err(|e| {
                Errors::from_msg(format!("Failed to get the current directory: {}", e))
            })?,
            emit_llvm: false,
            out_file_path: None,
            output_file_type: OutputFileType::Executable,
            threaded: false,
            verbose: false,
            cu_size: DEFAULT_COMPILATION_UNIT_SIZE,
            max_split_scalars: MAX_SPLIT_SCALARS,
            valgrind_tool: ValgrindTool::None,
            sanitizer: Sanitizer::None,
            library_search_paths: vec![],
            target: BuildTarget::Host,
            wasm_output: None,
            c_numeric_types: CNumericTypes::of_target(&BuildTarget::Host.to_string()),
            host_cpu: HostCpu::of_this_machine(),
            disable_cpu_features_regex: vec![],
            llvm_args: vec![],
            preliminary_commands: vec![],
            type_check_store: TypeCheckStore::TypedModules,
            num_worker_thread: 0,
            llvm_passes_override: None,
            run_program_args: vec![],
            emit_symbols: false,
            emit_rc_ir: None,
            develop_mode: false,
            trace_uniqueness: false,
            backtrace: false,
            no_runtime_check: false,
            check_integer_operations: false,
            skip_eval: false,
            deprecation_mode: DeprecationMode::default(),
        })
    }
}

/// The hash sources of a build's caches, one per cache, each holding the settings that cache has to
/// tell apart. `Configuration::cache_hash_sources` fills them in one pass, since a setting reaching
/// more than one of them is written into each.
struct CacheHashSources {
    /// The settings that decide what the elaborated program is.
    elaboration: HashSource,
    /// The settings that decide what code the compiler generates.
    object_generation: HashSource,
    /// The settings the runtime's own object file is compiled under.
    runtime_object: HashSource,
}

impl Configuration {
    /// A copy of this configuration that compiles the tests `build` beside the sources.
    pub fn with_test_build(&self, build: TestBuild) -> Configuration {
        let mut config = self.clone();
        config.generated_sources = Some(GeneratedSources::Tests(build));
        config
    }

    /// The configuration `subcommand` runs under as a user of the compiler invokes it, working on
    /// as many threads as the machine has processors.
    pub fn release_mode(subcommand: SubCommand) -> Result<Configuration, Errors> {
        let mut config = Self::new(subcommand)?;
        config.num_worker_thread = num_cpus::get();
        Ok(config)
    }

    /// The configuration `subcommand` runs under in the current directory: the one `release_mode`
    /// gives, overridden by the project file there, if any, with the dependencies the project file
    /// names installed for the build mode of `subcommand`.
    pub fn of_project_in_current_dir(subcommand: SubCommand) -> Result<Configuration, Errors> {
        let mode = subcommand.build_mode();
        let mut config = Self::release_mode(subcommand)?;
        if Path::new(PROJECT_FILE_PATH).exists() {
            let project_file = ProjectFile::read_root_file()?;
            project_file.set_config(&mut config)?;
            project_file.install_dependencies(&mut config, mode)?;
        }
        Ok(config)
    }

    /// The configuration for working on the compiler itself: a `run` that works on the calling
    /// thread alone, under memcheck, at the experimental optimization level, writing out the LLVM IR
    /// and the symbols.
    #[allow(dead_code)]
    pub fn develop_mode() -> Configuration {
        #[allow(unused_mut)]
        let mut config = panic_if_err(Self::new(SubCommand::Run));
        config.develop_mode = true;
        config.num_worker_thread = 0;
        config.set_valgrind(ValgrindTool::MemCheck);
        config.set_fix_opt_level(FixOptimizationLevel::Experimental);
        config.emit_llvm = true;
        config.emit_symbols = true;
        config
    }

    /// The configuration for generating the documentation of a project, working on as many threads
    /// as the machine has processors.
    pub fn docs_mode() -> Result<Configuration, Errors> {
        let mut config = Self::new(SubCommand::Docs(DocsConfig::default()))?;
        config.num_worker_thread = num_cpus::get();
        Ok(config)
    }

    /// The configuration for collecting diagnostics under `diagnostics_config`, working on as many
    /// threads as the machine has processors.
    pub fn diagnostics_mode(
        diagnostics_config: DiagnosticsConfig,
    ) -> Result<Configuration, Errors> {
        let mut config = Self::new(SubCommand::Diagnostics(diagnostics_config))?;
        config.num_worker_thread = num_cpus::get();
        Ok(config)
    }

    /// The configuration for the `check` subcommand, which type-checks the project — test code
    /// included — and reports the diagnostics it collects. The set of files to check starts empty,
    /// and is filled in once the project file has been read.
    pub fn check_mode() -> Result<Configuration, Errors> {
        Self::diagnostics_mode(DiagnosticsConfig::default())
    }

    /// Run the built program under `tool` in `run` mode. On a platform where valgrind is
    /// unavailable the request is dropped with a warning. Under any tool, the program is built with
    /// only the CPU features valgrind decodes (`ValgrindCpu`).
    pub fn set_valgrind(&mut self, tool: ValgrindTool) -> &mut Configuration {
        if !platform_valgrind_supported() && tool != ValgrindTool::None {
            warn_msg(&format!(
                "Valgrind is not supported on this platform. Ignoring valgrind settings `{}`",
                tool
            ));
            self.valgrind_tool = ValgrindTool::None;
            return self;
        }
        self.valgrind_tool = tool;
        self
    }

    /// Take on a user-authored source file that no project supplies: a path passed via `--file`,
    /// or a file pushed by a unit-test entry point. It is compiled, and it is the user's own, so
    /// it lands in `extra_source_files` and in `root_source_files` alike.
    ///
    /// A project's own files reach the build through `ProjectFile::set_config`, which records them
    /// in `project_sources`.
    pub fn add_user_source_file(&mut self, path: PathBuf) {
        self.extra_source_files.push(path.clone());
        self.root_source_files.push(path);
    }

    /// Every source file the program is compiled from: the ones each project supplies, in the
    /// order the projects were configured, and then the ones no project supplies.
    pub fn source_files(&self) -> impl Iterator<Item = &PathBuf> {
        self.listed_source_files()
            .map(|file| &file.path)
            .chain(self.extra_source_files.iter())
    }

    /// The source files the projects list, in the order the projects were configured.
    fn listed_source_files(&self) -> impl Iterator<Item = &ListedSourceFile> {
        self.project_sources
            .iter()
            .flat_map(|sources| &sources.files)
    }

    /// Checks that every source file the projects list exists on disk, or has its program held in
    /// `parsed_source_files`. Each error points at the entry of the project file listing the file,
    /// so an editor attaches the problem to the project file, which is where its cause is.
    pub fn check_listed_source_files_exist(&self) -> Result<(), Errors> {
        let mut errors = Errors::empty();
        for file in self.listed_source_files() {
            if file.path.exists() || self.parsed_source_files.contains_key(&file.path) {
                continue;
            }
            errors.append(Errors::from_msg_srcs(
                format!(
                    "Source file \"{}\" does not exist.",
                    file.listed_as.to_string_lossy()
                ),
                &[&Some(file.listed_at.clone())],
            ));
        }
        errors.to_result()
    }

    /// Where `--emit-llvm` writes one compilation unit's LLVM IR: a `.ll` file beside the output
    /// file, or in the working directory where the build names no output file.
    ///
    /// # Arguments
    /// * `optimized` - whether this is the IR as the LLVM pipeline left it, which takes a file of
    ///   its own alongside the IR as first emitted.
    /// * `unit_name` - the compilation unit the IR belongs to, which is what distinguishes the files
    ///   one build writes.
    pub fn get_output_llvm_ir_path(&self, optimized: bool, unit_name: &str) -> PathBuf {
        match &self.out_file_path {
            None => {
                if optimized {
                    return PathBuf::from(format!("{}_optimized.ll", unit_name));
                } else {
                    return PathBuf::from(format!("{}.ll", unit_name));
                }
            }
            Some(out_file_path) => {
                let file_name = out_file_path
                    .file_name()
                    .expect("`set_out_file_path` accepts a path that names a file")
                    .to_str()
                    .unwrap();
                let ir_file_name = file_name.to_string()
                    + "_"
                    + unit_name
                    + if optimized { "_optimized.ll" } else { ".ll" };
                let mut ir_path = out_file_path.clone();
                ir_path.set_file_name(ir_file_name);
                ir_path
            }
        }
    }

    /// Names `path` as where the build writes what it produces.
    ///
    /// The build names the files it writes beside the output, such as the LLVM IR and the files of
    /// a WebAssembly program, after the file name of `path`, so a path that ends in no file name
    /// (`..`, `/`) is an error.
    pub fn set_out_file_path(&mut self, path: PathBuf) -> Result<(), Errors> {
        if path.file_name().is_none() {
            return Err(Errors::from_msg(format!(
                "The output file path `{}` does not name a file.",
                path.display()
            )));
        }
        self.out_file_path = Some(path);
        Ok(())
    }

    /// Where the build writes what it produces: the path the settings name, or
    /// `default_output_file_name`.
    pub fn get_output_file_path(&self) -> PathBuf {
        match &self.out_file_path {
            None => PathBuf::from(self.default_output_file_name()),
            Some(out_file_path) => out_file_path.clone(),
        }
    }

    /// The name of the file the build writes when the settings name no path for it: the default
    /// name of the kind of file being produced.
    pub fn default_output_file_name(&self) -> String {
        match self.target {
            BuildTarget::Host => self.output_file_type.default_file_name().to_string(),
            BuildTarget::Wasm32Emscripten => self.wasm_output().default_file_name(),
        }
    }

    /// What a build for a WebAssembly target writes: the kind the settings name, or
    /// `WasmOutput::Js`.
    pub fn wasm_output(&self) -> WasmOutput {
        self.wasm_output.unwrap_or(WasmOutput::Js)
    }

    /// The files a build writes, given the path of the one `get_output_file_path` names: that file
    /// alone for the host, and with it the files `WasmOutput::files` adds for WebAssembly.
    pub fn output_files(&self, out_path: &Path) -> Vec<PathBuf> {
        match self.target {
            BuildTarget::Host => vec![out_path.to_path_buf()],
            BuildTarget::Wasm32Emscripten => self.wasm_output().files(out_path),
        }
    }

    /// Checks that the files a build writes at `out_path` (`output_files`) are different files. A
    /// path that ends in the extension of a file written beside it, such as `app.wasm`, names both.
    pub fn check_output_files_are_distinct(&self, out_path: &Path) -> Result<(), Errors> {
        let files = self.output_files(out_path);
        let (named, beside) = files.split_first().expect("a build writes a file");
        if beside.contains(named) {
            let name = Path::new(named.file_name().unwrap_or(named.as_os_str()));
            return Err(Errors::from_msg(format!(
                "The output file `{}` has the name of another file the build writes beside it.\n\
                 HINT: Name the output file `{}`.",
                name.display(),
                name.with_extension(self.wasm_output().extension())
                    .display()
            )));
        }
        Ok(())
    }

    /// Generates the debug information a debugger reads, and takes the optimization level down to
    /// none, so that the code stepped through is the code the source describes. A level set after
    /// this call raises it again.
    pub fn set_debug_info(&mut self) {
        self.debug_info = true;
        self.set_fix_opt_level(FixOptimizationLevel::None);
    }

    /// Whether the debug information tells a debugger about the local variables of the program.
    ///
    /// On WebAssembly it does so only where no LLVM pass runs over the generated code, as at the
    /// level `set_debug_info` chooses. The passes turn the stack slot of a variable into records of
    /// the values the variable takes, and LLVM 22 and 23 move such a record from before a tail call
    /// to behind it. The function then leaves by the tail call without giving its stack slots back,
    /// so a deep tail recursion overruns the stack and overwrites other memory. LLVM 24 is free of
    /// this, since it treats the tail call as the end of its block (`RET_CALL_RESULTS` in
    /// `WebAssemblyInstrCall.td`).
    pub fn describes_local_variables(&self) -> bool {
        self.debug_info
            && match self.target {
                BuildTarget::Host => true,
                BuildTarget::Wasm32Emscripten => self.llvm_passes().is_empty(),
            }
    }

    /// Works at optimization level `level`, or at the highest level the environment allows where
    /// that is lower.
    pub fn set_fix_opt_level(&mut self, level: FixOptimizationLevel) {
        self.fix_opt_level = level.min(env_vars::get_max_opt_level());
    }

    /// The optimization level the build works at, held to what the environment allows as
    /// `set_fix_opt_level` describes.
    pub fn fix_opt_level(&self) -> FixOptimizationLevel {
        self.fix_opt_level
    }

    /// The optimization level of LLVM's code generator, which the target machine is created with.
    /// The LLVM passes each level runs over the module are `llvm_passes`.
    pub fn get_llvm_opt_level(&self) -> OptimizationLevel {
        match self.fix_opt_level {
            FixOptimizationLevel::None => OptimizationLevel::None,
            FixOptimizationLevel::Basic => OptimizationLevel::Default,
            FixOptimizationLevel::Max => OptimizationLevel::Default,
            FixOptimizationLevel::Experimental => OptimizationLevel::Default,
        }
    }

    /// Whether every optimization the compiler performs itself runs regardless of the optimization
    /// level. Return `true` here to turn them all on with one edit, which is how a pass is exercised
    /// at a level that would otherwise skip it.
    ///
    /// The scope is the compiler's own passes. LLVM's pipeline follows the optimization level alone
    /// (`llvm_passes`), so that a build made to exercise a Fix pass keeps the LLVM effort its level
    /// asks for.
    pub fn force_all_optimizations(&self) -> bool {
        false
    }

    /// Whether a pass that runs from `level` upward runs in this build.
    ///
    /// # Arguments
    /// * `level` — the lowest optimization level the pass is written to run at.
    fn runs_from(&self, level: FixOptimizationLevel) -> bool {
        self.force_all_optimizations() || self.fix_opt_level >= level
    }

    /// Give each global function a version taking one, two, ... arguments at once, and send every
    /// call to the version matching the number of arguments it supplies, so that a saturated call
    /// passes them directly instead of building a closure per argument. Runs at `Basic` and above.
    pub fn enable_uncurry_optimization(&self) -> bool {
        self.runs_from(FixOptimizationLevel::Basic)
    }

    /// Defunctionalize `Std::fix` into a directly self-recursive global function. The self-call it
    /// produces is direct, so LLVM's tail-recursion elimination folds it into a loop. The loop is
    /// much stronger than the tail jumps an indirect self-call already gets from the return ABI (see
    /// `return_abi`): it also removes the closure the `fix` combinator builds on every iteration,
    /// with its heap allocation and reference-count updates. The `sum_by_fix` benchmark at `Basic`
    /// measures 47M instructions with the pass against 686M without, at equal compile time, which is
    /// why it runs from `Basic` up. Uncurrying, which flattens the produced self-call, shares that
    /// threshold.
    pub fn enable_defunctionalize_fix(&self) -> bool {
        self.runs_from(FixOptimizationLevel::Basic)
    }

    /// Make a value of a newtype — an unboxed struct of exactly one field — a value of that field,
    /// so that a type written in that shape, such as `Std::IO`, a state monad or an iterator,
    /// becomes the function it wraps. The gain is that change of type: only once an expression is
    /// typed as a closure can the inlining and the lambda set specialization below take hold of it,
    /// so it runs at `Max` and above alongside them.
    pub fn enable_unwrap_newtype_optimization(&self) -> bool {
        self.runs_from(FixOptimizationLevel::Max)
    }

    /// Move the capture struct of the function given to an op applying it with an environment into
    /// that environment, so that the function needs no closure object. Runs at `Max` and above,
    /// where lambda set specialization runs: it is what makes every such function a global function
    /// applied to its capture struct, which is the shape this pass rewrites.
    pub fn enable_decapture_scope_functions(&self) -> bool {
        self.runs_from(FixOptimizationLevel::Max)
    }

    /// Replace a destructuring that meets the construction it reads by what the construction put
    /// there. Runs at `Max` and above, where `decapture_scope_functions` builds a tuple for a
    /// function that a pattern then takes apart, and this pass hands the pattern the tuple's
    /// fields.
    pub fn enable_collapse_constructions(&self) -> bool {
        self.runs_from(FixOptimizationLevel::Max)
    }

    /// Substitute the definition of a global value into the places that name it, and discard a
    /// global that nothing names, repeating until the program stops changing. Runs at `Max` and
    /// above.
    pub fn enable_inline_optimization(&self) -> bool {
        self.runs_from(FixOptimizationLevel::Max)
    }

    /// Substitute a function bound to a local name into the place it is applied, turning
    /// `let f = |x| e; f(y)` into `e[x := y]`. Runs at `Max` and above.
    pub fn enable_inline_local_optimization(&self) -> bool {
        self.runs_from(FixOptimizationLevel::Max)
    }

    /// Specialize the program by its lambda sets, so that a function value is held as what its
    /// lambda captures and a call of it calls the lambda by name, instead of reaching the lambda
    /// through a closure. Runs at `Max` and above.
    pub fn enable_lambda_set_specialization(&self) -> bool {
        self.runs_from(FixOptimizationLevel::Max)
    }

    /// Replace an act-family function — `Std::Array::act(i)` and a struct's `act_{field}` — at the
    /// functor `Std::Const` by an implementation written for that functor. It rewrites the
    /// definitions of global symbols, so it is placed above the inlining that would otherwise
    /// dissolve them. Runs at `Max` and above.
    pub fn enable_act_optimization(&self) -> bool {
        self.runs_from(FixOptimizationLevel::Max)
    }

    /// Borrow-ification and cancellation of the RC IR: borrows a parameter a function only reads,
    /// then cancels the reference counting the borrow makes net-zero. Its full benefit relies on
    /// lambda set specialization and inlining (which are also `Max`-only), and it adds compile-time
    /// analysis, so it runs only at `Max` and above; `Basic` stays lighter for faster compilation.
    pub fn enable_borrow_optimization(&self) -> bool {
        self.runs_from(FixOptimizationLevel::Max)
    }

    /// The RC-IR term simplifier (case-of-known-constructor, case-of-case) runs at `Max` and above.
    /// It composes with the same lambda set specialization that borrow-ification needs — a
    /// specialized loop's body is a known function whose union it can cancel — so it shares that
    /// threshold.
    pub fn enable_simplify(&self) -> bool {
        self.runs_from(FixOptimizationLevel::Max)
    }

    /// RC-IR bounds-check elimination, which drops the range checks it proves in range, splitting a
    /// loop into a version entered where a test on entry lets it prove them and a version that runs
    /// as before. It runs on what the simplifier leaves, where a loop's counter and bound are inputs
    /// of the function the loop became, so it shares the simplifier's threshold. A program built
    /// without runtime checks has no range check to drop.
    pub fn enable_bounds_check_elimination(&self) -> bool {
        self.runs_from(FixOptimizationLevel::Max) && self.runtime_check()
    }

    /// Shorten the compiler-added suffixes of global symbol names to serial numbers, so that a
    /// symbol dump shows `Std::func#0` where the name is `Std::func#{...}#{...}`. Runs at
    /// `Experimental`.
    pub fn enable_simplify_symbol_names(&self) -> bool {
        self.runs_from(FixOptimizationLevel::Experimental)
    }

    /// Discard the global values that nothing reachable from `main` or from an exported function
    /// uses. Runs at `Max` and above.
    pub fn enable_dead_symbol_elimination(&self) -> bool {
        self.runs_from(FixOptimizationLevel::Max)
    }

    /// Build the program so that it prints a backtrace when it aborts. The runtime is then compiled
    /// with the `BACKTRACE` macro (`runtime_c_macros`), and on Linux the program is linked against
    /// the backtrace library the runtime calls into (`libraries_to_link`).
    pub fn set_backtrace(&mut self) {
        self.backtrace = true;
    }

    /// The macros the runtime's C source is compiled with, each of which turns on a part of it.
    pub fn runtime_c_macros(&self) -> Vec<&'static str> {
        if self.backtrace {
            vec!["BACKTRACE"]
        } else {
            vec![]
        }
    }

    /// The libraries the program is linked against, each with the way it is linked:
    /// `linked_libraries`, and on Linux the `libbacktrace` the runtime prints a backtrace with.
    pub fn libraries_to_link(&self) -> Vec<(String, LinkType)> {
        let mut libraries = self.linked_libraries.clone();
        if self.backtrace && OS == "linux" {
            libraries.push(("backtrace".to_string(), LinkType::Dynamic));
        }
        libraries
    }

    /// Whether the generated code must keep its frame pointers. macOS's `backtrace()` walks them, so
    /// a build that prints a backtrace there keeps them.
    pub fn no_elim_frame_pointers(&self) -> bool {
        self.backtrace && OS == "macos"
    }

    /// The options handed to LLVM's option parser: `LLVM_OPTIONS_OF_EVERY_BUILD`, those specific to
    /// the target, then `llvm_args`.
    pub fn llvm_options(&self) -> Vec<String> {
        let target_options: &[&str] = match self.target {
            BuildTarget::Host => &[],
            BuildTarget::Wasm32Emscripten => &LLVM_OPTIONS_OF_WASM_BUILD,
        };
        LLVM_OPTIONS_OF_EVERY_BUILD
            .iter()
            .chain(target_options)
            .map(|option| option.to_string())
            .chain(self.llvm_args.iter().cloned())
            .collect()
    }

    /// The LLVM passes to run over each generated module, in order. Each entry is a
    /// pass-pipeline string for LLVM's pass builder.
    pub fn llvm_passes(&self) -> Vec<String> {
        if let Some(passes) = &self.llvm_passes_override {
            return passes.clone();
        }
        match self.fix_opt_level {
            FixOptimizationLevel::None => vec![],
            FixOptimizationLevel::Basic => vec![LLVM_O3_PIPELINE.to_string()],
            FixOptimizationLevel::Max | FixOptimizationLevel::Experimental => {
                llvm_passes_for_speed()
            }
        }
    }

    /// The settings this configuration's caches are keyed by, sorted by what each field of it
    /// reaches.
    ///
    /// Every field of `Configuration` is written out here, so a field added to it stops this
    /// compiling until it is sorted with the rest. That is what keeps a key from falling behind the
    /// settings it covers: a setting reaching the elaborated program and left out of `elaboration`
    /// makes a build serve a type-check result produced under a different setting, and one reaching
    /// the generated code and left out of `object_generation` makes it reuse object files whose
    /// code was generated under a different one.
    ///
    /// Every value goes in through `HashSource`, which gives it a length of its own, so where one
    /// value ends and the next begins never depends on what the values are.
    fn cache_hash_sources(&self) -> CacheHashSources {
        let Configuration {
            // What the compiler makes the program out of. Each is pushed below, into the hash of
            // every cache that has to tell it apart.
            target,
            c_numeric_types,
            fix_opt_level,
            debug_info,
            compilation_directory,
            threaded,
            sanitizer,
            backtrace,
            no_runtime_check,
            check_integer_operations,
            skip_eval,
            develop_mode,
            trace_uniqueness,
            emit_symbols,
            max_split_scalars,
            output_file_type,

            // Reach the generated code through what they decide, which is pushed in their place:
            // `llvm_passes` is the pipeline `llvm_passes_override` gives where it gives one and the
            // optimization level implies otherwise, `llvm_options` is what LLVM is told, of which
            // `llvm_args` is the part the user names, `entry_io_value_name` is what
            // `generated_sources` decides about the code, and `target_cpu_name` and
            // `target_cpu_features` are the CPU the code is generated for, which the host, the
            // patterns and valgrind decide. The sources `generated_sources` adds are hashed as the
            // other sources are.
            llvm_passes_override: _,
            llvm_args: _,
            generated_sources: _,
            host_cpu: _,
            disable_cpu_features_regex: _,
            valgrind_tool: _,

            // What to compile. The sources themselves are hashed beside these hashes, by
            // `Program::module_dependency_hash` and `build_object_files_cache_hash`, so what a
            // preliminary command writes reaches a key as the source it wrote.
            extra_source_files: _,
            root_source_files: _,
            project_sources: _,
            parsed_source_files: _,
            preliminary_commands: _,

            // How the compiler goes about its work, which leaves what it produces alone. The
            // subcommand decides how far the compiler goes and what it does with the program it
            // builds. How many symbols a compilation unit holds decides which object files a build
            // has rather than what one of them holds, so `build_object_files_cache_hash` covers
            // `cu_size`.
            subcommand: _,
            cu_size: _,
            num_worker_thread: _,
            type_check_store: _,

            // The link step, which runs once the object files are made, and where its result goes.
            object_files: _,
            linked_libraries: _,
            library_search_paths: _,
            ld_flags: _,
            out_file_path: _,
            wasm_output: _,

            // What the build writes beside the object files, and what it reports as it goes. A dump
            // is written as the code is generated, so a build asked for one is keyed as any other
            // build is and generates the code again (`dumps_generated_code`).
            emit_llvm: _,
            emit_rc_ir: _,
            verbose: _,
            deprecation_mode: _,

            // How the built program is run, once it is built.
            run_program_args: _,
        } = self;

        let mut elaboration = HashSource::default();
        let mut object_generation = HashSource::default();
        let mut runtime_object = HashSource::default();

        // The C numeric types decide the Fix type the parser gives a `CInt` in an `FFI_CALL`
        // signature, and the compiler builds the trait implementations converting to a C type from
        // them as data, so they reach the elaborated program and the code generated from it alike.
        elaboration.push_text(&c_numeric_types.to_string());
        object_generation.push_text(&c_numeric_types.to_string());

        // The target decides the instructions the code is generated as, and the C compiler and the
        // libc the runtime is compiled against.
        object_generation.push_text(&target.to_string());
        runtime_object.push_text(&target.to_string());

        object_generation.push_text(&fix_opt_level.to_string());
        object_generation.push_text(&debug_info.to_string());
        // `Generator::create_debug_info` writes the compilation directory into the debug
        // information, which is the one way it reaches the generated code, so a build without debug
        // information takes objects generated in another directory. A second reader of the field
        // would make this condition wrong.
        if *debug_info {
            object_generation.push_text(&compilation_directory.to_string_lossy());
        }
        object_generation.push_text(&threaded.to_string());
        // The instrumentation is part of the code that is generated, so an object built without it
        // cannot stand in for one built with it. Leaving this out would let a build reuse
        // uninstrumented objects and report a clean run of a program nothing was checking.
        object_generation.push_text(&sanitizer.to_string());
        // The sanitizer decides which C compiler `build` compiles the runtime with, and the
        // instrumentation it inserts is part of the object that comes out.
        runtime_object.push_text(&sanitizer.to_string());
        object_generation.push_text(&backtrace.to_string());
        object_generation.push_text(&no_runtime_check.to_string());
        // The checks are emitted into the operations themselves, so one source builds into two
        // different programs.
        object_generation.push_text(&check_integer_operations.to_string());
        object_generation.push_text(&skip_eval.to_string());
        // Development mode puts the compiler's own consistency checks into the code it generates —
        // the assertions of `Generator::build_assert_unique`, `build_assert_refcnt_state`
        // and `build_assert_declared_passthrough_answers_the_operand`, and the arm a dynamic
        // traverser takes when it is called with work it does not know. The same reasoning as the
        // sanitizer's applies: an object built without those checks cannot stand in for one built
        // with them.
        object_generation.push_text(&develop_mode.to_string());
        // The counting calls are part of the code that is generated, so an object built without
        // them cannot stand in for one built with them.
        object_generation.push_text(&trace_uniqueness.to_string());
        // `simplify_symbol_names` runs where the symbols are asked for, and it renames the symbols
        // of the program that is generated, which a backtrace of the built program shows.
        object_generation.push_text(&emit_symbols.to_string());
        object_generation.push_text(&max_split_scalars.to_string());
        // The kind of the output file reaches the code in two ways: a dynamic library is generated
        // with position-independent relocations (`get_target_machine`), and an executable is the
        // only kind that carries the entry point (`elaborate_via_config`). An object built for one
        // kind therefore fails to link into the other.
        object_generation.push_text(output_file_type.to_str());
        // A dynamic library's runtime is compiled position-independent.
        runtime_object.push_text(output_file_type.to_str());
        // The CPU the code is generated for. An object file holds the instructions of the CPU it
        // was generated for, so a machine reading a cache another machine wrote needs it, and so
        // does a build under valgrind reading the cache of a build without it.
        object_generation.push_text(&self.target_cpu_name());
        object_generation.push_text(&self.target_cpu_features());
        // What LLVM was told before it generated the code.
        object_generation.push_list(&self.llvm_options());

        // The LLVM passes. `--llvm-passes-file` replaces the passes the optimization level
        // implies, so the pipeline is hashed in full: were it left out, objects generated under
        // one pipeline would be reused under another, and a comparison of two pipelines would
        // measure whichever one compiled first.
        object_generation.push_list(&self.llvm_passes());

        // Which value the entry point of the program runs, which the generated sources decide.
        object_generation.push_text(&self.entry_io_value_name().to_string());

        // A build printing a backtrace compiles the runtime with the macro that turns the printing
        // on (`runtime_c_macros`), keeping the frame pointers a backtrace is walked along where the
        // platform walks them (`no_elim_frame_pointers`).
        runtime_object.push_text(&backtrace.to_string());

        // The build of the compiler. Code generation is the compiler's own work, so a differently
        // built compiler may do it differently, and the runtime's source is carried in the compiler
        // rather than read from disk.
        object_generation.push_text(build_time_utc!());
        runtime_object.push_text(build_time_utc!());

        CacheHashSources {
            elaboration,
            object_generation,
            runtime_object,
        }
    }

    /// The hash of the settings that decide what the elaborated program is, which
    /// `Program::module_dependency_hash` folds beside the sources the program is written in.
    ///
    /// `test_elaboration_hash_separates_elaboration_settings` gives each setting read here a value
    /// of its own and checks that the hash follows.
    pub fn elaboration_hash(&self) -> String {
        self.cache_hash_sources().elaboration.finish()
    }

    /// The hash of the settings that decide what code the compiler generates: two builds sharing it
    /// generate the same code, so either may reuse the object files of the other.
    ///
    /// `test_object_generation_hash_separates_code_generation_settings` gives each setting read
    /// here a value of its own and checks that the hash follows.
    pub fn object_generation_hash(&self) -> String {
        self.cache_hash_sources().object_generation.finish()
    }

    /// The hash of the settings the runtime's object files are compiled under, which names each of
    /// them: a build finding them on disk compiles the runtime again only where the settings
    /// differ.
    ///
    /// `test_runtime_object_hash_separates_runtime_compilation_settings` gives each setting read
    /// here a value of its own and checks that the hash follows.
    pub fn runtime_object_hash(&self) -> String {
        self.cache_hash_sources().runtime_object.finish()
    }

    /// The value of type `IO ()` the entry point of the program runs, which is what
    /// `elaborate_via_config` instantiates it from: the entry the generated sources name, if they
    /// name one, and `Main::main` otherwise.
    pub fn entry_io_value_name(&self) -> FullName {
        self.generated_sources
            .as_ref()
            .and_then(|generated_sources| generated_sources.entry())
            .unwrap_or_else(|| FullName::from_strs(&[MAIN_MODULE_NAME], MAIN_FUNCTION_NAME))
    }

    /// Whether the build writes a dump of the code it generates: the symbols at each step of
    /// optimization, the RC IR, or the LLVM IR.
    ///
    /// A dump is written as the code is generated, so a build that reused an object file would
    /// write nothing for the symbols that object holds. A build asked for a dump therefore reads
    /// neither the cache of a whole build's object files nor the cache of a single unit's.
    pub fn dumps_generated_code(&self) -> bool {
        self.emit_symbols || self.emit_rc_ir.is_some() || self.emit_llvm
    }

    /// The CPU model the generated code is compiled for. For the host it is the host's CPU, or
    /// under valgrind the architecture's baseline (`ValgrindCpu`). Any other target has the model
    /// `BuildTarget::cpu_name` gives.
    pub fn target_cpu_name(&self) -> String {
        if let Some(name) = self.target.cpu_name() {
            return name.to_string();
        }
        match self.valgrind_cpu() {
            Some(valgrind_cpu) => valgrind_cpu.name.to_string(),
            None => self.host_cpu.name.clone(),
        }
    }

    /// The CPU features the generated code is compiled for. For the host they are the ones the
    /// host supports, minus the ones `disable_cpu_features_regex` turns off, and under valgrind only
    /// those valgrind decodes (`ValgrindCpu`) are kept. Any other target has the features
    /// `BuildTarget::cpu_features` gives.
    pub fn target_cpu_features(&self) -> String {
        if let Some(features) = self.target.cpu_features() {
            return features.to_string();
        }
        let mut features = CpuFeatures::parse(&self.host_cpu.features);
        if let Some(valgrind_cpu) = self.valgrind_cpu() {
            features.keep_enabled_only(valgrind_cpu.decodable_features);
        }
        features.disable_by_regexes(&self.disable_cpu_features_regex);
        features.to_string()
    }

    /// The CPU the program is built for under valgrind. It is `None`, and the code is generated for
    /// the host's CPU, when the program runs without valgrind or this architecture has no
    /// `ValgrindCpu`.
    fn valgrind_cpu(&self) -> Option<ValgrindCpu> {
        if self.valgrind_tool == ValgrindTool::None {
            None
        } else {
            ValgrindCpu::of_this_architecture()
        }
    }

    /// The `valgrind` invocation to run a built program under, set up for the tool selected in this
    /// configuration and for the errors the Fix runtime's memory management can produce. Called
    /// where this configuration selects a tool.
    fn valgrind_command(&self) -> Result<Command, Errors> {
        // Check if valgrind is installed
        let which_output = Command::new("which").arg("valgrind").output();
        if which_output.is_err() || !which_output.unwrap().status.success() {
            return Err(Errors::from_msg(
                "valgrind is not installed on this system. Please install valgrind to use this feature.".to_string()
            ));
        }

        let mut command = Command::new("valgrind");
        command.arg("--error-exitcode=1"); // This option makes valgrind return 1 if an error is detected.

        // Add suppressions file if it exists
        if PathBuf::from("valgrind.supp").exists() {
            command.arg("--suppressions=valgrind.supp");
        }

        match self.valgrind_tool {
            ValgrindTool::None => {
                unreachable!("a program is run under valgrind with no valgrind tool selected")
            }
            ValgrindTool::MemCheck => {
                // Check memory leaks.
                command.arg("--tool=memcheck");
                command.arg("--leak-check=yes"); // This option turns memory leak into error.

                // An array large enough to have its elements aligned sits above the base of its
                // allocation, so the only pointer to that block is an interior one, which the leak
                // checker calls possibly lost for as long as the array is alive. Take as errors the
                // kinds a reference counting mistake produces: a block nothing points to is
                // definitely lost, and one held only by such a block is indirectly lost.
                command.arg("--errors-for-leak-kinds=definite,indirect");
            }
        }
        Ok(command)
    }

    /// Instrument the generated program with `sanitizer`.
    ///
    /// A sanitizer this platform cannot provide is an error. Everything else here works to keep a
    /// build from calling itself sanitized while carrying no instrumentation, and quietly dropping
    /// the setting is that same failure arriving through the front door. A test that wants the
    /// instrumentation asks `platform_thread_sanitizer_supported` first and says that it skipped.
    pub fn set_sanitizer(&mut self, sanitizer: Sanitizer) -> Result<&mut Configuration, Errors> {
        if !sanitizer.platform_supported() {
            return Err(Errors::from_msg(format!(
                "The `{}` sanitizer is not available on this platform.",
                sanitizer
            )));
        }
        self.sanitizer = sanitizer;
        Ok(self)
    }

    /// Builds the program for `target`, with the C numeric types of that target.
    pub fn set_target(&mut self, target: BuildTarget) {
        self.target = target;
        self.c_numeric_types = CNumericTypes::of_target(&target.to_string());
    }

    /// The target the program is built for.
    pub fn target(&self) -> BuildTarget {
        self.target
    }

    /// Completes the settings once every source of them has been read: checks them against the
    /// target (`fit_settings_to_target`), then runs the preliminary commands, whose output the
    /// builds read. A preliminary command of a build the target rejects does not run.
    pub fn finish_settings(&mut self) -> Result<(), Errors> {
        self.fit_settings_to_target()?;
        self.run_preliminary_commands()
    }

    /// Checks the settings against the target.
    ///
    /// A target other than the host runs the program somewhere the host's facilities are missing.
    /// A setting that decides what the program does there is an error, since a program built
    /// without it would do something other than what was asked. A setting that only helps to
    /// examine the program is dropped with a warning, so that a project written for the host builds
    /// for the target as it stands.
    fn fit_settings_to_target(&mut self) -> Result<(), Errors> {
        if self.target == BuildTarget::Host {
            return Ok(());
        }
        let mut unsupported = vec![];
        if self.threaded {
            unsupported.push("`threaded`".to_string());
        }
        if !self.object_files.is_empty() {
            unsupported.push("object files to link (`objects`)".to_string());
        }
        let missing_libraries: Vec<String> = self
            .linked_libraries
            .iter()
            .filter(|(name, _)| !EMSCRIPTEN_LIBRARIES.contains(&name.as_str()))
            .map(|(name, _)| format!("`{}`", name))
            .collect();
        if !missing_libraries.is_empty() {
            unsupported.push(format!(
                "libraries Emscripten does not provide (`static_links`, `dynamic_links`): {}",
                missing_libraries.join(", ")
            ));
        }
        if !self.preliminary_commands.is_empty() {
            unsupported.push("`preliminary_commands`".to_string());
        }
        if self.output_file_type == OutputFileType::DynamicLibrary {
            unsupported.push("a dynamic library as the output file (`output_type`)".to_string());
        }
        if !unsupported.is_empty() {
            return Err(Errors::from_msg(format!(
                "The target `{}` does not support these settings, which the build asks for: {}.",
                self.target,
                unsupported.join(", ")
            )));
        }
        let mut dropped = vec![];
        if self.backtrace {
            self.backtrace = false;
            dropped.push("`backtrace`");
        }
        if self.sanitizer != Sanitizer::None {
            self.sanitizer = Sanitizer::None;
            dropped.push("`sanitize`");
        }
        if self.valgrind_tool != ValgrindTool::None {
            self.valgrind_tool = ValgrindTool::None;
            dropped.push("`memcheck`");
        }
        if !dropped.is_empty() {
            warn_msg(&format!(
                "The target `{}` does not support these settings, so the build ignores them: {}.",
                self.target,
                dropped.join(", ")
            ));
        }
        Ok(())
    }

    /// Whether the settings this configuration carries can be met together.
    ///
    /// An instrumented program brings its own runtime, which lays out memory the way the sanitizer
    /// needs. Valgrind gives the program a machine of its own instead, and the two arrangements do
    /// not survive each other: the instrumented program dies at startup with a message that names
    /// neither setting.
    pub fn validate_run_settings(&self) -> Result<(), Errors> {
        if self.sanitizer != Sanitizer::None && self.valgrind_tool != ValgrindTool::None {
            return Err(Errors::from_msg(format!(
                "A program instrumented with the `{}` sanitizer cannot also be run under {}. \
                 Choose one of the two.",
                self.sanitizer, self.valgrind_tool
            )));
        }
        Ok(())
    }

    /// The command that runs the built program at `exec_path`, under whatever the run settings ask
    /// to run it under.
    pub fn program_run_command(&self, exec_path: &Path) -> Result<Command, Errors> {
        assert!(
            self.validate_run_settings().is_ok(),
            "the run settings pick at most one of valgrind and a sanitizer"
        );
        if self.valgrind_tool != ValgrindTool::None {
            let mut com = self.valgrind_command()?;
            com.arg(exec_path);
            return Ok(com);
        }
        if self.sanitizer != Sanitizer::None {
            // A sanitizer maps its shadow memory to addresses it derives from the program's own, so
            // it needs the program where it expects to find it. `setarch -R` lays the address space
            // out the same way on every run, which is what lets the sanitizer start. A program built
            // by `fix build` is run by hand, so the same wrapper is what its user writes.
            let mut com = Command::new("setarch");
            com.arg(ARCH).arg("-R").arg(exec_path);
            return Ok(com);
        }
        match self.target {
            BuildTarget::Host => Ok(Command::new(exec_path)),
            BuildTarget::Wasm32Emscripten => {
                // The JavaScript emcc writes runs the program in Node, which loads the `.wasm` file
                // from beside it.
                check_node()?;
                let mut com = Command::new(NODE);
                com.arg(exec_path);
                Ok(com)
            }
        }
    }

    /// Runs the preliminary commands the project files list, in the order they were registered.
    fn run_preliminary_commands(&mut self) -> Result<(), Errors> {
        for command in &self.preliminary_commands {
            self.ld_flags.extend(command.run_reading_ld_flags()?);
        }
        Ok(())
    }

    /// Whether the generated program keeps the checks that abort it on a violation, such as array
    /// bounds checks and the union variant checks of the `as_` functions.
    pub fn runtime_check(&self) -> bool {
        !self.no_runtime_check
    }

    /// Whether the generated program stops on a signed integer overflow, on a shift by an amount
    /// outside the width of its type, or on a conversion of a floating-point value to an integer
    /// type that does not hold it.
    ///
    /// `--check-integer-operations` asks for the checks, and `--no-runtime-check` takes out every
    /// check that ends the program, these among them.
    pub fn checks_integer_operations(&self) -> bool {
        self.check_integer_operations && self.runtime_check()
    }
}

/// The files of the user's own code, as absolute paths: `Configuration.root_source_files`, and the
/// files that the diagnostics of `Configuration.generated_sources` point into, such as the input
/// typed at the REPL. The diagnostics about what the user writes are scoped to these files.
pub struct UserSourceFiles(Set<PathBuf>);

impl UserSourceFiles {
    /// The user's files of `config`. A path that fails to canonicalize (a file that no longer
    /// exists) is dropped, so a span in a file removed after it was parsed is outside them.
    pub fn of(config: &Configuration) -> Self {
        let generated_files = config
            .generated_sources
            .iter()
            .flat_map(|generated| generated.source_files())
            .map(|source| source.reported_path().clone());
        UserSourceFiles(
            config
                .root_source_files
                .iter()
                .cloned()
                .chain(generated_files)
                .filter_map(|p| to_absolute_path(&p).ok())
                .collect(),
        )
    }

    /// Whether the absolute path `path` is one of the user's files.
    pub fn contains_path(&self, path: &PathBuf) -> bool {
        self.0.contains(path)
    }

    /// Whether `span` lies in one of the user's files. A span in the source assembled from a Fix
    /// example lies in the file the example is written in.
    pub fn contains_span(&self, span: &Span) -> bool {
        to_absolute_path(span.input.reported_path())
            .map(|path| self.contains_path(&path))
            .unwrap_or(false)
    }
}

#[cfg(test)]
mod tests {
    use super::{
        Configuration, FixOptimizationLevel, GeneratedSources, LinkType, OutputFileType, Sanitizer,
        SubCommand, ValgrindTool,
    };
    use crate::ast::name::FullName;
    use crate::build::cpu_features::{HostCpu, ValgrindCpu};
    use crate::misc::{platform_valgrind_supported, Map};
    use crate::project_command::ProjectCommand;
    use crate::target_triple::BuildTarget;
    use crate::test_build::TestBuild;
    use std::path::PathBuf;

    /// The hash `hash` gives a build configuration to which `edit` has been applied.
    ///
    /// The configuration's CPU is fixed rather than read from the machine, so that a setting that
    /// acts on the CPU's features has features to act on everywhere: LLVM lists none for an Apple
    /// host.
    fn hash_after(
        hash: &impl Fn(&Configuration) -> String,
        edit: Box<dyn FnOnce(&mut Configuration)>,
    ) -> String {
        let mut config = Configuration::release_mode(SubCommand::Build)
            .unwrap_or_else(|errs| panic!("Failed to create a configuration: {}", errs));
        config.host_cpu = HostCpu {
            name: "a-cpu-model".to_string(),
            features: "+a-feature,+another-feature".to_string(),
        };
        edit(&mut config);
        hash(&config)
    }

    /// Asserts that each setting in `settings` gives `hash` a value of its own: one of its own
    /// against a configuration where nothing was edited, and one of its own against each of the
    /// other settings.
    ///
    /// `what_settings_reach` names, for the report, what the hash exists to separate — what a
    /// setting listed here reaches.
    fn assert_each_setting_moves_the_hash(
        hash: impl Fn(&Configuration) -> String,
        what_settings_reach: &str,
        settings: Vec<(&str, Box<dyn FnOnce(&mut Configuration)>)>,
    ) {
        let baseline = hash_after(&hash, Box::new(|_| {}));
        let mut settings_by_hash: Map<String, &str> = Map::default();
        for (name, edit) in settings {
            let edited_hash = hash_after(&hash, edit);
            assert_ne!(
                baseline, edited_hash,
                "`{}` reaches {}, so it belongs in the hash.",
                name, what_settings_reach
            );
            // Two settings landing on one hash would share each other's cached results, so the hash
            // separates the settings from one another as well as from the baseline.
            if let Some(other_setting) = settings_by_hash.insert(edited_hash, name) {
                panic!(
                    "`{}` and `{}` reach {} differently, so the hash has to tell them apart.",
                    name, other_setting, what_settings_reach
                );
            }
        }
    }

    /// Two builds reuse each other's type-check results exactly when they agree on this hash, so
    /// each setting that reaches the elaborated program gives the hash a value of its own.
    ///
    /// Each setting is written to its field, so that the list names what the hash reads, and the
    /// list must stay in sync with `elaboration_hash`.
    #[test]
    fn test_elaboration_hash_separates_elaboration_settings() {
        assert_each_setting_moves_the_hash(
            |config| config.elaboration_hash(),
            "the elaborated program",
            vec![(
                "c_numeric_types",
                Box::new(|config: &mut Configuration| config.c_numeric_types.long_bits += 1),
            )],
        );
    }

    /// Two builds reuse each other's object files exactly when they agree on this hash, so each
    /// setting that reaches code generation gives the hash a value of its own.
    ///
    /// Each setting is written to its field, so that the list names what the hash reads, and the
    /// list must stay in sync with `object_generation_hash`.
    #[test]
    fn test_object_generation_hash_separates_code_generation_settings() {
        let settings: Vec<(&str, Box<dyn FnOnce(&mut Configuration)>)> = vec![
            (
                "target",
                Box::new(|config: &mut Configuration| {
                    config.target = BuildTarget::Wasm32Emscripten
                }),
            ),
            (
                "output_file_type",
                Box::new(|config: &mut Configuration| {
                    config.output_file_type = OutputFileType::DynamicLibrary
                }),
            ),
            (
                "fix_opt_level",
                Box::new(|config: &mut Configuration| {
                    // `FIX_MAX_OPT_LEVEL` decides the level the configuration starts at, so the
                    // level here is chosen to differ from the one that is there.
                    config.fix_opt_level = if config.fix_opt_level == FixOptimizationLevel::None {
                        FixOptimizationLevel::Max
                    } else {
                        FixOptimizationLevel::None
                    }
                }),
            ),
            (
                "llvm_passes_override",
                Box::new(|config: &mut Configuration| {
                    config.llvm_passes_override = Some(vec!["default<O0>".to_string()])
                }),
            ),
            (
                "debug_info",
                Box::new(|config: &mut Configuration| config.debug_info = true),
            ),
            (
                "compilation_directory",
                Box::new(|config: &mut Configuration| {
                    // The directory reaches the generated code as the directory the debug
                    // information records, so the two are one setting here.
                    config.debug_info = true;
                    config.compilation_directory = config.compilation_directory.join("elsewhere");
                }),
            ),
            (
                "threaded",
                Box::new(|config: &mut Configuration| config.threaded = true),
            ),
            (
                "sanitizer",
                Box::new(|config: &mut Configuration| config.sanitizer = Sanitizer::Thread),
            ),
            (
                "backtrace",
                Box::new(|config: &mut Configuration| config.backtrace = true),
            ),
            (
                "no_runtime_check",
                Box::new(|config: &mut Configuration| config.no_runtime_check = true),
            ),
            (
                "check_integer_operations",
                Box::new(|config: &mut Configuration| config.check_integer_operations = true),
            ),
            (
                "skip_eval",
                Box::new(|config: &mut Configuration| config.skip_eval = true),
            ),
            (
                "max_split_scalars",
                Box::new(|config: &mut Configuration| config.max_split_scalars += 1),
            ),
            (
                "c_numeric_types",
                Box::new(|config: &mut Configuration| config.c_numeric_types.long_bits += 1),
            ),
            (
                "disable_cpu_features_regex",
                Box::new(|config: &mut Configuration| {
                    config
                        .disable_cpu_features_regex
                        .push("^a-feature$".to_string())
                }),
            ),
            (
                "valgrind_tool",
                Box::new(|config: &mut Configuration| {
                    config.valgrind_tool = if config.valgrind_tool == ValgrindTool::None {
                        ValgrindTool::MemCheck
                    } else {
                        ValgrindTool::None
                    }
                }),
            ),
            (
                "llvm_args",
                Box::new(|config: &mut Configuration| {
                    config.llvm_args.push("--some-llvm-option=1".to_string())
                }),
            ),
            (
                "host_cpu.name",
                Box::new(|config: &mut Configuration| {
                    config.host_cpu.name += "-of-another-machine"
                }),
            ),
            (
                "host_cpu.features",
                Box::new(|config: &mut Configuration| {
                    config.host_cpu.features += ",+afeaturethismachinelacks"
                }),
            ),
            (
                "develop_mode",
                Box::new(|config: &mut Configuration| config.develop_mode = true),
            ),
            (
                "emit_symbols",
                Box::new(|config: &mut Configuration| config.emit_symbols = true),
            ),
            (
                "generated_sources",
                Box::new(|config: &mut Configuration| {
                    // What a build of `fix test` decides about the generated code is which value the
                    // entry point runs.
                    config.generated_sources = Some(GeneratedSources::Tests(TestBuild::of_value(
                        FullName::from_strs(&["Lib"], "some_test"),
                    )))
                }),
            ),
        ];

        assert_each_setting_moves_the_hash(
            |config| config.object_generation_hash(),
            "code generation",
            settings,
        );
    }

    /// Two builds compile the runtime once between them exactly when they agree on this hash, so
    /// each setting the runtime is compiled under gives the hash a value of its own.
    #[test]
    fn test_runtime_object_hash_separates_runtime_compilation_settings() {
        assert_each_setting_moves_the_hash(
            |config| config.runtime_object_hash(),
            "the compilation of the runtime",
            vec![
                (
                    "target",
                    Box::new(|config: &mut Configuration| {
                        config.target = BuildTarget::Wasm32Emscripten
                    }),
                ),
                (
                    "output_file_type",
                    Box::new(|config: &mut Configuration| {
                        config.output_file_type = OutputFileType::DynamicLibrary
                    }),
                ),
                (
                    "sanitizer",
                    Box::new(|config: &mut Configuration| config.sanitizer = Sanitizer::Thread),
                ),
                (
                    "backtrace",
                    Box::new(|config: &mut Configuration| config.backtrace = true),
                ),
            ],
        );
    }

    /// The code is generated for the CPU of the machine the compiler runs on, with the features
    /// `--disable-cpu-feature` names turned off. The object file cache is keyed on the CPU and the
    /// patterns together on the strength of that.
    #[test]
    fn test_the_target_cpu_features_are_the_hosts_minus_the_disabled_ones() {
        let mut config = Configuration::develop_mode();
        config.set_valgrind(ValgrindTool::None);
        config.host_cpu.features = "+avx512f,+avx2,+sse2".to_string();
        config.disable_cpu_features_regex = vec!["avx.*".to_string()];

        let features = config.target_cpu_features();
        assert!(
            features.contains("+sse2"),
            "a feature no pattern names is generated for as the host has it: {}",
            features
        );
        assert!(
            !features.contains("+avx512f") && !features.contains("+avx2"),
            "a feature a pattern names is not generated for: {}",
            features
        );
    }

    /// Without valgrind, the code is generated for the host's CPU model.
    #[test]
    fn test_the_target_cpu_is_the_hosts_without_valgrind() {
        let mut config = Configuration::develop_mode();
        config.set_valgrind(ValgrindTool::None);
        config.host_cpu.name = "a-cpu-model".to_string();
        assert_eq!(config.target_cpu_name(), "a-cpu-model");
    }

    /// Under valgrind, a feature a pattern names is left unused, even one valgrind decodes.
    #[test]
    fn test_a_disabled_feature_stays_off_under_valgrind() {
        if !platform_valgrind_supported() {
            return;
        }
        let decodable = ValgrindCpu::of_this_architecture()
            .expect("an entry for the host")
            .decodable_features;
        let mut config = Configuration::develop_mode();
        config.host_cpu.features = format!("+{},+{}", decodable[0], decodable[1]);
        config.disable_cpu_features_regex = vec![format!("^{}$", regex::escape(decodable[1]))];
        config.set_valgrind(ValgrindTool::MemCheck);

        let features = config.target_cpu_features();
        let entries = features.split(',').collect::<Vec<_>>();
        assert!(
            entries.contains(&format!("+{}", decodable[0]).as_str()),
            "a decodable feature no pattern names is kept: {}",
            features
        );
        assert!(
            !entries.contains(&format!("+{}", decodable[1]).as_str()),
            "a feature a pattern names is not generated for: {}",
            features
        );
    }

    /// Running under valgrind builds the program for the architecture's baseline CPU, with only the
    /// features the host has that valgrind decodes: a feature the host has and valgrind was never
    /// checked against is left off.
    #[test]
    fn test_valgrind_keeps_only_the_features_it_decodes() {
        if !platform_valgrind_supported() {
            return;
        }
        let valgrind_cpu = ValgrindCpu::of_this_architecture().expect("an entry for the host");
        let decodable = valgrind_cpu.decodable_features;
        let mut config = Configuration::develop_mode();
        config.host_cpu.features = format!(
            "+{},+a-feature-nobody-checked,-{}",
            decodable[0], decodable[1]
        );
        config.set_valgrind(ValgrindTool::MemCheck);

        assert_eq!(config.target_cpu_name(), valgrind_cpu.name);
        assert_eq!(config.target_cpu_features(), format!("+{}", decodable[0]));
    }

    /// Every subcommand produces the same code from the same program, so they share the hash
    /// naming the object files they may reuse.
    #[test]
    fn test_the_object_generation_hash_is_shared_by_the_subcommands() {
        let hash_of = |subcommand: SubCommand| {
            let mut config = Configuration::develop_mode();
            config.subcommand = subcommand;
            config.object_generation_hash()
        };
        assert_eq!(
            hash_of(SubCommand::Build),
            hash_of(SubCommand::Run),
            "a build and a run generate one program, so each may take the object files of the other."
        );
        assert_eq!(
            hash_of(SubCommand::Build),
            hash_of(SubCommand::Test),
            "the subcommand leaves the generated code alone: what a build of `fix test` changes in \
             it is the entry point, which `generated_sources` gives."
        );
    }

    /// A setting that decides what the program does is an error on a target that cannot carry it
    /// out, and the error names each such setting, and each library the target does not provide.
    #[test]
    fn test_a_setting_the_target_cannot_carry_out_is_an_error() {
        let mut config = Configuration::develop_mode();
        config.set_target(BuildTarget::Wasm32Emscripten);
        config.threaded = true;
        config
            .linked_libraries
            .push(("m".to_string(), LinkType::Dynamic));
        config
            .linked_libraries
            .push(("gmp".to_string(), LinkType::Static));

        let message = config
            .fit_settings_to_target()
            .expect_err("a threaded build linking gmp cannot target wasm")
            .to_string();
        assert!(
            message.contains("`threaded`") && message.contains("`gmp`") && !message.contains("`m`"),
            "the error names each setting the target cannot carry out, and gmp alone of the \
             libraries: {}",
            message
        );
    }

    /// A library Emscripten provides is linked on WebAssembly as it is on the host.
    #[test]
    fn test_a_library_emscripten_provides_is_linked_on_wasm() {
        let mut config = Configuration::develop_mode();
        config.set_target(BuildTarget::Wasm32Emscripten);
        config
            .linked_libraries
            .push(("m".to_string(), LinkType::Dynamic));

        config
            .fit_settings_to_target()
            .expect("Emscripten provides libm");
        assert_eq!(
            config.libraries_to_link(),
            vec![("m".to_string(), LinkType::Dynamic)]
        );
    }

    /// A setting that only helps to examine the program is dropped on a target that lacks it, so
    /// that the build goes on.
    #[test]
    fn test_a_setting_for_examining_the_program_is_dropped_on_a_target_lacking_it() {
        let mut config = Configuration::develop_mode();
        config.set_target(BuildTarget::Wasm32Emscripten);
        config.set_backtrace();
        config.sanitizer = Sanitizer::Thread;
        config.valgrind_tool = ValgrindTool::MemCheck;

        config
            .fit_settings_to_target()
            .expect("settings for examining the program leave the build possible");
        assert!(!config.backtrace);
        assert!(config.sanitizer == Sanitizer::None);
        assert!(config.valgrind_tool == ValgrindTool::None);
        assert!(
            config.libraries_to_link().is_empty(),
            "the library the backtrace is printed with goes with the backtrace"
        );
    }

    /// Linking object files, running preliminary commands and building a dynamic library are each
    /// an error on a target that cannot carry them out, and the error names each such setting.
    #[test]
    fn test_objects_preliminary_commands_and_a_dynamic_library_are_errors_on_the_target() {
        let mut config = Configuration::develop_mode();
        config.set_target(BuildTarget::Wasm32Emscripten);
        config.object_files.push(PathBuf::from("lib.o"));
        config.preliminary_commands.push(ProjectCommand::new(
            PathBuf::from("/"),
            serde_json::from_str("[\"true\"]").unwrap(),
        ));
        config.output_file_type = OutputFileType::DynamicLibrary;

        let message = config
            .fit_settings_to_target()
            .expect_err("these settings cannot be carried out on wasm")
            .to_string();
        for setting in ["`objects`", "`preliminary_commands`", "`output_type`"] {
            assert!(
                message.contains(setting),
                "the error names {}: {}",
                setting,
                message
            );
        }
    }

    /// The host keeps every setting, so a build for this machine is unchanged.
    #[test]
    fn test_the_host_keeps_every_setting() {
        let mut config = Configuration::develop_mode();
        config.threaded = true;
        config.set_backtrace();

        config
            .fit_settings_to_target()
            .expect("the host carries out every setting");
        assert!(config.threaded && config.backtrace);
    }
}
