use crate::misc::{insert_to_map_vec, Map, Set};
use crate::parse::sourcefile::Span;
use colored::{Color, Colorize};
use serde_json::Value;
use std::{
    any::Any,
    fmt::{self, Display, Formatter},
    mem, panic,
    path::{Path, PathBuf},
    sync::Arc,
};

/// Diagnostic code for "use of a deprecated item".
pub const WARN_DEPRECATED: &'static str = "deprecated";

/// Diagnostic code for "import of a module whose project is not a declared dependency".
pub const WARN_UNDECLARED_DEPENDENCY: &'static str = "undeclared-dependency";

/// Diagnostic code for "struct pattern that leaves out fields without writing `_`".
pub const WARN_MISSING_PATTERN_FIELD: &'static str = "missing-pattern-field";

/// Severity of a diagnostic.
///
/// Errors are fatal and cause compilation to fail. Warnings are non-fatal:
/// they are reported to the user but do not by themselves block compilation.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Severity {
    /// Fatal diagnostic; compilation fails when any error is present.
    Error,
    /// Non-fatal diagnostic; reported but does not block compilation.
    Warning,
}

impl Severity {
    /// Returns the colored CLI label (e.g. red bold "error") and the color
    /// of the `^^^` underline used when rendering associated source spans.
    pub fn label_and_underline_color(&self) -> (String, Color) {
        match self {
            Severity::Error => ("error".red().bold().to_string(), Color::Red),
            Severity::Warning => ("warning".yellow().bold().to_string(), Color::Yellow),
        }
    }
}

/// How diagnostics are rendered as text.
///
/// The default renders every diagnostic as the compiler prints it: each quoted source excerpt is
/// headed by the line naming its file and the positions it covers.
#[derive(Clone, Default)]
pub struct DiagnosticStyle {
    /// The files whose excerpts are quoted without the line naming the file and the positions,
    /// keyed by the path a span reports (`SourceFile::reported_path`). The REPL lists the files
    /// holding what the user typed, which the user knows by no name.
    pub unnamed_files: Arc<Set<PathBuf>>,
}

impl DiagnosticStyle {
    /// Whether the excerpt of `span` is headed by the line naming its file and the positions it
    /// covers.
    pub fn names_location(&self, span: &Span) -> bool {
        !self.unnamed_files.contains(span.input.reported_path())
    }
}

/// The diagnostics gathered over a piece of compilation, errors and warnings together.
pub struct Errors {
    /// The diagnostics, in the order they were reported.
    errs: Vec<Error>,
}

impl Display for Errors {
    /// Writes each diagnostic as the compiler prints it, passing over a message already written.
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.to_string())
    }
}

/// Writes the diagnostics as `Display` does, so that an `Errors` passed out of a library through
/// `std::error::Error` reads as the compiler prints it.
impl fmt::Debug for Errors {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        Display::fmt(self, f)
    }
}

impl std::error::Error for Errors {}

impl Errors {
    /// A collection holding no diagnostic.
    pub fn empty() -> Errors {
        Errors { errs: vec![] }
    }

    /// Whether this collection contains any item with `Severity::Error`.
    ///
    /// Items with `Severity::Warning` are not counted; a collection that
    /// holds only warnings is treated as a successful compilation.
    pub fn has_error(&self) -> bool {
        self.errors().next().is_some()
    }

    /// The diagnostics of error severity, in the order they were reported.
    pub fn errors(&self) -> impl Iterator<Item = &Error> {
        self.errs
            .iter()
            .filter(|err| err.severity == Severity::Error)
    }

    /// The texts of the error diagnostics, without their labels, source locations and closing
    /// periods, joined by "; ": what a sentence explaining a failure quotes.
    ///
    /// # Examples
    /// Two diagnostics "Failed to open file." and "Not found." give `Failed to open file; Not found`.
    pub fn messages(&self) -> String {
        self.errors()
            .map(|err| err.msg.trim_end().trim_end_matches('.'))
            .collect::<Vec<_>>()
            .join("; ")
    }

    /// Whether this collection contains any diagnostic at all (errors or warnings).
    pub fn has_diagnostics(&self) -> bool {
        !self.errs.is_empty()
    }

    /// Takes every diagnostic out of `self` as an error, leaving `self` empty, once one of them
    /// has error severity. A collection of warnings alone is a success and stays where it is.
    pub fn to_result(&mut self) -> Result<(), Errors> {
        if self.has_error() {
            Err(mem::replace(self, Errors::empty()))
        } else {
            Ok(())
        }
    }

