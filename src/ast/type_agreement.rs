//! A check that the types of a program agree where its expressions meet. Under develop mode,
//! `optimization::run` runs it on the program the passes receive and on the output of each pass.

use crate::ast::{
    expr::{Expr, ExprNode},
    pattern::{Pattern, PatternNode},
    program::Program,
    type_env::TypeEnv,
    types::{type_arrow, type_func, TypeNode},
};
use crate::elaboration::typecheck::Scope;
use std::sync::Arc;

/// Panics, naming the symbol and the node, where two types given to meeting places of
/// `prg` disagree: a symbol and its body, a function and the argument it is applied to, a global
/// and a reference to it, a local and a reference to it, a value and the pattern taking it apart,
/// the arms of a choice, a struct and its fields. The types of builtin operations and of calls of C
/// functions are trusted as written. Instantiation removes the type annotations, so an annotation
/// that remains panics as well.
///
/// A function takes an arrow type, or the func type `uncurry` gathers parameters into; an application
/// of a function of a func type supplies all its parameters at once.
///
/// `stage` names the program checked, such as the output of a pass, and opens the message.
pub fn validate_types(prg: &Program, stage: &str) {
    let type_env = prg.type_env();
    let check = Check {
        prg,
        type_env: &type_env,
        stage,
    };
    let mut names: Vec<_> = prg.symbols.keys().collect();
    names.sort();
    for name in names {
        let symbol = &prg.symbols[name];
        let expr = symbol.expr.as_ref().unwrap();
        let at = name.to_string();
        check.same(
            &symbol.ty,
            ty(expr),
            &at,
            expr,
            "the symbol's type and its body's",
        );
        check.expr(expr, &at, &mut Scope::default());
    }
    for root in prg.root_value_exprs() {
        check.expr(root, "a root of the program", &mut Scope::default());
    }
}

/// What `validate_types` reads the program with.
struct Check<'p> {
    /// The program checked.
    prg: &'p Program,
    /// The type environment of `prg`.
    type_env: &'p TypeEnv,
    /// What `prg` is, such as the output of a pass, for the message.
    stage: &'p str,
}

/// The type of the node `e`.
fn ty(e: &ExprNode) -> &Arc<TypeNode> {
    e.type_.as_ref().unwrap()
}

impl<'p> Check<'p> {
    /// Panics with `message`, prefixed with the stage of the program checked.
    fn fail(&self, message: String) -> ! {
        panic!("type check of {}: {}", self.stage, message)
    }

    /// Panics as `fail` does unless `holds`. `message` builds the message, and runs only on failure.
    fn require(&self, holds: bool, message: impl FnOnce() -> String) {
        if !holds {
            self.fail(message());
        }
    }

    /// The index of the field `name` of the struct or union type `ty`, in the symbol `at`. Panics
    /// when `ty` has no such field.
    fn field_index(&self, ty: &Arc<TypeNode>, name: &str, at: &str) -> usize {
        ty.field_index(self.type_env, name).unwrap_or_else(|| {
            self.fail(format!(
                "in `{}`, the type `{}` has no field `{}`",
                at,
                ty.to_string(),
                name
            ))
        })
    }

    /// Panics unless `a` and `b` are the same type. `what` names the two types in the message, and
    /// `e` is the node of the symbol `at` where they meet.
    fn same(&self, a: &Arc<TypeNode>, b: &Arc<TypeNode>, at: &str, e: &ExprNode, what: &str) {
        self.require(a == b, || {
            format!(
                "in `{}`, {} differ: `{}` and `{}`, at `{}`",
                at,
                what,
                a.to_string(),
                b.to_string(),
                e.expr.stringify().to_string()
            )
        });
    }

