//! Puts the constraints of a type signature into the flattened form the type checker assumes.
//!
//! A type signature may write an associated type application wherever a type goes in its
//! constraints: `Item c : ToString`, `Item c1 = Item c2`, `Item (Item c) = I64`. The type checker
//! uses the constraints of a signature as rewrite rules, and each rewrite has to remove one
//! associated type application and add none. So it needs the constraints in a form where each trait
//! constraint is on a type variable, and each equality gives a value to an associated type
//! application whose first argument is a type variable. Neither the arguments nor the value hold an
//! associated type, and no two equalities give a value to one application. `Scheme::flattened`
//! brings a signature into that form by giving each associated type application a type variable
//! that stands for it.

use crate::ast::equality::Equality;
use crate::ast::name::Name;
use crate::ast::predicate::Predicate;
use crate::ast::traits::TraitEnv;
use crate::ast::types::{
    fresh_application_tyvar_name, fresh_opaque_application_tyvar_name, is_application_tyvar,
    is_opaque_application_tyvar, is_opaque_tyvar, make_tyvar, type_assocty, type_from_tyvar,
    unfixed_type_variable_error, Scheme, TyVar, Type, TypeNode,
};
use crate::elaboration::typecheck::Substitution;
use crate::error::Errors;
use crate::misc::{Map, Set};
use crate::parse::sourcefile::Span;
use std::sync::Arc;

impl Scheme {
    /// This scheme with its constraints in the flattened form (see the module documentation), or
    /// the report of a constraint that has no such form.
    ///
    /// Each associated type application in a trait constraint, in the arguments of an equality and
    /// in the value of an equality is replaced by the value an equality gives it. An application no
    /// equality gives a value gets a new generalized variable as its value, through a new equality.
    /// Two applications the equalities make equal end up with one value. The type the constraints
    /// qualify keeps its applications, which the type checker reduces by the equalities.
    ///
    /// An equality on an opaque type variable (`Item ?it = I64`) is kept as it is written: it states
    /// what the definition hides. A trait constraint on an associated type of an opaque type
    /// variable is first moved onto an opaque type variable standing for the associated type (see
    /// `Scheme::with_opaque_applications_named`).
    ///
    /// The reports name the constraints as the signature writes them. It rejects:
    /// - a constraint that no flattened form expresses: a trait constraint on a type other than a
    ///   type variable or an associated type application, a trait constraint on an associated type
    ///   application involving an opaque type variable that stands for no type the signature hides,
    ///   an equality on an associated type whose
    ///   first argument is a type other than a type variable or an associated type application,
    ///   equalities that make an application equal to two different types or to a type containing
    ///   itself, and an application the equalities make equal to a type other than a type variable
    ///   where the flattened form needs a type variable;
    /// - an associated type application whose first argument is not assumed to implement the trait
    ///   of the associated type;
    /// - a generalized variable or an opaque type variable that a use site or the definition could
    ///   not determine, and an equality that breaks the rules for opaque type variables.
    ///
    /// # Examples
    /// `[a : Iterator, Item a : ToString] a -> Option String` gives
    /// `[a : Iterator, #app0 : ToString, Item a = #app0] a -> Option String`, and
    /// `[a : Iterator, b : Iterator, Item (Item a) = I64, Item a = Item b] a -> b` gives
    /// `[a : Iterator, b : Iterator, Item a = #app1, Item #app1 = I64, Item b = #app1] a -> b`.
    pub fn flattened(&self, trait_env: &TraitEnv) -> Result<Arc<Scheme>, Errors> {
        self.validate_written_constraints()?;
        let named = self.with_opaque_applications_named(trait_env);
        let opaque_written_forms = expansion_of(&named.named_opaque_applications());
        self.validate_trait_constraints_on_opaque_assoc_tys(&named, &opaque_written_forms)?;
        let mut flattening = Flattening::new(&named, trait_env, opaque_written_forms);
        let (predicates, equalities) = flattening.flatten()?;
        let mut gen_vars = self.gen_vars.clone();
        gen_vars.extend(flattening.unbound_made_vars());
        let flat = Scheme::new_arc(
            gen_vars,
            self.kind_signs.clone(),
            predicates,
            equalities,
            self.ty.clone(),
        );
        flat.assert_flattened();
        Ok(flat)
    }

    /// Reports a constraint of this scheme that has no flattened form (see `flattened`).
    pub fn validate_constraints(&self, trait_env: &TraitEnv) -> Result<(), Errors> {
        self.flattened(trait_env).map(|_| ())
    }

    /// The associated type application each type variable `flattened` made stands for, by the
    /// variable's name. Such a variable is one this scheme generalizes under a name the program
    /// cannot write and an equality gives as its value; the first such equality gives the
    /// application.
    pub fn named_applications(&self) -> Map<Name, Arc<TypeNode>> {
        self.applications_named_by(|_, var| {
            is_application_tyvar(&var.name) && self.gen_vars.iter().any(|gv| gv.name == var.name)
        })
    }

