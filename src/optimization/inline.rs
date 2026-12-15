//! Put the body of a global where the program names it.
//!
//! Putting a body where the name of its global stood takes away a call the program would make, and
//! leaves the body among the expressions around that name, where the passes below read it.
//!
//! What a copy of a global costs, and where it may be put, is what `InlineCost` holds:
//! `may_be_inlined_at_non_call_site` answers for the places a global is named, and
//! `may_be_inlined_at_call_site` for the places it is called. A round of substitution leaves a
//! lambda applied where it stands, so a symbol the round rewrote is run to the fixpoint of
//! `let_elimination` and `application_inlining` (`inline_local`), which reduces that shape.
//!
//! Globals that name each other in a cycle never reach a program that stops changing, which is why
//! the rewriting is bounded: `MAX_ROUNDS` bounds the rounds, and `MAX_NODES_SUBSTITUTED_PER_ROUND`
//! bounds what one round adds to a symbol.

use crate::{
    ast::{
        expr::{Expr, ExprNode},
        name::FullName,
        program::{Program, Symbol},
        traverse::{EndVisitResult, ExprVisitor, VisitState},
        type_env::TypeEnv,
        types::TypeNode,
    },
    constants::STD_NAME,
    fixstd::stdlib::is_std_fix,
    misc::{map_on_compiler_threads, Map, Set},
    optimization::{
        inline_local, let_elimination::create_global_lambda_to_arity_map,
        rename::substitute_free_names,
    },
    parse::sourcefile::Span,
    rc_ir::locality::ExtShape,
};
use std::{mem, sync::Arc};

/// The `complexity` a body may reach and still be put where it is called.
///
/// What `complexity` weighs is what a copy of the body costs at a call site against the call it
/// saves.
/// It measures the expression the optimizer holds; the instructions the body finally generates
/// exceed it, as reference counting and the bounds checks still to be inserted feed them too.
const INLINE_COST_THRESHOLD: usize = 30;

/// The `complexity` a struct construction may reach and still be put wherever the global holding
/// it is named.
///
/// Every name gets a copy, and the passes after inlining hold all the copies a function receives.
/// For wide structures, the memory those passes take grows faster than the copies, and a function
/// that reads a wide structure from thousands of places runs out of memory.
/// `MAX_NODES_SUBSTITUTED_PER_ROUND` bounds only what one round adds, so it does not prevent this.
/// A construction of literals counts one for itself and one for each literal, so the bound admits
/// seven fields: enough for the structures worth copying, such as an empty structure, a pair or a
/// vector of three, and far below the width where memory runs out.
const MAX_COMPLEXITY_OF_A_CONSTRUCTION_AT_EVERY_NAME: usize = 8;

/// The nodes one round of substitution may add to a symbol's expression.
///
/// `inline_local` runs after a round of substitution and reduces what it leaves, so the symbol ends
/// the round at what that pass makes of the nodes this bound let in.
///
/// The bound is counted in `node_count`, where `INLINE_COST_THRESHOLD` is counted in `complexity`,
/// and the two counts answer different questions. `complexity` weighs what a copy of a body costs
/// the program that runs, so a `let` binding one name to another counts nothing. `node_count`
/// weighs what a copy costs the compiler that holds it, so every node counts, however little code
/// it generates.
///
/// Globals that name each other in a cycle are why the bound is counted in `node_count`. None of
/// them calls itself, so `is_self_recursive` never stops the substitution, and each round puts the
/// cycle into each member again. What accumulates is the renaming a substitution leaves behind —
/// `let x = p; let p = x;` per turn — which `complexity` counts as nothing, so no ceiling expressed
/// in it can ever be reached. A ring of three globals doubles each of them per round — 6, 10, 18,
/// 34, 66 nodes and on — while `complexity` reads 3 throughout, and a ring whose members carry two
/// thousand renamings apiece exhausts the compiler's stack and aborts the build.
///
/// The bound is on the growth of one round, so a symbol that has already grown large still takes
/// the substitutions of the rounds that follow, a one-node alias among them, which the passes after
/// inlining then read. A cycle therefore grows by at most this many nodes in each of `MAX_ROUNDS`
/// rounds.
///
/// It is set above what a round of a corpus program asks for. Measured over LangArena's fifty
/// programs and the standard library, with the bound lifted so that every substitution is taken,
/// the largest round asks for 5,166 nodes and the 99th percentile for 657, over 3,516
/// symbol-rounds. This leaves the largest of them a tenth of the bound.
///
/// A program that asks for more than this in one round takes the rest in the rounds that follow,
/// and reaches the same program where `MAX_ROUNDS` rounds are enough for it. A function of one
/// hundred and sixty branches, each building a string the way LangArena's
/// `Calculator::_right_hand_side` does, compiles to the same symbols as an unbounded compiler.
const MAX_NODES_SUBSTITUTED_PER_ROUND: usize = 50000;

