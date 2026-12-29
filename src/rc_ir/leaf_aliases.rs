//! Which boxed leaves of one body's variables may denote the same object.

use crate::ast::name::FullName;
use crate::ast::type_env::TypeEnv;
use crate::graph::reachable_nodes;
use crate::misc::Map;
use crate::rc_ir::ast::{FieldPath, RcVar, VarPath};
use crate::rc_ir::leaf_map::{boxed_leaf_paths, boxed_leaves_under};
use crate::rc_ir::ownership::{alias_step, AliasStep, VarTable};

/// The alias edges (`alias_step`) between the boxed leaves of one body's variables. It answers which
/// leaves may denote an object that a given leaf may denote.
///
/// Following the edges back from a leaf reaches its entries: the leaves where the objects it may
/// denote come into the body. Following them forward from an entry reaches every leaf that may
/// denote the entry's object.
///
/// `origin` answers the backward half for one leaf, as a set of candidates. In a body of many joins,
/// the candidates of all the leaves together can grow with the square of the body's size. This graph
/// holds each edge once, so it grows with the body's size.
#[derive(Default)]
pub(crate) struct LeafAliases {
    /// Every boxed leaf of the body's variables. The other fields name a leaf by its index here.
    leaves: Vec<VarPath>,
    /// The index of each leaf.
    indices: Map<VarPath, usize>,
    /// For each leaf, the leaves of other variables that its value may come from.
    sources: Vec<Vec<usize>>,
    /// The edges of `sources` reversed: for each leaf, the leaves whose value may come from it.
    takers: Vec<Vec<usize>>,
    /// For each leaf, whether it may denote an object coming into the body at its own binding: made
    /// by an operation or a call, passed in, or read out of a boxed container or a global.
    is_entry: Vec<bool>,
}

impl LeafAliases {
    /// The alias edges between the boxed leaves of the variables of `vars`.
    pub(crate) fn of(vars: &VarTable, type_env: &TypeEnv) -> LeafAliases {
        let mut aliases = LeafAliases::default();
        for (name, ty) in &vars.var_tys {
            for path in boxed_leaf_paths(ty, type_env) {
                let leaf = (name.clone(), path);
                aliases.indices.insert(leaf.clone(), aliases.leaves.len());
                aliases.leaves.push(leaf);
            }
        }
        let count = aliases.leaves.len();
        aliases.sources = vec![vec![]; count];
        aliases.takers = vec![vec![]; count];
        aliases.is_entry = vec![false; count];
        for index in 0..count {
            let (name, path) = &aliases.leaves[index];
            let (sources, is_entry) = match alias_step(vars, type_env, name, path) {
                AliasStep::Stops => (vec![], true),
                AliasStep::Projects(source) => (vec![source], false),
                AliasStep::Joins(arm_results) => (arm_results, false),
                AliasStep::Gathers(gathered) => (
                    gathered.operand_units.into_iter().collect(),
                    gathered.produced_here,
                ),
            };
            aliases.is_entry[index] = is_entry;
            for (source, source_path) in &sources {
                aliases.add_edges(vars, type_env, index, source, source_path);
            }
        }
        aliases
    }

    /// Record that the leaf at `index` may be any boxed leaf of `source` under `source_path`.
    fn add_edges(
        &mut self,
        vars: &VarTable,
        type_env: &TypeEnv,
        index: usize,
        source: &FullName,
        source_path: &[usize],
    ) {
        // A name the table does not hold is a global.
        let Some(source_ty) = vars.var_tys.get(source) else {
            assert!(
                source.is_global(),
                "a boxed leaf aliases the local `{}`, which the body does not bind",
                source.to_string()
            );
            self.is_entry[index] = true;
            return;
        };
        let prior_edge_count = self.sources[index].len();
        for source_leaf in boxed_leaves_under(source_ty, source_path, type_env) {
            let source_index = self.indices[&(source.clone(), source_leaf)];
            self.sources[index].push(source_index);
            self.takers[source_index].push(index);
        }
        assert!(
            self.sources[index].len() > prior_edge_count,
            "a boxed leaf aliases `{}`{:?}, which holds no boxed leaf",
            source.to_string(),
            source_path
        );
    }

    /// The boxed leaves that may denote an object some boxed leaf of `v` under `path` may denote,
    /// those of `v` itself included, each once. They are taken from the whole body, so some of their
    /// variables may be out of scope at the program point the caller is looking at.
    ///
    /// # Examples
    /// In a body `let x = t.@0; let y = t.@0; ...` whose parameter `t` is a tuple with an array in
    /// field 0, the aliases of `x` are `x`, `y` and field 0 of `t`.
    pub(crate) fn aliases_of(
        &self,
        type_env: &TypeEnv,
        v: &RcVar,
        path: &FieldPath,
    ) -> impl Iterator<Item = &VarPath> {
        let asked: Vec<usize> = boxed_leaves_under(&v.ty, path, type_env)
            .map(|leaf| self.indices[&(v.name.clone(), leaf)])
            .collect();
        // Go forward from the leaves asked about as well as from their entries. A leaf of a variant
        // that a union value does not have denotes no object, so it may reach no entry.
        let starts = reachable_nodes(&self.sources, asked.clone())
            .into_iter()
            .filter(|index| self.is_entry[*index])
            .chain(asked)
            .collect();
        reachable_nodes(&self.takers, starts)
            .into_iter()
            .map(|index| &self.leaves[index])
    }
}