    /// This scheme with each trait constraint on an associated type of an opaque type variable
    /// moved onto a new opaque type variable that stands for the associated type: `Item ?it : T`
    /// becomes `Item ?it = ?x, ?x : T`. The scheme states the same things about the types it hides,
    /// in the form `Scheme::flattened` and the desugaring of opaque types read.
    ///
    /// An application in a trait constraint is replaced, innermost first, where its first argument
    /// is an opaque type variable. Where an equality gives the application an opaque type variable,
    /// that variable replaces it. Where no equality gives it a type and it has no further argument,
    /// a new opaque type variable named by `fresh_opaque_application_tyvar_name` replaces it,
    /// through a new equality; one application gets one variable. Any other application is left in
    /// place, and `Scheme::flattened` rejects the constraint holding it.
    ///
    /// # Examples
    /// `[?it : Iterator, Item ?it : Iterator, Item (Item ?it) : ToString] I64 -> ?it` gives
    /// `[?it : Iterator, ?#app0 : Iterator, ?#app1 : ToString, Item ?it = ?#app0,
    /// Item ?#app0 = ?#app1] I64 -> ?it`.
    pub fn with_opaque_applications_named(&self, trait_env: &TraitEnv) -> Arc<Scheme> {
        let mut naming = OpaqueApplicationNaming {
            equalities: self.equalities.clone(),
            used: self.all_vars().iter().map(|var| var.name.clone()).collect(),
            trait_env,
        };
        let predicates = self
            .predicates
            .iter()
            .map(|pred| pred.map_ty(|ty| naming.name_applications(ty, &pred.src)))
            .collect();
        Scheme::new_arc(
            self.gen_vars.clone(),
            self.kind_signs.clone(),
            predicates,
            naming.equalities,
            self.ty.clone(),
        )
    }

    /// The associated type application each opaque type variable `with_opaque_applications_named`
    /// made stands for, by the variable's name.
    pub fn named_opaque_applications(&self) -> Map<Name, Arc<TypeNode>> {
        self.applications_named_by(|eq, var| {
            eq.on_opaque_tyvar() && is_opaque_application_tyvar(&var.name)
        })
    }

    /// The left side of each equality whose value is a type variable that `is_named` accepts, by
    /// the variable's name; the first such equality gives the application.
    fn applications_named_by(
        &self,
        is_named: impl Fn(&Equality, &TyVar) -> bool,
    ) -> Map<Name, Arc<TypeNode>> {
        let mut applications = Map::default();
        for eq in &self.equalities {
            let Type::TyVar(var) = &eq.value.ty else {
                continue;
            };
            if is_named(eq, var) {
                applications
                    .entry(var.name.clone())
                    .or_insert_with(|| eq.lhs());
            }
        }
        applications
    }

    /// Reject a constraint whose shape no flattened form can express, an equality that breaks the
    /// rules for opaque type variables, and a variable the signature leaves undetermined.
    fn validate_written_constraints(&self) -> Result<(), Errors> {
        for pred in &self.predicates {
            if !pred.ty.is_tyvar_or_assoc_ty() {
                return Err(Errors::from_msg_srcs(
                    "A trait constraint has to be on a type variable or on an associated type, \
                     as in `a : ToString` or `Item c : ToString`."
                        .to_string(),
                    &[&pred.src],
                ));
            }
        }
        let written_types = self
            .predicates
            .iter()
            .map(|pred| (pred.ty.clone(), &pred.src))
            .chain(
                self.equalities
                    .iter()
                    .filter(|eq| !eq.on_opaque_tyvar())
                    .flat_map(|eq| [(eq.lhs(), &eq.src), (eq.value.clone(), &eq.src)]),
            );
        for (ty, src) in written_types {
            if let Some(application) = ty.find_assoc_ty_unfit_for_constraints() {
                let (_, args) = application.as_assoc_ty();
                return Err(Errors::from_msg_srcs(
                    format!(
                        "The associated type application `{}` is not allowed in a constraint, \
                         because its first argument `{}` is neither a type variable nor an \
                         associated type application.",
                        application.to_string(),
                        args[0].to_string(),
                    ),
                    &[src],
                ));
            }
        }
        self.validate_opaque_equalities()?;
        self.validate_fixed_vars()
    }