/// How many times `run` rewrites the program before it stops asking for more.
///
/// Inlining reaches its result by rewriting until nothing changes, and a program whose global
/// definitions name each other in a cycle never gets there: the rewriting goes around the cycle
/// instead. A round doubles how far each name has been followed, so a chain of definitions L long
/// settles in about log2(L) rounds — the standard library and every program measured alongside it
/// settle within five, and a chain 500 long within eleven.
///
/// Ten covers what a program of any ordinary depth needs. `MAX_NODES_SUBSTITUTED_PER_ROUND` bounds
/// what a cycle adds in each of those rounds.
const MAX_ROUNDS: usize = 10;

/// Substitute the definitions of globals into the places that name them, round after round until the
/// program stops changing or `MAX_ROUNDS` rounds have passed. A global that nothing names, and that
/// is neither the entry point nor exported, is dropped along the way.
///
/// A global whose body costs no more to hold in several places than in one
/// (`is_free_to_duplicate`), a lambda wrapping a builtin operation, and a global that is one name
/// standing for another go wherever the name occurs, the operands of builtin operations included;
/// a lambda small enough (`INLINE_COST_THRESHOLD`) goes into the calls of it. A body that calls
/// itself stays where it is.
///
/// Under `develop_mode`, each round also substitutes into the symbols it passes through untouched,
/// and fails where that would change one. Under `trace_uniqueness`, the body of a standard-library
/// function put at a name takes the source of the expression naming it
/// (`Inliner::body_inlined_at`).
pub fn run(prg: &mut Program, develop_mode: bool, trace_uniqueness: bool, num_threads: usize) {
    let mut stable_symbols = Set::default();
    let mut rewritten = Set::default();
    for _ in 0..MAX_ROUNDS {
        unmark_stable_symbols_naming(prg, &rewritten, &mut stable_symbols);
        rewritten.clear();
        if !run_one(
            prg,
            develop_mode,
            trace_uniqueness,
            &mut stable_symbols,
            &mut rewritten,
            num_threads,
        ) {
            break;
        }
    }
}

/// Take out of `stable_symbols` each symbol that names a symbol in `rewritten`.
///
/// Whether a body may be put at a name, and how much of a round's budget a copy of it takes, are
/// read from the expression of the symbol the name names (`calculate_inline_costs`). So a symbol
/// that a round left unchanged without a refusal stays unchanged until a symbol it names gets a new
/// expression.
fn unmark_stable_symbols_naming(
    prg: &Program,
    rewritten: &Set<FullName>,
    stable_symbols: &mut Set<FullName>,
) {
    if rewritten.is_empty() {
        return;
    }
    stable_symbols.retain(|name| match prg.symbols.get(name) {
        Some(sym) => !sym.expr.as_ref().unwrap().has_free_var_in(rewritten),
        // A symbol the program dropped is passed through by no round.
        None => false,
    });
}

/// One round of `run`: substitute into each symbol once and discard the symbols nothing names.
/// Returns whether the program changed.
///
/// Every symbol reads the bodies of the others as they were when the round began, so the symbols
/// are rewritten independently of one another, on up to `num_threads` threads.
///
/// # Arguments
/// * `develop_mode` — whether to substitute into each symbol of `stable_symbols` too, and fail where
///   that would change it.
/// * `trace_uniqueness` — whether the body of a standard-library function put at a name takes the
///   source of the expression naming it.
/// * `stable_symbols` — the symbols with nothing to substitute into them until a symbol they name
///   gets a new expression, carried from round to round: a symbol listed here is passed through
///   untouched, and a symbol this round leaves unchanged joins it.
/// * `rewritten` — receives the name of each symbol this round substitutes into.
/// * `num_threads` — how many threads the symbols are rewritten on.
fn run_one(
    prg: &mut Program,
    develop_mode: bool,
    trace_uniqueness: bool,
    stable_symbols: &mut Set<FullName>,
    rewritten: &mut Set<FullName>,
    num_threads: usize,
) -> bool {
    let costs = calculate_inline_costs(prg, num_threads);
    let symbols = mem::take(&mut prg.symbols);
    let global_lambda_to_arity = create_global_lambda_to_arity_map(&symbols);
    let root_value_names = prg.root_value_names();
    let round = InlineRound {
        costs: &costs,
        symbols: &symbols,
        global_lambda_to_arity: &global_lambda_to_arity,
        root_value_names: &root_value_names,
        stable_symbols,
        develop_mode,
        trace_uniqueness,
    };
    let outcomes = map_on_compiler_threads(symbols.iter().collect(), num_threads, |(name, sym)| {
        (name, round.run_on_symbol(name, sym))
    });

    let mut changed = false;
    let mut new_symbols: Map<FullName, Symbol> = Map::default();
    for (name, outcome) in outcomes {
        match outcome {
            SymbolOutcome::Discarded => changed = true,
            SymbolOutcome::Kept {
                sym,
                changed: sym_changed,
                stable,
            } => {
                changed |= sym_changed;
                if sym_changed {
                    rewritten.insert(name.clone());
                }
                if stable {
                    stable_symbols.insert(name.clone());
                }
                new_symbols.insert(name.clone(), sym);
            }
        }
    }
    prg.symbols = new_symbols;

    changed
}

