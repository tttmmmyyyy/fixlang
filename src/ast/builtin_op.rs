use crate::ast::name::FullName;
use crate::ast::type_env::TypeEnv;
use crate::ast::types::TypeNode;
use crate::generator::{Generator, Object};
use crate::optimization::lambda_set::BuiltinFlow;
use crate::rc_ir::ast::{FieldPath, KeptSize, RangeCheck, RcState, RcTarget, UniqueCheckOperand};
use crate::rc_ir::leaf_map::boxed_leaf_paths;
use crate::rc_ir::locality::ExtShape;
use crate::rc_ir::provenance::{LeafOrigin, Provenance};
use dyn_clone::DynClone;
use serde::{Deserialize, Serialize};
use std::any::Any;
use std::sync::Arc;

/// One builtin operation. Each builtin is a struct that implements this trait; a `BuiltinOpExpr`
/// holds a `Box<dyn BuiltinOp>`. `typetag` serializes the trait object (tagged by op) so the
/// typecheck cache round-trips it.
#[typetag::serde(tag = "op")]
pub trait BuiltinOp: DynClone + Send + Sync {
    /// Emit the op's code and return its value.
    fn generate<'c, 'm>(&self, gc: &mut Generator<'c, 'm>, ty: &Arc<TypeNode>) -> Object<'c>;

