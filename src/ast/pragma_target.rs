//! The target of a pragma: the global value or the trait member the pragma names.

use crate::ast::name::{FullName, NameSpace};
use crate::error::Errors;
use crate::parse::sourcefile::Span;

/// What a `FFI_EXPORT[...]`, `DEPRECATED[...]` or `TEST[...]` pragma names, by a path relative to
/// where the pragma is written: the top level of a module, a `namespace { .. }` block, or a
/// `trait { .. }` body.
#[derive(Clone)]
pub struct PragmaTarget {
    /// The name of the target: the path the pragma writes, joined under `origin_namespace`. A path
    /// written absolute keeps `namespace.is_absolute`, which `check_path_is_relative` rejects.
    pub name: FullName,
    /// The span of the last name of the path (`bar` in `TEST[Foo::bar];`), for the references and
    /// the renaming of the language server. `None` for a pragma
    /// the compiler registers itself.
    pub name_src: Option<Span>,
    /// The namespace the path is relative to. The body of a trait adds the name of the trait to the
    /// namespace the trait is declared in.
    pub origin_namespace: NameSpace,
}

impl PragmaTarget {
    /// Reports a target written by an absolute path.
    ///
    /// # Arguments
    /// * `pragma` - The name of the pragma, such as `TEST`.
    /// * `base` - What the error says the path should be relative to.
    /// * `pragma_src` - The span of the whole pragma, where the error is placed.
    pub fn check_path_is_relative(
        &self,
        pragma: &str,
        base: &str,
        pragma_src: &Option<Span>,
    ) -> Result<(), Errors> {
        if self.name.namespace.is_absolute {
            return Err(Errors::from_msg_srcs(
                format!(
                    "`{}` cannot take an absolute path. Use a path relative to {}.",
                    pragma, base
                ),
                &[pragma_src],
            ));
        }
        Ok(())
    }
}
