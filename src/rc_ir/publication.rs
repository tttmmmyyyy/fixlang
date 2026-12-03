//! Publication analysis on the RC IR: which bindings of a threaded build may hold an object that an
//! operation puts into the threaded state while the binding still reaches it.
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
//! The answer is flow-insensitive: a reported leaf proves nothing even where it runs before the
//! operation that marks it.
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
//! Foreign code is the remaining way an object travels: `Std::FFI::boxed_to_retained_ptr` hands it
//! over, and `Std::FFI::boxed_from_retained_ptr` hands it back as a new value. A value handed back
//! may be any value ever handed over, so reaching one reaches all of them.

use crate::ast::name::FullName;
use crate::ast::type_env::TypeEnv;
use crate::misc::{grow_stack, Map, Set};
use crate::rc_ir::ast::{FieldPath, FuncRef, RcExpr, RcExprNode, RcFunc, RcProgram, RcRhs, RcVar};
use crate::rc_ir::leaf_map::boxed_leaf_paths;
use crate::rc_ir::locality::ExtCond;

/// How an operation lets a value reach beyond the thread running it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Crossing {
    /// It does not.
    None,
    /// The operation puts every object the operand at this index reaches into the threaded state,
    /// whatever other bindings still reach them (`pack_for_thread`, `mark_threaded`).
    MarksThreaded(usize),
    /// The operation hands the operand at this index to foreign code as a retained pointer, from
    /// which foreign code can rebuild the value (`boxed_to_retained_ptr`).
    HandsToForeign(usize),
    /// The operation rebuilds its result from a retained pointer foreign code gives it
    /// (`boxed_from_retained_ptr`).
    RebuildsFromForeign,
}

/// A body of the program: a function's, or a global initializer's.
#[derive(Clone, PartialEq, Eq, Hash)]
pub enum Body {
    /// The body of this function.
    Func(FuncRef),
    /// The initializer of this global value.
    Global(FullName),
}

/// The leaves the analysis reports, by body and binding: the leaves locality inference proves
/// nothing of.
#[derive(Default)]
pub struct PublishedLeaves(Map<Body, Map<FullName, Set<FieldPath>>>);

impl PublishedLeaves {
    /// No leaf is published: the answer for a program in which nothing is marked threaded.
    pub fn none() -> PublishedLeaves {
        PublishedLeaves::default()
    }

    /// The published leaves of each binding of `body`.
    pub fn in_body(&self, body: &Body) -> Option<&Map<FullName, Set<FieldPath>>> {
        self.0.get(body)
    }
}

/// Where a value's objects may come from outside the body holding it.
#[derive(Clone, PartialEq, Eq, Hash)]
enum Source {
    /// The leaf at the path of input `.1` of the function: a parameter, or the capture past them.
    Input(FuncRef, usize, FieldPath),
    /// A value foreign code handed back.
    Foreign,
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
    /// Each closure made: the function and the captured values.
    closures: Vec<(FuncRef, Vec<RcVar>)>,
    /// The operands an operation marks threaded.
    marked: Vec<RcVar>,
    /// The operands an operation hands to foreign code.
    handed: Vec<RcVar>,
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
    prog: &'a RcProgram,
    type_env: &'a TypeEnv,
    graph: BodyGraph,
}

impl<'a> GraphBuilder<'a> {
    /// The boxed leaf paths of `v` that a binding of this body holds. A global holds none: its
    /// objects are global, and marking an object threaded leaves a global one as it is.
    fn local_leaves(&self, v: &RcVar) -> Vec<FieldPath> {
        if v.name.is_global() {
            return vec![];
        }
        boxed_leaf_paths(&v.ty, self.type_env)
    }

    /// Record that every leaf of `x` may take objects from every leaf of each of `sources`.
    fn from_all(&mut self, x: &RcVar, sources: &[&RcVar]) {
        let preds: Vec<Pred> = sources
            .iter()
            .flat_map(|s| {
                self.local_leaves(s)
                    .into_iter()
                    .map(|p| Pred::Leaf(s.name.clone(), p))
            })
            .collect();
        for path in boxed_leaf_paths(&x.ty, self.type_env) {
            for pred in &preds {
                self.graph.add(&x.name, &path, pred.clone());
            }
        }
    }

