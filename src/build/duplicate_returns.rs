//! Duplicates `ret` into the blocks that branch to it, so that a call in tail position is followed
//! directly by its `ret`.
//!
//! The optimization pipeline gathers the returns of a function into one block, and a call in tail
//! position then ends its own block with a branch to that one. A backend compiles a call as a jump
//! only where the `ret` is in the block of the call. The backends of x86-64 and AArch64 have
//! `CodeGenPrepare` undo the gathering (`dupRetToEnableTailCallOpts`), which it does for a target
//! whose `TargetLowering::mayBeEmittedAsTailCall` allows it. The WebAssembly backend leaves that
//! function at its default, which refuses, so the compiler undoes the gathering itself.

use crate::generator::module_functions;
use crate::misc::Map;
use inkwell::basic_block::BasicBlock;
use inkwell::builder::Builder;
use inkwell::module::Module;
use inkwell::values::{
    BasicValue, BasicValueEnum, CallSiteValue, FunctionValue, InstructionOpcode, InstructionValue,
    Operand, PhiValue,
};

/// Where a block of `module` branches unconditionally to a block that does nothing but return,
/// replaces the branch with a `ret`. A block that nothing branches to any more is deleted.
///
/// `module` must hold no unreachable block: such a block may read a value defined in any other
/// block, including one that is deleted here.
///
/// # Examples
/// ```text
/// then:                                    then:
///   %a = tail call i64 @f(i64 %n)            %a = tail call i64 @f(i64 %n)
///   br label %exit                           ret i64 %a
/// else:                              ->    else:
///   %b = tail call i64 @g(i64 %n)            %b = tail call i64 @g(i64 %n)
///   br label %exit                           ret i64 %b
/// exit:
///   %r = phi i64 [%a, %then], [%b, %else]
///   ret i64 %r
/// ```
pub(super) fn duplicate_returns(module: &Module) {
    let builder = module.get_context().create_builder();
    for function in module_functions(module) {
        duplicate_returns_of_function(function, &builder);
    }
}

/// `duplicate_returns` for one function. A block whose jump becomes a `ret` may itself do nothing
/// but return from then on, and the blocks that jump to it are then treated the same way.
fn duplicate_returns_of_function<'c>(function: FunctionValue<'c>, builder: &Builder<'c>) {
    let mut predecessors = predecessors_of_blocks(function);
    let mut returning_blocks: Vec<BasicBlock<'c>> = function
        .get_basic_block_iter()
        .filter(|block| return_of_block_that_only_returns(*block).is_some())
        .collect();
    while let Some(block) = returning_blocks.pop() {
        let ret = return_of_block_that_only_returns(block)
            .expect("a block that only returns stays one until it is visited");
        let Some(predecessors_of_block) = predecessors.remove(&block) else {
            assert_eq!(
                Some(block),
                function.get_first_basic_block(),
                "only the entry block has no predecessor in a function without unreachable blocks"
            );
            continue;
        };
        let (jumping, remaining): (Vec<Predecessor>, Vec<Predecessor>) = predecessors_of_block
            .into_iter()
            .partition(|predecessor| predecessor.jumps);
        if jumping.is_empty() {
            continue;
        }
        let returned = returned_value(ret);
        for Predecessor { block: from, .. } in &jumping {
            let value = returned.map(|value| value_on_edge(value, block, *from));
            let jump = from.get_terminator().unwrap();
            builder.position_before(&jump);
            build_return(builder, value, ret);
            jump.erase_from_basic_block();
            if return_of_block_that_only_returns(*from).is_some() {
                returning_blocks.push(*from);
            }
        }
        if remaining.is_empty() {
            // Beside its phi nodes the block defines no value, and `erase_phis_but` checks that no
            // other block reads one of those.
            ret.erase_from_basic_block();
            erase_phis_but(block, None);
            // SAFETY: Nothing branches to the block any more, and it defines no value.
            unsafe { block.delete() }.unwrap();
        } else {
            restrict_phis_to_edges(block, ret, &remaining, builder);
        }
    }
}

/// A block that branches to another one.
struct Predecessor<'c> {
    /// The block that ends with the branch.
    block: BasicBlock<'c>,
    /// Whether the branch is unconditional.
    jumps: bool,
}

/// The predecessors of each block of `function` that has any, one per edge.
fn predecessors_of_blocks<'c>(
    function: FunctionValue<'c>,
) -> Map<BasicBlock<'c>, Vec<Predecessor<'c>>> {
    let mut predecessors: Map<BasicBlock<'c>, Vec<Predecessor<'c>>> = Map::default();
    for block in function.get_basic_block_iter() {
        let terminator = block.get_terminator().unwrap();
        let successors: Vec<BasicBlock<'c>> = terminator
            .get_operands()
            .flatten()
            .filter_map(|operand| match operand {
                Operand::Block(successor) => Some(successor),
                Operand::Value(_) => None,
            })
            .collect();
        let jumps = terminator.get_opcode() == InstructionOpcode::Br && successors.len() == 1;
        for successor in successors {
            predecessors
                .entry(successor)
                .or_default()
                .push(Predecessor { block, jumps });
        }
    }
    predecessors
}

