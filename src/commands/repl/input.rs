//! Telling what the user typed at the REPL's prompt apart, and whether it is complete.

use crate::ast::name::Name;
use crate::parse::lexer::{lex_tokens, LexTokenKind};
use crate::parse::parser::{FixParser, Rule};
use pest::error::InputLocation;
use pest::iterators::Pair;
use pest::Parser;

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

/// What the user typed at the prompt, which is `text` with the white space and the one `;` that
/// may end it taken off: `None` while it is cut off before its end, and the input it is once it
/// is complete. Text with nothing but white space in it is the empty expression, which the caller
/// skips.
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
        let (name, argument) = command.split_once(char::is_whitespace).unwrap_or((command, ""));
        return Some(Input::Command {
            name: name.to_string(),
            argument: argument.trim().to_string(),
        });
    }
    if starts_with_keyword(text, "import") {
        return (!import_is_cut_off(text)).then(|| Input::Import(text.to_string()));
    }
    match read_definition(text) {
        DefinitionRead::Complete(name) => {
            return Some(Input::Definition {
                name,
                text: text.to_string(),
            })
        }
        DefinitionRead::CutOff => return None,
        DefinitionRead::NotADefinition => {}
    }
    if expression_is_cut_off(text) {
        return None;
    }
    Some(Input::Expression(text.to_string()))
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

/// What reading `text` as a global value definition finds.
enum DefinitionRead {
    /// A definition that defines the name it carries.
    Complete(Name),
    /// The beginning of a definition, which is cut off before its end.
    CutOff,
    /// Anything else.
    NotADefinition,
}

/// Reads `text` as a global value definition `name : type = implementation`, the form a Fix source
/// writes at its top level. A text of the form `name : type` alone is an expression with a type
/// annotation, so a definition is told apart by its `=`.
fn read_definition(text: &str) -> DefinitionRead {
    let statement = format!("{}\n;", text);
    match FixParser::parse(Rule::global_name_type_sign, &statement) {
        Ok(mut pairs) => {
            let pair = pairs.next().unwrap();
            if pair.as_span().end() != statement.len() || !has_implementation(&pair) {
                return DefinitionRead::NotADefinition;
            }
            if has_empty_implementation(&pair) {
                return DefinitionRead::CutOff;
            }
            let name = pair.into_inner().next().unwrap().as_str().to_string();
            DefinitionRead::Complete(name)
        }
        Err(e) if error_offset(&e.location) >= text.len() && begins_with_typed_name(text) => {
            DefinitionRead::CutOff
        }
        Err(_) => DefinitionRead::NotADefinition,
    }
}

/// Whether the parsed `global_name_type_sign` gives the name an implementation after `=`. An `=`
/// with nothing after it reads as a hole there, which is the definition cut off before its end.
fn has_implementation(pair: &Pair<Rule>) -> bool {
    pair.clone()
        .into_inner()
        .any(|inner| inner.as_rule() == Rule::expr_or_hole)
}

/// Whether the parsed `global_name_type_sign` has an `=` with nothing after it.
fn has_empty_implementation(pair: &Pair<Rule>) -> bool {
    pair.clone()
        .into_inner()
        .any(|inner| inner.as_rule() == Rule::expr_or_hole && inner.as_str().trim().is_empty())
}

/// Whether the import statement `text` is cut off before its end: a `{` of its list of names is
/// left open.
fn import_is_cut_off(text: &str) -> bool {
    let masked = lex_tokens(text)
        .into_iter()
        .filter(|token| matches!(token.kind, LexTokenKind::Comment | LexTokenKind::String))
        .collect::<Vec<_>>();
    let mut depth: i64 = 0;
    for (offset, c) in text.char_indices() {
        if masked
            .iter()
            .any(|token| token.start <= offset && offset < token.end)
        {
            continue;
        }
        match c {
            '{' => depth += 1,
            '}' => depth -= 1,
            _ => {}
        }
    }
    depth > 0
}

/// Whether `text` begins with a name, a `:`, and has a `=` somewhere after them, which is how a
/// definition cut off before its end begins.
fn begins_with_typed_name(text: &str) -> bool {
    let Ok(mut pairs) = FixParser::parse(Rule::name, text) else {
        return false;
    };
    let rest = &text[pairs.next().unwrap().as_span().end()..];
    rest.trim_start()
        .strip_prefix(':')
        .is_some_and(|rest| rest.contains('='))
}

/// Whether the expression `text` is cut off before its end: parsing it as the body of a `main`
/// reaches the end of `text` before the expression is over.
fn expression_is_cut_off(text: &str) -> bool {
    let head = "module Main; main : IO () = (\n";
    let source = format!("{}{}\n);", head, text);
    match FixParser::parse(Rule::file, &source) {
        Ok(_) => false,
        Err(e) => error_offset(&e.location) >= head.len() + text.len(),
    }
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
    use super::*;

    fn expression(text: &str) -> Option<Input> {
        Some(Input::Expression(text.to_string()))
    }

    #[test]
    fn an_expression_is_read_as_it_is_typed() {
        assert_eq!(read_input("1 + 2 * 3"), expression("1 + 2 * 3"));
        assert_eq!(read_input("x : I64"), expression("x : I64"));
    }

    #[test]
    fn a_let_without_a_body_waits_for_more() {
        assert_eq!(read_input("let x = 10;"), None);
        assert_eq!(read_input("let x = 10;\nlet y = 3;"), None);
        assert_eq!(
            read_input("let x = 10;\nx + 1"),
            expression("let x = 10;\nx + 1")
        );
    }

    #[test]
    fn an_open_bracket_waits_for_more() {
        assert_eq!(read_input("(1 + 2"), None);
        assert_eq!(read_input("[1, 2"), None);
    }

    #[test]
    fn a_syntax_error_in_the_middle_is_complete() {
        assert_eq!(read_input("1 + * 2"), expression("1 + * 2"));
    }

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
    }

    #[test]
    fn an_import_is_read_without_its_semicolon() {
        assert_eq!(
            read_input("import Std::{Array};"),
            Some(Input::Import("import Std::{Array}".to_string()))
        );
        assert_eq!(read_input("import Std::{Array"), None);
        assert_eq!(read_input("imports"), expression("imports"));
    }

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
