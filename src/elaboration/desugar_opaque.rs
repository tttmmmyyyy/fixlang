// Desugaring of opaque type variables in type signatures.
//
// Opaque types (written as `?name` in Fix) hide concrete return types behind generated TyCons.
// This module runs before type-checking. `desugar_opaque_types` first relates each implementation
// of a trait member to the member's declaration, reporting an implementation whose type signature
// disagrees with the declaration. It then moves each trait constraint on an associated type of an
// opaque type variable onto an opaque type variable of its own (`Item ?it : ToString` becomes
// `Item ?it = ?#app0, ?#app0 : ToString`, see `Scheme::with_opaque_applications_named`), and
// performs three steps. A report prints the TyCon of such a variable as the
// associated type it stands for (see `OpaqueApplicationForms`).
//
// === Simple global value example ===
//
// Input: `repeat : [?it : Iterator, Item ?it = a] a -> I64 -> ?it`
//
// Step 1: Generate TyCon `Std::repeat::?it` with kind `* -> *`, type args `[a]`.
//
// Step 2: Add global constraints:
//   QualPredScheme { gen_vars: [a], pred: ?it a : Iterator }
//   EqualityScheme { gen_vars: [a], eq: Item (?it a) = a }
//
// Step 3: Rewrite scheme and wrap definition:
//   repeat : a -> I64 -> ?it a
//   #wrap_opaque : [x : Iterator, Item x = a] (a -> I64 -> x) -> (a -> I64 -> ?it a)
//   repeat = #wrap_opaque(|x, n| range(0, n).map(|_| x))
//
// === Trait member example ===
//
// Input: trait `c : ToIter` with member
//   `to_iter : [?it : Iterator, Item ?it = Elem c] c -> ?it`
//
// Step 1: Generate TyCon `ToIter::to_iter::?it` with kind `* -> *`, type args `[c]`.
//   (The TyCon's type args are the trait's type variables, where those of a global value are the
//   other generalized variables of its scheme.)
//
// Step 2: Add global constraints:
//   QualPredScheme { gen_vars: [c], pred_constraints: [], pred: ?it c : Iterator }
//   EqualityScheme { gen_vars: [c], eq: Item (?it c) = Elem c }
//   Note: `pred_constraints` is empty (no `c : ToIter` condition) because `?it c` only
//   appears via `to_iter : [c : ToIter] c -> ?it c`, so `c : ToIter` is already guaranteed.
//
// Step 3: One #wrap_opaque is generated per method (shared across all impls):
//   to_iter : [c : ToIter] c -> ?it c
//   #wrap_opaque : [c : ToIter, x : Iterator, Item x = Elem c] (c -> x) -> (c -> ?it c)
//   Each impl wraps its definition independently:
//     impl Array a : ToIter { to_iter = #wrap_opaque(|arr| ArrayIterator { ... }); }
//   The OpaqueTyConResolution lhs is specialized per impl (e.g., `?it (Array a)`),
//   using a defn_to_impl substitution that maps `c -> Array a`.
//
// After type-checking, the concrete type behind `#wrap_opaque`'s domain variable is extracted
// (see `fill_opaque_concrete_types` in typecheck.rs), and a concrete type written in terms of the
// opaque TyCon it stands for is rejected (see `validate_opaque_types_are_acyclic`). During
// instantiation, `#wrap_opaque` applications are removed and opaque TyCons are replaced with
// concrete types (see `resolve_opaque_type_in_type`, `remove_opaque_wrapper_func`).

use crate::ast::equality::Equality;
use crate::ast::expr::{expr_app, expr_array_lit, expr_var, Expr, ExprNode};
use crate::ast::name::{FullName, Name, NameSpace};
use crate::ast::pattern::{Pattern, PatternNode};
use crate::ast::predicate::Predicate;
use crate::ast::program::{
    impl_signature_mismatch_error, GlobalValue, Program, SymbolExpr, TraitMemberImpl,
};
use crate::ast::qual_pred::{QualPred, QualPredScheme};
use crate::ast::traits::TraitEnv;
use crate::ast::types::{
    apply_tycon_args, apply_type_args, collect_free_vars, fresh_application_tyvar_name,
    is_application_tyvar,
    is_opaque_application_tyvar, is_opaque_tyvar, kind_arrow, make_tyvar, tycon, type_arrow,
    type_assocty, type_from_tyvar, type_tyapp, type_tycon, AssocType, Kind, OpaqueTyConResolution,
    Scheme, TyCon, TyConInfo, TyConVariant, TyVar, Type, TypeNode,
};
use crate::configuration::Configuration;
use crate::constants::{WRAP_OPAQUE_FUNC_NAME, WRAP_OPAQUE_TYVAR_PREFIX};
use crate::elaboration::typecheck::{
    Substitution, TypeCheckContext, UnifOrOtherErr, UnificationErr,
};
use crate::error::Errors;
use crate::graph::Graph;
use crate::misc::{insert_to_map_vec, number_to_varname, Map, Set};
use crate::parse::sourcefile::Span;
use std::sync::Arc;

/// Information about an opaque type variable in a scheme.
///
/// Example: for `repeat : [?it : Iterator, Item ?it = a] a -> I64 -> ?it` in module `Std`:
///   tyvar = ?it (kind *)
///   tycon = Std::repeat::?it
///   tycon_vars = [a]
///   tycon_kind = * -> *
struct OpaqueInfo {
    /// The opaque type variable.
    tyvar: Arc<TyVar>,
    /// The generated TyCon (e.g., `Std::repeat::?it`).
    tycon: Arc<TyCon>,
    /// Non-opaque gen_vars from the scheme; become the TyCon's type arguments.
    tycon_vars: Vec<Arc<TyVar>>,
    /// Kind of the TyCon (e.g., `* -> *` when there is one type argument of kind `*`).
    tycon_kind: Arc<Kind>,
}

/// For each opaque TyCon that stands for an opaque type variable made by
/// `Scheme::with_opaque_applications_named`, the associated type application the variable stands
/// for. A report prints that application in the TyCon's place, as the signature writes it.
pub struct OpaqueApplicationForms {
    /// For each such TyCon, by its name, the equality the desugaring gives the trait environment
    /// for it: the application on the left, and the TyCon applied to its type arguments on the
    /// right.
    equalities: Map<FullName, Equality>,
}

impl OpaqueApplicationForms {
    /// The forms read from the equalities `trait_env` assumes on opaque TyCons.
    pub fn new(trait_env: &TraitEnv) -> Self {
        let mut equalities = Map::default();
        for eq_scm in trait_env.opaque_eqs.values().flatten() {
            let eq = &eq_scm.equality;
            let Some(tycon) = eq.value.toplevel_tycon() else {
                continue;
            };
            if is_opaque_application_tyvar(&tycon.name.name) {
                let earlier = equalities.insert(tycon.name.clone(), eq.clone());
                assert!(
                    earlier.is_none(),
                    "two equalities give the opaque type `{}`",
                    tycon.name.to_string()
                );
            }
        }
        OpaqueApplicationForms { equalities }
    }

    /// Whether `ty` is the application of such a TyCon to its type arguments.
    pub fn stands_for_application(&self, ty: &Arc<TypeNode>) -> bool {
        self.application_of(ty).is_some()
    }

    /// The associated type application `ty` stands for, where `ty` is the application of such a
    /// TyCon to its type arguments.
    fn application_of(&self, ty: &Arc<TypeNode>) -> Option<Arc<TypeNode>> {
        let eq = self.equalities.get(&ty.toplevel_tycon()?.name)?;
        // A `ty` that applies the TyCon to fewer arguments than it takes, as the function part of
        // a `TyApp` does, matches nothing.
        let parameters = Substitution::matching_no_kind_check(&eq.value, ty, &[])?;
        Some(parameters.substitute_type(&eq.lhs()))
    }

    /// `ty` with each application of such a TyCon to its type arguments replaced, innermost first,
    /// by the associated type application it stands for.
    ///
    /// # Examples
    /// Where `Main::numbers::?#app0` stands for `Std::Iterator::Item Main::numbers::?it`,
    /// `Main::numbers::?#app0 -> Std::I64` gives `Std::Iterator::Item Main::numbers::?it -> Std::I64`.
    pub fn written(&self, ty: &Arc<TypeNode>) -> Arc<TypeNode> {
        if self.equalities.is_empty() {
            return ty.clone();
        }
        let ty = match &ty.ty {
            Type::TyVar(_) | Type::TyCon(_) => ty.clone(),
            Type::TyApp(fun, arg) => type_tyapp(self.written(fun), self.written(arg)),
            Type::AssocTy(assoc_type, args) => type_assocty(
                assoc_type.clone(),
                args.iter().map(|arg| self.written(arg)).collect(),
            ),
        };
        match self.application_of(&ty) {
            Some(application) => self.written(&application),
            None => ty,
        }
    }

    /// `scm` with its types as `written` gives them.
    pub fn written_scheme(&self, scm: &Arc<Scheme>) -> Arc<Scheme> {
        if self.equalities.is_empty() {
            return scm.clone();
        }
        let equalities = scm
            .equalities
            .iter()
            .map(|eq| Equality {
                assoc_type: eq.assoc_type.clone(),
                args: eq.args.iter().map(|arg| self.written(arg)).collect(),
                value: self.written(&eq.value),
                src: eq.src.clone(),
            })
            .collect();
        Scheme::new_arc(
            scm.gen_vars.clone(),
            scm.kind_signs.clone(),
            scm.predicates
                .iter()
                .map(|pred| pred.map_ty(|ty| self.written(ty)))
                .collect(),
            equalities,
            self.written(&scm.ty),
        )
    }

