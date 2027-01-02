//! Debug-only well-formedness checks for the RC IR.
//!
//! [`validate`] runs after each RC-IR-rewriting pass during compiler development (gated on
//! `Configuration::develop_mode`; it is never run in a normal `fix` build). It catches a malformed
//! rewrite — one that leaves a dangling variable use or duplicates a binding name — at the pass that
//! produced it, on any input. That closes a gap the runtime checks leave: valgrind and a uniqueness
//! assertion need a triggering input and reachable code, whereas this is static and total.
//!
//! It checks the structural invariants of the RC IR: every name is bound once in the whole program
//! (no shadowing, and no name shared by two functions or globals); every variable use resolves to a
//! binding in scope, or to a global — a function or a global value, both referenceable by name (a
//! direct call names its callee by that name); every `Retain`/`Release` names one
//! reference-counting unit of its variable; a function carries a capture parameter exactly for the
//! closure ABI; every match has at least one arm, with any catch-all arm last, its variant arms
//! select variants of a union and select them all unless a catch-all arm follows, and its arms
//! bind a variable exactly over an unboxed scrutinee; a read of a payload known to be the variant
//! the union holds sits in the arm that selected that variant; a `Builtin` operation's embedded
//! operand names match its argument list, and the operation consumes the value it declares it
//! tests for uniqueness; a closure value targets a closure-ABI function and stores the capture layout that function
//! projects; the container of a `DestructureUnboxed` is an unboxed struct, and the node names each
//! of its fields; no `Release` names a value its read
//! lends; and reference counting is never the only thing between a call and the return of its
//! result, where it would take the call out of tail position.
//!
//! It also checks that types agree where two meet: every use of a variable carries the type its
//! binding gives it, a move's result has the type of its source, a call's arguments and result have
//! the types its callee's type gives, a closure value has the type of its target function, every
//! arm of a match ends in a value of the match's type, the variable an arm binds has the type of the
//! payload it receives, the fields a `DestructureUnboxed` binds have the types of the container's
//! fields, and a function's parameters and body and a global's initializer have the types the
//! function or global declares. The types a builtin operation takes and gives, and the types of
//! capture parameters, are trusted as written.

use crate::ast::name::FullName;
use crate::ast::type_env::TypeEnv;
use crate::ast::types::TypeNode;
use crate::fixstd::builtin::{CaptureProjectOp, NoStorageValueOp, UnionAsOp};
use crate::misc::{grow_stack, Map, Set};
use crate::rc_ir::ast::{
    for_each_node, returned_var, FieldPath, FuncRef, RcExpr, RcExprNode, RcFunc, RcProgram, RcRhs,
    RcVar,
};
use crate::rc_ir::ownership::{names_every_field, passthrough_arg_leaves, rc_units};
use std::sync::Arc;

/// Check the well-formedness of every function and global, panicking on the first violation. A
/// violation is an internal compiler error — the RC IR is malformed — so it aborts rather than
/// returns. `stage` names the pass just run, so a failure points at the culprit.
///
/// `prog` is the whole program: a use that no local binding provides names one of its functions or
/// global values (a direct call's callee, a func atom, or a global operand). Local names are
/// globally-unique fresh names, so admitting the names of the functions and globals never masks a
/// dangling local.
pub fn validate(prog: &RcProgram, type_env: &TypeEnv, stage: &str) {
    let capture_layouts = capture_layouts(prog, stage);
    let mut global_types: Map<FullName, Arc<TypeNode>> = Map::default();
    // A name defines one function or one global value, so that a use naming it resolves to one
    // definition and its type.
    let definitions = prog
        .funcs
        .values()
        .map(|f| (&f.name.name, &f.fn_ty))
        .chain(prog.globals.iter().map(|g| (&g.symbol, &g.ty)));
    for (name, ty) in definitions {
        if global_types.insert(name.clone(), ty.clone()).is_some() {
            panic!(
                "[RC IR validate] {}: two functions or global values are named `{}`",
                stage,
                name.to_string(),
            );
        }
    }
    let mut bound_in: Map<FullName, String> = Map::default();

    for func in prog.funcs.values() {
        let mut v = Validator::new(
            stage,
            &global_types,
            prog,
            &capture_layouts,
            type_env,
            func.name.name.to_string(),
            &mut bound_in,
        );
        v.check_signature(func);
        for p in func.params.iter().chain(func.capture.iter()) {
            v.bind(p);
        }
        v.check_expr(&func.body);
        v.agree(
            &func.ret_ty,
            &returned_var(&func.body).ty,
            "the function's result type and its body's",
        );
        check_tail_calls(func, stage);
    }
    for g in &prog.globals {
        let mut v = Validator::new(
            stage,
            &global_types,
            prog,
            &capture_layouts,
            type_env,
            g.symbol.to_string(),
            &mut bound_in,
        );
        v.check_expr(&g.init);
        v.agree(
            &g.ty,
            &returned_var(&g.init).ty,
            "the global's type and its initializer's",
        );
    }
}

/// The capture-object layout each function's capture projections read: the field types every
/// projection of that function records, which is the layout a closure value targeting it must store.
/// A function that projects no capture has no entry, and a closure targeting one stores nothing.
///
/// Checking the projections of a function against each other, and against its capture parameter,
/// happens here, where they are gathered.
fn capture_layouts(prog: &RcProgram, stage: &str) -> Map<FuncRef, Vec<Arc<TypeNode>>> {
    let mut out = Map::default();
    for func in prog.funcs.values() {
        let mut layout: Option<Vec<Arc<TypeNode>>> = None;
        for_each_node(&func.body, &mut |node| {
            let RcExpr::Let(_, RcRhs::Builtin(op, _), _) = node.expr.as_ref() else {
                return;
            };
            let Some(proj) = op.as_any().downcast_ref::<CaptureProjectOp>() else {
                return;
            };
            check_capture_projection(func, proj, layout.as_ref(), stage);
            layout = Some(proj.cap_tys.clone());
        });
        if let Some(layout) = layout {
            out.insert(func.name.clone(), layout);
        }
    }
    out
}

/// A capture projection reads slot `cap_idx` of the function's capture object, whose layout it
/// carries as `cap_tys`. It must read the function's own capture parameter, name a slot that layout
/// has, and agree on the layout with the function's other projections — they are copies of one list,
/// so a rewrite that retyped or reordered the captures of one projection alone would leave the rest
/// reading the old layout.
fn check_capture_projection(
    func: &RcFunc,
    proj: &CaptureProjectOp,
    prev_layout: Option<&Vec<Arc<TypeNode>>>,
    stage: &str,
) {
    let location = func.name.name.to_string();
    let capture = func.capture.as_ref().map(|c| &c.name);
    if capture != Some(&proj.cap_name) {
        panic!(
            "[RC IR validate] {}: capture projection reads `{}`, which is not the capture parameter of `{}`",
            stage,
            proj.cap_name.to_string(),
            location,
        );
    }
    if proj.cap_idx >= proj.cap_tys.len() {
        panic!(
            "[RC IR validate] {}: capture projection reads slot {} of a {}-slot capture in `{}`",
            stage,
            proj.cap_idx,
            proj.cap_tys.len(),
            location,
        );
    }
    if let Some(prev_layout) = prev_layout {
        if *prev_layout != proj.cap_tys {
            panic!(
                "[RC IR validate] {}: capture projections of `{}` disagree on the capture layout: {:?} and {:?}",
                stage, location, prev_layout, proj.cap_tys,
            );
        }
    }
}

/// What a function does with the value of an expression, on the way from where the value is made to
/// where the function returns. The order is by how much is done, so what two stretches of the way do
/// together is the greater of the two.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum WayToReturn {
    /// Returns it, renamed at most: the expression is in tail position.
    Direct,
    /// Returns it after `Retain` and `Release` nodes alone.
    CountsReferences,
    /// Computes something first, or makes something else of the value.
    Computes,
}

/// Panics where a call's result is returned after nothing but `Retain` and `Release` nodes.
///
/// Such a call would be a tail call without those nodes. With them it keeps its stack frame, and a
/// deep recursion through it overflows the stack, while the program computes the right result at
/// every depth the stack holds. A pass that counts references has to place the counting before
/// such a call.
fn check_tail_calls(func: &RcFunc, stage: &str) {
    check_tail_calls_in(&func.body, WayToReturn::Direct, func, stage);
}

/// `check_tail_calls` over `node` and what follows it. `after` is the way of the value `node` ends
/// in to the function's return.
fn check_tail_calls_in(node: &RcExprNode, after: WayToReturn, func: &RcFunc, stage: &str) {
    grow_stack(|| match node.expr.as_ref() {
        RcExpr::Let(x, rhs, k) => {
            match rhs {
                RcRhs::App(callee, _) => {
                    if way_to_return(&x.name, k, after) == WayToReturn::CountsReferences {
                        panic!(
                            "[RC IR validate] {}: reference counting stands between the call of `{}` and the return of its result `{}`, in `{}`",
                            stage,
                            callee.name.to_string(),
                            x.name.to_string(),
                            func.name.name.to_string(),
                        );
                    }
                }
                RcRhs::Match(_, arms) => {
                    let after_match = way_to_return(&x.name, k, after);
                    for arm in arms {
                        check_tail_calls_in(&arm.body, after_match, func, stage);
                    }
                }
                RcRhs::Var(..) | RcRhs::Closure(..) | RcRhs::Builtin(..) => {}
            }
            check_tail_calls_in(k, after, func, stage);
        }
        RcExpr::DestructureUnboxed(_, _, k)
        | RcExpr::Retain(_, _, _, k)
        | RcExpr::Release(_, _, _, k)
        | RcExpr::Eval(_, k) => check_tail_calls_in(k, after, func, stage),
        RcExpr::Ret(_) => {}
    })
}

/// The way of the variable named `x` through `k`, the continuation of its binding, to the function's
/// return. `after` is the way of the value `k` ends in.
fn way_to_return(x: &FullName, k: &RcExprNode, after: WayToReturn) -> WayToReturn {
    grow_stack(|| match k.expr.as_ref() {
        RcExpr::Ret(v) if v.name == *x => after,
        RcExpr::Let(y, RcRhs::Var(v), k) if v.name == *x => way_to_return(&y.name, k, after),
        RcExpr::Retain(_, _, _, k) | RcExpr::Release(_, _, _, k) => {
            way_to_return(x, k, after).max(WayToReturn::CountsReferences)
        }
        RcExpr::Ret(_) | RcExpr::Let(..) | RcExpr::DestructureUnboxed(..) | RcExpr::Eval(..) => {
            WayToReturn::Computes
        }
    })
}

