//! `--trace-uniqueness` builds a program that counts, for each value an operation writes into, how
//! often the value was unique, shared or a global value, keyed by a fingerprint of the value's
//! contents, and appends the counts to the file `FIX_UNIQUENESS_TRACE` names.
//!
//! The fingerprint names one check at every optimization level, which is what lets the traces of
//! two levels be compared: the optimizations rewrite the code doing the checking, and leave the
//! values it checks as they are.

use crate::misc::Map;
use crate::tests::test_util::build_program;
use std::fs;
use std::path::Path;
use std::process::{Command, Output};

/// The counts of one fingerprint in a trace.
#[derive(Default, Clone, Copy, Debug, PartialEq)]
pub(crate) struct Counts {
    /// Answers that found the value unique, including checks dropped because it was proven unique.
    pub(crate) unique: u64,
    /// Answers that found a local or threaded value shared.
    pub(crate) shared: u64,
    /// Answers that found a global value.
    pub(crate) global: u64,
}

/// Runs the program at `program_path` with its trace going to `trace_path`, and with `extra_env`
/// set.
fn run_traced(program_path: &Path, trace_path: &Path, extra_env: &[(&str, &str)]) -> Output {
    Command::new(program_path)
        .env("FIX_UNIQUENESS_TRACE", trace_path)
        .envs(extra_env.iter().copied())
        .output()
        .expect("Failed to run the compiled program")
}

/// The trace at `path`, keyed by fingerprint. A program that counted nothing writes no trace, which
/// reads as an empty one.
fn read_trace(path: &Path) -> Map<String, Counts> {
    if !path.exists() {
        return Map::default();
    }
    let text = fs::read_to_string(path).expect("Failed to read the uniqueness trace");
    let mut trace: Map<String, Counts> = Map::default();
    for line in text.lines() {
        let fields: Vec<&str> = line.split('\t').collect();
        assert_eq!(
            fields.len(),
            4,
            "a line of the trace has four fields: `{}`",
            line
        );
        let count = |i: usize| fields[i].parse::<u64>().expect("a count is a number");
        let counts = trace.entry(fields[3].to_string()).or_default();
        counts.unique += count(0);
        counts.shared += count(1);
        counts.global += count(2);
    }
    trace
}

/// Builds `source` with the trace and `build_args` at `opt_level`, runs it, and returns what it
/// printed and its trace.
pub(crate) fn build_and_trace(
    source: &str,
    opt_level: &str,
    build_args: &[&str],
) -> (String, Map<String, Counts>) {
    let build_args = [&["--trace-uniqueness"], build_args].concat();
    let (temp_dir, program_path) = build_program(
        source,
        opt_level,
        &build_args,
        None,
        "a program tracing uniqueness",
    );
    let trace_path = temp_dir.path().join("trace");
    let output = run_traced(&program_path, &trace_path, &[]);
    assert!(
        output.status.success(),
        "the program built at -O {} exited with {}",
        opt_level,
        output.status
    );
    (
        String::from_utf8_lossy(&output.stdout).to_string(),
        read_trace(&trace_path),
    )
}

/// A program updating an array and a boxed struct by every kind of write: `set`, `mod` and an
/// action on an element, `push_back`, and a field's setter and modifier. Each value is updated once
/// while it is unique and once while another name still holds it.
const UPDATES: &str = r#"
module Main;

type Point = box struct { x : I64, ys : Array I64 };

main : IO ();
main = (
    let arr = Array::from_map(20, |i| i * 3);
    let arr = arr.set(2, 7);
    let arr = arr.mod(5, |v| v + 1);
    let (arr, old) = arr[7].ixchg(9);
    let kept = arr;
    let arr = arr.set(0, 1);
    let arr = arr.push_back(4);
    let p = Point { x : 1, ys : [1, 2] };
    let p = p.set_x(5);
    let p = p.mod_ys(|ys| ys.push_back(3));
    let q = p;
    let p = p.mod_x(|x| x + 1);
    println $ [arr.to_iter.sum, kept.to_iter.sum, old, p.@x, q.@x, p.@ys.@size].to_string
);
"#;