    /// `err` with its types as `written` gives them.
    pub fn written_unification_error(&self, err: &UnificationErr) -> UnificationErr {
        err.map_types(|ty| self.written(ty))
    }
}

/// The types the two schemes of one implementation of a trait member give the type variables of
/// the member's declaration, which the desugaring rewrites those schemes through.
struct ImplCorrespondence {
    /// The types `TraitMemberImpl::scm` gives them, in the names the implementation's signature
    /// writes.
    defn_to_impl: Substitution,
    /// The types `TraitMemberImpl::scm_via_defn` gives them.
    defn_to_via_defn: Substitution,
}

impl Program {
    /// For each trait member among `targets`, the types each of its implementations gives the type
    /// variables of the member's declaration, in the order of the implementations. An
    /// implementation whose type signature disagrees with the declaration is reported instead.
    ///
    /// The desugaring rewrites an implementation's schemes through these types, so they are read
    /// from the program before the desugaring changes it. The comparison of a signature with the
    /// declaration is made here for the same reason: the desugaring drops the constraints a
    /// signature puts on an opaque type variable, so `check_scheme_equivalent`, which compares the
    /// two during type-checking, would reach them with those constraints already gone.
    fn relate_opaque_member_impls(
        &self,
        targets: &[(FullName, Vec<OpaqueInfo>)],
        config: &Configuration,
    ) -> Result<Map<FullName, Vec<ImplCorrespondence>>, Errors> {
        // The context is built for the first member that has an opaque type, so that a program
        // having none pays nothing for this.
        let mut tc: Option<TypeCheckContext> = None;

        let mut errors = Errors::empty();
        let mut correspondences = Map::default();
        for (gv_name, opaque_infos) in targets {
            let gv = &self.global_values[gv_name];
            let SymbolExpr::Method(impls) = &gv.expr else {
                continue;
            };
            let tc = tc.get_or_insert_with(|| self.create_typechecker(config));
            let mut impl_correspondences = vec![];
            for impl_ in impls {
                let defn_to_via_defn = tc
                    .instance_substitution(
                        &gv.scm().with_opaque_applications_named(&tc.trait_env),
                        &impl_.scm_via_defn.with_opaque_applications_named(&tc.trait_env),
                    )
                    .expect(
                        "`TraitImpl::member_scheme_by_defn` builds the declaration with its type variables given types",
                    );
                match relate_impl_signature(
                    tc,
                    gv.scm(),
                    impl_,
                    &defn_to_via_defn,
                    opaque_infos,
                    &gv.decl_src,
                ) {
                    Ok(defn_to_impl) => impl_correspondences.push(ImplCorrespondence {
                        defn_to_impl,
                        defn_to_via_defn,
                    }),
                    Err(e) => errors.append(e),
                }
            }
            correspondences.insert(gv_name.clone(), impl_correspondences);
        }
        errors.to_result()?;
        Ok(correspondences)
    }

    /// Each global value whose type has opaque type variables, with the information the desugaring
    /// needs about each of those variables, the ones `Scheme::with_opaque_applications_named` makes
    /// included.
    ///
    /// The values come in the order of their names, so that what the desugaring registers and what
    /// a pass over them reports are in one order from one run to the next.
    fn global_values_with_opaque_types(&self) -> Vec<(FullName, Vec<OpaqueInfo>)> {
        let mut gv_names: Vec<&FullName> = self.global_values.keys().collect();
        gv_names.sort();

        let mut targets: Vec<(FullName, Vec<OpaqueInfo>)> = vec![];
        for gv_name in gv_names {
            let gv = &self.global_values[gv_name];
            let scm = gv.scm().with_opaque_applications_named(&self.trait_env);
            let opaque_infos = collect_opaque_infos(&scm, gv_name);
            if !opaque_infos.is_empty() {
                targets.push((gv_name.clone(), opaque_infos));
            }
        }
        targets
    }

    /// Desugar opaque type variables. See the module-level comment for an overview.
    ///
    /// Reports an implementation of a trait member whose type signature disagrees with the
    /// member's declaration, and leaves the program unchanged in that case.
    pub fn desugar_opaque_types(&mut self, config: &Configuration) -> Result<(), Errors> {
        let targets = self.global_values_with_opaque_types();
        let mut correspondences = self.relate_opaque_member_impls(&targets, config)?;
        self.name_opaque_applications();

        // Step 1 & 2: Register opaque TyCons and add constraints to TraitEnv.
        for (gv_name, opaque_infos) in &targets {
            let scm = self.global_values.get(gv_name).unwrap().scm().clone();

            for info in opaque_infos {
                self.register_opaque_tycon(info);
            }
            self.add_opaque_constraints(&scm, opaque_infos);
        }

        // Step 3: Rewrite type signatures and generate #wrap_opaque GlobalValues.
        for (gv_name, opaque_infos) in &targets {
            let gv = self.global_values.get(gv_name).unwrap();
            let scm = gv.scm().clone();
            let decl_src = gv.decl_src.clone();
            let new_scm = rewrite_scheme(&scm, opaque_infos);

            // Generate one #wrap_opaque per function/method.
            let wrap_name = FullName::new(&gv_name.to_namespace(), WRAP_OPAQUE_FUNC_NAME);
            let wrap_scm = build_wrap_scheme(&scm, &new_scm, opaque_infos);

            self.global_values.insert(
                wrap_name.clone(),
                GlobalValue::internal(wrap_scm, build_undefined_expr()),
            );

            // Rewrite the original global value's scheme and insert #wrap_opaque applications.
            let gv = self.global_values.get_mut(gv_name).unwrap();
            gv.set_scm(new_scm);
            match &mut gv.expr {
                SymbolExpr::Simple(te) => {
                    te.expr = wrap_with_opaque(&wrap_name, te.expr.clone());
                    te.opaque_types = build_opaque_resolutions(
                        opaque_infos,
                        &Substitution::default(),
                        &self.trait_env,
                        decl_src,
                    );
                }
                SymbolExpr::Method(impls) => {
                    let impl_correspondences = correspondences.remove(gv_name).unwrap();
                    assert_eq!(
                        impls.len(),
                        impl_correspondences.len(),
                        "`{}` has an implementation left unrelated to the declaration",
                        gv_name.to_string()
                    );
                    for (impl_, correspondence) in impls.iter_mut().zip(impl_correspondences) {
                        // `defn_to_impl` is written in the names of `impl_.scm`, the scheme this
                        // implementation is type-checked against. Those names fill in the rhs of an
                        // OpaqueTyConResolution, and the lhs is written in them too, so that
                        // `resolve_opaque_type_in_type` finds the resolution a type belongs to. A
                        // type annotation the user writes on the impl member is what names those
                        // variables.
                        //
                        // `defn_to_impl` gives the trait's type variable a type, because a member's
                        // type has to name it (see `TraitEnv::validate_structure`). One resolution
                        // per implementation follows from that: each lhs is the opaque type
                        // constructor applied to the type that implementation is for.
                        let ImplCorrespondence {
                            defn_to_impl,
                            defn_to_via_defn,
                        } = correspondence;

                        impl_.scm = rewrite_impl_scheme(&impl_.scm, &defn_to_impl, opaque_infos);
                        impl_.scm_via_defn = rewrite_impl_scheme(
                            &impl_.scm_via_defn,
                            &defn_to_via_defn,
                            opaque_infos,
                        );
                        impl_.expr.expr = wrap_with_opaque(&wrap_name, impl_.expr.expr.clone());
                        impl_.expr.opaque_types = build_opaque_resolutions(
                            opaque_infos,
                            &defn_to_impl,
                            &self.trait_env,
                            impl_.first_lhs_src(),
                        );
                    }
                }
            }
        }
        Ok(())
    }

    /// Rewrite the scheme of each global value and of each implementation of a trait member by
    /// `Scheme::with_opaque_applications_named`, so that an opaque type variable stands for each
    /// associated type of an opaque type that a trait constraint is on, and gets a TyCon of its own
    /// like any opaque type variable the signature writes.
    fn name_opaque_applications(&mut self) {
        let trait_env = &self.trait_env;
        for gv in self.global_values.values_mut() {
            let named = gv.scm().with_opaque_applications_named(trait_env);
            gv.set_scm(named);
            if let SymbolExpr::Method(impls) = &mut gv.expr {
                for impl_ in impls {
                    impl_.scm = impl_.scm.with_opaque_applications_named(trait_env);
                    impl_.scm_via_defn =
                        impl_.scm_via_defn.with_opaque_applications_named(trait_env);
                }
            }
        }
    }

    /// Add the TyCon that stands for an opaque type variable to the type environment, taking the
    /// scheme's other generalized variables as its type arguments.
    ///
    /// That same list is what a resolution's left hand side applies the TyCon to, so the arity
    /// `opaque_tycon_arity` reads there and the one counted here are one number.
    fn register_opaque_tycon(&mut self, info: &OpaqueInfo) {
        let ti = TyConInfo {
            punched_from: None,
            kind: info.tycon_kind.clone(),
            variant: TyConVariant::Opaque,
            is_unbox: false,
            tyvars: info.tycon_vars.clone(),
            fields: vec![],
            source: None,
            document: None,
        };
        let mut new_tycons = Map::default();
        new_tycons.insert(info.tycon.as_ref().clone(), ti);
        self.type_env.add_tycons(new_tycons);
    }

