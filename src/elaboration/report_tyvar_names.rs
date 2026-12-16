use crate::ast::flatten_constraints::expansion_of;
use crate::ast::name::Name;
use crate::ast::types::{is_inference_tyvar, type_from_tyvar, Scheme, TyVar, TypeNode};
use crate::elaboration::typecheck::{Substitution, UnificationErr};
use crate::misc::{Map, Set};
use std::sync::Arc;

/// How one error report prints the type variables it mentions. A type variable that stands for an
/// associated type application (see `Scheme::named_applications`) is printed as that application.
/// A type variable the inference created (`#a575`) is printed as `#1`, `#2`, ... in the order the
/// report first mentions them. A program cannot write a name beginning with
/// `GENERATED_NAME_PREFIX`, so a name the report prints stands for one variable.
pub struct ReportTyVarNames {
    /// Every type variable the report prints, each once, in the order it first mentions them.
    vars: Vec<Arc<TyVar>>,
    /// Replaces each type variable that stands for an associated type application by that
    /// application.
    expansion: Substitution,
    /// Replaces each type variable the inference created by one under its printed name.
    renaming: Substitution,
    /// The printed name of each type variable the inference created, by its own name.
    names: Map<Name, Name>,
}

impl ReportTyVarNames {
    /// Names the type variables of a report.
    ///
    /// # Arguments
    /// * `vars` — every type variable the report mentions, in the order it mentions them, apart
    ///   from those a scheme it prints generalizes.
    /// * `applications` — the associated type application each type variable that stands for one
    ///   stands for, by the variable's name.
    pub fn new(vars: &[Arc<TyVar>], applications: &Map<Name, Arc<TypeNode>>) -> Self {
        let expansion = expansion_of(applications);
        let mut seen = Set::default();
        let vars = vars
            .iter()
            .flat_map(|tv| match expansion.replacement_of(&tv.name) {
                Some(application) => application.free_vars_vec(),
                None => vec![tv.clone()],
            })
            .filter(|tv| seen.insert(tv.name.clone()))
            .collect::<Vec<_>>();
        let mut renaming = Substitution::default();
        let mut names = Map::default();
        for (no, tv) in (1..).zip(vars.iter().filter(|tv| is_inference_tyvar(&tv.name))) {
            let name = format!("#{}", no);
            let replacement = type_from_tyvar(tv.set_name(name.clone()));
            let merged = renaming.merge(&Substitution::single(&tv.name, replacement));
            assert!(
                merged,
                "type variable `{}` named twice in one report",
                tv.name
            );
            names.insert(tv.name.clone(), name);
        }
        ReportTyVarNames {
            vars,
            expansion,
            renaming,
            names,
        }
    }

    /// Every type variable the report prints, each once, in the order it first mentions them.
    pub fn vars(&self) -> &[Arc<TyVar>] {
        &self.vars
    }

    /// What the report prints for the type variable `name`: its printed name, or the associated
    /// type application it stands for.
    pub fn name(&self, name: &Name) -> Name {
        if let Some(application) = self.expansion.replacement_of(name) {
            return self.renaming.substitute_type(application).to_string();
        }
        match self.names.get(name) {
            Some(printed) => printed.clone(),
            None => {
                assert!(
                    !is_inference_tyvar(name),
                    "type variable `{}` is missing from the variables the report was named for",
                    name
                );
                name.clone()
            }
        }
    }

    /// `ty` as the report prints it.
    pub fn ty(&self, ty: &Arc<TypeNode>) -> String {
        self.renaming
            .substitute_type(&self.expansion.substitute_type(ty))
            .to_string()
    }

    /// `scm` as the report prints it. Its own variables that stand for associated type
    /// applications are given as those applications (see `Scheme::unflattened`), and the
    /// variables it generalizes keep their names.
    pub fn scheme(&self, scm: &Arc<Scheme>) -> String {
        let scm = scm.unflattened();
        let expansion = self.expansion.without(&scm.gen_vars);
        let renaming = self.renaming.without(&scm.gen_vars);
        renaming
            .substitute_scheme(&expansion.substitute_scheme(&scm))
            .to_string()
    }

    /// `err` with its type variables as the report prints them.
    pub fn rename_unification_error(&self, err: &UnificationErr) -> UnificationErr {
        self.renaming
            .substitute_unification_error(&self.expansion.substitute_unification_error(err))
    }
}
