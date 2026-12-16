//! Puts the constraints of a type signature into the flattened form the type checker assumes.
//!
//! A type signature may write an associated type application wherever a type goes in its
//! constraints: `Item c : ToString`, `Item c1 = Item c2`, `Item (Item c) = I64`. The type checker
//! assumes the constraints of a signature as rewrite rules, and it needs them in a form where every
//! rewrite takes one associated type application away and puts none back: each trait constraint is
//! on a type variable, and each equality gives an associated type applied to a type variable and to
//! types holding no associated type a value holding no associated type, one value for each
//! application. `Scheme::flattened` brings a signature into that form by giving each associated
//! type application a type variable that stands for it.

use crate::ast::equality::Equality;
use crate::ast::name::Name;
use crate::ast::predicate::Predicate;
use crate::ast::traits::TraitEnv;
use crate::ast::types::{
    is_generated_tyvar, is_opaque_tyvar, kind_star, make_tyvar, type_assocty, type_from_tyvar, type_tyapp,
    unfixed_type_variable_error, Scheme, TyVar, Type, TypeNode,
};
use crate::constants::GENERATED_NAME_PREFIX;
use crate::elaboration::typecheck::Substitution;
use crate::error::Errors;
use crate::misc::{number_to_varname, Map, Set};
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
    /// what the definition hides, and an application on an opaque type variable takes the value
    /// that equality gives it.
    ///
    /// The reports name the constraints as the signature writes them. Rejected are:
    /// - a constraint that no flattened form expresses: a trait constraint on a type other than a
    ///   type variable or an associated type application, an equality on an associated type whose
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
    /// `[a : Iterator, #b : ToString, Item a = #b] a -> Option String`, and
    /// `[a : Iterator, b : Iterator, Item (Item a) = I64, Item a = Item b] a -> b` gives
    /// `[a : Iterator, b : Iterator, Item a = #c, Item #c = I64, Item b = #c] a -> b`.
    pub fn flattened(&self, trait_env: &TraitEnv) -> Result<Arc<Scheme>, Errors> {
        self.validate_written_constraints()?;
        let mut flattening = Flattening::new(self);
        let (predicates, equalities) = flattening.flatten(trait_env)?;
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

    /// The associated type application each type variable `flattened` made stands for, by the
    /// variable's name. Such a variable is one this scheme generalizes under a name the program
    /// cannot write and an equality gives as its value; the first such equality gives the
    /// application.
    pub fn named_applications(&self) -> Map<Name, Arc<TypeNode>> {
        let mut applications = Map::default();
        for eq in &self.equalities {
            let Type::TyVar(var) = &eq.value.ty else {
                continue;
            };
            if is_generated_tyvar(&var.name) && self.gen_vars.iter().any(|gv| gv.name == var.name)
            {
                applications
                    .entry(var.name.clone())
                    .or_insert_with(|| eq.lhs());
            }
        }
        applications
    }

    /// This scheme with each type variable `flattened` made replaced by the associated type
    /// application it stands for, and without the equalities that give those applications their
    /// variables: the form a report shows.
    ///
    /// # Examples
    /// `[a : Iterator, #b : ToString, Item a = #b] a -> Option String` gives
    /// `[a : Iterator, Item a : ToString] a -> Option String`, and
    /// `[a : Iterator, b : Iterator, Item a = #c, Item #c = I64, Item b = #c] a -> b` gives
    /// `[a : Iterator, b : Iterator, Item (Item a) = I64, Item b = Item a] a -> b`.
    pub fn unflattened(self: &Arc<Scheme>) -> Arc<Scheme> {
        let applications = self.named_applications();
        if applications.is_empty() {
            return self.clone();
        }
        let expansion = expansion_of(&applications);
        let gives_named_variable = |eq: &Equality| {
            matches!(&eq.value.ty, Type::TyVar(var)
                if applications.get(&var.name).is_some_and(|application| *application == eq.lhs()))
        };
        let gen_vars = self
            .gen_vars
            .iter()
            .filter(|var| !applications.contains_key(&var.name))
            .cloned()
            .collect();
        let predicates = self
            .predicates
            .iter()
            .map(|pred| {
                let mut pred = pred.clone();
                expansion.substitute_predicate(&mut pred);
                pred
            })
            .collect();
        let equalities = self
            .equalities
            .iter()
            .filter(|eq| !gives_named_variable(eq))
            .map(|eq| {
                let mut eq = eq.clone();
                expansion.substitute_equality(&mut eq);
                eq
            })
            .collect();
        Scheme::new_arc(
            gen_vars,
            self.kind_signs.clone(),
            predicates,
            equalities,
            expansion.substitute_type(&self.ty),
        )
    }

    /// Reject a constraint whose shape no flattened form can express, an equality that breaks the
    /// rules for opaque type variables, and a variable the signature leaves undetermined.
    fn validate_written_constraints(&self) -> Result<(), Errors> {
        for pred in &self.predicates {
            if !pred.ty.is_tyvar() && !matches!(pred.ty.ty, Type::AssocTy(..)) {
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
            if let Some(application) = ty.find_assoc_ty_on_other_than_tyvar() {
                return Err(Errors::from_msg_srcs(
                    format!(
                        "The associated type application `{}` is not allowed in a constraint: the \
                         first argument of an associated type there has to be a type variable or \
                         an associated type application.",
                        application.to_string()
                    ),
                    &[src],
                ));
            }
        }
        self.validate_opaque_equalities()?;
        self.validate_fixed_vars()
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
    /// scheme.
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
                let Type::TyVar(tv) = &arg.ty else {
                    return Err(extra_argument_error("must be type variables", eq));
                };
                if is_opaque_tyvar(&tv.name) {
                    return Err(extra_argument_error("must be type variables", eq));
                }
                param_set.insert(tv.name.clone());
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
        Ok(())
    }

    /// Reject a generalized variable or an opaque type variable that is not "fixed" in the sense of
    /// `Fixv` from the section "Well-formed programs" of "Associated Type Synonyms".
    ///
    /// A variable is fixed iff it appears outside of any associated type application, either in the
    /// main type or on the right-hand side of an equality constraint. A generalized variable that
    /// only appears under an associated type application (or only in a class predicate) would not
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
    /// The value, holding no associated type application apart from those on opaque type
    /// variables.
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
    /// The equalities make a type equal to a type containing it.
    Infinite,
}

/// The state of flattening the constraints of one scheme.
///
/// The variables made for applications are bound as the equalities make them equal to other types,
/// and the bindings are applied when an application is looked up and when the form is finished.
struct Flattening<'a> {
    /// The scheme as written.
    scheme: &'a Scheme,
    /// The equalities found so far, excluding those on opaque type variables.
    equalities: Vec<FlatEquality>,
    /// Each variable made for an application, with the application as the signature writes it.
    made_vars: Vec<(Arc<TyVar>, Arc<TypeNode>)>,
    /// The type each bound variable made for an application is equal to.
    bindings: Map<Name, Arc<TypeNode>>,
}

