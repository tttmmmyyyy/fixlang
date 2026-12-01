// Tier classification for dot-completion candidates and the
// `sort_text` they map to.
//
// Tiers:
//
// | 0 | candidate's receiver position fully unifies with the receiver type |
// | 1 | TyCon of receiver matches but unify failed / wasn't tried          |
// | 2 | candidate's receiver position is a type variable (wildcard)        |
// | 3 | other                                                              |
//
// Within each tier, candidates are further split by namespace
// proximity to the receiver TyCon — see `NamespaceMatch`. For a
// receiver of type `Std::Array`, a function in `Std::Array::*` ranks
// above one in `Std::*`, which ranks above one in an unrelated
// namespace.

use super::index::CompletionIndex;
use crate::ast::name::FullName;
use crate::ast::predicate::Predicate;
use crate::ast::program::Program;
use crate::ast::types::{TyCon, TypeNode};
use crate::elaboration::typecheck::{InstantiationMode, TypeCheckContext, UnifOrOtherErr};
use crate::misc::Map;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::sync::{Arc, Mutex};

/// Request-scoped cache for the `reduce_predicates` verdict of the
/// per-candidate unify probe (see `try_unify_receiver`). Keyed by the
/// candidate's substituted constraint set: candidates that bind to the
/// same constraints under the (fixed-per-request) receiver share a
/// verdict, so the expensive instance search runs once instead of once
/// per candidate. Wrapped in a `Mutex` because the ranking loop runs
/// the probes across worker threads.
pub(super) type PredMemo = Mutex<Map<Vec<Predicate>, bool>>;

/// Bucket a dot-completion candidate falls into; lower values rank
/// higher in the completion list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Tier {
    /// Receiver position unifies with the typed receiver.
    Zero = 0,
    /// Receiver position's head TyCon matches but unify wasn't run or
    /// didn't succeed.
    One = 1,
    /// Receiver position is a type variable (matches anything).
    Two = 2,
    /// None of the above.
    Three = 3,
}

impl Tier {
    /// Numeric value of the tier as a single digit, suitable for
    /// embedding in `sort_text`.
    pub(super) fn as_digit(self) -> u8 {
        self as u8
    }
}

/// Sub-tier within a `Tier`, derived from how close the candidate's
/// namespace is to the receiver's TyCon. Lower variants rank higher.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum NamespaceMatch {
    /// Candidate lives directly in the receiver TyCon's namespace —
    /// e.g., `Std::Array::push_back` for a `Std::Array` receiver. The
    /// strongest signal that this function is a "method" of the type.
    InsideTyCon,
    /// Candidate lives in the receiver TyCon's parent namespace —
    /// e.g., `Std::push_back` for a `Std::Array` receiver. Useful for
    /// helpers grouped alongside the type at the parent level.
    InParent,
    /// Candidate lives in a namespace unrelated to the receiver TyCon,
    /// and happens to take this type as its receiver position.
    Unrelated,
}

impl NamespaceMatch {
    /// Single-letter encoding for `sort_text`. Order: `'a' < 'b' < 'c'`
    /// matches the declaration order of `NamespaceMatch`.
    fn as_letter(self) -> char {
        match self {
            NamespaceMatch::InsideTyCon => 'a',
            NamespaceMatch::InParent => 'b',
            NamespaceMatch::Unrelated => 'c',
        }
    }
}

/// Classify a candidate's namespace against the receiver TyCon. The
/// receiver TyCon's full name (`Std::Array`) plays the role of a
/// virtual "method namespace" the user expects functions to live in.
pub(super) fn namespace_match(receiver_tc: Option<&TyCon>, candidate: &FullName) -> NamespaceMatch {
    let Some(tc) = receiver_tc else {
        return NamespaceMatch::Unrelated;
    };
    // Receiver TyCon as a namespace: the TyCon's own namespace path
    // followed by the type name. e.g. for `Std::Array`,
    // `[Std] + ["Array"] = [Std, Array]`.
    if candidate.namespace == tc.name.to_namespace() {
        return NamespaceMatch::InsideTyCon;
    }
    if candidate.namespace == tc.name.namespace {
        return NamespaceMatch::InParent;
    }
    NamespaceMatch::Unrelated
}