/// The `ret` of `block`, if the block does nothing but return. Beside the `ret`, such a block may
/// hold phi nodes and calls of `llvm.lifetime.end`. A copy of the `ret` can leave those calls out,
/// since returning ends the lifetime of every stack slot.
fn return_of_block_that_only_returns(block: BasicBlock) -> Option<InstructionValue> {
    let ret = block.get_terminator()?;
    let only_returns = ret.get_opcode() == InstructionOpcode::Return
        && block.get_instructions().all(|instruction| {
            instruction == ret
                || instruction.get_opcode() == InstructionOpcode::Phi
                || ends_the_life_of_a_stack_slot(instruction)
        });
    only_returns.then_some(ret)
}

/// Whether `instruction` is a call of the intrinsic `llvm.lifetime.end`.
fn ends_the_life_of_a_stack_slot(instruction: InstructionValue) -> bool {
    CallSiteValue::try_from(instruction)
        .ok()
        .and_then(|call| call.get_called_fn_value())
        .is_some_and(|callee| {
            callee
                .get_name()
                .to_bytes()
                .starts_with(b"llvm.lifetime.end")
        })
}

/// The value `ret` returns, or `None` where it returns `void`.
fn returned_value(ret: InstructionValue) -> Option<BasicValueEnum> {
    match ret.get_operand(0)? {
        Operand::Value(value) => Some(value),
        Operand::Block(_) => unreachable!("a `ret` takes no block"),
    }
}

/// The phi node of `block` that `value` is, or `None` for a value defined elsewhere.
fn phi_of_block<'c>(value: BasicValueEnum<'c>, block: BasicBlock<'c>) -> Option<PhiValue<'c>> {
    let instruction = value.as_instruction_value()?;
    (instruction.get_opcode() == InstructionOpcode::Phi && instruction.get_parent() == Some(block))
        .then(|| PhiValue::try_from(instruction).unwrap())
}

/// The value that `value`, read in `block`, has when control comes from the block `from`.
///
/// # Examples
/// For `%r = phi i64 [%a, %then], [%b, %else]` in `block`, `%r` coming from `then` is `%a`. A value
/// that is no phi node of `block` is itself.
fn value_on_edge<'c>(
    value: BasicValueEnum<'c>,
    block: BasicBlock<'c>,
    from: BasicBlock<'c>,
) -> BasicValueEnum<'c> {
    let Some(phi) = phi_of_block(value, block) else {
        return value;
    };
    phi.get_incomings()
        .find(|(_, incoming)| *incoming == from)
        .expect("a phi node has a value for every predecessor")
        .0
}

/// Builds a `ret` of `value` where `builder` stands, at the source location of `original`.
fn build_return<'c>(
    builder: &Builder<'c>,
    value: Option<BasicValueEnum<'c>>,
    original: InstructionValue<'c>,
) {
    let ret = match value {
        Some(value) => builder.build_return(Some(&value)),
        None => builder.build_return(None),
    }
    .unwrap();
    ret.set_debug_location(original.get_debug_location());
}

/// Leaves `block` with phi nodes for the edges from `remaining` alone. `block` does nothing but
/// return by `ret`, so only the phi node that `ret` returns has a reader. That one is rebuilt, and
/// the others are erased.
fn restrict_phis_to_edges<'c>(
    block: BasicBlock<'c>,
    ret: InstructionValue<'c>,
    remaining: &[Predecessor<'c>],
    builder: &Builder<'c>,
) {
    let returned_phi = returned_value(ret).and_then(|value| phi_of_block(value, block));
    if let Some(phi) = returned_phi {
        builder.position_before(&block.get_first_instruction().unwrap());
        let kept = builder
            .build_phi(phi.as_basic_value().get_type(), "")
            .unwrap();
        for predecessor in remaining {
            let value = value_on_edge(phi.as_basic_value(), block, predecessor.block);
            kept.add_incoming(&[(&value, predecessor.block)]);
        }
        ret.set_operand(0, kept.as_basic_value());
        erase_phis_but(block, Some(kept.as_instruction()));
    } else {
        erase_phis_but(block, None);
    }
}

