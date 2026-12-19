//! Updating an element of an array or a field of a boxed struct through a function that reads the
//! value being updated: `Array::mod`, `act` and `imod` on an element, and `mod_<field>`, `act_<field>`
//! and `imod` on a field. The function captures the value, so the value is shared while the function
//! runs; the update writes after the call, where the capture is gone, and so writes in place at
//! every optimization level. An update of a unique value hands its function the element or field
//! unique.

use crate::tests::test_uniqueness_trace::build_and_trace;
use crate::tests::test_util::{assert_succeeded, build_program};
use std::process::Command;

/// Each update's function reads the value it updates. `get_args` keeps the values out of reach of
/// constant folding.
const UPDATES_READING_THEIR_TARGET: &str = r#"
module Main;

type Point = box struct { x : I64, y : I64 };

main : IO ();
main = (
    let n = (*get_args).@size;
    let a = Array::from_map(3, |i| i + n);
    let a = a.mod(0, |v| v + a.@(1));
    let a = a[1].imod(|v| v + a.@(2));
    let (old, a) = a.act(2, |v| (v, v + a.@(0)));
    let p = Point { x : n, y : 10 };
    let p = p.mod_x(|v| v + p.@y);
    let p = p[^y].imod(|v| v + p.@x);
    let (old_y, p) = p.act_y(|v| (v, v * p.@x));
    println $ [a.@(0), a.@(1), a.@(2), old, p.@x, p.@y, old_y].to_string
);
"#;

/// An update whose function reads the value it updates finds the value unique when it writes, at
/// `-O none` and at `-O max`, so no update copies the value.
#[test]
pub fn test_an_update_whose_function_reads_its_target_writes_in_place() {
    for opt_level in ["none", "max"] {
        let (output, trace) = build_and_trace(UPDATES_READING_THEIR_TARGET, opt_level, &[]);
        assert_eq!(
            output, "[3, 5, 6, 3, 11, 231, 21]\n",
            "the updates compute their results at -O {}",
            opt_level
        );
        let shared = trace
            .iter()
            .filter(|(_, counts)| counts.shared > 0)
            .collect::<Vec<_>>();
        assert!(
            shared.is_empty(),
            "no update finds its value shared at -O {}: {:?}",
            opt_level,
            shared
        );
    }
}

/// Where another name still holds the value, an update whose function reads the value copies it,
/// and the value the other name holds is left as it was.
#[test]
pub fn test_an_update_whose_function_reads_its_target_leaves_a_shared_value_alone() {
    let source = r#"
module Main;

type Point = box struct { x : I64, y : I64 };

main : IO ();
main = (
    let n = (*get_args).@size;
    let a = Array::from_map(3, |i| i + n);
    let b = a.mod(0, |v| v + a.@(1));
    let c = a[1].imod(|v| v + a.@(2));
    let (old, d) = a.act(2, |v| (v, v + a.@(0)));
    let p = Point { x : n, y : 10 };
    let q = p.mod_x(|v| v + p.@y);
    let r = p[^y].imod(|v| v + p.@x);
    let (old_y, s) = p.act_y(|v| (v, v * p.@y));
    println $ [a, b, c, d].to_string;;
    println $ [old, p.@x, p.@y, q.@x, r.@y, s.@y, old_y].to_string
);
"#;
    for opt_level in ["none", "max"] {
        let (_dir, program_path) = build_program(
            source,
            opt_level,
            &[],
            None,
            "updates of a shared value whose functions read it",
        );
        let output = Command::new(&program_path)
            .output()
            .expect("Failed to run the compiled program");
        assert_succeeded(&output, &format!("the program at -O {}", opt_level));
        assert_eq!(
            String::from_utf8_lossy(&output.stdout),
            "[[1, 2, 3], [3, 2, 3], [1, 5, 3], [1, 2, 4]]\n[3, 1, 10, 11, 11, 100, 10]\n",
            "each update leaves the value another name holds as it was, at -O {}",
            opt_level
        );
    }
}

/// An update whose container and whose element or field are both unique hands its function the
/// element or field unique, so a write the function makes to it is made in place: `Array::mod`, `imod`
/// and `act` on an element, and `mod_<field>`, `imod` and `act_<field>` on a field of a boxed struct.
#[test]
pub fn test_an_update_of_a_unique_value_hands_its_function_a_unique_element() {
    let source = r#"
module Main;

type Holder = box struct { xs : Array I64 };

main : IO ();
main = (
    let n = (*get_args).@size;
    let arr = Array::from_map(2, |i| Array::fill(1, i + n));
    let arr = arr.mod(0, |xs| xs.push_back(1));
    let arr = arr[0].imod(|xs| xs.push_back(2));
    let (_, arr) = arr.act(0, |xs| ((), xs.push_back(3)));
    let h = Holder { xs : Array::fill(1, n) };
    let h = h.mod_xs(|xs| xs.push_back(1));
    let h = h[^xs].imod(|xs| xs.push_back(2));
    let (_, h) = h.act_xs(|xs| ((), xs.push_back(3)));
    println $ [arr.@(0), h.@xs].to_string
);
"#;
    for opt_level in ["none", "max"] {
        let (output, trace) = build_and_trace(source, opt_level, &[]);
        assert_eq!(
            output, "[[1, 1, 2, 3], [1, 1, 2, 3]]\n",
            "the updates compute their results at -O {}",
            opt_level
        );
        let shared = trace
            .iter()
            .filter(|(_, counts)| counts.shared > 0)
            .collect::<Vec<_>>();
        assert!(
            shared.is_empty(),
            "no update finds its value or the element it hands over shared at -O {}: {:?}",
            opt_level,
            shared
        );
    }
}
