---
name: code-review
description: "Run review aspects sequentially against a chosen scope of code via subagents. Each subagent applies one aspect's conventions (fix-test-main-reference, design-fit, refactor-scope, test-sufficiency, code-quality, naming, shorten-qualifiers, comment-style, no-personal-info), all defined in this same file. `test-sufficiency` proposes a test for every coverage gap it finds, and the orchestrator commits the ones that pin a specification onto the branch under review. The editing aspects edit inside the diff and report what they find elsewhere; the orchestrator then fixes the findings the change is responsible for, commits every pass on its own, applies `cargo fmt` as a final standalone commit, and records in memory how far this branch has now been reviewed. Use when: reviewing code just written by AI (uncommitted changes), reviewing whatever has accumulated since the last review ('review the unreviewed code' — resumes from the recorded checkpoint), or doing a pre-merge review of an entire branch."
argument-hint: "Scope: 'unreviewed' for everything since this branch's last recorded review, 'uncommitted' for staged+unstaged changes, 'last N' for the last N commits, 'branch' for everything since the branch forked from main, or any git ref. If omitted, the skill asks."
---

# Code Review

Run a fixed sequence of review aspects against a chosen scope, **one after another** in subagents. The orchestrator section below resolves scope and dispatches subagents. The aspects (`## Aspect: ...` sections, further down) define the conventions each subagent applies — they are not separate skills, they are sections of this file that subagents read directly. Tests are the one thing a flag-only aspect produces that the review itself lands: `test-sufficiency` writes the tests the change is missing, and the orchestrator judges each one and commits those that pin a specification onto the branch under review. As the editing aspects run, the orchestrator commits each one's changes as its own commit, and finishes with `cargo fmt` in a standalone commit, so every pass is a separate, reviewable commit and formatting churn never mixes with the substantive changes.

## Scope

This orchestrator owns scope selection. It resolves the argument into a single **base ref** and passes that base to each subagent. Subagents run their own `git diff <base>` to find changes — they do **not** decide scope themselves.

| Argument            | Base ref                                  | Use when                                                         |
| ------------------- | ----------------------------------------- | ---------------------------------------------------------------- |
| (none)              | *ask the user* — see Procedure step 1     | The invoker did not specify a scope                              |
| `unreviewed`        | the branch's recorded checkpoint — see *Review Checkpoints* | Reviewing whatever has accumulated since the last review, working tree included |
| `uncommitted`       | `HEAD`                                    | Reviewing code just written / staged but not yet committed       |
| `last N` (e.g. `last 3`) | `HEAD~N`                             | Reviewing the last N commits on the current branch               |
| `branch`            | `$(git merge-base HEAD main)`             | Pre-merge review of the whole branch since it forked from `main` |
| `<git ref>`         | `<git ref>`                               | Arbitrary base (a commit hash, another branch, etc.)             |

Every scope reviews the working tree as it stands, so uncommitted changes are always included — the base ref decides only how far back the review reaches.

## Review Checkpoints

A completed review records how far it got, so the next one can pick up from there. The record lives in the session memory directory (the path is in the memory instructions the orchestrator already carries), as a single memory file named `code-review-checkpoints`, type `project`, holding one line per branch:

```
- <branch>: reviewed through <short hash> (<subject>) — <YYYY-MM-DD>; cleanup PR #<n>
```

The recorded hash is `HEAD` on the branch under review **after** the review's own commits land, so the next review starts past them. The cleanup pull request, when the review opened one, is named because its commits sit on another branch and the hash alone would not lead anyone to them. Branch is the key: worktrees of this repository share one file, and a branch's line is updated in place rather than appended to.

The checkpoint is a record of work done, so it is written only by a review that ran to completion. A review halted by the PII gate or by a subagent failure leaves the previous checkpoint standing.

## Review Radius

An aspect **edits inside the diff hunks** and **reads anywhere**:

- **The diff hunks.** Every convention of the aspect applies in full, editing and flagging alike.
- **Everything else** — the rest of each touched file, and the rest of the project. Findings only. Aspects read it freely — `code-quality`'s search for an existing helper and `refactor-scope`'s hunt for near-duplicates both need it — and they edit nothing there.

What an aspect notices outside the hunks reaches the orchestrator as a finding, and the orchestrator decides what becomes of it — see *Act on the findings*. Existing code the change made stale is reshaped with the change, on the branch under review. A refactoring of other existing code goes on a cleanup branch of its own, so the diff the author reads for the change carries the change and its consequences alone.

**Cleanup candidates.** What an aspect notices about existing code the change neither wrote, bent around, nor made stale — an undocumented item, a `//` where the file's docs use `///`, a duplicate, a wildcard import — it returns as a cleanup candidate, in a list of its own beside its findings. The separate list keeps that old code from burying the findings the change is responsible for, and it reaches the orchestrator as material for the cleanup branch.

## Aspect Sequence

Run these aspects in this order, each in its own subagent. The **flag-only** aspects (they leave the tree as they found it; they report findings, and `test-sufficiency` hands back test bodies and their runs with them) run first; then the **editing** aspects (they modify files, and each is committed on its own — see the Procedure):

1. **no-personal-info** — scan every changed file for the user's personal data (real name, personal email, phone, address, secrets) embedded in checked-in files, and flag it. Runs first as a gate: a finding stops the review before anything is committed.
2. **design-fit** — with the implementation now visible, weigh whether the goal is worth the complexity it adds, whether the change reaches the best end state for it, whether its correctness can be argued in prose, and whether the chosen design fights it; flag what it finds (this aspect never redesigns).
3. **refactor-scope** — check whether the change bent itself out of shape to leave existing code untouched; flag the scars a declined refactor left behind (this aspect never refactors).
4. **test-sufficiency** — check whether the tests cover what the implementation actually does, including cases only visible once the code exists; write the test each gap wants, run it green and red, and hand it back for the orchestrator to judge (this aspect leaves the tree as it found it).
5. **fix-test-main-reference** — for changed Fix-source compile tests, ensure every top-level declaration introduced by the test is referenced from `main` (directly, transitively, or via `eval`); otherwise the Fix compiler can silently skip a broken definition.
6. **code-quality** — apply general programming-maxim review (DRY, single responsibility, dead-code removal, defensive-code trimming, invariant assertions, shotgun-surgery annotation, root-cause vs symptom check, etc.).
7. **naming** — judge the names the diff introduces; rename local bindings inline, flag item names (modules, types, functions, fields) for the author.
8. **shorten-qualifiers** — replace verbose `crate::module::Type` paths with imports (also covers any new imports the `code-quality` pass introduced).
9. **comment-style** — apply the project comment/doc conventions (Rust comments, hand-written Markdown docs, and the changelog entries the change adds) to whatever survived the earlier editing passes.

## Why Sequential, Not Parallel

1. **Avoid conflicting edits.** The editing aspects modify files. Parallel runs would fight each other.
2. **Each aspect should see prior changes.** E.g., `shorten-qualifiers` should see imports added by `code-quality`; `comment-style` shouldn't waste effort polishing comments that `code-quality` just deleted.
3. **Per-aspect commits need it.** Each editing aspect is committed on its own (see the Procedure), which means running and committing them one at a time.

## Procedure

**Running an aspect** (used in the steps below): extract its section from this file — everything from `## Aspect: <aspect-name>` up to (but not including) the next `## Aspect:` heading or end of file, all `### ...` sub-sections included — then launch one subagent via `Agent` (subagent_type: `general-purpose`), brief it with the prompt template below (substitute the aspect name, the base ref, the *Review Radius* section, and the extracted aspect text inline, and for `comment-style` the *Wording* section of `.claude/skills/devdoc/SKILL.md` as well — from `## Wording` up to the next `## ` heading; do **not** tell it to open `SKILL.md`), and **wait** for it to finish before starting the next. Never use `run_in_background`.

1. **Resolve the base ref** from the argument:
   - empty → ask the user which scope they want using `AskUserQuestion`. Offer four options; the free-text option the tool adds covers any git ref the user wants to name:
     1. **Since the last review** — everything after this branch's recorded checkpoint. Offer this first when a checkpoint exists for the current branch, naming the commit it would start from.
     2. **Uncommitted** — staged + unstaged changes (`HEAD`).
     3. **Branch (vs main)** — everything since this branch forked from `main` (`$(git merge-base HEAD main)`).
     4. **Last N commits** — review the last N commits on the current branch (resolve to `HEAD~N`). When the user picks this, ask a follow-up question for `N`.

     After the user picks, resolve to the corresponding base ref using the rules below.
   - `unreviewed` (also: "review the code that hasn't been reviewed yet", or any phrasing asking for what has accumulated since last time) → read the `code-review-checkpoints` memory and take the line for the current branch (`git branch --show-current`). Then:
     - Verify the recorded hash is still an ancestor of `HEAD`: `git rev-parse --verify <hash>^{commit}` and `git merge-base --is-ancestor <hash> HEAD`. A hash that no longer resolves, or that sits outside this branch's history, means the branch was rebased or reset since the checkpoint was written — say so and ask the user for a base instead of guessing.
     - When the hash equals `HEAD` and `git status --porcelain` is empty, there is nothing to review: report that and stop.
     - When no line exists for this branch, say so and ask the user for a base, offering `$(git merge-base HEAD main)` as the natural starting point for a branch that has never been reviewed.
     - When a merge brought in commits already reviewed on another branch, the diff will include them. Note it in the summary so the user can narrow the scope if the noise is not worth it.
   - `uncommitted` → `HEAD`.
   - `last N` (where N is a positive integer) → `HEAD~N`. Verify it resolves with `git rev-parse --verify HEAD~N`.
   - `branch` → `$(git merge-base HEAD main)`. Verify `main` exists; if the project uses a different default branch, abort and ask.
   - anything else → treat as a git ref. Verify it resolves with `git rev-parse --verify <ref>`.
2. **Run the flag-only reviews first**, in order: `no-personal-info`, `design-fit`, `refactor-scope`, `test-sufficiency`. Each leaves the tree as it found it; `test-sufficiency` hands back the bodies of the tests it proposes and their runs along with its findings, and *Add the tests worth keeping* below decides what becomes of them.
   - **PII gate.** If `no-personal-info` flagged any finding, **stop the review here**: commit nothing, and surface that finding together with any `design-fit` / `refactor-scope` / `test-sufficiency` findings so the user can remove the personal data before re-running. Because these aspects leave the tree as they found it, the working tree is untouched.
3. **Commit the code under review.** If `git status --porcelain` reports pending changes, they are part of what was just reviewed: commit them now as their own commit, with a message describing the change (you have the context of what was written; if it is genuinely unclear, use a concise placeholder and say so in the summary). This keeps the reviewed code separate from the review's own commits that follow. On a clean tree, skip this step.
4. **Add the tests worth keeping.** `test-sufficiency` returned a test per gap it found; deciding which of them the project takes on is this orchestrator's call, because a test is a promise the project then has to keep.

   Judge each proposal against *Judging a proposed test* in that aspect's section, and keep the ones that pin a specification. A proposal whose behavior the project has not decided on stays a finding, phrased as the question it is — a test there would settle a language or API question that belongs to the author. Keep the surviving set small: **at most five per review**, taken in severity order — an unreached branch or error path first, then a boundary, then a variation of a case already covered — and report what you left out so the author can ask for more.

   For each kept test: write it into the file the proposal names, then build and run it.
   - **A proposal that does not compile is a draft.** Fix the mechanical breakage — a helper named wrong, a missing import, an argument in the wrong order. When it needs more than that, drop it and report it as a gap with the draft attached.
   - **Confirm it can fail, from the report.** `test-sufficiency` runs each proposal green on the code as it stands and red under the mutation that breaks what it pins, and quotes both runs. Read them: the mutation has to break the behavior the test claims to pin, and the red run has to fail on the test's own assertion. A test with no red run in the report, or one you changed beyond the mechanical fixes above, is confirmed here instead — break the behavior in the implementation, re-run, watch it go red, then restore the implementation with `git checkout -- <file>`. The code under review is committed by now, so the mutation is safe to revert. A test that stays green under its mutation is aimed at something else or is passing vacuously — drop it and say so.
   - **A test that fails on the unmutated code is the review's most important finding.** Either the change is wrong or the test's idea of the specification is, and only the author can say which. Leave that test out of the commit and report it in full — the body, how to run it, and what it printed — at the head of the summary.

   Commit what survives on the branch under review as one commit — `code-review: add tests for <behavior>` — whose message says what each test pins. Running this before the editing aspects puts the new tests in the diff those aspects read, so they get the same treatment as the rest of the change, `fix-test-main-reference`'s reachability check above all.
5. **Run the editing aspects**, in order: `fix-test-main-reference`, `code-quality`, `naming`, `shorten-qualifiers`, `comment-style`. Run each one, and if it changed any files, commit exactly those changes on the branch under review — `git add -A && git commit -m "code-review: <what this aspect did>"` (e.g. `code-review: shorten qualified paths`). Collect the findings each aspect reports, keyed by aspect.

   An aspect that changed nothing produces no commit. **Per-aspect, fine-grained commits are the goal — never bundle several into one commit.**
