//! Tests for RC IR bounds-check elimination: which range checks the emitted program no longer
//! makes, read from the `--emit-rc-ir` dump, and that every index it no longer checks is in range.

use crate::tests::test_util::{
    build_run_and_read_rc_ir, build_within_instructions_and_run, rc_ir_function_bodies_naming_all,
    runtime_checked_config, source_with_a_runtime_zero, test_source_fail,
};

/// The bodies of the functions in `dump` that the loop `loop_fn` became where it returns
/// `result_ty`. The result type tells a case's loop apart from the loops the standard library runs
/// to print its answer.
fn loop_bodies(dump: &str, loop_fn: &str, result_ty: &str) -> Vec<String> {
    rc_ir_function_bodies_naming_all(
        dump,
        &[&format!("fn {}", loop_fn), &format!(") -> {}:", result_ty)],
    )
}

/// The bodies of the functions in `dump` that contain `text`.
fn bodies_containing(dump: &str, text: &str) -> Vec<String> {
    let mut bodies = rc_ir_function_bodies_naming_all(dump, &[]);
    bodies.retain(|body| body.contains(text));
    bodies
}

/// Assert that some body among `bodies` makes the operation `op` with its range check dropped, and
/// none makes it with the check, where `what` names the loop in a failure message. The dump appends
/// `[in_range]` to the name of an operation whose range check is dropped, and then `[unique]` to one
/// whose uniqueness check is dropped.
fn assert_check_dropped(bodies: &[String], op: &str, what: &str) {
    let unchecked = format!("= {}[in_range]", op);
    let checked = [format!("= {}(", op), format!("= {}[unique]", op)];
    assert!(
        bodies.iter().any(|body| body.contains(&unchecked)),
        "no {} makes `{}`, so the case no longer has the shape it is written around:\n{}",
        what,
        op,
        bodies.join("\n")
    );
    for body in bodies {
        assert!(
            !checked.iter().any(|c| body.contains(c)),
            "{} still checks its index against the array's size:\n{}",
            what,
            body
        );
    }
}

/// `range(0, arr.@size).fold` reads `arr.@(i)` with no range check: the loop is entered with the
/// counter at 0 and the bound at the size of the array it captured, and calls itself with the
/// counter one larger under the guard that it is below the bound.
#[test]
fn test_read_over_the_arrays_own_range_is_unchecked() {
    let source = r#"
        module Main;

        main : IO () = (
            let arr = Array::from_map(10, |i| i * 3);
            let sum = Iterator::range(0, arr.@size).fold(0, |i, acc| acc + arr.@(i));
            println(sum.to_string)
        );
    "#;
    let dump = build_run_and_read_rc_ir(
        source,
        "max",
        "135",
        "a fold reading an array over its own range",
    );
    assert_check_dropped(
        &loop_bodies(&dump, "Std::Iterator::fold", "Std::I64"),
        "array_check_range",
        "the fold reading the array",
    );
}

/// A loop threading an array through its calls writes `arr.set(i, ..)` with no range check: `set`
/// returns an array of the size of the one it was given, so the bound the loop was entered with
/// stays the size of the array each call receives.
#[test]
fn test_write_over_the_arrays_own_range_is_unchecked() {
    let source = r#"
        module Main;

        main : IO () = (
            let arr = Array::fill(6, 0);
            let arr = Iterator::range(0, arr.@size).fold(arr, |i, arr| arr.set(i, i * i));
            println(arr.to_string)
        );
    "#;
    let dump = build_run_and_read_rc_ir(
        source,
        "max",
        "[0, 1, 4, 9, 16, 25]",
        "a fold writing an array over its own range",
    );
    assert_check_dropped(
        &loop_bodies(&dump, "Std::Iterator::fold", "Std::Array Std::I64"),
        "array_set",
        "the fold writing the array",
    );
}

/// A `loop` that stops where its counter equals the array's size reads `arr.@(i)` with no range
/// check: the counter is at most the size at every call, so in the arm where it differs from the
/// size it is below it.
#[test]
fn test_loop_stopping_at_the_size_reads_unchecked() {
    let source = r#"
        module Main;

        main : IO () = (
            let arr = Array::from_map(5, |i| i + 1);
            let sum = loop((0, 0), |(i, acc)|
                if i == arr.@size { break $ acc } else { continue $ (i + 1, acc + arr.@(i)) }
            );
            println(sum.to_string)
        );
    "#;
    let dump = build_run_and_read_rc_ir(
        source,
        "max",
        "15",
        "a loop stopping where its counter equals the array's size",
    );
    assert_check_dropped(
        &loop_bodies(&dump, "Std::loop", "Std::I64"),
        "array_check_range",
        "the loop reading the array",
    );
}

/// A fold over a range one longer than the array stops at the read past the end.
#[test]
fn test_read_past_the_end_stops() {
    let source = r#"
        module Main;

        main : IO () = (
            let arr = Array::from_map(10, |i| i * 3);
            let sum = Iterator::range(0, arr.@size + 1).fold(0, |i, acc| acc + arr.@(i));
            println(sum.to_string)
        );
    "#;
    test_source_fail(
        source,
        runtime_checked_config(),
        "Index out of range: index=10, size=10",
    );
}

/// A fold over a range starting below 0 stops at the read before the start.
#[test]
fn test_read_before_the_start_stops() {
    let source = r#"
        module Main;

        main : IO () = (
            let arr = Array::from_map(10, |i| i * 3);
            let sum = Iterator::range(-1, arr.@size).fold(0, |i, acc| acc + arr.@(i));
            println(sum.to_string)
        );
    "#;
    test_source_fail(
        source,
        runtime_checked_config(),
        "Index out of range: index=-1, size=10",
    );
}

/// A loop whose array shrinks as it runs stops at the write past the end of the shrunk array: the
/// bound the loop was entered with is the size of the array before it shrank.
#[test]
fn test_write_into_a_shrinking_array_stops() {
    let source = r#"
        module Main;

        main : IO () = (
            let arr = Array::fill(6, 0);
            let arr = Iterator::range(0, arr.@size).fold(arr, |i, arr| arr.pop_back.set(i, i));
            println(arr.to_string)
        );
    "#;
    test_source_fail(source, runtime_checked_config(), "Index out of range");
}

/// A read after an `if` on whether the counter is below the size keeps its range check: what the
/// branch learned holds only inside it, and the read past the end still stops the program.
#[test]
fn test_guard_holds_only_inside_its_arm() {
    let source = r#"
        module Main;

        main : IO () = (
            let arr = Array::from_map(10, |i| i * 3);
            let sum = Iterator::range(0, arr.@size + 1).fold(0, |i, acc| (
                let acc = if i < arr.@size { acc + 1 } else { acc * 2 };
                acc + arr.@(i)
            ));
            println(sum.to_string)
        );
    "#;
    test_source_fail(
        source,
        runtime_checked_config(),
        "Index out of range: index=10, size=10",
    );
}

/// A function called once with the array's size as its bound and once with a bound past it stops at
/// the read one past the end, in either order: what holds of its inputs at one call proves nothing
/// at the other.
#[test]
fn test_input_facts_hold_at_every_call() {
    let sum_from = r#"
        sum_from : Array I64 -> I64 -> I64 -> I64 -> I64;
        sum_from = |arr, n, i, acc| (
            if i < n { sum_from(arr, n, i + 1, acc + arr.@(i)) } else { acc }
        );
    "#;
    for (first, second) in [
        ("arr.@size", "arr.@size + 1"),
        ("arr.@size + 1", "arr.@size"),
    ] {
        let source = format!(
            r#"
            module Main;
            {}
            main : IO () = (
                let arr = Array::from_map(10, |i| i * 3);
                let a = sum_from(arr, {}, 0, 0);
                let b = sum_from(arr, {}, 0, 0);
                println((a + b).to_string)
            );
        "#,
            sum_from, first, second
        );
        test_source_fail(
            &source,
            runtime_checked_config(),
            "Index out of range: index=10, size=10",
        );
    }
}

/// A swap whose first index is proven in range but whose second is not keeps its check, and the
/// swap one past the end stops the program.
#[test]
fn test_swap_with_one_unproven_index_stops() {
    let source = r#"
        module Main;

        main : IO () = (
            let arr = Array::from_map(6, |i| i);
            let arr = Iterator::range(0, arr.@size).fold(arr, |i, arr| arr.swap(i, i + 1));
            println(arr.to_string)
        );
    "#;
    test_source_fail(
        source,
        runtime_checked_config(),
        "Index out of range: index=6, size=6",
    );
}

/// A fold threading an array through `swap` and `set` at its counter makes neither check: `swap`
/// returns an array of the size of the one it was given, like `set`.
#[test]
fn test_swap_over_the_arrays_own_range_is_unchecked() {
    let source = r#"
        module Main;

        main : IO () = (
            let arr = Array::from_map(6, |i| i);
            let arr = Iterator::range(0, arr.@size).fold(arr, |i, arr| arr.swap(i, i).set(i, i * i));
            println(arr.to_string)
        );
    "#;
    let dump = build_run_and_read_rc_ir(
        source,
        "max",
        "[0, 1, 4, 9, 16, 25]",
        "a fold swapping and writing an array over its own range",
    );
    let bodies = loop_bodies(&dump, "Std::Iterator::fold", "Std::Array Std::I64");
    assert_check_dropped(&bodies, "array_swap", "the fold swapping the array");
    assert_check_dropped(&bodies, "array_set", "the fold writing the array");
}

/// A range check against a negative bound proves nothing past it: the check compares without sign,
/// so a negative index below a negative bound passes it, and a later read at that index still
/// stops the program.
#[test]
fn test_check_against_a_negative_bound_proves_nothing() {
    let body = r#"
            let arr = Array::from_map(10, |i| i * 3);
            let n = zero - 5;
            let i = Array::_check_range(zero - 6, n);
            let x = if n <= arr.@size { arr.@(i) } else { 0 };
            println(x.to_string);;
    "#;
    test_source_fail(
        &source_with_a_runtime_zero(body),
        runtime_checked_config(),
        "Index out of range: index=-6, size=10",
    );
}

/// A loop whose tuple state rotates two arrays of different sizes stops at the read past the end of
/// the shorter one: the bound it was entered with is the size of the array in the first slot only on
/// the first call, and the array there on the next call is the shorter one.
#[test]
fn test_loop_state_rotating_two_arrays_stops() {
    let source = r#"
        module Main;

        main : IO () = (
            let a = Array::fill(10, 1);
            let b = Array::fill(3, 2);
            let s = loop((0, (a.@size, a), b, 0), |(i, (n, a), b, s)| (
                if i >= n { break $ s };
                let s = s + a.@(i);
                continue $ (i + 1, (n, b), a, s)
            ));
            println(s.to_string)
        );
    "#;
    test_source_fail(
        source,
        runtime_checked_config(),
        "Index out of range: index=3, size=3",
    );
}

/// A fold over the range of one captured array that reads another, shorter captured array stops at
/// the first read past the shorter one's end: only the first one's size bounds the counter.
#[test]
fn test_fold_bounded_by_one_capture_reading_another_stops() {
    let source = r#"
        module Main;

        main : IO () = (
            let a = Array::fill(10, 1);
            let b = Array::fill(3, 2);
            let s = Iterator::range(0, a.@size).fold(0, |i, acc| acc + b.@(i));
            println(s.to_string)
        );
    "#;
    test_source_fail(
        source,
        runtime_checked_config(),
        "Index out of range: index=3, size=3",
    );
}

/// A fold threading an array through `mod` at its counter makes no range check: the punch and the
/// plug `mod` becomes return an array of the size of the one they were given.
#[test]
fn test_mod_over_the_arrays_own_range_is_unchecked() {
    let source = r#"
        module Main;

        main : IO () = (
            let arr = Array::from_map(6, |i| i);
            let arr = Iterator::range(0, arr.@size).fold(arr, |i, arr| arr.mod(i, |x| x * x));
            println(arr.to_string)
        );
    "#;
    let dump = build_run_and_read_rc_ir(
        source,
        "max",
        "[0, 1, 4, 9, 16, 25]",
        "a fold modifying an array over its own range",
    );
    assert_check_dropped(
        &loop_bodies(&dump, "Std::Iterator::fold", "Std::Array Std::I64"),
        "array_check_range",
        "the fold modifying the array",
    );
}

/// A fold whose body puts a shorter array in place of the one it threads in one arm, and keeps the
/// array in the other, stops at the write past the shorter one's end: the array after the `if` has
/// the size of neither arm's array on every run.
#[test]
fn test_write_after_an_if_that_changes_the_size_stops() {
    let source = r#"
        module Main;

        main : IO () = (
            let arr = Array::fill(6, 1);
            let arr = Iterator::range(0, arr.@size).fold(arr, |i, arr| (
                let arr = if i == 2 { Array::fill(3, 0) } else { arr };
                arr.set(i, i)
            ));
            println(arr.to_string)
        );
    "#;
    test_source_fail(
        source,
        runtime_checked_config(),
        "Index out of range: index=3, size=3",
    );
}

