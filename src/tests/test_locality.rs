// Tests for the RC IR locality inference, in two shapes.
//
// The integration tests read the `--emit-rc-ir` dump, which tags each kind of annotated site: a
// `Retain` / `Release` proved local with `@local`, one whose whole reachable graph is proved local
// with `@deeplocal`, and one on a value read out of a global's graph with `@global`; an operation
// whose internal reference counting is proved local or global with the same trailing tag on its
// right-hand side. A small program with named `let`s therefore asserts the analysis end to end.
// The negative cases are the point: an operation that reaches a global object may not be tagged
// local, and each case asserts on a site the dump really contains, so one that stopped producing
// that site would fail rather than pass vacuously.
//
// The in-process tests run the same programs under `Configuration::develop_mode()`, where every
// annotated site carries the assertion that its object really is in the state the annotation
// names. The dump tests pin what the analysis concluded; these pin that the conclusion holds at run
// time, which is what a wrong hand-written `result_locality` declaration would break.

/// The directory holding the case projects of this file's tests.
#[cfg(test)]
const CASES: &str = "src/tests/test_locality/cases";

#[cfg(test)]
mod integration_tests {
    use super::CASES;
    use crate::tests::test_util::{build_project_and_read_rc_ir, setup_case_projects};
    use std::path::Path;

    /// Build the case project with `--emit-rc-ir Main` and return the dumped RC IR of the `Main`
    /// module. The build works at the `max` optimization level, the only one the locality pass runs
    /// at.
    fn emit_main_rc_ir(project_dir: &Path) -> String {
        build_project_and_read_rc_ir(project_dir, "Main", "rc_ir.Main.post.txt")
    }

    /// Every variable the dump binds under the source name `source_name` — one per clone of the
    /// function it lives in, since specialization renames the locals of each clone. The variable is
    /// the token before the type in `<var> : <type> (as <source_name>)`, which is how both a `let`
    /// and a `destructure` field render.
    fn binding_vars(dump: &str, source_name: &str) -> Vec<String> {
        let marker = format!("(as {})", source_name);
        let mut vars = vec![];
        for line in dump.lines() {
            for (at, _) in line.match_indices(&marker) {
                let var = line[..at]
                    .rsplit_once(" : ")
                    .and_then(|(before, _)| before.split_whitespace().last())
                    .unwrap_or_else(|| panic!("no variable before `{}` in:\n{}", marker, line));
                vars.push(var.to_string());
            }
        }
        assert!(
            !vars.is_empty(),
            "no binding `{}` in the RC IR dump:\n{}",
            marker,
            dump
        );
        vars
    }

