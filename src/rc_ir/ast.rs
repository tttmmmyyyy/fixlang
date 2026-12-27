//! The RC IR data types.

use crate::ast::builtin_op::BuiltinOp;
use crate::ast::name::{FullName, Name};
use crate::ast::types::TypeNode;
use crate::misc::{grow_stack, Map, Set};
use crate::parse::sourcefile::Span;
use serde::{Deserialize, Serialize, Serializer};
use std::ops::ControlFlow;
use std::sync::Arc;

/// A variable of the RC IR. Because a fresh name is minted at every binding, a name resolves its
/// binding uniquely, without scope tracking.
#[derive(Clone, Serialize)]
pub struct RcVar {
    /// The name this variable is bound under, unique across the program.
    pub name: FullName,
    /// The type of the value bound here, always concrete (monomorphic).
    #[serde(serialize_with = "serialize_type_identity")]
    pub ty: Arc<TypeNode>,
    /// The source the value bound here is written at. `None` where no source spells it out. Left
    /// out of the serialized form; see `divide_program::debug_information_digest`.
    #[serde(skip)]
    pub source: Option<Span>,
    /// The name the AST binds this variable under, when it is the binding of a `let`-pattern
    /// variable, a match-arm payload, or a projected capture. Code generation emits a debug local
    /// variable under this name so a debugger can inspect it. It is the source name of a variable
    /// the AST passes leave as written, and a `#v` name, numbered across the body, of one they
    /// introduce or rename apart from another of the same name. `None` for the intermediates
    /// lowering introduces. Left out of the serialized form; see
    /// `divide_program::debug_information_digest`.
    #[serde(skip)]
    pub debug_name: Option<Name>,
    /// Whether a reference-count operation on this value may skip the null check. Set for a non-empty
    /// capture object, the one value whose null check is worth removing: a possibly-empty capture is
    /// the null pointer, so every other capture object is checked. `false` elsewhere — an ordinary
    /// boxed value is non-null too, but it is never null-checked, so saying so here buys nothing.
    pub skip_null_check: bool,
}

impl RcVar {
    /// The variable `name` of type `ty`, which no source spells out and which has no debug name.
    pub fn without_source(name: FullName, ty: Arc<TypeNode>) -> Self {
        RcVar {
            name,
            ty,
            source: None,
            debug_name: None,
            skip_null_check: false,
        }
    }
}

/// A reference to a top-level RC IR function: a lifted lambda body, a global function, or an
/// uncurried function.
#[derive(Clone, PartialEq, Eq, Hash, Serialize)]
pub struct FuncRef {
    /// The name the function is defined under. It is the whole of the reference: a function is
    /// identified by its name across the program.
    pub name: FullName,
}

/// A whole program: the top-level functions, the global-value initializers, and the names reached
/// from outside them. The default is the empty program, which defines nothing and is reached
/// nowhere.
#[derive(Default)]
pub struct RcProgram {
    /// The top-level functions, keyed by the name each is defined under.
    pub funcs: Map<FuncRef, RcFunc>,
    /// The initializer of each global value the program defines.
    pub globals: Vec<RcGlobalInit>,
    /// The functions and globals code generation reaches from outside this program: the entry
    /// point, the values exported as C functions, and — in a compilation unit's slice of the
    /// program — the names the unit publishes for the others (`divide_among_units`).
    /// `dead_code_elim::eliminate_unreachable` keeps what they reach and drops the rest.
    pub roots: Set<FullName>,
    /// Whether `sink_retains` has moved the program's retains. Provenance reads a retain as demoting
    /// only the variable it names, which holds where every alias of a retained value is bound after
    /// the retain; a moved retain can sit below where an alias is bound, so
    /// `provenance::analyze_program` refuses such a program.
    pub retains_sunk: bool,
}

impl RcProgram {
    /// This program with `funcs` and `globals` in place of its functions and global initializers,
    /// and the rest of it kept: what a pass rewriting the code of a program returns.
    pub fn with_code(&self, funcs: Map<FuncRef, RcFunc>, globals: Vec<RcGlobalInit>) -> RcProgram {
        RcProgram {
            funcs,
            globals,
            roots: self.roots.clone(),
            retains_sunk: self.retains_sunk,
        }
    }

    /// The body of every function, then the initializer of every global value.
    pub fn bodies(&self) -> impl Iterator<Item = &RcExprNode> {
        self.funcs
            .values()
            .map(|f| &f.body)
            .chain(self.globals.iter().map(|g| &g.init))
    }

    /// Replace the body of every function and the initializer of every global value by what `rewrite`
    /// makes of it.
    pub fn rewrite_bodies(&mut self, mut rewrite: impl FnMut(&RcExprNode) -> RcExprNode) {
        for func in self.funcs.values_mut() {
            func.body = rewrite(&func.body);
        }
        for global in &mut self.globals {
            global.init = rewrite(&global.init);
        }
    }