/// The bodies of the versions of the loop `loop_fn` that return `result_ty`, where `version_suffix`
/// is `"#verF"` for the fast versions and `"#verS"` for the slow ones.
fn version_bodies(dump: &str, loop_fn: &str, version_suffix: &str, result_ty: &str) -> Vec<String> {
    rc_ir_function_bodies_naming_all(
        dump,
        &[
            &format!("fn {}", loop_fn),
            version_suffix,
            &format!(") -> {}:", result_ty),
        ],
    )
}

/// A fold over `range(0, n)` reading a row of an array of arrays, where `n` is not the row's size,
/// reads the row with no range check in its fast version: the loop tests `n <= row.@size` once on
/// entry. Its slow version, entered where the test fails, keeps the check.
#[test]
fn test_fold_over_a_bound_unrelated_to_the_row_reads_unchecked_once_tested() {
    let source = r#"
        module Main;

        main : IO () = (
            let rows = Array::from_map(4, |r| Array::from_map(5, |c| r * 10 + c));
            let n = rows.@(0).@size;
            let total = Iterator::range(0, rows.@size).fold(0, |r, acc|
                let row = rows.@(r);
                acc + Iterator::range(0, n).fold(0, |k, s| s + row.@(k))
            );
            println(total.to_string)
        );
    "#;
    let dump = build_run_and_read_rc_ir(
        source,
        "max",
        "340",
        "a fold reading a row over a bound unrelated to the row",
    );
    assert_check_dropped(
        &version_bodies(&dump, "Std::Iterator::fold", "#verF", "Std::I64"),
        "array_check_range",
        "the fast version of the fold reading the row",
    );
    let slow = version_bodies(&dump, "Std::Iterator::fold", "#verS", "Std::I64");
    assert!(
        slow.iter()
            .any(|body| body.contains("= array_check_range(")),
        "the slow version of the fold reading the row checks no index:\n{}",
        slow.join("\n")
    );
}

/// Of the rows a fold reads over a bound tested on entry, the one shorter than the bound is read by
/// the slow version, which stops at the first index past its end.
#[test]
fn test_row_shorter_than_the_tested_bound_stops() {
    let source = r#"
        module Main;

        main : IO () = (
            let rows = Array::from_map(4, |r| Array::fill(if r == 2 { 3 } else { 5 }, r));
            let n = rows.@(0).@size;
            let total = Iterator::range(0, rows.@size).fold(0, |r, acc|
                let row = rows.@(r);
                acc + Iterator::range(0, n).fold(0, |k, s| s + row.@(k))
            );
            println(total.to_string)
        );
    "#;
    test_source_fail(
        source,
        runtime_checked_config(),
        "Index out of range: index=3, size=3",
    );
}

/// The test on the entry of a loop reads the size of an array the loop writes in place without
/// sharing it: the fast version of a fold writing an array over a bound the loop tests writes with
/// neither a range check nor a uniqueness check, the array it writes being the only reference.
#[test]
fn test_tested_loop_writes_its_array_in_place() {
    let source = r#"
        module Main;

        main : IO () = (
            let args = *get_args;
            let n = args.@size + 7;
            let arr = Array::fill(8, 0);
            let arr = Iterator::range(0, n).fold(arr, |i, arr| arr.set(i, i * i));
            println(arr.to_string)
        );
    "#;
    let dump = build_run_and_read_rc_ir(
        source,
        "max",
        "[0, 1, 4, 9, 16, 25, 36, 49]",
        "a fold writing an array over a bound the loop tests",
    );
    let fast = version_bodies(&dump, "Std::Iterator::fold", "#verF", "Std::Array Std::I64");
    assert_check_dropped(
        &fast,
        "array_set",
        "the fast version of the fold writing the array",
    );
    assert!(
        fast.iter()
            .any(|body| body.contains("= array_set[in_range][unique](")),
        "the fast version of the fold writing the array checks whether the array is shared:\n{}",
        fast.join("\n")
    );
}

/// A fold over `range(s, n)` reading a row, where neither `s` nor `n` is known to fit the row, reads
/// the row with no range check in its fast version: the loop tests both that `s` is non-negative
/// and that `n` is at most the row's size on entry.
#[test]
fn test_fold_from_a_start_of_unknown_sign_reads_unchecked_once_tested() {
    let source = r#"
        module Main;

        main : IO () = (
            let args = *get_args;
            let s = args.@size - 1;
            let rows = Array::from_map(4, |r| Array::from_map(5, |c| r * 10 + c));
            let n = rows.@(0).@size;
            let total = Iterator::range(0, rows.@size).fold(0, |r, acc|
                let row = rows.@(r);
                acc + Iterator::range(s, n).fold(0, |k, t| t + row.@(k))
            );
            println(total.to_string)
        );
    "#;
    let dump = build_run_and_read_rc_ir(
        source,
        "max",
        "340",
        "a fold reading a row from a start of unknown sign",
    );
    assert_check_dropped(
        &version_bodies(&dump, "Std::Iterator::fold", "#verF", "Std::I64"),
        "array_check_range",
        "the fast version of the fold reading the row",
    );
}

/// A fold reading a row at an index it never changes, where the index is not known to fit the row,
/// reads the row with no range check in its fast version: the loop tests on entry that the index is
/// non-negative and below the row's size.
#[test]
fn test_fold_reading_at_a_fixed_index_reads_unchecked_once_tested() {
    let source = r#"
        module Main;

        main : IO () = (
            let args = *get_args;
            let j = args.@size + 1;
            let row = Array::from_map(5, |c| c * 10);
            let total = Iterator::range(0, 3).fold(0, |i, acc| acc + i + row.@(j));
            println(total.to_string)
        );
    "#;
    let dump =
        build_run_and_read_rc_ir(source, "max", "63", "a fold reading a row at a fixed index");
    assert_check_dropped(
        &version_bodies(&dump, "Std::Iterator::fold", "#verF", "Std::I64"),
        "array_check_range",
        "the fast version of the fold reading the row",
    );
}

/// A loop that stops where `!(i < arr.@size)` holds reads `arr.@(i)` with no range check: the
/// negation of a comparison is a guard as the comparison is, with the arms the other way round.
#[test]
fn test_loop_guarded_by_a_negated_comparison_reads_unchecked() {
    let source = r#"
        module Main;

        main : IO () = (
            let arr = Array::from_map(5, |i| i * 2);
            let s = loop((0, 0), |(i, s)|
                if !(i < arr.@size) { break $ s } else { continue $ (i + 1, s + arr.@(i)) }
            );
            println(s.to_string)
        );
    "#;
    let dump = build_run_and_read_rc_ir(
        source,
        "max",
        "20",
        "a loop guarded by a negated comparison",
    );
    assert_check_dropped(
        &loop_bodies(&dump, "Std::loop", "Std::I64"),
        "array_check_range",
        "the loop reading the array",
    );
}

/// A loop whose state holds two arrays in a tuple, read at the counter over a bound the loop tests
/// against the size of each, reads both with no range check in its fast version: the test on entry
/// takes the state apart to read the sizes, and passes the state on whole.
#[test]
fn test_loop_testing_the_arrays_in_its_state_reads_unchecked() {
    let source = r#"
        module Main;

        main : IO () = (
            let args = *get_args;
            let n = args.@size + 3;
            let a = Array::from_map(5, |k| k * 3 + 1);
            let b = Array::from_map(6, |k| k * 7 + 2);
            let r = loop((0, (a, b), 0), |(i, (x, y), acc)|
                if i >= n { break $ acc + x.@size + y.@size }
                else { continue $ (i + 1, (x, y), acc + x.@(i) + y.@(i)) }
            );
            println(r.to_string)
        );
    "#;
    let dump = build_run_and_read_rc_ir(
        source,
        "max",
        "83",
        "a loop testing the arrays in its state",
    );
    assert_check_dropped(
        &version_bodies(&dump, "Std::loop", "#verF", "Std::I64"),
        "array_check_range",
        "the fast version of the loop reading the arrays in its state",
    );
}

/// Whether `dump` says of some call that it never returns. Only the entry of a split loop says so,
/// of its call of the slow version.
fn says_slow_version_never_returns(dump: &str) -> bool {
    dump.contains("= after_never_returning(")
}

/// Assert that the entry of the loop `loop_fn`, which returns an `I64`, says that its call of the
/// slow version never returns, where `what` names the loop in a failure message.
fn assert_slow_version_never_returns(dump: &str, loop_fn: &str, what: &str) {
    assert!(
        says_slow_version_never_returns(dump),
        "the entry of {} does not say that its slow version never returns:\n{}",
        what,
        loop_bodies(dump, loop_fn, "Std::I64").join("\n")
    );
}

/// A loop that reads an array at its counter on every iteration, and leaves only at its bound,
/// fails a check where the bound is past the size of the array. So the entry of the loop says that
/// its call of the slow version never returns.
#[test]
fn test_slow_version_of_loop_reading_on_every_iteration_never_returns() {
    let source = r#"
        module Main;

        main : IO () = (
            let args = *get_args;
            let n = args.@size + 3;
            let arr = Array::from_map(5, |k| k * 3 + 1);
            let total = Iterator::range(0, n).fold(0, |k, t| t + arr.@(k));
            println(total.to_string)
        );
    "#;
    let what = "a fold reading an array on every iteration";
    let dump = build_run_and_read_rc_ir(source, "max", "22", what);
    assert_slow_version_never_returns(&dump, "Std::Iterator::fold", what);
}

/// A loop that would read an array at a fixed index past its end, but runs no iteration, reads
/// nothing. The program runs to its end, though the relation the entry of the loop tests fails and
/// a call of the slow version never returns.
#[test]
fn test_loop_running_no_iteration_passes_an_index_past_the_end() {
    let source = r#"
        module Main;

        main : IO () = (
            let args = *get_args;
            let j = args.@size + 6;
            let n = args.@size - 1;
            let row = Array::from_map(5, |c| c * 10);
            let total = loop((0, 42), |(i, acc)|
                if i == n { break $ acc } else { continue $ (i + 1, acc + row.@(j)) }
            );
            println(total.to_string)
        );
    "#;
    let what = "a loop running no iteration, which reads at an index past the end";
    let dump = build_run_and_read_rc_ir(source, "max", "42", what);
    assert_slow_version_never_returns(&dump, "Std::loop", what);
}

/// Assert that the loop `loop_fn` that returns `result_ty` is split into two versions, where `what`
/// names the loop in a failure message.
fn assert_split(dump: &str, loop_fn: &str, result_ty: &str, what: &str) {
    assert!(
        !version_bodies(dump, loop_fn, "#verS", result_ty).is_empty(),
        "{} is not split, so the case no longer has the shape it is written around",
        what
    );
}

/// Assert that the program `source` prints `expected`, and that its loop `loop_fn`, which returns
/// an `I64`, is split with nothing saying that the slow version never returns. `source` is to
/// enter the loop where the relation its entry tests fails, and the loop is to return all the
/// same.
fn assert_loop_past_the_size_returns(source: &str, loop_fn: &str, expected: &str, what: &str) {
    let dump = build_run_and_read_rc_ir(source, "max", expected, what);
    assert_split(&dump, loop_fn, "Std::I64", what);
    assert!(
        !says_slow_version_never_returns(&dump),
        "the entry of {} says that its slow version never returns, and it returns",
        what
    );
}

/// A loop that breaks out on what it reads returns before it reaches the end of the array, though
/// its bound is past that end.
#[test]
fn test_loop_breaking_out_before_the_end_returns() {
    assert_loop_past_the_size_returns(
        r#"
        module Main;

        main : IO () = (
            let args = *get_args;
            let n = args.@size + 9;
            let arr = Array::from_map(5, |k| k * 3 + 1);
            let found = loop(0, |i|
                if i >= n { break $ -1 };
                if arr.@(i) == 10 { break $ i };
                continue $ i + 1
            );
            println(found.to_string)
        );
    "#,
        "Std::loop",
        "3",
        "the loop searching an array over a bound past its size",
    );
}

/// A loop that reads an array only at the even values of its counter returns where the one value
/// past the end of the array is odd.
#[test]
fn test_loop_reading_on_some_iterations_returns() {
    assert_loop_past_the_size_returns(
        r#"
        module Main;

        main : IO () = (
            let args = *get_args;
            let n = args.@size + 5;
            let arr = Array::from_map(5, |k| k * 3 + 1);
            let total = Iterator::range(0, n).fold(0, |k, t|
                if k % 2 == 0 { t + arr.@(k) } else { t - 1 }
            );
            println(total.to_string)
        );
    "#,
        "Std::Iterator::fold",
        "18",
        "the fold reading an array on some iterations",
    );
}