    /// Give the trait environment the constraints the opaque type variables of `scm` carry, written
    /// in terms of the TyCons that stand for them: `?it : Iterator` becomes `?it a : Iterator`, and
    /// `Item ?it = a` becomes `Item (?it a) = a`.
    ///
    /// The type checker proves a constraint on an opaque type from these, at a use site where the
    /// concrete type behind it stays hidden.
    fn add_opaque_constraints(&mut self, scm: &Arc<Scheme>, opaque_infos: &[OpaqueInfo]) {
        // Build a combined substitution mapping ALL opaque tyvars to their TyCons.
        // This is needed for equalities that reference multiple opaque types,
        // e.g., `Item ?it = ?e` where both `?it` and `?e` are opaque.
        let mut all_opaque_sub = Substitution::default();
        for info in opaque_infos {
            let sub = info.tyvar_to_tycon_substitution();
            assert!(all_opaque_sub.merge(&sub));
        }

        for info in opaque_infos {
            let sub = info.tyvar_to_tycon_substitution();

            // Extract opaque-related predicates.
            // Resolve trait aliases (e.g., `Additive` -> `Add` + `Zero`) so that
            // each constituent trait is stored separately in `opaque_preds`.
            // The resolution succeeds here: a predicate naming an unknown trait is reported by
            // `TraitEnv::validate_structure`, and a circular alias by
            // `TraitAliasEnv::resolve_alias`, both of which run before this.
            for pred in &scm.predicates {
                if !pred.on_tyvar(&info.tyvar.name) {
                    continue;
                }
                let resolved = pred
                    .resolve_trait_aliases(&self.trait_env.aliases)
                    .unwrap_or_else(|_| {
                        unreachable!(
                            "the trait aliases of the constraint `{}` are resolved before this",
                            pred.to_string()
                        )
                    });
                for resolved_pred in resolved {
                    let mut new_pred = resolved_pred;
                    sub.substitute_predicate(&mut new_pred);
                    let qps = QualPredScheme {
                        gen_vars: info.tycon_vars.clone(),
                        qual_pred: QualPred {
                            pred_constraints: vec![],
                            eq_constraints: vec![],
                            kind_constraints: vec![],
                            predicate: new_pred,
                        },
                    };
                    let trait_id = qps.qual_pred.predicate.trait_id.clone();
                    insert_to_map_vec(&mut self.trait_env.opaque_preds, &trait_id, qps);
                }
            }

            // Extract opaque-related equalities.
            // Use the combined substitution so that all opaque tyvars (including
            // those on the RHS) are replaced with their TyCons.
            for eq in &scm.equalities {
                if !eq.on_tyvar(&info.tyvar.name) {
                    continue;
                }
                let mut new_eq = eq.clone();
                all_opaque_sub.substitute_equality(&mut new_eq);
                let eq_scm = new_eq.generalize();
                insert_to_map_vec(&mut self.trait_env.opaque_eqs, &new_eq.assoc_type, eq_scm);
            }
        }
    }

    /// `scheme`, a scheme inferred in this program, written as a type signature writes it.
    ///
    /// Each opaque TyCon of another value that stands in it applied to its arguments is replaced by
    /// an opaque type variable, named `?a`, `?b`, ... in the order the applications are met, and
    /// carrying the constraints the TyCon carries. An opaque TyCon those constraints bring in is
    /// replaced in the same way, and an associated type of an opaque TyCon application is replaced
    /// by the type those constraints give it. The constraints on a variable replacing an opaque
    /// TyCon that stands for an associated type (see `OpaqueApplicationForms`) are then written on
    /// that associated type, as the signature that made the TyCon writes them, where the scheme
    /// says nothing else of the variable (see `fold_opaque_applications` for the condition). A
    /// generalized variable that appears only in the arguments of a replaced application is
    /// dropped.
    ///
    /// # Examples
    /// `Std::Iterator::range::?it` gives `[?a : Std::Iterator, Std::Iterator::Item ?a = Std::I64] ?a`,
    /// and `Main::numbers::?it` of `numbers : [?it : Iterator, Item ?it : ToString] I64 -> ?it`
    /// gives `[?a : Std::Iterator, Std::Iterator::Item ?a : Std::ToString] ?a`.
    pub fn scheme_to_declare(&self, scheme: &Scheme) -> Arc<Scheme> {
        let mut replacement = OpaqueReplacement {
            program: self,
            replaced: vec![],
        };
        let ty = replacement.replace(&scheme.ty);
        let mut predicates = scheme.predicates.clone();
        for pred in &mut predicates {
            pred.ty = replacement.replace(&pred.ty);
        }
        let mut equalities = scheme.equalities.clone();
        for eq in &mut equalities {
            replacement.replace_in_equality(eq);
        }
        // The constraints of a replaced application can replace more, so the list grows as it is
        // read.
        let mut next = 0;
        while let Some((application, var)) = replacement.replaced.get(next).cloned() {
            next += 1;
            let var_ty = type_from_tyvar(var);
            for qps in self.trait_env.opaque_preds.values().flatten() {
                let pred = &qps.qual_pred.predicate;
                let Some(s) = Substitution::matching_no_kind_check(&pred.ty, &application, &[])
                else {
                    continue;
                };
                let mut pred = pred.clone();
                s.substitute_predicate(&mut pred);
                pred.ty = var_ty.clone();
                pred.src = None;
                pred.trait_src = None;
                predicates.push(pred);
            }
            for eq_scm in self.trait_env.opaque_eqs.values().flatten() {
                let eq = &eq_scm.equality;
                let Some(s) = Substitution::matching_no_kind_check(&eq.args[0], &application, &[])
                else {
                    continue;
                };
                let mut eq = eq.clone();
                s.substitute_equality(&mut eq);
                eq.args[0] = var_ty.clone();
                eq.src = None;
                replacement.replace_in_equality(&mut eq);
                equalities.push(eq);
            }
        }
        let opaque_forms = OpaqueApplicationForms::new(&self.trait_env);
        let foldable: Vec<Name> = replacement
            .replaced
            .iter()
            .filter(|(application, _)| opaque_forms.stands_for_application(application))
            .map(|(_, var)| var.name.clone())
            .collect();
        fold_opaque_applications(&foldable, &mut predicates, &mut equalities, &ty);
        // Drop the generalized variables, and their kind signatures, that appeared only in the
        // arguments of a replaced application.
        let remaining = collect_free_vars(&predicates, &equalities, &ty);
        let remains = |name: &Name| remaining.iter().any(|var| &var.name == name);
        let gen_vars = scheme
            .gen_vars
            .iter()
            .filter(|var| remains(&var.name))
            .cloned()
            .collect();
        let kind_signs = scheme
            .kind_signs
            .iter()
            .filter(|sign| remains(&sign.tyvar))
            .cloned()
            .collect();
        Scheme::new_arc(gen_vars, kind_signs, predicates, equalities, ty)
    }

    /// Rejects an opaque type whose concrete type is written in terms of that opaque type itself.
    ///
    /// Type-checking writes the concrete type it found for an opaque TyCon into `self.opaque_types`,
    /// and instantiation puts that type in the TyCon's place (`resolve_opaque_type_in_type`),
    /// repeating while the result is again an opaque TyCon so that a chain of opaque types is
    /// followed to its end. A concrete type that leads, along such a chain, back to the resolution
    /// it came from is the type of no value, and the replacement would never terminate.
    ///
    /// Only the concrete types filled in so far are read, so a run that checks part of the program
    /// reports the cycles lying within that part.
    pub fn validate_opaque_types_are_acyclic(&self, tc: &TypeCheckContext) -> Result<(), Errors> {
        // One node per resolution: an opaque TyCon of a trait member has one resolution per
        // implementation, and which of them applies is decided by the lhs, so a chain that leaves
        // one implementation for another is a chain between two nodes of one TyCon name.
        let mut tycon_names: Vec<&FullName> = self.opaque_types.keys().collect();
        tycon_names.sort();
        let mut resolutions: Vec<&OpaqueTyConResolution> = vec![];
        let mut nodes_of_tycon: Map<&FullName, Vec<usize>> = Map::default();
        for tycon_name in tycon_names {
            for resolution in &self.opaque_types[tycon_name] {
                nodes_of_tycon
                    .entry(tycon_name)
                    .or_default()
                    .push(resolutions.len());
                resolutions.push(resolution);
            }
        }

        // An edge runs to every resolution that could replace an opaque TyCon of the concrete type.
        let mut tc = tc.clone();
        let mut edges: Vec<Vec<usize>> = vec![vec![]; resolutions.len()];
        for (from, resolution) in resolutions.iter().enumerate() {
            let Some(rhs) = &resolution.rhs else {
                continue;
            };
            for application in collect_opaque_applications(rhs, &self.opaque_types) {
                for to in &nodes_of_tycon[&application.tycon_name] {
                    if application.can_be_resolved_by(&mut tc, &resolutions[*to].lhs)? {
                        edges[from].push(*to);
                    }
                }
            }
        }

        // Every resolution of a cycle determines the others and none of them a type, so the
        // strongly connected component is what the report is about. A component of one resolution
        // is a cycle when that resolution's concrete type is written in terms of itself.
        let graph = Graph::new_with_edges(resolutions, edges);
        let mut errors = Errors::empty();
        let opaque_forms = OpaqueApplicationForms::new(&self.trait_env);
        // Each cycle is reported before the cycles it reaches.
        for component in graph.components_dependencies_first().iter().rev() {
            if graph.is_cycle(component) {
                errors.append(opaque_cycle_error(&graph, component, &opaque_forms));
            }
        }
        errors.to_result()
    }
}