    /// Checks the node `e` of `at` and the nodes under it, `scope` holding the locals in scope at
    /// `e`.
    fn expr(&self, e: &Arc<ExprNode>, at: &str, scope: &mut Scope<Arc<TypeNode>>) {
        match &*e.expr {
            Expr::Var(v) => {
                if v.name.is_local() {
                    let bound_ty = scope.get_local(&v.name.name).unwrap_or_else(|| {
                        self.fail(format!(
                            "in `{}`, the local `{}` is read where nothing binds it",
                            at,
                            v.name.to_string()
                        ))
                    });
                    self.same(
                        &bound_ty,
                        ty(e),
                        at,
                        e,
                        "a local's type and its reference's",
                    );
                } else {
                    let symbol = self.prg.symbols.get(&v.name).unwrap_or_else(|| {
                        self.fail(format!(
                            "in `{}`, the global `{}` is no symbol",
                            at,
                            v.name.to_string()
                        ))
                    });
                    self.same(
                        &symbol.ty,
                        ty(e),
                        at,
                        e,
                        "a global's type and its reference's",
                    );
                }
            }
            Expr::Builtin(_) => {}
            Expr::App(func, args) => {
                self.expr(func, at, scope);
                for arg in args {
                    self.expr(arg, at, scope);
                }
                let expected = if ty(func).is_func() {
                    type_func(
                        args.iter().map(|arg| ty(arg).clone()).collect(),
                        ty(e).clone(),
                    )
                } else {
                    self.require(args.len() == 1, || {
                        format!(
                            "in `{}`, a function of an arrow type is applied to {} arguments at once, at `{}`",
                            at,
                            args.len(),
                            e.expr.stringify().to_string()
                        )
                    });
                    type_arrow(ty(&args[0]).clone(), ty(e).clone())
                };
                self.same(
                    ty(func),
                    &expected,
                    at,
                    e,
                    "a function's type and its application's",
                );
            }
            Expr::Lam(params, body) => {
                let param_tys = ty(e).get_lambda_srcs();
                self.require(params.len() == param_tys.len(), || {
                    format!(
                        "in `{}`, a lambda's parameters and its type's differ in number, at `{}`",
                        at,
                        e.expr.stringify().to_string()
                    )
                });
                for (param, param_ty) in params.iter().zip(param_tys) {
                    scope.push(&param.name.name, param_ty);
                }
                self.expr(body, at, scope);
                for param in params {
                    scope.pop(&param.name.name);
                }
                self.same(
                    &ty(e).get_lambda_dst(),
                    ty(body),
                    at,
                    e,
                    "a lambda's result and body",
                );
            }
            Expr::Let(pat, bound, val) => {
                self.expr(bound, at, scope);
                self.pattern(pat, ty(bound), at, e, scope);
                self.expr(val, at, scope);
                Self::unbind(pat, scope);
                self.same(ty(e), ty(val), at, e, "a let's type and its value's");
            }
            Expr::If(cond, then_expr, else_expr) => {
                self.expr(cond, at, scope);
                self.expr(then_expr, at, scope);
                self.expr(else_expr, at, scope);
                self.same(
                    ty(e),
                    ty(then_expr),
                    at,
                    e,
                    "an if's type and its then arm's",
                );
                self.same(
                    ty(e),
                    ty(else_expr),
                    at,
                    e,
                    "an if's type and its else arm's",
                );
            }
            Expr::Match(cond, arms) => {
                self.expr(cond, at, scope);
                for (pat, val) in arms {
                    self.pattern(pat, ty(cond), at, e, scope);
                    self.expr(val, at, scope);
                    Self::unbind(pat, scope);
                    self.same(ty(e), ty(val), at, e, "a match's type and an arm's");
                }
            }
            Expr::TyAnno(_, _) => self.fail(format!(
                "in `{}`, a type annotation remains, at `{}`",
                at,
                e.expr.stringify().to_string()
            )),
            Expr::ArrayLit(elems) => {
                self.require(ty(e).is_array(), || {
                    format!(
                        "in `{}`, an array literal has the type `{}`",
                        at,
                        ty(e).to_string()
                    )
                });
                let elem_ty = ty(e).collect_type_arguments()[0].clone();
                for elem in elems {
                    self.expr(elem, at, scope);
                    self.same(
                        &elem_ty,
                        ty(elem),
                        at,
                        e,
                        "an array literal's element types",
                    );
                }
            }
            Expr::MakeStruct(tc, fields) => {
                self.require(
                    ty(e).toplevel_tycon().as_deref() == Some(tc.as_ref()),
                    || {
                        format!(
                            "in `{}`, a struct built as `{}` has the type `{}`",
                            at,
                            tc.to_string(),
                            ty(e).to_string()
                        )
                    },
                );
                let field_tys = ty(e).field_types(self.type_env);
                for (name, _, value) in fields {
                    self.expr(value, at, scope);
                    let i = self.field_index(ty(e), name, at);
                    self.same(
                        &field_tys[i],
                        ty(value),
                        at,
                        e,
                        "a field's type and its value's",
                    );
                }
            }
            Expr::FFICall(_, _, _, _, args, _) => {
                for arg in args {
                    self.expr(arg, at, scope);
                }
            }
            Expr::Eval(side, main) => {
                self.expr(side, at, scope);
                self.expr(main, at, scope);
                self.same(ty(e), ty(main), at, e, "an eval's type and its value's");
            }
        }
    }

    /// Checks the pattern `pat`, which takes apart a value of type `matched` at the node `e` of `at`,
    /// and adds the locals it binds to `scope`.
    fn pattern(
        &self,
        pat: &Arc<PatternNode>,
        matched: &Arc<TypeNode>,
        at: &str,
        e: &ExprNode,
        scope: &mut Scope<Arc<TypeNode>>,
    ) {
        let pat_ty = pat.info.type_.as_ref().unwrap();
        self.same(
            pat_ty,
            matched,
            at,
            e,
            "a pattern's type and the value's it takes apart",
        );
        match &pat.pattern {
            Pattern::Var(var, anno) => {
                scope.push(&var.name.name, pat_ty.clone());
                self.require(anno.is_none(), || {
                    format!(
                        "in `{}`, the variable `{}` keeps a type annotation, at `{}`",
                        at,
                        var.name.to_string(),
                        e.expr.stringify().to_string()
                    )
                });
            }
            Pattern::Struct(tc, fields, _) => {
                self.require(
                    pat_ty.toplevel_tycon().as_deref() == Some(tc.as_ref()),
                    || {
                        format!(
                            "in `{}`, a struct taken apart as `{}` has the type `{}`",
                            at,
                            tc.to_string(),
                            pat_ty.to_string()
                        )
                    },
                );
                let field_tys = pat_ty.field_types(self.type_env);
                for (name, _, sub) in fields {
                    let i = self.field_index(pat_ty, name, at);
                    self.pattern(sub, &field_tys[i], at, e, scope);
                }
            }
            Pattern::Union(variant, _, sub) => {
                let union = Pattern::variant_union_tycon(variant).unwrap_or_else(|| {
                    self.fail(format!(
                        "in `{}`, the variant `{}` names no union",
                        at,
                        variant.to_string()
                    ))
                });
                self.require(pat_ty.toplevel_tycon().as_deref() == Some(&union), || {
                    format!(
                        "in `{}`, the variant `{}` is matched against the type `{}`",
                        at,
                        variant.to_string(),
                        pat_ty.to_string()
                    )
                });
                let i = self.field_index(pat_ty, &variant.name, at);
                self.pattern(sub, &pat_ty.field_types(self.type_env)[i], at, e, scope);
            }
        }
    }