/// The slow version of a loop runs in constant stack, also where the entry of the loop says that it
/// never returns: it reaches the end of an array of three million elements and stops there.
#[test]
fn test_slow_version_reaches_the_end_of_a_long_array() {
    let source = r#"
        module Main;

        main : IO () = (
            let args = *get_args;
            let arr = Array::from_map(3000000, |k| k);
            let n = arr.@size + args.@size;
            let total = Iterator::range(0, n).fold(0, |k, t| (t * 31 + arr.@(k)).bit_xor(k));
            println(total.to_string)
        );
    "#;
    test_source_fail(
        source,
        runtime_checked_config(),
        "Index out of range: index=3000000, size=3000000",
    );
}

/// A loop that carries the size of its second array beside both arrays, and reads that size again
/// for each call, reads the first array unchecked in its fast version: the equality of the size
/// carried and the size of the second array holds at the entry that passes the inputs on, as at the
/// loop's own calls.
#[test]
fn test_loop_carrying_the_size_of_its_second_array_reads_unchecked_once_tested() {
    let source = r#"
        module Main;

        dot : I64 -> Array I64 -> Array I64 -> I64 -> I64 -> I64;
        dot = |i, x, y, size, acc|
            if i >= y.@size { acc } else { dot(i + 1, x, y, y.@size, acc + x.@(i) * y.@(i) + size) };

        main : IO ();
        main = (
            let args = *get_args;
            let x = Array::from_map(args.@size + 4, |i| i);
            let y = Array::from_map(args.@size + 4, |i| i);
            println(dot(0, x, y, y.@size, 0).to_string)
        );
    "#;
    let dump = build_run_and_read_rc_ir(
        source,
        "max",
        "55",
        "a loop carrying the size of its second array",
    );
    assert_check_dropped(
        &version_bodies(&dump, "Main::dot", "#verF", "Std::I64"),
        "array_check_range",
        "the fast version of the loop carrying the size of its second array",
    );
}

/// A loop that reads at an index it takes from an array is tested for that index being below the
/// size, and for its bound being at most the size. The bound being below the size and the index at
/// most the size would prove the same check, and that test fails where the bound is the size, which
/// is how a loop over the whole array is entered.
#[test]
fn test_loop_following_an_array_of_indices_is_tested_for_what_its_whole_run_keeps() {
    let source = r#"
        module Main;

        follow : I64 -> I64 -> I64 -> Array I64 -> Array I64 -> I64 -> I64;
        follow = |at, i, n, values, next, acc| (
            if i >= n { acc };
            let at = next.@(at);
            follow(at, i + 1, n, values, next, acc * 10 + values.@(at))
        );

        main : IO ();
        main = (
            let args = *get_args;
            let values = Array::from_map(5 - args.@size, |i| i + 1);
            let next = Array::from_map(5 - args.@size, |i| (i + 1) % 4);
            println(follow(0, 0, values.@size, values, next, 0).to_string)
        );
    "#;
    let dump = build_run_and_read_rc_ir(
        source,
        "max",
        "2341",
        "a loop following an array of indices",
    );
    // `#v0` is the index `at`, and `#v2` the bound `n`.
    assert!(
        dump.contains("= int_lt(#v0#") && dump.contains("= int_leq(#v2#"),
        "the loop is not tested for its index below the size and its bound at most the size:\n{}",
        dump
    );
    assert!(
        !dump.contains("= int_lt(#v2#"),
        "the loop is tested for its bound below the size, which fails where the bound is the size:\n{}",
        dump
    );
}

/// A loop that carries the size of one of its three arrays, and exchanges the other two, reads
/// unchecked in its fast version. The size carried equals the sizes of different arrays at the
/// loop's own calls and at its entry, and what the pass proves is the same whichever of the arrays
/// of one size it reads the size of.
#[test]
fn test_loop_exchanging_arrays_beside_the_size_it_carries_reads_unchecked_once_tested() {
    let source = r#"
        module Main;

        total : I64 -> Array I64 -> Array I64 -> Array I64 -> I64 -> I64 -> I64;
        total = |acc, z, y, x, i, m|
            if i != m { total(acc + x.@(i) + z.@(i), x, y, y, i + 1, m) } else { acc };

        main : IO ();
        main = (
            let args = *get_args;
            let a = Array::from_map(args.@size + 4, |i| i);
            let b = Array::from_map(args.@size + 5, |i| i * 10);
            println(total(0, a, a, b, 0, a.@size).to_string)
        );
    "#;
    let dump = build_run_and_read_rc_ir(
        source,
        "max",
        "29",
        "a loop exchanging arrays beside the size it carries",
    );
    assert_check_dropped(
        &version_bodies(&dump, "Main::total", "#verF", "Std::I64"),
        "array_check_range",
        "the fast version of the loop exchanging arrays beside the size it carries",
    );
}

/// A fold over `range(s, arr.@size)` reading `arr.@(k)`, where `s` is not known to be
/// non-negative, is split by a test of the sign of its counter. Its fast version reads unchecked,
/// since the loop's guard already bounds the counter above.
#[test]
fn test_loop_needing_only_a_non_negative_counter_reads_unchecked_once_tested() {
    let source = r#"
        module Main;

        main : IO () = (
            let args = *get_args;
            let s = args.@size - 1;
            let arr = Array::from_map(5, |c| c * 10 + 1);
            let total = Iterator::range(s, arr.@size).fold(0, |k, t| t + arr.@(k));
            println(total.to_string)
        );
    "#;
    let dump = build_run_and_read_rc_ir(
        source,
        "max",
        "105",
        "a fold reading an array from a start of unknown sign",
    );
    assert_check_dropped(
        &version_bodies(&dump, "Std::Iterator::fold", "#verF", "Std::I64"),
        "array_check_range",
        "the fast version of the fold reading an array from a start of unknown sign",
    );
}

/// A loop probing an array as a hash table does, whose one check takes four relations to prove, is
/// not split: the index and the mask have each to be non-negative and below the size.
#[test]
fn test_loop_needing_many_conditions_for_one_check_is_not_split() {
    let source = r#"
        module Main;

        main : IO () = (
            let args = *get_args;
            let mask = 8 - args.@size;
            let start = 6 - args.@size;
            let slots = Array::from_map(8, |i| i - 1);
            let found = loop(start, |i|
                if slots.@(i) == 0 { break $ i } else { continue $ (i + 1).bit_and(mask) }
            );
            println(found.to_string)
        );
    "#;
    let dump = build_run_and_read_rc_ir(source, "max", "1", "a loop probing a hash table");
    let fast = version_bodies(&dump, "Std::loop", "#verF", "Std::I64");
    assert!(
        fast.is_empty(),
        "the loop probing a hash table was split:\n{}",
        fast.join("\n")
    );
    let bodies = loop_bodies(&dump, "Std::loop", "Std::I64");
    assert!(
        bodies
            .iter()
            .any(|body| body.contains("= array_check_range(")),
        "the loop probing a hash table checks no index, so the case no longer has the shape it is \
         written around:\n{}",
        bodies.join("\n")
    );
}

/// A loop that goes on while `i + 3 <= arr.@size` reads `arr.@(i)`, `arr.@(i + 1)` and
/// `arr.@(i + 2)` with no range check.
#[test]
fn test_loop_taking_three_elements_at_a_time_reads_unchecked() {
    let source = r#"
        module Main;

        main : IO () = (
            let arr = Array::from_map(10, |i| i + 1);
            let sum = loop((0, 0), |(i, acc)|
                if i + 3 > arr.@size { break $ acc };
                continue $ (i + 3, acc + arr.@(i) * 100 + arr.@(i + 1) * 10 + arr.@(i + 2))
            );
            println(sum.to_string)
        );
    "#;
    let dump = build_run_and_read_rc_ir(
        source,
        "max",
        "1368",
        "a loop taking three elements at a time",
    );
    assert_check_dropped(
        &loop_bodies(&dump, "Std::loop", "Std::I64"),
        "array_check_range",
        "the loop taking three elements at a time",
    );
}

/// A loop guarded by `i + 3 <= arr.@size` stops at the read of `arr.@(i)` where `i + 3` wraps
/// around: the guard then holds of an `i` far past the end.
#[test]
fn test_guard_whose_sum_wraps_around_stops() {
    let source = r#"
        module Main;

        main : IO () = (
            let args = *get_args;
            let start = I64::maximum - args.@size;
            let arr = Array::from_map(10, |i| i + 1);
            let sum = loop((start, 0), |(i, acc)|
                if i + 3 > arr.@size { break $ acc };
                continue $ (i + 3, acc + arr.@(i) + arr.@(i + 1) + arr.@(i + 2))
            );
            println(sum.to_string)
        );
    "#;
    test_source_fail(
        source,
        runtime_checked_config(),
        "Index out of range: index=9223372036854775806, size=10",
    );
}

/// An array whose elements take no memory can have any size, so `i < arr.@size` does not keep
/// `i + 3` from wrapping around: the write one past the end stops.
#[test]
fn test_sum_wraps_around_below_the_size_of_an_array_taking_no_memory() {
    let source = r#"
        module Main;

        main : IO () = (
            let args = *get_args;
            let size = I64::maximum - 1 + args.@size;
            let arr = Array::fill(size, ());
            let (i, arr) = loop((size - 2, arr), |(i, arr)|
                if i + 3 > arr.@size { break $ (i, arr) };
                continue $ (i + 3, arr.set(i, ()).set(i + 1, ()).set(i + 2, ()))
            );
            println(i.to_string + " " + arr.@size.to_string)
        );
    "#;
    test_source_fail(
        source,
        runtime_checked_config(),
        "Index out of range: index=9223372036854775807, size=9223372036854775807",
    );
}

/// A table of at least 256 elements is read at a `U8` with no range check.
#[test]
fn test_table_read_at_a_byte_is_unchecked() {
    let source = r#"
        module Main;

        main : IO () = (
            let bytes = Array::from_map(3, |i| (i * 100).to_U8);
            let table = Array::from_map(256, |i| i * 2);
            let sum = loop((0, 0), |(i, acc)|
                if i >= bytes.@size { break $ acc };
                if table.@size < 256 { break $ -1 };
                continue $ (i + 1, acc + table.@(bytes.@(i).to_I64))
            );
            println(sum.to_string)
        );
    "#;
    let dump = build_run_and_read_rc_ir(source, "max", "600", "a loop reading a table at bytes");
    assert_check_dropped(
        &loop_bodies(&dump, "Std::loop", "Std::I64"),
        "array_check_range",
        "the loop reading the table",
    );
}

/// The program summing `arr.@(index)` for `i` from `start` up to the size of `arr`, which is 10,
/// where `index` is an expression in `i` and `arr`.
fn source_reading_at(index: &str, start: &str) -> String {
    r#"
        module Main;

        main : IO () = (
            let args = *get_args;
            let start = {start};
            let arr = Array::from_map(10, |i| i + 1);
            let sum = loop((start, 0), |(i, acc)|
                if i >= arr.@size { break $ acc };
                if arr.@size < 8 { break $ -1 };
                continue $ (i + 1, acc + arr.@({index}))
            );
            println(sum.to_string)
        );
    "#
    .replace("{start}", start)
    .replace("{index}", index)
}

/// An index computed from a counter within the array by an operation that keeps it there reads
/// with no range check.
#[test]
fn test_index_computed_from_a_counter_in_range_reads_unchecked() {
    for (index, expected) in [
        ("i % 8", "39"),
        ("i.bit_and(7)", "39"),
        ("i / 2", "30"),
        ("i.shift_right(1)", "30"),
        ("arr.@size - 1 - i", "55"),
    ] {
        let what = format!("the loop reading at `{}`", index);
        let dump = build_run_and_read_rc_ir(&source_reading_at(index, "0"), "max", expected, &what);
        assert_check_dropped(
            &loop_bodies(&dump, "Std::loop", "Std::I64"),
            "array_check_range",
            &what,
        );
    }
}

/// A loop counting from 1 reads the element before its counter with no range check, and one
/// counting from 0 stops at the index -1.
#[test]
fn test_element_before_a_counter_from_one_reads_unchecked() {
    let what = "the loop reading before its counter";
    let dump = build_run_and_read_rc_ir(&source_reading_at("i - 1", "1"), "max", "45", what);
    assert_check_dropped(
        &loop_bodies(&dump, "Std::loop", "Std::I64"),
        "array_check_range",
        what,
    );
    test_source_fail(
        &source_reading_at("i - 1", "0"),
        runtime_checked_config(),
        "Index out of range: index=-1, size=10",
    );
}