    /// Emit the op, threading `tail` for a possible tail return. The default computes `generate` and
    /// returns it, building the tail return when `tail`. `fix` overrides this to emit a real tail call.
    fn generate_tail<'c, 'm>(
        &self,
        gc: &mut Generator<'c, 'm>,
        ty: &Arc<TypeNode>,
        tail: bool,
    ) -> Option<Object<'c>> {
        let obj = self.generate(gc, ty);
        if tail {
            gc.build_tail(obj, true);
            None
        } else {
            Some(obj)
        }
    }

    /// The mutable free-variable references (for renaming).
    fn free_vars_mut(&mut self) -> Vec<&mut FullName>;

    /// The free variables by value.
    fn free_vars(&self) -> Vec<FullName> {
        dyn_clone::clone_box(self)
            .free_vars_mut()
            .into_iter()
            .map(|n| (*n).clone())
            .collect()
    }

    /// A display name for dumps and pretty-printing: the op's name, the attributes that select it
    /// (in the name, or in brackets), then every operand in parentheses. An op with no operand shows
    /// its literal there instead.
    fn name(&self) -> String;

    /// Whether this op does nothing but compute its result: it has no effect and never stops the
    /// program. A check a build makes only because an option asks for it
    /// (`--check-integer-operations`) does not count here, since which of two errors stops the program
    /// is left to the compiler. Releasing an operand may run code of the program all the same
    /// (`TypeNode::release_may_run_code`).
    ///
    /// Bounds-check elimination makes checks across such an op and evaluates it a second time, so an op
    /// that answers true wrongly changes what a program does. An op that answers false wrongly is
    /// optimized less.
    fn only_computes(&self) -> bool {
        false
    }

    /// Whether holding this op's result in several places costs no more than holding it in one,
    /// so that the optimizer may put a copy of the op wherever the value is named.
    ///
    /// A literal that evaluates to a scalar qualifies, and so does one that evaluates to an object
    /// that is a constant in the program's data, which its `result_locality` declares non-local. One
    /// that allocates does not: a copy of it at each name is an allocation at each name. An op that
    /// answers true takes no operand, so that a copy of it reads no name and extends no lifetime.
    fn is_free_to_duplicate(&self) -> bool {
        false
    }

    /// Whether operand `i` is only borrowed (read without taking ownership), for the operand types
    /// the op is instantiated at. Default: every operand is owned.
    ///
    /// An op that declares a borrow reads that operand with `get_scoped_obj_noretain`: a plain read
    /// retains an unboxed global's boxed subobjects, and a borrow has no matching release.
    ///
    /// The default is the conservative answer; see `result_prov` for what an op that keeps it records.
    fn borrows_operand(&self, _i: usize, _arg_tys: &[Arc<TypeNode>], _type_env: &TypeEnv) -> bool {
        false
    }

    /// Whether the code this op generates applies one of its operands as a function. Default: the
    /// op applies one exactly when it declares `env_operand`.
    ///
    /// An op that answers `true` reaches whatever function the operand holds, and which one that is
    /// is decided at run time. The operand list cannot answer for it: an operand of function type
    /// may be stored or returned rather than applied, and one that carries a function inside it
    /// (`IO a`) is not of function type at all.
    ///
    /// An op answering `true` makes the own slot of the operand it applies Dynamic in its
    /// `lambda_set_flow`; the lambda set inference asserts that some operand's own slot is.
    /// `Generator::apply_lambda` checks this answer in develop mode, so an op that starts applying
    /// an operand without saying so here fails the test suite.
    fn applies_a_function_operand(&self) -> bool {
        self.env_operand().is_some()
    }

    /// The operand this op applies as a function, and the operand it hands that function as the
    /// first field of the tuple it applies it to. Default: the op has no such pair.
    ///
    /// With the pair, what a lambda given to the op captures can travel in the environment operand,
    /// so that the lambda captures nothing and needs no closure object.
    fn env_operand(&self) -> Option<EnvOperand> {
        None
    }

    /// How the functions this op's operands hold flow into its result, for lambda set inference.
    /// Default: every function the operands and the result hold is a closure built at run time.
    ///
    /// The default is always sound: a value at a Dynamic place stays a closure, and a closure works
    /// wherever a function does. An op that moves values without calling them or handing them to
    /// code outside the program declares the flow instead, so that what passes through it keeps
    /// the lambda set it had. An op that applies a function operand, as `applies_a_function_operand`
    /// says, makes that operand's own slot Dynamic, since the code it generates calls a closure;
    /// the default rule does so, making every slot Dynamic.
    ///
    /// A rule accounts for every slot of every operand and of the result: by the flow it declares
    /// there (`BuiltinFlow::same`), by making it Dynamic, or by declaring that no function flows
    /// there (`BuiltinFlow::no_other_flow`). The inference stops the compiler on a rule that leaves a
    /// slot out (`BuiltinFlow::describe_unaccounted_slot`).
    fn lambda_set_flow(&self, flow: &mut BuiltinFlow) {
        flow.make_all_dynamic();
    }

    /// The container operand and boxed-leaf path whose runtime uniqueness this op branches on, for
    /// the operand types the op is instantiated at. Default: the op carries no such branch.
    ///
    /// Whether the branch exists depends on those types, so an op that emits one declares it through
    /// `unique_check_on_boxed_leaf`, which is where that dependence is stated. Readers may then take
    /// a declared check to be one the op really emits.
    ///
    /// The op consumes the leaf it names here: it neither borrows the operand (`borrows_operand`)
    /// nor passes the leaf through to its result (`result_prov`). A use of the value after the op
    /// then forces a retain before it, which the check sees. Without that retain, the check would
    /// answer that a value still used elsewhere is unique.
    fn unique_check_operand(
        &self,
        _arg_tys: &[Arc<TypeNode>],
        _type_env: &TypeEnv,
    ) -> Option<UniqueCheckOperand> {
        None
    }

    /// This op with every object it declared taken to be in the state `state`: the one its
    /// uniqueness check tests, and the ones `internal_rc_targets` names. `generate` then counts
    /// them and tests the count under that state, without first reading it. An op declaring either
    /// is asked for this, and every such op overrides it.
    ///
    /// A `generate` that emits a check or a reference count it does not declare leaves that one
    /// reading the state, so the declarations stay honest about what the annotation covers.
    fn assuming(&self, _state: RcState) -> Box<dyn BuiltinOp> {
        unreachable!(
            "assuming called on an op that declares no uniqueness check and no reference counting"
        )
    }

    /// The state `assuming` was applied with, `Unknown` where it was not. The RC IR dump renders
    /// it.
    fn assumed_state(&self) -> RcState {
        RcState::Unknown
    }

    /// This op with its runtime uniqueness branch dropped. Only an op that reports a branch through
    /// `unique_check_operand` is asked to drop it, and every such op overrides this method; an op with
    /// no branch is never routed here.
    fn assuming_unique(&self) -> Box<dyn BuiltinOp> {
        unreachable!("assuming_unique called on an op that carries no uniqueness branch")
    }

    /// The indices this op checks against a size. Default: the op checks none.
    ///
    /// An index the check rejects stops the program at the op, or, in a build without runtime
    /// checks, is undefined behavior. Readers may therefore take every declared index checked
    /// against a non-negative size to be in `[0, size)` past the op.
    fn range_checks(&self) -> Vec<RangeCheck> {
        vec![]
    }

    /// This op with every check `range_checks` declares dropped. Only an op that declares a check is
    /// asked for this, and every such op overrides it.
    fn assuming_in_range(&self) -> Box<dyn BuiltinOp> {
        unreachable!("assuming_in_range called on an op that declares no range check")
    }

    /// The arrays of this op's result that have the size of an array among its operands. Default:
    /// none.
    ///
    /// Bounds-check elimination reads this to carry what it knows of one array's size over to the
    /// other, which is what reaches an array a loop threads through its calls.
    fn kept_sizes(&self) -> Vec<KeptSize> {
        vec![]
    }

    /// The provenance of this op's result. Default: conservatively `Unknown` on every boxed leaf.
    ///
    /// The conservative default is always sound, so an op that leaves it (here or in
    /// `borrows_operand`) where a more precise declaration is possible says in a comment why it does
    /// and what it gives up.
    ///
    /// An `Arg(i, path)` leaf that is its leaf's only source declares that the result leaf *is*
    /// argument `i`'s leaf, which also declares that argument leaf unconsumed. It may therefore only
    /// name a leaf the op passes through without producing a new reference to it — an op that hands
    /// back a value whose reference count or sharing it also reports on, or that publishes the value,
    /// must not (see `IsUniqueOp` and `MarkThreadedOp`, which say why). A leaf that joins an
    /// argument with another source says only where the result's sharing comes from: the op
    /// consumes that argument like any other.
    fn result_prov(
        &self,
        result_ty: &Arc<TypeNode>,
        _arg_tys: &[Arc<TypeNode>],
        type_env: &TypeEnv,
    ) -> Provenance {
        Provenance::uniform(result_ty, type_env, LeafOrigin::Unknown)
    }

    /// The operand this op reads its result out of and can lend it out of, for the operand types
    /// the op is instantiated at: a boxed container the op borrows, whose object holds a reference
    /// to every boxed leaf of the result. Default: no operand is.
    ///
    /// While that operand's object lives, so does every object the result refers to. So the op can
    /// lend the result (`lending`) where the operand's object stays referenced as long as the code
    /// uses the result.
    fn operand_holding_result(
        &self,
        _arg_tys: &[Arc<TypeNode>],
        _type_env: &TypeEnv,
    ) -> Option<usize> {
        None
    }

    /// This op reading its result out of the operand `operand_holding_result` names without
    /// retaining it: the result is lent, holding no reference of its own while that operand goes on
    /// holding its objects. An op that names such an operand has this form.
    fn lending(&self) -> Box<dyn BuiltinOp> {
        panic!(
            "`{}` reads its result out of no operand, so it has no lending form",
            self.name()
        )
    }

    /// Whether this op is the lending form `lending` returns.
    fn lends(&self) -> bool {
        false
    }

    /// The values this op reference-counts inside `generate`, for the operand types it is
    /// instantiated at. An op that counts none answers the empty list and is never annotated.
    ///
    /// **The declaration has to cover every retain and release `generate` emits under the state the
    /// annotation carries** — that is, every one it counts under `assumed_state`. The annotation
    /// says of all of them at once that the objects they touch are local, so one left out is the
    /// direction of error that corrupts memory. It is the same kind of hand-maintained claim as
    /// `unique_check_operand`, and `assuming` is what carries the answer back.
    ///
    /// What the same `generate` reaches with `RcState::Unknown` pinned in is outside the declaration
    /// by construction: the annotation cannot reach it, so it goes on reading the state whatever
    /// this answers. Reading an operand that is an unboxed global is the one that turns up in nearly
    /// every op, since `Generator::get_scoped_obj` retains the global's boxed subobjects there.
    /// Threading state into one of those is what would make it the declaration's business.
    ///
    /// The default covers the clone path: an op that force-uniques a shared container retain-copies
    /// its contents and releases the old container, so every op declaring a uniqueness check gets
    /// those two targets without writing them. An op that declares a check and only reads the count
    /// has no clone path, and says so by overriding with the empty list — the default errs towards
    /// over-declaring, which costs precision and never soundness.
    fn internal_rc_targets(&self, arg_tys: &[Arc<TypeNode>], type_env: &TypeEnv) -> Vec<RcTarget> {
        clone_path_rc_targets(self.unique_check_operand(arg_tys, type_env))
    }

    /// The locality of this op's result: for each of its boxed leaves, the condition on the operands
    /// under which that leaf's own object is non-local, and the condition under which something it
    /// reaches is. `ExtShape::fresh_holding` / `always` / `bottom` build the recurring answers, and
    /// `ExtShape::build_shape` writes a leaf-by-leaf one.
    ///
    /// Every op states its own; the choice among them is the author's to make, because both ways of
    /// defaulting fail silently. `fresh_holding` would pass an op that produces a boxed object its operands
    /// do not reach, which is the direction of error that corrupts memory; `always` would cost
    /// precision with no symptom to notice it by.
    ///
    /// The declaration also says which operands the result may hold objects of: a leaf whose
    /// conditions name no atom of an operand holds none of that operand's objects, since otherwise
    /// it would be claimed local while holding an object of a non-local operand.
    fn result_locality(
        &self,
        result_ty: &Arc<TypeNode>,
        arg_tys: &[Arc<TypeNode>],
        type_env: &TypeEnv,
    ) -> ExtShape;

    /// The index of the operand whose objects this op lets reach beyond the thread running it:
    /// it puts them into the threaded state (`pack_for_thread`, `mark_threaded`), or hands the
    /// operand to foreign code (`boxed_to_retained_ptr`), which may pass it on to another Fix image
    /// that puts it into the threaded state. Default: no operand.
    ///
    /// An op that does either must override this. Left at the default, `unproved::find_unproved` never
    /// walks from its operand, and locality inference claims objects local that another thread can
    /// reach.
    fn published_operand(&self) -> Option<usize> {
        None
    }

    /// Downcast hook, for the few passes that special-case a concrete op.
    fn as_any(&self) -> &dyn Any;
}
dyn_clone::clone_trait_object!(BuiltinOp);

