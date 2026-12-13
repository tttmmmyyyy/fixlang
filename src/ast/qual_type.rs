use crate::ast::equality::Equality;
use crate::ast::name::{FullName, Name};
use crate::ast::predicate::Predicate;
use crate::ast::program::EndNode;
use crate::ast::traits::KindSignature;
use crate::ast::type_env::TypeEnv;
use crate::ast::types::{
    add_kind_signed_vars, apply_kind_signs, normalizing_substitution, vars_to_generalize, TyVar,
    TypeNode,
};
use crate::elaboration::name_resolution::NameResolutionContext;
use crate::elaboration::typecheck::Substitution;
use crate::error::Errors;
use crate::misc::Set;
use crate::parse::sourcefile::{SourcePos, Span};
use std::sync::Arc;

/// A type together with the constraints written in front of it, as a type signature holds them:
/// `[a : Show] a -> String`.
///
/// `Scheme::generalize` turns one into the scheme a global value or a trait member is checked
/// against.
#[derive(Clone)]
pub struct QualType {
    /// Trait constraints, e.g. `a : Show`.
    pub preds: Vec<Predicate>,
    /// Equality constraints on associated types, e.g. `Item c = e`.
    pub eqs: Vec<Equality>,
    /// Kind annotations on type variables, e.g. `f : *->*`.
    pub kind_signs: Vec<KindSignature>,
    /// The type the constraints qualify.
    pub ty: Arc<TypeNode>,
}

impl QualType {
    /// The type `ty` with the trait constraints `preds` in front of it, carrying no equality
    /// constraint and no kind annotation.
    pub fn new(preds: Vec<Predicate>, ty: Arc<TypeNode>) -> QualType {
        QualType {
            preds,
            eqs: vec![],
            kind_signs: vec![],
            ty,
        }
    }

    /// The type `ty` alone, carrying no constraint and no kind annotation.
    pub fn from_type(ty: Arc<TypeNode>) -> QualType {
        QualType::new(vec![], ty)
    }

    /// Find the minimum node which includes the specified source code position.
    pub fn find_node_at(&self, pos: &SourcePos) -> Option<EndNode> {
        let node = self.ty.find_node_at(pos);
        if node.is_some() {
            return node;
        }
        for pred in &self.preds {
            let node = pred.find_node_at(pos);
            if node.is_some() {
                return node;
            }
        }
        for eq in &self.eqs {
            let node = eq.find_node_at(pos);
            if node.is_some() {
                return node;
            }
        }
        None
    }

    /// The signature as a source line writes it: the kind signatures, the trait constraints and the
    /// equality constraints in brackets, then the type.
    pub fn to_string(&self) -> String {
        constraints_to_string(&self.kind_signs, &self.preds, &self.eqs) + &self.ty.to_string()
    }

    /// The signature written out as `to_scheme_string` does, with its kind signatures in front of
    /// the constraints, so that a source line writing it back declares the same signature.
    pub fn to_scheme_string_with_kinds(&self) -> String {
        let mut constraints: Vec<String> = self
            .kind_signs
            .iter()
            .map(|sign| sign.to_string())
            .collect();
        constraints.extend(constraint_strings(
            &self.preds,
            &self.eqs,
            &Substitution::default(),
        ));
        bracket_constraints(constraints) + &self.ty.to_string()
    }

    /// The signature written out with its trait constraints and its equality constraints in brackets,
    /// each kind sorted and without repetition, then the type. Kind annotations are left out.
    pub fn to_scheme_string(&self) -> String {
        scheme_parts_to_string(&self.preds, &self.eqs, &self.ty, &Substitution::default())
    }

    /// The signature written out as `to_scheme_string` does, with the type variables it generalizes
    /// over renamed `a`, `b`, ... in the order of their first appearance.
    ///
    /// # Examples
    /// `[y : ToString] (y -> z) -> z` gives `[a : ToString] (a -> b) -> b`.
    pub fn to_scheme_string_normalize(&self) -> String {
        let vars = vars_to_generalize(&self.preds, &self.eqs, &self.ty);
        scheme_parts_to_string(
            &self.preds,
            &self.eqs,
            &self.ty,
            &normalizing_substitution(&vars),
        )
    }

    /// The signature with every global name in it written as an absolute path.
    pub fn global_to_absolute(&self) -> QualType {
        QualType {
            preds: self.preds.iter().map(|p| p.global_to_absolute()).collect(),
            eqs: self.eqs.iter().map(|eq| eq.global_to_absolute()).collect(),
            kind_signs: self.kind_signs.clone(),
            ty: self.ty.global_to_absolute(),
        }
    }

    /// Give every trait, type and associated type named in the constraints and in the type its full
    /// name, read in the context the signature is written in.
    pub fn resolve_namespace(&mut self, ctx: &mut NameResolutionContext) -> Result<(), Errors> {
        for pred in &mut self.preds {
            pred.resolve_namespace(ctx)?;
        }
        for eq in &mut self.eqs {
            eq.resolve_namespace(ctx)?;
        }
        self.ty = self.ty.resolve_namespace(ctx)?;
        Ok(())
    }

    /// Expand every type alias standing in the constraints and in the type.
    pub fn resolve_type_aliases(&mut self, type_env: &TypeEnv) -> Result<(), Errors> {
        for pred in &mut self.preds {
            pred.resolve_type_aliases(type_env)?;
        }
        for eq in &mut self.eqs {
            eq.resolve_type_aliases(type_env)?;
        }
        self.ty = self.ty.resolve_type_aliases(type_env)?;
        Ok(())
    }

