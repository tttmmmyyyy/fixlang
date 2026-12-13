---
name: bug-hunt
description: "Hunt for latent bugs in a chosen target with two finder subagents, kill the false positives by refuting each candidate, and report every survivor with a reproduction test, a fix proposal, and a recurrence barrier. It never fixes the code under test; a hypothesis test that passes is committed as a regression test when it covers an axis the suite lacks, and dropped when the suite already covers it. Use when: sweeping a subsystem for defects, auditing before a merge or release, or running the periodic hunt."
argument-hint: "Target (a subsystem path, a branch's diff, the standard library, or the whole compiler) and optionally the lens to search from. If omitted, the skill asks."
---

# Bug Hunt

Find bugs that are already in the code and that nobody is looking for. The deliverable is a report: for each bug, what it is, a test that reproduces it, a fix the author can weigh, and a barrier that stops the class from coming back.

This skill **never fixes the code under test**. A compiler fix needs the author's judgment, and the hunt runs unattended often enough that silent fixes would be dangerous. A throwaway probe — a panicking arm, a temporary definition, a debug print — is reverted by whoever made it. A *test* is different: when the hunt suspects a bug, writes a test in the project's idiom to trigger it, and the test **passes** — the suspected bug is absent — that green test pins an invariant the wave just confirmed, so it is worth keeping rather than discarding.

Whether a kept test earns a place turns on one question: **would anything in the suite fail if the behavior it pins broke?** That question is the orchestrator's to answer and to act on: answering it means mutating the implementation and running the whole suite, which is work the hunt is already set up to do. When nothing would fail, the test covers an axis the suite does not have, and the orchestrator commits it on the **branch under test**. When something would, the axis has an owner already and the duplicate is dropped, named in the report so the author can object. Its writes, then, are: one test commit on the branch under test, its own *Techniques That Found Bugs* section, and the hunt log in memory.

The author is asked about a test in one case only: when it would settle a question the project has not decided — what a diagnostic should say, whether a boundary is legal, which of two orderings the language promises. That is a design decision, and it goes into the report as the question it is, for the author to answer in their reply.

`code-review` is the complement: it applies conventions to a diff, in one pass, and it edits. A hunt is shaped differently — most of what a search turns up is wrong and has to be killed before it reaches the user, and bugs run out only when repeated search stops finding new ones. One hunt is one wave of that search, small enough to run often; the hunt log is what makes the waves add up.

## Target and Lens

The invoker names the target, and optionally the lens. When either is missing, ask with `AskUserQuestion` before starting.

**Targets** — anything with a boundary the hunt can enumerate:

- A subsystem path (`src/rc_ir/`, `src/typecheck.rs`, the LSP server, the package manager, the documentation generator).
- The diff of a branch or a range of commits.
- The Fix standard library (`std.fix`) and the behavior `Document.md` promises for it — a documented behavior the compiler does not deliver is a bug in one of the two.
- The whole compiler, which the scout pass then splits into areas.

**Lenses** — a lens is a search angle handed to one finder: a question about the target that the wave commits to asking. A lens is powerful for the same reason it is dangerous: a finder told to look for boundary bugs will find boundary bugs, and will walk past everything else. So **one finder gets a lens the hunt derives from the target, and the other gets none**:

- In the scout pass, read the target and write down what it is responsible for: the invariants it maintains, the inputs it accepts, the guarantees its callers rely on, the ways it can fail silently. Each of those is a candidate lens, phrased as a question about *this* target. Take the one the log leaves most open.
- **The other finder runs unlensed**, told to report whatever is actually wrong in the areas it owns. It is the check on the lens itself: the lens commits the wave to one question, and the unlensed sweep is what finds the wave asking the wrong one.
- Comparing the two yields says whether the lens is helping or narrowing. An unlensed finder that out-yields the lens, wave after wave, is the signal to stop deriving lenses at all.

Recurring lenses look roughly like the following. Treat them as calibration for how wide a lens should be, and let the target dictate the actual one — a hunt that only ever asks the questions on this list will only ever find the classes of bug already known to this project:

- Miscompilation — a valid program compiled into code that computes the wrong thing.
- Memory and reference counting — leaks, double frees, use-after-free, an ownership declaration that disagrees with what the code does.
- Boundary and edge cases — empty input, one element, first and last, the recursion base case, overflow, the degenerate shape.
- Invariants — something the code relies on without checking, and a path that violates it.
- Error and failure paths — the arm nobody runs on input nobody sends.
- Tool behavior — the build cache, dependency resolution, the LSP answers, the generated documentation.

The hunt log holds the lenses previous hunts used and what each returned. Take this wave's lens from somewhere else: a lens that has been run twice with nothing to show is spent, and the classes named by the last hunt's completeness critic are the strongest candidates for this one.

## Severity

Report most severe first, and use this ordering when the budget forces a choice about what to chase. It ranks the classes seen most often; a bug that fits none of them is ranked by the damage it does before it is noticed, which is what the ordering is really made of.

1. **Miscompilation** — valid program, wrong behavior, no diagnostic.
2. **Crash on valid input** — the compiler panics or aborts on a program it should accept, or on one it should reject with a diagnostic.
3. **Memory error** — leak, double free, use-after-free in the emitted program or in the compiler.
4. **Wrong diagnostic** — an error reported at the wrong place, with the wrong cause, or missing entirely for an invalid program.
5. **Tool misbehavior** — a stale build, a wrong dependency resolution, an LSP answer that points at the wrong symbol.