    /// Record that the leaf `path` of `x` may take objects from the leaf `prefix ++ path` of `source`,
    /// for every leaf of `x`: `x` is a part of `source`.
    fn part_of(&mut self, x: &RcVar, source: &RcVar, prefix: &[usize]) {
        if source.name.is_global() {
            return;
        }
        for path in boxed_leaf_paths(&x.ty, self.type_env) {
            let mut source_path = prefix.to_vec();
            source_path.extend(path.iter().copied());
            self.graph
                .add(&x.name, &path, Pred::Leaf(source.name.clone(), source_path));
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
                    self.part_of(field, container, &[*i]);
                }
                self.walk(k)
            }
        }
    }

    /// Add the edges of `let x = rhs`.
    fn bind(&mut self, x: &RcVar, rhs: &RcRhs) {
        match rhs {
            RcRhs::Var(y) => self.part_of(x, y, &[]),
            RcRhs::Builtin(op, args) => {
                let arg_tys: Vec<_> = args.iter().map(|a| a.ty.clone()).collect();
                let declared = op.result_locality(&x.ty, &arg_tys, self.type_env);
                for path in boxed_leaf_paths(&x.ty, self.type_env) {
                    // `deep` covers `root`, so its atoms name every operand leaf the result leaf may
                    // hold objects of.
                    match &declared.leaf_at(&path).deep {
                        ExtCond::Always => {
                            let all: Vec<&RcVar> = args.iter().collect();
                            self.from_all_at(x, &path, &all);
                        }
                        ExtCond::IfAny(atoms) => {
                            for atom in atoms {
                                let arg = &args[atom.input];
                                if !arg.name.is_global() {
                                    let pred = Pred::Leaf(arg.name.clone(), atom.path.clone());
                                    self.graph.add(&x.name, &path, pred);
                                }
                            }
                        }
                    }
                }
                match op.crossing() {
                    Crossing::None => {}
                    Crossing::MarksThreaded(i) => self.graph.marked.push(args[i].clone()),
                    Crossing::HandsToForeign(i) => self.graph.handed.push(args[i].clone()),
                    Crossing::RebuildsFromForeign => {
                        for path in boxed_leaf_paths(&x.ty, self.type_env) {
                            self.graph
                                .add(&x.name, &path, Pred::Source(Source::Foreign));
                        }
                    }
                }
            }
            RcRhs::Closure(f, caps) => {
                self.graph.closures.push((f.clone(), caps.clone()));
                let caps: Vec<&RcVar> = caps.iter().collect();
                self.from_all(x, &caps);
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
                    // A closure value: whatever it calls may hand back objects of its arguments or
                    // of what it captured.
                    let mut sources: Vec<&RcVar> = args.iter().collect();
                    sources.push(callee);
                    self.from_all(x, &sources);
                }
            }
            RcRhs::Match(scrut, arms) => {
                for arm in arms {
                    if let Some(binder) = &arm.binder {
                        match arm.tag {
                            Some(tag) => self.part_of(binder, scrut, &[tag]),
                            None => self.part_of(binder, scrut, &[]),
                        }
                    }
                    let arm_value = self.walk(&arm.body);
                    self.part_of(x, &arm_value, &[]);
                }
            }
        }
    }

    /// Record that the leaf `path` of `x` may take objects from every leaf of each of `sources`.
    fn from_all_at(&mut self, x: &RcVar, path: &FieldPath, sources: &[&RcVar]) {
        for s in sources {
            for p in self.local_leaves(s) {
                self.graph.add(&x.name, path, Pred::Leaf(s.name.clone(), p));
            }
        }
    }
}

/// The graph of a function's body, its inputs included.
fn func_graph(prog: &RcProgram, type_env: &TypeEnv, func: &RcFunc) -> BodyGraph {
    let mut builder = GraphBuilder {
        prog,
        type_env,
        graph: BodyGraph::default(),
    };
    let inputs = func.params.iter().chain(func.capture.iter());
    for (i, input) in inputs.enumerate() {
        for path in boxed_leaf_paths(&input.ty, type_env) {
            let source = Source::Input(func.name.clone(), i, path.clone());
            builder.graph.add(&input.name, &path, Pred::Source(source));
        }
    }
    let ret = builder.walk(&func.body);
    builder.graph.ret = Some(ret);
    builder.graph
}

/// The graph of a global initializer.
fn global_graph(prog: &RcProgram, type_env: &TypeEnv, init: &RcExprNode) -> BodyGraph {
    let mut builder = GraphBuilder {
        prog,
        type_env,
        graph: BodyGraph::default(),
    };
    builder.walk(init);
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
}

