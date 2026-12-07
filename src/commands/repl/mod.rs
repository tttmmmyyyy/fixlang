//! `fix repl`: an interactive session that evaluates Fix expressions as they are typed.

mod input;
mod session;

use crate::configuration::FixOptimizationLevel;
use crate::constants::PROJECT_FILE_PATH;
use crate::error::{panic_if_err, Errors};
use crate::metafiles::config_file::ConfigFile;
use crate::misc::to_absolute_path;
use crate::project_fs::check_dot_fixlang_is_not_symlink;
use input::{is_complete_input, parse_input, Input};
use reedline::{
    Prompt, PromptEditMode, PromptHistorySearch, Reedline, Signal, ValidationResult, Validator,
};
pub use session::ReplBuild;
use session::Session;
use std::borrow::Cow;
use std::env;
use std::fs;
use std::io::{self, BufRead, IsTerminal};
use std::path::{Path, PathBuf};

/// Which project `fix repl` loads.
pub enum ProjectChoice {
    /// The first of these projects that loads: the one in the current directory, and the one
    /// `repl_project` of the configuration file names. Where neither loads, no project.
    Default,
    /// The project in the directory.
    Dir(PathBuf),
    /// No project: only `Std` is available.
    None,
}

/// The text `:help` prints.
const HELP: &str = "\
Type an expression to evaluate it. A value whose type implements `ToString` is printed, and an
`IO` action is run, its result printed where the type of the result implements `ToString` and is
not `()`. An expression may span several lines, and `let` bindings in it hold for that expression
alone:

  fix> let x = 10;
  ...> x * x
  100

Type `name : type = expression;` to define a global value, and `import Module;` to import a module.
Both hold for the inputs that follow. Defining a name again hides the earlier definition, and the
definitions typed before keep using the earlier one. In its expression, the name stands for the
definition itself, so a function may call itself.