## Evidence Bar

A candidate becomes a finding when it carries a **concrete failing scenario**: named inputs or program state, the path they take, and the wrong output or crash they produce. Everything else is speculation and stays out of the report.

Rank the evidence honestly in each finding:

- **Executed** — the failure was reproduced by running something. This is what the hunt is for; prefer it wherever the target allows.
- **Traced** — the failing path was followed line by line through the code, and every step is cited by file and symbol. Say what stops it from being executed.

A finding with neither is dropped.

## Procedure

A hunt is **two finder subagents and the orchestrator**. Each finder gets its own worktree, so two is also two builds — that cost is what keeps the fan-out small, and the schedule is where the depth comes from instead: one hunt is one wave, and the hunt log carries what has been searched from wave to wave.

1. **Resolve the target and the lens.** Ask with `AskUserQuestion` when the invocation left either open. Confirm the working tree is clean (`git status --porcelain`) and note the current commit — the hunt reports against that state.
2. **Read the hunt log** from memory: what previous hunts covered, which lenses they used and what each returned, which candidates were dismissed and why, and which confirmed bugs are still unfixed. A dismissed candidate is re-raised only with evidence the refutation did not have.
3. **Scout, inline.** Read enough of the target to split it into areas and to derive the lens (see *Target and Lens*). Then fix the two assignments: **one derived lens, and one unlensed finder**. Each gets the areas it owns, so that together they cover the target. Report the assignment before launching, so a mis-scoped hunt is caught in seconds rather than after both subagents finish.
4. **Launch both finders in parallel** with the `Agent` tool, in a single block, each with `isolation: "worktree"`, and wait for both. The isolation is what makes the parallelism sound: the *Evidence Bar* asks a finder to run things, so each one edits sources and builds, and two of them sharing one tree would revert each other's probes and read each other's edits as their own. It is also the hunt's largest cost — each worktree compiles its own `target/` — and the reason the fan-out stays at two.

   Brief each with: the target and its areas, its lens (or, for the unlensed one, the instruction to report whatever is actually wrong in the areas it owns), the *Evidence Bar*, the *Techniques That Found Bugs* section, the dismissed candidates from the log, and the rule that it reverts every probe before returning, so its worktree is removed for it. A hypothesis test that passes is handed back in the report — its full body, and where in the suite it belongs — before that revert, since the report is the only thing that outlives the worktree. Each returns candidates (file, symbol, claim, failing scenario, and whether the evidence is executed or traced) and, separately, the passing hypothesis tests it wrote.
5. **Verify adversarially, inline.** Take each candidate and try to refute it — this is the orchestrator's main job, and its independence from the finder that produced the candidate is what makes the check real. For each: can any input actually reach that path; assuming it is reached, is the result genuinely wrong; and does it reproduce when you build and run it — on the commit under test *and* on the true pre-change baseline (the fork point for a branch not yet merged; for a change already merged to main, the merge commit's **first** parent — not `git merge-base`, which for a merged PR returns the feature-branch tip that already contains the change, so a real regression looks pre-existing against it), since a pre-existing failure, environment noise, or a third-party defect looks identical to a fresh bug until that one run? Default to dropping the candidate when the evidence does not hold. A candidate whose failing program uses an unsafe feature is sorted as *A counterexample that goes through an unsafe feature* in `.claude/skills/code-review/SKILL.md` describes: it becomes an ordinary candidate, is dropped as outside the feature's contract, or survives as a question for the author. Deduplicate what survives against the log and against the other finders.
6. **Deepen each survivor, inline**: the four deliverables under *Report*.
7. **Critique the coverage.** With both reports in hand, name the classes of bug this wave could not have surfaced, whatever its yield — what the lens looked past, and what the unlensed sweep had no way to reach. That answer goes in the report and becomes the strongest candidate lens for the next hunt.
8. **Keep the tests worth keeping.** Collect the passing hypothesis tests the finders handed back and drop any duplicated among the finders. Then answer, for each of the rest, the question above: would anything in the suite fail if the behavior this test pins broke?

   **Answer it by measurement, not by reading.** Break what the test pins — the narrowest change to the implementation that makes the behavior wrong — and run the **whole** suite. The tests that go red are the axis's existing owners. None red means the axis has none, and the test is the wave's most durable product; one or more red means the test is a duplicate of those, and it is dropped and named in the report. One mutation serves every test that pins the same behavior, so the runs are per behavior rather than per test.

   When several behaviors are in question, put each mutation behind its own environment variable — `if std::env::var("MUT_<name>").is_ok() { <the broken behavior> }` — and build once. Each suite run then sets one variable, so the measurement costs one build however many behaviors it covers, and no run reads a binary left mutated by the one before. Remove the switches with the rest of the probes.

   Two traps make this measurement lie:

   - **Reading instead of running.** Grepping the test files that look related, or reasoning from test names, finds the tests you already thought of. The suite is large and its coverage is not organized by subject: the owner of an axis routinely lives in a file whose name gives no hint of it.
   - **Running a subset.** A filtered run over the file the test would join answers a smaller question than the one being asked, and it answers it "uncovered" far too often.

   Keep the mutation narrow for a second reason: one that makes the compiler serve wrong bodies everywhere leaves a test program looping under valgrind, and the suite never finishes. A mutation whose blast radius is the whole compiler is measuring nothing — narrow it until only the axis under question moves.

   Commit the survivors on the **branch under test** as one commit whose message says what each pins, after running them there. That commit is a deliverable beside the report; name it there.
