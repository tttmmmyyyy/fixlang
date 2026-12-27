//! Which bindings and closures of a program locality inference may prove nothing of, because an
//! object they reach may leave the local state after they are made (`leaving_local`).
//!
//! # Published objects
//!
//! In a threaded build, an operation may put an object into the threaded state, or hand it to foreign
//! code, while a binding still reaches it. Such an object is *published*.
//!
//! `Std::FFI::pack_for_thread` and `Std::mark_threaded` put every object their operand reaches into
//! `RefcntState::THREADED`. Any other binding reaching one of those objects then holds a threaded
//! object, which locality inference would otherwise prove local from where the binding was made. The
//! bindings that can reach such an object are the ones its objects came from: the operand, the values
//! the operand was built from, and back through every binding the objects passed through, into the
//! callers that passed them in. This analysis follows those edges back and reports every leaf it
//! reaches. Locality inference then proves nothing of those leaves, and carries that forward to every
//! value made from them.
//!
//! The answer is flow-insensitive: locality inference proves nothing of a reported leaf, even at the
//! points that run before the operation that marks it.
//!
//! Three things bound where an object can come from:
//!
//! - **An operation's result** holds objects of the operands its `result_locality` names, and of no
//!   other (see `BuiltinOp::result_locality`).
//! - **A direct call's result** holds objects of the inputs the callee's body can trace its result
//!   back to, which `summarize` computes for every function to a fixed point, and objects the callee
//!   made. The walk enters the callee at its result, so the bindings that made those objects are
//!   reported too; it leaves the callee's inputs to the summary, which names the arguments of this
//!   call alone.
//! - **A function's input** comes from the arguments of its direct calls, and a capture from the
//!   values a `Closure` captures. A function whose parameters receive values from elsewhere — one a
//!   closure value can call, the entry point, an exported function — has callers this analysis does
//!   not see, so reaching one of its parameters leaves the answer unbounded.
//!
//! Foreign code is the remaining way an object travels. `Std::FFI::boxed_to_retained_ptr` hands it
//! over, and it may come back anywhere foreign code reaches: rebuilt by
//! `Std::FFI::boxed_from_retained_ptr` in any body, the result of a closure value that rebuilds it,
//! or written through a pointer into a container. Foreign code may also pass it on to another Fix
//! image, which may mark it threaded. So every value handed over is reported, with whatever its
//! objects came from.
//!
//! The walk back stops at the result of an indirect call, and at the result of an operation that may
//! call a closure: it steps to the closure and the arguments, and leaves out what the function called
//! made. No binding of that function outlives the call, so none is left to report. A closure made
//! there does outlive it, together with what it captured.
//!
//! # Closures
//!
//! Locality inference proves the capture of a closure local, inside the function the closure
//! carries, from what holds where the closure is made. A captured object leaves the local state after
//! that by being published, or, in any build, by joining a global value's graph, which is marked
//! global once the initializer returns. The same walk, started from the published operands and the
//! results of the initializers, finds the closures those graphs may hold. It differs from the walk
//! for the bindings in two ways: it passes over a binding whose value can hold no closure, and it
//! enters every function an indirect call may reach, since a closure made there outlives the call.

use crate::ast::name::FullName;
use crate::ast::type_env::TypeEnv;
use crate::ast::types::TypeNode;
use crate::misc::{grow_stack, Map, Set};
use crate::rc_ir::ast::{FieldPath, FuncRef, RcExpr, RcExprNode, RcFunc, RcProgram, RcRhs, RcVar};
use crate::rc_ir::leaf_map::boxed_leaf_paths;
use crate::rc_ir::locality::ExtCond;
use std::sync::Arc;

/// A body of the program: a function's, or a global initializer's.
#[derive(Clone, PartialEq, Eq, Hash)]
pub enum Body {
    /// The body of this function.
    Func(FuncRef),
    /// The initializer of this global value.
    Global(FullName),
}

/// What of a program locality inference proves nothing of, since objects reached from there may leave
/// the local state later.
#[derive(Default)]
pub struct LeavingLocal(Map<Body, LeavingInBody>);

