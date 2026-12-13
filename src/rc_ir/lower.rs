//! Lowering from the typed AST to the RC IR.
//!
//! This is the structural pass: it produces the RC IR skeleton — an A-normal form
//! with fresh, globally-unique names, every lambda lifted to a top-level function, `If` and union
//! patterns desugared to `Match`, and struct/tuple `let`-patterns desugared to a `DestructureUnboxed` node
//! over an unboxed container and to field getters over a boxed one.
//! Every argument is owned and there are NO explicit `Retain`/`Release` nodes yet; reference-counting
//! insertion is a separate backward pass. The reference-counting effect already present is the
//! retain of a value read out of a boxed container by a getter, a payload read or a capture read.

use crate::ast::builtin_op::BuiltinOpExpr;
use crate::ast::expr::{Expr, ExprNode, FieldSrc, Var};
use crate::ast::name::{FullName, Name};
use crate::ast::pattern::{Pattern, PatternNode};
use crate::ast::program::Symbol;
use crate::ast::type_env::TypeEnv;
use crate::ast::types::{TyCon, TypeNode};
use crate::constants::{BOOL_FALSE_TAG, BOOL_TRUE_TAG, CAP_NAME};
use crate::fixstd::builtin::{
    make_dynamic_object_ty, ArrayLitOp, CaptureProjectOp, FFICallOp, MakeStructOp,
    NoStorageValueOp, StructGetOp, UnionAsOp,
};
use crate::hash::md5_hex;
use crate::misc::{grow_stack, Map, Set};
use crate::object::occupies_no_storage;
use crate::parse::sourcefile::Span;
use crate::rc_ir::ast::{
    FuncRef, MatchArm, RcExpr, RcExprNode, RcFunc, RcGlobalInit, RcProgram, RcRhs, RcState, RcVar,
};
use std::mem;
use std::sync::Arc;

/// A binding accumulated during A-normalization, together with the source it comes from. Once the
/// expression it belongs to is lowered, `fold_bindings` turns each into the RC IR node of the same
/// name.
enum PendingBinding {
    /// `let var = rhs`, binding one variable to the value of a compound expression.
    Let(RcVar, RcRhs, Option<Span>),
    /// A struct/tuple destructure of the first variable, binding field `index` to `var` for each
    /// `(index, var)`.
    DestructureUnboxed(RcVar, Vec<(usize, RcVar)>, Option<Span>),
    /// The variable forced for its effect and discarded.
    Eval(RcVar, Option<Span>),
}

/// The result of lowering one AST symbol.
enum LoweredSymbol {
    /// A symbol of func type, which becomes a top-level function under the symbol's own name.
    Func(RcFunc),
    /// A symbol of any other type, which becomes a global value computed by its initializer.
    Global(RcGlobalInit),
}

/// Lower `symbols` to an `RcProgram`. Symbols reference one another by name, so the set need not be
/// closed; passing a subset lowers just those. `global_types` types a global referenced as an LLVM
/// operand, so it must cover every symbol any lowered function might reference, whether or not
/// `symbols` holds it (`Program::global_types`). `roots` names what code generation reaches the
/// lowered program from outside it; it becomes `RcProgram::roots`, and the build driver takes it
/// from `Program::root_value_names`.
pub fn lower_program(
    type_env: &TypeEnv,
    symbols: &[Symbol],
    global_types: &Map<FullName, Arc<TypeNode>>,
    roots: Set<FullName>,
) -> RcProgram {
    let mut lowerer = Lowerer::new(type_env, global_types);
    let mut globals = vec![];
    for sym in symbols {
        match lowerer.lower_symbol(sym) {
            LoweredSymbol::Func(f) => {
                let name = f.name.clone();
                // A second function of the same name would replace the first, leaving every call to
                // it running the other one's body.
                let previous = lowerer.funcs.insert(name.clone(), f);
                assert!(
                    previous.is_none(),
                    "two RC IR functions are named `{}`",
                    name.name.to_string()
                );
            }
            LoweredSymbol::Global(g) => globals.push(g),
        }
    }
    let funcs = mem::take(&mut lowerer.funcs);
    RcProgram {
        funcs,
        globals,
        roots,
        retains_sunk: false,
    }
}

/// How many hexadecimal characters of a symbol's digest tag the local names minted for it.
///
/// The tag is what makes the names of two symbols differ, so two symbols sharing one would put
/// their local names in one space. Sixteen characters are sixty-four bits: a program of a million
/// symbols shares a tag with probability under 3e-8, while eight characters would share one at
/// around a hundred thousand symbols.
const SYMBOL_TAG_LENGTH: usize = 16;

/// The lowering context: a fresh-name counter, the accumulated top-level functions, and the scope
/// mapping each AST local name to the RC IR variable currently bound to it. Because a fresh
/// globally-unique name is minted at every binding, the scope resolves shadowing and the resulting
/// names need no scope tracking downstream.
struct Lowerer<'a> {
    /// The type definitions, for resolving a value's type to its layout and boxedness.
    type_env: &'a TypeEnv,
    /// The source of the number that makes each minted local name unique within the symbol being
    /// lowered. It restarts at each symbol, and `symbol_tag` is what makes the names of two symbols
    /// differ.
    fresh_counter: u64,
    /// The digest of the name of the symbol being lowered, carried by every local name minted for
    /// it so that no two symbols mint the same name.
    ///
    /// A counter running across the whole program would give uniqueness too, and would move every
    /// name minted after a symbol that an edit adds. A compilation unit is named by the code it
    /// generates (`divide_program::generated_code_hash`), so a name that moves regenerates a unit
    /// whose code the edit does not otherwise reach.
    symbol_tag: String,
    /// The top-level functions lowered so far, the lifted lambda bodies among them.
    funcs: Map<FuncRef, RcFunc>,
    /// A shadow stack per AST name; the last entry is the current binding.
    scope: Map<FullName, Vec<RcVar>>,
    /// The type of each top-level symbol of the program, to type a global referenced as an LLVM
    /// operand.
    global_types: &'a Map<FullName, Arc<TypeNode>>,
    /// The top-level symbol currently being lowered: each lifted lambda is named
    /// `<symbol>::closure{N}` so it carries its source module, like a top-level function's name.
    current_symbol: Option<FullName>,
    /// The `N` of the next `<symbol>::closure{N}`, restarted for each top-level symbol.
    closure_counter: u64,
}