/// The steps back from the leaf `path` of `x`, a binding of `graph`'s body. A direct call's result
/// steps to what the callee's summary names, as it stands at the call, and into the callee.
fn steps_back(
    graph: &BodyGraph,
    summaries: &Summaries,
    prog: &RcProgram,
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
                    out.extend(at_call(prog, callee, args, s));
                }
                out.push(Step::Callee(callee.clone(), q.clone()));
            }
        }
    }
    out
}

/// Every place outside `graph`'s body that the leaf `start` may take objects from, following the
/// edges back through the body and through each direct call by the callee's summary.
fn sources_of(
    graph: &BodyGraph,
    summaries: &Summaries,
    prog: &RcProgram,
    start: (FullName, FieldPath),
) -> Set<Source> {
    let mut seen: Set<(FullName, FieldPath)> = Set::default();
    let mut stack = vec![start];
    let mut out = Set::default();
    while let Some((x, path)) = stack.pop() {
        if !seen.insert((x.clone(), path.clone())) {
            continue;
        }
        for step in steps_back(graph, summaries, prog, &x, &path) {
            match step {
                Step::Leaf(y, q) => stack.push((y, q)),
                Step::Source(s) => {
                    out.insert(s);
                }
                // The callee's sources are in its summary, which the call already stepped to.
                Step::Callee(..) => {}
            }
        }
    }
    out
}

