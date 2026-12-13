/*
# let-elimination optimization

## Overview

This optimization transforms `let x = {e0} in {e1}` into `{e1}[x:={e0}]` if one of the following conditions holds:
1. `e0` is just a name (variable).
2. `x` is used only once in `e1`, does not appear as an argument of a builtin expression, and one of the following sub-conditions holds:
2-a. {e0} is a lambda expression and the occurrence of `x` is in an application
2-b. {e0} applies names to a global lambda expression `f = |a1,...,an| ...` of n parameters, fewer than n of them,
     and the occurrence of `x` is in an application
2-c. {e1} evaluates `x` "before any other local names", and `x` is not captured by a lambda expression in {e1}
3. `x`  does not appear in {e1}
4. `e0` is a builtin expression whose operation is free to duplicate (`BuiltinOp::is_free_to_duplicate`),
   such as a number literal, and `x` is captured by a lambda expression in {e1}

## Why conditions 2-* are necessary

These conditions are to prevent the lifetime of values referenced by expression {e0} from being extended due to the evaluation of expression {e0} being delayed.

In 2-a, the only variables whose lifetimes can change are those captured by the lambda expression, and these were already alive until the call site of the lambda expression,
so their lifetimes do not extend.

In 2-b, the name expressions partially applied to the global lambda expression were also already alive until the call site of the lambda expression,
so their lifetimes do not extend.

For the definition of "evaluates before any other local names", see the implementation of `FreeOccurrenceProbe`.

## Why condition 4 is safe, and why it asks for a capture

An operation free to duplicate takes no operand and evaluates to a scalar or to a constant in the
program's data. Evaluating it at each occurrence of `x` therefore extends no lifetime and allocates
nothing.

The substitution pays off when a lambda expression captures `x`: the lambda then captures nothing
for `x`, so condition 4 asks for that capture. Elsewhere the substitution gains nothing and undoes
the passes that bind an operand of a builtin expression, or an argument of an application, to a
name: the substitution puts a `let` around a builtin expression whose operand it replaces, and
`pull_let` moves a non-variable argument into a `let` again.

## Effects

This transformation in case 1., i.e., transforming `let x = y in {e1}` into `{e1}[x:=y]` even improves the performance of the program.
Consider the following example which contains BuiltinOpExpr nodes:

```
let x = arr; // Retain `arr` here, because it will be used later.
let n = array_get(i, x); // Release `x` here, because it will not be used later.
let y = arr;
let m = array_get(j, y);
```

After removing renaming, the code will look like this:

```
let n = array_get(i, arr); // By the implementation of `array_get`, the array will not be retained nor released since `arr` will be used later.
let m = array_get(j, arr);
```

and the cost for retaining and releasing an array is saved.
*/

use crate::{
    ast::{
        expr::{AppSourceCodeOrderType, Expr, ExprNode},
        name::FullName,
        pattern::PatternNode,
        program::Symbol,
        traverse::{EndVisitResult, ExprVisitor, StartVisitResult, VisitState},
    },
    misc::Map,
    optimization::rename::{rename_free_name, substitute_free_name},
};
use std::sync::Arc;

/// How many parameters each global lambda takes, keyed by its name. A name is in the map when its
/// symbol is a lambda expression, and the count runs over the whole sequence of lambdas that
/// expression opens with, so `|x| |y| {e0}` counts two.
pub fn create_global_lambda_to_arity_map(symbols: &Map<FullName, Symbol>) -> Map<FullName, usize> {
    let mut global_lambda_to_arity: Map<FullName, usize> = Map::default();
    for (name, sym) in symbols {
        let expr = sym.expr.as_ref().unwrap();
        if expr.is_lam() {
            global_lambda_to_arity.insert(name.clone(), expr.lam_sequence_arity());
        }
    }
    global_lambda_to_arity
}