    /// The functions a closure value can carry: each function some body of the program, a
    /// function's or a global initializer's, builds a closure of. An indirect call reaches one of
    /// them.
    pub fn closure_targets(&self) -> Set<FuncRef> {
        let mut targets = Set::default();
        for body in self.bodies() {
            for_each_node(body, &mut |node| {
                if let RcExpr::Let(_, RcRhs::Closure(target, _), _) = node.expr.as_ref() {
                    targets.insert(target.clone());
                }
            });
        }
        targets
    }

    /// The functions some call of which names no callee in the program, so that what the call passes
    /// is out of sight: the ones a closure value can call, the ones a name outside a call's callee
    /// position refers to, and the roots, which the C world calls. Every other function is
    /// mentioned only as the callee of a call.
    pub fn functions_called_unseen(&self) -> Set<FuncRef> {
        let mut unseen = self.closure_targets();
        unseen.extend(self.roots.iter().map(|name| FuncRef { name: name.clone() }));
        let mut note_if_func = |v: &RcVar| {
            let f = FuncRef {
                name: v.name.clone(),
            };
            if self.funcs.contains_key(&f) {
                unseen.insert(f);
            }
        };
        for body in self.bodies() {
            for_each_node(body, &mut |node| match node.expr.as_ref() {
                RcExpr::Let(_, rhs, _) => match rhs {
                    RcRhs::Var(y) => note_if_func(y),
                    RcRhs::App(_, args) | RcRhs::Builtin(_, args) | RcRhs::Closure(_, args) => {
                        args.iter().for_each(&mut note_if_func)
                    }
                    RcRhs::Match(scrut, _) => note_if_func(scrut),
                },
                RcExpr::Ret(v) | RcExpr::Eval(v, _) => note_if_func(v),
                RcExpr::DestructureUnboxed(v, _, _) => note_if_func(v),
                RcExpr::Retain(..) | RcExpr::Release(..) => {}
            });
        }
        unseen
    }
}

/// A top-level function. One shape uniformly represents lifted lambda bodies, global functions, and
/// uncurried functions.
#[derive(Clone, Serialize)]
pub struct RcFunc {
    /// The name this function is defined and called under, unique across the program: lowering mints
    /// a fresh one for each lambda it lifts, and a pass that copies a function appends a segment of
    /// its own.
    pub name: FuncRef,
    /// The type of the function: an arrow type for the body of a closure, and a func type for a
    /// func. It determines the LLVM function signature and distinguishes the closure and func ABIs.
    #[serde(serialize_with = "serialize_type_identity")]
    pub fn_ty: Arc<TypeNode>,
    /// The parameters. A closure-ABI function takes its single arrow argument; a func-ABI
    /// function takes the uncurried arguments (at least one).
    pub params: Vec<RcVar>,
    /// `Some` for the closure ABI: the trailing capture-pointer parameter, from which the body
    /// projects the captured values. `None` for the func ABI, which has no captures.
    pub capture: Option<RcVar>,
    /// The type of the value the body returns. For a func-ABI function it is the result after all
    /// of its parameters.
    #[serde(serialize_with = "serialize_type_identity")]
    pub ret_ty: Arc<TypeNode>,
    /// The body, evaluated with the parameters and the capture in scope. Its `Ret` returns the
    /// function's value.
    pub body: RcExprNode,
    /// The source the lambda this function came from was written at, which code generation records
    /// as the function's debug location. `None` where no source spells the function out. Left out
    /// of the serialized form; see `divide_program::debug_information_digest`.
    #[serde(skip)]
    pub source: Option<Span>,
    /// The reference-counting units this version borrows among its parameters and capture — the units
    /// it does not own, one `(parameter-name, unit-path)` each. Everything not listed is owned, so the
    /// empty set is the all-owning default. Borrow-ification writes it: a version borrows the units
    /// its key marks `Borrow`, and the all-`Own` original borrows nothing.
    ///
    /// The empty default is correct at every stage — before borrow-ification every parameter is owned
    /// (the discipline `insert_rc` establishes), and a version that owns everything borrows nothing.
    /// `cancel`, `sink_retains` and the RC IR dump read the owned complement (via
    /// `all_owned_units`) for each call's consume sites and each parameter's ownership shape.
    #[serde(serialize_with = "serialize_sorted_var_paths")]
    pub borrowed_units: Set<VarPath>,
    /// Whether the back end is asked to inline every call of this function. Code generation writes
    /// it out as the `alwaysinline` attribute; a version cloned from a function carries it.
    pub inline_into_callers: bool,
    /// Whether this function is expected to run rarely, so that the back end keeps it out of the way
    /// of the code that runs often, for instance by inlining it less readily. Code generation writes
    /// it out as the `cold` attribute; a version cloned from a function carries it.
    pub rarely_called: bool,
}

impl RcFunc {
    /// The function of the given name, type, parameters, capture, result type, body and source,
    /// with every annotation at its default: it borrows none of its units, and is asked neither to
    /// be inlined into its callers nor to be kept out of the way as rarely called.
    pub fn new(
        name: FuncRef,
        fn_ty: Arc<TypeNode>,
        params: Vec<RcVar>,
        capture: Option<RcVar>,
        ret_ty: Arc<TypeNode>,
        body: RcExprNode,
        source: Option<Span>,
    ) -> Self {
        RcFunc {
            name,
            fn_ty,
            params,
            capture,
            ret_ty,
            body,
            source,
            borrowed_units: Set::default(),
            inline_into_callers: false,
            rarely_called: false,
        }
    }