/// The state of the structural check over one function body or global initializer.
struct Validator<'a, 'b> {
    /// The pass whose output is being checked, named in a failure message.
    stage: &'a str,
    /// The names a use may resolve to without a binding — the program's functions and global
    /// values — each with the type a use naming it carries.
    global_types: &'a Map<FullName, Arc<TypeNode>>,
    /// The program being checked, in which a closure's target function must be defined.
    prog: &'a RcProgram,
    /// The capture layout each function's projections read (`capture_layouts`), which a closure
    /// value targeting that function must store.
    capture_layouts: &'a Map<FuncRef, Vec<Arc<TypeNode>>>,
    /// The type definitions, which decide where a value's reference-counting units sit.
    type_env: &'a TypeEnv,
    /// The function or global whose body is being checked, named in a failure message.
    location: String,
    /// Every name bound so far anywhere in the program, with the function or global that binds it; a
    /// second binding of one is a duplicate, in the same body or in another. Names are unique across
    /// the whole program because the passes key facts about a variable by its name alone — the
    /// ownership shape of every parameter (`param_ownership_shapes`) among them — so a name bound in
    /// two places would give one variable the facts of the other.
    bound_in: &'b mut Map<FullName, String>,
    /// The names bound to a value made by `NoStorageValueOp`. A value of a type that occupies no
    /// storage holds no boxed value, since a pointer takes storage, so no reference count acts on
    /// one. `lower_lam` leaves such a capture out of the closure on that ground, and this is where
    /// the ground is checked: every pass that runs between the stages this validator is called at
    /// must place no node on one.
    made_without_storage: Set<FullName>,
    /// The names bound to a value its read lends (`BuiltinOp::lends`). A lent value holds no
    /// reference of its own, so nothing releases it: a release naming one would drop the
    /// reference its container holds.
    lent: Set<FullName>,
    /// The variant each scrutinee is known to hold at the node being checked: the tag of the arm
    /// the node is in, for every match around it. A read that checks no tag
    /// (`UnionAsOp::variant_is_known`) reads the variant recorded here.
    selected_variants: Map<FullName, usize>,
    /// The names currently in scope, which a use must resolve to, each with the type its binding
    /// gives it.
    scope: Map<FullName, Arc<TypeNode>>,
}

impl<'a, 'b> Validator<'a, 'b> {
    /// A validator of one function body or global initializer, which `location` names in a failure
    /// message.
    ///
    /// # Arguments
    /// * `bound_in` — the names the bodies checked before this one bind, each with the function or
    ///   global that binds it. The validator adds this body's bindings to it.
    fn new(
        stage: &'a str,
        global_types: &'a Map<FullName, Arc<TypeNode>>,
        prog: &'a RcProgram,
        capture_layouts: &'a Map<FuncRef, Vec<Arc<TypeNode>>>,
        type_env: &'a TypeEnv,
        location: String,
        bound_in: &'b mut Map<FullName, String>,
    ) -> Self {
        Validator {
            stage,
            global_types,
            prog,
            capture_layouts,
            type_env,
            location,
            bound_in,
            made_without_storage: Set::default(),
            lent: Set::default(),
            selected_variants: Map::default(),
            scope: Map::default(),
        }
    }

    /// Introduce a binding: it must be the only binding of its name in the program, and it enters
    /// scope with its type.
    fn bind(&mut self, var: &RcVar) {
        let name = &var.name;
        if let Some(first) = self.bound_in.insert(name.clone(), self.location.clone()) {
            panic!(
                "[RC IR validate] {}: duplicate binding `{}` in `{}`, which `{}` binds too",
                self.stage,
                name.to_string(),
                self.location,
                first
            );
        }
        self.scope.insert(name.clone(), var.ty.clone());
    }

    /// Panics unless `a` and `b` are the same type. `what` names the two types in the message.
    fn agree(&self, a: &Arc<TypeNode>, b: &Arc<TypeNode>, what: &str) {
        if a != b {
            panic!(
                "[RC IR validate] {}: {} differ: `{}` and `{}`, in `{}`",
                self.stage,
                what,
                a.to_string(),
                b.to_string(),
                self.location,
            );
        }
    }

    /// Panics unless `a` and `b` are the same list of types. `what` names the two lists in the
    /// message.
    fn agree_all(&self, a: &[Arc<TypeNode>], b: &[Arc<TypeNode>], what: &str) {
        if a != b {
            panic!(
                "[RC IR validate] {}: {} differ: {:?} and {:?}, in `{}`",
                self.stage,
                what,
                a.iter().map(|t| t.to_string()).collect::<Vec<_>>(),
                b.iter().map(|t| t.to_string()).collect::<Vec<_>>(),
                self.location,
            );
        }
    }

    /// The function's signature agrees with its type `fn_ty`, which is an arrow type or a func
    /// type. A closure-ABI function — one of an arrow type — takes the one argument of its type and
    /// a capture parameter, from which it projects the captured values; a func-ABI function takes
    /// the arguments of its func type and no capture parameter. A clone that copied the function's
    /// type but set the wrong capture would mis-lower the ABI.
    fn check_signature(&self, func: &RcFunc) {
        self.check_lambda_type(&func.fn_ty, &format!("the type of `{}`", self.location));
        if func.capture.is_some() != func.fn_ty.is_arrow() {
            panic!(
                "[RC IR validate] {}: `{}` capture-present={} disagrees with closure-ABI={}",
                self.stage,
                self.location,
                func.capture.is_some(),
                func.fn_ty.is_arrow(),
            );
        }
        let param_tys: Vec<Arc<TypeNode>> = func.params.iter().map(|p| p.ty.clone()).collect();
        self.agree_all(
            &func.fn_ty.get_lambda_srcs(),
            &param_tys,
            "the arguments of the function's type and its parameters",
        );
        self.agree(
            &func.ret_ty,
            &func.fn_ty.get_lambda_dst(),
            "the function's result type and its type's",
        );
    }

    /// `ty`, which `what` names in the message, is an arrow type or a func type.
    fn check_lambda_type(&self, ty: &Arc<TypeNode>, what: &str) {
        if !ty.is_arrow() && !ty.is_func() {
            panic!(
                "[RC IR validate] {}: {}, `{}`, is no function type, in `{}`",
                self.stage,
                what,
                ty.to_string(),
                self.location,
            );
        }
    }

    /// A `Retain`/`Release` path stops at or above a reference-counting unit of its variable — at one
    /// exactly once `split_rc_units` has run, and above one (a whole value, or a subtree holding
    /// several units) before then. Descending past a unit is what must not happen: code generation
    /// projects the path without checking it, so such a path would reference-count a part of the unit
    /// instead of the unit, or a closure's function pointer instead of its capture.
    fn check_rc_unit(&self, var: &RcVar, path: &FieldPath) {
        let units = rc_units(&var.ty, self.type_env);
        if !units.iter().any(|unit| unit.starts_with(path)) {
            panic!(
                "[RC IR validate] {}: reference counting `{}` at {:?} in `{}`, which reaches none of its units {:?}",
                self.stage,
                var.name.to_string(),
                path,
                self.location,
                units
            );
        }
    }

    /// A variable use must resolve to a binding in scope or to a global (a function or global value),
    /// and carry the type it resolves to.
    fn use_var(&self, var: &RcVar) {
        self.use_callee(var);
        self.borrows_nothing(&var.name, "is used as a value");
    }

    /// A use of a variable as the callee of a direct call, where naming a borrowing function is what
    /// borrow-ification's routing does. The variable resolves to a binding in scope or to a global,
    /// and carries the type it resolves to.
    fn use_callee(&self, var: &RcVar) {
        let name = &var.name;
        let Some(bound_ty) = self.scope.get(name).or_else(|| self.global_types.get(name)) else {
            panic!(
                "[RC IR validate] {}: use of unbound variable `{}` in `{}`",
                self.stage,
                name.to_string(),
                self.location
            );
        };
        self.agree(
            bound_ty,
            &var.ty,
            &format!("the type `{}` is bound at and used at", name.to_string()),
        );
    }

    /// A function whose address becomes a value is reached by an indirect call, which resolves to no
    /// `RcFunc`, so the cancellation analysis reads every argument position of it as owning
    /// (`resolve_callee_params` answers `None` and `rhs_consumes` takes the position as consuming).
    /// A borrowing version does not dispose the argument at a borrowed position, so a release of the
    /// caller's would be cancelled against a consume that never happens and the reference would leak.
    /// Borrow-ification reaches its versions by routing direct calls, and by nothing else.
    fn borrows_nothing(&self, name: &FullName, how: &str) {
        let target = self.prog.funcs.get(&FuncRef { name: name.clone() });
        let Some(target) = target else {
            return;
        };
        if !target.borrowed_units.is_empty() {
            panic!(
                "[RC IR validate] {}: `{}` borrows {} unit(s) and {} in `{}`",
                self.stage,
                name.to_string(),
                target.borrowed_units.len(),
                how,
                self.location,
            );
        }
    }

    /// Check an expression and everything under it, holding a binding in scope for exactly the
    /// continuation or arm body it covers.
    fn check_expr(&mut self, node: &RcExprNode) {
        grow_stack(|| self.check_expr_inner(node));
    }

