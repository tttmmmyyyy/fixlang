//! Telling what the user typed at the REPL's prompt apart, and whether it is complete.

use crate::ast::name::Name;
use crate::parse::lexer::{lex_tokens_with_strings_across_lines, LexTokenKind};
use crate::parse::parser::{error_offset, FixParser, Rule};
use pest::Parser;
use std::iter;

/// What the user typed at the prompt, once it is complete.
#[derive(Debug, PartialEq, Eq)]
pub enum Input {
    /// A command for the REPL itself, such as `:type 1 + 2`: a `:` with a name right after it, and
    /// an argument. A text beginning with `::`, such as
    /// `::Std::I64::abs(-3)`, is an expression.
    Command {
        /// The name, such as `type`.
        name: String,
        /// The text after the name, trimmed, such as `1 + 2`.
        argument: String,
    },
    /// An import statement.
    Import(String),
    /// A global value definition of the form `name : type = implementation`.
    Definition {
        /// The name the definition defines.
        name: Name,
        /// The type, as typed, with each run of white space made a single space.
        ty: String,
        /// The whole input.
        text: String,
    },
    /// A type signature alone, such as `sq : I64 -> I64;`, or a global value definition without
    /// its type, such as `sq = |n| n * n;`. The REPL takes a definition only with its type, in one
    /// input.
    DefinitionPart,
    /// An expression.
    Expression(String),
}

/// Reads `text`, what the user typed at the prompt, as an input, with the white space that ends it
/// taken off. Answers `None` while the input is cut off before its end. Text of white space alone
/// is read as the empty expression.
///
/// An input is cut off when the parser reaches its end before the input is over: an expression
/// whose last `let` has no body after it, a bracket or a block comment left open, a definition or
/// an import statement without its `;`. An input the parser stops in the middle of is complete,
/// and its error is reported when it is compiled.
///
/// # Examples
///
/// ```text
/// "1 + 2"                    -> Some(Expression("1 + 2"))
/// "let x = 10;"              -> None
/// "sq : I64 -> I64 = |n| n * n;" -> Some(Definition { name: "sq", ty: "I64 -> I64", text: "sq : I64 -> I64 = |n| n * n;" })
/// ```
pub fn parse_input(text: &str) -> Option<Input> {
    let text = text.trim_end();
    if let Some(command) = text
        .trim_start()
        .strip_prefix(':')
        .filter(|command| command.starts_with(|c: char| c.is_ascii_alphabetic()))
    {
        let (name, argument) = command
            .split_once(char::is_whitespace)
            .unwrap_or((command, ""));
        return Some(Input::Command {
            name: name.to_string(),
            argument: argument.trim().to_string(),
        });
    }
    if FixParser::parse(Rule::repl_import_head, text).is_ok() {
        return (!is_cut_off(Rule::repl_import, text)).then(|| Input::Import(text.to_string()));
    }
    if let Some((name, ty)) = definition_head(text) {
        return (!is_cut_off(Rule::repl_first_definition, text)).then(|| Input::Definition {
            name,
            ty,
            text: text.to_string(),
        });
    }
    if FixParser::parse(Rule::repl_type_signature, text).is_ok() {
        return (!is_cut_off(Rule::repl_type_signature, text)).then_some(Input::DefinitionPart);
    }
    if FixParser::parse(Rule::repl_untyped_definition_head, text).is_ok() {
        return (!is_cut_off(Rule::repl_untyped_definition, text)).then_some(Input::DefinitionPart);
    }
    (!is_cut_off(Rule::repl_expression, text)).then(|| Input::Expression(text.to_string()))
}

/// Whether the prompt stops reading at `text`: it is white space alone, or a complete input.
pub fn is_complete_input(text: &str) -> bool {
    text.trim().is_empty() || parse_input(text).is_some()
}

/// The name `text` defines and its type, the white space in the type made single spaces, where
/// `text` begins as a global value definition `name : type = ...` does. A text of the form
/// `name : type` alone is an expression with a type annotation, so a definition is told apart by
/// its `=`.
fn definition_head(text: &str) -> Option<(Name, String)> {
    let mut pairs = FixParser::parse(Rule::repl_definition_head, text).ok()?;
    let mut head = pairs
        .next()
        .expect("a parsed definition head is one pair")
        .into_inner();
    let (Some(name), Some(ty)) = (head.next(), head.next()) else {
        panic!("a parsed definition head holds the name it defines and its type");
    };
    let ty = ty.as_str().split_whitespace().collect::<Vec<_>>().join(" ");
    Some((name.as_str().to_string(), ty))
}