/// Format a completion item's `sort_text` so the LSP client orders by
/// tier first, then by namespace match within the tier, then by
/// deprecation status, and finally alphabetically by name.
///
/// Encoding: `<tier_digit><ns_letter><dep_digit>_<name>` — e.g.
/// `0a0_push_back`, `0a1_old_push_back`, `0c0_build`. Strings sort
/// lexicographically; `0a0_…` < `0a1_…` keeps the non-deprecated
/// candidate above its deprecated sibling at the same tier+ns_match.
/// Deprecation is a sub-tier inside (tier, ns_match), so a deprecated
/// receiver-matching method still outranks an unrelated live method —
/// the user's type signal dominates over the discouragement signal.
pub(super) fn sort_text_for(
    tier: Tier,
    ns_match: NamespaceMatch,
    deprecated: bool,
    name: &FullName,
) -> String {
    format!(
        "{}{}{}_{}",
        tier.as_digit(),
        ns_match.as_letter(),
        if deprecated { '1' } else { '0' },
        name.to_string()
    )
}

/// `sort_text` for a private item of a module outside the root project, which puts the item below
/// every other candidate. It is `~~` followed by the key the item would otherwise sort by:
/// `sort_text`, or `label` when there is none. `~` (0x7E) sorts after every character of a Fix name
/// and every digit that starts a dot-context key, and a deprecated item's key starts with one `~`.
///
/// # Examples
/// `foreign_private_sort_text(None, "_f")` is `"~~_f"`.
pub(super) fn foreign_private_sort_text(sort_text: Option<String>, label: &str) -> String {
    format!("~~{}", sort_text.as_deref().unwrap_or(label))
}

/// `sort_text` for completion items that can never satisfy a dot
/// expression (types / traits / assoc types). They land at the bottom
/// of the dot-context list — `Tier::Three` + `NamespaceMatch::Unrelated`
/// — so function candidates rank above them while they stay reachable
/// when the user is working in a misclassified context.
pub(super) fn dot_context_low_priority_sort_text(name: &FullName) -> String {
    sort_text_for(Tier::Three, NamespaceMatch::Unrelated, false, name)
}

/// Assign a tier to one candidate. Walks the bucket index for the
/// cheap shape match (Tier 1/2/3); for candidates in either the
/// receiver-tycon bucket (Tier 1) or the wildcard bucket (Tier 2),
/// additionally tries to unify the candidate's receiver position with
/// `receiver_type` *and* check that its trait constraints stay
/// satisfiable. A successful probe promotes the candidate to Tier 0.
///
/// Promoting Tier 2 candidates matters when the receiver is, e.g.,
/// an opaque iterator type returned by `Std::Iterator::range`: the
/// iterator methods all have a tyvar receiver constrained by
/// `Iterator`, so they sit in the wildcard bucket, but they should
/// still rank above unrelated trait methods (`Add::add`,
/// `ToString::to_string`, …) whose constraints (`Add a`, `ToString a`)
/// don't hold for the iterator.
///
/// `tc_template` is a typechecker created from the snapshot `program`;
/// it gets cloned per unify attempt so substitutions accumulated by
/// one candidate don't leak into the next.
pub(super) fn assign_tier(
    name: &FullName,
    index: &CompletionIndex,
    receiver_type: &Arc<TypeNode>,
    program: &Program,
    tc_template: &TypeCheckContext,
    memo: &PredMemo,
) -> Tier {
    let bucket_tier = bucket_tier(name, index, receiver_type);
    if bucket_tier == Tier::Three {
        return Tier::Three;
    }
    if try_unify_receiver(name, receiver_type, program, tc_template, memo).is_ok() {
        Tier::Zero
    } else {
        bucket_tier
    }
}

/// Bucket-only tier assignment: classifies `name` as Tier 1, 2 or 3 from
/// `index` alone, so it costs a pair of lookups.
pub(super) fn assign_tier_no_unify(
    name: &FullName,
    index: &CompletionIndex,
    receiver_type: &Arc<TypeNode>,
) -> Tier {
    bucket_tier(name, index, receiver_type)
}