impl<'a> Lowerer<'a> {
    /// A context with nothing lowered yet: an empty scope, no functions, and the fresh-name counter
    /// at its start.
    fn new(type_env: &'a TypeEnv, global_types: &'a Map<FullName, Arc<TypeNode>>) -> Self {
        Lowerer {
            type_env,
            fresh_counter: 0,
            symbol_tag: String::new(),
            funcs: Map::default(),
            scope: Map::default(),
            global_types,
            current_symbol: None,
            closure_counter: 0,
        }
    }

    // --- fresh names ---

    /// A variable named `<hint>#<symbol tag><n>`, which no other minted name carries, so the name
    /// alone identifies the binding wherever the program reads it. `rename::copy_suffix` relies on
    /// this shape to keep the names in copied code apart from these.
    ///
    /// # Arguments
    /// * `hint` — the readable part of the name, shown in an RC IR dump.
    /// * `source` — where the value the variable holds is written, for diagnostics and debug info.
    fn fresh_var(&mut self, hint: &str, ty: Arc<TypeNode>, source: Option<Span>) -> RcVar {
        self.fresh_counter += 1;
        let name = FullName::local(&format!(
            "{}#{}{}",
            hint, self.symbol_tag, self.fresh_counter
        ));
        RcVar {
            name,
            ty,
            source,
            debug_name: None,
            skip_null_check: false,
        }
    }

    /// Name a lifted lambda `<current top-level symbol>::closure{N}`, so its name carries the source
    /// module (matching how a top-level function's name does) and a debugger shows a meaningful name.
    fn fresh_closure_ref(&mut self) -> FuncRef {
        let ns = self
            .current_symbol
            .as_ref()
            .expect("a lambda is lowered while a top-level symbol is being lowered")
            .to_namespace();
        // The namespace is built from a symbol name, whose components come from module and namespace
        // declarations, so `<symbol>::closure#N` names no source-level value.
        let name = FullName::new(&ns, &format!("closure#{}", self.closure_counter));
        self.closure_counter += 1;
        FuncRef { name }
    }

    // --- environment ---

    /// Make `var` what `ast_name` resolves to, over whatever it resolved to before; the covered
    /// binding comes back when `unbind` closes this one.
    fn bind(&mut self, ast_name: &FullName, var: RcVar) {
        self.scope
            .entry(ast_name.clone())
            .or_insert_with(Vec::new)
            .push(var);
    }

    /// Close the innermost binding of `ast_name`, uncovering the binding it shadowed.
    fn unbind(&mut self, ast_name: &FullName) {
        // Every `unbind` closes a `bind`, so both the name and a binding for it are there. An unbind
        // with nothing to undo means the two have gone out of step, and every later `resolve` in the
        // enclosing scope reads a scope that no longer describes the program.
        let stack = self.scope.get_mut(ast_name).unwrap_or_else(|| {
            unreachable!(
                "unbinding `{}`, which was never bound",
                ast_name.to_string()
            )
        });
        stack.pop().unwrap_or_else(|| {
            unreachable!(
                "unbinding `{}`, whose binding stack is empty",
                ast_name.to_string()
            )
        });
    }

    /// The RC IR variable `ast_name` is currently bound to.
    ///
    /// # Returns
    /// `None` for a name the scope holds no binding for; such a name is a top-level symbol.
    fn resolve(&self, ast_name: &FullName) -> Option<RcVar> {
        self.scope
            .get(ast_name)
            .and_then(|stack| stack.last())
            .cloned()
    }

    // --- building the continuation-nested body ---

    /// Fold accumulated bindings into the nested continuation chain ending in `terminal`.
    fn fold_bindings(bindings: Vec<PendingBinding>, terminal: RcExprNode) -> RcExprNode {
        bindings
            .into_iter()
            .rev()
            .fold(terminal, |cont, binding| match binding {
                PendingBinding::Let(var, rhs, source) => {
                    RcExprNode::new(RcExpr::Let(var, rhs, cont), source)
                }
                PendingBinding::DestructureUnboxed(container, fields, source) => {
                    RcExprNode::new(RcExpr::DestructureUnboxed(container, fields, cont), source)
                }
                PendingBinding::Eval(var, source) => {
                    RcExprNode::new(RcExpr::Eval(var, cont), source)
                }
            })
    }

    /// The `Ret` terminating a body with the value of `var`, placed at the source the variable came
    /// from, so a return is shown at the value it returns.
    fn ret_node(var: RcVar) -> RcExprNode {
        let source = var.source.clone();
        RcExprNode::new(RcExpr::Ret(var), source)
    }

    // --- symbols ---