/// The types the scheme of `impl_` gives the type variables of its trait member's declaration. A
/// type signature `impl_` writes that disagrees with the declaration is reported instead.
///
/// # Arguments
/// * `defn_scm` — the type of the member as the trait declares it, in the declaration's own names:
///   `[c : ToIter] c -> ?it`.
/// * `defn_to_via_defn` — the types `impl_.scm_via_defn` gives the type variables of `defn_scm`.
/// * `opaque_infos` — the opaque type variables of the declaration.
/// * `decl_src` — where the trait declares the member.
fn relate_impl_signature(
    tc: &TypeCheckContext,
    defn_scm: &Arc<Scheme>,
    impl_: &TraitMemberImpl,
    defn_to_via_defn: &Substitution,
    opaque_infos: &[OpaqueInfo],
    decl_src: &Option<Span>,
) -> Result<Substitution, Errors> {
    let impl_src = impl_.first_lhs_src();

    let via_defn_to_impl = via_defn_to_impl_if_agreeing(tc, impl_)?;
    let signatures_agree = via_defn_to_impl.is_some();

    // The desugaring reads the signature as the declared type with its type variables given types.
    // An implementation that writes no signature is given the type built that way, so a type that
    // has no such reading comes from a signature the implementation writes.
    let Some(type_match) = Substitution::matching_no_kind_check(&defn_scm.ty, &impl_.scm.ty, &[])
    else {
        // The report says which of the two this signature is: one that describes values other than
        // the declaration's, or one that describes the same values in another shape.
        return Err(if signatures_agree {
            signature_shape_error(&impl_.scm, &impl_.scm_via_defn, &impl_src, decl_src)
        } else {
            impl_signature_mismatch_error(&impl_.scm, &impl_.scm_via_defn, &impl_src, decl_src)
        });
    };

    // Each opaque type of the declaration is written as an opaque type variable of the signature's
    // own: the desugaring gives each opaque type of the declaration a TyCon of its own, which
    // stands for one type this implementation returns.
    let validate_written_type = |info: &OpaqueInfo, written: &Arc<TypeNode>| {
        if written.is_opaque_tyvar() {
            Ok(())
        } else {
            Err(non_opaque_type_for_opaque_type_error(
                &info.tyvar,
                written,
                &impl_src,
                decl_src,
            ))
        }
    };
    // The opaque types the type writes are checked first, since a concrete type written for one is
    // reported better by what it is than as a disagreement.
    for info in opaque_infos {
        if let Some(written) = type_match.replacement_of(&info.tyvar.name) {
            validate_written_type(info, written)?;
        }
    }

    let Some(via_defn_to_impl) = via_defn_to_impl else {
        return Err(impl_signature_mismatch_error(
            &impl_.scm,
            &impl_.scm_via_defn,
            &impl_src,
            decl_src,
        ));
    };

    // A signature that agrees with the declaration gives a type to each type variable of the
    // declaration. One the declaration writes in its constraints alone gets its type through the
    // constraints.
    let defn_to_impl = defn_to_via_defn.followed_by(&via_defn_to_impl);
    for info in opaque_infos {
        let written = defn_to_impl.substitute_type(&type_from_tyvar(info.tyvar.clone()));
        validate_written_type(info, &written)?;
    }
    Ok(defn_to_impl)
}

/// The types the scheme of `impl_` gives the type variables of `impl_.scm_via_defn`, where the type
/// signature `impl_` writes describes the same values as the declaration of its trait member;
/// `None` where it describes other values.
///
/// The opaque types stand for themselves in that comparison: what one of them hides is the
/// implementation's choice, and the signature only restates what the declaration says about it, so
/// a constraint on one has to agree with the declaration's. Each opaque type of the declaration is
/// compared under the name the signature writes in its place, so a signature may name them as it
/// likes, but may not write one opaque type for two of the declaration. Both schemes are compared
/// as `Scheme::with_opaque_applications_named` gives them, so a trait constraint on an associated
/// type of an opaque type agrees with the same constraint written on an opaque type that an
/// equality gives the associated type.
fn via_defn_to_impl_if_agreeing(
    tc: &TypeCheckContext,
    impl_: &TraitMemberImpl,
) -> Result<Option<Substitution>, Errors> {
    let scm = impl_.scm.with_opaque_applications_named(&tc.trait_env);
    let scm_via_defn = impl_
        .scm_via_defn
        .with_opaque_applications_named(&tc.trait_env);
    let Some(via_defn_to_impl) = tc.instance_substitution(&scm_via_defn, &scm) else {
        return Ok(None);
    };
    let mut renaming = Substitution::default();
    let mut renamed_to: Vec<Name> = vec![];
    for tv in &scm_via_defn.opaque_vars() {
        // An opaque type variable for which the signature writes a type other than an opaque type
        // variable keeps its own name, and the comparison below then finds the two schemes apart.
        let written = via_defn_to_impl
            .replacement_of(&tv.name)
            .unwrap_or_else(|| {
                panic!(
                    "the opaque type variable `{}` of a declaration is given no type",
                    tv.name
                )
            });
        let Type::TyVar(written_tv) = &written.ty else {
            continue;
        };
        if !is_opaque_tyvar(&written_tv.name) {
            continue;
        }
        if renamed_to.contains(&written_tv.name) {
            return Ok(None);
        }
        renamed_to.push(written_tv.name.clone());
        assert!(renaming.merge(&Substitution::single(&tv.name, written.clone())));
    }
    let renamed_via_defn = renaming.substitute_scheme(&scm_via_defn);

    let mut opaque_tyvars = scm.opaque_vars();
    opaque_tyvars.extend(renamed_via_defn.opaque_vars());
    let agrees = UnifOrOtherErr::extract_others(tc.check_scheme_equivalent(
        &scm,
        &renamed_via_defn,
        &opaque_tyvars,
    ))?
    .is_ok();
    Ok(agrees.then_some(via_defn_to_impl))
}

/// The error reported where the type a signature writes is not the type of the declaration with its
/// type variables replaced. A member whose type has an opaque type asks that of its
/// implementations.
///
/// The type `Expected` names is the declaration's at the type the trait is implemented for, so it
/// is the type to write here, up to the names of its type variables.
fn signature_shape_error(
    scm: &Arc<Scheme>,
    scm_via_defn: &Arc<Scheme>,
    impl_src: &Option<Span>,
    decl_src: &Option<Span>,
) -> Errors {
    Errors::from_msg_srcs(
        format!(
            "Type signature in implementation is not the type of the trait definition with its type variables replaced.\n\
             Expected: `{}`\n\
             Found: `{}`\n\
             HINT: write the expected type, renaming its type variables as you like, or leave the type signature out.\n\
             NOTE: a member whose type has an opaque type asks this of the signature an implementation writes for it, down to an associated type application written as the definition writes it.",
            scm_via_defn.ty.to_string(),
            scm.ty.to_string(),
        ),
        &[impl_src, decl_src],
    )
}

/// The error reported where a signature writes a type of its own in the place the declaration
/// writes an opaque type.
fn non_opaque_type_for_opaque_type_error(
    opaque_var: &Arc<TyVar>,
    written: &Arc<TypeNode>,
    impl_src: &Option<Span>,
    decl_src: &Option<Span>,
) -> Errors {
    Errors::from_msg_srcs(
        format!(
            "Type signature in implementation writes `{}` where the trait definition writes the opaque type `{}`.\n\
             HINT: write an opaque type variable here too, which the compiler resolves to the type this implementation's body returns.",
            written.to_string(),
            opaque_var.name,
        ),
        &[&source_of_type_or(written, impl_src), decl_src],
    )
}

/// Where a diagnostic about `ty` points: at the type as it is written, and at `fallback` where the
/// type carries no location.
fn source_of_type_or(ty: &Arc<TypeNode>, fallback: &Option<Span>) -> Option<Span> {
    ty.get_source().clone().or_else(|| fallback.clone())
}

/// The error reported for `cycle_nodes`, the resolutions of one cycle: each one's concrete type is
/// written in terms of another of them, so none of them names a type.
///
/// # Arguments
/// * `opaque_forms` — prints an opaque type the compiler made for an associated type as that
///   associated type.
fn opaque_cycle_error(
    graph: &Graph<&OpaqueTyConResolution>,
    cycle_nodes: &[usize],
    opaque_forms: &OpaqueApplicationForms,
) -> Errors {
    let name_of = |node: usize| opaque_forms.written(&graph.get(node).lhs).to_string();
    let msg = if cycle_nodes.len() == 1 {
        format!(
            "The concrete type of the opaque type `{}` cannot be determined, because the definition gives it a type which contains that opaque type itself.",
            name_of(cycle_nodes[0]),
        )
    } else {
        let opaque_type_names = cycle_nodes
            .iter()
            .map(|node| format!("`{}`", name_of(*node)))
            .collect::<Vec<_>>()
            .join(", ");
        format!(
            "The concrete types of the opaque types {} cannot be determined, because they are written in terms of each other.",
            opaque_type_names,
        )
    };
    let srcs: Vec<&Option<Span>> = cycle_nodes
        .iter()
        .map(|node| &graph.get(*node).src)
        .collect();
    Errors::from_msg_srcs(msg, &srcs)
}

