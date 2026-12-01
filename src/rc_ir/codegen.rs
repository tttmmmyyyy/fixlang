//! Code generation from the RC IR to LLVM.
//!
//! Every retain and release the generated code performs comes from a `Retain` or `Release` node of
//! the RC IR: a variable read yields the value alone, and a read-getter leaves its container to the
//! `Release` node that disposes it. The work outside reference counting — closure layout, FFI,
//! struct and array construction, the builtin operations — is done by the `Generator` helpers.

use crate::ast::builtin_op::BuiltinOp;
use crate::ast::name::FullName;
use crate::ast::types::TypeNode;
use crate::configuration::Configuration;
use crate::constants::{
    CLOSURE_CAPTURE_IDX, CLOSURE_FUNPTR_IDX, DYNAMIC_OBJ_CAP_IDX, INIT_FLAG_INITIALIZED,
    INIT_FLAG_UNINITIALIZED,
};
use crate::fixstd::builtin::make_dynamic_object_ty;
use crate::fixstd::runtime::{init_flag_type, RUNTIME_RUN_ONCE};
use crate::generator::{
    enum_attribute_kind_id, global_accessor_name, module_functions, object_file_symbol_name,
    Generator, Object,
};
use crate::misc::{grow_stack, Map};
use crate::object::{create_obj, lambda_return_part_types, union_tag_value, ObjectFieldType};
use crate::rc_ir::ast::{
    FuncRef, MatchArm, RcExpr, RcExprNode, RcFunc, RcGlobalInit, RcProgram, RcRhs, RcVar,
};
use crate::rc_ir::ownership::{as_arg_projection, held_field_type, unit_step, UnitStep};
use crate::tbaa::MemoryRegion;
use inkwell::attributes::AttributeLoc;
use inkwell::basic_block::BasicBlock;
use inkwell::module::{Linkage, Module};
use inkwell::types::{BasicType, BasicTypeEnum};
use inkwell::values::{
    BasicValue, BasicValueEnum, FunctionValue, GlobalValue, IntValue, PointerValue,
};
use inkwell::{AddressSpace, AtomicOrdering, IntPredicate, ThreadLocalMode};
use std::sync::Arc;

impl<'c, 'm> Generator<'c, 'm> {
    /// Generate LLVM code for the functions and global initializers of `prog` — one compilation
    /// unit's worth. A function this module already declared (because its body refers to it) is
    /// reused; the rest are declared here, and every one of them is implemented.
    pub fn implement_rc_program(&mut self, prog: &RcProgram) {
        let mut func_vals: Map<FuncRef, FunctionValue<'c>> = Map::default();
        for (fref, func) in prog.funcs.iter() {
            let fn_val = match self
                .module
                .get_function(&object_file_symbol_name(&func.name.name))
            {
                Some(fn_val) => fn_val,
                // A function of the program is declared from the program's global types, so that this
                // module and every module calling into it build the same signature. A version the
                // optimizer synthesized after those were fixed is not one of them, so its own type
                // is all there is to declare it from.
                None => match self.declare_program_global(&func.name.name) {
                    Some(fn_val) => fn_val,
                    None => self.declare_lambda_function(&func.fn_ty, &func.name.name),
                },
            };
            // The request recorded on the global this function was lowered from.
            if func.inline_into_callers {
                self.add_enum_attribute(fn_val, "alwaysinline", AttributeLoc::Function);
            }
            // A function is implemented once. A name minted here that collides with one already
            // implemented would take a second body, appended after the first `entry` block and never
            // reached, dropping one of the two.
            assert_eq!(
                fn_val.count_basic_blocks(),
                0,
                "function `{}` is implemented twice",
                func.name.name.to_string()
            );
            func_vals.insert(fref.clone(), fn_val);
        }

        for (fref, func) in prog.funcs.iter() {
            self.implement_rc_function(func, func_vals[fref], &func_vals);
        }

        for global_init in prog.globals.iter() {
            self.implement_rc_global(global_init, &func_vals);
        }
    }

    /// How many reads of a global find the flag set for each read that finds it unset. The branch
    /// to the initialization is weighted by this ratio.
    ///
    /// The flag is set on the first read, or on the first read of each thread, and read as many
    /// times as the program reads the global, so the true ratio is the program's to give. This one
    /// is large enough to place the initialization on the cold side of every decision that reads
    /// the weight.
    const READS_PER_UNSET_FLAG: u64 = 1 << 20;

    /// Call `init_value_fn` and store what it returns into `global_var_ptr`.
    fn store_init_value(
        &mut self,
        init_value_fn: FunctionValue<'c>,
        global_var_ptr: PointerValue<'c>,
    ) {
        let computed = self
            .builder()
            .build_call(init_value_fn, &[], "call_init_value")
            .unwrap()
            .try_as_basic_value()
            .expect_basic("`InitValue#...` returns the value of the global");
        self.build_store(MemoryRegion::Data, global_var_ptr, computed);
    }

