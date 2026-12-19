use crate::ast::kind_scope::{KindEnv, KindScope};
use crate::ast::name::NameSrc;
use crate::ast::program::EndNode;
use crate::ast::traits::{TraitAliasEnv, TraitId};
use crate::ast::type_env::TypeEnv;
use crate::ast::types::{TyVar, Type, TypeNode};
use crate::elaboration::name_resolution::NameResolutionContext;
use crate::elaboration::typecheck::InstantiationSite;
use crate::error::Errors;
use crate::parse::sourcefile::{SourcePos, Span};
use serde::{Deserialize, Serialize};
use std::hash::{Hash, Hasher};
use std::sync::Arc;

/// A trait constraint on a type, such as `String : Show` or `a : Eq`.
#[derive(Clone, Serialize, Deserialize)]
pub struct Predicate {
    /// The trait the type has to implement.
    pub trait_id: TraitId,
    /// The type the constraint is on.
    pub ty: Arc<TypeNode>,
    /// The span of the whole constraint in the source, such as `I64 : Describable`.
    pub src: Option<Span>,
    /// Where the trait name is written, such as `Describable` in `I64 : Describable`.
    pub trait_src: Option<NameSrc>,
    /// For a constraint that type checking has to deduce, the use of the global value whose type
    /// requires it. A constraint deduced on the way to another one is required by the same use.
    #[serde(skip)]
    pub required_by: Option<Arc<InstantiationSite>>,
}

impl PartialEq for Predicate {
    /// Compares `trait_id` and `ty`. The spans and `required_by` take no part, so two copies of one
    /// constraint, written or required at different places, compare equal.
    fn eq(&self, other: &Self) -> bool {
        self.eq_key() == other.eq_key()
    }
}

impl Eq for Predicate {}

impl Hash for Predicate {
    /// Hashes the trait and the type, agreeing with the equality of `PartialEq`.
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.eq_key().hash(state);
    }
}

impl Predicate {
    /// The fields that equality and hashing read. `PartialEq` compares this and `Hash` hashes it,
    /// so they read the same fields.
    ///
    /// The pattern names every field, so that a field added to `Predicate` stops the build here.
    /// Before naming the new field in the pattern, read where values of `Predicate` are compared
    /// and hashed — the `==` comparisons, and the sets and maps keyed by `Predicate` — and judge
    /// from those uses whether two values differing only in the new field have to count as
    /// different. A field that records where a value was written, or that keeps a result to save
    /// computing it again, stays out; a field that tells two different values apart is returned
    /// here.
    fn eq_key(&self) -> (&TraitId, &Arc<TypeNode>) {
        let Predicate {
            trait_id,
            ty,
            src: _,
            trait_src: _,
            required_by: _,
        } = self;
        (trait_id, ty)
    }

    /// Appends to `buf` the type variables standing in the constrained type, in order of
    /// appearance.
    pub fn free_vars_to_vec(&self, buf: &mut Vec<Arc<TyVar>>) {
        self.ty.free_vars_to_vec(buf);
    }

    /// Whether the constrained type is an opaque type variable, one whose name starts with `?`.
    pub fn on_opaque_tyvar(&self) -> bool {
        self.ty.is_opaque_tyvar()
    }

    /// Whether the constrained type is the type variable `tyvar_name`.
    pub fn on_tyvar(&self, tyvar_name: &str) -> bool {
        if let Type::TyVar(tv) = &self.ty.ty {
            tv.name == tyvar_name
        } else {
            false
        }
    }

    /// This constraint with every global name in the trait and in the type made absolute.
    pub fn global_to_absolute(&self) -> Predicate {
        Predicate {
            trait_id: self.trait_id.global_to_absolute(),
            ty: self.ty.global_to_absolute(),
            src: self.src.clone(),
            trait_src: self.trait_src.clone(),
            required_by: self.required_by.clone(),
        }
    }

    /// This constraint with its type replaced by what `f` gives for it.
    pub fn map_ty(&self, f: impl FnOnce(&Arc<TypeNode>) -> Arc<TypeNode>) -> Predicate {
        let mut pred = self.clone();
        pred.ty = f(&self.ty);
        pred
    }

    /// Records `source` as where the whole constraint is written.
    pub fn set_source(&mut self, source: Span) {
        self.src = Some(source);
    }

    /// The constraint that `ty` implements `trait_id`, written nowhere and required by no use.
    pub fn make(trait_id: TraitId, ty: Arc<TypeNode>) -> Self {
        Predicate {
            trait_id,
            ty,
            src: None,
            trait_src: None,
            required_by: None,
        }
    }

