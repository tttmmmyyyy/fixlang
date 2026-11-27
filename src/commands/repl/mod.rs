//! `fix repl`: an interactive session that evaluates Fix expressions as they are typed.

mod input;
mod session;

pub use session::ReplBuild;

use crate::configuration::{BuildConfigType, Configuration, FixOptimizationLevel, SubCommand};
use crate::constants::PROJECT_FILE_PATH;
use crate::error::{panic_if_err, Errors};
use crate::metafiles::config_file::ConfigFile;
use crate::metafiles::project_file::ProjectFile;
use crate::project_fs::check_dot_fixlang_is_not_symlink;
use input::{read_input, Input};
use reedline::{
    Prompt, PromptEditMode, PromptHistorySearch, Reedline, Signal, ValidationResult, Validator,
};
use session::Session;
use std::borrow::Cow;
use std::env;
use std::fs;
use std::io::{self, BufRead, IsTerminal};
use std::path::{Path, PathBuf};

/// Which project `fix repl` loads.
pub enum ProjectChoice {
    /// The project in the current directory, or else the one `repl_project` of the configuration
    /// file names, or else none.
    Default,
    /// The project in the directory.
    Dir(PathBuf),
    /// No project: only `Std` is available.
    None,
}

/// The text `:help` prints.
const HELP: &str = "\
Type an expression to evaluate it. A value whose type implements `ToString` is printed, and an
`IO` action is run. An expression may span several lines, and `let` bindings in it hold for that
expression alone:

  fix> let x = 10;
  ...> x * x
  100

Type `name : type = implementation` to define a global value, and `import Module` to import a
module. Both hold for the inputs that follow. A name defined again hides the definition before it,
which the definitions typed before keep using.

A global value is evaluated once in a run, the first time it is used, so a file read once can be
processed by later expressions:

  fix> text : String = read_file_string(\"data.txt\").try(exit_with_msg(1)).unsafe_perform

Each input runs the program anew, so the global values are evaluated again for each input. Make a
global value of an `IO` action with `unsafe_perform` only where running the action again gives the
same result, as reading a file does.

Commands:
  :type <expr>     Print the type of the expression.
  :opt <level>     Build at the optimization level: none, basic or max.
  :show            Print the imports and the definitions the next input sees.
  :reset           Forget every import and definition.
  :reload          Read the sources of the project again.
  :help            Print this help.
  :quit            Quit. Ctrl-D quits as well.";

/// Runs the REPL until the user quits.
///
/// # Arguments
/// * `opt_level` - The optimization level the programs are built at; `max` where none is given.
/// * `project` - Which project the session loads.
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
    let project_dir = match project {
        ProjectChoice::Dir(dir) => Some(dir),
        ProjectChoice::None => None,
        ProjectChoice::Default if Path::new(PROJECT_FILE_PATH).exists() => Some(run_dir.clone()),
        ProjectChoice::Default => {
            if fix_config.repl_project.is_none() {
                eprintln!(
                    "No project is loaded, so only `Std` is available.\n\
                     HINT: To load a project wherever the REPL is started, name its directory in \
                     \"~/.fixconfig.toml\": `repl_project = \"/path/to/project\"`."
                );
            }
            fix_config.repl_project.clone()
        }
    };
    let work_dir = match &project_dir {
        Some(dir) => dir.clone(),
        None => panic_if_err(no_project_work_dir()),
    };
    panic_if_err(env::set_current_dir(&work_dir).map_err(|e| {
        Errors::from_msg(format!(
            "Failed to enter \"{}\": {}",
            work_dir.to_string_lossy(),
            e
        ))
    }));
    panic_if_err(check_dot_fixlang_is_not_symlink());

    let loads_project = project_dir.is_some();
    let mut config = panic_if_err(base_config(loads_project));
    config.set_fix_opt_level(opt_level.unwrap_or(FixOptimizationLevel::Max));
    match &project_dir {
        Some(dir) => eprintln!("Loaded the project in \"{}\".", dir.to_string_lossy()),
        None => {}
    }
    eprintln!("Fix REPL (experimental). Type `:help` for help.");

    let mut session = Session::new(config, run_dir);
    let mut reader = LineReader::new();
    loop {
        let text = match reader.read() {
            Read::Input(text) => text,
            Read::Interrupted => continue,
            Read::End => break,
        };
        if text.trim().is_empty() {
            continue;
        }
        // The prompt reads on until an input is complete, so an input cut off is one the end of
        // the standard input cut.
        let Some(input) = read_input(&text) else {
            eprintln!("error: The input ends before it is complete.");
            continue;
        };
        match run_input(&mut session, input, loads_project) {
            Ok(Continue::Yes) => {}
            Ok(Continue::No) => break,
            Err(errors) => eprint!("{}", errors.render(&session.diagnostic_style())),
        }
    }
}

