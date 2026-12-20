use super::check_holes::collect_hole_errors;
use crate::ast::traverse::{EndVisitResult, ExprVisitor, StartVisitResult, VisitState};
use crate::{
    ast::{
        equality::{Equality, EqualityScheme},
        expr::{AppSourceCodeOrderType, Expr, ExprNode, FieldSrc},
        flatten_constraints::expansion_of,
        import::{self, ImportStatement},
        kind_scope::KindEnv,
        name::{FullName, Name, NameSpace},
        pattern::{Pattern, PatternNode},
        predicate::Predicate,
        program::ModuleInfo,
        qual_pred::{QualPred, QualPredScheme},
        qual_type::QualType,
        traits::{KindSignature, TraitEnv, TraitId},
        type_env::TypeEnv,
        typedecl::describe_field_names,
        types::{
            inference_tyvar_id, inference_tyvar_name, is_generated_tyvar, is_opaque_tyvar,
            is_type_wildcard_tyvar, is_wrap_opaque_tyvar, kind_star, make_tyvar, type_arrow,
            type_from_tyvar, type_tyapp, type_tycon, AssocType, Kind, OpaqueTyConResolution,
            Scheme, TyCon, TyConInfo, TyConVariant, TyVar, Type, TypeNode, MAX_TYPE_DEPTH,
        },
    },
    constants::{
        ERR_AMBIGUOUS_NAME, ERR_CANNOT_INFER_TYPE, ERR_MISSING_STRUCT_FIELD, ERR_NO_VALUE_MATCH,
        ERR_UNKNOWN_NAME, WRAP_OPAQUE_TYVAR_PREFIX,
    },
    elaboration::desugar_opaque::OpaqueApplicationForms,
    elaboration::name_resolution::NameResolutionContext,
    elaboration::report_tyvar_names::ReportTyVarNames,
    error::{Error, Errors},
    fixstd::builtin::{make_array_ty, make_bool_ty, make_iostate_ty, make_tuple_ty},
    misc::{collect_results, grow_stack, insert_to_map_vec, shorten_for_report, Map, Set},
    parse::sourcefile::Span,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::mem;
use std::sync::Arc;

/// The names a value of type `T` can be written under: the local names bound around the expression
/// being checked, and the global names of the whole program.
#[derive(Clone)]
pub struct Scope<T> {
    /// The values bound to each local name, innermost last, so that a binding made inside another
    /// hides it until it is popped.
    local: Map<Name, Vec<T>>,
    /// Every global name with the value it stands for, shared by all the scopes cloned from this
    /// one.
    global: Arc<Vec<(FullName, T)>>,
}

impl<T> Default for Scope<T> {
    /// A scope in which no name is bound.
    fn default() -> Self {
        Self {
            local: Default::default(),
            global: Arc::new(Default::default()),
        }
    }
}

impl<T> Scope<T>
where
    T: Clone,
{
    /// Binds `name` locally to `v`, hiding what `name` was bound to until the binding is popped.
    pub fn push(&mut self, name: &Name, v: T) {
        insert_to_map_vec(&mut self.local, name, v);
    }

    /// Removes the innermost local binding of `name`, uncovering the one it hid. Panics unless
    /// `name` has been bound.
    pub fn pop(self: &mut Self, name: &Name) {
        self.local.get_mut(name).unwrap().pop();
    }

    /// Whether `name` is bound locally.
    pub fn has_value(&self, name: &Name) -> bool {
        self.local.contains_key(name) && !self.local[name].is_empty()
    }

    /// The value `name` is bound to by its innermost local binding.
    pub fn get_local(&self, name: &Name) -> Option<T> {
        if self.local.contains_key(name) && !self.local[name].is_empty() {
            Some(self.local[name].last().unwrap().clone())
        } else {
            None
        }
    }

    /// The names bound locally.
    #[allow(dead_code)]
    pub fn local_names(&self) -> Set<Name> {
        let mut res: Set<Name> = Default::default();
        for (name, stack) in &self.local {
            if !stack.is_empty() {
                res.insert(name.clone());
            }
        }
        res
    }

    /// Replaces the global names and their values, which every scope later cloned from this one
    /// shares.
    pub fn set_globals(&mut self, globals: Vec<(FullName, T)>) {
        self.global = Arc::new(globals);
    }

    /// The values `name` can stand for, each with the namespace of the name it was found under, for
    /// an overload resolution to choose between.
    ///
    /// A local `name` that is bound stands for its innermost binding alone. Otherwise every global
    /// name that `name` is a suffix of and that the imports make accessible is a candidate; a name
    /// written absolutely reaches the one global it spells out. The namespace returned for a global
    /// is absolute exactly when `name` is, whether or not the global is registered under an
    /// absolute name.
    ///
    /// # Arguments
    /// * `import_stmts` — the import statements in force where the name is written, which decide
    ///   which global names are accessible from there.
    fn overloaded_candidates(
        &self,
        name: &FullName,
        import_stmts: &[ImportStatement],
    ) -> Vec<(NameSpace, T)> {
        if name.is_local() && self.has_value(&name.name) {
            vec![(
                NameSpace::local(),
                self.local[&name.name].last().unwrap().clone(),
            )]
        } else {
            self.global
                .iter()
                .filter_map(|(full_name, v)| {
                    let reached = (name == full_name && name.is_absolute())
                        || (name.is_suffix_of(full_name)
                            && import::is_accessible(import_stmts, full_name));
                    if !reached {
                        return None;
                    }
                    let mut namespace = full_name.namespace.clone();
                    namespace.is_absolute = name.is_absolute();
                    Some((namespace, v.clone()))
                })
                .collect()
        }
    }
}

/// What each of a set of type variables is replaced by.
///
/// No type on the right hand side names a type variable the substitution replaces, so replacing
/// every such variable of a type takes one walk over that type.
#[derive(Clone, Serialize, Deserialize)]
pub struct Substitution {
    /// The type replacing each type variable, by the variable's name.
    data: Map<Name, Arc<TypeNode>>,
}

impl Default for Substitution {
    /// A substitution that replaces no type variable.
    fn default() -> Self {
        Self {
            data: Default::default(),
        }
    }
}

impl Substitution {
    /// Whether this substitution replaces no type variable, so that applying it changes nothing.
    pub fn is_empty(&self) -> bool {
        self.data.is_empty()
    }

    /// The type this substitution replaces the type variable named `var` by, where it replaces it.
    pub fn replacement_of(&self, var: &Name) -> Option<&Arc<TypeNode>> {
        self.data.get(var)
    }

    /// This substitution without the replacements of the type variables `vars`.
    pub fn without(&self, vars: &[Arc<TyVar>]) -> Self {
        let mut data = self.data.clone();
        for var in vars {
            data.remove(&var.name);
        }
        Self { data }
    }

    /// The substitution that replaces the type variable named `var` by `ty`, and nothing else.
    pub fn single(var: &str, ty: Arc<TypeNode>) -> Self {
        let mut data = Map::<String, Arc<TypeNode>>::default();
        data.insert(var.to_string(), ty);
        Self { data }
    }

    /// Extends this substitution to the one that applies `following` after it: every type it
    /// replaces a variable by has `following` applied to it, and the replacements of `following`
    /// are added.
    ///
    /// Panics where `following` replaces a variable this substitution already replaces.
    pub fn compose(&mut self, following: &Self) {
        self.apply_to_replacements(following);
        for (var, ty) in &following.data {
            assert!(!self.data.contains_key(var));
            self.data.insert(var.to_string(), ty.clone());
        }
    }

    /// Adds to this substitution the replacements of `other`, which have to agree with it wherever
    /// both replace one type variable.
    ///
    /// # Returns
    /// Whether the two agreed. Where they disagree, the replacements taken from `other` before the
    /// disagreement stay, so a caller that carries on has to drop this substitution.
    pub fn merge(&mut self, other: &Self) -> bool {
        for (var, ty) in &other.data {
            if self.data.contains_key(var) {
                if self.data[var] != *ty {
                    return false;
                }
            } else {
                self.data.insert(var.to_string(), ty.clone());
            }
        }
        return true;
    }

    /// The substitution that replaces each variable this one replaces by its replacement here with
    /// `following` applied to it. A variable `following` alone replaces is left unreplaced.
    ///
    /// # Examples
    /// `{c -> Array a}` followed by `{a -> I64, b -> Bool}` is `{c -> Array I64}`.
    pub fn followed_by(&self, following: &Self) -> Self {
        let mut followed = self.clone();
        followed.apply_to_replacements(following);
        followed
    }

    /// Applies `following` to every type this substitution replaces a variable by.
    fn apply_to_replacements(&mut self, following: &Self) {
        for (_var, ty) in self.data.iter_mut() {
            *ty = following.substitute_type(ty);
        }
    }

    /// Replaces the type variables this substitution binds in the type `p` constrains.
    pub fn substitute_predicate(&self, p: &mut Predicate) {
        p.ty = self.substitute_type(&p.ty);
    }

    /// Replaces each type variable of `ty` that this substitution binds.
    ///
    /// A type none of whose variables this substitution replaces is returned as
    /// it came: the common case of a substitution that says nothing about a type
    /// walks the type and hands back the same node.
    pub fn substitute_type(&self, ty: &Arc<TypeNode>) -> Arc<TypeNode> {
        match &ty.ty {
            Type::TyVar(tyvar) => self.data.get(&tyvar.name).map_or(ty.clone(), |sub| {
                sub.set_source_if_none(ty.get_source().clone())
            }),
            Type::TyCon(_) => ty.clone(),
            Type::TyApp(fun, arg) => {
                let new_fun = self.substitute_type(fun);
                let new_arg = self.substitute_type(arg);
                if Arc::ptr_eq(&new_fun, fun) && Arc::ptr_eq(&new_arg, arg) {
                    return ty.clone();
                }
                ty.set_tyapp_fun(new_fun).set_tyapp_arg(new_arg)
            }
            Type::AssocTy(_, args) => {
                let new_args = args
                    .iter()
                    .map(|arg| self.substitute_type(arg))
                    .collect::<Vec<_>>();
                if new_args
                    .iter()
                    .zip(args)
                    .all(|(new_arg, arg)| Arc::ptr_eq(new_arg, arg))
                {
                    return ty.clone();
                }
                ty.set_assocty_args(new_args)
            }
        }
    }

    /// `e` with the types it carries substituted, so that it is reported in terms of this
    /// substitution.
    pub fn substitute_unification_error(&self, e: &UnificationErr) -> UnificationErr {
        e.map_types(|ty| self.substitute_type(ty))
    }

    /// Replaces the type variables this substitution replaces throughout `scm`: in its type, its
    /// predicates, its equalities and its kind signatures. A kind signature moves to the variable
    /// that replaces its variable, and is dropped where any other type replaces it.
    ///
    /// Panics where this substitution replaces a variable the scheme generalizes, since such a
    /// variable stands for every type and no substitution may fix it to one.
    pub fn substitute_scheme(&self, scm: &Arc<Scheme>) -> Arc<Scheme> {
        // Generalized variables cannot be replaced.
        for v in &scm.gen_vars {
            assert!(!self.data.contains_key(&v.name));
        }
        let mut preds = scm.predicates.clone();
        for p in &mut preds {
            self.substitute_predicate(p)
        }
        let mut eqs = scm.equalities.clone();
        for eq in &mut eqs {
            self.substitute_equality(eq)
        }
        let mut kind_signs = scm.kind_signs.clone();
        self.substitute_kind_signs(&mut kind_signs);
        Scheme::new_arc(
            scm.gen_vars.clone(),
            kind_signs,
            preds,
            eqs,
            self.substitute_type(&scm.ty),
        )
    }

    /// Replaces the type variables this substitution replaces throughout `qual_type`: in its type,
    /// in the predicates and equalities qualifying it, and in its kind signatures. A kind signature
    /// moves to the variable that replaces its variable, and is dropped where any other type
    /// replaces it.
    pub fn substitute_qualtype(&self, qual_type: &mut QualType) {
        for pred in &mut qual_type.preds {
            self.substitute_predicate(pred);
        }
        for eq in &mut qual_type.eqs {
            self.substitute_equality(eq);
        }
        qual_type.ty = self.substitute_type(&qual_type.ty);
        self.substitute_kind_signs(&mut qual_type.kind_signs);
    }

    /// Replaces the type variables this substitution replaces in `kind_signs`.
    ///
    /// A kind signature on a variable replaced by another variable moves to that variable. One on a
    /// variable replaced by any other type is dropped: the signature states the kind of a variable,
    /// and the type standing in its place has a kind of its own.
    fn substitute_kind_signs(&self, kind_signs: &mut Vec<KindSignature>) {
        kind_signs.retain_mut(|kind_sign| {
            let Some(replacement) = self.data.get(&kind_sign.tyvar) else {
                return true;
            };
            let Type::TyVar(tv) = &replacement.ty else {
                return false;
            };
            kind_sign.tyvar = tv.name.clone();
            true
        });
    }

    /// Replaces the type variables this substitution replaces in the arguments of the associated
    /// type `eq` speaks about and in the type it is equated to.
    pub fn substitute_equality(&self, eq: &mut Equality) {
        for arg in &mut eq.args {
            *arg = self.substitute_type(arg);
        }
        eq.value = self.substitute_type(&eq.value);
    }

    /// Replaces the type variables this substitution replaces throughout `qual_pred`: in the
    /// predicate it states and in the constraints that predicate is qualified by. A kind constraint
    /// moves to the variable that replaces its variable, and is dropped where any other type
    /// replaces it.
    pub fn substitute_qualpred(&self, qual_pred: &mut QualPred) {
        for pred in &mut qual_pred.pred_constraints {
            self.substitute_predicate(pred);
        }
        for eq in &mut qual_pred.eq_constraints {
            self.substitute_equality(eq);
        }
        self.substitute_kind_signs(&mut qual_pred.kind_constraints);
        self.substitute_predicate(&mut qual_pred.predicate);
    }

    /// The smallest substitution `s` with `s(ty1) = ty2`, and `None` where no substitution sends
    /// `ty1` to `ty2`.
    ///
    /// The two types are compared as they are written, so an associated type matches an associated
    /// type of the same name and is never reduced to the type it stands for.
    ///
    /// # Arguments
    /// * `fixed_tyvars` — the type variables that stand for themselves; one of them matches a type
    ///   written the same way and nothing else.
    /// * `kind_env` — the kinds by which a type variable and the type it would take are compared,
    ///   so that a match giving a variable a type of another kind is refused.
    pub fn matching(
        ty1: &Arc<TypeNode>,
        ty2: &Arc<TypeNode>,
        fixed_tyvars: &[Arc<TyVar>],
        kind_env: &KindEnv,
    ) -> Result<Option<Self>, Errors> {
        Self::matching_internal(ty1, ty2, fixed_tyvars, Some(kind_env))
    }

    /// The smallest substitution `s` with `s(ty1) = ty2`, and `None` where no substitution sends
    /// `ty1` to `ty2`, decided by the shape of the two types alone.
    ///
    /// A type variable may take a type of another kind here, so this answers a substitution where a
    /// match that compares kinds answers `None`. Use it where the kinds of the program are out of
    /// reach.
    ///
    /// # Arguments
    /// * `fixed_tyvars` — the type variables that stand for themselves; one of them matches a type
    ///   written the same way and nothing else.
    pub fn matching_no_kind_check(
        ty1: &Arc<TypeNode>,
        ty2: &Arc<TypeNode>,
        fixed_tyvars: &[Arc<TyVar>],
    ) -> Option<Self> {
        // With kind_env=None, matching_internal never returns Err.
        match Self::matching_internal(ty1, ty2, fixed_tyvars, None) {
            Ok(result) => result,
            Err(_) => unreachable!("matching_internal without kind_env should not fail"),
        }
    }

    /// The smallest substitution `s` with `s(ty1) = ty2`, and `None` where no substitution sends
    /// `ty1` to `ty2`.
    ///
    /// # Arguments
    /// * `fixed_tyvars` — the type variables that stand for themselves; one of them matches a type
    ///   written the same way and nothing else.
    /// * `kind_env` — the kinds by which a type variable and the type it would take are compared.
    ///   Where it is absent the kinds go uncompared, and the answer is then always `Ok`.
    fn matching_internal(
        ty1: &Arc<TypeNode>,
        ty2: &Arc<TypeNode>,
        fixed_tyvars: &[Arc<TyVar>],
        kind_env: Option<&KindEnv>,
    ) -> Result<Option<Self>, Errors> {
        match &ty1.ty {
            Type::TyVar(v1) => {
                // We do not use `unify_tyvar` here:
                // `unify_tyvar` avoids adding circular substitution, but `matching` SHOULD not avoid it.
                // For example, consider `ty1 = t0 -> t0`, `ty2 = t1 -> t0`.
                // There is no substitution `s` such that `s(ty1) = ty2`, so we should return None.
                // If we use `unify_tyvar`, it returns `{t0 -> t1}`, because
                // - `unify_tyvar` returns `{t0 -> t1}` when trying to unify the domains of `ty1` and `ty2`.
                // - `unify_tyvar` returns `{}` (empty substitution) when trying to unify the codomains of `ty1` and `ty2`.
                // - `{t0 -> t1}` and `{}` can be merged to `{t0 -> t1}`.
                // And this implementation of mathcing is the same as one in "Typing Haskell in Haskell".
                if let Some(kind_env) = kind_env {
                    if ty1.kind(kind_env)? != ty2.kind(kind_env)? {
                        return Ok(None);
                    }
                }
                if fixed_tyvars.contains(v1) {
                    if ty1 == ty2 {
                        return Ok(Some(Self::default()));
                    } else {
                        return Ok(None);
                    }
                }
                return Ok(Some(Self::single(&v1.name, ty2.clone())));
            }
            Type::TyCon(tc1) => match &ty2.ty {
                Type::TyCon(tc2) => {
                    if tc1 == tc2 {
                        return Ok(Some(Self::default()));
                    } else {
                        return Ok(None);
                    }
                }
                _ => return Ok(None),
            },
            Type::TyApp(fun1, arg1) => match &ty2.ty {
                Type::TyApp(fun2, arg2) => {
                    let mut merged = Self::default();
                    match Self::matching_internal(fun1, fun2, fixed_tyvars, kind_env)? {
                        Some(s) => {
                            if !merged.merge(&s) {
                                return Ok(None);
                            }
                        }
                        None => return Ok(None),
                    }
                    match Self::matching_internal(arg1, arg2, fixed_tyvars, kind_env)? {
                        Some(s) => {
                            if !merged.merge(&s) {
                                return Ok(None);
                            }
                        }
                        None => return Ok(None),
                    }
                    return Ok(Some(merged));
                }
                _ => return Ok(None),
            },
            Type::AssocTy(assoc_ty1, args1) => match &ty2.ty {
                Type::AssocTy(assoc_ty2, args2) => {
                    if assoc_ty1 != assoc_ty2 {
                        return Ok(None);
                    }
                    assert_eq!(
                        args1.len(),
                        args2.len(),
                        "one associated type applied to different numbers of arguments"
                    );
                    let mut merged = Self::default();
                    for (arg1, arg2) in args1.iter().zip(args2) {
                        match Self::matching_internal(arg1, arg2, fixed_tyvars, kind_env)? {
                            Some(s) => {
                                if !merged.merge(&s) {
                                    return Ok(None);
                                }
                            }
                            None => return Ok(None),
                        }
                    }
                    return Ok(Some(merged));
                }
                _ => return Ok(None),
            },
        }
    }
}

/// How a type scheme is instantiated: what becomes of the variables it generalizes and of its
/// constraints.
pub enum InstantiationMode {
    /// Each variable the scheme generalizes is replaced by a fresh type variable, and each
    /// constraint becomes one the type checking has to deduce. `site`, when given, is where an
    /// expression uses the value that has this scheme; diagnostics point there each fresh variable
    /// that replaces a variable written in the source, and each constraint that cannot be deduced.
    Require {
        site: Option<Arc<InstantiationSite>>,
    },
    /// Each variable the scheme generalizes stays as the scheme writes it and is fixed against
    /// replacement, and each constraint becomes one that later deductions may use.
    Assume,
}

/// Where an expression uses a global value. Instantiating the value's type scheme replaces each of
/// its variables with a fresh one, and diagnostics point here each fresh one that replaces a
/// variable written in the source. A constraint of the scheme that cannot be deduced is reported
/// here as well, as the value failing to match the type the expression expects.
pub struct InstantiationSite {
    /// The value the expression uses.
    value: Arc<FullName>,
    /// The type scheme of the value.
    scheme: Arc<Scheme>,
    /// The type the expression expects of the value.
    expected_ty: Arc<TypeNode>,
    /// The span of the expression that uses it.
    span: Span,
}

/// The state of type checking an expression: the assumptions it is checked under, what the
/// inference has settled so far, and the environment of the program it belongs to.
///
/// Reference: https://uhideyuki.sakura.ne.jp/studs/index.cgi/ja/HindleyMilnerInHaskell#fn6
#[derive(Clone)]
pub struct TypeCheckContext {
    /// The number the next type variable created here is named after.
    tyvar_id: u32,
    /// The expression or pattern each type variable the inference created arose at.
    tyvar_sources: TyVarSources,
    /// The type scheme each name in scope stands for. These are the assumptions of the inference.
    pub scope: Scope<Arc<Scheme>>,
    /// What the inference has settled about the type variables so far.
    pub substitution: Substitution,
    /// The equalities on associated types the inference has still to settle.
    pub equalities: Vec<Equality>,
    /// The trait constraints the inference requires and has still to deduce.
    pub predicates: Vec<Predicate>,
    /// The traits of the program, their aliases and their instances.
    pub trait_env: Arc<TraitEnv>,
    /// The type constructors of the program and what each declares.
    pub type_env: TypeEnv,
    /// The kind of each type constructor, associated type and trait of the program.
    pub kind_env: Arc<KindEnv>,
    /// The import statements of each module, by module name. Shared, so that cloning a context
    /// copies no statement.
    pub import_statements: Arc<Map<Name, Vec<ImportStatement>>>,
    /// The module the expression being checked is defined in, which decides the names accessible
    /// to it.
    pub current_module: Option<ModuleInfo>,
    /// The global names the expression reached without writing them absolutely, which the module
    /// it belongs to therefore has to import.
    pub import_required: Vec<FullName>,
    /// The equalities on associated types that may be used without deducing them, by the
    /// associated type each speaks about. Shared, so that a context cloned for a speculative check
    /// copies none of them.
    pub assumed_eqs: Arc<Map<AssocType, Vec<EqualityScheme>>>,
    /// The trait constraints that may be used without deducing them, by the trait each speaks
    /// about: the program's instances, and the constraints the checked value's own signature
    /// states. Shared, so that a context cloned for a speculative check copies none of them.
    pub assumed_preds: Arc<Map<TraitId, Vec<QualPredScheme>>>,
    /// The type variables that stand for themselves, which unification may not replace by another
    /// type: the ones generalized by the type the expression is checked against.
    ///
    /// Their number is small, so a lookup searches the whole list.
    pub fixed_tyvars: Vec<Arc<TyVar>>,
    /// The equalities the checked value's own signature states, such as `Elem c1 = e` and
    /// `Elem c2 = e` while checking
    /// `extend : [c1 : Collects, c2 : Collects, Elem c1 = e, Elem c2 = e] c1 -> c2 -> c2`.
    pub local_assumed_eqs: Vec<Equality>,
    /// The associated type application each type variable that stands for one stands for, by the
    /// variable's name: the variables `Scheme::named_applications` gives for the scheme assumed
    /// here. A report prints the application in the variable's place.
    pub named_applications: Map<Name, Arc<TypeNode>>,
    /// How many threads check the program's global values at once.
    pub num_worker_threads: usize,
    /// The type variable created for each generalized variable that stands for an opaque type,
    /// such as `#Std::repeat::?it`, by that variable's name. Substituting them once the inference
    /// is done gives the types the opaque ones stand for.
    pub opaque_instantiations: Map<Name, Arc<TyVar>>,
    /// When true, errors raised from elaborating a sub-expression are
    /// swallowed: that sub-expression keeps the expected type at its
    /// root and gets fresh type variables below (`set_fallback_types`),
    /// and elaboration continues on its siblings, so types can still be
    /// inferred around an unrelated type error elsewhere in the body.
    pub error_tolerant: bool,
}

impl TypeCheckContext {
    /// Print the entry count of each of the context's collections; a
    /// debugging aid for inspecting the context's growth.
    #[allow(dead_code)]
    pub fn show_sizes(&self) {
        println!("scope size = {}", self.scope.local.len());
        println!("substitution size = {}", self.substitution.data.len());
        println!("equalities size = {}", self.equalities.len());
        println!("predicates size = {}", self.predicates.len());
        println!("assumed_eqs size = {}", self.assumed_eqs.len());
        println!("assumed_preds size = {}", self.assumed_preds.len());
        println!("fixed_tyvars size = {}", self.fixed_tyvars.len());
        println!("local_assumed_eqs size = {}", self.local_assumed_eqs.len());
        println!("import_required size = {}", self.import_required.len());
    }

    /// Builds a fresh `TypeCheckContext` seeded with the given
    /// trait/type environment and worker pool size.
    pub fn new(
        trait_env: TraitEnv,
        type_env: TypeEnv,
        kind_env: KindEnv,
        import_statements: Map<Name, Vec<ImportStatement>>,
        num_worker_threads: usize,
        error_tolerant: bool,
    ) -> Self {
        let assumed_preds = trait_env.qualified_predicates();
        let assumed_eqs = trait_env.type_equalities();
        Self {
            tyvar_id: Default::default(),
            tyvar_sources: TyVarSources::default(),
            scope: Default::default(),
            type_env,
            trait_env: Arc::new(trait_env),
            kind_env: Arc::new(kind_env),
            import_statements: Arc::new(import_statements),
            current_module: None,
            substitution: Substitution::default(),
            predicates: vec![],
            equalities: vec![],
            assumed_preds: Arc::new(assumed_preds),
            assumed_eqs: Arc::new(assumed_eqs),
            fixed_tyvars: vec![],
            local_assumed_eqs: vec![],
            named_applications: Map::default(),
            import_required: vec![],
            num_worker_threads,
            opaque_instantiations: Map::default(),
            error_tolerant,
        }
    }

    /// Records that the expression or pattern at `span` is checked against the type variable named
    /// `tyvar_name`, so that a diagnostic naming that variable can point at it. `tyvar_name` must
    /// name a type variable the inference created. A `span` of `None` leaves the record as it
    /// stands.
    fn add_tyvar_source(&mut self, tyvar_name: Name, span: Option<Span>) {
        if let Some(span) = span {
            self.tyvar_sources.insert(
                &tyvar_name,
                TyVarSource {
                    span,
                    role: TyVarRole::ExpectedTypeOf,
                },
            );
        }
    }

    /// The sources this context records, together with those `checked` records for the type
    /// variables `checked` created. `checked` is a copy of this context that went on to check an
    /// expression. A variable that already exists here keeps the record of this context, a source
    /// or none, since that record matches the types this context prints; `checked` may have
    /// unified the variable with another one and given it that one's source.
    fn tyvar_sources_with_those_created_in(&self, checked: &TypeCheckContext) -> TyVarSources {
        assert!(
            checked.tyvar_id >= self.tyvar_id,
            "`checked` numbers its type variables from {}, below this context's {}",
            checked.tyvar_id,
            self.tyvar_id
        );
        self.tyvar_sources
            .with_those_created_in(&checked.tyvar_sources, self.tyvar_id)
    }

    /// Fresh type variable wrapped as `TypeNode`, with `src` registered
    /// as its source span. Useful as an unconstrained-but-typed
    /// placeholder when a child of an elaboration cannot be given a
    /// more specific type.
    pub fn fresh_ty_with_src(&mut self, src: &Option<Span>) -> Arc<TypeNode> {
        let tv = self.new_tyvar_star();
        self.add_tyvar_source(tv.name.clone(), src.clone());
        type_from_tyvar(tv)
    }

    /// In `error_tolerant` mode, swallow a soft `Err` so the caller can
    /// substitute a fallback value. Returns:
    ///
    /// - `Ok(Some(v))` — the original success;
    /// - `Ok(None)` — strict-mode behaviour would have returned `Err`,
    ///   but tolerant mode chooses to continue;
    /// - `Err(e)` — strict mode, re-raised for the caller's `?`.
    ///
    /// Use with `?.unwrap_or_else(|| <fallback>)` to keep the call site
    /// compact. The receiver is `&self` (only reads `error_tolerant`),
    /// so a `&mut self` fallback closure can still borrow `self` after
    /// the call.
    pub fn tolerate<T>(&self, res: Result<T, Errors>) -> Result<Option<T>, Errors> {
        match res {
            Ok(v) => Ok(Some(v)),
            Err(_) if self.error_tolerant => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// Unify `expected` and `found`, surfacing a type-mismatch error
    /// pointed at `source` on failure. In `error_tolerant` mode a
    /// unification mismatch is swallowed (`Ok(())`) so the caller can
    /// keep elaborating siblings; non-unification errors (e.g. an
    /// associated-type reduction failure) always propagate.
    fn unify_or_tolerated_mismatch(
        &mut self,
        expected: &Arc<TypeNode>,
        found: &Arc<TypeNode>,
        source: &Option<Span>,
    ) -> Result<(), Errors> {
        self.unify_or_tolerated(expected, found, |tc, e| {
            tc.create_type_mismatch_error(expected, found, e, source)
        })
    }

    /// Unify `ty1` and `ty2`, surfacing the error `report` builds from the
    /// unification error on failure. In `error_tolerant` mode a unification
    /// mismatch is swallowed (`Ok(())`) so the caller can keep elaborating
    /// siblings; non-unification errors always propagate.
    fn unify_or_tolerated(
        &mut self,
        ty1: &Arc<TypeNode>,
        ty2: &Arc<TypeNode>,
        report: impl FnOnce(&Self, &UnificationErr) -> Error,
    ) -> Result<(), Errors> {
        if let Err(e) = UnifOrOtherErr::extract_others(self.unify(ty1, ty2))? {
            if !self.error_tolerant {
                return Err(Errors::from_err(report(self, &e)));
            }
        }
        Ok(())
    }

    /// Validate `pat` and infer its type, returning the typed pattern
    /// and the variable bindings it introduces. Combines the two
    /// fallible steps into one `Result` so the caller can choose
    /// between propagating the error (strict mode) and substituting
    /// a fresh-tyvar pattern (`error_tolerant` mode).
    fn elaborate_pattern_binding(
        &mut self,
        pat: &Arc<PatternNode>,
    ) -> Result<(Arc<PatternNode>, Map<FullName, Arc<TypeNode>>), Errors> {
        self.validate_pattern(pat)?;
        pat.get_typed(self)
    }

    /// Combine `tolerate` with the canonical fresh-tyvar fallback for a
    /// failed pattern elaboration: on `Err` in `error_tolerant` mode,
    /// substitute a typed-throughout, empty-binding pattern so the
    /// surrounding walk can continue.
    pub fn tolerate_pattern_typed(
        &mut self,
        res: Result<(Arc<PatternNode>, Map<FullName, Arc<TypeNode>>), Errors>,
        pat: &Arc<PatternNode>,
    ) -> Result<(Arc<PatternNode>, Map<FullName, Arc<TypeNode>>), Errors> {
        Ok(self
            .tolerate(res)?
            .unwrap_or_else(|| (self.set_fallback_types_for_pattern(pat), Map::default())))
    }

    /// Assign a type to every node of `ei`: `ty` at the root and a fresh type
    /// variable at every descendant expression and pattern. The tolerant
    /// fallbacks substitute an unelaborated subtree for one whose elaboration
    /// failed, and every later tree walk relies on each node carrying a type
    /// (see `fix_types`), so the substitute is typed throughout.
    fn set_fallback_types(&mut self, ei: &Arc<ExprNode>, ty: Arc<TypeNode>) -> Arc<ExprNode> {
        let ei = self.resolve_names_by_scope(ei);
        let expr = self
            .map_types(
                &ei,
                &mut |tc, e| Ok(tc.fresh_ty_with_src(&e.source)),
                &mut |tc, p| Ok(tc.fresh_ty_with_src(&p.info.source)),
            )
            .unwrap_or_else(|_| unreachable!("fresh-type callbacks cannot fail"));
        expr.set_type(ty)
    }

    /// Pattern counterpart of `set_fallback_types`: a fresh type variable at
    /// the pattern and at each of its sub-patterns.
    fn set_fallback_types_for_pattern(&mut self, pat: &Arc<PatternNode>) -> Arc<PatternNode> {
        let pat = self.resolve_variants_by_scope(pat);
        self.map_types_for_pattern(&pat, &mut |tc, p| Ok(tc.fresh_ty_with_src(&p.info.source)))
            .unwrap_or_else(|_| unreachable!("fresh-type callbacks cannot fail"))
    }

    /// `ei`, a subtree whose elaboration failed, with each name in it resolved that one entity
    /// alone can stand for whatever the types are: a variable with one candidate, and the variant
    /// of a union pattern that one union in scope declares. The language server reads what the
    /// names of the subtree refer to from the result.
    pub fn resolve_names_by_scope(&self, ei: &Arc<ExprNode>) -> Arc<ExprNode> {
        ScopeNameResolver { tc: self }
            .visit_expr(ei, &mut VisitState::default())
            .expr
    }

    /// `pat`, a pattern whose elaboration failed or was skipped, with each variant of a union
    /// pattern in it resolved that one union in scope declares.
    fn resolve_variants_by_scope(&self, pat: &Arc<PatternNode>) -> Arc<PatternNode> {
        match &pat.pattern {
            Pattern::Var(_, _) => pat.clone(),
            Pattern::Struct(_, fields, _) => pat.set_struct_field_to_pat(
                fields
                    .iter()
                    .map(|(name, field_src, sub)| {
                        (
                            name.clone(),
                            field_src.clone(),
                            self.resolve_variants_by_scope(sub),
                        )
                    })
                    .collect(),
            ),
            Pattern::Union(variant, _, sub) => {
                let mut unions = self.type_env.tycons().iter().filter(|(tc, ti)| {
                    ti.declares_variant(&variant.name)
                        && variant.namespace.is_suffix_of(&tc.name.to_namespace())
                        && import::is_accessible(self.imported_statements(), &tc.name)
                });
                let pat = pat.set_union_pat(self.resolve_variants_by_scope(sub));
                match (unions.next(), unions.next()) {
                    (Some((tc, ti)), None) => {
                        pat.validate_variant_name(tc, ti).unwrap_or_else(|_| {
                            unreachable!(
                                "`{}` declares the variant `{}`",
                                tc.to_string(),
                                variant.to_string()
                            )
                        })
                    }
                    _ => pat,
                }
            }
        }
    }

    /// Resolve `tc`, the head of a struct literal or of a struct
    /// pattern, to its struct definition. In strict mode, an unknown
    /// or non-struct tycon is an error; in tolerant mode it degrades
    /// to `None`, letting the caller fall back to fresh type
    /// variables for the fields.
    pub fn resolve_struct_tycon(
        &self,
        tc: &Arc<TyCon>,
        source: &Option<Span>,
        strict: bool,
    ) -> Result<Option<&TyConInfo>, Errors> {
        match self.type_env.tycons().get(tc) {
            Some(ti) if ti.variant == TyConVariant::Struct => Ok(Some(ti)),
            Some(_) if strict => Err(Errors::from_msg_srcs(
                format!("Type `{}` is not a struct.", tc.to_string()),
                &[source],
            )),
            None if strict => Err(Errors::from_msg_srcs(
                format!("Unknown type name `{}`.", tc.to_string()),
                &[source],
            )),
            _ => Ok(None),
        }
    }

    /// Unify `expected_ty` with the struct type headed by `tc`, and give the type of each of that
    /// struct's fields by field name. `tycon_info` is the struct's definition, and is `None` where
    /// tolerant mode left the type name unresolved, which gives an empty map.
    fn compute_make_struct_field_tys(
        &mut self,
        tc: &Arc<TyCon>,
        tycon_info: Option<&TyConInfo>,
        expected_ty: &Arc<TypeNode>,
        source: &Option<Span>,
    ) -> Result<Map<Name, Arc<TypeNode>>, Errors> {
        let Some(ti) = tycon_info else {
            return Ok(Map::default());
        };
        let struct_ty = tc.get_struct_union_value_type(self);
        self.unify_or_tolerated_mismatch(expected_ty, &struct_ty, source)?;
        let field_tys = struct_ty.field_types(&self.type_env);
        Ok(ti
            .fields
            .iter()
            .zip(field_tys.iter())
            .map(|(f, ft)| (f.name.clone(), ft.clone()))
            .collect())
    }

    /// Type `expr` against `ty` with `var_ty`'s bindings pushed onto
    /// the scope for the duration of that call, then pop the
    /// bindings whether or not elaboration succeeded.
    fn unify_type_of_expr_with_scope(
        &mut self,
        expr: &Arc<ExprNode>,
        ty: Arc<TypeNode>,
        var_ty: &Map<FullName, Arc<TypeNode>>,
    ) -> Result<Arc<ExprNode>, Errors> {
        for (var_name, vt) in var_ty {
            assert!(var_name.is_local());
            self.scope
                .push(&var_name.name, Scheme::from_type(vt.clone()));
        }
        let result = self.unify_type_of_expr(expr, ty);
        for (var_name, _) in var_ty {
            self.scope.pop(&var_name.name);
        }
        result
    }

    /// Check that the arms of a typed `Match` cover every variant of the union it matches on.
    ///
    /// `cond_tc_info` carries the matched union's TyCon where an arm named a variant of it, and is
    /// `None` where every arm was of another shape, which leaves nothing to check. In
    /// `error_tolerant` mode the diagnostic is dropped, so that a match with an arm missing still
    /// yields its typed tree.
    fn validate_match_exhaustiveness_if_needed(
        &self,
        typed: &Arc<ExprNode>,
        cond_tc_info: Option<(Arc<TyCon>, TyConInfo)>,
    ) -> Result<(), Errors> {
        let Some((cond_tycon, cond_ti)) = cond_tc_info else {
            return Ok(());
        };
        let pats = typed.get_match_pat_vals().into_iter().map(|(pat, _)| pat);
        let exhaustiveness = Pattern::validate_match_cases_exhaustiveness(
            &cond_tycon,
            &cond_ti,
            &typed.source,
            pats,
        );
        if self.error_tolerant {
            Ok(())
        } else {
            exhaustiveness
        }
    }

    /// Validate a union-variant pattern for a `Match` arm: on the
    /// first union arm of the match, resolve the cond's TyCon and
    /// populate `cond_tc_info` so later arms can skip that step.
    /// Then check that `pat`'s variant name belongs to that union.
    fn validate_union_arm(
        &mut self,
        cond: &Arc<ExprNode>,
        cond_ty: &Arc<TypeNode>,
        pat: &Arc<PatternNode>,
        cond_tc_info: &mut Option<(Arc<TyCon>, TyConInfo)>,
    ) -> Result<Arc<PatternNode>, Errors> {
        if cond_tc_info.is_none() {
            *cond_tc_info = Some(self.resolve_match_cond_tycon(cond, cond_ty, pat)?);
        }
        let (tycon, ti) = cond_tc_info.as_ref().unwrap();
        pat.validate_variant_name(tycon, ti)
    }

    /// The TyCon of the matched value's type, with its `TyConInfo`, for a `Match` arm whose
    /// pattern names a union variant. The inference has to have settled `cond_ty` to a union TyCon
    /// by this point.
    fn resolve_match_cond_tycon(
        &mut self,
        cond: &Arc<ExprNode>,
        cond_ty: &Arc<TypeNode>,
        pat: &Arc<PatternNode>,
    ) -> Result<(Arc<TyCon>, TyConInfo), Errors> {
        let cond_ty = self.substitute_and_reduce_type(cond_ty)?;
        let Some(cond_tycon) = cond_ty.toplevel_tycon() else {
            return Err(Errors::from_msg_srcs(
                "The type of the matched value must be known at this point. Add type annotation to it."
                    .to_string(),
                &[&cond.source],
            ));
        };
        let cond_ti = self.type_env.tycon_info(&cond_tycon).clone();
        if cond_ti.variant != TyConVariant::Union {
            return Err(Errors::from_msg_srcs(
                format!(
                    "The matched value has non-union type `{}`, but it is matched on a variant pattern `{}`.",
                    self.report_names(&cond_ty.free_vars_vec()).ty(&cond_ty),
                    pat.pattern.to_string()
                ),
                &[&cond.source, &pat.info.source],
            ));
        }
        Ok((cond_tycon, cond_ti))
    }

    /// The import statements of the module the expression being checked belongs to.
    pub fn imported_statements(&self) -> &Vec<ImportStatement> {
        self.import_statements
            .get(&self.current_module.as_ref().unwrap().name)
            .unwrap()
    }

    /// A name no type variable of this context has taken, such as `#a3`. The `#` keeps it apart
    /// from every name a program can write.
    pub fn new_tyvar_name(&mut self) -> String {
        let id = self.tyvar_id;
        self.tyvar_id += 1;
        inference_tyvar_name(id)
    }

    /// A type variable of the given kind that no type of this context names yet.
    pub fn new_tyvar(&mut self, kind: Arc<Kind>) -> Arc<TyVar> {
        let name = self.new_tyvar_name();
        make_tyvar(&name, &kind)
    }

    /// A type variable of kind `*` that no type of this context names yet.
    pub fn new_tyvar_star(&mut self) -> Arc<TyVar> {
        self.new_tyvar(kind_star())
    }

    /// A type variable of the same kind as `tv`, under a name that no type of this context names
    /// yet.
    pub fn new_tyvar_by(&mut self, tv: &Arc<TyVar>) -> Arc<TyVar> {
        tv.set_name(self.new_tyvar_name())
    }

    /// Replaces each type variable of `ty` that the inference has settled by what it settled on.
    pub fn substitute_type(&self, ty: &Arc<TypeNode>) -> Arc<TypeNode> {
        self.substitution.substitute_type(ty)
    }

    /// Replaces each type variable of `ty` that the inference has settled, and then replaces each
    /// associated type in the result that the equalities in force decide the value of.
    pub fn substitute_and_reduce_type(
        &mut self,
        ty: &Arc<TypeNode>,
    ) -> Result<Arc<TypeNode>, Errors> {
        let ty = self.substitute_type(ty);
        self.reduce_type_by_equality(ty)
    }

    /// Replaces the type variables the inference has settled in the type `p` constrains.
    pub fn substitute_predicate(&self, p: &mut Predicate) {
        self.substitution.substitute_predicate(p)
    }

    /// Replaces the type variables the inference has settled throughout `eq`.
    pub fn substitute_equality(&self, eq: &mut Equality) {
        self.substitution.substitute_equality(eq)
    }

    /// How a report from this context prints `vars`, every type variable it mentions in the
    /// order it mentions them, apart from those a scheme it prints generalizes. Each variable that
    /// stands for an associated type application is printed as that application, under what the
    /// inference has settled so far.
    pub fn report_names(&self, vars: &[Arc<TyVar>]) -> ReportTyVarNames {
        let applications = self
            .named_applications
            .iter()
            .map(|(name, application)| (name.clone(), self.substitute_type(application)))
            .collect();
        ReportTyVarNames::new(
            vars,
            &applications,
            OpaqueApplicationForms::new(&self.trait_env),
        )
    }

    /// Build the error reported at `source` where a unification failed with
    /// `unif_err`: its headline, the sentence naming the two types that do
    /// not match or the constraint that could not be deduced, followed by
    /// the text `body` writes, with a source pointer for each type variable
    /// the report mentions. Where `unif_err` is the mismatch of the two types
    /// of `whole` themselves, the body alone is the message.
    ///
    /// # Arguments
    /// * `tyvar_sources` — where each type variable the report mentions arose.
    /// * `unif_err` — the error, under the substitution its types are to be
    ///   printed in.
    /// * `body_vars` — the type variables `body` prints, in the order it
    ///   prints them, apart from those a scheme it prints generalizes.
    /// * `body` — writes the text after the headline from the names the
    ///   report gives the type variables.
    fn create_mismatch_report(
        &self,
        tyvar_sources: &TyVarSources,
        unif_err: &UnificationErr,
        whole: Option<(&Arc<TypeNode>, &Arc<TypeNode>)>,
        body_vars: Vec<Arc<TyVar>>,
        source: &Option<Span>,
        body: impl FnOnce(&ReportTyVarNames) -> String,
    ) -> Error {
        let with_headline = !whole.is_some_and(|(ty1, ty2)| unif_err.is_mismatch_of(ty1, ty2));
        let mut tvs = vec![];
        if with_headline {
            unif_err.free_vars_to_vec(&mut tvs);
        }
        tvs.extend(body_vars);
        let names = self.report_names(&tvs);
        let body = body(&names);
        let msg = if with_headline {
            format!(
                "{}\n{}",
                names.rename_unification_error(unif_err).headline(),
                body
            )
        } else {
            body
        };
        let mut err = Error::from_msg_srcs(msg, &[source]);
        err.add_srcs(tyvar_sources.create_location_messages(names.vars(), &names, None));
        err
    }

    /// Writes into each resolution of an opaque type the type the inference found for it, and the
    /// equalities the checked definition assumes.
    ///
    /// Where `#Std::repeat::?it` was instantiated to a type variable that unification sent to
    /// `MapIterator (RangeIterator I64) a`, every resolution recorded for `Std::repeat`'s opaque
    /// type constructor comes out holding that type.
    ///
    /// The type is written in the variables of the signature the definition was checked against,
    /// in the flattened form (see `Scheme::flattened`). Where `Std::Iterator::flatten` was checked
    /// under `Item input = #app0`, its opaque type comes out as `FlattenIterator input #app0`, and
    /// the equality `Item input = #app0` comes with it.
    pub fn fill_opaque_concrete_types(
        &mut self,
        opaque_types: &mut Map<FullName, Vec<OpaqueTyConResolution>>,
    ) {
        let instantiations = self.opaque_instantiations.clone();
        for (k, v) in instantiations {
            let fullname_str = k.strip_prefix(WRAP_OPAQUE_TYVAR_PREFIX).unwrap();
            let opaque_tycon_name = FullName::parse(fullname_str).unwrap();
            let rhs = self
                .substitute_and_reduce_type(&type_from_tyvar(v))
                .unwrap_or_else(|_| panic!("failed to reduce opaque type rhs"));
            if let Some(resolutions) = opaque_types.get_mut(&opaque_tycon_name) {
                for resolution in resolutions {
                    assert!(resolution.rhs.is_none(), "opaque type rhs already filled");
                    resolution.rhs = Some(rhs.clone());
                    resolution.equalities = self.local_assumed_eqs.clone();
                }
            }
        }
    }

    /// The substitution that sends each of `tyvars` to a fresh type variable of the same kind.
    pub fn instantiate_tyvars(&mut self, tyvars: &[Arc<TyVar>]) -> Substitution {
        let mut sub = Substitution::default();
        for tv in tyvars {
            let new_tv = type_from_tyvar(self.new_tyvar_by(tv));
            let merge_ok = sub.merge(&Substitution::single(&tv.name, new_tv));
            assert!(merge_ok);
        }
        sub
    }

    /// Replaces every free type variable of `ty` by a fresh one of the same kind.
    pub fn instantiate_type(&mut self, ty: &Arc<TypeNode>) -> Arc<TypeNode> {
        let sub = self.instantiate_tyvars(&ty.free_vars_vec());
        sub.substitute_type(ty)
    }

    /// The type of `scheme`, with the constraints it is qualified by recorded in this context.
    ///
    /// Assumed constraints are recorded in the flattened form (see `Scheme::flattened`), the form
    /// in which the equalities rewrite each associated type application away.
    pub fn instantiate_scheme(
        &mut self,
        scheme: &Arc<Scheme>,
        mode: InstantiationMode,
    ) -> Result<Arc<TypeNode>, UnifOrOtherErr> {
        let scheme = match &mode {
            InstantiationMode::Require { .. } => scheme.clone(),
            InstantiationMode::Assume => scheme.flattened(&self.trait_env)?,
        };
        let mut preds = vec![];
        for pred in &scheme.predicates {
            preds.append(&mut pred.resolve_trait_aliases(&self.trait_env.aliases)?);
        }
        let mut eqs = scheme.equalities.clone();
        match mode {
            InstantiationMode::Require { site } => {
                if let Some(site) = &site {
                    assert!(
                        Arc::ptr_eq(&site.scheme, &scheme),
                        "the site of `{}` carries the scheme instantiated",
                        site.value.to_string()
                    );
                }
                // Instantiate type variables.
                let mut sub = Substitution::default();
                for tv in &scheme.gen_vars {
                    let new_tv = self.new_tyvar_by(tv);
                    // The diagnostic quotes the variable by the name the type gives it, so a
                    // variable the compiler named, which the source never writes, is left out.
                    if let Some(site) = &site {
                        if !is_generated_tyvar(&tv.name) {
                            self.tyvar_sources.insert(
                                &new_tv.name,
                                TyVarSource {
                                    span: site.span.clone(),
                                    role: TyVarRole::InstantiatedVarOf {
                                        tyvar: tv.clone(),
                                        value: site.value.clone(),
                                    },
                                },
                            );
                        }
                    }
                    let merge_ok = sub.merge(&Substitution::single(
                        &tv.name,
                        type_from_tyvar(new_tv.clone()),
                    ));
                    assert!(merge_ok);
                    // Record the variables that stand for opaque types, so that their concrete
                    // types can be read off after type checking.
                    if is_wrap_opaque_tyvar(&tv.name) {
                        assert!(
                            !self.opaque_instantiations.contains_key(&tv.name),
                            "Duplicate opaque type variable name: {}",
                            tv.name
                        );
                        self.opaque_instantiations
                            .insert(tv.name.clone(), new_tv.clone());
                    }
                }
                let ty = sub.substitute_type(&scheme.ty);
                for eq in &mut eqs {
                    sub.substitute_equality(eq);
                }
                // Add constraints to the TypeCheckerContext.
                for pred in &mut preds {
                    sub.substitute_predicate(pred);
                    pred.required_by = site.clone();
                }
                self.predicates.append(&mut preds);
                for eq in eqs {
                    self.add_equality(eq)?;
                }
                return Ok(ty);
            }
            InstantiationMode::Assume => {
                for tv in &scheme.gen_vars {
                    self.fixed_tyvars.push(tv.clone());
                }
                assert!(
                    self.named_applications.is_empty(),
                    "a context assumes one scheme"
                );
                self.named_applications = scheme.named_applications();
                for pred in preds {
                    let trait_id = pred.trait_id.clone();
                    let qual_pred_scm = QualPredScheme {
                        gen_vars: vec![],
                        qual_pred: QualPred {
                            pred_constraints: vec![],
                            eq_constraints: vec![],
                            kind_constraints: vec![],
                            predicate: pred,
                        },
                    };
                    insert_to_map_vec(
                        Arc::make_mut(&mut self.assumed_preds),
                        &trait_id,
                        qual_pred_scm,
                    );
                }
                for eq in eqs {
                    let assoc_ty = eq.assoc_type.clone();
                    let eq_scm = EqualityScheme {
                        gen_vars: vec![],
                        equality: eq.clone(),
                    };
                    insert_to_map_vec(Arc::make_mut(&mut self.assumed_eqs), &assoc_ty, eq_scm);
                    self.local_assumed_eqs.push(eq);
                }
                return Ok(scheme.ty.clone());
            }
        }
    }

    /// The type an annotation written in the source stands for: every `_` wildcard replaced by a
    /// fresh type variable for the inference to settle, and every named type variable by the
    /// generalized variable of that name, which carries the kind its signature gives it.
    ///
    /// A named type variable has to be one the value being checked generalizes; any other name is
    /// an error, and so is an annotation whose kinds do not fit. The kinds are checked while each
    /// `_` is still a wildcard, so that a report quotes it as the `_` the program writes.
    pub fn validate_type_annotation(
        &mut self,
        ty: &Arc<TypeNode>,
    ) -> Result<Arc<TypeNode>, Errors> {
        let mut fixed_sub = Substitution::default();
        let mut wildcard_sub = Substitution::default();
        for tv in ty.free_vars_vec() {
            let (sub, target) = if is_type_wildcard_tyvar(&tv.name) {
                // A `_` type wildcard asks for this type to be inferred: replace it
                // with a fresh inference variable, keeping the wildcard's kind, so
                // that it unifies freely.
                (&mut wildcard_sub, self.new_tyvar_by(&tv))
            } else if let Some(fixed_tv) =
                self.fixed_tyvars.iter().find(|fixed_tv| **fixed_tv == tv)
            {
                // A named type variable must be one generalized by the current
                // scheme. Substitute the fixed variable to carry over its kind.
                (&mut fixed_sub, fixed_tv.clone())
            } else {
                return Err(Errors::from_msg_srcs(
                    format!("Unknown type variable `{}`.", tv.name),
                    &[&ty.get_source()],
                ));
            };
            let merge_ok = sub.merge(&Substitution::single(&tv.name, type_from_tyvar(target)));
            assert!(merge_ok);
        }

        let with_fixed = fixed_sub.substitute_type(ty);
        with_fixed.kind(&self.kind_env)?;
        Ok(wildcard_sub.substitute_type(&with_fixed))
    }

    /// Perform typechecking: update the type substitution so that `ei` has
    /// type `ty`, and return the given AST augmented with inferred
    /// information.
    pub fn unify_type_of_expr(
        &mut self,
        ei: &Arc<ExprNode>,
        ty: Arc<TypeNode>,
    ) -> Result<Arc<ExprNode>, Errors> {
        grow_stack(|| {
            let ty_for_fallback = ty.clone();
            match self.unify_type_of_expr_inner(ei, ty) {
                Ok(e) => Ok(e),
                Err(_) if self.error_tolerant => {
                    // Swallow the failure and substitute the original
                    // subtree — the expected type at its root, fresh
                    // type variables below — so enclosing elaboration
                    // can keep going on sibling nodes.
                    Ok(self.set_fallback_types(ei, ty_for_fallback))
                }
                Err(errs) => Err(errs),
            }
        })
    }

    /// Elaborate `ei` against the expected type `ty`, one arm per `Expr`
    /// variant, returning the expression annotated with its inferred type.
    /// Each arm tolerates what it can in `error_tolerant` mode; what it
    /// cannot is raised as an error.
    ///
    /// **An arm elaborates its sub-expressions in the order the source
    /// writes them.** Elaborating one sub-expression leaves the type
    /// checker changed — a type variable bound, a predicate or an
    /// equality added to the pending ones — so each sub-expression is
    /// checked knowing what the ones before it settled, and type
    /// information flows from earlier sub-expressions to later ones.
    ///
    /// Programmers write with that flow in mind: the sub-expression
    /// that settles a type goes first and the one that needs it
    /// follows. An annotation is one way to settle it (`f(y : T, y.g)`),
    /// and an expression whose type is already known is another
    /// (`f(g(y), y.h)`, where `g`'s parameter type settles `y`). Where
    /// the type so settled is what lets an overloaded name pick one of
    /// its candidates, the order decides whether the program compiles,
    /// so changing it rejects programs that compile today.
    ///
    /// `Expr::App` is the compiler's own use of the rule: it elaborates
    /// the function before the argument, and elaborates the argument
    /// first where the source wrote the call as `x.f`, so that the
    /// receiver's type reaches the resolution of `f`.
    ///
    /// An arm that holds its sub-expressions in another order for a
    /// later stage — as the `Expr::MakeStruct` arm holds them in the
    /// struct's declaration order for code generation — reorders them
    /// after the walk rather than before it.
    fn unify_type_of_expr_inner(
        &mut self,
        ei: &Arc<ExprNode>,
        ty: Arc<TypeNode>,
    ) -> Result<Arc<ExprNode>, Errors> {
        let ei = ei.set_type(ty.clone());
        match &*ei.expr {
            Expr::Var(var) => {
                let mut candidates = self
                    .scope
                    .overloaded_candidates(&var.name, self.imported_statements());
                if ei.struct_act_func_in_index_syntax {
                    // If this variable `act_{field}` arises from struct index `obj[^field]`, filter candidates to struct accessor functions only.
                    candidates = candidates
                        .into_iter()
                        .filter(|(ns, _)| {
                            let full_name = FullName::new(ns, &var.name.name);
                            self.type_env.is_struct_act(&full_name).is_some()
                        })
                        .collect();
                }
                if candidates.is_empty() {
                    let src = ei
                        .source
                        .clone()
                        .or(self.current_module.as_ref().map(|m| m.source.clone()));
                    let mut err = Error::from_msg_srcs(
                        format!("Unknown name `{}`.", var.name.to_string()),
                        &[&src],
                    );
                    err.code = Some(ERR_UNKNOWN_NAME);
                    err.data = Some(Value::String(var.name.to_string()));
                    return Err(Errors::from_err(err));
                }
                let mut candidates_check_res: Vec<
                    Result<
                        (TypeCheckContext, NameSpace),
                        (TypeCheckContext, FullName, Arc<Scheme>, UnificationErr),
                    >,
                > = vec![];
                // The site of this use under each candidate. Each constraint the candidate's scheme
                // states carries that site.
                let mut sites_of_candidates = vec![];
                for (ns, scm) in &candidates {
                    let fullname = FullName::new(ns, &var.name.name);
                    let site = ei.source.clone().map(|span| {
                        Arc::new(InstantiationSite {
                            value: Arc::new(fullname.clone()),
                            scheme: scm.clone(),
                            expected_ty: ty.clone(),
                            span,
                        })
                    });
                    sites_of_candidates.extend(site.clone());
                    let mut tc = self.clone();
                    let var_ty = UnifOrOtherErr::extract_others(
                        tc.instantiate_scheme(&scm, InstantiationMode::Require { site }),
                    )?;
                    if let Err(e) = var_ty {
                        candidates_check_res.push(Err((tc, fullname, scm.clone(), e)))
                    } else if let Err(e) =
                        UnifOrOtherErr::extract_others(tc.unify(&var_ty.ok().unwrap(), &ty))?
                    {
                        candidates_check_res.push(Err((tc, fullname, scm.clone(), e)))
                    } else if let Err(e) = UnifOrOtherErr::extract_others(tc.reduce_predicates())? {
                        candidates_check_res.push(Err((tc, fullname, scm.clone(), e)))
                    } else {
                        candidates_check_res.push(Ok((tc, ns.clone())))
                    }
                }
                let ok_count = candidates_check_res
                    .iter()
                    .filter(|cand| cand.is_ok())
                    .count();
                if ok_count == 0 {
                    let failed_checks = candidates_check_res
                        .iter()
                        .filter_map(|cand| cand.as_ref().err())
                        .collect::<Vec<_>>();
                    let failures = failed_checks
                        .iter()
                        .map(|(tc, fullname, scm, e)| {
                            (
                                self.tyvar_sources_with_those_created_in(tc),
                                fullname,
                                tc.substitution.substitute_scheme(scm),
                                tc.substitution.substitute_unification_error(e),
                            )
                        })
                        .collect::<Vec<_>>();
                    // A constraint left from an earlier expression that already fails before any
                    // value of this name is checked is reported at the expression that required it.
                    let report_without_candidates = {
                        let mut without_candidates = self.clone();
                        let failure =
                            UnifOrOtherErr::extract_others(without_candidates.reduce_predicates())?
                                .err();
                        failure.and_then(|e| {
                            let site = e.required_by()?;
                            Some(without_candidates.create_use_mismatch_report_at_site(
                                &without_candidates.tyvar_sources,
                                site,
                                &e,
                            ))
                        })
                    };
                    // A constraint left from an earlier expression can also fail once this name
                    // settles the type it is on. When every candidate fails on one such constraint,
                    // it is reported at the expression that required it, with the types the failed
                    // check settled.
                    let report_at_earlier_use = report_without_candidates.or_else(|| {
                        let site = failed_checks
                            .iter()
                            .map(|(_, _, _, e)| e.required_by())
                            .reduce(|site1, site2| match (site1, site2) {
                                (Some(site1), Some(site2)) if Arc::ptr_eq(site1, site2) => {
                                    Some(site1)
                                }
                                _ => None,
                            })
                            .expect(
                                "a name with no candidate is reported before the candidates are checked",
                            )
                            .filter(|site| {
                                !sites_of_candidates
                                    .iter()
                                    .any(|own| Arc::ptr_eq(own, site))
                            })?;
                        let (tc, _, _, e) = failed_checks[0];
                        let (tyvar_sources, _, _, _) = &failures[0];
                        Some(tc.create_use_mismatch_report_at_site(tyvar_sources, site, e))
                    });
                    let at_earlier_use = report_at_earlier_use.is_some();
                    let mut error = if let Some(error) = report_at_earlier_use {
                        error
                    } else if let [(tyvar_sources, fullname, scm, e)] = failures.as_slice() {
                        self.create_use_mismatch_report(
                            tyvar_sources,
                            fullname,
                            scm,
                            &self.substitute_type(&ty),
                            e,
                            &ei.source,
                        )
                    } else {
                        self.create_no_candidate_matches_report(
                            &var.name,
                            &self.substitute_type(&ty),
                            &failures,
                            &ei.source,
                        )
                    };
                    error.code = Some(ERR_NO_VALUE_MATCH);
                    // The name this expression writes is what the editor offers to import, so a
                    // report on an earlier expression carries none.
                    error.data = (!at_earlier_use).then(|| Value::String(var.name.to_string()));
                    return Err(Errors::from_err(error));
                } else if ok_count >= 2 {
                    // FullName of candidates.
                    let candidates = candidates_check_res
                        .iter()
                        .filter_map(|cand| cand.as_ref().ok())
                        .map(|(_, ns)| FullName::new(&ns, &var.name.name))
                        .collect::<Vec<_>>();
                    let msg = NameResolutionContext::create_ambiguous_message(
                        &var.name.to_string(),
                        candidates.clone(),
                        true,
                    );
                    let mut err = Error::from_msg_srcs(msg, &[&ei.source]);
                    err.code = Some(ERR_AMBIGUOUS_NAME);
                    err.data = Some(Value::Array(
                        candidates
                            .iter()
                            .map(|name| Value::String(name.to_string()))
                            .collect(),
                    ));
                    return Err(Errors::from_err(err));
                } else {
                    // candidates.len() == 1
                    let (tc, ns) = candidates_check_res
                        .into_iter()
                        .find_map(|cand| cand.ok())
                        .unwrap();
                    *self = tc;
                    let ei = ei.set_var_namespace(ns);
                    let name = &ei.get_var().name;
                    if name.is_global() && !name.is_absolute() {
                        self.import_required.push(name.clone());
                    }
                    Ok(ei)
                }
            }
            Expr::Builtin(builtin) => {
                self.unify_or_tolerated_mismatch(&ty, &builtin.generic_ty, &ei.source)?;
                Ok(ei.clone())
            }
            Expr::App(fun, args) => {
                assert_eq!(args.len(), 1); // lambda of multiple arguments generated in optimization.
                let arg = args[0].clone();
                let arg_tv = self.new_tyvar_star();
                self.add_tyvar_source(arg_tv.name.clone(), arg.source.clone());
                let arg_ty = type_from_tyvar(arg_tv);
                // The source's order, as this function's comment requires: a
                // call written `x.f` elaborates `x` first, so the receiver's
                // type is settled when `f` is resolved and an overloaded `f`
                // can pick the candidate that takes it.
                if ei.app_order == AppSourceCodeOrderType::XDotF {
                    let arg = self.unify_type_of_expr(&arg, arg_ty.clone())?;
                    let fun = self.unify_type_of_expr(fun, type_arrow(arg_ty.clone(), ty))?;
                    Ok(ei.set_app_args(vec![arg]).set_app_func(fun))
                } else {
                    let fun = self.unify_type_of_expr(fun, type_arrow(arg_ty.clone(), ty))?;
                    let arg = self.unify_type_of_expr(&arg, arg_ty.clone())?;
                    Ok(ei.set_app_args(vec![arg]).set_app_func(fun))
                }
            }
            Expr::Lam(args, body) => {
                assert_eq!(args.len(), 1); // lambda of multiple arguments generated in optimization.
                let arg = args[0].clone();

                let arg_tv = self.new_tyvar_star();
                self.add_tyvar_source(arg_tv.name.clone(), ei.param_src.clone());
                let arg_ty = type_from_tyvar(arg_tv);

                let body_tv = self.new_tyvar_star();
                self.add_tyvar_source(body_tv.name.clone(), body.source.clone());
                let body_ty = type_from_tyvar(body_tv);

                let fun_ty = type_arrow(arg_ty.clone(), body_ty.clone());
                // In `error_tolerant` mode, swallowing the mismatch
                // lets us continue typing the body against `body_ty`
                // (a fresh tyvar), so the body still gets a
                // best-effort type.
                self.unify_or_tolerated_mismatch(&ty, &fun_ty, &ei.source)?;
                assert!(arg.name.is_local());
                self.scope.push(&arg.name.name, Scheme::from_type(arg_ty));
                let body = self.unify_type_of_expr(body, body_ty)?;
                self.scope.pop(&arg.name.name);
                Ok(ei.set_lam_body(body))
            }
            Expr::Let(pat, bound, val) => {
                // Pattern elaboration may fail on a malformed pattern
                // (unknown struct field, duplicate variable,
                // sub-pattern type mismatch). In
                // `error_tolerant` mode we still want to elaborate
                // `bound` and `val` so any nested cursor inside them
                // gets a useful type — fall back to a fresh-tyvar
                // pattern with no variable bindings.
                let elab = self.elaborate_pattern_binding(pat);
                let (pat, var_ty) = self.tolerate_pattern_typed(elab, pat)?;
                let pat_ty = pat.info.type_.as_ref().unwrap().clone();
                let bound = if bound.is_synthetic_lambda_param() {
                    // This `let` binds a lambda's parameter pattern. The parameter
                    // gets a type of its own, and a mismatch with the pattern is
                    // reported on the pattern, in terms of the lambda.
                    let param_ty = type_from_tyvar(self.new_tyvar_star());
                    let bound = self.unify_type_of_expr(bound, param_ty.clone())?;
                    self.unify_or_tolerated(&pat_ty, &param_ty, |tc, e| {
                        tc.create_param_pattern_error(&pat, &param_ty, &ty, e)
                    })?;
                    bound
                } else {
                    self.unify_type_of_expr(bound, pat_ty)?
                };
                let val = self.unify_type_of_expr_with_scope(val, ty, &var_ty)?;
                Ok(ei.set_let_pat(pat).set_let_bound(bound).set_let_value(val))
            }
            Expr::Match(cond, pat_vals) => {
                // First, perform type inference for the condition.
                let cond_tv = self.new_tyvar_star();
                self.add_tyvar_source(cond_tv.name.clone(), cond.source.clone());
                let cond_ty = type_from_tyvar(cond_tv);
                let cond = self.unify_type_of_expr(cond, cond_ty.clone())?;

                let mut cond_tc_info: Option<(Arc<TyCon>, TyConInfo)> = None;

                // Elaborate each arm. In `error_tolerant` mode every
                // per-arm validation (unreachable-after-otherwise,
                // pattern shape, variant name, pattern/cond type
                // mismatch) is swallowed so the typed `(pat, val)`
                // pair is still appended to `new_pat_vals` — the LSP
                // needs the value's typed subtree to drive dot
                // completion even when the surrounding match is
                // structurally broken.
                let mut new_pat_vals = vec![];
                let mut otherwise: Option<Arc<PatternNode>> = None;
                for (pat, val) in pat_vals {
                    if let Some(otherwise) = &otherwise {
                        if !self.error_tolerant {
                            return Err(Errors::from_msg_srcs(
                                format!(
                                    "Pattern after `{}` is unreachable.",
                                    otherwise.pattern.to_string()
                                ),
                                &[&pat.info.source],
                            ));
                        }
                    }

                    let pat = if pat.is_union() {
                        // In `error_tolerant` mode a failed variant
                        // check is swallowed and the arm keeps the
                        // unvalidated pattern; the pattern elaboration
                        // below can still type its sub-patterns from
                        // the variant's signature.
                        let validated =
                            self.validate_union_arm(&cond, &cond_ty, pat, &mut cond_tc_info);
                        self.tolerate(validated)?.unwrap_or_else(|| pat.clone())
                    } else {
                        // `pat` is not a union pattern, so we can use it as is.
                        otherwise = Some(pat.clone());
                        pat.clone()
                    };

                    // Type the pattern, then unify with cond. In
                    // `error_tolerant` mode sub-pattern type mismatches
                    // are already tolerated inside the elaboration
                    // itself; a pattern that still fails to elaborate
                    // (e.g. its shape cannot be validated) falls back
                    // to a fresh-tyvar pattern with no bindings.
                    let elab = self.elaborate_pattern_binding(&pat);
                    let (pat, var_ty) = self.tolerate_pattern_typed(elab, &pat)?;
                    let pat_ty = pat.info.type_.as_ref().unwrap().clone();
                    self.unify_or_tolerated_mismatch(&pat_ty, &cond_ty, &pat.info.source)?;

                    // Type the arm's value with the pattern's
                    // bindings in scope.
                    let val = self.unify_type_of_expr_with_scope(val, ty.clone(), &var_ty)?;
                    new_pat_vals.push((pat, val));
                }

                // Build the typed Match before the exhaustiveness
                // check so the typed tree survives even when the
                // check is swallowed in `error_tolerant` mode.
                let typed = ei.set_match_cond(cond).set_match_pat_vals(new_pat_vals);
                self.validate_match_exhaustiveness_if_needed(&typed, cond_tc_info)?;
                Ok(typed)
            }
            Expr::If(cond, then_expr, else_expr) => {
                let cond = self.unify_type_of_expr(cond, make_bool_ty())?;
                let then_expr = self.unify_type_of_expr(then_expr, ty.clone())?;
                let else_expr = self.unify_type_of_expr(else_expr, ty)?;
                Ok(ei
                    .set_if_cond(cond)
                    .set_if_then(then_expr)
                    .set_if_else(else_expr))
            }
            Expr::TyAnno(e, anno_ty) => {
                // In `error_tolerant` mode an ill-formed annotation
                // (e.g. one naming an unknown type variable) is
                // dropped, and the child is elaborated against the
                // contextual type.
                let validated = self.validate_type_annotation(&anno_ty);
                let anno_ty = self.tolerate(validated)?.unwrap_or_else(|| ty.clone());
                // After a successful unify, `ty` and `anno_ty` are
                // substitution-equivalent, so either could be the
                // child's expected type. After a tolerated mismatch
                // they diverge — honour `anno_ty` (the user's stated
                // intent) for the child either way.
                self.unify_or_tolerated_mismatch(&ty, &anno_ty, &ei.source)?;
                let e = self.unify_type_of_expr(e, anno_ty)?;
                Ok(ei.set_tyanno_expr(e))
            }
            Expr::MakeStruct(tc, fields) => {
                let strict = !self.error_tolerant;

                // 1. Resolve `tc` to its struct definition. Strict
                // mode errors out on unknown / non-struct names;
                // tolerant degrades to `None` so we can still type
                // each field expression against a fresh tyvar.
                // The definition is taken by value because the steps below
                // borrow the type checker mutably.
                let tycon_info = self.resolve_struct_tycon(tc, &ei.source, strict)?.cloned();

                // 2. Strict-only: pair each field with the declared
                // field it names, reporting a repeat, an omission and
                // an unknown name. The answer is the list in
                // declaration order, which step 5 takes; this call
                // takes only the errors, so that a field list the
                // struct cannot accept is reported before any field
                // expression is elaborated. Tolerant mode skips the
                // check so the user can keep typing inside a partially
                // written struct literal.
                if strict {
                    let ti = tycon_info
                        .as_ref()
                        .expect("strict mode resolves the head to a struct or reports an error");
                    make_struct_fields_in_declaration_order(ti, tc, fields, &ei.source)?;
                }

                // 3. Compute the `name -> expected field type` map
                // (after unifying the outer expected type with the
                // constructed struct type). An empty map when the
                // tycon didn't resolve, leaving every field
                // expression to be typed against a fresh tyvar.
                let known_field_tys =
                    self.compute_make_struct_field_tys(tc, tycon_info.as_ref(), &ty, &ei.source)?;

                // 4. Type each field expression, in the order the
                // literal writes them — see this function's own comment
                // for why the order is the source's. The expected type
                // comes from the field's name, so this walk needs no
                // help from the declaration's order.
                let mut typed_fields = fields.clone();
                for (name, _, field_expr) in typed_fields.iter_mut() {
                    let field_ty = match known_field_tys.get(name) {
                        Some(field_ty) => field_ty.clone(),
                        None => {
                            // No expected type to check the field expression against: the head
                            // names no struct, or the struct has no such field.
                            // `make_struct_fields_in_declaration_order` rejects both in strict
                            // mode and tolerates them in `error_tolerant` mode.
                            assert!(
                                self.error_tolerant,
                                "struct `{}` has no field `{}`",
                                tc.to_string(),
                                name
                            );
                            self.fresh_ty_with_src(&field_expr.source)
                        }
                    };
                    *field_expr = self.unify_type_of_expr(field_expr, field_ty)?;
                }

                // 5. Strict-only: put the typed fields in declaration
                // order, which is the order code generation reads the
                // values in. This is the walk step 2 ran, on the same
                // names, so it answers the same way; running it again
                // here is what lets step 4 walk the source's order.
                // Tolerant mode keeps the list as written — the
                // resulting typed tree may be structurally ill-formed
                // for codegen, but tolerant elaborates aren't fed to it.
                if strict {
                    let ti = tycon_info
                        .as_ref()
                        .expect("strict mode resolves the head to a struct or reports an error");
                    typed_fields =
                        make_struct_fields_in_declaration_order(ti, tc, &typed_fields, &ei.source)?;
                }

                Ok(ei.set_make_struct_fields(typed_fields))
            }
            Expr::ArrayLit(elems) => {
                // Prepare type of element.
                let elem_tv = self.new_tyvar_star();
                if let Some(first) = elems.first() {
                    self.add_tyvar_source(elem_tv.name.clone(), first.source.clone());
                } else if let Some(span) = ei.source.clone() {
                    self.tyvar_sources.insert(
                        &elem_tv.name,
                        TyVarSource {
                            span,
                            role: TyVarRole::ElementTypeOf,
                        },
                    );
                }
                let elem_ty = type_from_tyvar(elem_tv);

                let array_ty = type_tyapp(make_array_ty(), elem_ty.clone());
                // In `error_tolerant` mode, swallowing the mismatch
                // lets us continue typing each element against the
                // fresh `elem_ty`, so subtrees still get an inferred
                // type even when the outer expected type isn't an
                // array.
                self.unify_or_tolerated_mismatch(&ty, &array_ty, &ei.source)?;
                let elems = elems
                    .iter()
                    .map(|e| self.unify_type_of_expr(e, elem_ty.clone()))
                    .collect::<Result<Vec<_>, _>>()?;
                Ok(ei.set_array_lit_elems(elems))
            }
            Expr::FFICall(_, ret_ty, param_tys, is_var_args, args, is_io) => {
                let ret_ty = type_tycon(ret_ty);
                let ret_ty = if *is_io {
                    make_tuple_ty(vec![make_iostate_ty(), ret_ty])
                } else {
                    ret_ty
                };
                // In `error_tolerant` mode, swallowing the mismatch
                // lets us continue typing each argument against the
                // declared parameter type, so subtrees keep their
                // inferred type even when the outer expected return
                // type doesn't match the FFI signature.
                self.unify_or_tolerated_mismatch(&ty, &ret_ty, &ei.source)?;
                let mut typed_args = Vec::with_capacity(args.len());
                for (i, e) in args.iter().enumerate() {
                    let param_ty = if i < param_tys.len() {
                        // The explicitly given parameter type.
                        type_tycon(&param_tys[i])
                    } else if i == args.len() - 1 && *is_io {
                        // The last parameter is iostate for IO FFI call.
                        make_iostate_ty()
                    } else {
                        // An implicitly given parameter type (for variadic arguments).
                        assert!(*is_var_args);
                        let tv = self.new_tyvar_star();
                        self.add_tyvar_source(tv.name.clone(), e.source.clone());
                        type_from_tyvar(tv)
                    };
                    typed_args.push(self.unify_type_of_expr(e, param_ty)?);
                }
                Ok(ei.set_ffi_call_args(typed_args))
            }
            Expr::Eval(side, main) => {
                let side_tv = self.new_tyvar_star();
                self.add_tyvar_source(side_tv.name.clone(), side.source.clone());
                let side = self.unify_type_of_expr(side, type_from_tyvar(side_tv))?;
                let main = self.unify_type_of_expr(main, ty)?;
                Ok(ei.set_eval_main(main).set_eval_side(side))
            }
        }
    }

    /// Reject a pattern the elaboration cannot make sense of: a struct head
    /// that names no struct, an unknown or duplicated field name, an
    /// ill-formed type annotation, or a variable name bound twice. Recurses
    /// into the sub-patterns.
    fn validate_pattern(&mut self, pat: &PatternNode) -> Result<(), Errors> {
        // In `error_tolerant` mode every gate below is downgraded to a
        // no-op so a single bad sub-check doesn't bail out of the whole
        // walk — siblings still get a chance to validate, and the
        // tolerant variants of `pattern.rs::get_typed` cope with any
        // structural slip that validation would otherwise have caught.
        let tolerate = self.error_tolerant;
        match &pat.pattern {
            Pattern::Var(_, opt_ty) => {
                if let Some(anno_ty) = opt_ty {
                    if let Err(e) = self.validate_type_annotation(anno_ty) {
                        if !tolerate {
                            return Err(e);
                        }
                    }
                }
            }
            Pattern::Struct(tc, pats, _) => {
                // The head has to name a struct: the sub-patterns are matched against that
                // struct's fields, and the value is destructured in its field order.
                let tycon_info = self.resolve_struct_tycon(tc, &pat.info.source, !tolerate)?;
                if !tolerate {
                    // Every way the field list is wrong is reported together, as it is for a
                    // struct literal.
                    let mut errors = duplicate_field_errors(tc, pats);
                    if let Some(ti) = tycon_info {
                        let struct_field_names =
                            ti.fields.iter().map(|f| f.name.clone()).collect::<Set<_>>();
                        for (name, field_src, _) in pats {
                            if !struct_field_names.contains(name) {
                                errors.append(unknown_field_error(tc, name, field_src));
                            }
                        }
                    }
                    errors.to_result()?;
                }
                for (_, _, p) in pats {
                    if let Err(e) = self.validate_pattern(p) {
                        if !tolerate {
                            return Err(e);
                        }
                    }
                }
            }
            Pattern::Union(_, _, subpat) => {
                if let Err(e) = self.validate_pattern(subpat) {
                    if !tolerate {
                        return Err(e);
                    }
                }
            }
        }
        if pat.pattern.has_duplicate_vars() && !tolerate {
            return Err(Errors::from_msg_srcs(
                "Duplicate name defined by pattern.".to_string(),
                &[&pat.info.source],
            ));
        }
        Ok(())
    }

    /// The expression or pattern each type variable the inference created arose at.
    pub fn tyvar_sources(&self) -> &TyVarSources {
        &self.tyvar_sources
    }

    /// Build the error saying that `value`, of type scheme `scm`, used by the expression at
    /// `source`, does not match `expected_ty`, the type the expression expects of it. `e` is the
    /// failure of unifying the two or of deducing a constraint of `scm`.
    fn create_use_mismatch_report(
        &self,
        tyvar_sources: &TyVarSources,
        value: &FullName,
        scm: &Arc<Scheme>,
        expected_ty: &Arc<TypeNode>,
        e: &UnificationErr,
        source: &Option<Span>,
    ) -> Error {
        // A value with no type variable of its own, mismatched with the expected type as a whole,
        // is reported by the sentence naming the two types.
        let whole = scm.gen_vars.is_empty().then(|| (&scm.ty, expected_ty));
        let mut tvs = vec![];
        scm.free_vars_to_vec(&mut tvs);
        expected_ty.free_vars_to_vec(&mut tvs);
        // The variable standing for a `*x` has a name the source never writes, so the message
        // quotes the `*x`.
        let subject = if value.is_bind_result() {
            let src = source
                .as_ref()
                .expect("the variable for the result of a `*x` spans the `*x`");
            match short_span_snippet(src) {
                Some(snippet) => format!("`{}`", snippet),
                None => "This expression".to_string(),
            }
        } else {
            format!("`{}`", value.to_string())
        };
        self.create_mismatch_report(tyvar_sources, e, whole, tvs, source, |names| {
            format!(
                "{} of type `{}` does not match the expected type `{}`.",
                subject,
                names.scheme(scm),
                names.ty(expected_ty),
            )
        })
    }

    /// Build the error saying that the use `site` does not match the type it was expected to have,
    /// with the types this context has inferred so far. `e` is the failure of deducing a constraint
    /// of the scheme of that use.
    fn create_use_mismatch_report_at_site(
        &self,
        tyvar_sources: &TyVarSources,
        site: &InstantiationSite,
        e: &UnificationErr,
    ) -> Error {
        self.create_use_mismatch_report(
            tyvar_sources,
            &site.value,
            &self.substitution.substitute_scheme(&site.scheme),
            &self.substitute_type(&site.expected_ty),
            &self.substitution.substitute_unification_error(e),
            &Some(site.span.clone()),
        )
    }

    /// Build the error reported at `source` where none of the values the
    /// name `name` stands for has the type `expected_ty`: a line naming the
    /// expected type, then a line for each value in `failures` with its
    /// type and the headline of its error.
    ///
    /// A type variable of the expected type keeps one name across the
    /// lines. The other type variables of a line come from the check of
    /// that value alone, so a line's own names are its own, and a pointer
    /// to the source of one carries the line's number.
    ///
    /// # Arguments
    /// * `failures` — for each value: the sources of the type variables, those of this context
    ///   together with those its check created; its full name; and its type and its error under the
    ///   substitution of that check.
    fn create_no_candidate_matches_report(
        &self,
        name: &FullName,
        expected_ty: &Arc<TypeNode>,
        failures: &[(TyVarSources, &FullName, Arc<Scheme>, UnificationErr)],
        source: &Option<Span>,
    ) -> Error {
        let expected_tvs = expected_ty.free_vars_vec();
        let line_names = |own_tvs: &[Arc<TyVar>]| {
            let mut tvs = expected_tvs.clone();
            tvs.extend(own_tvs.iter().cloned());
            self.report_names(&tvs)
        };

        let names = line_names(&[]);
        let mut lines = vec![format!(
            "No value named `{}` matches the expected type `{}`.",
            name.to_string(),
            names.ty(expected_ty),
        )];
        let mut srcs = self
            .tyvar_sources
            .create_location_messages(&expected_tvs, &names, None);
        for (ref_no, (tyvar_sources, fullname, scm, e)) in (1..).zip(failures) {
            let mut own_tvs = vec![];
            scm.free_vars_to_vec(&mut own_tvs);
            e.free_vars_to_vec(&mut own_tvs);
            own_tvs.retain(|tv| !expected_tvs.contains(tv));
            let names = line_names(&own_tvs);
            lines.push(format!(
                "- ({}) `{}` of type `{}`: {}",
                ref_no,
                fullname.to_string(),
                names.scheme(scm),
                names.rename_unification_error(e).headline(),
            ));
            srcs.append(&mut tyvar_sources.create_location_messages(
                &own_tvs,
                &names,
                Some(ref_no),
            ));
        }
        let mut err = Error::from_msg_srcs(lines.join("\n"), &[source]);
        err.add_srcs(srcs);
        err
    }

    /// Build the type mismatch error pointed at `source`, where unifying
    /// `expected_ty` and `found_ty` failed with `unif_err`: the headline of
    /// `unif_err`, then the expected type and the found one. Where `unif_err`
    /// is the mismatch of the two types themselves, the sentence naming them
    /// is the message.
    fn create_type_mismatch_error(
        &self,
        expected_ty: &Arc<TypeNode>,
        found_ty: &Arc<TypeNode>,
        unif_err: &UnificationErr,
        source: &Option<Span>,
    ) -> Error {
        let expected_ty = self.substitute_type(expected_ty);
        let found_ty = self.substitute_type(found_ty);
        let unif_err = self.substitution.substitute_unification_error(unif_err);
        let mut tvs = expected_ty.free_vars_vec();
        found_ty.free_vars_to_vec(&mut tvs);
        self.create_mismatch_report(
            &self.tyvar_sources,
            &unif_err,
            Some((&expected_ty, &found_ty)),
            tvs,
            source,
            |names| {
                format!(
                    "Expected `{}`, found `{}`.",
                    names.ty(&expected_ty),
                    names.ty(&found_ty),
                )
            },
        )
    }

    /// Build the error reported where a lambda's parameter pattern `pat` does
    /// not match the type `param_ty` the lambda takes there, unifying the two
    /// having failed with `unif_err`. It names the pattern's type and the
    /// parameter's, then the type the lambda is expected to have, whose result
    /// is `body_ty`, after the headline of `unif_err` where that error lies
    /// inside the two types.
    fn create_param_pattern_error(
        &self,
        pat: &Arc<PatternNode>,
        param_ty: &Arc<TypeNode>,
        body_ty: &Arc<TypeNode>,
        unif_err: &UnificationErr,
    ) -> Error {
        let pat_ty = self.substitute_type(pat.info.type_.as_ref().unwrap());
        let param_ty = self.substitute_type(param_ty);
        let lambda_ty = type_arrow(param_ty.clone(), self.substitute_type(body_ty));
        let unif_err = self.substitution.substitute_unification_error(unif_err);
        let mut tvs = pat_ty.free_vars_vec();
        lambda_ty.free_vars_to_vec(&mut tvs);
        self.create_mismatch_report(
            &self.tyvar_sources,
            &unif_err,
            Some((&pat_ty, &param_ty)),
            tvs,
            &pat.info.source,
            |names| {
                format!(
                    "This pattern matches a value of type `{}`, but the parameter of the lambda has type `{}`.\nThe lambda is expected to have type `{}`.",
                    names.ty(&pat_ty),
                    names.ty(&param_ty),
                    names.ty(&lambda_ty),
                )
            },
        )
    }

    /// Panics unless no inference has run in this context yet: no type variable issued, an empty
    /// substitution, and no pending predicate, equality, fixed type variable or required import.
    pub fn assert_freshness(&self) {
        assert!(self.tyvar_id == 0);
        assert!(self.substitution.is_empty());
        assert!(self.predicates.is_empty());
        assert!(self.equalities.is_empty());
        assert!(self.local_assumed_eqs.is_empty());
        assert!(self.fixed_tyvars.is_empty());
        assert!(self.import_required.is_empty());
    }

    /// Checks that `lhs` and `rhs` describe the same values: each of the two, instantiated under
    /// the constraints it states, has the type of the other and meets what the other requires.
    ///
    /// The context has to be one in which no inference has run.
    ///
    /// # Arguments
    /// * `fixed_tyvars` — the type variables that stand for themselves, which neither scheme may
    ///   give a type. A type one of them stands for is one both schemes speak about and neither
    ///   chooses, so what they say about it has to agree rather than fit together.
    pub fn check_scheme_equivalent(
        self: &TypeCheckContext,
        lhs: &Arc<Scheme>,
        rhs: &Arc<Scheme>,
        fixed_tyvars: &[Arc<TyVar>],
    ) -> Result<(), UnifOrOtherErr> {
        self.assert_freshness();
        let check_one = |lhs: &Arc<Scheme>, rhs: &Arc<Scheme>| {
            let mut tc = self.clone();
            tc.fixed_tyvars.extend_from_slice(fixed_tyvars);
            tc.check_scheme_equivalent_one(lhs, rhs)
        };
        check_one(lhs, rhs)?;
        check_one(rhs, lhs)?;
        Ok(())
    }

    /// The types `instance` gives the type variables of `general`, where `instance` is `general`
    /// with its type variables given types. The variables of a scheme here are the ones it
    /// generalizes and the opaque type variables, which it leaves free. A variable that stands as
    /// an argument of an equality on an opaque type besides the opaque type itself, as `b` in
    /// `Rebuild ?r b = Array b`, belongs to that equality alone, and the answer leaves it out.
    ///
    /// A variable `general` writes in its type is given the type `instance` writes in its place. A
    /// variable it writes in its equalities alone is given the type the equalities of `instance`
    /// deduce for it: for `general` of `[?it : Iterator, Item ?it = e] c -> ?it` and `instance` of
    /// `[?iter : Iterator, Item ?iter = f] Src -> ?iter`, the answer is
    /// `{c -> Src, ?it -> ?iter, e -> f}`. A type the equalities deduce may be an associated type
    /// application `instance` writes: for `general` of `[d : Iterator, Item d = e, e : ToString]
    /// d -> I64` and `instance` of `[d : Iterator, Item d : ToString] d -> I64`, `e` is given
    /// `Item d`.
    ///
    /// # Returns
    /// `None` where `instance` is not `general` with its type variables given types.
    pub fn instance_substitution(
        &self,
        general: &Arc<Scheme>,
        instance: &Arc<Scheme>,
    ) -> Option<Substitution> {
        self.assert_freshness();
        let mut tc = self.clone();
        let instance_ty = tc
            .instantiate_scheme(instance, InstantiationMode::Assume)
            .unwrap_or_else(|_| {
                panic!(
                    "the constraints of `{}` are validated where it is written",
                    instance.to_string()
                )
            });
        // The opaque type variables of `instance` stand for themselves too.
        instance.free_vars_to_vec(&mut tc.fixed_tyvars);
        let instance_vars = instance.all_vars();
        let fresh = tc.instantiate_tyvars(&general.all_vars());
        tc.unify(&instance_ty, &fresh.substitute_type(&general.ty))
            .ok()?;
        // The predicates of `general` are left out: a predicate gives a type variable no type, so
        // the type and the equalities are what decide the answer.
        for eq in &general.equalities {
            let mut eq = eq.clone();
            fresh.substitute_equality(&mut eq);
            tc.add_equality(eq).ok()?;
        }

        // Express each type given to a variable of `general` in the variables of `instance`,
        // replacing each variable made for an associated type application by that application.
        let expansion = expansion_of(&tc.named_applications);
        let mut general_to_instance = Substitution::default();
        let related_vars = general
            .all_vars()
            .into_iter()
            .filter(|tv| is_opaque_tyvar(&tv.name) || general.generalizes(&tv.name));
        for tv in related_vars {
            let ty = expansion.substitute_type(
                &tc.substitution
                    .substitute_type(&fresh.substitute_type(&type_from_tyvar(tv.clone()))),
            );
            let given_a_type = ty
                .free_vars_vec()
                .iter()
                .all(|fv| instance_vars.contains(fv));
            if !given_a_type {
                // `Scheme::flattened` has every opaque type variable of a signature
                // stand outside of associated type applications, where `instance` gives it a type.
                assert!(
                    !is_opaque_tyvar(&tv.name),
                    "the opaque type variable `{}` of a signature is given no type",
                    tv.name
                );
                return None;
            }
            assert!(general_to_instance.merge(&Substitution::single(&tv.name, ty)));
        }
        Some(general_to_instance)
    }

    /// Checks that `rhs` is at least as general as `lhs`: assuming what `lhs` states, the type of
    /// `rhs` unifies with the type of `lhs`, and every constraint `rhs` requires is deduced.
    ///
    /// The inference this performs stays in the context, so the caller gives it a context it uses
    /// for this check alone.
    fn check_scheme_equivalent_one(
        self: &mut TypeCheckContext,
        lhs: &Arc<Scheme>,
        rhs: &Arc<Scheme>,
    ) -> Result<(), UnifOrOtherErr> {
        let lhs = self.instantiate_scheme(lhs, InstantiationMode::Assume)?;
        let rhs = self.instantiate_scheme(rhs, InstantiationMode::Require { site: None })?;
        self.unify(&lhs, &rhs)?;
        self.reduce_predicates()?;
        if self.predicates.len() > 0 {
            let pred = &self.predicates[0];
            let e = UnificationErr::Unsatisfiable(pred.clone());
            return Err(UnifOrOtherErr::UnifErr(e));
        }
        if self.equalities.len() > 0 {
            let eq = &self.equalities[0];
            let e = UnificationErr::Disjoint(eq.lhs(), eq.value.clone());
            return Err(UnifOrOtherErr::UnifErr(e));
        }
        Ok(())
    }

    /// Check that `expr` matches `expect_scm` and return the
    /// expression annotated with inferred types on every subnode.
    ///
    /// # Returns
    /// `Ok` carries the typed expression with the substitution applied
    /// throughout, together with the diagnostics that were tolerated —
    /// holes, types left undetermined, predicates and equalities that
    /// went unmet — so an `Ok` whose `Errors` is non-empty is a program
    /// with errors in it. `Err` carries a failure that left no typed
    /// expression at all.
    pub fn check_type(
        &mut self,
        expr: Arc<ExprNode>,
        expect_scm: Arc<Scheme>,
    ) -> Result<(Arc<ExprNode>, Errors), Errors> {
        self.assert_freshness();

        let specified_ty = UnifOrOtherErr::extract_others(
            self.instantiate_scheme(&expect_scm, InstantiationMode::Assume),
        )?;
        if let Err(e) = specified_ty {
            return Err(Errors::from_err(self.undeducible_error(e, &expr.source)));
        }
        let specified_ty = specified_ty.ok().unwrap();

        // Hard step 1: unify. Failure here is a real type mismatch and
        // there is no useful typed expression to keep.
        let expr = self.unify_type_of_expr(&expr, specified_ty.clone())?;

        // The tolerant path's only invariant is "every node has an
        // inferred type". `check_all_typed` verifies it here, before
        // `fix_types` reads the types and aborts the process on a
        // missing one, so a fallback that leaves part of the tree
        // untyped surfaces as a failed request.
        if self.error_tolerant {
            self.check_all_typed(&expr)?;
        }

        // Hard step 2: substitute every node's type. This walks the
        // tree but does not check that types are fully determined.
        // Failure means substitute_and_reduce_type itself failed (e.g.
        // an associated-type reduction blew up), which is rare and
        // again leaves no usable typed expression.
        let expr = self.fix_types(expr)?;

        // From here on we have a fully substituted typed expression.
        // Tolerated diagnostics are collected as a cascade — each
        // layer is reported only if every earlier layer was clean,
        // since later diagnostics are usually consequences of earlier
        // ones and showing both is just noise. The typed expression is
        // returned beside whichever layer is reported.
        //
        // Order (see also doc on `check_types_are_fixed`):
        //   hole > cannot-infer > predicate > equality
        //
        // - hole > cannot-infer: a hole introduces `Std::#hole : a`
        //   which is the most common source of indeterminate types.
        // - cannot-infer > predicate / equality: an unresolved type
        //   variable usually leaves predicates and equalities
        //   unsolved.
        // - predicate > equality: an unsatisfied trait constraint
        //   often leaves an associated type unable to be reduced,
        //   which then surfaces as a disjoint equality.

        // In `error_tolerant` mode (LSP completion's live-buffer
        // elaborate) every diagnostic layer below is skipped:
        //
        // - Holes are intentional in completion (the cursor itself
        //   resolves to `Std::#hole`), so reporting them is noise.
        // - Unresolved tyvars are expected: the tolerant cases in
        //   `unify_type_of_expr_inner` fall back to fresh tyvars
        //   when a child can't be constrained.
        // - Predicate / equality residue is likewise expected: the
        //   tolerant path may have accumulated inconsistent
        //   constraints from partially failed sub-expressions, and
        //   surfacing them as diagnostics confuses the LSP without
        //   helping the user.
        if self.error_tolerant {
            return Ok((expr, Errors::empty()));
        }

        // Pre-extract the source span so the error-construction
        // helpers below can borrow it independently of `expr` (which
        // each early-return consumes).
        let src = expr.source.clone();

        // Layer 1: holes.
        let hole_errors = collect_hole_errors(&expr, self);
        if hole_errors.has_diagnostics() {
            return Ok((expr, hole_errors));
        }

        // Layer 2: cannot-infer.
        if let Err(e) = self.check_types_are_fixed(&expr) {
            return Ok((expr, e));
        }

        // Layer 3: predicates. `reduce_predicates` itself can fail
        // with a non-unification diagnostic; treat that as a hard
        // failure (return `Err` from `check_type`, not just a
        // tolerated error).
        if let Err(e) = UnifOrOtherErr::extract_others(self.reduce_predicates())? {
            return Ok((expr, Errors::from_err(self.undeducible_error(e, &src))));
        }
        if self.predicates.len() > 0 {
            // `reduce_predicates` puts the predicates a use required first, so the report points
            // at a use when one is left.
            let pred = &self.predicates[0];
            let e = UnificationErr::Unsatisfiable(pred.clone());
            return Ok((expr, Errors::from_err(self.undeducible_error(e, &src))));
        }

        // Layer 4: equalities.
        if self.equalities.len() > 0 {
            let eq = &self.equalities[0];
            let e = UnificationErr::Disjoint(eq.lhs(), eq.value.clone());
            return Ok((expr, Errors::from_err(self.undeducible_error(e, &src))));
        }

        Ok((expr, Errors::empty()))
    }

    /// The expression annotated with the types inferred on every subnode, and the scheme of `expr`
    /// that holds wherever `expr` stands: the type of `expr` with each of its type variables
    /// generalized, under the trait constraints and the equalities those variables still have to
    /// satisfy.
    ///
    /// Reports as errors, as `check_type` does: a hole; a type variable that appears in a subnode
    /// but not in the type of `expr`, which no use of `expr` can determine; a constraint on
    /// anything other than the type variables of that type; a constraint that the equalities of the
    /// scheme reduce to one on a type that does not implement the trait; and a constraint left on
    /// an associated type of a type headed by a type constructor.
    ///
    /// # Arguments
    /// * `itself` — the global value `expr` is the body of, which the program does not declare,
    ///   if any. While `expr` is inferred, `itself` is a global value of one type, the type of
    ///   `expr`, which is generalized only after the whole of `expr` is inferred, as in a recursive
    ///   `let` of ML. A name in `expr` is resolved among `itself` and the other global values as in
    ///   a body whose type is declared, so a name that `itself` and another value both fit is
    ///   ambiguous.
    ///
    /// # Examples
    /// `|x| x.to_string` is given `[a : Std::ToString] a -> Std::String`. With `itself` named
    /// `fact`, `|n| if n == 0 { 1 } else { n * fact(n - 1) }` is given `Std::I64 -> Std::I64`.
    pub fn infer_scheme(
        &mut self,
        expr: Arc<ExprNode>,
        itself: Option<&FullName>,
    ) -> Result<(Arc<ExprNode>, Arc<Scheme>), Errors> {
        self.assert_freshness();
        let src = expr.source.clone();
        let ty = self.fresh_ty_with_src(&src);
        let globals = self.scope.global.clone();
        if let Some(itself) = itself {
            assert!(
                globals.iter().all(|(name, _)| name != itself),
                "`{}`, inferred as an undeclared global value, is declared in the program",
                itself.to_string()
            );
            let mut with_itself = (*globals).clone();
            with_itself.push((itself.clone(), Scheme::from_type(ty.clone())));
            self.scope.set_globals(with_itself);
        }
        let expr = self.unify_type_of_expr(&expr, ty.clone());
        self.scope.global = globals;
        self.generalize_inferred(expr?, ty, &src)
    }

    /// `expr`, whose type has been unified with `ty`, with its types fixed, and the scheme of `ty`,
    /// with the errors reported that `infer_scheme` reports.
    ///
    /// # Arguments
    /// * `src` — where the expression whose scheme is inferred stands, at which a constraint no use
    ///   required is reported.
    fn generalize_inferred(
        &mut self,
        expr: Arc<ExprNode>,
        ty: Arc<TypeNode>,
        src: &Option<Span>,
    ) -> Result<(Arc<ExprNode>, Arc<Scheme>), Errors> {
        let expr = self.fix_types(expr)?;
        let hole_errors = collect_hole_errors(&expr, self);
        if hole_errors.has_diagnostics() {
            return Err(hole_errors);
        }
        // The constraints are reduced while the type variables are free to be bound, so that an
        // instance deduces a constraint on a type built of them.
        if let Err(e) = UnifOrOtherErr::extract_others(self.reduce_predicates())? {
            return Err(Errors::from_err(self.undeducible_error(e, src)));
        }
        let ty = self.substitute_and_reduce_type(&ty)?;
        let gen_vars = ty.free_vars_vec();
        let generalizes = |vars: &[Arc<TyVar>]| {
            vars.iter()
                .all(|var| gen_vars.iter().any(|gen_var| gen_var.name == var.name))
        };
        let mut predicates = mem::take(&mut self.predicates);
        for pred in &mut predicates {
            self.substitute_predicate(pred);
        }
        let mut equalities = mem::take(&mut self.equalities);
        for eq in &mut equalities {
            self.substitute_equality(eq);
        }
        // A constraint on a variable the scheme does not generalize is one the expression leaves
        // unsatisfied.
        let unsatisfied_pred = predicates
            .iter()
            .filter(|pred| {
                let mut vars = vec![];
                pred.free_vars_to_vec(&mut vars);
                !generalizes(&vars)
            })
            .map(|pred| UnificationErr::Unsatisfiable(pred.clone()));
        let unsatisfied_eq = equalities
            .iter()
            .filter(|eq| {
                let mut vars = vec![];
                eq.free_vars_to_vec(&mut vars);
                !generalizes(&vars)
            })
            .map(|eq| UnificationErr::Disjoint(eq.lhs(), eq.value.clone()));
        if let Some(e) = unsatisfied_pred.chain(unsatisfied_eq).next() {
            return Err(Errors::from_err(self.undeducible_error(e, src)));
        }
        // A use of the scheme assumes its equalities, with its generalized variables standing for
        // themselves, as `check_type` assumes those of a declared scheme in the body. Reduce the
        // type and the type of each constraint under these equalities, and deduce again each
        // constraint whose type changes: this decides a constraint on an associated type that an
        // equality gives a type.
        let assumed_eqs = self.assumed_eqs.clone();
        let fixed_count = self.fixed_tyvars.len();
        for eq in &equalities {
            let eq_scm = EqualityScheme {
                gen_vars: vec![],
                equality: eq.clone(),
            };
            insert_to_map_vec(Arc::make_mut(&mut self.assumed_eqs), &eq.assoc_type, eq_scm);
        }
        self.fixed_tyvars.extend(gen_vars.iter().cloned());
        let reduced_ty = self.reduce_type_by_equality(ty);
        let reduced = collect_results(
            predicates
                .iter()
                .map(|pred| self.reduce_type_by_equality(pred.ty.clone())),
        );
        self.assumed_eqs = assumed_eqs;
        self.fixed_tyvars.truncate(fixed_count);
        let ty = reduced_ty?;
        // The constraints the reduction asks for on the arguments of an associated type are ones
        // the scheme already states.
        self.predicates.clear();
        let mut kept = vec![];
        for (mut pred, ty) in predicates.into_iter().zip(reduced?) {
            let changed = ty != pred.ty;
            pred.ty = ty;
            if changed {
                self.predicates.push(pred);
            } else {
                kept.push(pred);
            }
        }
        if let Err(e) = UnifOrOtherErr::extract_others(self.reduce_predicates())? {
            return Err(Errors::from_err(self.undeducible_error(e, src)));
        }
        // An equality that the context of an instance asks for is on a type variable the scheme
        // does not generalize, so the scheme cannot state it.
        if let Some(eq) = self.equalities.first() {
            let e = UnificationErr::Disjoint(eq.lhs(), eq.value.clone());
            return Err(Errors::from_err(self.undeducible_error(e, src)));
        }
        let mut predicates = kept;
        predicates.append(&mut self.predicates);
        for pred in &mut predicates {
            self.substitute_predicate(pred);
        }
        // A constraint left on an associated type of a type headed by a type constructor is decided
        // by neither an instance nor an equality.
        let stuck = predicates.iter().find(|pred| {
            matches!(&pred.ty.ty, Type::AssocTy(_, args) if args[0].toplevel_tycon().is_some())
        });
        if let Some(pred) = stuck {
            let e = UnificationErr::Unsatisfiable(pred.clone());
            return Err(Errors::from_err(self.undeducible_error(e, src)));
        }
        // The variables of the type stand for themselves in the subnodes, as those of a declared
        // scheme do in a body `check_type` checks.
        self.fixed_tyvars.extend(gen_vars.iter().cloned());
        self.check_types_are_fixed(&expr)?;
        Ok((
            expr,
            Scheme::generalize(QualType {
                preds: predicates,
                eqs: equalities,
                kind_signs: vec![],
                ty,
            }),
        ))
    }

    /// The error reported when a constraint the inference requires cannot be deduced from the
    /// assumptions, with a note on where each type variable it mentions arose. It points at the use
    /// of the value that required the constraint, or at `src` for a constraint no use required.
    fn undeducible_error(&self, unif_err: UnificationErr, src: &Option<Span>) -> Error {
        let src = &unif_err
            .required_by()
            .map_or(src.clone(), |site| Some(site.span.clone()));
        let unif_err = self.substitution.substitute_unification_error(&unif_err);
        let names = self.report_names(&unif_err.free_vars_vec());
        let printed_err = names.rename_unification_error(&unif_err);
        let mut error = Error::from_msg_srcs(
            printed_err.message_with_note(format!(
                "`{}` is required in the type inference of this expression but cannot be deduced from assumptions.",
                printed_err.to_constraint_string()
            )),
            &[src],
        );
        error.add_srcs(
            self.tyvar_sources
                .create_location_messages(names.vars(), &names, None),
        );
        error
    }

    /// Composes `subst` into the accumulated substitution, then re-examines the
    /// pending equalities, which the new bindings may let unify or reduce.
    fn add_substitution(&mut self, subst: &Substitution) -> Result<(), UnifOrOtherErr> {
        self.substitution.compose(subst);
        let eqs = mem::replace(&mut self.equalities, vec![]);
        for eq in eqs {
            self.add_equality(eq)?;
        }
        Ok(())
    }

    /// Records `eq` among the pending equalities, once neither of its sides can be simplified any
    /// further. Where the accumulated substitution or the known equalities do simplify a side, the
    /// two sides are unified instead, and an equality whose sides came out equal is dropped.
    fn add_equality(&mut self, mut eq: Equality) -> Result<(), UnifOrOtherErr> {
        // We add only equalities that are not trivial, and cannot be simplified further.
        // If the equation can be simplified in some way, then unify lhs and rhs of the equation, instead of adding it to `equalities`.
        // `unify` may be recursively call this function again.
        // To avoid infinite loop, we use `unify` only when the equality can be simplified.

        // Structural change-detection. `substitute_equality` and the
        // reductions below only ever touch `eq.args` / `eq.value`, so
        // a structural compare on those fields is sufficient and
        // avoids per-call type rendering.
        let args_before = eq.args.clone();
        let value_before = eq.value.clone();

        // If the equality can be simplified by substitution, call unify.
        self.substitute_equality(&mut eq);
        if eq.args != args_before || eq.value != value_before {
            return self.unify(&eq.lhs(), &eq.value);
        }

        // From here on `eq.args` is stable, so cache the lhs once.
        let lhs = eq.lhs();

        // If the lhs of the equality is reducible, call unify.
        let red_lhs = self.reduce_type_by_equality(lhs.clone())?;
        if red_lhs != lhs {
            return self.unify(&red_lhs, &eq.value);
        }

        // If the rhs of the equality is reducible, call unify.
        let rhs_before = eq.value.clone();
        eq.value = self.reduce_type_by_equality(eq.value.clone())?;
        if eq.value != rhs_before {
            return self.unify(&lhs, &eq.value);
        }

        // Avoid adding trivial equality.
        if lhs == eq.value {
            return Ok(());
        }

        self.equalities.push(eq);
        Ok(())
    }

    /// Replaces each use of an associated type in `ty` by the value an assumed equality gives it,
    /// as deep as the assumed equalities reach, and leaves the rest of the type as it stands.
    ///
    /// An associated type met on the way also requires the trait that declares it of its first
    /// argument, so that predicate joins the pending ones.
    fn reduce_type_by_equality(&mut self, ty: Arc<TypeNode>) -> Result<Arc<TypeNode>, Errors> {
        self.reduce_type_by_equality_inner(ty, &mut TypeReduction::default())
    }

    /// The body of `reduce_type_by_equality`.
    ///
    /// # Arguments
    /// * `reduction` — the associated types whose reduction this one is inside. Meeting one of
    ///   them again is meeting a type whose reduction needs itself.
    fn reduce_type_by_equality_inner(
        &mut self,
        ty: Arc<TypeNode>,
        reduction: &mut TypeReduction,
    ) -> Result<Arc<TypeNode>, Errors> {
        match &ty.ty {
            Type::TyVar(_) => Ok(ty),
            Type::TyCon(_) => Ok(ty),
            Type::TyApp(tyfun, tyarg) => {
                let tyfun = self.reduce_type_by_equality_inner(tyfun.clone(), reduction)?;
                let tyarg = self.reduce_type_by_equality_inner(tyarg.clone(), reduction)?;
                Ok(ty.set_tyapp_fun(tyfun).set_tyapp_arg(tyarg))
            }
            Type::AssocTy(assoc_ty, args) => {
                // Reduce each arguments.
                let args = collect_results(
                    args.iter()
                        .map(|arg| self.reduce_type_by_equality_inner(arg.clone(), reduction)),
                )?;

                // The first argument should implement the trait of the associated type.
                self.predicates
                    .push(Predicate::make(assoc_ty.trait_id(), args[0].clone()));

                let ty = ty.set_assocty_args(args);

                // An equality gives a value that this reduction takes in the type's place, and that
                // value can name the type again. Reducing the value then asks for a reduction
                // that has begun and has yet to end, and the report names the equalities that lead
                // from the type back to itself. A reduction that instead keeps finding types it
                // has not met yet ends at `MAX_TYPE_DEPTH`.
                if reduction.on_path.contains(&ty) {
                    return Err(reduction.circular_error(&ty, self));
                }
                if ty.depth() > MAX_TYPE_DEPTH {
                    return Err(reduction.endless_error(&ty, self));
                }

                // Try matching to assumed equality.
                let assumed_eqs = self.assumed_eqs.clone();
                for assumed_eq in assumed_eqs.get(assoc_ty).map_or(&[][..], Vec::as_slice) {
                    // Instantiate `assumed_eq`.
                    let inst_subst = self.instantiate_tyvars(&assumed_eq.gen_vars);
                    let mut equality = assumed_eq.equality.clone();
                    inst_subst.substitute_equality(&mut equality);

                    // Try to match lhs of `equality` to `ty`.
                    let match_subst: Option<Substitution> = Substitution::matching(
                        &equality.lhs(),
                        &ty,
                        &self.fixed_tyvars,
                        &self.kind_env,
                    )?;
                    if match_subst.is_none() {
                        continue;
                    }
                    let match_subst: Substitution = match_subst.unwrap();
                    let rhs = match_subst.substitute_type(&equality.value);
                    reduction.enter(&ty, &equality.src);
                    let reduced = self.reduce_type_by_equality_inner(rhs, reduction);
                    reduction.leave();
                    return reduced;
                }
                Ok(ty)
            }
        }
    }

    /// Makes `ty1` and `ty2` one type, extending the accumulated substitution with the bindings
    /// that takes.
    ///
    /// A type variable free to be bound takes the other type as its value. A type variable held
    /// fixed stands for a type the caller may not choose, so it agrees with itself alone. A use of
    /// an associated type on either side becomes a pending equality, to be settled once enough is
    /// known about its arguments. Two types no substitution can make equal give
    /// `UnificationErr::Disjoint`, and two that could be made equal only by reading an opaque type
    /// as a type constructor applied to an argument give `UnificationErr::IndivisibleOpaque`.
    pub fn unify(
        &mut self,
        ty1: &Arc<TypeNode>,
        ty2: &Arc<TypeNode>,
    ) -> Result<(), UnifOrOtherErr> {
        let mut ty1 = self.substitute_and_reduce_type(ty1)?;
        let mut ty2 = self.substitute_and_reduce_type(ty2)?;

        // `TypeNode::PartialEq` is structural and ignores source spans.
        // The `Arc::ptr_eq` fast path catches the common case where
        // `substitute_and_reduce_type` returned the same Arc unchanged.
        if Arc::ptr_eq(&ty1, &ty2) || ty1 == ty2 {
            return Ok(());
        }

        // Case: Either is a type variable.
        for _ in 0..2 {
            match &ty1.ty {
                Type::TyVar(var1) => {
                    if !self.fixed_tyvars.contains(var1) {
                        return self.unify_tyvar(var1.clone(), ty2.clone());
                    }
                }
                _ => {}
            }
            mem::swap(&mut ty1, &mut ty2);
        }

        // Case: Either is usage of associated type.
        for _ in 0..2 {
            if let Type::AssocTy(assoc_ty, args) = &ty1.ty {
                let eq = Equality {
                    assoc_type: assoc_ty.clone(),
                    args: args.clone(),
                    value: ty2.clone(),
                    src: None,
                };
                self.add_equality(eq)?;
                return Ok(());
            }
            mem::swap(&mut ty1, &mut ty2);
        }

        // Other case.
        match &ty1.ty {
            Type::TyVar(_) => {
                // If the code reaches here, `ty1` is a fixed type variable, and `ty1` is not equal to `ty2`.
                return Err(UnificationErr::Disjoint(ty1.clone(), ty2.clone()).into());
            }
            Type::AssocTy(_, _) => unreachable!(),
            Type::TyCon(tc1) => match &ty2.ty {
                Type::TyCon(tc2) => {
                    if tc1 == tc2 {
                        return Ok(());
                    } else {
                        return Err(UnificationErr::Disjoint(ty1.clone(), ty2.clone()).into());
                    }
                }
                _ => {
                    return Err(UnificationErr::Disjoint(ty1.clone(), ty2.clone()).into());
                }
            },
            Type::TyApp(fun1, arg1) => match &ty2.ty {
                Type::TyApp(fun2, arg2) => {
                    if let Some(err) = self.check_opaque_application_split(&ty1, &ty2) {
                        return Err(err.into());
                    }
                    self.unify(&fun1, &fun2)?;
                    let arg1 = self.substitute_type(arg1);
                    let arg2 = self.substitute_type(arg2);
                    self.unify(&arg1, &arg2)?;
                    return Ok(());
                }
                _ => {
                    return Err(UnificationErr::Disjoint(ty1.clone(), ty2.clone()).into());
                }
            },
        }
    }

    /// Whether unification of `ty1` and `ty2` succeeds under the current
    /// substitution, assumed equalities and fixed type variables.
    ///
    /// Both types are substituted here, and the unification then runs on an
    /// empty substitution of its own: a substitution maps each of its variables
    /// to a type free of them all, so it has nothing left to say about its own
    /// image. That keeps the query proportional to the two types while the
    /// inference state grows with the body being checked.
    pub fn are_unifiable(&self, ty1: &Arc<TypeNode>, ty2: &Arc<TypeNode>) -> Result<bool, Errors> {
        let ty1 = self.substitute_type(ty1);
        let ty2 = self.substitute_type(ty2);
        let mut tc = Self {
            // What unification reads.
            tyvar_id: self.tyvar_id,
            equalities: self.equalities.clone(),
            fixed_tyvars: self.fixed_tyvars.clone(),
            assumed_eqs: self.assumed_eqs.clone(),
            kind_env: self.kind_env.clone(),
            // What unification writes, and the answer discards.
            substitution: Substitution::default(),
            tyvar_sources: TyVarSources::default(),
            predicates: vec![],
            // What unification leaves alone: the large ones start empty, the
            // ones that cost a scalar or a reference count are carried.
            scope: Scope::default(),
            import_required: vec![],
            local_assumed_eqs: vec![],
            named_applications: Map::default(),
            opaque_instantiations: Map::default(),
            assumed_preds: self.assumed_preds.clone(),
            trait_env: self.trait_env.clone(),
            type_env: self.type_env.clone(),
            import_statements: self.import_statements.clone(),
            current_module: self.current_module.clone(),
            num_worker_threads: self.num_worker_threads,
            error_tolerant: self.error_tolerant,
        };
        Ok(UnifOrOtherErr::extract_others(tc.unify(&ty1, &ty2))?.is_ok())
    }

    /// Checks whether `unify` may split the type applications `ty1` and `ty2` each into a function
    /// and an argument. Where one of them is an opaque type, that is, an opaque TyCon applied to
    /// every argument it takes, the answer is the error the two types give as whole types.
    ///
    /// An opaque type is an atom of the kind it was declared with: a signature writing `?it`
    /// promises a type, and never a type constructor an argument can be split off from. The
    /// arguments its TyCon takes stand for the generic type variables of that signature, so the
    /// TyCon with fewer of them is no type, and `unify` keeps the application whole.
    ///
    /// `desugar_opaque::resolve_opaque_type_in_type` asserts that no opaque TyCon short of its
    /// arguments reaches it, so a path that bound a type variable to one would abort the compiler
    /// rather than report anything.
    ///
    /// # Returns
    /// * `None` where neither type is an opaque type, or where the other applies the same TyCon to
    ///   as many arguments; `unify` then splits the two and unifies their arguments.
    /// * `UnificationErr::IndivisibleOpaque` of both types where the other is headed by a type
    ///   variable or an associated type, which could match the opaque type only by taking it apart.
    /// * `UnificationErr::Disjoint` of both types where the other is headed by another TyCon.
    ///
    /// # Examples
    /// `Std::Array::to_iter::?it` takes one argument. Unifying `?it Std::I64` with `f Std::I64` for
    /// a type variable `f` gives `IndivisibleOpaque` of the two. Splitting them would bind `f` to
    /// the bare `?it`.
    fn check_opaque_application_split(
        &self,
        ty1: &Arc<TypeNode>,
        ty2: &Arc<TypeNode>,
    ) -> Option<UnificationErr> {
        for (opaque, other) in [(ty1, ty2), (ty2, ty1)] {
            let Some((tycon, info)) = self.type_env.opaque_tycon_heading(opaque) else {
                continue;
            };
            let arity = info.tyvars.len();
            // `unify` splits an application with another number of arguments as it splits any
            // application: one with fewer is the function half left after `unify` split two
            // applications of one opaque TyCon, and one with more splits down to the application
            // to `arity` arguments.
            if opaque.collect_type_arguments().len() != arity {
                continue;
            }
            let other_tycon = other.toplevel_tycon();
            if other_tycon.as_ref() == Some(&tycon) && other.collect_type_arguments().len() == arity
            {
                return None;
            }
            return Some(if other_tycon.is_some() {
                UnificationErr::Disjoint(ty1.clone(), ty2.clone())
            } else {
                UnificationErr::IndivisibleOpaque(ty1.clone(), ty2.clone())
            });
        }
        None
    }

    /// Binds the type variable `tyvar1` to `ty2` by extending the substitution,
    /// rejecting a binding that would be circular or kind-mismatched.
    fn unify_tyvar(
        &mut self,
        tyvar1: Arc<TyVar>,
        ty2: Arc<TypeNode>,
    ) -> Result<(), UnifOrOtherErr> {
        assert!(!self.fixed_tyvars.contains(&tyvar1));

        match &ty2.ty {
            Type::TyVar(tyvar2) => {
                if tyvar1 == *tyvar2 {
                    // Avoid adding circular subsitution.
                    return Ok(());
                }
            }
            _ => {}
        };
        if ty2.free_vars().contains_key(&tyvar1.name) {
            // For example, this error occurs when
            // the user is making `f c` in the implementation of
            // `map: [f: Functor] (a -> b) -> f a -> f b; map = |f, c| (...)`;
            return Err(UnificationErr::Disjoint(type_from_tyvar(tyvar1), ty2).into());
        }
        if tyvar1.kind != ty2.kind(&self.kind_env)? {
            return Err(UnificationErr::Disjoint(type_from_tyvar(tyvar1), ty2).into());
        }

        // If `ty2` is also a type variable, unify source locations of them.
        if let Type::TyVar(tv2) = &ty2.ty {
            self.tyvar_sources.unify(&tyvar1.name, &tv2.name);
        }

        self.add_substitution(&Substitution::single(&tyvar1.name, ty2.clone()))?;
        Ok(())
    }

    /// Reduces predicates stored in `self.predicates` as long as possible.
    /// If a predicate is unsatisfiable, returns `Err`.
    ///
    /// The predicates that the use of a value required are deduced first. Each predicate their
    /// deduction reaches carries that use, and keeps it when a predicate no use required reaches it
    /// again later. An error on such a predicate carries the use as well, so the report can point at
    /// that use. This matters for a predicate an associated type asks for: no use requires it, and it
    /// often fails on the same type as a predicate a use required. Reducing an associated type adds
    /// such predicates to `self.predicates` during the deduction, and they are deduced after the
    /// ones a use required.
    ///
    /// The predicates left to be deduced later keep this order: those a use required come first.
    pub(crate) fn reduce_predicates(&mut self) -> Result<(), UnifOrOtherErr> {
        let mut irreducible_preds = vec![];
        let mut deduction = PredicateDeduction::default();
        let (mut required_by_uses, required_by_none): (Vec<_>, Vec<_>) =
            mem::take(&mut self.predicates)
                .into_iter()
                .partition(|pred| pred.required_by.is_some());
        self.predicates = required_by_none;
        while let Some(pred) = required_by_uses.pop().or_else(|| self.predicates.pop()) {
            self.reduce_predicate(pred, &mut irreducible_preds, &mut deduction)?;
        }
        assert!(
            irreducible_preds
                .iter()
                .skip_while(|pred| pred.required_by.is_some())
                .all(|pred| pred.required_by.is_none()),
            "a predicate a use required is left after one no use required: {:?}",
            irreducible_preds
                .iter()
                .map(|pred| (pred.to_string(), pred.required_by.is_some()))
                .collect::<Vec<_>>()
        );
        self.predicates = irreducible_preds;
        Ok(())
    }

    /// Deduces `pred`, a constraint by a trait or by a trait alias, from the instances and the
    /// constraints assumed, collecting into `irreducible_preds` each constraint the deduction ends
    /// at: one on a type the inference has yet to settle, which no instance decides yet.
    ///
    /// # Arguments
    /// * `deduction` — the deductions this one is inside and the ones already ended, which tell a
    ///   deduction needing itself from one that holds, and keep a constraint several instances ask
    ///   for from being deduced once for each of them.
    fn reduce_predicate(
        &mut self,
        pred: Predicate,
        irreducible_preds: &mut Vec<Predicate>,
        deduction: &mut PredicateDeduction,
    ) -> Result<(), UnifOrOtherErr> {
        for pred in pred.resolve_trait_aliases(&self.trait_env.aliases)? {
            self.reduce_predicate_noalias(pred, irreducible_preds, deduction)?;
        }
        Ok(())
    }

    /// Deduces `pred`, whose trait has to be one the program declares, every alias having been
    /// resolved, from the instances and the constraints assumed. Collects into `irreducible_preds`
    /// each constraint the deduction ends at: one on a type the inference has yet to settle, which
    /// no instance decides yet.
    fn reduce_predicate_noalias(
        &mut self,
        mut pred: Predicate,
        irreducible_preds: &mut Vec<Predicate>,
        deduction: &mut PredicateDeduction,
    ) -> Result<(), UnifOrOtherErr> {
        self.substitute_predicate(&mut pred);
        // The constraint as it is asked for, before the associated types in it are reduced, is what
        // tells one deduction from another here. Two spellings of one constraint are then two
        // deductions, which costs a turn of the deduction before a circle through an associated
        // type closes on a spelling it has already met. The depth bound below is what ends a
        // deduction that keeps finding new spellings.
        let asked = pred.clone();
        if deduction.settled.contains(&asked) {
            return Ok(());
        }
        if deduction.on_path.contains(&asked) {
            return Err(UnificationErr::Circular(deduction.way_round(&asked)).into());
        }
        pred.ty = self.substitute_and_reduce_type(&pred.ty)?;
        // An instance whose context asks for what it gives, on a larger type, never asks twice for
        // the same predicate, so the check above never meets one of its deductions a second time.
        // What such a deduction does at every step is ask about a deeper type, and this is where
        // that ends.
        if pred.ty.depth() > MAX_TYPE_DEPTH {
            return Err(UnificationErr::Endless(deduction.way_down(&pred)).into());
        }
        let mut unifiable = false;
        let assumed_preds = self.assumed_preds.clone();
        for qual_pred_scm in assumed_preds
            .get(&pred.trait_id)
            .map_or(&[][..], Vec::as_slice)
        {
            // Instantiate qualified predicate.
            let inst_subst = self.instantiate_tyvars(&qual_pred_scm.gen_vars);
            let mut qual_pred = qual_pred_scm.qual_pred.clone();
            inst_subst.substitute_qualpred(&mut qual_pred);

            // Try to match head of `qual_pred` to `pred`.
            if let Some(match_subst) = Substitution::matching(
                &qual_pred.predicate.ty,
                &pred.ty,
                &self.fixed_tyvars,
                &self.kind_env,
            )? {
                for mut eq in qual_pred.eq_constraints {
                    match_subst.substitute_equality(&mut eq);
                    self.add_equality(eq)?;
                }
                let context = qual_pred
                    .pred_constraints
                    .into_iter()
                    .map(|mut ctx_pred| {
                        match_subst.substitute_predicate(&mut ctx_pred);
                        ctx_pred.required_by = pred.required_by.clone();
                        ctx_pred
                    })
                    .collect();
                self.reduce_instance_context(&pred, &asked, context, irreducible_preds, deduction)?;
                deduction.settled.insert(asked);
                return Ok(());
            } else if !unifiable {
                // If match fails, then we cannot reduce the predicate at now.
                // But we may be able to reduce it after the predicate is substituted further.
                // To see if there is possibility for further reduction, we check here the unifiability.
                // One instance head it unifies with settles the question, so the rest go unasked.
                unifiable = self.are_unifiable(&qual_pred.predicate.ty, &pred.ty)?;
            }
        }
        if !unifiable {
            return Err(UnificationErr::Unsatisfiable(pred).into());
        }
        irreducible_preds.push(pred);
        deduction.settled.insert(asked);
        return Ok(());
    }

    /// Deduce the constraints the instance that gives `pred` asks for, with `pred` on the deduction
    /// while they are deduced, so that a deduction coming back to `pred` is seen for what it is.
    ///
    /// # Arguments
    /// * `asked` — `pred` as it was asked for, before the associated types in it were reduced.
    fn reduce_instance_context(
        &mut self,
        pred: &Predicate,
        asked: &Predicate,
        context: Vec<Predicate>,
        irreducible_preds: &mut Vec<Predicate>,
        deduction: &mut PredicateDeduction,
    ) -> Result<(), UnifOrOtherErr> {
        deduction.enter(pred, asked);
        let deduced = context
            .into_iter()
            .try_for_each(|ctx_pred| self.reduce_predicate(ctx_pred, irreducible_preds, deduction));
        deduction.leave();
        deduced
    }

    /// Pattern half of `map_types`: rebuild `pat` with the type of the
    /// pattern and of each sub-pattern recomputed by `pat_ty`.
    fn map_types_for_pattern<G>(
        &mut self,
        pat: &Arc<PatternNode>,
        pat_ty: &mut G,
    ) -> Result<Arc<PatternNode>, Errors>
    where
        G: FnMut(&mut Self, &Arc<PatternNode>) -> Result<Arc<TypeNode>, Errors>,
    {
        let ty = pat_ty(self, pat)?;
        let pat = pat.set_type(ty);
        Ok(match &pat.pattern {
            Pattern::Var(_var, _anno_ty) => {
                // The annotation type inside the pattern is left as parsed;
                // nothing downstream reads it.
                pat
            }
            Pattern::Union(_, _, subpat) => {
                let subpat = self.map_types_for_pattern(subpat, pat_ty)?;
                pat.set_union_pat(subpat)
            }
            Pattern::Struct(_, field_to_pat, _) => {
                let mut field_to_pat = field_to_pat.clone();
                for (_field_name, _, subpat) in field_to_pat.iter_mut() {
                    *subpat = self.map_types_for_pattern(subpat, pat_ty)?;
                }
                pat.set_struct_field_to_pat(field_to_pat)
            }
        })
    }

    /// The error reported where `ty` still names a type variable that neither the inference has
    /// settled nor the checked value generalizes, so that the source at `src` has no one type.
    ///
    /// # Arguments
    /// * `src_type` — what the source at `src` is, as the message names it: "expression",
    ///   "pattern", and so on. The message asks for a type annotation on it.
    fn check_is_type_fixed(
        &self,
        src_type: &str,
        src: &Option<Span>,
        ty: &Arc<TypeNode>,
    ) -> Option<Errors> {
        let tvs = ty.free_vars_vec();
        let fv = tvs.iter().find(|fv| !self.fixed_tyvars.contains(fv))?;
        let names = self.report_names(&tvs);
        let mut err = cannot_infer_type_error(src_type, src, ty, &fv.name, &names);
        err.add_srcs(
            self.tyvar_sources
                .create_location_messages(&[fv.clone()], &names, None),
        );
        Some(Errors::from_err(err))
    }

    /// Substitute the accumulated type substitution into `ty` and reduce
    /// associated types. Associated-type reduction can fail when the
    /// substitution / equality state is inconsistent — a normal consequence
    /// of the tolerant elaborator stitching together partially failed
    /// sub-expressions. On a tolerated failure the un-reduced type is kept,
    /// so that whatever the inference did settle stays readable.
    fn substitute_and_reduce_type_or_keep(
        &mut self,
        ty: &Arc<TypeNode>,
    ) -> Result<Arc<TypeNode>, Errors> {
        let reduced = self.substitute_and_reduce_type(ty);
        Ok(self.tolerate(reduced)?.unwrap_or_else(|| ty.clone()))
    }

    /// Apply the type substitution to every node's `type_` field and to
    /// every pattern type. Does not check whether the resulting types
    /// are fixed (free of unsolved type variables); see
    /// `check_types_are_fixed` for that. Substitution and the
    /// fixed-type check are kept separate so other passes (e.g. hole
    /// detection) can run on the substituted AST in between.
    pub fn fix_types(&mut self, expr: Arc<ExprNode>) -> Result<Arc<ExprNode>, Errors> {
        self.map_types(
            &expr,
            &mut |tc, e| {
                let raw_ty = e
                    .type_
                    .as_ref()
                    .expect("fix_types: every node should be typed by unify_type_of_expr");
                tc.substitute_and_reduce_type_or_keep(raw_ty)
            },
            &mut |tc, p| {
                let raw_ty = p
                    .info
                    .type_
                    .as_ref()
                    .expect("fix_types: every pattern should be typed");
                tc.substitute_and_reduce_type_or_keep(raw_ty)
            },
        )
    }

    /// Rebuild `expr` with the type of every expression node recomputed by
    /// `expr_ty` and the type of every pattern node by `pat_ty`, recursing
    /// through all children. The walk is top-down: a node's type is computed
    /// before its children are rebuilt.
    fn map_types<F, G>(
        &mut self,
        expr: &Arc<ExprNode>,
        expr_ty: &mut F,
        pat_ty: &mut G,
    ) -> Result<Arc<ExprNode>, Errors>
    where
        F: FnMut(&mut Self, &Arc<ExprNode>) -> Result<Arc<TypeNode>, Errors>,
        G: FnMut(&mut Self, &Arc<PatternNode>) -> Result<Arc<TypeNode>, Errors>,
    {
        let ty = expr_ty(self, expr)?;
        let expr = expr.set_type(ty);
        Ok(match &*expr.expr {
            Expr::Var(_) => expr,
            Expr::Builtin(_) => expr,
            Expr::App(fun, args) => {
                let args =
                    collect_results(args.iter().map(|arg| self.map_types(arg, expr_ty, pat_ty)))?;
                let fun = self.map_types(fun, expr_ty, pat_ty)?;
                expr.set_app_func(fun).set_app_args(args)
            }
            Expr::Lam(_args, body) => {
                let body = self.map_types(body, expr_ty, pat_ty)?;
                expr.set_lam_body(body)
            }
            Expr::Let(pat, bound, val) => {
                let pat = self.map_types_for_pattern(pat, pat_ty)?;
                let bound = self.map_types(bound, expr_ty, pat_ty)?;
                let val = self.map_types(val, expr_ty, pat_ty)?;
                expr.set_let_pat(pat)
                    .set_let_bound(bound)
                    .set_let_value(val)
            }
            Expr::If(cond, then_expr, else_expr) => {
                let cond = self.map_types(cond, expr_ty, pat_ty)?;
                let then_expr = self.map_types(then_expr, expr_ty, pat_ty)?;
                let else_expr = self.map_types(else_expr, expr_ty, pat_ty)?;
                expr.set_if_cond(cond)
                    .set_if_then(then_expr)
                    .set_if_else(else_expr)
            }
            Expr::Match(cond, pat_vals) => {
                let cond = self.map_types(cond, expr_ty, pat_ty)?;
                let mut new_pat_vals = vec![];
                for (pat, val) in pat_vals {
                    let pat = self.map_types_for_pattern(pat, pat_ty)?;
                    let val = self.map_types(val, expr_ty, pat_ty)?;
                    new_pat_vals.push((pat, val));
                }
                expr.set_match_cond(cond).set_match_pat_vals(new_pat_vals)
            }
            Expr::TyAnno(e, _) => {
                let e = self.map_types(e, expr_ty, pat_ty)?;
                expr.set_tyanno_expr(e)
            }
            Expr::MakeStruct(_tc, fields) => {
                let mut fields = fields.clone();
                for (_, _, field_expr) in fields.iter_mut() {
                    *field_expr = self.map_types(field_expr, expr_ty, pat_ty)?;
                }
                expr.set_make_struct_fields(fields)
            }
            Expr::ArrayLit(elems) => {
                let elems =
                    collect_results(elems.iter().map(|e| self.map_types(e, expr_ty, pat_ty)))?;
                expr.set_array_lit_elems(elems)
            }
            Expr::FFICall(_, _, _, _, args, _) => {
                let args =
                    collect_results(args.iter().map(|arg| self.map_types(arg, expr_ty, pat_ty)))?;
                expr.set_ffi_call_args(args)
            }
            Expr::Eval(side, main) => {
                let side = self.map_types(side, expr_ty, pat_ty)?;
                let main = self.map_types(main, expr_ty, pat_ty)?;
                expr.set_eval_side(side).set_eval_main(main)
            }
        })
    }

    /// Verify that every node and pattern in `expr` has a type with no
    /// unsolved free type variables. Walks depth-first and surfaces
    /// the innermost failure (errors from inner subtrees take
    /// precedence over the failure at the root).
    pub fn check_types_are_fixed(&self, expr: &Arc<ExprNode>) -> Result<(), Errors> {
        match &*expr.expr {
            Expr::Var(_) | Expr::Builtin(_) => {}
            Expr::App(fun, args) => {
                for arg in args {
                    self.check_types_are_fixed(arg)?;
                }
                self.check_types_are_fixed(fun)?;
            }
            Expr::Lam(_, body) => self.check_types_are_fixed(body)?,
            Expr::Let(pat, bound, val) => {
                self.check_pattern_types_are_fixed(pat)?;
                self.check_types_are_fixed(bound)?;
                self.check_types_are_fixed(val)?;
            }
            Expr::If(cond, then_e, else_e) => {
                self.check_types_are_fixed(cond)?;
                self.check_types_are_fixed(then_e)?;
                self.check_types_are_fixed(else_e)?;
            }
            Expr::Match(cond, arms) => {
                self.check_types_are_fixed(cond)?;
                for (pat, val) in arms {
                    self.check_pattern_types_are_fixed(pat)?;
                    self.check_types_are_fixed(val)?;
                }
            }
            Expr::TyAnno(e, _) => self.check_types_are_fixed(e)?,
            Expr::MakeStruct(_, fields) => {
                for (_, _, fe) in fields {
                    self.check_types_are_fixed(fe)?;
                }
            }
            Expr::ArrayLit(elems) => {
                for e in elems {
                    self.check_types_are_fixed(e)?;
                }
            }
            Expr::FFICall(_, _, _, _, args, _) => {
                for a in args {
                    self.check_types_are_fixed(a)?;
                }
            }
            Expr::Eval(side, main) => {
                self.check_types_are_fixed(side)?;
                self.check_types_are_fixed(main)?;
            }
        }
        if let Some(errs) =
            self.check_is_type_fixed("expression", &expr.source, expr.type_.as_ref().unwrap())
        {
            return Err(errs);
        }
        Ok(())
    }

    /// Pattern-tree counterpart of `check_types_are_fixed`. Recurses
    /// into sub-patterns, then validates the type of `pat` itself.
    fn check_pattern_types_are_fixed(&self, pat: &Arc<PatternNode>) -> Result<(), Errors> {
        match &pat.pattern {
            Pattern::Var(_, _) => {}
            Pattern::Union(_, _, subpat) => self.check_pattern_types_are_fixed(subpat)?,
            Pattern::Struct(_, fields, _) => {
                for (_, _, subpat) in fields {
                    self.check_pattern_types_are_fixed(subpat)?;
                }
            }
        }
        if let Some(errs) = self.check_is_type_fixed(
            "pattern",
            &pat.info.source,
            pat.info.type_.as_ref().unwrap(),
        ) {
            return Err(errs);
        }
        Ok(())
    }

    /// `error_tolerant`-mode counterpart of `check_types_are_fixed`:
    /// verify the weaker invariant that every node and pattern in
    /// `expr` carries an inferred `type_` (it may still contain
    /// unresolved tyvars). Surfaces elaborator bugs that would
    /// otherwise crash downstream consumers expecting every node to
    /// be typed.
    fn check_all_typed(&self, expr: &Arc<ExprNode>) -> Result<(), Errors> {
        if expr.type_.is_none() {
            return Err(Errors::from_msg_srcs(
                "Internal error: error_tolerant elaborate left an expression node without an inferred type."
                    .to_string(),
                &[&expr.source],
            ));
        }
        match &*expr.expr {
            Expr::Var(_) | Expr::Builtin(_) => {}
            Expr::App(fun, args) => {
                for arg in args {
                    self.check_all_typed(arg)?;
                }
                self.check_all_typed(fun)?;
            }
            Expr::Lam(_, body) => self.check_all_typed(body)?,
            Expr::Let(pat, bound, val) => {
                self.check_all_pattern_typed(pat)?;
                self.check_all_typed(bound)?;
                self.check_all_typed(val)?;
            }
            Expr::If(cond, then_e, else_e) => {
                self.check_all_typed(cond)?;
                self.check_all_typed(then_e)?;
                self.check_all_typed(else_e)?;
            }
            Expr::Match(cond, arms) => {
                self.check_all_typed(cond)?;
                for (pat, val) in arms {
                    self.check_all_pattern_typed(pat)?;
                    self.check_all_typed(val)?;
                }
            }
            Expr::TyAnno(e, _) => self.check_all_typed(e)?,
            Expr::MakeStruct(_, fields) => {
                for (_, _, fe) in fields {
                    self.check_all_typed(fe)?;
                }
            }
            Expr::ArrayLit(elems) => {
                for e in elems {
                    self.check_all_typed(e)?;
                }
            }
            Expr::FFICall(_, _, _, _, args, _) => {
                for a in args {
                    self.check_all_typed(a)?;
                }
            }
            Expr::Eval(side, main) => {
                self.check_all_typed(side)?;
                self.check_all_typed(main)?;
            }
        }
        Ok(())
    }

    /// Verifies that `pat` and each of its sub-patterns carries an inferred type, reporting the
    /// innermost one that carries none.
    fn check_all_pattern_typed(&self, pat: &Arc<PatternNode>) -> Result<(), Errors> {
        if pat.info.type_.is_none() {
            return Err(Errors::from_msg_srcs(
                "Internal error: error_tolerant elaborate left a pattern node without an inferred type."
                    .to_string(),
                &[&pat.info.source],
            ));
        }
        match &pat.pattern {
            Pattern::Var(_, _) => {}
            Pattern::Union(_, _, subpat) => self.check_all_pattern_typed(subpat)?,
            Pattern::Struct(_, fields, _) => {
                for (_, _, subpat) in fields {
                    self.check_all_pattern_typed(subpat)?;
                }
            }
        }
        Ok(())
    }
}

/// The report for a field name a struct literal or a struct pattern for the
/// struct `tc` gives twice, located at the repeat and carrying the first
/// occurrence of that name as a related location.
fn duplicate_field_error(
    tc: &Arc<TyCon>,
    name: &Name,
    field_src: &Option<FieldSrc>,
    first_src: &Option<FieldSrc>,
) -> Error {
    let mut err = Error::from_msg_srcs(
        format!("Duplicate field `{}` of struct `{}`.", name, tc.to_string()),
        &[&field_name_span(field_src)],
    );
    if let Some(first_src) = first_src {
        err.add_src(
            "The field is given here first.".to_string(),
            first_src.name_src.clone(),
        );
    }
    err
}

/// The report for a name the struct `tc` does not declare, located at the name.
fn unknown_field_error(tc: &Arc<TyCon>, name: &Name, field_src: &Option<FieldSrc>) -> Errors {
    Errors::from_msg_srcs(
        format!("Unknown field `{}` for struct `{}`.", name, tc.to_string()),
        &[&field_name_span(field_src)],
    )
}

/// The span of the field name a struct literal or a struct pattern writes, which is where a report
/// about that field is located.
fn field_name_span(field_src: &Option<FieldSrc>) -> Option<Span> {
    field_src.as_ref().map(|src| src.name_src.clone())
}

/// The report for declared fields a struct literal leaves out, located at the
/// whole literal, which is where the editor's quick fix inserts them.
fn missing_fields_error(tc: &Arc<TyCon>, missing: &[Name], source: &Option<Span>) -> Error {
    let msg = format!(
        "Missing {} of struct `{}`.",
        describe_field_names(missing),
        tc.to_string()
    );
    let mut err = Error::from_msg_srcs(msg, &[source]);
    err.code = Some(ERR_MISSING_STRUCT_FIELD);
    err.data = Some(json!(missing));
    err
}

/// Report each field name that a struct pattern for the struct `tc` matches
/// more than once: a field list names each field of the struct exactly once.
///
/// # Examples
/// For the sub-patterns of `S { a : x, b : y, a : z }` this returns one error,
/// at the second `a`; for `S { a : x, b : y }` it returns none.
fn duplicate_field_errors(
    tc: &Arc<TyCon>,
    fields: &[(Name, Option<FieldSrc>, Arc<PatternNode>)],
) -> Errors {
    let mut errors = Errors::empty();
    let mut first_srcs: Map<Name, Option<FieldSrc>> = Map::default();
    for (name, field_src, _) in fields {
        let Some(first_src) = first_srcs.get(name).cloned() else {
            first_srcs.insert(name.clone(), field_src.clone());
            continue;
        };
        errors.append(Errors::from_err(duplicate_field_error(
            tc, name, field_src, &first_src,
        )));
    }
    errors
}

/// Pair each field of an `Expr::MakeStruct` literal with the declared field of
/// `ti` it names, and answer with the list in declaration order.
///
/// Code generation reads a struct's field values by position
/// (`rc_ir/lower.rs::lower_make_struct` lowers the values in list order), so
/// the literal reaches it in the order the struct declares its fields even
/// where the user wrote them in another order.
///
/// A field list names each declared field exactly once, and every way it fails
/// to is reported: a name the struct doesn't declare, a name given twice, and a
/// declared field left out. All of them come back together, so one compilation
/// shows every way the list is wrong.
///
/// # Examples
/// For `S { b : 2, a : 1 }` on `type S = struct { a : I64, b : I64 };` this
/// answers with `a` before `b`; for `S { a : 1, a : 2 }` it reports the repeat
/// and the missing `b`.
fn make_struct_fields_in_declaration_order(
    ti: &TyConInfo,
    tc: &Arc<TyCon>,
    fields: &[(Name, Option<FieldSrc>, Arc<ExprNode>)],
    source: &Option<Span>,
) -> Result<Vec<(Name, Option<FieldSrc>, Arc<ExprNode>)>, Errors> {
    let mut errors = Errors::empty();
    let name_to_idx: Map<&Name, usize> = ti
        .fields
        .iter()
        .enumerate()
        .map(|(idx, f)| (&f.name, idx))
        .collect();
    let mut slots: Vec<Option<(Name, Option<FieldSrc>, Arc<ExprNode>)>> =
        (0..ti.fields.len()).map(|_| None).collect();
    for field in fields {
        let (name, field_src, _) = field;
        let Some(&idx) = name_to_idx.get(name) else {
            errors.append(unknown_field_error(tc, name, field_src));
            continue;
        };
        match &slots[idx] {
            Some((_, first_src, _)) => errors.append(Errors::from_err(duplicate_field_error(
                tc, name, field_src, first_src,
            ))),
            None => slots[idx] = Some(field.clone()),
        }
    }

    // Draining the slots yields the fields in declaration order and the names of
    // the declared fields no field claimed, so the answer is as long as the
    // declaration whenever nothing is missing.
    let mut ordered = Vec::with_capacity(ti.fields.len());
    let mut missing = Vec::new();
    for (declared, slot) in ti.fields.iter().zip(slots) {
        match slot {
            Some(field) => ordered.push(field),
            None => missing.push(declared.name.clone()),
        }
    }
    if !missing.is_empty() {
        errors.append(Errors::from_err(missing_fields_error(tc, &missing, source)));
    }

    errors.to_result()?;
    Ok(ordered)
}

/// The expression or pattern a type variable the inference created arose at, and how the variable
/// relates to it.
#[derive(Clone)]
struct TyVarSource {
    /// Where the expression or pattern stands in the source; a diagnostic naming the variable
    /// points here.
    span: Span,
    /// How the variable relates to the expression or pattern.
    role: TyVarRole,
}

/// How a type variable relates to the expression or pattern it arose at.
#[derive(Clone)]
enum TyVarRole {
    /// The variable is the type expected for the expression or pattern: the type it is checked
    /// against, or, for a variable pattern with no annotation, the type the variable takes. The
    /// check unifies the variable with the type the expression or pattern has, so an error raised
    /// before the check may show that type differing from the variable.
    ExpectedTypeOf,
    /// The variable is the element type of the expression, an array literal with no element.
    ElementTypeOf,
    /// The variable replaces the type variable `tyvar` of the type of the global value `value`,
    /// where the expression uses that value. Both are shared, since a context is copied for each
    /// candidate of every name a body uses, and every record is copied with it.
    InstantiatedVarOf {
        tyvar: Arc<TyVar>,
        value: Arc<FullName>,
    },
}

/// For each type variable the inference created, by its number (`inference_tyvar_id`), the
/// expression or pattern it arose at, so that a diagnostic naming the variable can point at it. A
/// type variable of a signature has no entry: a diagnostic shows it under the name the signature
/// gives it, with no location.
///
/// The key is a number, and the record of an instantiated variable shares its parts, so that
/// copying a context, which the check of a name does for each of its candidates, copies no name.
#[derive(Clone, Default)]
pub struct TyVarSources(Map<u32, TyVarSource>);

impl TyVarSources {
    /// Records `source` as the expression or pattern the type variable named `tyvar_name` arose at.
    /// `tyvar_name` must name a type variable the inference created.
    fn insert(&mut self, tyvar_name: &str, source: TyVarSource) {
        let id = inference_tyvar_id(tyvar_name).unwrap_or_else(|| {
            panic!(
                "source recorded for `{}`, a type variable the inference did not create",
                tyvar_name
            )
        });
        self.0.insert(id, source);
    }

    /// The expression or pattern the type variable named `tyvar_name` arose at.
    fn get(&self, tyvar_name: &str) -> Option<&TyVarSource> {
        self.0.get(&inference_tyvar_id(tyvar_name)?)
    }

    /// Gives `tv1` and `tv2` one source: the expression or pattern a diagnostic naming either of
    /// them points at, and how the variable relates to it. Where both already carry one, `tv2`'s is
    /// kept. Only a type variable the inference created takes the source.
    fn unify(&mut self, tv1: &str, tv2: &str) {
        let Some(source) = self.get(tv2).or_else(|| self.get(tv1)).cloned() else {
            return;
        };
        for tv in [tv1, tv2] {
            if let Some(id) = inference_tyvar_id(tv) {
                self.0.insert(id, source.clone());
            }
        }
    }

    /// These sources, with the source `later` records for each type variable numbered
    /// `first_new_id` or above.
    fn with_those_created_in(&self, later: &TyVarSources, first_new_id: u32) -> TyVarSources {
        let mut sources = self.clone();
        for (id, source) in &later.0 {
            if *id >= first_new_id {
                sources.0.insert(*id, source.clone());
            }
        }
        sources
    }

    /// Say where each of `tvs` came from: for every type variable whose source
    /// expression is known, a sentence naming it paired with that expression's
    /// span, to hang off an error as extra source pointers. The sentences follow
    /// the order of `tvs`, at most one for each variable.
    ///
    /// # Arguments
    /// * `names` — the names the error prints for the type variables.
    /// * `ref_no` — when the error text refers to several types by number, the
    ///   number of the one these variables belong to; it is printed alongside
    ///   each variable's name.
    pub fn create_location_messages(
        &self,
        tvs: &[Arc<TyVar>],
        names: &ReportTyVarNames,
        ref_no: Option<usize>,
    ) -> Vec<(String, Span)> {
        let mut seen = Set::default();
        let mut msg_srcs = vec![];
        for tv in tvs {
            if !seen.insert(tv.name.clone()) {
                continue;
            }
            if let Some(src) = self.get(&tv.name) {
                let name = names.printed(&tv.name);
                let prefix = if let Some(ref_no) = ref_no {
                    format!("`{}` in ({})", name, ref_no)
                } else {
                    format!("`{}`", name)
                };
                // Where the span is multi-line, too long or empty, the sentence names the
                // expression without quoting it. It is complete on its own, since the source
                // pointer attached separately may not read as a continuation of the message text.
                let snippet = short_span_snippet(&src.span);
                let msg = match (&src.role, snippet) {
                    (TyVarRole::ExpectedTypeOf, Some(snippet)) => {
                        format!("{} is the type expected for `{}`.", prefix, snippet)
                    }
                    (TyVarRole::ExpectedTypeOf, None) => {
                        format!("{} is the type expected for this expression.", prefix)
                    }
                    (TyVarRole::ElementTypeOf, Some(snippet)) => {
                        format!("{} is the element type of `{}`.", prefix, snippet)
                    }
                    (TyVarRole::ElementTypeOf, None) => {
                        format!("{} is the element type of this array.", prefix)
                    }
                    (TyVarRole::InstantiatedVarOf { tyvar, value }, _) => {
                        format!(
                            "{} is `{}` in the type of `{}`.",
                            prefix,
                            tyvar.name,
                            value.to_string()
                        )
                    }
                };
                msg_srcs.push((msg, src.span.clone()));
            }
        }
        msg_srcs
    }
}

/// The trimmed source text `span` covers, where that text stands on one line and stays inside a
/// small budget of characters, so that a diagnostic can quote it inline.
fn short_span_snippet(span: &Span) -> Option<String> {
    /// The longest snippet a message quotes. Long enough for a field name or a small expression,
    /// short enough to leave the message readable.
    const MAX_CHARS: usize = 30;
    let source = span.input.string().ok()?;
    let snippet = source.get(span.start..span.end)?;
    let trimmed = snippet.trim();
    if trimmed.is_empty() || trimmed.contains('\n') {
        return None;
    }
    if trimmed.chars().count() > MAX_CHARS {
        return None;
    }
    Some(trimmed.to_string())
}

/// What the deduction of a predicate carries as it descends into the constraints that the instances
/// it uses ask for.
///
/// A predicate is deduced by finding the instance whose head it matches and deducing what that
/// instance's context asks for. Which of the two sets a predicate is in is what separates one that
/// holds from one whose deduction needs itself: `on_path` holds the predicates whose deduction has
/// begun and has yet to end, and `settled` the ones whose deduction ended.
#[derive(Default)]
struct PredicateDeduction {
    /// The predicates whose deduction the current one is inside, outermost first. Each entry holds
    /// the predicate with its associated types reduced, and the predicate as it was asked for,
    /// before that reduction. The asked form is what tells one deduction from another here.
    path: Vec<(Predicate, Predicate)>,
    /// The asked form of each predicate on `path`. Meeting one of these again is meeting a
    /// predicate whose deduction needs itself.
    on_path: Set<Predicate>,
    /// The asked form of each predicate whose deduction ended. Recorded on the way out, so that a
    /// predicate the deduction is still inside is not taken for one already deduced. It keeps a
    /// predicate that several instance contexts ask for from being deduced once for each of them.
    settled: Set<Predicate>,
}

impl PredicateDeduction {
    /// Record that the deduction of `pred`, asked for as `asked`, has begun.
    fn enter(&mut self, pred: &Predicate, asked: &Predicate) {
        self.on_path.insert(asked.clone());
        self.path.push((pred.clone(), asked.clone()));
    }

    /// Record that the deduction entered last has ended.
    fn leave(&mut self) {
        let (_pred, asked) = self
            .path
            .pop()
            .expect("a deduction ends only after it has begun");
        self.on_path.remove(&asked);
    }

    /// The way from the predicate asked for as `asked` round to it again, that predicate at both
    /// ends.
    fn way_round(&self, asked: &Predicate) -> Vec<Predicate> {
        let start = self
            .path
            .iter()
            .position(|(_ancestor, ancestor_asked)| ancestor_asked == asked)
            .expect("the caller found the predicate among the deductions it is inside");
        let (repeated, _repeated_asked) = &self.path[start];
        self.way_from(start, repeated)
    }

    /// The way from the predicate the deduction started at down to `pred`, `pred` last.
    fn way_down(&self, pred: &Predicate) -> Vec<Predicate> {
        self.way_from(0, pred)
    }

    /// The way from the predicate at `start` of the path down to `last`, `last` last.
    fn way_from(&self, start: usize, last: &Predicate) -> Vec<Predicate> {
        self.path[start..]
            .iter()
            .map(|(ancestor, _ancestor_asked)| ancestor.clone())
            .chain([last.clone()])
            .collect()
    }
}

/// The steps of a search that does not end, as a report shows them: each step quoted, the way
/// shortened in the middle where it is long, and the step the search comes back to last.
///
/// # Arguments
/// * `way` — the steps as they are printed, the one the search fails on last.
///
/// # Examples
/// A way of three steps reads ``` `A` -> `B` -> `A` ```.
fn way_string(way: &[String]) -> String {
    /// How many steps to show. Enough for one turn of a search that asks about ever larger types to
    /// be visible, and short enough that the reader can read what is printed.
    const SHOWN_STEPS: usize = 3;

    // The last step is where the search shows what is wrong with it: the step it came back to, or
    // the one on a type too deep to be one the program wrote.
    let (last, rest) = way
        .split_last()
        .expect("a search carries the step it started from");
    let step_string = |step: &String| format!("`{}`", shorten_for_report(step.clone()));
    let mut steps = rest
        .iter()
        .take(SHOWN_STEPS)
        .map(step_string)
        .collect::<Vec<_>>();
    if rest.len() > SHOWN_STEPS {
        steps.push("...".to_string());
    }
    steps.push(step_string(last));
    steps.join(" -> ")
}

/// What the reduction of a type carries as it descends into the values that the equalities it
/// applies give.
///
/// An associated type is reduced by applying the equality whose left side it matches and reducing
/// the value that equality gives in its place. `on_path` holds the associated types whose reduction
/// has begun and has yet to end, so that a value naming one of them is seen for what it is.
#[derive(Default)]
struct TypeReduction {
    /// The associated types whose reduction the current one is inside, outermost first, each with
    /// the source of the equality applied to it, which is a step of the way round.
    path: Vec<(Arc<TypeNode>, Option<Span>)>,
    /// Each associated type on `path`. A type carries the hash it answers with, so asking whether
    /// one is here costs no walk of the type after the first.
    on_path: Set<Arc<TypeNode>>,
}

impl TypeReduction {
    /// Record that the reduction of the associated type `ty` has begun by applying the equality
    /// written at `src`.
    fn enter(&mut self, ty: &Arc<TypeNode>, src: &Option<Span>) {
        let newly_begun = self.on_path.insert(ty.clone());
        assert!(
            newly_begun,
            "the reduction of `{}` begins a second time while the first has yet to end",
            ty.to_string()
        );
        self.path.push((ty.clone(), src.clone()));
    }

    /// Record that the reduction entered last has ended.
    fn leave(&mut self) {
        let (ty, _src) = self
            .path
            .pop()
            .expect("a reduction ends only after it has begun");
        self.on_path.remove(&ty);
    }

    /// The report that the associated type `ty` is circular, drawn at every equality constraint on
    /// the way round.
    ///
    /// # Arguments
    /// * `tc` — the context the reduction runs in, which decides how the report prints the type
    ///   variables.
    fn circular_error(&self, ty: &Arc<TypeNode>, tc: &TypeCheckContext) -> Errors {
        let start = self
            .path
            .iter()
            .position(|(ancestor, _src)| ancestor == ty)
            .expect("the caller found the type among the reductions it is inside");
        let round = &self.path[start..];
        let mut tvs = ty.free_vars_vec();
        for (ancestor, _src) in round {
            ancestor.free_vars_to_vec(&mut tvs);
        }
        let names = tc.report_names(&tvs);
        let way: Vec<String> = round
            .iter()
            .map(|(ancestor, _src)| names.ty(ancestor))
            .chain([names.ty(ty)])
            .collect();
        let srcs: Vec<&Option<Span>> = round.iter().map(|(_ancestor, src)| src).collect();
        let sentence = if way.len() <= 2 {
            format!(
                "The type `{}` is circular.",
                shorten_for_report(names.ty(ty)),
            )
        } else {
            format!(
                "The type `{}` is circular: {}.",
                shorten_for_report(names.ty(ty)),
                way_string(&way),
            )
        };
        Errors::from_msg_srcs(sentence, &srcs)
    }

    /// The report that the reduction reached a type deeper than the compiler reduces, drawn at the
    /// equality constraint that grew it.
    ///
    /// # Arguments
    /// * `tc` — the context the reduction runs in, which decides how the report prints the type
    ///   variables.
    fn endless_error(&self, ty: &Arc<TypeNode>, tc: &TypeCheckContext) -> Errors {
        // A reduction that has yet to apply an equality reached the bound on the type it was asked
        // about, which says nothing about any equality, so the report is drawn where that type is
        // written; one that has applied equalities reached it by applying them, and the last is the
        // one to draw the report at.
        let printed_ty = tc.report_names(&ty.free_vars_vec()).ty(ty);
        let Some((_ancestor_str, src)) = self.path.last() else {
            return Errors::from_msg_srcs(
                format!(
                    "The type `{}` is nested too deep.",
                    shorten_for_report(printed_ty),
                ),
                &[ty.get_source()],
            );
        };
        Errors::from_msg_srcs(
            format!(
                "The type `{}` grew too large.",
                shorten_for_report(printed_ty),
            ),
            &[src],
        )
    }
}

/// A constraint that type checking required and could not settle.
///
/// A report opens with the constraint that cannot be deduced, or with the two types that do not
/// match, and adds what the deduction did where the deduction is what fails.
#[derive(Clone)]
pub enum UnificationErr {
    /// No instance the program declares gives the predicate.
    Unsatisfiable(Predicate),
    /// Deducing the predicate comes back to the predicate itself, so nothing gives it. Carries the
    /// way from the predicate round to it, the predicate at both ends.
    Circular(Vec<Predicate>),
    /// Deducing the predicate asks for one on a deeper type, and that one for a deeper one again, so
    /// the deduction does not end. Carries the way down, deepest last.
    Endless(Vec<Predicate>),
    /// Two types that are required to be equal and that unification could not make equal.
    Disjoint(Arc<TypeNode>, Arc<TypeNode>),
    /// Two types that are required to be equal, which unification could make equal only by reading
    /// an opaque type as a type constructor applied to an argument.
    IndivisibleOpaque(Arc<TypeNode>, Arc<TypeNode>),
}

impl UnificationErr {
    /// This error with each type it carries, the types of its predicates included, replaced by what
    /// `f` gives for it.
    pub fn map_types(&self, f: impl Fn(&Arc<TypeNode>) -> Arc<TypeNode>) -> UnificationErr {
        let map_predicate = |pred: &Predicate| pred.map_ty(&f);
        match self {
            UnificationErr::Unsatisfiable(pred) => {
                UnificationErr::Unsatisfiable(map_predicate(pred))
            }
            UnificationErr::Circular(way) => {
                UnificationErr::Circular(way.iter().map(map_predicate).collect())
            }
            UnificationErr::Endless(way) => {
                UnificationErr::Endless(way.iter().map(map_predicate).collect())
            }
            UnificationErr::Disjoint(ty1, ty2) => UnificationErr::Disjoint(f(ty1), f(ty2)),
            UnificationErr::IndivisibleOpaque(ty1, ty2) => {
                UnificationErr::IndivisibleOpaque(f(ty1), f(ty2))
            }
        }
    }

    /// The constraint the report names, printed: the predicate that cannot be deduced, or an
    /// equation between the two types that cannot be made equal.
    pub fn to_constraint_string(&self) -> String {
        match self {
            UnificationErr::Unsatisfiable(p) => p.to_string(),
            UnificationErr::Circular(way) | UnificationErr::Endless(way) => {
                Self::reported_predicate(way).to_string()
            }
            UnificationErr::Disjoint(ty1, ty2) | UnificationErr::IndivisibleOpaque(ty1, ty2) => {
                format!("{} = {}", ty1.to_string(), ty2.to_string())
            }
        }
    }

    /// The opening sentence of a report: the predicate that cannot be deduced, or the two types that
    /// do not match, followed by what the deduction did where the deduction is what fails.
    pub fn headline(&self) -> String {
        let reason = match self {
            UnificationErr::Unsatisfiable(_)
            | UnificationErr::Circular(_)
            | UnificationErr::Endless(_) => {
                format!("`{}` cannot be deduced.", self.to_constraint_string())
            }
            UnificationErr::Disjoint(ty1, ty2) | UnificationErr::IndivisibleOpaque(ty1, ty2) => {
                format!(
                    "`{}` and `{}` do not match.",
                    ty1.to_string(),
                    ty2.to_string()
                )
            }
        };
        self.message_with_note(reason)
    }

    /// Whether this error says no more than that `ty1` and `ty2` do not match: it is the pair of
    /// the two, in either order.
    pub fn is_mismatch_of(&self, ty1: &Arc<TypeNode>, ty2: &Arc<TypeNode>) -> bool {
        match self {
            UnificationErr::Disjoint(e1, e2) => {
                (e1 == ty1 && e2 == ty2) || (e1 == ty2 && e2 == ty1)
            }
            UnificationErr::IndivisibleOpaque(_, _)
            | UnificationErr::Unsatisfiable(_)
            | UnificationErr::Circular(_)
            | UnificationErr::Endless(_) => false,
        }
    }

    /// `sentence`, which names the constraint, followed by what the deduction of that constraint
    /// did where the deduction rather than the constraint is what fails.
    pub fn message_with_note(&self, sentence: String) -> String {
        match self.note() {
            Some(note) => format!("{} {}", sentence, note),
            None => sentence,
        }
    }

    /// What a report adds after naming the constraint, where what fails is the deduction of the
    /// constraint rather than the constraint itself.
    fn note(&self) -> Option<String> {
        match self {
            UnificationErr::Unsatisfiable(_) | UnificationErr::Disjoint(_, _) => None,
            UnificationErr::IndivisibleOpaque(_, _) => Some(
                "An opaque type cannot be read as a type constructor applied to an argument."
                    .to_string(),
            ),
            // A deduction that comes straight back to where it began is the whole story; a longer
            // one is told by the constraints it passes through.
            UnificationErr::Circular(way) if way.len() <= 2 => {
                Some("The inference is circular.".to_string())
            }
            UnificationErr::Circular(way) => Some(format!(
                "The inference is circular: {}.",
                way_string(&Self::printed_steps(way))
            )),
            // A deduction that has yet to take a step reached the bound on the constraint it was
            // asked for, which says nothing about any instance.
            UnificationErr::Endless(way) if way.len() <= 1 => {
                Some("The type it names is nested too deep.".to_string())
            }
            UnificationErr::Endless(way) => Some(format!(
                "The inference is too long: {}.",
                way_string(&Self::printed_steps(way))
            )),
        }
    }

    /// Appends to `buf` the type variables free in the types this error carries.
    pub fn free_vars_to_vec(&self, buf: &mut Vec<Arc<TyVar>>) {
        match self {
            UnificationErr::Unsatisfiable(p) => p.free_vars_to_vec(buf),
            UnificationErr::Circular(way) | UnificationErr::Endless(way) => {
                for pred in way {
                    pred.free_vars_to_vec(buf);
                }
            }
            UnificationErr::Disjoint(ty1, ty2) | UnificationErr::IndivisibleOpaque(ty1, ty2) => {
                ty1.free_vars_to_vec(buf);
                ty2.free_vars_to_vec(buf);
            }
        }
    }

    /// The type variables free in the types this error carries, each once, in the order they stand.
    pub fn free_vars_vec(&self) -> Vec<Arc<TyVar>> {
        let mut buf = vec![];
        self.free_vars_to_vec(&mut buf);
        buf
    }

    /// The use of a global value whose type required the constraint this error is about, for a
    /// constraint that cannot be deduced.
    fn required_by(&self) -> Option<&Arc<InstantiationSite>> {
        match self {
            UnificationErr::Unsatisfiable(p) => p.required_by.as_ref(),
            UnificationErr::Circular(way) | UnificationErr::Endless(way) => {
                Self::reported_predicate(way).required_by.as_ref()
            }
            UnificationErr::Disjoint(_, _) | UnificationErr::IndivisibleOpaque(_, _) => None,
        }
    }

    /// The predicate a failed deduction is about: the one the report names.
    fn reported_predicate(way: &[Predicate]) -> &Predicate {
        way.first()
            .expect("a deduction carries the predicate it started from")
    }

    /// The steps of a deduction, each printed.
    fn printed_steps(way: &[Predicate]) -> Vec<String> {
        way.iter().map(|pred| pred.to_string()).collect()
    }
}

/// What a step of type checking fails with: a constraint it could not settle, or errors raised for
/// any other reason.
pub enum UnifOrOtherErr {
    /// A constraint the step required and could not settle.
    UnifErr(UnificationErr),
    /// Errors raised for any other reason, carried as they are.
    Others(Errors),
}

impl UnifOrOtherErr {
    /// Splits the two failures `res` can carry, so that the caller propagates the errors raised for
    /// other reasons with `?` and is left holding the constraint that could not be settled, which
    /// it can answer for itself.
    pub fn extract_others<T>(
        res: Result<T, UnifOrOtherErr>,
    ) -> Result<Result<T, UnificationErr>, Errors> {
        match res {
            Ok(v) => Ok(Ok(v)),
            Err(UnifOrOtherErr::UnifErr(ue)) => Ok(Err(ue)),
            Err(UnifOrOtherErr::Others(es)) => Err(es),
        }
    }
}

impl From<Errors> for UnifOrOtherErr {
    /// Carries errors raised for a reason other than an unsettled constraint, so that a step
    /// reporting them fits where a failure of type checking is expected.
    fn from(e: Errors) -> Self {
        UnifOrOtherErr::Others(e)
    }
}

impl From<UnificationErr> for UnifOrOtherErr {
    /// Carries a constraint that could not be settled, so that a step raising one fits where a
    /// failure of type checking is expected.
    fn from(e: UnificationErr) -> Self {
        UnifOrOtherErr::UnifErr(e)
    }
}

/// The walk that resolves each variable of a subtree to the one global value in scope it can stand
/// for, and each variant of a union pattern to the one union in scope that declares it.
struct ScopeNameResolver<'a> {
    /// The context the failed subtree was checked in, whose scope holds the local variables bound
    /// around the subtree and the global values.
    tc: &'a TypeCheckContext,
}

impl<'a> ExprVisitor for ScopeNameResolver<'a> {
    fn start_visit_var(&mut self, ei: &Arc<ExprNode>, state: &mut VisitState) -> StartVisitResult {
        let Expr::Var(var) = &*ei.expr else {
            unreachable!()
        };
        let name = &var.name;
        let is_bound = name.is_local()
            && (state.scope.has_value(&name.name) || self.tc.scope.has_value(&name.name));
        if is_bound || name.is_generated() {
            return StartVisitResult::Return;
        }
        let mut candidates = self
            .tc
            .scope
            .overloaded_candidates(name, self.tc.imported_statements());
        match candidates.pop() {
            Some((ns, _)) if candidates.is_empty() => {
                StartVisitResult::ReplaceAndReturn(ei.set_var_namespace(ns))
            }
            _ => StartVisitResult::Return,
        }
    }

    fn end_visit_let(&mut self, ei: &Arc<ExprNode>, _state: &mut VisitState) -> EndVisitResult {
        let Expr::Let(pat, _, _) = &*ei.expr else {
            unreachable!()
        };
        EndVisitResult::changed(ei.set_let_pat(self.tc.resolve_variants_by_scope(pat)))
    }

    fn end_visit_match(&mut self, ei: &Arc<ExprNode>, _state: &mut VisitState) -> EndVisitResult {
        let Expr::Match(cond, arms) = &*ei.expr else {
            unreachable!()
        };
        let arms = arms
            .iter()
            .map(|(pat, val)| (self.tc.resolve_variants_by_scope(pat), val.clone()))
            .collect();
        EndVisitResult::changed(ei.set_match_cond(cond.clone()).set_match_pat_vals(arms))
    }
}

#[cfg(test)]
mod tests {
    use super::TypeCheckContext;
    use crate::ast::expr::{
        expr_abs, expr_app, expr_array_lit, expr_eval, expr_ffi_call, expr_if, expr_let,
        expr_make_struct, expr_match, expr_tyanno, expr_var_local, var_var,
    };
    use crate::ast::kind_scope::KindEnv;
    use crate::ast::name::FullName;
    use crate::ast::pattern::PatternNode;
    use crate::ast::program::ModuleInfo;
    use crate::ast::traits::TraitEnv;
    use crate::ast::type_env::TypeEnv;
    use crate::ast::types::TyCon;
    use crate::fixstd::builtin::make_bool_ty;
    use crate::misc::Map;
    use crate::parse::sourcefile::{SourceFile, Span};
    use std::path::PathBuf;
    use std::sync::Arc;

    /// Context over empty environments, checking a body of the module `Main`, which imports nothing
    /// and declares nothing: the fallback typing resolves the names of the subtree against what is
    /// in scope, and finds no candidate for any of them.
    fn empty_context() -> TypeCheckContext {
        let module = ModuleInfo::new(
            "Main".to_string(),
            Span {
                input: SourceFile::from_file_path_and_content(
                    PathBuf::from("main.fix"),
                    "module Main;\n".to_string(),
                ),
                start: 0,
                end: 12,
            },
        );
        let mut tc = TypeCheckContext::new(
            TraitEnv::default(),
            TypeEnv::default(),
            KindEnv::default(),
            Map::from_iter([(module.name.clone(), vec![])]),
            1,
            true,
        );
        tc.current_module = Some(module);
        tc
    }

    /// Unelaborated variable pattern.
    fn var_pat(name: &str) -> Arc<PatternNode> {
        PatternNode::make_var(var_var(FullName::local(name)), None)
    }

    /// The tolerant fallbacks substitute an unelaborated subtree for one whose
    /// elaboration failed, and every later walk assumes each expression node
    /// and pattern carries a type (`fix_types` aborts the process on one that
    /// does not — the language server dies with it). Verifies that
    /// `set_fallback_types` establishes that invariant over a tree containing
    /// every child-bearing `Expr` variant and every `Pattern` variant, and
    /// puts the given type at the root.
    #[test]
    fn test_set_fallback_types_types_every_node() {
        let mut tc = empty_context();

        let tycon = Arc::new(TyCon::new(FullName::from_strs(&["Main"], "S")));
        let struct_pat = PatternNode::make_struct(
            tycon.clone(),
            vec![
                ("a".to_string(), var_pat("a")),
                (
                    "b".to_string(),
                    PatternNode::make_union_with_src(
                        FullName::from_strs(&["Main"], "some"),
                        None,
                        var_pat("c"),
                    ),
                ),
            ],
        );

        let match_expr = expr_match(
            expr_var_local("m"),
            vec![(struct_pat, expr_var_local("arm"))],
            None,
        );
        let if_expr = expr_if(
            expr_var_local("cond"),
            expr_var_local("t"),
            expr_var_local("e"),
            None,
        );
        let app_expr = expr_app(
            expr_var_local("f"),
            vec![expr_var_local("x"), expr_var_local("y")],
            None,
        );
        let lam_expr = expr_abs(vec![var_var(FullName::local("p"))], app_expr, None);
        let struct_expr = expr_make_struct(
            tycon.clone(),
            vec![
                ("a".to_string(), expr_var_local("fa")),
                ("b".to_string(), if_expr),
            ],
        );
        let anno_expr = expr_tyanno(struct_expr, make_bool_ty(), None);
        let ffi_expr = expr_ffi_call(
            "c_fun".to_string(),
            tycon,
            vec![],
            false,
            vec![expr_var_local("z")],
            false,
            None,
        );
        let array_expr = expr_array_lit(vec![anno_expr, match_expr, ffi_expr], None);
        let eval_expr = expr_eval(lam_expr, array_expr, None);
        let root = expr_let(var_pat("v"), expr_var_local("bound"), eval_expr, None);

        let root_ty = make_bool_ty();
        let typed = tc.set_fallback_types(&root, root_ty.clone());

        assert!(
            Arc::ptr_eq(typed.type_.as_ref().unwrap(), &root_ty),
            "the root should carry the given type"
        );
        assert!(
            tc.check_all_typed(&typed).is_ok(),
            "every node and pattern of the substitute should carry a type"
        );
    }
}

/// The error reported where the source at `src`, a `what` such as "expression" or "pattern", has
/// the type `ty`, in which the type variable `unresolved` is left unresolved. `names` names the type
/// variables of `ty` as the message shows them.
pub fn cannot_infer_type_error(
    what: &str,
    src: &Option<Span>,
    ty: &Arc<TypeNode>,
    unresolved: &Name,
    names: &ReportTyVarNames,
) -> Error {
    let mut err = Error::from_msg_srcs(
        format!(
            "Cannot infer the type of this {0}: inferred as `{1}`, but the type variable `{2}` is unresolved.\nHINT: add a type annotation to this {0}.",
            what,
            names.ty(ty),
            names.printed(unresolved),
        ),
        &[src],
    );
    err.code = Some(ERR_CANNOT_INFER_TYPE);
    err
}