/// The part of `LeavingLocal` that lies in one body.
#[derive(Default)]
pub struct LeavingInBody {
    /// The leaves of each binding that may hold a published object.
    pub leaves: Map<FullName, Set<FieldPath>>,
    /// The bindings holding a closure whose captured objects may leave the local state after the
    /// closure is made.
    pub closures: Set<FullName>,
}

impl LeavingLocal {
    /// What lies in `body`. `None` when nothing does.
    pub fn in_body(&self, body: &Body) -> Option<&LeavingInBody> {
        self.0.get(body)
    }
}

/// Where a value's objects may come from outside the body holding it.
#[derive(Clone, PartialEq, Eq, Hash)]
enum Source {
    /// A leaf of a parameter of the function: the parameter's index and the leaf's path.
    Param(FuncRef, usize, FieldPath),
    /// The capture of the function, which takes every leaf of every value a `Closure` of it captured.
    Capture(FuncRef),
}

/// One place a binding's leaf may take objects from.
#[derive(Clone)]
enum Pred {
    /// The leaf at the path of another binding of the same body.
    Leaf(FullName, FieldPath),
    /// A place outside the body.
    Source(Source),
    /// The result leaf at the path of the direct call at this index of `BodyGraph::calls`.
    Call(usize, FieldPath),
    /// The result of whichever function the closure value called there carries.
    Indirect(IndirectStep),
}

/// The edges back from each leaf of a body, and the places in the body the analysis starts from or
/// passes through.
#[derive(Default)]
struct BodyGraph {
    /// Where each leaf of each binding may take objects from. A leaf with no entry takes none from
    /// anywhere else: a fresh object, or a value with no boxed leaf.
    preds: Map<FullName, Map<FieldPath, Vec<Pred>>>,
    /// The binding the body returns.
    ret: Option<RcVar>,
    /// Each direct call: the callee and the arguments.
    calls: Vec<(FuncRef, Vec<RcVar>)>,
    /// Each closure made: the binding holding it, the function and the captured values.
    closures: Vec<(RcVar, FuncRef, Vec<RcVar>)>,
    /// The bindings whose value can hold a closure.
    may_hold_closure: Set<FullName>,
    /// The operands an operation publishes (see `BuiltinOp::published_operand`).
    published: Vec<RcVar>,
}

impl BodyGraph {
    /// Record that the leaf `path` of `x` may take objects from `pred`.
    fn add(&mut self, x: &FullName, path: &FieldPath, pred: Pred) {
        self.preds
            .entry(x.clone())
            .or_default()
            .entry(path.clone())
            .or_default()
            .push(pred);
    }

    /// The binding the body returns.
    fn returned(&self) -> &RcVar {
        self.ret.as_ref().expect("a body returns a value")
    }

    /// The edges back from the leaf `path` of `x`.
    fn preds_of(&self, x: &FullName, path: &FieldPath) -> &[Pred] {
        self.preds
            .get(x)
            .and_then(|leaves| leaves.get(path))
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }
}

/// Builds the `BodyGraph` of one body.
struct GraphBuilder<'a> {
    /// The program, whose function table tells a direct call from a call of a closure value.
    prog: &'a RcProgram,
    /// The type environment, which gives the boxed leaves of each binding's type.
    type_env: &'a TypeEnv,
    /// Which types can hold a closure, as worked out so far.
    holds_closure: &'a mut Map<Arc<TypeNode>, bool>,
    /// The graph built so far.
    graph: BodyGraph,
}