/// What one round of `run` reads while it rewrites each symbol: the program as the round found it.
struct InlineRound<'r> {
    /// What each global of the program costs to inline, and where it may be inlined.
    costs: &'r InlineCosts,
    /// The symbols of the program as the round found them, holding the bodies to put at the names.
    symbols: &'r Map<FullName, Symbol>,
    /// How many parameters each global lambda takes, for `inline_local`.
    global_lambda_to_arity: &'r Map<FullName, usize>,
    /// The entry point and the exported values, which are kept although nothing names them.
    root_value_names: &'r [FullName],
    /// The symbols with nothing to substitute into them until a symbol they name gets a new
    /// expression.
    stable_symbols: &'r Set<FullName>,
    /// Whether to substitute into each symbol of `stable_symbols` too, and fail where that would
    /// change it.
    develop_mode: bool,
    /// Whether the body of a standard-library function put at a name takes the source of the
    /// expression naming it (`Inliner::body_inlined_at`).
    trace_uniqueness: bool,
}

/// What one round of `run` did with one symbol.
enum SymbolOutcome {
    /// Nothing in the program names the symbol, and it is neither the entry point nor an exported
    /// value, so it is dropped.
    Discarded,
    /// The symbol stays in the program.
    Kept {
        /// The symbol as the round left it.
        sym: Symbol,
        /// Whether the round substituted anything into it.
        changed: bool,
        /// Whether it has nothing to substitute into it until a symbol it names gets a new
        /// expression, so that the rounds until then pass it through.
        stable: bool,
    },
}

impl<'r> InlineRound<'r> {
    /// An inliner reading the round's costs and bodies.
    fn inliner(&self) -> Inliner<'r> {
        Inliner {
            costs: self.costs,
            symbols: self.symbols,
            trace_uniqueness: self.trace_uniqueness,
            budget: 0,
            refused_for_budget: false,
        }
    }

    /// Substitute into the symbol `name` once, or discard it if nothing names it.
    fn run_on_symbol(&self, name: &FullName, sym: &Symbol) -> SymbolOutcome {
        // If nothing in the program names the symbol, and it is neither the entry point nor an
        // exported value, discard it.
        if self.costs.get_use_count(name) == 0 && !self.root_value_names.contains(name) {
            return SymbolOutcome::Discarded;
        }

        let mut sym = sym.clone();

        // If the symbol is known to be stable, skip it.
        if self.stable_symbols.contains(name) {
            if self.develop_mode {
                let mut inliner = self.inliner();
                let res = inliner.substitute_into(sym.expr.as_ref().unwrap());
                assert!(
                    !res.changed && !inliner.refused_for_budget,
                    "`{}` is passed through as stable while this round would substitute into it",
                    name.to_string()
                );
            }
            return SymbolOutcome::Kept {
                sym,
                changed: false,
                stable: true,
            };
        }

        // A symbol whose expression names nothing has nothing to substitute into it.
        if sym.expr.as_ref().unwrap().free_vars().is_empty() {
            return SymbolOutcome::Kept {
                sym,
                changed: false,
                stable: true,
            };
        }

        let mut inliner = self.inliner();
        let res = inliner.substitute_into(&sym.expr.as_ref().unwrap());

        let mut stable = false;
        if res.changed {
            sym.expr = Some(res.expr);
            inline_local::run_on_symbol(&mut sym, self.global_lambda_to_arity);
        } else if !inliner.refused_for_budget {
            // A round that substituted nothing and refused nothing leaves the symbol as it is
            // until a symbol it names gets a new expression. A symbol whose round refused a body it
            // could not afford is asked again next round: the body may come back smaller, since
            // `inline_local` reduces what the substitution left in every symbol the round changed.
            stable = true;
        }

        // The round may have left an expression that names nothing, which nothing changes again.
        if sym.expr.as_ref().unwrap().free_vars().is_empty() {
            stable = true;
        }

        SymbolOutcome::Kept {
            sym,
            changed: res.changed,
            stable,
        }
    }
}