    /// Whether this function takes the capture of a closure: it is the body of a closure, reached
    /// by an indirect call through the closure value, and takes the pointer to the captured values
    /// after its argument. A function that takes none is called by its name.
    pub fn takes_capture(&self) -> bool {
        self.capture.is_some()
    }
}

/// A variable together with a path into its value. Where the path is truncated to a reference-
/// counting unit, the pair names one unit of that variable — the form the ownership tables hold.
pub type VarPath = (FullName, FieldPath);

/// An RC IR expression together with its source span. An expression's value type is that of the
/// variable its final `Ret` returns, so it is read from that variable.
#[derive(Clone, Serialize)]
pub struct RcExprNode {
    /// The expression this node stands for. It is shared through an `Arc`, so cloning a node is
    /// O(1). The continuation chain is thousands of nodes deep for a large body, and the simplifier
    /// clones whole bodies, so a deep-copying clone would overflow the stack.
    pub expr: Arc<RcExpr>,
    /// The source the expression is written at. `None` where no source spells it out. Left out of
    /// the serialized form; see `divide_program::debug_information_digest`.
    #[serde(skip)]
    pub source: Option<Span>,
}

impl RcExprNode {
    /// A node standing for `expr`, written at `source`.
    pub fn new(expr: RcExpr, source: Option<Span>) -> Self {
        RcExprNode {
            expr: Arc::new(expr),
            source,
        }
    }

    /// A node standing for `expr`, which no source spells out.
    pub fn without_source(expr: RcExpr) -> Self {
        RcExprNode::new(expr, None)
    }
}

/// The statement-nested form: `Let`, `Retain`, and `Release` each carry a continuation, and `Ret`
/// is the only terminator.
#[derive(Clone, Serialize)]
pub enum RcExpr {
    /// `let x = rhs; k`: bind the result of a compound expression to a single variable (ANF).
    Let(RcVar, RcRhs, RcExprNode),
    /// Duplicate (root refcount +1) every boxed leaf of the subtree of the variable named by the
    /// path, then continue. The empty path names the whole value.
    Retain(RcVar, FieldPath, RcState, RcExprNode),
    /// Drop (refcount -1, freeing and traversing owned children at zero) every boxed leaf of the
    /// subtree of the variable named by the path, then continue.
    Release(RcVar, FieldPath, RcState, RcExprNode),
    /// Take an unboxed struct/tuple container apart into its fields at once, then continue. Each
    /// `(index, var)` binds field `index` to `var`, and every field is named. The container is
    /// consumed: its leaves are moved, uncounted, into the field variables, and reference-count
    /// insertion retains the container before this node iff it is used afterward. The fields of a
    /// boxed struct are read out of it by getters (`StructGetOp`).
    DestructureUnboxed(RcVar, Vec<(usize, RcVar)>, RcExprNode),
    /// Force the variable's value for its effect and discard it, then continue — the RC IR form of the
    /// source `eval e0; e1`. Forcing a local is a no-op (it is already computed); forcing a global
    /// runs its call-once initializer, whose evaluation may have an effect (e.g. an `undefined`-valued
    /// global). It performs no reference-count operation itself: the variable is only observed, so a
    /// following `Release` disposes it when it is dead. A node of its own keeps a value forced for
    /// effect distinguishable from dead code.
    Eval(RcVar, RcExprNode),
    /// The sole terminator: the value of this expression (a function body or a match arm) is this
    /// variable.
    Ret(RcVar),
}

/// A path into the unboxed structure of a value: a sequence of indices, each a struct/tuple field
/// number or an unboxed-union variant number. It names a boxed leaf or a subtree; the empty path is
/// the whole value. A `Retain`/`Release` path stops at the root of an unboxed-union subtree (a
/// physical refcount operation must be tag-safe), whereas an analysis path may descend past a known
/// tag.
pub type FieldPath = Vec<usize>;

/// The boxed leaf whose runtime uniqueness a builtin op branches on: which operand carries the
/// container, and the path to the leaf within that operand's value.
pub struct UniqueCheckOperand {
    /// The position, among the operation's arguments, of the operand holding the container.
    pub container_index: usize,
    /// The path from the root of that operand's value down to the checked boxed leaf.
    pub path: FieldPath,
}

/// An index a builtin operation checks against a size. The check compares the two without sign, so
/// against a non-negative size it stops the program where the index falls outside `[0, size)`.
#[derive(Clone, Copy)]
pub struct RangeCheck {
    /// The position, among the operation's arguments, of the operand holding the index.
    pub index_arg: usize,
    /// The size the index is checked against.
    pub bound: RangeBound,
}

/// The size a `RangeCheck` checks its index against.
#[derive(Clone, Copy)]
pub enum RangeBound {
    /// The `I64` held by the operand at this position, which may be negative.
    Value(usize),
    /// The size of the array held by the operand at this position.
    SizeOf(usize),
}