    /// Appends to `buf` the type variables standing in the constraints and in the type, each one
    /// once.
    ///
    /// Every variable in `buf` afterwards carries the kind this signature's kind annotations give
    /// its name.
    pub fn free_vars_to_vec(&self, buf: &mut Vec<Arc<TyVar>>) {
        for pred in &self.preds {
            pred.ty.free_vars_to_vec(buf);
        }
        for eq in &self.eqs {
            eq.free_vars_to_vec(buf);
        }
        self.ty.free_vars_to_vec(buf);
        apply_kind_signs(buf, &self.kind_signs);
    }

    /// The global names in the signature: the traits of its constraints, the associated types of its
    /// equality constraints, and the types and associated types standing in it.
    pub fn global_names(&self) -> Set<FullName> {
        let mut names = Set::default();
        for pred in &self.preds {
            names.insert(pred.trait_id.name.clone());
            pred.ty.collect_global_names(&mut names);
        }
        for eq in &self.eqs {
            names.insert(eq.assoc_type.name.clone());
            for arg in &eq.args {
                arg.collect_global_names(&mut names);
            }
            eq.value.collect_global_names(&mut names);
        }
        self.ty.collect_global_names(&mut names);
        names
    }

    /// The type variables this signature names, each one once: those standing in the constraints
    /// and in the type, and those it names in a kind signature alone.
    pub fn named_vars(&self) -> Vec<Arc<TyVar>> {
        let mut vars = vec![];
        self.free_vars_to_vec(&mut vars);
        add_kind_signed_vars(&mut vars, &self.kind_signs);
        vars
    }

    /// Whether the type itself determines `var_name`, so that a use site writing that type says
    /// which type the variable stands for.
    ///
    /// The constraints say nothing here, which is what tells this apart from `Scheme::fixed_vars`:
    /// a constraint on an opaque type variable (`Item ?it = c`) is answered by whichever
    /// implementation is chosen, so it leaves a use site with nothing to choose by.
    pub fn ty_fixes_var(&self, var_name: &Name) -> bool {
        let mut fixed_vars = Set::default();
        self.ty.fixed_vars_to_set(&mut fixed_vars);
        fixed_vars.contains(var_name)
    }

    /// The source of a constraint in which `var_name` stands, if this signature has one.
    ///
    /// A constraint on an opaque type variable (`?it : Iterator`, `Item ?it = Elem c`) is passed
    /// over: it constrains the opaque type, and the variables standing in it are arguments of that
    /// constraint.
    pub fn find_var_in_constraint(&self, var_name: &Name) -> Option<Span> {
        for pred in &self.preds {
            // Skip constraints on opaque type variables.
            if pred.on_opaque_tyvar() {
                continue;
            }
            let mut buf = vec![];
            pred.ty.free_vars_to_vec(&mut buf);
            if buf.iter().any(|tv| &tv.name == var_name) {
                return pred.src.clone();
            }
        }
        for eq in &self.eqs {
            if eq.on_opaque_tyvar() {
                continue;
            }
            let mut buf = vec![];
            eq.free_vars_to_vec(&mut buf);
            if buf.iter().any(|tv| &tv.name == var_name) {
                return eq.src.clone();
            }
        }
        None
    }
}

/// The constraints written in front of a type or a predicate, as a source writes them: the kind
/// signatures, the trait constraints and the equality constraints, in that order, in brackets and
/// followed by a space. With no constraint at all, it is the empty string.
///
/// # Examples
/// The trait constraints `it : Iterator` and `a : ToString` with the equality constraint
/// `Item it = a` render as `[it : Iterator, a : ToString, Item it = a] `.
pub fn constraints_to_string(
    kind_signs: &[KindSignature],
    preds: &[Predicate],
    eqs: &[Equality],
) -> String {
    bracket_constraints(
        kind_signs
            .iter()
            .map(|c| c.to_string())
            .chain(preds.iter().map(|c| c.to_string()))
            .chain(eqs.iter().map(|c| c.to_string()))
            .collect(),
    )
}

/// The constraints and the type written out with `s` applied to them. The constraints stand in
/// brackets in front of the type, as `constraint_strings` writes them.
pub fn scheme_parts_to_string(
    preds: &[Predicate],
    eqs: &[Equality],
    ty: &Arc<TypeNode>,
    s: &Substitution,
) -> String {
    bracket_constraints(constraint_strings(preds, eqs, s)) + &s.substitute_type(ty).to_string()
}

/// The constraints written out with `s` applied to them: the trait constraints, then the equality
/// constraints, each kind sorted and without repetition.
fn constraint_strings(preds: &[Predicate], eqs: &[Equality], s: &Substitution) -> Vec<String> {
    let sort_dedup = |mut strs: Vec<String>| {
        strs.sort();
        strs.dedup();
        strs
    };
    let mut constraints = sort_dedup(
        preds
            .iter()
            .map(|p| {
                let mut p = p.clone();
                s.substitute_predicate(&mut p);
                p.to_string()
            })
            .collect(),
    );
    constraints.extend(sort_dedup(
        eqs.iter()
            .map(|eq| {
                let mut eq = eq.clone();
                s.substitute_equality(&mut eq);
                eq.to_string()
            })
            .collect(),
    ));
    constraints
}

/// The constraints `constraints`, each already written out, joined in brackets and followed by a
/// space, as they stand in front of a type. With no constraint, it is the empty string.
///
/// # Examples
/// `["a : Eq", "Item it = a"]` becomes `[a : Eq, Item it = a] `.
pub fn bracket_constraints(constraints: Vec<String>) -> String {
    if constraints.is_empty() {
        return String::new();
    }
    format!("[{}] ", constraints.join(", "))
}