    /// Takes the warning-severity diagnostics out of this collection, keeping their order and
    /// leaving the error-severity ones where they are.
    pub fn take_warnings(&mut self) -> Errors {
        let (warnings, errors) = mem::take(&mut self.errs)
            .into_iter()
            .partition(|err| err.severity == Severity::Warning);
        self.errs = errors;
        Errors { errs: warnings }
    }

    /// Drops the warning-severity diagnostics for which `keep` is false, keeping the order of the
    /// rest. The error-severity ones stay.
    pub fn retain_warnings(&mut self, mut keep: impl FnMut(&Error) -> bool) {
        self.errs
            .retain(|err| err.severity != Severity::Warning || keep(err));
    }

    /// Moves every diagnostic of `other` to the end of this collection, keeping their order.
    pub fn append(&mut self, mut other: Errors) {
        self.errs.append(&mut other.errs);
    }

    /// Appends the diagnostics of a failed `res` to this collection, so that the caller carries on
    /// and reports them together with whatever it finds afterwards.
    pub fn eat_err(&mut self, res: Result<(), Errors>) {
        match res {
            Ok(_v) => {}
            Err(errs) => {
                self.append(errs);
            }
        }
    }

    /// Hands the value of a successful `res` to `act_if_ok`, and appends the diagnostics of a
    /// failed one to this collection.
    pub fn eat_err_or<T>(&mut self, res: Result<T, Errors>, act_if_ok: impl FnOnce(T)) {
        match res {
            Ok(v) => act_if_ok(v),
            Err(errs) => {
                self.append(errs);
            }
        }
    }

    /// A collection holding one error of the given message, with no source location attached.
    pub fn from_msg(msg: String) -> Errors {
        Errors {
            errs: vec![Error::from_msg(msg)],
        }
    }

    /// A collection holding one error of the given message, attached to each of the given
    /// locations that is present.
    pub fn from_msg_srcs(msg: String, srcs: &[&Option<Span>]) -> Errors {
        Errors {
            errs: vec![Error::from_msg_srcs(msg, srcs)],
        }
    }

    /// A collection holding the given diagnostic alone.
    pub fn from_err(err: Error) -> Errors {
        Errors { errs: vec![err] }
    }

    /// A collection holding one error whose message is `msg`, a colon, and the display form of
    /// `err`: `msg` says what the compiler was doing, and `err` is the failure that arose in it.
    pub fn from_msg_err<E>(msg: &str, err: E) -> Errors
    where
        E: Display,
    {
        Errors::from_msg(format!("{}: {}", msg, err))
    }

    /// Renders every diagnostic as the compiler prints it, each on its own lines. A diagnostic
    /// whose rendering repeats one already written is left out.
    pub fn to_string(&self) -> String {
        self.render(&DiagnosticStyle::default())
    }

    /// Renders every diagnostic in the style `style`, each on its own lines. A diagnostic whose
    /// rendering repeats one already written is left out.
    pub fn render(&self, style: &DiagnosticStyle) -> String {
        let mut msg_set = Set::default();
        let mut rendered = String::default();
        for err in &self.errs {
            let msg = err.render(style);
            if msg_set.contains(&msg) {
                continue;
            }
            msg_set.insert(msg.clone());
            rendered += &msg;
            rendered += "\n";
        }
        rendered
    }

    /// Groups the diagnostics by the file of their first source location, ordered by path.
    ///
    /// # Arguments
    /// * `spanless_fallback` — the file a diagnostic carrying no source location is grouped
    ///   under, so that every diagnostic belongs to some file even where the compiler could not
    ///   point at one.
    pub fn organize_by_path(&self, spanless_fallback: &Path) -> Vec<(PathBuf, Vec<Error>)> {
        // Organize errors into a hashmap.
        let mut errs_by_path: Map<PathBuf, Vec<Error>> = Map::default();
        for err in &self.errs {
            let path = match err.srcs.first() {
                None => spanless_fallback.to_path_buf(),
                Some((_, span)) => span.input.reported_path().clone(),
            };
            insert_to_map_vec(&mut errs_by_path, &path, err.clone());
        }

        // Convert the hashmap into a vector.
        let mut errs_by_path = errs_by_path.into_iter().collect::<Vec<_>>();

        // Sort the vector by the path.
        errs_by_path.sort_by(|a, b| a.0.cmp(&b.0));

        errs_by_path
    }
}