/// An array in a builtin operation's result that has the size of an array among its operands.
pub struct KeptSize {
    /// The path to the array within the result.
    pub result_path: FieldPath,
    /// The position, among the operation's arguments, of the operand holding the array whose size
    /// it has.
    pub operand: usize,
}

/// A value a builtin operation reference-counts inside its own `generate`, named the way the
/// operation sees it. Locality inference resolves each against the operation's operands and result,
/// and annotates the operation only where all of them are local.
pub enum RcTarget {
    /// A boxed leaf of the result, under this path — an element, field or payload the operation
    /// retained on its way out of a container.
    Result(FieldPath),
    /// A boxed leaf of operand `.0`, under the path — a container the operation released.
    Operand(usize, FieldPath),
    /// What operand `.0`'s leaf at the path reaches — an element the operation overwrote or dropped,
    /// or one it retain-copied while cloning a shared container. Such a value is no variable of the
    /// IR, so the judgement is the operand leaf's deep fact.
    Contents(usize, FieldPath),
}

/// One arm of a `Match`: the variant it matches, the variable it binds, and the arm body, whose
/// value is its final `Ret`. `tag` is `Some` for a variant arm and `None` for a catch-all arm.
/// Code generation treats the last arm as the default case (mirroring the tag switch), so a
/// catch-all is always the final arm.
#[derive(Clone, Serialize)]
pub struct MatchArm {
    /// The variant number this arm matches, or `None` for a catch-all arm.
    pub tag: Option<usize>,
    /// The variable the arm binds, which the match moves an unboxed scrutinee into: the payload of
    /// the variant for a variant arm, and the whole scrutinee for a catch-all arm. `None` over a
    /// boxed scrutinee, which the match borrows and the arm's body reads with ops.
    pub binder: Option<RcVar>,
    /// The expression this arm evaluates to, in the scope extended with `binder`.
    pub body: RcExprNode,
}

impl MatchArm {
    /// This arm with `body` in place of its own: it matches the same variant and binds the same
    /// variable, and evaluates to what `body` gives.
    pub fn with_body(&self, body: RcExprNode) -> MatchArm {
        MatchArm {
            body,
            ..self.clone()
        }
    }
}

/// A compound expression. It appears only as the right-hand side of a `Let`; the arguments of `App`
/// and `Builtin` are atoms (variables).
#[derive(Clone, Serialize)]
pub enum RcRhs {
    /// Move / rename `y := x`, consuming `x`.
    Var(RcVar),
    /// A closure call or a direct call of an uncurried function, with the callee as the first
    /// variable. Code generation dispatches on the callee type.
    ///
    /// A pass that runs after `eliminate_bounds_checks` keeps the binding of a call in the place it
    /// has, whether or not anything reads its result: checks later on the path may have been dropped
    /// because the call never returns.
    App(RcVar, Vec<RcVar>),
    /// A closure value: a top-level function together with its captured variables. It lowers to an
    /// unboxed `{funptr, capture-object pointer}` pair; only the capture object is boxed (a null
    /// pointer for an empty capture).
    Closure(FuncRef, Vec<RcVar>),
    /// A builtin operation (arithmetic, projection getters, set/mod, construction, fill, literals,
    /// FFI, and so on): the `BuiltinOp` of the expression it was lowered from, with the operand
    /// names it embeds rewritten to the variables of the argument list.
    ///
    /// A pass that runs after `eliminate_bounds_checks` keeps the binding of an operation that may
    /// stop the program in the place it has, whether or not anything reads its result: checks later
    /// on the path may have been dropped because this one stops the program first. Such an operation
    /// checks an index (`BuiltinOp::range_checks`, `ArrayCheckRangesOp`), a size
    /// (`ArrayCheckSizeOp`), the variant a union holds (`UnionAsOp`), or the capacity or the size of
    /// an array it makes or grows.
    Builtin(Box<dyn BuiltinOp>, Vec<RcVar>),
    /// The sole branching construct (booleans included). It always appears as the right-hand side
    /// of a `Let`.
    Match(RcVar, Vec<MatchArm>),
}

/// The reference-counting state dispatch of a `Retain` or `Release`. Lowering emits `Unknown`,
/// which is always sound; locality inference specializes it.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub enum RcState {
    /// Read the object's refcount state at run time and dispatch three ways.
    Unknown,
    /// Known local: non-atomic increment/decrement on the object itself, no state check. What it
    /// reaches is unknown, so the traverser a release runs at zero still dispatches per child.
    Local,
    /// Known local, and so is everything reachable from it.
    DeepLocal,
    /// Known threaded: atomic increment/decrement, no state check.
    Threaded,
    /// Known global, along with everything it reaches. Reference counting skips such an object, so
    /// the operation emits no count; in development mode it checks the state instead.
    Global,
}