/// An opaque TyCon as it appears in a type, applied to the arguments its resolutions take.
struct OpaqueApplication {
    /// The name of the opaque TyCon standing at the head of this application.
    tycon_name: FullName,
    /// The TyCon applied to the arguments it takes.
    applied_type: Arc<TypeNode>,
}

impl OpaqueApplication {
    /// Whether the resolution whose left hand side is `lhs` could be the one that replaces this
    /// application.
    ///
    /// Instantiation reaches the application with its type variables already substituted and
    /// matches what it holds then against `lhs` (see `resolve_opaque_type_in_type`), so the
    /// resolution can replace it exactly when some instance of the application is an instance of
    /// `lhs`. The application's type variables are renamed apart first: it and `lhs` are written in
    /// two schemes of their own, and a name they happen to share would otherwise tie them to one
    /// type.
    fn can_be_resolved_by(
        &self,
        tc: &mut TypeCheckContext,
        lhs: &Arc<TypeNode>,
    ) -> Result<bool, Errors> {
        let applied_type = tc.instantiate_type(&self.applied_type);
        tc.are_unifiable(&applied_type, lhs)
    }
}

/// Collect the applications of opaque TyCons in `ty`, at every depth.
fn collect_opaque_applications(
    ty: &Arc<TypeNode>,
    opaque_resolutions: &Map<FullName, Vec<OpaqueTyConResolution>>,
) -> Vec<OpaqueApplication> {
    let mut applications = vec![];
    collect_opaque_applications_inner(ty, opaque_resolutions, &mut applications);
    applications
}

/// Appends to `applications` every application of an opaque TyCon met while walking `ty`,
/// descending into the type arguments of one so that an opaque TyCon standing inside another is
/// collected as well.
fn collect_opaque_applications_inner(
    ty: &Arc<TypeNode>,
    opaque_resolutions: &Map<FullName, Vec<OpaqueTyConResolution>>,
    applications: &mut Vec<OpaqueApplication>,
) {
    if let Some(tycon) = ty.toplevel_tycon() {
        if let Some(resolutions) = opaque_resolutions.get(&tycon.name) {
            let arity = opaque_tycon_arity(resolutions);
            let args = ty.collect_type_arguments();
            // `TypeCheckContext::unify` binds a type variable to an opaque TyCon only when the
            // TyCon carries every argument it takes
            // (`TypeCheckContext::check_opaque_application_split`), so one short of its arguments
            // never reaches here — the same invariant `resolve_opaque_type_in_type` asserts.
            assert!(
                args.len() >= arity,
                "Opaque tycon `{}` expects arity {} but only {} args applied",
                tycon.name.to_string(),
                arity,
                args.len()
            );
            applications.push(OpaqueApplication {
                tycon_name: tycon.name.clone(),
                applied_type: apply_tycon_args(&tycon, &args[..arity]),
            });
            // The arguments are types of their own; the TyCon they are applied to is this
            // application and is covered by the entry just pushed.
            for arg in args {
                collect_opaque_applications_inner(&arg, opaque_resolutions, applications);
            }
            return;
        }
    }
    match &ty.ty {
        Type::TyVar(_) | Type::TyCon(_) => {}
        Type::TyApp(tyfun, arg) => {
            collect_opaque_applications_inner(tyfun, opaque_resolutions, applications);
            collect_opaque_applications_inner(arg, opaque_resolutions, applications);
        }
        Type::AssocTy(_, args) => {
            for arg in args {
                collect_opaque_applications_inner(arg, opaque_resolutions, applications);
            }
        }
    }
}

/// How many arguments the opaque TyCon these resolutions resolve takes.
///
/// Read off a resolution's left hand side, which `build_opaque_resolutions` writes as the TyCon
/// applied to `OpaqueInfo::tycon_vars`. `Program::register_opaque_tycon` puts that same list in the
/// type environment as `TyConInfo::tyvars`, which is what
/// `TypeCheckContext::check_opaque_application_split` counts, so the two answers agree by
/// construction.
fn opaque_tycon_arity(resolutions: &[OpaqueTyConResolution]) -> usize {
    resolutions[0].lhs.collect_type_arguments().len()
}

/// Collect OpaqueInfo for each opaque type variable in the scheme.
///
/// Example: `Std::repeat` with scheme `[?it : Iterator, Item ?it = a] a -> I64 -> ?it`
/// yields one OpaqueInfo with tycon `Std::repeat::?it`, tycon_vars `[a]`, tycon_kind `* -> *`.
fn collect_opaque_infos(scm: &Arc<Scheme>, gv_name: &FullName) -> Vec<OpaqueInfo> {
    let opaque_vars = scm.opaque_vars();

    // Non-opaque gen_vars become the TyCon's type arguments.
    let gen_vars = scm.gen_vars.clone();

    opaque_vars
        .into_iter()
        .map(|opaque_var| {
            // TyCon kind: gen_var kinds → opaque tyvar kind.
            // E.g., for gen_vars [a : *] and opaque tyvar ?it : *, the TyCon kind is * -> *.
            let mut tycon_kind: Arc<Kind> = opaque_var.kind.clone();
            for gen_var in gen_vars.iter().rev() {
                tycon_kind = kind_arrow(gen_var.kind.clone(), tycon_kind);
            }
            let tycon_name = FullName::new(&gv_name.to_namespace(), &opaque_var.name);
            OpaqueInfo {
                tyvar: opaque_var.clone(),
                tycon: tycon(tycon_name),
                tycon_vars: gen_vars.clone(),
                tycon_kind,
            }
        })
        .collect()
}

impl OpaqueInfo {
    /// Build the TyCon applied to its type arguments.
    /// Example: for tycon `Std::repeat::?it` and tycon_vars `[a]`, returns `?it a`.
    fn opaque_tycon_applied(&self) -> Arc<TypeNode> {
        let args: Vec<Arc<TypeNode>> = self
            .tycon_vars
            .iter()
            .map(|tycon_var| type_from_tyvar(tycon_var.clone()))
            .collect();
        apply_tycon_args(&self.tycon, &args)
    }

    /// Build a substitution mapping the opaque TyVar to the TyCon application.
    /// Example: `?it` -> `?it a` (where `?it` on the right is the TyCon).
    fn tyvar_to_tycon_substitution(&self) -> Substitution {
        Substitution::single(&self.tyvar.name, self.opaque_tycon_applied())
    }
}

/// Build OpaqueTyConResolution entries with the correct lhs and rhs = None.
/// The rhs is filled in later by type-checking (see `fill_opaque_concrete_types`).
///
/// `defn_to_impl` maps trait-definition type variables to impl-specific types.
/// For non-method values, pass `Substitution::default()` (identity).
///
/// `src` is the source of the definition whose type-checking fills in the rhs.
///
/// The lhs is the pattern `resolve_opaque_type_in_type` matches a type against, and that match
/// compares an associated type application only as written. So each associated type application
/// `defn_to_impl` puts into the lhs is replaced by a new type variable. Each variable of such an
/// application also appears in the lhs outside it, so the rest of the lhs determines the application.
///
/// Example (simple): for `repeat`, lhs = `?it a`.
/// Example (method): for `impl Array a : ToIter`, defn_to_impl maps `c -> Array a`,
/// so lhs = `?it (Array a)`. Where `defn_to_impl` maps `c -> I64, d -> d, e -> Item d`, lhs =
/// `?it I64 d #app0`.
fn build_opaque_resolutions(
    opaque_infos: &[OpaqueInfo],
    defn_to_impl: &Substitution,
    trait_env: &TraitEnv,
    src: Option<Span>,
) -> Map<FullName, Vec<OpaqueTyConResolution>> {
    let mut resolutions_by_tycon_name: Map<FullName, Vec<OpaqueTyConResolution>> = Map::default();
    for info in opaque_infos {
        let lhs = defn_to_impl.substitute_type(&info.opaque_tycon_applied());
        let mut used: Set<Name> = lhs.free_vars_vec().iter().map(|v| v.name.clone()).collect();
        let mut applications = vec![];
        let lhs = replace_assoc_ty_applications(&lhs, trait_env, &mut used, &mut applications);
        let lhs_vars = lhs.free_vars_vec();
        for application in &applications {
            for var in application.free_vars_vec() {
                assert!(
                    lhs_vars.iter().any(|v| v.name == var.name),
                    "the variable `{}` of `{}` stands in the lhs of a resolution only inside it",
                    var.name,
                    application.to_string()
                );
            }
        }
        resolutions_by_tycon_name
            .entry(info.tycon.name.clone())
            .or_default()
            .push(OpaqueTyConResolution {
                lhs,
                rhs: None,
                equalities: vec![],
                src: src.clone(),
            });
    }
    resolutions_by_tycon_name
}

/// `ty` with each outermost associated type application in it replaced by a new type variable of
/// the application's kind. Each new name is chosen apart from `used` and then added to it, and each
/// replaced application is appended to `applications`.
fn replace_assoc_ty_applications(
    ty: &Arc<TypeNode>,
    trait_env: &TraitEnv,
    used: &mut Set<Name>,
    applications: &mut Vec<Arc<TypeNode>>,
) -> Arc<TypeNode> {
    match &ty.ty {
        Type::TyVar(_) | Type::TyCon(_) => ty.clone(),
        Type::TyApp(fun, arg) => type_tyapp(
            replace_assoc_ty_applications(fun, trait_env, used, applications),
            replace_assoc_ty_applications(arg, trait_env, used, applications),
        ),
        Type::AssocTy(assoc_type, _) => {
            let name = fresh_application_tyvar_name(used);
            used.insert(name.clone());
            applications.push(ty.clone());
            type_from_tyvar(make_tyvar(
                &name,
                &trait_env.assoc_type_value_kind(assoc_type),
            ))
        }
    }
}

