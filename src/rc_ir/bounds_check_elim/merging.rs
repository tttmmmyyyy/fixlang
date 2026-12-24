//! Merging range checks: where code checks one index after another against one size, and the indices
//! differ by constants, the checks are made at once, by comparing the largest index alone.
//!
//! The case it serves is code that writes a few elements at a time at a place the pass cannot bound:
//!
//! ```text
//! dest.set(i, a).set(i + 1, b).set(i + 2, c)
//! ```
//!
//! Where `i` is non-negative, `i + 2 < dest.@size` says that all three writes are in range. So the
//! first write is preceded by a check of the three indices (`ArrayCheckRangesOp`), and the writes
//! check nothing. Where the comparison fails, that check finds the first of the indices that is out
//! of range, and stops the program with the message the check of that index would have given.
//!
//! The program is stopped no later than it was, and may be stopped earlier: at the first of the
//! checks merged. So checks are merged only across operations that do nothing but compute their
//! result (`only_computes_past_its_checks`), and that touch no value whose release may run code of
//! the program: a `set` releases the element it replaces, and a value may be released where it is
//! last used. No effect is lost, and no other error comes first.

use super::facts::Term;
use crate::ast::builtin_op::BuiltinOp;
use crate::ast::name::FullName;
use crate::ast::type_env::TypeEnv;
use crate::fixstd::builtin::{
    make_i64_ty, ArrayCheckRangeOp, ArrayCheckRangesOp, ArrayGetSizeOp, ArraySetOp, ArraySwapOp,
    ArrayUnsafeGetBoundsUncheckedOp, BitwiseOp, BoolNegOp, CastFloatOp, CastIntToFloatOp,
    CastIntegralOp, FloatAddOp, FloatEqOp, FloatLessThanOp, FloatLessThanOrEqOp, FloatLitOp,
    FloatMulOp, FloatNegOp, FloatSubOp, IntAddOp, IntEqOp, IntLessThanOp, IntLessThanOrEqOp,
    IntLitOp, IntMulOp, IntNegOp, IntSubOp, MakeStructOp, MakeUnionOp, ShiftOp, StructGetOp,
    UnaryBitOp,
};
use crate::misc::{grow_stack, Map};
use crate::rc_ir::ast::{RangeBound, RcExpr, RcExprNode, RcRhs, RcVar};
use crate::rc_ir::rename::{copy_suffix, copy_tag};

/// What the pass knows of a range check that is left in the program, at the place it stands.
#[derive(Clone)]
pub(super) struct CheckLeft {
    /// The term the index was computed from by adding constants, or `None` where the index is a
    /// constant.
    pub(super) base: Option<Term>,
    /// What was added to the base, wrapping around as the index did, or the index where it is a
    /// constant.
    pub(super) offset: i64,
    /// The size the index is checked against.
    pub(super) size: Term,
    /// The largest number the index is known to be no smaller than, where one is known.
    pub(super) lower_bound: Option<i128>,
}

/// The groups of checks among `left` to merge in `node`, each under the variable bound to the
/// operation that makes the first check. `left` holds the checks of each operation, in the order the
/// operation makes them, under the variable bound to it.
pub(super) fn find_groups(
    node: &RcExprNode,
    left: &Map<FullName, Vec<CheckLeft>>,
    type_env: &TypeEnv,
) -> Map<FullName, Group> {
    let mut finder = GroupFinder {
        left,
        type_env,
        open: None,
        groups: Map::default(),
    };
    finder.visit(node);
    finder.groups
}

/// Checks to be merged: each checks an index that is the first one plus a constant, against one
/// size.
pub(super) struct Group {
    /// The variable bound to the operation that makes the first check.
    first_op: FullName,
    /// The first check.
    first: CheckLeft,
    /// The index of each check less the first index, in the order the checks are made. Each is such
    /// that the index is non-negative unless the sum wraps around.
    pub(super) offsets: Vec<i64>,
    /// The variables bound to the operations that make the checks.
    pub(super) ops: Vec<FullName>,
}

impl Group {
    /// The group of the checks `checks` of the operation bound to `x`, where they are such a group.
    fn of(x: &RcVar, checks: &[CheckLeft]) -> Option<Group> {
        let mut group = Group {
            first_op: x.name.clone(),
            first: checks[0].clone(),
            offsets: vec![],
            ops: vec![],
        };
        group.join(x, checks).then_some(group)
    }

    /// Add the checks `checks` of the operation bound to `x`, where every one of them belongs.
    /// Returns whether they were added.
    fn join(&mut self, x: &RcVar, checks: &[CheckLeft]) -> bool {
        let Some(offsets) = checks
            .iter()
            .map(|check| self.offset_of(check))
            .collect::<Option<Vec<i64>>>()
        else {
            return false;
        };
        self.offsets.extend(offsets);
        self.ops.push(x.name.clone());
        true
    }

    /// The index of `check` less the first index, where `check` belongs to the group.
    fn offset_of(&self, check: &CheckLeft) -> Option<i64> {
        if check.base != self.first.base || check.size != self.first.size {
            return None;
        }
        let least_first = self.first.lower_bound.filter(|least| *least >= 0)?;
        let offset = check.offset.wrapping_sub(self.first.offset);
        (least_first + offset as i128 >= 0).then_some(offset)
    }
}

/// A walk that finds the groups of checks to merge.
struct GroupFinder<'a> {
    /// The checks left of each operation that makes one.
    left: &'a Map<FullName, Vec<CheckLeft>>,
    type_env: &'a TypeEnv,
    /// The group the next check may join.
    open: Option<Group>,
    /// The groups found, under the variable bound to the operation that makes the first check.
    groups: Map<FullName, Group>,
}