    /// Gives the trait and every name in the type their full names, read in the context `ctx`
    /// carries.
    pub fn resolve_namespace(&mut self, ctx: &mut NameResolutionContext) -> Result<(), Errors> {
        self.trait_id.resolve_namespace(ctx, &self.src)?;
        self.ty = self.ty.resolve_namespace(ctx)?;
        Ok(())
    }

    /// Replaces each type alias in the type by the type it stands for.
    pub fn resolve_type_aliases(&mut self, type_env: &TypeEnv) -> Result<(), Errors> {
        self.ty = self.ty.resolve_type_aliases(type_env)?;
        Ok(())
    }

    /// This constraint written in source syntax, as `ty : Trait`, under the names its own type
    /// variables carry.
    pub fn to_string(&self) -> String {
        format!("{} : {}", self.ty.to_string(), self.trait_id.to_string())
    }

    /// Gives each type variable in the type the kind `scope` assigns it.
    pub fn set_kinds(&mut self, scope: &KindScope) {
        self.ty = self.ty.set_kinds(scope);
    }

    /// Reports a constraint whose type has another kind than the trait asks for.
    pub fn check_kinds(&self, kind_env: &KindEnv) -> Result<(), Errors> {
        let expected = &kind_env.traits_and_aliases[&self.trait_id];
        let found = self.ty.kind(kind_env)?;
        if *expected != found {
            return Err(Errors::from_msg_srcs(
                format!(
                    "Kind mismatch in `{}`. Expect: {}, found: {}.",
                    self.to_string(),
                    expected.to_string(),
                    found.to_string()
                ),
                &[&self.src],
            ));
        }
        Ok(())
    }

    /// The constraints this one stands for: itself when its trait is a trait, and, when its trait is
    /// a trait alias, one constraint for each trait the alias reaches through the aliases it names.
    pub fn resolve_trait_aliases(&self, aliases: &TraitAliasEnv) -> Result<Vec<Predicate>, Errors> {
        if !aliases.is_alias(&self.trait_id) {
            return Ok(vec![self.clone()]);
        }
        let trait_ids = aliases.resolve_alias(&self.trait_id)?;
        let mut res = vec![];
        for trait_id in trait_ids {
            let mut p = self.clone();
            p.trait_id = trait_id;
            res.push(p);
        }
        Ok(res)
    }

    /// The smallest node of this constraint covering `pos`: a node of the type, or else the trait.
    pub fn find_node_at(&self, pos: &SourcePos) -> Option<EndNode> {
        if self.src.is_none() {
            return None;
        }
        let src = self.src.as_ref().unwrap();
        if !src.includes_pos_lsp(pos) {
            return None;
        }
        let node = self.ty.find_node_at(pos);
        if node.is_some() {
            return node;
        }
        Some(EndNode::Trait(self.trait_id.clone()))
    }
}

#[cfg(test)]
mod tests {
    use super::Predicate;
    use crate::ast::name::{FullName, NameSrc};
    use crate::ast::traits::TraitId;
    use crate::fixstd::builtin::{make_bool_ty, make_i64_ty};
    use crate::misc::Set;
    use crate::parse::sourcefile::{SourceFile, Span};
    use std::path::PathBuf;

    /// Two copies of one constraint written at different places are one constraint, and a set of
    /// constraints holds them as one.
    #[test]
    fn test_a_constraint_written_at_two_places_is_one_constraint() {
        let source = SourceFile::from_file_path_and_content(
            PathBuf::from("written_here.fix"),
            "f : [I64 : Eq, I64 : Eq] I64;\n".to_string(),
        );
        let span = |start: usize, end: usize| {
            Some(Span {
                input: source.clone(),
                start,
                end,
            })
        };
        let eq = TraitId::from_fullname(FullName::from_strs(&["Std"], "Eq"));
        let mut first = Predicate::make(eq.clone(), make_i64_ty());
        first.src = span(5, 13);
        first.trait_src = span(11, 13).map(NameSrc::bare);
        let mut second = Predicate::make(eq.clone(), make_i64_ty());
        second.src = span(15, 23);
        second.trait_src = span(21, 23).map(NameSrc::bare);
        let other_trait = Predicate::make(
            TraitId::from_fullname(FullName::from_strs(&["Std"], "ToString")),
            make_i64_ty(),
        );
        let other_type = Predicate::make(eq, make_bool_ty());

        assert!(
            first == second,
            "`I64 : Eq` written twice is one constraint"
        );
        assert!(
            first != other_trait,
            "`I64 : Eq` and `I64 : ToString` are two"
        );
        assert!(first != other_type, "`I64 : Eq` and `Bool : Eq` are two");
        let set: Set<Predicate> = [first, second, other_trait, other_type]
            .into_iter()
            .collect();
        assert_eq!(set.len(), 3);
    }
}