    /// One node of the walk: the uses it makes, the bindings it introduces, and its continuation.
    fn check_expr_inner(&mut self, node: &RcExprNode) {
        match node.expr.as_ref() {
            RcExpr::Let(x, rhs, k) => {
                self.check_rhs(x, rhs);
                if let RcRhs::Builtin(op, _) = rhs {
                    if op.as_any().downcast_ref::<NoStorageValueOp>().is_some() {
                        self.made_without_storage.insert(x.name.clone());
                    }
                    if op.lends() {
                        self.lent.insert(x.name.clone());
                    }
                }
                self.bind(x);
                self.check_expr(k);
                self.scope.remove(&x.name);
            }
            RcExpr::Retain(v, path, _, k) | RcExpr::Release(v, path, _, k) => {
                self.use_var(v);
                if self.made_without_storage.contains(&v.name) {
                    panic!(
                        "[RC IR validate] {}: a reference count acts on `{}`, a value of `{}`, which occupies no storage, in `{}`",
                        self.stage,
                        v.name.to_string(),
                        v.ty.to_string(),
                        self.location,
                    );
                }
                if matches!(node.expr.as_ref(), RcExpr::Release(..)) && self.lent.contains(&v.name)
                {
                    panic!(
                        "[RC IR validate] {}: a release names `{}`, a value its read lends, in `{}`",
                        self.stage,
                        v.name.to_string(),
                        self.location,
                    );
                }
                self.check_rc_unit(v, path);
                self.check_expr(k);
            }
            // `Eval` names no RC unit — it only observes its variable — so there is no path to check.
            RcExpr::Eval(v, k) => {
                self.use_var(v);
                self.check_expr(k);
            }
            RcExpr::DestructureUnboxed(container, fields, k) => {
                self.use_var(container);
                // A boxed container keeps its fields, and lowering reads them out of it with
                // getters.
                if container.ty.is_box(self.type_env) {
                    panic!(
                        "[RC IR validate] {}: a `DestructureUnboxed` takes the boxed `{}` apart, in `{}`",
                        self.stage,
                        container.ty.to_string(),
                        self.location,
                    );
                }
                // The fields are those of a struct; a union holds one variant's payload at a time.
                if container.ty.is_arrow()
                    || container.ty.is_func()
                    || !container.ty.is_struct(self.type_env)
                {
                    panic!(
                        "[RC IR validate] {}: a `DestructureUnboxed` takes apart `{}`, which is no struct, in `{}`",
                        self.stage,
                        container.ty.to_string(),
                        self.location,
                    );
                }
                // A field the `DestructureUnboxed` leaves out would be dropped inside code generation, out
                // of reach of cancellation, so lowering binds every field.
                if !names_every_field(container, fields, self.type_env) {
                    panic!(
                        "[RC IR validate] {}: a `DestructureUnboxed` of the unboxed `{}` names fields {:?} of it, in `{}`",
                        self.stage,
                        container.ty.to_string(),
                        fields.iter().map(|(i, _)| *i).collect::<Vec<_>>(),
                        self.location,
                    );
                }
                let field_tys = container.ty.field_types(self.type_env);
                for (i, field) in fields {
                    self.agree(
                        &field_tys[*i],
                        &field.ty,
                        "a field's type and the variable `DestructureUnboxed` binds it to",
                    );
                    self.bind(field);
                }
                self.check_expr(k);
                for (_, field) in fields {
                    self.scope.remove(&field.name);
                }
            }
            RcExpr::Ret(v) => self.use_var(v),
        }
    }