9. **Report**, then **append** any technique that earns it, then **update the hunt log**.
10. **Leave the working tree as you found it.** Verify `git status --porcelain` is empty on the branch under test, and that no finder worktree survives (`git worktree list`) — one that does is a finder that left a probe behind. The report is written against the commit noted in step 1; the test commit sits on top of it, and the report says so.

## Report

Per bug, most severe first:

- **What it is** — the defect in one or two sentences, with file and symbol, plus the failing scenario and whether the evidence is executed or traced.
- **Reproduction test** — a test in the shape this project uses: a Fix compile-and-run test for language and standard-library behavior (reaching the thing under test from `main`), an integration test running the real `fix` binary for tool behavior, a Rust unit test for compiler internals. Give the test body, and say what it does today versus what it should do.
- **Fix proposal** — the root cause, then what to change. When the root cause is a design gap rather than a line, say so and name the options. For a bug that only a program using an unsafe feature reaches, give both answers that section names — the change to the code, and the contract that would put the program outside what the feature promises — with a recommendation, and ask the author which to take.
- **Barrier** — see *Recurrence Barriers*.

Close with what the hunt covered: the areas, the lens and the unlensed sweep and what each returned, how many candidates were examined and how many the refutation killed, and the classes of bug this wave could not have surfaced. A hunt that found nothing reports that plainly along with its coverage — a clean sweep of a well-worn subsystem is information, and so is an unlensed finder that out-yields the lens.

Say in one line what each kept test pins, and for each dropped one, which existing test went red on its mutation. A green test for an invariant the hunt suspected and confirmed is as much a product of the wave as a red one that found a bug — a hunt that fixed nothing can still leave the suite stronger than it found it. The drops are worth the line too: they say which axes the suite already owns, and where.

## Recurrence Barriers

Every bug gets one barrier, chosen for what would actually have caught it:

- **A `code-review` convention** — when a reader of the diff could have recognized the mistake from the code alone, **and the mistake is a class rather than an incident**. State the class: the convention has to fire on code a different author writes in a different subsystem, with the bug you found serving as one illustration of it. A convention that names the function, type, or pass where you found it can only be applied by someone who already knows the bug, so it protects nothing. When the class already has a home in an existing convention, extend that one. This is the strongest barrier and also the most expensive: every convention is read in full by every future review, so the set is a shared budget and a rarely-firing entry dilutes the ones that fire often.
- **A regression test** — when a specific input pins the behavior. The default choice, and the right one whenever the bug is about *this* code rather than a class of code.
- **A runtime assertion** — when the real gap is an invariant nobody stated. Assert it where it is established, so a violation stops at its origin instead of surfacing as a wrong answer downstream. A cheap check asserts unconditionally; one whose cost is comparable to the work it guards runs under `config.develop_mode`, which the unit tests enable. `debug_assert!` has no place here: the suite runs in release, where it compiles away. An assertion is for an internal invariant — a condition a user's source file can violate belongs in the diagnostic path as an error instead.

Propose exactly one, and say why the other two are weaker for this bug. Adding a convention for a one-off input, or a test for a mistake that will recur in the next twenty diffs, spends the barrier in the wrong place.

## Techniques That Found Bugs

How to hunt. A finder reads this section before starting. Two kinds of entry: a **smell** — a pattern you spot by reading the code, together with the probe that turns it into a reproduced bug — and a **detector** — the tool that shows whether a probe's result is wrong. A hunt reads for smells and confirms with detectors.

**The bar for adding one.** An entry earns its place when it would help a future hunt on **a different subsystem and a different bug**: it names a mechanism and the class of bug it exposes, with any concrete case serving as illustration rather than content. A smell need not have caught a bug yet — a well-grounded one, naming a real pattern and a concrete probe, is worth writing down before a hunt proves it. But an entry that stops paying is deleted: a smell repeated hunts never exploit, a detector that never fires, or one tied to a single function, type, or pass, which teaches a future finder nothing and costs it attention. When an existing entry already covers the ground, extend it. This section is worth reading only while it stays short.

### Smells

#### Make an unenforced invariant fail loud, then run the suite

The code leans on a condition it never checks — a catch-all `_ =>`, an `unwrap_or`, a `map_or`, or a silent clamp that absorbs a case the author calls impossible, or a comment asserting "same length" / "never empty" / "always last" with no assertion behind it. Turn the assumption into a loud failure — replace the fallback with a `panic!`, or add the `assert!` the comment implies — and run the suite. When it fires, the case was reachable and something upstream is already broken; the swallowed value was flowing on and would have surfaced somewhere else entirely. Revert the probe afterward.

#### Check that a guard can fire for the case its comment names