/// Runs the let-elimination transformation once over `expr`, and answers whether it rewrote
/// anything.
///
/// # Arguments
/// * `global_lambda_to_arity` — how many parameters each global lambda takes. An empty map leaves
///   the transformation to conditions 1, 2-a, 2-c, 3 and 4.
pub fn run_on_expr_once(
    expr: &mut Arc<ExprNode>,
    global_lambda_to_arity: &Map<FullName, usize>,
) -> bool {
    let mut eliminator = LetEliminator {
        global_lambda_to_arity,
    };
    let res = eliminator.traverse(expr);
    *expr = res.expr;
    res.changed
}

/// The walk that eliminates the `let`s and the renaming `match`es of an expression, by the
/// conditions the module documentation lists.
struct LetEliminator<'a> {
    /// How many parameters each global lambda takes, which is what decides whether a bound
    /// expression is a strictly partial application of one.
    global_lambda_to_arity: &'a Map<FullName, usize>,
}

impl<'a> ExprVisitor for LetEliminator<'a> {
    /// Eliminates a `let` binding a name, putting the bound expression where the name is read,
    /// where one of the conditions the module documentation lists holds.
    fn end_visit_let(&mut self, expr: &Arc<ExprNode>, _state: &mut VisitState) -> EndVisitResult {
        // Check if the expression is of the form `let x = {e0} in {e1}`.
        let pat = expr.get_let_pat();
        if !pat.is_var() {
            return EndVisitResult::unchanged(expr);
        }
        // The pattern is just a name.

        let e0 = expr.get_let_bound();
        if e0.is_var() {
            // Case 1 of the documentation at the top.

            // Replace all occurrences of `x` in `{e1}` with `{e0}`.
            let x = &pat.get_var().name;
            let e0 = &e0.get_var().name;
            let e1 = expr.get_let_value();
            let expr = rename_free_name(&e1, x, e0);
            return EndVisitResult::changed(expr);
        }
        // Inspect occurrences of `x` in `{e1}`.
        let x = &pat.get_var().name;
        let e1 = expr.get_let_value();
        let mut probe = FreeOccurrenceProbe::new(x.clone());
        probe.traverse(&e1);

        if probe.is_captured_by_lambda
            && e0.is_builtin()
            && e0.get_builtin().op.is_free_to_duplicate()
        {
            // Case 4 of the documentation at the top.
            let op = &e0.get_builtin().op;
            assert!(
                op.free_vars().is_empty(),
                "the builtin operation `{}` is free to duplicate but takes an operand",
                op.name()
            );
            let expr = substitute_free_name(&e1, x, &e0);
            return EndVisitResult::changed(expr);
        }

        if probe.count == 1 && !probe.is_argument_to_builtin {
            // Case 2 of the documentation at the top.
            let mut any_sub_condition_holds = false;

            if e0.is_lam() && probe.is_applied {
                // Case 2-a of the documentation at the top.
                any_sub_condition_holds = true;
            }

            if !any_sub_condition_holds
                && is_global_lambda_strictly_partially_applied_to_names(
                    &e0,
                    &self.global_lambda_to_arity,
                )
                && probe.is_applied
            {
                // Case 2-b of the documentation at the top.
                any_sub_condition_holds = true;
            }

            if probe.used_before_any_other_local_names && !probe.is_captured_by_lambda {
                // Case 2-c of the documentation at the top.
                any_sub_condition_holds = true;
            }

            if any_sub_condition_holds {
                let expr = substitute_free_name(&e1, x, &e0);
                return EndVisitResult::changed(expr);
            }
        }

        if probe.count == 0 {
            // Case 3 of the documentation at the top.
            let e1 = expr.get_let_value();
            return EndVisitResult::changed(e1);
        }

        EndVisitResult::unchanged(expr)
    }

