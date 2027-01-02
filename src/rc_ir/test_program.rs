//! Building a small RC IR program in a test: a program out of the names its bodies mention, and the
//! variables, types and type declarations a test writes its own bodies with.
//!
//! A pass that reads which name reaches which is checked by handing it a program whose content is
//! those mentions and nothing else. A function or a global here is built from the list of names
//! its body mentions.

use crate::ast::name::FullName;
use crate::ast::typedecl::Field;
use crate::ast::types::{
    kind_star, type_func, type_tyapp, type_tycon, TyCon, TyConInfo, TyConVariant, TypeNode,
};
use crate::fixstd::builtin::{make_array_ty, make_i64_ty};
use crate::rc_ir::ast::{
    FuncRef, RcExpr, RcExprNode, RcFunc, RcGlobalInit, RcProgram, RcRhs, RcVar,
};
use std::sync::Arc;

/// The name lowering gives a symbol of the program under test.
pub fn global_name(name: &str) -> FullName {
    FullName::from_strs(&["Main"], name)
}

/// A variable of type `I64` under `name`, carrying no source location or debug name.
pub fn var(name: FullName) -> RcVar {
    RcVar::without_source(name, make_i64_ty())
}

/// A body that mentions each of `mentions` — as the reference of a closure value — and returns the
/// last value it bound. A body mentioning nothing returns its own parameter.
fn body_mentioning(mentions: &[FullName]) -> RcExprNode {
    let last = FullName::local(&format!("v{}", mentions.len()));
    let mut body = RcExprNode::without_source(RcExpr::Ret(var(last)));
    for (i, mentioned) in mentions.iter().enumerate().rev() {
        body = RcExprNode::without_source(RcExpr::Let(
            var(FullName::local(&format!("v{}", i + 1))),
            RcRhs::Closure(
                FuncRef {
                    name: mentioned.clone(),
                },
                vec![],
            ),
            body,
        ));
    }
    body
}

/// A function of one `I64` parameter whose body mentions each of `mentions`.
pub fn func(name: FullName, mentions: &[FullName]) -> RcFunc {
    RcFunc::new(
        FuncRef { name },
        type_func(vec![make_i64_ty()], make_i64_ty()),
        vec![var(FullName::local("v0"))],
        None,
        make_i64_ty(),
        body_mentioning(mentions),
        None,
    )
}

/// A global value whose initializer mentions each of `mentions`.
pub fn global(symbol: FullName, mentions: &[FullName]) -> RcGlobalInit {
    RcGlobalInit {
        symbol,
        ty: make_i64_ty(),
        init: body_mentioning(mentions),
        owns_initializer: true,
        owns_storage: true,
    }
}

/// A program of `funcs` and `globals` reached through `roots`.
pub fn prog(funcs: Vec<RcFunc>, globals: Vec<RcGlobalInit>, roots: &[FullName]) -> RcProgram {
    RcProgram {
        funcs: funcs.into_iter().map(|f| (f.name.clone(), f)).collect(),
        globals,
        roots: roots.iter().cloned().collect(),
    }
}

/// The local variable `name` of type `ty`, carrying no source location or debug name.
pub fn local_var(name: &str, ty: Arc<TypeNode>) -> RcVar {
    RcVar::without_source(FullName::local(name), ty)
}

/// `Array I64`, a boxed type.
pub fn array_of_i64() -> Arc<TypeNode> {
    type_tyapp(make_array_ty(), make_i64_ty())
}

/// The type constructor `Test::<name>`, for a type a test declares itself.
pub fn test_tycon(name: &str) -> TyCon {
    TyCon::new(FullName::from_strs(&["Test"], name))
}

/// The type `Test::<name>`, whose declaration takes no type argument.
pub fn test_ty(name: &str) -> Arc<TypeNode> {
    type_tycon(&Arc::new(test_tycon(name)))
}

/// A declaration taking no type argument, holding the named fields in the order given.
pub fn test_tycon_info(
    variant: TyConVariant,
    is_unbox: bool,
    fields: Vec<(&str, Arc<TypeNode>)>,
) -> TyConInfo {
    TyConInfo {
        kind: kind_star(),
        variant,
        is_unbox,
        tyvars: vec![],
        fields: fields
            .into_iter()
            .map(|(name, ty)| Field::make(name.to_string(), ty, None))
            .collect(),
        source: None,
        document: None,
        punched_from: None,
    }
}