    /// The `retain` / `release` lines operating on any of `vars`. A line names its variable right
    /// after the keyword, followed by the end of the line, the field path, or the state tag.
    fn rc_lines<'a>(dump: &'a str, vars: &[String]) -> Vec<&'a str> {
        dump.lines()
            .filter(|line| {
                let t = line.trim_start();
                ["retain ", "release "].iter().any(|op| {
                    t.strip_prefix(op).is_some_and(|rest| {
                        vars.iter().any(|v| {
                            rest == v
                                || rest
                                    .strip_prefix(v.as_str())
                                    .is_some_and(|tail| tail.starts_with([' ', '.']))
                        })
                    })
                })
            })
            .collect()
    }

    /// The `let` lines whose right-hand side is the operation `op` and which mention `value` — a
    /// variable of the dump, or the prefix a global's mangled name starts with. The value may be an
    /// operand of the operation or the binding it produces, since either identifies the site the
    /// source wrote.
    fn op_lines<'a>(dump: &'a str, op: &str, value: &str) -> Vec<&'a str> {
        let call = format!("= {}(", op);
        dump.lines()
            .filter(|line| line.contains(&call) && line.contains(value))
            .collect()
    }

    /// Assert that every application of `op` involving `value` carries the state tag `expected` (the
    /// empty string for an operation that must keep the runtime dispatch), and that there is at least
    /// one such application to judge. An application lending its result (tagged `@lent`) counts no
    /// reference, so it has no state to judge.
    fn assert_op_state(dump: &str, op: &str, value: &str, expected: &str) {
        let lines: Vec<&str> = op_lines(dump, op, value)
            .into_iter()
            .filter(|line| !line.contains(" @lent"))
            .collect();
        assert!(
            !lines.is_empty(),
            "no `{}` involving `{}` in the RC IR dump, so this case asserts nothing:\n{}",
            op,
            value,
            dump
        );
        for line in &lines {
            let tag = line.split_once('@').map_or("", |(_, t)| t.trim_end());
            assert_eq!(
                tag, expected,
                "`{}` involving `{}` should be tagged {:?}, but a line reads:\n{}",
                op, value, expected, line
            );
        }
    }

    /// Assert that every reference-counting operation on the value bound as `source_name` carries
    /// the state tag `expected` (the empty string for an operation that must keep the runtime
    /// dispatch), and that there is at least one such operation to judge.
    fn assert_rc_state(dump: &str, source_name: &str, expected: &str) {
        let vars = binding_vars(dump, source_name);
        let lines = rc_lines(dump, &vars);
        assert!(
            !lines.is_empty(),
            "`{}` is bound as {:?} but nothing counts a reference to it, so this case asserts \
             nothing:\n{}",
            source_name,
            vars,
            dump
        );
        for line in &lines {
            let tag = line.split_once('@').map_or("", |(_, t)| t.trim_end());
            assert_eq!(
                tag, expected,
                "the reference counting on `{}` should be tagged {:?}, but a line reads:\n{}",
                source_name, expected, line
            );
        }
    }

    /// Verifies the three-point chain on the one program that separates it from a two-point one, and
    /// the two doors a program can walk through without naming a global.
    #[test]
    fn test_locality_doors() {
        let (_temp_dir, project_dir) = setup_case_projects(CASES, "doors");
        let dump = emit_main_rc_ir(&project_dir);

        // An array of numbers built here reaches nothing but its own storage.
        assert_rc_state(&dump, "fresh", "deeplocal");

        // An array built here whose elements are the global: its storage is freshly allocated, so
        // its own reference count is counted directly, while nothing is claimed about what it
        // holds. Collapsing the two facts would lose one of these two assertions — a lattice
        // tracking only reachability would leave the container itself dispatching, and one tracking
        // only the root would hand out the element below as local.
        assert_rc_state(&dump, "mixed", "local");
        assert_rc_state(&dump, "elem", "");

        // A field taken out of a global unboxed struct is part of the global's graph, which
        // reference counting skips.
        assert_rc_state(&dump, "p", "global");
        assert_rc_state(&dump, "q", "global");

        // The global on one branch and an array built here on the other: only what holds of
        // everything the value may be holds of it, so the release keeps its dispatch.
        assert_rc_state(&dump, "either", "");

        // The global on one branch and a field of a global on the other: global whichever it is.
        assert_rc_state(&dump, "both_global", "global");

        // A value rebuilt from a retained pointer may name anything, including a global's graph or
        // an object another thread holds.
        assert_rc_state(&dump, "restored", "");

        // The reference counting an operation performs inside itself, on the same operation applied
        // to a local container and to the global. Appending to a fresh array retains the value it
        // takes in, so appending the global counts a global object, which is skipped, while
        // appending a number counts nothing and stays local.
        assert_op_state(&dump, "array_append_value[unique]", "Main::g#", "global");
        let fresh = binding_vars(&dump, "fresh");
        assert_op_state(&dump, "array_append_value[unique]", &fresh[0], "local");

        // Reading a boxed element out of the array that holds the global retains that element.
        let mixed = binding_vars(&dump, "mixed");
        assert_op_state(&dump, "array_get", &mixed[0], "");

        // Overwriting an element releases the element it replaces, which the array's own locality
        // says nothing about: the write over the array holding the global keeps its dispatch, and
        // the same write over an array of locally built elements drops it. This is the one
        // reference-counting target that turns on the deep fact alone.
        let overwritten = binding_vars(&dump, "overwritten");
        let rewritten = binding_vars(&dump, "rewritten");
        assert_op_state(&dump, "array_set[unique]", &overwritten[0], "");
        assert_op_state(&dump, "array_set[unique]", &rewritten[0], "local");
    }

    /// Verifies the annotation of an operation's internal reference counting on the two shapes that
    /// take a boxed value out of a boxed container — a struct field and a union payload, read by
    /// `as` and by the variant arm of a `match`. The source writes each shape once and reaches it
    /// twice, with a container built here and with a global, so the pair turns on the container's
    /// locality alone.
    #[test]
    fn test_locality_of_a_read_out_of_a_boxed_container() {
        let (_temp_dir, project_dir) = setup_case_projects(CASES, "containers");
        let dump = emit_main_rc_ir(&project_dir);

        let local_pair = binding_vars(&dump, "local_pair");
        let local_holder = binding_vars(&dump, "local_holder");

        assert_op_state(&dump, "struct_get_0", &local_pair[0], "local");
        assert_op_state(&dump, "struct_get_1", &local_pair[0], "local");
        assert_op_state(&dump, "union_as_0", &local_holder[0], "local");
        assert_op_state(&dump, "union_as_known_0", &local_holder[0], "local");

        assert_op_state(&dump, "struct_get_0", "Main::gpair#", "global");
        assert_op_state(&dump, "struct_get_1", "Main::gpair#", "global");
        assert_op_state(&dump, "union_as_known_0", "Main::gholder#", "global");
    }

    /// Verifies that what a field getter or the variant arm of a `match` takes out of a global's
    /// boxed container is itself global, so the reference counting on it after that read is dropped
    /// as well.
    #[test]
    fn test_a_value_taken_out_of_a_global_is_global() {
        let (_temp_dir, project_dir) = setup_case_projects(CASES, "containers");
        let dump = emit_main_rc_ir(&project_dir);

        let fields: Vec<String> = ["struct_get_0", "struct_get_1"]
            .iter()
            .flat_map(|getter| op_lines(&dump, getter, "Main::gpair#"))
            .filter_map(|line| line.trim_start().strip_prefix("let "))
            .filter_map(|rest| rest.split_whitespace().next().map(str::to_string))
            .collect();
        let payloads: Vec<String> = op_lines(&dump, "union_as_known_0", "Main::gholder#")
            .into_iter()
            .filter_map(|line| line.trim_start().strip_prefix("let "))
            .filter_map(|rest| rest.split_whitespace().next().map(str::to_string))
            .collect();
        for (what, vars) in [
            ("field of `gpair`", &fields),
            ("payload of `gholder`", &payloads),
        ] {
            let lines = rc_lines(&dump, vars);
            assert!(
                !lines.is_empty(),
                "nothing counts a reference to a {} ({:?}), so this case asserts nothing:\n{}",
                what,
                vars,
                dump
            );
            for line in &lines {
                assert!(
                    line.trim_end().ends_with(" @global"),
                    "the reference counting on a {} should be dropped as global, but a line \
                     reads:\n{}",
                    what,
                    line
                );
            }
        }
    }

    /// Verifies that handing a callback a raw pointer into an array of boxed elements costs the array
    /// its deep fact while keeping its root: the callback may write a reference to anything through
    /// that pointer, so the array's own storage is still counted directly, and an element read out of
    /// it afterwards is not. A payload of scalars reaches nothing and keeps both facts.
    #[test]
    fn test_locality_of_an_array_written_through_a_raw_pointer() {
        let (_temp_dir, project_dir) = setup_case_projects(CASES, "containers");
        let dump = emit_main_rc_ir(&project_dir);

        // The array comes back force-uniqued, so its own reference count is counted directly.
        assert_rc_state(&dump, "planted", "local");

        // What it holds is another matter, so reading an element keeps the runtime dispatch.
        let planted = binding_vars(&dump, "planted");
        assert_op_state(&dump, "array_get", &planted[0], "");

        // A payload of scalars holds no reference for the callback to overwrite, so the same write
        // costs the array nothing and it comes back proved local all the way down.
        assert_rc_state(&dump, "scalars", "deeplocal");
    }

    /// Verifies that reading one field out of an unboxed struct releases a field nobody named with
    /// the runtime dispatch when that field holds a global. The read takes the struct apart and drops
    /// the fields it does not hand out, so what those hold decides the answer even though the struct
    /// itself was built by the program.
    #[test]
    fn test_locality_of_a_read_out_of_an_unboxed_struct() {
        let (_temp_dir, project_dir) = setup_case_projects(CASES, "unbox_struct");
        let dump = emit_main_rc_ir(&project_dir);

        let dropped: Vec<String> = vars_of_type(&dump, "Main::Both")
            .iter()
            .flat_map(|both| destructure_field_vars(&dump, both, 1))
            .collect();
        let releases: Vec<&str> = rc_lines(&dump, &dropped)
            .into_iter()
            .filter(|line| line.trim_start().starts_with("release "))
            .collect();
        assert!(
            !releases.is_empty(),
            "no `release` of the field `dropped` taken out of a `Both`, so this case asserts \
             nothing:\n{}",
            dump
        );
        for line in &releases {
            assert!(
                !line.contains('@'),
                "the field `dropped` holds a global, so its release should keep the dispatch, but a \
                 line reads:\n{}",
                line
            );
        }
    }

    /// Every variable the dump gives the type `ty`, as a parameter or a binding: the token before
    /// ` : <ty> ` wherever that is written.
    fn vars_of_type(dump: &str, ty: &str) -> Vec<String> {
        let marker = format!(" : {} ", ty);
        let mut vars = vec![];
        for line in dump.lines() {
            for (at, _) in line.match_indices(&marker) {
                let var = line[..at].rsplit([' ', '(']).next().unwrap();
                vars.push(var.to_string());
            }
        }
        vars
    }

    /// The variables every `destructure` of `container` binds to field `field_idx`.
    fn destructure_field_vars(dump: &str, container: &str, field_idx: usize) -> Vec<String> {
        let arm = format!(".{} -> ", field_idx);
        dump.lines()
            .filter_map(|line| {
                let rest = line.trim_start().strip_prefix("destructure ")?;
                let fields = rest.strip_prefix(container)?.strip_prefix(" {")?;
                let (_, bound) = fields.split_once(&arm)?;
                bound.split_whitespace().next().map(str::to_string)
            })
            .collect()
    }

    /// The names the dump gives the clones of `source_name`, in no particular order. A clone keyed
    /// on the least informative inputs keeps the original name; every other key gets a fresh one.
    /// The borrowing version a caller reaches where it keeps its argument is a function of its own
    /// and is cloned on its own, so it and its clones are left out.
    fn clone_names<'a>(dump: &'a str, source_name: &str) -> Vec<&'a str> {
        dump.lines()
            .filter_map(|line| line.strip_prefix("fn "))
            .filter_map(|rest| rest.split_once('('))
            .map(|(name, _)| name)
            .filter(|name| name.starts_with(source_name) && !name.contains("#borrow"))
            .collect()
    }

    /// Verifies that a function reached with several input localities is cloned per key, and that
    /// the gate carries that over a function which counts no reference of its own. Leaving such a
    /// forwarder canonical would key its callee on the least informative inputs and lose the proof
    /// for every caller reaching the callee through it.
    #[test]
    fn test_a_function_is_cloned_per_input_locality() {
        let (_temp_dir, project_dir) = setup_case_projects(CASES, "clones");
        let dump = emit_main_rc_ir(&project_dir);

        // Three localities reach them: built here elements and all, built here holding the global,
        // and the global itself. The third keeps the original name, so two clones join it. Only one
        // of the mutually recursive pair survives as a function of its own, the other being inlined
        // into it.
        for f in ["Main::odd_step", "Main::forward"] {
            let names = clone_names(&dump, f);
            assert_eq!(
                names.len(),
                3,
                "`{}` should have the canonical version and two clones, but the dump has {:?}:\n{}",
                f,
                names,
                dump
            );
        }
    }

    /// Verifies that a function reached with more input localities than the budget allows stops
    /// being cloned instead of being cloned for each. The keys reachable here are the product of six
    /// arguments' localities, which is more than any program has use for and more than a compilation
    /// can afford: the calls past the budget route to the canonical version, which proves nothing
    /// and therefore keeps every dispatch it had.
    #[test]
    fn test_the_clones_of_one_function_are_bounded() {
        let (_temp_dir, project_dir) = setup_case_projects(CASES, "clone_budget");
        let dump = emit_main_rc_ir(&project_dir);

        let names = clone_names(&dump, "Main::work");
        assert!(
            names.len() <= 20,
            "`Main::work` is reached with the product of six arguments' localities, and the budget \
             should stop its clones well before that, but the dump has {} of them",
            names.len()
        );
    }

    /// Verifies that the boxed leaves of one argument carry their own keys. A clone reached with a
    /// pair whose first element was built by the program and whose second is the global counts the
    /// first directly and leaves the second reading the state, which a key held per value rather
    /// than per leaf could not express.
    #[test]
    fn test_the_leaves_of_one_argument_are_keyed_apart() {
        let (_temp_dir, project_dir) = setup_case_projects(CASES, "shapes");
        let dump = emit_main_rc_ir(&project_dir);

        let releases: Vec<&str> = dump
            .lines()
            .map(str::trim_start)
            .filter(|line| line.starts_with("release "))
            .collect();
        let keyed_apart = releases
            .iter()
            .any(|deep| match deep.strip_suffix(".0 @deeplocal") {
                Some(head) => {
                    let dispatching = format!("{}.1", head);
                    releases.iter().any(|line| *line == dispatching)
                }
                None => false,
            });
        assert!(
            keyed_apart,
            "no binding has its first leaf counted directly and its second reading the state, so \
             this case says nothing about a key held per leaf:\n{}",
            dump
        );
    }

    /// Verifies that the function of a closure is cloned for the locality of what the closure holds,
    /// though only indirect calls reach it, and that the function of a closure a global reaches is
    /// not: the global's initializer marks what that closure holds after the closure is made.
    #[test]
    fn test_a_closure_carries_the_clone_for_its_capture() {
        let (_temp_dir, project_dir) = setup_case_projects(CASES, "closure_captures");
        let dump = emit_main_rc_ir(&project_dir);

        // The versions of the function of `step`, for the steppers tagged with a value of `tag`.
        let versions_of_step = |tag: &str| -> Vec<&str> {
            let result = format!(" -> Main::Stepper {}:", tag);
            dump.lines()
                .filter(|line| line.ends_with(&result))
                .filter_map(|line| line.strip_prefix("fn ")?.split_once('('))
                .map(|(name, _)| name)
                .filter(|name| name.starts_with("Main::stepper#") && name.contains("::closure#"))
                .collect()
        };
        let kept = versions_of_step("Std::Bool");
        assert!(
            !kept.is_empty() && kept.iter().all(|name| !name.contains("#l")),
            "a closure a global reaches should carry the canonical version, but the versions are \
             {:?}:\n{}",
            kept,
            dump
        );
        let local = versions_of_step("Std::I64");
        assert!(
            local.iter().any(|name| name.contains("#l")),
            "a closure holding local objects should carry a clone, but the versions are {:?}:\n{}",
            local,
            dump
        );
    }

    /// Verifies that a function which only hands its parameter to a closure is cloned for that
    /// parameter, so that the closure carries the clone for what the caller passed. Leaving such a
    /// function canonical would lose the proof inside the closure.
    #[test]
    fn test_a_function_making_a_closure_is_cloned_for_what_the_closure_holds() {
        let (_temp_dir, project_dir) = setup_case_projects(CASES, "closure_captures_carried");
        let dump = emit_main_rc_ir(&project_dir);

        let row = binding_vars(&dump, "row");
        assert_op_state(&dump, "array_get", &row[0], "local");
    }

    /// Verifies that a threaded build proves the locality of what nothing puts into the threaded
    /// state, and proves nothing of what `pack_for_thread` does.
    #[test]
    fn test_locality_of_a_threaded_build() {
        let (_temp_dir, project_dir) = setup_case_projects(CASES, "published_dump");
        let dump = emit_main_rc_ir(&project_dir);

        assert_rc_state(&dump, "fresh", "deeplocal");
        assert_rc_state(&dump, "packed", "");
    }

    /// Verifies that a threaded build proves nothing of a value handed to foreign code, even where
    /// the program itself puts nothing into the threaded state.
    #[test]
    fn test_locality_of_a_value_handed_to_foreign_code_in_a_threaded_build() {
        let (_temp_dir, project_dir) = setup_case_projects(CASES, "published_handed_dump");
        let dump = emit_main_rc_ir(&project_dir);

        assert_rc_state(&dump, "fresh", "deeplocal");
        assert_rc_state(&dump, "handed", "");
    }

    /// Verifies that the release borrow-ification leaves on a global is dropped as global. Reference
    /// counting is inserted for locals, but the borrow rewrite adds a release naming whatever was
    /// passed at a borrowed position — a global included — so resolving an operand by whether it is
    /// a local binding is what stands between the pass and a global counted as local.
    #[test]
    fn test_release_of_a_global_is_dropped() {
        let (_temp_dir, project_dir) = setup_case_projects(CASES, "global_release");
        let dump = emit_main_rc_ir(&project_dir);

        let named_global: Vec<&str> = dump
            .lines()
            .filter(|l| {
                let t = l.trim_start();
                t.starts_with("release Main::g#") || t.starts_with("retain Main::g#")
            })
            .collect();
        // The release is what the borrow rewrite leaves, so it has to be there in its own right:
        // a retain alone would satisfy a check for "some reference counting on the global" while
        // the shape this case exists for had disappeared.
        assert!(
            named_global
                .iter()
                .any(|l| l.trim_start().starts_with("release Main::g#")),
            "borrow-ification should leave a release naming the global, but the dump has none:\n{}",
            dump
        );
        for line in &named_global {
            assert!(
                line.trim_end().ends_with(" @global"),
                "the reference counting on a global must be dropped as global:\n{}",
                line
            );
        }
    }
}