impl RcState {
    /// Whether code generation must read the object's state byte to decide how to count it.
    pub fn dispatches(self) -> bool {
        match self {
            RcState::Unknown => true,
            RcState::Local | RcState::DeepLocal => false,
            RcState::Threaded => unreachable!(
                "no pass produces {:?}; code generation for it is not implemented",
                self
            ),
            RcState::Global => {
                unreachable!("a global object is not counted, so no count is built for it")
            }
        }
    }

    /// The suffix a reference-counting helper generated under this state carries in its name. The
    /// helpers and traversers are memoized by name, so this is what keys one per (type, state) and
    /// gives the states that generate the same code a single definition.
    pub fn name_suffix(self) -> &'static str {
        if self == RcState::Global {
            "_global"
        } else if self.dispatches() {
            ""
        } else {
            // A `DeepLocal` release could also drop the dispatch on the objects it reaches; until
            // the stateless traverser exists it emits the `Local` code, so the two share a helper.
            "_local"
        }
    }
}

/// The ownership of a single reference-counting unit.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Ownership {
    /// The callee receives ownership: it consumes the unit, by releasing it or by moving it into
    /// the result, and the caller retains it before the call at a non-last use.
    Own,
    /// The callee only borrows the unit: neither side performs a refcount operation.
    Borrow,
}

impl Ownership {
    /// `Own` where `owned` holds, else `Borrow`.
    pub fn owned_if(owned: bool) -> Ownership {
        if owned {
            Ownership::Own
        } else {
            Ownership::Borrow
        }
    }
}

/// The ownership of one argument, shaped like the value.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub enum OwnershipShape {
    /// A part of the value holding no reference-counting unit.
    NoUnit,
    /// An unboxed aggregate, with the shape of each of its fields. A field is at its own field
    /// index, so a field holding no unit keeps its place as `NoUnit`.
    Fields(Vec<OwnershipShape>),
    /// A single reference-counting unit, owned or borrowed.
    Unit(Ownership),
}

impl OwnershipShape {
    /// The ownership of the reference-counting unit at `unit`, a unit path of the value this shape
    /// describes.
    pub fn at(&self, unit: &[usize]) -> Ownership {
        match (self, unit.split_first()) {
            (OwnershipShape::Unit(ownership), None) => *ownership,
            (OwnershipShape::Fields(fields), Some((idx, below))) => fields[*idx].at(below),
            _ => panic!("the path {:?} names no unit of the shape {:?}", unit, self),
        }
    }

    /// Whether the value borrows any of its units.
    pub fn borrows_any(&self) -> bool {
        match self {
            OwnershipShape::NoUnit => false,
            OwnershipShape::Fields(fields) => fields.iter().any(OwnershipShape::borrows_any),
            OwnershipShape::Unit(ownership) => *ownership == Ownership::Borrow,
        }
    }

    /// The ownership written one letter per reference-counting unit, `O` for `Own` and `B` for
    /// `Borrow`, in field order. Shapes of one type spell strings of one length, which differ
    /// wherever the ownership does.
    ///
    /// # Examples
    /// `Fields([Unit(Own), NoUnit, Unit(Borrow)])` spells `"OB"`.
    pub fn spelling(&self) -> String {
        match self {
            OwnershipShape::NoUnit => String::new(),
            OwnershipShape::Fields(fields) => fields.iter().map(OwnershipShape::spelling).collect(),
            OwnershipShape::Unit(Ownership::Own) => "O".to_string(),
            OwnershipShape::Unit(Ownership::Borrow) => "B".to_string(),
        }
    }
}

/// The initializer of a global value, run once when a reader first asks for the value. The whole
/// graph the value reaches is marked global (refcount-exempt) before it is stored.
#[derive(Clone, Serialize)]
pub struct RcGlobalInit {
    /// The name the global value is defined and read under.
    pub symbol: FullName,
    /// The type of the value, always concrete (monomorphic).
    #[serde(serialize_with = "serialize_type_identity")]
    pub ty: Arc<TypeNode>,
    /// The expression computing the value.
    pub init: RcExprNode,
    /// Whether this program generates the function computing the value. A compilation unit reading
    /// a global it does not compute calls the function the unit computing it publishes, so one
    /// function computes the value however many units read it.
    pub owns_initializer: bool,
    /// Whether this program defines the storage the value is kept in and the flag saying it has
    /// been computed. A compilation unit reading a global it does not keep reads the storage and
    /// the flag the unit keeping it publishes, so one storage holds the value however many units
    /// read it.
    ///
    /// The two are apart where a unit keeps a value another computes, which is what a global one
    /// unit reads becomes: that unit keeps the value, and nothing about the storage is published,
    /// so LLVM optimizes the reads knowing every write. The initializer of such a global moves to
    /// the unit reading it where what the move brings along fits there
    /// (`divide_program::MOVED_INITIALIZER_NODE_LIMIT`), and the storage follows the reads
    /// afterwards (`divide_program::keep_each_global_where_it_is_read`).
    pub owns_storage: bool,
}

impl RcGlobalInit {
    /// This global with `init` as its initializer, every other field kept.
    pub fn with_init(&self, init: RcExprNode) -> RcGlobalInit {
        RcGlobalInit {
            symbol: self.symbol.clone(),
            ty: self.ty.clone(),
            init,
            owns_initializer: self.owns_initializer,
            owns_storage: self.owns_storage,
        }
    }