The code states an invariant and puts a check behind it — an `assert`, a validation call, a
conditional that decides whether to save, report or continue — and a comment says which case the
check exists to catch. Take the comment at its word and ask the mechanical question: **on that
exact case, does control reach the check, and does the condition it tests distinguish it?** Three
ways it fails to. The check sits *downstream of something that aborts first* on the very case it
guards, so it is unreachable precisely when it would matter. Or the condition is *not the one the
comment describes* — it reads a value that the guarded case leaves indistinguishable from the good
case, most often because a second mode of the same code produces that value by design. Or the check
*judges another form of the value than the one the action takes*: it tests a normalized form — a
canonicalized path, a lowercased name, a decoded string — and the action then runs on the raw one,
whose extra syntax (a trailing separator, a case, an escape) changes what the action reaches. Feed
it an input whose two forms name different things.

All three leave a comment asserting a protection the code does not have, and all three survive review
indefinitely: the reader checks that a guard exists, not that it can fire. The probe is cheap —
construct the case the comment names and watch whether the guard sees it — and a hit is a bug plus
a false sense of safety, which is worse than an unguarded invariant, because nobody looks again at
a line that says it is handled.

This is the *Show the detector fires before trusting its silence* rule turned on the production
code: a guard is a detector the program runs on itself, and its silence is worth exactly as much
as a hunting detector's.

#### Exploit a fact stored in two places

The same information lives in two representations kept in sync by convention rather than construction — a length beside the data it measures, an operand name embedded in an operation and repeated in its separate argument list, a cached field derivable from its source, a tag order that a switch's default silently assumes. Force or find a state where the two disagree: trace whether any pass updates one without the other, or add an assertion that the two are equal and run the suite. Then check whether a consumer reads the stale copy — a desync a consumer trusts is a use-after-free, a miscompile, or a wrong answer waiting for the first pass that breaks the convention.

#### Exploit a declaration divorced from the code that must honor it

A hand-written declaration binds a separate code path with no compiler link between them — an ownership or borrow annotation a pass must match, an arity or field count, the order a match's arms must keep. Derive both the declaration and the code from the same monomorphized source and assert they agree, or inject a deliberate mismatch and see whether anything catches it before code generation. Where the two can drift, the drift is the bug.

#### Read a pair by index where its two halves answer the same methods

A tuple, or a list of them, whose components are different kinds that happen to share an accessor
surface: a pattern and an expression that both answer `is_var()` and `get_var()`, a key and a value
that both answer `name()`, a declared and an inferred type that both answer `to_string()`. `.0` and
`.1` then both typecheck wherever either is meant, so reading the wrong half compiles, runs, and
survives review: the reader checks that the right test is applied, and which half it lands on goes
unread. Find the accesses written by index, read the contract the surrounding comment or doc states,
and check the half against the tuple's own definition.

A hit leaves a second question: which side is wrong, the code or the sentence describing it. Answer
it from the siblings — the other arms of the same table, walk or match say what the quantity means,
and they outvote one comment. Answering it backwards turns a one-character fix into a program-wide
change in the wrong direction.

#### Start one request from each place it can begin, and diff the answers

An operation a user can start from several places -- a rename from the declaration, a use, an
import item or a pattern; a lookup from a name or from its alias; a command from a file or from a
directory -- reaches its core through a dispatch on where it started, and each arm resolves the
target its own way. The arms agree on the start the author tested from and drift on the others: one
arm skips a step another takes, or resolves the start to a neighbouring entity. Put every kind of
starting place on one fixture, run the operation from each, and diff the answers. Any difference is
a bug in one arm, and the arms that agree with each other are usually the right ones. Look first at
a start the compiler synthesizes beside the user's text -- a desugared parameter, a generated
binder -- since it is the one most often resolved against the wrong scope.

#### Exploit a path no test reaches

Untested code is where a latent bug survives, because a tested path carrying a bug would already have failed — so a gap in the suite is a map to where the bugs are. Enumerate the cases the target handles — the match arms, the error branches, the boundaries (empty, one element, the degenerate shape), the opt-level and config combinations — and cross off the ones a test exercises; a coverage tool (`cargo-llvm-cov`) mechanizes the same census. Craft the input that drives execution into what is left, run it, and read the result with a detector. This is the `test-sufficiency` review lens turned offensive: that aspect flags the gap for the author, a hunt shoots into it.

**A test that names the case it declines to cover is the cheapest form of this.** A test's doc routinely explains why it chose the input it chose, and such a sentence is the author telling you which neighbouring case they decided not to exercise, together with the reason they believed it was uninteresting. Check the reason rather than the choice. When it says two *inputs* are equivalent, the case may genuinely be covered; when it says one *stage* treats them alike — a widening that is a no-op at that width, a conversion that is the identity for that type, a path that short-circuits for that size — then every stage after that one is still untested on it, and that is where the bug sits. So read the test files the target owns for the sentences that justify an input, take each case such a sentence names, and run it.

#### Check the connectives where a formula is turned into prose

Code that writes a logical object out as words — a conflict between requirements, a type
constraint, a set of candidates, a condition in a diagnostic — has to choose its connectives: *and*
or *or*, *every* or *some*, *requires* or *cannot be used with*. The object fixes which one is true,
and the code usually picks one per shape of the object without checking it against the object's
meaning. A clause that forbids a conjunction, for instance, turns its negated parts into a
disjunction: "not (P and not Y and not Z)" says P needs Y *or* Z, and a writer that joins Y and Z
with *and* claims a requirement nobody has. The sentence reads fluently either way, so a reader of
the output never notices, and a test written from the output pins the wrong word.