/// An operation that keeps a counter within the array where the counter is non-negative gives an
/// index outside the array for a negative counter, and the read stops.
#[test]
fn test_index_computed_from_a_negative_counter_stops() {
    for (index, computed) in [
        ("i % 8", "-3"),
        ("i.bit_and(-1)", "-3"),
        ("i / 2", "-1"),
        ("i.shift_right(1)", "-2"),
        ("arr.@size - 1 - i", "12"),
    ] {
        test_source_fail(
            &source_reading_at(index, "args.@size - 4"),
            runtime_checked_config(),
            &format!("Index out of range: index={}, size=10", computed),
        );
    }
}

/// A loop that stops where `!(i != arr.@size)` holds reads `arr.@(i)` with no range check: the
/// negation of a negated comparison is a guard as the comparison itself is.
#[test]
fn test_loop_guarded_by_a_doubly_negated_comparison_reads_unchecked() {
    let source = r#"
        module Main;

        main : IO () = (
            let arr = Array::from_map(5, |i| i + 1);
            let sum = loop((0, 0), |(i, acc)|
                if !(i != arr.@size) { break $ acc } else { continue $ (i + 1, acc + arr.@(i)) }
            );
            println(sum.to_string)
        );
    "#;
    let dump = build_run_and_read_rc_ir(
        source,
        "max",
        "15",
        "a loop guarded by a doubly negated comparison",
    );
    assert_check_dropped(
        &loop_bodies(&dump, "Std::loop", "Std::I64"),
        "array_check_range",
        "the loop reading the array",
    );
}

/// A loop that leaves before it reads past the end of an array returns, whichever comparison it
/// leaves by: that the loop goes on at one iteration does not mean that it goes on at the next.
#[test]
fn test_loop_leaving_before_it_reads_past_the_end_returns() {
    for (leaves, expected) in [("i >= n", "4"), ("i == n", "4"), ("i + i >= n", "2")] {
        let source = r#"
            module Main;

            main : IO () = (
                let args = *get_args;
                let j = args.@size + 6;
                let n = args.@size + 3;
                let row = Array::from_map(5, |c| c * 10);
                let total = loop((0, 0), |(i, acc)|
                    if {leaves} { break $ acc };
                    let acc = if acc > 1000 { acc + row.@(j) } else { acc + 1 };
                    continue $ (i + 1, acc)
                );
                println(total.to_string)
            );
        "#
        .replace("{leaves}", leaves);
        assert_loop_past_the_size_returns(
            &source,
            "Std::loop",
            expected,
            &format!("the loop leaving where `{}`", leaves),
        );
    }
}

/// A loop that leaves where its counter wraps around returns: that the counter is non-negative at
/// one iteration does not mean that it is at the next.
#[test]
fn test_loop_leaving_by_wrapping_around_returns() {
    assert_loop_past_the_size_returns(
        r#"
        module Main;

        main : IO () = (
            let args = *get_args;
            let j = args.@size + 6;
            let start = I64::maximum - args.@size - 1;
            let row = Array::from_map(5, |c| c * 10);
            let total = loop((start, 0), |(i, acc)|
                if i < 0 { break $ acc };
                let acc = if acc > 1000 { acc + row.@(j) } else { acc + 1 };
                continue $ (i + 1, acc)
            );
            println(total.to_string)
        );
    "#,
        "Std::loop",
        "3",
        "the loop leaving where its counter wraps around",
    );
}

/// A loop that reads two arrays and goes on with the second in the place of the first returns where
/// the first alone is shorter than the bound: the next iteration does not read the short array.
#[test]
fn test_loop_replacing_a_short_array_with_a_long_one_returns() {
    assert_loop_past_the_size_returns(
        r#"
        module Main;

        main : IO () = (
            let args = *get_args;
            let n = args.@size + 3;
            let short = Array::from_map(3, |k| k + 1);
            let long = Array::from_map(10, |k| k * 10);
            let total = loop((0, short, long, 0), |(i, x, y, acc)|
                if i >= n { break $ acc };
                continue $ (i + 1, y, y, acc + x.@(i) + y.@(i))
            );
            println(total.to_string)
        );
    "#,
        "Std::loop",
        "121",
        "the loop replacing the array it reads",
    );
}

/// A loop that reads one array on every iteration and another on some of them returns where the
/// bound is past the end of the second alone: a bound past the end of the first stops the program,
/// and a bound past the end of the second need not. The arrays take both orders in the state of the
/// loop.
#[test]
fn test_loop_stopped_by_one_array_and_not_by_the_other_returns() {
    for (every, some) in [("x", "y"), ("y", "x")] {
        let source = r#"
            module Main;

            main : IO () = (
                let args = *get_args;
                let n = args.@size + 3;
                let {every} = Array::from_map(9, |k| k * 100);
                let {some} = Array::from_map(3, |k| k + 1);
                let total = loop((0, x, y, 0), |(i, x, y, acc)|
                    if i >= n { break $ acc };
                    let acc = acc + {every}.@(i);
                    let acc = if i % 2 == 0 { acc + {some}.@(i) } else { acc };
                    continue $ (i + 1, x, y, acc)
                );
                println(total.to_string)
            );
        "#
        .replace("{every}", every)
        .replace("{some}", some);
        assert_loop_past_the_size_returns(
            &source,
            "Std::loop",
            "604",
            &format!("the loop reading `{}` on some iterations", some),
        );
    }
}

/// A recursive function that adds to the value of its guard does so on every call, also on one
/// entered past its bound: the entry of a loop returns early only where the function returns the
/// value of its guard as it is.
#[test]
fn test_recursion_adding_to_the_value_of_its_guard_adds_on_every_call() {
    let source = r#"
        module Main;

        sum_from : I64 -> I64 -> Array I64 -> I64;
        sum_from = |k, n, row| (
            let rest = if k < n { row.@(k) + sum_from(k + 1, n, row) } else { 0 };
            rest + 100
        );

        main : IO () = (
            let args = *get_args;
            let row = Array::from_map(5, |c| c + 1);
            let none = sum_from(0, args.@size - 1, row);
            let some = sum_from(0, args.@size + 2, row);
            println(none.to_string + " " + some.to_string)
        );
    "#;
    let dump = build_run_and_read_rc_ir(
        source,
        "max",
        "100 406",
        "a recursion adding to the value of its guard",
    );
    assert_split(&dump, "Main::sum_from", "Std::I64", "the recursion");
}

/// A loop that has an effect before its guard performs it once an iteration: the entry of a loop
/// evaluates the guard an extra time only where nothing but computation comes before it.
#[test]
fn test_effect_before_the_guard_happens_once_an_iteration() {
    let source = r#"
        module Main;

        sum_from : I64 -> I64 -> Array I64 -> I64 -> IO I64;
        sum_from = |k, n, row, acc| (
            FFI_CALL_IO[I32 putchar(I32), 46_I32];;
            if k < n { sum_from(k + 1, n, row, acc + row.@(k)) } else { pure(acc) }
        );

        main : IO () = (
            let args = *get_args;
            let row = Array::from_map(5, |c| c + 1);
            let total = *sum_from(0, args.@size + 2, row, 0);
            println(total.to_string)
        );
    "#;
    let dump = build_run_and_read_rc_ir(
        source,
        "max",
        "....6",
        "a loop having an effect before its guard",
    );
    assert_split(
        &dump,
        "Main::sum_from",
        "(Std::IO::IOState, Std::I64)",
        "the loop",
    );
}

/// A loop over the size of an array reads the array an inner loop writes into with no range check,
/// and the inner loop is not split: the array the inner loop returns has the size of the one it was
/// given.
#[test]
fn test_array_returned_by_an_inner_loop_keeps_its_size() {
    let source = r#"
        module Main;

        main : IO () = (
            let args = *get_args;
            let arr = Array::from_map(4 + args.@size, |i| i);
            let arr = Iterator::range(0, arr.@size).fold(arr, |i, arr|
                loop((i, arr), |(j, arr)|
                    if j >= arr.@size { break $ arr };
                    continue $ (j + 1, arr.set(j, arr.@(j) + arr.@(i)))
                )
            );
            println(arr.to_string)
        );
    "#;
    let ty = "Std::Array Std::I64";
    let dump = build_run_and_read_rc_ir(
        source,
        "max",
        "[0, 2, 8, 26, 80]",
        "a loop over an array an inner loop writes into",
    );
    let bodies = loop_bodies(&dump, "Std::loop", ty);
    for op in ["array_check_range", "array_set"] {
        assert_check_dropped(&bodies, op, "the inner loop");
    }
    assert!(
        version_bodies(&dump, "Std::loop", "#verF", ty).is_empty(),
        "the inner loop was split:\n{}",
        dump
    );
}

/// The arrays `Array::fill(n, x)` and `Array::from_map(n, f)` make are read over `range(0, n)` with
/// no range check.
#[test]
fn test_array_made_with_a_size_is_read_up_to_it_unchecked() {
    for made in ["Array::fill(n, 3)", "Array::from_map(n, |i| i + 1)"] {
        let source = r#"
            module Main;

            main : IO () = (
                let args = *get_args;
                let n = 3 - args.@size;
                let arr = {made};
                let sum = Iterator::range(0, n).fold(0, |i, acc| acc * 10 + arr.@(i));
                println((sum > 0).to_string)
            );
        "#
        .replace("{made}", made);
        let what = format!("the fold over `{}`", made);
        let dump = build_run_and_read_rc_ir(&source, "max", "true", &what);
        let bodies = loop_bodies(&dump, "Std::Iterator::fold", "Std::I64");
        assert_check_dropped(&bodies, "array_check_range", &what);
    }
}

/// The program summing the elements of the global `table`, an array of `size` elements, at the
/// bytes 1, 0 and 255.
fn source_reading_a_global_table(size: i64) -> String {
    r#"
        module Main;

        table : Array I64;
        table = Array::from_map({size}, |i| i * 2);

        main : IO () = (
            let bytes = Array::from_map(3, |i| [1_U8, 0_U8, 255_U8].@(i));
            let sum = loop((0, 0), |(i, acc)|
                if i >= bytes.@size { break $ acc };
                continue $ (i + 1, acc + table.@(bytes.@(i).to_I64))
            );
            println(sum.to_string)
        );
    "#
    .replace("{size}", &size.to_string())
}

/// A global table of 256 elements is read at a `U8` with no range check.
#[test]
fn test_global_table_read_at_a_byte_is_unchecked() {
    let dump = build_run_and_read_rc_ir(
        &source_reading_a_global_table(256),
        "max",
        "512",
        "a loop reading a global table at bytes",
    );
    assert_check_dropped(
        &loop_bodies(&dump, "Std::loop", "Std::I64"),
        "array_check_range",
        "the loop reading the global table",
    );
}

/// A global table one element short of a `U8`'s range stops the read past its end.
#[test]
fn test_global_table_shorter_than_a_byte_reaches_stops() {
    test_source_fail(
        &source_reading_a_global_table(255),
        runtime_checked_config(),
        "Index out of range: index=255, size=255",
    );
}

/// A loop returns, on one of its ways out, an array shorter than the one it was given. Reading the
/// returned array up to the size of the one given stops at its end.
#[test]
fn test_array_a_loop_may_shorten_stops_at_its_end() {
    let source = r#"
        module Main;

        main : IO () = (
            let args = *get_args;
            let arr = Array::from_map(10, |i| i);
            let made = loop((0, arr), |(i, arr)|
                if i >= 3 { break $ arr };
                if i == args.@size { break $ arr.pop_back };
                continue $ (i + 1, arr.set(i, 0))
            );
            let sum = Iterator::range(0, arr.@size).fold(0, |i, acc| acc + made.@(i));
            println(sum.to_string)
        );
    "#;
    test_source_fail(
        source,
        runtime_checked_config(),
        "Index out of range: index=9, size=9",
    );
}

/// The program finding `wanted` in an array with a loop that answers `missing` where it is not
/// there, and reading the array at the answer where the answer is below the size.
fn source_reading_where_a_loop_found(wanted: &str, missing: &str) -> String {
    r#"
        module Main;

        main : IO () = (
            let args = *get_args;
            let arr = Array::from_map(6, |i| i * 3);
            let at = loop(0, |i|
                if i >= arr.@size { break $ {missing} };
                if arr.@(i) == {wanted} { break $ i };
                continue $ i + 1
            );
            let read = Iterator::range(0, args.@size).fold(0, |_, acc|
                if at < arr.@size { acc + arr.@(at) } else { acc - 1 }
            );
            println(read.to_string)
        );
    "#
    .replace("{wanted}", wanted)
    .replace("{missing}", missing)
}