    /// Reject a trait constraint on an associated type application involving an opaque type
    /// variable that `with_opaque_applications_named` leaves in place.
    ///
    /// Such a constraint states a promise of the definition only where the application stands for
    /// a type the signature hides, which an opaque type variable then stands for. An application an
    /// equality gives another type stands for a type the use site sees, or chooses where the type is
    /// a type variable, so a trait constraint on it is a requirement on the use site, stated on
    /// that type.
    ///
    /// The equalities on opaque type variables are valid here, as `validate_written_constraints`
    /// checks.
    ///
    /// # Arguments
    /// * `named` — this scheme as `with_opaque_applications_named` gives it.
    /// * `opaque_written_forms` — replaces each opaque type variable of `named` that this scheme
    ///   does not have by the application it stands for.
    fn validate_trait_constraints_on_opaque_assoc_tys(
        &self,
        named: &Scheme,
        opaque_written_forms: &Substitution,
    ) -> Result<(), Errors> {
        assert_eq!(
            self.predicates.len(),
            named.predicates.len(),
            "`with_opaque_applications_named` keeps each trait constraint in its place"
        );
        for (pred, named_pred) in self.predicates.iter().zip(&named.predicates) {
            let mut vars = vec![];
            named_pred.free_vars_to_vec(&mut vars);
            if named_pred.ty.is_tyvar() || !vars.iter().any(|tv| is_opaque_tyvar(&tv.name)) {
                continue;
            }
            let reason = match named_pred
                .ty
                .find_assoc_ty_with_first_arg(&|arg| arg.is_opaque_tyvar())
            {
                None => "it is on an associated type of an opaque type".to_string(),
                Some(application) => {
                    let (assoc_type, args) = application.as_assoc_ty();
                    let written_application = opaque_written_forms.substitute_type(&application);
                    match named
                        .equalities
                        .iter()
                        .find(|eq| eq.is_on(assoc_type, &args[0]))
                    {
                        None => format!(
                            "`{}` has arguments after the opaque type, and no equality constraint \
                             gives it a type",
                            written_application.to_string()
                        ),
                        Some(equality) => {
                            let msg = format!(
                                "The trait constraint `{}` is not allowed, because the equality \
                                 constraint `{}` gives `{}` a type other than an opaque type.\n\
                                 HINT: {}",
                                pred.to_string(),
                                equality.to_string(),
                                written_application.to_string(),
                                constraint_on_given_type_hint(
                                    named_pred,
                                    &application,
                                    equality,
                                    opaque_written_forms
                                ),
                            );
                            return Err(Errors::from_msg_srcs(msg, &[&pred.src]));
                        }
                    }
                }
            };
            return Err(Errors::from_msg_srcs(
                format!(
                    "The trait constraint `{}` is not allowed, because {}.",
                    pred.to_string(),
                    reason
                ),
                &[&pred.src],
            ));
        }
        Ok(())
    }

    /// Reject an equality that breaks the rules for opaque type variables.
    ///
    /// An opaque type variable stands for a type this signature hides from the use site. So an
    /// equality naming one has to have an opaque type variable as `args[0]`: such an equality
    /// states what a hidden type is like and is given to the use site. An equality on another type
    /// states a condition the use site has to meet, and a use site can meet only conditions about
    /// types it sees.
    ///
    /// The extra arguments (`args[1..]`) of an equality on an opaque type variable are its formal
    /// parameters, so they are mutually distinct type variables appearing nowhere else in the
    /// scheme. At most one equality is on each associated type of an opaque type variable.
    fn validate_opaque_equalities(&self) -> Result<(), Errors> {
        for eq in &self.equalities {
            if eq.on_opaque_tyvar() {
                continue;
            }
            let mut vars = vec![];
            eq.free_vars_to_vec(&mut vars);
            if vars.iter().any(|tv| is_opaque_tyvar(&tv.name)) {
                return Err(Errors::from_msg_srcs(
                    "The first argument of the left side of an equality constraint involving an \
                     opaque type should be an opaque type."
                        .to_string(),
                    &[&eq.src],
                ));
            }
        }
        // The variables standing outside the equalities on opaque type variables.
        let mut outside_vars = Set::<Name>::default();
        for v in self.ty.free_vars_vec() {
            outside_vars.insert(v.name.clone());
        }
        for p in &self.predicates {
            let mut vars = vec![];
            p.free_vars_to_vec(&mut vars);
            outside_vars.extend(vars.into_iter().map(|v| v.name.clone()));
        }
        for eq in &self.equalities {
            if eq.on_opaque_tyvar() {
                continue;
            }
            let mut vars = vec![];
            eq.free_vars_to_vec(&mut vars);
            outside_vars.extend(vars.into_iter().map(|v| v.name.clone()));
        }
        for eq in &self.equalities {
            if !eq.on_opaque_tyvar() {
                continue;
            }
            let mut param_set = Set::<Name>::default();
            for arg in &eq.args[1..] {
                match &arg.ty {
                    Type::TyVar(tv) if !is_opaque_tyvar(&tv.name) => {
                        param_set.insert(tv.name.clone());
                    }
                    _ => return Err(extra_argument_error("must be type variables", eq)),
                }
            }
            if param_set.len() != eq.args[1..].len() {
                return Err(extra_argument_error(
                    "must be mutually distinct type variables",
                    eq,
                ));
            }
            if param_set.iter().any(|name| outside_vars.contains(name)) {
                return Err(extra_argument_error(
                    "must not appear elsewhere in the type signature",
                    eq,
                ));
            }
            outside_vars.extend(param_set);
        }
        let opaque_equalities = self
            .equalities
            .iter()
            .filter(|eq| eq.on_opaque_tyvar())
            .collect::<Vec<_>>();
        for (j, second) in opaque_equalities.iter().enumerate() {
            let first = opaque_equalities[..j]
                .iter()
                .find(|first| first.is_on(&second.assoc_type, &second.args[0]));
            if let Some(first) = first {
                return Err(Errors::from_msg_srcs(
                    "Multiple equality constraints on one associated type of an opaque type are \
                     not allowed."
                        .to_string(),
                    &[&first.src, &second.src],
                ));
            }
        }
        Ok(())
    }