    /// Check a right-hand side: the variables it uses, and the invariants its own form carries — a
    /// closure's target function and stored capture layout, a `Builtin` operation's operand names,
    /// and a match's arms.
    fn check_rhs(&mut self, x: &RcVar, rhs: &RcRhs) {
        match rhs {
            RcRhs::Var(y) => {
                self.use_var(y);
                self.agree(&x.ty, &y.ty, "a move's result type and its source's");
            }
            RcRhs::App(callee, args) => {
                self.use_callee(callee);
                for a in args {
                    self.use_var(a);
                }
                // A closure takes the one argument of its arrow type, and a func the arguments of
                // its func type, all at once.
                self.check_lambda_type(
                    &callee.ty,
                    &format!("the type of the callee `{}`", callee.name.to_string()),
                );
                let arg_tys: Vec<Arc<TypeNode>> = args.iter().map(|a| a.ty.clone()).collect();
                self.agree_all(
                    &callee.ty.get_lambda_srcs(),
                    &arg_tys,
                    &format!(
                        "the arguments `{}` takes and those it is applied to",
                        callee.name.to_string()
                    ),
                );
                self.agree(
                    &x.ty,
                    &callee.ty.get_lambda_dst(),
                    "a call's result type and its callee's",
                );
            }
            RcRhs::Closure(fref, caps) => {
                // A closure names a function of the program. A rewrite that mints a clone name and
                // forgets to add its body leaves this reference dangling, which code generation only
                // meets much later.
                if !self.prog.funcs.contains_key(fref) {
                    panic!(
                        "[RC IR validate] {}: closure targets `{}`, which is not a function of the program, in `{}`",
                        self.stage,
                        fref.name.to_string(),
                        self.location
                    );
                }
                // A closure is reached by an indirect call, which resolves to no `RcFunc`, so the
                // cancellation analysis reads every argument position of it as owning
                // (`resolve_callee_params` answers `None` and `rhs_consumes` takes the position as
                // consuming). A target that borrows a unit does not dispose the argument there, so
                // the caller's release would be cancelled against a consume that never happens, and
                // the reference would leak. The borrowing versions are reached by the direct calls
                // borrow-ification routes to them, and by nothing else.
                self.borrows_nothing(&fref.name, "is the target of a closure");
                // A closure value pairs the code with a capture object, which a function of the
                // closure ABI — one of an arrow type — projects its captures from.
                let target_ty = &self.prog.funcs[fref].fn_ty;
                if !target_ty.is_arrow() {
                    panic!(
                        "[RC IR validate] {}: closure targets `{}` of type `{}`, which is no closure-ABI function, in `{}`",
                        self.stage,
                        fref.name.to_string(),
                        target_ty.to_string(),
                        self.location,
                    );
                }
                // The closure stores its captures in this order, and the target reads them out by
                // slot index against its own copy of the layout. The two are redundant stores of one
                // layout, so a rewrite that reordered, retyped, added, or dropped the captures at one
                // end alone would leave every projection reading the wrong slot.
                match self.capture_layouts.get(fref) {
                    Some(layout) => {
                        let stored: Vec<Arc<TypeNode>> =
                            caps.iter().map(|c| c.ty.clone()).collect();
                        if *layout != stored {
                            panic!(
                                "[RC IR validate] {}: closure stores captures {:?} where `{}` projects {:?}, in `{}`",
                                self.stage,
                                stored,
                                fref.name.to_string(),
                                layout,
                                self.location,
                            );
                        }
                    }
                    // A target that projects nothing reads no slot, so a closure targeting it fills
                    // none: the capture object it would read is the null pointer. A closure storing
                    // captures for such a target hands them to a body that never takes them out.
                    None => {
                        if !caps.is_empty() {
                            panic!(
                                "[RC IR validate] {}: closure stores captures {:?} where `{}` projects none, in `{}`",
                                self.stage,
                                caps.iter().map(|c| c.ty.clone()).collect::<Vec<_>>(),
                                fref.name.to_string(),
                                self.location,
                            );
                        }
                    }
                }
                for c in caps {
                    self.use_var(c);
                }
                self.agree(
                    &x.ty,
                    &self.prog.funcs[fref].fn_ty,
                    "a closure's type and its target function's",
                );
            }
            RcRhs::Builtin(op, args) => {
                // A payload read that checks no tag sits in the arm that selected its variant, on
                // that match's scrutinee: anywhere else it would read whatever variant the union
                // holds as the one it names.
                if let Some(read) = op.as_any().downcast_ref::<UnionAsOp>() {
                    let selected = args
                        .first()
                        .and_then(|union| self.selected_variants.get(&union.name));
                    if read.variant_is_known() && selected != Some(&read.variant_index()) {
                        panic!(
                            "[RC IR validate] {}: `{}` reads a variant no enclosing match arm \
                             selected in `{}`",
                            self.stage,
                            op.name(),
                            self.location,
                        );
                    }
                }
                // The op embeds its operand names — code generation resolves the operands from
                // them — while the `args` list carries the same names, in the same order, for the
                // reference-counting analyses. Lowering builds one from the other and renaming rewrites
                // both, so the two stay identical; a rewrite that updated one and not the other would
                // desync what code generation reads from what the analyses track.
                let embedded_names = op.free_vars();
                let arg_names: Vec<FullName> = args.iter().map(|a| a.name.clone()).collect();
                if embedded_names != arg_names {
                    panic!(
                        "[RC IR validate] {}: builtin operand names {:?} disagree with argument names {:?} in `{}`",
                        self.stage,
                        embedded_names.iter().map(|n| n.to_string()).collect::<Vec<_>>(),
                        arg_names.iter().map(|n| n.to_string()).collect::<Vec<_>>(),
                        self.location,
                    );
                }
                // Each result leaf comes from at most one place. The reference-counting analyses
                // read the declaration leaf by leaf and follow the single source back to the object
                // the leaf belongs to; a leaf declaring two sources would let one name stand for two
                // objects, and `cancel` pairs a release with a retain by name.
                let arg_tys: Vec<Arc<TypeNode>> = args.iter().map(|a| a.ty.clone()).collect();
                let prov = op.result_prov(&x.ty, &arg_tys, self.type_env);
                for origins in prov.leaves() {
                    if origins.len() > 1 {
                        panic!(
                            "[RC IR validate] {}: `{}` declares {} sources for one result leaf in `{}`",
                            self.stage,
                            op.name(),
                            origins.len(),
                            self.location,
                        );
                    }
                }
                // An op that declares it tests whether a value is unique consumes that value. A use of it after the
                // op then forces a retain before the op, which the test sees. Borrowing the value, or
                // declaring it passed through to the result, would leave that retain out, and the test
                // would answer that a value still used elsewhere is unique.
                if let Some(check) = op.unique_check_operand(&arg_tys, self.type_env) {
                    let i = check.container_index;
                    if op.borrows_operand(i, &arg_tys, self.type_env)
                        || passthrough_arg_leaves(&**op, &x.ty, args, self.type_env)
                            .contains(&(i, check.path.clone()))
                    {
                        panic!(
                            "[RC IR validate] {}: `{}` tests whether `{}` is unique without consuming \
                             it, in `{}`",
                            self.stage,
                            op.name(),
                            args[i].name.to_string(),
                            self.location,
                        );
                    }
                }
                for a in args {
                    self.use_var(a);
                }
            }
            RcRhs::Match(scrutinee, arms) => {
                self.use_var(scrutinee);
                // A match has at least one arm, and a catch-all arm (`tag == None`) — which code
                // generation compiles as the tag switch's default case — is the last arm, so every
                // earlier arm names a variant. A rewrite that moved a catch-all before another arm
                // would shadow the arms after it.
                if arms.is_empty() {
                    panic!(
                        "[RC IR validate] {}: match with no arms in `{}`",
                        self.stage, self.location,
                    );
                }
                for arm in &arms[..arms.len() - 1] {
                    if arm.tag.is_none() {
                        panic!(
                            "[RC IR validate] {}: a catch-all match arm precedes a later arm in `{}`",
                            self.stage, self.location,
                        );
                    }
                }
                // One arm answers each variant, so a value of that variant reaches one body. A pass
                // that reads the arms by tag takes the first of two arms carrying one tag, and the
                // second would be dead where code generation's switch sends the value to the first.
                let mut tags = Set::default();
                for arm in arms {
                    if let Some(tag) = arm.tag {
                        if !tags.insert(tag) {
                            panic!(
                                "[RC IR validate] {}: two match arms carry variant {} in `{}`",
                                self.stage, tag, self.location,
                            );
                        }
                    }
                }
                // A variant arm selects a variant of a union. Code generation sends the values no
                // earlier arm selects to the last arm, so a last arm that selects a variant is
                // reached by every variant the earlier arms leave out, and the arms have to select
                // them all.
                if !tags.is_empty() {
                    let variant_count = if scrutinee.ty.is_union(self.type_env) {
                        scrutinee.ty.field_types(self.type_env).len()
                    } else {
                        panic!(
                            "[RC IR validate] {}: a match arm selects a variant of `{}`, which is no union, in `{}`",
                            self.stage,
                            scrutinee.ty.to_string(),
                            self.location,
                        );
                    };
                    if let Some(tag) = tags.iter().find(|tag| **tag >= variant_count) {
                        panic!(
                            "[RC IR validate] {}: a match arm selects variant {} of `{}`, which has {} variants, in `{}`",
                            self.stage,
                            tag,
                            scrutinee.ty.to_string(),
                            variant_count,
                            self.location,
                        );
                    }
                    let has_catch_all = arms.last().is_some_and(|arm| arm.tag.is_none());
                    if !has_catch_all && tags.len() != variant_count {
                        panic!(
                            "[RC IR validate] {}: the match arms on `{}` select {} of its {} variants and no arm catches the rest, in `{}`",
                            self.stage,
                            scrutinee.ty.to_string(),
                            tags.len(),
                            variant_count,
                            self.location,
                        );
                    }
                }
                // The variable an arm binds is in scope only within that arm's body, so bind it,
                // check the body, and unbind it before the next sibling arm.
                for arm in arms {
                    // A match consumes an unboxed scrutinee into the variable each arm binds,
                    // and borrows a boxed one, which its arms read with ops.
                    if arm.binder.is_some() == scrutinee.ty.is_box(self.type_env) {
                        panic!(
                            "[RC IR validate] {}: an arm of the match on `{}`, of type `{}`, binds \
                             a variable over a boxed scrutinee, or none over an unboxed one, in `{}`",
                            self.stage,
                            scrutinee.name.to_string(),
                            scrutinee.ty.to_string(),
                            self.location,
                        );
                    }
                    if let Some(binder) = &arm.binder {
                        // A variant arm binds the payload of its variant, and a catch-all arm the
                        // whole scrutinee.
                        let received_ty = match arm.tag {
                            Some(tag) => scrutinee.ty.field_types(self.type_env)[tag].clone(),
                            None => scrutinee.ty.clone(),
                        };
                        self.agree(
                            &received_ty,
                            &binder.ty,
                            "the value a match arm receives and the variable it binds",
                        );
                        self.bind(binder);
                    }
                    let outer_selection = arm
                        .tag
                        .and_then(|tag| self.selected_variants.insert(scrutinee.name.clone(), tag));
                    self.check_expr(&arm.body);
                    self.agree(
                        &x.ty,
                        &returned_var(&arm.body).ty,
                        "a match's type and an arm's",
                    );
                    if arm.tag.is_some() {
                        match outer_selection {
                            Some(tag) => self.selected_variants.insert(scrutinee.name.clone(), tag),
                            None => self.selected_variants.remove(&scrutinee.name),
                        };
                    }
                    if let Some(binder) = &arm.binder {
                        self.scope.remove(&binder.name);
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{check_tail_calls, validate, Validator};
    use crate::ast::builtin_op::BuiltinOp;
    use crate::ast::name::FullName;
    use crate::ast::type_env::TypeEnv;
    use crate::ast::typedecl::Field;
    use crate::ast::types::{
        kind_star, tycon, type_arrow, type_func, type_tyapp, type_tycon, TyCon, TyConInfo,
        TyConVariant, TypeNode,
    };
    use crate::fixstd::builtin::{
        builtin_tycons, make_array_ty, make_dynamic_object_ty, make_i64_ty, make_ptr_ty,
        CaptureProjectOp, NullPtrLitOp, StructGetOp, UnionAsOp,
    };
    use crate::misc::{Map, Set};
    use crate::rc_ir::ast::{
        FuncRef, MatchArm, RcExpr, RcExprNode, RcFunc, RcGlobalInit, RcProgram, RcRhs, RcState,
        RcVar,
    };
    use crate::rc_ir::test_op::OperandsOp;
    use std::sync::Arc;

    /// A type environment holding the built-in type constructors, two unboxed types — `Test::Pair`,
    /// a struct of an `Array I64` and an `I64`, and `Test::Either`, a union of the same two — and
    /// `Test::Boxed`, a boxed union of two `I64`s. A check consults it to tell a boxed type from an
    /// unboxed one, a struct from a union, and the variants of a union.
    fn type_env() -> TypeEnv {
        let mut tycons = builtin_tycons();
        tycons.insert(
            TyCon::new(FullName::from_strs(&["Test"], "Pair")),
            TyConInfo {
                kind: kind_star(),
                variant: TyConVariant::Struct,
                is_unbox: true,
                tyvars: vec![],
                fields: vec![
                    Field::make(
                        "fst".to_string(),
                        type_tyapp(make_array_ty(), make_i64_ty()),
                        None,
                    ),
                    Field::make("snd".to_string(), make_i64_ty(), None),
                ],
                source: None,
                document: None,
                punched_from: None,
            },
        );
        tycons.insert(
            TyCon::new(FullName::from_strs(&["Test"], "Either")),
            TyConInfo {
                kind: kind_star(),
                variant: TyConVariant::Union,
                is_unbox: true,
                tyvars: vec![],
                fields: vec![
                    Field::make(
                        "left".to_string(),
                        type_tyapp(make_array_ty(), make_i64_ty()),
                        None,
                    ),
                    Field::make("right".to_string(), make_i64_ty(), None),
                ],
                source: None,
                document: None,
                punched_from: None,
            },
        );
        tycons.insert(
            TyCon::new(FullName::from_strs(&["Test"], "Boxed")),
            TyConInfo {
                kind: kind_star(),
                variant: TyConVariant::Union,
                is_unbox: false,
                tyvars: vec![],
                fields: vec![
                    Field::make("zero".to_string(), make_i64_ty(), None),
                    Field::make("one".to_string(), make_i64_ty(), None),
                ],
                source: None,
                document: None,
                punched_from: None,
            },
        );
        TypeEnv::new(tycons, Map::default())
    }

    /// `Test::Either`, the unboxed union `type_env` declares.
    fn either_ty() -> Arc<TypeNode> {
        type_tycon(&tycon(FullName::from_strs(&["Test"], "Either")))
    }

    /// `Test::Pair`, the unboxed struct `type_env` declares.
    fn pair_ty() -> Arc<TypeNode> {
        type_tycon(&tycon(FullName::from_strs(&["Test"], "Pair")))
    }

    /// A local variable of type `I64`, which is unboxed and so holds no reference-counting unit.
    fn var(name: &str) -> RcVar {
        var_of(name, make_i64_ty())
    }

    /// A local variable of the given type, carrying no source location or debug name.
    fn var_of(name: &str, ty: Arc<TypeNode>) -> RcVar {
        RcVar::without_source(FullName::local(name), ty)
    }

    /// A program with no functions and no globals, for a check that names none of its own.
    fn empty_prog() -> RcProgram {
        RcProgram {
            funcs: Map::default(),
            globals: vec![],
            roots: Set::default(),
        }
    }

    /// A function of type `fn_ty`, which fixes the ABI and the result type; `capture` is the
    /// capture parameter the closure ABI takes.
    fn func(
        name: &str,
        fn_ty: Arc<TypeNode>,
        params: Vec<RcVar>,
        capture: Option<RcVar>,
        body: RcExprNode,
    ) -> RcFunc {
        let ret_ty = fn_ty.get_lambda_dst();
        RcFunc::new(
            FuncRef {
                name: FullName::local(name),
            },
            fn_ty,
            params,
            capture,
            ret_ty,
            body,
            None,
        )
    }

    /// Validate a program made of `funcs`, the first of which is its reachability root.
    fn validate_prog(funcs: Vec<RcFunc>) {
        let root = funcs
            .first()
            .expect("a program has at least one function")
            .name
            .name
            .clone();
        let funcs = funcs.into_iter().map(|f| (f.name.clone(), f)).collect();
        let prog = RcProgram {
            funcs,
            globals: vec![],
            roots: [root].into_iter().collect(),
        };
        validate(&prog, &type_env(), "test");
    }

    /// Check `body` as a function whose only bindings in scope on entry are `params`.
    fn check(body: &RcExprNode, params: &[RcVar]) {
        check_with_globals(body, params, &[]);
    }

    /// Check `body` as a function whose only bindings in scope on entry are `params`, with `globals`
    /// as the program's functions and global values.
    fn check_with_globals(body: &RcExprNode, params: &[RcVar], globals: &[RcVar]) {
        let global_types: Map<FullName, Arc<TypeNode>> = globals
            .iter()
            .map(|g| (g.name.clone(), g.ty.clone()))
            .collect();
        let type_env = type_env();
        let prog = empty_prog();
        let capture_layouts = Map::default();
        let mut bound_in = Map::default();
        let mut v = Validator::new(
            "test",
            &global_types,
            &prog,
            &capture_layouts,
            &type_env,
            "f".to_string(),
            &mut bound_in,
        );
        for p in params {
            v.bind(p);
        }
        v.check_expr(body);
    }

    /// A body binding one variable to a parameter and returning it passes: every use resolves and
    /// every name is bound once.
    #[test]
    fn accepts_well_formed() {
        // let x = p; ret x   (p is a parameter)
        let body = RcExprNode::without_source(RcExpr::Let(
            var("x"),
            RcRhs::Var(var("p")),
            RcExprNode::without_source(RcExpr::Ret(var("x"))),
        ));
        check(&body, &[var("p")]);
    }

    /// The type of a function that takes and gives a `Ptr`.
    fn ptr_func_ty() -> Arc<TypeNode> {
        type_arrow(ptr_var("p").ty, ptr_var("p").ty)
    }

    /// `let <result> = g(p); <k>`, where `g` is a closure.
    fn call_then(result: &str, k: RcExprNode) -> RcExprNode {
        RcExprNode::without_source(RcExpr::Let(
            ptr_var(result),
            RcRhs::App(var_of("g", ptr_func_ty()), vec![ptr_var("p")]),
            k,
        ))
    }

    /// `check_tail_calls` over a function whose body is `body`.
    fn check_tail_calls_of(body: RcExprNode) {
        let f = func("f", ptr_func_ty(), vec![ptr_var("p")], None, body);
        check_tail_calls(&f, "test");
    }

    /// `retain q; <k>`.
    fn retain_then(k: RcExprNode) -> RcExprNode {
        RcExprNode::without_source(RcExpr::Retain(boxed_var("q"), vec![], RcState::Unknown, k))
    }

    /// `let m = match p { _: <arm> }; <k>`.
    fn match_then(arm: RcExprNode, k: RcExprNode) -> RcExprNode {
        let arm = MatchArm {
            tag: None,
            binder: None,
            body: arm,
        };
        RcExprNode::without_source(RcExpr::Let(
            ptr_var("m"),
            RcRhs::Match(ptr_var("p"), vec![arm]),
            k,
        ))
    }

    /// A retain between a call and the return of its result is caught, behind a rename as well: it
    /// is all that keeps the call from being a tail call.
    #[test]
    #[should_panic(expected = "reference counting stands between the call")]
    fn rejects_a_retain_behind_a_call_in_tail_position() {
        // let x = g(p); let y = x; retain q; ret y
        let renamed = RcExprNode::without_source(RcExpr::Let(
            ptr_var("y"),
            RcRhs::Var(ptr_var("x")),
            retain_then(RcExprNode::without_source(RcExpr::Ret(ptr_var("y")))),
        ));
        check_tail_calls_of(call_then("x", renamed));
    }

    /// A retain behind a match in tail position is caught where an arm ends in a call: the retain
    /// runs after the arm, so it stands behind the call too.
    #[test]
    #[should_panic(expected = "reference counting stands between the call")]
    fn rejects_a_retain_behind_a_match_ending_in_a_call() {
        // let m = match p { _: let x = g(p); ret x }; retain q; ret m
        let arm = call_then("x", RcExprNode::without_source(RcExpr::Ret(ptr_var("x"))));
        check_tail_calls_of(match_then(
            arm,
            retain_then(RcExprNode::without_source(RcExpr::Ret(ptr_var("m")))),
        ));
    }

    /// A retain passes where it keeps no call from being a tail call: before the call, or behind a
    /// call whose result another call takes.
    #[test]
    fn accepts_a_retain_beside_calls_of_which_the_last_is_a_tail_call() {
        // let x = g(p); retain q; let y = g(x); ret y
        let last = RcExprNode::without_source(RcExpr::Let(
            ptr_var("y"),
            RcRhs::App(var_of("g", ptr_func_ty()), vec![ptr_var("x")]),
            RcExprNode::without_source(RcExpr::Ret(ptr_var("y"))),
        ));
        check_tail_calls_of(call_then("x", retain_then(last)));
    }

    /// A retain between a call and the return of another value passes: the call computes something
    /// the function does not return, so it is no tail call without the retain either.
    #[test]
    fn accepts_a_retain_behind_a_call_whose_result_is_not_returned() {
        // let x = g(p); retain q; ret p
        check_tail_calls_of(call_then(
            "x",
            retain_then(RcExprNode::without_source(RcExpr::Ret(ptr_var("p")))),
        ));
    }

    /// A use of a name that neither a binding nor a global provides is caught — the shape a rewrite
    /// leaves behind when it drops the binding of a variable it still reads.
    #[test]
    #[should_panic(expected = "use of unbound variable")]
    fn rejects_unbound_use() {
        // ret y   (y is never bound)
        check(&RcExprNode::without_source(RcExpr::Ret(var("y"))), &[]);
    }

    /// A name bound a second time in one function is caught, so a name resolves its binding
    /// uniquely and no binding shadows another.
    #[test]
    #[should_panic(expected = "duplicate binding")]
    fn rejects_duplicate_binding() {
        // let x = p; let x = p; ret x   (x bound twice)
        let inner = RcExprNode::without_source(RcExpr::Let(
            var("x"),
            RcRhs::Var(var("p")),
            RcExprNode::without_source(RcExpr::Ret(var("x"))),
        ));
        let body = RcExprNode::without_source(RcExpr::Let(var("x"), RcRhs::Var(var("p")), inner));
        check(&body, &[var("p")]);
    }

    /// A name two functions each bind is caught, as a name bound twice in one function is: the
    /// passes key facts about a variable by its name alone, so a name bound in two functions would
    /// give the variable of one the facts of the other.
    #[test]
    #[should_panic(expected = "duplicate binding")]
    fn rejects_a_name_two_functions_bind() {
        // f(p) = ret p;  g(p) = ret p   (p bound in both)
        let ret_p = |name: &str| {
            func(
                name,
                type_func(vec![make_i64_ty()], make_i64_ty()),
                vec![var("p")],
                None,
                RcExprNode::without_source(RcExpr::Ret(var("p"))),
            )
        };
        validate_prog(vec![ret_p("f"), ret_p("g")]);
    }

    /// A use that no binding in scope answers passes when it names a global, since a function or
    /// global value is referenceable by name from anywhere.
    #[test]
    fn accepts_use_of_a_global_name() {
        // let r = g; ret r   where g is a global
        let body = RcExprNode::without_source(RcExpr::Let(
            var("r"),
            RcRhs::Var(var("g")),
            RcExprNode::without_source(RcExpr::Ret(var("r"))),
        ));
        check_with_globals(&body, &[], &[var("g")]);
    }

    /// A closure-ABI function without the capture parameter is caught, one direction of the
    /// agreement between a function's type and its parameter list.
    #[test]
    #[should_panic(expected = "capture-present=false disagrees with closure-ABI=true")]
    fn rejects_capture_missing_for_closure_abi() {
        // A closure-typed function with no capture parameter: the closure ABI has a capture pointer.
        validate_prog(vec![func(
            "f",
            type_arrow(make_i64_ty(), make_i64_ty()),
            vec![var("p")],
            None,
            RcExprNode::without_source(RcExpr::Ret(var("p"))),
        )]);
    }

    /// A match with no arms is caught: it selects a body for no value, so the expression it binds
    /// has none.
    #[test]
    #[should_panic(expected = "match with no arms")]
    fn rejects_empty_match_arms() {
        // let m = match s {}; ret m   (s is a parameter; the match has no arms)
        let body = RcExprNode::without_source(RcExpr::Let(
            var("m"),
            RcRhs::Match(var("s"), vec![]),
            RcExprNode::without_source(RcExpr::Ret(var("m"))),
        ));
        check(&body, &[var("s")]);
    }

    /// A catch-all arm ahead of another arm is caught: code generation compiles it as the tag
    /// switch's default case, which takes every value the arms after it were written for.
    #[test]
    #[should_panic(expected = "catch-all match arm precedes a later arm")]
    fn rejects_catch_all_before_a_later_arm() {
        // let m = match s { _ -> c; 1 -> p }; ret m   (a catch-all arm before a tagged arm)
        let arms = vec![
            MatchArm {
                tag: None,
                binder: Some(var("c")),
                body: RcExprNode::without_source(RcExpr::Ret(var("c"))),
            },
            MatchArm {
                tag: Some(1),
                binder: Some(var("p")),
                body: RcExprNode::without_source(RcExpr::Ret(var("p"))),
            },
        ];
        let body = RcExprNode::without_source(RcExpr::Let(
            var("m"),
            RcRhs::Match(var("s"), arms),
            RcExprNode::without_source(RcExpr::Ret(var("m"))),
        ));
        check(&body, &[var("s")]);
    }

    /// A func-ABI function carrying a capture parameter is caught, the other direction of the
    /// agreement between a function's type and its parameter list.
    #[test]
    #[should_panic(expected = "capture-present=true disagrees with closure-ABI=false")]
    fn rejects_capture_present_for_func_abi() {
        // A func-typed function with a capture parameter: the func ABI has no capture pointer.
        validate_prog(vec![func(
            "f",
            type_func(vec![make_i64_ty()], make_i64_ty()),
            vec![var("p")],
            Some(var("cap")),
            RcExprNode::without_source(RcExpr::Ret(var("p"))),
        )]);
    }

    /// An operation whose embedded operand names differ from its argument list is caught, so what
    /// code generation reads and what the reference-counting analyses track stay the same names.
    #[test]
    #[should_panic(expected = "disagree with argument names")]
    fn rejects_builtin_operand_name_mismatch() {
        // let r = <nullptr op with no embedded operands>(x); ret r
        // The op's embedded operand names () disagree with the argument list (x).
        let body = RcExprNode::without_source(RcExpr::Let(
            var("r"),
            RcRhs::Builtin(Box::new(NullPtrLitOp {}), vec![var("x")]),
            RcExprNode::without_source(RcExpr::Ret(var("r"))),
        ));
        check(&body, &[var("x")]);
    }

    /// A release of a value its read lends is caught: the value holds no reference of its own, so
    /// the release would drop the one its container holds.
    #[test]
    #[should_panic(expected = "a value its read lends")]
    fn rejects_a_release_of_a_lent_value() {
        // let x = <lending getter of field 0>(c); release x; ret x
        let read = StructGetOp::of_field(&FullName::local("c"), 0).lending();
        let body = RcExprNode::without_source(RcExpr::Let(
            var("x"),
            RcRhs::Builtin(read, vec![var("c")]),
            RcExprNode::without_source(RcExpr::Release(
                var("x"),
                vec![],
                RcState::Unknown,
                RcExprNode::without_source(RcExpr::Ret(var("x"))),
            )),
        ));
        check(&body, &[var("c")]);
    }

    /// A payload read that checks no tag is caught outside the arm that selected its variant:
    /// there the union may hold another variant, which the read would take for the one it names.
    #[test]
    #[should_panic(expected = "reads a variant no enclosing match arm selected")]
    fn rejects_a_known_variant_read_outside_its_arm() {
        // let p = <read of variant 0, known>(u); ret p   (u is a parameter; no match selects it)
        let read = UnionAsOp::of_known_variant(&FullName::local("u"), 0);
        let body = RcExprNode::without_source(RcExpr::Let(
            var("p"),
            RcRhs::Builtin(Box::new(read), vec![var("u")]),
            RcExprNode::without_source(RcExpr::Ret(var("p"))),
        ));
        check(&body, &[var("u")]);
    }

    /// A local variable of a boxed type, standing for a boxed scrutinee or container: the checks
    /// it is used in read whether the type is boxed and nothing else of it.
    fn boxed_var(name: &str) -> RcVar {
        var_of(name, make_dynamic_object_ty())
    }

    /// A variable of `Test::Boxed`, a boxed union of two variants, standing for a boxed scrutinee
    /// whose arms select variants.
    fn boxed_union_var(name: &str) -> RcVar {
        var_of(
            name,
            type_tycon(&tycon(FullName::from_strs(&["Test"], "Boxed"))),
        )
    }

    /// A catch-all arm binding nothing and evaluating to `ret`, which the match on a boxed union
    /// ends with so that its arms cover every variant.
    fn catch_all(ret: RcVar) -> MatchArm {
        MatchArm {
            tag: None,
            binder: None,
            body: RcExprNode::without_source(RcExpr::Ret(ret)),
        }
    }

    /// A payload read that checks no tag is caught in an arm that selected another variant: there
    /// the union holds that other variant, which the read would take for the one it names.
    #[test]
    #[should_panic(expected = "reads a variant no enclosing match arm selected")]
    fn rejects_a_known_variant_read_in_the_arm_of_another_variant() {
        // let m = match u { 1 -> let p = <read of variant 0, known>(u); ret p; _ -> ret c }; ret m
        let read = UnionAsOp::of_known_variant(&FullName::local("u"), 0);
        let arm = MatchArm {
            tag: Some(1),
            binder: None,
            body: RcExprNode::without_source(RcExpr::Let(
                var("p"),
                RcRhs::Builtin(Box::new(read), vec![boxed_union_var("u")]),
                RcExprNode::without_source(RcExpr::Ret(var("p"))),
            )),
        };
        let body = RcExprNode::without_source(RcExpr::Let(
            var("m"),
            RcRhs::Match(boxed_union_var("u"), vec![arm, catch_all(var("c"))]),
            RcExprNode::without_source(RcExpr::Ret(var("m"))),
        ));
        check(&body, &[boxed_union_var("u"), var("c")]);
    }

    /// A payload read that checks no tag is caught after the match whose arm selected its variant:
    /// the selection holds inside the arm alone.
    #[test]
    #[should_panic(expected = "reads a variant no enclosing match arm selected")]
    fn rejects_a_known_variant_read_after_the_match_that_selected_it() {
        // let m = match u { 0 -> ret c; _ -> ret c }; let p = <read of variant 0, known>(u); ret p
        let read = UnionAsOp::of_known_variant(&FullName::local("u"), 0);
        let arm = MatchArm {
            tag: Some(0),
            binder: None,
            body: RcExprNode::without_source(RcExpr::Ret(var("c"))),
        };
        let after = RcExprNode::without_source(RcExpr::Let(
            var("p"),
            RcRhs::Builtin(Box::new(read), vec![boxed_union_var("u")]),
            RcExprNode::without_source(RcExpr::Ret(var("p"))),
        ));
        let body = RcExprNode::without_source(RcExpr::Let(
            var("m"),
            RcRhs::Match(boxed_union_var("u"), vec![arm, catch_all(var("c"))]),
            after,
        ));
        check(&body, &[boxed_union_var("u"), var("c")]);
    }

    /// A payload read that checks no tag is caught where an inner match on the same union has
    /// closed: the variant its arm selected holds inside that arm alone, and after it the union
    /// is known to hold the variant the outer arm selected.
    #[test]
    #[should_panic(expected = "reads a variant no enclosing match arm selected")]
    fn rejects_a_known_variant_read_after_an_inner_match_that_selected_it() {
        // let m = match u { 0 -> let i = match u { 1 -> ret c };
        //                        let p = <read of variant 1, known>(u); ret p }; ret m
        let read = UnionAsOp::of_known_variant(&FullName::local("u"), 1);
        let inner_arm = MatchArm {
            tag: Some(1),
            binder: None,
            body: RcExprNode::without_source(RcExpr::Ret(var("c"))),
        };
        let after_inner = RcExprNode::without_source(RcExpr::Let(
            var("p"),
            RcRhs::Builtin(Box::new(read), vec![boxed_union_var("u")]),
            RcExprNode::without_source(RcExpr::Ret(var("p"))),
        ));
        let outer_arm = MatchArm {
            tag: Some(0),
            binder: None,
            body: RcExprNode::without_source(RcExpr::Let(
                var("i"),
                RcRhs::Match(boxed_union_var("u"), vec![inner_arm, catch_all(var("c"))]),
                after_inner,
            )),
        };
        let body = RcExprNode::without_source(RcExpr::Let(
            var("m"),
            RcRhs::Match(boxed_union_var("u"), vec![outer_arm, catch_all(var("c"))]),
            RcExprNode::without_source(RcExpr::Ret(var("m"))),
        ));
        check(&body, &[boxed_union_var("u"), var("c")]);
    }

    /// An arm binding a variable over a boxed scrutinee is caught: the match borrows a boxed
    /// scrutinee, so nothing is moved into a variable of the arm.
    #[test]
    #[should_panic(
        expected = "binds a variable over a boxed scrutinee, or none over an unboxed one"
    )]
    fn rejects_an_arm_binding_a_variable_over_a_boxed_scrutinee() {
        // let m = match u { 0(p) -> ret c; _ -> ret c }; ret m   (u is boxed)
        let arm = MatchArm {
            tag: Some(0),
            binder: Some(var("p")),
            body: RcExprNode::without_source(RcExpr::Ret(var("c"))),
        };
        let body = RcExprNode::without_source(RcExpr::Let(
            var("m"),
            RcRhs::Match(boxed_union_var("u"), vec![arm, catch_all(var("c"))]),
            RcExprNode::without_source(RcExpr::Ret(var("m"))),
        ));
        check(&body, &[boxed_union_var("u"), var("c")]);
    }

    /// An arm binding no variable over an unboxed scrutinee is caught: the match consumes an
    /// unboxed scrutinee, and the variable the arm binds is what carries it away.
    #[test]
    #[should_panic(
        expected = "binds a variable over a boxed scrutinee, or none over an unboxed one"
    )]
    fn rejects_an_arm_binding_no_variable_over_an_unboxed_scrutinee() {
        // let m = match s { 0 -> ret c; 1 -> ret c }; ret m   (s : Test::Either, unboxed)
        let arms = (0..2)
            .map(|tag| MatchArm {
                tag: Some(tag),
                binder: None,
                body: RcExprNode::without_source(RcExpr::Ret(var("c"))),
            })
            .collect();
        let body = RcExprNode::without_source(RcExpr::Let(
            var("m"),
            RcRhs::Match(var_of("s", either_ty()), arms),
            RcExprNode::without_source(RcExpr::Ret(var("m"))),
        ));
        check(&body, &[var_of("s", either_ty()), var("c")]);
    }

    /// A lifted closure function `f` reading captured value `cap_idx` of a capture object laid out as
    /// `cap_tys`, out of `read_var` — its capture parameter, in a well-formed function. It disposes of
    /// the capture it owns, so its reference counting balances.
    fn projecting_func(read_var: &RcVar, cap_idx: usize, cap_tys: Vec<Arc<TypeNode>>) -> RcFunc {
        let capture = var_of("cap", make_dynamic_object_ty());
        let proj = Box::new(CaptureProjectOp {
            assumed_state: RcState::Unknown,
            cap_name: read_var.name.clone(),
            cap_idx,
            cap_tys,
        });
        let body = RcExprNode::without_source(RcExpr::Let(
            var("c"),
            RcRhs::Builtin(proj, vec![read_var.clone()]),
            RcExprNode::without_source(RcExpr::Release(
                capture.clone(),
                vec![],
                RcState::Unknown,
                RcExprNode::without_source(RcExpr::Ret(var("c"))),
            )),
        ));
        func(
            "f",
            type_arrow(make_i64_ty(), make_i64_ty()),
            vec![var("p")],
            Some(capture),
            body,
        )
    }

    /// A function `g` whose body builds a closure value targeting `f`, storing `stored`.
    fn closure_building_func(stored: RcVar) -> RcFunc {
        let closure_ty = type_arrow(make_i64_ty(), make_i64_ty());
        let body = RcExprNode::without_source(RcExpr::Let(
            var_of("cl", closure_ty.clone()),
            RcRhs::Closure(
                FuncRef {
                    name: FullName::local("f"),
                },
                vec![stored.clone()],
            ),
            RcExprNode::without_source(RcExpr::Ret(var_of("cl", closure_ty.clone()))),
        ));
        func(
            "g",
            type_func(vec![stored.ty.clone()], closure_ty),
            vec![stored],
            None,
            body,
        )
    }

    /// A closure value storing exactly what its target function projects passes: the two records of
    /// the one capture layout agree.
    #[test]
    fn accepts_a_closure_whose_captures_match_the_projected_layout() {
        let capture = var_of("cap", make_dynamic_object_ty());
        validate_prog(vec![
            closure_building_func(var_of("v", make_ptr_ty())),
            projecting_func(&capture, 0, vec![make_ptr_ty()]),
        ]);
    }

    /// A closure targeting a function that borrows is caught. An indirect call resolves to no
    /// `RcFunc`, so the cancellation analysis reads its argument positions as owning; a borrowing
    /// target would leave the caller's release cancelled against a consume that never happens.
    #[test]
    #[should_panic(expected = "is the target of a closure")]
    fn rejects_a_closure_targeting_a_borrowing_version() {
        let capture = var_of("cap", make_dynamic_object_ty());
        let mut target = projecting_func(&capture, 0, vec![make_ptr_ty()]);
        target.borrowed_units.insert((FullName::local("p"), vec![]));
        validate_prog(vec![
            closure_building_func(var_of("v", make_ptr_ty())),
            target,
        ]);
    }

    /// A borrowing function named in a value position is caught. Its address reaches an indirect
    /// call, which the cancellation analysis reads as owning every argument position.
    #[test]
    #[should_panic(expected = "is used as a value")]
    fn rejects_a_borrowing_function_named_as_a_value() {
        // `g` returns `f` itself rather than calling it.
        let body =
            RcExprNode::without_source(RcExpr::Ret(var_of("f", type_func(vec![], make_i64_ty()))));
        let mut target = func(
            "f",
            type_func(vec![], make_i64_ty()),
            vec![],
            None,
            body.clone(),
        );
        target.borrowed_units.insert((FullName::local("p"), vec![]));
        let caller = func("g", type_func(vec![], make_i64_ty()), vec![], None, body);
        validate_prog(vec![caller, target]);
    }

    /// A capture stored at a type the target does not project is caught, so a rewrite that changes
    /// the layout at one end alone cannot escape.
    #[test]
    #[should_panic(expected = "closure stores captures")]
    fn rejects_a_closure_whose_captures_differ_from_the_projected_layout() {
        // `f` projects one captured `I64`, while the closure value stores one `Ptr`.
        let capture = var_of("cap", make_dynamic_object_ty());
        validate_prog(vec![
            closure_building_func(var_of("v", make_ptr_ty())),
            projecting_func(&capture, 0, vec![make_i64_ty()]),
        ]);
    }

    /// A projection reading a variable that is not its function's capture parameter is caught: it
    /// would read a capture object the function was never handed.
    #[test]
    #[should_panic(expected = "is not the capture parameter")]
    fn rejects_a_capture_projection_of_another_variable() {
        // The projection reads the parameter `p` rather than the capture parameter.
        validate_prog(vec![projecting_func(&var("p"), 0, vec![make_i64_ty()])]);
    }

    /// A projection naming a slot one past the layout it carries is caught, so a capture object is
    /// never read out of range.
    #[test]
    #[should_panic(expected = "of a 1-slot capture")]
    fn rejects_a_capture_projection_past_the_layout() {
        // The projection reads slot 1 of a capture object laid out with one slot.
        let capture = var_of("cap", make_dynamic_object_ty());
        validate_prog(vec![projecting_func(&capture, 1, vec![make_i64_ty()])]);
    }

    /// A `DestructureUnboxed` that leaves one of its container's fields out is caught: code
    /// generation would drop that field inside the node, where no cancellation reaches the release.
    #[test]
    #[should_panic(expected = "a `DestructureUnboxed` of the unboxed")]
    fn rejects_destructure_of_an_unboxed_container_leaving_a_field_out() {
        // destructure p { 1 -> s }; ret s   (p : Test::Pair; field 0 is left out)
        let body = RcExprNode::without_source(RcExpr::DestructureUnboxed(
            var_of("p", pair_ty()),
            vec![(1, var("s"))],
            RcExprNode::without_source(RcExpr::Ret(var("s"))),
        ));
        check(&body, &[var_of("p", pair_ty())]);
    }

    /// A `DestructureUnboxed` of a boxed container is caught: a boxed container keeps its fields,
    /// which getters read out of it.
    #[test]
    #[should_panic(expected = "a `DestructureUnboxed` takes the boxed")]
    fn rejects_destructure_unboxed_of_a_boxed_container() {
        // destructure a { 0 -> s }; ret s   (a is boxed)
        let body = RcExprNode::without_source(RcExpr::DestructureUnboxed(
            boxed_var("a"),
            vec![(0, var("s"))],
            RcExprNode::without_source(RcExpr::Ret(var("s"))),
        ));
        check(&body, &[boxed_var("a")]);
    }

    /// A pointer, standing for a value of a type other than `I64` in the checks of type agreement.
    fn ptr_var(name: &str) -> RcVar {
        var_of(name, make_ptr_ty())
    }

    /// A use of a variable at a type other than the one its binding gives it is caught.
    #[test]
    #[should_panic(expected = "the type `p` is bound at and used at differ")]
    fn rejects_a_use_at_another_type_than_its_binding() {
        // let x = p; ret x   (p is bound as I64 and read as Ptr)
        let body = RcExprNode::without_source(RcExpr::Let(
            ptr_var("x"),
            RcRhs::Var(ptr_var("p")),
            RcExprNode::without_source(RcExpr::Ret(ptr_var("x"))),
        ));
        check(&body, &[var("p")]);
    }

    /// A move into a variable of another type than its source is caught.
    #[test]
    #[should_panic(expected = "a move's result type and its source's differ")]
    fn rejects_a_move_into_another_type() {
        // let x : Ptr = p; ret x   (p : I64)
        let body = RcExprNode::without_source(RcExpr::Let(
            ptr_var("x"),
            RcRhs::Var(var("p")),
            RcExprNode::without_source(RcExpr::Ret(ptr_var("x"))),
        ));
        check(&body, &[var("p")]);
    }

    /// A call whose argument has another type than its callee takes is caught.
    #[test]
    #[should_panic(expected = "takes and those it is applied to differ")]
    fn rejects_a_call_with_an_argument_of_another_type() {
        // let r = f(q); ret r   (f : I64 -> I64, q : Ptr)
        let f = var_of("f", type_arrow(make_i64_ty(), make_i64_ty()));
        let body = RcExprNode::without_source(RcExpr::Let(
            var("r"),
            RcRhs::App(f.clone(), vec![ptr_var("q")]),
            RcExprNode::without_source(RcExpr::Ret(var("r"))),
        ));
        check(&body, &[f, ptr_var("q")]);
    }

    /// A call bound to a variable of another type than its callee's result is caught.
    #[test]
    #[should_panic(expected = "a call's result type and its callee's differ")]
    fn rejects_a_call_bound_at_another_type_than_its_result() {
        // let r : Ptr = f(p); ret r   (f : I64 -> I64)
        let f = var_of("f", type_arrow(make_i64_ty(), make_i64_ty()));
        let body = RcExprNode::without_source(RcExpr::Let(
            ptr_var("r"),
            RcRhs::App(f.clone(), vec![var("p")]),
            RcExprNode::without_source(RcExpr::Ret(ptr_var("r"))),
        ));
        check(&body, &[f, var("p")]);
    }

    /// A match arm ending in a value of another type than the match's is caught.
    #[test]
    #[should_panic(expected = "a match's type and an arm's differ")]
    fn rejects_a_match_arm_of_another_type() {
        // let m : I64 = match u { 0 -> ret q; _ -> ret q }; ret m   (q : Ptr)
        let arm = MatchArm {
            tag: Some(0),
            binder: None,
            body: RcExprNode::without_source(RcExpr::Ret(ptr_var("q"))),
        };
        let body = RcExprNode::without_source(RcExpr::Let(
            var("m"),
            RcRhs::Match(boxed_union_var("u"), vec![arm, catch_all(ptr_var("q"))]),
            RcExprNode::without_source(RcExpr::Ret(var("m"))),
        ));
        check(&body, &[boxed_union_var("u"), ptr_var("q")]);
    }

    /// A match arm binding a variable of another type than the value it receives is caught.
    #[test]
    #[should_panic(expected = "the value a match arm receives and the variable it binds differ")]
    fn rejects_an_arm_binding_a_variable_of_another_type() {
        // let m = match s { _(t : I64) -> ret c }; ret m   (s : Test::Pair, received whole)
        let arm = MatchArm {
            tag: None,
            binder: Some(var("t")),
            body: RcExprNode::without_source(RcExpr::Ret(var("c"))),
        };
        let body = RcExprNode::without_source(RcExpr::Let(
            var("m"),
            RcRhs::Match(var_of("s", pair_ty()), vec![arm]),
            RcExprNode::without_source(RcExpr::Ret(var("m"))),
        ));
        check(&body, &[var_of("s", pair_ty()), var("c")]);
    }

    /// A `DestructureUnboxed` binding a field to a variable of another type than the field is
    /// caught.
    #[test]
    #[should_panic(
        expected = "a field's type and the variable `DestructureUnboxed` binds it to differ"
    )]
    fn rejects_destructure_binding_a_field_at_another_type() {
        // destructure p { 0 -> a : I64, 1 -> s }; ret s   (field 0 of Test::Pair is Array I64)
        let body = RcExprNode::without_source(RcExpr::DestructureUnboxed(
            var_of("p", pair_ty()),
            vec![(0, var("a")), (1, var("s"))],
            RcExprNode::without_source(RcExpr::Ret(var("s"))),
        ));
        check(&body, &[var_of("p", pair_ty())]);
    }

    /// A closure value bound to a variable of another type than its target function's is caught.
    #[test]
    #[should_panic(expected = "a closure's type and its target function's differ")]
    fn rejects_a_closure_of_another_type_than_its_target() {
        let capture = var_of("cap", make_dynamic_object_ty());
        let mut builder = closure_building_func(var_of("v", make_ptr_ty()));
        builder.fn_ty = type_func(vec![make_ptr_ty()], make_i64_ty());
        builder.ret_ty = make_i64_ty();
        builder.body = RcExprNode::without_source(RcExpr::Let(
            var("cl"),
            RcRhs::Closure(
                FuncRef {
                    name: FullName::local("f"),
                },
                vec![var_of("v", make_ptr_ty())],
            ),
            RcExprNode::without_source(RcExpr::Ret(var("cl"))),
        ));
        validate_prog(vec![
            builder,
            projecting_func(&capture, 0, vec![make_ptr_ty()]),
        ]);
    }

    /// A function whose parameters differ from the arguments its type takes is caught.
    #[test]
    #[should_panic(expected = "the arguments of the function's type and its parameters differ")]
    fn rejects_a_function_whose_parameters_differ_from_its_type() {
        // f : #Func1 I64 I64 = |q : Ptr| ret q
        let f = func(
            "f",
            type_func(vec![make_i64_ty()], make_i64_ty()),
            vec![ptr_var("q")],
            None,
            RcExprNode::without_source(RcExpr::Ret(ptr_var("q"))),
        );
        validate_prog(vec![f]);
    }

    /// A function whose body ends in a value of another type than its result is caught.
    #[test]
    #[should_panic(expected = "the function's result type and its body's differ")]
    fn rejects_a_function_body_of_another_type_than_its_result() {
        // f : #Func1 Ptr I64 = |q| ret q
        let f = func(
            "f",
            type_func(vec![make_ptr_ty()], make_i64_ty()),
            vec![ptr_var("q")],
            None,
            RcExprNode::without_source(RcExpr::Ret(ptr_var("q"))),
        );
        validate_prog(vec![f]);
    }

    /// A global value whose initializer ends in a value of another type than the global's is
    /// caught.
    #[test]
    #[should_panic(expected = "the global's type and its initializer's differ")]
    fn rejects_a_global_initializer_of_another_type() {
        // g : I64 = let r : Ptr = null; ret r
        let init = RcExprNode::without_source(RcExpr::Let(
            ptr_var("r"),
            RcRhs::Builtin(Box::new(NullPtrLitOp {}), vec![]),
            RcExprNode::without_source(RcExpr::Ret(ptr_var("r"))),
        ));
        let prog = RcProgram {
            funcs: Map::default(),
            globals: vec![RcGlobalInit {
                symbol: FullName::local("g"),
                ty: make_i64_ty(),
                init,
                owns_initializer: true,
                owns_storage: true,
            }],
            roots: Set::default(),
        };
        validate(&prog, &type_env(), "test");
    }

    /// A use of a function at another type than the one it is defined with is caught.
    #[test]
    #[should_panic(expected = "the type `f` is bound at and used at differ")]
    fn rejects_a_use_of_a_function_at_another_type_than_its_definition() {
        // g(q) = let r = f(q); ret r   (f : #Func1 I64 I64, named as I64 -> I64)
        let f = func(
            "f",
            type_func(vec![make_i64_ty()], make_i64_ty()),
            vec![var("p")],
            None,
            RcExprNode::without_source(RcExpr::Ret(var("p"))),
        );
        let callee = var_of("f", type_arrow(make_i64_ty(), make_i64_ty()));
        let body = RcExprNode::without_source(RcExpr::Let(
            var("r"),
            RcRhs::App(callee, vec![var("q")]),
            RcExprNode::without_source(RcExpr::Ret(var("r"))),
        ));
        let g = func(
            "g",
            type_func(vec![make_i64_ty()], make_i64_ty()),
            vec![var("q")],
            None,
            body,
        );
        validate_prog(vec![g, f]);
    }

    /// A function whose result type differs from the result its type gives is caught.
    #[test]
    #[should_panic(expected = "the function's result type and its type's differ")]
    fn rejects_a_function_whose_result_type_differs_from_its_type() {
        // f : #Func1 Ptr I64, declaring the result type Ptr, = |q| ret q
        let mut f = func(
            "f",
            type_func(vec![make_ptr_ty()], make_i64_ty()),
            vec![ptr_var("q")],
            None,
            RcExprNode::without_source(RcExpr::Ret(ptr_var("q"))),
        );
        f.ret_ty = make_ptr_ty();
        validate_prog(vec![f]);
    }

    /// A variant arm binding a variable of another type than its variant's payload is caught.
    #[test]
    #[should_panic(expected = "the value a match arm receives and the variable it binds differ")]
    fn rejects_a_variant_arm_binding_a_variable_of_another_type_than_its_payload() {
        // let m = match e { 0 (l) -> ret c; 1 (t : Ptr) -> ret c }; ret m
        // (variant 1 of Test::Either carries an I64)
        let left = MatchArm {
            tag: Some(0),
            binder: Some(var_of("l", type_tyapp(make_array_ty(), make_i64_ty()))),
            body: RcExprNode::without_source(RcExpr::Ret(var("c"))),
        };
        let arm = MatchArm {
            tag: Some(1),
            binder: Some(ptr_var("t")),
            body: RcExprNode::without_source(RcExpr::Ret(var("c"))),
        };
        let body = RcExprNode::without_source(RcExpr::Let(
            var("m"),
            RcRhs::Match(var_of("e", either_ty()), vec![left, arm]),
            RcExprNode::without_source(RcExpr::Ret(var("m"))),
        ));
        check(&body, &[var_of("e", either_ty()), var("c")]);
    }

    /// A call of a variable whose type is no function type is caught.
    #[test]
    #[should_panic(expected = "the type of the callee `f`, `Std::I64`, is no function type")]
    fn rejects_a_call_of_a_value_of_no_function_type() {
        // let r = f(p); ret r   (f : I64)
        let body = RcExprNode::without_source(RcExpr::Let(
            var("r"),
            RcRhs::App(var("f"), vec![var("p")]),
            RcExprNode::without_source(RcExpr::Ret(var("r"))),
        ));
        check(&body, &[var("f"), var("p")]);
    }

    /// A global value with `init` as its initializer, computed and kept by the program.
    fn global(name: &str, ty: Arc<TypeNode>, init: RcExprNode) -> RcGlobalInit {
        RcGlobalInit {
            symbol: FullName::local(name),
            ty,
            init,
            owns_initializer: true,
            owns_storage: true,
        }
    }

    /// A function and a global value sharing one name are caught: a use naming it would resolve to
    /// one of the two definitions only.
    #[test]
    #[should_panic(expected = "two functions or global values are named `f`")]
    fn rejects_a_function_and_a_global_sharing_a_name() {
        let f = func(
            "f",
            type_func(vec![make_i64_ty()], make_i64_ty()),
            vec![var("p")],
            None,
            RcExprNode::without_source(RcExpr::Ret(var("p"))),
        );
        let init = RcExprNode::without_source(RcExpr::Let(
            ptr_var("a"),
            RcRhs::Builtin(Box::new(NullPtrLitOp {}), vec![]),
            RcExprNode::without_source(RcExpr::Ret(ptr_var("a"))),
        ));
        let prog = RcProgram {
            funcs: [(f.name.clone(), f)].into_iter().collect(),
            globals: vec![global("f", make_ptr_ty(), init)],
            roots: Set::default(),
        };
        validate(&prog, &type_env(), "test");
    }

    /// Variant arms that leave a variant unselected, with no catch-all arm after them, are caught:
    /// code generation sends the variants no earlier arm selects to the last arm, which would bind
    /// the payload of another variant as its own.
    #[test]
    #[should_panic(expected = "select 1 of its 2 variants and no arm catches the rest")]
    fn rejects_variant_arms_leaving_a_variant_unselected() {
        // let m = match e { 1 (t) -> ret t }; ret m   (e : Test::Either)
        let arm = MatchArm {
            tag: Some(1),
            binder: Some(var("t")),
            body: RcExprNode::without_source(RcExpr::Ret(var("t"))),
        };
        let body = RcExprNode::without_source(RcExpr::Let(
            var("m"),
            RcRhs::Match(var_of("e", either_ty()), vec![arm]),
            RcExprNode::without_source(RcExpr::Ret(var("m"))),
        ));
        check(&body, &[var_of("e", either_ty())]);
    }

    /// A variant arm over a scrutinee that is no union is caught: a struct carries no tag to select
    /// a variant by.
    #[test]
    #[should_panic(expected = "a match arm selects a variant of `Test::Pair`, which is no union")]
    fn rejects_a_variant_arm_over_a_struct() {
        // let m = match s { 0 (a) -> ret c; 1 (t) -> ret t }; ret m   (s : Test::Pair)
        let arms = vec![
            MatchArm {
                tag: Some(0),
                binder: Some(var_of("a", type_tyapp(make_array_ty(), make_i64_ty()))),
                body: RcExprNode::without_source(RcExpr::Ret(var("c"))),
            },
            MatchArm {
                tag: Some(1),
                binder: Some(var("t")),
                body: RcExprNode::without_source(RcExpr::Ret(var("t"))),
            },
        ];
        let body = RcExprNode::without_source(RcExpr::Let(
            var("m"),
            RcRhs::Match(var_of("s", pair_ty()), arms),
            RcExprNode::without_source(RcExpr::Ret(var("m"))),
        ));
        check(&body, &[var_of("s", pair_ty()), var("c")]);
    }

    /// A variant arm selecting a variant past the union's last is caught.
    #[test]
    #[should_panic(expected = "selects variant 7 of `Test::Boxed`, which has 2 variants")]
    fn rejects_a_variant_arm_past_the_last_variant() {
        // let m = match u { 7 -> ret c; _ -> ret c }; ret m   (u : Test::Boxed)
        let arm = MatchArm {
            tag: Some(7),
            binder: None,
            body: RcExprNode::without_source(RcExpr::Ret(var("c"))),
        };
        let body = RcExprNode::without_source(RcExpr::Let(
            var("m"),
            RcRhs::Match(boxed_union_var("u"), vec![arm, catch_all(var("c"))]),
            RcExprNode::without_source(RcExpr::Ret(var("m"))),
        ));
        check(&body, &[boxed_union_var("u"), var("c")]);
    }

    /// A `DestructureUnboxed` of a union is caught: a union holds the payload of one variant at a
    /// time, not a field per variant.
    #[test]
    #[should_panic(
        expected = "a `DestructureUnboxed` takes apart `Test::Either`, which is no struct"
    )]
    fn rejects_destructure_of_a_union() {
        // destructure e { 0 -> l, 1 -> r }; ret r   (e : Test::Either)
        let body = RcExprNode::without_source(RcExpr::DestructureUnboxed(
            var_of("e", either_ty()),
            vec![
                (0, var_of("l", type_tyapp(make_array_ty(), make_i64_ty()))),
                (1, var("r")),
            ],
            RcExprNode::without_source(RcExpr::Ret(var("r"))),
        ));
        check(&body, &[var_of("e", either_ty())]);
    }

    /// A closure value targeting a func-ABI function is caught: the function takes no capture
    /// parameter, while a closure value hands its code one.
    #[test]
    #[should_panic(expected = "which is no closure-ABI function")]
    fn rejects_a_closure_targeting_a_func_abi_function() {
        let fty = type_func(vec![make_i64_ty()], make_i64_ty());
        let f = func(
            "f",
            fty.clone(),
            vec![var("p")],
            None,
            RcExprNode::without_source(RcExpr::Ret(var("p"))),
        );
        let body = RcExprNode::without_source(RcExpr::Let(
            var_of("cl", fty.clone()),
            RcRhs::Closure(
                FuncRef {
                    name: FullName::local("f"),
                },
                vec![],
            ),
            RcExprNode::without_source(RcExpr::Ret(var_of("cl", fty.clone()))),
        ));
        let g = func(
            "g",
            type_func(vec![make_i64_ty()], fty),
            vec![var("q")],
            None,
            body,
        );
        validate_prog(vec![g, f]);
    }

    /// Checks the body `let r = op(x); ret r`, where `op` tests whether `x`, an array, is unique.
    fn check_uniqueness_test(op: OperandsOp) {
        let array_ty = type_tyapp(make_array_ty(), make_i64_ty());
        let x = var_of("x", array_ty.clone());
        let r = var_of("r", array_ty);
        let body = RcExprNode::without_source(RcExpr::Let(
            r.clone(),
            RcRhs::Builtin(Box::new(op), vec![x.clone()]),
            RcExprNode::without_source(RcExpr::Ret(r)),
        ));
        check(&body, &[x]);
    }

    /// An op that consumes the value whose uniqueness it tests passes.
    #[test]
    fn accepts_a_uniqueness_test_that_consumes_the_value() {
        check_uniqueness_test(OperandsOp::new(&["x"]).testing_uniqueness_of(0));
    }

    /// An op that borrows the value whose uniqueness it tests is caught: no retain precedes it for
    /// a later use of the value, so the test would answer that a value still used is unique.
    #[test]
    #[should_panic(expected = "tests whether `x` is unique without consuming it")]
    fn rejects_a_uniqueness_test_that_borrows_the_value() {
        check_uniqueness_test(
            OperandsOp::new(&["x"])
                .testing_uniqueness_of(0)
                .borrowing(0),
        );
    }

    /// An op that passes the value whose uniqueness it tests through to its result is caught, for
    /// the same reason: a value passed through is not consumed.
    #[test]
    #[should_panic(expected = "tests whether `x` is unique without consuming it")]
    fn rejects_a_uniqueness_test_that_passes_the_value_through() {
        check_uniqueness_test(
            OperandsOp::new(&["x"])
                .testing_uniqueness_of(0)
                .passing_through(0),
        );
    }
}
