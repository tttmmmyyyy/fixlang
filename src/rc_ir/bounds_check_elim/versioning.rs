//! Loop versioning: a loop whose range checks would be proven if its inputs bore some relations it
//! keeps from one iteration to the next is split into a version entered where a test of those
//! relations holds and a version that runs as before.
//!
//! The case it serves is a bound the types say nothing about:
//!
//! ```text
//! range(0, n).fold(0.0, |k, sum| sum + row.@(k))
//! ```
//!
//! The loop is a function calling itself, with `k`, `n` and `row` among its inputs. Under the guard
//! `k < n`, `row.@(k)` is in range where `n <= row.@size`, and every iteration passes `n` and `row`
//! on unchanged, so the relation holds at every call once it holds at the first. Nothing outside the
//! loop says it does, so the fixpoint cannot prove the check. Versioning splits the loop `f` into
//!
//! - `f`, which tests `n <= row.@size` and calls one of the two versions below;
//! - the fast version, a copy of `f` calling itself, entered only where the test held;
//! - the slow version, a copy of `f` calling itself, entered where it did not.
//!
//! The test is a branch: whichever way it goes, the version called computes what `f` computed, so
//! the program does what it did.
//!
//! The fast version is entered with the relations tested and what held at every call of `f`, and
//! the checks dropped from it are those proven from the part of these facts that every call of the
//! loop by itself establishes again. That part holds at every call of the fast version, by induction
//! over the iterations: `f` calls it where all of the facts hold, and nothing but `f` and the fast
//! version itself calls it.
//!
//! # Which loops, and which relations
//!
//! A relation can be tested where it says that an `I64` input is non-negative, or below or at most
//! the size of an array input, where neither is inside a union. The candidates are all such relations
//! the loop keeps across its calls of itself. Each is dropped where the rest prove as many checks,
//! and those left are tested (`conditions_worth_testing`).
//!
//! The test may be of signs alone, that some `I64` inputs are non-negative. Without it, the pass
//! proves the indices below their bounds, and what the checks lack is the proof that the indices are
//! non-negative. The back end can reduce such a check to a test of the sign on its own only where it
//! sees that the index is below the bound, and the pass may have proven that from the callers of the
//! loop, which the back end does not see.
//!
//! What the test holds is mostly what a check demands of its index. Where it fails, an iteration
//! that reaches the check then fails it. So where every iteration reaches the check, the slow
//! version runs only on a run bound to stop at a check, and it is the rare one. The back end is told
//! so (`RcFunc::rarely_called`), and keeps the slow version out of its callers. A check reached only
//! in an arm the data decides can leave the test failing on a run that completes, and that run
//! takes the slow version all the same. The function that tests is inlined into every caller, so
//! the test sits in front of the loop it guards.
//!
//! For some loops it is proven that a run failing the test never returns once it goes into its
//! first iteration (`stopping`). There, `f` evaluates the guard of the loop first, and returns
//! where the guard leaves the loop at once. Otherwise it tests, and stops the program past the
//! call of the slow version (`AfterNeverReturningOp`). The back end then knows that only the fast
//! version returns to the callers of `f`, and optimizes the code after the loop for it alone. The
//! calls the slow version makes of itself must not be followed by such a stop: they would no
//! longer be tail calls, and would use up the stack.
//!
//! Only a loop that calls nothing but itself is split. A loop that calls another function spends
//! its iterations mostly in the callee, so the checks the fast version drops weigh little against
//! the test made on every entry. Also, a copy of its body calls each callee a second time, so the
//! back end no longer inlines a callee because it is called only once.
//!
//! A loop is not split either where the test is likely to cost more than the checks it drops. The
//! test is made once per entry and a check once per iteration, so what decides is how often the
//! loop goes round (`ITERATIONS_EXPECTED`). A loop probing a hash table mostly ends in its first or
//! second iteration.