/// The two operands `BuiltinOp::env_operand` names, by their positions among the op's operands.
#[derive(Clone, Copy)]
pub struct EnvOperand {
    /// The operand the op applies as a function.
    pub function: usize,
    /// The operand the op hands the function as the first field of the tuple it applies it to.
    pub env: usize,
}

/// The uniqueness check an op emits on the value at `path` of operand `container_index`, if that
/// value is reference-counted. `None` where it is not: an unboxed value is taken to be unique
/// without a runtime test — `make_struct_union_unique` returns it unchanged and `is_unique` answers
/// the constant `true` — so there is no branch to report and none to drop.
pub fn unique_check_on_boxed_leaf(
    container_index: usize,
    path: FieldPath,
    arg_tys: &[Arc<TypeNode>],
    type_env: &TypeEnv,
) -> Option<UniqueCheckOperand> {
    let container_ty = &arg_tys[container_index];
    if !boxed_leaf_paths(container_ty, type_env).contains(&path) {
        return None;
    }
    Some(UniqueCheckOperand {
        container_index,
        path,
    })
}

/// The clone path a force-unique op takes when its container is shared: it retain-copies the
/// contents into a new container and releases the old one. Every op declaring a uniqueness check
/// takes it, so its targets are composed here — by `BuiltinOp::internal_rc_targets`'s default, and
/// by the ops that override that default to add targets of their own.
pub fn clone_path_rc_targets(check: Option<UniqueCheckOperand>) -> Vec<RcTarget> {
    match check {
        Some(check) => vec![
            RcTarget::Operand(check.container_index, check.path.clone()),
            RcTarget::Contents(check.container_index, check.path),
        ],
        None => vec![],
    }
}

/// A builtin operation as it stands in an expression: the operation to emit, and the type the
/// expression was declared at.
#[derive(Clone, Serialize, Deserialize)]
pub struct BuiltinOpExpr {
    /// The operation this expression emits.
    pub op: Box<dyn BuiltinOp>,
    /// The type of this expression.
    ///
    /// For example, in `@ : I64 -> Array a -> a = |i, arr| array_get(i, arr);`, the
    /// `generic_ty` of the `BuiltinOpExpr` `array_get(i, arr)` is `a`.
    ///
    /// `generic_ty` may contain type variables, and type instantiation leaves it as it is.
    pub generic_ty: Arc<TypeNode>,
}

impl BuiltinOpExpr {
    /// This expression with every global `FullName` in its type made absolute.
    pub fn global_to_absolute(&self) -> Arc<BuiltinOpExpr> {
        Arc::new(BuiltinOpExpr {
            op: self.op.clone(),
            generic_ty: self.generic_ty.global_to_absolute(),
        })
    }
}