6. **Apply `cargo fmt` to the branch under review as a standalone commit.** Run `cargo fmt`; if `git status --porcelain` then reports changes, commit them on their own — `git commit -am "Apply cargo fmt"`. If nothing changed, make no commit and note the code was already formatted.
7. **Act on the findings** — see the section of that name below. The fixes the change is responsible for go on the branch under review, each in a commit of its own, and the whole suite then runs once over all of them. When refactorings of other existing code remain:
   - Cut the cleanup branch from the branch under review at its current tip: `git switch -c cleanup/<branch-under-review>`. No new worktree is needed; the tree is the one already checked out.
   - Commit each refactoring on its own — `code-review: <what it does> — cleanup near the change` — then `cargo fmt` as a standalone commit, and run the whole suite once over all of them.
   - Push the branch and open a pull request **into the branch under review**, whose body follows the `devdoc` skill: what each refactoring is, which finding it comes from, and why it preserves behavior. A pull request whose base is a working branch rather than `main` carries the number of that branch's own pull request in its title (e.g. `レビュー清掃 (#228): ...`), so the pull-request list shows which change it belongs to.
   - `git switch -` back to the branch under review, so the working tree is where the summary describes it.

   When the branch under review **is** `main`, there is no split: the refactorings commit there too.
8. **Record the correctness argument.** When `design-fit`'s correctness argument went through and the refutation found no counterexample against the change, write it into a dev doc on the branch under review and commit it on its own — `Record the correctness argument of <mechanism> in dev-docs`. A pull request body is fixed once the branch merges and sits away from the code, so the argument a later author needs before changing the mechanism is kept in the repository.
   - **The place**: `dev-docs/<YYYY-MM-DD>-<topic>/`, the change's own directory when it already has one, with the date the directory is made. A later review of the same branch revises the file it finds there rather than adding a second.
   - **The content**: what the mechanism is, the properties the change has to keep, the premises with how each is kept, the steps, and the counterexamples the refutation found that lie outside the change, each named by the issue it was filed as. The doc follows the `devdoc` skill, so a reader who knows nothing of the change can read it.
   - **The code it argues about**: the argument the code has after the fixes of step 7. Name the commit it was written against at the head of the doc. The doc records the argument at that commit and is not revised when later changes move the code; what keeps the property after that is the assertions and the tests.
