//! A builtin operation for a test, which declares of its operands what the test says.

use crate::ast::builtin_op::{unique_check_on_boxed_leaf, BuiltinOp};
use crate::ast::name::FullName;
use crate::ast::type_env::TypeEnv;
use crate::ast::types::TypeNode;
use crate::generator::{Generator, Object};
use crate::rc_ir::ast::{RcExpr, RcExprNode, RcRhs, RcVar, UniqueCheckOperand};
use crate::rc_ir::leaf_map::boxed_leaf_paths;
use crate::rc_ir::locality::ExtShape;
use crate::rc_ir::provenance::{LeafOrigin, Provenance};
use serde::{Deserialize, Serialize};
use std::any::Any;
use std::sync::Arc;

/// An operation that owns its operands, except for what the methods below make it declare. It
/// generates no code.
#[derive(Clone, Serialize, Deserialize)]
pub struct OperandsOp {
    /// The names of the operands.
    operands: Vec<FullName>,
    /// The operand the operation borrows.
    borrowed: Option<usize>,
    /// The operand whose first boxed leaf the operation tests for uniqueness.
    tested: Option<usize>,
    /// The operand the operation declares its result to be.
    passed_through: Option<usize>,
}

impl OperandsOp {
    /// An operation on the local variables `operands`.
    pub fn new(operands: &[&str]) -> OperandsOp {
        OperandsOp {
            operands: operands.iter().map(|name| FullName::local(name)).collect(),
            borrowed: None,
            tested: None,
            passed_through: None,
        }
    }

    /// This operation borrowing operand `i`.
    pub fn borrowing(self, i: usize) -> OperandsOp {
        OperandsOp {
            borrowed: Some(i),
            ..self
        }
    }

    /// This operation testing whether operand `i` is unique.
    pub fn testing_uniqueness_of(self, i: usize) -> OperandsOp {
        OperandsOp {
            tested: Some(i),
            ..self
        }
    }

    /// This operation passing operand `i` through to its result.
    pub fn passing_through(self, i: usize) -> OperandsOp {
        OperandsOp {
            passed_through: Some(i),
            ..self
        }
    }

    /// The body `let r = <this operation>; ret r`, whose operands and result are of type `ty`.
    pub fn into_body(self, ty: &Arc<TypeNode>) -> RcExprNode {
        let var = |name: &FullName| RcVar::without_source(name.clone(), ty.clone());
        let operands = self.operands.iter().map(var).collect();
        let result = var(&FullName::local("r"));
        RcExprNode::without_source(RcExpr::Let(
            result.clone(),
            RcRhs::Builtin(Box::new(self), operands),
            RcExprNode::without_source(RcExpr::Ret(result)),
        ))
    }
}

#[typetag::serde]
impl BuiltinOp for OperandsOp {
    fn generate<'c, 'm>(&self, _gc: &mut Generator<'c, 'm>, _ty: &Arc<TypeNode>) -> Object<'c> {
        unreachable!("a test reading the declarations of an operation generates no code")
    }

    fn free_vars_mut(&mut self) -> Vec<&mut FullName> {
        self.operands.iter_mut().collect()
    }

    fn name(&self) -> String {
        "operands_op".to_string()
    }

    fn borrows_operand(&self, i: usize, _arg_tys: &[Arc<TypeNode>], _type_env: &TypeEnv) -> bool {
        self.borrowed == Some(i)
    }

    fn unique_check_operand(
        &self,
        arg_tys: &[Arc<TypeNode>],
        type_env: &TypeEnv,
    ) -> Option<UniqueCheckOperand> {
        let i = self.tested?;
        let leaf = boxed_leaf_paths(&arg_tys[i], type_env)
            .into_iter()
            .next()
            .expect("the operand tested for uniqueness has a boxed leaf");
        unique_check_on_boxed_leaf(i, leaf, arg_tys, type_env)
    }

    fn result_prov(
        &self,
        result_ty: &Arc<TypeNode>,
        _arg_tys: &[Arc<TypeNode>],
        type_env: &TypeEnv,
    ) -> Provenance {
        match self.passed_through {
            Some(i) => Provenance::arg_passthrough(result_ty, type_env, i),
            None => Provenance::uniform(result_ty, type_env, LeafOrigin::Unknown),
        }
    }

    fn result_locality(
        &self,
        result_ty: &Arc<TypeNode>,
        _arg_tys: &[Arc<TypeNode>],
        type_env: &TypeEnv,
    ) -> ExtShape {
        ExtShape::always(result_ty, type_env)
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}