/// The same case programs, compiled and run in process. Development mode puts a state check at every
/// site the analysis annotated, so running these turns each conclusion the dump tests read into a
/// claim the program itself has to satisfy.
#[cfg(test)]
mod runtime_tests {
    use super::CASES;
    use crate::configuration::Configuration;
    use crate::tests::test_util::{
        build_library, run_source_capture, setup_case_projects, skipped_on_wasm, test_source,
    };
    use std::fs;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Mutex;
    use std::thread;

    /// How many of the `global_reads` programs are compiled and run at once.
    const GLOBAL_READS_WORKERS: usize = 6;

    /// Verifies that the annotations on a program walking all three doors out of the local state
    /// hold at run time — a global read directly, out of a container and out of a global struct, and
    /// a value rebuilt from a retained pointer.
    #[test]
    fn test_annotations_of_the_doors_hold_at_run_time() {
        let source = include_str!("test_locality/cases/doors/main.fix");
        test_source(source, Configuration::develop_mode());
    }

    /// Verifies that the annotations on reads out of a boxed struct and a boxed union hold at run
    /// time, over a container built by the program and the same shape over a global.
    #[test]
    fn test_annotations_of_reads_out_of_boxed_containers_hold_at_run_time() {
        let source = include_str!("test_locality/cases/containers/main.fix");
        test_source(source, Configuration::develop_mode());
    }