    /// Reject a generalized variable or an opaque type variable that is not "fixed" in the sense of
    /// `Fixv` from the section "Well-formed programs" of "Associated Type Synonyms".
    ///
    /// A variable is fixed iff it appears outside of any associated type application, either in the
    /// main type or on the right-hand side of an equality constraint. A generalized variable that
    /// only appears under an associated type application (or only in a trait constraint) would not
    /// be determined by unification at a use site, which would make the scheme ambiguous. An opaque
    /// one would not be determined by the body either: the body determines the type it hides by
    /// unifying it with the type of a subexpression, which reaches the variable only at a position
    /// where it is fixed.
    fn validate_fixed_vars(&self) -> Result<(), Errors> {
        let fixed_vars = self.fixed_vars();
        // First occurrence wins, which gives a useful span pointing at the offending position.
        let occurrences = self.all_tyvar_occurrences_with_span();
        for var in self.gen_vars.iter().chain(&self.opaque_vars()) {
            if fixed_vars.contains(&var.name) {
                continue;
            }
            let (_, span) = occurrences
                .iter()
                .find(|(tv, _)| tv.name == var.name)
                .unwrap();
            return Err(unfixed_type_variable_error(
                &var.name,
                "outside of any associated type application",
                span,
            ));
        }
        Ok(())
    }

    /// Asserts that the constraints of this scheme are in the flattened form.
    fn assert_flattened(&self) {
        for pred in &self.predicates {
            assert!(
                pred.ty.is_tyvar(),
                "the trait constraint `{}` is not on a type variable",
                pred.to_string()
            );
        }
        let mut left_sides = Set::default();
        for eq in &self.equalities {
            assert!(
                left_sides.insert(eq.lhs()),
                "two equalities give `{}` a value",
                eq.lhs().to_string()
            );
            if eq.on_opaque_tyvar() {
                continue;
            }
            assert!(
                eq.args[0].is_tyvar()
                    && eq.args.iter().all(|arg| arg.is_assoc_ty_free())
                    && eq.value.is_assoc_ty_free(),
                "the equality `{}` is not flat",
                eq.to_string()
            );
        }
    }
}

/// The hint for `pred`, a trait constraint on `application`, an associated type application of an
/// opaque type variable that `equality` gives a type other than an opaque type variable: the
/// constraint written in terms of that type, or the advice to remove the constraint where the type
/// has no form a trait constraint is on.
///
/// # Arguments
/// * `opaque_written_forms` — replaces each opaque type variable
///   `Scheme::with_opaque_applications_named` made by the application it stands for.
///
/// # Examples
/// For `Item ?it : ToString` and `Item ?it = b`, the hint has the signature write `b : ToString`.
/// For `Item ?it : ToString` and `Item ?it = I64`, it has the signature drop the constraint.
fn constraint_on_given_type_hint(
    pred: &Predicate,
    application: &Arc<TypeNode>,
    equality: &Equality,
    opaque_written_forms: &Substitution,
) -> String {
    let value = equality.value_at(application);
    let replaced = opaque_written_forms.substitute_type(&pred.ty.replaced(application, &value));
    if replaced.fits_trait_constraint() {
        format!(
            "Write the trait constraint in terms of the type the equality constraint `{}` gives, \
             as in `{} : {}`.",
            equality.to_string(),
            replaced.to_string(),
            pred.trait_id.to_string(),
        )
    } else {
        format!(
            "Remove the trait constraint. The equality constraint `{}` shows the use site the type, \
             and with it the traits the type implements.",
            equality.to_string(),
        )
    }
}

/// The state of `Scheme::with_opaque_applications_named` as it goes through the trait constraints.
struct OpaqueApplicationNaming<'a> {
    /// The equalities of the scheme, followed by those made so far.
    equalities: Vec<Equality>,
    /// The names of the type variables of the scheme and of those made so far.
    used: Set<Name>,
    /// The traits the scheme's constraints name.
    trait_env: &'a TraitEnv,
}