    /// Implement an `RcFunc` body: bind the parameters (and the capture pointer, for a closure) onto
    /// the scope as plain objects, then evaluate the body in tail position. Capture read-back and the
    /// release of unused parameters/captures are already explicit in the body, so nothing extra is
    /// done here.
    fn implement_rc_function(
        &mut self,
        func: &RcFunc,
        fn_val: FunctionValue<'c>,
        func_vals: &Map<FuncRef, FunctionValue<'c>>,
    ) {
        let _builder_guard = self.push_builder();
        let bb = self.context.append_basic_block(fn_val, "entry");
        self.builder().position_at_end(bb);

        let _di_scope_guard = self.push_debug_subprogram(fn_val, func.source.clone());

        let _scope_guard = self.push_scope();

        // Each parameter arrives as its parts (see `lambda_function_type`), which are exactly an
        // object's parts and become its `Object` directly. The CAP pointer follows all
        // of them, and the out-pointer of a wide result precedes them.
        let ret_part_tys = lambda_return_part_types(&func.fn_ty, self);
        let mut next_param = if self.returns_through_out_pointer(&ret_part_tys) {
            1u32
        } else {
            0u32
        };
        for param in func.params.iter() {
            let embedded = param.ty.get_embedded_type(self);
            let part_count = self.type_parts(embedded).len() as u32;
            let part_vals: Vec<_> = (0..part_count)
                .map(|k| fn_val.get_nth_param(next_param + k).unwrap())
                .collect();
            next_param += part_count;
            let obj = Object::from_parts(part_vals, param.ty.clone(), self);
            self.scope_push(&param.name, &obj);
        }
        if let Some(cap) = &func.capture {
            let val = fn_val.get_nth_param(next_param).unwrap();
            let obj = Object::new(val, cap.ty.clone(), self);
            self.scope_push(&cap.name, &obj);
        }

        // The parameters consumed here must exhaust the function's parameters: the parts of every
        // argument, plus the capture pointer for a closure. A mismatch means the call site
        // (`apply_lambda`) and the signature (`lambda_function_type`) disagree on the split.
        // Checked under develop mode (the unit tests).
        if self.config.develop_mode {
            let expected = next_param + if func.capture.is_some() { 1 } else { 0 };
            assert_eq!(
                expected,
                fn_val.count_params(),
                "the parameters of `{}` disagree with the split of its arguments",
                func.name.name.to_string()
            );
        }

        self.eval_rc_expr(&func.body, true, func_vals);
    }