    /// Verifies that the annotations hold at run time where borrow-ification leaves a release naming
    /// the global itself.
    #[test]
    fn test_annotations_of_a_borrowed_global_hold_at_run_time() {
        let source = include_str!("test_locality/cases/global_release/main.fix");
        test_source(source, Configuration::develop_mode());
    }

    /// Verifies that the annotation holds at run time where an unboxed struct drops a field holding
    /// a global. The drop happens inside the operation, so the state check at the operation is what
    /// catches an operand the declaration failed to name.
    #[test]
    fn test_annotations_of_a_dropped_global_field_hold_at_run_time() {
        let source = include_str!("test_locality/cases/unbox_struct/main.fix");
        test_source(source, Configuration::develop_mode());
    }

    /// Verifies that the annotations of a cloned function hold at run time, at every key its callers
    /// reach it with. A clone's annotations rest on the inputs its key names, so a call routed to
    /// the wrong clone is what the state check catches here.
    #[test]
    fn test_annotations_of_every_clone_hold_at_run_time() {
        let source = include_str!("test_locality/cases/clones/main.fix");
        test_source(source, Configuration::develop_mode());
    }

    /// Verifies that the annotations hold at run time across a global's initializer. An initializer
    /// runs at the first read of the global, with the frame that reached it suspended and that
    /// frame's own bindings live, and it marks its whole result graph global — so this is where a
    /// binding's locality would change under the analysis if anything could make it.
    #[test]
    fn test_annotations_hold_across_a_lazy_initializer() {
        let source = include_str!("test_locality/cases/lazy_init/main.fix");
        test_source(source, Configuration::develop_mode());
    }