/// Apply a substitution to a scheme's type and remove predicates/equalities on opaque TyVars.
fn apply_opaque_substitution(scm: &Arc<Scheme>, sub: &Substitution) -> Arc<Scheme> {
    let new_ty = sub.substitute_type(&scm.ty);

    let new_preds: Vec<Predicate> = scm
        .predicates
        .iter()
        .filter(|p| !p.on_opaque_tyvar())
        .cloned()
        .collect();

    let new_eqs: Vec<Equality> = scm
        .equalities
        .iter()
        .filter(|eq| !eq.on_opaque_tyvar())
        .cloned()
        .collect();

    Scheme::new_arc(
        scm.gen_vars.clone(),
        scm.kind_signs.clone(),
        new_preds,
        new_eqs,
        new_ty,
    )
}

/// Rewrite a scheme: replace opaque TyVars with TyCon applications and remove opaque constraints.
///
/// Example: `[?it : Iterator, Item ?it = a] a -> I64 -> ?it`
/// becomes `a -> I64 -> ?it a` (where `?it` is now a TyCon, and opaque constraints are removed).
fn rewrite_scheme(scm: &Arc<Scheme>, opaque_infos: &[OpaqueInfo]) -> Arc<Scheme> {
    // Build combined substitution for all opaque tyvars.
    let mut sub = Substitution::default();
    for info in opaque_infos {
        assert!(sub.merge(&info.tyvar_to_tycon_substitution()));
    }
    apply_opaque_substitution(scm, &sub)
}

/// Rewrite a trait impl's scheme. The impl may use different names for opaque type variables
/// than the trait definition (e.g., `?iter` vs `?it`), so `defn_to_impl` carries the name
/// correspondence: it sends the defn names of `c -> ?it` to the impl names of `Array a -> ?iter`.
fn rewrite_impl_scheme(
    impl_scm: &Arc<Scheme>,
    defn_to_impl: &Substitution,
    opaque_infos: &[OpaqueInfo],
) -> Arc<Scheme> {
    // Build substitution: impl's opaque tyvar → TyCon applied to impl's type arguments.
    let mut sub = Substitution::default();
    for info in opaque_infos {
        // Look up the impl's name for this opaque tyvar.
        let impl_opaque_ty = defn_to_impl.substitute_type(&type_from_tyvar(info.tyvar.clone()));
        let impl_opaque_name = match &impl_opaque_ty.ty {
            Type::TyVar(tv) => &tv.name,
            // `relate_impl_signature` reports an implementation that writes anything but an
            // opaque type variable here.
            _ => panic!(
                "Expected opaque tyvar `{}` to map to a tyvar in impl scheme",
                info.tyvar.name
            ),
        };

        // Build TyCon application using the impl's type expressions for each type argument.
        let impl_args: Vec<Arc<TypeNode>> = info
            .tycon_vars
            .iter()
            .map(|defn_gv| defn_to_impl.substitute_type(&type_from_tyvar(defn_gv.clone())))
            .collect();
        let ty = apply_tycon_args(&info.tycon, &impl_args);

        // A signature writing one opaque type variable for two of the declaration is what this
        // merge would refuse, and it describes other values than the declaration, so
        // `relate_impl_signature` reports it before the desugaring runs.
        assert!(sub.merge(&Substitution::single(impl_opaque_name, ty)));
    }

    apply_opaque_substitution(impl_scm, &sub)
}

/// Build the scheme for the #wrap_opaque function.
///
/// #wrap_opaque bridges the concrete implementation type to the opaque type.
/// Its type is `(original_fn_type_with_fresh_vars) -> (rewritten_fn_type_with_opaque_tycons)`.
///
/// Example: for `repeat : [?it : Iterator, Item ?it = a] a -> I64 -> ?it`:
///   #wrap_opaque : [x : Iterator, Item x = a] (a -> I64 -> x) -> (a -> I64 -> ?it a)
///   where `x` is a fresh variable replacing `?it` in the domain.
fn build_wrap_scheme(
    orig_scm: &Arc<Scheme>,
    new_scm: &Arc<Scheme>,
    opaque_infos: &[OpaqueInfo],
) -> Arc<Scheme> {
    // For each opaque tyvar, introduce a fresh type variable for the domain side.
    // E.g., for opaque TyCon `Std::repeat::?it`, fresh var is `#Std::repeat::?it`.
    let mut opaque_to_fresh = Substitution::default();
    let mut wrap_gen_vars = orig_scm.gen_vars.clone();

    for info in opaque_infos.iter() {
        // This name is parsed back via `strip_prefix(WRAP_OPAQUE_TYVAR_PREFIX)` in
        // `fill_opaque_concrete_types` (typecheck.rs). Keep the two in sync.
        let fresh_name = format!(
            "{}{}",
            WRAP_OPAQUE_TYVAR_PREFIX,
            info.tycon.name.to_string()
        );
        let fresh_tv = make_tyvar(&fresh_name, &info.tyvar.kind);
        wrap_gen_vars.push(fresh_tv.clone());
        assert!(opaque_to_fresh.merge(&Substitution::single(
            &info.tyvar.name,
            type_from_tyvar(fresh_tv),
        )));
    }

    // All predicates from the original scheme, with opaque tyvars replaced by fresh vars.
    let wrap_preds: Vec<Predicate> = orig_scm
        .predicates
        .iter()
        .map(|pred| {
            let mut new_pred = pred.clone();
            opaque_to_fresh.substitute_predicate(&mut new_pred);
            new_pred
        })
        .collect();

    // All equalities from the original scheme, with opaque tyvars replaced by fresh vars.
    let wrap_eqs: Vec<Equality> = orig_scm
        .equalities
        .iter()
        .map(|eq| {
            let mut new_eq = eq.clone();
            opaque_to_fresh.substitute_equality(&mut new_eq);
            new_eq
        })
        .collect();

    // Domain type: original function type with opaque tyvars replaced by fresh vars.
    let domain_ty = opaque_to_fresh.substitute_type(&orig_scm.ty);

    // Codomain type: the rewritten function type (with opaque TyCon applications).
    let codomain_ty = new_scm.ty.clone();

    // Wrap type: domain -> codomain.
    let wrap_ty = type_arrow(domain_ty, codomain_ty);

    Scheme::new_arc(wrap_gen_vars, vec![], wrap_preds, wrap_eqs, wrap_ty)
}

/// Wrap an expression in a `#wrap_opaque(...)` application.
///
/// The wrapper App inherits the inner expression's source span, so that a type error raised while
/// type-checking the body is reported at the expression the user wrote.
///
/// The reference to `#wrap_opaque` is written as an absolute name, so that a trait method
/// implemented in a module other than the trait's needs no import of it.
fn wrap_with_opaque(wrap_name: &FullName, inner: Arc<ExprNode>) -> Arc<ExprNode> {
    let src = inner.source.clone();
    let mut wrap_name = wrap_name.clone();
    wrap_name.global_to_absolute();
    expr_app(expr_var(wrap_name, None), vec![inner], src)
}

/// Build a placeholder expression for the #wrap_opaque body.
/// Produces `_undefined_internal([])` which type-checks as `a` (any type).
/// #wrap_opaque is removed during instantiation so this is never executed.
fn build_undefined_expr() -> Arc<ExprNode> {
    let mut placeholder_name = FullName::new(
        &NameSpace::new(vec!["Std".to_string()]),
        "_undefined_internal",
    );
    placeholder_name.global_to_absolute();
    let empty_array = expr_array_lit(vec![], None);
    expr_app(expr_var(placeholder_name, None), vec![empty_array], None)
}