Write down the truth condition of each shape the writer handles, then build an input where each
part has **two** members — two negated terms, two alternatives, two sources — and read the sentence
against the condition. One member hides the bug, since *and* and *or* of one thing say the same.
Look first where sibling branches of the same writer disagree on a connective for parts of the same
kind.

#### Run a pass over its own output

A pass that mints names, markers or counters — a fresh-name counter starting at zero, a prefix it
reserves for the bindings it introduces, a table keyed by the names it binds — is usually written
against input that holds none of them. Run it a second time, or place it after another run of
itself in the pipeline, and its input is full of exactly those: the counter reissues a name already
bound, the reserved prefix is no longer a guarantee of freshness, and a table keyed by name lets one
binding stand in for another. The failure is a wrong value with no diagnostic, because renaming
passes treat two distinct names as distinct however alike they look.

The probe is to feed the pass its own output — call it twice in the pipeline, or hand it the dump
of a program it has already rewritten — and diff the program's answers across optimization levels.
When the pass is meant to run only once, the probe still pays: the next change that reruns it, or
places a sibling that mints the same names ahead of it, meets the same collision. Look first where
the freshness check is local — a name checked against one expression's free variables rather than
against every binder of the enclosing function.

#### Feed a corpus of broken inputs to the mode whose whole specification is "do not fail"

Some modes exist to keep going on input the normal mode rejects: an error-tolerant elaboration serving an editor mid-edit, a parser's error recovery, a documentation generator over a project that does not build, any partial answer computed while the user is still typing. Such a mode has no expected output to write down, which is why it is usually tested with a handful of hand-picked cases — and that is also what makes it cheap to hunt, because **"it must not crash" is the entire specification, so any invalid input is a test and the crash is the oracle**.

Write dozens of broken inputs — one per way the normal mode can reject something, taken from that mode's own diagnostics — and drive the degraded mode over all of them **in one process**, catching the failure per input so the first crash does not end the sweep. What comes back is a partition of the invalid inputs into the ones the mode survives and the ones it does not, which is a map of where the guarantee it withdrew is still being relied on.

Two things make the reading honest. Confirm each input **reaches** the code under test: an input rejected earlier — a parse error, a missing file — never arrives, and a corpus of those looks exactly like a clean sweep. And run the same inputs through the strict mode as the control, so a crash that belongs to both modes is not filed against the degraded one.

**The crash oracle is only half the specification, and the quiet half is where the bugs are.** A degraded mode that survives an input can still answer nothing, or answer something no consumer can use, and the sweep reads that as a pass. So record what each input *produced* — the list, the ranking, the resolved target, the count — and diff it against the same input with the breakage removed. An input the mode survives while returning an empty answer is the finding the crash count cannot see, and it is common: the degraded value flows to a consumer that quietly declines it.

**A fix that replaces an abort with a fallback makes every consumer downstream newly reachable.** Before it, the broken input died at the producer and the readers were never handed a degraded value; after it, they are, and they were all written against the values a *successful* run produces. So when the target is such a fix, hunt the readers rather than the producer: what does each do with a value carrying a fresh type variable, an unresolved name, an empty binding set? The producer is the part that was just tested; the readers are the part that just acquired a new input class.

### Detectors

#### Show the detector fires before trusting its silence

A detector that reports nothing is evidence only once you have seen it report something. Every detector has a way of going quiet while looking exactly as it does when it passes: a sanitizer can die on an instruction it cannot decode and still print a zero-error summary, a differential run can compare two binaries the optimizer emptied of the code under test, an assertion probe can sit on a path the corpus never reaches, a bounds check can be masked by slack the allocator handed out. So before a clean sweep goes in the report, inject the failure the detector exists to catch — read one element past the end, leak one block, corrupt one byte, break the invariant the assert guards — and confirm it is reported. When it is not, the sweep measured nothing, and *that* is the finding: a detector the project relies on is silently inert, and every clean result taken with it is void.

Two shapes recur. **The detector never ran on the code**: the probe compiled away, the arm was unreachable, the process died before it got there. **The detector ran but could not see the fault**: the access stayed inside a block bigger than the data, the race needed a schedule that never happened, the wrong value was rounded away. The injection separates them, and both answers are worth more than the silence was.

**The configuration you swept under can be the thing that disabled it.** A sweep varies settings to widen coverage, and a setting that widens one axis routinely turns another one off: an analysis that runs only above an optimization level, a check the threaded build path skips, a pass a debug flag disables. The detector is then silent for every run of that sweep, and the wider sweep is the quieter one. So before reading a sweep's silence, confirm the detector is live **in each cell** — inject into one run per setting, not one run per sweep.

This applies with most force right after a change **tightens a bound that used to be loose** — an allocation sized exactly where it used to be over-approximate, a length that used to be padded, a timeout that used to be generous. The slack was hiding every violation smaller than itself; when it goes, the violations become reachable, and a detector proven to fire is how you find out whether any existed.