    /// Verifies that the annotations hold at run time where the budget sent some calls to the
    /// canonical version. A clone and the canonical version answer differently by construction, so
    /// a call that fell back has to be reading the state everywhere its clone would not have.
    #[test]
    fn test_annotations_hold_where_the_clone_budget_falls_back() {
        let source = include_str!("test_locality/cases/clone_budget/main.fix");
        test_source(source, Configuration::develop_mode());
    }

    /// Verifies that the annotations hold at run time on the shapes that carry a key per leaf, and
    /// on the paths a trait dictionary, a destructor and a clone the uniqueness pass made first
    /// take to a reference-counting site.
    #[test]
    fn test_annotations_of_leaf_keyed_shapes_hold_at_run_time() {
        let source = include_str!("test_locality/cases/shapes/main.fix");
        test_source(source, Configuration::develop_mode());
    }

    /// Verifies that the annotations of a threaded build hold at run time where `pack_for_thread`
    /// or `mark_threaded` puts objects into the threaded state that other bindings still reach: the
    /// packed value itself, a value it holds, a parameter of a function that packs it, a value a
    /// function's result holds, a payload taken out by a `match`, a captured value, a value a
    /// closure captures and packs, a value handed to foreign code and rebuilt, a value marked
    /// threaded in place, a value marked in a global's initializer, a value a closure value hands
    /// back, a boxed union bound whole by a `match`, and a value a function makes and returns along
    /// with another binding reaching it.
    #[test]
    fn test_annotations_hold_where_a_value_is_packed_for_a_thread() {
        if skipped_on_wasm("threads") {
            return;
        }
        let source = include_str!("test_locality/cases/published/main.fix");
        let mut config = Configuration::develop_mode();
        config.threaded = true;
        test_source(source, config);
    }

