//! Telling what the user typed at the REPL's prompt apart, and whether it is complete.

use crate::ast::name::Name;
use crate::parse::lexer::{lex_tokens, LexTokenKind};
use crate::parse::parser::{FixParser, Rule};
use pest::error::InputLocation;
use pest::Parser;
use std::iter;

/// What the user typed at the prompt, once it is complete.
#[derive(Debug, PartialEq, Eq)]
pub enum Input {
    /// A command for the REPL itself, such as `:type 1 + 2`: the name after the `:` and the text
    /// after the name, both trimmed.
    Command { name: String, argument: String },
    /// An import statement, without the `;` that ends it.
    Import(String),
    /// A global value definition of the form `name : type = implementation`, without the `;` that
    /// ends it, and the name it defines.
    Definition { name: Name, text: String },
    /// An expression.
    Expression(String),
}

/// Reads `text`, what the user typed at the prompt, as an input, with the white space and the one
/// `;` that may end it taken off. Answers `None` while the input is cut off before its end. Text of
/// white space alone is read as the empty expression.
///
/// An input is cut off when the parser reaches its end before the input is over: an expression
/// whose last `let` has no body after it, a bracket left open, a definition with nothing after its
/// `=`. An input the parser stops in the middle of is complete, and its error is reported when it
/// is compiled.
///
/// # Examples
///
/// ```text
/// "1 + 2"                    -> Some(Expression("1 + 2"))
/// "let x = 10;"              -> None
/// "sq : I64 -> I64 = |n| n * n;" -> Some(Definition { name: "sq", text: "sq : I64 -> I64 = |n| n * n" })
/// ```
pub fn read_input(text: &str) -> Option<Input> {
    let text = without_end(text);
    if let Some(command) = text.trim_start().strip_prefix(':') {
        let (name, argument) = command
            .split_once(char::is_whitespace)
            .unwrap_or((command, ""));
        return Some(Input::Command {
            name: name.to_string(),
            argument: argument.trim().to_string(),
        });
    }
    if starts_with_keyword(text, "import") {
        let statement = format!("{}\n;", text);
        return (!is_cut_off(Rule::repl_import, &statement, text.len()))
            .then(|| Input::Import(text.to_string()));
    }
    if let Some(name) = defined_name(text) {
        let statement = format!("{}\n;", text);
        return (!is_cut_off(Rule::global_name_type_sign, &statement, text.len())).then(|| {
            Input::Definition {
                name,
                text: text.to_string(),
            }
        });
    }
    (!is_cut_off(Rule::repl_expression, text, text.len()))
        .then(|| Input::Expression(text.to_string()))
}

/// Whether the prompt stops reading at `text`: it is white space alone, or a complete input.
pub fn is_complete_input(text: &str) -> bool {
    text.trim().is_empty() || read_input(text).is_some()
}

/// `text` with the white space that ends it taken off, and then one `;` and the white space before
/// it.
fn without_end(text: &str) -> &str {
    let text = text.trim_end();
    text.strip_suffix(';').unwrap_or(text).trim_end()
}

/// Whether `text` begins with the keyword `keyword`, which white space follows.
fn starts_with_keyword(text: &str, keyword: &str) -> bool {
    text.trim_start()
        .strip_prefix(keyword)
        .is_some_and(|rest| rest.starts_with(char::is_whitespace))
}

/// The name `text` defines, where it begins as a global value definition `name : type = ...`
/// does. A text of the form `name : type` alone is an expression with a type annotation, so a
/// definition is told apart by its `=`.
fn defined_name(text: &str) -> Option<Name> {
    let mut pairs = FixParser::parse(Rule::repl_definition_head, text).ok()?;
    let name = pairs
        .next()
        .and_then(|head| head.into_inner().next())
        .expect("a parsed definition head holds the name it defines");
    Some(name.as_str().to_string())
}

/// Whether `source`, whose first `end` bytes are what the user typed, is cut off before its end
/// as an input of the form `rule`: the text leaves a bracket open, or the parser reaches the end of
/// the text before the input is over. The parser reads an expression missing at the end of the
/// text as a hole there, as it does `let x = 10;` with nothing after it.
fn is_cut_off(rule: Rule, source: &str, end: usize) -> bool {
    leaves_bracket_open(&source[..end])
        || match FixParser::parse(rule, source) {
            Ok(pairs) => pairs
                .flatten()
                .any(|pair| pair.as_rule() == Rule::hole && pair.as_span().start() >= end),
            Err(e) => error_offset(&e.location) >= end,
        }
}