    /// Replaces a `match` of one arm, whose condition is a name and whose pattern binds a name,
    /// with the arm's body, the name the pattern binds renamed to the name the condition reads.
    fn end_visit_match(&mut self, expr: &Arc<ExprNode>, _state: &mut VisitState) -> EndVisitResult {
        // Check if the expression is of the form `match x { y -> {expr} }`.
        let cond = expr.get_match_cond();
        if !cond.is_var() {
            return EndVisitResult::unchanged(expr);
        }
        let pat_vals = expr.get_match_pat_vals();
        if pat_vals.len() != 1 {
            return EndVisitResult::unchanged(expr);
        }
        let (pat, val) = &pat_vals[0];
        if !pat.is_var() {
            return EndVisitResult::unchanged(expr);
        }

        // Replace, in `{val}`, all occurrences of the name `{pat}` binds with the name `{cond}` reads.
        let pat_name = &pat.get_var().name;
        let cond_name = &cond.get_var().name;
        let expr = rename_free_name(&val, pat_name, cond_name);
        EndVisitResult::changed(expr)
    }
}

/// A walk that inspects the free occurrences of a given name in an expression.
///
/// Everything it reports is a property of those occurrences, so a subexpression the name does not
/// occur free in leaves all of them as they stand. The traversal skips such subexpressions, which
/// keeps the cost of a probe proportional to the region where the name is used. That region ends at
/// a binder giving the name to another binding, so no occurrence of another binding is reached.
struct FreeOccurrenceProbe {
    /// The name whose occurrences are counted.
    target_name: FullName,
    /// How many free occurrences the walk has found so far.
    count: usize,
    /// Does the name stand as the function of an application?
    is_applied: bool,
    /// Is every occurrence of `target_name` evaluated "before any other local names"?
    used_before_any_other_local_names: bool,
    /// Is any occurrence of `target_name` captured by a lambda expression?
    is_captured_by_lambda: bool,
    /// Does any occurrence of `target_name` stand as an argument of a builtin expression?
    is_argument_to_builtin: bool,
}

impl FreeOccurrenceProbe {
    /// A probe that has found nothing yet, for occurrences of `target_name`.
    fn new(target_name: FullName) -> Self {
        // The traversal locates occurrences by the free variables of each subexpression, so it can
        // only probe a name that free variables locate.
        assert!(
            ExprNode::is_located_by_free_vars(&target_name),
            "occurrences of `{}` cannot be probed",
            target_name.to_string()
        );
        Self {
            target_name,
            count: 0,
            is_applied: false,
            used_before_any_other_local_names: true,
            is_captured_by_lambda: false,
            is_argument_to_builtin: false,
        }
    }

    /// Does the target name occur free in `expr`? The traversal visits `expr` only if it does.
    fn target_occurs_in(&self, expr: &Arc<ExprNode>) -> bool {
        expr.has_free_var(&self.target_name)
    }

    /// Does `pat` bind the target name? Under such a pattern, the target name no longer stands for
    /// the binding under inspection.
    fn rebinds_target(&self, pat: &PatternNode) -> bool {
        pat.pattern.vars().contains(&self.target_name)
    }