    /// Verifies that the annotations of a threaded build hold at run time where a value handed to
    /// foreign code comes back along a path no rebuild in the walked code shows: from a closure value
    /// that rebuilds it, and written through a pointer into a container.
    #[test]
    fn test_annotations_hold_where_a_value_handed_to_foreign_code_comes_back_unseen() {
        if skipped_on_wasm("threads") {
            return;
        }
        let source = include_str!("test_locality/cases/published_foreign/main.fix");
        let mut config = Configuration::develop_mode();
        config.threaded = true;
        test_source(source, config);
    }

    /// Verifies that the annotations of a threaded build hold at run time where the program puts
    /// nothing into the threaded state itself and hands a value to another Fix image that does.
    #[test]
    fn test_annotations_hold_where_another_image_marks_a_handed_value_threaded() {
        if skipped_on_wasm("threads") {
            return;
        }
        let (_temp_dir, case_dir) = setup_case_projects(CASES, "handed_to_another_image");
        let library = build_library(&case_dir.join("marker"), "max", &[]);

        let source = include_str!("test_locality/cases/handed_to_another_image/main.fix");
        let mut config = Configuration::develop_mode();
        config.threaded = true;
        config.ld_flags = vec![library.to_str().unwrap().to_string()];
        test_source(source, config);
    }