impl<'a> GraphBuilder<'a> {
    /// A builder starting from an empty graph.
    fn new(
        prog: &'a RcProgram,
        type_env: &'a TypeEnv,
        holds_closure: &'a mut Map<Arc<TypeNode>, bool>,
    ) -> GraphBuilder<'a> {
        GraphBuilder {
            prog,
            type_env,
            holds_closure,
            graph: BodyGraph::default(),
        }
    }

    /// Record whether the value of `x` can hold a closure.
    fn note_binding(&mut self, x: &RcVar) {
        let holds = *self
            .holds_closure
            .entry(x.ty.clone())
            .or_insert_with(|| reaches_closure(&x.ty, self.type_env));
        if holds {
            self.graph.may_hold_closure.insert(x.name.clone());
        }
    }

    /// Record that the leaf `path` of `x` may take objects from the leaf `source_path` of `source`.
    /// A global source adds no edge: see `local_leaf_paths`.
    fn add_leaf(&mut self, x: &FullName, path: &FieldPath, source: &RcVar, source_path: FieldPath) {
        if !source.name.is_global() {
            let pred = Pred::Leaf(source.name.clone(), source_path);
            self.graph.add(x, path, pred);
        }
    }

    /// Record that every leaf of `x` may take objects from `source` given the leaf's path.
    fn add_source(&mut self, x: &RcVar, source: impl Fn(&FieldPath) -> Source) {
        self.note_binding(x);
        for path in boxed_leaf_paths(&x.ty, self.type_env) {
            let pred = Pred::Source(source(&path));
            self.graph.add(&x.name, &path, pred);
        }
    }

    /// Record that every leaf of `x` may take objects from every leaf of each of `sources`.
    fn add_all(&mut self, x: &RcVar, sources: &[&RcVar]) {
        for path in boxed_leaf_paths(&x.ty, self.type_env) {
            self.add_all_at(x, &path, sources);
        }
    }

    /// Record that the leaf `path` of `x` may take objects from every leaf of each of `sources`.
    fn add_all_at(&mut self, x: &RcVar, path: &FieldPath, sources: &[&RcVar]) {
        for s in sources {
            for p in local_leaf_paths(s, self.type_env) {
                self.add_leaf(&x.name, path, s, p);
            }
        }
    }

    /// Record that the leaf `path` of `x` may take objects from the leaf `prefix ++ path` of `source`,
    /// for every leaf of `x`: `x` is a part of `source`.
    fn add_part_of(&mut self, x: &RcVar, source: &RcVar, prefix: &[usize]) {
        for path in boxed_leaf_paths(&x.ty, self.type_env) {
            let mut source_path = prefix.to_vec();
            source_path.extend(path.iter().copied());
            self.add_leaf(&x.name, &path, source, source_path);
        }
    }

    /// Add the edges of one node and everything it continues into. Returns the binding the node
    /// evaluates to.
    fn walk(&mut self, node: &RcExprNode) -> RcVar {
        grow_stack(|| self.walk_inner(node))
    }

    /// One node of `walk`.
    fn walk_inner(&mut self, node: &RcExprNode) -> RcVar {
        match node.expr.as_ref() {
            RcExpr::Ret(x) => x.clone(),
            RcExpr::Let(x, rhs, k) => {
                self.bind(x, rhs);
                self.walk(k)
            }
            RcExpr::Retain(_, _, _, k) | RcExpr::Release(_, _, _, k) | RcExpr::Eval(_, k) => {
                self.walk(k)
            }
            RcExpr::DestructureUnboxed(container, fields, k) => {
                for (i, field) in fields {
                    self.note_binding(field);
                    self.add_part_of(field, container, &[*i]);
                }
                self.walk(k)
            }
        }
    }

    /// Add the edges of `let x = rhs`.
    fn bind(&mut self, x: &RcVar, rhs: &RcRhs) {
        self.note_binding(x);
        match rhs {
            RcRhs::Var(y) => self.add_part_of(x, y, &[]),
            RcRhs::Builtin(op, args) => {
                let arg_tys: Vec<_> = args.iter().map(|a| a.ty.clone()).collect();
                let declared = op.result_locality(&x.ty, &arg_tys, self.type_env);
                for path in boxed_leaf_paths(&x.ty, self.type_env) {
                    // `deep` covers `root`, so its atoms name every operand leaf the result leaf may
                    // hold objects of.
                    match &declared.leaf_at(&path).deep {
                        ExtCond::Always => {
                            let all: Vec<&RcVar> = args.iter().collect();
                            self.add_all_at(x, &path, &all);
                            // The value may be what the function the operation applied made.
                            if op.applies_a_function_operand() {
                                let pred = Pred::Indirect(IndirectStep::InOperation);
                                self.graph.add(&x.name, &path, pred);
                            }
                        }
                        ExtCond::IfAny(atoms) => {
                            for atom in atoms {
                                self.add_leaf(&x.name, &path, &args[atom.input], atom.path.clone());
                            }
                        }
                    }
                }
                if let Some(i) = op.published_operand() {
                    self.graph.published.push(args[i].clone());
                }
            }
            RcRhs::Closure(f, caps) => {
                self.graph
                    .closures
                    .push((x.clone(), f.clone(), caps.clone()));
                let caps: Vec<&RcVar> = caps.iter().collect();
                self.add_all(x, &caps);
            }
            RcRhs::App(callee, args) => {
                let cref = FuncRef {
                    name: callee.name.clone(),
                };
                if self.prog.funcs.contains_key(&cref) {
                    let index = self.graph.calls.len();
                    self.graph.calls.push((cref, args.clone()));
                    for path in boxed_leaf_paths(&x.ty, self.type_env) {
                        self.graph
                            .add(&x.name, &path, Pred::Call(index, path.clone()));
                    }
                } else {
                    // A closure value: whatever it calls may hand back objects of its arguments, of
                    // what it captured, or that it made.
                    let mut sources: Vec<&RcVar> = args.iter().collect();
                    sources.push(callee);
                    self.add_all(x, &sources);
                    for path in boxed_leaf_paths(&x.ty, self.type_env) {
                        let step = IndirectStep::Returning(x.ty.clone(), path.clone());
                        let pred = Pred::Indirect(step);
                        self.graph.add(&x.name, &path, pred);
                    }
                }
            }
            RcRhs::Match(scrut, arms) => {
                for arm in arms {
                    if let Some(binder) = &arm.binder {
                        self.note_binding(binder);
                        self.add_part_of(binder, scrut, arm.tag.as_slice());
                    }
                    let arm_value = self.walk(&arm.body);
                    self.add_part_of(x, &arm_value, &[]);
                }
            }
        }
    }
}