**A test program is a detector, and a compiler is what makes it inert.** A test whose subject is a
decision taken while the program runs — which branch, which variant, which element — measures that
decision only if the compiler cannot take it first. Inputs the optimizer can fold (a literal, a
length it knows, an arithmetic identity such as `x - x`, an index into an array of constants) let it
answer while compiling, and what is left runs nothing the test claims to check. Draw the input from
something the compiler has to leave alone — the program's arguments, a file, a value the run
computes — and confirm the choice by mutating the mechanism the test names and watching it go red.
Until that, a green run says only that the program compiled.

#### Count the shapes the corpus holds, not the ones the detector was written for

A detector that reads machine-generated text -- IR, bytecode, a log, a serialized form -- implements
a grammar, and it implements the part of that grammar its author thought of. Injecting a failure
proves it fires on *that* shape; it says nothing about the shapes the generator emits that the author
never pictured, and those are exactly where a walk goes quiet while looking as it does when it
passes.

So enumerate the shapes from the corpus rather than from the model of the input: grep the corpus for
each construct the detector claims to handle, count the occurrences, and for every shape whose count
is not zero, confirm the detector's answer on it is a decision rather than a miss. A shape the
detector was never shown is one whose silence means nothing, however many times the corpus holds it
-- and the count is the measurement of what the silence was worth. One walk of this kind reported
correctly on a value built from a bare scaffold and dropped every unwritten field of one built from
a constant aggregate; the two are the same situation written two ways, and the second stood 150
times across 30 modules of the corpus the walk had just pronounced clean.

The same enumeration catches the parser's own blind spots -- a name the generator quotes where the
pattern admits no quote, an escape, a form the grammar allows and the sample never showed. Those
make the detector skip whatever follows, which is the widest way for a walk to go quiet.

#### Run the gatekeeper's predicate at the gate

A pass that exists to guarantee something for a *later* stage — a validator that rejects what code
generation cannot handle, a check that every case a dispatch will meet is covered, a cache key that
must capture everything the generator reads — states a containment: what the later stage requires is
a subset of what the earlier pass examined. Nothing checks that containment, because the two run far
apart and the later stage has no reason to look back.

Make it check itself: at the point the later stage consumes the thing, re-run the earlier pass's
own predicate on what it is actually consuming, and report every disagreement. Two kinds come out,
and both are findings. The predicate says *no* on something the later stage handled fine — the
validator over-approximates, and a valid program is being rejected. Or the later stage consumes
something the earlier pass never saw at all — count those, because they are the hole through which
the guarantee leaks, and a passing suite says nothing about them.

The count matters as much as the verdict: "the validator never saw 154 of the types code generation
laid out" is a measurement of the gap, available with no failing input in hand, and it survives as
evidence even when no input that breaks is found. Prove the probe fires the usual way, on a case
where the two are known to disagree.

#### Turn a knob the answer must not depend on, and diff what comes out

The compiler exposes settings that change *how* it works and must not change *what* it answers. Two of them check each other for free, with no expected output to write down.

**The optimization level.** `fix run -O none`, `-O basic`, `-O max`, `-O experimental` must compute the same result. When two levels both complete and return different values, that is a miscompilation by definition — no judgment call about intent — and it points straight at the pass that differs. Compare the *result*, not the *run*: `-O none` and `-O basic` are deliberately weak and can let an `O(n)` program degrade to `O(n²)`. A hang at the lower levels is that known weakness, not a miscompile — take `-O max` / `-O experimental` as the reference, and read a divergence as a bug only when a completing run returns the wrong value.

**How the work was divided.** A stage that splits its work across threads or across units — type checking per global value, code generation per compilation unit — must answer the same however the split fell. Force the divisions apart and diff everything the stage produces: the emitted artifact, the cache it writes, the diagnostics and *their order*. `taskset -c 0` collapses a `num_cpus`-derived worker count to the sequential path, `--max-cu-size` moves the unit boundaries, and running the same command twice on the same input is itself a division-varying experiment. What comes out is one of three answers, all worth having: the outputs agree (the strongest neutrality evidence there is, since it holds over every interleaving the machine happened to produce); they disagree in something a user reads, which is a defect even when every value is right; or the run dies, which is where a resource bound proportional to the split is hiding.

#### Test a neutrality claim by diffing the emitted artifact, optimized form included

A change that only moves *when* the compiler does something — reordering the work, deferring it, building one table instead of three — is routinely described as neutral, and the description is routinely believed rather than checked. Build both compilers, compile a corpus with each, and diff what comes out: the IR, the DWARF, the object file. Read the **optimized** form as well as the pre-optimization one, because the two answers differ — the pre-optimization IR can be identical function-for-function while the order those functions were added to the module changes what the optimizer does with them, and the linker, the debugger and the register allocator are all order-sensitive in the same way.

The class this exposes is a false neutrality claim, and it costs twice. A change believed neutral skips the performance measurement, so a regression ships unmeasured; and any consumer that reads the emitted artifact — a debugger stepping through it, a linker resolving it, a tool parsing it — silently gets something else. Neither shows up in a differential of program *outputs*, which is what a hunt otherwise runs.

The verdict is not "identical or broken". "Not identical, and measured to cost nothing" is the common and useful answer, and it is only available to a hunt that looked.

#### Run the old code beside the new one and diff the decisions, not the outputs