/// Measure every symbol of the program: how large its expression is, how many times the program
/// names it, and the shapes of that expression which decide where it may be inlined. The symbols
/// are measured on up to `num_threads` threads.
fn calculate_inline_costs(prg: &Program, num_threads: usize) -> InlineCosts {
    let type_env = prg.type_env();
    let measures =
        map_on_compiler_threads(prg.symbols.iter().collect(), num_threads, |(name, sym)| {
            measure_symbol(name, sym, &type_env)
        });
    let mut costs = InlineCosts::new();
    for (name, measure) in measures {
        costs.add_symbol_measure(name, measure);
    }
    costs
}

/// What the walk of one symbol found.
struct SymbolMeasure {
    /// What the symbol itself costs, with `use_count` left at 0: how often the symbol is named is
    /// counted over the other symbols.
    cost: InlineCost,
    /// For each global name, how many times the symbol names it.
    use_count: Map<FullName, usize>,
}

/// Measure the symbol `name`, whose definition is `sym`: what a copy of its expression costs, the
/// shapes of that expression, and the global names it uses.
fn measure_symbol(name: &FullName, sym: &Symbol, type_env: &TypeEnv) -> (FullName, SymbolMeasure) {
    let expr = sym.expr.as_ref().unwrap();

    let mut cost_calculator = InlineCostCalculator::new(name.clone());
    cost_calculator.traverse(expr);

    let mut cost = InlineCost::new();
    cost.complexity = cost_calculator.complexity;
    cost.is_self_recursive = cost_calculator.is_self_recursive;
    cost.is_lambda = expr.is_lam();

    // Count what a copy of the expression costs the compiler, which is every node of it,
    // including the kinds `complexity` counts as nothing.
    cost.node_count = expr.node_count();

    let (params, body) = expr.destructure_lam_sequence();
    cost.is_builtin_lam = !params.is_empty() && body.is_builtin();

    cost.is_free_to_duplicate = is_free_to_duplicate(expr, &sym.ty, cost.complexity, type_env);

    cost.is_std_fix = is_std_fix(name);

    if expr.is_var() {
        assert!(expr.get_var().name.is_global());
        cost.is_alias = true;
    }

    (
        name.clone(),
        SymbolMeasure {
            cost,
            use_count: cost_calculator.use_count,
        },
    )
}

/// Whether a copy of `expr`, which has type `ty` and the given `complexity`, costs no more than
/// naming a global that holds its value.
///
/// What qualifies is a builtin operation that declares it (`BuiltinOp::is_free_to_duplicate`), and
/// a struct construction whose value holds no boxed part and whose fields are all, in turn, such
/// operations or such constructions. The empty construction is one of them. Evaluating either has
/// no effect, so a copy of it may stand in place of each name of the global holding it.
///
/// Every name gets a copy, so a construction whose `complexity` exceeds
/// `MAX_COMPLEXITY_OF_A_CONSTRUCTION_AT_EVERY_NAME` does not qualify.
fn is_free_to_duplicate(
    expr: &ExprNode,
    ty: &Arc<TypeNode>,
    complexity: usize,
    type_env: &TypeEnv,
) -> bool {
    if expr.is_builtin() {
        let op = &expr.get_builtin().op;
        let is_free_to_duplicate = op.is_free_to_duplicate();
        // An operation whose result holds a boxed part allocates that part, so a copy of it
        // allocates once more, unless every boxed part is a constant in the program's data,
        // which the operation declares non-local. So an operation declared free to duplicate
        // answers with a type unboxed throughout, or declares its whole result non-local.
        assert!(
            !is_free_to_duplicate
                || ty.is_fully_unboxed(type_env)
                || op.result_locality(ty, &[], type_env) == ExtShape::always(ty, type_env),
            "the builtin operation `{}` declares a copy of itself free while it answers \
             with `{}`, which holds a boxed part it may allocate",
            op.name(),
            ty.to_string()
        );
        return is_free_to_duplicate;
    }
    complexity <= MAX_COMPLEXITY_OF_A_CONSTRUCTION_AT_EVERY_NAME
        && is_built_from_free_operations(expr)
        && ty.is_fully_unboxed(type_env)
}

/// Whether `expr` is a builtin operation free to duplicate, or a struct construction whose fields
/// all are, in turn, one of the two.
fn is_built_from_free_operations(expr: &ExprNode) -> bool {
    match &*expr.expr {
        Expr::Builtin(builtin) => builtin.op.is_free_to_duplicate(),
        Expr::MakeStruct(_, fields) => fields
            .iter()
            .all(|(_, _, value)| is_built_from_free_operations(value)),
        _ => false,
    }
}