/// Whether a value of type `ty` can hold a closure, in itself or in anything it reaches. A dynamic
/// object, whose contents the type leaves out, can.
fn reaches_closure(ty: &Arc<TypeNode>, type_env: &TypeEnv) -> bool {
    let mut seen: Set<Arc<TypeNode>> = Set::default();
    let mut stack = vec![ty.clone()];
    while let Some(ty) = stack.pop() {
        if ty.is_arrow() || ty.is_dynamic() {
            return true;
        }
        if seen.insert(ty.clone()) {
            stack.extend(ty.field_types(type_env));
        }
    }
    false
}

/// The boxed leaf paths of `v` that a binding holds. A global holds none: its objects are global,
/// and marking an object threaded leaves a global one as it is.
fn local_leaf_paths(v: &RcVar, type_env: &TypeEnv) -> Vec<FieldPath> {
    if v.name.is_global() {
        return vec![];
    }
    boxed_leaf_paths(&v.ty, type_env)
}

/// The graph of a function's body, its inputs included.
fn func_graph(
    prog: &RcProgram,
    type_env: &TypeEnv,
    holds_closure: &mut Map<Arc<TypeNode>, bool>,
    func: &RcFunc,
) -> BodyGraph {
    let mut builder = GraphBuilder::new(prog, type_env, holds_closure);
    for (i, param) in func.params.iter().enumerate() {
        builder.add_source(param, |path| {
            Source::Param(func.name.clone(), i, path.clone())
        });
    }
    if let Some(cap) = &func.capture {
        builder.add_source(cap, |_| Source::Capture(func.name.clone()));
    }
    let ret = builder.walk(&func.body);
    builder.graph.ret = Some(ret);
    builder.graph
}

/// The graph of a global initializer.
fn global_graph(
    prog: &RcProgram,
    type_env: &TypeEnv,
    holds_closure: &mut Map<Arc<TypeNode>, bool>,
    init: &RcExprNode,
) -> BodyGraph {
    let mut builder = GraphBuilder::new(prog, type_env, holds_closure);
    let ret = builder.walk(init);
    builder.graph.ret = Some(ret);
    builder.graph
}

