//! `--trace-uniqueness` builds a program that counts, for each value whose unique ownership an
//! operation checks, how often the value was unique, shared or a global value, keyed by a
//! fingerprint of the value's contents, and appends the counts to the file `FIX_UNIQUENESS_TRACE`
//! names.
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
struct Counts {
    unique: u64,
    shared: u64,
    global: u64,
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

/// The trace at `path`, keyed by fingerprint.
fn read_trace(path: &Path) -> Map<String, Counts> {
    let text = fs::read_to_string(path).expect("Failed to read the uniqueness trace");
    let mut trace: Map<String, Counts> = Map::default();
    for line in text.lines() {
        let fields: Vec<&str> = line.split('\t').collect();
        assert_eq!(fields.len(), 4, "a line of the trace has four fields: `{}`", line);
        let count = |i: usize| fields[i].parse::<u64>().expect("a count is a number");
        let counts = trace.entry(fields[3].to_string()).or_default();
        counts.unique += count(0);
        counts.shared += count(1);
        counts.global += count(2);
    }
    trace
}

/// Builds `source` with the trace at `opt_level`, runs it, and returns what it printed and its
/// trace.
fn build_and_trace(source: &str, opt_level: &str) -> (String, Map<String, Counts>) {
    let (temp_dir, program_path) = build_program(
        source,
        opt_level,
        &["--trace-uniqueness"],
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
    let (none_output, none_trace) = build_and_trace(UPDATES, "none");
    let (max_output, max_trace) = build_and_trace(UPDATES, "max");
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
    let (output, trace) = build_and_trace(source, "none");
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
/// value of that fingerprint shared for more than `count` times, and lets it run where the value is
/// shared no more often than that.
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
        stderr.contains(&format!("The value of fingerprint {} was shared", fingerprint)),
        "the program says which value was shared too often: {}",
        stderr
    );
}