When what changed is an *analysis* — something that computes answers a rewrite then acts on — an artifact diff is the weak form of the check. It compares the end of a long chain, so it only sees a disagreement that survives every stage after it, and it says nothing about where one came from. Copy the pre-change implementation in verbatim under another name, run it beside the new one at every point an answer is produced, and assert every field of the two answers agrees. Now a disagreement is caught at the decision that made it, on the input that made it, whether or not it would have changed the output.

This is cheap in a way an artifact diff is not: one compiler instead of two, no corpus to keep in step, and the standard library alone drives thousands of decisions per build. It is also the strongest neutrality evidence available, because equal decisions imply equal rewrites imply equal output, while equal output implies nothing about the decisions.

Two things to hold onto. Prove it fires — break the new implementation in the way you are afraid of and confirm the assertion catches it — because a differential wired to the wrong object is silent for the same reason a correct one is. And remember what it cannot see: a differential is blind by construction to anything the old code got wrong too, so pair it with at least one oracle derived from something other than the old code — the semantics the rewrite is supposed to preserve, or an independent recomputation of the same answer.

#### Check a transformation against a property it must preserve, over a corpus

A transformation that has to leave some computable property of its input alone — the free names of a term, the scalar leaves of a value, an arity, the set of cases a dispatch covers — can be checked with no expected output and no baseline: derive the property from the input and from the output inside the transformation itself, assert the two agree, and compile everything available (the standard library alone puts a compiler pass through thousands of shapes per build). The oracle comes from the code under test, which is what makes it cheap enough to run over a whole corpus, and the failures it catches are the silent ones. Variable capture is the clearest case — moving an expression under a binder, or renaming a binder that the expression mentions, makes a free name disappear, and the wrong value that results carries no diagnostic — and the same probe catches a dropped subexpression, a leaf count that stopped matching its type, and an argument list that lost an entry.

#### Scale the input along the axis a pass is keyed on, and measure what it emits

A pass that produces one output per key — a specializer cloning a function per input summary, a monomorphizer per type instantiation, a table per distinct shape — has a key space, and the question no correctness probe asks is what bounds it. Differential runs, sanitizers and invariant assertions all read the *answer*; they are silent by construction when every answer is right and there are simply 3^n of them. So generate a family of inputs that grows along the pass's own parameter — one more argument, one more level of a call chain, one more variant — and plot what comes out: compile time, the count of items the pass emitted, the size of the artifact. A straight line on the baseline compiler and a doubling on the new one is the finding, and it needs no expected output.

Two things make the reading honest. Measure the pre-change compiler on the same generated input, because a pass that merely inherits an existing blowup is not the one to fix. And measure a sibling pass keyed the same way: when one multiplies and the other does not, the difference is usually a collapse the sibling gets for free from its own lattice — which says the new pass needs an explicit bound rather than a cleverer key.

#### Turn on the checks the project already has, and run the corpus through them

A project that checks its own invariants usually gates the expensive ones behind a development mode
that only its test suite enables. Those checks are then a detector nobody has pointed at real code:
the suite's inputs are small and written to exercise one thing each, while a corpus of real projects
is a different distribution entirely. Turn the mode on for an ordinary build, build and **run** a
corpus under it, and read what fires. Look for the switch before building one: a project that has
found this worth doing ships the flag (in this one, `fix --develop-mode`).

The result reads both ways. A check that fires names a real input the suite's distribution never
produced. A clean sweep is a measurement of the checks themselves — it says the invariants they state
hold over inputs nobody wrote them for — and it costs one flag plus the corpus. Prove the switch
reaches them the usual way, by breaking one invariant and watching its check abort.

A switch you had to add is a probe, so revert it with the rest of them: the mode is gated for a
reason, and a hunt that leaves it reachable changes what every later build costs.

#### Run the emitted programs under valgrind memcheck

Leaks, double frees, and use-after-free produce correct output on a good day, so comparing outputs finds none of them. Memcheck does. Interpret its report against a baseline: a glibc thread-local pattern or a third-party library's internal allocation shows up identically on unmodified code.

For the optimizations, `tools/fuzz/` generates well-typed programs over random types, builds each
at every optimization level, runs them under memcheck and against a reference compiler's output,
checks that no optimization makes a value shared that is unique at `-O none`, and reduces a failing
one; its README gives the commands.

**It is blind to a stack array, and a compiler's own runtime is where that matters.** A tool that
ships source it compiles for the user — a C runtime, a generated prelude, an injected shim — never
has that source in its own build, so the project's test suite cannot put a sanitizer on it, and
memcheck over the emitted program sees the heap but not a fixed-size array inside a runtime
function. An overflow there lands in stack padding and every test passes. Compile those sources
directly with `-fsanitize=address` and drive the functions from a small harness, sizing the buffer
the way the caller does. Prove it fires by narrowing one bound by one.

#### Recompute a memoized answer at the hit, and diff it against what the cache serves

A compiler memoizes almost everything expensive — a generated function keyed by a name, a type's layout keyed by the type, an elaborated module keyed by a hash of its sources. Every key is a claim: *this key names everything the value depends on.* Nothing checks the claim, and a key that omits an input serves a value computed for something else — a wrong answer with no diagnostic anywhere near it.