/// For each function, the places outside its body each leaf of its result may take objects from.
type Summaries = Map<FuncRef, Map<FieldPath, Set<Source>>>;

/// One step back from a leaf of a body.
enum Step {
    /// To the leaf at the path of another binding of the same body.
    Leaf(FullName, FieldPath),
    /// To a place outside the body.
    Source(Source),
    /// Into the body of a direct call's callee, at the leaf at the path of its result.
    Callee(FuncRef, FieldPath),
    /// Into the functions a closure value called there may carry.
    Indirect(IndirectStep),
}

/// A step into the functions a closure value may carry.
#[derive(Clone, PartialEq, Eq, Hash)]
enum IndirectStep {
    /// Into every closure target returning this type, at the leaf at the path of its result: an
    /// indirect call.
    Returning(Arc<TypeNode>, FieldPath),
    /// Into every closure target, at every leaf of its result: an operation applying a function.
    InOperation,
}

/// The steps back from the leaf `path` of `x`, a binding of `graph`'s body. A direct call's result
/// steps to what the callee's summary names, as it stands at the call, and into the callee.
fn steps_back(
    graph: &BodyGraph,
    summaries: &Summaries,
    x: &FullName,
    path: &FieldPath,
) -> Vec<Step> {
    let mut out = vec![];
    for pred in graph.preds_of(x, path) {
        match pred {
            Pred::Leaf(y, q) => out.push(Step::Leaf(y.clone(), q.clone())),
            Pred::Source(s) => out.push(Step::Source(s.clone())),
            Pred::Call(index, q) => {
                let (callee, args) = &graph.calls[*index];
                for s in summaries[callee].get(q).into_iter().flatten() {
                    out.extend(step_at_call(callee, args, s));
                }
                out.push(Step::Callee(callee.clone(), q.clone()));
            }
            Pred::Indirect(call) => out.push(Step::Indirect(call.clone())),
        }
    }
    out
}

/// Every place outside `graph`'s body that the leaf `start` may take objects from, following the
/// edges back through the body and through each direct call by the callee's summary.
fn sources_of(
    graph: &BodyGraph,
    summaries: &Summaries,
    start: (FullName, FieldPath),
) -> Set<Source> {
    let mut seen: Set<(FullName, FieldPath)> = Set::default();
    let mut stack = vec![start];
    let mut out = Set::default();
    while let Some((x, path)) = stack.pop() {
        if !seen.insert((x.clone(), path.clone())) {
            continue;
        }
        for step in steps_back(graph, summaries, &x, &path) {
            match step {
                Step::Leaf(y, q) => stack.push((y, q)),
                Step::Source(s) => {
                    out.insert(s);
                }
                // The callee's sources are in its summary, which the call already stepped to.
                // An indirect call steps to its callee value and its arguments, which cover the
                // capture and the parameters of whatever it reaches.
                Step::Callee(..) | Step::Indirect(_) => {}
            }
        }
    }
    out
}

/// The step that `source`, a place the callee's result may take objects from, stands for at a direct
/// call of `callee` with `args`. A parameter of the callee stands for the leaf of the argument
/// passed. A capture stands for itself, since a direct call passes no capture. `None` when the
/// argument is a global, whose objects belong to no binding.
fn step_at_call(callee: &FuncRef, args: &[RcVar], source: &Source) -> Option<Step> {
    match source {
        Source::Param(f, i, path) => {
            // A summary names the parameters of its own function alone: each call inside the
            // function stands its callee's parameters for the arguments passed.
            assert!(
                f == callee,
                "the summary of {} names a parameter of {}",
                callee.name.to_string(),
                f.name.to_string()
            );
            let arg = &args[*i];
            if arg.name.is_global() {
                None
            } else {
                Some(Step::Leaf(arg.name.clone(), path.clone()))
            }
        }
        Source::Capture(_) => Some(Step::Source(source.clone())),
    }
}