    /// Lower one instantiated symbol: a func symbol becomes a top-level function under the
    /// symbol's own name, and a symbol of any other type becomes the initializer of a global value.
    /// The counters naming the lambdas lifted out and the local variables minted restart here, so
    /// both are numbered within the symbol they were written in.
    fn lower_symbol(&mut self, sym: &Symbol) -> LoweredSymbol {
        self.current_symbol = Some(sym.name.clone());
        self.closure_counter = 0;
        self.fresh_counter = 0;
        self.symbol_tag = md5_hex(&sym.name.to_string())[..SYMBOL_TAG_LENGTH].to_string();
        let expr = sym.expr.as_ref().expect("symbol has no expression");
        if sym.ty.is_func() {
            // A func symbol is a top-level function whose expression is a (possibly multi-param)
            // lambda.
            let expr = expr.set_type(sym.ty.clone());
            let func_ref = FuncRef {
                name: sym.name.clone(),
            };
            LoweredSymbol::Func(self.lower_lambda_as_function(
                &expr,
                func_ref,
                vec![],
                vec![],
                sym.inline_into_callers,
            ))
        } else {
            // A non-func symbol is a global value; lower its initializer.
            let init = self.lower_body(expr);
            LoweredSymbol::Global(RcGlobalInit {
                symbol: sym.name.clone(),
                ty: sym.ty.clone(),
                init,
                owns_initializer: true,
                owns_storage: true,
            })
        }
    }

    /// Lower an expression as a complete body: its bindings followed by a `Ret` of its value.
    fn lower_body(&mut self, expr: &ExprNode) -> RcExprNode {
        let mut bindings = vec![];
        let v = self.lower_to_var(expr, &mut bindings);
        Self::fold_bindings(bindings, Self::ret_node(v))
    }

    /// Lower a lambda into a top-level function. `inline_into_callers` says whether the back end is
    /// asked to inline every call of the function. The body is lowered under a fresh environment
    /// holding only the parameters, the projected captures and the remade ones.
    ///
    /// # Arguments
    /// * `captures` — the values the closure stores, already resolved to the enclosing RC IR
    ///   variables, in the order it stores them. For a func, which captures nothing, it is empty.
    /// * `remade` — the captured names the closure leaves out, with the type each was captured at.
    ///   The body reads them like any other captured name, so each is bound here to a value made on
    ///   the spot; `lower_lam` says which names these are and why one made here is the value that
    ///   was left out.
    fn lower_lambda_as_function(
        &mut self,
        lam: &ExprNode,
        func_ref: FuncRef,
        captures: Vec<(FullName, RcVar)>,
        remade: Vec<(FullName, Arc<TypeNode>)>,
        inline_into_callers: bool,
    ) -> RcFunc {
        let lam_ty = lam.type_.clone().unwrap();
        let (params, body) = lam.destructure_lam();
        let src_tys = lam_ty.get_lambda_srcs();
        assert_eq!(params.len(), src_tys.len());

        let saved_scope = mem::take(&mut self.scope);

        let mut param_vars = vec![];
        for (p, ty) in params.iter().zip(src_tys.iter()) {
            let param_var = self.fresh_var(&p.name.name, ty.clone(), None);
            self.bind(&p.name, param_var.clone());
            param_vars.push(param_var);
        }

        let mut bindings = vec![];
        let capture = if lam_ty.is_arrow() {
            let mut capture_var = self.fresh_var("cap", make_dynamic_object_ty(), None);
            // A non-empty capture is a real allocation, so the capture object is non-null; an empty
            // capture is the null pointer. Recording this lets the capture's release skip the null
            // check. Set it before any clone so it propagates.
            capture_var.skip_null_check = !captures.is_empty();
            // Bind the capture object under the implicit name `#CAP` too, so a builtin op that
            // reads the raw capture object by that name (the `fix` combinator's `FixCombinatorOp`)
            // resolves to it.
            self.bind(&FullName::local(CAP_NAME), capture_var.clone());
            let capture_tys: Vec<Arc<TypeNode>> =
                captures.iter().map(|(_, v)| v.ty.clone()).collect();
            for (i, (ast_name, _)) in captures.iter().enumerate() {
                let op = Box::new(CaptureProjectOp {
                    assumed_state: RcState::Unknown,
                    cap_name: capture_var.name.clone(),
                    cap_idx: i,
                    cap_tys: capture_tys.clone(),
                });
                let mut proj = self.fresh_var(&ast_name.name, capture_tys[i].clone(), None);
                proj.debug_name = Some(ast_name.to_string());
                bindings.push(PendingBinding::Let(
                    proj.clone(),
                    RcRhs::Builtin(op, vec![capture_var.clone()]),
                    None,
                ));
                self.bind(ast_name, proj);
            }
            Some(capture_var)
        } else {
            assert!(
                captures.is_empty() && remade.is_empty(),
                "a func cannot have captures"
            );
            None
        };

        // A capture whose type occupies no storage is left out of the closure, so the value it
        // stood for is made here. Such a value carries no information, which is what makes the one
        // made here the value that was left out; `lower_lam` is where that is decided.
        for (ast_name, ty) in &remade {
            let mut made = self.fresh_var(&ast_name.name, ty.clone(), None);
            made.debug_name = Some(ast_name.to_string());
            bindings.push(PendingBinding::Let(
                made.clone(),
                RcRhs::Builtin(Box::new(NoStorageValueOp {}), vec![]),
                None,
            ));
            self.bind(ast_name, made);
        }

        let ret_var = self.lower_to_var(&body, &mut bindings);
        let body_expr = Self::fold_bindings(bindings, Self::ret_node(ret_var));

        self.scope = saved_scope;

        RcFunc {
            name: func_ref,
            fn_ty: lam_ty.clone(),
            params: param_vars,
            capture,
            ret_ty: lam_ty.get_lambda_dst(),
            body: body_expr,
            source: lam.source.clone(),
            borrowed_units: Set::default(),
            inline_into_callers,
        }
    }