/// Replace opaque TyCons in a type with their concrete types.
///
/// Each OpaqueTyConResolution maps `lhs` (e.g., `?it a`) to `rhs` (e.g., `ArrayIterator a`).
/// The lhs is matched against the type to find the appropriate substitution, and
/// the rhs is substituted accordingly.
///
/// Example: `?it (Array I64)` with resolution `?it (Array a) -> ArrayIterator a`
/// is resolved to `ArrayIterator I64`.
///
/// Type variables of the rhs that the lhs leaves open get their types by unifying the
/// resolution's equalities in `tc`.
pub fn resolve_opaque_type_in_type(
    ty: &Arc<TypeNode>,
    opaque_resolutions: &Map<FullName, Vec<OpaqueTyConResolution>>,
    tc: &mut TypeCheckContext,
) -> Arc<TypeNode> {
    let mut ty = ty.clone();

    // Loop: resolution may produce another opaque tycon at top level.
    loop {
        let tycon = match ty.toplevel_tycon() {
            Some(tycon) => tycon,
            None => break,
        };

        let resolutions = match opaque_resolutions.get(&tycon.name) {
            Some(resolutions) => resolutions,
            None => break, // not an opaque tycon
        };

        let arity = opaque_tycon_arity(resolutions);

        // Split the type args into prefix (arity args) and rest.
        let all_args = ty.collect_type_arguments();
        // `TypeCheckContext::unify` binds a type variable to an opaque TyCon only when the TyCon
        // carries every argument it takes (`TypeCheckContext::check_opaque_application_split`), so
        // one short of its arguments never reaches here.
        assert!(
            all_args.len() >= arity,
            "Opaque tycon `{}` expects arity {} but only {} args applied",
            tycon.name.to_string(),
            arity,
            all_args.len()
        );
        let prefix_args: Vec<_> = all_args[..arity]
            .iter()
            .map(|arg| resolve_opaque_type_in_type(arg, opaque_resolutions, tc))
            .collect();
        let rest_args = &all_args[arity..];

        let prefix = apply_tycon_args(&tycon, &prefix_args);

        // Try matching each resolution's lhs against the prefix.
        let mut matched = false;
        for resolution in resolutions {
            let matching = Substitution::matching_no_kind_check(
                &resolution.lhs,
                &prefix,
                &[], // no fixed tyvars
            );

            if let Some(sub) = matching {
                ty = apply_type_args(concrete_type(resolution, &sub, tc), rest_args);
                matched = true;
                break;
            }
        }

        if !matched {
            panic!(
                "No matching OpaqueTyConResolution found for opaque tycon `{}`",
                tycon.name.to_string()
            );
        }
    }

    // Recurse into sub-nodes.
    match &ty.ty {
        Type::TyVar(_) | Type::TyCon(_) => ty,
        Type::TyApp(fun, arg) => {
            let new_fun = resolve_opaque_type_in_type(fun, opaque_resolutions, tc);
            let new_arg = resolve_opaque_type_in_type(arg, opaque_resolutions, tc);
            if Arc::ptr_eq(&new_fun, fun) && Arc::ptr_eq(&new_arg, arg) {
                ty
            } else {
                ty.set_tyapp_fun(new_fun).set_tyapp_arg(new_arg)
            }
        }
        Type::AssocTy(_assoc_ty, args) => {
            let new_args: Vec<Arc<TypeNode>> = args
                .iter()
                .map(|a| resolve_opaque_type_in_type(a, opaque_resolutions, tc))
                .collect();
            ty.set_assocty_args(new_args)
        }
    }
}

/// The concrete type `resolution` gives an opaque type application, where `lhs_match` is the match
/// of the application against the resolution's lhs.
///
/// The type variables of the rhs that `lhs_match` leaves open get the types the resolution's
/// equalities give them. For the resolution of
/// `impl [i : Iterator, Item i = j, j : ToString] By i : Mk`, whose lhs is `?it (By i)` and whose
/// rhs is `MapIterator i j String`, the match `i -> RangeIterator` gives
/// `MapIterator RangeIterator I64 String`, because `Item RangeIterator` is `I64`.
fn concrete_type(
    resolution: &OpaqueTyConResolution,
    lhs_match: &Substitution,
    tc: &mut TypeCheckContext,
) -> Arc<TypeNode> {
    let rhs = resolution
        .rhs
        .as_ref()
        .expect("opaque type resolution rhs should be filled in by type-checking");
    // The variables `build_opaque_resolutions` made for associated type applications in the lhs
    // are used only for matching. The rhs and the equalities use the variables the flattened
    // scheme made for its own applications, and the two sets of names may overlap.
    let lhs_application_vars: Vec<Arc<TyVar>> = resolution
        .lhs
        .free_vars_vec()
        .into_iter()
        .filter(|tv| is_application_tyvar(&tv.name))
        .collect();
    let rhs_match = lhs_match.without(&lhs_application_vars);
    let open_vars: Vec<Arc<TyVar>> = rhs
        .free_vars_vec()
        .into_iter()
        .filter(|tv| rhs_match.replacement_of(&tv.name).is_none())
        .collect();
    if open_vars.is_empty() {
        return rhs_match.substitute_type(rhs);
    }

    // An equality may contain a variable that appears in neither the lhs nor the rhs. Unifying
    // the equalities determines it along with the rest.
    let mut vars = open_vars;
    for eq in &resolution.equalities {
        eq.free_vars_to_vec(&mut vars);
    }
    let mut sub = rhs_match;
    for tv in &vars {
        if sub.replacement_of(&tv.name).is_none() {
            let fresh = type_from_tyvar(tc.new_tyvar_by(tv));
            assert!(sub.merge(&Substitution::single(&tv.name, fresh)));
        }
    }
    for eq in &resolution.equalities {
        let mut eq = eq.clone();
        sub.substitute_equality(&mut eq);
        if tc.unify(&eq.lhs(), &eq.value).is_err() {
            panic!(
                "the equality `{}` fails where the lhs `{}` of its resolution matches",
                eq.to_string(),
                resolution.lhs.to_string()
            );
        }
    }
    let ty = tc.substitute_type(&sub.substitute_type(rhs));
    let matched_vars = lhs_match.substitute_type(&resolution.lhs).free_vars();
    for tv in ty.free_vars_vec() {
        assert!(
            matched_vars.contains_key(&tv.name),
            "the type variable `{}` of the rhs `{}` is determined by neither the lhs `{}` nor the \
             equalities of its resolution",
            tv.name,
            rhs.to_string(),
            resolution.lhs.to_string()
        );
    }
    ty
}

/// Remove the #wrap_opaque application from the top level of an expression.
/// Transforms `#wrap_opaque(expr)` to `expr`. Only checks the outermost application.
pub fn remove_opaque_wrapper_func(expr: Arc<ExprNode>) -> Arc<ExprNode> {
    if let Expr::App(func, args) = expr.expr.as_ref() {
        if args.len() == 1 {
            if let Expr::Var(var) = func.expr.as_ref() {
                if var.name.name == WRAP_OPAQUE_FUNC_NAME {
                    return args[0].clone();
                }
            }
        }
    }
    expr
}

/// `pat` with the opaque type constructors in the type of every node replaced by what they resolve
/// to. Instantiation, which calls this, removes the type annotations first.
fn resolve_opaque_tycon_in_pattern(
    pat: &Arc<PatternNode>,
    opaque_resolutions: &Map<FullName, Vec<OpaqueTyConResolution>>,
    tc: &mut TypeCheckContext,
) -> Arc<PatternNode> {
    let mut info = pat.info.clone();
    if let Some(ty) = &info.type_ {
        info.type_ = Some(resolve_opaque_type_in_type(ty, opaque_resolutions, tc));
    }
    match &pat.pattern {
        Pattern::Var(_, _) => Arc::new(PatternNode {
            pattern: pat.pattern.clone(),
            info,
        }),
        Pattern::Struct(tycon, field_to_pat, has_rest) => {
            let mut new_field_to_pat = field_to_pat.clone();
            for (_, _, subpat) in new_field_to_pat.iter_mut() {
                *subpat = resolve_opaque_tycon_in_pattern(subpat, opaque_resolutions, tc);
            }
            Arc::new(PatternNode {
                pattern: Pattern::Struct(tycon.clone(), new_field_to_pat, *has_rest),
                info,
            })
        }
        Pattern::Union(variant, variant_src, subpat) => Arc::new(PatternNode {
            pattern: Pattern::Union(
                variant.clone(),
                variant_src.clone(),
                resolve_opaque_tycon_in_pattern(subpat, opaque_resolutions, tc),
            ),
            info,
        }),
    }
}

/// `expr` with the opaque type constructors in the type of every node replaced by what they resolve
/// to. Instantiation, which calls this, removes the type annotations first.
pub fn resolve_opaque_tycon_in_expr(
    expr: &Arc<ExprNode>,
    opaque_resolutions: &Map<FullName, Vec<OpaqueTyConResolution>>,
    tc: &mut TypeCheckContext,
) -> Arc<ExprNode> {
    // Map over all sub-expressions and their types.
    let type_ = expr.type_.as_ref().unwrap();
    let type_ = resolve_opaque_type_in_type(type_, opaque_resolutions, tc);
    let expr = expr.set_type(type_.clone());
    match expr.expr.as_ref() {
        Expr::App(func, args) => {
            let new_func = resolve_opaque_tycon_in_expr(func, opaque_resolutions, tc);
            let new_args: Vec<_> = args
                .iter()
                .map(|a| resolve_opaque_tycon_in_expr(a, opaque_resolutions, tc))
                .collect();
            expr.set_app_func(new_func).set_app_args(new_args)
        }
        Expr::Lam(_vars, body) => {
            let new_body = resolve_opaque_tycon_in_expr(body, opaque_resolutions, tc);
            expr.set_lam_body(new_body)
        }
        Expr::Let(pat, val, body) => {
            let new_pat = resolve_opaque_tycon_in_pattern(pat, opaque_resolutions, tc);
            let new_val = resolve_opaque_tycon_in_expr(val, opaque_resolutions, tc);
            let new_body = resolve_opaque_tycon_in_expr(body, opaque_resolutions, tc);
            expr.set_let_pat(new_pat)
                .set_let_bound(new_val)
                .set_let_value(new_body)
        }
        Expr::If(cond, then_e, else_e) => {
            let new_cond = resolve_opaque_tycon_in_expr(cond, opaque_resolutions, tc);
            let new_then = resolve_opaque_tycon_in_expr(then_e, opaque_resolutions, tc);
            let new_else = resolve_opaque_tycon_in_expr(else_e, opaque_resolutions, tc);
            expr.set_if_cond(new_cond)
                .set_if_then(new_then)
                .set_if_else(new_else)
        }
        Expr::Match(scrut, branches) => {
            let new_scrut = resolve_opaque_tycon_in_expr(scrut, opaque_resolutions, tc);
            let new_branches: Vec<_> = branches
                .iter()
                .map(|(pat, body)| {
                    (
                        resolve_opaque_tycon_in_pattern(pat, opaque_resolutions, tc),
                        resolve_opaque_tycon_in_expr(body, opaque_resolutions, tc),
                    )
                })
                .collect();
            expr.set_match_cond(new_scrut)
                .set_match_pat_vals(new_branches)
        }
        Expr::TyAnno(_, _) => expr.panic_annotation_remains(),
        Expr::ArrayLit(elems) => {
            let new_elems: Vec<_> = elems
                .iter()
                .map(|e| resolve_opaque_tycon_in_expr(e, opaque_resolutions, tc))
                .collect();
            expr.set_array_lit_elems(new_elems)
        }
        Expr::Eval(side, main) => {
            let new_side = resolve_opaque_tycon_in_expr(side, opaque_resolutions, tc);
            let new_main = resolve_opaque_tycon_in_expr(main, opaque_resolutions, tc);
            expr.set_eval_side(new_side).set_eval_main(new_main)
        }
        Expr::MakeStruct(_tc, fields) => {
            let mut new_fields = fields.clone();
            for (_, _, e) in new_fields.iter_mut() {
                *e = resolve_opaque_tycon_in_expr(e, opaque_resolutions, tc);
            }
            expr.set_make_struct_fields(new_fields)
        }
        Expr::FFICall(_name, _ret_ty, _param_tys, _va_args, args, _is_ios) => {
            let new_args: Vec<_> = args
                .iter()
                .map(|a| resolve_opaque_tycon_in_expr(a, opaque_resolutions, tc))
                .collect();
            expr.set_ffi_call_args(new_args)
        }
        // A variable holds no subexpression. A builtin expression holds `generic_ty`, which stays
        // written in the type variables of the builtin that carries it, instantiation included.
        Expr::Var(_) | Expr::Builtin(_) => expr,
    }
}