/// Each function's summary, computed to a fixed point from the empty one. A summary only grows, and
/// the sources are finitely many, so it converges.
fn summarize(prog: &RcProgram, type_env: &TypeEnv, graphs: &Map<Body, BodyGraph>) -> Summaries {
    let mut summaries: Summaries = prog
        .funcs
        .keys()
        .map(|f| (f.clone(), Map::default()))
        .collect();
    loop {
        let mut changed = false;
        for (fref, func) in &prog.funcs {
            let graph = &graphs[&Body::Func(fref.clone())];
            let ret = graph.returned();
            if ret.name.is_global() {
                continue;
            }
            for path in boxed_leaf_paths(&func.ret_ty, type_env) {
                let sources = sources_of(graph, &summaries, (ret.name.clone(), path.clone()));
                let known = summaries.get_mut(fref).unwrap().entry(path).or_default();
                for s in sources {
                    changed |= known.insert(s);
                }
            }
        }
        if !changed {
            return summaries;
        }
    }
}

/// One step of a walk back.
enum Visit {
    /// The leaf at the path of a binding of the body, and how far the walk goes on from it.
    Leaf(Body, FullName, FieldPath, Reach),
    /// A place outside every body: a function's input.
    Source(Source),
}

/// How far the walk goes on from a leaf.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Reach {
    /// Through the body, the callees it calls, and on to the body's sources.
    Out,
    /// Through the body and the callees it calls. The walk reaches a leaf this way when it enters a
    /// callee from a call's result, and the call has stepped to the callee's sources by its summary.
    Within,
}

/// The leaves a walk back reached, each with how far the walk went on from it.
type Reached = Map<(Body, FullName, FieldPath), Reach>;