    // --- expressions (A-normalization: lower to an atom, appending bindings) ---

    /// Lower `expr` to the single variable holding its value, appending to `bindings` everything
    /// that must be evaluated to reach it. An expression that is already an atom — a local variable,
    /// a global name — becomes that atom and appends nothing.
    fn lower_to_var(&mut self, expr: &ExprNode, bindings: &mut Vec<PendingBinding>) -> RcVar {
        // A deeply nested expression recurses deeply here (as it does in RC insertion and code
        // generation); grow the stack on demand so a large program does not overflow it.
        grow_stack(|| self.lower_to_var_inner(expr, bindings))
    }

    /// Lower `expr` by its form, with the stack already grown for the recursion this enters.
    fn lower_to_var_inner(&mut self, expr: &ExprNode, bindings: &mut Vec<PendingBinding>) -> RcVar {
        let ty = expr.type_.clone().unwrap();
        let source = expr.source.clone();
        match expr.expr.as_ref() {
            Expr::Var(v) => self.lower_var(v, &ty, &source),
            Expr::Builtin(builtin) => self.lower_builtin(builtin, ty, source, bindings),
            Expr::App(fun, args) => self.lower_app(fun, args, ty, source, bindings),
            Expr::Lam(_, _) => self.lower_lam(expr, ty, source, bindings),
            Expr::Let(pat, bound, val) => self.lower_let(pat, bound, val, bindings),
            Expr::If(c, t, e) => self.lower_if(c, t, e, ty, source, bindings),
            Expr::Match(cond, arms) => self.lower_match(cond, arms, ty, source, bindings),
            Expr::TyAnno(_, _) => unreachable!(
                "instantiation removes the type annotations: {}",
                expr.expr.stringify().to_string()
            ),
            Expr::MakeStruct(_, fields) => self.lower_make_struct(fields, ty, source, bindings),
            Expr::ArrayLit(elems) => self.lower_array_lit(elems, ty, source, bindings),
            Expr::FFICall(fun_name, ret_ty, param_tys, is_va, args, is_io) => self.lower_ffi_call(
                fun_name, ret_ty, param_tys, *is_va, args, *is_io, ty, source, bindings,
            ),
            Expr::Eval(side, main) => self.lower_eval(side, main, bindings),
        }
    }

    /// Lower a variable reference to the atom holding its value: a local is the RC IR variable
    /// currently bound to it, and a global is an atom carrying the symbol's name, which code
    /// generation materializes.
    fn lower_var(&mut self, v: &Arc<Var>, ty: &Arc<TypeNode>, source: &Option<Span>) -> RcVar {
        match self.resolve(&v.name) {
            // A local: reuse the variable already bound (it is already an atom).
            Some(var) => var,
            // A global: an atom naming the global, materialized by code generation.
            None => {
                // A local reaching here is a lowering that lost its binding, and the atom it would
                // build carries a local name with nothing bound to it.
                assert!(
                    !v.name.is_local(),
                    "local variable `{}` is not bound during RC IR lowering",
                    v.name.to_string()
                );
                RcVar {
                    name: v.name.clone(),
                    ty: ty.clone(),
                    source: source.clone(),
                    debug_name: None,
                    skip_null_check: false,
                }
            }
        }
    }

    /// Lower a builtin operation: its free variables become its operands, in the fixed order the op
    /// reads them, and the appended binding holds the value the operation produces.
    fn lower_builtin(
        &mut self,
        builtin: &Arc<BuiltinOpExpr>,
        ty: Arc<TypeNode>,
        source: Option<Span>,
        bindings: &mut Vec<PendingBinding>,
    ) -> RcVar {
        let mut op = builtin.op.clone();
        // The op's free variables are its operands, in a fixed order. A local operand reuses the
        // variable already bound to it; an operand that is not a local is a reference to a global
        // value or function, materialized by code generation from its (unchanged) name.
        let operand_vars: Vec<RcVar> = op
            .free_vars()
            .iter()
            .map(|name| match self.resolve(name) {
                Some(var) => var,
                None => {
                    let ty = self.global_types.get(name).cloned().unwrap_or_else(|| {
                        panic!(
                            "the builtin operand `{}` is not bound in scope during RC IR lowering",
                            name.to_string()
                        )
                    });
                    RcVar {
                        name: name.clone(),
                        ty,
                        source: None,
                        debug_name: None,
                        skip_null_check: false,
                    }
                }
            })
            .collect();
        // Rewrite the op's embedded operand names to the fresh local names, so code generation
        // resolves them from scope.
        let slots = op.free_vars_mut();
        // The operands were built from this op's free variables, so the two correspond. Were they to
        // differ, `zip` would leave the operands past the shorter one naming variables that lowering
        // has replaced.
        assert_eq!(
            slots.len(),
            operand_vars.len(),
            "an op's free variables and its lowered operands must correspond"
        );
        for (slot, var) in slots.into_iter().zip(operand_vars.iter()) {
            *slot = var.name.clone();
        }
        let result = self.fresh_var("v", ty, source.clone());
        bindings.push(PendingBinding::Let(
            result.clone(),
            RcRhs::Builtin(op, operand_vars),
            source,
        ));
        result
    }