use super::facts::{Comparison, Fact, Term};
use super::leaf_facts::{InputSubjects, Leaf, LeafFacts, Place, Relations, LE, LT};
use super::shape::InputTerms;
use super::stopping::{guard_of_loop_stopping_unless, Guard};
use super::walk::BodyWalk;
use super::{Analysis, CheckFindings, ProgramFacts};
use crate::ast::builtin_op::BuiltinOp;
use crate::ast::name::FullName;
use crate::ast::type_env::TypeEnv;
use crate::ast::types::TypeNode;
use crate::constants::{BOOL_FALSE_TAG, BOOL_TRUE_TAG};
use crate::fixstd::builtin::{
    make_bool_ty, make_i64_ty, AfterNeverReturningOp, ArrayGetSizeOp, IntLessThanOp,
    IntLessThanOrEqOp, IntLitOp,
};
use crate::misc::{Map, Set};
use crate::rc_ir::ast::{
    fold_bindings, for_each_node, tail_match, FuncRef, MatchArm, PendingBinding, RcExpr,
    RcExprNode, RcFunc, RcProgram, RcRhs, RcVar,
};
use crate::rc_ir::rename::{copy_suffix, copy_tag, fresh_copy_of_function, substitute_expr};
use std::sync::Arc;

/// How many conditions a loop may have to choose its test from.
///
/// The choice tries dropping each condition in turn and runs a fixpoint over the loop for each
/// try, with as many facts as there are conditions, so its cost grows faster than the square of
/// the number of conditions. That number grows with the number of the loop's `I64` inputs times
/// the number of its array inputs, and a loop with tens of each would make the choice dominate
/// the build. A loop past the bound is not split: it keeps the checks the split would have
/// dropped, and runs correctly. The value is chosen against the speedtest and LangArena programs,
/// whose loops stay well under it.
const MAX_CONDITIONS_TO_CHOOSE_FROM: usize = 64;

/// How many iterations a loop is taken to run where it is weighed whether to split it: a loop is
/// split where testing its conditions once takes no more comparisons than the checks dropped would
/// make in this many iterations.
///
/// The value is chosen by the instruction counts of the LangArena programs. At 1, loops over whole
/// arrays that need two conditions for one check are left whole. At 3, a loop probing a hash table is
/// split, and tests four conditions to drop one check.
const ITERATIONS_EXPECTED: usize = 2;

/// A relation among the inputs of a loop that its entry tests.
#[derive(Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(super) enum Condition {
    /// The `I64` leaf is non-negative.
    NonNeg(Leaf),
    /// The `I64` leaf is below the size of the array leaf.
    Below(Leaf, Leaf),
    /// The `I64` leaf is at most the size of the array leaf.
    AtMost(Leaf, Leaf),
}

