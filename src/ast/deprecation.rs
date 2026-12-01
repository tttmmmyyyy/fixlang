//! The AST of the `DEPRECATED[name_path, "msg"];` pragma.

use crate::ast::pragma_target::PragmaTarget;
use crate::parse::sourcefile::Span;

/// A `DEPRECATED[...]` statement as parsed.
#[derive(Clone)]
pub struct DeprecationStatement {
    /// The global value or the trait member the pragma deprecates.
    pub target: PragmaTarget,
    /// The user-provided deprecation message.
    pub message: String,
    /// The span of the whole `DEPRECATED[...]` pragma.
    pub src: Option<Span>,
}

/// Per-symbol deprecation metadata, attached to the resolved `GlobalValue` or
/// `TraitMember` after elaboration.
#[derive(Clone)]
pub struct DeprecationInfo {
    /// The user-provided deprecation message.
    pub message: String,
}

impl DeprecationInfo {
    /// Renders the deprecation notice as a single inline Markdown
    /// paragraph (`**Deprecated**: <message>`).
    pub fn to_markdown(&self) -> String {
        format!("**Deprecated**: {}", self.message)
    }
}
