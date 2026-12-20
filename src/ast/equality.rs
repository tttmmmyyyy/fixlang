use crate::ast::kind_scope::{KindEnv, KindScope};
use crate::ast::name::Name;
use crate::ast::program::EndNode;
use crate::ast::type_env::TypeEnv;
use crate::ast::types::{type_assocty, AssocType, TyVar, Type, TypeNode};
use crate::elaboration::name_resolution::NameResolutionContext;
use crate::elaboration::typecheck::Substitution;
use crate::error::Errors;
use crate::misc::Set;
use crate::parse::sourcefile::{SourcePos, Span};
use serde::{Deserialize, Serialize};
use std::sync::Arc;

// Equality predicate `AssociateType args = value`.
#[derive(Clone, Serialize, Deserialize)]
pub struct Equality {
    pub assoc_type: AssocType,
    pub args: Vec<Arc<TypeNode>>,
    pub value: Arc<TypeNode>,
    pub src: Option<Span>,
}

impl Equality {
    /// The innermost node of this equality whose source covers `pos`: a node in an argument or in
    /// the value, or the name of the associated type. `None` where `pos` is outside the equality.
    pub fn find_node_at(&self, pos: &SourcePos) -> Option<EndNode> {
        if self.src.is_none() {
            return None;
        }
        let src = self.src.as_ref().unwrap();
        if !src.includes_pos_lsp(pos) {
            return None;
        }
        let node = self.args.iter().find_map(|arg| arg.find_node_at(pos));
        if node.is_some() {
            return node;
        }
        let node = self.value.find_node_at(pos);
        if node.is_some() {
            return node;
        }
        // If cursor is on the associated type name itself, return AssocType.
        if let Some(src) = &self.assoc_type.src {
            if src.whole().includes_pos_lsp(pos) {
                return Some(EndNode::AssocType(self.assoc_type.clone()));
            }
        }
        None
    }

    /// Appends to `buf` the type variables standing in the arguments and in the right-hand side, each
    /// one that is not there yet.
    pub fn free_vars_to_vec(&self, buf: &mut Vec<Arc<TyVar>>) {
        for arg in &self.args {
            arg.free_vars_to_vec(buf);
        }
        self.value.free_vars_to_vec(buf);
    }

    /// Adds to `out` the type variables this equality "fixes" in the sense of `Fixv`: by the rule
    /// `Fixv ((η = τ) ⇒ ρ) = Fixv τ ∪ Fixv ρ`, those of the right-hand side alone.
    pub fn fixed_vars_to_set(&self, out: &mut Set<Name>) {
        self.value.fixed_vars_to_set(out);
    }

    /// Whether the first argument of the associated type is an opaque type variable, as in
    /// `Item ?it = I64`.
    pub fn on_opaque_tyvar(&self) -> bool {
        self.args[0].is_opaque_tyvar()
    }

    /// The type this equality gives `application`, an application of its associated type, where
    /// the left side of this equality matches `application`.
    ///
    /// # Examples
    /// `Rebuild ?c b = Array b` gives `Rebuild ?c I64` the type `Array I64`, and gives
    /// `Rebuild ?d I64` none.
    pub fn value_given_to(&self, application: &Arc<TypeNode>) -> Option<Arc<TypeNode>> {
        let parameters = Substitution::matching_no_kind_check(&self.lhs(), application, &[])?;
        Some(parameters.substitute_type(&self.value))
    }

    /// The type this equality on an opaque type variable gives `application`, an application of its
    /// associated type to its first argument.
    pub fn value_given_to_on_opaque_tyvar(&self, application: &Arc<TypeNode>) -> Arc<TypeNode> {
        assert!(
            self.on_opaque_tyvar(),
            "the equality `{}` is not on an opaque type variable",
            self.to_string()
        );
        // The extra arguments of an equality on an opaque type variable are its formal parameters:
        // distinct type variables, as `Scheme::validate_opaque_equalities` checks. So the left side
        // matches `application`.
        self.value_given_to(application)
            .expect("the extra arguments of an equality on an opaque type are its parameters")
    }