    /// Takes out of `scope` the locals that `pattern` added for `pat`.
    fn unbind(pat: &PatternNode, scope: &mut Scope<Arc<TypeNode>>) {
        for var in pat.pattern.vars() {
            scope.pop(&var.name);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::validate_types;
    use crate::{
        ast::expr::expr_tyanno, elaboration::elaborate_at_max, fixstd::builtin::make_i64_ty,
    };

    /// A read of a local whose type differs from the one its `let` binding gives it is reported.
    /// The read is the argument of a call of a C function, whose argument types are trusted as
    /// written, so this is the only meeting place that sees it.
    #[test]
    #[should_panic(expected = "a local's type and its reference's")]
    fn test_a_local_read_at_a_type_other_than_its_binders_is_reported() {
        let source = r#"
module Main;

to_abs : I32 -> I32;
to_abs = |x| FFI_CALL[I32 abs(I32), x];

main : IO ();
main = eval to_abs(-3_I32); pure();
"#;
        let (mut prg, _) = elaborate_at_max(source, "type_agreement", 0);
        validate_types(&prg, "the test's program");

        let name = prg
            .symbols
            .values()
            .find(|s| s.generic_name.is(&["Main"], "to_abs"))
            .unwrap()
            .name
            .clone();
        let symbol = prg.symbols.get_mut(&name).unwrap();
        let lam = symbol.expr.clone().unwrap();
        let body = lam.get_lam_body();
        let call = body.get_let_value();
        let read = call.get_ffi_call_args()[0].set_type(make_i64_ty());
        symbol.expr =
            Some(lam.set_lam_body(body.set_let_value(call.set_ffi_call_args(vec![read]))));
        validate_types(&prg, "the test's program");
    }

    /// A type annotation left in a program is reported.
    #[test]
    #[should_panic(expected = "a type annotation remains")]
    fn test_a_remaining_type_annotation_is_reported() {
        let source = r#"
module Main;

to_abs : I32 -> I32;
to_abs = |x| FFI_CALL[I32 abs(I32), x];

main : IO ();
main = eval to_abs(-3_I32); pure();
"#;
        let (mut prg, _) = elaborate_at_max(source, "type_agreement", 0);
        validate_types(&prg, "the test's program");

        let name = prg
            .symbols
            .values()
            .find(|s| s.generic_name.is(&["Main"], "to_abs"))
            .unwrap()
            .name
            .clone();
        let symbol = prg.symbols.get_mut(&name).unwrap();
        let lam = symbol.expr.clone().unwrap();
        let body = lam.get_lam_body();
        let ty = body.type_.clone().unwrap();
        let annotated = expr_tyanno(body, ty.clone(), None).set_type(ty);
        symbol.expr = Some(lam.set_lam_body(annotated));
        validate_types(&prg, "the test's program");
    }

    /// A disagreement reported by an arity check names the stage of the program checked, like the
    /// rest of the checks.
    #[test]
    fn test_an_arity_disagreement_names_the_stage() {
        let source = r#"
module Main;

to_abs : I32 -> I32;
to_abs = |x| FFI_CALL[I32 abs(I32), x];

main : IO ();
main = eval to_abs(-3_I32); pure();
"#;
        let (mut prg, _) = elaborate_at_max(source, "type_agreement", 0);
        let name = prg
            .symbols
            .values()
            .find(|s| s.generic_name.is(&["Main"], "to_abs"))
            .unwrap()
            .name
            .clone();
        let symbol = prg.symbols.get_mut(&name).unwrap();
        let lam = symbol.expr.clone().unwrap();
        let mut params = lam.get_lam_params();
        params.push(params[0].clone());
        symbol.expr = Some(lam.set_lam_params(params));
        let panic = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            validate_types(&prg, "the test's program")
        }))
        .expect_err("the disagreement is reported");
        let message = panic.downcast_ref::<String>().unwrap();
        assert!(
            message.starts_with("type check of the test's program: in `Main::to_abs")
                && message.contains("a lambda's parameters and its type's differ in number"),
            "{}",
            message
        );
    }
}
