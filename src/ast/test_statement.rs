//! The AST of the `TEST[...]` pragma.

use crate::ast::pragma_target::PragmaTarget;
use crate::parse::sourcefile::Span;

/// A `TEST[...]` pragma, which declares a global value of type `IO ()` as a test `fix test` runs.
#[derive(Clone)]
pub struct TestStatement {
    /// The global value the test runs.
    pub target: PragmaTarget,
    /// Whether the pragma is marked `ignore`, which has `fix test` report the test as ignored. The
    /// value is type-checked as every global value is, and `fix test` neither generates its code
    /// nor runs it.
    pub ignore: bool,
    /// The span of the whole pragma.
    pub src: Option<Span>,
}