/// An index a loop returns, which is never negative, is read at with no range check where it is
/// below the size.
#[test]
fn test_index_returned_by_a_loop_reads_unchecked() {
    let dump = build_run_and_read_rc_ir(
        &source_reading_where_a_loop_found("9", "i"),
        "max",
        "9",
        "a read at the index a loop found",
    );
    let bodies = bodies_containing(&dump, "= array_get(");
    assert_check_dropped(&bodies, "array_check_range", "the read at the index found");
}

/// A read at the index a loop returns stops where the loop found nothing and returned -1.
#[test]
fn test_negative_index_returned_by_a_loop_stops() {
    test_source_fail(
        &source_reading_where_a_loop_found("10", "-1"),
        runtime_checked_config(),
        "Index out of range: index=-1, size=6",
    );
}

/// The program summing the positive elements of an array of 6 elements, whose indices a loop finds one
/// after another and returns in an `Option`. `found` is the index returned, an expression in the
/// index `i` of the element.
fn source_reading_where_an_option_says(found: &str) -> String {
    r#"
        module Main;

        next_positive : I64 -> Array I64 -> Option I64;
        next_positive = |i, arr| (
            if i >= arr.@size { none() };
            if arr.@(i) > 0 { some $ {found} };
            arr.next_positive(i + 1)
        );

        main : IO () = (
            let args = *get_args;
            let arr = Array::from_map(5 + args.@size, |i| i - 2);
            let sum = loop((0, 0), |(i, sum)|
                match arr.next_positive(i) {
                    none() => break $ sum,
                    some(i) => continue $ (i + 1, sum * 10 + arr.@(i))
                }
            );
            println(sum.to_string)
        );
    "#
    .replace("{found}", found)
}

/// An index returned in an `Option` is read at with no range check, and so is the element the search
/// goes on from: the loop returns only indices in range, and the reads are in the arm of `some`.
#[test]
fn test_index_returned_in_an_option_reads_unchecked() {
    let dump = build_run_and_read_rc_ir(
        &source_reading_where_an_option_says("i"),
        "max",
        "123",
        "reads at the indices returned in an `Option`",
    );
    let bodies = bodies_containing(&dump, "= array_get(");
    assert_check_dropped(
        &bodies,
        "array_check_range",
        "the search and the read at the index found",
    );
}

/// A read at an index returned in an `Option` stops where the index is out of range.
#[test]
fn test_index_out_of_range_returned_in_an_option_stops() {
    test_source_fail(
        &source_reading_where_an_option_says("i + 3"),
        runtime_checked_config(),
        "Index out of range: index=6, size=6",
    );
}

/// What would hold of the payload of `some` says nothing where a function returns `none` alone. No
/// return puts the facts about that payload to the test, so they contradict each other, and a read
/// past the end after the call still stops.
#[test]
fn test_payload_never_returned_proves_nothing_outside_its_arm() {
    let source = r#"
        module Main;

        search : I64 -> Array I64 -> Option I64;
        search = |i, arr| (
            if i >= arr.@size { none() };
            arr.search(i + 1 + arr.@(i))
        );

        main : IO () = (
            let args = *get_args;
            let arr = Array::fill(5 + args.@size, 0);
            let found = arr.search(0);
            let last = arr.@(5 + args.@size);
            println((last + found.as_some_or(7)).to_string)
        );
    "#;
    test_source_fail(
        source,
        runtime_checked_config(),
        "Index out of range: index=6, size=6",
    );
}

/// An index read out of an `Option` by `as_some` is read at with no range check: the program goes on
/// past `as_some` only where the `Option` holds the index.
#[test]
fn test_index_read_by_as_some_reads_unchecked() {
    let source = r#"
        module Main;

        next_positive : I64 -> Array I64 -> Option I64;
        next_positive = |i, arr| (
            if i >= arr.@size { none() };
            if arr.@(i) > 0 { some $ i };
            arr.next_positive(i + 1)
        );

        main : IO () = (
            let args = *get_args;
            let arr = Array::from_map(5 + args.@size, |i| i - 2);
            println(arr.@(arr.next_positive(0).as_some).to_string)
        );
    "#;
    let dump = build_run_and_read_rc_ir(source, "max", "1", "a read at an index `as_some` reads");
    assert_check_dropped(
        &bodies_containing(&dump, "= array_get("),
        "array_check_range",
        "the search and the read at the index `as_some` reads",
    );
}

/// `as_some` on the result of a function that returns `none` alone stops the program, where a read
/// past the end after it has no range check because the program never gets there.
#[test]
fn test_as_some_of_a_payload_never_returned_stops() {
    let source = r#"
        module Main;

        search : I64 -> Array I64 -> Option I64;
        search = |i, arr| (
            if i >= arr.@size { none() };
            arr.search(i + 1 + arr.@(i))
        );

        main : IO () = (
            let args = *get_args;
            let arr = Array::fill(5 + args.@size, 0);
            let found = arr.search(0).as_some;
            println((arr.@(40 + args.@size) + found).to_string)
        );
    "#;
    test_source_fail(source, runtime_checked_config(), "Union variant mismatch");
}

/// What would hold of the payload of `some` says nothing of the other inputs of a loop entered with
/// `none` alone: two `I64`s that would each equal the size of the array in the payload are not equal.
#[test]
fn test_payload_never_passed_makes_no_inputs_equal() {
    let source = r#"
        module Main;

        total : Option (Array I64) -> I64 -> I64 -> I64 -> Array I64 -> I64;
        total = |extra, i, at, sum, arr| (
            if i >= arr.@size {
                match extra {
                    none() => sum,
                    some(extra) => sum + extra.@size
                }
            };
            let sum = sum + arr.@(at);
            arr.total(extra, i + 1, at + 2, sum)
        );

        main : IO () = (
            let args = *get_args;
            let arr = Array::fill(5 + args.@size, 1);
            println(arr.total(none(), 0, args.@size, 0).to_string)
        );
    "#;
    test_source_fail(
        source,
        runtime_checked_config(),
        "Index out of range: index=7, size=6",
    );
}

/// What a function returns in one variant of a union says nothing of another variant. `search`
/// returns `at` alone, so no return puts the facts about the array in `whole` to the test, and a
/// read at the index in `at` still stops where it is past the end.
#[test]
fn test_payload_never_returned_proves_nothing_in_another_arm() {
    let source = r#"
        module Main;

        type Found = unbox union { at : I64, whole : Array I64 };

        search : I64 -> Array I64 -> Found;
        search = |i, arr| (
            if i >= arr.@size { at(i) };
            arr.search(i + 1 + arr.@(i))
        );

        main : IO () = (
            let args = *get_args;
            let arr = Array::fill(5 + args.@size, 0);
            let read = match arr.search(0) {
                at(i) => arr.@(i),
                whole(all) => all.@size
            };
            println(read.to_string)
        );
    "#;
    test_source_fail(
        source,
        runtime_checked_config(),
        "Index out of range: index=6, size=6",
    );
}

/// The program whose loop passes itself an `Option` of an index, and reads at that index in the next
/// iteration. It goes over an array of the 6 elements from -2 to 3. After a positive element at `i`,
/// it passes `some(i)`. After any other, it passes `otherwise`, an expression in the index `i` of the
/// element.
fn source_passing_on_an_option_of_an_index(otherwise: &str) -> String {
    r#"
        module Main;

        total : Option I64 -> I64 -> I64 -> Array I64 -> I64;
        total = |last, i, sum, arr| (
            if i >= arr.@size { sum };
            let read = match last {
                none() => 0,
                some(last) => arr.@(last)
            };
            let last = if arr.@(i) > 0 { some(i) } else { {otherwise} };
            arr.total(last, i + 1, sum * 10 + read)
        );

        main : IO () = (
            let args = *get_args;
            let arr = Array::from_map(5 + args.@size, |i| i - 2);
            println(arr.total(none(), 0, 0).to_string)
        );
    "#
    .replace("{otherwise}", otherwise)
}

/// A loop taking an index in an `Option` reads at it with no range check where some iterations pass
/// on an index in range and the others pass on `none`.
#[test]
fn test_index_a_loop_passes_on_in_an_option_reads_unchecked() {
    let dump = build_run_and_read_rc_ir(
        &source_passing_on_an_option_of_an_index("none()"),
        "max",
        "12",
        "a loop reading at the index it passes itself in an `Option`",
    );
    assert_check_dropped(
        &bodies_containing(&dump, "= array_get("),
        "array_check_range",
        "the loop reading at the index it passes itself",
    );
}

/// A loop taking an index in an `Option` stops at the read past the end where the two branches of an
/// `if` put different indices in it, of which one alone is in range.
#[test]
fn test_index_out_of_range_from_one_branch_in_an_option_stops() {
    test_source_fail(
        &source_passing_on_an_option_of_an_index("some(i + arr.@size)"),
        runtime_checked_config(),
        "Index out of range: index=6, size=6",
    );
}

/// A loop reading an array inside an `Option` up to a bound nothing relates to the size of the array
/// compiles and runs. The relation its read lacks is about a size a test on its entry cannot read.
#[test]
fn test_loop_reading_an_array_in_an_option_compiles() {
    let source = r#"
        module Main;

        read_all : I64 -> I64 -> I64 -> Option (Array I64) -> I64;
        read_all = |i, n, sum, row| (
            if i >= n { sum };
            let read = match row {
                none() => 0,
                some(row) => row.@(i)
            };
            row.read_all(i + 1, n, sum + read)
        );

        main : IO () = (
            let args = *get_args;
            let row = Array::from_map(5 + args.@size, |i| i * 3);
            println(some(row).read_all(0, row.@(1), 0).to_string)
        );
    "#;
    build_run_and_read_rc_ir(
        source,
        "max",
        "9",
        "a loop reading an array in an `Option` up to an unrelated bound",
    );
}

/// Opening a union says nothing of the payload of a union inside it. `search` returns `none()` or
/// `some(none())`, so no return puts the facts about the inner `I64` to the test, and a read past the
/// end in the arm of the outer `some` still stops.
#[test]
fn test_payload_of_an_inner_union_never_returned_proves_nothing_in_the_outer_arm() {
    let source = r#"
        module Main;

        search : I64 -> Array I64 -> Option (Option I64);
        search = |i, arr| (
            if i >= arr.@size { if arr.@(0) > 0 { none() } else { some(none()) } };
            arr.search(i + 1 + arr.@(i))
        );

        main : IO () = (
            let args = *get_args;
            let arr = Array::fill(5 + args.@size, 0);
            let read = match arr.search(0) {
                none() => 0,
                some(inner) => arr.@(5 + args.@size) + inner.as_some_or(7)
            };
            println(read.to_string)
        );
    "#;
    test_source_fail(
        source,
        runtime_checked_config(),
        "Index out of range: index=6, size=6",
    );
}

/// An index a function returns in range in an `Option` is checked again once `mod_some` has changed
/// it by a function picked at run time.
#[test]
fn test_index_changed_inside_an_option_by_mod_some_stops() {
    let source = r#"
        module Main;

        next_positive : I64 -> Array I64 -> Option I64;
        next_positive = |i, arr| (
            if i >= arr.@size { none() };
            if arr.@(i) > 0 { some $ i };
            arr.next_positive(i + 1)
        );

        main : IO () = (
            let args = *get_args;
            let arr = Array::from_map(5 + args.@size, |i| i - 2);
            let modifiers = [|i| i, |i| i + 3];
            let found = arr.next_positive(0).mod_some(modifiers.@(args.@size));
            println(arr.@(found.as_some).to_string)
        );
    "#;
    test_source_fail(
        source,
        runtime_checked_config(),
        "Index out of range: index=6, size=6",
    );
}

/// The program that makes and takes apart a value of a type of unions nested `depth` deep, each with
/// `variants` variants, whose innermost payloads are `I64`s. Run with no argument, it prints 1: the
/// outermost union holds its variant 1, and every union inside it holds its variant 0.
fn source_of_nested_unions(depth: usize, variants: usize) -> String {
    let mut source = "module Main;\n".to_string();
    for level in 0..depth {
        let payload_ty = match level {
            0 => "I64".to_string(),
            _ => format!("T{}", level - 1),
        };
        // The application to `arg` of the function `prefix` names for the unions one level in, or
        // `arg` itself at the innermost level, whose payloads are `I64`s.
        let apply_inner = |prefix: &str, arg: &str| match level {
            0 => arg.to_string(),
            _ => format!("{}{}({})", prefix, level - 1, arg),
        };
        let each_variant = |text: &dyn Fn(usize) -> String, separator: &str| {
            let texts: Vec<String> = (0..variants).map(text).collect();
            texts.join(separator)
        };
        let payloads = each_variant(&|i| format!("v{}_{} : {}", level, i, payload_ty), ", ");
        let made = each_variant(
            &|i| {
                let payload = apply_inner("make", &format!("n / {}", variants));
                let made = format!("v{}_{}({})", level, i, payload);
                if i == variants - 1 {
                    made
                } else {
                    format!("if n % {} == {} {{ {} }}", variants, i, made)
                }
            },
            "; ",
        );
        let summed = each_variant(
            &|i| {
                format!(
                    "v{}_{}(x) => {} * 3 + {}",
                    level,
                    i,
                    apply_inner("sum", "x"),
                    i
                )
            },
            ", ",
        );
        source += &format!("type T{} = unbox union {{ {} }};\n", level, payloads);
        source += &format!(
            "make{0} : I64 -> T{0};\nmake{0} = |n| ({1});\n",
            level, made
        );
        source += &format!(
            "sum{0} : T{0} -> I64;\nsum{0} = |t| match t {{ {1} }};\n",
            level, summed
        );
    }
    source += &format!(
        "main : IO () = println(sum{0}(make{0}((*get_args).@size)).to_string);",
        depth - 1
    );
    source
}