/// Erases the phi nodes of `block` other than `kept`. None of them has a reader: `block` has no
/// successor, and every block of the function is reachable.
fn erase_phis_but<'c>(block: BasicBlock<'c>, kept: Option<InstructionValue<'c>>) {
    let phis: Vec<InstructionValue<'c>> = block
        .get_instructions()
        .filter(|instruction| {
            instruction.get_opcode() == InstructionOpcode::Phi && Some(*instruction) != kept
        })
        .collect();
    for phi in phis {
        assert!(
            phi.get_first_use().is_none(),
            "a phi node to be erased still has a reader: {}",
            phi
        );
        phi.erase_from_basic_block();
    }
}

#[cfg(test)]
mod tests {
    use super::duplicate_returns;
    use inkwell::context::Context;
    use inkwell::memory_buffer::MemoryBuffer;

    /// Runs `duplicate_returns` on the module `ir` and returns the lines of its function
    /// definitions, without comments and indentation. Fails the test if the result is not valid IR.
    fn definitions_after_duplicating(ir: &str) -> Vec<String> {
        let context = Context::create();
        let buffer = MemoryBuffer::create_from_memory_range_copy(ir.as_bytes(), "test_ir");
        let module = context
            .create_module_from_ir(buffer)
            .expect("the test's IR should parse");
        duplicate_returns(&module);
        module.verify().expect("the result should be valid");
        let printed = module.print_to_string().to_string();
        printed
            .lines()
            // A label is followed by a comment naming the predecessors of its block.
            .map(|line| line.split(';').next().unwrap().trim().to_string())
            .filter(|line| {
                !line.is_empty() && !line.starts_with("declare") && !line.starts_with("attributes")
            })
            .skip_while(|line| !line.starts_with("define"))
            .collect()
    }

    /// Each block that jumps to the shared `ret` returns the value it gave the phi node. This also
    /// holds through a block in between that has only a phi node. The blocks left without a
    /// predecessor are deleted.
    #[test]
    fn test_a_return_goes_into_every_block_that_jumps_to_it() {
        let ir = r#"
            declare i64 @f(i64)
            define i64 @g(i64 %n, i1 %c, i1 %d) {
            entry:
              br i1 %c, label %a, label %rest
            rest:
              br i1 %d, label %b, label %last
            a:
              %x = tail call i64 @f(i64 1)
              br label %inner
            b:
              %y = tail call i64 @f(i64 2)
              br label %inner
            last:
              %z = tail call i64 @f(i64 3)
              br label %exit
            inner:
              %p = phi i64 [ %x, %a ], [ %y, %b ]
              br label %exit
            exit:
              %r = phi i64 [ %p, %inner ], [ %z, %last ]
              ret i64 %r
            }
        "#;
        assert_eq!(
            definitions_after_duplicating(ir),
            [
                "define i64 @g(i64 %n, i1 %c, i1 %d) {",
                "entry:",
                "br i1 %c, label %a, label %rest",
                "rest:",
                "br i1 %d, label %b, label %last",
                "a:",
                "%x = tail call i64 @f(i64 1)",
                "ret i64 %x",
                "b:",
                "%y = tail call i64 @f(i64 2)",
                "ret i64 %y",
                "last:",
                "%z = tail call i64 @f(i64 3)",
                "ret i64 %z",
                "}",
            ]
        );
    }

    /// A shared `ret` that conditional branches reach as well stays for them, with a phi node of
    /// their edges alone.
    #[test]
    fn test_a_return_conditional_branches_reach_stays_for_them() {
        let ir = r#"
            declare i64 @f(i64)
            define i64 @g(i64 %n, i1 %c, i1 %d) {
            entry:
              br i1 %c, label %exit, label %next
            next:
              br i1 %d, label %exit, label %call
            call:
              %x = tail call i64 @f(i64 %n)
              br label %exit
            exit:
              %unread = phi i64 [ 0, %entry ], [ 1, %next ], [ 2, %call ]
              %r = phi i64 [ 7, %entry ], [ %n, %next ], [ %x, %call ]
              ret i64 %r
            }
        "#;
        assert_eq!(
            definitions_after_duplicating(ir),
            [
                "define i64 @g(i64 %n, i1 %c, i1 %d) {",
                "entry:",
                "br i1 %c, label %exit, label %next",
                "next:",
                "br i1 %d, label %exit, label %call",
                "call:",
                "%x = tail call i64 @f(i64 %n)",
                "ret i64 %x",
                "exit:",
                "%0 = phi i64 [ 7, %entry ], [ %n, %next ]",
                "ret i64 %0",
                "}",
            ]
        );
    }