/// An `I64` a condition compares, read where the loop is entered.
pub(super) enum Operand<'a> {
    /// Zero.
    Zero,
    /// The `I64` leaf.
    Int(&'a Leaf),
    /// The size of the array leaf.
    SizeOf(&'a Leaf),
}

impl Condition {
    /// The comparison that is true exactly where this condition holds, with its operands.
    pub(super) fn comparison(&self) -> (Operand<'_>, Comparison, Operand<'_>) {
        match self {
            Condition::NonNeg(int) => (Operand::Zero, Comparison::LessEq, Operand::Int(int)),
            Condition::Below(int, array) => {
                (Operand::Int(int), Comparison::Less, Operand::SizeOf(array))
            }
            Condition::AtMost(int, array) => (
                Operand::Int(int),
                Comparison::LessEq,
                Operand::SizeOf(array),
            ),
        }
    }

    /// The fact, over the terms of the inputs of the loop, that holds exactly where this condition
    /// does, or, where `holds` is `false`, exactly where it does not.
    ///
    /// # Arguments
    /// * `terms` — the terms of the inputs, under what is known of them.
    pub(super) fn fact_where(&self, holds: bool, terms: &InputTerms) -> Fact {
        let term = |operand: Operand| match operand {
            Operand::Zero => Term::Const(0),
            Operand::Int(int) => terms.of_int(int),
            Operand::SizeOf(array) => terms.of_size(array),
        };
        let (lhs, comparison, rhs) = self.comparison();
        let facts = comparison.facts_where(holds, &term(lhs), &term(rhs));
        let Ok([fact]) = <[Fact; 1]>::try_from(facts) else {
            unreachable!("an inequality and its failure are each one inequality");
        };
        fact
    }
}

/// The leaves of the inputs of a loop that facts are stated of, under the name of the loop alone, so
/// that a walk of its body records its calls of itself and no other.
type SubjectsOfItself = Map<FuncRef, InputSubjects>;

/// Split every loop of `prog` that has a relation among its inputs worth testing on entry. Returns
/// the functions the loops are split into, with every range check proven of each dropped. The one
/// that tests takes the name of its loop, and stands in place of it.
///
/// # Arguments
/// * `analysis` — the fixpoint over `prog`, whose range checks are all still there.
pub(super) fn split_loops(
    prog: &RcProgram,
    type_env: &TypeEnv,
    analysis: &Analysis,
) -> Vec<RcFunc> {
    let mut loops: Vec<&FuncRef> = analysis
        .input_subjects
        .keys()
        .filter(|fref| calls_itself_alone(&prog.funcs[fref]))
        .collect();
    // The versions a loop gets depend on no other loop's, so the order only fixes the order the
    // versions are added in, which keeps the output of the compiler the same from run to run.
    loops.sort_by_key(|fref| fref.name.to_string());
    let mut funcs = vec![];
    for fref in loops {
        let func = &prog.funcs[fref];
        let own_subjects = [(fref.clone(), analysis.input_subjects[fref].clone())];
        let own_subjects: SubjectsOfItself = own_subjects.into_iter().collect();
        let Some(conditions) = conditions_worth_testing(func, &own_subjects, analysis, type_env)
        else {
            continue;
        };
        let Split {
            dispatch,
            fast,
            slow,
        } = split(func, &own_subjects, &conditions, analysis, type_env);
        for version in [&fast, &slow] {
            assert!(
                !prog.funcs.contains_key(&version.name),
                "a version of `{}` is named `{}`, which another function already has",
                fref.name.to_string(),
                version.name.name.to_string()
            );
        }
        funcs.extend([dispatch, fast, slow]);
    }
    funcs
}

/// Whether `func` calls itself, and calls no other function.
fn calls_itself_alone(func: &RcFunc) -> bool {
    let mut calls_itself = false;
    let mut calls_another = false;
    for_each_node(&func.body, &mut |node| {
        if let RcExpr::Let(_, RcRhs::App(callee, _), _) = node.expr.as_ref() {
            if callee.name == func.name.name {
                calls_itself = true;
            } else {
                calls_another = true;
            }
        }
    });
    calls_itself && !calls_another
}

/// The relations among the inputs of `func` to test on its entry, or `None` where no test would
/// prove a range check of `func` that is not proven now, where the test costs more than the checks
/// it drops are taken to (`ITERATIONS_EXPECTED`), or where there are more relations to choose from
/// than `MAX_CONDITIONS_TO_CHOOSE_FROM`.
///
/// The conditions start as every relation `func` keeps across its calls of itself that is not
/// already known on entry and that can hold together with the others (`facts_a_test_may_add`), and
/// each is then dropped where the rest still prove every check they all prove. A condition earlier
/// in the order is tried first, so of a relation `Below` and the weaker `AtMost` that both prove
/// the checks, `AtMost` is the one kept.
///
/// `Below` of an `I64` that no range check checks as an index is tried before all others. Such an
/// `I64` is mostly the bound a counter stops at, which a loop over a whole array enters equal to the
/// size of the array. The checks can be provable both from that bound being below a size and an
/// index at most a size, and from the bound at most and the index below. The test of the former
/// fails on every such run, and sends it to the slow version.
fn conditions_worth_testing(
    func: &RcFunc,
    own_subjects: &SubjectsOfItself,
    analysis: &Analysis,
    type_env: &TypeEnv,
) -> Option<Vec<Condition>> {
    let known = &analysis.input_facts[&func.name];
    let program = analysis.program_facts(type_env);
    let start = facts_a_test_may_add(func, own_subjects, known, program);
    let kept = kept_across_calls_of_itself(func, own_subjects, start, program);
    let gained: Set<FullName> = checks_entered_with(func, own_subjects, &kept, program)
        .proven
        .difference(&analysis.checks.proven)
        .cloned()
        .collect();
    if gained.is_empty() {
        return None;
    }
    let proves_gained = |conditions: &[Condition]| {
        gained.is_subset(
            &checks_kept_under_conditions(func, own_subjects, known, conditions, program).proven,
        )
    };
    let mut conditions: Vec<Condition> = conditions_of(&kept)
        .into_iter()
        .filter(|c| !known.states(c))
        .collect();
    if conditions.len() > MAX_CONDITIONS_TO_CHOOSE_FROM || !proves_gained(&conditions) {
        return None;
    }
    let checked = BodyWalk::over_func(func, program, own_subjects, Some(known)).checked_indices;
    let terms = InputTerms::under(known);
    // The sort is stable, and puts the conditions the key is false of first.
    conditions.sort_by_key(|condition| match condition {
        Condition::Below(int, _) => checked.contains(&terms.of_int(int)),
        Condition::NonNeg(_) | Condition::AtMost(..) => true,
    });
    let mut i = 0;
    while i < conditions.len() {
        let mut fewer = conditions.clone();
        fewer.remove(i);
        if proves_gained(&fewer) {
            conditions = fewer;
        } else {
            i += 1;
        }
    }
    let costs_no_more_than_dropped = conditions.len() <= ITERATIONS_EXPECTED * gained.len();
    costs_no_more_than_dropped.then_some(conditions)
}

/// `known`, the facts the function is entered with now, and the facts a test on entry may add to
/// them. A test may add every fact a range check demands of an index, which leaves out an equality
/// `known` does not state.
///
/// An `I64` equal to a size is demanded by no check. It serves a proof only by making the `I64`
/// and the size one term, so the loop gives no reason to expect a test of it to hold, and where the
/// test fails, the slow version runs and the test is pure cost.
///
/// No two of the facts contradict each other under `known`. A test of such facts never holds, and
/// yet the proof would choose it: under a contradiction every range check is proven, and the
/// fixpoint keeps one that a call establishes by passing the same inputs on. So an `I64` is below
/// no size it equals, a constant larger than any array is at most no size, and where `m` and `n`
/// are the sizes of `a` and `b`, `m < b.@size` is not taken beside `n <= a.@size`.
///
/// Of some leaves, only what `known` states is among the facts, since the entry does not test them:
/// an `I64` or an array inside a union, which would take another test, of the variant the union
/// holds, and an array whose size the entry cannot read (`has_testable_size`).
fn facts_a_test_may_add(
    func: &RcFunc,
    own_subjects: &SubjectsOfItself,
    known: &LeafFacts,
    program: ProgramFacts,
) -> LeafFacts {
    let no_calls_recorded = Map::default();
    let mut entry = BodyWalk::new(program, &no_calls_recorded).enter(func, Some(known));
    let terms = InputTerms::under(known);
    // Whether `condition` can hold together with `known` and the conditions accepted before it.
    let mut accept = |condition: Condition| {
        let mark = entry.mark();
        entry.add(&condition.fact_where(true, &terms));
        let is_accepted = !entry.is_contradictory();
        if !is_accepted {
            entry.retract_to(mark);
        }
        is_accepted
    };

    let subjects = &own_subjects[&func.name].subjects;
    let every_candidate = LeafFacts::every_candidate(subjects);
    let mut facts = known.clone();
    let mut ints: Vec<&Leaf> = every_candidate.lower_bounds.keys().collect();
    ints.sort();
    for int in ints {
        // A test says of an `I64` alone no more than that it is non-negative (`Condition::NonNeg`).
        let is_known = known.lower_bounds.contains_key(int);
        if !is_known && !int.is_in_union() && accept(Condition::NonNeg(int.clone())) {
            facts.lower_bounds.insert(int.clone(), 0);
        }
    }
    let mut pairs: Vec<&(Leaf, Leaf)> = every_candidate.size_relations.keys().collect();
    pairs.retain(|(int, array)| {
        !int.is_in_union() && has_testable_size(func, array, program.type_env)
    });
    pairs.sort();
    // The weaker conditions come first, so that none of them is left out for a stronger one.
    for (relation, condition) in [
        (LE, Condition::AtMost as fn(Leaf, Leaf) -> Condition),
        (LT, Condition::Below),
    ] {
        for (int, array) in &pairs {
            if accept(condition(int.clone(), array.clone())) {
                *facts
                    .size_relations
                    .entry((int.clone(), array.clone()))
                    .or_insert(0) |= relation;
            }
        }
    }
    facts
}

/// The facts among `start` that every call `func` makes of itself establishes, where `func` is
/// entered with them: the largest such part of `start`.
fn kept_across_calls_of_itself(
    func: &RcFunc,
    own_subjects: &SubjectsOfItself,
    start: LeafFacts,
    program: ProgramFacts,
) -> LeafFacts {
    let mut facts = start;
    loop {
        let walk = BodyWalk::over_func(func, program, own_subjects, Some(&facts));
        if !facts.meet(&walk.observed_calls[&func.name]) {
            return facts;
        }
    }
}

/// What is found of the range checks of `func` where it is entered with `facts`.
fn checks_entered_with(
    func: &RcFunc,
    own_subjects: &SubjectsOfItself,
    facts: &LeafFacts,
    program: ProgramFacts,
) -> CheckFindings {
    BodyWalk::over_func(func, program, own_subjects, Some(facts)).checks
}

/// What is found of the range checks of the loop `func` that holds at every call of the loop by
/// itself, and at the call that enters it, where it is entered with `known` and `conditions` holding
/// of its inputs.
fn checks_kept_under_conditions(
    func: &RcFunc,
    own_subjects: &SubjectsOfItself,
    known: &LeafFacts,
    conditions: &[Condition],
    program: ProgramFacts,
) -> CheckFindings {
    let entry = with_conditions(known, conditions);
    let kept = kept_across_calls_of_itself(func, own_subjects, entry, program);
    checks_entered_with(func, own_subjects, &kept, program)
}

/// The facts of `facts` that a `Condition` can express, in order.
fn conditions_of(facts: &LeafFacts) -> Vec<Condition> {
    let mut conditions: Vec<Condition> = facts
        .lower_bounds
        .keys()
        .cloned()
        .map(Condition::NonNeg)
        .collect();
    for ((int, array), relations) in &facts.size_relations {
        if relations & LT != 0 {
            conditions.push(Condition::Below(int.clone(), array.clone()));
        }
        if relations & LE != 0 {
            conditions.push(Condition::AtMost(int.clone(), array.clone()));
        }
    }
    conditions.sort();
    conditions
}

impl LeafFacts {
    /// Whether these facts state `condition`.
    fn states(&self, condition: &Condition) -> bool {
        let has_relation = |int: &Leaf, array: &Leaf, bit: Relations| {
            self.size_relations
                .get(&(int.clone(), array.clone()))
                .is_some_and(|relations| relations & bit != 0)
        };
        match condition {
            Condition::NonNeg(int) => self.lower_bounds.contains_key(int),
            Condition::Below(int, array) => has_relation(int, array, LT),
            Condition::AtMost(int, array) => has_relation(int, array, LE),
        }
    }
}

/// `facts` with `conditions` added.
fn with_conditions(facts: &LeafFacts, conditions: &[Condition]) -> LeafFacts {
    let mut facts = facts.clone();
    for condition in conditions {
        let (pair, relations) = match condition {
            Condition::NonNeg(int) => {
                facts.lower_bounds.entry(int.clone()).or_insert(0);
                continue;
            }
            // Below a size is also at most it. Both are stated, since `LeafFacts::meet` keeps each
            // relation on its own, and a call of the loop may establish the weaker one alone.
            Condition::Below(int, array) => ((int.clone(), array.clone()), LT | LE),
            Condition::AtMost(int, array) => ((int.clone(), array.clone()), LE),
        };
        *facts.size_relations.entry(pair).or_default() |= relations;
    }
    facts
}

/// Whether the entry of `func` can read the size of the array at `array` of the inputs: it is in no
/// union, and is an `Array`, whose size `ArrayGetSizeOp` reads. No operation reads the size of a
/// punched array.
fn has_testable_size(func: &RcFunc, array: &Leaf, type_env: &TypeEnv) -> bool {
    !array.is_in_union() && type_at(func, &array.place, type_env).is_array()
}

/// The type of the value at `place` of the inputs of `func`.
fn type_at(func: &RcFunc, place: &Place, type_env: &TypeEnv) -> Arc<TypeNode> {
    let mut ty = func.params[place.position].ty.clone();
    for i in &place.path {
        ty = ty.field_types(type_env)[*i].clone();
    }
    ty
}

/// A loop split by `split`.
struct Split {
    /// The function that tests the conditions on entry, which keeps the name of the loop.
    dispatch: RcFunc,
    /// The version entered where every condition holds.
    fast: RcFunc,
    /// The version entered where a condition fails.
    slow: RcFunc,
}

/// Split `func` into the function that tests `conditions` on entry and the fast and the slow
/// version it calls, each with the range checks proven of it dropped.
///
/// # Arguments
/// * `func` — the loop, whose range checks are all still there.
/// * `analysis` — the fixpoint over the program `func` is in.
fn split(
    func: &RcFunc,
    own_subjects: &SubjectsOfItself,
    conditions: &[Condition],
    analysis: &Analysis,
    type_env: &TypeEnv,
) -> Split {
    // The test reads the parameters alone and passes them on alone.
    assert!(
        !func.takes_capture(),
        "the loop `{}` versioned takes a capture",
        func.name.name.to_string()
    );
    let known = &analysis.input_facts[&func.name];
    let with_checks_rewritten = |checks: &CheckFindings| RcFunc {
        body: checks.rewrite(&func.body, type_env),
        ..func.clone()
    };
    let program = analysis.program_facts(type_env);
    let fast = with_checks_rewritten(&checks_kept_under_conditions(
        func,
        own_subjects,
        known,
        conditions,
        program,
    ));
    let fast = copy_calling_itself(&fast, "F");
    let as_before = with_checks_rewritten(&analysis.checks);
    let slow = RcFunc {
        rarely_called: true,
        ..copy_calling_itself(&as_before, "S")
    };
    let guard = guard_of_loop_stopping_unless(conditions, func, known, program);
    let body =
        EntryTest::new(&as_before, type_env).build(conditions, &fast.name, &slow.name, guard);
    let dispatch = RcFunc {
        body,
        inline_into_callers: true,
        ..as_before
    };
    Split {
        dispatch,
        fast,
        slow,
    }
}

/// A copy of `func` whose name and local names take the suffix `distinguisher` spells, and whose
/// calls of `func` call the copy.
fn copy_calling_itself(func: &RcFunc, distinguisher: &str) -> RcFunc {
    let suffix = copy_suffix(copy_tag::LOOP_VERSION, distinguisher);
    let mut name = func.name.clone();
    name.name.name.push_str(&suffix);
    // The loop is mentioned only as the callee of calls, so renaming its name redirects them.
    let to_copy = [(func.name.name.clone(), name.name.clone())]
        .into_iter()
        .collect();
    let body = substitute_expr(&func.body, &to_copy);
    fresh_copy_of_function(func, name, &body, &suffix)
}

/// The body of the function that tests the conditions on the entry of a loop, as it is built.
struct EntryTest<'a> {
    /// The loop.
    func: &'a RcFunc,
    /// The types the fields of an input are read from.
    type_env: &'a TypeEnv,
    /// The bindings before the test, in order.
    prelude: Vec<PendingBinding>,
    /// The variable holding the value at each place of the inputs the test has read.
    place_vars: Map<Place, RcVar>,
    /// The variable holding the size of the array at each leaf the test has read the size of.
    size_vars: Map<Leaf, RcVar>,
    /// How many variables the test has minted, which tells their names apart.
    minted: usize,
}