9. **Record the checkpoint.** Take `git rev-parse --short HEAD` on the branch under review and write it to the `code-review-checkpoints` memory under that branch, in the format given in *Review Checkpoints* — replacing that branch's existing line, and adding the `MEMORY.md` pointer when the memory file is new. Record the cleanup pull request's number on the same line when there is one, and give each finding the line names as left the pile it went to. A branch whose review found nothing to change still gets its line updated: the point of the record is how far the review reached, and that advanced regardless.
10. **Summarize.** For each editing aspect, give a one-line description of what it changed (or note it changed nothing); say what each test you committed pins, and name each proposal you dropped with the reason; say which findings you fixed, on which branch, and what each now does; surface the findings you left, each with the pile it went to — left as a finding, or reported — and the reason it is the author's; list every commit created, with its short hash and which branch it is on; and state the base ref the review covered, the cleanup pull request opened, and the checkpoint now recorded.
11. **Stop on failure.** If any subagent reports an error (aspect couldn't run, build broke, etc.), stop and surface the failure; do not continue, and leave the checkpoint at its previous value. If `cargo fmt` itself fails, surface that and skip the formatting commit.

## Act on the findings

An aspect reports rather than edits outside the hunks, and reports rather than edits a change to an interface or a behavior, because a subagent applying one convention cannot weigh either. The orchestrator can: it holds every aspect's findings at once, and it has the project's whole test suite.

Read every finding the review produced — from the flag-only aspects and from the editing aspects' report-only items — and sort each into one of four piles.

**Fix it, on the branch under review**, when the change is responsible for it and the suite answers whether the fix is right. The change is responsible for the code the diff writes, and for existing code the change bent around or made stale — the code someone who knew the change would now write differently: the callers of a helper the change superseded, a comment the change made untrue, a sibling that now disagrees with it. Reshaping that code is part of the change even where it reaches outside the hunks, and the diff grows for a reason its reader can follow. The question in these is "did I break something", and the suite answers it:

- a signature every caller reaches from inside this repository;
- a fallback over a case the code cannot produce, turned into a hard failure;
- an assertion the build compiles away, or one the code leans on and never states;
- a function split at a seam, or an item moved to the module whose role it matches;
- a file split into new modules at the seam an aspect named — choosing the seam is the review's
  own work, the move that follows is mechanical, and a path or visibility mistake in it is what
  the suite is best at catching;
- an item renamed, where every use of the name is in this repository.

**Leave it as a finding**, where the suite cannot answer, or where the answer is not about safety:

- a contract outside this repository — a Fix standard-library signature, an LSP protocol answer, the wording of a diagnostic nothing pins;
- a property the suite does not measure — performance, memory, concurrency, a platform this machine is not;
- a redesign, where what the author settles is the direction rather than the risk: a rewritten pipeline, a different data structure carrying the same information, a rule imposed on the language;
- a goal judged not worth its cost, with the proposal to reject it, narrow it, or reach it another way. Whether a change should exist is the author's decision, so this finding heads the summary.
- a failure that only a program using an unsafe feature reaches, when *A counterexample that goes through an unsafe feature* below leaves it as a question.

**Refactor it, on the cleanup branch**, when it is about existing code the change did not write, did not bend around, and did not make stale — code that would want the same edit had the change never happened — and the edit preserves behavior: a rename, a move, a split, a signature every caller reaches from inside this repository, a duplicate folded into one function, a comment or doc comment. It is improvement to code that was already there, so it goes in a pull request of its own, based on the branch under review, and the diff the author reads for the change stays the change. The cleanup candidates the aspects return start in this pile. That the code already existed is what sends a finding here; it is never the reason to leave one.

**Report it, and edit nothing,** when it is about such existing code and the edit would change behavior — a fallback turned into a hard failure, an assertion turned on, a changed answer. That is past a refactoring, and it wants a change of its own. A defect there that a user can reach — a program compiled into the wrong code, a diagnostic reported at the wrong place or missing, a `fix` command answering wrongly — is filed as an issue, since that change owes a changelog entry and a regression test.

**Verify the fixes together.** Commit each fix on its own, then run the **whole** suite once over all of them — once on the branch under review, and once more on the cleanup branch when it carries any. A filtered run answers a smaller question, and it answers it wrongly here more often than anywhere else: a finding sits by definition outside what the change's own tests exercise, so the tests that would catch a mistake in it are the ones you would not think to filter for. When the run goes red, the commits say which fix to look at first.

**Add a test where the fix wants one**, and judge it the way *Add the tests worth keeping* judges a proposal: break what it pins, and keep it only when it goes red. Most fixes here want none — a moved item is covered by whatever already reached it, and a signature change is covered by its callers.

**An assertion the review turns on is not done until it has been shown to fire.** Break the invariant it states and confirm it aborts on an input that reaches it; the whole-suite run then shows which tests reach it. An assertion no test reaches has been moved, not enabled, and the summary says so — that is a coverage gap the review found, and it may be what a test is for.

Commit these separately from the aspects' own commits, with a message naming what the review found and what the code now does.

### A counterexample that goes through an unsafe feature

Some failures appear only in a program that uses an unsafe feature: `Std::IO::unsafe_perform`, `FFI_CALL` and its variants, the functions of `Std::FFI`, or a standard-library function whose name begins with `unsafe_`. Each of these carries a contract the compiler cannot check, so such a failure has one more answer than the others: the program may lie outside what the feature promises, and the feature's contract can be extended to say so. Keep that answer in view. Without it, the only answers left are to complicate the mechanism until it survives the program, or to call the mechanism wrong, and both cost more than a sentence of contract when the program is one that nobody using the feature for its documented purpose would write.

This applies to every failure the review meets: a finding of an aspect, and a counterexample the refutation of a correctness argument builds. Sort such a failure in three steps.

1. **Take the unsafe feature out.** Rewrite the failing program without it, or with it used the way its documentation describes. The feature is often only the means of observing the failure. When the failure survives the rewrite, the finding is an ordinary one, and it is sorted like the rest.
2. **Read the feature's contract**: its doc comment in `std.fix`, and the section of `Document.md` that covers it. When the contract already forbids what the program does, drop the finding, and name the sentence that forbids it.
3. **Otherwise, leave it as a finding that offers both answers**, side by side:
   - **Change the code** so that the mechanism survives the program: what to change, and what that costs — the lines, the special cases, the optimization given up.
   - **Add a contract** to the feature: the sentence that forbids what the program does, where it is written (the doc comment, or the section of `Document.md`), which other uses of the feature it also rules out, and what it lets the mechanism keep.

   Recommend one of the two, and give the reason. A program that uses the feature for the purpose its documentation states is one the contract has to keep working, so there the recommendation is to change the code. A contract is part of the language, so adding one is the author's decision: write neither answer into the code or the documentation until the author has chosen.

## Subagent Prompt Template

```
You are running one aspect of a code review.

Aspect: <aspect-name>
Base ref: <base>

The base ref is the comparison point: review the diff between <base>
and the current working tree, i.e. run your own `git diff <base>` to
find the files and hunks to operate on.

Edit inside the diff hunks only. Read the rest of the touched files and
of the project wherever the aspect needs to, and report what you notice
there as findings — or, for existing code the change neither wrote, bent
around, nor made stale, as cleanup candidates.

----- BEGIN RADIUS RULES -----
<paste the full text of the `## Review Radius` section here>
----- END RADIUS RULES -----

The full instructions for this aspect follow between the BEGIN/END
markers. Treat them, together with the radius rules and the devdoc
wording conventions when they are given, as your sole instructions. Do
not look elsewhere for additional conventions.

----- BEGIN ASPECT INSTRUCTIONS -----
<paste the full text of `## Aspect: <aspect-name>` here, including all
its `### ...` sub-sections, up to but not including the next
`## Aspect:` heading or the end of file>
----- END ASPECT INSTRUCTIONS -----

<for comment-style only:>
----- BEGIN DEVDOC WORDING -----
<paste the full text of the `## Wording` section of
.claude/skills/devdoc/SKILL.md here, including its `### ...`
sub-sections>
----- END DEVDOC WORDING -----

Apply the edits the aspect prescribes inside the hunks. If you modified
code, run `cargo check` afterwards to confirm the project still builds.

Report back in under 100 words: which files you touched and a one-line
summary of the change in each. Report separately, and in full, every
finding the aspect asks you to flag, and every test it asks you to
propose — body and runs included, verbatim. Then list the cleanup
candidates, each with its file, what it is, and the edit it wants. The
word limit governs the summary of your edits; findings, proposed tests
and cleanup candidates are added on top of it.
```

## What NOT to do

- Don't run aspects in parallel.
- Don't let subagents decide their own scope — always pass the resolved base.
- Don't let an aspect edit outside the hunks: what it notices there is a finding. Acting on findings is the orchestrator's own step, verified by one whole-suite run over the fixes.
- Don't hand the author a finding the change is responsible for and the suite could have settled. A finding whose only question is "does this break something" is work the review is holding rather than work the author asked for.
- Don't put a refactoring of code the change neither wrote nor made stale on the branch under review — it belongs to the cleanup branch and its own pull request, so that the diff the author reads carries the change and its consequences alone.
- Don't put a behavior change on the cleanup branch. A pull request titled cleanup is where nobody looks for one; it is a finding, or an issue when a user can reach it.
- Don't merge the cleanup pull request yourself. Merging it before the change has been read puts the cleanup back into the diff the split exists to keep clear, and either way the merge is the author's.
- Don't commit a proposed test that pins behavior the project has never decided on. The test would make the current output the required one, which is the author's decision about the language and its API — raise it as a question instead.
- Don't commit a proposed test you have not watched go red. A test that cannot fail is a green light wired to nothing, and it costs every future run.
- Don't continue the chain if a step fails.
- Commit each editing aspect separately — don't bundle several aspects' edits into one commit, and always give `cargo fmt` its own commit.
- Don't commit anything when `no-personal-info` flagged a finding — stop and surface it so the user can remove the personal data first.
- Don't record a checkpoint for a review that stopped early — the record must mean "everything up to here was reviewed".
- Don't fall back to a guessed base when a recorded checkpoint fails to resolve — ask the user.

---

## Adding an Aspect or a Convention

Every convention below is read in full by its aspect's subagent on every review, so the set is a shared budget: one that rarely fires spends the attention that the ones firing often need. What earns a place is a **class of mistake**, described so that it can be recognized in code written by another author, in another subsystem, months from now. A concrete case is welcome as the illustration; the rule is what the entry is made of.

Before adding one, strip the case that prompted it away and read what remains. An entry that no longer says what to look for was a report about one incident — the durable form of that is a regression test, or an assertion at the invariant it violated. An entry that names a specific function, type, module, or pass fails the same way: only a reader who already knows the case can apply it.

Prefer extending the convention whose subject already covers the class over adding a sibling beside it, and prefer a new convention inside an existing aspect over a new aspect. A new aspect earns its own section when it asks a question none of the existing ones ask — a different lens on the code, rather than another rule under a lens already here.

---

# Review Aspects

The sections below are referenced by name from the orchestrator. Each is self-contained: a subagent should be able to apply an aspect by reading only its section.

## Aspect: fix-test-main-reference

Rust unit tests under `src/tests/test_*.rs` often embed Fix source as a string literal, then compile and run it. If the test only declares the value or trait member it is meant to verify, but never uses it from `main`, the Fix compiler may skip that symbol's elaboration — a broken definition can compile cleanly and the test passes despite the breakage.

This aspect scans the Fix sources in those tests and flags top-level declarations that are not reachable from `main`.

### Out of Scope

- Fix sample projects under `tests/` and `src/tests/test_*/cases/` (these are real `fix build` runs against `.fix` files; reachability there is the project's own concern, not this aspect's).
- Tests whose intent is to verify a *compile error* on the declaration itself — for those, the unreferenced symbol *is* the test.
- Rust files outside `src/tests/test_*.rs`.

If a test fits the second category, leave it as is and note it in the report.

### What Counts as a Top-Level Declaration

In a Fix source string, the things this aspect cares about:

- **Global values**: a top-level `name : Type;` paired with `name = expr;`, or a single `name = expr;` with inferred type.
- **Trait members**: each method declared in `trait a : TraitName { ... }`.
- **Trait impl members**: each method defined in `impl Type : TraitName { ... }`. An impl method by itself does **not** count as "referencing" the trait member — both the trait member and at least one *use* must be reachable from `main`.

Out of scope:
- Local bindings (`let x = ...` inside a function body).
- `main` itself.
- Type and trait declarations (these are reachable iff their inhabitants are; checking the inhabitants suffices).

### Reference Check

A declaration is "referenced from `main`" if its name appears as a token somewhere reachable from `main`:

1. Inside the body of `main`.
2. Inside the body of any other top-level value that is itself referenced from `main` (transitive).
3. Inside an `eval` expression on a path reachable from `main` — `eval some_value;` counts as a reference to `some_value`.

A practical heuristic that works well: a declared name is "referenced" if it appears as a **whole token** (word-boundary match) anywhere in the same Fix source string, **outside its own declaration lines**. This is conservative — it accepts more than strict transitive reachability — but a true compiler-skipped symbol almost never appears as a token outside its definition. False positives are rare; if a name happens to be a substring of an unrelated identifier, the word-boundary match will not collide.

For trait members, "outside its own declaration lines" means: outside both the `trait { ... }` block and any `impl { ... }` block that defines the same member. The member name must appear in a *call* position elsewhere.

### Procedure

1. Run `git diff <base> -- 'src/tests/test_*.rs'` to find changed Rust test files.
2. For each changed file, locate every Fix-source string literal that the diff added or modified:
   - Raw strings: `r#"..."#`, `r##"..."##`, etc.
   - Regular strings: `"..."` whose content looks like Fix source (e.g., starts with `module `, contains `main : IO ()`).
3. For each such Fix source string:
   a. Identify top-level declarations introduced or modified by the diff.
   b. For each, check whether the symbol's name has a token-level reference outside its declaration lines, in the same Fix source.
   c. Collect declarations with no such reference.
4. For each unreferenced declaration:
   - **Apply** when the fix is mechanical and unambiguous — for example, when `main` has a trivial body and adding `eval <name>;` (or `let _ = <name>;` for a value the test wants forced through type-checking) clearly preserves the test's intent.
   - **Flag** otherwise, with: file path, the Rust test name (the `#[test]` function), the unreferenced symbol(s), and a one-line suggestion (e.g., "add `eval my_value;` to `main`", or "call `myMethod` on a concrete instance from `main`").
5. Run `cargo check` after any edits.
6. Report:
   - **Applied edits**: file, test name, what was added.
   - **Flagged for review**: file, test name, symbol(s), and why no auto-fix was attempted.

### Edge Cases

- **No `main` in the Fix source.** Some tests compile a snippet that is not a complete program. Skip — the check assumes a `main` entry point.
- **Multiple Fix sources in one Rust test.** Each string is independent; check each on its own.
- **Symbol shadowing by a local binding.** If a top-level name is shadowed by a `let` of the same name elsewhere, the heuristic may count the shadowed use as a reference. Accept this false-negative direction — being lenient here is fine; the goal is to catch the *clearly* unreferenced case.
- **Fix source built up from format strings or concatenation.** If the source is not a single literal, fall back to flagging the test for manual review rather than guessing.

### Scope Discipline

- **Touch only the tests the diff introduced or modified.** Report an unreferenced declaration in any other test of a changed file as a finding.
- **Do not change what the test verifies.** If the obvious fix would alter the property under test (e.g., switching from "does this declaration type-check" to "does this expression evaluate"), flag rather than apply.
- **One unreferenced symbol at a time.** Multiple unreferenced declarations in one hunk may each have a different right answer.

---

## Aspect: design-fit

Every other aspect works *within* the design the author chose — tidying the code, the imports, the comments. This one steps outside it and asks four questions the author could not fully answer before writing the code, in order from the largest decision to the smallest:

1. **Is the goal worth what it costs?** The implementation now shows what the goal costs to reach, so this is the first point at which benefit and complexity can be weighed against each other.
2. **Is this the best end state for the goal?** The best end state is the cleanest code base that meets the goal, existing code reshaped wherever that helps — the smallness of the diff counts for nothing.
3. **Can the design's correctness be proved in a few paragraphs of clean prose?** A design that rests on a small, explicit theory can be checked by anyone who reads the argument. A design assembled from conditions added one counterexample at a time can be checked by nobody, and the next counterexample is usually already in it. A proof that holds but is tangled marks the code as fragile all the same.
4. **Does the implementation show the chosen design fighting the goal?** Some design flaws are invisible on the whiteboard and only become legible once the code is on the page — the shape of the implementation is itself evidence about the design.

The author reads the report top-down and takes the first answer that applies: a rejected goal makes the design moot, and a better end state makes a local repair of the current one moot.

This aspect **only flags**; it never edits or redesigns. Rejecting a goal and redesigning are the author's call, so the deliverable is a clear, evidence-backed report.

### First, reconstruct the goal

You cannot judge fit without the goal. Before reading for design, recover what the change is *for*:

- Read the commit messages between the base ref and `HEAD` (`git log <base>..HEAD`), plus any branch or PR context available.
- Read the issues the commits and the branch name refer to (`gh issue view <n> -R tttmmmyyyy/fixlang --comments`): they say who asked for the change and what problem prompted it.
- Read the diff itself — the tests it adds, the public surface it changes, the names it introduces.
- State the goal in one or two sentences. If the diff plainly serves a narrower or different goal than the commit message claims, that mismatch is itself a finding.

### Is the goal worth what it costs?

Every mechanism a change adds is maintained for as long as it lives, and every reader of the code pays for it, so a goal earns its place by what users gain from it now. That the goal is one step of a plan, or that a design document names it as the destination, does not by itself pay for the mechanism.

Lay the two sides next to each other:

- **The benefit.** Who gains — which users, running into the problem how often — and how much: a crash removed, a wrong answer corrected, a number of seconds or bytes saved, a diagnostic made readable. When the change was prompted by a concrete symptom (an issue, a slow build, a failing program), check that the change actually removes that symptom: a change whose gain lands elsewhere than the symptom that motivated it is the typical over-reach.
- **The cost.** What the change adds that the code base did not have: new types, passes, caches, file formats, configuration, invariants other code must now keep, special cases, and the lines of code they take. A mechanism that adds a second way of doing something the code base already does counts double, since both must now be kept in step.

When the benefit is small against the cost, flag it, and propose one of: **reject the goal** (the change is closed), **narrow the goal** to the part that carries most of the benefit, naming what that part costs, or **reach the goal another way** that costs less. A fix for a defect a user can reach — a miscompilation, a crash, a wrong diagnostic — is worth its cost almost always; there the question is whether its cost can be smaller, which is the next question.

### Is this the best end state for the goal?

Draw, yourself, the end state that meets the goal most cleanly — the code base as it would look if it had been written with the goal in mind from the start, existing functions, types and modules reshaped wherever that makes the whole simpler. Then compare it with the end state the change leaves.

Compare the two by what can be counted: the concepts a reader must hold (types, modes, states), the special cases, the invariants maintained by convention rather than by construction, the places one fact is stored, the code the goal needs. A comparison that comes out on a count is evidence; one that comes out on preference is not. When your end state wins on a count, flag it with both end states described and the counts side by side.

`refactor-scope` looks at the same code bottom-up, from the seam between the new code and the old, for the specific scars a declined refactor leaves. This question is top-down: it starts from the goal and may arrive at a design the current one is nowhere near, such as a different data structure or a different place in the pipeline for the work to happen.

### Can its correctness be proved in prose?

**First list the properties the change has to keep.** An argument covers only the property someone thought to state, so the list comes before any argument. It has two sources:

- **What the goal needs**: for each mechanism the change adds or alters, the property that makes it do its job.
- **What other code takes for granted.** Take each thing whose content, form, order or timing the change alters — a returned value, a data structure, a file, a line of output, an exit status, the order in which steps run — and search for the code that reads it, the code outside the diff above all. Write down what each reader assumes about it. An assumption is often unstated in the reader: it shows as an `unwrap`, a comparison, a lookup by position, a case left out.

An assumption spans the code from the place that establishes it to the place that uses it, so its argument shows that every step running in between keeps it. Each end can be right on its own terms while the pair is wrong: a step that rewrites a list may be free to reorder it, and a reader that takes the last entry for the newest was right about the list as it was first built. A note in the code or a document that something "still holds" is such an assumption too, to be checked against every step that runs today.

Keep the list in proportion to the change. A property the change cannot affect stays off it, and a change whose results nothing else reads has only the first source.

**Then argue each property on the list.** Write a few paragraphs of plain prose, running from premises the code base states to the property. Writing it is the test. A design that admits such an argument is one a reader can check, and one a later change can be checked against.

**The shape of the argument counts as much as its existence.** A clean argument rests on a few premises, states one invariant, and reaches the goal in a short chain of steps, each using one fact. A tangled one needs many premises, splits into cases woven through each other, or reaches into code the mechanism does not own to patch up what that code might do. Tangle in the proof is tangle in the design: the next change will break one of the threads, and nobody reading the code will see which. So an argument that goes through but is tangled is a finding like one that does not go through, and the alternative to name is the design whose argument is clean — often one that moves the fact the proof keeps reaching for into the place that owns it.

- **Name the premises.** Each step rests on a fact about the rest of the system: an invariant of a data structure, a guarantee another step makes, the contract of a function. A premise the code checks — an assertion, a validator, a type — is solid. A premise kept only by convention — a comment, the habit of another module, a declaration elsewhere that happens to be right — is where the next counterexample will come from. List those.
- **Match the steps to the code.** A condition in the code that no step of the argument uses is either dead or guarding a case the argument missed. A step the argument needs and no code enforces is a bug or a missing check.
- **Look past the mechanism.** The argument covers everything that runs on what the mechanism decided: a later step that changes what the decision was based on keeps the property only if its own argument says so.

The signs of a design with no such argument:

- Conditions added one per counterexample, each arriving with its own reproduction in the history.
- A predicate whose meaning can be stated only by listing its cases.
- A second model of a fact the code base already models. The argument would have to show the two agree, and nothing keeps them agreeing.
- A correctness that depends on code that runs later and does not know the mechanism exists: the argument then needs a premise about each such piece of code.

When the argument cannot be written, is tangled, or needs a premise kept only by convention, flag it: give the argument as far as it goes, the step where it stops, and a design whose argument goes through — often one that rests on a model the code base already has. When the argument goes through, give it in the report, with its premises and the list of properties. Whether it could be written is the judgment, so the orchestrator's summary says only that it went through and on which premises; the argument itself is written down in the change's dev doc (Procedure step 8), and the pull request body carries it from there (the `pr-message` skill's *The correctness argument*).

**An argument that goes through is then refuted by a reader who did not write it.** Its author
cannot see its gaps: what the author knows about the code fills in the step the text leaves out.
So the orchestrator hands the list of properties, the arguments, their premises and the diff to a
fresh subagent, with no account of how the change was made, and asks for two things. One is an input
that breaks an argument: the subagent opens every piece of code the argument cites and checks that
it says what the argument claims. The other is a property missing from the list: the subagent
searches, on its own, for the code that reads what the change alters, and compares what that code
assumes with the list. A missing property is argued before the review goes on. A counterexample is
built and run before it counts; one that reproduces is a finding against the change, and one that
does not is reported with the step that rules it out.

### What the implementation reveals about the design

Look for concrete evidence, in the code as written, that the chosen design fights the goal:

- **Complexity out of proportion to the goal.** A conceptually simple goal that needed a lot of code, many special cases, or deep nesting — a sign the decomposition is wrong.
- **Code fighting its own data structures.** Repeated conversions, adapters, or "reshape it first" steps because a type chosen upstream is awkward for what happens downstream.
- **Information threaded through many layers.** A value passed down through several functions that don't use it, or a context object growing to carry it — a misplaced responsibility boundary.
- **Abstraction that earns nothing.** A trait / generic / builder with exactly one real instantiation (over-abstraction); or, conversely, two paths the implementation reveals to be identical and that should be unified (missed unification).
- **Edge cases accreting around the core model.** A steady pile of `if special { ... }` around the main path suggests the model doesn't match the problem.
- **A more direct route via existing machinery.** The goal is reachable by leaning on a subsystem the project already has, rather than the parallel mechanism the diff built (the DRY instinct, at the design level).

### Discipline

- **Flag only, never redesign.** No edits.
- **Evidence, not taste.** Raise a finding only on evidence: the benefit and the cost laid side by side, two end states compared on a count, a correctness argument and the step where it stops, or a pattern in the implementation from the list above. "You could also structure it as X," with nothing measured against the current shape, is noise — skip it.
- **The size of the rework is no argument for the current design.** A better end state is flagged however much it would take to reach. State that cost so the author can plan for it, and leave the decision to them.
- **Name the alternative and its cost.** A finding must state: the goal, the current design, the evidence, the alternative — the rejected or narrowed goal, or the better end state — and what reaching it would cost. A flag with no proposed direction is not actionable.

### Report

- **Flagged for review**: the goal as you understood it; then the findings in the order of the four questions — the worth of the goal, the end state, the correctness argument, the evidence in the implementation — each with its evidence and the alternative with its rough cost. The list of properties is part of the report whether or not anything is flagged, so that the reader who refutes the argument can check it for gaps.
- If the goal is worth its cost and the design fits it well, say so in one line beside the list of properties, and flag nothing. A clean result here is the common case, not a failure to find something.

---

## Aspect: refactor-scope

A change is judged by the codebase it leaves behind, so reshaping existing code is part of a change's legitimate scope — the project's standing instruction is to prefer the cleanliness of the end state over the smallness of the diff. This aspect reads the seam between the new code and the code it was grafted onto, and asks two questions: **did the change bend itself out of shape so that the existing code could stay untouched?** And **did the change leave existing code stale — code that someone who knew the change would now write differently?**

Every other editing aspect confines itself to the diff hunks by design. That discipline keeps them safe, and it also makes them blind to this: a duplicate created to avoid editing an existing function looks perfectly clean from inside its own hunk, and so does a new helper whose older, weaker twin keeps its callers, because the defect lives in the relationship between the new item and the old one.

This aspect **only flags**; it never refactors. Its findings go to the orchestrator, which reshapes the existing code on the branch under review where the suite can judge the result, and leaves to the author what reaches past this repository.

### Distinguish from design-fit

`design-fit` works top-down: it starts from the goal, draws the end state that meets it most cleanly, and compares whole end states. This aspect works bottom-up, from the seam between the new code and the existing code: the shape that fits the goal may have required changing an existing function, type, or module, and the finding is the specific mark that leaving it alone left on the new code.

### Scars to look for

Each of these is concrete evidence in the diff that existing code was routed around:

- **A near-duplicate of an existing item.** A new function, type, or pass that is an existing one plus a tweak — `resolve_symbol_with_span` beside `resolve_symbol`, a second visitor differing in one arm, a parallel enum carrying the same cases. The end state wants one generalized item with both call sites on it. This is the highest-yield check, and it takes a search across `src/`: the twin is usually in another module, which is exactly why the author wrote a fresh one.
- **A `bool` or `Option` parameter added to an existing function to serve the new caller.** A flag argument is the record of a seam the author declined to move: the two behaviors want either two functions, or one function with the varying part lifted into the caller.
- **A conversion or adapter that exists only because an upstream type stayed as it was.** The new code reshapes a value at every call because changing the type — or adding the constructor it wanted — would have touched more files.
- **A constant, table, or invariant re-stated in the new code** because the existing copy lives in a module the change avoided. Beyond the duplication, this plants the shotgun-surgery trap that `code-quality` documents.
- **A forwarding wrapper preserving a superseded signature.** The old entry point kept alive as a one-line delegation so its call sites need no edit. When every caller is inside this repository, updating them and deleting the forwarder is the cleaner end state.
- **A special case grafted onto an existing function** where the general rule the new caller needs would have subsumed the old behavior as well.
- **A superseded path left standing.** The change introduced the replacement, and the old code is still reachable because deleting it and its callers would have widened the diff. `code-quality` removes only dead items the diff itself introduced, so a path that *became* dead falls to this aspect.

The litmus test: **explain the resulting code to someone who never saw the diff.** If the explanation of why there are two of something, why a flag exists, or why a conversion happens is "so that the change would touch fewer files", then the reason describes the diff — and the diff is gone the moment it lands, leaving behind only the thing it justified.

### Consequences to look for

The second question looks outward from the change, at existing code the change did not touch and has made stale. The predicate: **would someone who knows the change write this existing code differently now?** When the answer is yes because of the change, the stale code is part of the change's work. When the code would want the same edit had the change never happened, it is ordinary old code: a cleanup candidate, returned in the list of its own the radius rules describe.

- **An existing item the new one subsumes.** The change added a helper, a type, or a pass that does what an older one does and more. The older one's callers belong on the new one, and the older one is deleted once it has none.
- **Existing code re-deriving what the change now provides.** A new type carries an invariant, a new helper computes a value, a new field stores a fact — and code elsewhere still works it out by hand.
- **Text the change made untrue.** A comment, a doc comment, a test's description, or a document elsewhere that states the behavior the change replaced.
- **A sibling that now disagrees.** The change fixed or extended how one function treats a case, and a sibling that handles the same case — another arm of the same dispatch, the other half of a read/write pair, the same check in another handler — still treats it the old way.
- **A workaround for what the change removed.** Existing code routes around a limitation — an extra argument, a special case, a retry — that the change lifted.

### Discipline

- **Flag only, never refactor.** No edits.
- **Anchor every finding on the change** — a scar in the new code (the duplicate, the flag, the adapter, the wrapper, the stranded path), or existing code the change made stale, named together with what in the change made it so. Pre-existing mess that the change neither created, bent around, nor made stale is a cleanup candidate, returned in its own list so that it leaves the findings the diff is actually responsible for in plain view.
- **Price the ripple.** A finding must say what the refactor would touch: which files, roughly how many call sites, which tests. "Generalize this" with no estimate leaves the author no basis to decide.
- **Name the compatibility cost.** Some existing items have consumers outside this repository — Fix standard-library signatures, the LSP protocol surface, APIs that external Fix projects call. Reshaping those is a compatibility decision; flag it all the same, and state that cost as part of the finding.
- **An author who priced it already has answered.** When a commit message or a comment states why the existing code was left as it is, treat that as the decision and skip the finding.

### Procedure

1. Read `git log <base>..HEAD` and `git diff <base>`, and state in one or two sentences what the change is for.
2. List the items the diff adds — functions, types, traits, passes, constants. For each, search `src/` for an existing counterpart it resembles in name, signature, or shape, and read any candidate in full before judging.
3. For each existing item the diff **modifies**, read its pre-diff version (`git show <base>:<file>`) and ask whether the modification is a graft — a flag, an extra case, a widened type — where reshaping would have served the old and new callers together.
4. For each existing item the diff **calls but leaves alone**, ask whether the new code bends around it: a conversion at every call site, a re-stated constant, a value threaded through only to satisfy its signature.
5. For each thing the change adds or alters — an item, an invariant, a behavior — search `src/` for existing code it makes stale, per *Consequences to look for*: the callers of an item it subsumes, a hand derivation of what it now provides, text describing what it replaced, a sibling handling the same case.
6. Confirm each candidate against the code, check it against *Discipline*, and collect the survivors. Make no edits.

### Report

- **Flagged for review**: per finding — the scar in the new code or the stale existing code (file, and what it is), what in the change it comes from, the existing code that would have to change, the end state you would aim for, and the cost of getting there.
- If the change reshaped existing code wherever it needed to, say so in one line and flag nothing.

---

## Aspect: test-sufficiency

Tests written alongside a design tend to cover what the author *expected* to matter. Once the implementation exists, it exposes cases the author could not have known to test up front — the branch that turned out reachable, the boundary the algorithm actually has, the invariant the code now leans on. This aspect reads the finished implementation and asks: **do the tests cover what this code actually does, or only what the author first imagined?**

For each gap it finds, it **writes the test that closes it** — the body, in the project's idiom, together with the specification that test pins — runs it green and red, and hands it back in the report. It leaves the tree as it found it: the orchestrator judges each proposal and commits the ones worth keeping onto the branch under review. It is distinct from `fix-test-main-reference`, which checks that a test's declarations are reachable from `main`; this one checks whether *enough* of the right tests exist at all.

### First, reconstruct the goal and the behavior

- Read the commit messages between the base ref and `HEAD` (`git log <base>..HEAD`) and the diff, and state what behavior the change introduces or alters.
- Enumerate that behavior's observable cases from the *implementation*: the branches, the boundary values, the error paths, the invariants the new code relies on.

### Project testing conventions

Ground the sufficiency judgment in how this project tests (per CLAUDE.md):

- **Fix grammar or standard-library changes** need tests that **compile and execute Fix code**, with the thing under test reached from `main`. (The reachability itself is `fix-test-main-reference`'s job; here, check that such a test *exists* and exercises the new behavior.)
- **`fix` command behavior changes** want **integration tests** that run the real `fix` binary against a sample project under `tests/` (the `setup_test_env()` pattern), rather than unit tests bolted onto internals.

### Coverage gaps to look for

- **A new branch or case nothing reaches.** The implementation added a path; no test exercises it.
- **A boundary the implementation clearly has, left untested** — empty input, an off-by-one edge, the first/last element, the recursion base case, overflow.
- **An error / failure path with only the success path tested.**
- **An invariant the new code depends on, asserted nowhere.**
- **A bug fix with no regression test** — the fix could silently revert and nothing would catch it.
- **A behavior change whose only "test" is that the existing tests still pass** — nothing pins the *new* behavior.

### Judging a proposed test

A test is a claim about what the code is *required* to do, and everyone who meets it later reads it that way: the next author takes a red test as proof they broke something. So a test that pins behavior nobody promised does active harm. It blocks legitimate change, and the author who deletes it to get their work through learns to distrust the whole suite. Every proposal has to answer one question — **is this the specification, or is it what the implementation happens to do today?** — and each half of that has a mechanical form.

**Would a legitimate reimplementation fail this test?** Picture the same behavior delivered by a different data structure, a different pass order, a different optimization decision, a different diagnostic wording. A test that goes red on that pins an accident. The accidents that recur in this project:

- The exact text of a diagnostic, where the requirement is *which* error is reported at *which* position, naming *which* symbol.
- Iteration order of a `Set` / `Map` — these are `fxhash` containers whose order is neither the standard library's nor stable across a rehash — and any output derived from one.
- A generated name carrying a counter, an internal identifier, or an address.
- An emitted instruction count, an IR shape, or a compile time, where the requirement is the program's observable result.
- A temporary path, a cache filename, or the layout of a build directory.
- The answer for an input the language deliberately leaves unspecified — an evaluation order, an unstable sort's arrangement of equal elements.

**Could the behavior it protects break while it still passes?** A test can pass for reasons unrelated to what it means to check: a declaration the Fix compiler skipped because `main` never reaches it, an assertion that holds for every input rather than the one under test, a run in which the code under test never executed. Such a test reports health it never measured, which is worse than the gap it was written to close.

Where the specification is written down, **cite it**: the behavior `Document.md` promises, the contract a doc comment states, the invariant an assertion declares, the issue a fix closes, what the commit messages of the change under review say it is for. A proposal that traces to one of those is pinning a promise, and it is the kind worth landing.

Where it is not written down anywhere, the honest answer is usually that **the project has not decided**. The output the code gives today is then one acceptable answer among several, and a test would quietly promote it to the required one — imposing a rule on the language or its public API, which is the author's decision. Propose that as a question: the input, the answer the code gives now, and what would have to be decided before a test can pin it.

### Discipline

- **Write the test, and leave the tree as you found it.** The body belongs in the report, so that one place decides what the project takes on, and so that a proposal cannot slip into the commit that captures the change under review.
- **Run each proposal both ways.** Add it to its file for the run: it has to pass on the code as it stands, and fail under the narrowest mutation of the implementation that breaks what it pins — a mutation whose blast radius is the whole program says nothing about this test. Quote both runs in the report, with the mutation as a diff. Then restore every file you touched, and check `git status --porcelain` is what it was when you started. The orchestrator reads these runs instead of repeating them.
- **Propose no test you cannot trace to a specification.** See *Judging a proposed test*; a proposal must name what it pins and where that requirement comes from.
- **Tie each gap to a concrete case.** Name the specific input / branch / boundary left uncovered and where in the diff it lives — not "add more tests."
- **Weigh against what's already there.** Read the tests the diff adds or touches first; a case an existing test already covers is not a gap.
- **One behavior per test, unless the cases share a failure.** Fold several inputs into one test when they share a setup and would break for the same reason; split them when the failure ought to say which case broke.

### Report

- **Proposed tests**: per gap — the untested case (a concrete input or branch), where the behavior lives in the diff, the kind of test the project convention calls for (a Fix compile-and-run test, a `fix` integration test, or a Rust unit test), the **test body** and the file it belongs in, the specification it pins and where that requirement is stated, the mutation that breaks it, and the two runs: green on the code as it stands, red under the mutation.
- **Flagged for review**: the gaps where the correct behavior is undecided — the input, the answer the code gives today, and the decision that would have to be made first.
- If coverage is adequate, say so in one line.

---

## Aspect: code-quality

Walk the Rust code changed against the base ref, check it against the conventions below, apply the safe fixes inline, and surface the riskier ones for the user to decide.

### Out of Scope

- Comments → handled by the `comment-style` aspect.
- Import paths and wildcard imports → handled by the `shorten-qualifiers` aspect.
- Formatting → the orchestrator runs `cargo fmt` in a final step; don't reformat here.
- Major redesigns / architectural changes → flag for the user, do not perform.

### Conventions

#### DRY: don't repeat logic; reuse existing utilities

If the diff introduces logic that already exists elsewhere in the project, replace the duplicate with a call to the existing helper.

This project is a compiler bundled with a sizable toolchain — LSP server, package manager, documentation generator, build runner. That breadth alone makes it overwhelmingly likely that "generic" supporting logic — file/path handling, name and span arithmetic, source-text scanning, dependency graph traversal, version comparison, manifest parsing, AST/type walks, identifier formatting, and so on — is already implemented somewhere in `src/`. Before writing such logic, **reason from the project's feature set first**: ask "is this the kind of helper a compiler / LSP / package manager / doc generator would plausibly already have?" When the answer is yes (it usually is), search the entire `src/` tree to confirm before adding a new one. Search the whole tree rather than the files around the new code — helpers cross subsystem boundaries freely, and a routine written for one feature is often exactly what another wants.

If your reasoning suggested the helper should exist but the search comes up empty, **add it where it ought to live, not where you happen to need it.** For example, if the diff inlines `s.start <= pos && pos <= s.end` for a `Span`, and you were expecting `Span` to expose an `includes` (or similarly named) method, add the method on `Span` rather than leaving the arithmetic at the call site. The very reasoning that made you go looking — "this is the kind of thing `Span` would expose" — applies just as strongly to *placing* the new helper as to *finding* an existing one. Inlining at the use site forfeits the benefit and guarantees the next caller will re-derive the same expression.

**Apply** when an existing helper is a near-identical match, or when no helper exists but its proper home is unambiguous (a method on the obvious receiver type, a constructor on the obvious factory, etc.).
**Report only** when an existing version diverges enough that merging would change behavior, or when no helper exists and the right home is a judgment call.

#### Extract a function on the second copy

This convention is specifically about **function extraction** (関数化), not about introducing traits, generics, or other heavier abstractions.

When the diff contains two or more blocks of code with the same intent — same shape, same purpose, differing only in variable names or values — extract a shared function. The threshold is **two, not three**: don't wait for a third copy to appear, because two copies will already start drifting apart.

**Apply**: Two near-identical blocks with the same intent → extract a function, replace both call sites.

#### Single responsibility per function

A function should do one thing at one level of abstraction. Watch for functions that mix:
- I/O and pure computation.
- Parsing and validation.
- Building data and rendering it.

**Apply** when the split is mechanical (a long function with a clear seam, no shared mutable state across the seam).
**Report only** when the split would require redesigning callers.

#### Don't add defensive code inside the trust boundary

CLAUDE.md is explicit: validate at boundaries (user input, external APIs, file I/O), trust internal calls. Reject:
- `unwrap_or_default()` / `if let Some` guards on values the caller statically guarantees.
- `Result` propagation on paths that cannot fail.
- Re-validation of arguments already checked upstream.

**Apply**: remove the defensive branch.
**Keep** the guard only when it documents a real precondition the type system can't express — and in that case leave a one-line comment naming the invariant.

#### Don't let a fallback silently handle a case the author calls impossible — fail loud

A catch-all or fallback that absorbs a case the author believes cannot occur — `_ => self.clone()`, `unwrap_or(default)`, a silent clamp, "return the left side" at a merge, an early `return` on a "shouldn't happen" shape — trades a loud failure for a silent wrong answer. If the case truly is impossible, the fallback is dead code lending false confidence. If a bug elsewhere ever makes it reachable, the fallback *swallows that bug*: execution continues with a plausible-but-wrong value instead of stopping where the invariant broke. In correctness-critical code — an analysis feeding codegen, a type checker, an optimizer — that wrong value becomes a miscompile surfacing far from its cause.

This comes in two shapes. The **easy-to-spot** one is a comment asserting the invariant right next to a fallback that contradicts it — "both sides have the same type, so this can't arise — fall back to the left", "shapes never mismatch — keep the function total": the comment says the branch is unreachable, the code quietly handles it anyway, so one of the two is wrong. The **more common and more dangerous** one carries *no* comment at all — a bare `_ => default`, an `unwrap_or(0)`, a `.get(i).copied().unwrap_or(...)` — where the author never flagged the assumption. A missing comment is not reassurance; it usually means the reachability was never even considered. So do not scan only for contradicting comments: treat **every** catch-all and silent default as a question — *which concrete case does this absorb, and can it actually occur?*

```rust
// Both are suspect. The first at least announces its assumption; the second hides it entirely.
match (self, other) {
    (Foo(a), Foo(b)) => Foo(a.merge(b)),
    // Mismatched shapes never arise from a well-typed program.
    _ => self.clone(),
}
let elem = arr.get(i).copied().unwrap_or(0);   // is `i` out of range ever a real case, or a bug?
```

The default in the **conservative / safe direction** is the one that slips through most often, because it reads as obviously harmless — an analysis defaulting to "assume shared" (`Dynamic`), a predicate to `false`, an ownership to `Borrow`, a lookup to an empty set. It is *not* harmless when the absorbed case is unreachable: the safe default still hides a logic bug at the point the invariant broke, and "safe today" is one refactor away from "unsafe tomorrow". **Reachability, not the safeness of the default, decides.** An unreachable case must fail loud however conservative its fallback looks; "it errs on the safe side" is not a reason to keep it. Do not let a `map_or(SAFE, …)` / `unwrap_or(SAFE)` pass just because `SAFE` could not itself miscompile.

**Apply**: replace the fallback with `unreachable!("… {:?} vs {:?}", a, b)` (or `panic!` / `assert!`) so a violated invariant fails at its origin with the offending values in the message. Crucially, **verify that the absorbed case really is impossible rather than trusting it** — exercise the code, or temporarily make the arm panic and run the suite. The case is often actually reachable; when the arm fires, you have found a real bug (this is one of the higher-yield checks — a swallowed case is exactly where latent bugs hide). Fix the upstream cause, and *then* the arm is genuinely unreachable.
**Keep** the fallback only when the case turns out to be a **supported input** the caller legitimately reaches — and then document the concrete scenario, not a vague "just in case".
**Report only** when converting to a hard failure could crash on inputs you cannot prove absent — flag it for the author to confirm the invariant.

**Catch the refactor regression.** When a hunk *rewrites* an existing function, compare it against the version it replaced — not only against the review base. A refactor that relaxes a prior `assert!` / `unreachable!` / `panic!` into a silent default (a representation change that "simplifies" a fail-loud arm back into a `map_or(default)`) reintroduces a swallowed case, and that is as much a defect as writing one fresh. Read the pre-refactor body (`git show <base>:<file>` for the symbol) whenever a rewritten function now returns a default where it used to abort.

**Scope for this convention: the whole touched file, not just the diff hunks.** Fallbacks accrete over time and refactors relocate them, so a hunk-only view routinely hides them (a swallowed case three functions away from the change is still the bug that bites). This is the one code-quality convention whose search reaches past the hunks: scan every function of each file the diff touches, apply the fix inside the hunks, and report what you find outside them as findings. For a correctness-critical subsystem (an analysis feeding codegen, a type checker, an optimizer), a periodic dedicated sweep of the whole subsystem — every `_ => …`, `unwrap_or`, `map_or`, `.get(…).unwrap_or…` — catches still more than any diff-triggered pass.

#### State the invariants the code leans on with an assertion

The convention above removes a silent *handler* for a case that cannot arise. This one covers the other half: code that leans on a condition nothing states — a collection that must be non-empty, two sequences that must be the same length, a key the map is expected to already hold, an index within a bound computed somewhere else, a field that must be filled by the time this runs. The condition is load-bearing and the code never says so, so a violation shows up later as a wrong value rather than at the line whose assumption broke.

An assertion is not defensive code, so this convention does not compete with *Don't add defensive code inside the trust boundary*. Defensive code absorbs a bad value and continues; an assertion refuses to continue. Trusting an internal caller means declining to *handle* their mistake — writing the invariant down is how that trust is stated.

The cost of the check decides its form:

- **Cheap check** — a comparison, a length equality, a `contains_key`, anything negligible beside the work it guards. Assert it unconditionally with `assert!` / `assert_eq!`, and put the offending values in the message.
- **Expensive check** — a scan of the whole structure, a re-derivation of the result, a traversal proportional to (or worse than) the work being guarded. Gate it on compiler development mode: `if config.develop_mode { assert!(…) }`. The unit tests build their `Configuration` in development mode, so the check runs where it earns its cost, and a user's build pays nothing for it.

```rust
// Cheap: state it outright.
assert_eq!(params.len(), args.len(), "arity mismatch: {:?} vs {:?}", params, args);

// Expensive: the whole-graph walk runs for compiler development only.
if config.develop_mode {
    assert!(graph.is_acyclic(), "dependency graph gained a cycle at {}", node);
}
```

**Never `debug_assert!`.** This project runs its tests in release (`cargo test --release`), where `debug_assert!` compiles to nothing — the assertion would be absent from exactly the runs meant to exercise it. Cheap checks use `assert!`; expensive ones use the `develop_mode` gate.

**Assert internal invariants; report user errors.** A condition that a malformed source file, a broken manifest, or an unusual-but-legal user program can violate is input validation, and it belongs in the diagnostic path as an error — asserting it turns a bad user program into a compiler crash. Decide which side of the trust boundary the condition sits on before writing the assertion.

Assert where the invariant is **established**, so a violation stops at its origin. When the establishing site is far from the code that depends on it, assert at the entry of the dependent code instead, and let the message name what was expected.

**Apply** when the check is cheap, the expression is local to the code at hand, and the invariant is plainly the one the new code leans on.
**Report only** when the check needs a `Configuration` the function does not carry — threading one in for an assertion is a design call — or when you cannot rule out that user input reaches the condition.

#### Remove dead and half-finished code

Delete:
- Functions / structs / enums introduced by the diff with no callers anywhere (`grep` to confirm).
- Commented-out code.
- `_unused` parameters left as a "will use later" placeholder.
- `todo!()` / `unimplemented!()` branches the diff doesn't actually exercise.

After deletion, run `cargo check` — the build will surface anything you misjudged as dead.

#### Avoid obvious quadratic / repeated-allocation patterns

Catch *only* clear, unbounded cases — not micro-optimizations:
- `Vec::contains` inside a loop over the same `Vec` → use a `Set`.
- `format!("{}{}", a, b)` inside a tight loop → `push_str` / `write!` against one buffer.
- Repeated `clone()` of large data when a borrow would do.

**Apply** when the inputs are clearly unbounded (collections of unknown size, iterators over user data).
**Skip** when the upper bound is small and fixed (e.g., iterating over a 4-variant enum).

#### Narrow the scope of mutable state

Every `let mut` and every public field expands the surface a reader must hold in their head. Prefer:
- Pushing the mutation into a `let x = { let mut tmp = ...; ...; tmp };` block so the binding is immutable outside.
- Returning a built value rather than taking an `&mut` out-parameter.
- Marking fields private when the diff doesn't need them public.

**Apply** for trivial scope tightening.
**Report only** when narrowing scope would touch multiple call sites.

#### Avoid shotgun-surgery coupling; annotate it when unavoidable

If a future change to one location will silently force a change at a distant location — different file, different module, different crate — that is a maintenance trap. The next editor will fix one side and ship the bug.

Examples:
- A constant duplicated in two modules.
- A struct's field order matched by a hand-written serializer elsewhere.
- An enum variant assumed by a **non-exhaustive** `match` (one with `_ =>`) or a `matches!` / `if let` listing only some variants, in another file. An *exhaustive* `match` is *not* a coupling problem — the compiler forces the consumer to handle every new variant. The trap is specifically the non-exhaustive case, where adding a variant compiles fine but silently falls through to the catch-all or the `false` branch. Example:
  ```rust
  // producer: ast/types.rs
  enum TyKind { Var, App, Fun }   // adding `Lit` here…

  // consumer: typecheck/unify.rs
  fn complexity(t: &TyKind) -> usize {
      match t {
          TyKind::Var => 1, TyKind::App => 3, TyKind::Fun => 4,
          _ => 0,                  // …silently makes Lit's complexity 0
      }
  }
  ```
- A `pub` function name referenced as a string in tests / config / generated code.

**Apply**: where possible, collapse to one source of truth — a single `const`, a `From`/`Into`, a derive macro, an exhaustive `match` that the compiler will force you to update.
**If unavoidable**: add a one-line comment at *both* sites pointing to the other, e.g. `// must stay in sync with foo::BAR` and `// must stay in sync with bar::FOO`. The pair of comments is the load-bearing artifact, not the choice of words.

#### Struct fields must be non-redundant and on-role

Two failure modes to catch:

**(a) Redundant fields.** A field whose value is a pure function of other fields in the same struct should not be stored. Example:

```rust
// Wrong — keys is just data.keys().
struct Index {
    keys: Set<Symbol>,
    data: Map<Symbol, Entry>,
}
```

The second copy can drift out of sync with the first, and the type system cannot enforce the invariant. Replace with a method:

```rust
struct Index {
    data: Map<Symbol, Entry>,
}
impl Index {
    fn keys(&self) -> impl Iterator<Item = &Symbol> { self.data.keys() }
}
```

**(b) Off-role fields.** Only fields that match the struct's stated role belong in it. Don't graft unrelated bookkeeping onto a struct just because it happens to be in scope at the call site (e.g., a "parser state" struct gaining a `last_error_message_for_ui: Option<String>` field). Either pass the value through as a function argument, return it from the call, or put it in a struct whose role it actually matches.

**Apply** for (a): delete the redundant field, add a method that derives it, update reads.
**Apply** for (b) only when the field has one or two readers and the right home is obvious. Otherwise flag — picking the new home may require user judgment.

**Exception** for (a): if the derivation is genuinely hot and profiling justifies caching, the cached field is allowed — but add a comment naming the invariant (e.g., `// invariant: keys == data.keys(); cached because the lookup is on the hot path`).

#### Fix root causes, not symptoms

When the diff fixes a bug, a test failure, or a panic, check whether the change addresses the underlying cause or just suppresses the visible failure. Ad-hoc symptom patches tend to leave the broken invariant in place — the same root issue resurfaces elsewhere later, often in a harder-to-diagnose form.

Smells to look for:

- A `try` / `catch`, `if let Ok`, `unwrap_or`, or error swallow added around the line that was failing, without an explanation of *why* the error is benign here.
- A special-case branch for the exact input that was failing (`if name == "foo" { return ... }`), with no statement of what makes that input categorically different.
- A magic constant nudged until tests pass (timeout raised, threshold lowered, retry count increased) without a derivation of why the new value is correct.
- A guard that prevents the bad state from being *observed* but leaves the bad state itself constructible (e.g., a getter that returns a default when an invariant is violated, instead of preventing the violation upstream).
- An "early return on weird input" added at the top of a function whose real bug is that it built the weird input two frames up the stack.
- Data being post-processed to repair what an earlier step produced wrong (e.g., trimming a stray character that the parser shouldn't have emitted).
- Comments that admit the workaround nature of the change: `// HACK`, `// workaround for X`, `// TODO: figure out why this happens`, `// not sure why but this fixes it`.

The litmus test: can the diff author state, in one sentence, what invariant was being violated and where? If the answer is "the test was failing and this makes it pass," the fix is treating a symptom.

**Apply** when the root cause is visible inside the diff's surrounding code and the patch can be moved to the right place mechanically — e.g., the workaround sits at the call site but the bug is plainly in the callee a few lines above; or a swallowed error has an obvious upstream check that should have prevented it.

**Flag** when fixing the root cause would require changes outside the diff's scope, or design judgment the reviewer doesn't have. In the report, name the symptom, name the suspected root cause, and say why the current patch only treats the symptom — don't silently accept it.

**Exception**: a workaround for a confirmed external bug (upstream library, OS, hardware) is legitimate. Require a comment that names the external issue (link, version, ticket) and the condition for removing the workaround.

#### Use the project's canonical types over their standard-library counterparts

Where the project provides its own version of a common type, use it instead of the standard-library one. These are mechanical substitutions, not stylistic preferences — they exist so that the rest of the codebase can rely on a single consistent type.

- Use `Set` / `Map` from `crate::misc`, not `std::collections::HashSet` / `std::collections::HashMap`.

**Apply** unconditionally.

#### Extract named steps for readability

The DRY and function-extraction conventions catch *duplication* (same code in two places). This one catches *cohesion*: a block of code that is conceptually one named step embedded inside a larger function, even though it only appears once. Extracting it into a helper lets the caller read as a sequence of named steps and keeps a single abstraction level per function.

The risk this rule has to actively avoid is **function fragmentation** — chopping every 3-line block into its own helper so the reader has to chase a chain of one-line functions to follow the flow. The mechanical gates below exist to ban that outcome.

**Apply** when *all* of the following hold:

- The block is at least **5 statements** long, and is self-contained — no shared mutable state with the surrounding code aside from clearly enumerable inputs/outputs (no taking arbitrary local borrows out of a partly-built data structure mid-construction).
- You can name what the block *produces* in 2–4 words, describing the WHAT (e.g. `parse_constraints`, `inject_abs_path_implicit_imports`), not the WHERE or HOW (`step_one`, `do_the_loop`, `helper_for_main`).
- The block has **≤3 inputs** (parameters / closed-over values) and **≤1 conceptual output** (return value, or mutation of one named receiver). A long parameter list signals the block isn't actually cohesive.
- The block doesn't have to interleave with surrounding code via `?` propagation in a way that the extracted version can't preserve. (A pure-Rust extraction has to keep error behavior identical.)

**Skip** when:

- The block is short enough that naming it is more overhead than reading it.
- The only name you can come up with restates the function name plus a number (`process_step_1`, `helper_part_2`, `do_remaining_work`). The missing intuitive name usually means the surrounding function's seam is in the wrong place — flag for redesign rather than carve out filler.
- The block reads naturally as part of its surrounding flow (e.g., the loop body of a top-level `for` whose entire purpose is that loop).
- Extraction would force passing 4+ parameters or returning a tuple of more than 2 unrelated values.

**Flag instead of applying** when extraction looks beneficial but you can't satisfy all the Apply conditions — especially when a good name doesn't come to mind. Surface the location and your proposed name in the report; let the author decide whether the seam belongs there.

#### Place each item in the namespace that fits its role

Where a value, function, or method *lives* is part of its interface. An item filed under the wrong module — or left as a free function when it is really an operation of one type — sends the reader looking in the wrong place and invites the next duplicate, because the natural home looked empty. This is the code analogue of *Struct fields must be non-redundant and on-role*: that convention keeps a value in the struct whose role it matches; this one keeps an item in the module or on the type whose role it matches.

Placements to correct:

- **A free function that is really an operation of one type.** If a function takes some `T` as its primary argument and reads as something `T` *does* (or produces a `T` from nothing else), it belongs as a method or associated function on `T`, not as a loose function in an unrelated module — the same reasoning the DRY convention applies when *adding* a helper, here applied to one the diff has already placed.
- **An item filed in a module about a different concern.** A function whose name and behavior are about subsystem B, sitting in subsystem A's file because that is where it was first needed.

The litmus test: reading only the item's name and what it does, would someone new to the project look for it where it currently lives? If they would look on a type or in a module elsewhere, that elsewhere is its home.

This convention is distinct from `shorten-qualifiers`, which fixes how an item is *imported*, not where it is *defined*. It triggers on items the diff **adds or moves**; a pre-existing item the diff merely references is out of scope. Relocating an item necessarily edits its definition, its call sites, and the destination module's imports — those edits are the mechanical consequence of the move and are in scope even where they fall outside the original diff hunk.

**Apply** when the right home is clear and the move is mechanical: relocate the definition, update the call sites and imports, run `cargo check`, and prefer performing the move over deferring it.
**Report only** when choosing the home is a genuine design call, when the move would cross a crate or visibility boundary that needs judgment, or when the call sites ripple widely enough that the author should decide. Name the item, its current home, the home you would give it, and why.

#### Split an overgrown file at a natural seam

When the diff has grown a file to the point that it now spans several distinct concerns — different groups of types, or unrelated passes / utilities that merely share a file — and it has become large enough to be hard to navigate, flag it for splitting. **Report only**: moving code into new modules changes module paths, imports, and visibility across call sites, which is more than a hunk-local edit. Name the file and the seam; the orchestrator makes the move afterwards, against the whole suite.

Split at a **natural seam**, never at an arbitrary line count: a cohesive group of related types and their methods, a self-contained submodule (a parser, a formatter, one compiler pass), or a cluster that shares a concern. Aim for files that each carry one responsibility — not two halves of one responsibility sawn apart at the midpoint.

In the report, name the file, say why it has become unwieldy, and describe the natural seam(s) to split along (e.g. "move the `Span` / `SourcePos` types and their impls into a `span` submodule"). Don't perform the split.

**Skip** when the file is long but genuinely one cohesive unit, or when the diff only touched a small part of an already-long file — flagging a split on a file the diff barely changed is out of scope, since that length is pre-existing.

#### No ad-hoc / hacky mechanisms

The root-cause-vs-symptom convention catches the *symptom-patch* flavor of ad-hoc code, but only in a diff that fixes a bug. This one is broader and un-gated: it asks of **any** changed code — feature work included — whether the mechanism it uses is sound, or whether it *works by coincidence* and will break the moment an unstated assumption shifts.

Smells to look for:

- **Bypassing a safe API with an unsafe or lower-level trick** where the safe path exists — e.g. a `transmute` or raw pointer cast to reinterpret a value that a proper conversion, enum, or trait method already handles.
- **Parsing a tool's human-readable output instead of using its API** — scraping `--emit` text, log lines, or `Debug` output to recover data the producer can hand over structurally (an accessor, a typed return, a callback).
- **Depending on a coincidence or on another component's bug** — relying on an incidental iteration order, a hash-map layout, a whitespace quirk, a filename sort, or a known-wrong behavior of a library/tool that *happens to* give the right answer today.
- **Manipulating structured data as a string** — regex / `replace` / `split` surgery on source text, JSON, or an identifier where the structured representation (an AST node, a parsed value, a builder) is available.
- **A hardcoded value or branch encoding an assumption the code never checks** — a fixed array size, a magic offset, or a `match` arm that silently assumes the only cases seen so far.

The litmus test: *would this still be correct if the thing it silently assumes changed — a reordering, a reformat, a new variant, an upstream fix?* If the honest answer is "no, but that won't happen," the mechanism is a hack.

**Report only — never auto-fix.** Replacing a hack with the sound mechanism is a design change that usually needs judgment the reviewer lacks, and the user wants to weigh in on hacky mechanisms directly. In the report, name the hack, name the sound alternative you'd expect (the safe API, the structural accessor, the invariant to enforce), and state the assumption it rides on.

**Exception**: a deliberate workaround for a confirmed external limitation (an upstream bug, a missing API, a platform constraint) is legitimate when a comment names the limitation and the condition for removing the workaround.

### Procedure

1. Run `git diff <base>` to find changed files and hunks.
2. For each changed `.rs` file, walk the diff hunks and check each convention against the added/modified code.
3. For each violation:
   - Identify which convention it violates.
   - If it falls in "Apply": make the edit with `Edit`.
   - If it falls in "Report only": collect it for the final report; do not edit.
4. Run `cargo check` after edits. On failure, revert the offending edit and reclassify it as a flagged item.
5. Report:
   - **Applied edits**: file, convention (by title), one-line summary per change.
   - **Flagged for review**: file, convention (by title), what you saw and why you didn't auto-fix.

### Scope Discipline

- **Edit inside the hunks; report the rest.** A convention the rest of a touched file violates is a finding, not an edit. One convention reads further on purpose: *Don't let a fallback silently handle a case the author calls impossible* scans the whole of each touched file, per its own scope note — a swallowed case is a bug wherever it sits.
- **Do not redesign.** If the right fix is "extract a new module" or "rewrite this pipeline," report it; don't do it. The orchestrator settles what the suite can judge, the module split among it.
- **One convention at a time per hunk.** If a hunk hits multiple conventions, apply the smallest fix that satisfies one, then re-check before moving on.

---

## Aspect: naming

A name is the one piece of documentation every reader is guaranteed to read. A misleading name costs more than a missing comment: the reader trusts it, builds a wrong model of the code, and whatever gets written on top of that model inherits the mistake. This aspect reads the names the diff introduces and asks whether each lets the reader predict what the thing is.

It works in two modes, split by how far a rename reaches:

- **Item names** — modules, types, traits, trait methods, functions, methods, struct fields, enum variants, constants, and top-level Fix declarations. **Report only**: a rename here changes an interface and ripples across call sites, other crates, and Fix programs, so the author decides.
- **Local names** — `let` bindings, `for` / `while let` binders, `match` arm binders, closure parameters, and function parameters. **Apply**: their scope is one function body, so the rename is mechanical and self-contained.

### What to check

One question: **can the reader predict the contents from the name?** Read the name, fix the expectation it creates, then read the body and check whether the expectation held. `result`, `tmp`, `step2_output` create no expectation — they name the slot the value sits in. `timeout` on a bare integer creates one with the unit guessed. A `check_ty` that now also mutates the environment creates a confident and wrong one, which is the costliest of the three.

The rest is calibration that question alone does not supply:

- **Read the pre-diff version of a rewritten item** (`git show <base>:<file>`) before judging its name. A name that survived a behavior change is the most common wrong name in a diff.
- **The project's word wins.** A name can be clear on its own and still be wrong: `origin_info` beside an established `provenance`, or `prev` / `next` in a file that says `old` / `new`, makes the reader learn two words for one thing. `grep` the concept before choosing.
- **Abbreviations are calibrated per project.** `ty`, `expr`, `idx`, `arg`, `ptr` are established here and read fine; a fresh `cfgm`, `rslv`, `ntc` costs the reader a decoding step.
- **Grammar follows the role.** Functions and methods read as verb phrases (`resolve_symbol`); `bool`-returning predicates start with `is_` / `has_` / `can_`; conversions follow the Rust convention — `as_` for a cheap borrowing view, `to_` for a non-consuming conversion, `into_` for a consuming one. Types, modules, and fields read as noun phrases; a trait names a capability or a role.
- **A negated boolean stacks into double negatives at the use site.** `not_ready`, `disable_check` become `ready`, `check_enabled`.
- **Length scales with scope.** In a three-line scope the surrounding lines supply the picture, so `i`, `ty`, `n` carry it; a binding live across eighty lines, or an exported item, has to supply it alone. A long descriptive name inside a tight loop is noise.
- **No good name is a design signal.** For an item it usually means two jobs, or a seam in the wrong place. Report it as a finding naming the two jobs, instead of settling for `process_step_2`.

### Discipline

- **Item names stay report-only.** A rename there is a project-vocabulary decision that ripples across the repository, so it belongs to the author whether the item sits in a hunk or elsewhere in the file.
- **Local names in the hunks are renamed in place.** Rename the local bindings the diff introduces or gives new meaning. A misleading local elsewhere in the file is left as it is.
- **A synonym is not an improvement.** Rename when the current name misleads, hides the meaning, or breaks the project's vocabulary. Renaming for taste costs review attention and muddies `git blame`.
- **Check a proposed term against the codebase.** `grep` the candidate and the concept first — the right name is usually the one the project already uses.
- **Parameter renames carry two obligations**: a parameter of a trait `impl` method keeps the name its trait declaration uses, and any `# Arguments` entry or doc-comment mention of the parameter is updated with it.
- **Run `cargo check` after renames.**

### Procedure

1. Run `git diff <base>` to find changed files and hunks. Rust sources (`.rs`) and Fix sources (`.fix`, including Fix source strings embedded in tests) are in scope.
2. Collect the names the diff introduces: item declarations and local bindings inside the hunks. For an item the diff rewrites, read its pre-diff version as well.
3. Judge each name against *What to check*.
4. For a local name that fails: rename it with `Edit` at every occurrence in its scope. For an item name that fails: collect it as a finding and leave the code alone.
5. Run `cargo check`.
6. Report:
   - **Applied renames**: file, `old` -> `new`, one line on what the old name hid.
   - **Flagged for review**: file, item, current name, proposed name, and what the current name misleads the reader about. When no good name is available, say what the item does that resists naming.
   - If the names read well, say so in one line.

---

## Aspect: shorten-qualifiers

Three related cleanups for Rust import style:

1. **Shorten qualified paths** — replace `crate::foo::bar::Baz` with `Baz` plus a `use` import, as far as the short name still identifies what it names (see *Keep the qualifier that carries the meaning*).
2. **Eliminate wildcard imports** — replace `use foo::*;` with an explicit list of the names actually used.
3. **Collapse the use block** — remove blank lines between `use` statements at the top of the file. The project convention is one contiguous block; sectioning (std vs external vs crate, as `rust-analyzer` likes to do) is not meaningful here.

The project convention is *explicit imports, no wildcards, no section breaks*. All three cleanups serve that convention.

### Procedure

1. **Collect changed files**: Run `git diff --name-only <base>` to find affected files.

2. **Identify the targets**: For each affected file, look at the diff hunks, plus the file's top-of-file `use` block, which the hunks' imports join. Look for:
   - **Wildcard imports**: `use module::*;` (and grouped variants like `use module::{*}`).
   - **Qualified paths**: `crate::module::Ident`, `crate::module::{A, B}`, `module::submodule::Ident`. Paths used as types, function calls, trait bounds, or in expressions.
   - **Blank lines inside the top-of-file `use` block**: any empty line between two `use` statements at the start of the file. These are typically `rust-analyzer`-inserted section breaks (std / external crates / `crate` / `super`) that the project does not want.

3. **Read each file's existing imports**: For each affected file, read the `use` block at the top to know what is already imported.

4. **Plan replacements**:
   - **For each wildcard import** `use foo::*;`: list every identifier from `foo` actually referenced in the file, and rewrite the import as `use foo::{A, B, C};` (or merge into an existing line if one already imports from `foo`).
   - **For each qualified path**:
     - Determine the short name (last segment, e.g., `Baz` from `crate::foo::bar::Baz`).
     - Apply the litmus test in *Keep the qualifier that carries the meaning*. When the module segment is what identifies the item, import that module and leave the call written as `module::item`.
     - Check if the short name conflicts with another import or a different qualified path in the same file.
       - **No conflict**: Add a `use` statement and replace all occurrences with the short name.
       - **Conflict**: Keep the minimal qualification needed to disambiguate (e.g., `bar::Baz` instead of full `crate::foo::bar::Baz`).
     - If an existing `use` already imports from the same module, extend it (e.g., `use crate::foo::{A};` → `use crate::foo::{A, B};`).
   - **For each blank line inside the top-of-file `use` block**: delete it. The block should run from the first `use` line to the last with no empty lines between. Do not reorder the imports — only remove the blanks. The single blank line that separates the entire `use` block from the code below it stays.

5. **Apply edits**: Add/update `use` statements in the import block, following the file's existing style. Replace qualified paths with short names.

6. **Verify**: Build the project (`cargo check`) to confirm no compilation errors. Wildcard removal is the most error-prone step — if some identifier was implicitly pulled in via the wildcard, the build will fail and reveal it; add it to the explicit list.

### Keep the qualifier that carries the meaning

Shortening serves readability, so it stops where readability does. Some last segments are generic — `run`, `new`, `build`, `check`, `parse`, `visit`, `Config`, `Error`, `Builder` — and say only what *kind* of thing the item is, leaving *which* one to the module name. For those, the module segment is the meaning: `foo_opt_path::run()` tells the reader which pass runs, while a bare `run()` at the call site identifies nothing.

The litmus test: reading the call site alone, does the short name identify what is being called? If it does, import it. If the module name is what identifies it, keep one module segment — the one that supplies the meaning — and import the module itself: `use crate::optimize::foo_opt_path;`, then call `foo_opt_path::run()`.

This exception applies to the qualifier that identifies the item. Any remaining leading segments (`crate::optimize::` above) still shorten away.

### Collision Detection

A name collision exists when two different fully-qualified paths resolve to the same short name. For example:
- `crate::ast::types::TypeNode` and `crate::parse::types::TypeNode` both shorten to `TypeNode`.

In this case, keep one as a `use` import and qualify the other minimally, or qualify both if the file uses them equally.

### Edge Cases

- **Re-exports**: If `crate::module` re-exports a type, prefer the shorter re-export path.
- **Already imported**: If the identifier is already imported, just replace the qualified usage; don't add a duplicate import.
- **Inside macro invocations**: Be cautious with paths inside macros; they may require full qualification.
- **Non-`crate` paths**: Also handle `std::`, `serde::`, etc. external crate paths if they appear qualified in code.

---

## Aspect: comment-style

Scan the doc/inline comments touched by the diff — in Rust source, in the prose of hand-written Markdown docs, in the doc comments of Fix source, and in the changelog entries the change adds. Rewrite whatever violates a convention below; the *Every Rust item must have a doc comment* convention is the one that *adds* a missing comment rather than rewriting. Each convention is tagged with where it applies — **[Rust]** for Rust comments only, **[Rust + Markdown]** for prose in both, **[User docs]** for the documents the project publishes to its users, **[Changelog]** for entries in `CHANGELOG.md`.

### Conventions

#### Don't enumerate callers — [Rust]

A doc comment should describe *what the thing is and how it behaves*, not *who calls it*. Lists like "used by handlers X, Y, Z", "the three callers share this result", or "called from foo() and bar()" rot fast — every new caller is a missed comment edit, and stale lists are worse than none.

**Rewrite**: drop the caller list. Let callers be discoverable by `grep` / IDE.

#### Don't enumerate None / error cases — [Rust]

For functions returning `Option<T>` or `Result<T, E>`, omit a trailing "Returns `None` when X, Y, Z" paragraph that lists routine failure cases. The return type already advertises that the call can fail; routine cases (input not found, position out of range, name not bound) aren't surprising.

**Keep** such notes only when a particular failure mode is *genuinely surprising* — a fail-fast condition the caller must guard against, an invariant the type signature can't express, or behavior diverging from what a reader would reasonably guess.

#### Describe inputs/outputs, not internal helpers — [Rust]

A comment should be readable without prior knowledge of internal helpers or sibling functions. If the comment says "projects X's `internal_helper` into Y" or "wraps `private_thing`", rewrite it to describe the inputs and outputs directly.

#### Don't narrate history / how-we-got-here — [Rust + Markdown]

Comments are read by people coming to the code fresh. They want to know *what the code does and why it works the way it does* — not the path that led the author here, and not a justification for the choice against alternatives the reader never saw. AI-written comments often slip in narratives like "originally we did X, but switched to Y", "now uses the new helper", "refactored from the old approach", "previously this returned a Map", or defensive asides excusing why this was done rather than that — these belong in commit messages and PR descriptions, not in the source.

**The litmus test** — apply it to every touched comment: *would this sentence be written if the prior conversation, the deliberation, and the previous version of the code did not exist?* A sentence that only makes sense as a reaction to that history fails; cut it.

**Rewrite**: drop the historical narrative. State the current behavior on its own terms.

**Keep** a "why" reference to history *only* when the implementation departs from what a reader would naturally expect, and the past explains the departure — e.g., "walks the list twice, since a single pass reordered the effects (#1234)" or "the obvious recursion is unrolled to avoid stack overflow on deeply nested input." The test: would a fresh reader, seeing the code, be surprised by the choice and benefit from knowing why?

**A changelog entry is outside this convention.** It records a change, so what the program did before is part of what it says; the **[Changelog]** conventions decide what it carries.

#### The project's own text is in English — [Rust + Markdown]

The Rust source comments, `std.fix`'s doc comments, and the documents the project publishes to its users are written in English, so a comment or a paragraph in another language is a style violation. The exception is a document that exists as a translation, such as `Document-ja.md`, which is written in the language it translates into.

This convention covers the text the project ships. Writing addressed to the people working on the change — a dev doc under `dev-docs/`, a pull request body, an issue — is in the language of the people who read it, and this convention does not reach it. The `devdoc` skill governs a dev doc's writing.

Write that English plainly. A reader of this project need not be a native speaker, and a long sentence, a rare word where a common one fits, or a clause folded inside another costs them more than it costs a native reader. Short sentences and ordinary words carry the same meaning for less, and they are also what a translator of the document has to work from.

Check that what is written is concise, plain and natural English, and that it leaves out what only someone working on the compiler needs.

**Rewrite** each sentence that fails the check, in place: translate the comment into clear English while preserving its meaning; say a long or ornate sentence plainly; cut the words that carry nothing; drop what only someone working on the compiler needs. This aspect makes the edit itself, in whichever mode it is running.

#### Every Rust item must have a doc comment — [Rust]

The other conventions here mostly *rewrite* existing comments; this one *adds* the missing ones and governs what each should contain.

Every Rust item — `struct`, `enum`, `union`, their fields and variants, `trait`, trait method, free function, and `impl`-block method — must carry a `///` doc comment. **This applies to both `pub` and private items.**

A method in a trait `impl` block is the exception: the trait's declaration of the method carries its doc comment, and each implementation would repeat it. An implementation states what is particular to it — why this type answers as it does — in comments inside its body.

The test for what a comment should contain, in one line: **leave out what the name and signature already make obvious, and put in the meaning they leave unsaid that a reader of this item would want to know.** Each rule below is that one test applied to a specific part of the comment.

Function comment shape. Aim the comment so that the name, the signature and the example carry the behavior between them: a reader who stops after those three has what the function does. What follows is for the reader who wants more than that — the meaning a name leaves unsaid, the case that would surprise — so keep each section to that, and stopping early stays the normal way to read it.

- The first line describes what the function does. Don't restate the name (e.g., don't write `/// Adds two numbers.` for `fn add`).
- Add a `# Arguments` section *only* for arguments whose role isn't self-evident from the function's purpose — those that prompt the reader to ask "why is this argument needed?" Skip arguments whose role is obvious from name and type. When you do add an entry, state the argument's *meaning* — the part its name and type leave unsaid, such as units, indexing base and bounds, frame of reference, or which of two same-typed values (`from` / `to`) this is — not a restatement of the name. Format:
  ```rust
  /// Resolves the symbol at the given position.
  ///
  /// # Arguments
  /// * `prefer_definition` — when true, jump through re-exports to the original definition; when false, stop at the name the position refers to.
  ```
  A bare restatement adds nothing: `the position` for `pos` says only what the name already says, where `0-indexed byte offset into the source string` states the meaning.
- Add a `# Returns` section only when the return value needs explanation beyond the type — and then say what the value *means*, such as what a `None`, an empty collection, or a particular variant signifies here. Keep this to the surprising cases; the *Don't enumerate None / error cases* convention still suppresses routine failures.
- Add an `# Examples` section when one input and the output it produces would carry the reader to the behavior faster than the description does. The description does not have to be incomplete for that to hold: a concrete pair is read at a glance, where a rule has to be applied before it answers anything. So the question is which one the reader gets there on, not whether the prose is sufficient. The gap it closes is usually one of these:
  - a **transformation** leaves open what the output is made of: which parts of the input survive, in what order, and what an empty or repeated part becomes;
  - a **predicate** leaves open where the line falls: the reflexive case, the empty case, and — when two arguments share a type — which of the two the question is about;
  - an **encoding, a generated name, a formatted string** leaves open the shape of the result, which is the whole content of the function;
  - **several rules the reader has to add up**: each is stated on its own, and the answer is what they come to together.

  Choose the input a reader would meet first — the ordinary call rather than a boundary. The example is what carries the behavior for the reader who skips the prose, so it has to show the function doing its usual work. Add a second only where the ordinary one leaves a boundary open: what an empty or repeated part becomes, which side of the line an endpoint falls on.

  Keep it to what a glance holds — a line or two. An example needing a paragraph of setup says the description should carry the behavior instead.
  ```rust
  /// Splits the text at each occurrence of the separator.
  ///
  /// # Examples
  /// `split_all(",", "a,b")` yields `["a", "b"]`, and `split_all(",", "a,,b")` yields `["a", "", "b"]`.

  /// Reports whether the range covers the position.
  ///
  /// # Examples
  /// `covers(0..3, 1)` is `true`, and `covers(0..3, 3)` is `false`.
  ```
  Where the name and the signature already carry the behavior, state the meaning they leave unsaid and stop there: reading or replacing a field, constructing a value, an operation whose content is the effect it performs.

Test comment shape (for `#[test]` functions): the comment must state *what perspective the test exercises* — which behavior, edge case, or invariant it validates — not just "tests `foo`." Example: `/// Verifies that rename across an import boundary updates both the definition and the qualified callsite.`

**Excluded:**
- Pre-existing undocumented items in the same file — this aspect writes docs for the items the diff introduces or whose signature it modifies, and returns the others it notices as cleanup candidates.
- Fix sample programs under `src/tests/test_*/cases/` (these are `.fix` files; this aspect only walks `.rs` anyway).
- Items generated by `derive` macros or build scripts.

**Apply**: when a Rust item appears in the diff hunks (newly added, or its signature line was modified) and has no `///` directly above it, write one in the shape above.
**Flag instead of writing boilerplate.** If you cannot articulate the item's purpose without restating its name, surface it as a flagged item rather than writing filler — the missing description may signal the item itself is redundant or poorly named.

#### The wording conventions of the devdoc skill — [Rust + Markdown]

The *Wording* section of the `devdoc` skill, given below these instructions, holds three conventions for all prose in this repository: *Write in the affirmative*, *Name a thing the way the reader's own code names it*, and *Reference by name, not by line or section number*. Apply them here as conventions of this aspect, each with the rewrite it prescribes.

#### Tell the user how to use the thing, not everything it does — [User docs]

A user document (`Document.md`, `README.md`, the docs under `docs/`, the doc comments of `std.fix` and the files under `src/docs/` they are built from) is read by someone who wants to use a feature correctly. It says what that takes: what to write, what it means, what to avoid, and what goes wrong with the mistakes a user is likely to make. It is not where the specification is recorded; the edge cases of the implementation, the behavior of uses nobody would write, and the rules a user meets only by going out of the way belong in the design document under `dev-docs/`. Every such sentence is one more thing the reader has to read past to find what they came for.

A user document is also a promise. Users rely on whatever it says about how a feature works inside — what a pointer it hands out points to, how a value is wrapped or laid out, which operation the implementation performs — and from then on the implementation cannot change that without breaking them. So the document states what the user can do with a value, and leaves its representation unsaid wherever the user handles the value without looking inside it.

The test, for each sentence the diff adds: **would a user who never reads it write or use the feature wrongly?** A sentence that fails the test describes the implementation rather than the use. A sentence that would let a user do more than the feature offers — look inside a value the feature hands out to be passed around — fails it too: knowing it is not needing it. Shapes it takes:

- the parsing rules behind a syntax the user writes the ordinary way anyway;
- a limitation that only an unusual layout or an unusual use reaches;
- what happens when two features are combined in a way the document never suggests;
- an error case whose diagnostic already tells the user what to do, or which input is rejected;
- the reason behind a rule the user follows anyway;
- the representation behind a value the user only passes around — what a returned pointer points to, whether it can be null, how a value is wrapped or laid out — where correct use needs only what the user may do with the value.

**Rewrite**: remove the sentence. When the removed text is recorded nowhere else — no design document under `dev-docs/` states it — report it instead, so the author can move it there rather than lose it.

#### Write changelog entries for the user, and keep them short — [Changelog]

A changelog entry is read by a Fix programmer working out what an upgrade means for their code, so it says what they can now observe or now have to do. The test, for each sentence: **does a Fix programmer need it to know what changed for their program, or what to do about it?** "It used to do X; it now does Y" passes. "It does Y because the compiler does W inside" fails: a reason that lies in the implementation is the developers' knowledge, and the user follows Y whatever its cause. Two anti-patterns the test catches most often:

**(a) Compiler internals as the subject.** Names of compiler passes, IR stages, compiler modules, worker threads, data structures, and allocation strategies mean nothing to a reader who never opens the compiler's source, and they leave the entry saying nothing about the user's program. Describe the behavior the user sees; bring the mechanism in only where it decides what they do — a flag to pass, a construct to prefer, a workaround they can now drop.
- *Before*: `The FFI_EXPORT name check now runs in the resolver before type checking, so the mangled-name table never sees two entries for one C name.`
- *After*: `Two FFI_EXPORT declarations that give one C name are now reported as an error.`

**(b) Everything the author learned.** One change is one entry, in a sentence or two: what changed, and what the reader does about it. The investigation, the symptoms along the way, and the reasoning behind the design belong in the commit message and the PR.

**Rewrite**: state the observable change, then cut every sentence that fails the test — one that neither describes the change nor tells the reader what to do, and one that explains the change by the compiler's inside.

#### Leave out fixes for bugs that never shipped — [Changelog]

A `### Fixed` entry tells users what is different from the version they are running, so it covers bugs that were present in the previous release. A bug introduced and fixed within the same unreleased cycle was never visible to anyone, and listing it buries the entries that matter.

The test: could a user of the latest release hit this bug? A bug whose cause is another change still sitting under `## [Unreleased]`, or that only reaches a feature this cycle introduces, could not.

**Remove** the entry when the cause traces to unreleased work. **Flag** it when you cannot tell how far back the bug reaches — the author knows that history.

#### Open the entry with the numbers behind it — [Changelog]

An entry states the change in a sentence or two; the numbers are what take a reader from there to where it is written down in full. So the entry opens with the issues the change closes and the pull request that carries it, in ascending order, then a colon.

- *Before*: ``- `fix build` now exits with a failure status when linking fails. …``
- *After*: ``- #151, #184: `fix build` now exits with a failure status when linking fails. …``

**Rewrite**: prepend the numbers the change has. A review runs before the pull request is open, so it covers the issue numbers, and the author adds the pull request's number when the pull request exists. An entry whose change has neither number stays as it is.

### Procedure

1. Run `git diff <base>` to find changed files and the touched line ranges. Four kinds of text are in scope:
   - **Rust source** (`.rs`): all conventions apply.
   - **Hand-written Markdown docs** (`.md`) — e.g. `Document.md`, `README.md`, docs under `docs/`: only the **[Rust + Markdown]** and **[User docs]** conventions apply. **Exclude generated docs** under `std_doc/` (regenerated from source, so a hand edit would be overwritten) **and dev docs** under `dev-docs/` (written for the people working on the change, under the `devdoc` skill's conventions).
   - **Doc comments in Fix source** (`.fix`, `std.fix` above all, whose doc comments become the generated documentation users read): the **[Rust + Markdown]** and **[User docs]** conventions apply, and so does the test *Every Rust item must have a doc comment* gives a doc comment's content — leave out what the name and the type already make obvious, and put in the meaning they leave unsaid. A Fix item carries no duty to have a doc comment, so this kind is rewritten and never added to.
   - **`CHANGELOG.md`**: the **[Rust + Markdown]** conventions other than *Don't narrate history* and the **[Changelog]** conventions apply, within the `## [Unreleased]` section alone. Entries under a released version heading record what that release shipped, so they stay as written.
2. For each changed `.rs` file, examine:
   - (a) comments that appear in the diff hunks (added or modified lines), for the rewriting conventions;
   - (b) Rust items defined or whose signature was modified in the diff hunks, for the *Every Rust item must have a doc comment* convention.
3. For each changed hand-written `.md` file, examine the prose added or modified in the diff hunks for the **[Rust + Markdown]** and **[User docs]** conventions.
   For each changed `.fix` file, examine the doc comments added or modified in the diff hunks the same way, together with the content test above.
   In `CHANGELOG.md`, read the entries the diff adds against the **[Changelog]** conventions as well.
4. For each violation:
   - Identify which convention it is.
   - For a rewriting convention: write a rewrite that preserves the intent but removes the anti-pattern, and apply it with `Edit`.
   - For the doc-comment convention: write the comment above the item in the shape that convention gives, or flag it for review if you cannot articulate the purpose without restating the name.
5. After all edits, run `cargo check` to confirm nothing broke (comment edits shouldn't affect builds, but verify in case of doctest changes). Markdown edits don't affect the build.
6. Report:
   - **Applied edits**: file, convention, brief rationale.
   - **Flagged for review**: an item whose purpose you could not state without restating its name (*Every Rust item must have a doc comment*), a `### Fixed` entry whose bug you could not date (*Leave out fixes for bugs that never shipped*), and a sentence of a user document that only records the specification and is recorded nowhere else (*Tell the user how to use the thing, not everything it does*) — file, item name or entry, and why it was left to the author. Every other convention ends in an edit.

### Scope

- **Judge length by what each sentence carries.** Words and sentences that carry nothing are cut, under *The project's own text is in English* and the changelog conventions; a long comment whose every sentence carries meaning keeps its length.
- **Do not enforce conventions beyond the ones listed here.** Other style judgments (tone, capitalization) are not in scope.

---

## Aspect: no-personal-info

Checked-in files — source, config, and documentation — become public the moment they are committed and pushed. This aspect scans the diff for the user's *personal* data embedded in those files and flags it before it can land in history. It **never edits or deletes**: removing personal data is the user's call, and an automatic deletion could just as easily strip a legitimate value or a test fixture.

### What Counts as Personal Data

Flag, in the added/modified lines of any changed file:

- **Personal email addresses** — a Gmail / corporate / ISP address, or any real mailbox tied to an individual.
- **Real personal names** presented as author, owner, or contact — in a byline, an `authors = [...]` field, a comment signature, or a copyright line naming an individual.
- **Phone numbers, postal addresses, and other direct contact details.**
- **Secrets that authenticate a person** — API tokens, private keys, session cookies, passwords.

### Exceptions — Do Not Flag

- **Published identifiers the user uses in the open**: a public handle / username, a GitHub *noreply* address (`*@users.noreply.github.com`), or an address the project already publishes in its committed metadata. These are how the user chooses to be identified publicly.
- **Placeholder / example values**: `user@example.com`, anything under the reserved `example.{com,org,net}` domains, `127.0.0.1`, obviously-fake keys.
- **Data that is the point of the code**: a test fixture whose subject *is* a name/email string, a parser test exercising address formats, documentation *about* this very rule. When the value is the thing under test, it is not a leak.

### Procedure

1. Run `git diff <base>` to find every changed file — all kinds, not only `.rs`.
2. For each file, scan the **added/modified lines** for the categories above.
3. For each candidate, check the exceptions. When unsure whether a value is personal or published/placeholder, flag it — the user makes the final call.
4. **Make no edits.** Collect every surviving candidate as a flagged item.
5. Report:
   - **Flagged for review**: file, line, enough of the value to locate it (do not reproduce a full secret), and its category.
   - If nothing was found, **say so explicitly** — the orchestrator treats a clean result as permission to proceed to the commit steps.

### Scope Discipline

- **Flag only; touch no files.** A value that is plainly a leak still stays where it is until the user decides what replaces it.
- **Only added/modified lines are in scope.** Pre-existing personal data in untouched parts of a changed file is out of scope; this aspect guards against *new* leaks in the diff.
- **A single flag stops the review before any commit.** This aspect runs first, as a gate; the orchestrator commits nothing while a finding stands — that interlock is the point, so don't downgrade a genuine hit to a passing note.