    /// Does an expression in `exprs` that lacks the target name read a local name? Asked of expressions
    /// evaluated as a group, such as the fields of a struct expression: any of them may be
    /// evaluated before the one holding the target name.
    fn another_local_name_is_read_in<'a>(
        &self,
        exprs: impl IntoIterator<Item = &'a Arc<ExprNode>>,
    ) -> bool {
        exprs
            .into_iter()
            .any(|expr| !self.target_occurs_in(expr) && expr.has_free_local_var())
    }

    /// Is the target name read in one of `later` while `earlier`, evaluated ahead of them, reads a
    /// local name? That is the shape in which the target name stops being the first local name the
    /// expression evaluates.
    fn target_is_read_after_a_local_name<'a>(
        &self,
        earlier: &Arc<ExprNode>,
        later: impl IntoIterator<Item = &'a Arc<ExprNode>>,
    ) -> bool {
        later.into_iter().any(|expr| self.target_occurs_in(expr)) && earlier.has_free_local_var()
    }

    /// Is every occurrence of the target name in `func` evaluated ahead of a non-variable argument
    /// that an application written `f(x)` applies `func` to?
    ///
    /// The arguments along the application spine of `func` are evaluated before the argument:
    /// `pull_let` moves them ahead of it, and `application_inlining` binds each of them ahead of
    /// the expression it pushes the argument into. Every other part of `func` may be evaluated
    /// after the argument. `application_inlining` puts the argument's `let` outside an `if`, a
    /// `match` or an `eval` at the root of the spine, and inside a `let` there, ahead of its value
    /// expression. The bound expression of that `let` is no safer: eliminating the `let` before
    /// `application_inlining` reaches it puts the bound expression into the value expression. A
    /// name at the root may likewise come to stand for any of these expressions once its binding
    /// is eliminated.
    ///
    /// This mirrors `AppInliner::end_visit_app` and `PullLet::start_visit_app`, so a change to
    /// where either puts an argument's `let` comes here too.
    fn target_is_evaluated_ahead_of_an_argument(&self, func: &Arc<ExprNode>) -> bool {
        match func.expr.as_ref() {
            Expr::App(inner_func, _args) => {
                !self.target_occurs_in(inner_func)
                    || self.target_is_evaluated_ahead_of_an_argument(inner_func)
            }
            Expr::Var(_)
            | Expr::Let(_, _, _)
            | Expr::If(_, _, _)
            | Expr::Match(_, _)
            | Expr::Eval(_, _)
            | Expr::Lam(_, _)
            | Expr::Builtin(_) => false,
            Expr::TyAnno(_, _) => unreachable!(
                "instantiation removes the type annotations: {}",
                func.expr.stringify().to_string()
            ),
            Expr::ArrayLit(_) | Expr::MakeStruct(_, _) | Expr::FFICall(_, _, _, _, _, _) => {
                unreachable!(
                    "an expression whose type is never a function stands in the function position of an application: {}",
                    func.expr.stringify().to_string()
                );
            }
        }
    }
}

impl ExprVisitor for FreeOccurrenceProbe {
    /// Whether the traversal enters `expr`: only where the target name occurs free in it, since a
    /// subexpression leaving every occurrence as it stands has nothing to report.
    fn should_visit(&self, expr: &Arc<ExprNode>) -> bool {
        self.target_occurs_in(expr)
    }

    /// Counts one occurrence: a variable expression is reached only where it is an occurrence of
    /// the target name.
    fn end_visit_var(&mut self, expr: &Arc<ExprNode>, _state: &mut VisitState) -> EndVisitResult {
        let var = expr.get_var();
        assert!(
            var.name == self.target_name,
            "visited a variable expression of `{}` while probing `{}`",
            var.name.to_string(),
            self.target_name.to_string()
        );
        self.count += 1;
        EndVisitResult::unchanged(expr)
    }

    /// Counts each argument of the builtin expression that is the target name, and records that the
    /// target name stands as an argument of a builtin expression. Such an expression is reached
    /// only where it takes the target name, which it may do more than once.
    fn end_visit_builtin(
        &mut self,
        expr: &Arc<ExprNode>,
        _state: &mut VisitState,
    ) -> EndVisitResult {
        let occurrence_count = expr
            .get_builtin()
            .op
            .free_vars()
            .iter()
            .filter(|fv| **fv == self.target_name)
            .count();
        assert!(
            occurrence_count > 0,
            "visited a builtin expression taking no `{}` as an argument",
            self.target_name.to_string()
        );
        self.is_argument_to_builtin = true;
        self.count += occurrence_count;

        EndVisitResult::unchanged(expr)
    }