    /// Append the bindings of a struct pattern over `container`, binding each `(index, var)` of
    /// `named` to that field.
    ///
    /// A boxed container keeps its fields, so each named field is read out of it by a getter
    /// (`StructGetOp`), as `container.@f` is.
    ///
    /// An unboxed container is taken apart by a `DestructureUnboxed`, with every field `named` leaves out
    /// bound to a fresh variable as well, so that the `DestructureUnboxed` names every field. A field of
    /// an unboxed container is a leaf of the container itself, so a field the `DestructureUnboxed` left
    /// out would have no owner. Bound to a variable nothing reads, it is released by a `Release`
    /// node of its own, which cancellation pairs with the retain RC insertion puts before the
    /// `DestructureUnboxed` where the container is used afterwards.
    fn push_struct_pattern_bindings(
        &mut self,
        container: &RcVar,
        mut named: Vec<(usize, RcVar)>,
        source: Option<Span>,
        bindings: &mut Vec<PendingBinding>,
    ) {
        if container.ty.is_box(self.type_env) {
            for (idx, field) in named {
                let read = StructGetOp::of_field(&container.name, idx);
                bindings.push(PendingBinding::Let(
                    field,
                    RcRhs::Builtin(Box::new(read), vec![container.clone()]),
                    source.clone(),
                ));
            }
            return;
        }
        for (idx, field_ty) in container.ty.unpunched_field_types(self.type_env) {
            if !named.iter().any(|(i, _)| *i == idx) {
                named.push((idx, self.fresh_var("field", field_ty, source.clone())));
            }
        }
        named.sort_by_key(|(idx, _)| *idx);
        bindings.push(PendingBinding::DestructureUnboxed(
            container.clone(),
            named,
            source,
        ));
    }

    /// Lower a function application: the callee and then the arguments become variables, and the
    /// appended binding calls the one on the others.
    fn lower_app(
        &mut self,
        fun: &ExprNode,
        args: &[Arc<ExprNode>],
        ty: Arc<TypeNode>,
        source: Option<Span>,
        bindings: &mut Vec<PendingBinding>,
    ) -> RcVar {
        // Evaluation order: the callee first, then the arguments left to right.
        let callee = self.lower_to_var(fun, bindings);
        let arg_vars: Vec<RcVar> = args
            .iter()
            .map(|arg| self.lower_to_var(arg, bindings))
            .collect();
        let result = self.fresh_var("app", ty, source.clone());
        bindings.push(PendingBinding::Let(
            result.clone(),
            RcRhs::App(callee, arg_vars),
            source,
        ));
        result
    }

    /// Lower a lambda written in place to a closure value: its body becomes a top-level function
    /// under a fresh name, and the binding appended builds the closure from that function and the
    /// values it stores, in the order it stores them. Of the values the lambda captures, those the
    /// closure stores are the ones whose type occupies storage.
    fn lower_lam(
        &mut self,
        expr: &ExprNode,
        ty: Arc<TypeNode>,
        source: Option<Span>,
        bindings: &mut Vec<PendingBinding>,
    ) -> RcVar {
        assert!(
            matches!(expr.expr.as_ref(), Expr::Lam(..)),
            "lower_lam received a non-lambda expression"
        );
        // Resolve the captured values from the enclosing scope, in the closure's storage order.
        let captured_names = expr.lambda_cap_names();
        let all_captures: Vec<(FullName, RcVar)> = captured_names
            .iter()
            .map(|n| {
                (
                    n.clone(),
                    self.resolve(n).expect("captured variable not bound"),
                )
            })
            .collect();

        // A value of a type that occupies no storage carries no information, so the closure does not
        // store it: the function the lambda becomes makes one of its own, under the same name. A
        // closure whose captured values are all of such types is then left with no capture at all,
        // and hence with no capture object to allocate.
        let (remade, captures): (Vec<_>, Vec<_>) = all_captures
            .into_iter()
            .partition(|(_, var)| occupies_no_storage(&var.ty, self.type_env));
        // A value occupying no storage holds no boxed value, since a pointer takes storage, so a
        // capture left out here takes no reference-counting unit out of the closure with it.
        for (name, var) in &remade {
            assert!(
                var.ty.is_fully_unboxed(self.type_env),
                "the capture `{}` occupies no storage and holds a boxed value, at type `{}`",
                name.to_string(),
                var.ty.to_string()
            );
        }
        let captured_vars: Vec<RcVar> = captures.iter().map(|(_, var)| var.clone()).collect();
        let remade: Vec<(FullName, Arc<TypeNode>)> = remade
            .into_iter()
            .map(|(name, var)| (name, var.ty.clone()))
            .collect();

        let func_ref = self.fresh_closure_ref();
        // A lambda still written in place is reached through the closure that holds it, so its
        // callers are not known here.
        let rc_func =
            self.lower_lambda_as_function(expr, func_ref.clone(), captures, remade, false);
        let previous = self.funcs.insert(func_ref.clone(), rc_func);
        assert!(
            previous.is_none(),
            "two RC IR functions are named `{}`",
            func_ref.name.name.to_string()
        );

        let result = self.fresh_var("closure", ty, source.clone());
        bindings.push(PendingBinding::Let(
            result.clone(),
            RcRhs::Closure(func_ref, captured_vars),
            source,
        ));
        result
    }

    /// Lower a `let`: the bound expression becomes a variable, the pattern binds that value (a
    /// struct or tuple pattern destructuring it), and the body is lowered under those bindings,
    /// which are closed once it is lowered. The result variable is the body's.
    fn lower_let(
        &mut self,
        pat: &PatternNode,
        bound: &ExprNode,
        val: &ExprNode,
        bindings: &mut Vec<PendingBinding>,
    ) -> RcVar {
        let bound_var = self.lower_to_var(bound, bindings);
        let bound_names = self.destructure_pattern(pat, &bound_var, bindings);
        let result = self.lower_to_var(val, bindings);
        for name in &bound_names {
            self.unbind(name);
        }
        result
    }