/// Cheap shape-only tier assignment: probe `index` for `name` against
/// `receiver_type`'s head TyCon, returning Tier 1 / 2 / 3 without any
/// unify work.
fn bucket_tier(name: &FullName, index: &CompletionIndex, receiver_type: &Arc<TypeNode>) -> Tier {
    let receiver_tc = receiver_type.toplevel_tycon();

    let in_tycon_bucket = receiver_tc
        .as_ref()
        .and_then(|tc| index.by_receiver_tycon.get(tc.as_ref()))
        .map(|b| b.contains(name))
        .unwrap_or(false);
    if in_tycon_bucket {
        return Tier::One;
    }
    if index.wildcard.contains(name) {
        return Tier::Two;
    }
    Tier::Three
}

/// Try to unify the candidate's receiver position (the last curried
/// source argument of its scheme) with `receiver_type`, and verify
/// that the candidate's trait constraints stay satisfiable under that
/// binding.
///
/// `n = 0` is hard-coded: the candidate's `S_{m-1}` must unify with
/// the typed receiver. After unification, `reduce_predicates` is run
/// so that constraints like `[a : Add] a -> a -> a` fail when no
/// `Add` instance exists for the concrete receiver — otherwise every
/// trait method would pass the probe (since their tyvar receiver
/// unifies with anything) and Tier 0 would lose discriminating
/// power.
fn try_unify_receiver(
    name: &FullName,
    receiver_type: &Arc<TypeNode>,
    program: &Program,
    tc_template: &TypeCheckContext,
    memo: &PredMemo,
) -> Result<(), ()> {
    let gv = program.global_values.get(name).ok_or(())?;
    let mut tc = tc_template.clone();
    let inst_ty = tc
        .instantiate_scheme(gv.scm(), InstantiationMode::Require { site: None })
        .map_err(|_| ())?;
    let (srcs, _) = inst_ty.collect_app_src(usize::MAX);
    let cand_recv_ty = srcs.last().ok_or(())?;
    /// Collapses the outcome of a type-check step down to `Result<(), ()>`:
    /// any failure — a unification mismatch, an unsatisfiable predicate, or
    /// an error raised along the way — means the candidate doesn't fit the
    /// receiver.
    fn flatten<T>(r: Result<T, UnifOrOtherErr>) -> Result<(), ()> {
        UnifOrOtherErr::extract_others(r)
            .map_err(|_| ())?
            .map(|_| ())
            .map_err(|_| ())
    }
    flatten(tc.unify(cand_recv_ty, receiver_type))?;

    // The remaining `reduce_predicates` call — checking that the
    // candidate's trait constraints hold for the bound receiver — is the
    // dominant cost (it matches the predicate against every instance of its
    // trait until one fits). Its verdict depends only on the substituted
    // predicates plus the instance environment, which is identical across
    // candidates within this request. So memoize the verdict keyed by the
    // substituted predicate set and reuse it for sibling candidates that
    // share the same constraints.
    //
    // Only memoize when no associated-type equalities are in play: with
    // equalities the verdict can also depend on accumulated equality
    // state that the key doesn't capture, so fall back to a real reduce.
    let memo_key = if tc.equalities.is_empty() {
        Some(predicates_key(&tc))
    } else {
        None
    };
    if let Some(key) = &memo_key {
        if let Some(verdict) = memo.lock().unwrap().get(key).copied() {
            return if verdict { Ok(()) } else { Err(()) };
        }
    }
    let verdict = flatten(tc.reduce_predicates());
    if let Some(key) = memo_key {
        memo.lock().unwrap().insert(key, verdict.is_ok());
    }
    verdict
}

/// Key for the memo: the candidate's predicates with the accumulated
/// substitution applied (so the receiver tyvar is replaced by the concrete
/// receiver type), sorted by their hashes so that the order in which they
/// were collected does not matter. Two keys are equal exactly when they hold
/// the same predicates in the same order; two predicates whose hashes collide
/// keep the order they were collected in, which can only cost a memo hit.
/// Fresh type-variable names are deterministic across candidates (each
/// probe starts from a clone of the same template, so `new_tyvar_name`
/// hands out the same `#aN` names), so candidates that bind to the same
/// constraints produce equal keys.
fn predicates_key(tc: &TypeCheckContext) -> Vec<Predicate> {
    let mut preds: Vec<Predicate> = tc
        .predicates
        .iter()
        .map(|p| {
            let mut p = p.clone();
            tc.substitute_predicate(&mut p);
            p
        })
        .collect();
    preds.sort_by_cached_key(|p| {
        let mut hasher = DefaultHasher::new();
        p.hash(&mut hasher);
        hasher.finish()
    });
    preds
}