impl GroupFinder<'_> {
    /// Find the groups in `node`.
    fn visit(&mut self, node: &RcExprNode) {
        grow_stack(|| {
            let mut node = node;
            loop {
                node = match node.expr.as_ref() {
                    RcExpr::Let(x, rhs, k) => {
                        self.visit_binding(x, rhs);
                        k
                    }
                    RcExpr::DestructureUnboxed(container, _, k) => {
                        self.read([container]);
                        k
                    }
                    RcExpr::Eval(x, k) => {
                        self.read([x]);
                        k
                    }
                    RcExpr::Retain(_, _, _, k) | RcExpr::Release(_, _, _, k) => {
                        self.close();
                        k
                    }
                    RcExpr::Ret(_) => return self.close(),
                }
            }
        })
    }

    /// Take the binding of `x` to `rhs` into account.
    fn visit_binding(&mut self, x: &RcVar, rhs: &RcRhs) {
        match rhs {
            RcRhs::Var(y) => {
                self.read([y]);
            }
            RcRhs::Closure(_, captures) => {
                self.read(captures);
            }
            RcRhs::App(..) => self.close(),
            RcRhs::Match(_, arms) => {
                self.close();
                for arm in arms {
                    self.visit(&arm.body);
                }
            }
            RcRhs::Builtin(op, args) => {
                if self.read(args) || !only_computes_past_its_checks(op.as_ref()) {
                    self.close();
                } else if let Some(checks) = self.left.get(&x.name) {
                    let joined = self.open.as_mut().is_some_and(|open| open.join(x, checks));
                    if !joined {
                        self.close();
                        self.open = Group::of(x, checks);
                    }
                }
            }
        }
    }

    /// Take a read of `vars` into account. Returns whether it may run code of the program, over
    /// which no check is moved: the first read of a global value runs its initializer, and a value
    /// read for the last time is released.
    fn read<'v>(&mut self, vars: impl IntoIterator<Item = &'v RcVar>) -> bool {
        let may_run_code = vars
            .into_iter()
            .any(|var| !var.name.is_local() || var.ty.release_may_run_code(self.type_env));
        if may_run_code {
            self.close();
        }
        may_run_code
    }

    /// Let no later check join the open group, and record the group where it merges any checks.
    fn close(&mut self) {
        let Some(group) = self.open.take() else {
            return;
        };
        if group.offsets.len() < 2 {
            return;
        }
        self.groups.insert(group.first_op.clone(), group);
    }
}

/// `node` after a check of the index the operation `op` applied to `args` checks first, plus each of
/// `offsets`, against the size `op` checks it against. The variables bound are named after `x`, the
/// one bound to `op`.
pub(super) fn check_before(
    x: &RcVar,
    op: &dyn BuiltinOp,
    args: &[RcVar],
    offsets: &[i64],
    node: RcExprNode,
) -> RcExprNode {
    let mint = |hint: &str| {
        let mut name = x.name.clone();
        name.name
            .push_str(&copy_suffix(copy_tag::MERGED_CHECK, hint));
        RcVar::without_source(name, make_i64_ty())
    };
    let source = node.source.clone();
    let bind = |var: RcVar, op: Box<dyn BuiltinOp>, args: Vec<RcVar>, k: RcExprNode| {
        RcExprNode::new(
            RcExpr::Let(var, RcRhs::Builtin(op, args), k),
            source.clone(),
        )
    };
    let check = op.range_checks()[0];
    let index = args[check.index_arg].clone();
    let check_against = |size: RcVar| {
        let op = ArrayCheckRangesOp::new(index.name.clone(), size.name.clone(), offsets.to_vec());
        bind(mint("Checked"), Box::new(op), vec![index, size], node)
    };
    match check.bound {
        RangeBound::Value(size) => check_against(args[size].clone()),
        RangeBound::SizeOf(array) => {
            let array = args[array].clone();
            let size = mint("Size");
            let op = ArrayGetSizeOp::new(array.name.clone());
            bind(size.clone(), Box::new(op), vec![array], check_against(size))
        }
    }
}

/// Whether `op` does nothing but compute its result, once the range checks it makes pass: it has no
/// effect, runs no other code of the program, and stops for no other reason. A check a build makes
/// only because an option asks for it (`--check-integer-operations`) is no such reason here, since
/// which of two errors stops the program is left to the compiler.
fn only_computes_past_its_checks(op: &dyn BuiltinOp) -> bool {
    let op = op.as_any();
    op.is::<IntLitOp>()
        || op.is::<FloatLitOp>()
        || op.is::<CastIntegralOp>()
        || op.is::<CastFloatOp>()
        || op.is::<CastIntToFloatOp>()
        || op.is::<ShiftOp>()
        || op.is::<BitwiseOp>()
        || op.is::<UnaryBitOp>()
        || op.is::<IntAddOp>()
        || op.is::<IntSubOp>()
        || op.is::<IntMulOp>()
        || op.is::<IntNegOp>()
        || op.is::<IntEqOp>()
        || op.is::<IntLessThanOp>()
        || op.is::<IntLessThanOrEqOp>()
        || op.is::<FloatAddOp>()
        || op.is::<FloatSubOp>()
        || op.is::<FloatMulOp>()
        || op.is::<FloatNegOp>()
        || op.is::<FloatEqOp>()
        || op.is::<FloatLessThanOp>()
        || op.is::<FloatLessThanOrEqOp>()
        || op.is::<BoolNegOp>()
        || op.is::<MakeStructOp>()
        || op.is::<MakeUnionOp>()
        || op.is::<StructGetOp>()
        || op.is::<ArrayGetSizeOp>()
        || op.is::<ArrayUnsafeGetBoundsUncheckedOp>()
        || op.is::<ArrayCheckRangeOp>()
        || op.is::<ArraySetOp>()
        || op.is::<ArraySwapOp>()
}