Check it where the cache is read: on every hit, recompute the value from scratch under a fresh name (or into a scratch slot), diff it against the cached one, and count both the hits and the disagreements over a whole corpus. The count is what makes a silence worth something — "117,454 hits re-derived, one disagreement" is evidence where "no disagreements" alone is not. Prove it fires first by dropping one field from the key and watching the diff report the values that then collide.

A class whose members share what one representative derives makes the same claim. The members are
grouped by a summary of what they are — a function and how its arguments are represented — and the
value derived for the first member, a type, a layout, a generated body, serves all of them. Derive
the value for every member and diff it against the representative's. The corpus seldom holds two
members that agree on the summary and differ beneath it, so build them: two calls whose arguments
are the same value in one and merely alike in the other, or reach one member through an extra
caller so that the order the members are met in changes which one is the representative.

Both readings are useful. A disagreement names an input the key is missing. A clean sweep says the key covers everything this corpus reaches, and names its own gap: the value requested only once, since a hit is what the probe rides on.

#### Put another thread's step inside the window, and read an oracle the race leaves alone

Code that observes a shared state and then acts on the observation — "the count says shared, so clone", "the count says unique, so run the destructor" — is correct only while nothing changes between the two. In a threaded program something does, and the failure is invisible to the usual detectors: the counter itself is updated atomically, so a race detector sees no race, and a single-threaded memcheck run never opens the window at all.

Build a harness with the window under your control: two workers, a barrier to start them together, and a delay in one of them that you sweep. Then read an oracle that does not depend on the race being detected — the allocator's in-use bytes before and after, a count of finalizer runs kept in C, the number of frees memcheck reports. What comes back is a number that appears at the delays landing the other thread inside the window and disappears at the delays that do not, and that shape is itself the evidence that the window is what you found.

#### Run threaded programs under a data-race detector

Output comparison and memcheck both run single-threaded and miss data races — two threads racing on a refcount or on shared state produce the right answer on a good day. A data-race detector (ThreadSanitizer, or valgrind's helgrind / DRD) is the one sanitizer routine runs skip, because its false-positive rate is high; that cost is why the concurrency class stays unhunted, and paying it is how a hunt reaches races nothing else does. Triage against a baseline exactly as with memcheck: a glibc or library-internal race pattern shows identically on unmodified code.

## Hygiene

- **The working tree stays clean.** A finder works in its own worktree and reverts every probe — a panicking arm, a temporary definition added to `std.fix`, a debug print — so that worktree is removed when it returns. The orchestrator's own probes, made while refuting candidates, are reverted the same way. A hypothesis test that passes is not a probe: when it covers an axis the suite lacks it is committed to the branch under test, and otherwise it is dropped. The mutation that measured which of the two it is gets reverted like any other probe, and it is reverted after the test it judged has been committed, so that reverting it cannot take the test with it. Before reporting, the orchestrator checks `git status --porcelain` on the branch under test and `git worktree list` for survivors.
- **Builds run in release.** `cargo test --release`, and only the optimization levels the target can affect.
- **The machine is shared.** A sweep that builds a corpus at several optimization levels saturates the machine; run it when the machine is idle, and say in the report that the timing matters if any measurement is part of the evidence.

## The Hunt Log

One hunt is one wave, so the log is what turns a schedule of small hunts into a search that keeps going. Kept in the session memory directory (the path is in the memory instructions the orchestrator already carries) as a memory file named `bug-hunt-log`, type `project`:

- One line per hunt: date, target, commit, the lens, the unlensed area, and what each returned. A lens that has now returned nothing twice is spent — retire it, and say so on the line.
- One line per dismissed candidate: what was claimed, and why the refutation killed it. This is what keeps a periodic hunt from re-reporting the same non-bug every time. A dismissed candidate returns only with evidence the refutation did not have.
- One line per confirmed bug the author left unfixed, so the next hunt reports it as known rather than new.
- The classes the coverage critique named. They are the first place the next hunt looks for its lens.

## What NOT to do

- Don't fix the code under test. The report is the deliverable, and the only commit the hunt adds to the branch under test is the tests that cover an axis the suite lacks.
- Don't report a candidate without a concrete failing scenario, however plausible the reasoning reads.
- Don't leave a probe in a tree, and don't leave a finder's worktree behind.
- Don't discard a passing hypothesis test that no existing test covers — it is a regression test the wave earned, and it belongs on the branch under test.
- Don't decide a test's fate on a hunch that it is new, and don't hand that decision to the author. Break what it pins, run the whole suite, and let the tests that go red answer.
- Don't commit a test without watching it go red. A test that survives the mutation of the very behavior it claims to pin is aimed at something else, and it is worth nothing green.
- Don't re-raise a dismissed candidate without new evidence.
- Don't grow the hunt past two finders. The depth of this hunt comes from running it again, not from spending more on one wave.
- Don't let the recurring-lens list stand in for the scout pass. A lens derived from the target finds what a fixed menu cannot.
- Don't give the unlensed finder an angle, whether by naming one or by describing its areas so that only one reading is open. Its job is the reading the lens is not doing.
- Don't add a `code-review` convention for a bug that a regression test pins better — the review skill is read in full by every aspect subagent, so its conventions are a shared budget.
- Don't write a convention or a technique whose subject is one incident. Both sections are instructions to future agents that will meet different code; anything that only makes sense next to the bug at hand degrades them.