/// What one symbol costs to inline, and the shapes of its expression that decide where it may
/// be inlined at all.
struct InlineCost {
    /// The number of times the program names the symbol.
    use_count: usize,
    /// What a copy of the symbol's expression costs the program that runs: one for each node that
    /// generates code. A local variable, an `eval`, a `let` whose pattern is one
    /// local name, and a `match` that only renames a local count nothing.
    complexity: usize,
    /// The number of nodes the expression holds, which is what a copy of it costs the compiler.
    /// `complexity` answers what a copy costs the program that runs, where a node that generates no
    /// code counts as nothing.
    node_count: usize,
    /// Does the symbol's expression name the symbol itself?
    is_self_recursive: bool,
    /// Is the expression a lambda expression?
    is_lambda: bool,
    /// Is the expression of the form `|x, y, ...| {builtin}`?
    is_builtin_lam: bool,
    /// Does a copy of the expression cost no more than naming a global that holds its value?
    is_free_to_duplicate: bool,
    /// Is this expression an alias to another value, as in `x = y;`?
    is_alias: bool,
    /// Is the expression instantiated by `Std::fix`?
    is_std_fix: bool,
}

impl InlineCost {
    /// A cost with nothing counted and every flag false, for the walks to fill in.
    fn new() -> Self {
        InlineCost {
            use_count: 0,
            complexity: 0,
            node_count: 0,
            is_self_recursive: false,
            is_lambda: false,
            is_builtin_lam: false,
            is_free_to_duplicate: false,
            is_std_fix: false,
            is_alias: false,
        }
    }

    /// Whether the symbol's expression may be substituted wherever the symbol is named, and not
    /// only where it is called.
    ///
    /// What qualifies is what costs nothing to hold in several places: an expression whose copy
    /// costs no more than naming the global (`is_free_to_duplicate`), a lambda whose body is one
    /// builtin operation, and a name that stands for another name.
    fn may_be_inlined_at_non_call_site(&self) -> bool {
        if self.is_std_fix {
            return false;
        }
        if self.is_free_to_duplicate {
            // TODO: Let an expression of primitive type whose value is constant qualify here too.
            // What a type is says nothing about what the expression computing it costs: a value an
            // `FFI_CALL` produces has a primitive type and is heavy.
            return true;
        }
        if self.is_self_recursive {
            return false;
        }
        if self.is_builtin_lam {
            return true;
        }
        if self.is_alias {
            return true;
        }
        return false;
    }

    /// Whether the symbol's expression may be substituted where the symbol is called.
    ///
    /// Only a lambda may be. A body that calls itself is left alone, since substituting it leaves
    /// the call it makes to itself; so is `Std::fix`, whose defunctionalization matches the shape
    /// it is written in. What is left is judged by size, against `INLINE_COST_THRESHOLD`.
    fn may_be_inlined_at_call_site(&self) -> bool {
        if !self.is_lambda {
            return false;
        }
        if self.is_std_fix {
            return false;
        }
        if self.is_self_recursive {
            return false;
        }
        if self.is_builtin_lam {
            return true;
        }
        self.complexity <= INLINE_COST_THRESHOLD
    }
}

/// What each symbol of a program costs to inline, and how often the program names it.
struct InlineCosts {
    /// One entry per symbol of the program walked, and one per global name those symbols use.
    costs: Map<FullName, InlineCost>,
}

impl InlineCosts {
    /// A table holding no cost yet.
    fn new() -> Self {
        InlineCosts {
            costs: Map::default(),
        }
    }

    /// The cost recorded for the symbol named `name`. `calculate_inline_costs` records one for
    /// every symbol of the program it walks, so every name of that program has one.
    fn get(&self, name: &FullName) -> &InlineCost {
        self.costs
            .get(name)
            .unwrap_or_else(|| Self::panic_no_cost_recorded(name))
    }

    /// Fail, naming the symbol whose cost was asked for and not found.
    fn panic_no_cost_recorded(name: &FullName) -> ! {
        panic!("no inline cost is recorded for `{}`", name.to_string())
    }

    /// The cost recorded for the symbol named `name`, given an entry of its own with nothing
    /// counted and every flag false if it has none yet, for the walks to fill in as they meet the
    /// name.
    fn get_or_insert(&mut self, name: FullName) -> &mut InlineCost {
        self.costs.entry(name).or_insert_with(InlineCost::new)
    }

    /// How many times the program names the symbol, counted over every expression the walk covered.
    fn get_use_count(&self, name: &FullName) -> usize {
        self.get(name).use_count
    }

    /// Take in what the walk of the symbol `name` found: every global name that symbol uses has its
    /// use count raised, and the symbol itself gets the cost the walk measured.
    fn add_symbol_measure(&mut self, name: FullName, measure: SymbolMeasure) {
        for (used, count) in measure.use_count {
            self.get_or_insert(used).use_count += count;
        }
        let cost = self.get_or_insert(name);
        *cost = InlineCost {
            use_count: cost.use_count,
            ..measure.cost
        };
    }
}