/// For each variable of `foldable` that an equality gives an associated type application as its
/// type, writes the trait constraints on the variable on that application, and drops the
/// equality: `Item ?a = ?b, ?b : ToString` becomes `Item ?a : ToString`. This is the inverse of
/// `Scheme::with_opaque_applications_named`.
///
/// A variable is folded only where that equality is on an opaque type variable and is its one
/// occurrence outside the trait constraints: the variable stands nowhere in `ty`, nowhere in the
/// arguments of an equality, and as the value of that equality alone. An equality on another
/// type, as `Item a = ?b` on a generalized `a`, requires `Item a` to be the hidden type `?b`
/// itself, which a trait constraint on `Item a` cannot express. A variable in the arguments of an
/// equality is folded once that equality has been folded in turn, so `Item ?a = ?b`,
/// `Item ?b = ?c`, `?b : Iterator`, `?c : ToString` becomes `Item ?a : Iterator`,
/// `Item (Item ?a) : ToString`.
fn fold_opaque_applications(
    foldable: &[Name],
    predicates: &mut Vec<Predicate>,
    equalities: &mut Vec<Equality>,
    ty: &Arc<TypeNode>,
) {
    let mentions =
        |ty: &Arc<TypeNode>, name: &Name| ty.free_vars_vec().iter().any(|var| &var.name == name);
    loop {
        let folding = foldable.iter().find_map(|name| {
            if mentions(ty, name) {
                return None;
            }
            let mut position = None;
            for (i, eq) in equalities.iter().enumerate() {
                if eq.args.iter().any(|arg| mentions(arg, name)) {
                    return None;
                }
                if mentions(&eq.value, name) {
                    if position.is_some() || !eq.value.is_tyvar() || !eq.on_opaque_tyvar() {
                        return None;
                    }
                    position = Some(i);
                }
            }
            position.map(|i| (name, i))
        });
        let Some((name, i)) = folding else {
            return;
        };
        let eq = equalities.remove(i);
        let replacing = Substitution::single(name, eq.lhs());
        for pred in predicates.iter_mut() {
            replacing.substitute_predicate(pred);
        }
    }
}

/// A replacement of the opaque TyCons applied to their arguments in a scheme by opaque type
/// variables.
struct OpaqueReplacement<'a> {
    /// The program the scheme was inferred in, which declares the opaque TyCons.
    program: &'a Program,
    /// Each opaque TyCon applied to its arguments that was replaced, with the opaque type variable
    /// that replaces it, in the order they were met.
    replaced: Vec<(Arc<TypeNode>, Arc<TyVar>)>,
}

impl OpaqueReplacement<'_> {
    /// `ty` with each opaque TyCon applied to its arguments replaced by its opaque type variable.
    fn replace(&mut self, ty: &Arc<TypeNode>) -> Arc<TypeNode> {
        if let Some((application, rest)) = self.opaque_application(ty) {
            let var = type_from_tyvar(self.var_replacing(application));
            let rest = rest.iter().map(|arg| self.replace(arg)).collect::<Vec<_>>();
            return apply_type_args(var, &rest);
        }
        match &ty.ty {
            Type::TyVar(_) | Type::TyCon(_) => ty.clone(),
            Type::TyApp(fun, arg) => type_tyapp(self.replace(fun), self.replace(arg)),
            Type::AssocTy(_, _) => {
                let reduced = self.reduce_opaque_assoc_types(ty);
                let Type::AssocTy(assoc_type, args) = &reduced.ty else {
                    return self.replace(&reduced);
                };
                let args = args.iter().map(|arg| self.replace(arg)).collect();
                type_assocty(assoc_type.clone(), args)
            }
        }
    }

    /// `ty` with each associated type application in it that the constraints of an opaque TyCon
    /// give a type replaced by that type, the innermost first, so that an application whose first
    /// argument reduces to an opaque TyCon application is reduced in turn.
    ///
    /// # Examples
    /// `Std::Iterator::Item (Std::Iterator::Item (Std::Iterator::map::?it ...))`, where the map
    /// yields `Std::Iterator::range::?it`, gives `Std::I64`.
    fn reduce_opaque_assoc_types(&self, ty: &Arc<TypeNode>) -> Arc<TypeNode> {
        let Type::AssocTy(assoc_type, args) = &ty.ty else {
            return ty.clone();
        };
        let args = args
            .iter()
            .map(|arg| self.reduce_opaque_assoc_types(arg))
            .collect::<Vec<_>>();
        match self.opaque_assoc_type_value(assoc_type, &args) {
            Some(value) => self.reduce_opaque_assoc_types(&value),
            None => type_assocty(assoc_type.clone(), args),
        }
    }

    /// The type the constraints of an opaque TyCon give `assoc_type` applied to `args`, where an
    /// opaque TyCon applied to its arguments is the first of `args`. An opaque type variable
    /// replacing that application would stand under an associated type alone, from which no use
    /// determines it, so the application is reduced instead. Where the constraints give the
    /// application no type, the answer is `None`, and the opaque TyCon in it is replaced as any
    /// other is.
    ///
    /// # Examples
    /// `Std::Iterator::Item (Std::Iterator::range::?it)` gives `Std::I64`.
    fn opaque_assoc_type_value(
        &self,
        assoc_type: &AssocType,
        args: &[Arc<TypeNode>],
    ) -> Option<Arc<TypeNode>> {
        self.opaque_application(&args[0])?;
        let applied = type_assocty(assoc_type.clone(), args.to_vec());
        self.program
            .trait_env
            .opaque_eqs
            .get(assoc_type)?
            .iter()
            .find_map(|eq_scm| eq_scm.equality.value_given_to(&applied))
    }

    /// `eq` with each opaque TyCon applied to its arguments in it replaced.
    fn replace_in_equality(&mut self, eq: &mut Equality) {
        for arg in &mut eq.args {
            *arg = self.replace(arg);
        }
        eq.value = self.replace(&eq.value);
    }

    /// Where an opaque TyCon heads `ty`, applied to at least as many arguments as it takes, the
    /// application to the arguments it takes, and the arguments after them.
    fn opaque_application(
        &self,
        ty: &Arc<TypeNode>,
    ) -> Option<(Arc<TypeNode>, Vec<Arc<TypeNode>>)> {
        let (tycon, info) = self.program.type_env.opaque_tycon_heading(ty)?;
        let mut args = ty.collect_type_arguments();
        let rest = args.split_off(info.tyvars.len());
        Some((apply_type_args(type_tycon(&tycon), &args), rest))
    }

    /// The opaque type variable replacing `application`, an opaque TyCon applied to its arguments,
    /// of the kind of the application.
    fn var_replacing(&mut self, application: Arc<TypeNode>) -> Arc<TyVar> {
        if let Some((_, var)) = self.replaced.iter().find(|(met, _)| *met == application) {
            return var.clone();
        }
        let tycon = application.toplevel_tycon().unwrap();
        let info = &self.program.type_env.tycons()[&tycon];
        let mut kind = info.kind.clone();
        for _ in &info.tyvars {
            let Kind::Arrow(_, result) = kind.as_ref() else {
                unreachable!("an opaque TyCon takes as many arguments as its kind accepts")
            };
            kind = result.clone();
        }
        let name = format!("?{}", number_to_varname(self.replaced.len()));
        let var = make_tyvar(&name, &kind);
        self.replaced.push((application, var.clone()));
        var
    }
}