impl<'a> OpaqueApplicationNaming<'a> {
    /// `ty` with each application in it, innermost first, replaced by the opaque type variable
    /// standing for it, as `Scheme::with_opaque_applications_named` describes.
    ///
    /// # Arguments
    /// * `src` — the trait constraint `ty` is written in.
    fn name_applications(&mut self, ty: &Arc<TypeNode>, src: &Option<Span>) -> Arc<TypeNode> {
        ty.map_assoc_tys_innermost(&mut |application, _| self.name_application(application, src))
    }

    /// The opaque type variable standing for `application`, whose arguments are already replaced,
    /// or `application` itself where none does (see `Scheme::with_opaque_applications_named`).
    ///
    /// # Arguments
    /// * `src` — the trait constraint the application is written in.
    fn name_application(
        &mut self,
        application: Arc<TypeNode>,
        src: &Option<Span>,
    ) -> Arc<TypeNode> {
        let (assoc_type, args) = application.as_assoc_ty();
        if !args[0].is_opaque_tyvar() {
            return application;
        }
        if let Some(eq) = self
            .equalities
            .iter()
            .find(|eq| eq.is_on(assoc_type, &args[0]))
        {
            let value = eq.value_at(&application);
            return if value.is_opaque_tyvar() {
                value
            } else {
                application
            };
        }
        if args.len() > 1 {
            return application;
        }
        let name = fresh_opaque_application_tyvar_name(&self.used);
        self.used.insert(name.clone());
        let var = type_from_tyvar(make_tyvar(
            &name,
            &self.trait_env.assoc_type_value_kind(assoc_type),
        ));
        self.equalities.push(Equality {
            assoc_type: assoc_type.clone(),
            args: args.clone(),
            value: var.clone(),
            src: src.clone(),
        });
        var
    }
}

/// The report that an extra argument of an equality on an opaque type variable breaks a rule.
///
/// # Arguments
/// * `rule` — what the extra arguments have to be, as a phrase completing "Extra arguments ...".
fn extra_argument_error(rule: &str, eq: &Equality) -> Errors {
    Errors::from_msg_srcs(
        format!(
            "Extra arguments on the left side of an equality constraint involving an opaque type \
             {}.",
            rule
        ),
        &[&eq.src],
    )
}

/// An equality of the flattened form under construction.
struct FlatEquality {
    /// The associated type application this equality gives a value, with its arguments flattened.
    application: Arc<TypeNode>,
    /// The value, holding no associated type application.
    value: Arc<TypeNode>,
    /// The application as the signature writes it.
    written: Arc<TypeNode>,
    /// The equality of the signature whose left side `written` is, if it is one.
    written_equality: Option<Equality>,
    /// The constraint of the signature the application is written in.
    src: Option<Span>,
}

/// The two ways the equalities of a signature can fail to give a type a single value.
enum UnificationFailure {
    /// The equalities make two different types equal.
    Conflict,
    /// The equalities make a variable made for an application equal to a type containing it.
    Infinite {
        /// The variable made for an application.
        var: Arc<TypeNode>,
        /// The type containing `var` that the equalities make `var` equal to.
        ty: Arc<TypeNode>,
    },
}

/// The state of flattening the constraints of one scheme.
///
/// The variables made for applications are bound as the equalities make them equal to other types,
/// and the bindings are applied when an application is looked up and when the form is finished.
struct Flattening<'a> {
    /// The scheme as written.
    scheme: &'a Scheme,
    /// The traits the scheme's constraints name.
    trait_env: &'a TraitEnv,
    /// The equalities found so far, excluding those on opaque type variables.
    equalities: Vec<FlatEquality>,
    /// The variables made for applications.
    made_vars: Vec<Arc<TyVar>>,
    /// Replaces each variable made for an application by the application as the signature writes
    /// it.
    written_forms: Substitution,
    /// Replaces each opaque type variable `Scheme::with_opaque_applications_named` made by the
    /// application as the signature writes it.
    opaque_written_forms: Substitution,
    /// Replaces each bound variable made for an application by the type it is equal to.
    bindings: Substitution,
}

impl<'a> Flattening<'a> {
    /// The state before any constraint of `scheme` is flattened.
    ///
    /// # Arguments
    /// * `opaque_written_forms` — replaces each opaque type variable
    ///   `Scheme::with_opaque_applications_named` made in `scheme` by the application it stands for.
    fn new(
        scheme: &'a Scheme,
        trait_env: &'a TraitEnv,
        opaque_written_forms: Substitution,
    ) -> Self {
        Flattening {
            scheme,
            trait_env,
            equalities: vec![],
            made_vars: vec![],
            written_forms: Substitution::default(),
            opaque_written_forms,
            bindings: Substitution::default(),
        }
    }