/// Walks the expression of one symbol and measures it: how large it is, which global names it
/// uses and how often, and whether it names the symbol itself.
struct InlineCostCalculator {
    /// The name of the symbol whose expression is walked.
    name: FullName,
    /// For each global name, how many times the symbol names it.
    use_count: Map<FullName, usize>,
    /// The size of the part of the expression walked so far: one for each node that generates
    /// code.
    complexity: usize,
    /// Does the symbol name itself?
    is_self_recursive: bool,
}

impl InlineCostCalculator {
    /// A calculator that has measured nothing, for the symbol named `name`.
    fn new(name: FullName) -> Self {
        InlineCostCalculator {
            name,
            use_count: Map::default(),
            complexity: 0,
            is_self_recursive: false,
        }
    }

    /// Record one use of the global name `used_name` by the symbol being walked, and note a
    /// symbol that names itself.
    fn on_find_usage_of_global_name(&mut self, used_name: &FullName) {
        // Count one use of the global symbol.
        assert!(used_name.is_global());
        *self.use_count.entry(used_name.clone()).or_insert(0) += 1;

        // If the symbol names itself, set `is_self_recursive`.
        if used_name == &self.name {
            self.is_self_recursive = true;
        }
    }
}

impl ExprVisitor for InlineCostCalculator {
    // The measuring is done as the walk ends a node.

    /// Counts a global name as one unit of `complexity` and as one use of the symbol it names. A
    /// local name counts nothing: it generates no code, and the uses counted are uses of globals.
    fn end_visit_var(&mut self, expr: &Arc<ExprNode>, _state: &mut VisitState) -> EndVisitResult {
        let var_name = &expr.get_var().name;
        if var_name.is_global() {
            self.on_find_usage_of_global_name(var_name);
            // Add the complexity of the symbol.
            self.complexity += 1;
        }
        EndVisitResult::unchanged(expr)
    }

    /// Counts the builtin operation as one unit of `complexity`, and each global name free in it as
    /// one use of the symbol it names.
    fn end_visit_builtin(
        &mut self,
        expr: &Arc<ExprNode>,
        _state: &mut VisitState,
    ) -> EndVisitResult {
        self.complexity += 1;
        for free_name in expr.free_vars() {
            if free_name.is_global() {
                self.on_find_usage_of_global_name(&free_name);
            }
        }
        EndVisitResult::unchanged(expr)
    }

    /// Counts the application as one unit of `complexity`.
    fn end_visit_app(&mut self, expr: &Arc<ExprNode>, _state: &mut VisitState) -> EndVisitResult {
        self.complexity += 1;
        EndVisitResult::unchanged(expr)
    }

    /// Counts the lambda as one unit of `complexity`.
    fn end_visit_lam(&mut self, expr: &Arc<ExprNode>, _state: &mut VisitState) -> EndVisitResult {
        self.complexity += 1;
        EndVisitResult::unchanged(expr)
    }

    /// Counts the `let` as one unit of `complexity`, except where its pattern is one local name:
    /// such a `let` binds the name to the value and generates no code of its own.
    fn end_visit_let(&mut self, expr: &Arc<ExprNode>, _state: &mut VisitState) -> EndVisitResult {
        // A `let` of the form `let {local_var0} = (...) in (...)` counts nothing.
        self.complexity += 1;
        let pat = expr.get_let_pat();
        if pat.is_var() && pat.get_var().name.is_local() {
            self.complexity -= 1;
        }
        EndVisitResult::unchanged(expr)
    }

    /// Counts the `if` as one unit of `complexity`.
    fn end_visit_if(&mut self, expr: &Arc<ExprNode>, _state: &mut VisitState) -> EndVisitResult {
        self.complexity += 1;
        EndVisitResult::unchanged(expr)
    }

    /// Counts the `match` as one unit of `complexity`, except where it only renames a local, which
    /// generates no code of its own.
    fn end_visit_match(&mut self, expr: &Arc<ExprNode>, _state: &mut VisitState) -> EndVisitResult {
        // A `match` of the form `match {local_var0} { {local_var1} -> (...) }` counts nothing.
        self.complexity += 1;
        let match_cond = expr.get_match_cond();
        if match_cond.is_var() && match_cond.get_var().name.is_local() {
            let pat_vals = expr.get_match_pat_vals();
            if pat_vals.len() == 1
                && pat_vals[0].1.is_var()
                && pat_vals[0].1.get_var().name.is_local()
            {
                self.complexity -= 1;
            }
        }

        EndVisitResult::unchanged(expr)
    }

    /// Panics: instantiation removes the type annotations.
    fn end_visit_tyanno(
        &mut self,
        expr: &Arc<ExprNode>,
        _state: &mut VisitState,
    ) -> EndVisitResult {
        expr.panic_annotation_remains()
    }

    /// Counts the struct construction as one unit of `complexity`.
    fn end_visit_make_struct(
        &mut self,
        expr: &Arc<ExprNode>,
        _state: &mut VisitState,
    ) -> EndVisitResult {
        self.complexity += 1;
        EndVisitResult::unchanged(expr)
    }

