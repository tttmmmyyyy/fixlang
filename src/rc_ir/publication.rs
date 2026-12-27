//! Publication analysis on the RC IR: which bindings of a threaded build may hold an object that an
//! operation puts into the threaded state, or hands to foreign code, while the binding still reaches
//! it.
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
//! `ValueFlow::closures_leaving_local` follows the same edges for the closures: it finds the ones
//! whose captured objects may leave the local state after the closure is made, by joining a global
//! value's graph or by being published. This walk enters every function such a call may reach.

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

/// The leaves the analysis reports, by body and binding: the leaves locality inference proves
/// nothing of.
#[derive(Default)]
pub struct PublishedLeaves {
    /// The leaves, by body and binding.
    leaves: Map<Body, Map<FullName, Set<FieldPath>>>,
    /// Whether a published object may have been made by a function an indirect call reached, whose
    /// bindings `leaves` leaves out.
    made_out_of_sight: bool,
}

impl PublishedLeaves {
    /// No leaf is published: the answer for a program that marks nothing threaded and hands nothing
    /// to foreign code.
    pub fn none() -> PublishedLeaves {
        PublishedLeaves::default()
    }

    /// The published leaves of each binding of `body`.
    pub fn in_body(&self, body: &Body) -> Option<&Map<FullName, Set<FieldPath>>> {
        self.leaves.get(body)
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
    /// The result leaf at the path of whichever closure target returning this type an indirect call
    /// reached.
    IndirectCall(Arc<TypeNode>, FieldPath),
    /// Any leaf of the result of any closure target, called inside an operation.
    CallInOperation,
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

    /// Whether a value of type `ty` can hold a closure.
    fn can_hold_closure(&mut self, ty: &Arc<TypeNode>) -> bool {
        if let Some(known) = self.holds_closure.get(ty) {
            return *known;
        }
        let answer = reaches_closure(ty, self.type_env);
        self.holds_closure.insert(ty.clone(), answer);
        answer
    }

    /// Record whether the value of `x` can hold a closure.
    fn note_binding(&mut self, x: &RcVar) {
        if self.can_hold_closure(&x.ty) {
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
                let may_call = arg_tys.iter().any(|ty| self.can_hold_closure(ty));
                for path in boxed_leaf_paths(&x.ty, self.type_env) {
                    // `deep` covers `root`, so its atoms name every operand leaf the result leaf may
                    // hold objects of.
                    match &declared.leaf_at(&path).deep {
                        ExtCond::Always => {
                            let all: Vec<&RcVar> = args.iter().collect();
                            self.add_all_at(x, &path, &all);
                            // The operation may have called a closure it was given, and the value
                            // may be what that closure made.
                            if may_call {
                                self.graph.add(&x.name, &path, Pred::CallInOperation);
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
                        let pred = Pred::IndirectCall(x.ty.clone(), path.clone());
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
    /// Into every closure target returning this type, at the leaf at the path of its result.
    IndirectCallee(Arc<TypeNode>, FieldPath),
    /// Into every closure target, at every leaf of its result.
    AnyClosureTarget,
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
            Pred::IndirectCall(ty, q) => out.push(Step::IndirectCallee(ty.clone(), q.clone())),
            Pred::CallInOperation => out.push(Step::AnyClosureTarget),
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
                Step::Callee(..) | Step::IndirectCallee(..) | Step::AnyClosureTarget => {}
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

/// One step of the walk back from the published operands.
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

/// The value flow of a whole program, read backwards.
pub struct ValueFlow<'a> {
    /// The program.
    prog: &'a RcProgram,
    /// The type environment, which gives the boxed leaves of each binding's type.
    type_env: &'a TypeEnv,
    /// The graph of each body.
    graphs: Map<Body, BodyGraph>,
    /// Which types can hold a closure.
    holds_closure: Map<Arc<TypeNode>, bool>,
}

/// What a walk back from some bindings reached.
struct Reached {
    /// The leaves reached, each with how far the walk went on from it.
    leaves: Map<(Body, FullName, FieldPath), Reach>,
    /// The functions whose capture the walk reached.
    captures: Set<FuncRef>,
    /// Whether the walk came to the result of a call it does not enter.
    passed_over_call: bool,
}

/// What a walk back is for, which decides the bindings it passes over and the calls it enters.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Purpose {
    /// To find the bindings that still reach an object. It does not enter an indirect call.
    Bindings,
    /// To find the closures that reach an object. It passes over a binding whose value can hold no
    /// closure, and enters every closure target an indirect call may reach.
    Closures,
}

/// The closures whose captured objects may leave the local state after the closure is made: by
/// joining a global value's graph, which is marked global once its initializer returns, or by an
/// operation marking them threaded or handing them to foreign code.
pub enum ClosuresLeavingLocal {
    /// Any closure of the program may be one of them.
    Any,
    /// The closures bound to these names in these bodies.
    Of(Set<(Body, FullName)>),
}

impl ClosuresLeavingLocal {
    /// Whether the closure bound to `x` in `body` may be one of them.
    pub fn contains(&self, body: &Body, x: &FullName) -> bool {
        match self {
            ClosuresLeavingLocal::Any => true,
            ClosuresLeavingLocal::Of(closures) => closures.contains(&(body.clone(), x.clone())),
        }
    }
}

impl<'a> ValueFlow<'a> {
    /// Read the value flow of `prog`.
    pub fn new(prog: &'a RcProgram, type_env: &'a TypeEnv) -> ValueFlow<'a> {
        let mut graphs: Map<Body, BodyGraph> = Map::default();
        let mut holds_closure = Map::default();
        for (fref, func) in &prog.funcs {
            graphs.insert(
                Body::Func(fref.clone()),
                func_graph(prog, type_env, &mut holds_closure, func),
            );
        }
        for g in &prog.globals {
            graphs.insert(
                Body::Global(g.symbol.clone()),
                global_graph(prog, type_env, &mut holds_closure, &g.init),
            );
        }
        ValueFlow {
            prog,
            type_env,
            graphs,
            holds_closure,
        }
    }

    /// Every operand an operation publishes, with the body it is in.
    fn published_operands(&self) -> Vec<(Body, &RcVar)> {
        self.graphs
            .iter()
            .flat_map(|(body, graph)| graph.published.iter().map(|v| (body.clone(), v)))
            .collect()
    }

    /// The leaves of every binding that may hold an object some operation marks threaded, or hands
    /// to foreign code, while the binding still reaches it. `None` where such an object may have
    /// come from a caller the analysis does not see, which leaves every binding unbounded.
    pub fn published_leaves(&self) -> Option<PublishedLeaves> {
        let reached = self.walk_back(self.published_operands(), Purpose::Bindings)?;
        let mut published = PublishedLeaves {
            made_out_of_sight: reached.passed_over_call,
            ..PublishedLeaves::none()
        };
        for (body, x, path) in reached.leaves.into_keys() {
            published
                .leaves
                .entry(body)
                .or_default()
                .entry(x)
                .or_default()
                .insert(path);
        }
        Some(published)
    }

    /// The closures whose captured objects may leave the local state after the closure is made.
    ///
    /// Locality inference proves nothing of a closure's capture where a captured value is one of
    /// `published`, so a captured object that is published on its own, apart from the closure, needs
    /// no answer here. That holds as long as `published` names the captured value, which it does not
    /// where the value was made out of its sight.
    pub fn closures_leaving_local(&self, published: &PublishedLeaves) -> ClosuresLeavingLocal {
        if published.made_out_of_sight {
            return ClosuresLeavingLocal::Any;
        }
        let mut starts = self.published_operands();
        for g in &self.prog.globals {
            let body = Body::Global(g.symbol.clone());
            let ret = self.graphs[&body].returned();
            starts.push((body, ret));
        }
        let Some(reached) = self.walk_back(starts, Purpose::Closures) else {
            return ClosuresLeavingLocal::Any;
        };
        let mut leaving = Set::default();
        for (body, graph) in &self.graphs {
            for (x, f, _) in &graph.closures {
                let holds_reached = boxed_leaf_paths(&x.ty, self.type_env).into_iter().any(|p| {
                    reached
                        .leaves
                        .contains_key(&(body.clone(), x.name.clone(), p))
                });
                if holds_reached || reached.captures.contains(f) {
                    leaving.insert((body.clone(), x.name.clone()));
                }
            }
        }
        ClosuresLeavingLocal::Of(leaving)
    }

    /// Follow the value flow back from every leaf of `starts`. `None` where the walk comes to a
    /// parameter whose arguments the analysis does not see.
    fn walk_back(&self, starts: Vec<(Body, &RcVar)>, purpose: Purpose) -> Option<Reached> {
        let mut reached = Reached {
            leaves: Map::default(),
            captures: Set::default(),
            passed_over_call: false,
        };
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
        if stack.is_empty() {
            return Some(reached);
        }

        let summaries = summarize(self.prog, self.type_env, &self.graphs);
        let unseen = self.prog.functions_called_unseen();
        let targets = self.prog.closure_targets();
        let mut calls_of: Map<FuncRef, Vec<(Body, &[RcVar])>> = Map::default();
        let mut closures_of: Map<FuncRef, Vec<(Body, &[RcVar])>> = Map::default();
        for (body, graph) in &self.graphs {
            for (callee, args) in &graph.calls {
                calls_of
                    .entry(callee.clone())
                    .or_default()
                    .push((body.clone(), args));
            }
            for (_, f, caps) in &graph.closures {
                closures_of
                    .entry(f.clone())
                    .or_default()
                    .push((body.clone(), caps));
            }
        }
        // The visit of the leaf at `path` of the result of `callee`.
        let result_of = |callee: &FuncRef, path: FieldPath| -> Option<Visit> {
            let body = Body::Func(callee.clone());
            let ret = self.graphs[&body].returned();
            (!ret.name.is_global())
                .then(|| Visit::Leaf(body, ret.name.clone(), path, Reach::Within))
        };

        let mut seen_sources: Set<Source> = Set::default();
        while let Some(visit) = stack.pop() {
            match visit {
                Visit::Leaf(body, x, path, reach) => {
                    let graph = &self.graphs[&body];
                    if purpose == Purpose::Closures && !graph.may_hold_closure.contains(&x) {
                        continue;
                    }
                    let key = (body.clone(), x.clone(), path.clone());
                    match reached.leaves.get(&key) {
                        Some(Reach::Out) => continue,
                        Some(Reach::Within) if reach == Reach::Within => continue,
                        _ => {}
                    }
                    reached.leaves.insert(key, reach);
                    for step in steps_back(graph, &summaries, &x, &path) {
                        match step {
                            Step::Leaf(y, q) => stack.push(Visit::Leaf(body.clone(), y, q, reach)),
                            Step::Source(s) => {
                                // The capture object itself is one of the objects reached, whoever
                                // answers for the values it holds.
                                if let Source::Capture(f) = &s {
                                    reached.captures.insert(f.clone());
                                }
                                if reach == Reach::Out {
                                    stack.push(Visit::Source(s))
                                }
                            }
                            Step::Callee(callee, q) => stack.extend(result_of(&callee, q)),
                            Step::IndirectCallee(..) | Step::AnyClosureTarget
                                if purpose == Purpose::Bindings =>
                            {
                                reached.passed_over_call = true;
                            }
                            Step::IndirectCallee(ty, q) => {
                                for f in &targets {
                                    if self.prog.funcs[f].ret_ty == ty {
                                        stack.extend(result_of(f, q.clone()));
                                    }
                                }
                            }
                            Step::AnyClosureTarget => {
                                for f in &targets {
                                    for q in
                                        boxed_leaf_paths(&self.prog.funcs[f].ret_ty, self.type_env)
                                    {
                                        stack.extend(result_of(f, q));
                                    }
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
                            if purpose == Purpose::Closures
                                && !self.holds_closure[&self.prog.funcs[f].params[*i].ty]
                            {
                                continue;
                            }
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
                        Source::Capture(f) => {
                            for (body, caps) in closures_of.get(f).into_iter().flatten() {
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
