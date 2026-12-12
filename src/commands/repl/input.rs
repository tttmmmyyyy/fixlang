//! Telling what the user typed at the REPL's prompt apart.

use crate::ast::name::Name;
use crate::parse::parser::{FixParser, Rule};
use pest::Parser;

/// What the user typed at the prompt.
#[derive(Debug, PartialEq, Eq)]
pub enum Input {
    /// White space and comments alone, which do nothing.
    Blank,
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
    /// A global value definition, of the form `name : type = implementation` or of the form
    /// `name = implementation`.
    Definition {
        /// The name the definition defines.
        name: Name,
        /// The type, as typed, with each run of white space made a single space, where the
        /// definition is written with its type.
        ty: Option<String>,
        /// The whole input.
        text: String,
    },
    /// A type signature alone, such as `sq : I64 -> I64;`. The REPL takes a definition with its
    /// signature in one input.
    TypeSignature,
    /// An expression.
    Expression(String),
}

/// Reads `text`, what the user typed at the prompt, as an input, with the white space that ends it
/// taken off. The kind of an input is told from its beginning, so an input with a syntax error
/// after its beginning keeps its kind, and the error is reported when it is compiled.
///
/// # Examples
///
/// ```text
/// "1 + 2"                        -> Expression("1 + 2")
/// "sq : I64 -> I64 = |n| n * n;" -> Definition { name: "sq", ty: Some("I64 -> I64"), text: "sq : I64 -> I64 = |n| n * n;" }
/// "sq = |n| n * n"               -> Definition { name: "sq", ty: None, text: "sq = |n| n * n" }
/// ```
pub fn parse_input(text: &str) -> Input {
    let text = text.trim_end();
    if FixParser::parse(Rule::repl_blank, text).is_ok() {
        return Input::Blank;
    }
    if let Some(command) = text
        .trim_start()
        .strip_prefix(':')
        .filter(|command| command.starts_with(|c: char| c.is_ascii_alphabetic()))
    {
        let (name, argument) = command
            .split_once(char::is_whitespace)
            .unwrap_or((command, ""));
        return Input::Command {
            name: name.to_string(),
            argument: argument.trim().to_string(),
        };
    }
    if FixParser::parse(Rule::repl_import_head, text).is_ok() {
        return Input::Import(text.to_string());
    }
    if let Some((name, ty)) = definition_head(text) {
        return Input::Definition {
            name,
            ty: Some(ty),
            text: text.to_string(),
        };
    }
    if let Some(name) = untyped_definition_head(text) {
        return Input::Definition {
            name,
            ty: None,
            text: text.to_string(),
        };
    }
    if FixParser::parse(Rule::repl_type_signature, text).is_ok() {
        return Input::TypeSignature;
    }
    Input::Expression(text.to_string())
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

/// The name `text` defines, where `text` begins with `name =`, as a global value definition written
/// without its type does.
fn untyped_definition_head(text: &str) -> Option<Name> {
    let mut pairs = FixParser::parse(Rule::repl_untyped_definition_head, text).ok()?;
    let name = pairs
        .next()
        .expect("a parsed definition head is one pair")
        .into_inner()
        .next()
        .expect("a parsed definition head holds the name it defines");
    Some(name.as_str().to_string())
}

#[cfg(test)]
mod tests {
    use super::{parse_input, Input};

    /// The expression input holding `text`.
    fn expression(text: &str) -> Input {
        Input::Expression(text.to_string())
    }

    /// The definition input of `name` at the type `ty`, holding `text`.
    fn definition(name: &str, ty: &str, text: &str) -> Input {
        Input::Definition {
            name: name.to_string(),
            ty: Some(ty.to_string()),
            text: text.to_string(),
        }
    }

    /// The definition input of `name` written without its type, holding `text`.
    fn untyped_definition(name: &str, text: &str) -> Input {
        Input::Definition {
            name: name.to_string(),
            ty: None,
            text: text.to_string(),
        }
    }

    /// Verifies that white space and comments alone are blank, and that an open block comment is
    /// an expression.
    #[test]
    fn white_space_and_comments_alone_are_blank() {
        for text in ["", "  ", "// a memo", "/* a memo */", "/* a */ // memo\n  "] {
            assert_eq!(parse_input(text), Input::Blank, "{:?}", text);
        }
        assert_eq!(parse_input("/* a memo"), expression("/* a memo"));
    }

    /// Verifies that an expression, including one with a type annotation, one over several lines
    /// and one the parser rejects, is read with its text unchanged, the white space that ends it
    /// taken off.
    #[test]
    fn an_expression_is_read_as_it_is_typed() {
        assert_eq!(parse_input("1 + 2 * 3"), expression("1 + 2 * 3"));
        assert_eq!(parse_input("x : I64"), expression("x : I64"));
        assert_eq!(
            parse_input("let x = 10;\nx + 1\n"),
            expression("let x = 10;\nx + 1")
        );
        assert_eq!(parse_input("(1 + 2"), expression("(1 + 2"));
        assert_eq!(parse_input("let x = 10;"), expression("let x = 10;"));
        assert_eq!(parse_input("1 + 2;"), expression("1 + 2;"));
    }

    /// Verifies that a definition is read with the name it defines and its type, after comments,
    /// over several lines, and with a syntax error after its `=`, and that `x : Bool == true` and
    /// `x : I64 => 1` are expressions.
    #[test]
    fn a_definition_is_read_with_its_name() {
        for (text, name, ty) in [
            ("sq : I64 -> I64 = |n| n * n;", "sq", "I64 -> I64"),
            ("x : I64 = 1; // a memo", "x", "I64"),
            ("x : I64 = 1; y", "x", "I64"),
            ("f : I64\n    -> I64 = |n| n;", "f", "I64 -> I64"),
            ("// a memo\nx : I64 = 1;", "x", "I64"),
            ("sq : I64 -> I64 = |n| n * * n", "sq", "I64 -> I64"),
            ("x : I64 = 1", "x", "I64"),
            ("f : [a : Eq] a -> a = |x| x;", "f", "[a : Eq] a -> a"),
        ] {
            assert_eq!(parse_input(text), definition(name, ty, text), "{:?}", text);
        }
        assert_eq!(
            parse_input("x : Bool == true"),
            expression("x : Bool == true")
        );
        assert_eq!(parse_input("x : I64 => 1"), expression("x : I64 => 1"));
    }

    /// Verifies that a definition without its type, after comments or not, is read with the name it
    /// defines.
    #[test]
    fn a_definition_without_its_type_is_read_with_its_name() {
        for (text, name) in [
            ("sq = |n| n * n;", "sq"),
            ("sq = |n| n * n", "sq"),
            ("_Sq = 1;", "_Sq"),
            ("/* the square */ sq = |n| n * n;", "sq"),
            ("// the square\nsq = |n| n * n;", "sq"),
        ] {
            assert_eq!(
                parse_input(text),
                untyped_definition(name, text),
                "{:?}",
                text
            );
        }
    }

    /// Verifies that a type signature alone, after comments or not, is read as one, and that
    /// `x == 1`, `x => 1` and an expression with a type annotation followed by `;;` are
    /// expressions.
    #[test]
    fn a_type_signature_alone_is_read_as_one() {
        for text in [
            "sq : I64 -> I64;",
            "sq : I64 -> I64; // a memo",
            "// the square\nsq : I64 -> I64;",
        ] {
            assert_eq!(parse_input(text), Input::TypeSignature, "{:?}", text);
        }
        assert_eq!(parse_input("x == 1"), expression("x == 1"));
        assert_eq!(parse_input("x => 1"), expression("x => 1"));
        assert_eq!(
            parse_input("act : IO ();; println(\"b\")"),
            expression("act : IO ();; println(\"b\")")
        );
    }

    /// Verifies that an import statement is read with the comments before and after it, and
    /// without its `;`, and that a name beginning with `import` is an expression.
    #[test]
    fn an_import_is_read_as_an_import() {
        for text in [
            "import Std::{Array};",
            "import Std::{Array}; // the arrays",
            "import Std::{Array}",
            "// the arrays\nimport Std::{Array};",
            "/* the arrays */ import Std::{Array};",
            "import // the arrays\n Std::{Array};",
        ] {
            assert_eq!(
                parse_input(text),
                Input::Import(text.to_string()),
                "{:?}",
                text
            );
        }
        assert_eq!(parse_input("imports"), expression("imports"));
    }

    /// Verifies that `import` without a module name after it is read as the name of a value.
    #[test]
    fn import_without_a_module_name_after_it_is_a_name() {
        assert_eq!(parse_input("import + 1"), expression("import + 1"));
        assert_eq!(
            parse_input("import : I64 = 3;"),
            definition("import", "I64", "import : I64 = 3;")
        );
        assert_eq!(parse_input("import"), expression("import"));
    }

    /// Verifies that a command is split into its name and its trimmed argument, which is empty
    /// where none is given, and that a text beginning with `::` is an expression.
    #[test]
    fn a_command_carries_its_argument() {
        assert_eq!(
            parse_input(":type 1 + 2"),
            Input::Command {
                name: "type".to_string(),
                argument: "1 + 2".to_string()
            }
        );
        assert_eq!(
            parse_input("::Std::I64::abs(-3)"),
            expression("::Std::I64::abs(-3)")
        );
        assert_eq!(
            parse_input(":quit"),
            Input::Command {
                name: "quit".to_string(),
                argument: String::new()
            }
        );
    }
}