    /// Whether this equality gives a type to an application of `assoc_type` whose first argument is
    /// `first_arg`, whatever its other arguments are.
    pub fn is_on(&self, assoc_type: &AssocType, first_arg: &Arc<TypeNode>) -> bool {
        &self.assoc_type == assoc_type && &self.args[0] == first_arg
    }

    /// Whether the first argument of the associated type is the type variable `tyvar_name`.
    pub fn on_tyvar(&self, tyvar_name: &str) -> bool {
        if let Type::TyVar(tv) = &self.args[0].ty {
            tv.name == tyvar_name
        } else {
            false
        }
    }

    /// This equality with every global name in it written as an absolute path.
    pub fn global_to_absolute(&self) -> Equality {
        Equality {
            assoc_type: self.assoc_type.global_to_absolute(),
            args: self
                .args
                .iter()
                .map(|arg| arg.global_to_absolute())
                .collect(),
            value: self.value.global_to_absolute(),
            src: self.src.clone(),
        }
    }

    pub fn check_kinds(&self, kind_env: &KindEnv) -> Result<(), Errors> {
        let kind_info = kind_env.assoc_tys.get(&self.assoc_type).unwrap();
        if self.args.len() != kind_info.param_kinds.len() {
            return Err(Errors::from_msg_srcs(
                format!(
                    "Invalid number of arguments for associated type `{}`. Expect: {}, found: {}.",
                    self.assoc_type.name.to_string(),
                    kind_info.param_kinds.len(),
                    self.args.len()
                ),
                &[&self.src],
            ));
        }
        for (arg, expect_kind) in self.args.iter().zip(kind_info.param_kinds.iter()) {
            let found_kind = arg.kind(kind_env)?;
            if *expect_kind != found_kind {
                return Err(Errors::from_msg_srcs(
                    format!(
                        "Kind mismatch in `{}`. Expect: {}, found: {}.",
                        arg.to_string(),
                        expect_kind.to_string(),
                        found_kind.to_string()
                    ),
                    &[&self.src],
                ));
            }
        }
        let found_kind = self.value.kind(kind_env)?;
        if kind_info.value_kind != found_kind {
            return Err(Errors::from_msg_srcs(
                format!(
                    "Kind mismatch in `{}`. Expect: {}, found: {}.",
                    self.value.to_string(),
                    kind_info.value_kind.to_string(),
                    found_kind.to_string()
                ),
                &[&self.src],
            ));
        }
        Ok(())
    }

    pub fn set_kinds(&mut self, scope: &KindScope) {
        for arg in &mut self.args {
            *arg = arg.set_kinds(scope);
        }
        self.value = self.value.set_kinds(scope);
    }

    pub fn resolve_type_aliases(&mut self, type_env: &TypeEnv) -> Result<(), Errors> {
        for arg in &mut self.args {
            *arg = arg.resolve_type_aliases(type_env)?;
        }
        self.value = self.value.resolve_type_aliases(type_env)?;
        Ok(())
    }

    pub fn resolve_namespace(&mut self, ctx: &mut NameResolutionContext) -> Result<(), Errors> {
        self.assoc_type.resolve_namespace(ctx, &self.src)?;
        for arg in &mut self.args {
            *arg = arg.resolve_namespace(ctx)?;
        }
        self.value = self.value.resolve_namespace(ctx)?;
        Ok(())
    }

    /// The equality as a source writes it: `Item it = a`.
    pub fn to_string(&self) -> String {
        format!("{} = {}", self.lhs().to_string(), self.value.to_string())
    }

    /// The left-hand side, the associated type application this equality gives a type.
    pub fn lhs(&self) -> Arc<TypeNode> {
        type_assocty(self.assoc_type.clone(), self.args.clone())
    }

    pub fn generalize(&self) -> EqualityScheme {
        let mut tyvars = vec![];
        self.free_vars_to_vec(&mut tyvars);
        EqualityScheme {
            gen_vars: tyvars,
            equality: self.clone(),
        }
    }
}

#[derive(Clone)]
pub struct EqualityScheme {
    pub gen_vars: Vec<Arc<TyVar>>,
    pub equality: Equality,
}