/// Every value checked at `-O max` is one checked at `-O none` too, whichever kind of write checked
/// it: the fingerprint leaves out the element or the field the write replaces, which `-O max` moves
/// out of the value before checking it and `-O none` checks in place.
#[test]
pub fn test_fingerprints_name_the_same_checks_at_every_level() {
    let (none_output, none_trace) = build_and_trace(UPDATES, "none", &[]);
    let (max_output, max_trace) = build_and_trace(UPDATES, "max", &[]);
    assert_eq!(none_output, max_output, "the two levels print the same");
    assert!(
        none_trace.values().any(|counts| counts.shared > 0),
        "the program copies a value another name holds, and the trace counts it: {:?}",
        none_trace
    );
    for (fingerprint, max_counts) in &max_trace {
        let none_counts = none_trace.get(fingerprint).unwrap_or_else(|| {
            panic!(
                "the value of fingerprint {} checked at -O max ({:?}) is checked at -O none too: \
                 {:?}",
                fingerprint, max_counts, none_trace
            )
        });
        assert!(
            max_counts.shared <= none_counts.shared,
            "the value of fingerprint {} is shared no more often at -O max ({:?}) than at -O none \
             ({:?})",
            fingerprint,
            max_counts,
            none_counts
        );
    }
}

/// A write into a global value copies it, which the trace counts apart from a shared local value.
#[test]
pub fn test_a_global_value_is_counted_apart() {
    let source = r#"
module Main;

table : Array I64;
table = Array::from_map(4, |i| i);

main : IO ();
main = println $ table.set(0, 9).to_iter.sum.to_string;
"#;
    let (output, trace) = build_and_trace(source, "none", &[]);
    assert_eq!(output.trim(), "15");
    assert!(
        trace
            .values()
            .any(|counts| counts.global == 1 && counts.unique == 0 && counts.shared == 0),
        "the write into the global array is counted as a global answer: {:?}",
        trace
    );
}

/// `FIX_UNIQUENESS_TRACE_STOP=<fingerprint>:<count>` stops the program at the check that finds the
/// value of that fingerprint shared more than `count` times, and lets it run where the value is
/// shared at most `count` times.
#[test]
pub fn test_the_trace_stops_where_a_value_is_shared_past_a_count() {
    let source = r#"
module Main;

main : IO ();
main = (
    let arr = Array::from_map(3, |i| i);
    let kept = arr;
    let arr = arr.set(0, 5);
    println $ (arr.to_iter.sum + kept.to_iter.sum).to_string
);
"#;
    let (temp_dir, program_path) = build_program(
        source,
        "none",
        &["--trace-uniqueness"],
        None,
        "a program copying a shared array",
    );
    let trace_path = temp_dir.path().join("trace");
    let output = run_traced(&program_path, &trace_path, &[]);
    assert!(output.status.success(), "the program runs: {:?}", output);
    let trace = read_trace(&trace_path);
    let (fingerprint, counts) = trace
        .iter()
        .find(|(_, counts)| counts.shared > 0)
        .expect("the copy of the shared array is counted");

    let allowed = format!("{}:{}", fingerprint, counts.shared);
    let output = run_traced(
        &program_path,
        &trace_path,
        &[("FIX_UNIQUENESS_TRACE_STOP", &allowed)],
    );
    assert!(
        output.status.success(),
        "the program runs where the value is shared as often as allowed: {:?}",
        output
    );

    let exceeded = format!("{}:{}", fingerprint, counts.shared - 1);
    let output = run_traced(
        &program_path,
        &trace_path,
        &[("FIX_UNIQUENESS_TRACE_STOP", &exceeded)],
    );
    assert!(!output.status.success(), "the program stops: {:?}", output);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains(&format!(
            "The value of fingerprint {} was shared",
            fingerprint
        )),
        "the program says which value was shared too often: {}",
        stderr
    );
}

/// A check that only answers whether a value is unique, as `Std::unsafe_is_unique` makes, is left
/// out of the trace.
#[test]
pub fn test_a_check_that_only_asks_is_left_out() {
    let source = r#"
module Main;

type Cell = box struct { x : I64 };

main : IO () = (
    let x = *pure(1);
    let c = Cell { x : x };
    let kept = c;
    let (unique, c) = c.unsafe_is_unique;
    println $ unique.to_string + " " + (c.@x + kept.@x).to_string
);
"#;
    let (output, trace) = build_and_trace(source, "none", &[]);
    assert_eq!(output.trim(), "false 2");
    assert!(
        trace.values().all(|counts| counts.shared == 0),
        "the question on the shared cell is not counted: {:?}",
        trace
    );
}

/// A write whose check the compiler drops, having proved the value unique, is counted as a unique
/// answer under the same fingerprint as in a build that keeps the check.
#[test]
pub fn test_a_write_proven_unique_is_counted_as_unique() {
    let source = r#"
module Main;

main : IO () = (
    let n = *pure(20);
    let arr = Array::from_map(n, |i| i * 3);
    let arr = arr.set(2, 7);
    println $ arr.to_iter.sum.to_string
);
"#;
    let (none_output, none_trace) = build_and_trace(source, "none", &[]);
    let (max_output, max_trace) = build_and_trace(source, "max", &[]);
    assert_eq!(none_output, max_output, "the two levels print the same");
    assert!(
        none_trace.iter().any(|(fingerprint, none_counts)| {
            none_counts.unique > 0
                && max_trace
                    .get(fingerprint)
                    .is_some_and(|max_counts| max_counts.unique > 0)
        }),
        "the write into the fresh array is counted as unique at both levels: -O none {:?}, -O max \
         {:?}",
        none_trace,
        max_trace
    );
}