    /// Whether the program holding this part of the global can serve a read of the value: it keeps
    /// the value itself, or it reads the storage the unit keeping it publishes.
    ///
    /// # Arguments
    /// * `shared` — whether more than one compilation unit reaches the storage, which is what makes
    ///   the unit keeping it publish the storage for the others to read.
    pub fn serves_reads(&self, shared: bool) -> bool {
        self.owns_storage || shared
    }
}

/// A binding waiting for its continuation, together with the source it comes from. A pass building a
/// body from the start accumulates these, and `fold_bindings` then turns each into the node of the
/// same name.
pub(crate) enum PendingBinding {
    /// `let var = rhs`, binding one variable to the value of a compound expression.
    Let(RcVar, RcRhs, Option<Span>),
    /// A struct/tuple destructure of the first variable, binding field `index` to `var` for each
    /// `(index, var)`.
    DestructureUnboxed(RcVar, Vec<(usize, RcVar)>, Option<Span>),
    /// The variable forced for its effect and discarded.
    Eval(RcVar, Option<Span>),
}

/// Fold accumulated bindings into the nested continuation chain ending in `terminal`.
pub(crate) fn fold_bindings(bindings: Vec<PendingBinding>, terminal: RcExprNode) -> RcExprNode {
    bindings
        .into_iter()
        .rev()
        .fold(terminal, |cont, binding| match binding {
            PendingBinding::Let(var, rhs, source) => {
                RcExprNode::new(RcExpr::Let(var, rhs, cont), source)
            }
            PendingBinding::DestructureUnboxed(container, fields, source) => {
                RcExprNode::new(RcExpr::DestructureUnboxed(container, fields, cont), source)
            }
            PendingBinding::Eval(var, source) => RcExprNode::new(RcExpr::Eval(var, cont), source),
        })
}

/// Call `mention` on every name `node` mentions.
///
/// A name is mentioned as the reference of a closure value, or as a variable — the callee of a call,
/// an operand, the value returned. Local variables are mentioned along with the rest; the caller
/// decides which of the mentions can name a definition.
pub(crate) fn collect_mentions(node: &RcExprNode, mention: &mut impl FnMut(&FullName)) {
    grow_stack(|| collect_mentions_inner(node, mention))
}

/// Call `mention` on the names one node holds, then descend into its continuation and arms.
fn collect_mentions_inner(node: &RcExprNode, mention: &mut impl FnMut(&FullName)) {
    match node.expr.as_ref() {
        RcExpr::Let(_, rhs, k) => {
            match rhs {
                RcRhs::Var(v) => mention(&v.name),
                RcRhs::App(callee, args) => {
                    mention(&callee.name);
                    args.iter().for_each(|a| mention(&a.name));
                }
                RcRhs::Closure(fref, caps) => {
                    mention(&fref.name);
                    caps.iter().for_each(|c| mention(&c.name));
                }
                // The names the op embeds are the operand list again, in the same order —
                // `validate` checks it — so reading the operands reads every name the operation
                // holds, without cloning the op to ask it for them.
                RcRhs::Builtin(_, args) => {
                    args.iter().for_each(|a| mention(&a.name));
                }
                RcRhs::Match(scrut, arms) => {
                    mention(&scrut.name);
                    for arm in arms {
                        collect_mentions(&arm.body, mention);
                    }
                }
            }
            collect_mentions(k, mention);
        }
        RcExpr::Retain(v, _, _, k) | RcExpr::Release(v, _, _, k) | RcExpr::Eval(v, k) => {
            mention(&v.name);
            collect_mentions(k, mention);
        }
        RcExpr::DestructureUnboxed(container, _, k) => {
            mention(&container.name);
            collect_mentions(k, mention);
        }
        RcExpr::Ret(v) => mention(&v.name),
    }
}

/// Visit every node of `node`: the continuation chain it heads, and the body of every arm of every
/// `Match` along it.
pub(crate) fn for_each_node(node: &RcExprNode, visit: &mut impl FnMut(&RcExprNode)) {
    // A deep continuation chain recurses to its full depth here; grow the stack on demand.
    grow_stack(|| for_each_node_inner(node, visit))
}

/// Call `visit` on one node, then descend into its continuation and the body of each of its arms.
fn for_each_node_inner(node: &RcExprNode, visit: &mut impl FnMut(&RcExprNode)) {
    visit(node);
    match node.expr.as_ref() {
        RcExpr::Let(_, rhs, k) => {
            if let RcRhs::Match(_, arms) = rhs {
                for arm in arms {
                    for_each_node(&arm.body, visit);
                }
            }
            for_each_node(k, visit);
        }
        RcExpr::Retain(_, _, _, k)
        | RcExpr::Release(_, _, _, k)
        | RcExpr::Eval(_, k)
        | RcExpr::DestructureUnboxed(_, _, k) => for_each_node(k, visit),
        RcExpr::Ret(_) => {}
    }
}