    /// Lower an `if` to a match on the two variants of the `Bool` union, the branches becoming its
    /// arms. Each arm's payload holds the variant's unit contents.
    fn lower_if(
        &mut self,
        cond: &ExprNode,
        then_expr: &ExprNode,
        else_expr: &ExprNode,
        ty: Arc<TypeNode>,
        source: Option<Span>,
        bindings: &mut Vec<PendingBinding>,
    ) -> RcVar {
        // Desugar to a match on the Bool union.
        let cond_var = self.lower_to_var(cond, bindings);
        let payload_tys = cond_var.ty.field_types(self.type_env);
        let then_arm = MatchArm {
            tag: Some(BOOL_TRUE_TAG),
            binder: Some(self.fresh_var("unit", payload_tys[BOOL_TRUE_TAG].clone(), None)),
            body: self.lower_body(then_expr),
        };
        let else_arm = MatchArm {
            tag: Some(BOOL_FALSE_TAG),
            binder: Some(self.fresh_var("unit", payload_tys[BOOL_FALSE_TAG].clone(), None)),
            body: self.lower_body(else_expr),
        };
        let result = self.fresh_var("if", ty, source.clone());
        bindings.push(PendingBinding::Let(
            result.clone(),
            RcRhs::Match(cond_var, vec![then_arm, else_arm]),
            source,
        ));
        result
    }

    /// Lower a `match`: the matched value becomes a variable, each arm is lowered against it, and
    /// the appended binding selects one arm on that value. The result variable holds the value of
    /// whichever arm is taken.
    fn lower_match(
        &mut self,
        cond: &ExprNode,
        arms: &[(Arc<PatternNode>, Arc<ExprNode>)],
        ty: Arc<TypeNode>,
        source: Option<Span>,
        bindings: &mut Vec<PendingBinding>,
    ) -> RcVar {
        let cond_var = self.lower_to_var(cond, bindings);
        let rc_arms: Vec<MatchArm> = arms
            .iter()
            .map(|(pat, body)| self.lower_match_arm(&cond_var, pat, body))
            .collect();
        let result = self.fresh_var("match", ty, source.clone());
        bindings.push(PendingBinding::Let(
            result.clone(),
            RcRhs::Match(cond_var, rc_arms),
            source,
        ));
        result
    }

    /// Lower one arm of a match on `scrutinee`. A union pattern gives an arm the variant's tag
    /// selects. Over an unboxed union the arm binds the payload, moved out of the scrutinee; over a
    /// boxed union the arm's body opens by reading the payload out of the scrutinee with a
    /// `UnionAsOp`, which borrows it. A variable or struct pattern gives the default arm, taken for
    /// every value the tagged arms leave, which binds the whole scrutinee. The pattern's variables
    /// are bound while the arm's body is lowered and closed after it, so each body is lowered under
    /// its own pattern's bindings alone.
    fn lower_match_arm(
        &mut self,
        scrutinee: &RcVar,
        pat: &PatternNode,
        body: &ExprNode,
    ) -> MatchArm {
        match &pat.pattern {
            Pattern::Union(variant_name, _, subpat) => {
                let variant_idx = scrutinee
                    .ty
                    .field_index(self.type_env, &variant_name.name)
                    .unwrap_or_else(|| {
                        panic!(
                            "union `{}` has no variant `{}`, and lowering runs on a program the \
                             type checker has accepted.",
                            scrutinee.ty.to_string(),
                            variant_name.name
                        )
                    });
                let payload_ty = scrutinee.ty.field_types(self.type_env)[variant_idx].clone();
                let mut payload = self.fresh_var("payload", payload_ty, pat.info.source.clone());
                // When the payload is bound whole to a source variable (e.g. `Some(x)`), that name is
                // its debug name; a destructuring sub-pattern names its leaves instead.
                if let Pattern::Var(v, _) = &subpat.pattern {
                    payload.debug_name = Some(v.name.to_string());
                }
                let mut arm_bindings = vec![];
                let bound_by_arm = if scrutinee.ty.is_box(self.type_env) {
                    let read = UnionAsOp::of_known_variant(&scrutinee.name, variant_idx);
                    arm_bindings.push(PendingBinding::Let(
                        payload.clone(),
                        RcRhs::Builtin(Box::new(read), vec![scrutinee.clone()]),
                        pat.info.source.clone(),
                    ));
                    None
                } else {
                    Some(payload.clone())
                };
                // Destructure the payload's subpattern, then lower the arm body under those bindings.
                let bound_names = self.destructure_pattern(subpat, &payload, &mut arm_bindings);
                let ret_var = self.lower_to_var(body, &mut arm_bindings);
                for name in &bound_names {
                    self.unbind(name);
                }
                MatchArm {
                    tag: Some(variant_idx),
                    binder: bound_by_arm,
                    body: Self::fold_bindings(arm_bindings, Self::ret_node(ret_var)),
                }
            }
            Pattern::Var(v, _) => {
                // A catch-all arm binds the whole scrutinee to its source variable.
                let mut whole =
                    self.fresh_var(&v.name.name, scrutinee.ty.clone(), pat.info.source.clone());
                whole.debug_name = Some(v.name.to_string());
                let mut arm_bindings = vec![];
                let bound_by_arm =
                    self.bind_whole_scrutinee(scrutinee, &whole, pat, &mut arm_bindings);
                self.bind(&v.name, whole);
                let ret_var = self.lower_to_var(body, &mut arm_bindings);
                self.unbind(&v.name);
                MatchArm {
                    tag: None,
                    binder: bound_by_arm,
                    body: Self::fold_bindings(arm_bindings, Self::ret_node(ret_var)),
                }
            }
            Pattern::Struct(_, _, _) => {
                // A struct/tuple pattern in a `match` is a single non-variant (default) arm that
                // binds the whole scrutinee and destructures it.
                let whole = self.fresh_var("scrut", scrutinee.ty.clone(), pat.info.source.clone());
                let mut arm_bindings = vec![];
                let bound_by_arm =
                    self.bind_whole_scrutinee(scrutinee, &whole, pat, &mut arm_bindings);
                let bound_names = self.destructure_pattern(pat, &whole, &mut arm_bindings);
                let ret_var = self.lower_to_var(body, &mut arm_bindings);
                for name in &bound_names {
                    self.unbind(name);
                }
                MatchArm {
                    tag: None,
                    binder: bound_by_arm,
                    body: Self::fold_bindings(arm_bindings, Self::ret_node(ret_var)),
                }
            }
        }
    }