/// Whether `text` opens more brackets than it closes, outside its comments and its literals. The
/// parser can stop at an open bracket well before the end of the text, as it does in
/// `match x { 1 => 2`, so the brackets are counted apart from it.
fn leaves_bracket_open(text: &str) -> bool {
    let masked = lex_tokens(text)
        .into_iter()
        .filter(|token| matches!(token.kind, LexTokenKind::Comment | LexTokenKind::String))
        .map(|token| (token.start, token.end));
    let mut depth: i64 = 0;
    // The tokens come in order and apart, so the text outside them is what lies between them.
    let mut outside_from = 0;
    for (start, end) in masked.chain(iter::once((text.len(), text.len()))) {
        for c in text[outside_from..start].chars() {
            match c {
                '(' | '[' | '{' => depth += 1,
                ')' | ']' | '}' => depth -= 1,
                _ => {}
            }
        }
        outside_from = end;
    }
    depth > 0
}

/// The byte offset a parse error is reported at.
fn error_offset(location: &InputLocation) -> usize {
    match location {
        InputLocation::Pos(pos) => *pos,
        InputLocation::Span((start, _)) => *start,
    }
}

#[cfg(test)]
mod tests {
    use super::{read_input, Input};

    /// The expression input holding `text`.
    fn expression(text: &str) -> Option<Input> {
        Some(Input::Expression(text.to_string()))
    }

    /// Verifies that an expression, including one with a type annotation, is read with its text
    /// unchanged.
    #[test]
    fn an_expression_is_read_as_it_is_typed() {
        assert_eq!(read_input("1 + 2 * 3"), expression("1 + 2 * 3"));
        assert_eq!(read_input("x : I64"), expression("x : I64"));
    }

    /// Verifies that a `let` with nothing after it is cut off, and that the expression after it
    /// completes the input.
    #[test]
    fn a_let_without_a_body_waits_for_more() {
        assert_eq!(read_input("let x = 10;"), None);
        assert_eq!(read_input("let x = 10;\nlet y = 3;"), None);
        assert_eq!(
            read_input("let x = 10;\nx + 1"),
            expression("let x = 10;\nx + 1")
        );
    }

    /// Verifies that a bracket left open cuts the input off, even where the parser stops before
    /// the end, and that the brackets in a string literal
    /// are left out of the count.
    #[test]
    fn an_open_bracket_waits_for_more() {
        assert_eq!(read_input("(1 + 2"), None);
        assert_eq!(read_input("[1, 2"), None);
        assert_eq!(read_input("match x { 1 => 2"), None);
        assert_eq!(read_input("\"(\" + 1"), expression("\"(\" + 1"));
    }

    /// Verifies that an input the parser stops in the middle of is complete, so that its error is
    /// reported.
    #[test]
    fn a_syntax_error_in_the_middle_is_complete() {
        assert_eq!(read_input("1 + * 2"), expression("1 + * 2"));
        assert_eq!(read_input("1 )"), expression("1 )"));
    }

    /// Verifies that a definition is read with the name it defines, and that one with nothing or a
    /// cut-off expression after its `=` waits for more.
    #[test]
    fn a_definition_is_read_with_its_name() {
        assert_eq!(
            read_input("sq : I64 -> I64 = |n| n * n;"),
            Some(Input::Definition {
                name: "sq".to_string(),
                text: "sq : I64 -> I64 = |n| n * n".to_string()
            })
        );
        assert_eq!(read_input("sq : I64 -> I64 ="), None);
        assert_eq!(read_input("sq : I64 -> I64 = |n|"), None);
    }

    /// Verifies that the `=` of a definition tells it from an expression: a definition with a
    /// syntax error in its expression is still a definition, and `x : Bool == true` is an
    /// expression.
    #[test]
    fn a_definition_with_a_syntax_error_is_read_as_a_definition() {
        assert_eq!(
            read_input("sq : I64 -> I64 = |n| n * * n"),
            Some(Input::Definition {
                name: "sq".to_string(),
                text: "sq : I64 -> I64 = |n| n * * n".to_string()
            })
        );
        assert_eq!(
            read_input("x : Bool == true"),
            expression("x : Bool == true")
        );
    }

    /// Verifies that an import statement is read without its `;`, keeps a line comment that ends
    /// it, waits for more while a brace is open, and that a name beginning with `import` is an
    /// expression.
    #[test]
    fn an_import_is_read_without_its_semicolon() {
        assert_eq!(
            read_input("import Std::{Array};"),
            Some(Input::Import("import Std::{Array}".to_string()))
        );
        assert_eq!(read_input("import Std::{Array"), None);
        assert_eq!(
            read_input("import Std::{Array} // the arrays"),
            Some(Input::Import(
                "import Std::{Array} // the arrays".to_string()
            ))
        );
        assert_eq!(read_input("imports"), expression("imports"));
    }

    /// Verifies that a command is split into its name and its trimmed argument, which is empty
    /// where none is given.
    #[test]
    fn a_command_carries_its_argument() {
        assert_eq!(
            read_input(":type 1 + 2"),
            Some(Input::Command {
                name: "type".to_string(),
                argument: "1 + 2".to_string()
            })
        );
        assert_eq!(
            read_input(":quit"),
            Some(Input::Command {
                name: "quit".to_string(),
                argument: String::new()
            })
        );
    }
}