/// What `node` evaluates after its own step. A `ret` ends the chain and has none, so a caller answers
/// for that case before asking.
pub(crate) fn continuation_of(node: &RcExprNode) -> &RcExprNode {
    match node.expr.as_ref() {
        RcExpr::Ret(v) => unreachable!("`ret {}` ends the chain", v.name.to_string()),
        RcExpr::Let(_, _, k)
        | RcExpr::DestructureUnboxed(_, _, k)
        | RcExpr::Eval(_, k)
        | RcExpr::Retain(_, _, _, k)
        | RcExpr::Release(_, _, _, k) => k,
    }
}

/// The variable an expression returns: the one that its final `Ret` names. Every construct of the RC
/// IR has a single continuation, so a body has exactly one such `Ret` (a match's arms each have their
/// own, which return the arm's value to the match binding).
pub(crate) fn returned_var(node: &RcExprNode) -> &RcVar {
    grow_stack(|| match node.expr.as_ref() {
        RcExpr::Ret(v) => v,
        RcExpr::Let(_, _, k)
        | RcExpr::DestructureUnboxed(_, _, k)
        | RcExpr::Retain(_, _, _, k)
        | RcExpr::Release(_, _, _, k)
        | RcExpr::Eval(_, k) => returned_var(k),
    })
}

/// Whether `node` is exactly `ret name`.
pub(crate) fn is_ret_of(node: &RcExprNode, name: &FullName) -> bool {
    matches!(node.expr.as_ref(), RcExpr::Ret(v) if v.name == *name)
}

/// Whether `node` does nothing but rename the variable `name` any number of times and return it.
///
/// # Examples
/// For the variable `x`:
/// - `let y = x; ret y` -> `true`
/// - `retain x; ret x` -> `false`
pub(crate) fn only_returns(node: &RcExprNode, name: &FullName) -> bool {
    match node.expr.as_ref() {
        RcExpr::Ret(v) => v.name == *name,
        RcExpr::Let(x, RcRhs::Var(v), k) => v.name == *name && only_returns(k, &x.name),
        RcExpr::Let(..)
        | RcExpr::Retain(..)
        | RcExpr::Release(..)
        | RcExpr::DestructureUnboxed(..)
        | RcExpr::Eval(..) => false,
    }
}

/// `let x = match scrut { arms }; ret x` — the shape a `match` takes where it stands in tail
/// position.
pub(crate) fn tail_match(
    x: RcVar,
    scrut: &RcVar,
    arms: Vec<MatchArm>,
    source: &Option<Span>,
) -> RcExprNode {
    let ret = RcExprNode::new(RcExpr::Ret(x.clone()), source.clone());
    RcExprNode::new(
        RcExpr::Let(x, RcRhs::Match(scrut.clone(), arms), ret),
        source.clone(),
    )
}

/// `node` with its continuation replaced by what `f` makes of it. A `Ret` has no continuation and
/// comes back as it is.
pub(crate) fn map_continuation(
    node: &RcExprNode,
    f: impl FnOnce(&RcExprNode) -> RcExprNode,
) -> RcExprNode {
    let expr = match node.expr.as_ref() {
        RcExpr::Let(x, rhs, k) => RcExpr::Let(x.clone(), rhs.clone(), f(k)),
        RcExpr::Retain(v, path, state, k) => RcExpr::Retain(v.clone(), path.clone(), *state, f(k)),
        RcExpr::Release(v, path, state, k) => {
            RcExpr::Release(v.clone(), path.clone(), *state, f(k))
        }
        RcExpr::DestructureUnboxed(container, fields, k) => {
            RcExpr::DestructureUnboxed(container.clone(), fields.clone(), f(k))
        }
        RcExpr::Eval(v, k) => RcExpr::Eval(v.clone(), f(k)),
        RcExpr::Ret(_) => return node.clone(),
    };
    RcExprNode::new(expr, node.source.clone())
}

/// `node` with each node right under it replaced by what `f` makes of it: the body of each arm of
/// the `Match` it binds, if it binds one, and then its continuation.
pub(crate) fn map_children(
    node: &RcExprNode,
    mut f: impl FnMut(&RcExprNode) -> RcExprNode,
) -> RcExprNode {
    let node = match node.expr.as_ref() {
        RcExpr::Let(x, RcRhs::Match(scrutinee, arms), k) => RcExprNode::new(
            RcExpr::Let(
                x.clone(),
                RcRhs::Match(
                    scrutinee.clone(),
                    arms.iter().map(|arm| arm.with_body(f(&arm.body))).collect(),
                ),
                k.clone(),
            ),
            node.source.clone(),
        ),
        _ => node.clone(),
    };
    map_continuation(&node, f)
}

/// Visit every variable `node` binds or reads, the payload of every arm of every `Match` included.
///
/// A variable carries the type of the value bound to it, so this is also the walk over the types a
/// body is generated from.
pub(crate) fn for_each_var(node: &RcExprNode, visit: &mut impl FnMut(&RcVar)) {
    for_each_node(node, &mut |node| for_each_var_of_node(node, visit))
}