    /// Binds `whole` to the whole of `scrutinee` in a default arm, and returns the variable the arm
    /// itself binds. A match consumes an unboxed scrutinee into the variable its arm binds, so
    /// `whole` is that variable; a match borrows a boxed scrutinee, so the arm's body opens by
    /// moving the scrutinee into `whole`.
    fn bind_whole_scrutinee(
        &mut self,
        scrutinee: &RcVar,
        whole: &RcVar,
        pat: &PatternNode,
        arm_bindings: &mut Vec<PendingBinding>,
    ) -> Option<RcVar> {
        if !scrutinee.ty.is_box(self.type_env) {
            return Some(whole.clone());
        }
        arm_bindings.push(PendingBinding::Let(
            whole.clone(),
            RcRhs::Var(scrutinee.clone()),
            pat.info.source.clone(),
        ));
        None
    }

    /// Lower a struct or tuple literal: the field expressions are lowered in declaration order,
    /// which is the order they are evaluated in, and the appended binding builds the value from
    /// them.
    fn lower_make_struct(
        &mut self,
        fields: &[(Name, Option<FieldSrc>, Arc<ExprNode>)],
        ty: Arc<TypeNode>,
        source: Option<Span>,
        bindings: &mut Vec<PendingBinding>,
    ) -> RcVar {
        // The AST fields are already in declaration order.
        let field_vars: Vec<RcVar> = fields
            .iter()
            .map(|(_, _, e)| self.lower_to_var(e, bindings))
            .collect();
        let op = Box::new(MakeStructOp {
            field_names: field_vars.iter().map(|v| v.name.clone()).collect(),
        });
        let result = self.fresh_var("struct", ty, source.clone());
        bindings.push(PendingBinding::Let(
            result.clone(),
            RcRhs::Builtin(op, field_vars),
            source,
        ));
        result
    }

    /// Lower an array literal: the elements are lowered left to right, and the appended binding
    /// builds an array holding them in that order.
    fn lower_array_lit(
        &mut self,
        elems: &[Arc<ExprNode>],
        ty: Arc<TypeNode>,
        source: Option<Span>,
        bindings: &mut Vec<PendingBinding>,
    ) -> RcVar {
        let elem_vars: Vec<RcVar> = elems
            .iter()
            .map(|e| self.lower_to_var(e, bindings))
            .collect();
        let op = Box::new(ArrayLitOp {
            elem_names: elem_vars.iter().map(|v| v.name.clone()).collect(),
        });
        let result = self.fresh_var("array", ty, source.clone());
        bindings.push(PendingBinding::Let(
            result.clone(),
            RcRhs::Builtin(op, elem_vars),
            source,
        ));
        result
    }

    /// Lower a call to a foreign function: the arguments are lowered left to right, and the
    /// appended binding calls `fun_name` on them.
    ///
    /// # Arguments
    /// * `ret_tycon`, `param_tycons` — the C types the call is made under, which decide how the
    ///   result and the arguments cross the boundary.
    /// * `is_var_args` — the C function is declared variadic, so it accepts arguments past
    ///   `param_tycons`.
    /// * `is_io` — the last of `args` is the IOState token, which orders this call against the
    ///   other effects and is not passed to C.
    fn lower_ffi_call(
        &mut self,
        fun_name: &Name,
        ret_tycon: &Arc<TyCon>,
        param_tycons: &[Arc<TyCon>],
        is_var_args: bool,
        args: &[Arc<ExprNode>],
        is_io: bool,
        ty: Arc<TypeNode>,
        source: Option<Span>,
        bindings: &mut Vec<PendingBinding>,
    ) -> RcVar {
        // All arguments are operands; when `is_io` the last is the input IOState token, kept for the
        // ordering dependency but not passed to C.
        let arg_vars: Vec<RcVar> = args
            .iter()
            .map(|arg| self.lower_to_var(arg, bindings))
            .collect();
        let op = Box::new(FFICallOp {
            fun_name: fun_name.clone(),
            ret_tycon: ret_tycon.clone(),
            param_tycons: param_tycons.to_vec(),
            is_var_args,
            is_io,
            arg_names: arg_vars.iter().map(|v| v.name.clone()).collect(),
        });
        let result = self.fresh_var("ffi", ty, source.clone());
        bindings.push(PendingBinding::Let(
            result.clone(),
            RcRhs::Builtin(op, arg_vars),
            source,
        ));
        result
    }