/// The value flow of a whole program, read backwards.
struct ValueFlow<'a> {
    /// The program.
    prog: &'a RcProgram,
    /// The type environment, which gives the boxed leaves of each binding's type.
    type_env: &'a TypeEnv,
    /// The graph of each body.
    graphs: &'a Map<Body, BodyGraph>,
    /// What each function's result may take from outside its body.
    summaries: Summaries,
    /// The functions with callers the analysis does not see.
    unseen: Set<FuncRef>,
    /// The functions a closure value may carry.
    targets: Set<FuncRef>,
    /// The arguments of each direct call of a function, with the body the call is in.
    calls_of: Map<FuncRef, Vec<(Body, &'a [RcVar])>>,
    /// The values captured by each closure made of a function, with the body it is made in.
    closures_of: Map<FuncRef, Vec<(Body, &'a [RcVar])>>,
}

/// The graph of each body of `prog`.
fn body_graphs(prog: &RcProgram, type_env: &TypeEnv) -> Map<Body, BodyGraph> {
    let mut graphs = Map::default();
    let mut holds_closure = Map::default();
    for (fref, func) in &prog.funcs {
        let graph = func_graph(prog, type_env, &mut holds_closure, func);
        graphs.insert(Body::Func(fref.clone()), graph);
    }
    for g in &prog.globals {
        let graph = global_graph(prog, type_env, &mut holds_closure, &g.init);
        graphs.insert(Body::Global(g.symbol.clone()), graph);
    }
    graphs
}

/// What of `prog` locality inference may prove nothing of. `None` where a published object may have
/// come from a caller the analysis does not see, which leaves every binding unbounded.
///
/// Objects are published in a `threaded` build alone. Elsewhere an object leaves the local state only
/// by joining a global value's graph, and no binding outside that graph reaches it afterwards.
pub fn leaving_local(prog: &RcProgram, type_env: &TypeEnv, threaded: bool) -> Option<LeavingLocal> {
    let graphs = body_graphs(prog, type_env);
    let operands: Vec<(Body, &RcVar)> = graphs
        .iter()
        .flat_map(|(body, graph)| graph.published.iter().map(|v| (body.clone(), v)))
        .collect();
    // The values the closures are looked for in. The published operands are among them in every build:
    // an initializer may hand a closure to foreign code, take it back and return it, and the operand
    // is all that shows the closure reaching the global.
    let mut closure_starts = operands.clone();
    for g in &prog.globals {
        let body = Body::Global(g.symbol.clone());
        let ret = graphs[&body].returned();
        closure_starts.push((body, ret));
    }
    closure_starts.retain(|(body, v)| graphs[body].may_hold_closure.contains(&v.name));
    let published = if threaded { operands } else { vec![] };
    let mut leaving = LeavingLocal::default();
    if published.is_empty() && closure_starts.is_empty() {
        return Some(leaving);
    }

    let flow = ValueFlow::new(prog, type_env, &graphs);
    let (leaves, made_out_of_sight) = flow.published_leaves(published)?;
    // A captured object that is published on its own, apart from the closure, is told by the leaf of
    // the captured value being published, which no leaf tells of an object made out of sight.
    let holding = if made_out_of_sight {
        None
    } else {
        flow.leaves_holding_closures(closure_starts)
    };
    for (body, x, path) in leaves.into_keys() {
        let here = leaving.0.entry(body).or_default();
        here.leaves.entry(x).or_default().insert(path);
    }
    for (body, graph) in &graphs {
        for (x, _, _) in &graph.closures {
            let leaves_local = match &holding {
                Some(reached) => flow.is_reached(reached, body, x),
                None => true,
            };
            if leaves_local {
                let here = leaving.0.entry(body.clone()).or_default();
                here.closures.insert(x.name.clone());
            }
        }
    }
    Some(leaving)
}

impl<'a> ValueFlow<'a> {
    /// Read the value flow of `prog`, whose bodies have the graphs `graphs`.
    fn new(
        prog: &'a RcProgram,
        type_env: &'a TypeEnv,
        graphs: &'a Map<Body, BodyGraph>,
    ) -> ValueFlow<'a> {
        let mut calls_of: Map<FuncRef, Vec<(Body, &[RcVar])>> = Map::default();
        let mut closures_of: Map<FuncRef, Vec<(Body, &[RcVar])>> = Map::default();
        for (body, graph) in graphs {
            for (callee, args) in &graph.calls {
                let calls = calls_of.entry(callee.clone()).or_default();
                calls.push((body.clone(), args));
            }
            for (_, f, caps) in &graph.closures {
                let closures = closures_of.entry(f.clone()).or_default();
                closures.push((body.clone(), caps));
            }
        }
        ValueFlow {
            prog,
            type_env,
            graphs,
            summaries: summarize(prog, type_env, graphs),
            unseen: prog.functions_called_unseen(),
            targets: prog.closure_targets(),
            calls_of,
            closures_of,
        }
    }

    /// The leaves of every binding that may hold an object of one of `published`, and whether such an
    /// object may have been made by a function an indirect call reached, whose bindings the leaves
    /// leave out. `None` where such an object may have come from a caller the analysis does not see.
    fn published_leaves(&self, published: Vec<(Body, &RcVar)>) -> Option<(Reached, bool)> {
        let mut made_out_of_sight = false;
        let reached = self.walk_back(
            published,
            |_, _| true,
            |_| {
                made_out_of_sight = true;
                vec![]
            },
        )?;
        Some((reached, made_out_of_sight))
    }

    /// The leaves of every binding whose value may be a closure, or hold one, that a value of
    /// `starts` holds. `None` where such a closure may have come from a caller the analysis does not
    /// see.
    fn leaves_holding_closures(&self, starts: Vec<(Body, &RcVar)>) -> Option<Reached> {
        self.walk_back(
            starts,
            |body, x| self.graphs[body].may_hold_closure.contains(x),
            |step| self.results_of_targets(step),
        )
    }

    /// Whether a walk that reached `reached` came to the closure that `body` binds to `x`.
    ///
    /// The walk comes to every closure its starts may hold, one rebuilt by an operation inside the
    /// function it carries included: the walk enters that function from a call alone, and a call of a
    /// closure value steps to that value as well.
    fn is_reached(&self, reached: &Reached, body: &Body, x: &RcVar) -> bool {
        boxed_leaf_paths(&x.ty, self.type_env)
            .into_iter()
            .any(|path| reached.contains_key(&(body.clone(), x.name.clone(), path)))
    }

    /// The visit of the leaf at `path` of the result of `callee`. `None` when the result is a global,
    /// whose objects belong to no binding.
    fn result_of(&self, callee: &FuncRef, path: FieldPath) -> Option<Visit> {
        let body = Body::Func(callee.clone());
        let ret = self.graphs[&body].returned();
        (!ret.name.is_global()).then(|| Visit::Leaf(body, ret.name.clone(), path, Reach::Within))
    }

    /// The visits of the results of every closure target the call `step` stands for may reach.
    fn results_of_targets(&self, step: IndirectStep) -> Vec<Visit> {
        let mut out = vec![];
        for f in &self.targets {
            let ret_ty = &self.prog.funcs[f].ret_ty;
            match &step {
                IndirectStep::Returning(ty, path) if ret_ty == ty => {
                    out.extend(self.result_of(f, path.clone()))
                }
                IndirectStep::Returning(..) => {}
                IndirectStep::InOperation => {
                    for path in boxed_leaf_paths(ret_ty, self.type_env) {
                        out.extend(self.result_of(f, path));
                    }
                }
            }
        }
        out
    }

    /// Follow the value flow back from every leaf of `starts`, through the bindings `follows` accepts.
    /// The walk goes on from an indirect call to the visits `at_indirect_call` answers, which it asks
    /// once for each distinct step. `None` where the walk comes to a parameter whose arguments the
    /// analysis does not see.
    fn walk_back(
        &self,
        starts: Vec<(Body, &RcVar)>,
        follows: impl Fn(&Body, &FullName) -> bool,
        mut at_indirect_call: impl FnMut(IndirectStep) -> Vec<Visit>,
    ) -> Option<Reached> {
        let leaves_of = |body: &Body, v: &RcVar| -> Vec<Visit> {
            local_leaf_paths(v, self.type_env)
                .into_iter()
                .map(|p| Visit::Leaf(body.clone(), v.name.clone(), p, Reach::Out))
                .collect()
        };
        let mut stack: Vec<Visit> = vec![];
        for (body, v) in &starts {
            stack.extend(leaves_of(body, v));
        }
        let mut reached = Reached::default();
        let mut seen_sources: Set<Source> = Set::default();
        let mut seen_indirect: Set<IndirectStep> = Set::default();
        while let Some(visit) = stack.pop() {
            match visit {
                Visit::Leaf(body, x, path, reach) => {
                    if !follows(&body, &x) {
                        continue;
                    }
                    let key = (body.clone(), x.clone(), path.clone());
                    match reached.get(&key) {
                        Some(Reach::Out) => continue,
                        Some(Reach::Within) if reach == Reach::Within => continue,
                        _ => {}
                    }
                    reached.insert(key, reach);
                    for step in steps_back(&self.graphs[&body], &self.summaries, &x, &path) {
                        match step {
                            Step::Leaf(y, q) => stack.push(Visit::Leaf(body.clone(), y, q, reach)),
                            Step::Source(s) if reach == Reach::Out => stack.push(Visit::Source(s)),
                            Step::Source(_) => {}
                            Step::Callee(callee, q) => stack.extend(self.result_of(&callee, q)),
                            Step::Indirect(call) => {
                                if seen_indirect.insert(call.clone()) {
                                    stack.extend(at_indirect_call(call));
                                }
                            }
                        }
                    }
                }
                Visit::Source(source) => {
                    if !seen_sources.insert(source.clone()) {
                        continue;
                    }
                    match &source {
                        Source::Param(f, i, path) => {
                            if self.unseen.contains(f) {
                                return None;
                            }
                            for (body, args) in self.calls_of.get(f).into_iter().flatten() {
                                let arg = &args[*i];
                                if !arg.name.is_global() {
                                    stack.push(Visit::Leaf(
                                        body.clone(),
                                        arg.name.clone(),
                                        path.clone(),
                                        Reach::Out,
                                    ));
                                }
                            }
                        }
                        Source::Capture(f) => {
                            for (body, caps) in self.closures_of.get(f).into_iter().flatten() {
                                for cap in caps.iter() {
                                    stack.extend(leaves_of(body, cap));
                                }
                            }
                        }
                    }
                }
            }
        }
        Some(reached)
    }
}