    /// Evaluate an RC IR expression. Returns the produced object when `tail` is false; when `tail` is
    /// true the return has been built and `None` is returned.
    fn eval_rc_expr(
        &mut self,
        node: &RcExprNode,
        tail: bool,
        func_vals: &Map<FuncRef, FunctionValue<'c>>,
    ) -> Option<Object<'c>> {
        self.push_debug_location(node.source.clone());
        // A deeply nested continuation recurses deeply here (as lowering and RC insertion do); grow
        // the stack on demand so a large program does not overflow it.
        let result = grow_stack(|| self.eval_rc_expr_inner(node, tail, func_vals));
        self.pop_debug_location();
        result
    }

    /// Generate the code for an RC IR expression, dispatching on the kind of node and following its
    /// continuation. The node's debug location is already in effect. Returns the produced object
    /// when `tail` is false; when `tail` is true the return has been built and `None` is returned.
    fn eval_rc_expr_inner(
        &mut self,
        node: &RcExprNode,
        tail: bool,
        func_vals: &Map<FuncRef, FunctionValue<'c>>,
    ) -> Option<Object<'c>> {
        match node.expr.as_ref() {
            RcExpr::Ret(x) => {
                let obj = self.get_scoped_obj(&x.name);
                self.build_tail(obj, tail)
            }
            RcExpr::Retain(x, path, state, k) => {
                let obj = self.rc_unit_object(x, path);
                let one = self.context.i64_type().const_int(1, false);
                if x.skip_null_check {
                    // A statically non-null boxed value (a non-empty capture object): retain
                    // without the null check that a possibly-null capture object needs.
                    //
                    // The `skip_null_check` bit is set only on capture objects, and a capture object
                    // flows linearly — projected (a borrow), released at its last use, moved when
                    // threaded onward — so it is seldom duplicated and hence seldom retained. This
                    // skip therefore almost never lands on a hot path, unlike the symmetric
                    // release-side skip, which fires wherever a non-empty capture is released. It
                    // is kept for that symmetry and for the rare code that does retain a capture.
                    self.retain_nonnull_boxed(&obj, one, *state);
                } else {
                    self.build_retain(obj, one, *state);
                }
                self.eval_rc_expr(k, tail, func_vals)
            }
            RcExpr::Release(x, path, state, k) => {
                let obj = self.rc_unit_object(x, path);
                if x.skip_null_check {
                    // A statically non-null boxed value (a non-empty capture object): release
                    // without the null check that a possibly-null capture object needs.
                    self.release_nonnull_boxed(&obj, *state);
                } else {
                    self.release(obj, *state);
                }
                self.eval_rc_expr(k, tail, func_vals)
            }
            RcExpr::Eval(x, k) => {
                // Observe `x` to force its evaluation for effect, then discard it: reading a global
                // runs its call-once initializer; a local is already computed. No reference-count
                // operation and no value are produced here — a preceding `Retain` or following
                // `Release` carries any reference counting.
                let _ = self.get_scoped_obj_noretain(&x.name);
                self.eval_rc_expr(k, tail, func_vals)
            }
            RcExpr::Let(x, RcRhs::Match(scrut, arms), k) => {
                let match_tail = self.binding_fuses_into_return(x, k, tail);
                let obj = self.eval_rc_match(x, scrut, arms, match_tail, func_vals);
                if match_tail {
                    // Each arm returned directly; the continuation is a pure rename to `Ret`.
                    None
                } else {
                    self.bind_and_continue(x, obj.unwrap(), k, tail, func_vals)
                }
            }
            RcExpr::Let(x, RcRhs::App(callee, args), k) => {
                let app_tail = self.binding_fuses_into_return(x, k, tail);
                let callee_obj = self.get_scoped_obj(&callee.name);
                let arg_objs: Vec<Object<'c>> =
                    args.iter().map(|a| self.get_scoped_obj(&a.name)).collect();
                let obj = self.apply_lambda(callee_obj, arg_objs, app_tail);
                if app_tail {
                    None
                } else {
                    self.bind_and_continue(x, obj.unwrap(), k, tail, func_vals)
                }
            }
            RcExpr::Let(x, RcRhs::Builtin(op, args), k) => {
                // What an op declares about an operand -- whether it borrows it, what it counts on
                // it, where its result comes from -- is answered from the type the RC IR carries,
                // while `generate` reads an operand's type out of the scope it reads the value
                // from. A local bound at another type would leave the code emitted and the
                // reference counting declared for it describing different operations.
                if self.config.develop_mode {
                    for arg in args {
                        if arg.name.is_local() {
                            assert_eq!(
                                self.get_scoped_type(&arg.name),
                                arg.ty,
                                "the scope binds the local `{}` at a type other than the one the operand carries",
                                arg.name.to_string()
                            );
                        }
                    }
                }
                // A builtin op may build the tail return itself (`FixCombinatorOp`), in which case
                // it yields no value. A diverging op (`undefined`) does not: it emits `unreachable`
                // and yields a poison value, so the continuation is generated as dead code.
                let op_tail = self.binding_fuses_into_return(x, k, tail);
                // What the op says about applying its operands, for `apply_lambda` to check it by.
                let outer_op = self.config.develop_mode.then(|| {
                    self.generating_builtin_op
                        .replace((op.name(), op.applies_a_function_operand()))
                });
                let generated = op.generate_tail(self, &x.ty, op_tail);
                if let Some(outer_op) = outer_op {
                    self.generating_builtin_op = outer_op;
                }
                if let Some(obj) = generated.as_ref() {
                    self.build_assert_declared_passthrough_answers_the_operand(
                        op.as_ref(),
                        args,
                        obj,
                    );
                }
                match generated {
                    None => {
                        // Yielding no value says the op built the return, which it may only do in
                        // tail position; elsewhere the continuation below would be dropped and the
                        // block left without a terminator.
                        assert!(
                            op_tail,
                            "builtin op `{}` yielded no value outside tail position",
                            op.name()
                        );
                        None
                    }
                    Some(obj) => self.bind_and_continue(x, obj, k, tail, func_vals),
                }
            }
            RcExpr::Let(x, rhs, k) => {
                let obj = self.eval_rc_rhs(rhs, &x.ty, func_vals);
                self.bind_and_continue(x, obj, k, tail, func_vals)
            }
            RcExpr::DestructureUnboxed(container, fields, k) => {
                // Move all fields out at once. The container was retained beforehand by a `Retain`
                // node iff it is used afterward.
                let container_obj = self.get_scoped_obj_noretain(&container.name);
                let field_indices: Vec<u32> = fields.iter().map(|(idx, _)| *idx as u32).collect();
                let field_objs = ObjectFieldType::take_unboxed_struct_fields(
                    self,
                    &container_obj,
                    &field_indices,
                );
                // One object per requested index; the pop below walks `fields`, so a shorter list
                // would leave it popping names this loop never pushed.
                assert_eq!(
                    fields.len(),
                    field_objs.len(),
                    "a destructure extracts one object per field"
                );
                for ((_, field_var), obj) in fields.iter().zip(field_objs.iter()) {
                    self.scope_push(&field_var.name, obj);
                    self.emit_debug_local_variable(field_var, obj);
                }
                let res = self.eval_rc_expr(k, tail, func_vals);
                for (_, field_var) in fields {
                    self.scope_pop(&field_var.name);
                }
                res
            }
        }
    }

    /// Abort, in compiler development mode, where a builtin op that declared its result to be one
    /// of its operands answered with another object.
    ///
    /// `result_prov` lets an op declare its result to be argument `i` itself, the same object.
    /// Reference counting reads that as identity: the argument goes unconsumed, and a retain of the
    /// result pairs with a release of the argument. An op answering with a different object turns
    /// that pair into a retain of one object and a release of another, which frees a value still
    /// held and leaks the one it answered with. The declaration is hand-written per op, and this
    /// check is what compares it against what the op produces.
    ///
    /// The check reads the claim naming the whole of both values, and an op declaring any other
    /// claim passes through untouched. Reaching a leaf deeper than the root takes a path whose
    /// steps the value's layout decides — the walk `project_rc_unit` makes — which differs from the
    /// walk a leaf path takes. No operation declares the root claim today; the check stands for the
    /// one that does.
    fn build_assert_declared_passthrough_answers_the_operand(
        &mut self,
        op: &dyn BuiltinOp,
        args: &[RcVar],
        result: &Object<'c>,
    ) {
        if !self.config.develop_mode {
            return;
        }
        if !result.is_box(self.type_env()) {
            return;
        }
        let arg_tys: Vec<Arc<TypeNode>> = args.iter().map(|a| a.ty.clone()).collect();
        let prov = op.result_prov(&result.ty, &arg_tys, self.type_env());
        let Some(origins) = prov.leaf_origins_at(&[]) else {
            return;
        };
        let Some((i, arg_leaf)) = as_arg_projection(origins) else {
            return;
        };
        if !arg_leaf.is_empty() {
            return;
        }
        let operand = self.get_scoped_obj_noretain(&args[i].name);
        if !operand.is_box(self.type_env()) {
            return;
        }
        let operand_ptr = operand.value(self).into_pointer_value();
        let result_ptr = result.value(self).into_pointer_value();
        let i64_ty = self.context.i64_type();
        let operand_int = self
            .builder()
            .build_ptr_to_int(operand_ptr, i64_ty, "operand@assert_declared_passthrough")
            .unwrap();
        let result_int = self
            .builder()
            .build_ptr_to_int(result_ptr, i64_ty, "result@assert_declared_passthrough")
            .unwrap();
        let is_different = self
            .builder()
            .build_int_compare(
                IntPredicate::NE,
                operand_int,
                result_int,
                "is_different@assert_declared_passthrough",
            )
            .unwrap();
        self.build_panic_if(
            is_different,
            "assert_declared_passthrough",
            &format!(
                "The builtin operation `{}` declared its result to be an operand, and answered with another object.\n",
                op.name()
            ),
        );
    }

    /// The object a `Retain` or `Release` node acts on: the value `x` names, projected down `path`
    /// to the reference-counting unit that path reaches.
    ///
    /// The value is read without retaining it, since the node itself is what counts the reference.
    fn rc_unit_object(&mut self, x: &RcVar, path: &[usize]) -> Object<'c> {
        let obj = self.get_scoped_obj_noretain(&x.name);
        let obj = self.project_rc_unit(obj, path);
        // `skip_null_check` describes the whole variable, so it says nothing about a sub-object.
        assert!(
            !x.skip_null_check || path.is_empty(),
            "`skip_null_check` describes the whole variable, not a projection of it"
        );
        obj
    }

    /// Project the whole object `obj` down `path` to the sub-object naming one reference-counting
    /// unit. Each index descends one unboxed struct/tuple field — or a closure's capture field — so
    /// the path stops at the unit itself, which is whatever `unit_step` answers `Unit` or `Capture`
    /// for. The empty path names the whole value, returning `obj` unchanged. The caller retains or releases
    /// the returned sub-object as a whole, which reference-counts exactly that unit (a boxed leaf
    /// directly, a union by tag dispatch).
    fn project_rc_unit(&mut self, obj: Object<'c>, path: &[usize]) -> Object<'c> {
        let mut cur = obj;
        for &idx in path {
            let field_ty = match unit_step(&cur.ty, self.type_env()) {
                UnitStep::Capture { capture_idx, .. } => {
                    // The only unit path into a closure names its capture object. The other field is
                    // the function pointer, which a reference-count operation must never reach.
                    assert_eq!(
                        idx, capture_idx,
                        "a reference-counting unit path into a closure names its capture"
                    );
                    make_dynamic_object_ty()
                }
                UnitStep::Fields { held_fields, .. } => {
                    held_field_type(&held_fields, idx, "project_rc_unit")
                }
                // Descending is what a path into an aggregate does, and a unit is where it stops, so
                // a path going on past one would reference-count a part of that unit rather than the
                // unit.
                UnitStep::Unit => panic!(
                    "the reference-counting unit path {:?} descends past the unit `{}` it names",
                    path,
                    cur.ty.to_string()
                ),
                // A value holding no reference has no unit below it for a path to name.
                UnitStep::NoUnit => panic!(
                    "the reference-counting unit path {:?} enters `{}`, which holds no reference",
                    path,
                    cur.ty.to_string()
                ),
            };
            let val = cur.extract_field(self, idx as u32);
            cur = Object::new(val, field_ty, self);
        }
        cur
    }

    /// Bind `obj` to `x` on the scope, emit its debug local variable, evaluate the continuation `k`,
    /// then pop the binding.
    fn bind_and_continue(
        &mut self,
        x: &RcVar,
        obj: Object<'c>,
        k: &RcExprNode,
        tail: bool,
        func_vals: &Map<FuncRef, FunctionValue<'c>>,
    ) -> Option<Object<'c>> {
        self.scope_push(&x.name, &obj);
        self.emit_debug_local_variable(x, &obj);
        let res = self.eval_rc_expr(k, tail, func_vals);
        self.scope_pop(&x.name);
        res
    }

    /// Whether the binding of `x` in tail position may fuse into the tail return, skipping a scoped
    /// binding. It fuses for the compiler-introduced ANF temporaries, which carry no debug name; in
    /// a debug build it does NOT fuse a binding that carries one, so a debugger can inspect that
    /// value. Genuine tail calls and tail recursion go through unnamed temporaries, so they still
    /// fuse in every build.
    fn binding_fuses_into_return(&self, x: &RcVar, k: &RcExprNode, tail: bool) -> bool {
        tail && carries_var_to_return(k, &x.name) && !(self.has_di() && x.debug_name.is_some())
    }

    /// Emit a debug local variable for the binding of `var` to `obj`, when debug info is enabled and
    /// `var` carries a debug name. A debugger can then inspect the value under that name.
    fn emit_debug_local_variable(&mut self, var: &RcVar, obj: &Object<'c>) {
        if self.has_di() {
            if let Some(name) = &var.debug_name {
                self.create_debug_local_variable(name, obj);
            }
        }
    }

    /// Evaluate a `Var` or `Closure` right-hand side to an object. `App`, `Match`, and `Builtin`
    /// are handled directly in `eval_rc_expr_inner`.
    fn eval_rc_rhs(
        &mut self,
        rhs: &RcRhs,
        result_ty: &Arc<TypeNode>,
        func_vals: &Map<FuncRef, FunctionValue<'c>>,
    ) -> Object<'c> {
        match rhs {
            RcRhs::Var(v) => self.get_scoped_obj(&v.name),
            RcRhs::Closure(func, captures) => {
                self.build_rc_closure(func, captures, result_ty, func_vals)
            }
            RcRhs::App(..) | RcRhs::Match(..) | RcRhs::Builtin(..) => {
                unreachable!("App, Match, and Builtin are handled in eval_rc_expr_inner")
            }
        }
    }

    /// Build a closure value `{funptr, capture-object pointer}` for `Closure(func, captures)`.
    fn build_rc_closure(
        &mut self,
        func: &FuncRef,
        captures: &[RcVar],
        result_ty: &Arc<TypeNode>,
        func_vals: &Map<FuncRef, FunctionValue<'c>>,
    ) -> Object<'c> {
        let fn_val = func_vals[func];
        let mut closure = create_obj(result_ty.clone(), &vec![], None, self, Some("closure"));
        let fn_ptr = fn_val.as_global_value().as_pointer_value();
        closure = closure.insert_field(self, CLOSURE_FUNPTR_IDX, fn_ptr);

        let capture_ptr: BasicValueEnum<'c> = if captures.is_empty() {
            self.context
                .ptr_type(AddressSpace::from(0))
                .const_null()
                .as_basic_value_enum()
        } else {
            let capture_tys: Vec<Arc<TypeNode>> = captures.iter().map(|c| c.ty.clone()).collect();
            let dyn_ty = make_dynamic_object_ty();
            let capture_obj = create_obj(
                dyn_ty.clone(),
                &capture_tys,
                None,
                self,
                Some("captured_objects"),
            );
            let capture_struct_ty = dyn_ty
                .get_object_type(&capture_tys, self.type_env())
                .to_struct_type(self);
            for (i, cap) in captures.iter().enumerate() {
                let cap_obj = self.get_scoped_obj(&cap.name);
                let val = cap_obj.value(self);
                capture_obj.insert_field_as(
                    self,
                    capture_struct_ty,
                    i as u32 + DYNAMIC_OBJ_CAP_IDX,
                    val,
                );
            }
            capture_obj.value(self)
        };
        closure = closure.insert_field(self, CLOSURE_CAPTURE_IDX, capture_ptr);
        closure
    }

    /// Generate a `Match`. `tail` selects direct returns in each arm (no merge) versus a phi that
    /// yields the match value. Every release is an explicit `Release` node in the arm bodies.
    fn eval_rc_match(
        &mut self,
        result: &RcVar,
        scrut: &RcVar,
        arms: &[MatchArm],
        tail: bool,
        func_vals: &Map<FuncRef, FunctionValue<'c>>,
    ) -> Option<Object<'c>> {
        let scrut_obj = self.get_scoped_obj_noretain(&scrut.name);

        let current_func = self.current_function();
        let cont_bb = if tail {
            None
        } else {
            Some(self.context.append_basic_block(current_func, "match_cont"))
        };

        // A basic block per arm, and the (tag, block) cases for the switch (all arms but the last).
        let mut arm_bbs = vec![];
        for (i, _arm) in arms.iter().enumerate() {
            arm_bbs.push(
                self.context
                    .append_basic_block(current_func, &format!("case_{}", i)),
            );
        }
        let else_bb = *arm_bbs.last().expect("a match has at least one arm");
        let mut cases: Vec<(IntValue<'c>, BasicBlock<'c>)> = vec![];
        for (i, arm) in arms.iter().enumerate().take(arms.len() - 1) {
            let tag = arm
                .tag
                .expect("a non-final match arm must be a variant arm");
            let case_tag = union_tag_value(self.context, tag);
            cases.push((case_tag, arm_bbs[i]));
        }
        if cases.is_empty() {
            // The only arm takes every value of the scrutinee: it is either a catch-all, or the one
            // variant of its union. A variant arm standing alone over a multi-variant union would
            // bind the payload of whichever variant is actually there.
            assert!(
                arms[0].tag.is_none() || scrut_obj.ty.field_types(self.type_env()).len() == 1,
                "a match with one variant arm must be over a single-variant union"
            );
            self.builder().build_unconditional_branch(else_bb).unwrap();
        } else {
            let scrut_tag = ObjectFieldType::get_union_tag(self, &scrut_obj);
            self.builder()
                .build_switch(scrut_tag, else_bb, &cases)
                .unwrap();
        }

        // Implement each arm.
        let mut incomings: Vec<(Object<'c>, BasicBlock<'c>)> = vec![];
        for (i, arm) in arms.iter().enumerate() {
            self.builder().position_at_end(arm_bbs[i]);

            // Bind the variable the arm binds: a variant arm moves the variant's value out of the
            // scrutinee, and a catch-all arm binds the whole scrutinee. The move counts no
            // reference, which is correct for an unboxed scrutinee alone.
            assert_eq!(
                arm.binder.is_some(),
                !scrut.ty.is_box(self.type_env()),
                "an arm of the match on `{}`, of type `{}`, binds a variable over a boxed \
                 scrutinee, or none over an unboxed one",
                scrut.name.to_string(),
                scrut.ty.to_string()
            );
            if let Some(binder) = &arm.binder {
                let scrut_obj = self.get_scoped_obj_noretain(&scrut.name);
                let payload_obj = match arm.tag {
                    Some(_) => ObjectFieldType::get_union_value_noretain_norelease(
                        self, scrut_obj, &binder.ty,
                    ),
                    None => scrut_obj,
                };
                self.scope_push(&binder.name, &payload_obj);
                self.emit_debug_local_variable(binder, &payload_obj);
            }

            let arm_obj = self.eval_rc_expr(&arm.body, tail, func_vals);
            if let Some(binder) = &arm.binder {
                self.scope_pop(&binder.name);
            }

            // A non-tail arm that produced a value branches to the merge block and feeds the phi. An
            // arm that returned (tail) yields `None` and contributes nothing; a diverging arm feeds
            // the phi a poison value from its unreachable block.
            if let Some(arm_obj) = arm_obj {
                let arm_end_bb = self.builder().get_insert_block().unwrap();
                incomings.push((arm_obj, arm_end_bb));
                self.builder()
                    .build_unconditional_branch(
                        cont_bb.expect("a non-tail match has a merge block"),
                    )
                    .unwrap();
            }
        }

        if tail {
            return None;
        }
        let cont_bb = cont_bb.expect("a non-tail match has a merge block");
        self.builder().position_at_end(cont_bb);
        // Every arm of a non-tail match yields a value, a diverging one included.
        assert!(
            !incomings.is_empty(),
            "a non-tail match has no arm that reaches its merge block"
        );
        let merged = if incomings.len() == 1 {
            incomings.into_iter().next().unwrap().0
        } else {
            self.build_object_phi(&incomings, "match_phi")
        };
        // Every arm produces a value of the match's declared result type, so the merge does too.
        // Checked under develop mode (the unit tests).
        if self.config.develop_mode {
            assert_eq!(
                merged.ty, result.ty,
                "a match's merged value has its result type"
            );
        }
        Some(merged)
    }

    /// Implement the parts of a global this unit holds: `InitValue#<name>`, which evaluates the
    /// initializer and marks the value and its reachable graph global; the storage the value is
    /// kept in and the flag saying it has been computed; and the accessor, which calls the
    /// initializer once and stores what it returns, then loads the storage on every read.
    ///
    /// A unit generates the initializer where it computes the value, the storage and the flag where
    /// it keeps it, and the accessor where it reads it — which is where it keeps the value, and
    /// where it reads the value another unit keeps and publishes. Whatever it does not generate it
    /// declares. Where threads have flags of their own
    /// (`Configuration::has_thread_local_init_flags`), the unit defines the thread-local flag its
    /// accessor tests beside that accessor.
    fn implement_rc_global(
        &mut self,
        global_init: &RcGlobalInit,
        func_vals: &Map<FuncRef, FunctionValue<'c>>,
    ) {
        let obj_embed_ty = global_init.ty.get_embedded_type(self);

        // The unit keeping the value defines the storage and the flag; a unit reading a value
        // another keeps declares them. The two reach one storage, so the value is computed once
        // however many units read it.
        let shared = self.shared_globals.contains(&global_init.symbol);
        // A unit keeping the value it alone reads reads it through an accessor of its own, and one
        // computing a value another unit keeps has no read to serve.
        let reads_the_value = global_init.serves_reads(shared);

        // The value is computed by a function of its own.
        //
        // Reading the global tests the initialization flag and loads the storage, and a reader
        // holding those two lifts them out of a loop that reads the global — the global becomes a
        // pointer in a register. A reader holds them by taking the accessor, and takes the accessor
        // when it is small; `keep_initializers_out_of_shared_accessors` says which globals keep it
        // so.
        //
        // The initializer is internal to the unit that computes the value where that unit is also
        // the only one reading it; every other unit computing one publishes the function, since the
        // accessor calling it is in another unit.
        let init_value_fn = self.module.add_function(
            &format!("InitValue#{}", object_file_symbol_name(&global_init.symbol)),
            BasicType::fn_type(&obj_embed_ty, &[], false),
            Some(
                if global_init.owns_initializer && global_init.owns_storage && !shared {
                    Linkage::Internal
                } else {
                    Linkage::External
                },
            ),
        );

        // Evaluate the initializer and mark it global. A unit reading a value another computes
        // calls the function that unit publishes, which it has declared above.
        if global_init.owns_initializer {
            // Name the accessor on the initializer, for `keep_initializers_out_of_shared_accessors`
            // to read the pair back off the module once every reader of the global is in it. The
            // two are in one module only where this unit reads the value it computes.
            if reads_the_value {
                init_value_fn.add_attribute(
                    AttributeLoc::Function,
                    self.context.create_string_attribute(
                        GLOBAL_ACCESSOR_ATTRIBUTE,
                        &global_accessor_name(&global_init.symbol),
                    ),
                );
            }
            let _builder_guard = self.push_builder();
            let init_bb = self.context.append_basic_block(init_value_fn, "init_bb");
            self.builder().position_at_end(init_bb);
            let _di_guard =
                self.push_debug_subprogram(init_value_fn, global_init.init.source.clone());
            let _scope_guard = self.push_scope();
            let obj = self
                .eval_rc_expr(&global_init.init, false, func_vals)
                .expect("an expression evaluated outside tail position yields a value");
            self.mark_global(obj.clone());
            let obj_val = obj.value(self);
            self.builder().build_return(Some(&obj_val)).unwrap();
            self.set_debug_location(None);
        }

        if !reads_the_value {
            return;
        }
        let acc_fn_name = global_accessor_name(&global_init.symbol);
        // The accessor is already declared when a function body generated before this point reads
        // the global, and is declared here when none does.
        let acc_fn = match self.module.get_function(&acc_fn_name) {
            Some(acc_fn) => acc_fn,
            None => self
                .declare_program_global(&global_init.symbol)
                .expect("a global initializer's symbol is a global of the program"),
        };

        // The linkage the unit owning the storage publishes it under, and `None` where another unit
        // owns it.
        let owned_linkage = global_init.owns_storage.then(|| {
            if shared {
                Linkage::External
            } else {
                Linkage::Internal
            }
        });

        // The storage for the initialized value, and the call-once flag.
        let global_var_ptr = self
            .add_global_variable(
                &format!("GlobalVar#{}", object_file_symbol_name(&global_init.symbol)),
                obj_embed_ty,
                obj_embed_ty.const_zero(),
                owned_linkage,
            )
            .as_pointer_value();

        let flag_ty = init_flag_type(self.context);
        let init_flag_ptr = self
            .add_init_flag("InitFlag", &global_init.symbol, owned_linkage)
            .as_pointer_value();

        let _builder_guard = self.push_builder();
        let entry_bb = self.context.append_basic_block(acc_fn, "entry");
        self.builder().position_at_end(entry_bb);
        let _di_scope_guard = self.push_debug_subprogram(acc_fn, global_init.init.source.clone());

        // Compute and store the value on the program's first access alone.
        //
        // The flag tested here decides whether LLVM can lift a read out of a loop. A flag each
        // thread has for itself is read and written with no ordering, so LLVM can lift its test. The
        // thread sets it after its own call of `fixruntime_run_once` has returned, and by then the
        // value the initializing thread stored is visible to it. Where a `--threaded` build has no
        // such flag, it reads the flag the threads share with acquire ordering, so that a thread
        // finding the flag set also finds the value. LLVM moves no acquire load out of a loop.
        let thread_flag_ptr = self
            .config
            .has_thread_local_init_flags()
            .then(|| self.add_thread_local_init_flag(&global_init.symbol));
        let (tested_flag_ptr, ordering) = match thread_flag_ptr {
            Some(thread_flag_ptr) => (thread_flag_ptr, None),
            None => (
                init_flag_ptr,
                self.config.threaded.then_some(AtomicOrdering::Acquire),
            ),
        };
        let flag = self
            .build_load_ordered(
                MemoryRegion::Data,
                flag_ty,
                tested_flag_ptr,
                ordering,
                "load_init_flag",
            )
            .into_int_value();
        let is_not_initialized = self
            .builder()
            .build_int_compare(
                IntPredicate::NE,
                flag,
                flag_ty.const_int(INIT_FLAG_INITIALIZED, false),
                "is_not_initialized",
            )
            .unwrap();
        let init_bb = self.context.append_basic_block(acc_fn, "not_initialized");
        let end_bb = self.context.append_basic_block(acc_fn, "initialized");
        let branch = self
            .builder()
            .build_conditional_branch(is_not_initialized, init_bb, end_bb)
            .unwrap();

        // The flag is unset on the first access alone, or, where each thread has a flag of its own,
        // on the first access each thread makes from this unit. Saying so keeps the initialization
        // away from the reads a program spends its time on.
        let i32_ty = self.context.i32_type();
        let weights = self.context.metadata_node(&[
            self.context.metadata_string("branch_weights").into(),
            i32_ty.const_int(1, false).into(),
            i32_ty.const_int(Self::READS_PER_UNSET_FLAG, false).into(),
        ]);
        branch
            .set_metadata(weights, self.context.get_kind_id("prof"))
            .unwrap();

        self.builder().position_at_end(init_bb);
        if !self.config.threaded {
            assert!(
                thread_flag_ptr.is_none(),
                "a single-threaded build tests a thread-local flag for `{}`, which nothing here sets",
                global_init.symbol.to_string()
            );
            // Both stores stay here, so that every write to the storage and to the flag is in
            // front of a reader. That is what the lifting rests on: a reader that could not see
            // them would have to assume the call above writes them, and read both again on every
            // turn of its loop.
            self.store_init_value(init_value_fn, global_var_ptr);
            self.build_store(
                MemoryRegion::Data,
                init_flag_ptr,
                flag_ty.const_int(INIT_FLAG_INITIALIZED, false),
            );
        } else {
            // `fixruntime_run_once` takes a function of no arguments and no result, so the store
            // happens inside that function.
            let once_fn = self.module.add_function(
                &format!("InitOnce#{}", object_file_symbol_name(&global_init.symbol)),
                self.context.void_type().fn_type(&[], false),
                Some(Linkage::Internal),
            );
            {
                let _builder_guard = self.push_builder();
                let once_bb = self.context.append_basic_block(once_fn, "entry");
                self.builder().position_at_end(once_bb);
                let _di_guard =
                    self.push_debug_subprogram(once_fn, global_init.init.source.clone());
                self.store_init_value(init_value_fn, global_var_ptr);
                self.builder().build_return(None).unwrap();
                self.set_debug_location(None);
            }
            self.call_runtime(
                RUNTIME_RUN_ONCE,
                &[
                    init_flag_ptr.into(),
                    once_fn.as_global_value().as_pointer_value().into(),
                ],
            );
            if let Some(thread_flag_ptr) = thread_flag_ptr {
                self.build_store(
                    MemoryRegion::Data,
                    thread_flag_ptr,
                    flag_ty.const_int(INIT_FLAG_INITIALIZED, false),
                );
            }
        }
        self.builder().build_unconditional_branch(end_bb).unwrap();

        // Return the stored value.
        self.builder().position_at_end(end_bb);
        let value = self.build_load(
            MemoryRegion::Data,
            obj_embed_ty,
            global_var_ptr,
            "load_global_var",
        );
        if self.sizeof(&value.get_type()) == 0 {
            self.builder().build_return(None).unwrap();
        } else {
            self.builder().build_return(Some(&value)).unwrap();
        }
    }

    /// The thread-local flag saying whether the running thread has found the global `symbol`
    /// initialized in this unit. It is internal to the unit, so the unit's accesses to it are all
    /// LLVM has to consider.
    ///
    /// The flag is in the executable's own thread-local storage
    /// (`Configuration::has_thread_local_init_flags`), which the local-exec model reaches without a
    /// call.
    fn add_thread_local_init_flag(&self, symbol: &FullName) -> PointerValue<'c> {
        let flag = self.add_init_flag("ThreadInitFlag", symbol, Some(Linkage::Internal));
        flag.set_thread_local_mode(Some(ThreadLocalMode::LocalExecTLSModel));
        flag.as_pointer_value()
    }

    /// The initialization flag of the global `symbol`, named `<prefix>#<symbol>` and starting as
    /// `INIT_FLAG_UNINITIALIZED`.
    ///
    /// # Arguments
    /// * `owned_linkage` — the linkage the flag is defined under in the unit owning it; `None` in a
    ///   unit that declares the flag another unit defines.
    fn add_init_flag(
        &self,
        prefix: &str,
        symbol: &FullName,
        owned_linkage: Option<Linkage>,
    ) -> GlobalValue<'c> {
        let flag_ty = init_flag_type(self.context);
        self.add_global_variable(
            &format!("{}#{}", prefix, object_file_symbol_name(symbol)),
            flag_ty.into(),
            flag_ty.const_int(INIT_FLAG_UNINITIALIZED, false).into(),
            owned_linkage,
        )
    }

    /// The module-level variable `name`, of type `ty`, holding one part of a global: the value
    /// itself, or the flag saying the value has been computed.
    ///
    /// `owned_linkage` is the linkage the unit owning the storage publishes the variable under. It
    /// is `None` in a unit that does not own it, which declares the variable alone and leaves the
    /// linker to bind it to the definition the owning unit carries.
    fn add_global_variable(
        &self,
        name: &str,
        ty: BasicTypeEnum<'c>,
        initial_value: BasicValueEnum<'c>,
        owned_linkage: Option<Linkage>,
    ) -> GlobalValue<'c> {
        let variable = self.module.add_global(ty, None, name);
        match owned_linkage {
            Some(linkage) => {
                variable.set_initializer(&initial_value);
                variable.set_linkage(linkage);
            }
            None => variable.set_linkage(Linkage::External),
        }
        variable
    }
}