/// Whether the session goes on after an input.
enum Continue {
    Yes,
    No,
}

/// Does what the input `input` asks of `session`.
fn run_input(session: &mut Session, input: Input, loads_project: bool) -> Result<Continue, Errors> {
    match input {
        Input::Expression(text) => session.evaluate(&text)?,
        Input::Definition { name, text } => session.define(&name, &text)?,
        Input::Import(text) => session.import(&text)?,
        Input::Command { name, argument } => return run_command(session, &name, &argument, loads_project),
    }
    Ok(Continue::Yes)
}

/// Runs the command `:name argument`.
fn run_command(
    session: &mut Session,
    name: &str,
    argument: &str,
    loads_project: bool,
) -> Result<Continue, Errors> {
    match name {
        "type" => println!("{}", session.type_of(argument)?.to_string_normalize()),
        "opt" => match FixOptimizationLevel::from_str(argument) {
            Some(level) => session.set_opt_level(level),
            None => {
                return Err(Errors::from_msg(format!(
                    "`{}` is not an optimization level. The levels are `none`, `basic` and `max`.",
                    argument
                )))
            }
        },
        "show" => {
            let source = session.visible_source();
            if !source.is_empty() {
                println!("{}", source);
            }
        }
        "reset" => session.reset(),
        "reload" => session.replace_base_config(base_config(loads_project)?),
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

/// The configuration the builds of a session start from: the settings of the project in the
/// current directory where `loads_project` holds, with its dependencies installed, and the
/// defaults otherwise.
fn base_config(loads_project: bool) -> Result<Configuration, Errors> {
    let mut config = Configuration::release_mode(SubCommand::Run)?;
    if loads_project {
        let project_file = ProjectFile::read_root_file()?;
        project_file.set_config(&mut config)?;
        project_file.install_dependencies(&mut config, BuildConfigType::Build)?;
    }
    config.run_preliminary_commands()?;
    Ok(config)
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
enum Read {
    /// The text of a complete input, or of an input the end of the standard input cut off.
    Input(String),
    /// The input being typed was thrown away by a Ctrl-C.
    Interrupted,
    /// The input is over: Ctrl-D at the prompt, or the end of the standard input.
    End,
}

/// Where the inputs come from: the terminal, edited at a prompt, or the standard input read line by
/// line where it is not a terminal.
enum LineReader {
    Terminal(Box<Reedline>),
    Piped(io::Lines<io::StdinLock<'static>>),
}

impl LineReader {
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
    fn read(&mut self) -> Read {
        match self {
            LineReader::Terminal(editor) => match editor.read_line(&ReplPrompt) {
                Ok(Signal::Success(text)) => Read::Input(text),
                Ok(Signal::CtrlC) => Read::Interrupted,
                Ok(Signal::CtrlD) => Read::End,
                Ok(_) => Read::Interrupted,
                Err(e) => {
                    eprintln!("Failed to read the input: {}", e);
                    Read::End
                }
            },
            LineReader::Piped(lines) => {
                let mut text = String::new();
                for line in lines {
                    let Ok(line) = line else {
                        break;
                    };
                    if !text.is_empty() {
                        text += "\n";
                    }
                    text += &line;
                    if text.trim().is_empty() || read_input(&text).is_some() {
                        return Read::Input(text);
                    }
                }
                if text.is_empty() {
                    Read::End
                } else {
                    Read::Input(text)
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
        if line.trim().is_empty() || read_input(line).is_some() {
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