/// One diagnostic: what went wrong, where in the source it is, and how severe it is.
#[derive(Clone)]
pub struct Error {
    /// The text shown after the severity label.
    pub msg: String,
    /// The source locations this diagnostic concerns, each paired with the line printed above the
    /// quoted source, such as "The error occurs at:" or "The value is defined at:". The first
    /// location decides which file the diagnostic belongs to.
    pub srcs: Vec<(String, Span)>,
    /// The code naming the kind of this diagnostic, such as `WARN_DEPRECATED`. It reaches an
    /// editor through the language server, which offers a fix for the kinds it recognizes.
    pub code: Option<&'static str>,
    /// Data about this diagnostic beyond its text, such as the name a fix has to insert. Its
    /// shape is decided by `code`.
    pub data: Option<Value>,
    /// Severity of this diagnostic: an error fails the compilation, a warning accompanies a
    /// compilation that still succeeds.
    pub severity: Severity,
}

impl Error {
    /// A diagnostic of error severity carrying the given message, with no source location.
    pub fn from_msg(msg: String) -> Error {
        Error {
            msg,
            srcs: vec![],
            code: None,
            data: None,
            severity: Severity::Error,
        }
    }

    /// A diagnostic of error severity carrying the given message, attached to each of the given
    /// locations that is present, with no description above the quoted source.
    pub fn from_msg_srcs(msg: String, srcs: &[&Option<Span>]) -> Error {
        Error {
            msg,
            srcs: srcs
                .iter()
                .filter_map(|span_opt| {
                    span_opt
                        .as_ref()
                        .map(|span| (String::default(), span.clone()))
                })
                .collect(),
            code: None,
            data: None,
            severity: Severity::Error,
        }
    }

    /// Build a warning-severity diagnostic.
    pub fn warning_from_msg_srcs(msg: String, srcs: &[&Option<Span>]) -> Error {
        let mut err = Error::from_msg_srcs(msg, srcs);
        err.severity = Severity::Warning;
        err
    }

    /// Attaches one more source location to this diagnostic, shown after the ones already
    /// attached.
    ///
    /// # Arguments
    /// * `src_desc` — the line printed above the quoted source, telling the reader what the
    ///   location is to the diagnostic, such as "The value is defined at:".
    pub fn add_src(&mut self, src_desc: String, src: Span) {
        self.srcs.push((src_desc, src));
    }

    /// Attaches several described source locations at once, in the given order, after the ones
    /// already attached.
    pub fn add_srcs(&mut self, mut desc_srcs: Vec<(String, Span)>) {
        self.srcs.append(&mut desc_srcs);
    }

    /// Renders this diagnostic as the compiler prints it: the severity label, the message, and
    /// then each attached location as its description followed by the quoted source with the
    /// span underlined in the severity's color.
    pub fn to_string(&self) -> String {
        self.render(&DiagnosticStyle::default())
    }

    /// Renders this diagnostic as `to_string` does, quoting each source in the style `style`.
    pub fn render(&self, style: &DiagnosticStyle) -> String {
        let mut rendered = String::default();
        let (label, underline_color) = self.severity.label_and_underline_color();
        rendered += &label;
        rendered += ": ";
        rendered += &self.msg;
        rendered += "\n";
        for (src_desc, src) in &self.srcs {
            if src_desc.len() > 0 {
                rendered += "\n";
                rendered += src_desc;
                rendered += "\n";
            }
            rendered += "\n";
            rendered += &src.render(underline_color, style.names_location(src));
        }
        rendered
    }
}

/// Panics with `msg`, having installed a panic hook that prints the message alone, so that the
/// thread name, the panic location and the backtrace note stay out of the compiler's output.
fn panic_notrace(msg: &str) -> ! {
    panic::set_hook(Box::new(move |info| {
        let msg = any_to_string(info.payload());
        eprintln!("{}", msg);
    }));
    panic!("{}", msg);
}

/// The message a panic payload carries. A payload of a type other than `String` or `&str` gives
/// "(unknown error)", since the panic's own message is out of reach then.
pub fn any_to_string(any: &dyn Any) -> String {
    if let Some(s) = any.downcast_ref::<String>() {
        s.clone()
    } else if let Some(s) = any.downcast_ref::<&str>() {
        s.to_string()
    } else {
        "(unknown error)".to_string()
    }
}

/// Ends the process, printing `msg` in the form a reported error takes.
pub fn panic_with_msg(msg: &str) -> ! {
    let errs = Errors::from_msg(msg.to_string());
    panic_notrace(&errs.to_string())
}

/// The value of a successful `res`. A failed one ends the process with its diagnostics printed.
pub fn panic_if_err<T>(res: Result<T, Errors>) -> T {
    res.unwrap_or_else(|errs| panic_notrace(&errs.to_string()))
}