    /// Verifies that the annotations of a threaded build hold at run time where a destructor packs
    /// the value it is given, which reaches it from a call the analysis does not see.
    #[test]
    fn test_annotations_hold_where_a_destructor_packs_its_value() {
        if skipped_on_wasm("threads") {
            return;
        }
        let source = include_str!("test_locality/cases/published_unseen/main.fix");
        let mut config = Configuration::develop_mode();
        config.threaded = true;
        test_source(source, config);
    }

    /// Run `source` as a threaded build in development mode, where the target has threads.
    fn test_threaded_source(source: &str) {
        if skipped_on_wasm("threads") {
            return;
        }
        let mut config = Configuration::develop_mode();
        config.threaded = true;
        test_source(source, config);
    }

    /// Verifies that the annotations inside the functions closures carry hold at run time, where the
    /// closures stay closure values and where a global holds one an indirect call made.
    #[test]
    fn test_annotations_inside_closures_hold_at_run_time() {
        let source = include_str!("test_locality/cases/closure_captures/main.fix");
        test_source(source, Configuration::develop_mode());
    }

    /// Verifies that the annotations inside the functions closures carry hold at run time where a
    /// global holds the closure: one its initializer hands to foreign code and takes back, one made by
    /// the function an operation applies, and ones put into a struct and taken out of it.
    #[test]
    fn test_annotations_inside_closures_a_global_holds_hold_at_run_time() {
        let source = include_str!("test_locality/cases/closure_captures_held/main.fix");
        test_source(source, Configuration::develop_mode());
    }