    /// The flattened trait constraints and equalities.
    fn flatten(&mut self) -> Result<(Vec<Predicate>, Vec<Equality>), Errors> {
        let scheme = self.scheme;
        for eq in &scheme.equalities {
            if eq.on_opaque_tyvar() {
                continue;
            }
            let args = eq
                .args
                .iter()
                .map(|arg| self.replace_applications(arg, &eq.src))
                .collect();
            let application = type_assocty(eq.assoc_type.clone(), args);
            let value = self.replace_applications(&eq.value, &eq.src);
            match self.flat_equality_index(&application) {
                Some(i) => {
                    let given = self.equalities[i].value.clone();
                    let given_src = self.equalities[i].src.clone();
                    self.unify_values(&eq.lhs(), &given, &value, &[&given_src, &eq.src])?;
                }
                None => self.equalities.push(FlatEquality {
                    application,
                    value,
                    written: eq.lhs(),
                    written_equality: Some(eq.clone()),
                    src: eq.src.clone(),
                }),
            }
        }
        let mut predicates = vec![];
        for pred in &scheme.predicates {
            let mut flat = pred.clone();
            flat.ty = self.replace_applications(&pred.ty, &pred.src);
            predicates.push(flat);
        }
        self.merge_equal_applications()?;

        for (pred, written_pred) in predicates.iter_mut().zip(&scheme.predicates) {
            pred.ty = self.resolve(&pred.ty);
            if !pred.ty.is_tyvar() {
                return Err(Errors::from_msg_srcs(
                    format!(
                        "The trait constraint `{}` is not allowed, because the equality \
                         constraints make `{}` equal to `{}`, which is not a type variable.",
                        written_pred.to_string(),
                        written_pred.ty.to_string(),
                        self.written(&pred.ty).to_string(),
                    ),
                    &[&pred.src],
                ));
            }
        }
        let mut unique_predicates: Vec<Predicate> = vec![];
        for pred in predicates {
            if !unique_predicates
                .iter()
                .any(|p| p.trait_id == pred.trait_id && p.ty == pred.ty)
            {
                unique_predicates.push(pred);
            }
        }

        for flat in &self.equalities {
            let (_, args) = flat.application.as_assoc_ty();
            let (_, written_args) = flat.written.as_assoc_ty();
            if !args[0].is_tyvar() {
                return Err(Errors::from_msg_srcs(
                    format!(
                        "The associated type application `{}` is not allowed, because the \
                         equality constraints make its first argument `{}` equal to `{}`, which is \
                         not a type variable.",
                        flat.written.to_string(),
                        written_args[0].to_string(),
                        self.written(&args[0]).to_string(),
                    ),
                    &[&flat.src],
                ));
            }
        }
        self.validate_required_traits(&unique_predicates)?;

        let mut equalities: Vec<Equality> = scheme
            .equalities
            .iter()
            .filter(|eq| eq.on_opaque_tyvar())
            .cloned()
            .collect();
        for flat in &self.equalities {
            let (assoc_type, args) = flat.application.as_assoc_ty();
            equalities.push(Equality {
                assoc_type: assoc_type.clone(),
                args: args.clone(),
                value: flat.value.clone(),
                src: flat.src.clone(),
            });
        }
        Ok((unique_predicates, equalities))
    }

    /// `ty` with each associated type application in it, innermost first, replaced by the value
    /// found for it (see `Flattening::value_of_application`).
    ///
    /// # Arguments
    /// * `src` — the constraint of the signature `ty` is written in.
    fn replace_applications(&mut self, ty: &Arc<TypeNode>, src: &Option<Span>) -> Arc<TypeNode> {
        ty.map_assoc_tys_innermost(&mut |application, written| {
            self.value_of_application(application, written, src)
        })
    }

    /// The value found for `application`, whose arguments hold no associated type application.
    ///
    /// The value is that of an equality on the application. Where none gives it a value, a new
    /// variable is made as its value.
    ///
    /// # Arguments
    /// * `written` — the application as the signature writes it.
    /// * `src` — the constraint of the signature the application is written in.
    fn value_of_application(
        &mut self,
        application: Arc<TypeNode>,
        written: &Arc<TypeNode>,
        src: &Option<Span>,
    ) -> Arc<TypeNode> {
        if let Some(i) = self.flat_equality_index(&application) {
            return self.equalities[i].value.clone();
        }
        let value = type_from_tyvar(self.make_var(written));
        self.equalities.push(FlatEquality {
            application,
            value: value.clone(),
            written: written.clone(),
            written_equality: None,
            src: src.clone(),
        });
        value
    }

    /// A new variable standing for the application `written`, of the kind of that application,
    /// named by `fresh_application_tyvar_name` so that no variable of the scheme and no
    /// variable the inference creates has its name.
    fn make_var(&mut self, written: &Arc<TypeNode>) -> Arc<TyVar> {
        let (assoc_type, _) = written.as_assoc_ty();
        let used: Set<Name> = self
            .scheme
            .all_vars()
            .into_iter()
            .chain(self.made_vars.iter().cloned())
            .map(|var| var.name.clone())
            .collect();
        let name = fresh_application_tyvar_name(&used);
        let var = make_tyvar(&name, &self.trait_env.assoc_type_value_kind(assoc_type));
        self.made_vars.push(var.clone());
        self.written_forms
            .merge(&Substitution::single(&name, written.clone()));
        var
    }