    /// Lower `eval side; main`: `side` is evaluated for its effect and discarded, then `main` is
    /// lowered, and the result variable is `main`'s.
    fn lower_eval(
        &mut self,
        side: &ExprNode,
        main: &ExprNode,
        bindings: &mut Vec<PendingBinding>,
    ) -> RcVar {
        // The side value is evaluated for its effect and discarded. An explicit `Eval` node forces it
        // in every case: a compound side is computed by the bindings it emits, a local is already
        // computed, and a reference to a global value — which lowers to a bare atom that emits nothing —
        // has its call-once initializer run when the node observes it (that initializer may have an
        // effect, e.g. an `undefined`-valued global).
        let side_var = self.lower_to_var(side, bindings);
        bindings.push(PendingBinding::Eval(side_var, side.source.clone()));
        self.lower_to_var(main, bindings)
    }

    // --- pattern destructuring ---

    /// Destructure `pat` against the value `obj`, binding each pattern variable in the environment
    /// (a struct/tuple pattern emits the bindings of `push_struct_pattern_bindings`, extracting all its fields) and
    /// returning the AST names it bound, for the caller to pop after the scope closes.
    fn destructure_pattern(
        &mut self,
        pat: &PatternNode,
        obj: &RcVar,
        bindings: &mut Vec<PendingBinding>,
    ) -> Vec<FullName> {
        match &pat.pattern {
            Pattern::Var(v, _) => {
                // Bind the source variable to the value, carrying its AST name as the debug name.
                let debug_named = try_attach_debug_name(&v.name, obj, bindings);
                let already_debug_named = obj.debug_name == Some(v.name.to_string());
                if debug_named || already_debug_named {
                    // The value is the fresh result just produced for this binding (named on its
                    // defining binding), or `obj` was already created as this variable's binding (a
                    // match-arm payload). Either way it carries the name; bind directly.
                    self.bind(&v.name, obj.clone());
                } else {
                    // `obj` is a pre-existing variable (a rename such as `let j = i`, or a
                    // parameter), so it has no defining binding to name. Represent the rename
                    // faithfully with a move binding, which carries the debug name. The move is
                    // reference-count-neutral: RC insertion retains `obj` before it exactly when it
                    // is used after.
                    let mut renamed =
                        self.fresh_var(&v.name.name, obj.ty.clone(), pat.info.source.clone());
                    renamed.debug_name = Some(v.name.to_string());
                    bindings.push(PendingBinding::Let(
                        renamed.clone(),
                        RcRhs::Var(obj.clone()),
                        pat.info.source.clone(),
                    ));
                    self.bind(&v.name, renamed);
                }
                vec![v.name.clone()]
            }
            Pattern::Struct(_tc, field_pats, _) => {
                let field_tys = obj.ty.field_types(self.type_env);
                let mut fields = vec![]; // (field index, field variable) for the whole destructure
                let mut nested = vec![]; // (field variable, sub-pattern) lowered after the extraction
                let mut bound_names = vec![];
                for (field_name, _, subpat) in field_pats {
                    let field_idx = obj
                        .ty
                        .field_index(self.type_env, field_name)
                        .expect("unknown field in struct pattern");
                    let hint = field_var_hint(subpat, field_name);
                    let mut field_var = self.fresh_var(
                        &hint,
                        field_tys[field_idx].clone(),
                        subpat.info.source.clone(),
                    );
                    if let Pattern::Var(v, _) = &subpat.pattern {
                        // The field binds a source variable directly: carry its name for debug info
                        // and bind it. The field variable is always freshly produced by the
                        // destructure, so the name attaches to that binding.
                        field_var.debug_name = Some(v.name.to_string());
                        self.bind(&v.name, field_var.clone());
                        bound_names.push(v.name.clone());
                    } else {
                        // A nested sub-pattern destructures this field further, after it is extracted.
                        nested.push((field_var.clone(), subpat));
                    }
                    fields.push((field_idx, field_var));
                }
                // Extract the fields before the sub-patterns that take them apart further.
                self.push_struct_pattern_bindings(obj, fields, pat.info.source.clone(), bindings);
                for (field_var, subpat) in nested {
                    bound_names.extend(self.destructure_pattern(subpat, &field_var, bindings));
                }
                bound_names
            }
            Pattern::Union(_, _, _) => {
                panic!("a union pattern in a let-binding is not handled in RC IR lowering")
            }
        }
    }
}

/// Record `ast_name` as the debug name of the binding that just produced `var`, so code
/// generation can emit a debug local variable under it, and return whether it did. This applies only
/// when that binding is the immediately preceding one and is not already named — i.e. `var` is the
/// fresh result of a compound expression bound to a source `let`/pattern variable. It does not apply
/// to an alias of a pre-existing variable (a rename, a global, or a parameter), which has no such
/// binding.
fn try_attach_debug_name(
    ast_name: &FullName,
    var: &RcVar,
    bindings: &mut Vec<PendingBinding>,
) -> bool {
    if let Some(PendingBinding::Let(bound, _, _)) = bindings.last_mut() {
        if bound.name == var.name && bound.debug_name.is_none() {
            bound.debug_name = Some(ast_name.to_string());
            return true;
        }
    }
    false
}

/// A readable name hint for a field variable: the sub-pattern's variable name, or the field name.
fn field_var_hint(subpat: &PatternNode, field_name: &str) -> String {
    match &subpat.pattern {
        Pattern::Var(v, _) => v.name.name.clone(),
        _ => field_name.to_string(),
    }
}