/// The step that `source`, a place the callee's result may take objects from, stands for at a direct
/// call of `callee` with `args`: the argument's leaf for a parameter of the callee, and the source
/// itself for a capture, which a direct call does not pass, for a source of another function, and for
/// foreign code. `None` for a global argument, whose objects are no binding's.
fn at_call(prog: &RcProgram, callee: &FuncRef, args: &[RcVar], source: &Source) -> Option<Step> {
    match source {
        Source::Input(f, i, path) if f == callee && *i < prog.funcs[callee].params.len() => {
            let arg = &args[*i];
            if arg.name.is_global() {
                None
            } else {
                Some(Step::Leaf(arg.name.clone(), path.clone()))
            }
        }
        _ => Some(Step::Source(source.clone())),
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
            let ret = graph.ret.as_ref().expect("a function body returns a value");
            if ret.name.is_global() {
                continue;
            }
            for path in boxed_leaf_paths(&func.ret_ty, type_env) {
                let sources = sources_of(graph, &summaries, prog, (ret.name.clone(), path.clone()));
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

/// The functions whose parameters receive values from callers this analysis does not see: the ones
/// a closure value can call, the ones a name outside a call's callee position refers to, and the
/// roots, which the C world calls.
fn functions_called_unseen(prog: &RcProgram, graphs: &Map<Body, BodyGraph>) -> Set<FuncRef> {
    let mut out: Set<FuncRef> = prog
        .roots
        .iter()
        .map(|name| FuncRef { name: name.clone() })
        .collect();
    for graph in graphs.values() {
        for (f, _) in &graph.closures {
            out.insert(f.clone());
        }
    }
    let mut note = |v: &RcVar| {
        let f = FuncRef {
            name: v.name.clone(),
        };
        if prog.funcs.contains_key(&f) {
            out.insert(f);
        }
    };
    let bodies = prog
        .funcs
        .values()
        .map(|f| &f.body)
        .chain(prog.globals.iter().map(|g| &g.init));
    for body in bodies {
        crate::rc_ir::ast::for_each_node(body, &mut |node| match node.expr.as_ref() {
            RcExpr::Let(_, rhs, _) => match rhs {
                RcRhs::Var(y) => note(y),
                RcRhs::App(_, args) | RcRhs::Builtin(_, args) | RcRhs::Closure(_, args) => {
                    args.iter().for_each(&mut note)
                }
                RcRhs::Match(scrut, _) => note(scrut),
            },
            RcExpr::Ret(v) | RcExpr::Eval(v, _) => note(v),
            RcExpr::DestructureUnboxed(v, _, _) => note(v),
            RcExpr::Retain(..) | RcExpr::Release(..) => {}
        });
    }
    out
}

/// One step of the walk back from the marked operands.
enum Visit {
    /// The leaf at the path of a binding of the body, and how far the walk goes on from it.
    Leaf(Body, FullName, FieldPath, Reach),
    /// A place outside every body: a function's input, or foreign code.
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

/// The leaves of every binding that may hold an object some operation marks threaded while the
/// binding still reaches it. `None` where such an object may have come from a caller the analysis
/// does not see, which leaves every binding unbounded.
pub fn published_leaves(prog: &RcProgram, type_env: &TypeEnv) -> Option<PublishedLeaves> {
    let mut graphs: Map<Body, BodyGraph> = Map::default();
    for (fref, func) in &prog.funcs {
        graphs.insert(Body::Func(fref.clone()), func_graph(prog, type_env, func));
    }
    for g in &prog.globals {
        graphs.insert(
            Body::Global(g.symbol.clone()),
            global_graph(prog, type_env, &g.init),
        );
    }

    let leaves_of = |body: &Body, v: &RcVar| -> Vec<Visit> {
        if v.name.is_global() {
            return vec![];
        }
        boxed_leaf_paths(&v.ty, type_env)
            .into_iter()
            .map(|p| Visit::Leaf(body.clone(), v.name.clone(), p, Reach::Out))
            .collect()
    };
    let mut stack: Vec<Visit> = vec![];
    for (body, graph) in &graphs {
        for v in &graph.marked {
            stack.extend(leaves_of(body, v));
        }
    }
    if stack.is_empty() {
        return Some(PublishedLeaves::none());
    }

    let summaries = summarize(prog, type_env, &graphs);
    let unseen = functions_called_unseen(prog, &graphs);
    let mut calls_of: Map<FuncRef, Vec<(Body, &[RcVar])>> = Map::default();
    let mut closures_of: Map<FuncRef, Vec<(Body, &[RcVar])>> = Map::default();
    let mut handed: Vec<(Body, &RcVar)> = vec![];
    for (body, graph) in &graphs {
        for (callee, args) in &graph.calls {
            calls_of
                .entry(callee.clone())
                .or_default()
                .push((body.clone(), args));
        }
        for (f, caps) in &graph.closures {
            closures_of
                .entry(f.clone())
                .or_default()
                .push((body.clone(), caps));
        }
        for v in &graph.handed {
            handed.push((body.clone(), v));
        }
    }

    // The leaves walked, each with how far the walk went on from it.
    let mut walked: Map<(Body, FullName, FieldPath), Reach> = Map::default();
    let mut seen_sources: Set<Source> = Set::default();
    while let Some(visit) = stack.pop() {
        match visit {
            Visit::Leaf(body, x, path, reach) => {
                let key = (body.clone(), x.clone(), path.clone());
                match walked.get(&key) {
                    Some(Reach::Out) => continue,
                    Some(Reach::Within) if reach == Reach::Within => continue,
                    _ => {}
                }
                walked.insert(key, reach);
                let graph = &graphs[&body];
                for step in steps_back(graph, &summaries, prog, &x, &path) {
                    match step {
                        Step::Leaf(y, q) => stack.push(Visit::Leaf(body.clone(), y, q, reach)),
                        Step::Source(s) => {
                            if reach == Reach::Out {
                                stack.push(Visit::Source(s))
                            }
                        }
                        Step::Callee(callee, q) => {
                            let callee_graph = &graphs[&Body::Func(callee.clone())];
                            let ret = callee_graph
                                .ret
                                .as_ref()
                                .expect("a function body returns a value");
                            if !ret.name.is_global() {
                                stack.push(Visit::Leaf(
                                    Body::Func(callee),
                                    ret.name.clone(),
                                    q,
                                    Reach::Within,
                                ));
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
                    Source::Input(f, i, path) if *i < prog.funcs[f].params.len() => {
                        if unseen.contains(f) {
                            return None;
                        }
                        for (body, args) in calls_of.get(f).into_iter().flatten() {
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
                    Source::Input(f, _, _) => {
                        // The capture: whatever any closure of `f` captured.
                        for (body, caps) in closures_of.get(f).into_iter().flatten() {
                            for cap in caps.iter() {
                                stack.extend(leaves_of(body, cap));
                            }
                        }
                    }
                    Source::Foreign => {
                        for (body, v) in &handed {
                            stack.extend(leaves_of(body, v));
                        }
                    }
                }
            }
        }
    }
    let mut published = PublishedLeaves::none();
    for (body, x, path) in walked.into_keys() {
        published
            .0
            .entry(body)
            .or_default()
            .entry(x)
            .or_default()
            .insert(path);
    }
    Some(published)
}