Each input builds and runs the program anew, so a global value is evaluated again for each input.
To process the content of a file in several inputs, define it as a global value with
`unsafe_perform`:

  fix> text : String = read_file_string(\"data.txt\").try(exit_with_msg(1)).unsafe_perform;

Do this only with an `IO` action that gives the same result each time it runs, such as reading a
file. The program runs with an empty standard input.

The project is read when the REPL starts. After editing its sources or its project file, type
`:reset` to read it again, which returns the REPL to the state it started in.

Commands:
  :type <expr>     Print the type of the expression, its type variables generalized.
  :opt <level>     Build at the optimization level: none, basic, max or experimental.
  :show            Print the imports, and the names and types of the definitions the next input
                   sees.
  :reset           Return to the state the REPL started in: forget every import and definition,
                   undo `:opt`, and read the project again.
  :help            Print this help.
  :quit, :q        Quit. Ctrl-D quits as well.";

/// Runs the REPL until the user quits.
///
/// # Arguments
/// * `opt_level` - The optimization level the programs are built at; `max` where none is given.
/// * `fix_config` - The configuration file, which names the project to load outside a project.
pub fn repl_command(
    opt_level: Option<FixOptimizationLevel>,
    project: ProjectChoice,
    fix_config: &ConfigFile,
) {
    // A Ctrl-C at the terminal reaches the program being run, which it ends, and the REPL goes on.
    // The prompt reads a Ctrl-C as a key, so the handler sees only the ones typed while a program
    // runs or builds.
    panic_if_err(
        ctrlc::set_handler(|| {})
            .map_err(|e| Errors::from_msg(format!("Failed to set the Ctrl-C handler: {}", e))),
    );

    let run_dir = panic_if_err(
        env::current_dir()
            .map_err(|e| Errors::from_msg(format!("Failed to get the current directory: {}", e))),
    );
    let opt_level = opt_level.unwrap_or(FixOptimizationLevel::Max);
    let mut session = match project {
        ProjectChoice::Dir(dir) => panic_if_err(start_session(Some(&dir), opt_level, &run_dir)),
        ProjectChoice::None => panic_if_err(start_session(None, opt_level, &run_dir)),
        ProjectChoice::Default => start_default_session(opt_level, &run_dir, fix_config),
    };
    eprintln!("Fix REPL (experimental). Type `:help` for help.");

    let mut reader = LineReader::new();
    loop {
        let text = match reader.read() {
            ReadOutcome::Input(text) => text,
            ReadOutcome::Interrupted => continue,
            ReadOutcome::End => break,
        };
        if text.trim().is_empty() {
            continue;
        }
        // The prompt reads until an input is complete, so an input still cut off here is one the
        // end of the standard input cut off.
        let Some(input) = parse_input(&text) else {
            eprintln!("error: The input ends before it is complete.");
            continue;
        };
        match run_input(&mut session, input) {
            Ok(Continue::Yes) => {}
            Ok(Continue::No) => break,
            Err(errors) => eprint!("{}", errors.to_string()),
        }
    }
}

/// Starts a session on the first of these projects that loads: the project in `run_dir`, the
/// directory the REPL was started in, and the project `repl_project` of `fix_config` names. Where
/// neither loads, the session loads no project. A directory that has no project, or whose project
/// fails to load, is reported, and the next one is tried.
fn start_default_session(
    opt_level: FixOptimizationLevel,
    run_dir: &Path,
    fix_config: &ConfigFile,
) -> Session {
    let mut project_dirs = vec![];
    if has_project(run_dir) {
        project_dirs.push(run_dir.to_path_buf());
    }
    project_dirs.extend(
        fix_config
            .repl_project
            .iter()
            .filter(
                |dir| match (to_absolute_path(dir), to_absolute_path(run_dir)) {
                    (Ok(project_dir), Ok(run_dir)) => project_dir != run_dir,
                    _ => true,
                },
            )
            .cloned(),
    );
    for dir in &project_dirs {
        if !has_project(dir) {
            eprintln!(
                "There is no project in \"{}\", so the REPL goes on without it.",
                dir.to_string_lossy()
            );
            continue;
        }
        match start_session(Some(dir), opt_level, run_dir) {
            Ok(session) => return session,
            Err(_) => eprintln!(
                "The project in \"{}\" fails to load, so the REPL goes on without it.\n\
                 HINT: `fix check` in that directory shows why.",
                dir.to_string_lossy()
            ),
        }
    }
    eprintln!("No project is loaded, so only `Std` is available.");
    if fix_config.repl_project.is_none() {
        eprintln!(
            "HINT: To load a project wherever the REPL is started, name its directory in \
             \"~/.fixconfig.toml\": `repl_project = \"/path/to/project\"`."
        );
    }
    panic_if_err(start_session(None, opt_level, run_dir))
}

/// Starts a session loading the project in `project_dir`, or no project where it is `None`, which
/// builds at `opt_level` and runs the programs it builds in `run_dir`. The session works in the
/// directory of its project, or, with no project, in a directory under the user's cache directory
/// that every session with no project shares.
fn start_session(
    project_dir: Option<&Path>,
    opt_level: FixOptimizationLevel,
    run_dir: &Path,
) -> Result<Session, Errors> {
    let work_dir = match project_dir {
        Some(dir) => {
            check_has_project(dir)?;
            dir.to_path_buf()
        }
        None => no_project_work_dir()?,
    };
    env::set_current_dir(&work_dir).map_err(|e| {
        Errors::from_msg(format!(
            "Failed to enter \"{}\": {}",
            work_dir.to_string_lossy(),
            e
        ))
    })?;
    check_dot_fixlang_is_not_symlink()?;
    let session = Session::new(project_dir.is_some(), opt_level, run_dir.to_path_buf())?;
    if let Some(dir) = project_dir {
        eprintln!("Loaded the project in \"{}\".", dir.to_string_lossy());
    }
    Ok(session)
}

/// Whether the directory `dir` has a project, which is a project file in it.
fn has_project(dir: &Path) -> bool {
    dir.join(PROJECT_FILE_PATH).exists()
}

/// Fails with an error naming the missing project file where `dir` has no project.
fn check_has_project(dir: &Path) -> Result<(), Errors> {
    if has_project(dir) {
        return Ok(());
    }
    Err(Errors::from_msg(format!(
        "There is no project in \"{}\": \"{}\" does not exist.",
        dir.to_string_lossy(),
        dir.join(PROJECT_FILE_PATH).to_string_lossy()
    )))
}

/// Whether the session goes on after an input.
enum Continue {
    /// The session reads the next input.
    Yes,
    /// The session ends.
    No,
}

/// Does what the input `input` asks of `session`.
fn run_input(session: &mut Session, input: Input) -> Result<Continue, Errors> {
    match input {
        Input::Expression(text) => session.evaluate(&text)?,
        Input::Definition { name, ty, text } => session.define(&name, &ty, &text)?,
        Input::Import(text) => session.import(&text)?,
        Input::DefinitionPart => {
            return Err(Errors::from_msg(
                "Write a definition as `name : type = expression;`.".to_string(),
            ))
        }
        Input::Command { name, argument } => return run_repl_command(session, &name, &argument),
    }
    Ok(Continue::Yes)
}

/// Runs the command `:name argument`.
fn run_repl_command(session: &mut Session, name: &str, argument: &str) -> Result<Continue, Errors> {
    match name {
        "type" if argument.is_empty() => {
            return Err(Errors::from_msg(
                "`:type` takes an expression: `:type <expr>`.".to_string(),
            ))
        }
        "type" => println!("{}", session.type_of(argument)?.to_string_normalize()),
        "show" | "reset" | "help" | "quit" | "q" if !argument.is_empty() => {
            return Err(Errors::from_msg(format!(
                "`:{}` takes no argument.",
                name
            )))
        }
        "opt" => match FixOptimizationLevel::from_str(argument) {
            Some(level) => session.set_opt_level(level),
            None => {
                return Err(Errors::from_msg(format!(
                    "`{}` is not an optimization level. The levels are `none`, `basic`, `max` and `experimental`.",
                    argument
                )))
            }
        },
        "show" => {
            let listing = session.scope_listing();
            if !listing.is_empty() {
                println!("{}", listing);
            }
        }
        "reset" => reset(session),
        "help" => println!("{}", HELP),
        "quit" | "q" => return Ok(Continue::No),
        _ => {
            return Err(Errors::from_msg(format!(
                "`:{}` is not a command. Type `:help` for the commands.",
                name
            )))
        }
    }
    Ok(Continue::Yes)
}

/// Returns `session` to the state it started in, and reports whether the project it loads was read
/// again.
fn reset(session: &mut Session) {
    match session.reset() {
        Ok(()) if session.loads_project() => eprintln!("Reloaded the project."),
        Ok(()) => {}
        Err(errors) => {
            eprint!("{}", errors.to_string());
            eprintln!(
                "The project fails to load, so the REPL goes on with the version read before."
            );
        }
    }
}

/// The directory a session loading no project works in, where it keeps its build caches. It is
/// shared by every such session, so the caches of `Std` outlive a session.
fn no_project_work_dir() -> Result<PathBuf, Errors> {
    let Some(cache_dir) = dirs::cache_dir() else {
        return Err(Errors::from_msg(
            "Cannot find the cache directory of the user.".to_string(),
        ));
    };
    let dir = cache_dir.join("fix").join("repl");
    fs::create_dir_all(&dir).map_err(|e| {
        Errors::from_msg(format!(
            "Failed to create \"{}\": {}",
            dir.to_string_lossy(),
            e
        ))
    })?;
    Ok(dir)
}

/// What reading the next input gives.
enum ReadOutcome {
    /// The text of a complete input, or of an input cut off by the end of the standard input.
    Input(String),
    /// The input being typed was thrown away by a Ctrl-C.
    Interrupted,
    /// The input is over: Ctrl-D at the prompt, or the end of the standard input.
    End,
}

/// Where the inputs come from: the terminal, edited at a prompt, or the standard input read line by
/// line where it is not a terminal.
enum LineReader {
    /// A line editor that shows the prompt and reads on while the input is cut off.
    Terminal(Box<Reedline>),
    /// The lines of the standard input, read without a prompt.
    Piped(io::Lines<io::StdinLock<'static>>),
}

impl LineReader {
    /// The reader of the terminal where the standard input is one, and of the piped lines
    /// otherwise.
    fn new() -> LineReader {
        if io::stdin().is_terminal() {
            LineReader::Terminal(Box::new(
                Reedline::create().with_validator(Box::new(CompletenessValidator)),
            ))
        } else {
            LineReader::Piped(io::stdin().lock().lines())
        }
    }

    /// Reads the next input, the lines it spans joined by line breaks.
    fn read(&mut self) -> ReadOutcome {
        match self {
            LineReader::Terminal(editor) => match editor.read_line(&ReplPrompt) {
                Ok(Signal::Success(text)) => ReadOutcome::Input(text),
                Ok(Signal::CtrlC) => ReadOutcome::Interrupted,
                Ok(Signal::CtrlD) => ReadOutcome::End,
                Ok(signal) => unreachable!(
                    "the line editor, given no host command and no break signal, returned {:?}",
                    signal
                ),
                Err(e) => {
                    eprintln!("Failed to read the input: {}", e);
                    ReadOutcome::End
                }
            },
            LineReader::Piped(lines) => {
                let mut text = String::new();
                for line in lines {
                    let line = match line {
                        Ok(line) => line,
                        Err(e) => {
                            eprintln!("Failed to read the input: {}", e);
                            return ReadOutcome::End;
                        }
                    };
                    if !text.is_empty() {
                        text += "\n";
                    }
                    text += &line;
                    if is_complete_input(&text) {
                        return ReadOutcome::Input(text);
                    }
                }
                if text.is_empty() {
                    ReadOutcome::End
                } else {
                    ReadOutcome::Input(text)
                }
            }
        }
    }
}

/// Tells the line editor whether the text typed so far is a complete input, so that Enter on an
/// input cut off before its end starts a new line of it.
struct CompletenessValidator;

impl Validator for CompletenessValidator {
    fn validate(&self, line: &str) -> ValidationResult {
        if is_complete_input(line) {
            ValidationResult::Complete
        } else {
            ValidationResult::Incomplete
        }
    }
}

/// The prompt: `fix> ` on the first line of an input, and `...> ` on the lines after it.
struct ReplPrompt;

impl Prompt for ReplPrompt {
    fn render_prompt_left(&self) -> Cow<'_, str> {
        Cow::Borrowed("")
    }

    fn render_prompt_right(&self) -> Cow<'_, str> {
        Cow::Borrowed("")
    }

    fn render_prompt_indicator(&self, _edit_mode: PromptEditMode) -> Cow<'_, str> {
        Cow::Borrowed("fix> ")
    }

    fn render_prompt_multiline_indicator(&self) -> Cow<'_, str> {
        Cow::Borrowed("...> ")
    }

    fn render_prompt_history_search_indicator(
        &self,
        _history_search: PromptHistorySearch,
    ) -> Cow<'_, str> {
        Cow::Borrowed("(search) ")
    }
}