/// The bound on the instructions that building the program of deeply nested unions executes. The
/// build executes about 16 billion on x86-64, and 843 billion where the leaves are grouped however
/// many there are.
const NESTED_UNIONS_MAX_INSTRUCTIONS: u64 = 100_000_000_000;

/// A program with functions whose input or result has 32768 `I64`s inside unions, which is 5 levels
/// of unions of 8 variants, builds in fewer instructions than work in the square of that number
/// takes.
#[test]
fn test_deeply_nested_unions_build_in_bounded_work() {
    let printed = build_within_instructions_and_run(
        &source_of_nested_unions(5, 8),
        "max",
        NESTED_UNIONS_MAX_INSTRUCTIONS,
        "a type of 5 levels of unions of 8 variants",
    );
    assert_eq!(printed, "1");
}

/// What would hold of the payload of `some` says nothing past a call that passes `none`: a read past
/// the end after the call still stops.
#[test]
fn test_payload_never_passed_proves_nothing_past_the_call() {
    let source = r#"
        module Main;

        total : Option I64 -> I64 -> I64 -> Array I64 -> I64;
        total = |last, i, sum, arr| (
            if i >= arr.@size {
                match last {
                    none() => sum,
                    some(last) => sum + arr.@(last)
                }
            };
            arr.total(last, i + 1, sum + arr.@(i))
        );

        main : IO () = (
            let args = *get_args;
            let arr = Array::fill(5 + args.@size, 1);
            let sum = arr.total(none(), 0, 0);
            println((sum + arr.@(5 + args.@size)).to_string)
        );
    "#;
    test_source_fail(
        source,
        runtime_checked_config(),
        "Index out of range: index=6, size=6",
    );
}

/// The program writing `count` groups of three elements into an array of `size` elements. Each group
/// is written at the three `indices`, which are expressions in `i`, in that order. `i` is `start` for
/// the first group and grows by 3.
fn source_writing_three_at_a_time(indices: [&str; 3], start: i64, count: i64, size: i64) -> String {
    let [first, second, third] = indices;
    format!(
        r#"
        module Main;

        main : IO () = (
            let args = *get_args;
            let one = args.@size;
            let count = {count} * one;
            let arr = loop((Array::fill({size} * one, 0), {start} * one, 1), |(arr, i, k)|
                if k > count {{ break $ arr }};
                let arr = arr.set({first}, k).set({second}, k * 10).set({third}, k * 100);
                continue $ (arr, i + 3, k + 1)
            );
            println(arr.to_string)
        );
    "#
    )
}

/// Of three writes at consecutive indices whose range is unknown, the last two are checked at once.
/// The first index may be negative, so it is checked by itself. Once it has passed, the two after it
/// are known to be non-negative.
#[test]
fn test_writes_at_consecutive_indices_are_checked_at_once() {
    let dump = build_run_and_read_rc_ir(
        &source_writing_three_at_a_time(["i", "i + 1", "i + 2"], 1, 2, 8),
        "max",
        "[0, 1, 10, 100, 2, 20, 200, 0]",
        "a loop writing three elements at a time",
    );
    let bodies = bodies_containing(&dump, "= array_check_ranges[0, 1](");
    assert_eq!(bodies.len(), 1, "one loop checks two indices at once");
    let unchecked = bodies[0].matches("= array_set[in_range]").count();
    let checked = bodies[0].matches("= array_set").count() - unchecked;
    assert_eq!(
        (unchecked, checked),
        (2, 1),
        "the loop writes twice without a check, and once with one:\n{}",
        bodies[0]
    );
}

/// Checks made at once stop the program at the index that the first of them to fail names, whether
/// the indices grow or shrink, and at a negative index.
#[test]
fn test_checks_made_at_once_name_the_first_index_out_of_range() {
    let growing = ["i", "i + 1", "i + 2"];
    let shrinking = ["i + 2", "i + 1", "i"];
    for (indices, start, size, index) in [
        (growing, 0, 5, 5),
        (growing, 0, 4, 4),
        (growing, 0, 3, 3),
        (shrinking, 0, 5, 5),
        (shrinking, 0, 4, 5),
        (growing, -1, 9, -1),
        (shrinking, -1, 9, -1),
    ] {
        test_source_fail(
            &source_writing_three_at_a_time(indices, start, 2, size),
            runtime_checked_config(),
            &format!("Index out of range: index={}, size={}", index, size),
        );
    }
}

/// Checks made at once find an index out of range where computing the largest wraps around: only an
/// array whose elements take no memory is large enough for the indices before it to pass.
#[test]
fn test_checks_made_at_once_fail_where_the_largest_index_wraps_around() {
    let source = r#"
        module Main;

        main : IO () = (
            let args = *get_args;
            let max = 9223372036854775806 + args.@size;
            let arr = Array::fill(max, ());
            let i = max - args.@size;
            if i < 0 { println("negative") };
            let (a, b, c) = (arr.@(i), arr.@(i + 1), arr.@(i + 2));
            println([a, b, c].@size.to_string)
        );
    "#;
    test_source_fail(
        source,
        runtime_checked_config(),
        "Index out of range: index=9223372036854775807, size=9223372036854775807",
    );
}

/// A check is not made before an operation or a call in front of it that ends the program: the
/// program exits as it asks to, though a read after that would be out of range.
#[test]
fn test_check_is_not_made_before_the_program_exits() {
    for (exiting, printed) in [("(exit(0) : IO ())", ""), ("count_down_and_exit(i)", "1")] {
        let source = r#"
            module Main;

            count_down_and_exit : I64 -> IO ();
            count_down_and_exit = |n| (
                if n <= 0 { exit(0) };
                println(n.to_string);;
                count_down_and_exit(n - 1)
            );

            main : IO () = (
                let args = *get_args;
                let i = args.@size;
                let arr = Array::from_map(2 * i, |k| k);
                eval arr.@(i);
                {exiting};;
                eval arr.@(i + 1);
                pure()
            );
        "#
        .replace("{exiting}", exiting);
        let what = format!("a read after `{}`", exiting);
        build_run_and_read_rc_ir(&source, "max", printed, &what);
    }
}

/// A check is not made before the destructor of an element that a write in front of it replaces:
/// here the destructor of the first element replaced ends the program, before the write that is out
/// of range.
#[test]
fn test_check_is_not_made_before_a_destructor_in_front_of_it() {
    let source = r#"
        module Main;

        make : I64 -> IO (FFI::Destructor I64);
        make = |i| FFI::Destructor::make(i, |i| println("destroyed " + i.to_string);; exit(0));

        main : IO () = (
            let args = *get_args;
            let idx = Array::from_map(3 * args.@size, |i| i);
            let i = idx.@(1);
            let arr = [*Main::make(100), *Main::make(200), *Main::make(300)];
            let x = *Main::make(1);
            let y = *Main::make(2);
            eval idx.@(i);
            let arr = arr.set(i, x).set(i + 1, y).set(i + 2, y);
            println(arr.@size.to_string)
        );
    "#;
    build_run_and_read_rc_ir(source, "max", "destroyed 200", "writes running destructors");
}

/// Code checking consecutive indices of an array whose elements hold arrays of their own type
/// compiles: the walk over the type that decides whether to merge the checks ends.
#[test]
fn test_consecutive_checks_beside_a_type_holding_arrays_of_itself_compile() {
    let source = r#"
        module Main;

        type Tree = unbox struct { value : I64, children : Array Tree };

        main : IO () = (
            let args = *get_args;
            let idx = Array::from_map(3 * args.@size, |i| i);
            let i = idx.@(1) - args.@size;
            let trees = Array::from_map(3, |i| Tree { value : i, children : [] });
            eval idx.@(i);
            let sum = trees.@(i).@value + trees.@(i + 1).@value + trees.@(i + 2).@value;
            println(sum.to_string)
        );
    "#;
    build_run_and_read_rc_ir(source, "max", "3", "reads of trees");
}

/// A loop that also reads the element before its counter, on the iterations where it needs it, is
/// still split for the read at the counter. No test on entry proves the other check: the loop is
/// entered with the counter at 0.
#[test]
fn test_loop_reading_before_its_counter_on_some_iterations_is_split() {
    let source = r#"
        module Main;

        main : IO () = (
            let args = *get_args;
            let n = 11 - args.@size;
            let arr = Array::from_map(10, |i| i % 3);
            let sum = loop((0, 0), |(i, acc)|
                if i >= n { break $ acc };
                let x = arr.@(i);
                continue $ (i + 1, if x == 1 { acc + arr.@(i - 1) } else { acc + x })
            );
            println(sum.to_string)
        );
    "#;
    let what = "the loop reading before its counter on some iterations";
    let dump = build_run_and_read_rc_ir(source, "max", "6", what);
    assert_split(&dump, "Std::loop", "Std::I64", what);
}

/// Checks that cannot be made by comparing one index are each made: of an index into another array,
/// of an index that is no constant away from the first, and of one that may be negative where the
/// first is not. The first check passes in every case, and the check after it stops the program.
#[test]
fn test_check_not_implied_by_the_largest_index_still_stops() {
    for (read, message) in [
        ("short.@(i + 1)", "index=2, size=2"),
        ("arr.@(j)", "index=12, size=10"),
        ("arr.@(i - 2)", "index=-1, size=10"),
        ("arr.swap(i + 1, j)", "index=12, size=10"),
    ] {
        let source = r#"
            module Main;

            main : IO () = (
                let args = *get_args;
                let i = args.@size;
                let arr = Array::from_map(10 * i, |k| k + 3);
                let short = Array::from_map(2 * i, |k| k);
                let j = arr.@(9);
                eval arr.@(i);
                eval {read};
                pure()
            );
        "#
        .replace("{read}", read);
        test_source_fail(
            &source,
            runtime_checked_config(),
            &format!("Index out of range: {}", message),
        );
    }
}

/// A check made only in an arm of an `if` is not made where the other arm is taken: the program
/// runs to its end, though the index the arm would read at is past the end of the array.
#[test]
fn test_check_in_an_arm_not_taken_does_not_stop() {
    let source = r#"
        module Main;

        main : IO () = (
            let args = *get_args;
            let i = args.@size;
            let arr = Array::from_map(2 * i, |k| k + 5);
            let first = arr.@(0);
            let x = arr.@(i);
            let y = if first == 0 { arr.@(i + 1) } else { 100 };
            println((x + y).to_string)
        );
    "#;
    build_run_and_read_rc_ir(source, "max", "106", "a read in an arm not taken");
}

/// A read guarded by its index being below the size stops where the index is negative. Converting a
/// negative integer, or a `U64` too large for an `I64`, to an `I64` gives such an index.
#[test]
fn test_read_at_a_converted_integer_that_is_negative_stops() {
    for ty in ["I8", "I32", "U64"] {
        let source = r#"
            module Main;

            main : IO () = (
                let args = *get_args;
                let at = (0 - args.@size).to_{ty};
                let at = at.to_I64;
                let table = Array::from_map(256, |i| i * 2);
                let x = if at < table.@size { table.@(at) } else { 0 };
                println(x.to_string)
            );
        "#
        .replace("{ty}", ty);
        test_source_fail(
            &source,
            runtime_checked_config(),
            "Index out of range: index=-1, size=256",
        );
    }
}

/// A read past the end of a global table stops where the table was made by a function that shortens
/// the array it is given: the size of the table is taken from what holds of the function's result at
/// every return.
#[test]
fn test_global_table_shortened_by_a_function_stops() {
    let source = r#"
        module Main;

        shorten : I64 -> Array I64 -> Array I64;
        shorten = |n, arr| if n <= 0 { arr } else { shorten(n - 1, arr.pop_back) };

        table : Array I64;
        table = shorten(1, Array::from_map(256, |i| i * 2));

        main : IO () = (
            let bytes = Array::from_map(3, |i| [1_U8, 0_U8, 255_U8].@(i));
            let sum = loop((0, 0), |(i, acc)|
                if i >= bytes.@size { break $ acc };
                continue $ (i + 1, acc + table.@(bytes.@(i).to_I64))
            );
            println(sum.to_string)
        );
    "#;
    test_source_fail(
        source,
        runtime_checked_config(),
        "Index out of range: index=255, size=255",
    );
}