    /// A target name read in an argument of an application, while the function position or an
    /// earlier argument reads a local name, leaves `used_before_any_other_local_names` false. Code
    /// generation evaluates the function first, and then the arguments from left to right.
    ///
    /// An argument that is not a variable may be evaluated in another order. `application_inlining`
    /// and `pull_let` move the argument into a `let` ahead of part of the function, so a target
    /// name read in the function while the argument reads a local name also leaves
    /// `used_before_any_other_local_names` false, unless the application is written `f(x)` and
    /// `target_is_evaluated_ahead_of_an_argument` holds of the function.
    fn start_visit_app(
        &mut self,
        expr: &Arc<ExprNode>,
        _state: &mut VisitState,
    ) -> StartVisitResult {
        let func = expr.get_app_func();
        let args = expr.get_app_args();
        let read_after_a_local_name = self.target_is_read_after_a_local_name(&func, args.iter())
            || args
                .iter()
                .enumerate()
                .any(|(i, arg)| self.target_is_read_after_a_local_name(arg, args[i + 1..].iter()));
        let read_after_a_moved_argument = args.iter().any(|arg| {
            !arg.is_var()
                && self.target_is_read_after_a_local_name(arg, [&func])
                && !(expr.app_order == AppSourceCodeOrderType::FX
                    && self.target_is_evaluated_ahead_of_an_argument(&func))
        });
        if read_after_a_local_name || read_after_a_moved_argument {
            self.used_before_any_other_local_names = false;
        }

        StartVisitResult::VisitChildren
    }

    /// Records that the target name stands as the function of an application.
    fn end_visit_app(&mut self, expr: &Arc<ExprNode>, _state: &mut VisitState) -> EndVisitResult {
        let func = expr.get_app_func();
        if func.is_var() && func.get_var().name == self.target_name {
            self.is_applied = true;
        }
        EndVisitResult::unchanged(expr)
    }

    /// Records that a lambda expression captures the target name. Such an expression is reached
    /// only where the target name is free in it, so its parameters are names other than the target
    /// name, and its body is visited with the target name still standing for the same binding.
    fn start_visit_lam(
        &mut self,
        _expr: &Arc<ExprNode>,
        _state: &mut VisitState,
    ) -> StartVisitResult {
        self.is_captured_by_lambda = true;

        StartVisitResult::VisitChildren
    }

    /// Visits the bound expression, and the value expression unless the pattern gives the target
    /// name to another binding. The bound expression is evaluated ahead of the value, so a target
    /// name read in the value while the bound expression reads a local name leaves
    /// `used_before_any_other_local_names` false.
    fn start_visit_let(
        &mut self,
        expr: &Arc<ExprNode>,
        _state: &mut VisitState,
    ) -> StartVisitResult {
        let target_rebound = self.rebinds_target(&expr.get_let_pat());

        if !target_rebound
            && self
                .target_is_read_after_a_local_name(&expr.get_let_bound(), [&expr.get_let_value()])
        {
            self.used_before_any_other_local_names = false;
        }

        // Visit the bound expression, where the target name is still free.
        self.traverse(&expr.get_let_bound());

        // Visit the value expression, unless {pat} gives the target name to another binding.
        if !target_rebound {
            self.traverse(&expr.get_let_value());
        }

        StartVisitResult::Return
    }

    /// The condition of an `if` is evaluated ahead of its branches, so a target name read in a
    /// branch while the condition reads a local name leaves `used_before_any_other_local_names`
    /// false.
    fn start_visit_if(
        &mut self,
        expr: &Arc<ExprNode>,
        _state: &mut VisitState,
    ) -> StartVisitResult {
        if self.target_is_read_after_a_local_name(
            &expr.get_if_cond(),
            [&expr.get_if_then(), &expr.get_if_else()],
        ) {
            self.used_before_any_other_local_names = false;
        }

        StartVisitResult::VisitChildren
    }