    /// Counts the array literal as one unit of `complexity`.
    fn end_visit_array_lit(
        &mut self,
        expr: &Arc<ExprNode>,
        _state: &mut VisitState,
    ) -> EndVisitResult {
        self.complexity += 1;
        EndVisitResult::unchanged(expr)
    }

    /// Counts the FFI call as one unit of `complexity`.
    fn end_visit_ffi_call(
        &mut self,
        expr: &Arc<ExprNode>,
        _state: &mut VisitState,
    ) -> EndVisitResult {
        self.complexity += 1;
        EndVisitResult::unchanged(expr)
    }

    /// An `eval` generates no code of its own, so it counts nothing. What it holds is counted as
    /// the walk reaches it.
    fn end_visit_eval(&mut self, expr: &Arc<ExprNode>, _state: &mut VisitState) -> EndVisitResult {
        EndVisitResult::unchanged(expr)
    }
}

/// Walks an expression and puts the body of a global at each place the expression names it, where
/// the cost of that global allows.
struct Inliner<'c> {
    /// What each global of the program costs to inline, and where it may be inlined.
    costs: &'c InlineCosts,
    /// The symbols of the program, holding the bodies to put at the names.
    symbols: &'c Map<FullName, Symbol>,
    /// Whether the body of a standard-library function put at a name takes the source of the
    /// expression naming it (`Inliner::body_inlined_at`).
    trace_uniqueness: bool,
    /// How many nodes the symbol being traversed may still gain this round. `substitute_into` sets
    /// it to `MAX_NODES_SUBSTITUTED_PER_ROUND` before each symbol, every substitution spends the
    /// nodes of the body it copies, and a body larger than what is left is refused.
    budget: usize,
    /// Whether the traversal of the symbol refused a substitution that `budget` did not cover.
    refused_for_budget: bool,
}

impl<'c> Inliner<'c> {
    /// Substitute into `expr` the body of each global it names, where the cost of that global
    /// allows, letting `expr` gain at most `MAX_NODES_SUBSTITUTED_PER_ROUND` nodes.
    fn substitute_into(&mut self, expr: &Arc<ExprNode>) -> EndVisitResult {
        self.budget = MAX_NODES_SUBSTITUTED_PER_ROUND;
        self.refused_for_budget = false;
        self.traverse(expr)
    }

    /// Whether a copy of `name`'s expression fits in the `budget` left for the symbol being
    /// traversed this round, taking its nodes out of `budget` where it does.
    fn take_budget_for(&mut self, name: &FullName) -> bool {
        let node_count = self.costs.get(name).node_count;
        assert!(
            node_count > 0,
            "the body of `{}` is about to be copied while its node count reads 0; \
             `calculate_inline_costs` counts the nodes of every symbol the program defines",
            name.to_string()
        );
        let Some(left) = self.budget.checked_sub(node_count) else {
            self.refused_for_budget = true;
            return false;
        };
        self.budget = left;
        true
    }

    /// Returns the expression of the symbol `name` names, to put where the program names it
    /// outside a call. Returns it where `name` is global, its symbol may be inlined wherever it is
    /// named, and the round's budget covers a copy of it; the copy's nodes are then taken out of
    /// `budget`. `site` is the expression naming the symbol.
    fn take_body_for_non_call_site(
        &mut self,
        name: &FullName,
        site: &ExprNode,
    ) -> Option<Arc<ExprNode>> {
        if name.is_local() {
            return None;
        }
        if !self.costs.get(name).may_be_inlined_at_non_call_site() {
            return None;
        }
        if !self.take_budget_for(name) {
            return None;
        }
        Some(self.body_inlined_at(name, site))
    }

    /// The expression of the symbol `name` names, as it is put in the place of `site`, the
    /// expression naming the symbol.
    ///
    /// Under `trace_uniqueness`, the body of a standard-library function takes the source of `site`
    /// in place of its own, so that a check of whether a value is uniquely owned in that body is
    /// named by the place of the program that asked for it, as it is where the function is called
    /// rather than inlined (`Generator::build_trace_uniqueness`). The source of the library is
    /// what the debug information of the inlined code shows otherwise.
    fn body_inlined_at(&self, name: &FullName, site: &ExprNode) -> Arc<ExprNode> {
        let body = self.body_of(name);
        match &site.source {
            Some(source) if self.trace_uniqueness && name.module() == STD_NAME => {
                SourceSetter {
                    source: source.clone(),
                }
                .traverse(&body)
                .expr
            }
            _ => body,
        }
    }

    /// The expression of the symbol `name` names, a symbol of the program being rewritten.
    fn body_of(&self, name: &FullName) -> Arc<ExprNode> {
        self.symbols
            .get(name)
            .unwrap()
            .expr
            .as_ref()
            .unwrap()
            .clone()
    }
}

