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
//! object, which locality inference would otherwise prove local from where the binding was made.
//! The bindings that can reach such an object are the ones its objects came from: the operand, the
//! values the operand was built from, and back through every binding the objects passed through,
//! into the callers that passed them in. This analysis follows those edges back
//! (`ValueFlow::walk_back`) and reports every leaf it reaches. Locality inference then proves
//! nothing of those leaves, and carries that forward to every value made from them.
//!
//! The answer is flow-insensitive: locality inference proves nothing of a reported leaf, even at the
//! points that run before the operation that marks it.
//!
//! Foreign code is a way for an object to travel that no edge shows.
//! `Std::FFI::boxed_to_retained_ptr` hands it over, and it may come back anywhere foreign code
//! reaches: rebuilt by `Std::FFI::boxed_from_retained_ptr` in any body, the result of a closure
//! value that rebuilds it, or written through a pointer into a container. Foreign code may also
//! pass it on to another Fix image, which may mark it threaded. So every value handed over is
//! reported, with whatever its objects came from.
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
use crate::misc::{Map, Set};
use crate::rc_ir::ast::{FieldPath, RcProgram, RcVar};
use crate::rc_ir::leaf_map::boxed_leaf_paths;
use crate::rc_ir::value_flow::{body_graphs, Body, BodyGraph, Reached, ValueFlow};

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
    let (leaves, made_out_of_sight) = published_leaves(&flow, published)?;
    // A captured object that is published on its own, apart from the closure, is told by the leaf of
    // the captured value being published, which no leaf tells of an object made out of sight.
    let holding = if made_out_of_sight {
        None
    } else {
        leaves_holding_closures(&flow, &graphs, closure_starts)
    };
    for (body, x, path) in leaves.into_keys() {
        let here = leaving.0.entry(body).or_default();
        here.leaves.entry(x).or_default().insert(path);
    }
    for (body, graph) in &graphs {
        for (x, _, _) in &graph.closures {
            let leaves_local = match &holding {
                Some(reached) => boxed_leaf_paths(&x.ty, type_env)
                    .into_iter()
                    .any(|path| reached.contains_key(&(body.clone(), x.name.clone(), path))),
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

/// The leaves of every binding that may hold an object of one of `published`, and whether such an
/// object may have been made by a function an indirect call reached, whose bindings the leaves leave
/// out. `None` where such an object may have come from a caller the analysis does not see.
fn published_leaves(flow: &ValueFlow, published: Vec<(Body, &RcVar)>) -> Option<(Reached, bool)> {
    let mut made_out_of_sight = false;
    let reached = flow.walk_back(
        published,
        |_, _| true,
        |_| {
            made_out_of_sight = true;
            vec![]
        },
    )?;
    Some((reached, made_out_of_sight))
}

/// The leaves of every binding whose value may be a closure, or hold one, that a value of `starts`
/// holds. `None` where such a closure may have come from a caller the analysis does not see.
///
/// The leaves cover the binding of every closure the starts may hold, including one rebuilt by an
/// operation inside the function it carries: the walk enters that function from a call alone, and a
/// call of a closure value steps to that value as well.
fn leaves_holding_closures(
    flow: &ValueFlow,
    graphs: &Map<Body, BodyGraph>,
    starts: Vec<(Body, &RcVar)>,
) -> Option<Reached> {
    flow.walk_back(
        starts,
        |body, x| graphs[body].may_hold_closure.contains(x),
        |step| flow.results_of_targets(step),
    )
}