    /// The index of the equality whose application equals `application` under the bindings.
    fn flat_equality_index(&self, application: &Arc<TypeNode>) -> Option<usize> {
        let application = self.resolve(application);
        self.equalities
            .iter()
            .position(|eq| self.resolve(&eq.application) == application)
    }

    /// Apply the bindings to every equality until no two of them give one application a value,
    /// unifying the values of two equalities whose applications the bindings make equal.
    fn merge_equal_applications(&mut self) -> Result<(), Errors> {
        loop {
            for eq in &mut self.equalities {
                eq.application = self.bindings.substitute_type(&eq.application);
                eq.value = self.bindings.substitute_type(&eq.value);
            }
            let duplicate = (0..self.equalities.len()).find_map(|j| {
                (0..j)
                    .find(|&i| self.equalities[i].application == self.equalities[j].application)
                    .map(|i| (i, j))
            });
            let Some((i, j)) = duplicate else {
                return Ok(());
            };
            let removed = self.equalities.remove(j);
            let kept_value = self.equalities[i].value.clone();
            let kept_src = self.equalities[i].src.clone();
            self.unify_values(
                &removed.written,
                &kept_value,
                &removed.value,
                &[&kept_src, &removed.src],
            )?;
        }
    }

    /// Make `ty1` and `ty2` equal by binding the variables made for applications.
    fn unify(
        &mut self,
        ty1: &Arc<TypeNode>,
        ty2: &Arc<TypeNode>,
    ) -> Result<(), UnificationFailure> {
        let ty1 = self.resolve(ty1);
        let ty2 = self.resolve(ty2);
        if ty1 == ty2 {
            return Ok(());
        }
        for (var_side, other) in [(&ty1, &ty2), (&ty2, &ty1)] {
            if let Type::TyVar(tv) = &var_side.ty {
                if self.is_made_var(&tv.name) {
                    if other.free_vars_vec().iter().any(|v| v.name == tv.name) {
                        return Err(UnificationFailure::Infinite {
                            var: var_side.clone(),
                            ty: other.clone(),
                        });
                    }
                    self.bindings
                        .compose(&Substitution::single(&tv.name, other.clone()));
                    return Ok(());
                }
            }
        }
        match (&ty1.ty, &ty2.ty) {
            (Type::TyApp(fun1, arg1), Type::TyApp(fun2, arg2)) => {
                self.unify(fun1, fun2)?;
                self.unify(arg1, arg2)
            }
            _ => Err(UnificationFailure::Conflict),
        }
    }

    /// Unifies `value1` and `value2`, the two values the equalities give one application, and
    /// reports an error where they cannot be made equal.
    ///
    /// # Arguments
    /// * `written` — the application as the signature writes it.
    /// * `srcs` — the constraints that give the values, which may name one constraint twice.
    fn unify_values(
        &mut self,
        written: &Arc<TypeNode>,
        value1: &Arc<TypeNode>,
        value2: &Arc<TypeNode>,
        srcs: &[&Option<Span>],
    ) -> Result<(), Errors> {
        // Take the written forms of the values before unifying: a failing unification may already
        // have bound some of their variables.
        let written_value1 = self.written(&self.resolve(value1));
        let written_value2 = self.written(&self.resolve(value2));
        let Err(failure) = self.unify(value1, value2) else {
            return Ok(());
        };
        let msg = match failure {
            UnificationFailure::Conflict => format!(
                "The equality constraints make `{}` equal to both `{}` and `{}`.",
                written.to_string(),
                written_value1.to_string(),
                written_value2.to_string()
            ),
            UnificationFailure::Infinite { var, ty } => {
                let var = self.written(&var);
                let ty = self.written(&ty);
                if &var == written && (ty == written_value1 || ty == written_value2) {
                    format!(
                        "The equality constraints make `{}` equal to `{}`, which contains `{}`.",
                        written.to_string(),
                        ty.to_string(),
                        written.to_string()
                    )
                } else {
                    format!(
                        "The equality constraints make `{}` equal to both `{}` and `{}`, and so \
                         make `{}` equal to `{}`, which contains `{}`.",
                        written.to_string(),
                        written_value1.to_string(),
                        written_value2.to_string(),
                        var.to_string(),
                        ty.to_string(),
                        var.to_string()
                    )
                }
            }
        };
        let mut distinct_srcs: Vec<&Option<Span>> = vec![];
        for src in srcs {
            if !distinct_srcs.contains(src) {
                distinct_srcs.push(src);
            }
        }
        Err(Errors::from_msg_srcs(msg, &distinct_srcs))
    }

