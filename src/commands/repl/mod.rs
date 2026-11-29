//! `fix repl`: an interactive session that evaluates Fix expressions as they are typed.

mod input;
mod session;

use crate::configuration::FixOptimizationLevel;
use crate::constants::PROJECT_FILE_PATH;
use crate::error::{panic_if_err, Errors};
use crate::metafiles::config_file::ConfigFile;
use crate::project_fs::check_dot_fixlang_is_not_symlink;
use input::{is_complete_input, parse_input, Input};
use reedline::{
    Prompt, PromptEditMode, PromptHistorySearch, Reedline, Signal, ValidationResult, Validator,
};
pub use session::ReplBuild;
use session::{Removed, Session};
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
`IO` action is run, its result printed where the type of the result implements `ToString` and is
not `()`. An expression may span several lines, and `let` bindings in it hold for that expression
alone:

  fix> let x = 10;
  ...> x * x
  100

Type `name : type = expression` to define a global value, and `import Module` to import a module.
Both hold for the inputs that follow. Defining a name again hides the earlier definition, and the
definitions typed before keep using the earlier one. In its expression, the name stands for the
definition itself, so a function may call itself.

Each input builds and runs the program anew, so a global value is evaluated again for each input.
To process the content of a file in several inputs, define it as a global value with
`unsafe_perform`:

  fix> text : String = read_file_string(\"data.txt\").try(exit_with_msg(1)).unsafe_perform

Do this only with an `IO` action that gives the same result each time it runs, such as reading a
file. The program runs with an empty standard input.

The project is read when the REPL starts. After editing its sources or its project file, type
`:reload` to read it again. An import or a definition that no longer compiles against the project
read again is removed, together with the definitions using it.

Commands:
  :type <expr>     Print the type of the expression, its type variables generalized.
  :opt <level>     Build at the optimization level: none, basic, max or experimental.
  :show            Print the imports and the definitions the next input sees.
  :reset           Forget every import and definition.
  :reload          Read the project again.
  :help            Print this help.
  :quit, :q        Quit. Ctrl-D quits as well.";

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

    let mut session = panic_if_err(Session::new(
        project_dir.is_some(),
        opt_level.unwrap_or(FixOptimizationLevel::Max),
        run_dir,
    ));
    if let Some(dir) = &project_dir {
        eprintln!("Loaded the project in \"{}\".", dir.to_string_lossy());
    }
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
        Input::Definition { name, text } => session.define(&name, &text)?,
        Input::Import(text) => session.import(&text)?,
        Input::Command { name, argument } => return run_command(session, &name, &argument),
    }
    Ok(Continue::Yes)
}

/// Runs the command `:name argument`.
fn run_command(session: &mut Session, name: &str, argument: &str) -> Result<Continue, Errors> {
    match name {
        "type" if argument.is_empty() => {
            return Err(Errors::from_msg(
                "`:type` takes an expression: `:type <expr>`.".to_string(),
            ))
        }
        "type" => println!("{}", session.type_of(argument)?.to_string_normalize()),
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
            let source = session.visible_source();
            if !source.is_empty() {
                println!("{}", source);
            }
        }
        "reset" => session.reset(),
        "reload" if !session.loads_project() => {
            return Err(Errors::from_msg(
                "No project is loaded, so there is nothing to reload.".to_string(),
            ))
        }
        "reload" => reload(session),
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

/// Reads the project of `session` again, and reports what the reload removed, or the errors that
/// kept it from reloading.
fn reload(session: &mut Session) {
    let removed = match session.reload() {
        Ok(removed) => removed,
        Err(errors) => {
            eprint!("{}", errors.to_string());
            eprintln!("The project was not reloaded. The session keeps the version read before.");
            return;
        }
    };
    for removed in removed {
        match removed {
            Removed::Import { text, errors } => {
                eprintln!("`{}` no longer compiles, so it is removed.", text);
                eprint!("{}", errors.to_string());
            }
            Removed::Definition { name, errors } => {
                eprintln!(
                    "The definition of `{}` no longer compiles, so it is removed.",
                    name
                );
                eprint!("{}", errors.to_string());
            }
        }
    }
    eprintln!("Reloaded the project.");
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