impl<'a> Flattening<'a> {
    fn new(scheme: &'a Scheme) -> Self {
        Flattening {
            scheme,
            equalities: vec![],
            made_vars: vec![],
            bindings: Map::default(),
        }
    }

    /// The flattened trait constraints and equalities.
    fn flatten(&mut self, trait_env: &TraitEnv) -> Result<(Vec<Predicate>, Vec<Equality>), Errors> {
        let scheme = self.scheme;
        for eq in &scheme.equalities {
            if eq.on_opaque_tyvar() {
                continue;
            }
            let args = eq
                .args
                .iter()
                .map(|arg| self.name_inside(arg, &eq.src))
                .collect();
            let application = type_assocty(eq.assoc_type.clone(), args);
            let value = self.name_inside(&eq.value, &eq.src);
            match self.flat_equality_index(&application) {
                Some(i) => {
                    let given = self.equalities[i].value.clone();
                    self.unify(&given, &value).map_err(|failure| {
                        self.unification_error(failure, &eq.lhs(), &given, &value, &[&eq.src])
                    })?;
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
            flat.ty = self.name_inside(&pred.ty, &pred.src);
            predicates.push(flat);
        }
        self.merge_equal_applications()?;

        for (pred, written) in predicates.iter_mut().zip(&scheme.predicates) {
            pred.ty = self.resolve(&pred.ty);
            if !pred.ty.is_tyvar() {
                return Err(Errors::from_msg_srcs(
                    format!(
                        "The trait constraint `{}` is not allowed, because the equality \
                         constraints make `{}` equal to `{}`, which is not a type variable.",
                        written.to_string(),
                        written.ty.to_string(),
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
            let Type::AssocTy(_, args) = &flat.application.ty else {
                unreachable!("an equality gives an associated type application a value")
            };
            let Type::AssocTy(_, written_args) = &flat.written.ty else {
                unreachable!("an equality gives an associated type application a value")
            };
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
            if !flat.value.is_assoc_ty_free() || !args.iter().all(|arg| arg.is_assoc_ty_free()) {
                return Err(Errors::from_msg_srcs(
                    format!(
                        "The associated type application `{}` is not allowed, because it involves \
                         an associated type of an opaque type that no equality constraint gives a \
                         type.",
                        flat.written.to_string(),
                    ),
                    &[&flat.src],
                ));
            }
        }
        self.validate_required_traits(&unique_predicates, trait_env)?;

        let mut equalities: Vec<Equality> = scheme
            .equalities
            .iter()
            .filter(|eq| eq.on_opaque_tyvar())
            .cloned()
            .collect();
        for flat in &self.equalities {
            let Type::AssocTy(assoc_type, args) = &flat.application.ty else {
                unreachable!("an equality gives an associated type application a value")
            };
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
    /// found for it (see `Flattening::name`).
    ///
    /// # Arguments
    /// * `src` — the constraint of the signature `ty` is written in.
    fn name_inside(&mut self, ty: &Arc<TypeNode>, src: &Option<Span>) -> Arc<TypeNode> {
        match &ty.ty {
            Type::TyVar(_) | Type::TyCon(_) => ty.clone(),
            Type::TyApp(fun, arg) => {
                type_tyapp(self.name_inside(fun, src), self.name_inside(arg, src))
            }
            Type::AssocTy(assoc_type, args) => {
                let args = args.iter().map(|arg| self.name_inside(arg, src)).collect();
                self.name(type_assocty(assoc_type.clone(), args), ty, src)
            }
        }
    }

    /// The value found for `application`, whose arguments hold no associated type application
    /// apart from those on opaque type variables.
    ///
    /// The value is that of an equality on the application, or of an equality on an opaque type
    /// variable that gives it one. Where neither gives it a value, a new variable is made as its
    /// value. An application whose first argument is a type other than a type variable stays as
    /// it is, and so does one on an opaque type variable: no variable chosen at a use site can
    /// stand for a type the signature hides.
    ///
    /// # Arguments
    /// * `written` — the application as the signature writes it.
    /// * `src` — the constraint of the signature the application is written in.
    fn name(
        &mut self,
        application: Arc<TypeNode>,
        written: &Arc<TypeNode>,
        src: &Option<Span>,
    ) -> Arc<TypeNode> {
        if let Some(i) = self.flat_equality_index(&application) {
            return self.equalities[i].value.clone();
        }
        if let Some(eq) = self
            .scheme
            .equalities
            .iter()
            .find(|eq| eq.on_opaque_tyvar() && eq.lhs() == application)
        {
            return eq.value.clone();
        }
        let Type::AssocTy(_, args) = &application.ty else {
            unreachable!("only an associated type application is named")
        };
        if args[0].is_opaque_tyvar() {
            return application;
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

    /// A new variable standing for the application `written`, named by `GENERATED_NAME_PREFIX` and
    /// a letter so that no variable of the scheme has its name.
    fn make_var(&mut self, written: &Arc<TypeNode>) -> Arc<TyVar> {
        let used: Set<Name> = self
            .scheme
            .all_vars()
            .into_iter()
            .chain(self.made_vars.iter().map(|(var, _)| var.clone()))
            .map(|var| var.name.clone())
            .collect();
        let name = (0..)
            .map(|number| format!("{}{}", GENERATED_NAME_PREFIX, number_to_varname(number)))
            .find(|name| !used.contains(name))
            .unwrap();
        let var = make_tyvar(&name, &kind_star());
        self.made_vars.push((var.clone(), written.clone()));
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
                eq.application = resolve(&self.bindings, &eq.application);
                eq.value = resolve(&self.bindings, &eq.value);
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
            self.unify(&kept_value, &removed.value).map_err(|failure| {
                self.unification_error(
                    failure,
                    &removed.written,
                    &kept_value,
                    &removed.value,
                    &[&self.equalities[i].src, &removed.src],
                )
            })?;
        }
    }

    /// Make `ty1` and `ty2` equal by binding the variables made for applications.
    fn unify(&mut self, ty1: &Arc<TypeNode>, ty2: &Arc<TypeNode>) -> Result<(), UnificationFailure> {
        let ty1 = self.resolve(ty1);
        let ty2 = self.resolve(ty2);
        if ty1 == ty2 {
            return Ok(());
        }
        for (var_side, other) in [(&ty1, &ty2), (&ty2, &ty1)] {
            if let Type::TyVar(tv) = &var_side.ty {
                if self.is_made_var(&tv.name) {
                    if other.free_vars_vec().iter().any(|v| v.name == tv.name) {
                        return Err(UnificationFailure::Infinite);
                    }
                    self.bindings.insert(tv.name.clone(), other.clone());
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

    /// The report that the equalities fail to give an application a single value.
    ///
    /// # Arguments
    /// * `written` — the application as the signature writes it.
    /// * `value1`, `value2` — the two values the equalities give the application.
    /// * `srcs` — the constraints that give the values.
    fn unification_error(
        &self,
        failure: UnificationFailure,
        written: &Arc<TypeNode>,
        value1: &Arc<TypeNode>,
        value2: &Arc<TypeNode>,
        srcs: &[&Option<Span>],
    ) -> Errors {
        let application = written.to_string();
        let value1 = self.written(&self.resolve(value1)).to_string();
        let value2 = self.written(&self.resolve(value2)).to_string();
        let msg = match failure {
            UnificationFailure::Conflict => format!(
                "The equality constraints make `{}` equal to both `{}` and `{}`.",
                application, value1, value2
            ),
            UnificationFailure::Infinite => format!(
                "The equality constraints make `{}` equal to `{}`, and so to a type containing \
                 itself.",
                application,
                if value1 == application { value2 } else { value1 },
            ),
        };
        Errors::from_msg_srcs(msg, srcs)
    }

    /// Reject an associated type application whose first argument is not assumed to implement the
    /// trait of the associated type.
    ///
    /// # Arguments
    /// * `predicates` — the flattened trait constraints.
    fn validate_required_traits(
        &self,
        predicates: &[Predicate],
        trait_env: &TraitEnv,
    ) -> Result<(), Errors> {
        let mut assumed = vec![];
        for pred in predicates {
            assumed.append(&mut pred.resolve_trait_aliases(&trait_env.aliases)?);
        }
        let opaque_equalities = self.scheme.equalities.iter().filter(|eq| eq.on_opaque_tyvar());
        for eq in opaque_equalities {
            let required = Predicate::make(eq.assoc_type.trait_id(), eq.args[0].clone());
            if !assumed.contains(&required) {
                return Err(not_assumed_error(&eq.to_string(), &required, &eq.src));
            }
        }
        for flat in &self.equalities {
            let Type::AssocTy(assoc_type, args) = &flat.application.ty else {
                unreachable!("an equality gives an associated type application a value")
            };
            let required = Predicate::make(assoc_type.trait_id(), args[0].clone());
            if assumed.contains(&required) {
                continue;
            }
            let mut written_required = required.clone();
            written_required.ty = self.written(&required.ty);
            return Err(match &flat.written_equality {
                Some(eq) => not_assumed_error(&eq.to_string(), &written_required, &flat.src),
                None => Errors::from_msg_srcs(
                    format!(
                        "The associated type application `{}` is invalid here because `{}` is not \
                         assumed.",
                        flat.written.to_string(),
                        written_required.to_string(),
                    ),
                    &[&flat.src],
                ),
            });
        }
        Ok(())
    }

    /// Whether `name` is a variable made for an application.
    fn is_made_var(&self, name: &Name) -> bool {
        self.made_vars.iter().any(|(var, _)| &var.name == name)
    }

    /// `ty` with the bindings applied.
    fn resolve(&self, ty: &Arc<TypeNode>) -> Arc<TypeNode> {
        resolve(&self.bindings, ty)
    }

    /// `ty` as the signature writes it: each variable made for an application replaced by that
    /// application.
    fn written(&self, ty: &Arc<TypeNode>) -> Arc<TypeNode> {
        match &ty.ty {
            Type::TyVar(tv) => match self.made_vars.iter().find(|(var, _)| var.name == tv.name) {
                Some((_, written)) => written.clone(),
                None => ty.clone(),
            },
            Type::TyCon(_) => ty.clone(),
            Type::TyApp(fun, arg) => type_tyapp(self.written(fun), self.written(arg)),
            Type::AssocTy(assoc_type, args) => type_assocty(
                assoc_type.clone(),
                args.iter().map(|arg| self.written(arg)).collect(),
            ),
        }
    }

    /// The variables made for applications that no binding replaces.
    fn unbound_made_vars(&self) -> Vec<Arc<TyVar>> {
        self.made_vars
            .iter()
            .filter(|(var, _)| !self.bindings.contains_key(&var.name))
            .map(|(var, _)| var.clone())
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

/// `ty` with each bound variable replaced by the type `bindings` gives it, as deep as the bindings
/// reach.
fn resolve(bindings: &Map<Name, Arc<TypeNode>>, ty: &Arc<TypeNode>) -> Arc<TypeNode> {
    match &ty.ty {
        Type::TyVar(tv) => match bindings.get(&tv.name) {
            Some(bound) => resolve(bindings, bound),
            None => ty.clone(),
        },
        Type::TyCon(_) => ty.clone(),
        Type::TyApp(fun, arg) => type_tyapp(resolve(bindings, fun), resolve(bindings, arg)),
        Type::AssocTy(assoc_type, args) => type_assocty(
            assoc_type.clone(),
            args.iter().map(|arg| resolve(bindings, arg)).collect(),
        ),
    }
}

/// The substitution that replaces each type variable of `applications` by the associated type
/// application it stands for, with the variables of `applications` inside that application
/// replaced in turn. A variable met again inside its own replacement stays there as it is.
///
/// # Examples
/// `{#a -> Item c, #b -> Item #a}` gives `{#a -> Item c, #b -> Item (Item c)}`.
pub fn expansion_of(applications: &Map<Name, Arc<TypeNode>>) -> Substitution {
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