/// Visit the variables the node itself binds or reads, without following its continuation or the
/// bodies of the arms of a `Match`.
fn for_each_var_of_node(node: &RcExprNode, visit: &mut impl FnMut(&RcVar)) {
    match node.expr.as_ref() {
        RcExpr::Let(var, rhs, _) => {
            visit(var);
            for_each_var_of_rhs(rhs, visit);
        }
        RcExpr::Retain(var, _, _, _) | RcExpr::Release(var, _, _, _) | RcExpr::Eval(var, _) => {
            visit(var)
        }
        RcExpr::DestructureUnboxed(var, fields, _) => {
            visit(var);
            for (_, field) in fields {
                visit(field);
            }
        }
        RcExpr::Ret(var) => visit(var),
    }
}

/// Visit the variables a right-hand side itself names: of a `Match`, the scrutinee and the
/// variable each arm binds.
fn for_each_var_of_rhs(rhs: &RcRhs, visit: &mut impl FnMut(&RcVar)) {
    match rhs {
        RcRhs::Var(var) => visit(var),
        RcRhs::App(callee, args) => {
            visit(callee);
            for arg in args {
                visit(arg);
            }
        }
        RcRhs::Closure(_, captured) => {
            for var in captured {
                visit(var);
            }
        }
        RcRhs::Builtin(_, operands) => {
            for var in operands {
                visit(var);
            }
        }
        RcRhs::Match(scrutinee, arms) => {
            visit(scrutinee);
            for arm in arms {
                arm.binder.iter().for_each(&mut *visit);
            }
        }
    }
}

/// Whether `node` reads the variable named `name` as a value. See `try_for_each_value_use` for
/// what counts as such a read.
pub(crate) fn is_value_used(name: &FullName, node: &RcExprNode) -> bool {
    try_for_each_value_use(node, &mut |v| {
        if v.name == *name {
            ControlFlow::Break(())
        } else {
            ControlFlow::Continue(())
        }
    })
    .is_break()
}

/// The number of times `node` reads the variable named `name` as a value. See
/// `try_for_each_value_use` for what counts as such a read.
pub(crate) fn count_value_uses(name: &FullName, node: &RcExprNode) -> usize {
    let mut count = 0;
    let _ = try_for_each_value_use(node, &mut |v| {
        count += (v.name == *name) as usize;
        ControlFlow::Continue(())
    });
    count
}

/// Visit each place `node` reads a variable as a value, the bodies of the arms of every `Match`
/// included, until `visit` breaks: a move, a call callee or argument, an operand of a builtin
/// operation, a closure capture, a match scrutinee, a destructured container, an `eval`, or the
/// returned variable. Binders are not reads. A `Retain`/`Release` names its variable only for
/// reference counting, so it is not one either, which lets a call be recognized as an argument's
/// last use even when the lowering brackets it with reference counts.
fn try_for_each_value_use(
    node: &RcExprNode,
    visit: &mut impl FnMut(&RcVar) -> ControlFlow<()>,
) -> ControlFlow<()> {
    // A deep continuation chain recurses to its full depth here; grow the stack on demand.
    grow_stack(|| match node.expr.as_ref() {
        RcExpr::Ret(v) => visit(v),
        RcExpr::Let(_, rhs, k) => {
            match rhs {
                RcRhs::Var(v) => visit(v)?,
                RcRhs::App(callee, args) => {
                    visit(callee)?;
                    args.iter().try_for_each(&mut *visit)?
                }
                RcRhs::Closure(_, caps) => caps.iter().try_for_each(&mut *visit)?,
                // The op's embedded names are its operand list again (`validate` checks it).
                RcRhs::Builtin(_, args) => args.iter().try_for_each(&mut *visit)?,
                RcRhs::Match(scrut, arms) => {
                    visit(scrut)?;
                    for arm in arms {
                        try_for_each_value_use(&arm.body, visit)?;
                    }
                }
            }
            try_for_each_value_use(k, visit)
        }
        RcExpr::DestructureUnboxed(container, _, k) => {
            visit(container)?;
            try_for_each_value_use(k, visit)
        }
        RcExpr::Eval(v, k) => {
            visit(v)?;
            try_for_each_value_use(k, visit)
        }
        RcExpr::Retain(_, _, _, k) | RcExpr::Release(_, _, _, k) => {
            try_for_each_value_use(k, visit)
        }
    })
}

/// Serialize a set of variable paths in the order of the paths themselves, so that a digest taken
/// over a function is the same whenever the function is.
fn serialize_sorted_var_paths<S: Serializer>(
    paths: &Set<VarPath>,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    let mut paths: Vec<&VarPath> = paths.iter().collect();
    paths.sort();
    paths.serialize(serializer)
}

/// Serialize a type by its identity — the type expression — rather than by everything the node
/// carries. Where a type was written decides no code, and it moves whenever a byte is inserted
/// before it in its file, so a digest reading it would follow an edit that changes nothing.
pub(crate) fn serialize_type_identity<S: Serializer>(
    ty: &Arc<TypeNode>,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    ty.type_hash().serialize(serializer)
}