/// Whether `text`, what the user typed, is cut off before its end as an input of the form `rule`:
/// it leaves a bracket or a block comment open, or the parser reaches its end before the input is
/// over. The parser reads an expression missing at the end of the text as a hole there, as it does
/// `let x = 10;` with nothing after it.
fn is_cut_off(rule: Rule, text: &str) -> bool {
    leaves_bracket_open(text)
        || leaves_block_comment_open(text)
        || match FixParser::parse(rule, text) {
            Ok(pairs) => pairs
                .flatten()
                .any(|pair| pair.as_rule() == Rule::hole && pair.as_span().start() == text.len()),
            Err(e) => error_offset(&e) == text.len(),
        }
}

/// Whether `text` opens more brackets than it closes, outside its comments and its literals. The
/// parser can stop at an open bracket well before the end of the text, as it does in
/// `match x { 1 => 2`, so the brackets are counted apart from it.
fn leaves_bracket_open(text: &str) -> bool {
    let masked = lex_tokens_with_strings_across_lines(text)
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

/// Whether `text` ends inside a block comment, one whose `/*` has no `*/` after it.
fn leaves_block_comment_open(text: &str) -> bool {
    lex_tokens_with_strings_across_lines(text)
        .last()
        .is_some_and(|token| {
            let token_text = &text[token.start..token.end];
            token.kind == LexTokenKind::Comment
            && token_text.starts_with("/*")
            // `/*/` opens a comment and leaves it open, though it ends with `*/`.
            && !(token_text.len() >= 4 && token_text.ends_with("*/"))
        })
}

#[cfg(test)]
mod tests {
    use super::{parse_input, Input};

    /// The expression input holding `text`.
    fn expression(text: &str) -> Option<Input> {
        Some(Input::Expression(text.to_string()))
    }

    /// Verifies that an expression, including one with a type annotation, is read with its text
    /// unchanged.
    #[test]
    fn an_expression_is_read_as_it_is_typed() {
        assert_eq!(parse_input("1 + 2 * 3"), expression("1 + 2 * 3"));
        assert_eq!(parse_input("x : I64"), expression("x : I64"));
    }

    /// Verifies that a `let` with nothing after it is cut off, and that the expression after it
    /// completes the input.
    #[test]
    fn a_let_without_a_body_waits_for_more() {
        assert_eq!(parse_input("let x = 10;"), None);
        assert_eq!(parse_input("let x = 10;\nlet y = 3;"), None);
        assert_eq!(
            parse_input("let x = 10;\nx + 1"),
            expression("let x = 10;\nx + 1")
        );
    }

    /// Verifies that an expression is complete at a `;` after it, so that the `;` is reported, and
    /// that a `;;` waits for the action after it.
    #[test]
    fn a_semicolon_after_an_expression_is_complete() {
        assert_eq!(parse_input("1 + 2;"), expression("1 + 2;"));
        assert_eq!(
            parse_input("1 + 2; // three"),
            expression("1 + 2; // three")
        );
        assert_eq!(parse_input("let x = 1; x;"), expression("let x = 1; x;"));
        assert_eq!(parse_input("println(\"a\");;"), None);
    }

    /// Verifies that a bracket left open cuts the input off, even where the parser stops before
    /// the end, and that the brackets in a string literal are left out of the count.
    #[test]
    fn an_open_bracket_waits_for_more() {
        assert_eq!(parse_input("(1 + 2"), None);
        assert_eq!(parse_input("[1, 2"), None);
        assert_eq!(parse_input("match x { 1 => 2"), None);
        assert_eq!(parse_input("\"(\" + 1"), expression("\"(\" + 1"));
    }

    /// Verifies that an input the parser stops in the middle of is complete, so that its error is
    /// reported.
    #[test]
    fn a_syntax_error_in_the_middle_is_complete() {
        assert_eq!(parse_input("1 + * 2"), expression("1 + * 2"));
        assert_eq!(parse_input("1 )"), expression("1 )"));
    }

    /// Verifies that a definition, after comments or not, is read with the name it defines and its
    /// type, and that one whose `;` is missing, after a whole expression or not, waits for more.
    #[test]
    fn a_definition_is_read_with_its_name() {
        assert_eq!(
            parse_input("sq : I64 -> I64 = |n| n * n;"),
            Some(Input::Definition {
                name: "sq".to_string(),
                ty: "I64 -> I64".to_string(),
                text: "sq : I64 -> I64 = |n| n * n;".to_string()
            })
        );
        assert_eq!(
            parse_input("x : I64 = 1; // a memo"),
            Some(Input::Definition {
                name: "x".to_string(),
                ty: "I64".to_string(),
                text: "x : I64 = 1; // a memo".to_string()
            })
        );
        assert_eq!(
            parse_input("x : I64 = 1; y"),
            Some(Input::Definition {
                name: "x".to_string(),
                ty: "I64".to_string(),
                text: "x : I64 = 1; y".to_string()
            })
        );
        assert_eq!(
            parse_input("f : I64\n    -> I64 = |n| n;"),
            Some(Input::Definition {
                name: "f".to_string(),
                ty: "I64 -> I64".to_string(),
                text: "f : I64\n    -> I64 = |n| n;".to_string()
            })
        );
        assert_eq!(
            parse_input("// a memo\nx : I64 = 1;"),
            Some(Input::Definition {
                name: "x".to_string(),
                ty: "I64".to_string(),
                text: "// a memo\nx : I64 = 1;".to_string()
            })
        );
        assert_eq!(parse_input("x : I64 = 1"), None);
        assert_eq!(parse_input("x : I64 = 1 // a memo"), None);
        assert_eq!(parse_input("x : I64 = let y = 1;"), None);
        assert_eq!(parse_input("sq : I64 -> I64 ="), None);
        assert_eq!(parse_input("sq : I64 -> I64 = |n|"), None);
    }

    /// Verifies that the `=` of a definition tells it from an expression: a definition with a
    /// syntax error in its expression is still a definition, and `x : Bool == true` is an
    /// expression.
    #[test]
    fn a_definition_with_a_syntax_error_is_read_as_a_definition() {
        assert_eq!(
            parse_input("sq : I64 -> I64 = |n| n * * n"),
            Some(Input::Definition {
                name: "sq".to_string(),
                ty: "I64 -> I64".to_string(),
                text: "sq : I64 -> I64 = |n| n * * n".to_string()
            })
        );
        assert_eq!(
            parse_input("x : Bool == true"),
            expression("x : Bool == true")
        );
    }

    /// Verifies that a type signature alone and a definition without its type are read as parts of
    /// a definition, the latter waiting for its `;`, and that `x == 1`, `x => 1`, `x : I64` and an
    /// expression with a type annotation followed by `;;` are expressions.
    #[test]
    fn a_part_of_a_definition_is_read_as_one() {
        for text in [
            "sq : I64 -> I64;",
            "sq : I64 -> I64; // a memo",
            "sq = |n| n * n;",
            "sq =\n    |n| n * n;",
            "_Sq = 1;",
        ] {
            assert_eq!(parse_input(text), Some(Input::DefinitionPart), "{}", text);
        }
        assert_eq!(parse_input("sq = |n| n * n"), None);
        assert_eq!(parse_input("sq = |n|"), None);
        assert_eq!(parse_input("x == 1"), expression("x == 1"));
        assert_eq!(parse_input("x => 1"), expression("x => 1"));
        assert_eq!(parse_input("x : I64"), expression("x : I64"));
        assert_eq!(
            parse_input("act : IO ();; println(\"b\")"),
            expression("act : IO ();; println(\"b\")")
        );
        assert_eq!(parse_input("act : IO ();;"), None);
    }

    /// Verifies that a type signature alone and a definition without its type after comments are
    /// read as parts of a definition.
    #[test]
    fn a_part_of_a_definition_after_comments_is_read_as_one() {
        for text in [
            "// the square\nsq : I64 -> I64;",
            "/* the square */ sq = |n| n * n;",
        ] {
            assert_eq!(parse_input(text), Some(Input::DefinitionPart), "{}", text);
        }
        assert_eq!(parse_input("// the square\nsq = |n| n * n"), None);
    }

    /// Verifies that a type signature alone waits for more while a block comment or a bracket after
    /// its `;` is left open.
    #[test]
    fn a_type_signature_with_an_open_comment_after_it_waits_for_more() {
        assert_eq!(parse_input("sq : I64 -> I64; /* a memo"), None);
        assert_eq!(parse_input("sq : I64 -> I64; ("), None);
    }

    /// Verifies that an import statement is read up to its `;` with the comment after it, waits for
    /// more without its `;`, and that a name beginning with `import` is an expression.
    #[test]
    fn an_import_is_read_up_to_its_semicolon() {
        for text in ["import Std::{Array};", "import Std::{Array}; // the arrays"] {
            assert_eq!(parse_input(text), Some(Input::Import(text.to_string())));
        }
        assert_eq!(parse_input("import Std::{Array"), None);
        assert_eq!(parse_input("import Std::{Array}"), None);
        assert_eq!(parse_input("import Std::{Array} // the arrays"), None);
        assert_eq!(parse_input("imports"), expression("imports"));
    }

    /// Verifies that an import statement after comments is read as an import.
    #[test]
    fn an_import_after_comments_is_read_as_an_import() {
        for text in [
            "// the arrays\nimport Std::{Array};",
            "/* the arrays */ import Std::{Array};",
        ] {
            assert_eq!(parse_input(text), Some(Input::Import(text.to_string())));
        }
        assert_eq!(parse_input("// the arrays\nimport Std::{Array}"), None);
    }

    /// Verifies that `import` without a module name after it is read as the name of a value, and
    /// that comments may come between `import` and the module name.
    #[test]
    fn import_without_a_module_name_after_it_is_a_name() {
        assert_eq!(parse_input("import + 1"), expression("import + 1"));
        assert_eq!(
            parse_input("import : I64 = 3;"),
            Some(Input::Definition {
                name: "import".to_string(),
                ty: "I64".to_string(),
                text: "import : I64 = 3;".to_string(),
            })
        );
        assert_eq!(parse_input("import"), expression("import"));
        assert_eq!(
            parse_input("import // the arrays\n Std::{Array};"),
            Some(Input::Import(
                "import // the arrays\n Std::{Array};".to_string()
            ))
        );
    }

    /// Verifies that a block comment left open waits for more, and that the input is read once the
    /// comment is closed.
    #[test]
    fn an_open_block_comment_waits_for_more() {
        assert_eq!(parse_input("/* a memo"), None);
        assert_eq!(parse_input("/*/"), None);
        assert_eq!(parse_input("1 + 2 /* a memo"), None);
        assert_eq!(
            parse_input("/* a\n memo */ 1 + 2"),
            expression("/* a\n memo */ 1 + 2")
        );
        assert_eq!(parse_input("\"/*\""), expression("\"/*\""));
        assert_eq!(parse_input("1 // a /* memo"), expression("1 // a /* memo"));
    }

    /// Verifies that a string literal running across lines is read to its closing quote, so that
    /// the brackets and the `/*` in it are left out of the count, and those after it are counted.
    #[test]
    fn a_string_literal_across_lines_is_read_to_its_closing_quote() {
        assert_eq!(parse_input("\"a\n(b\""), expression("\"a\n(b\""));
        assert_eq!(parse_input("\"a\n/* b\""), expression("\"a\n/* b\""));
        assert_eq!(parse_input("sq = f(\"a\n)\", 1;"), None);
        assert_eq!(parse_input("\"a\nb\" + match x { 1 => 2"), None);
    }

    /// Verifies that a command is split into its name and its trimmed argument, which is empty
    /// where none is given, and that a text beginning with `::` is an expression.
    #[test]
    fn a_command_carries_its_argument() {
        assert_eq!(
            parse_input(":type 1 + 2"),
            Some(Input::Command {
                name: "type".to_string(),
                argument: "1 + 2".to_string()
            })
        );
        assert_eq!(
            parse_input("::Std::I64::abs(-3)"),
            expression("::Std::I64::abs(-3)")
        );
        assert_eq!(
            parse_input(":quit"),
            Some(Input::Command {
                name: "quit".to_string(),
                argument: String::new()
            })
        );
    }
}
