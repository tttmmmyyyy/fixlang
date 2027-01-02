//! The RC intermediate language (RC IR).
//!
//! RC IR is an A-normal form with a fixed evaluation order, explicit `Retain`/`Release` nodes, and
//! globally unique local names. Lowering translates the AST into it, so that both code generation
//! and reference-counting optimizations read explicit reference-counting operations from a single
//! representation.

pub mod ast;
pub mod borrow;
pub mod bounds_check_elim;
pub mod codegen;
pub mod dead_code_elim;
pub mod leaf_aliases;
pub mod leaf_map;
pub mod lend;
pub mod locality;
pub mod lower;
pub mod ownership;
pub mod print;
pub mod provenance;
pub mod rc_insert;
pub mod rename;
pub mod simplify;
pub mod specialization;
#[cfg(test)]
pub mod test_op;
#[cfg(test)]
pub mod test_program;
pub mod unique_check_elim;
pub mod unproved;
pub mod validate;
pub mod value_flow;