    /// A shared `ret` that follows a call of `llvm.lifetime.end` is duplicated without the call.
    #[test]
    fn test_a_return_is_duplicated_past_the_end_of_a_stack_slot() {
        let ir = r#"
            declare i64 @f(i64)
            declare void @llvm.lifetime.end.p0(ptr)
            define i64 @g(i1 %c) {
            entry:
              %slot = alloca i64
              br i1 %c, label %call, label %exit
            call:
              %x = tail call i64 @f(i64 1)
              br label %exit
            exit:
              %r = phi i64 [ 7, %entry ], [ %x, %call ]
              call void @llvm.lifetime.end.p0(ptr %slot)
              ret i64 %r
            }
        "#;
        assert_eq!(
            definitions_after_duplicating(ir),
            [
                "define i64 @g(i1 %c) {",
                "entry:",
                "%slot = alloca i64, align 8",
                "br i1 %c, label %call, label %exit",
                "call:",
                "%x = tail call i64 @f(i64 1)",
                "ret i64 %x",
                "exit:",
                "%0 = phi i64 [ 7, %entry ]",
                "call void @llvm.lifetime.end.p0(ptr %slot)",
                "ret i64 %0",
                "}",
            ]
        );
    }

    /// A shared `ret void` goes into the blocks that jump to it, and a block that computes something
    /// before it returns stays shared.
    #[test]
    fn test_only_a_block_that_does_nothing_but_return_is_duplicated() {
        let ir = r#"
            declare void @f()
            define void @void_result(i1 %c) {
            entry:
              br i1 %c, label %call, label %exit
            call:
              tail call void @f()
              br label %exit
            exit:
              ret void
            }
            define i64 @computes(i64 %n, i1 %c) {
            entry:
              br i1 %c, label %call, label %exit
            call:
              tail call void @f()
              br label %exit
            exit:
              %r = add i64 %n, 1
              ret i64 %r
            }
        "#;
        assert_eq!(
            definitions_after_duplicating(ir),
            [
                "define void @void_result(i1 %c) {",
                "entry:",
                "br i1 %c, label %call, label %exit",
                "call:",
                "tail call void @f()",
                "ret void",
                "exit:",
                "ret void",
                "}",
                "define i64 @computes(i64 %n, i1 %c) {",
                "entry:",
                "br i1 %c, label %call, label %exit",
                "call:",
                "tail call void @f()",
                "br label %exit",
                "exit:",
                "%r = add i64 %n, 1",
                "ret i64 %r",
                "}",
            ]
        );
    }

    /// A `switch` that names the shared `ret` in several of its cases keeps one entry of the phi
    /// node for each of them.
    #[test]
    fn test_a_return_a_switch_reaches_by_several_cases_keeps_a_value_for_each() {
        let ir = r#"
            declare i64 @f(i64)
            define i64 @g(i64 %n) {
            entry:
              switch i64 %n, label %call [
                i64 0, label %exit
                i64 1, label %exit
              ]
            call:
              %x = tail call i64 @f(i64 %n)
              br label %exit
            exit:
              %r = phi i64 [ 7, %entry ], [ 7, %entry ], [ %x, %call ]
              ret i64 %r
            }
        "#;
        assert_eq!(
            definitions_after_duplicating(ir),
            [
                "define i64 @g(i64 %n) {",
                "entry:",
                "switch i64 %n, label %call [",
                "i64 0, label %exit",
                "i64 1, label %exit",
                "]",
                "call:",
                "%x = tail call i64 @f(i64 %n)",
                "ret i64 %x",
                "exit:",
                "%0 = phi i64 [ 7, %entry ], [ 7, %entry ]",
                "ret i64 %0",
                "}",
            ]
        );
    }

    /// A shared `ret` of a value its own block does not define, here a phi node of the head of a
    /// loop, returns that value from every block that jumps to it.
    #[test]
    fn test_a_return_of_a_value_defined_elsewhere_is_duplicated_with_it() {
        let ir = r#"
            declare void @f()
            define i64 @g(i64 %n) {
            entry:
              br label %head
            head:
              %i = phi i64 [ 0, %entry ], [ %next, %body ]
              %done = icmp eq i64 %i, %n
              br i1 %done, label %call, label %body
            body:
              %next = add i64 %i, 1
              %odd = trunc i64 %i to i1
              br i1 %odd, label %exit, label %head
            call:
              call void @f()
              br label %exit
            exit:
              %unread = phi i64 [ 1, %body ], [ 2, %call ]
              ret i64 %i
            }
        "#;
        assert_eq!(
            definitions_after_duplicating(ir),
            [
                "define i64 @g(i64 %n) {",
                "entry:",
                "br label %head",
                "head:",
                "%i = phi i64 [ 0, %entry ], [ %next, %body ]",
                "%done = icmp eq i64 %i, %n",
                "br i1 %done, label %call, label %body",
                "body:",
                "%next = add i64 %i, 1",
                "%odd = trunc i64 %i to i1",
                "br i1 %odd, label %exit, label %head",
                "call:",
                "call void @f()",
                "ret i64 %i",
                "exit:",
                "ret i64 %i",
                "}",
            ]
        );
    }
}