/// A write that finds a threaded value shared is counted as a shared answer.
#[test]
pub fn test_a_threaded_value_found_shared_is_counted() {
    let source = r#"
module Main;

main : IO () = (
    let n = *pure(3);
    let ptr = *FFI::pack_for_thread(Array::from_map(n, |i| i + 1));
    let arr : Array I64 = *FFI::unpack_from_thread(ptr);
    let kept = arr;
    let arr = arr.set(0, 5);
    println $ (arr.to_iter.sum + kept.to_iter.sum).to_string
);
"#;
    let (output, trace) = build_and_trace(source, "none", &["--threaded"]);
    assert_eq!(output.trim(), "16");
    assert!(
        trace.values().any(|counts| counts.shared == 1),
        "the copy of the shared threaded array is counted: {:?}",
        trace
    );
}

/// Values that differ only in a number they hold are counted under different fingerprints.
#[test]
pub fn test_values_differing_in_a_number_have_different_fingerprints() {
    let source = r#"
module Main;

type Cell = box struct { x : I64, y : I64 };

main : IO () = (
    let x = *pure(1);
    let a = Cell { x : x, y : 0 };
    let b = Cell { x : x + 1, y : 0 };
    let kept_a = a;
    let kept_b = b;
    let a = a.set_y(5);
    let b = b.set_y(5);
    println $ [a.@x, b.@x, kept_a.@x, kept_b.@x].to_string
);
"#;
    let (output, trace) = build_and_trace(source, "none", &[]);
    assert_eq!(output.trim(), "[1, 2, 1, 2]");
    let shared = trace
        .values()
        .filter(|counts| counts.shared > 0)
        .copied()
        .collect::<Vec<_>>();
    assert_eq!(
        shared,
        vec![
            Counts {
                unique: 0,
                shared: 1,
                global: 0
            },
            Counts {
                unique: 0,
                shared: 1,
                global: 0
            }
        ],
        "each of the two shared cells is counted under a fingerprint of its own: {:?}",
        trace
    );
}

/// A fingerprint reads the same bytes in every run: the slots of an array no write has filled yet,
/// as those of the buffer a number's text is written into, hold zero bytes rather than whatever the
/// heap held before.
#[test]
pub fn test_fingerprints_do_not_depend_on_the_heap() {
    let source = r#"
module Main;

main : IO () = (
    let n = *pure(123456);
    println $ (n.to_F64 / 7.0).to_string + " " + (n * 3).to_string
);
"#;
    let (temp_dir, program_path) = build_program(
        source,
        "max",
        &["--trace-uniqueness"],
        None,
        "a program writing numbers as text",
    );
    let traces: Vec<Map<String, Counts>> = ["0", "170"]
        .iter()
        .map(|perturb| {
            let trace_path = temp_dir.path().join(format!("trace-{}", perturb));
            let output = run_traced(&program_path, &trace_path, &[("MALLOC_PERTURB_", perturb)]);
            assert!(output.status.success(), "the program runs: {:?}", output);
            read_trace(&trace_path)
        })
        .collect();
    assert_eq!(
        traces[0], traces[1],
        "the trace is the same whatever bytes the heap hands out"
    );
}

/// A field modified while another name holds the struct is checked under one fingerprint at every
/// level: `-O none` checks the struct whole before setting the field, and `-O max` punches the field
/// out and checks the struct without it, so the fingerprint leaves the field out at both.
#[test]
pub fn test_a_modified_field_is_left_out_of_the_fingerprint() {
    let source = r#"
module Main;

type Point = box struct { x : I64, y : I64 };

main : IO () = (
    let n = *pure(3);
    let p = Point { x : n, y : n * 2 };
    let kept = p;
    let p = p[^x].imod(|x| x + 1);
    println $ [p.@x, p.@y, kept.@x].to_string
);
"#;
    let (none_output, none_trace) = build_and_trace(source, "none", &[]);
    let (max_output, max_trace) = build_and_trace(source, "max", &[]);
    assert_eq!(none_output, max_output, "the two levels print the same");
    for (fingerprint, max_counts) in &max_trace {
        assert!(
            none_trace.contains_key(fingerprint),
            "the value of fingerprint {} checked at -O max ({:?}) is checked at -O none too: {:?}",
            fingerprint,
            max_counts,
            none_trace
        );
    }
}