    /// Verifies that the annotations inside the functions closures carry hold at run time where a
    /// global holds a closure that came through a parameter whose callers the analysis does not see.
    #[test]
    fn test_annotations_inside_closures_hold_where_a_closure_comes_from_an_unseen_caller() {
        let source = include_str!("test_locality/cases/closure_captures_unseen/main.fix");
        test_source(source, Configuration::develop_mode());
    }

    /// Verifies that the annotations inside the functions closures carry hold at run time where what a
    /// closure holds is packed for a thread: through the closure where it is made, through a parameter,
    /// as the payload a `match` takes out, and as a value another closure captures, and through the
    /// binding of the captured value.
    #[test]
    fn test_annotations_inside_closures_hold_where_a_capture_is_packed() {
        test_threaded_source(include_str!(
            "test_locality/cases/closure_captures_packed/main.fix"
        ));
    }

    /// Verifies that the annotations inside the functions closures carry hold at run time where a
    /// closure value returns a closure beside the value it holds, and that value alone is packed.
    #[test]
    fn test_annotations_inside_closures_hold_where_a_value_returned_beside_one_is_packed() {
        test_threaded_source(include_str!(
            "test_locality/cases/closure_captures_beside/main.fix"
        ));
    }

    /// Verifies the programs under `test_locality/global_reads`, each reading globals in a shape
    /// ordinary code does not take: odd type shapes, joins with local values, values passed through
    /// ops, closures, destructors and recursion. Development mode puts a state check at every site
    /// annotated global or local, and memcheck watches the run, so a site that drops the count of an
    /// object that is counted stops the program; the output has to be the one recorded beside it in
    /// `expected.txt`. A new program joins the set by adding its directory.
    #[test]
    fn test_unusual_reads_of_globals_hold_at_run_time() {
        let dir =
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src/tests/test_locality/global_reads");
        let mut cases: Vec<PathBuf> = fs::read_dir(&dir)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|path| path.is_dir())
            .collect();
        cases.sort();
        assert!(!cases.is_empty(), "no program under {}", dir.display());
        let next = AtomicUsize::new(0);
        let failures = Mutex::new(vec![]);
        thread::scope(|scope| {
            for _ in 0..GLOBAL_READS_WORKERS {
                scope.spawn(|| loop {
                    let i = next.fetch_add(1, Ordering::SeqCst);
                    let Some(case) = cases.get(i) else {
                        break;
                    };
                    let source = fs::read_to_string(case.join("main.fix")).unwrap();
                    let expected = fs::read_to_string(case.join("expected.txt")).unwrap();
                    let output = run_source_capture(&source, Configuration::develop_mode());
                    let stdout = String::from_utf8_lossy(&output.stdout);
                    if !output.status.success() || stdout != expected {
                        failures.lock().unwrap().push(format!(
                            "{}: {}\nstdout:\n{}\nexpected:\n{}\nstderr:\n{}",
                            case.file_name().unwrap().to_string_lossy(),
                            output.status,
                            stdout,
                            expected,
                            String::from_utf8_lossy(&output.stderr)
                        ));
                    }
                });
            }
        });
        let failures = failures.into_inner().unwrap();
        assert!(failures.is_empty(), "{}", failures.join("\n\n"));
    }
}