impl<'a> EntryTest<'a> {
    /// The body for `func` with nothing bound yet.
    fn new(func: &'a RcFunc, type_env: &'a TypeEnv) -> EntryTest<'a> {
        EntryTest {
            func,
            type_env,
            prelude: vec![],
            place_vars: Map::default(),
            size_vars: Map::default(),
            minted: 0,
        }
    }

    /// The body: it computes each condition, and calls `fast` where every one holds and `slow`
    /// where one does not, with the inputs of the loop.
    ///
    /// # Arguments
    /// * `guard` — the guard of the loop, given where a call that fails a condition never returns
    ///   once the guard goes on. The body then evaluates the guard first. Where the guard leaves
    ///   the loop, it does what the loop does there; where the guard goes on, it does the above,
    ///   and stops the program past the call of `slow`.
    fn build(
        mut self,
        conditions: &[Condition],
        fast: &FuncRef,
        slow: &FuncRef,
        guard: Option<Guard>,
    ) -> RcExprNode {
        let tests: Vec<RcVar> = conditions.iter().map(|c| self.test(c)).collect();
        let mut body = self.call(fast);
        for test in tests.iter().rev() {
            let slow_call = match guard {
                Some(_) => self.call_never_returning(slow),
                None => self.call(slow),
            };
            let result = self.mint("versioned", self.func.ret_ty.clone());
            let payload_tys = test.ty.field_types(self.type_env);
            let arms = vec![
                MatchArm {
                    tag: Some(BOOL_TRUE_TAG),
                    binder: Some(self.mint("unit", payload_tys[BOOL_TRUE_TAG].clone())),
                    body,
                },
                MatchArm {
                    tag: Some(BOOL_FALSE_TAG),
                    binder: Some(self.mint("unit", payload_tys[BOOL_FALSE_TAG].clone())),
                    body: slow_call,
                },
            ];
            body = tail_match(result, test, arms, &None);
        }
        let body = fold_bindings(self.prelude, body);
        match guard {
            Some(guard) => guard.replace_going_on_arm(&self.func.body, body),
            None => body,
        }
    }

    /// `let r = callee(inputs); ret r`.
    fn call(&mut self, callee: &FuncRef) -> RcExprNode {
        let result = self.mint("versioned", self.func.ret_ty.clone());
        self.call_then(callee, result.clone(), ret(result))
    }

    /// `let r = callee(inputs); let u = after_never_returning(r); ret u`, for a call that never
    /// returns.
    fn call_never_returning(&mut self, callee: &FuncRef) -> RcExprNode {
        let result = self.mint("versioned", self.func.ret_ty.clone());
        let never = self.mint("never", self.func.ret_ty.clone());
        let op = AfterNeverReturningOp::new(result.name.clone());
        let past_the_call = RcExprNode::without_source(RcExpr::Let(
            never.clone(),
            RcRhs::Builtin(Box::new(op), vec![result.clone()]),
            ret(never),
        ));
        self.call_then(callee, result, past_the_call)
    }

    /// `let result = callee(inputs); k`.
    fn call_then(&self, callee: &FuncRef, result: RcVar, k: RcExprNode) -> RcExprNode {
        let callee_var = RcVar::without_source(callee.name.clone(), self.func.fn_ty.clone());
        RcExprNode::without_source(RcExpr::Let(
            result,
            RcRhs::App(callee_var, self.func.params.clone()),
            k,
        ))
    }

    /// A `Bool` variable holding whether `condition` holds, bound in the prelude.
    fn test(&mut self, condition: &Condition) -> RcVar {
        let (lhs, comparison, rhs) = condition.comparison();
        let (lhs, rhs) = (self.operand_var(lhs), self.operand_var(rhs));
        let (lhs_name, rhs_name) = (lhs.name.clone(), rhs.name.clone());
        let op: Box<dyn BuiltinOp> = match comparison {
            Comparison::Less => Box::new(IntLessThanOp::new(lhs_name, rhs_name)),
            Comparison::LessEq => Box::new(IntLessThanOrEqOp::new(lhs_name, rhs_name)),
            Comparison::Equal => unreachable!("no condition is an equality"),
        };
        let test = self.mint("holds", make_bool_ty());
        self.prelude.push(PendingBinding::Let(
            test.clone(),
            RcRhs::Builtin(op, vec![lhs, rhs]),
            None,
        ));
        test
    }

    /// The variable holding `operand`, bound in the prelude.
    fn operand_var(&mut self, operand: Operand) -> RcVar {
        match operand {
            Operand::Zero => {
                let zero = self.mint("zero", make_i64_ty());
                self.prelude.push(PendingBinding::Let(
                    zero.clone(),
                    RcRhs::Builtin(Box::new(IntLitOp::of_i64(0)), vec![]),
                    None,
                ));
                zero
            }
            Operand::Int(int) => self.var_at(&int.place),
            Operand::SizeOf(array) => self.size_var(array),
        }
    }

    /// The variable holding the size of the array at `leaf` of the inputs, read in the prelude
    /// where it is not read yet.
    fn size_var(&mut self, leaf: &Leaf) -> RcVar {
        if let Some(var) = self.size_vars.get(leaf) {
            return var.clone();
        }
        let array = self.var_at(&leaf.place);
        assert!(
            array.ty.is_array(),
            "the test of a loop reads the size of `{}`, which is no `Array`",
            array.name.to_string()
        );
        let size = self.mint("size", make_i64_ty());
        self.prelude.push(PendingBinding::Let(
            size.clone(),
            RcRhs::Builtin(
                Box::new(ArrayGetSizeOp::new(array.name.clone())),
                vec![array],
            ),
            None,
        ));
        self.size_vars.insert(leaf.clone(), size.clone());
        size
    }

    /// The variable holding the value at `place` of the inputs, taking apart the unboxed structs on
    /// the way to it in the prelude where they are not taken apart yet. The place is in no union.
    fn var_at(&mut self, place: &Place) -> RcVar {
        if let Some(var) = self.place_vars.get(place) {
            return var.clone();
        }
        let Some((_, above)) = place.path.split_last() else {
            return self.func.params[place.position].clone();
        };
        let place_at = |path| Place {
            position: place.position,
            path,
        };
        let container = self.var_at(&place_at(above.to_vec()));
        assert!(
            container.ty.is_struct(self.type_env),
            "the test of a loop takes apart `{}`, which is no struct",
            container.name.to_string()
        );
        let fields: Vec<(usize, RcVar)> = container
            .ty
            .unpunched_field_types(self.type_env)
            .into_iter()
            .map(|(i, ty)| (i, self.mint("field", ty)))
            .collect();
        for (i, field) in &fields {
            let mut path = above.to_vec();
            path.push(*i);
            self.place_vars.insert(place_at(path), field.clone());
        }
        self.prelude
            .push(PendingBinding::DestructureUnboxed(container, fields, None));
        self.place_vars[place].clone()
    }

    /// A fresh variable of type `ty`, named after the first parameter of the loop, whose name no
    /// other function's variables take.
    fn mint(&mut self, hint: &str, ty: Arc<TypeNode>) -> RcVar {
        self.minted += 1;
        let mut name = self.func.params[0].name.clone();
        name.name.push_str(&copy_suffix(
            copy_tag::LOOP_VERSION,
            &format!("D{}{}", self.minted, hint),
        ));
        RcVar::without_source(name, ty)
    }
}

/// `ret x`.
fn ret(x: RcVar) -> RcExprNode {
    RcExprNode::without_source(RcExpr::Ret(x))
}