impl<'c> ExprVisitor for Inliner<'c> {
    /// Replaces a global name with the expression of the symbol it names, where that symbol may be
    /// inlined wherever it is named and the round's budget covers a copy of it.
    fn end_visit_var(&mut self, expr: &Arc<ExprNode>, _state: &mut VisitState) -> EndVisitResult {
        match self.take_body_for_non_call_site(&expr.get_var().name, expr) {
            Some(body) => EndVisitResult::changed(body),
            None => EndVisitResult::unchanged(expr),
        }
    }

    /// Where the function of a call is the name of a global, replaces that name with the global's
    /// expression, if it may be inlined at a call site and the round's budget covers a copy of it.
    fn end_visit_app(&mut self, expr: &Arc<ExprNode>, _state: &mut VisitState) -> EndVisitResult {
        // Judge whether to inline the function at the call site.
        let func = expr.get_app_func();
        if !func.is_var() {
            return EndVisitResult::unchanged(expr);
        }
        let func_name = &func.get_var().name;
        if func_name.is_local() {
            return EndVisitResult::unchanged(expr);
        }
        if !self.costs.get(func_name).may_be_inlined_at_call_site() {
            return EndVisitResult::unchanged(expr);
        }
        if !self.take_budget_for(func_name) {
            return EndVisitResult::unchanged(expr);
        }
        EndVisitResult::changed(expr.set_app_func(self.body_inlined_at(func_name, expr)))
    }

    /// Replaces each global name a builtin operation reads with the expression of the symbol it
    /// names, where `take_body_for_non_call_site` gives one. An operand is a name: a body that is
    /// a name takes the operand's place, and any other body is bound to a fresh local name, which
    /// the operation reads in its place.
    fn end_visit_builtin(
        &mut self,
        expr: &Arc<ExprNode>,
        _state: &mut VisitState,
    ) -> EndVisitResult {
        let mut bodies = Map::default();
        for name in expr.get_builtin().op.free_vars() {
            if bodies.contains_key(&name) {
                continue;
            }
            if let Some(body) = self.take_body_for_non_call_site(&name, expr) {
                bodies.insert(name, body);
            }
        }
        if bodies.is_empty() {
            return EndVisitResult::unchanged(expr);
        }
        EndVisitResult::changed(substitute_free_names(expr, bodies))
    }
}

/// Gives `source` to each expression of a tree, in place of its own.
struct SourceSetter {
    /// The source given.
    source: Span,
}

impl SourceSetter {
    /// `expr`, given `source`.
    fn fill(&self, expr: &Arc<ExprNode>) -> EndVisitResult {
        EndVisitResult::changed(expr.set_source(Some(self.source.clone())))
    }
}

impl ExprVisitor for SourceSetter {
    fn end_visit_var(&mut self, expr: &Arc<ExprNode>, _state: &mut VisitState) -> EndVisitResult {
        self.fill(expr)
    }

    fn end_visit_builtin(
        &mut self,
        expr: &Arc<ExprNode>,
        _state: &mut VisitState,
    ) -> EndVisitResult {
        self.fill(expr)
    }

    fn end_visit_app(&mut self, expr: &Arc<ExprNode>, _state: &mut VisitState) -> EndVisitResult {
        self.fill(expr)
    }

    fn end_visit_lam(&mut self, expr: &Arc<ExprNode>, _state: &mut VisitState) -> EndVisitResult {
        self.fill(expr)
    }

    fn end_visit_let(&mut self, expr: &Arc<ExprNode>, _state: &mut VisitState) -> EndVisitResult {
        self.fill(expr)
    }

    fn end_visit_if(&mut self, expr: &Arc<ExprNode>, _state: &mut VisitState) -> EndVisitResult {
        self.fill(expr)
    }

    fn end_visit_match(&mut self, expr: &Arc<ExprNode>, _state: &mut VisitState) -> EndVisitResult {
        self.fill(expr)
    }

    fn end_visit_make_struct(
        &mut self,
        expr: &Arc<ExprNode>,
        _state: &mut VisitState,
    ) -> EndVisitResult {
        self.fill(expr)
    }

    fn end_visit_array_lit(
        &mut self,
        expr: &Arc<ExprNode>,
        _state: &mut VisitState,
    ) -> EndVisitResult {
        self.fill(expr)
    }

    fn end_visit_ffi_call(
        &mut self,
        expr: &Arc<ExprNode>,
        _state: &mut VisitState,
    ) -> EndVisitResult {
        self.fill(expr)
    }

    fn end_visit_eval(&mut self, expr: &Arc<ExprNode>, _state: &mut VisitState) -> EndVisitResult {
        self.fill(expr)
    }
}