/// Whether the continuation `k` carries `x` to the terminator only by move-renames — i.e. the
/// binding of `x` is in tail position.
fn carries_var_to_return(k: &RcExprNode, x: &FullName) -> bool {
    match k.expr.as_ref() {
        RcExpr::Ret(r) => r.name == *x,
        RcExpr::Let(y, RcRhs::Var(x2), k2) => x2.name == *x && carries_var_to_return(k2, &y.name),
        _ => false,
    }
}

/// The name of the accessor of the global an initializer function computes, recorded on the
/// initializer as a string attribute so that `keep_initializers_out_of_shared_accessors` finds the
/// pair by reading the module.
const GLOBAL_ACCESSOR_ATTRIBUTE: &str = "fix-global-accessor";

/// Keep each global's initializer out of the accessor that more than one reader takes.
///
/// The accessor is the initializer's only caller, so an inliner folds the initializer straight back
/// into it and the accessor grows to the size of the initializer. An inlining decided by size then
/// leaves the accessor a call at each reader — one per read, with the flag test and the load stuck
/// in the loop behind it.
///
/// A global with one reader keeps its initializer where it is. That initializer has one place to be
/// either way, and the place that costs nothing is the one the reader can see: what the initializer
/// knows — the length of an array, the shape of a structure — reaches the code that reads the
/// global, where it takes bounds checks out of loops.
///
/// Call this on the module the LLVM optimization pipeline is about to run over, once it holds every
/// reader of every global it defines — the last of them are the exported C functions and the
/// program's entry point, which `build_object_files` implements after the unit's own code. A reader
/// counted short leaves the initializer in an accessor that its readers then pay a call for.
///
/// A `--threaded` build reaches its initializer through `fixruntime_run_once`, so the initializer
/// stays out of the accessor whatever its size, and the attribute decides nothing.
pub(crate) fn keep_initializers_out_of_shared_accessors(module: &Module, config: &Configuration) {
    let noinline = module
        .get_context()
        .create_enum_attribute(enum_attribute_kind_id("noinline"), 0);
    for init_value in module_functions(module) {
        let Some(attribute) =
            init_value.get_string_attribute(AttributeLoc::Function, GLOBAL_ACCESSOR_ATTRIBUTE)
        else {
            continue;
        };
        let accessor_name = attribute.get_string_value().to_string_lossy().to_string();
        init_value.remove_string_attribute(AttributeLoc::Function, GLOBAL_ACCESSOR_ATTRIBUTE);

        let accessor = module.get_function(&accessor_name).unwrap_or_else(|| {
            panic!(
                "the accessor `{}` of a global whose initializer is in the module is missing from it",
                accessor_name
            )
        });
        let accessor = accessor.as_global_value();
        let Some(first_use) = accessor.get_first_use() else {
            continue;
        };
        if first_use.get_next_use().is_none() {
            continue;
        }
        if !config.threaded {
            init_value.add_attribute(AttributeLoc::Function, noinline);
        }
    }
}