/// The program reading a global table of 7 elements in the exported function `read`, which Fix code
/// calls with 0 and 3 alone. It then calls `read` through its C name with `index`, an expression in
/// `zero`, a zero known only at run time.
fn source_reading_through_an_exported_function(index: &str) -> String {
    r#"
        module Main;

        table : Array I64;
        table = Array::from_map(7, |i| i * 10);

        read : I64 -> I64;
        read = |i| if i < table.@size { table.@(i) } else { -1 };
        FFI_EXPORT[read, c_read];

        main : IO () = (
            println((read(0) + read(3)).to_string);;
            let args = *get_args;
            let zero = args.@size - 1;
            println(FFI_CALL[I64 c_read(I64), {index}].to_string)
        );
    "#
    .replace("{index}", index)
}

/// An index passed to an exported function from C is checked, whatever indices the calls written in
/// Fix pass to it.
#[test]
fn test_index_passed_to_an_exported_function_from_c_is_checked() {
    build_run_and_read_rc_ir(
        &source_reading_through_an_exported_function("zero + 6"),
        "max",
        "30\n60",
        "an exported function reading a global table",
    );
    test_source_fail(
        &source_reading_through_an_exported_function("zero - 1"),
        runtime_checked_config(),
        "Index out of range: index=-1, size=7",
    );
}

/// A merge of two halves of an array stops where either half is used up, which it tests with one
/// `||`. Its fast version reads both with no range check: where `i > mid || j > right` is false,
/// both comparisons are.
#[test]
fn test_loop_guarded_by_either_of_two_comparisons_reads_unchecked_once_tested() {
    let source = r#"
        module Main;

        main : IO () = (
            let args = *get_args;
            let mid = args.@size + 2;
            let right = args.@size + 6;
            let arr = Array::from_map(8, |k| if k < 4 { k * 2 + 1 } else { k * 2 - 6 });
            let digits = loop((0, mid + 1, 0), |(i, j, acc)|
                if i > mid || j > right { break $ acc };
                let (x, y) = (arr.@(i), arr.@(j));
                if x <= y { continue $ (i + 1, j, acc * 10 + x) }
                else { continue $ (i, j + 1, acc * 10 + y) }
            );
            println(digits.to_string)
        );
    "#;
    let dump = build_run_and_read_rc_ir(
        source,
        "max",
        "1234567",
        "a loop merging two halves of an array",
    );
    assert_check_dropped(
        &version_bodies(&dump, "Std::loop", "#verF", "Std::I64"),
        "array_check_range",
        "the fast version of the loop merging the halves",
    );
}

/// A loop that goes on where two comparisons joined by `&&` hold reads `arr.@(i)` with no range
/// check, whichever of the two bounds the index.
#[test]
fn test_loop_guarded_by_both_of_two_comparisons_reads_unchecked() {
    for guard in [
        "i < arr.@size && s < limit",
        "s < limit && i < arr.@size",
        "!(i >= arr.@size || s >= limit)",
    ] {
        let source = format!(
            r#"
            module Main;

            main : IO () = (
                let args = *get_args;
                let limit = args.@size + 99;
                let arr = Array::from_map(5, |i| i * 2);
                let s = loop((0, 0), |(i, s)|
                    if {} {{ continue $ (i + 1, s + arr.@(i)) }} else {{ break $ s }}
                );
                println(s.to_string)
            );
            "#,
            guard
        );
        let what = format!("the loop going on where `{}`", guard);
        let dump = build_run_and_read_rc_ir(&source, "max", "20", &what);
        assert_check_dropped(
            &loop_bodies(&dump, "Std::loop", "Std::I64"),
            "array_check_range",
            &what,
        );
    }
}

/// Where `a || b` is true, or `a && b` is false, either comparison may have given it, so neither is
/// known to have: a read that needs what one of them says keeps its range check and stops past the
/// end.
#[test]
fn test_guard_one_of_two_comparisons_may_have_given_stops() {
    for (guard, on_true, on_false) in [
        ("i < arr.@size || i == past", "arr.@(i)", "0"),
        ("i >= arr.@size && i != past", "0", "arr.@(i)"),
    ] {
        let source = format!(
            r#"
            module Main;

            main : IO () = (
                let args = *get_args;
                let past = args.@size + 4;
                let arr = Array::from_map(5, |i| i * 2);
                let s = Iterator::range(0, 9).fold(0, |i, s|
                    s + (if {} {{ {} }} else {{ {} }})
                );
                println(s.to_string)
            );
            "#,
            guard, on_true, on_false
        );
        test_source_fail(
            &source,
            runtime_checked_config(),
            "Index out of range: index=5, size=5",
        );
    }
}

/// A loop whose guard also leaves on a comparison that has nothing to do with the array returns
/// before it reaches the end of the array, though its bound is past that end.
#[test]
fn test_loop_leaving_by_the_other_comparison_returns() {
    assert_loop_past_the_size_returns(
        r#"
        module Main;

        main : IO () = (
            let args = *get_args;
            let n = args.@size + 9;
            let arr = Array::from_map(5, |k| k * 3 + 1);
            let total = loop((0, 0), |(i, t)|
                if i >= n || t > 10 { break $ t };
                continue $ (i + 1, t + arr.@(i))
            );
            println(total.to_string)
        );
    "#,
        "Std::loop",
        "12",
        "the loop leaving once its total is large",
    );
}

/// A loop whose guard leaves at either of two bounds, and that reads an array on every iteration,
/// fails a check where its upper bound is past the size of the array. So the entry of the loop says
/// that its call of the slow version never returns.
#[test]
fn test_slow_version_of_loop_guarded_by_either_of_two_comparisons_never_returns() {
    let source = r#"
        module Main;

        main : IO () = (
            let args = *get_args;
            let n = args.@size + 3;
            let arr = Array::from_map(5, |k| k * 3 + 1);
            let total = loop((0, 0), |(k, t)|
                if k < 0 || k >= n { break $ t };
                continue $ (k + 1, t + arr.@(k))
            );
            println(total.to_string)
        );
    "#;
    let what = "a loop leaving outside a range of its counter";
    let dump = build_run_and_read_rc_ir(source, "max", "22", what);
    assert_slow_version_never_returns(&dump, "Std::loop", what);
}

/// Assert that a loop is in one version, where `bodies` are those of the functions the loop became
/// and `what` names it in a failure message.
fn assert_one_version(bodies: &[String], what: &str) {
    assert_eq!(bodies.len(), 1, "{} is split:\n{}", what, bodies.join("\n"));
}

/// A loop counting down to 0 reads `arr.@(i)` with no range check, in one version: every call
/// passes it the end and the step -1, so the guard it reads is `i > -1`.
#[test]
fn test_loop_counting_down_by_a_constant_step_reads_unchecked() {
    let source = r#"
        module Main;

        main : IO () = (
            let arr = Array::from_map(10, |i| i * 3);
            let text = Iterator::range_step(arr.@size - 1, -1, -1).fold("", |i, acc| (
                acc + arr.@(i).to_string + " "
            ));
            let sum = Iterator::range_step(arr.@size - 1, -1, -1).fold(0, |i, acc| acc * 2 + arr.@(i));
            println(text + sum.to_string)
        );
    "#;
    let dump = build_run_and_read_rc_ir(
        source,
        "max",
        "27 24 21 18 15 12 9 6 3 0 24582",
        "a fold counting down over an array",
    );
    let loops = loop_bodies(&dump, "Std::Iterator::fold", "Std::I64");
    assert_check_dropped(&loops, "array_check_range", "the fold counting down");
    assert_one_version(&loops, "the fold counting down");
}

/// A loop entered with a step of -1 and with a step of 1 keeps its range check: neither constant is
/// the step at every call, and the run counting up reads past the end of the array.
#[test]
fn test_loop_entered_with_two_steps_stops_at_the_read_past_the_end() {
    let source = r#"
        module Main;

        sum_from : Array I64 -> I64 -> I64 -> I64 -> I64 -> I64;
        sum_from = |arr, end, step, i, s| (
            if i == end { s } else { sum_from(arr, end, step, i + step, s + arr.@(i)) }
        );

        main : IO () = (
            let arr = Array::from_map(10, |i| i);
            println((sum_from(arr, -1, -1, 9, 0) + sum_from(arr, 11, 1, 0, 0)).to_string)
        );
    "#;
    test_source_fail(
        source,
        runtime_checked_config(),
        "Index out of range: index=10, size=10",
    );
}

/// A loop after a `match` reads an array unchecked where both arms of the `match` write to the
/// array at an index the matched value carries: the array keeps its size through the `match`.
#[test]
fn test_loop_after_a_match_writing_at_a_found_index_reads_unchecked() {
    let source = r#"
        module Main;

        type Found = unbox union { left : I64, right : I64 };

        search : I64 -> I64 -> Array I64 -> Found;
        search = |x, i, arr| (
            if i >= arr.@size { undefined("none") };
            if arr.@(i) == x { left(i) };
            if arr.@(i) == x + 1 { right(i) };
            search(x, i + 1, arr)
        );

        main : IO () = (
            let args = *get_args;
            let arr = Array::from_map(args.@size + 7, |i| i * 2);
            let n = arr.@size;
            let arr = match search(args.@size * 3 + 3, 0, arr) {
                left(i) => arr.set(i, 100),
                right(i) => arr.set(i, 200)
            };
            let sum = loop((0, 0), |(i, s)| (
                if i < n { continue $ (i + 1, s + arr.@(i)) } else { break $ s }
            ));
            println(sum.to_string)
        );
    "#;
    let dump = build_run_and_read_rc_ir(source, "max", "150", "a loop after a match");
    assert!(
        !dump.contains("#verF"),
        "a loop is split, so its check was not proven:\n{}",
        dump
    );
}

/// Assert that no function in `dump` checks the index of a read, where `what` names the program in
/// a failure message.
fn assert_no_read_checked(dump: &str, what: &str) {
    let checked = bodies_containing(dump, "= array_check_range(");
    assert!(
        checked.is_empty(),
        "{} checks the index of a read:\n{}",
        what,
        checked.join("\n")
    );
}

/// What conditions joined by `&&` and `||` prove does not depend on the order they are written in:
/// a read is unchecked whichever of the facts it needs is stated first.
#[test]
fn test_order_of_joined_conditions_does_not_matter() {
    let guarded_reads = [
        "if s % 3 == 0 { i < n } else { i <= n && i < n }",
        "if s % 3 == 0 { i < n } else { i < n && i <= n }",
        "!(i == n || i > m || m > n)",
        "!(m > n || i > m || i == n)",
        "!(i > m || i == n || m > n)",
    ];
    for guard in guarded_reads {
        let source = format!(
            r#"
            module Main;

            main : IO () = (
                let args = *get_args;
                let params = Array::from_map(4, |k| k * 3 + args.@size);
                let arr = Array::from_map(params.@(2), |i| i * 2);
                let (i, m) = (params.@(0).bit_and(255), params.@(1).bit_and(255));
                let s = params.@(3);
                let n = arr.@size;
                println((if {} {{ arr.@(i) }} else {{ 0 }}).to_string)
            );
            "#,
            guard
        );
        let what = format!("the program reading under `{}`", guard);
        let dump = build_run_and_read_rc_ir(&source, "max", "2", &what);
        assert_no_read_checked(&dump, &what);
    }
}

/// Where a value is made on two ways, one under `i < n` and the other under `i <= n`, only `i <= n`
/// holds of it whichever way made it: a read at `n`, the size of the array, stops.
#[test]
fn test_guard_stronger_on_one_of_two_ways_stops() {
    // `start`, the first value of `s`, chooses the way that lets `n` through.
    for (guard, start) in [
        ("if s > 100 { i < n } else { i <= n }", "0"),
        ("if s > 100 { i <= n } else { i < n }", "101"),
    ] {
        let source = r#"
            module Main;

            main : IO () = (
                let args = *get_args;
                let arr = Array::from_map(args.@size + 5, |i| i * 2);
                let n = arr.@size;
                let s = Iterator::range(0, 9).fold({start}, |i, s|
                    s + (if {guard} { arr.@(i) } else { 0 })
                );
                println(s.to_string)
            );
        "#
        .replace("{guard}", guard)
        .replace("{start}", start);
        test_source_fail(
            &source,
            runtime_checked_config(),
            "Index out of range: index=6, size=6",
        );
    }
}