    /// Reject an associated type application whose first argument is not assumed to implement the
    /// trait of the associated type.
    ///
    /// # Arguments
    /// * `predicates` — the flattened trait constraints.
    fn validate_required_traits(&self, predicates: &[Predicate]) -> Result<(), Errors> {
        let mut assumed = vec![];
        for pred in predicates {
            assumed.append(&mut pred.resolve_trait_aliases(&self.trait_env.aliases)?);
        }
        let opaque_equalities = self
            .scheme
            .equalities
            .iter()
            .filter(|eq| eq.on_opaque_tyvar());
        for eq in opaque_equalities {
            let required = Predicate::make(eq.assoc_type.trait_id(), eq.args[0].clone());
            if assumed.contains(&required) {
                continue;
            }
            let written_required = required.map_ty(|ty| self.written(ty));
            return Err(if eq.value.is_opaque_application_tyvar() {
                not_assumed_application_error(&self.written(&eq.lhs()), &written_required, &eq.src)
            } else {
                not_assumed_error(&eq.to_string(), &written_required, &eq.src)
            });
        }
        for flat in &self.equalities {
            let (assoc_type, args) = flat.application.as_assoc_ty();
            let required = Predicate::make(assoc_type.trait_id(), args[0].clone());
            if assumed.contains(&required) {
                continue;
            }
            let mut written_required = required.clone();
            written_required.ty = self.written(&required.ty);
            return Err(match &flat.written_equality {
                Some(eq) => not_assumed_error(&eq.to_string(), &written_required, &flat.src),
                None => not_assumed_application_error(&flat.written, &written_required, &flat.src),
            });
        }
        Ok(())
    }

    /// Whether `name` is a variable made for an application.
    fn is_made_var(&self, name: &Name) -> bool {
        self.made_vars.iter().any(|var| &var.name == name)
    }

    /// `ty` with the bindings applied.
    fn resolve(&self, ty: &Arc<TypeNode>) -> Arc<TypeNode> {
        self.bindings.substitute_type(ty)
    }

    /// `ty` as the signature writes it: each variable made for an application replaced by that
    /// application.
    fn written(&self, ty: &Arc<TypeNode>) -> Arc<TypeNode> {
        self.opaque_written_forms
            .substitute_type(&self.written_forms.substitute_type(ty))
    }

    /// The variables made for applications that no binding replaces.
    fn unbound_made_vars(&self) -> Vec<Arc<TyVar>> {
        self.made_vars
            .iter()
            .filter(|var| self.bindings.replacement_of(&var.name).is_none())
            .cloned()
            .collect()
    }
}

/// The report that the equality `equality` needs the trait constraint `required`, which the
/// signature does not assume.
fn not_assumed_error(equality: &str, required: &Predicate, src: &Option<Span>) -> Errors {
    Errors::from_msg_srcs(
        format!(
            "The equality constraint `{}` is invalid here because `{}` is not assumed.",
            equality,
            required.to_string(),
        ),
        &[src],
    )
}

/// The report that the associated type application `application`, as the signature writes it,
/// needs the trait constraint `required`, which the signature does not assume.
fn not_assumed_application_error(
    application: &Arc<TypeNode>,
    required: &Predicate,
    src: &Option<Span>,
) -> Errors {
    Errors::from_msg_srcs(
        format!(
            "The associated type application `{}` is invalid here because `{}` is not assumed.",
            application.to_string(),
            required.to_string(),
        ),
        &[src],
    )
}

/// The substitution that replaces each type variable of `applications` by the associated type
/// application it stands for, with the variables of `applications` inside that application
/// replaced in turn. A variable met again inside its own replacement stays there as it is.
///
/// # Examples
/// `{#app0 -> Item c, #app1 -> Item #app0}` gives `{#app0 -> Item c, #app1 -> Item (Item c)}`.
pub fn expansion_of(applications: &Map<Name, Arc<TypeNode>>) -> Substitution {
    /// The replacement of the variable `name`, recorded in `expanded`. `None` where `name` has no
    /// application, or is already on `on_path`, the variables whose replacements are being built.
    fn expand(
        name: &Name,
        applications: &Map<Name, Arc<TypeNode>>,
        expanded: &mut Map<Name, Arc<TypeNode>>,
        on_path: &mut Set<Name>,
    ) -> Option<Arc<TypeNode>> {
        if let Some(ty) = expanded.get(name) {
            return Some(ty.clone());
        }
        let application = applications.get(name)?;
        if !on_path.insert(name.clone()) {
            return None;
        }
        let mut inner = Substitution::default();
        for var in application.free_vars_vec() {
            if let Some(ty) = expand(&var.name, applications, expanded, on_path) {
                inner.merge(&Substitution::single(&var.name, ty));
            }
        }
        on_path.remove(name);
        let ty = inner.substitute_type(application);
        expanded.insert(name.clone(), ty.clone());
        Some(ty)
    }

    let mut expanded = Map::default();
    let mut expansion = Substitution::default();
    for name in applications.keys() {
        let ty = expand(name, applications, &mut expanded, &mut Set::default())
            .expect("a variable of `applications` has an application");
        expansion.merge(&Substitution::single(name, ty));
    }
    expansion
}