    /// Visits the condition and the arms whose pattern leaves the target name standing for the
    /// binding under inspection. The condition is evaluated ahead of the arms, so a target name
    /// read in one of them while the condition reads a local name leaves
    /// `used_before_any_other_local_names` false.
    fn start_visit_match(
        &mut self,
        expr: &Arc<ExprNode>,
        _state: &mut VisitState,
    ) -> StartVisitResult {
        let vals_not_rebinding_target = expr
            .get_match_pat_vals()
            .into_iter()
            .filter(|(pat, _val)| !self.rebinds_target(pat))
            .map(|(_pat, val)| val)
            .collect::<Vec<_>>();

        if self.target_is_read_after_a_local_name(
            &expr.get_match_cond(),
            vals_not_rebinding_target.iter(),
        ) {
            self.used_before_any_other_local_names = false;
        }

        // Visit the condition expression first
        self.traverse(&expr.get_match_cond());

        // Visit the value expression of each such arm
        for val in vals_not_rebinding_target {
            self.traverse(&val);
        }

        StartVisitResult::Return
    }

    /// A struct expression is reached only where the target name appears in some field, and the
    /// fields are evaluated as a group, so another field reading a local name leaves
    /// `used_before_any_other_local_names` false.
    fn start_visit_make_struct(
        &mut self,
        expr: &Arc<ExprNode>,
        _state: &mut VisitState,
    ) -> StartVisitResult {
        if self.another_local_name_is_read_in(
            expr.get_make_struct_fields()
                .iter()
                .map(|(_name, _src, field)| field),
        ) {
            self.used_before_any_other_local_names = false;
        }

        StartVisitResult::VisitChildren
    }

    /// An array literal is reached only where the target name appears in some element, and the
    /// elements are evaluated as a group, so another element reading a local name leaves
    /// `used_before_any_other_local_names` false.
    fn start_visit_array_lit(
        &mut self,
        expr: &Arc<ExprNode>,
        _state: &mut VisitState,
    ) -> StartVisitResult {
        if self.another_local_name_is_read_in(expr.get_array_lit_elements().iter()) {
            self.used_before_any_other_local_names = false;
        }
        StartVisitResult::VisitChildren
    }

    /// An FFI call is reached only where the target name appears in some argument, and the
    /// arguments are evaluated as a group, so another argument reading a local name leaves
    /// `used_before_any_other_local_names` false.
    fn start_visit_ffi_call(
        &mut self,
        expr: &Arc<ExprNode>,
        _state: &mut VisitState,
    ) -> StartVisitResult {
        if self.another_local_name_is_read_in(expr.get_ffi_call_args().iter()) {
            self.used_before_any_other_local_names = false;
        }
        StartVisitResult::VisitChildren
    }

    /// The side expression of an `eval` is evaluated ahead of its main expression, so a target name
    /// read in the main expression while the side expression reads a local name leaves
    /// `used_before_any_other_local_names` false.
    fn start_visit_eval(
        &mut self,
        expr: &Arc<ExprNode>,
        _state: &mut VisitState,
    ) -> StartVisitResult {
        if self.target_is_read_after_a_local_name(&expr.get_eval_side(), [&expr.get_eval_main()]) {
            self.used_before_any_other_local_names = false;
        }
        StartVisitResult::VisitChildren
    }
}

/// Is `expr` a global lambda, or an application of names to one that leaves it short of the
/// parameters it takes?
fn is_global_lambda_strictly_partially_applied_to_names(
    expr: &Arc<ExprNode>,
    global_lambda_to_arity: &Map<FullName, usize>,
) -> bool {
    // One application may hand over one argument or several, as uncurrying writes it, so the
    // arguments are counted over the whole chain of applications.
    let (func, args) = expr.destructure_app();
    if !func.is_var() {
        return false;
    }
    let Some(arity) = global_lambda_to_arity.get(&func.get_var().name) else {
        return false;
    };
    args.is_empty() || (args.len() < *arity && args.iter().all(|arg| arg.is_var()))
}