/// A loop with an effect in an arm of an `if` before its guard performs it once for each iteration
/// that takes the arm: the entry of a loop evaluates what comes before the guard an extra time only
/// where every arm in it does nothing but compute.
#[test]
fn test_effect_in_an_arm_before_the_guard_happens_once_an_iteration() {
    let source = r#"
        module Main;

        sum_from : I64 -> I64 -> Array I64 -> I64 -> IO I64;
        sum_from = |k, n, row, acc| (
            let _ = *if k != 1 { FFI_CALL_IO[I32 putchar(I32), 46_I32] } else { pure(0_I32) };
            if k < n { sum_from(k + 1, n, row, acc + row.@(k)) } else { pure(acc) }
        );

        main : IO () = (
            let args = *get_args;
            let row = Array::from_map(5, |c| c + 1);
            let total = *sum_from(0, args.@size + 2, row, 0);
            println(total.to_string)
        );
    "#;
    let what = "a loop having an effect in an arm before its guard";
    let dump = build_run_and_read_rc_ir(source, "max", "...6", what);
    assert_split(
        &dump,
        "Main::sum_from",
        "(Std::IO::IOState, Std::I64)",
        what,
    );
}

/// A read at the result of a function is unchecked where the function returns one constant at every
/// return: some returns give the constant, and the others the result of a recursive call.
#[test]
fn test_read_at_a_constant_returned_by_recursion_is_unchecked() {
    let source = r#"
        module Main;

        column_after : I64 -> Array I64 -> I64;
        column_after = |i, arr| (
            if i >= arr.@size { 3 };
            if arr.@(i) > 4 { 3 };
            column_after(i + 1, arr)
        );

        main : IO () = (
            let args = *get_args;
            let arr = Array::from_map(args.@size + 6, |i| i - 2);
            let row = Array::fill(5, args.@size + 12);
            println(row.@(column_after(0, arr)).to_string)
        );
    "#;
    let what = "the program reading at a constant returned";
    let dump = build_run_and_read_rc_ir(source, "max", "13", what);
    assert!(
        dump.contains("fn Main::column_after"),
        "the function returning the constant is inlined:\n{}",
        dump
    );
    assert_no_read_checked(&dump, what);
}

/// A loop fails a check where its bound is past the size of the array, whatever else its guard
/// asks: that an input every call passes on unchanged is not 0, or that a value computed from the
/// counter is at most the bound. So the entry of the loop says that its call of the slow version
/// never returns.
#[test]
fn test_slow_version_of_loop_whose_guard_asks_more_than_the_bound_never_returns() {
    for leaves in ["k >= n || flag == 0", "let next = k + 1; next > n"] {
        let source = r#"
            module Main;

            main : IO () = (
                let args = *get_args;
                let n = args.@size + 3;
                let arr = Array::from_map(5, |k| k * 3 + 1);
                let flag = arr.@(args.@size);
                let total = loop((0, 0), |(k, t)|
                    if {leaves} { break $ t };
                    continue $ (k + 1, t + arr.@(k))
                );
                println((total + flag).to_string)
            );
        "#
        .replace("{leaves}", leaves);
        let what = format!("the loop leaving at `{}`", leaves);
        let dump = build_run_and_read_rc_ir(&source, "max", "26", &what);
        assert_slow_version_never_returns(&dump, "Std::loop", &what);
    }
}

/// A loop counting down is not split by a test of whether its step is non-negative, which no run of
/// it passes: the check it keeps is of an index read from an array.
#[test]
fn test_loop_counting_down_is_not_split_on_the_sign_of_its_step() {
    let source = r#"
        module Main;

        main : IO () = (
            let arr = Array::from_map(5, |k| k * 3 + 1);
            let args = *get_args;
            let indices = Array::from_map(args.@size + 8, |k| (k * 2).bit_and(3));
            let total = Iterator::range_step(indices.@size - 1, -1, -1).fold(0, |i, total| (
                total + arr.@(indices.@(i))
            ));
            println(total.to_string)
        );
    "#;
    let what = "a loop counting down over indices";
    let dump = build_run_and_read_rc_ir(source, "max", "33", what);
    assert_one_version(&loop_bodies(&dump, "Std::Iterator::fold", "Std::I64"), what);
}

/// A catch-all arm standing for two variants is taken for either of them: that a function never
/// returns one of the two says nothing of the arm, and a read past the end there stops.
#[test]
fn test_catch_all_arm_for_two_variants_stops() {
    let source = r#"
        module Main;

        type Found = unbox union { at : I64, never : I64, missing : I64 };

        search : I64 -> Array I64 -> Found;
        search = |i, arr| (
            if i >= arr.@size { missing(i) };
            if arr.@(i) == 100 { at(i) };
            if arr.@(i) == 200 { arr.search(i) };
            arr.search(i + 1)
        );

        main : IO () = (
            let args = *get_args;
            let arr = Array::from_map(args.@size + 5, |i| i);
            let x = match arr.search(0) {
                at(i) => i,
                _ => arr.@(args.@size + 5)
            };
            println(x.to_string)
        );
    "#;
    test_source_fail(
        source,
        runtime_checked_config(),
        "Index out of range: index=6, size=6",
    );
}

/// What `i != arr.@size` says holds only in its own arm: a read after the `if` at a counter that
/// reaches the size stops.
#[test]
fn test_difference_from_the_size_holds_only_inside_its_arm() {
    let source = r#"
        module Main;

        main : IO () = (
            let arr = Array::from_map(10, |i| i * 3);
            let sum = Iterator::range(0, arr.@size + 1).fold(0, |i, acc| (
                let acc = if i != arr.@size { acc + 1 } else { acc * 2 };
                acc + arr.@(i)
            ));
            println(sum.to_string)
        );
    "#;
    test_source_fail(
        source,
        runtime_checked_config(),
        "Index out of range: index=10, size=10",
    );
}

/// An index that differs from the size is below it only where it is known to be at most the size: a
/// read one past the size under `i <= n + 1 && i != n` stops.
#[test]
fn test_index_differing_from_the_size_may_be_past_it() {
    let source = r#"
        module Main;

        main : IO () = (
            let args = *get_args;
            let arr = Array::from_map(args.@size + 4, |k| k * 3);
            let (i, n) = (args.@size + 5, arr.@size);
            println((if i <= n + 1 && i != n { arr.@(i) } else { 0 }).to_string)
        );
    "#;
    test_source_fail(
        source,
        runtime_checked_config(),
        "Index out of range: index=6, size=5",
    );
}

/// That an index differs from the size holds after a condition made on two ways, where one way
/// compares the index with the size and the other the size with the index.
#[test]
fn test_difference_written_in_either_order_on_two_ways_reads_unchecked() {
    let source = r#"
        module Main;

        main : IO () = (
            let args = *get_args;
            let arr = Array::from_map(args.@size + 4, |k| k * 3);
            let total = Iterator::range(0, 9).fold(0, |i, total| (
                if i > arr.@size { total };
                let is_inside = if total > 10 { i != arr.@size } else { arr.@size != i };
                if is_inside { total + arr.@(i) } else { total + 1 }
            ));
            println(total.to_string)
        );
    "#;
    let what = "a fold reading where the index differs from the size";
    let dump = build_run_and_read_rc_ir(source, "max", "31", what);
    assert_no_read_checked(&dump, what);
}

/// The entry of a loop tests no relation that what is known of its inputs refutes. Here a constant
/// that stands for "not reached" is larger than any array, and the entry tests the bound of the
/// loop instead: only where that is past the size of the array does the slow version never return.
#[test]
fn test_loop_passing_on_a_huge_constant_is_split_on_its_bound() {
    let source = r#"
        module Main;

        count_reached : I64 -> I64 -> I64 -> Array I64 -> I64 -> I64;
        count_reached = |i, n, unreached, dist, count| (
            if i >= n { count };
            let count = if dist.@(i) < unreached { count + 1 } else { count };
            count_reached(i + 1, n, unreached, dist, count)
        );

        main : IO () = (
            let args = *get_args;
            let dist = Array::fill(args.@size + 7, I64::maximum).set(2, 5).set(4, 1);
            println(count_reached(0, args.@size * 5, I64::maximum, dist, 0).to_string)
        );
    "#;
    let what = "a loop passing on a constant no array is as large as";
    let dump = build_run_and_read_rc_ir(source, "max", "2", what);
    assert_split(&dump, "Main::count_reached", "Std::I64", what);
    assert_slow_version_never_returns(&dump, "Main::count_reached", what);
}

/// A loop whose first iteration is sure to fail a check never returns once its guard goes on,
/// whatever the guard compares: here, a bit of a number that changes from one iteration to the
/// next.
#[test]
fn test_slow_version_of_loop_failing_a_check_at_once_never_returns() {
    let source = r#"
        module Main;

        main : IO () = (
            let args = *get_args;
            let k = args.@size + 1;
            let weights = Array::from_map(5, |c| c * 10);
            let total = loop((23, 0), |(bits, total)|
                if bits.bit_and(1) == 0 { break $ total };
                continue $ (bits.shift_right(1), total + weights.@(k))
            );
            println(total.to_string)
        );
    "#;
    let what = "a loop reading at one index while a bit is set";
    let dump = build_run_and_read_rc_ir(source, "max", "60", what);
    assert_slow_version_never_returns(&dump, "Std::loop", what);
}

/// A bound that is a constant on one way and the size of an array on the other is the size on both,
/// where the array is known to have as many elements as the constant says.
#[test]
fn test_bound_chosen_between_a_constant_and_an_equal_size_reads_unchecked() {
    let source = r#"
        module Main;

        sum_to : I64 -> I64 -> Bool -> Array I64 -> I64 -> I64;
        sum_to = |i, n, by_n, arr, total| (
            let bound = if by_n { n } else { arr.@size };
            if i >= bound { total };
            sum_to(i + 1, n, !by_n, arr, total + arr.@(i))
        );

        main : IO () = (
            let args = *get_args;
            let arr = Array::fill(100, args.@size + 2);
            println(sum_to(0, 100, args.@size == 1, arr, 0).to_string)
        );
    "#;
    let what = "a loop whose bound is chosen on each iteration";
    let dump = build_run_and_read_rc_ir(source, "max", "300", what);
    assert!(
        dump.contains("fn Main::sum_to"),
        "the loop is inlined:\n{}",
        dump
    );
    assert_no_read_checked(&dump, what);
}

/// A loop is not split on two relations that cannot hold together. Here the array `row` is known to
/// have `used` elements and the array `key` to have `key_length`, so `used <= key.@size` and
/// `key_length < row.@size` contradict each other, though each can hold by itself.
#[test]
fn test_loop_is_not_split_on_relations_that_contradict_each_other() {
    let source = r#"
        module Main;

        mix : Array I64 -> Array I64;
        mix = |key| (
            let key_length = key.@size;
            let (row, _, _) = loop((Array::fill(12, 1), 12, (1, 0, 30)), |(row, used, (i, j, k))|
                if k <= 0 { break $ (row, used, (i, j, k)) };
                let row = row.set(i, row.@(i) * 3 + row.@(i - 1) + key.@(j));
                let (row, i) = if i + 1 >= 12 { (row.set(0, row.@(11)), 1) } else { (row, i + 1) };
                let j = if j + 1 >= key_length { 0 } else { j + 1 };
                continue $ (row, used, (i, j, k - 1))
            );
            row
        );

        main : IO () = (
            let args = *get_args;
            let row = mix(Array::from_map(args.@size + 3, |i| i));
            println(row.@(5).to_string)
        );
    "#;
    let what = "a loop mixing one array into another";
    let dump = build_run_and_read_rc_ir(source, "max", "3121", what);
    assert!(
        !dump.contains("#verF"),
        "a loop is split:\n{}",
        bodies_containing(&dump, "#verF").join("\n")
    );
}

/// A loop whose guard is a `match` on a boxed union, of which the pass knows nothing, is known never
/// to return once the guard goes on, where its first iteration is sure to fail a check.
#[test]
fn test_slow_version_of_loop_guarded_by_a_boxed_union_never_returns() {
    let source = r#"
        module Main;

        type Step = box union { more : I64, done : I64 };

        run : Step -> I64 -> Array I64 -> I64 -> I64;
        run = |step, k, weights, total| (
            match step {
                more(n) => (
                    let total = total + weights.@(k);
                    run(if n > 0 { more(n - 1) } else { done(n) }, k, weights, total)
                ),
                done(n) => total + n
            }
        );

        main : IO () = (
            let args = *get_args;
            let weights = Array::from_map(5, |c| c * 10);
            let first = if args.@size == 1 { done(7) } else { more(3) };
            println(run(first, args.@size + 6, weights, 0).to_string)
        );
    "#;
    let what = "a loop guarded by a boxed union";
    let dump = build_run_and_read_rc_ir(source, "max", "7", what);
    assert_slow_version_never_returns(&dump, "Main::run", what);
}
