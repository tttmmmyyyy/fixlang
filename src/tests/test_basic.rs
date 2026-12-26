use crate::{
    configuration::{Configuration, FixOptimizationLevel, SubCommand, ValgrindTool},
    constants::{
        COMPILER_TEST_WORKING_PATH, I16_NAME, I32_NAME, I64_NAME, I8_NAME, U16_NAME, U32_NAME,
        U64_NAME, U8_NAME,
    },
    env_vars,
    error::panic_if_err,
    misc::{function_name, number_to_varname},
    tests::test_util::{
        assert_grammar_accepts, assert_grammar_rejects, emitted_llvm_ir, fix_command,
        generated_llvm_ir_modules, integer_operations_checked_config, run_source_assert_failed,
        run_source_capture, runtime_checked_config, test_files_in_directory, test_source,
        test_source_fail, test_source_with_c, EmittedIr,
    },
};
use rand::{thread_rng, Rng};
use std::{
    fs::{self, remove_file, File},
    io::Write,
    path::{Path, PathBuf},
};

/// The head of a test source: the `Main` module declaration followed by `Array::assert_unique`,
/// which aborts unless the array's storage is uniquely referenced. Tests that check that an array
/// operation mutates in place instead of copying prepend this to their source.
const MAIN_MODULE_WITH_ARRAY_ASSERT_UNIQUE: &str = r#"
module Main;

namespace Array {
    assert_unique : Lazy String -> Array a -> Array a;
    assert_unique = |msg, arr| (
        let (unique, arr) = arr._unsafe_is_storage_unique;
        if !unique { undefined("Array is not unique: " + msg()) };
        arr
    );
}
"#;

/// Checks that `*`, `/` and `%` bind tighter than `+`, that `/` truncates, and that the literal
/// `1e1_I64` is the integer 10.
#[test]
pub fn test0() {
    let source = r#"    
            module Main;
            
            main : IO ();
            main = (
                assert_eq(|_|"case 1", 5 + 3 * 8 / 5 + 7 % 3, 1e1_I64);;
                pure()
            );
        "#;
    test_source(&source, Configuration::develop_mode());
}

/// Checks that a `loop_m` whose state tuple carries a boxed array leaks nothing. `continue_m`
/// and `break_m` wrap the state tuple in a `LoopState` union and pass it to `pure` at an owning
/// position, so borrow-ification treats that union as owned, as its payload is an owned tuple.
/// Treating it as borrowed brackets the call with a retain that has no matching release and
/// leaks the array. Runs under memcheck.
#[test]
pub fn test_loop_m_array_state_no_leak() {
    let source = r#"
            module Main;

            main : IO ();
            main = (
                let arr = *loop_m((Array::empty(10), 0), |(arr, i)|
                    if i == 5 { break_m $ arr }
                    else { continue_m $ (arr.push_back(i * i), i + 1) }
                );
                assert_eq(|_|"size", arr.@size, 5);;
                assert_eq(|_|"elems", arr, [0, 1, 4, 9, 16]);;
                pure()
            );
        "#;
    test_source(&source, Configuration::develop_mode());
}

/// Checks that a `loop` whose state is a tuple of two arrays keeps both arrays alive through
/// every turn and reads them back as written afterwards. The `LoopState` union wraps a value
/// holding two reference-counting units, and is itself one unboxed union and so one unit of its
/// own. Runs under memcheck.
#[test]
pub fn test_loop_two_array_state_stays_alive() {
    let source = r#"
            module Main;

            walk : (Array I64, Array I64) -> Array I64 -> I64;
            walk = |start, extra| (
                let (a, b) = loop((0, start), |(i, (a, b))|
                    if i == 4 { break $ (a, b) };
                    continue $ (i + 1, (a.set(i, i * extra.@size), b.set(i, i * 2)))
                );
                let s = a.to_iter.fold(0, |x, acc| acc + x);
                let t = b.to_iter.fold(0, |x, acc| acc + x);
                s * 1000 + t
            );

            main : IO ();
            main = (
                let start = (Array::fill(4, 0), Array::fill(4, 0));
                let extra = Array::fill(3, 1);
                assert_eq(|_|"walk", walk(start, extra), 18 * 1000 + 12);;
                pure()
            );
        "#;
    test_source(&source, Configuration::develop_mode());
}

/// Checks that destructuring an unboxed tuple and passing its array field to a borrowing call,
/// then reading the field again, is memory-safe. Cancellation keeps the retain of the field's
/// move through the destructure pending and cancels it across the borrow call. Runs under
/// memcheck.
#[test]
pub fn test_unboxed_destructure_field_borrow() {
    let source = r#"
            module Main;

            tally : Array I64 -> I64 -> I64;
            tally = |arr, i| if i == arr.@size { 0 } else { arr.@(i) + tally(arr, i + 1) };

            process : (Array I64, I64) -> I64;
            process = |pair| (
                let (arr, n) = pair;
                let s = tally(arr, 0);
                s + arr.@size + n
            );

            main : IO ();
            main = (
                let r = process((Array::fill(4, 7), 100));
                assert_eq(|_|"process", r, 28 + 4 + 100);;
                pure()
            );
        "#;
    test_source(&source, Configuration::develop_mode());
}

/// Checks that wrapping a borrowed array `p` in `some(p)` and passing it to a borrowing
/// position leaves `p` alive for the caller's later read. Building the union lays the borrowed
/// payload in place, so borrow-ification must not release `p` through that union; a release
/// there makes the caller's read a use-after-free. Runs under memcheck.
#[test]
pub fn test_union_borrow_no_double_free() {
    let source = r#"
            module Main;

            peek_opt : Option (Array I64) -> I64 -> I64;
            peek_opt = |o, n| if n == 0 { o.map(|a| a.@size).as_some_or(0) } else { peek_opt(o, n - 1) };

            via_union : Array I64 -> I64 -> I64;
            via_union = |p, n| if n == 0 { p.@size } else { peek_opt(some(p), 3) + via_union(p, n - 1) };

            main : IO ();
            main = (
                let a = Array::fill(5, 7);
                let r = via_union(a, 2);
                assert_eq(|_|"via_union", r + a.@size + a.@(0), 15 + 5 + 7);;
                pure()
            );
        "#;
    test_source(&source, Configuration::develop_mode());
}

/// Checks that cancellation respects an array's per-arm fate: after a borrowing call reads the
/// array, one `if` arm consumes it with `push_back` and the other drops it and returns a fresh
/// array. Cancellation keeps the release that lowering placed on the dropping arm. Runs under
/// memcheck.
#[test]
pub fn test_cancel_match_arm_array_fate() {
    let source = r#"
            module Main;

            tally : Array I64 -> I64 -> I64;
            tally = |arr, i| if i == arr.@size { 0 } else { arr.@(i) + tally(arr, i + 1) };

            choose : Array I64 -> Bool -> Array I64;
            choose = |arr, keep| (
                let n = tally(arr, 0);
                if keep { arr.push_back(n) } else { Array::fill(1, n) }
            );

            main : IO ();
            main = (
                let r1 = choose(Array::fill(3, 2), true);
                let r2 = choose(Array::fill(3, 5), false);
                assert_eq(|_|"choose", r1.@size + r2.@size, 4 + 1);;
                pure()
            );
        "#;
    test_source(&source, Configuration::develop_mode());
}

/// Checks that unique-check elimination drops the force-unique clone from `set` on a locally
/// fresh array, which then still computes the right values in place. A `set` on an array read
/// out of a boxed container keeps its check and clones, leaving the array's other holder
/// untouched. Runs under memcheck, where a wrongly dropped clone shows up as corruption.
#[test]
pub fn test_unique_check_elim_fresh_and_shared() {
    let source = r#"
            module Main;

            main : IO ();
            main = (
                let a = Array::fill(3, 0);
                let a = a.set(0, 10);
                let a = a.set(1, 20);
                let a = a.set(2, 30);
                assert_eq(|_|"fresh sets", a.@(0) + a.@(1) + a.@(2), 60);;

                let shared = Array::fill(2, 7);
                let outer = [shared, shared];
                let mutated = outer.@(0).set(0, 99);
                let sibling = outer.@(1);
                assert_eq(|_|"mutated", mutated.@(0), 99);;
                assert_eq(|_|"sibling untouched", sibling.@(0), 7);;
                pure()
            );
        "#;
    test_source(&source, Configuration::develop_mode());
}

/// Checks that a `set` after an `if` whose one branch shares the array keeps its force-unique
/// check. The provenance analysis joins the branches' exit environments, so the array is
/// possibly shared at the `set`; the `set` clones and `keep`'s copy keeps its original value.
/// Runs both branches under memcheck, where eliding the check corrupts `keep` and double-frees
/// its array.
#[test]
pub fn test_unique_check_elim_branch_shared() {
    let source = r#"
            module Main;

            run : Bool -> I64;
            run = |flag| (
                let a = Array::fill(3, 0);
                let keep = if flag { [a] } else { [] };
                let a2 = a.set(0, 99);
                let kept = if keep.get_size == 0 { 0 } else { keep.@(0).@(0) };
                a2.@(0) + kept
            );

            main : IO ();
            main = (
                assert_eq(|_|"flag true", run(true), 99);;
                assert_eq(|_|"flag false", run(false), 99);;
                pure()
            );
        "#;
    test_source(&source, Configuration::develop_mode());
}

/// Checks chained `Array::mod`: the first `mod` returns a uniquely owned array through its
/// `plug`, so the second one drops its force-unique check. A `mod` on a shared array keeps its
/// check and clones, leaving its other holder untouched. Runs under memcheck.
#[test]
pub fn test_unique_check_elim_chained_array_mod() {
    let source = r#"
            module Main;

            main : IO ();
            main = (
                let a = Array::fill(3, 0);
                let a = a.mod(0, |x| x + 1).mod(1, |x| x + 2);
                assert_eq(|_|"chained mod", a.@(0) + a.@(1), 3);;

                let s = Array::fill(2, 5);
                let keep = [s];
                let s2 = s.mod(0, |x| x + 90);
                assert_eq(|_|"shared mod mutated", s2.@(0), 95);;
                assert_eq(|_|"shared mod original intact", keep.@(0).@(0), 5);;
                pure()
            );
        "#;
    test_source(&source, Configuration::develop_mode());
}

/// Checks chained field updates on a boxed struct: a struct `set`/`mod` returns a uniquely
/// owned struct, so after the first update the rest write in place with the check dropped. An
/// update on a shared struct keeps its check and clones, leaving its other holder untouched.
/// Runs under memcheck.
#[test]
pub fn test_unique_check_elim_chained_struct_fields() {
    let source = r#"
            module Main;

            type Rec = box struct { x : I64, y : I64 };

            main : IO ();
            main = (
                let r = Rec { x : 1, y : 2 };
                let r = r.set_x(10).mod_y(|v| v + 20);
                assert_eq(|_|"chained fresh", r.@x + r.@y, 32);;

                let s = Rec { x : 5, y : 6 };
                let keep = [s];
                let s2 = s.set_x(99);
                assert_eq(|_|"shared mutated", s2.@x, 99);;
                assert_eq(|_|"shared original intact", keep.@(0).@x, 5);;
                pure()
            );
        "#;
    test_source(&source, Configuration::develop_mode());
}

/// Checks that a boxed field destructured out of a shared boxed struct counts as shared:
/// mutating it keeps its force-unique check and clones, leaving the struct's other holder
/// untouched. A field read out of a boxed container has `Dyn` provenance, like a boxed union's
/// payload. Eliding the check here corrupts `keep` and double-frees its array. Runs under
/// memcheck.
#[test]
pub fn test_unique_check_elim_destructured_boxed_field_shared() {
    let source = r#"
            module Main;

            type S = box struct { data : Array I64 };

            main : IO ();
            main = (
                let s = S { data : Array::fill(3, 0) };
                let keep = [s];
                let S { data : data } = s;
                let data = data.set(0, 99);
                assert_eq(|_|"extracted mutated", data.@(0), 99);;
                assert_eq(|_|"shared holder intact", keep.@(0).@data.@(0), 0);;
                pure()
            );
        "#;
    test_source(&source, Configuration::develop_mode());
}

/// Checks that a function returning `()` compiles and runs when one branch returns a unit-typed
/// call result and the other the literal `()`. The provenance analysis joins the two branches,
/// which requires a fieldless value to have a single provenance representation whether it comes
/// from the type or from a constructor.
#[test]
pub fn test_fieldless_value_merged_across_branch_compiles() {
    let source = r#"
            module Main;

            dbg : Bool -> String -> ();
            dbg = |cond, msg| if cond { debug_eprintln(msg) } else { () };

            main : IO ();
            main = (
                eval dbg(false, "x");
                eval dbg(true, "y");
                pure()
            );
        "#;
    test_source(&source, Configuration::develop_mode());
}

/// Checks that mutating an array projected twice out of an unboxed tuple keeps its force-unique
/// check when the first projection `keep` is shared by storing it twice. Reference counting
/// retains the shared field on the container before projecting it, so both projections read a
/// shared value and the check stays. Runs under memcheck.
#[test]
pub fn test_unique_check_elim_reprojected_alias_shared() {
    let source = r#"
            module Main;

            main : IO ();
            main = (
                let a = Array::fill(3, 0);
                let t = (a, 7);
                let keep = t.@0;
                let held = (keep, keep);
                let m = t.@0;
                let m2 = m.set(0, 99);
                assert_eq(|_|"mutated", m2.@(0), 99);;
                assert_eq(|_|"held.0 intact", held.@0.@(0), 0);;
                assert_eq(|_|"held.1 intact", held.@1.@(0), 0);;
                pure()
            );
        "#;
    test_source(&source, Configuration::develop_mode());
}

/// Checks that mutating an array projected twice out of an unboxed tuple keeps its force-unique
/// check when the first projection `y` stays live across the mutation and is read afterwards.
/// The sharing comes from that liveness alone, where
/// `test_unique_check_elim_reprojected_alias_shared` shares the first projection by storing it
/// in a tuple. Runs under memcheck, where a wrongly elided check shows as corruption of `y`.
#[test]
pub fn test_unique_check_elim_reprojected_alias_live_across_mutation() {
    let source = r#"
            module Main;

            main : IO ();
            main = (
                let t = (Array::fill(3, 7), 0);
                let y = t.@0;
                let a = t.@0;
                let a = a.set(0, 99);
                assert_eq(|_|"mutated", a.@(0), 99);;
                assert_eq(|_|"held intact", y.@(0), 7);;
                pure()
            );
        "#;
    test_source(&source, Configuration::develop_mode());
}

/// Checks the per-caller specialization of a function that mutates its array argument: the
/// unique caller's clone drops the check and writes in place, and the shared caller's version
/// keeps the check and clones. The shared caller's other holder stays untouched. Runs under
/// memcheck, where a wrongly dropped check shows as corruption.
#[test]
pub fn test_unique_check_elim_specialized_shared_and_unique() {
    let source = r#"
            module Main;

            bump : Array I64 -> Array I64;
            bump = |arr| arr.set(0, arr.@(0) + 100);

            main : IO ();
            main = (
                let u = Array::fill(2, 1);
                let u = bump(u);
                assert_eq(|_|"unique caller", u.@(0), 101);;

                let s = Array::fill(2, 5);
                let keep = [s];
                let s2 = bump(s);
                assert_eq(|_|"shared caller mutated", s2.@(0), 105);;
                assert_eq(|_|"shared caller original intact", keep.@(0).@(0), 5);;
                pure()
            );
        "#;
    test_source(&source, Configuration::develop_mode());
}

/// Checks a loop that increments each element of an array it threads through. Entered with a
/// unique array, every `set` writes in place; entered with a shared one, the first `set` clones
/// and the rest write in place on that clone. Either way the array's other holder stays
/// untouched. Runs under memcheck.
#[test]
pub fn test_unique_check_elim_specialized_loop_shared_entry() {
    let source = r#"
            module Main;

            inc_all : Array I64 -> Array I64;
            inc_all = |arr| loop((0, arr), |(i, a)|
                if i == a.@size { break $ a }
                else { continue $ (i + 1, a.set(i, a.@(i) + 1)) }
            );

            main : IO ();
            main = (
                let u = inc_all(Array::fill(3, 0));
                assert_eq(|_|"unique loop", u.@(0) + u.@(1) + u.@(2), 3);;

                let s = Array::fill(3, 10);
                let keep = [s];
                let r = inc_all(s);
                assert_eq(|_|"shared loop result", r.@(0), 11);;
                assert_eq(|_|"shared loop original intact", keep.@(0).@(0), 10);;
                pure()
            );
        "#;
    test_source(&source, Configuration::develop_mode());
}

/// Checks `Array::act` with the `Option` functor, which has no functor-specialized variant and
/// so decides at run time whether to take its in-place arm. On an array proven unique the
/// runtime check folds away and the in-place arm computes the right values. On a shared array
/// the check stays and the shared arm clones, leaving the other holder untouched. Runs under
/// memcheck, where a wrongly dropped check shows as corruption.
#[test]
pub fn test_unique_check_elim_generic_act() {
    let source = r#"
            module Main;

            main : IO ();
            main = (
                let a = Array::fill(3, 0);
                let a = a.set(0, 10).set(1, 20).set(2, 30);
                let a = a.act(1, |x| Option::some(x + 5)).as_some;
                assert_eq(|_|"unique act", a.@(0) + a.@(1) + a.@(2), 65);;

                let s = Array::fill(2, 7);
                let keep = [s];
                let s2 = s.act(0, |x| Option::some(x + 90)).as_some;
                assert_eq(|_|"shared act mutated", s2.@(0), 97);;
                assert_eq(|_|"shared act original intact", keep.@(0).@(0), 7);;
                pure()
            );
        "#;
    test_source(&source, Configuration::develop_mode());
}

/// Checks that unique-check elimination drops the force-unique clone from `Array::swap` on an
/// array proven unique, which then swaps in place. A swap on a shared array keeps its check and
/// clones, so its other holder keeps the original order. Runs under memcheck, where a wrongly
/// dropped clone shows up as corruption of the other holder.
#[test]
pub fn test_unique_check_elim_swap_fresh_and_shared() {
    let source = r#"
            module Main;

            main : IO ();
            main = (
                let a = Array::fill(4, 0);
                let a = a.set(0, 10).set(1, 20).set(2, 30).set(3, 40);
                let a = a.swap(0, 3);
                assert_eq(|_|"fresh swap", a.@(0) * 1000 + a.@(3), 40010);;

                let s = Array::fill(2, 0);
                let s = s.set(0, 7).set(1, 9);
                let keep = [s];
                let s2 = s.swap(0, 1);
                assert_eq(|_|"shared swap mutated", s2.@(0) * 10 + s2.@(1), 97);;
                assert_eq(|_|"shared swap original intact", keep.@(0).@(0) * 10 + keep.@(0).@(1), 79);;
                pure()
            );
        "#;
    test_source(&source, Configuration::develop_mode());
}

/// Checks that in `let x = if c { a }; b;` the first semicolon ends the `if` and the second
/// ends the `let`, so `x` is bound to the `if`'s value.
#[test]
pub fn test_if_semicolon_in_let() {
    let source = r#"    
            module Main;
            
            main : IO ();
            main = (
                let x = if true { 1 }; 2; // First semicolon is for `if`, and second semicolon is for `let`.
                assert_eq(|_|"case 1", x, 1);;
                pure()
            );
        "#;
    test_source(&source, Configuration::develop_mode());
}

/// Checks that unary minus applies to a variable bound by `let ... in` written as a function
/// argument.
#[test]
pub fn test1() {
    let source = r#"
            module Main; 
                        
            main : IO ();
            main = (
                assert_eq(|_|"", let x = 5 in -x, -5);;
                pure()
            );
        "#;
    test_source(&source, Configuration::develop_mode());
}

/// Checks that a `let ... in` expression evaluates to its body when the body leaves the bound
/// variable unused.
#[test]
pub fn test2() {
    let source = r#"
            module Main; 
            
            main : IO ();
            main = (
                assert_eq(|_|"", let x = 5 in 3, 3);;
                pure()
            );
        "#;
    test_source(source, Configuration::develop_mode());
}

/// Checks that the body of nested `let ... in` expressions reads the outer binding.
#[test]
pub fn test3() {
    let source = r#"
        module Main; 
        
        main : IO ();
        main = (
            assert_eq(|_|"", let n = -5 in let p = 5 in n, -5);;
            pure()
        );
    "#;
    test_source(source, Configuration::develop_mode());
}

/// Checks that the body of nested `let ... in` expressions reads the inner binding.
#[test]
pub fn test4() {
    let source = r#"
        module Main; 
        
        main : IO ();
        main = (
            assert_eq(|_|"", let n = -5 in let p = 5 in p, 5);;
            pure()
        );
    "#;
    test_source(source, Configuration::develop_mode());
}

/// Checks that an inner `let ... in` binding shadows an outer binding of the same name.
#[test]
pub fn test5() {
    let source = r#"
        module Main; 
        
        main : IO ();
        main = (
            assert_eq(|_|"", let x = -5 in let x = 5 in x, 5);;
            pure()
        );
    "#;
    test_source(source, Configuration::develop_mode());
}

/// Checks that a `let ... in` expression can be the bound value of another `let ... in`.
#[test]
pub fn test6() {
    let source = r#"
        module Main;
        
        main : IO ();
        main = (
            assert_eq(|_|"", let x = let y = 3 in y in x, 3);;
            pure()
        );
    "#;
    test_source(source, Configuration::develop_mode());
}

/// Checks that a lambda literal can be applied directly, here ignoring its argument.
#[test]
pub fn test7() {
    let source = r#"
        module Main;         
        main : IO ();
        main = (
            assert_eq(|_|"", (|x| 5)(10), 5);;
            pure()
        );
    "#;
    test_source(source, Configuration::develop_mode());
}

/// Checks that `$` applies a parenthesized lambda to its argument.
#[test]
pub fn test8() {
    let source = r#"
        module Main;

        main : IO ();
        main = (
            assert_eq(|_|"", (|x| x) $ 6, 6);;
            pure()
        );
    "#;
    test_source(source, Configuration::develop_mode());
}

/// Checks `let` bindings ended by `;` and a subtraction whose result is negative.
#[test]
pub fn test9_5() {
    let source = r#"
        module Main;         
        main : IO ();
        main = (
            let x = 3;
            let y = 5;
            assert_eq(|_|"", x - y, -2);;
            pure()
        );
    "#;
    test_source(source, Configuration::develop_mode());
}

/// Checks that a `let ... in` body can use the bound variable in an arithmetic expression.
#[test]
pub fn test10() {
    let source = r#"
        module Main; 
        main : IO ();
        main = (
            assert_eq(|_|"", let x = 5 in 2 + x, 7);;
            pure()
        );
    "#;
    test_source(source, Configuration::develop_mode());
}

/// Checks that `let ... in` bindings spanning several lines scope over the `;;` sequence that
/// follows them.
#[test]
pub fn test11() {
    let source = r#"
        module Main; 
        main : IO ();
        main = (
            let x = 5 in 
            let y = -3 in
            assert_eq(|_|"", x + y, 2);;
            pure()
        );
        "#;
    test_source(source, Configuration::develop_mode());
}

/// Checks a chain of `let ... in` bindings where a later binding is computed from earlier ones.
#[test]
pub fn test12() {
    let source = r#"
        module Main; 
        main : IO ();
        main = (
            let x = 5 in 
            let y = -3 in
            let z = 12 in
            let xy = x + y in
            assert_eq(|_|"", xy + z, 14);;
            pure()
        );
        "#;
    test_source(source, Configuration::develop_mode());
}

/// Checks that `add(5)` is a partial application that adds 5 to the argument it is later called
/// with.
#[test]
pub fn test13() {
    let source = r#"
        module Main;         main : IO ();
        main = (
            let f = add(5) in
            assert_eq(|_|"", f(3), 5+3);;
            pure()
        );
        "#;
    test_source(source, Configuration::develop_mode());
}

/// Checks that a partially applied `add(5)` can be called several times with different
/// arguments.
#[test]
pub fn test13_5() {
    let source = r#"
        module Main;         main : IO ();
        main = (
            let f = add(5) in
            assert_eq(|_|"", f(-3) + f(12), 5 - 3 + 5 + 12);;
            pure()
        );
        "#;
    test_source(source, Configuration::develop_mode());
}

/// Checks partial application of `add` to a variable, then calling the result with another
/// variable.
#[test]
pub fn test14() {
    let source = r#"
        module Main;         main : IO ();
        main = (
            let x = 3 in 
            let y = 5 in
            let f = add(x) in
            assert_eq(|_|"", f(y), 3 + 5);;
            pure()
        );
        "#;
    test_source(source, Configuration::develop_mode());
}

/// Checks that a lambda bound by `let ... in` computes `3 + x` for its argument.
#[test]
pub fn test15() {
    let source = r#"
        module Main;         main : IO ();
        main = (
            let f = |x| 3 + x in
            assert_eq(|_|"", f(5), 3 + 5);;
            pure()
        );
    "#;
    test_source(source, Configuration::develop_mode());
}

/// Checks that a lambda captures a `let`-bound variable and returns it, ignoring its own
/// argument.
#[test]
pub fn test15_5() {
    let source = r#"
        module Main;         main : IO ();
        main = (
            let x = 3;
            let f = |y| x;
            assert_eq(|_|"", f(5), 3);;
            pure()
        );
        "#;
    test_source(source, Configuration::develop_mode());
}

/// Checks that a lambda bound by `let ... in` computes `x + 3` with its parameter as the left
/// operand.
#[test]
pub fn test16() {
    let source = r#"
        module Main;         main : IO ();
        main = (
            let f = |x| x + 3 in
            assert_eq(|_|"", f(5), 3 + 5);;
            pure()
        );
        "#;
    test_source(source, Configuration::develop_mode());
}

/// Checks that `if true` evaluates to the `then` branch.
#[test]
pub fn test17() {
    let source = r#"
        module Main;         main : IO ();
        main = (
            assert_eq(|_|"", if true { 3 } else { 5 }, 3);;
            pure()
        );
    "#;
    test_source(source, Configuration::develop_mode());
}

/// Checks that `if false` evaluates to the `else` branch.
#[test]
pub fn test18() {
    let source = r#"
        module Main;         main : IO ();
        main = (
            assert_eq(|_|"", if false { 3 } else { 5 }, 5);;
            pure()
        );
    "#;
    test_source(source, Configuration::develop_mode());
}

/// Checks that `if` on a true `==` comparison evaluates to the `then` branch.
#[test]
pub fn test19() {
    let source = r#"
        module Main;         main : IO ();
        main = (
            assert_eq(|_|"", if 3 == 3 { 1 } else { 0 }, 1);;
            pure()
        );
    "#;
    test_source(source, Configuration::develop_mode());
}

/// Checks that `if` on a false `==` comparison evaluates to the `else` branch.
#[test]
pub fn test20() {
    let source = r#"
        module Main;         main : IO ();
        main = (
            assert_eq(|_|"", if 3 == 5 { 1 } else { 0 }, 0);;
            pure()
        );
    "#;
    test_source(source, Configuration::develop_mode());
}

/// Checks that an `else if` chain falls through to the final `else` when no condition holds.
#[test]
pub fn test20_5() {
    let source = r#"
        module Main;         main : IO ();
        main = (
            let ans = (
                if 2 == 0 {
                    0 
                } else if 2 == 1 {
                    1
                } else { 
                    2 
                }
            );
            assert_eq(|_|"", ans, 2);;
            pure ()
        );
    "#;
    test_source(source, Configuration::develop_mode());
}

/// Checks that `fix $ |loop, n| ...` defines a recursive local function, here factorial.
#[test]
pub fn test21() {
    let source = r#"
            module Main; 
            main : IO ();
            main = (
                let fact = fix $ |loop, n| if n == 0 { 1 } else { n * loop(n-1) };
                assert_eq(|_|"", fact(5), 5 * 4 * 3 * 2 * 1);;
                pure()
            );
        "#;
    test_source(source, Configuration::develop_mode());
}

/// Checks calling `fix` with the recursive function and its argument in one call, as `fix(f,
/// 5)`.
#[test]
pub fn test_fix_direct_call() {
    let source = r#"
            module Main; 
            main : IO ();
            main = (
                let fact5 = fix(|loop, n| if n == 0 { 1 } else { n * loop(n-1) }, 5);
                assert_eq(|_|"", fact5, 5 * 4 * 3 * 2 * 1);;
                pure()
            );
        "#;
    test_source(source, Configuration::develop_mode());
}

/// Checks that a two-argument tail-recursive function defined by `fix` runs a million
/// iterations without exhausting the stack in release mode.
#[test]
pub fn test22() {
    let n: i64 = 1000000;
    let source = format!(
        r#"
            module Main;
            main : IO ();
            main = (
                let g = fix $ |loop, a, x|
                            if x == 0 {{ 
                                a 
                            }} else {{
                                let a2 = a + x;
                                let x2 = x + -1;
                                loop(a2, x2)
                            }}
                in 
                    assert_eq(|_|"", g(0, {}), {});;
                    pure()
            );
        "#,
        n,
        (n * (n + 1)) / 2
    );
    test_source(
        source.as_str(),
        panic_if_err(Configuration::release_mode(SubCommand::Run)),
    );
}

/// Checks a non-tail-recursive function defined by `fix`, here Fibonacci with two recursive
/// calls.
#[test]
pub fn test22_5() {
    let source = r#"
        module Main;         main : IO ();
        main = (
            let fib = fix $ |f, n|
                        if n == 0 {
                            0
                        } else if n == 1 {
                            1
                        } else {
                            f(n+-1) + f(n+-2)
                        }
            in 
                assert_eq(|_|"", fib(10), 55);;
                pure()
        );
    "#;
    test_source(source, Configuration::develop_mode());
}

/// Checks a recursive global function, here Fibonacci with two recursive calls.
#[test]
pub fn test22_7() {
    let source = r#"
        module Main; 
        fib : I64 -> I64;
        fib = |n| (
            if n == 0 {
                0
            } else if n == 1 {
                1
            } else {
                fib(n-1) + fib(n-2)
            }
        );
        
        main : IO ();
        main = (
            assert_eq(|_|"", fib(30), 832040);;
            pure()
        );
    "#;
    test_source(source, Configuration::develop_mode());
}

/// Checks that `Array::fill` with size 0 builds an empty array without error.
#[test]
pub fn test23() {
    let source = r#"
        module Main;
        main : IO ();
        main = (
            eval Array::fill(0, 42);
            pure()
        );
        "#;
    test_source(source, Configuration::develop_mode());
}

/// Checks that `Array::fill` builds an array of the requested size.
#[test]
pub fn test24() {
    let source = r#"
        module Main;         main : IO ();
        main = (
            let arr = Array::fill(100, 42);
            assert_eq(|_|"", arr.@size, 100);;
            pure()
        );
        "#;
    test_source(source, Configuration::develop_mode());
}

/// Checks that reading an element of an array built by `Array::fill` returns the fill value.
#[test]
pub fn test25() {
    let source = r#"
        module Main;
        main : IO ();
        main = (
            let arr = Array::fill(100, 42);
            let elem = arr.@(50);
            assert_eq(|_|"", elem, 42);;
            pure()
        );
        "#;
    test_source(source, Configuration::develop_mode());
}

/// Checks that `Array::set` on a uniquely referenced array writes the new value.
#[test]
pub fn test26() {
    let source = r#"
        module Main;
        main : IO ();
        main = (
            let arr = Array::fill(100, 42);
            let arr = arr.set(50, 21);
            assert_eq(|_|"", arr.@(50), 21);;
            pure()
        );
        "#;
    test_source(source, Configuration::develop_mode());
}

/// Checks that `Array::set` on a shared array leaves the original array's element unchanged.
#[test]
pub fn test27() {
    let source = r#"
        module Main;
        main : IO ();
        main = (
            let arr0 = Array::fill(100, 42);
            let arr1 = arr0.set(50, 21);
            assert_eq(|_|"", arr0.@(50) + arr1.@(50), 63);;
            pure()
        );
        "#;
    test_source(source, Configuration::develop_mode());
}

/// Checks an array of closures: `Array::set` replaces one element, and elements read back can
/// be called.
#[test]
pub fn test27_5() {
    let source = r#"
        module Main;
        main : IO ();
        main = (
            let arr = Array::from_map(100) $ |i| add(i);
            let arr = arr.set(99, |x| x - 100);
            assert_eq(|_|"", arr.@(99) $ arr.@(50) $ 1, 1 + 50 - 100);;
            pure()
        );
        "#;
    test_source(source, Configuration::develop_mode());
}

/// Checks that every `Array::set` in a `fix` loop computing Fibonacci numbers acts on a
/// uniquely referenced array, so the loop updates the array in place.
#[test]
pub fn test28() {
    let source = MAIN_MODULE_WITH_ARRAY_ASSERT_UNIQUE.to_string()
        + r#"

        main : IO ();

        main = (
            let arr = Array::fill(31, 0);
            let arr = arr.assert_unique(|_|"The array is not unique!").set(0, 0);
            let arr = arr.assert_unique(|_|"The array is not unique!").set(1, 1);
            let loop = fix $ |f, arr: Array I64, n| (
                if n == 31 {
                    arr
                } else {
                    let x = arr.@(add(n, -1));
                    let y = arr.@(add(n, -2));
                    let arr = arr.assert_unique(|_|"The array is not unique!").set(n, x+y);
                    f(arr, n+1)
                }
            );
            let fib = loop(arr, 2);
            assert_eq(|_|"", fib.@(30), 832040);;
            pure()
        );
        "#;
    test_source(&source, Configuration::develop_mode());
}

/// Checks that a generic `id` is instantiated at `Bool` and at `I64` within one expression.
#[test]
pub fn test29() {
    let source = r#"
        module Main; 
        id : a -> a;
        id = |x| x;

        main : IO ();
        main = (
            assert_eq(|_|"", if id(true) { id(100) } else { 30 }, 100);;
            pure()
        );
    "#;
    test_source(source, Configuration::develop_mode());
}

/// Checks that `$` is right-associative, so `g $ f $ 5` applies `f` first.
#[test]
pub fn test30() {
    let source = r#"
        module Main;
        main : IO ();
        main = (
            let f = |x| x + 3;
            let g = |x| x == 8;
            let ans = g $ f $ 5;
            assert_eq(|_|"", if ans { 1 } else { 0 }, 1);;
            pure()
        );
        "#;
    test_source(source, Configuration::develop_mode());
}

/// Checks that `.` applies functions left to right, so `5 .f. g` is `g(f(5))`.
#[test]
pub fn test31() {
    let source = r#"
        module Main;
        main : IO ();
        main = (
            let f = |x| x + 3;
            let g = |x| x == 8;
            let ans = 5 .f. g;
            assert_eq(|_|"", if ans { 1 } else { 0 } , 1);;
            pure()
        );
        "#;
    test_source(source, Configuration::develop_mode());
}

/// Verifies that `.` passes its left operand to the function on its right and `$` passes its
/// right operand to the function on its left, when both appear in one expression and `5.add` is
/// a partial application.
#[test]
pub fn test32() {
    let source = r#"
        module Main;
        main : IO ();
        main = (
            let f = |x| x + 10;
            assert_eq(|_|"", 5.add $ 3.f, 18);;
            pure()
        );
        "#;
    test_source(source, Configuration::develop_mode());
}

/// Verifies that a boxed struct is built by a struct literal, updated by `mod_x` and read by
/// `@x`, with both accessors called through the struct's namespace.
#[test]
pub fn test33() {
    let source = r#"
        module Main;
        type I64Bool = box struct {x: I64, y: Bool};

        main : IO ();
        main = (
            let obj = I64Bool { x: 18, y: false };
            let obj = I64Bool::mod_x(|x| x + 42, obj);
            assert_eq(|_|"", I64Bool::@x(obj), 60);;
            pure()
        );
        "#;
    test_source(source, Configuration::develop_mode());
}

/// Verifies that an unboxed struct is built by a struct literal, updated by `mod_x` and read by
/// `@x`, with both accessors called through the struct's namespace.
#[test]
pub fn test34_5() {
    let source = r#"
        module Main;
        type I64Bool = unbox struct {x: I64, y: Bool};

        main : IO ();
        main = (
            let obj = I64Bool { x: 18, y : false};
            let obj = I64Bool::mod_x(|x| x + 42, obj);
            assert_eq(|_|"", I64Bool::@x(obj), 60);;
            pure()
        );
        "#;
    test_source(source, Configuration::develop_mode());
}

/// Verifies that `obj.mod_x` and `obj.@x` resolve to the accessors of the struct `obj` belongs
/// to, when another struct in the module also has a field `x`.
#[test]
pub fn test34() {
    let source = r#"
        module Main;
        
        type OtherStruct = box struct {y: I64, x: Bool};
        type I64Bool = box struct {x: I64, y: Bool};

        main : IO ();
        main = (
            let obj = I64Bool {x: 18, y: false};
            let obj = obj.mod_x(|x| x + 42);
            assert_eq(|_|"", obj.@x, 60);;
            pure()
        );
        "#;
    test_source(source, Configuration::develop_mode());
}

/// Verifies that the accessors `@x` and `@y`, which two structs both define with different
/// field types, resolve by the type of the value they are applied to.
#[test]
pub fn test35() {
    let source = r#"
        module Main; 
        type A = box struct {x: I64, y: Bool};
        type B = box struct {x: Bool, y: I64};
            
        main : IO ();
        main = (
            let a = A {x: 3, y: true};
            let b = B {x: true, y: 5};
            let ans = add(if a.@y { a.@x } else { 0 }, if b.@x { b.@y } else { 0 });
            assert_eq(|_|"", ans, 8);;
            pure()
        );
        "#;
    test_source(source, Configuration::develop_mode());
}

/// Verifies that `mod_x $ mod_x $ f` composes two modifiers into one that updates a field of a
/// struct nested in another struct.
#[test]
pub fn test36() {
    let source = r#"
        module Main; 
        type A = box struct {x: B};
        type B = box struct {x: I64};
            
        main : IO ();
        main = (
            let a = A{x: B{x: 16}};
            let a = a.(mod_x $ mod_x $ |x| x + 15);
            let ans = a . @x . @x;
            assert_eq(|_|"", ans, 31);;
            pure ()
        );
        "#;
    test_source(source, Configuration::develop_mode());
}

/// Verifies that a nested update with composed modifiers leaves the original value unchanged
/// when the value is still referenced afterwards.
#[test]
pub fn test37_5() {
    let source = r#"
        module Main; 
        type A = box struct {x: B};
        type B = box struct {x: I64};

        main : IO ();
        main = (
            let a = A {x: B {x: 16}};
            let b = a.(mod_x $ mod_x $ |x| x + 15);
            let ans = a.@x.@x + b.@x.@x;
            assert_eq(|_|"", ans, (16 + 15) + 16);;
            pure()
        );
        "#;
    test_source(source, Configuration::develop_mode());
}

/// Verifies that a type annotation on an expression, `(a : A)`, decides which struct's `mod_x`
/// an overloaded accessor chain refers to inside a lambda.
#[test]
pub fn test_type_annotation() {
    let source = r#"
        module Main; 
        type A = box struct {x: B};
        type B = box struct {x: I64};

        main : IO ();
        main = (    
            let a = A {x: B {x: 16}};
            let f = |a| (a : A) . (mod_x $ mod_x $ |x| x + 15);
            let a = a.f;
            let ans = a.@x.@x;
            assert_eq(|_|"", ans, 31);;
            pure()
        );
        "#;
    test_source(source, Configuration::develop_mode());
}

/// Verifies that a type annotation on the accessor itself, `(mod_x : (B -> B) -> A -> A)`,
/// decides which struct's `mod_x` each accessor in a chain refers to.
#[test]
pub fn test_type_annotation_2() {
    let source = r#"
        module Main; 
        type A = box struct {x: B};
        type B = box struct {x: I64};
        
        main : IO ();
        main = (
            let a = A {x: B {x: 16}};
            let f = |a| a . ((mod_x : (B -> B) -> A -> A) $ mod_x $ |x| x + 15);
            let a = a.f;
            let ans = a.@x.@x;
            assert_eq(|_|"", ans, 31);;
            pure()
        );
        "#;
    test_source(source, Configuration::develop_mode());
}

/// Verifies that a type annotation on a `let` binding, `let f: A -> A`, decides which struct's
/// `mod_x` the lambda bound to it refers to.
#[test]
pub fn test_type_annotated_pattern() {
    let source = r#"
        module Main; 
        type A = box struct {x: B};
        type B = box struct {x: I64};
        
        main : IO ();
        main = (
            let a = A {x: B {x: 16}};
            let f: A -> A = |a| a.(mod_x $ mod_x $ |x| x + 15);
            let a = a .f;
            let ans = a .@x .@x;
            assert_eq(|_|"", ans, 31);;
            pure()
        );
        "#;
    test_source(source, Configuration::develop_mode());
}

/// Verifies that a `let` binding annotated with a function type accepts a lambda and can be
/// called.
#[test]
pub fn test_type_annotated_pattern_2() {
    let source = r#"
        module Main;         
        main : IO ();
        main = (
            let x: I64 -> I64 = |x| x;
            let ans = x(42);
            assert_eq(|_|"", ans, 42);;
            pure()
        );
        "#;
    test_source(source, Configuration::develop_mode());
}

/// Verifies that `_` discards the matched value in tuple, nested tuple, struct and `match`
/// patterns and as a lambda parameter, and that it may appear several times in one pattern.
#[test]
pub fn test_wildcard_pattern() {
    // `_` is a wildcard pattern: it discards the matched value and may
    // appear multiple times in a single pattern.
    let source = r#"
        module Main;
        type Pair = struct { fst : I64, snd : I64 };
        main : IO ();
        main = (
            // Multiple `_` in one tuple pattern.
            let (x, _, _) = (1, 2, 3);
            assert_eq(|_|"", x, 1);;

            // `_` in a nested tuple pattern.
            let (_, (y, _)) = (10, (20, 30));
            assert_eq(|_|"", y, 20);;

            // `_` as a lambda parameter, used twice.
            let const5 = |_, _| 5;
            assert_eq(|_|"", const5(8, 9), 5);;

            // `_` in a struct pattern.
            let Pair { fst : a, snd : _ } = Pair { fst : 100, snd : 200 };
            assert_eq(|_|"", a, 100);;

            // `_` in a match arm (both the variant subpattern and a catch-all).
            let m = match Option::some(7) {
                some(_) => 1,
                _ => 0
            };
            assert_eq(|_|"", m, 1);;

            pure()
        );
        "#;
    test_source(source, Configuration::develop_mode());
}

/// Verifies that `_` binds no name: referring to `_` after `let _ = ...` is reported as an
/// unknown name.
#[test]
pub fn test_wildcard_pattern_not_readable() {
    // A value bound by the wildcard `_` cannot be referred to afterwards.
    let source = r#"
        module Main;
        main : IO ();
        main = (
            let _ = "hello";
            println(_)
        );
        "#;
    test_source_fail(source, Configuration::develop_mode(), "Unknown name `_`.");
}

/// Verifies that a lambda parameter accepts a type annotation, `|x: I64|`.
#[test]
pub fn test41_5() {
    let source = r#"
        module Main;         
        main : IO ();
        main = (
            let x = |x: I64| x;
            let ans = x(42);
            assert_eq(|_|"", ans, 42);;
            pure()
        );
        "#;
    test_source(source, Configuration::develop_mode());
}

/// Verifies that a global function calling itself outside tail position computes the right
/// result at a recursion depth of 10000.
#[test]
pub fn test42() {
    // Recursion function using global variable (not tail call).
    let n = 10000;
    let source = format!(
        r#"
            module Main;             
            loop : I64 -> I64;
            loop = |x| if x == 0 {{ 0 }} else {{ add(x) $ loop $ add(x, -1) }};
    
            main : IO ();
            main = (
                let ans = Main::loop({});
                assert_eq(|_|"", ans, {});;
                pure()
            );
        "#,
        n,
        (n * (n + 1)) / 2
    );
    test_source(source.as_str(), Configuration::develop_mode());
}

/// Verifies that a tail-recursive global function completes ten million iterations in release
/// mode, which needs its tail calls to reuse the stack frame.
#[test]
pub fn test43() {
    // Recursion function using global variable (tail call).
    let n: i64 = 10000000;
    let source = format!(
        r#"
            module Main;             
            my_loop : I64 -> I64 -> I64;
            my_loop = |x, acc| if x == 0 {{ acc }} else {{ my_loop(x + -1, acc + x) }};
    
            main : IO ();
            main = (
                let ans = my_loop({}, 0);
                assert_eq(|_|"", ans, {});;
                pure()
            );
        "#,
        n,
        (n * (n + 1)) / 2
    );
    test_source(
        source.as_str(),
        panic_if_err(Configuration::release_mode(SubCommand::Run)),
    );
}

/// Verifies that a trait with implementations for `I64` and `Bool` dispatches by type, both
/// when its method is called directly and inside a function whose type variable carries the
/// trait as a bound.
#[test]
pub fn test44() {
    let source = r#"
        module Main; 
        trait a : ToI64 {
            toI64 : a -> I64;
        }

        impl I64 : Main::ToI64 {
            toI64 = |x| x;
        }

        impl Bool : Main::ToI64 {
            toI64 = |b| if b { 0 } else { -1 };
        }

        add_head_and_next : [a: Main::ToI64] Array a -> I64; 
        add_head_and_next = |arr| (
            let head = arr.@(0).toI64;
            let next = arr.@(1).toI64;
            add(head, next)
        );

        main : IO ();
        main = (
            let arr0 = Array::fill(2, false);
            let arr0 = arr0.set(0, true);
            let x = add_head_and_next(arr0);

            let arr1 = Array::fill(2, 3);
            let arr1 = arr1.set(1, 5);
            let z = add_head_and_next(arr1);

            let y = toI64(5) + toI64(false);
            let ans = x + y + z;
            assert_eq(|_|"", ans, 11);;
            pure()
        );
    "#;
    test_source(source, Configuration::develop_mode());
}

/// Verifies that `Array::from_map` fills each index with the function applied to that index.
#[test]
pub fn test44_5() {
    let source = r#"
        module Main; 
        sum : Array I64 -> I64;
        sum = |arr| (
            let loop = fix $ |loop, idx, sum| (
                if idx == arr.@size { sum };
                loop(idx + 1, sum + arr.@(idx))
            );
            loop(0, 0)
        );

        main : IO ();
        main = (
            let arr = Array::from_map(10, |x| x * x);
            let ans = Main::sum(arr);
            assert_eq(|_|"", ans, 285);;
            pure()
        );
    "#;
    test_source(source, Configuration::develop_mode());
}

/// Verifies that a trait can be declared over a higher-kinded type variable `f : * -> *`,
/// implemented for `Array`, and called through that implementation.
#[test]
pub fn test45() {
    let source = r#"
        module Main; 
        trait [f:*->*] f : MyFunctor {
            my_map : (a -> b) -> f a -> f b;
        }

        impl Array : MyFunctor {
            my_map = |f, arr| (
                Array::from_map(arr.@size, |idx| f $ arr.@(idx))
            );
        }

        sum : Array I64 -> I64;
        sum = |arr| (
            let loop = fix $ |loop, idx, sum| (
                if idx == arr.@size { sum };
                loop(idx + 1, sum + arr.@(idx))
            );
            loop(0, 0)
        );

        main : IO ();
        main = (
            let arr = Array::from_map(10, |x| x);
            let arr = arr.my_map(|x| x * x);
            let ans = arr.sum;
            assert_eq(|_|"", ans, 285);;
            pure()
        );
    "#;
    test_source(source, Configuration::develop_mode());
}

/// Verifies that local `let` bindings shadow global values of the same name, that `Main::y`
/// reaches the global value while it is shadowed, and that `x` outside the `let` refers to the
/// global again.
#[test]
pub fn test46() {
    let source = r#"
        module Main; 
        x : I64;
        x = 5;

        y : I64;
        y = 7;

        main : IO ();
        main = (
            let ans = (let x = 3 in let y = 2 in add(x, Main::y)) + x;
            assert_eq(|_|"", ans, 15);;
            pure()
        );
    "#;
    test_source(source, Configuration::develop_mode());
}

/// Verifies the accessors of an unboxed union: `mod_*` changes the value only when the union
/// holds that variant, and `is_*` and `as_*` test and extract the variant.
#[test]
pub fn test_union_basic_unboxed() {
    let source = r#"
        module Main; 
        type I64OrBool = union {int : I64, bool: Bool};

        main : IO ();
        main = (
            let int_union = int(2).mod_bool(not).mod_int(add(1));
            let bool_union = bool(false).mod_bool(not).mod_int(add(1));
            let int_val = if int_union.is_int { int_union.as_int } else { 0 };
            let bool_val = if bool_union.is_bool { bool_union.as_bool } else { false };
            let ans = if bool_val { int_val } else { 0 };
            assert_eq(|_|"", ans, 3);;
            pure()
        );
    "#;
    test_source(source, Configuration::develop_mode());
}

/// Verifies the accessors of a boxed union: `mod_*` changes the value only when the union holds
/// that variant, and `is_*` and `as_*` test and extract the variant.
#[test]
pub fn test_union_basic_boxed() {
    let source = r#"
        module Main; 
        type I64OrBool = box union {int : I64, bool: Bool};

        main : IO ();
        main = (
            let int_union = int(2).mod_bool(not).mod_int(add(1));
            let bool_union = bool(false).mod_bool(not).mod_int(add(1));
            let int_val = if int_union.is_int { int_union.as_int } else { 0 };
            let bool_val = if bool_union.is_bool { bool_union.as_bool } else { false };
            let ans = if bool_val { int_val } else { 0 };
            assert_eq(|_|"", ans, 3);;
            pure()
        );
    "#;
    test_source(source, Configuration::develop_mode());
}

/// Verifies that `mod_func` on a union variant holding a closure replaces it with a closure
/// that wraps the original, and that the original's captured value survives.
#[test]
pub fn test_union_mod_closure() {
    let source = r#"
        module Main; 
        type Union = union {val: I64, func: I64 -> I64};

        main : IO ();
        main = (
            let five = 5;
            let val = Union::val(3);
            let func = Union::func(|x| x + five).mod_func(|f||x|f(x)+2); // x -> x + 5 + 2
            let ans = func.as_func $ val.as_val;
            assert_eq(|_|"", ans, 7 + 3);;
            pure()
        );
    "#;
    test_source(source, Configuration::develop_mode());
}

/// Verifies that `mod_some` on an `Option` holding an array can grow the array, and that
/// `as_some` returns the grown array.
#[test]
pub fn test_union_mod_array() {
    let source = r#"
        module Main; 
        main : IO ();
        main = (
            let uni = Option::some([1,2,3]).mod_some(|arr| arr.append([4,5,6]));

            let arr = uni.as_some;
            assert_eq(|_|"", arr.@size, 6);;
            assert_eq(|_|"", arr.@(0), 1);;
            assert_eq(|_|"", arr.@(1), 2);;
            assert_eq(|_|"", arr.@(2), 3);;
            assert_eq(|_|"", arr.@(3), 4);;
            assert_eq(|_|"", arr.@(4), 5);;
            assert_eq(|_|"", arr.@(5), 6);;

            pure()
        );
    "#;
    test_source(source, Configuration::develop_mode());
}

/// Verifies that `mod_some` on a boxed union that is still referenced afterwards leaves the
/// original's array unchanged, while the result holds the appended array.
#[test]
pub fn test_shared_union_mod() {
    let source = r#"
        module Main; 

        type MyOption a = box union { some : a, none : () };

        main : IO ();
        main = (
            let uni0 = MyOption::some([1,2,3]);
            let uni1 = uni0.mod_some(|arr| arr.append([4,5,6]));

            let arr = uni0.as_some;
            assert_eq(|_|"", arr.@size, 3);;
            assert_eq(|_|"", arr.@(0), 1);;
            assert_eq(|_|"", arr.@(1), 2);;
            assert_eq(|_|"", arr.@(2), 3);;

            let arr = uni1.as_some;
            assert_eq(|_|"", arr.@size, 6);;
            assert_eq(|_|"", arr.@(0), 1);;
            assert_eq(|_|"", arr.@(1), 2);;
            assert_eq(|_|"", arr.@(2), 3);;
            assert_eq(|_|"", arr.@(3), 4);;
            assert_eq(|_|"", arr.@(4), 5);;
            assert_eq(|_|"", arr.@(5), 6);;

            pure()
        );
    "#;
    test_source(source, Configuration::develop_mode());
}

/// Verifies that a struct with a type parameter can hold an `Array a` and that `mod_data`
/// updates that array.
#[test]
pub fn test48() {
    let source = r#"
        module Main; 
        type Vec a = box struct {data: Array a};

        main : IO ();
        main = (
            let int_vec = Vec {data: Array::fill(2, 5)};
            let int_vec = int_vec.mod_data(|arr| arr.set(0, 3));
            let head = int_vec.@data.@(0);
            let next = int_vec.@data.@(1);
            let ans = add(head, next);
            assert_eq(|_|"", ans, 8);;
            pure()
        );
    "#;
    test_source(source, Configuration::develop_mode());
}

/// Verifies that a union with two type parameters is built by its constructor and read by
/// `is_left` and `as_left`.
#[test]
pub fn test49() {
    let source = r#"
        module Main; 
        type Either a b = union {left: a, right: b};

        main : IO ();
        main = (
            let int_left = Either::left(5);
            let ans = (
                if int_left.is_left {
                    int_left.as_left
                } else if int_left.as_right {
                    1
                } else {
                    0
                } 
            );
            assert_eq(|_|"", ans, 5);;
            pure()
        );
    "#;
    test_source(source, Configuration::develop_mode());
}

/// Verifies that `loop` runs with a tuple as its state until `break` returns the accumulated
/// sum.
#[test]
pub fn test50() {
    let n = 100;
    let source = format!(
        r#"
            module Main;     
            main : IO ();
            main = (
                let ans = (
                    loop((0, 0), |state|
                        let i = state.@0;
                        let sum = state.@1;
                        if i == {} {{
                            break(sum)
                        }} else {{
                            continue $ (i+1, sum+i)
                        }} 
                    )
                );
                assert_eq(|_|"", ans, {});;
                pure()
            );
        "#,
        n,
        (n * (n - 1)) / 2
    );
    test_source(&source, Configuration::develop_mode());
}

/// Verifies that `loop_iter` stops an infinite `Iterator::count_up` at `break`, and that
/// `loop_iter_m` does the same inside `IO` with `break_m` and `continue_m`.
#[test]
pub fn test50_3() {
    let source = r#"
        module Main;         
        main : IO ();
        main = (
            let sum = Iterator::count_up(0).loop_iter(0, |n, sum| (
                if n > 100 { break $ sum };
                continue $ sum + n
            ));
            assert_eq(|_|"case-loop", sum, 100 * 101 / 2);;

            let sum = *Iterator::count_up(0).loop_iter_m(0, |n, sum| (
                if n > 5 { break_m $ sum };
                (print $ n.to_string + " ");;
                continue_m $ sum + n
            ));
            assert_eq(|_|"case-loop_m", sum, 5 * 6 / 2);;

            pure()
        );
            "#;
    test_source(source, Configuration::develop_mode());
}

/// Verifies that a function whose type variable has an `Eq` bound works on tuples, by finding
/// the index of a tuple in an array.
#[test]
pub fn test51() {
    let source = r#"
    module Main;     
    search : [a: Eq] a -> Array a -> I64;
    search = |elem, arr| loop(0) $ |idx| (
        if idx == arr.@size {
            break $ -1
        } else if arr.@(idx) == elem { 
            break $ idx
        } else { 
            continue $ idx + 1 
        } 
    );
    
    main : IO ();
    main = (
        let arr = Array::fill(4, (0, false));
        let arr = arr.set(0, (0, false));
        let arr = arr.set(1, (0, true));
        let arr = arr.set(2, (1, false));
        let arr = arr.set(3, (1, true));
        let ans = arr.search((1, false)); // evaluates to 2
        assert_eq(|_|"", ans, 2);;
        pure()
    );
        "#;
    test_source(source, Configuration::develop_mode());
}

/// Verifies that nested `loop`s whose state is a boxed struct holding an array keep the array
/// unique, so each `set` of the sieve of Eratosthenes mutates it in place.
#[test]
pub fn test52() {
    let source = MAIN_MODULE_WITH_ARRAY_ASSERT_UNIQUE.to_string()
        + r#"
    type SieveState = box struct {i: I64, arr: Array Bool};
    
    // Calculate a Bool array whose element is true iff idx is prime.
    is_prime : I64 -> Array Bool;
    is_prime = |n| (
        let arr = Array::fill(n, true);
        let arr = arr.assert_unique(|_|"The array is not unique!").set(0, false);
        let arr = arr.assert_unique(|_|"The array is not unique!").set(1, false);
        loop(SieveState {i: 2, arr: arr}, |state|
            let i = state.@i;
            let arr = state.@arr;
            if i*i > n { break $ arr };
            let next_arr = if arr.@(i) {
                loop(SieveState {i: i+i, arr: arr}, |state|
                    let q = state.@i;
                    let arr = state.@arr;
                    if n-1 < q { 
                        break $ arr
                    } else {
                        continue $ SieveState{ i: q + i, arr: arr.assert_unique(|_|"The array is not unique!").set(q, false) }
                    }
                )
            } else {
                arr
            };
            continue $ SieveState{i: i + 1, arr: next_arr}
        )
    );

    // Count the appearance of a value in an array.
    count : [a: Eq] a -> Array a -> I64;
    count = |elem, arr| (
        loop((0, 0)) $ |state| (
            let i = state.@0;
            let sum = state.@1;
            if arr.@size == i { break $ sum };
            let sum = sum + (if arr.@(i) == elem {1} else {0});
            continue $ (i+1, sum)
        )
    );
    
    main : IO ();
    main = (
        let ans = (is_prime $ 100).count(true);
        assert_eq(|_|"", ans, 25);;
        pure()
    );
    "#;
    test_source(&source, Configuration::develop_mode());
}

/// Verifies that `mod_0` and `mod_1` on a tuple held only once keep the array in its field
/// unique, so `set` inside the modifier mutates it in place.
#[test]
pub fn test53() {
    let source = MAIN_MODULE_WITH_ARRAY_ASSERT_UNIQUE.to_string()
        + r#"
    main : IO ();
    main = (
        let pair = (13, Array::fill(1, 0));
        let pair = pair.mod_0(|x| x + 3);
        let pair = pair.mod_1(|arr| arr.assert_unique(|_|"The array is not unique!").set(0, 5));
        let x = pair.@0;
        let y = pair.@1.@(0);
        let ans = x + y;
        assert_eq(|_|"", ans, 13 + 3 + 5);;
        pure()
    );
    "#;
    test_source(&source, Configuration::develop_mode());
}

/// Verifies that `mod_0` and `mod_1` applied to one tuple referenced twice give each result its
/// own change.
#[test]
pub fn test54() {
    let source = r#"
    module Main;     
    main : IO ();
    main = (
        let pair0 = (13, Array::fill(1, 0));
        let pair1 = pair0.mod_1(|arr| arr.set(0, 5));
        let pair2 = pair0.mod_0(|x| x + 3);
        let x = pair1.@1.@(0);
        let y = pair2.@0;
        let ans = x + y;
        assert_eq(|_|"", ans, 13 + 3 + 5);;
        pure()
    );
    "#;
    test_source(source, Configuration::develop_mode());
}

/// Verifies `<=` and `>=` on `I64`, including operands that are equal and a negative operand.
#[test]
pub fn test55() {
    let source = r#"
    module Main;     
    main : IO ();
    main = (
        let ans = (
            if 0 <= -1 && -1 >= 0 {
                0
            } else if 0 <= 0 && 0 <= 1 && 0 >= 0 && 1 >= 0 {
                1
            } else {
                2
            }
        );
        assert_eq(|_|"", ans, 1);;
        pure ()
    );
    "#;
    test_source(source, Configuration::develop_mode());
}

/// Verifies that `&&` and `||` combine `==` comparisons of `Bool` values written without
/// parentheses, with `==` binding tighter than `&&` and `&&` tighter than `||`.
#[test]
pub fn test56() {
    let source = r#"
    module Main;     
    main : IO ();
    main = (
        let ans = (
            if false || false == false 
            && false || true == true 
            && true || false == true 
            && true || true == true 
            {1} else {0}
        );
        assert_eq(|_|"", ans, 1);;
        pure ()
    );
    "#;
    test_source(source, Configuration::develop_mode());
}

/// Verifies that `!` negates `true` and `false`.
#[test]
pub fn test57() {
    let source = r#"
    module Main;     
    main : IO ();
    main = (
        let ans = (
            if !false == true && !true == false {
                1
            } else {
                0
            }
        );
        assert_eq(|_|"", ans, 1);;
        pure()
    );
    "#;
    test_source(source, Configuration::develop_mode());
}

/// Verifies `!=` on `Bool`, both on its own and under `!`.
#[test]
pub fn test58() {
    let source = r#"
    module Main;     
    main : IO ();
    main = (
        let ans = (
            if false != true && true != false && !(true != true) && !(false != false) {
                1
            } else {
                0
            }
        );
        assert_eq(|_|"", ans, 1);;
        pure()
    );
    "#;
    test_source(source, Configuration::develop_mode());
}

/// Verifies that two namespaces may define the same names, that `A::x` names one of them, and
/// that the unqualified `y` resolves to the one whose type fits its use as a condition.
#[test]
pub fn test59() {
    let source = r#"
    module Main;     
    namespace A {
        x : I64;
        x = 3;

        y : I64;
        y = 1;
    }

    namespace B {
        x : I64;
        x = 5;

        y : Bool;
        y = true;
    }

    main : IO ();
    main = (
        let ans = (if y {A::x + B::x + A::y} else {0});
        assert_eq(|_|"", ans, 9);;
        pure()
    );
    "#;
    test_source(source, Configuration::develop_mode());
}

/// Verifies that a global value of the unit type `()` can be declared, defined and referenced.
#[test]
pub fn test60() {
    let source = r"
    module Main;     
    unit : ();
    unit = ();

    main : IO ();
    main = let u = unit; pure ();
    ";
    test_source(source, Configuration::develop_mode());
}

/// Verifies that a recursive global function returning `IO ()` sequences `println` with `;;`
/// and runs one `println` per call.
#[test]
pub fn test61() {
    let source = r#"
    module Main; 
    main_loop : I64 -> IO ();
    main_loop = |counter| (
        if counter == 0 {
            pure()
        } else {
            println("Hello World! (" + counter.to_string + ")");;
            main_loop(counter - 1)
        }
    );

    main : IO ();
    main = main_loop(3);
    "#;
    test_source(source, Configuration::develop_mode());
}

/// Verifies that `loop_m` runs an `IO` action per iteration until `break_m`.
#[test]
pub fn test61_5() {
    let source = r#"
    module Main; 
    main : IO ();
    main = (
        loop_m(0, |i| (
            if i == 3 { break_m $ () };
            println("Hello World! (" + i.to_string + ")");;
            continue_m $ i + 1
        ))
    );
    "#;
    test_source(source, Configuration::develop_mode());
}

/// Verifies that `@size` of a string literal is its number of bytes, excluding the null
/// terminator.
#[test]
pub fn test62() {
    let source = r#"
    module Main; 
    main : IO ();
    main = (
        let len = "Hello World!".@size;
        assert_eq(|_|"", len, 12);;
        pure()
    );
    "#;
    test_source(source, Configuration::develop_mode());
}

/// Verifies that the minimum `I64` value is accepted as a literal and written by `to_string` as
/// its decimal text.
#[test]
pub fn test63() {
    // Test I64 ToString.
    // See also test98.
    let source = r#"
    module Main; 
    main : IO ();
    main = (
        let min = -9223372036854775808;
        assert_eq(|_|"", min.to_string, "-9223372036854775808");;
        println $ min.to_string
    );
    "#;
    test_source(source, Configuration::develop_mode());
}

/// Verifies that a string literal resolves its escape sequences: `\uXXXX` names a character by
/// its code point, `\"` and `\\` stand for a double quote and a backslash, and `\t` and `\n`
/// equal the tab and the newline written directly in the source.
#[test]
pub fn test_string_literal() {
    let source = r#"
    module Main; 
    main : IO ();
    main = (
        assert_eq(|_|"heart", "\u2764", "❤");;
        assert_eq(|_|"double quote", "\"", "\u0022");;
        assert_eq(|_|"single quote", "\'", "\u0027");;
        assert_eq(|_|"backslash", "\\", "\u005C");;
        assert_eq(|_|"tab", "あ\tいうえお", "あ	いうえお");;
        assert_eq(|_|"tab", "あ\nいうえお", "あ
いうえお");;
        pure()
    );
    "#;
    test_source(source, Configuration::develop_mode());
}

/// Verifies that a null character written into a string literal is reported, whether it is written
/// as `\u0000` or directly, since a `String` ends at its null terminator.
#[test]
pub fn test_string_literal_holding_a_null_character_is_reported() {
    let escaped = r#"
    module Main;
    main : IO ();
    main = println("abc\u0000def");
    "#;
    test_source_fail(
        escaped,
        Configuration::develop_mode(),
        "cannot hold a null character",
    );
    let direct = "
    module Main;
    main : IO ();
    main = println(\"abc\u{0}def\");
    ";
    test_source_fail(
        direct,
        Configuration::develop_mode(),
        "cannot hold a null character",
    );
}

/// Verifies that a `\uXXXX` escape naming a surrogate code point is reported, since a surrogate
/// code point has no UTF-8 encoding.
#[test]
pub fn test_string_literal_surrogate_escape_is_reported() {
    let source = r#"
    module Main;
    main : IO ();
    main = println("\uD800");
    "#;
    test_source_fail(
        source,
        Configuration::develop_mode(),
        "Invalid unicode character",
    );
}

/// Verifies that the escape sequences a string literal does not have are rejected: `\x` and `\0`
/// belong to `U8` literals alone, `\u` needs all four of its digits, and `\q` names nothing.
#[test]
pub fn test_string_literal_rejects_escapes_it_does_not_have() {
    for escape in ["\\q", "\\0", "\\x41", "\\u12"] {
        let source = format!(
            r#"
    module Main;
    main : IO ();
    main = println("{}");
    "#,
            escape
        );
        assert_grammar_rejects(&source);
    }
}

/// Verifies the `e` form of a decimal literal: it multiplies by that power of ten, it accepts an
/// explicit `+`, and it carries the literal's sign.
#[test]
pub fn test_number_literal_exponent() {
    let source = r#"
    module Main;
    main : IO ();
    main = (
        assert_eq(|_|"", 4e2, 400);;
        assert_eq(|_|"", 1e+5, 100000);;
        assert_eq(|_|"", 0e0, 0);;
        assert_eq(|_|"", -1e3, -1000);;
        assert_eq(|_|"", 1e3_I64, 1000);;
        assert_eq(|_|"", 1e2_U8, 100_U8);;
        assert_eq(|_|"", 1.5e2, 150.0);;
        assert_eq(|_|"", 1.5e-2, 0.015);;
        assert_eq(|_|"", 1.5e+2_F32, 150.0_F32);;
        pure()
    );
    "#;
    test_source(source, Configuration::develop_mode());
}

/// Verifies that a decimal literal with a negative exponent and no decimal point is reported:
/// it is an integer literal, and the value it names is not an integer.
#[test]
pub fn test_integer_literal_with_a_negative_exponent_is_reported() {
    let source = r#"
    module Main;
    main : IO ();
    main = (
        assert_eq(|_|"", 1e-5, 0);;
        pure()
    );
    "#;
    test_source_fail(
        source,
        Configuration::develop_mode(),
        "cannot be parsed as an integer",
    );
}

/// Verifies that a tuple pattern in a `let` binding splits a tuple into its elements.
#[test]
pub fn test65() {
    let source = r#"
    module Main; 
    main : IO ();
    main = (
        let sum = loop((0, 0), |state| 
            let (i, sum) = state;
            if i == 10 {
                break $ sum
            } else {
                continue $ (i+1, sum+i)
            }
        );
        assert_eq(|_|"", sum, 45);;
        pure ()
    );
    "#;
    test_source(source, Configuration::develop_mode());
}

/// Verifies that a struct pattern in a `let` binding splits an unboxed struct into its fields.
#[test]
pub fn test66() {
    let source = r#"
    module Main; 
    type State = unbox struct {idx: I64, sum: I64};

    main : IO ();
    main = (
        let sum = loop(State{idx:0, sum:0}, |state|
            let State {idx: i, sum: sum} = state;
            if i == 10 {
                break $ sum
            } else {
                continue $ State{idx: i+1, sum: sum+i}
            }
        );
        assert_eq(|_|"", sum, 45);;
        pure()
    );
    "#;
    test_source(source, Configuration::develop_mode());
}

/// Verifies that a struct pattern in a `let` binding splits a boxed struct into its fields.
#[test]
pub fn test67() {
    let source = r#"
    module Main; 
    type State = box struct {idx: I64, sum: I64};

    main : IO ();
    main = (
        let sum = loop(State{idx: 0, sum: 0}, |state|
            let State {idx: i, sum: sum} = state;
            if i == 10 {
                break $ sum
            } else {
                continue $ State{idx: i+1, sum: sum+i}
            }
        );
        assert_eq(|_|"", sum, 45);;
        pure()
    );
    "#;
    test_source(source, Configuration::develop_mode());
}

/// Verifies that a tuple pattern can stand as a lambda parameter.
#[test]
pub fn test72() {
    let source = r#"
    module Main; 
    main : IO ();
    main = (
        let sum = loop((0, 0), |(i, sum)|
            if i == 10 {
                break $ sum
            } else {
                continue $ (i + 1, sum + i)
            }
        );
        assert_eq(|_|"", sum, 45);;
        pure()
    );
    "#;
    test_source(source, Configuration::develop_mode());
}

/// Verifies that a struct literal may list its fields in an order different from the struct's
/// declaration, and each value lands in the field it names.
#[test]
pub fn test73() {
    let source = r#"
    module Main; 
    type I64Bool = box struct {x: I64, y: Bool};

    main : IO ();
    main = (
        let int_bool = I64Bool { y: true, x: 42 };
        assert_eq(|_|"", int_bool.@x, 42);;
        assert_eq(|_|"", int_bool.@y, true);;
        pure()
    );
    "#;
    test_source(source, Configuration::develop_mode());
}

/// Verifies that `set_*` replaces a field of an unboxed struct, a tuple and a boxed struct,
/// including a second `set_*` on the value the first one returned.
#[test]
pub fn test74() {
    let source = r#"
    module Main; 
    type UnboxStr = unbox struct {x: I64, y: Bool};
    type BoxStr = box struct {x: I64, y: Bool};

    main : IO ();
    main = (
        // Setter / getter of unboxed struct.
        let int_bool = UnboxStr { y: false, x: 0 };
        let int_bool = int_bool.set_x(3);
        assert_eq(|_|"case 0", int_bool.@x, 3);;
        let int_bool = int_bool.set_x(5);
        assert_eq(|_|"case 1", int_bool.@x, 5);;

        // Setter / getter of pair.
        let pair = (false, 0);
        let pair = pair.set_0(true);
        assert_eq(|_|"case 2", pair.@0, true);;
        let pair = pair.set_0(false);
        assert_eq(|_|"case 3", pair.@0, false);;

        // Setter / getter of boxed struct.
        let int_bool = BoxStr { y: false, x: 0 };
        let int_bool = int_bool.set_y(true);
        assert_eq(|_|"case 4", int_bool.@y, true);;
        let int_bool = int_bool.set_y(false);
        assert_eq(|_|"case 5", int_bool.@y, false);;

        pure()
    );
    "#;
    test_source(source, Configuration::develop_mode());
}

/// Verifies that `Iterator::from_map` yields the function applied to 0, 1, 2 and so on, one
/// value per `advance`.
#[test]
pub fn test75() {
    let source = r#"
    module Main; 
    main : IO ();
    main = (
        let iter = Iterator::from_map(|i| i*i );
        let (iter, n) = iter.advance.as_some;
        assert_eq(|_|"", n, 0*0);;
        let (iter, n) = iter.advance.as_some;
        assert_eq(|_|"", n, 1*1);;
        let (iter, n) = iter.advance.as_some;
        assert_eq(|_|"", n, 2*2);;
        let (iter, n) = iter.advance.as_some;
        assert_eq(|_|"", n, 3*3);;
        let (iter, n) = iter.advance.as_some;
        assert_eq(|_|"", n, 4*4);;
        pure()
    );
    "#;
    test_source(source, Configuration::develop_mode());
}

/// Verifies that `Array::mod` on an array of arrays keeps the inner array unique inside the
/// modifier, so `set` mutates it in place.
#[test]
pub fn test76() {
    let source = MAIN_MODULE_WITH_ARRAY_ASSERT_UNIQUE.to_string()
        + r#"
    main : IO ();
    main = (
        let array = Array::from_map(3, |_i| Array::from_map(3, |_j| 0));
        let array = array.mod(1, |arr| arr.assert_unique(|_|"The array is not unique!").set(1, 9));
        assert_eq(|_|"", array.@(1).@(1), 9);;
        pure()
    );
    "#;
    test_source(&source, Configuration::develop_mode());
}

/// Verifies `Iterator::zip`, `map`, `take` and `fold` chained over two infinite iterators.
#[test]
pub fn test77() {
    let source = r#"
    module Main; 
    main : IO ();
    main = (
        let iter0 = Iterator::count_up(5);
        let iter1 = Iterator::from_map(|i| 2*i);
        let iter = iter0.zip(iter1);
        let iter = iter.map(|(a,b)| a+b).take(3);
        let res = iter.fold(0, add);
        assert_eq(|_|"case 1", res, (5+2*0) + (6+2*1) + (7+2*2));;

        pure()
    );
    "#;
    test_source(source, Configuration::develop_mode());
}

/// Verifies that `Iterator::filter` keeps exactly the elements its predicate accepts.
#[test]
pub fn test78() {
    let source = r#"
    module Main; 
    main : IO ();
    main = (
        let iter = Iterator::count_up(1).take(100);
        let iter = iter.filter(|n| n%3 == 0 || n%5 == 0);
        let count = iter.map(|_|1).fold(0, add);
        assert_eq(|_|"", count, 100/3 + 100/5 - 100/15);;
        pure()
    );
    "#;
    test_source(source, Configuration::develop_mode());
}

/// Verifies that `Iterator::push_front` puts each element before the ones pushed earlier, and
/// that the iterator ends after the pushed elements.
#[test]
pub fn test79() {
    let source = r#"
    module Main; 
    main : IO ();
    main = (
        let ls = Iterator::empty;
        let ls = ls.push_front(1).push_front(2);
        let (ls, e) = ls.advance.as_some;
        assert_eq(|_|"", 2, e);;
        let (ls, e) = ls.advance.as_some;
        assert_eq(|_|"", 1, e);;
        assert(|_|"", ls.advance.is_none);;
        pure()
    );
    "#;
    test_source(source, Configuration::develop_mode());
}

/// Verifies that an array literal has as many elements as it lists, and that the empty literal
/// `[]` has size 0.
#[test]
pub fn test81() {
    let source = r#"
    module Main; 
    main : IO ();
    main = (
        let arr = [1,2,3,4];
        assert_eq(|_|"", arr.@size, 4);;
        let arr: Array Bool = [];
        assert_eq(|_|"", arr.@size, 0);;
        pure()
    );
    "#;
    test_source(source, Configuration::develop_mode());
}

/// Verifies `Array::append`: the capacity when either side or both are empty, closures as
/// elements, appending an array that is referenced afterwards leaves it unchanged, and
/// appending to a unique accumulator in a fold.
#[test]
pub fn test82() {
    let source = MAIN_MODULE_WITH_ARRAY_ASSERT_UNIQUE.to_string()
        + r#"
    main : IO ();
    main = (

        // Test 0+2
        let v1 = [];
        let v2 = [3,4];
        let v = v1.append(v2);
        assert_eq(|_|"wrong reserved length (0+2)", v.@capacity, 2);;
        assert_eq(|_|"wrong length (0+2)", v.@size, 2);;
        assert_eq(|_|"wrong element (0+2)", v.@(0), 3);;
        assert_eq(|_|"wrong element (0+2)", v.@(1), 4);;

        // Test 2+0
        let v1 = [1,2];
        let v2 = [];
        let v = v1.append(v2);
        assert_eq(|_|"wrong reserved length (2+0)", v.@capacity, 2);;
        assert_eq(|_|"wrong length (2+0)", v.@size, 2);;
        assert_eq(|_|"wrong element (2+0)", v.@(0), 1);;
        assert_eq(|_|"wrong element (2+0)", v.@(1), 2);;

        // Test 0+0
        let v1: Array (I64 -> Bool) = [];
        let v2 = [];
        let v = v1.append(v2);
        assert_eq(|_|"wrong capacity (0+0)", v.@capacity, 0);;
        assert_eq(|_|"wrong length (0+0)", v.@size, 0);;

        // Test boxed elements.
        let v1 = [add(1), add(2)];
        let v2 = [add(3), add(4)];
        let v = v1.append(v2);
        let x = 0;
        let x = v.@(0) $ x;
        assert_eq(|_|"wrong value (boxed) 0+1", x, 0+1);;
        let x = v.@(1) $ x;
        assert_eq(|_|"wrong value (boxed) 0+1+2", x, 0+1+2);;
        let x = v.@(2) $ x;
        assert_eq(|_|"wrong value (boxed) 0+1+2+3", x, 0+1+2+3);;
        let x = v.@(3) $ x;
        assert_eq(|_|"wrong value (boxed) 0+1+2+3+4", x, 0+1+2+3+4);;

        // Test appending shared array.
        let v1 = [add(1), add(2)].reserve(4);
        let v2 = [add(3), add(4)];
        let v = v1.append(v2);
        let w = v2.append(v1);
        let x = 0;
        let x = v.@(0) $ x; // += 1
        let x = w.@(3) $ x; // += 2
        assert_eq(|_|"", x, 3);;

        let acc = Array::empty(3);
        let v = [[1], [2], [3]].to_iter.fold(acc, |elem, acc| (
            acc.assert_unique(|_|"the array is not unique!").append(elem)
        ));
        assert_eq(|_|"", v, [1, 2, 3]);;

        pure()
    );
    "#;
    test_source(&source, Configuration::develop_mode());
}

/// Verifies that 100 `push_back`s and 100 `pop_back`s leave an empty array whose capacity stays
/// at least 100, for both unboxed elements and closures.
#[test]
pub fn test83() {
    let source = r#"
    module Main; 
    main : IO ();
    main = (
        // Unboxed element
        let v = [];
        let v = loop((0, v), |(idx, v)|(
            if idx == 100 { break $ v };
            let v = v.push_back(idx);
            continue $ (idx+1, v)
        ));
        loop_m(0, |idx|(
            if idx == 100 { break_m $ () };
            assert_eq(|_|"wrong element", idx, v.@(idx));;
            continue_m $ idx + 1
        ));;
        let v = loop((0, v), |(idx, v)|(
            if idx == 100 { break $ v };
            let v = v.pop_back;
            continue $ (idx+1, v)
        ));
        assert_eq(|_|"wrong length after pop", 0, v.@size);;
        assert(|_|"wrong reserved length after pop", v.@capacity >= 100);;
    
        // Boxed element
        let v = [];
        let v = loop((0, v), |(idx, v)|(
            if idx == 100 { break $ v };
            let v = v.push_back(add(idx));
            continue $ (idx+1, v)
        ));
        let x = loop((0, 0), |(idx, x)|(
            if idx == 100 { break $ x };
            let x = v.@(idx) $ x;
            continue $ (idx + 1, x)
        ));
        assert_eq(|_|"wrong value (boxed)", x, 99 * 100 / 2);;
        let v = loop((0, v), |(idx, v)|(
            if idx == 100 { break $ v };
            let v = v.pop_back;
            continue $ (idx+1, v)
        ));
        assert_eq(|_|"wrong length after pop (boxed)", 0, v.@size);;
        assert(|_|"wrong reserved length after pop (boxed)", v.@capacity >= 100);;
    
        pure()
    );
    "#;
    test_source(source, Configuration::develop_mode());
}

/// Verifies `==` and `!=` on arrays: equal elements compare equal, one differing element or a
/// differing size compares unequal, and two empty arrays compare equal.
#[test]
pub fn test84() {
    let source = r#"
    module Main; 
    main : IO ();
    main = (
        let v1 = [1,2,3];
        let v2 = [1,2,3];
        assert(|_|"", v1 == v2);;
    
        let v1 = [1,2,3];
        let v2 = [0,2,3];
        assert(|_|"", v1 != v2);;
    
        let v1 = [];
        let v2 = [0];
        assert(|_|"", v1 != v2);;
    
        let v1: Array I64 = [];
        let v2 = [];
        assert(|_|"", v1 == v2);;
    
        pure()
    );
    "#;
    test_source(source, Configuration::develop_mode());
}

/// Verifies that `concat` joins strings in order.
#[test]
pub fn test85() {
    let source = r#"
    module Main; 
    main : IO ();
    main = (
        let s1 = "Hello";
        let s2 = " ";
        let s3 = "World!";
        assert_eq(|_|"", s1.concat(s2).concat(s3), "Hello World!");;
    
        pure()
    );
    
    "#;
    test_source(source, Configuration::develop_mode());
}

/// Verifies that `concat_iter` joins the strings an iterator yields, in order.
#[test]
pub fn test86() {
    let source = r#"
    module Main; 
    main : IO ();
    main = (
        let iter = Iterator::from_array(["Hello", " ", "World", "!"]);
        assert_eq(|_|"", iter.concat_iter, "Hello World!");;
        pure()
    );
    
    "#;
    test_source(source, Configuration::develop_mode());
}

/// Verifies `==` on `DynIterator`: two iterators yielding the same elements are equal, two
/// empty ones are equal, and an empty one differs from a non-empty one.
#[test]
pub fn test87() {
    let source = r#"
    module Main; 
    main : IO ();
    main = (
        let lhs = Iterator::from_array([1,2,3]).to_dyn;
        let rhs = Iterator::from_array([1,2,3]).to_dyn;
        assert_eq(|_|"", lhs, rhs);;

        let lhs: DynIterator Bool = Iterator::from_array([]).to_dyn;
        let rhs = Iterator::from_array([]).to_dyn;
        assert_eq(|_|"", lhs, rhs);;

        let lhs = Iterator::from_array([]).to_dyn;
        let rhs = Iterator::from_array([1,2]).to_dyn;
        assert(|_|"", lhs != rhs);;

        pure()
    );
    
    "#;
    test_source(source, Configuration::develop_mode());
}

/// Verifies that `Iterator::intersperse` puts the separator between consecutive elements, so a
/// one-element or an empty iterator comes out unchanged.
#[test]
pub fn test88() {
    let source = r#"
    module Main; 
    main : IO ();
    main = (
        let iter = Iterator::from_array([1,2,3]);
        let iter = iter.intersperse(0);
        assert_eq(|_|"", iter.to_array, [1,0,2,0,3]);;
    
        let iter = Iterator::from_array([1]);
        let iter = iter.intersperse(0);
        assert_eq(|_|"", iter.to_array, [1]);;
    
        let iter = Iterator::from_array([]);
        let iter = iter.intersperse(0);
        assert_eq(|_|"", iter.to_array, []);;
    
        pure()
    );
    
    "#;
    test_source(source, Configuration::develop_mode());
}

/// Verifies that `Iterator::append` yields the left elements followed by the right ones, also
/// when either side or both sides are empty.
#[test]
pub fn test89() {
    let source = r#"
    module Main; 
    main : IO ();
    main = (
        let lhs = Iterator::from_array([1,2,3]);
        let rhs = Iterator::from_array([4,5,6]);
        assert_eq(|_|"", lhs.append(rhs).to_array, [1,2,3,4,5,6]);;
    
        let lhs = Iterator::from_array([]);
        let rhs = Iterator::from_array([4,5,6]);
        assert_eq(|_|"", lhs.append(rhs).to_array, [4,5,6]);;

        let lhs = Iterator::from_array([1,2,3]);
        let rhs = Iterator::from_array([]);
        assert_eq(|_|"", lhs.append(rhs).to_array, [1,2,3]);;

        let lhs = Iterator::from_array(([] : Array I64));
        let rhs = Iterator::from_array(([] : Array I64));
        assert_eq(|_|"", lhs.append(rhs).to_array, []);;
    
        pure()
    );
    
    "#;
    test_source(source, Configuration::develop_mode());
}

/// Verifies every sorting routine of the standard library over one corpus of inputs: the empty
/// array, a single element, an array whose keys repeat, and pseudo-random hundred-element arrays,
/// together with arrays long enough to be partitioned rather than sorted by insertion, built of few
/// distinct values or of an order that leaves one side of every split nearly empty. The corpus also
/// holds two elements in reverse order, arrays already in order or in strictly reverse order, and
/// arrays that keep that order up to their last element only.
/// The routines are the stable merge sort, the heap sort and the insertion sort that introsort falls
/// back on, introsort at a recursion depth low enough to force that fallback, and `sort_by` itself.
/// Each runs over an unboxed and a boxed element type, and its result is checked to be increasing,
/// to keep the size and the sum of the input, and to hold the same sequence of values whichever of
/// the two element types it ran over; the stable one is also checked to leave equal elements in the
/// order they came in.
#[test]
pub fn test_sort_by() {
    let source = r#"
module Main;

main : IO ();
main = (
    // Merge sort
    test_sort(sort_stable_by(comparator), sort_stable_by(comparator));;

    // Stability test for merge sort.
    test_sort_stability(sort_stable_by(|((x1, y1), (x2, y2))| x1 < x2));;

    // Heap sort used in the implementation of introsort.
    test_sort(heap_sort(comparator), heap_sort(comparator));;

    // Insertion sort used in the implementation of introsort.
    test_sort(insertion_sort(comparator), insertion_sort(comparator));;

    // Introsort with small depth parameter.
    test_sort(introsort_small_depth(comparator), introsort_small_depth(comparator));;

    // Introsort
    test_sort(sort_by(comparator), sort_by(comparator));;

    pure()
);

heap_sort : ((a, a) -> Bool) -> Array a -> Array a;
heap_sort = |less_than, arr| (
    arr._heap_sort_by_ranged(less_than, 0, arr.@size)
);

insertion_sort : ((a, a) -> Bool) -> Array a -> Array a;
insertion_sort = |less_than, arr| (
    arr._insertion_sort_by_ranged(less_than, 0, arr.@size)
);

introsort_small_depth : ((a, a) -> Bool) -> Array a -> Array a;
introsort_small_depth = |less_than, arr| (
    arr._introsort_by_internal(less_than, 0, arr.@size, 2_U8)
);

comparator : [a : LessThan] (a, a) -> Bool;
comparator = |(lhs, rhs)| lhs < rhs;

type SortMethod a = Array a -> Array a;

type BoxedI64 = box struct { v : I64 };

namespace BoxedI64 {
    make : I64 -> BoxedI64;
    make = |v| BoxedI64 { v : v };
}

impl BoxedI64 : Eq {
    eq = |lhs, rhs| lhs.@v == rhs.@v;
}

impl BoxedI64 : LessThan {
    less_than = |lhs, rhs| lhs.@v < rhs.@v;
}

impl BoxedI64 : LessThanOrEq {
    less_than_or_eq = |lhs, rhs| lhs.@v <= rhs.@v;
}

is_increasing : [a : LessThanOrEq] Array a -> Bool;
is_increasing = |arr| (
    if arr.is_empty { true };
    range(0, arr.@size - 1).loop_iter(true, |i, _|
        let lhs = arr.@(i);
        let rhs = arr.@(i + 1);
        if lhs <= rhs {
            continue $ true
        } else {
            break $ false
        }
    )
);

test_sort : SortMethod I64 -> SortMethod BoxedI64 -> IO ();
test_sort = |sort_method, sort_method_boxed| (
    cases.to_iter.zip(count_up(1)).fold_m((), |(case, case_n), _|
        let case_name = "case " + case_n.to_string;

        // unboxed case
        let xs = case;
        let ys = xs.sort_method;
        assert(|_| case_name + "-unboxed", ys.is_increasing);;
        // The elements are the ones that went in: a partition that drops or repeats one still
        // leaves the result in order.
        assert_eq(|_| case_name + "-unboxed-size", ys.@size, xs.@size);;
        assert_eq(|_| case_name + "-unboxed-sum", ys.to_iter.sum, xs.to_iter.sum);;

        // boxed case
        let xs_boxed = xs.map(BoxedI64::make) : Array BoxedI64;
        let ys_boxed = xs_boxed.sort_method_boxed;
        assert(|_| case_name + "-boxed", ys_boxed.is_increasing);;
        assert_eq(|_| case_name + "-boxed-size", ys_boxed.@size, xs.@size);;
        assert_eq(|_| case_name + "-boxed-sum", ys_boxed.to_iter.map(|x| x.@v).sum, xs.to_iter.sum);;
        // The same multiset put in the same order gives the same sequence of values, so the boxed
        // run and the unboxed one have to agree element by element.
        assert_eq(|_| case_name + "-boxed-elements", ys_boxed, ys.map(BoxedI64::make));;

        pure()
    );;

    pure()
);

// Test sorting stability.
// Give a sorting method by `(x1, y1) < (x2, y2) iff x1 < x2`.
test_sort_stability : SortMethod (I64, I64) -> IO ();
test_sort_stability = |sort_method| (
    cases.to_iter.zip(count_up(1)).fold_m((), |(case, case_n), _|
        let xs = case.to_iter.zip(count_up(0)).to_array;
        let ys = xs.sort_method;
        assert(|_| "case {}-stability".format((case_n,)), ys.is_increasing);;

        pure()
    )
);

cases : Array (Array I64);
cases = [
    case_0,
    case_1,
    case_2,
    case_stability_0,
    case_all_equal,
    case_two_values,
    case_few_values,
    case_organ_pipe,
    case_lone_minimum,
    case_pair_descending,
    case_nondescending,
    case_descending,
    case_ascending_but_last,
    case_descending_but_last,
    case_random_0,
    case_random_1,
    case_random_2,
    case_random_3,
    case_random_4,
    case_random_5,
    case_random_6,
    case_random_7,
    case_random_8,
    case_random_9,
];
       
case_0 : Array I64;
case_0 = [];

case_1 : Array I64;
case_1 = [3];

case_2 : Array I64;
case_2 = [3, 1, 4, 1, 5, 9, 2, 6, 5, 3, 5];

case_stability_0 : Array I64;
case_stability_0 = [3, 3, 3, 2, 2, 2, 1, 1, 1, 0, 0, 0];

// Ranges of few distinct values, long enough to be partitioned rather than sorted by insertion.
// A partition that separates only the elements comparing less than the pivot takes one round per
// element on these, so they are what the recursion has to escape.

case_all_equal : Array I64;
case_all_equal = Array::fill(50, 7);

case_two_values : Array I64;
case_two_values = Array::from_map(100, |i| i % 2);

case_few_values : Array I64;
case_few_values = Array::from_map(200, |i| (i * 7) % 4);

// Rises to the middle and falls back, so the middle element is the greatest of every sub-range and
// every split leaves one element on one side. This is the shape the recursion budget is against.
case_organ_pipe : Array I64;
case_organ_pipe = Array::from_map(100, |i| if i < 99 - i { i } else { 99 - i });

// One element smaller than all the rest, sitting where the pivot is taken from: the split leaves
// nothing on the left and there is no second element equal to the pivot to gather with it.
case_lone_minimum : Array I64;
case_lone_minimum = Array::from_map(31, |i| if i == 15 { 0 } else { i + 1 });

// Arrays already in order, or in strictly reverse order, and ones that keep that order up to their
// last element only.

case_pair_descending : Array I64;
case_pair_descending = [2, 1];

case_nondescending : Array I64;
case_nondescending = Array::from_map(50, |i| i / 3);

case_descending : Array I64;
case_descending = Array::from_map(50, |i| 50 - i);

case_ascending_but_last : Array I64;
case_ascending_but_last = Array::from_map(30, |i| if i == 29 { 0 } else { i + 1 });

case_descending_but_last : Array I64;
case_descending_but_last = Array::from_map(30, |i| if i == 29 { 100 } else { 30 - i });

case_random_0 : Array I64;
case_random_0 = [346024429990377868, 245837103567876924, 3986578685004063178, 5805251788053972515, 1417556943926455241, 4845257856352310757, 4555558403327679905, 6902334504764357194, 7801513043249390307, 2949176974545635264, 7059641390372345377, 371268058065748070, 8967105408815998004, 9163707814261219422, 2811786699486158499, 695673114012699563, 7255892546594831251, 5215594425099043756, 7226627387424968494, 3500029154995518523, 73487224687842005, 7622782041994750406, 7620487533683671790, 1948626672868633357, 1716207585624274003, 843382608923212683, 7837714819837928558, 1816086736525301267, 7478592686167993236, 6684621575062124516, 8318977752397448659, 2280779419367863148, 4402166591858481893, 2886005979871858608, 8027251237215604302, 3089788399256501254, 4403629729898519952, 3444861609702597660, 3758594455717637291, 1536276683748698726, 444415575857841953, 1406828580750436238, 309946757719811718, 6469342214276629762, 2907307731075134021, 5390516200439052137, 3467070330460410020, 3131752283003023729, 3701002979343777983, 8757902344019921678, 4468592631788431941, 1988686597499626951, 5098943993242450129, 4563975020031135772, 4558740263275937216, 4136401328193265140, 6221776947277384664, 4218852228729107398, 4693164472015346829, 5926127793208466556, 5980928593819338181, 6358786111999711620, 2510847986880873405, 725552905354199960, 4318305169843662077, 9077270978751322765, 4446216120070684060, 7241182603221941674, 6883294465805350312, 182580429536400213, 6665826731289181158, 4103546543575562161, 2944031420480557330, 7145879548678655791, 684327070863398544, 3141373052076162633, 3376664309606534565, 7748477690866038352, 661097284839573365, 8320186250457439799, 4180671567925332991, 5741176287546058753, 5150928445261445863, 1395554178624938115, 4121093914965231516, 5528476498398069969, 510090779688131913, 1440969282495380048, 1957784169139475426, 7135569354928947870, 3472797929026694304, 2103602003886010196, 7282131254377995390, 8200716464868676255, 940910225290816613, 7646683707254883186, 4235747749241714850, 5832841740041503381, 8357660228540455387, 6794172312654611817];

case_random_1 : Array I64;
case_random_1 = [1473833639386082847, 9150924382999182533, 364959846503117916, 5510915564068011639, 5001696028236419798, 527206022233715959, 5824821149935431831, 3906748580689421172, 7768482083511476659, 8359154916340507916, 3902852956764412553, 6046158790262160252, 8581712180152615751, 3176396128264911235, 2348409379585372700, 4101365204482758944, 7288210760341865593, 6414121132270517156, 5143695022434509882, 2651077910063984462, 1344913895724074887, 5342767887754679416, 5207051254756331697, 1350468791188981477, 1385030731822695446, 183858007790869143, 5113507702702803725, 6339520396931193621, 3580079998021483503, 8566564745352972980, 1658305840877014492, 1751591158197077579, 4391879768313882565, 2371232387645854169, 9042662141072433667, 9089361195348459559, 1471524369948215519, 6180261892294887633, 7081440345965963408, 7730873161584516984, 1591562459371200975, 1199315828220048388, 2921316098480181608, 8142955342882910732, 3687539036234222399, 3854214199505884756, 4758705715804480257, 4565979565169930536, 1064730593010578830, 6990164198590953561, 1327201540052176232, 1974455101914757916, 1800475961785569288, 5496370252211965398, 7774983625575746472, 7968024747269723949, 4883854498878481281, 4983223599292988944, 4916656981933504450, 1070016358598574599, 8764741035156142044, 7356156862140378706, 2567283915008246868, 5101510187363106927, 2780368294076064461, 25263280100917895, 644367617447002604, 1828050620563012530, 436197704863618080, 3814207865941808620, 8230331239852930038, 3766059167097163950, 7129925487870311155, 6393369676053877305, 692825249577049427, 52018319054939993, 2532321329693273170, 6212378965565450708, 8332405240286407789, 3047552744657946662, 2090272279415822357, 7409920481171401760, 5542826447855611425, 6899209979811637317, 6135972976876419700, 1425269702630575297, 5580024993562828442, 4479279751373588959, 452211588614476792, 6315102616080874707, 6570799423701133233, 6803460648019031860, 5204411834599792330, 3090395063312956819, 9195865166657103502, 7745428936671859108, 7851158605663387420, 6106961438388791806, 7244278733968717679, 7424679269158195845];

case_random_2 : Array I64;
case_random_2 = [3735983945753853846, 7391658998971614283, 5773747749435627971, 891184639127069766, 7666756142478998494, 5258068467685168049, 5531629763755378722, 4184470953901519054, 6833971991910637282, 3453735290065541012, 937411429762803020, 5443893140171621388, 8945378597029766441, 950961201968551461, 2545699971354791918, 5952923203495371557, 4100644833358552276, 5302814824288480820, 6335341756313109356, 6617544061281219309, 8857699162724245261, 7150569800502283481, 4674825751406928383, 8781665986602998694, 952605013122176609, 7628901230689731814, 4493353023701228937, 2532681063592667729, 5754363468386433008, 3147312625325849803, 7249852656036338305, 647762666375089108, 4610352930650896770, 521933339245656484, 3729079644759025683, 6167512106039129933, 5500136387127309831, 4493934985486034735, 2822921863525896981, 6336649100189002117, 335180114781373253, 5169395453701782058, 7936381342744020175, 969216146526646944, 3489767304806200396, 3870081683368139720, 8915695158973286640, 4156385229611359870, 3630370554269049889, 4188321087822013810, 5753844463294166143, 7661119179087402899, 2351766302449068612, 34663543209339514, 4173528615489109448, 5497439222901020863, 9040864950571501064, 1158024851109175875, 3054049160883377116, 988982881683111036, 4533078271642029407, 3034338485958616060, 1698924376171944886, 5982194671836232741, 3053316016725600497, 6472928743436287649, 1827159067205000930, 9069843338575206584, 870475205632759170, 3079883231141468177, 8761501595168108166, 1161647259200077008, 4502735132210015906, 6931903262165460088, 5290902511099171704, 4097595643173659703, 85320373141275961, 5997724073234674190, 6745900690460735029, 9158035699048131036, 5429300450294741271, 8698991117524601715, 5000194258969348852, 3054036676972445304, 8401591917617480836, 2583613303661085965, 5969707311408714950, 6826899348649599785, 1666972670086079332, 6274277772199034264, 7506114481220316765, 1362108441573709769, 5714547591011712272, 2046830405129656097, 711400334759581335, 6423030744639085698, 6331061501819952538, 4635168627865828195, 7157652086692954180, 5094728093192878221];

case_random_3 : Array I64;
case_random_3 = [4254814088509248120, 7587844402241195533, 1896028181690980501, 4095302555750356217, 5305599755750235117, 5615462751829089661, 4185665630492252845, 8375136933841205645, 3732563431997416763, 6807856943350113153, 8657112689938273852, 2482211299603057006, 2101588013952248528, 2400472851179813738, 7770553575574753287, 7479074773091242939, 8378974446529309264, 8814315766576697808, 6322825574534027019, 3288265287469014406, 6135360527854074593, 8523803129856416966, 87959952235282533, 316206234419014891, 8530231147393589562, 6488332194330323527, 5496810760044038362, 4297911112211423489, 5137125537796140446, 8279860449798025517, 9196348810620663274, 4178596736539741516, 7213916347683404809, 8547792914732302656, 7297611675372483057, 8466983847583537548, 6088281874057260029, 5107947305576954670, 1311312250865822474, 6913106199103936368, 7280856164737616257, 4393405616541736253, 2958231259538406212, 4399032048847720917, 2598964703760052315, 8320701966392070119, 5549350645553879686, 3137553632811363987, 3687608033056216648, 7241174205012163856, 8414584945004687849, 4209515134588956604, 4646193481306425502, 8000500536508023078, 3609373043218432305, 2710195409590177628, 1870806658129711696, 4423612202995450177, 4329763552556607839, 4671438870218720378, 385800600250319604, 9192669293164231742, 5875290221623150810, 6428395608833850461, 5554544478644319744, 6127404359155431511, 4312571810574718578, 2934611530933693519, 6142017706708610053, 1033276389672138464, 7620571444321158695, 1123189488204397649, 6490005031624750662, 5451289712203163729, 480268465752047588, 2918278141765796473, 1128524718911288955, 2925878743034728027, 3353335543842743365, 2733439829001673968, 5611974287087482329, 9186706811707280454, 8287999331035549279, 6896096830400609553, 4143535739456450616, 8318092278276405101, 4733920994348664006, 1927783757453689685, 8167644521292088004, 7846992851966128439, 231565553474249419, 6806623032671543562, 4608862731533895720, 864017086253478830, 8307986747740822908, 7790711946987144187, 5889425727665311984, 8821269542119236684, 2246423448178164589, 3985368815367845512];

case_random_4 : Array I64;
case_random_4 = [6413185887971907809, 6207174647360241580, 5366304224432848273, 3430763646170375881, 2673735701196449853, 460371746629056585, 5776519683513877440, 5280945856576933447, 2950458880296865358, 7637751929908023620, 7082520184663010790, 5614177452252215979, 8830983632126841373, 9033305420227413286, 2182182116113107838, 1701644828958412125, 7545566810589837171, 5038399583882111205, 5062702330225733470, 6273771883212549316, 3134782956753190920, 6861978545912593812, 7698458376012530283, 8946838408248381449, 4556074831254219747, 8742343983661467683, 8915921618796079893, 9093439411179142010, 3826986255030102890, 1670731906726801739, 6595111424608193032, 7169634376184232328, 4132787722650654538, 4701421682412726327, 7112937551623670860, 4617499232446143662, 5625137272218788657, 5567337380566543734, 7116358278085160760, 3938970551559622599, 7266574059968113157, 4507072350383233586, 5399582904272578, 708419893063578698, 6010583150413231004, 1538752035474906755, 717577078689676939, 3575555964222475082, 2232692712392128466, 7384973132738388302, 677191589403811258, 2372514149318286271, 2382437384396579425, 6755045297735500716, 5679826433827930438, 4569603595865129512, 8899772810969901301, 7877996095818301164, 5651962221071419584, 6620684917143955809, 5009912688072883984, 3705630779159545107, 9173096627355902396, 1410810946686548790, 4701225747680014044, 5241860092221016162, 3807392259901383358, 7700899464263496301, 1216034444466052958, 6609937201512412417, 8163001815953754128, 5675485181357735095, 5518905292528997074, 4558416992500146038, 5520677285770387145, 2594212444988370399, 3975137470668157256, 2622217178817976491, 7607779888574021495, 9036641830249553041, 3199127825125160904, 386563718196113483, 4658764723466686850, 3661735792082485362, 6282408890861804805, 262106074947974955, 6553657865643612962, 7800704714434669338, 4312101409766186078, 1287627342714303154, 3423747554433487110, 710994768591745841, 4293348671685188867, 9029842013309778046, 3112430192633191197, 2024740616263220092, 819018526734220217, 5084871997379271816, 3869097151821873978, 8819015488503821127];

case_random_5 : Array I64;
case_random_5 = [6208053885516411215, 1334115713369660354, 1315942909716909312, 2244982026957277379, 3897233137685366866, 9055450307070912300, 7486423679754089054, 1145689676728901242, 3360429160686546256, 6969179237829500648, 60073074201889331, 5135285449205668393, 3902173258265935256, 4118419475990603892, 8594829430540368165, 2144831905867518983, 9151238279237136175, 6679338271824044687, 7986738180135689991, 5805130940137185621, 1200919947397149619, 1570281798240258263, 238924630229773791, 4381333379274041593, 7638941004275705526, 3920191737643080018, 3121873009651086033, 2382120450439922212, 6176943635923327389, 3522903056653638555, 6550635528538056858, 6279607372471335856, 5767958301763848252, 1238111209041851583, 1258897093755738674, 911380651013235108, 4919421135251209070, 2764191242684087332, 5834837102810554087, 2194148087981746132, 2154949110856645864, 7356053822752554949, 7318150074492532810, 7226237643195222290, 2332429213665718432, 6125701107497396494, 9033734446471861401, 4222027543262017685, 1309826078450500628, 1658158217774223133, 874011405993518171, 1747474265694080405, 353542402415603123, 7875546304743381466, 5366636224983018973, 6272435413696500426, 1769392116915533225, 7572532457559002367, 1762926733959000050, 3584719526879126776, 6820519612752199554, 4130756485781427675, 3886601032121689784, 7806640942374638219, 1306916720177717123, 1791238193175853567, 8468264605159129885, 3781537399213551306, 3432610801362329270, 5989950759278542662, 3667906992250961221, 6837703063983548445, 2347209953626311291, 3633623937610429977, 6821350798231022896, 732450899794772793, 4722020807400186875, 8431920588573445231, 7648348137443808224, 238766145314389876, 3678868348185127155, 5961029311923353337, 5574739062148029284, 7567332859168723096, 435704690043988411, 2086514796030212139, 4180674017576963511, 1797068537698904975, 7226287570449720239, 3810490023345739539, 5290213117643458941, 8240599871767633146, 7738250098171894065, 6537217947318548264, 7281089544284021608, 1284198417395978806, 2750106348236061069, 3303650182221686788, 6342047675178564355, 2951483385596788374];

case_random_6 : Array I64;
case_random_6 = [8948409198585432785, 2999603883131403515, 5192825075437899801, 2149590922052692916, 4334003597541877128, 1031227307741304043, 488454911926523731, 2039511621635876403, 797487881091962117, 7865085611815529384, 5938609180822245808, 7695520662232987020, 2117482400628446525, 2288785242786793399, 4095650794501567638, 4034149726825797387, 2926089375511837168, 6916431300302681739, 3985044132589838166, 7291471476319600125, 8165778072338986812, 3391844396100605900, 7728676327452604410, 3475773153213078600, 833095291786568974, 6289937966582186098, 638225522583745775, 2540355332866113270, 108296444237806815, 6734666717882264107, 7822737607143131330, 1906617099045224485, 846087365666398953, 2716691326243649917, 5373259504050175789, 7662674013768782152, 1670291335563641164, 3869900414152949533, 5328093528585854933, 2931697435687178095, 8545321206606613391, 3950312023622768528, 7273766155191139709, 1362992489106506996, 3307750371253091525, 578341487622274734, 261108128511196774, 5029143086678125710, 3830410133844165089, 8741107392854234756, 4605411985514533023, 3241386163029802175, 7932128749584246006, 1116655945881716477, 3295860325767425656, 1122027795006889078, 9006420945972346038, 1392628126163857832, 7323646991638376148, 839639992781114359, 7876886231530765697, 1672345502678476365, 2477342980886565419, 7278014033037569228, 6000681178156669376, 6112474340665892808, 2461499704693061363, 33007982446095288, 2276675790919051666, 4427333124335926844, 6504338185155789564, 1083342173918919566, 4261004805419409192, 4237101814193117061, 858469626860621700, 8602140452083533202, 2639685558467580746, 4202567620621552223, 7257738176741222851, 8212556720848678637, 5867400550874496795, 4762664335220609804, 5195270654328246633, 9093319664164292576, 1835316005791673087, 5010238442482537429, 6416675081734023554, 6444300204198417890, 2772191178032619197, 7381432724139137648, 7907784806292692157, 7773309969887913100, 5042990035271720491, 370552410293601411, 4764688429530351540, 7272718542133086237, 847771735673855495, 5186554620731603403, 6416138885900801736, 914920679609106839];

case_random_7 : Array I64;
case_random_7 = [8863841324612792694, 5885057137173196594, 5779905728742052152, 8884967702510472095, 7904250920978121827, 1511030099854981275, 8319371864487412104, 5051998925109579553, 6282474140493809903, 2094368062475508715, 8701472282628294672, 9168770789844761051, 4895622536579986067, 2674398741573064461, 7895652812439880347, 5360976436502058368, 2983946739457137714, 295341819036414327, 4302212059711883697, 6186065603362933700, 4816141494802099972, 4002651573682279048, 4696852289207898996, 6110339172492566233, 6999507626192338089, 3518908954856080574, 538411976198106716, 3865171475029115747, 3956144566085404663, 8346680932744442370, 2108836774429662717, 5704405970128129574, 1908175709551149212, 7507508944947133811, 5033919519890983867, 6460445447472083493, 8443995607322215813, 3543643821660218006, 4130294193137280608, 7856312813219131230, 362896769502118357, 6003049729434259541, 6492124450981551481, 4942041458600339700, 5572318388898646041, 7666777968286972250, 2452850554577258450, 7053366827431537744, 8714531118673061423, 2853264294892220865, 4515589049103499655, 5711344222451304855, 7269636998291191914, 8534875304831283385, 6816093692207842400, 2251507348979063320, 4629158779662141611, 4679866356696096465, 1563290120734751629, 3804310925595709832, 6934304487601788178, 8436746030096366018, 6156477139228677440, 1159983770980306723, 9063129178094632526, 8024663554535963130, 6936673191205973728, 6682942862830547485, 8981668248515055709, 6419986844999057208, 9081841244823972628, 3716406608061721345, 7239358354496464889, 4254382557265492073, 8378666406197711642, 5070084852546009580, 8630133017172882069, 7569217529118262587, 6771227638729146776, 8602467392150464979, 6305262211688485777, 969304171376202790, 2396869390485126520, 147183888271058564, 9017631276870332590, 7909582817990941955, 4086318072853835586, 3733856123180573131, 6991342308488125344, 3281538948648234357, 7655845297538283776, 4512488402820174849, 7102138458272615858, 2587822166342624791, 1724085736460294071, 6550392525745169864, 586257238633094584, 7356269545905327502, 6917037645362766946, 3956268230680543989];

case_random_8 : Array I64;
case_random_8 = [5412534809715959128, 4266243707908120482, 3631649333276716887, 268099286276283016, 554128782268631809, 5504689917839198978, 7358881858703796468, 7908163506745122406, 4878351282790491317, 5105946860657061450, 3851024307926278009, 7565451178885350474, 9032866367583096460, 5956798620394806796, 2681174851630863331, 2978011586600811715, 9006672499500605567, 2940455659960941281, 5144870596811312139, 6799968193253345622, 7445060574259474518, 7372793243201673919, 671146017797004214, 5378937565297698164, 1482624434313147464, 6093854983670946598, 5712333347298706075, 2390211801453225996, 8513250819636401156, 5310124319688354378, 4445840128422746286, 1775118706483351160, 495606413402406721, 1026591740810658191, 8705358192567111257, 5985527642452098499, 983818389517200382, 3655128258496273962, 3217191439907635750, 5858477308185933792, 4883319580311178029, 6697529670711830828, 51581802521631046, 4172037137013922698, 8776253257194226073, 4397896750996626437, 628840376068788454, 5416518708036788674, 1417691048709643243, 4533928543425582390, 4611038481401338129, 5599348696792433415, 4519094492785983585, 1311839473394794206, 522428013416675992, 7320027344517293869, 4785986402010699781, 7439874614819219866, 12490402884167122, 4498906637899974317, 5725586903015977525, 9164844176129656456, 7531388026297990948, 8600508182676705086, 2081501464673401019, 2229040221020212875, 3101626670667751218, 2446833741940814429, 2677675314345173618, 7212084889679795221, 382452865148902085, 1084970855296098656, 5236202795835083071, 65555354167814581, 6952742361048918860, 2035401883301164760, 7189947878238459208, 7747612895329508015, 8488021776811730599, 4898334665199608482, 7192884226956618028, 1977431124477349632, 633255890448389293, 9221126280718266787, 1507197757636385264, 480728641383034295, 8520892950563146422, 3254460466543268943, 8752595344589352156, 1171326306283262695, 4037536746272169950, 3854993227140902808, 7938666969898816989, 3896700802560339186, 6138941098788014699, 9048458495979188944, 3542053284846188536, 2673547570552034406, 3298928068761687610, 7138283428866517070];

case_random_9 : Array I64;
case_random_9 = [4811598823819225076, 945484849661270666, 3974642354777520028, 4158615994782851664, 2040134951037265503, 621157294625813268, 3420487196631744732, 8562789904150147509, 5726358921314649798, 5928356466053871855, 8973472345727263532, 4321215444607834704, 1419855537442860296, 2946349638552198896, 3481697262845158844, 4457169083154390199, 5742834600950974549, 6628679474349114391, 6784760729456999349, 865826070387573194, 5530670473241415591, 601960353818051893, 6940402831568588974, 1732888253346101831, 4064404537667084724, 463761504442288433, 851336403815555575, 4639882715506635517, 6156893648373566092, 2969518003217349877, 2576159349018145231, 8027510836498749087, 5149690187504693590, 8170630613445223100, 3648177171994296369, 7960190375053187226, 7263759542935751979, 3646755495938702849, 2176536960399349655, 8141763272899095526, 3152061100973745480, 8007005789339314019, 3960077814532411535, 1634345857783987769, 2373108331636701566, 1573355672903350727, 5445783405907903183, 3632275878089886926, 865542142112551140, 1560189317266206736, 4246728935508888062, 3731406940966692971, 4661417546444554281, 6714980452447875351, 1405853297966008052, 4866171316862003271, 4973715192799189631, 1654600401431482492, 5446299239438257290, 3212011753927910491, 6024857320095543, 5406301184340140945, 1842946635044363761, 8660803471712160155, 3474713044059450171, 6252972300581927837, 2244065612450317730, 4403217036547330969, 5592475621107541030, 6816858066830382012, 2319959547431359006, 4158163126853362947, 5862511634031442965, 6931304623600721638, 716712285699896675, 2437089756382021811, 522736709662127418, 3016288545856079198, 6300832290710693081, 796782230489727455, 4447400415547626842, 1844504230435377378, 4614130631843119404, 6274547284856733090, 8151077492150368419, 8275979515983809512, 8966097668492587054, 1680326380418336100, 3552567939733686233, 5623847191189992407, 31236258416721182, 1956086183739573280, 694371266853340607, 8991084936991929338, 2121010902239701563, 6677708078258950571, 4737885433227917146, 2294435783382887082, 3318326582083415987, 1341629257581308951];
    
    "#;
    test_source(source, Configuration::develop_mode());
}

/// Verifies that `sort_by` returns the order in a new array and leaves the array it was given as it
/// was, over an array the caller goes on holding.
#[test]
pub fn test_sort_by_immutability() {
    let source = r#"
module Main;

main : IO ();
main = (
    let x = [10, 9, 8, 7, 6, 5, 4, 3, 2, 1, 0, -1, -2, -3, -4, -5, -6, -7, -8, -9, -10];
    let y = x.sort_by(|(lhs, rhs)| lhs < rhs);
    assert_eq(|_|"", y, [-10, -9, -8, -7, -6, -5, -4, -3, -2, -1, 0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10]);;
    assert_eq(|_|"", x, [10, 9, 8, 7, 6, 5, 4, 3, 2, 1, 0, -1, -2, -3, -4, -5, -6, -7, -8, -9, -10]);;

    pure()
);
    "#;
    test_source(source, Configuration::develop_mode());
}

/// Verifies that `sort_stable_by` returns the sorted elements in the array the caller reads, over
/// every size across the threshold at which the recursion stops splitting and on through several
/// levels of merging, and over inputs that are randomly ordered, already sorted, reversed, all of
/// one key, strictly reversed, reversed with equal keys side by side, and in order but for the last
/// element. The merge swaps the roles of two arrays at every level, so a size that splits in a
/// way the merge does not expect leaves the result in the other array.
///
/// An array that is one run is sorted by one scan without a merge, so the last three inputs are a
/// run that is reversed, and two that leave the run part way: at the first equal pair, whose order
/// a reversal would swap, and at the last element.
#[test]
pub fn test_sort_stable_over_sizes_and_orders() {
    let source = r#"
module Main;

// Park-Miller minimal-standard LCG.
_next : I64 -> I64 = |x| (16807 * x) % 2147483647;

// `n` keys drawn from a small range, each paired with its position, so that equal keys are
// distinguishable and stability is observable.
gen : I64 -> Array (I64, I64);
gen = |n| (
    Iterator::range(0, n).fold((Array::empty(n), 1), |i, (arr, x)|
        let x = _next(x);
        (arr.push_back((x % 7, i)), x)
    ).@0
);

// Whether the keys are non-descending and equal keys kept the order they came in.
is_sorted_stably : Array (I64, I64) -> Bool;
is_sorted_stably = |arr| (
    Iterator::range(1, arr.@size).fold(true, |i, acc|
        let (former_key, former_pos) = arr.@(i - 1);
        let (latter_key, latter_pos) = arr.@(i);
        acc && (former_key < latter_key || (former_key == latter_key && former_pos < latter_pos))
    )
);

by_key : ((I64, I64), (I64, I64)) -> Bool;
by_key = |((lhs, _), (rhs, _))| lhs < rhs;

check : String -> I64 -> Array (I64, I64) -> IO ();
check = |input_kind, n, arr| (
    let name = input_kind + " input of size " + n.to_string;
    let sorted = arr.sort_stable_by(by_key);
    assert(|_| name + ": sorted and stable", sorted.is_sorted_stably);;
    // Every position appears exactly once, so no element was dropped or duplicated.
    assert_eq(|_| name + ": every element kept", sorted.to_iter.map(|(_, pos)| pos).sum, n * (n - 1) / 2);;
    assert_eq(|_| name + ": size kept", sorted.@size, n);;
    pure()
);

main : IO ();
main = (
    let sizes = Iterator::range(0, 40).to_array.push_back(100).push_back(257).push_back(1000);
    sizes.to_iter.fold_m((), |n, _|
        let arr = gen(n);
        check("random", n, arr);;
        check("sorted", n, arr.sort_stable_by(by_key));;
        check("reversed", n, arr.sort_stable_by(|((lhs, _), (rhs, _))| rhs < lhs));;
        check("one-key", n, arr.map(|(_, pos)| (0, pos)));;
        check("strictly reversed", n, arr.map(|(_, pos)| (n - pos, pos)));;
        // The first two keys differ, so that the scan starts on a descending run.
        check("reversed with equal keys", n, arr.map(|(_, pos)| (if pos == 0 { n } else { (n - pos) / 2 }, pos)));;
        check("last out of order", n, arr.map(|(_, pos)| (if pos == n - 1 { 0 } else { pos + 1 }, pos)));;
        pure()
    );;
    pure()
);
    "#;
    test_source(source, Configuration::develop_mode());
}

/// Verifies `sort` and `sort_stable`, which order elements by their `LessThan` implementation:
/// the result is non-descending, elements that `LessThan` calls equal keep the order they came
/// in, and the array the caller goes on holding is left as it was.
#[test]
pub fn test_sort() {
    let source = r#"
module Main;

import Std hiding { FFI::Destructor::make };

type Pair = struct { x : I64, y : String };
make : I64 -> String -> Pair = |x, y| Pair { x : x, y : y };

impl Pair : LessThan {
    less_than = |lhs, rhs| (
        lhs.@x < rhs.@x
    );
}
impl Pair : Eq {
    eq = |lhs, rhs| lhs.@x == rhs.@x && lhs.@y == rhs.@y;
}

main : IO ();
main = (
    let input = [10, 9, 8, 7, 6, 5, 4, 3, 2, 1, 0, -1, -2, -3, -4, -5, -6, -7, -8, -9, -10];
    let sorted = input.sort;
    assert_eq(|_|"", sorted, [-10, -9, -8, -7, -6, -5, -4, -3, -2, -1, 0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10]);;
    assert_eq(|_|"", input, [10, 9, 8, 7, 6, 5, 4, 3, 2, 1, 0, -1, -2, -3, -4, -5, -6, -7, -8, -9, -10]);;

    // Long enough that the stable sort merges the range rather than sorting it by insertion.
    let input = [make(5, "a"), make(5, "b"), make(4, "c"), make(4, "d"), make(4, "e"), make(3, "f"), make(2, "g"), make(2, "h"), make(1, "i"), make(1, "j"), make(1, "k"), make(7, "l"), make(6, "m"), make(7, "n"), make(6, "o")];
    let sorted = input.sort_stable;
    assert_eq(|_|"", sorted, [make(1, "i"), make(1, "j"), make(1, "k"), make(2, "g"), make(2, "h"), make(3, "f"), make(4, "c"), make(4, "d"), make(4, "e"), make(5, "a"), make(5, "b"), make(6, "m"), make(6, "o"), make(7, "l"), make(7, "n")]);;
    assert_eq(|_|"", input, [make(5, "a"), make(5, "b"), make(4, "c"), make(4, "d"), make(4, "e"), make(3, "f"), make(2, "g"), make(2, "h"), make(1, "i"), make(1, "j"), make(1, "k"), make(7, "l"), make(6, "m"), make(7, "n"), make(6, "o")]);;

    pure()
);
    "#;
    test_source(source, Configuration::develop_mode());
}

/// Pushes onto each of two bindings of one array with reserved capacity. Each `push_back` finds
/// the storage shared, so it has to copy it; the test passes when the program runs to the end.
#[test]
pub fn test92() {
    let source = r#"
    module Main; 
    main : IO ();
    main = (
        let buf = [].reserve(5);
        let vec = buf;
        eval vec.push_back(0);
        eval buf.push_back(1);
        pure()
    );

    "#;
    test_source(source, Configuration::develop_mode());
}

/// Verifies that setting a field of a boxed struct to the struct itself creates no reference
/// cycle: the struct is shared at that point, so `set_data` writes into a copy, and the program
/// runs to the end.
#[test]
pub fn test93() {
    let source = r#"
    module Main; 

    type Leaker = box struct { data : Option Leaker };

    main : IO ();
    main = (
        let leaker = Leaker { data : Option::none() };
        eval leaker.set_data(Option::some(leaker)); // doesn't make circular reference in fact.
        pure()
    );

    "#;
    test_source(source, Configuration::develop_mode());
}

/// Verifies that `FFI_CALL` calls a variadic C function, `printf`, with a pointer to a C string
/// and an `I32`.
#[test]
pub fn test_ffi_call() {
    let source = r#"
            module Main;     
            main : IO ();
            main = (
                eval "Hello C function! Number = %d\n".borrow_c_str(|ptr|
                    FFI_CALL[I32 printf(Ptr, ...), ptr, 42.i32]
                );
                pure()
            );
        "#;
    test_source(&source, Configuration::develop_mode());
}

/// Verifies that `FFI_CALL_IOS` calls a variadic C function, `printf`, inside
/// `IO::from_runner`, passing the `IOState` through the call.
#[test]
pub fn test_ffi_call_ios() {
    let source = r#"
            module Main;     

            main : IO ();
            main = (
                IO::from_runner(|ios|
                    "Hello C function! Number = %d\n".borrow_c_str(|ptr|
                        FFI_CALL_IOS[I32 printf(Ptr, ...), ptr, 42.i32, ios]
                    )
                );;
                pure()
            );
        "#;
    test_source(&source, Configuration::develop_mode());
}

/// Verifies that `FFI_CALL_IO` calls a variadic C function, `printf`, as an `IO` action, with a
/// pointer that `borrow_elements_io` lends from a string's bytes.
#[test]
pub fn test_ffi_call_io() {
    let source = r#"
            module Main;     

            main : IO ();
            main = (
                "Hello C function! Number = %d\n".@_data.borrow_elements_io(|ptr|
                    FFI_CALL_IO[I32 printf(Ptr, ...), ptr, 42.i32]
                );;
                pure()
            );
        "#;
    test_source(&source, Configuration::develop_mode());
}

/// Verifies that `unsafe_is_unique` and `Array::_unsafe_is_storage_unique` report a boxed value
/// or an array as unique exactly when the value passed in is not used afterwards, and that
/// `assert_unique` passes on a unique boxed value and on a unique array.
#[test]
pub fn test95() {
    let source = MAIN_MODULE_WITH_ARRAY_ASSERT_UNIQUE.to_string()
        + r#"

            type Resource = box struct { id : I64 };

            main : IO ();
            main = (
                // For a boxed value, it returns true if the value isn't used later.
                let res = Resource { id : 42 };
                let (unique, res) = res.unsafe_is_unique;
                let use = res.@id; // This `res` is the one returned by `unsafe_is_unique`, not the one passed to it.
                eval use;
                assert_eq(|_|"fail: res is shared", unique, true);;

                // For a boxed value, it returns false if the value will be used later.
                let res = Resource { id : 42 };
                let (unique, _) = res.unsafe_is_unique;
                let use = res.@id;
                eval use;
                assert_eq(|_|"fail: res is unique", unique, false);;

                // For an array, its storage uniqueness is reported the same way.
                let arr = Array::fill(10, 10);
                let (unique, arr) = arr._unsafe_is_storage_unique;
                let use = arr.@(0);
                eval use;
                assert_eq(|_|"fail: arr is shared", unique, true);;

                let arr = Array::fill(10, 10);
                let (unique, _) = arr._unsafe_is_storage_unique;
                let use = arr.@(0);
                eval use;
                assert_eq(|_|"fail: arr is unique", unique, false);;

                // `assert_unique` for a boxed value and for an array.
                let res = Resource { id : 42 };
                eval res.assert_unique(|_|"fail: res is shared (2)");

                let arr = Array::fill(10, 10);
                let arr = arr.assert_unique(|_|"fail: arr is shared (2)");
                let use = arr.@(0);
                eval use;

                pure()
            );
        "#;
    test_source(&source, Configuration::develop_mode());
}

/// Verifies that `Debug::assert_unique_array` passes a freshly filled array through, and that
/// `set` on the array it returns keeps both writes.
#[test]
pub fn test_assert_unique_array() {
    // A fresh array's storage is uniquely referenced, so `Debug::assert_unique_array` returns it and
    // the following in-place writes see a unique array.
    let source = r#"
            module Main;

            main : IO ();
            main = (
                let arr = Array::fill(4, 0);
                let arr = arr.assert_unique_array(|_| "should be unique").set(0, 10);
                let arr = arr.assert_unique_array(|_| "should be unique").set(1, 20);
                assert_eq(|_| "sum", arr.to_iter.sum, 30);;
                pure()
            );
        "#;
    test_source(&source, Configuration::develop_mode());
}

/// Verifies that `Debug::assert_unique_array` aborts with "Array storage is not unique" when
/// another live binding holds the same storage.
#[test]
pub fn test_assert_unique_array_aborts_when_shared() {
    // Another live binding keeps a reference to the same storage, so `Debug::assert_unique_array`
    // finds the array shared and aborts with its message.
    let source = r#"
            module Main;

            main : IO ();
            main = (
                let arr = Array::fill(4, 7);
                let shared = arr;
                let arr = arr.assert_unique_array(|_| "arr must be unique");
                assert_eq(|_| "unreachable", arr.@(0) + shared.@(0), 14);;
                pure()
            );
        "#;
    test_source_fail(
        &source,
        Configuration::develop_mode(),
        "Array storage is not unique",
    );
}

/// Verifies that a write in the `true` branch of an `unsafe_is_unique` still clones when the
/// value is shared between the check and the branch.
///
/// Reaching that branch means the value's reference count was one, which lets the operations in
/// it drop their uniqueness checks. Sharing the value in between ends that: here the array is
/// put into another array first, so the write in the branch has to clone and leave the other
/// holder's copy as it was. Both branches write the same value, so the assertions check the
/// result of the write whichever branch runs.
#[test]
pub fn test_is_unique_true_branch_invalidated_by_sharing() {
    let source = r#"
            module Main;

            main : IO ();
            main = (
                let arr = Array::fill(3, 0);
                let (unique, arr) = arr._unsafe_is_storage_unique;
                let keep = [arr];
                let written = if unique { arr.set(0, 99) } else { arr.set(0, 99) };
                assert_eq(|_|"fail: the other holder was overwritten", keep.@(0).@(0), 0);;
                assert_eq(|_|"fail: the write did not land", written.@(0), 99);;
                pure()
            );
        "#;
    test_source(&source, Configuration::develop_mode());
}

/// Verifies the byte a character literal stands for: an ASCII character, the escape sequences
/// `\0`, `\t`, `\r`, `\n`, `\\`, `\'` and `\"`, a double quote written on its own, and `\xHH`
/// with either case of hexadecimal digit, up to `\xff` at the top of the `U8` range.
#[test]
pub fn test_u8_literal() {
    let source = r#"
            module Main;             
            main : IO ();
            main = (
                assert_eq(|_|"", 255_U8, 255_U8);;
                assert_eq(|_|"", 'A', 65_U8);;
                assert_eq(|_|"", '\0', 0_U8);;
                assert_eq(|_|"", '\t', 9_U8);;
                assert_eq(|_|"", '\r', 13_U8);;
                assert_eq(|_|"", '\n', 10_U8);;
                assert_eq(|_|"", '\\', 92_U8);;
                assert_eq(|_|"", '\'', 39_U8);;
                assert_eq(|_|"", '"', 34_U8);;
                assert_eq(|_|"", '\"', 34_U8);;
                assert_eq(|_|"", '\x7f', 127_U8);;
                assert_eq(|_|"", '\xff', 255_U8);;
                assert_eq(|_|"", '\xFF', 255_U8);;
                pure()
            );
        "#;
    test_source(&source, Configuration::develop_mode());
}

/// Verifies that the grammar rejects a non-ASCII character between single quotes.
/// A `U8` literal holds one byte, and `parse_expr_u8_lit` asserts that the character it is
/// handed is ASCII, so a grammar that accepted `'あ'` would panic the compiler in place
/// of a diagnostic.
#[test]
pub fn test_u8_literal_of_a_non_ascii_character_is_rejected() {
    let source = r#"
            module Main;
            main : IO ();
            main = (
                let c = 'あ';
                pure()
            );
        "#;
    assert_grammar_rejects(&source);
}

/// Verifies that the grammar rejects a single quote and a newline written bare between the
/// quotes of a `U8` literal, which leaves `'\''` and `'\n'` as the way to write those two bytes.
#[test]
pub fn test_u8_literal_of_a_bare_quote_or_newline_is_rejected() {
    let bare_quote = r#"
            module Main;
            main : IO ();
            main = (
                let c = ''';
                pure()
            );
        "#;
    assert_grammar_rejects(&bare_quote);
    let bare_newline = "
            module Main;
            main : IO ();
            main = (
                let c = '
';
                pure()
            );
        ";
    assert_grammar_rejects(&bare_newline);
}

/// Verifies that `U8` and `I32` arithmetic wraps around at the ends of the type's range, that
/// division truncates toward zero while the remainder carries the dividend's sign, and that a
/// comparison reads `U8` as unsigned and `I32` as signed.
#[test]
pub fn test97() {
    let source = r#"
        module Main; 
        main : IO ();
        main = (
            assert_eq(|_|"1", -(1_U8), 255_U8);;
            assert_eq(|_|"2", 255_U8 + 3_U8, 2_U8);;
            assert_eq(|_|"3", 1_U8 - 3_U8, 254_U8);;
            assert_eq(|_|"4", 20_U8 * 30_U8, 88_U8);;
            assert_eq(|_|"5", 10_U8 / 3_U8, 3_U8);;
            assert_eq(|_|"6", 10_U8 % 3_U8, 1_U8);;
            assert_eq(|_|"7", 255_U8 > 0_U8, true);;
            assert_eq(|_|"8", 255_U8 >= 0_U8, true);;

            assert_eq(|_|"9", 2147483647_I32 + 2_I32, -2147483647_I32);;
            assert_eq(|_|"10", -2147483647_I32 - 2_I32, 2147483647_I32);;
            assert_eq(|_|"11", 2147483647_I32 * 2_I32, -2_I32);;
            assert_eq(|_|"12", 10_I32 / -3_I32, -3_I32);;
            assert_eq(|_|"13", 10_I32 % -3_I32, 1_I32);;
            assert_eq(|_|"14", -1_I32 < 0_I32, true);;
            
            pure()
        );
    "#;
    test_source(&source, Configuration::develop_mode());
}

/// Verifies the decimal text `to_string` writes for the minimum and the maximum of each integer
/// type, and that `from_string` reads one of those texts back as the number. `from_string` into
/// `I64` gives an error for a text that is not a number, one with a leading space, and one too
/// large for the type.
#[test]
pub fn test98() {
    let source = r#"
        module Main; 
        main : IO ();
        main = (
            // I8
            assert_eq(|_|"I8 1", -128_I8.to_string, "-128");;
            assert_eq(|_|"I8 2", 127_I8.to_string, "127");;
            assert_eq(|_|"I8 3", -128_I8, "-128".from_string.as_ok);;

            // U8
            assert_eq(|_|"", 0_U8.to_string, "0");;
            assert_eq(|_|"", 255_U8.to_string, "255");;
            assert_eq(|_|"", 255_U8, "255".from_string.as_ok);;

            // I16
            assert_eq(|_|"I16 1", -32768_I16.to_string, "-32768");;
            assert_eq(|_|"I16 2", 32767_I16.to_string, "32767");;
            assert_eq(|_|"I16 3", -32768_I16, "-32768".from_string.as_ok);;

            // U16
            assert_eq(|_|"", 0_U16.to_string, "0");;
            assert_eq(|_|"", 65535_U16.to_string, "65535");;
            assert_eq(|_|"", 65535_U16, "65535".from_string.as_ok);;

            // I32
            assert_eq(|_|"", -2147483648_I32.to_string, "-2147483648");;
            assert_eq(|_|"", 2147483647_I32.to_string, "2147483647");;
            assert_eq(|_|"", -2147483648_I32, "-2147483648".from_string.as_ok);;

            // U32
            assert_eq(|_|"", 0_U32.to_string, "0");;
            assert_eq(|_|"", 4294967295_U32.to_string, "4294967295");;
            assert_eq(|_|"", 4294967295_U32, "4294967295".from_string.as_ok);;

            // I64
            assert_eq(|_|"", -9223372036854775808_I64.to_string, "-9223372036854775808");;
            assert_eq(|_|"", 9223372036854775807_I64.to_string, "9223372036854775807");;
            assert_eq(|_|"", -9223372036854775808_I64, "-9223372036854775808".from_string.as_ok);;

            // U64
            assert_eq(|_|"", 0_U64.to_string, "0");;
            assert_eq(|_|"", 18446744073709551615_U64.to_string, "18446744073709551615");;
            assert_eq(|_|"", 18446744073709551615_U64, "18446744073709551615".from_string.as_ok);;

            // Cases from_string fails.

            let res: Result ErrMsg I64 = "Hello World!".from_string;
            assert(|_|"Case: from_string invalid format", res.is_err);;

            let res: Result ErrMsg I64 = " 42".from_string;
            assert(|_|"Case: from_string invalid format (whitespace)", res.is_err);;

            let res: Result ErrMsg I64 = "1844674407370955161518446744073709551615".from_string;
            assert(|_|"Case: from_string out of range", res.is_err);;
            
            pure()
        );
    "#;
    test_source(&source, Configuration::develop_mode());
}

/// `from_string` into each integer type reads a text naming a number the type holds, and reports a
/// text naming one outside it as out of range. A text that is not an optional sign followed by
/// decimal digits is reported as malformed, even where its digits name a number outside the type.
#[test]
pub fn test_integer_from_string_reads_only_numbers_its_type_holds() {
    let source = r#"
        module Main;

        // Reads `text` as the type of the first argument, and asserts that the answer, written as
        // text, or the error message is `expected`.
        expect : [a : FromString, a : ToString] a -> String -> String -> IO ();
        expect = |_, text, expected| (
            let read : Result ErrMsg a = text.from_string;
            let actual = if read.is_ok { read.as_ok.to_string } else { read.as_err };
            assert_eq(|_|"reading \"" + text + "\"", actual, expected)
        );

        out_of_range : String -> String;
        out_of_range = |text| "Failed to convert string to integer (out of range): " + text;

        malformed : String -> String;
        malformed = |text| "Failed to convert string to integer (invalid format): " + text;

        main : IO ();
        main = (
            // The two ends of each type, and the numbers one beyond them.
            expect(0_I8, "-128", "-128");;
            expect(0_I8, "127", "127");;
            expect(0_I8, "-129", out_of_range("-129"));;
            expect(0_I8, "128", out_of_range("128"));;
            expect(0_U8, "255", "255");;
            expect(0_U8, "256", out_of_range("256"));;
            expect(0_I16, "-32768", "-32768");;
            expect(0_I16, "32767", "32767");;
            expect(0_I16, "-32769", out_of_range("-32769"));;
            expect(0_I16, "32768", out_of_range("32768"));;
            expect(0_U16, "65535", "65535");;
            expect(0_U16, "65536", out_of_range("65536"));;
            expect(0_I32, "-2147483648", "-2147483648");;
            expect(0_I32, "2147483647", "2147483647");;
            expect(0_I32, "-2147483649", out_of_range("-2147483649"));;
            expect(0_I32, "2147483648", out_of_range("2147483648"));;
            expect(0_U32, "4294967295", "4294967295");;
            expect(0_U32, "4294967296", out_of_range("4294967296"));;
            expect(0_I64, "-9223372036854775808", "-9223372036854775808");;
            expect(0_I64, "9223372036854775807", "9223372036854775807");;
            expect(0_I64, "-9223372036854775809", out_of_range("-9223372036854775809"));;
            expect(0_I64, "9223372036854775808", out_of_range("9223372036854775808"));;
            expect(0_U64, "18446744073709551615", "18446744073709551615");;
            expect(0_U64, "18446744073709551616", out_of_range("18446744073709551616"));;
            expect(0_U64, "99999999999999999999999999", out_of_range("99999999999999999999999999"));;

            // An unsigned type holds no negative number, and holds zero whatever its sign.
            expect(0_U8, "-1", out_of_range("-1"));;
            expect(0_U64, "-1", out_of_range("-1"));;
            expect(0_U64, "-0", "0");;
            expect(0_U32, "+4294967295", "4294967295");;
            // Zero is zero whatever its sign, in a signed type as in an unsigned one.
            expect(0_I8, "-0", "0");;
            expect(0_I64, "-0", "0");;

            // Zeros before the digits do not count toward the range.
            expect(0_I8, "-000000000000000000000000128", "-128");;
            expect(0_U64, "00000000000000000000018446744073709551615", "18446744073709551615");;

            // What is not a sign followed by digits.
            expect(0_I64, "", malformed(""));;
            expect(0_I64, "-", malformed("-"));;
            expect(0_I64, "+-1", malformed("+-1"));;
            expect(0_I64, " 1", malformed(" 1"));;
            expect(0_I64, "1 ", malformed("1 "));;
            expect(0_I64, "0x10", malformed("0x10"));;
            expect(0_I64, "1.0", malformed("1.0"));;
            expect(0_I64, "あ", malformed("あ"));;
            expect(0_U8, "999x", malformed("999x"));;
            expect(0_U64, "-1x", malformed("-1x"));;

            // `:`, the byte after `9`, is not a digit, in a number the type holds and in one beyond it.
            expect(0_I64, "1:", malformed("1:"));;
            expect(0_U8, "256:", malformed("256:"));;

            pure()
        );
    "#;
    test_source(&source, Configuration::develop_mode());
}

/// Pins the decimal text `to_string` writes, against a spelling the test builds one digit at a
/// time: every number of at most four digits, and every power of ten an `I64` reaches with the
/// numbers either side of it, and the negative of each, which carries a sign.
#[test]
pub fn test_integer_to_string_writes_the_decimal_digits() {
    let source = r#"
        module Main;

        // The character a digit below ten is written with.
        digit : I64 -> String;
        digit = |d| "0123456789".get_sub(d, d + 1);

        // The decimal text of a number that is not negative, one digit at a time.
        decimal : I64 -> String;
        decimal = |v| if v < 10 { digit(v) } else { decimal(v / 10) + digit(v % 10) };

        // Whether `to_string` writes a number as the digits it is spelled with, behind the sign
        // where it has one.
        is_written_rightly : I64 -> Bool;
        is_written_rightly = |v| (
            if v < 0 { v.to_string == "-" + decimal(0 - v) };
            v.to_string == decimal(v)
        );

        // The first number found written wrongly: `wrong` where it already holds one, and `v`
        // where `v` or its negative is written wrongly.
        keep_wrong : I64 -> Option I64 -> Option I64;
        keep_wrong = |v, wrong| (
            if wrong.is_some { wrong };
            if is_written_rightly(v) && is_written_rightly(0 - v) { wrong };
            some(v)
        );

        // The number to name in the message, or `"none"` where every number was written rightly.
        name : Option I64 -> String;
        name = |wrong| match wrong { none() => "none", some(v) => v.to_string };

        main : IO ();
        main = (
            // Every number of at most four digits: each of the hundred pairs of digits is written
            // both at the end of a number and before another pair.
            let wrong = Iterator::range(0, 10000).fold(none(), keep_wrong);
            assert_eq(|_|"the number below ten thousand written wrongly", wrong.name, "none");;

            // Each power of ten an `I64` reaches, and the numbers either side of it, where the
            // count of digits a number takes changes.
            let wrong = Iterator::range(0, 19).fold(none(), |exponent, wrong|
                let power = Iterator::range(0, exponent).fold(1, |_, p| p * 10);
                [power - 1, power, power + 1].to_iter.fold(wrong, keep_wrong)
            );
            assert_eq(|_|"the power of ten written wrongly", wrong.name, "none");;

            pure()
        );
    "#;
    test_source(&source, Configuration::develop_mode());
}

/// Verifies that a cast between integral types truncates or extends the value the way Rust's
/// `as` does, over a random value for each ordered pair of the eight types.
#[test]
pub fn test99() {
    let mut rng = thread_rng();
    let mut cases: Vec<String> = vec![];
    let tys = &[
        I8_NAME, U8_NAME, I16_NAME, U16_NAME, I32_NAME, U32_NAME, I64_NAME, U64_NAME,
    ];
    /// Casts `num` to the integral type named `ty`, one of the eight type names, with Rust's `as`,
    /// and widens the result back to `i128`.
    fn cast(num: i128, ty: &str) -> i128 {
        match ty {
            I8_NAME => (num as i8) as i128,
            U8_NAME => (num as u8) as i128,
            I16_NAME => (num as i16) as i128,
            U16_NAME => (num as u16) as i128,
            I32_NAME => (num as i32) as i128,
            U32_NAME => (num as u32) as i128,
            I64_NAME => (num as i64) as i128,
            U64_NAME => (num as u64) as i128,
            _ => {
                unreachable!()
            }
        }
    }
    for ty1 in tys {
        for ty2 in tys {
            let num = rng.gen::<i128>();
            let num1 = cast(num, ty1);
            let num2 = cast(num1, ty2);
            let lhs = format!("{}_{}.to_{}", num1, ty1, ty2);
            let rhs = format!("{}_{}", num2, ty2);
            let msg = format!(
                r#""{} != {}, lhs=" + {}.to_string + ", rhs=" + {}.to_string"#,
                lhs, rhs, lhs, rhs
            );
            let case = format!("assert_eq(|_|{}, {}, {});;", msg, lhs, rhs);
            cases.push(case);
        }
    }
    let source = format!(
        r#"
            module Main;     
            main : IO ();
            main = (
                {}
                pure()
            );
        "#,
        cases.join("\n")
    );
    test_source(&source, Configuration::develop_mode());
}

/// Verifies that casting an `F32` or an `F64` to each integral type truncates toward zero, a
/// negative value into the signed types and a positive one into the unsigned types.
#[test]
pub fn test99_5() {
    let source = r#"
        module Main; 
        main : IO ();
        main = (
            assert_eq(|_|"", -3.14_F32.i8, -3_I8);;
            assert_eq(|_|"", 3.14_F32.u8, 3_U8);;
            assert_eq(|_|"", -3.14_F32.i16, -3_I16);;
            assert_eq(|_|"", 3.14_F32.u16, 3_U16);;
            assert_eq(|_|"", -3.14_F32.i32, -3_I32);;
            assert_eq(|_|"", 3.14_F32.u32, 3_U32);;
            assert_eq(|_|"", -3.14_F32.i64, -3_I64);;
            assert_eq(|_|"", 3.14_F32.u64, 3_U64);;

            assert_eq(|_|"", -3.14_F64.i8, -3_I8);;
            assert_eq(|_|"", 3.14_F64.u8, 3_U8);;
            assert_eq(|_|"", -3.14_F64.i16, -3_I16);;
            assert_eq(|_|"", 3.14_F64.u16, 3_U16);;
            assert_eq(|_|"", -3.14_F64.i32, -3_I32);;
            assert_eq(|_|"", 3.14_F64.u32, 3_U32);;
            assert_eq(|_|"", -3.14_F64.i64, -3_I64);;
            assert_eq(|_|"", 3.14_F64.u64, 3_U64);;

            pure()
        );
    "#;
    test_source(&source, Configuration::develop_mode());
}

/// Verifies that casting each integral type to `F32` and to `F64` gives the float of the same
/// value, a negative one from the signed types and a positive one from the unsigned types.
#[test]
pub fn test99_51() {
    let source = r#"
        module Main; 
        main : IO ();
        main = (
            assert_eq(|_|"", -123_I8.f32, -123.0_F32);;
            assert_eq(|_|"", 123_U8.f32, 123.0_F32);;
            assert_eq(|_|"", -123_I16.f32, -123.0_F32);;
            assert_eq(|_|"", 123_U16.f32, 123.0_F32);;
            assert_eq(|_|"", -123_I32.f32, -123.0_F32);;
            assert_eq(|_|"", 123_U32.f32, 123.0_F32);;
            assert_eq(|_|"", -123_I64.f32, -123.0_F32);;
            assert_eq(|_|"", 123_U64.f32, 123.0_F32);;

            assert_eq(|_|"", -123_I8.f64, -123.0);;
            assert_eq(|_|"", 123_U8.f64, 123.0);;
            assert_eq(|_|"", -123_I16.f64, -123.0);;
            assert_eq(|_|"", 123_U16.f64, 123.0);;
            assert_eq(|_|"", -123_I32.f64, -123.0);;
            assert_eq(|_|"", 123_U32.f64, 123.0);;
            assert_eq(|_|"", -123_I64.f64, -123.0);;
            assert_eq(|_|"", 123_U64.f64, 123.0);;

            pure()
        );
    "#;
    test_source(&source, Configuration::develop_mode());
}

/// Verifies the byte values of the character literals `'A'`, `'0'`, `'\n'` and `'\x7f'`.
#[test]
pub fn test100() {
    let source = r#"
        module Main; 
        main : IO ();
        main = (
            assert_eq(|_|"case 1", 'A', 65_U8);;
            assert_eq(|_|"case 2", '0', 48_U8);;
            assert_eq(|_|"case 3", '\n', 10_U8);;
            assert_eq(|_|"case 4", '\x7f', 127_U8);;
            pure()
        );
    "#;
    test_source(&source, Configuration::develop_mode());
}

/// Verifies `Array::is_empty`, `get_first` and `get_last` on an array of closures: an empty
/// array gives `none()` for both getters, and a one-element array gives its element for both.
#[test]
pub fn test101() {
    let source = r#"
        module Main; 
        main : IO ();
        main = (
            let cap = 42;
            let arr: Array (() -> I64) = [];
            assert_eq(|_|"case 1", arr.is_empty, true);;
            assert_eq(|_|"case 2", arr.get_first.is_none, true);;
            assert_eq(|_|"case 3", arr.get_last.is_none, true);;

            let cap = 42;
            let arr: Array (() -> I64) = [|_|cap];
            assert_eq(|_|"case 4", arr.is_empty, false);;
            assert_eq(|_|"case 5", arr.get_first.as_some $ (), 42);;
            assert_eq(|_|"case 6", arr.get_last.as_some $ (), 42);;

            pure()
        );
    "#;
    test_source(&source, Configuration::develop_mode());
}

/// Verifies that `Iterator::get_first` yields the first element and `Iterator::get_tail` the
/// rest, and that both give `none()` on an empty iterator.
#[test]
pub fn test_iterator_get_first_get_tail() {
    let source = r#"
        module Main; 
        main : IO ();

        main = (
            let iter = [1,2,3,4].to_iter;
            assert_eq(|_|"case 1", iter.get_first, some(1));;
            assert(|_|"case 2", iter.get_tail.as_some.is_equal([2, 3, 4].to_iter));;

            let iter = ([] : Array I64).to_iter;
            assert_eq(|_|"case 2", iter.get_first, none());;
            assert(|_|"case 3", iter.get_tail.is_none);;

            pure()
        );
    "#;
    test_source(&source, Configuration::develop_mode());
}

/// Verifies that `Iterator::get_last` yields the last element of a longer or a one-element
/// iterator, and `none()` on an empty one.
#[test]
pub fn test_iterator_get_last() {
    let source = r#"
        module Main; 
        main : IO ();

        main = (
            let iter = [1,2,3,4].to_iter;
            assert_eq(|_|"case 1", iter.get_last, some(4));;

            let iter = [42].to_iter;
            assert_eq(|_|"case 2", iter.get_last, some(42));;

            let iter = ([] : Array I64).to_iter;
            assert_eq(|_|"case 3", iter.get_last, none());;

            pure()
        );
    "#;
    test_source(&source, Configuration::develop_mode());
}

/// Verifies that `Iterator::take_while` stops before the first element that fails the
/// predicate, keeps every element when none fails, and yields nothing when the first element
/// fails or the input is empty.
#[test]
pub fn test_iterator_take_while() {
    // take_while : (a -> Bool) -> Iterator a -> Iterator a;
    let source = r#"
        module Main; 
        main : IO ();

        main = (
            let iter = Iterator::from_array([1,2,3,4,5,6,7,8,9,10]);
            let iter = iter.take_while(|x| x < 5);
            assert(|_|"case 1", iter.is_equal(Iterator::from_array([1,2,3,4])));;

            let iter = Iterator::from_array([1,2,3,4,5,6,7,8,9,10]);
            let iter = iter.take_while(|x| x < 100);
            assert(|_|"case 2", iter.is_equal(Iterator::from_array([1,2,3,4,5,6,7,8,9,10])));;

            let iter = Iterator::from_array([1,2,3,4,5,6,7,8,9,10]);
            let iter = iter.take_while(|x| x < 0);
            assert(|_|"case 3", iter.is_equal(Iterator::from_array([])));;

            let iter = Iterator::from_array([] : Array I64);
            let iter = iter.take_while(|x| x < 100);
            assert(|_|"case 4", iter.is_equal(Iterator::from_array([])));;

            pure()
        );
    "#;
    test_source(&source, Configuration::develop_mode());
}

/// Verifies `==`, `!=`, `<`, `>`, `<=` and `>=` on `I64` over an equal pair and an unequal
/// pair.
#[test]
pub fn test102() {
    let source = r#"
        module Main; 
        main : IO ();
        main = (
            assert_eq(|_|"case 1", 0 == 0, true);;
            assert_eq(|_|"case 2", 0 == 1, false);;
            assert_eq(|_|"case 3", 0 != 0, false);;
            assert_eq(|_|"case 4", 0 != 1, true);;

            assert_eq(|_|"case 5", 0 < 0, false);;
            assert_eq(|_|"case 6", 0 > 0, false);;
            assert_eq(|_|"case 7", 0 < 1, true);;
            assert_eq(|_|"case 8", 0 > 1, false);;

            assert_eq(|_|"case 9", 0 <= 0, true);;
            assert_eq(|_|"case 10", 0 >= 0, true);;
            assert_eq(|_|"case 11", 0 <= 1, true);;
            assert_eq(|_|"case 12", 0 >= 1, false);;
            pure()
        );
    "#;
    test_source(&source, Configuration::develop_mode());
}

/// Verifies `==` on `Bool` over all four pairs of values.
#[test]
pub fn test103() {
    let source = r#"
        module Main; 
        main : IO ();
        main = (
            assert_eq(|_|"case 1", false == false, true);;
            assert_eq(|_|"case 2", false == true, false);;
            assert_eq(|_|"case 3", true == false, false);;
            assert_eq(|_|"case 4", true == true, true);;

            pure()
        );
    "#;
    test_source(&source, Configuration::develop_mode());
}

/// Verifies that `to_string` writes `true` as `"true"` and `false` as `"false"`.
#[test]
pub fn test_bool_tostring() {
    let source = r#"
        module Main; 
        main : IO ();
        main = (
            assert_eq(|_|"case 1", true.to_string, "true");;
            assert_eq(|_|"case 2", false.to_string, "false");;

            pure()
        );
    "#;
    test_source(&source, Configuration::develop_mode());
}

/// Verifies `String::is_empty`, `get_first_byte` and `get_last_byte` on the empty string, where
/// both getters give `none()`, and on a three-byte string.
#[test]
pub fn test105() {
    let source = r#"
        module Main; 
        main : IO ();
        main = (
            assert_eq(|_|"case 1", "".is_empty, true);;
            assert_eq(|_|"case 2", "".get_first_byte.is_none, true);;
            assert_eq(|_|"case 3", "".get_last_byte.is_none, true);;
            assert_eq(|_|"case 4", "abc".is_empty, false);;
            assert_eq(|_|"case 5", "abc".get_first_byte.as_some, 'a');;
            assert_eq(|_|"case 6", "abc".get_last_byte.as_some, 'c');;

            pure()
        );
    "#;
    test_source(&source, Configuration::develop_mode());
}

/// Verifies `==` on `Option I64`: two `none()`s are equal, `none()` differs from a `some`, and
/// two `some`s compare by the values they hold.
#[test]
pub fn test106() {
    let source = r#"
        module Main; 
        main : IO ();
        main = (
            let lhs: Option I64 = Option::none();
            let rhs: Option I64 = Option::none();
            assert(|_|"case 1", lhs == rhs);;

            let lhs: Option I64 = Option::none();
            let rhs: Option I64 = Option::some(42);
            assert(|_|"case 2", lhs != rhs);;

            let lhs: Option I64 = Option::some(84);
            let rhs: Option I64 = Option::some(42);
            assert(|_|"case 3", lhs != rhs);;

            let lhs: Option I64 = Option::some(42);
            let rhs: Option I64 = Option::some(42);
            assert(|_|"case 4", lhs == rhs);;

            pure()
        );
    "#;
    test_source(&source, Configuration::develop_mode());
}

/// Verifies that `String::pop_back_byte` removes the last byte and leaves the empty string
/// empty, that `strip_last_bytes` removes only the trailing run of bytes the predicate accepts,
/// and that `strip_last_newlines` removes a trailing `\n\r`.
#[test]
pub fn test107() {
    let source = r#"
        module Main; 
        main : IO ();
        main = (
            assert_eq(|_|"case 1", "".pop_back_byte, "");;
            assert_eq(|_|"case 2", "a".pop_back_byte, "");;

            assert_eq(|_|"case 3", "".strip_last_bytes(|c|c == 'x'), "");;
            assert_eq(|_|"case 4", "abc".strip_last_bytes(|_|true), "");;
            assert_eq(|_|"case 5", "".strip_last_bytes(|_|true), "");;
            assert_eq(|_|"case 6", "x".strip_last_bytes(|c|c == 'x'), "");;
            assert_eq(|_|"case 7", "y".strip_last_bytes(|c|c == 'x'), "y");;
            assert_eq(|_|"case 8", "yx".strip_last_bytes(|c|c == 'x'), "y");;
            assert_eq(|_|"case 9", "yxz".strip_last_bytes(|c|c == 'x'), "yxz");;

            assert_eq(|_|"case 10", "abc\n\r".strip_last_newlines, "abc");;

            pure()
        );
    "#;
    test_source(&source, Configuration::develop_mode());
}

/// Verifies the `*` bind syntax in the `Option` and `Result` monads: `add_opt_int` gives
/// `none()` when either operand is `none()`, and a `sequence` written for any monad collects an
/// iterator of `ok`s into an array and stops at the first `err`.
#[test]
pub fn test109() {
    let source = r#"
        module Main; 
        add_opt_int : Option I64 -> Option I64 -> Option I64;
        add_opt_int = |lhs, rhs| pure $ *lhs + *rhs;

        sequence : [m : Monad, m : Functor, it : Iterator, Item it = m a] it -> m (Array a);
        sequence = |iter| (
            match iter.advance {
                none() => pure $ [],
                some((iter, a)) => (
                    pure $ [*a].append(*sequence(iter))
                )
            }
        );

        main : IO ();
        main = (
            let one = Option::some(1);
            let two = Option::some(2);
            let three = Option::some(3);
            let none = Option::none();

            assert_eq(|_|"case 1", add_opt_int(one, two), three);;
            assert_eq(|_|"case 2", add_opt_int(none, two), none);;
            assert_eq(|_|"case 3", add_opt_int(one, none), none);;
            assert_eq(|_|"case 4", add_opt_int(none, none), none);;

            let res0 = Result::ok(0) : Result String I64;
            let res1 = Result::ok(1);
            let res2 = Result::ok(2);
            let res3 = Result::ok(3);
            let res_iter = Iterator::from_array([res0, res1, res2, res3]).sequence;
            assert_eq(|_|"case 5", res_iter.is_ok, true);;
            assert_eq(|_|"case 6", res_iter.as_ok, [0, 1, 2, 3]);;

            let res0 = Result::ok(0) : Result String I64;
            let res1 = Result::ok(1);
            let res2 = Result::err("Error 2");
            let res3 = Result::err("Error 3");
            let res_iter = Iterator::from_array([res0, res1, res2, res3]).sequence;
            assert_eq(|_|"case 5", res_iter.is_err, true);;
            assert_eq(|_|"case 6", res_iter.as_err, "Error 2");;

            pure()
        );
    "#;
    test_source(&source, Configuration::develop_mode());
}

/// Verifies `abs`, `==`, `!=`, `+` and `*` on `F32` and `F64`, and `/` on `F32`, comparing
/// computed results within `1.0e-4`.
#[test]
pub fn test110a() {
    let source = r#"
        module Main; 
        main : IO ();
        main = (
            let x = -3.1415_F32;
            let y = 3.1415_F32;
            assert(|_|"case 1", x.abs == y);;
            assert(|_|"case 2", y.abs == y);;

            let x = -3.1415;
            let y = 3.1415;
            assert(|_|"case 3", x.abs == y);;
            assert(|_|"case 4", y.abs == y);;

            let x = 3.1415_F32;
            let y = 3.1415_F32;
            assert(|_|"case 5", x == y);;

            let x = 3.1415;
            let y = 3.1415;
            assert(|_|"case 6", x == y);;

            let x = 3.1415_F32;
            let y = 2.7183_F32;
            assert(|_|"case 7", x != y);;

            let x = 3.1415;
            let y = 2.7183;
            assert(|_|"case 8", x != y);;

            let x = 3.1415_F32;
            let y = 2.7183_F32;
            let z = 5.8598_F32;
            assert(|_|"case 9", (x + y - z).abs < 1.0e-4_F32);;

            let x = 3.1415;
            let y = 2.7183;
            let z = 5.8598;
            assert(|_|"case 10", (x + y - z).abs < 1.0e-4);;

            let x = 3.1415_F32;
            let y = 2.7183_F32;
            let z = 8.5395_F32;
            assert(|_|"case 11", (x * y - z).abs < 1.0e-4_F32);;

            let x = 3.1415;
            let y = 2.7183;
            let z = 8.5395;
            assert(|_|"case 12", (x * y - z).abs < 1.0e-4);;

            let x = 3.1415_F32;
            let y = 2.7183_F32;
            let z = 1.1557_F32;
            assert(|_|"case 13", (x / y - z).abs < 1.0e-4_F32);;

            pure()
        );
    "#;
    test_source(&source, Configuration::develop_mode());
}

/// Verifies `/` on `F64`, `>` and `>=` on both float types, casts between `F32` and `F64` and
/// between `I64` and `F64`, and that `from_string` reads the text `to_string` writes for `3.14`
/// back as `3.14`.
#[test]
pub fn test110b() {
    let source = r#"
        module Main; 
        main : IO ();
        main = (
            let x = 3.1415;
            let y = 2.7183;
            let z = 1.1557;
            assert(|_|"case 14", (x / y - z).abs < 1.0e-4);;

            let x = 3.1415_F32;
            let y = 2.7183_F32;
            assert(|_|"case 15", x > y);;

            let x = 3.1415;
            let y = 2.7183;
            assert(|_|"case 16", x > y);;

            let x = 3.1415_F32;
            let y = 3.1415_F32;
            assert(|_|"case 17", x >= y);;

            let x = 3.1415;
            let y = 3.1415;
            assert(|_|"case 18", x >= y);;

            let x = 3.1415_F32;
            let y = 3.1415_F32;
            assert(|_|"case 19.1", x.f32 == y);;

            let x = 3.1415;
            let y = 3.1415;
            assert(|_|"case 19.1", x.f64 == y);;

            let x = 3.1415_F32;
            let y = 3.1415;
            assert(|_|"case 19.3", (x.f64 - y) < 1.0e-4);;

            let x = 3.1415;
            let y = 3.1415_F32;
            assert(|_|"case 19.4", (x.f32 - y) < 1.0e-4_F32);;

            let x = 3141;
            let y = 3141.0;
            assert(|_|"case 20", x.f64 == y);;

            let x = 3141.0;
            let y = 3141;            
            assert(|_|"case 21", x.i64 == y);;

            let x = 3.14;
            let z : F64 = 3.14.to_string.from_string.as_ok;

            println(z.to_string);;

            assert_eq(|_|"case 22", 3.14, z);;

            pure()
        );
    "#;
    test_source(&source, Configuration::develop_mode());
}

/// Verifies that `f << g` applies `g` first and `f >> g` applies `f` first.
#[test]
pub fn test111() {
    let source = r#"
        module Main; 
        main : IO ();
        main = (
            let f = |x| x + 2;
            let g = |x| 3*x + 4;

            let f_g = f << g;
            let g_f = f >> g;

            assert_eq(|_|"case 1", f_g(0), 6);;
            assert_eq(|_|"case 2", g_f(0), 10);;

            pure()
        );
    "#;
    test_source(&source, Configuration::develop_mode());
}

/// Verifies that `Iterator::generate` yields nothing when the step function returns `none()` at
/// once, and otherwise yields each element the step function gives until it returns `none()`.
#[test]
pub fn test112() {
    let source = r#"
        module Main; 
        main : IO ();
        main = (
            let iter = Iterator::generate(0, |_| Option::none());
            let ans = [] : Array I64;
            assert_eq(|_|"case 1", iter.to_array, ans);;

            let iter = Iterator::generate(0, |i| if i == 3 { Option::none() } else { Option::some $ (i+1, i) });
            let ans = [0, 1, 2];
            assert_eq(|_|"case 1", iter.to_array, ans);;

            pure()
        );
    "#;
    test_source(&source, Configuration::develop_mode());
}

/// Verifies `shift_right`, which keeps the sign of a negative `I32`, `shift_left`, `bit_xor`,
/// `bit_or`, `bit_and`, and `bit_not` on `U8` and `U16`.
#[test]
pub fn test113() {
    let source = r#"
        module Main; 
        main : IO ();
        main = (
            // Shift
            let x = 10_U8.shift_right(2_U8);
            assert_eq(|_|"case 1", x, 2_U8);;

            let x = -10_I32.shift_right(2_I32);
            assert_eq(|_|"case 1", x, -3_I32);;

            let x = 10_U8.shift_left(2_U8);
            assert_eq(|_|"case 1", x, 40_U8);;

            // Xor, Or, And
            let x = 10.bit_xor(12);
            assert_eq(|_|"case 1", x, 6);;

            let x = 10.bit_or(12);
            assert_eq(|_|"case 1", x, 14);;

            let x = 10.bit_and(12);
            assert_eq(|_|"case 1", x, 8);;

            // Not
            let x = 0b01000100_U8.bit_not;
            assert_eq(|_|"case 1", x, 0b10111011_U8);;

            let x = 0b1000000000000000_U16.bit_not;
            assert_eq(|_|"case 1", x, 0b0111111111111111_U16);;

            pure()
        );
    "#;
    test_source(&source, Configuration::develop_mode());
}

/// Verifies that `Array::find_by` returns the element satisfying the predicate, and `none()`
/// when no element does.
#[test]
pub fn test114() {
    let source = r#"
        module Main; 
        main : IO ();
        main = (
            let arr = [0,1,2,3];

            let res = arr.find_by(|x| x % 5 == 2);
            assert_eq(|_|"case 1", res, Option::some(2));;

            let res = arr.find_by(|x| x % 5 == 4);
            assert_eq(|_|"case 1", res, Option::none());;

            pure()
        );
    "#;
    test_source(&source, Configuration::develop_mode());
}

/// Verifies that a `Std::FFI::Destructor` calls its destructor function exactly once when the
/// program drops it, counted by C wrappers around `malloc` and `free`.
#[test]
pub fn test_destructor() {
    let source = r#"
module Main;

main : IO ();
main = (
    let ptr = *FFI_CALL_IO[Ptr mymalloc()];
    let dtor = *Destructor::make(ptr, |ptr| FFI_CALL_IO[() myfree(Ptr), ptr];; nullptr.pure);
    eval dtor;
    FFI_CALL_IO[() check(CInt, CInt), 1.c_int, 1.c_int];;
    pure()
);
    "#;

    let c_source = r#"
#include <stdio.h>
#include <stdlib.h>

int malloc_called = 0;
int free_called = 0;

void *mymalloc()
{
    malloc_called++;
    return malloc(100);
}

void myfree(void *p)
{
    free_called++;
    free(p);
}

void check(int expect_malloc, int expect_free)
{
    if (malloc_called != expect_malloc)
    {
        printf("Expected malloc calls: %d, Actual: %d\n", expect_malloc, malloc_called);
        exit(1);
    }
    if (free_called != expect_free)
    {
        printf("Expected free calls: %d, Actual: %d\n", expect_free, free_called);
        exit(1);
    }
}
    "#;

    test_source_with_c(&source, &c_source, function_name!());
}

/// Verifies that a `Std::FFI::Destructor` reached only through a container runs its destructor
/// function exactly once, where the container is an array, a boxed struct, an unboxed struct, a
/// union, or a closure that captures it. Releasing the container is what releases the
/// `Destructor`.
#[test]
pub fn test_destructor_reached_through_a_container_runs_once() {
    let source = r#"
module Main;

// A resource that reports its own release.
make_resource : I64 -> IO (Destructor I64);
make_resource = |tag| Destructor::make(tag, |tag|
    FFI_CALL_IO[() note_released()];;
    pure $ tag
);

type Holder = box struct { held : Destructor I64 };
type Pair = unbox struct { left : Destructor I64, right : I64 };

main : IO ();
main = (
    // Held as an array element.
    let a = *make_resource(0);
    eval [a];

    // Held as the field of a boxed struct.
    let b = *make_resource(1);
    eval Holder { held : b };

    // Held as the field of an unboxed struct.
    let c = *make_resource(2);
    eval Pair { left : c, right : 2 };

    // Held as the payload of a union.
    let d = *make_resource(3);
    eval (Option::some(d) : Option (Destructor I64));

    // Held among a closure's captured values.
    let e = *make_resource(4);
    eval (|x| e.borrow(|tag| tag + x));

    FFI_CALL_IO[() check(CInt), 5.c_int];;
    pure()
);
    "#;

    let c_source = r#"
#include <stdio.h>
#include <stdlib.h>

int released = 0;

void note_released()
{
    released++;
}

// Aborts unless every container released the resource it held exactly once.
void check(int expected)
{
    if (released != expected)
    {
        printf("Expected releases: %d, Actual: %d\n", expected, released);
        exit(1);
    }
}
    "#;

    test_source_with_c(&source, &c_source, function_name!());
}

/// Verifies that the destructor function of a `Std::FFI::Destructor` receives the resource with
/// nobody else holding it. The documentation of `Std::FFI::Destructor` guarantees this ("it is
/// guaranteed that `dtor` receives a unique value"), and code that edits a resource such as an
/// `Array Ptr` in place relies on it.
#[test]
pub fn test_destructor_function_receives_a_unique_resource() {
    let source = r#"
module Main;

main : IO ();
main = (
    // A boxed value built from a literal is a global, and a global is never uniquely owned, so the
    // resource is built from the program's own arguments.
    let args = *get_args;
    let resource = Box::make(args.@(0).@size);
    let dtor = *Destructor::make(resource, |resource|
        let (unique, resource) = resource.unsafe_is_unique;
        if !unique { undefined("the destructor function should receive a unique resource") };
        FFI_CALL_IO[() note_destructor_ran()];;
        pure $ resource
    );
    eval dtor;
    FFI_CALL_IO[() check(CInt), 1.c_int];;
    pure()
);
    "#;

    let c_source = r#"
#include <stdio.h>
#include <stdlib.h>

int destructor_runs = 0;

void note_destructor_ran()
{
    destructor_runs++;
}

// Aborts unless the destructor function ran the expected number of times, so that a check made
// inside it counts only where the run happened.
void check(int expected)
{
    if (destructor_runs != expected)
    {
        printf("Expected destructor runs: %d, Actual: %d\n", expected, destructor_runs);
        exit(1);
    }
}
    "#;

    test_source_with_c(&source, &c_source, function_name!());
}

/// Destroying a `Std::FFI::Destructor` destroys the resource its destructor function returns, as
/// well as the one that function was given. Its documentation describes destruction as updating the
/// value field with the destructor function and then destroying what the field then holds, which is
/// why the destructor function returns a value at all.
#[test]
pub fn test_destructor_destroys_the_resource_its_function_returns() {
    let source = r#"
module Main;

// A resource that reports its own release under the tag it carries.
make_resource : I64 -> IO (Destructor I64);
make_resource = |tag| Destructor::make(tag, |tag|
    FFI_CALL_IO[() note_released(CInt), tag.c_int];;
    pure $ tag
);

main : IO ();
main = (
    // The outer value holds one resource and its destructor function hands back another, so
    // destroying the outer value destroys both: the one it held, released where the function drops
    // it, and the one the function returned, released with the field it was left in.
    let held = *make_resource(1);
    let outer = *Destructor::make(held, |held|
        eval held;
        make_resource(2)
    );
    eval outer;
    FFI_CALL_IO[() check(CInt, CInt), 1.c_int, 1.c_int];;
    pure()
);
    "#;

    let c_source = r#"
#include <stdio.h>
#include <stdlib.h>

int released_held = 0;
int released_returned = 0;

void note_released(int tag)
{
    if (tag == 1) { released_held++; }
    if (tag == 2) { released_returned++; }
}

// Aborts unless each resource was released the expected number of times.
void check(int expect_held, int expect_returned)
{
    if (released_held != expect_held)
    {
        printf("Expected releases of the resource held: %d, Actual: %d\n", expect_held, released_held);
        exit(1);
    }
    if (released_returned != expect_returned)
    {
        printf("Expected releases of the resource returned: %d, Actual: %d\n", expect_returned, released_returned);
        exit(1);
    }
}
    "#;

    test_source_with_c(&source, &c_source, function_name!());
}

/// Verifies that `String::_unsafe_from_c_str` ends the string at the first NUL byte of the
/// array, so the string holds the three bytes before it.
#[test]
pub fn test117() {
    let source = r#"
        module Main; 
        main : IO ();
        main = (
            let str = String::_unsafe_from_c_str([65_U8, 66_U8, 67_U8, 0_U8, 0_U8]);
            assert_eq(|_|"case 1", str, "ABC");;
            assert_eq(|_|"case 2", str.@size, 3);;
            pure()
        );
    "#;
    test_source(&source, Configuration::develop_mode());
}

/// Verifies that `fold_m` passes the accumulator through ten steps of an `IO` action that
/// prints each partial sum; the test passes when the program runs to the end.
#[test]
pub fn test118() {
    let source = r#"
        module Main; 
        main : IO ();
        main = (
            count_up(0).take(10).fold_m(0, |i, sum| (
                let new_sum = sum + i;
                print("Sum upto " + sum.to_string + " is " + new_sum.to_string + ". ");;
                pure $ new_sum
            ));;
            println("");;
            pure()
        );
    "#;
    test_source(&source, Configuration::develop_mode());
}

/// Verifies that two namespaces can each declare a struct and a union with the same names, and
/// that a struct literal and a struct pattern qualified by a namespace refer to that
/// namespace's struct.
#[test]
pub fn test119() {
    let source = r#"
        module Main; 
        namespace A {
            type S = box struct { data : () };
            type U = union { data : () };
        }

        namespace B {
            type S = box struct { data : () };
            type U = union { data : () };
        }

        main : IO ();
        main = (
            let s = A::S { data : () };
            let A::S { data : _ } = s;
            let s = B::S { data : () };
            let B::S { data : _ } = s;
            pure()
        );
    "#;
    test_source(&source, Configuration::develop_mode());
}

/// Verifies that `PunchedArray::_unsafe_punch_bounds_unchecked` takes an element out of a
/// two-element array of boxed values, and that `PunchedArray::_unsafe_plug_bounds_unchecked`
/// puts back the same element, the other element of the array, or a new value. Each case runs
/// with distinct elements and with one value shared by both elements, and the punched array is
/// also dropped without being plugged.
#[test]
pub fn test_punched_array_0() {
    let source = r#"
        module Main; 

        type MyBox = box struct { x : I64 };

        main : IO ();
        main = (
            // Case 1-1: Punch an array of two boxed values and release parray.
            let arr = [MyBox { x : 5 }, MyBox { x : 7 }];
            let (parr, five) = arr._unsafe_punch_bounds_unchecked(0);
            assert_eq(|_|"case 1-1", five.@x, 5);;

            // Case 1-2: Punch an array of two boxed values and plug-in the same element.
            let arr = [MyBox { x : 5 }, MyBox { x : 7 }];
            let (parr, five) = arr._unsafe_punch_bounds_unchecked(0);
            assert_eq(|_|"case 1-2-a", five.@x, 5);;
            let arr = parr._unsafe_plug_bounds_unchecked(five);
            assert_eq(|_|"case 1-2-b", arr.@(0).@x + arr.@(1).@x, 5 + 7);;

            // Case 1-3: Punch an array of two boxed values and plug-in the other element.
            let seven = MyBox { x : 7 };
            let arr = [MyBox { x : 5 }, seven];
            let (parr, five) = arr._unsafe_punch_bounds_unchecked(0);
            assert_eq(|_|"case 1-3-a", five.@x, 5);;
            let arr = parr._unsafe_plug_bounds_unchecked(seven);
            assert_eq(|_|"case 1-3-b", arr.@(0).@x + arr.@(1).@x, 7 + 7);;

            // Case 1-4: Punch an array of two boxed values and plug-in another value.
            let arr = [MyBox { x : 5 }, MyBox { x : 7 }];
            let (parr, five) = arr._unsafe_punch_bounds_unchecked(0);
            assert_eq(|_|"case 1-3-a", five.@x, 5);;
            let arr = parr._unsafe_plug_bounds_unchecked(MyBox { x : 11 });
            assert_eq(|_|"case 1-3-b", arr.@(0).@x + arr.@(1).@x, 7 + 11);;

            // Case 2-1: Punch an array of two shared boxed values and release parray.
            let five = MyBox { x : 5 };
            let arr = [five, five];
            let (parr, five) = arr._unsafe_punch_bounds_unchecked(0);
            assert_eq(|_|"case 2-1", five.@x, 5);;

            // Case 2-2: Punch an array of two shared boxed values and plug-in the same element.
            let five = MyBox { x : 5 };
            let arr = [five, five];
            let (parr, five) = arr._unsafe_punch_bounds_unchecked(0);
            assert_eq(|_|"case 2-2-a", five.@x, 5);;
            let arr = parr._unsafe_plug_bounds_unchecked(five);
            assert_eq(|_|"case 2-2-b", arr.@(0).@x + arr.@(1).@x, 5 + 5);;

            // Case 2-3: Punch an array of two shared boxed values and plug-in the value again.
            let five = MyBox { x : 5 };
            let arr = [five, five];
            let (parr, five1) = arr._unsafe_punch_bounds_unchecked(0);
            assert_eq(|_|"case 2-3-a", five1.@x, 5);;
            let arr = parr._unsafe_plug_bounds_unchecked(five);
            assert_eq(|_|"case 1-3-b", arr.@(0).@x + arr.@(1).@x, 5 + 5);;

            // Case 2-4: Punch an array of two shared boxed values and plug-in another value.
            let five = MyBox { x : 5 };
            let arr = [five, five];
            let (parr, five) = arr._unsafe_punch_bounds_unchecked(0);
            assert_eq(|_|"case 2-3-a", five.@x, 5);;
            let arr = parr._unsafe_plug_bounds_unchecked(MyBox { x : 7 });
            assert_eq(|_|"case 1-3-b", arr.@(0).@x + arr.@(1).@x, 7 + 5);;

            pure()
        );
    "#;
    test_source(&source, Configuration::develop_mode());
}

/// Verifies punching and plugging with `PunchedArray::_unsafe_punch_bounds_unchecked` and
/// `PunchedArray::_unsafe_plug_bounds_unchecked` on a one-element array of boxed values and on
/// an array of `I64`, and dropping the punched array without plugging it.
#[test]
pub fn test_punched_array_1() {
    let source = r#"
        module Main; 

        type MyBox = box struct { x : I64 };

        main : IO ();
        main = (
            // Case 3-1: Punch an array of one boxed values and release parray.
            let arr = [MyBox { x : 5 }];
            let (parr, five) = arr._unsafe_punch_bounds_unchecked(0);
            assert_eq(|_|"case 3-1", five.@x, 5);;

            // Case 3-2: Punch an array of two boxed values and plug-in the same element.
            let arr = [MyBox { x : 5 }];
            let (parr, five) = arr._unsafe_punch_bounds_unchecked(0);
            assert_eq(|_|"case 3-2-a", five.@x, 5);;
            let arr = parr._unsafe_plug_bounds_unchecked(five);
            assert_eq(|_|"case 3-2-b", arr.@(0).@x, 5);;

            // Case 4-1: Punch an array of two unboxed values and release parray.
            let arr = [5, 7];
            let (parr, five) = arr._unsafe_punch_bounds_unchecked(0);
            assert_eq(|_|"case 1-1", five, 5);;

            // Case 4-2: Punch an array of two boxed values and plug-in a value.
            let arr = [5, 7];
            let (parr, five) = arr._unsafe_punch_bounds_unchecked(0);
            assert_eq(|_|"case 4-2-a", five, 5);;
            let arr = parr._unsafe_plug_bounds_unchecked(13);
            assert_eq(|_|"case 4-2-b", arr.@(0) + arr.@(1), 13 + 7);;

            pure()
        );
    "#;
    test_source(&source, Configuration::develop_mode());
}

/// Verifies `Array::act` with an action that returns a pair: `act` returns the action's result
/// with the array whose element was replaced. When the array and the element are both unique,
/// the action receives a unique element; when either is shared, the array or element the caller
/// goes on holding is left as it was.
#[test]
pub fn test_array_act_0() {
    let source = MAIN_MODULE_WITH_ARRAY_ASSERT_UNIQUE.to_string()
        + r#"
        
        main : IO ();
        main = (
            pure();; // To make the `arr` defined below not global and therefore unique.

            // If the array and the element is both unique, the action should receive an unique value.
            // An array literal of numbers is a constant the whole program shares, so the element is built at run time.
            let arr = [Array::from_map(3, |i| i + 1), [4,5,6]];
            let arr = arr.act(0, |arr| let arr = arr.assert_unique(|_|"the array is not unique!"); (arr.to_iter.sum, []));
            assert_eq(|_|"case 1", arr, (6, [[], [4,5,6]]));;

            // Case where the array is shared.
            let arr = [[1,2,3], [4,5,6]];
            let arr1 = arr.act(0, |arr| (arr.to_iter.sum, []));
            assert_eq(|_|"case 2", arr1, (6, [[], [4,5,6]]));;
            assert_eq(|_|"case 3", arr, [[1,2,3], [4,5,6]]);;

            // Case where the element is shared.
            let elem = [1,2,3];
            let arr = [elem, [4,5,6]];
            let arr = arr.act(0, |arr| (arr.to_iter.sum, []));
            assert_eq(|_|"case 4", arr, (6, [[], [4,5,6]]));;
            assert_eq(|_|"case 5", elem, [1,2,3]);;

            // Case where the array and the element is both shared.
            let elem = [1,2,3];
            let arr = [elem, [4,5,6]];
            let arr1 = arr.act(0, |arr| (arr.to_iter.sum, []));
            assert_eq(|_|"case 6", arr1, (6, [[], [4,5,6]]));;
            assert_eq(|_|"case 7", arr, [[1,2,3], [4,5,6]]);;
            assert_eq(|_|"case 8", elem, [1,2,3]);;

            pure()
        );
    "#;
    test_source(&source, Configuration::develop_mode());
}

/// Verifies `Array::act` in the `Option` functor on a unique array of boxed values: when the
/// action returns `some`, the result holds the new element beside the untouched one, and the
/// action receives a unique element; when the action returns `none()`, so does `act`.
#[test]
pub fn test_array_act_1() {
    let source = r#"
        module Main; 
        
        type MyBox = box struct { x : I64 };

        main : IO ();
        main = (
            let act0: MyBox -> Option MyBox = |v| (
                if v.@x == 0 { Option::some $ v.assert_unique(|_|"not unique!").mod_x(add(5)) } else { Option::none() }
            );
            let act01: MyBox -> Option MyBox = |v| (
                if v.@x == 0 { Option::some $ v.mod_x(add(5)) } else { Option::none() }
            );
            let act1: MyBox -> Option MyBox = |v| (
                if v.@x == 0 { Option::some $ MyBox { x : 5 } } else { Option::none() }
            );

            // Case 0-0-0-0: Box element, unique array, act0 succeeds.
            let case = "0-0-0-0";
            let arr = [MyBox { x : 0 }, MyBox { x : 3 }];
            let opt_arr = arr.act(0, act0);
            assert(|_|"Case " + case + "-a", opt_arr.is_some);;
            assert_eq(|_|"Case " + case + "-b", opt_arr.as_some.@size, 2);;
            assert_eq(|_|"Case " + case + "-c", opt_arr.as_some.@(0).@x, 5);;
            assert_eq(|_|"Case " + case + "-d", opt_arr.as_some.@(1).@x, 3);;

            // Case 0-0-0-1: Box element, unique array, act0 fails.
            let case = "0-0-0-1";
            let arr = [MyBox { x : 1 }, MyBox { x : 3 }];
            let opt_arr = arr.act(0, act0);
            assert(|_|"Case " + case + "-a", opt_arr.is_none);;

            // Case 0-0-1-0: Box element, unique array, act1 succeeds.
            let case = "0-0-1-0";
            let arr = [MyBox { x : 0 }, MyBox { x : 3 }];
            let opt_arr = arr.act(0, act1);
            assert(|_|"Case " + case + "-a", opt_arr.is_some);;
            assert_eq(|_|"Case " + case + "-b", opt_arr.as_some.@size, 2);;
            assert_eq(|_|"Case " + case + "-c", opt_arr.as_some.@(0).@x, 5);;
            assert_eq(|_|"Case " + case + "-d", opt_arr.as_some.@(1).@x, 3);;

            // Case 0-0-1-1: Box element, unique array, act1 fails.
            let case = "0-0-1-1";
            let arr = [MyBox { x : 1 }, MyBox { x : 3 }];
            let opt_arr = arr.act(0, act1);
            assert(|_|"Case " + case + "-a", opt_arr.is_none);;

            pure()
        );
    "#;
    test_source(&source, Configuration::develop_mode());
}

/// Verifies `Array::act` in the `Option` functor on an array of boxed values that the caller
/// goes on holding: an action returning `some` gives an array with the element replaced, one
/// returning `none()` makes `act` return `none()`, and the caller's array is left as it was
/// either way.
#[test]
pub fn test_array_act_2() {
    let source = r#"
        module Main; 
        
        type MyBox = box struct { x : I64 };

        main : IO ();
        main = (
            let act0: MyBox -> Option MyBox = |v| (
                if v.@x == 0 { Option::some $ v.assert_unique(|_|"not unique!").mod_x(add(5)) } else { Option::none() }
            );
            let act01: MyBox -> Option MyBox = |v| (
                if v.@x == 0 { Option::some $ v.mod_x(add(5)) } else { Option::none() }
            );
            let act1: MyBox -> Option MyBox = |v| (
                if v.@x == 0 { Option::some $ MyBox { x : 5 } } else { Option::none() }
            );

            // Case 0-1-0-0: Box element, shared array, act01 succeeds.
            let case = "0-1-0-0";
            let arr = [MyBox { x : 0 }, MyBox { x : 3 }];
            let opt_arr = arr.act(0, act01);
            assert(|_|"Case " + case + "-a", opt_arr.is_some);;
            assert_eq(|_|"Case " + case + "-b", opt_arr.as_some.@size, 2);;
            assert_eq(|_|"Case " + case + "-c", opt_arr.as_some.@(0).@x, 5);;
            assert_eq(|_|"Case " + case + "-d", opt_arr.as_some.@(1).@x, 3);;
            assert_eq(|_|"Case " + case + "-e", arr.@(0).@x + arr.@(1).@x, 3);;

            // Case 0-1-0-1: Box element, shared array, act0 fails.
            let case = "0-1-0-1";
            let arr = [MyBox { x : 1 }, MyBox { x : 3 }];
            let opt_arr = arr.act(0, act0);
            assert(|_|"Case " + case + "-a", opt_arr.is_none);;
            assert_eq(|_|"Case " + case + "-e", arr.@(0).@x + arr.@(1).@x, 4);;

            // Case 0-1-1-0: Box element, shared array, act1 succeeds.
            let case = "0-1-1-0";
            let arr = [MyBox { x : 0 }, MyBox { x : 3 }];
            let opt_arr = arr.act(0, act1);
            assert(|_|"Case " + case + "-a", opt_arr.is_some);;
            assert_eq(|_|"Case " + case + "-b", opt_arr.as_some.@size, 2);;
            assert_eq(|_|"Case " + case + "-c", opt_arr.as_some.@(0).@x, 5);;
            assert_eq(|_|"Case " + case + "-d", opt_arr.as_some.@(1).@x, 3);;
            assert_eq(|_|"Case " + case + "-e", arr.@(0).@x + arr.@(1).@x, 3);;

            // Case 0-1-1-1: Box element, shared array, act1 fails.
            let case = "0-1-1-1";
            let arr = [MyBox { x : 1 }, MyBox { x : 3 }];
            let opt_arr = arr.act(0, act1);
            assert(|_|"Case " + case + "-a", opt_arr.is_none);;
            assert_eq(|_|"Case " + case + "-e", arr.@(0).@x + arr.@(1).@x, 4);;

            pure()
        );
    "#;
    test_source(&source, Configuration::develop_mode());
}

/// Verifies `Array::act` in the `Option` functor on an array of `I64`, both unique and held by
/// the caller: an action returning `some` replaces the element, one returning `none()` makes
/// `act` return `none()`, and the caller's array is left as it was.
#[test]
pub fn test_array_act_3() {
    let source = r#"
        module Main; 
        
        type MyBox = box struct { x : I64 };

        main : IO ();
        main = (
            let act0: MyBox -> Option MyBox = |v| (
                if v.@x == 0 { Option::some $ v.assert_unique(|_|"not unique!").mod_x(add(5)) } else { Option::none() }
            );
            let act01: MyBox -> Option MyBox = |v| (
                if v.@x == 0 { Option::some $ v.mod_x(add(5)) } else { Option::none() }
            );
            let act1: MyBox -> Option MyBox = |v| (
                if v.@x == 0 { Option::some $ MyBox { x : 5 } } else { Option::none() }
            );
            let act2: I64 -> Option I64 = |v| (
                if v == 0 { Option::some $ v + 5 } else { Option::none() }
            );

            // Case 1-0-0-0: Unboxed element, unique array, act2 succeeds.
            let case = "1-0-0-0";
            let arr = [0, 3];
            let opt_arr = arr.act(0, act2);
            assert(|_|"Case " + case + "-a", opt_arr.is_some);;
            assert_eq(|_|"Case " + case + "-b", opt_arr.as_some.@size, 2);;
            assert_eq(|_|"Case " + case + "-c", opt_arr.as_some.@(0), 5);;
            assert_eq(|_|"Case " + case + "-d", opt_arr.as_some.@(1), 3);;

            // Case 1-0-0-1: Unboxed element, unique array, act2 fails.
            let case = "1-0-0-1";
            let arr = [1, 3];
            let opt_arr = arr.act(0, act2);
            assert(|_|"Case " + case + "-a", opt_arr.is_none);;

            // Case 1-1-0-0: Unboxed element, shared array, act2 succeeds.
            let case = "1-1-0-0";
            let arr = [0, 3];
            let opt_arr = arr.act(0, act2);
            assert(|_|"Case " + case + "-a", opt_arr.is_some);;
            assert_eq(|_|"Case " + case + "-b", opt_arr.as_some.@size, 2);;
            assert_eq(|_|"Case " + case + "-c", opt_arr.as_some.@(0), 5);;
            assert_eq(|_|"Case " + case + "-d", opt_arr.as_some.@(1), 3);;
            assert_eq(|_|"Case " + case + "-e", arr.@(0) + arr.@(1), 3);;

            // Case 1-1-0-1: Unboxed element, shared array, act2 fails.
            let case = "1-1-0-1";
            let arr = [1, 3];
            let opt_arr = arr.act(0, act2);
            assert(|_|"Case " + case + "-a", opt_arr.is_none);;
            assert_eq(|_|"Case " + case + "-e", arr.@(0) + arr.@(1), 4);;

            pure()
        );
    "#;
    test_source(&source, Configuration::develop_mode());
}

/// Verifies nested `Array::act` that updates one element of a two-dimensional array in the
/// `Option` functor, on a unique and on a shared array, and `act` in the `Array` functor, where
/// the action returns several elements and `act` returns one array for each.
#[test]
pub fn test_array_act_4() {
    let source = r#"
        module Main; 

        
        main : IO ();
        main = (
            let act2: I64 -> Option I64 = |v| (
                if v == 0 { Option::some $ v + 5 } else { Option::none() }
            );

            let case = "2-0-0";
            let arr = [[1, 2, 3], [4, 0, 6], [7, 8, 9]];
            let opt_arr = arr.act(1, act(1, act2));
            assert(|_|"Case " + case + "-a", opt_arr.is_some);;
            assert_eq(|_|"Case " + case + "-b", opt_arr.as_some, [[1, 2, 3], [4, 5, 6], [7, 8, 9]]);;

            // Case 2-0-1: Fails updating an element of unique two-dimensional array by act2.
            let case = "2-0-1";
            let arr = [[1, 2, 3], [4, 1, 6], [7, 8, 9]];
            let opt_arr = arr.act(1, act(1, act2));
            assert(|_|"Case " + case + "-a", opt_arr.is_none);;

            // Case 2-1-0: Succeeds updating an element of shared two-dimensional array by act2.
            let case = "2-1-0";
            let arr = [[1, 2, 3], [4, 0, 6], [7, 8, 9]];
            let opt_arr = arr.act(1, act(1, act2));
            assert(|_|"Case " + case + "-a", opt_arr.is_some);;
            assert_eq(|_|"Case " + case + "-b", opt_arr.as_some, [[1, 2, 3], [4, 5, 6], [7, 8, 9]]);;
            assert_eq(|_|"Case " + case + "-c", arr, [[1, 2, 3], [4, 0, 6], [7, 8, 9]]);;

            // Case 2-1-1: Fails updating an element of shared two-dimensional array by act2.
            let case = "2-1-1";
            let arr = [[1, 2, 3], [4, 1, 6], [7, 8, 9]];
            let opt_arr = arr.act(1, act(1, act2));
            assert(|_|"Case " + case + "-a", opt_arr.is_none);;
            assert_eq(|_|"Case " + case + "-c", arr, [[1, 2, 3], [4, 1, 6], [7, 8, 9]]);;

            // Case 3: `plug_in` is called multiple times.
            let case = "3";
            let arr = [[0], [1], [2]];
            let arr = arr.act(0, |x| [[], x, x.push_back(1)]);
            println(arr.to_string);;
            assert_eq(|_|"Case " + case, arr, [[[], [1], [2]], [[0], [1], [2]], [[0, 1], [1], [2]]]);;

            pure()
        );
    "#;
    test_source(&source, Configuration::develop_mode());
}

/// Verifies `flatten`, monadic bind in `do` blocks, and `map` on arrays: bind pairs every
/// element of one array with every element of the other, an action returning an empty array
/// drops the element, and binding an empty array gives an empty result.
#[test]
pub fn test124() {
    let source = r#"
        module Main; 

        
        main : IO ();
        main = (
            // flatten
            assert_eq(|_|"case 1", [[1,2,3], [], [4, 5, 6]].flatten, [1, 2, 3, 4, 5, 6]);;
            assert_eq(|_|"case 2", [[]].flatten, []: Array I64);;
            assert_eq(|_|"case 3", [].flatten, []: Array I64);;

            // bind
            let arr = do {
                let x = *[1,2,3];
                let y = *['a','b','c'];
                pure $ (x, y)
            };
            assert_eq(|_|"case 4", arr, [(1, 'a'), (1, 'b'), (1, 'c'), (2, 'a'), (2, 'b'), (2, 'c'), (3, 'a'), (3, 'b'), (3, 'c')]);;

            let arr = do {
                let x = *[1,2,3];
                [x, x]
            };
            assert_eq(|_|"case 5", arr, [1, 1, 2, 2, 3, 3]);;

            let arr = do {
                let x = *[1,2,3];
                []
            };
            assert_eq(|_|"case 6", arr, [] : Array I64);;

            let arr = do {
                let x = *[];
                [x]
            };
            assert_eq(|_|"case 7", arr, [] : Array I64);;

            // map
            assert_eq(|_|"case 8", [1, 2, 3].map(|i| i*i), [1, 4, 9]);;
            assert_eq(|_|"case 9", [].map(|i| i*i), [] : Array I64);;

            pure()
        );
    "#;
    test_source(&source, Configuration::develop_mode());
}

/// Verifies that two unit values `()` compare equal.
#[test]
pub fn test125() {
    let source = r#"
        module Main; 

        
        main : IO ();
        main = (
            let arr = [(), ()];
            assert_eq(|_|"", arr.@(0), arr.@(1));;

            pure()
        );
    "#;
    test_source(&source, Configuration::develop_mode());
}

/// Verifies that `Iterator::sum` adds up integers and concatenates strings, arrays and
/// `DynIterator`s.
#[test]
pub fn test_iterator_sum() {
    let source = r#"
        module Main; 
        
        main : IO ();
        main = (
            // Integer
            let n = 100;
            let v = Iterator::range(0, n+1).sum;
            assert_eq(|_|"", v, n*(n+1)/2);;

            // String
            let v = ["Hello", " ", "World!"].to_iter.sum;
            assert_eq(|_|"", v, "Hello World!");;

            // Array
            let v = [[1,2,3], [4,5,6]].to_iter.sum;
            assert_eq(|_|"", v, [1,2,3,4,5,6]);;

            // DynIterator
            let v = [range(0, 3).to_dyn, range(3, 6).to_dyn].to_iter.sum;
            assert_eq(|_|"", v.to_array, [0,1,2,3,4,5]);;

            pure()
        );
    "#;
    test_source(&source, Configuration::develop_mode());
}

/// Verifies trait aliases in three uses: an alias of higher-kinded traits as the constraint of
/// a generic function, `Additive` as the constraint of `impl`s of the traits it stands for, and
/// an alias of another alias.
#[test]
pub fn test_trait_alias() {
    // Test trait alias. `Additive`, the basic alias, is exercised through `Iterator::sum` in
    // test_iterator_sum.
    let source = r#"
        module Main; 
        
        // Higher kinded trait alias.

        trait [f : * -> *] f : MyFunctorZero {
            my_fzero : f a;
        }
        trait [f : * -> *] f : MyFunctorPlus {
            my_fplus : f a -> f a -> f a;
        }
        trait MyMonadAdditive = Monad + MyFunctorZero + MyFunctorPlus;

        impl Option : MyFunctorZero {
            my_fzero = Option::none();
        }
        impl Option : MyFunctorPlus {
            my_fplus = |rhs, lhs| if lhs.is_some { lhs } else { rhs };
        }
        my_msum : [m : MyMonadAdditive, it : Iterator, Item it = m a] it -> m a;
        my_msum = |iter| (
            let next = iter.advance;
            if next.is_none { my_fzero };
            let (iter, act) = next.as_some;
            act.my_fplus(my_msum(iter))
        );

        // Using trait alias as precondition of trait implementation.

        type Vector2 a = box struct { x : a, y : a };
        impl [a : Additive] Vector2 a : Zero {
            zero = Vector2 { x : Zero::zero, y : Zero::zero };
        }
        impl [a : Additive] Vector2 a : Add {
            add = |lhs, rhs| Vector2 { x : lhs.@x + rhs.@x, y : lhs.@y + rhs.@y };
        }

        // Define trait alias of a trait alias.
        trait MyAdditive = Additive;
        my_sum : [a : MyAdditive] Array a -> a;
        my_sum = |arr| (
            loop((0, Zero::zero), |(i, sum)| (
                if i == arr.@size { break $ sum };
                continue $ (i+1, sum + arr.@(i))
            ))
        );

        main : IO ();
        main = (
            let sum_vec = [Vector2{x : 1, y : 2}, Vector2{x : 3, y : 4}].to_iter.sum;
            assert_eq(|_|"case 1", sum_vec.@x, 4);;
            assert_eq(|_|"case 2", sum_vec.@y, 6);;

            let opts = [Option::some(1), Option::some(2)].to_iter;
            let opt_sum = opts.my_msum;
            assert_eq(|_|"case 3", opt_sum.as_some, 1);;

            let opts = [Option::none(), Option::some(2)].to_iter;
            let opt_sum = opts.my_msum;
            assert_eq(|_|"case 4", opt_sum.as_some, 2);;

            let opts = [Option::none(), Option::none()].to_iter;
            let opt_sum : Option I64 = opts.my_msum;
            assert_eq(|_|"case 5", opt_sum.is_none, true);;

            let opts = [].to_iter;
            let opt_sum : Option I64 = opts.my_msum;
            assert_eq(|_|"case 6", opt_sum.is_none, true);;

            assert_eq(|_|"case 7", [1,2,3,4,5].my_sum, 1+2+3+4+5);;

            pure()
        );
    "#;
    test_source(&source, Configuration::develop_mode());
}

/// Verifies that `One::one` is one in every integer and float type, and that a product under
/// the `Multiplicative` constraint, started from `One::one`, multiplies `I64`s and `F64`s and
/// gives one for an empty array.
#[test]
pub fn test_one_and_multiplicative() {
    let source = r#"
        module Main;

        my_product : [a : Multiplicative] Array a -> a;
        my_product = |arr| (
            loop((0, One::one), |(i, acc)| (
                if i == arr.@size { break $ acc };
                continue $ (i + 1, acc * arr.@(i))
            ))
        );

        main : IO ();
        main = (
            assert_eq(|_|"I8",  (One::one : I8),  1_I8);;
            assert_eq(|_|"U8",  (One::one : U8),  1_U8);;
            assert_eq(|_|"I16", (One::one : I16), 1_I16);;
            assert_eq(|_|"U16", (One::one : U16), 1_U16);;
            assert_eq(|_|"I32", (One::one : I32), 1_I32);;
            assert_eq(|_|"U32", (One::one : U32), 1_U32);;
            assert_eq(|_|"I64", (One::one : I64), 1);;
            assert_eq(|_|"U64", (One::one : U64), 1_U64);;
            assert_eq(|_|"F32", (One::one : F32), 1.0_F32);;
            assert_eq(|_|"F64", (One::one : F64), 1.0_F64);;

            assert_eq(|_|"prod I64", [1, 2, 3, 4, 5].my_product, 120);;
            assert_eq(|_|"prod empty", ([] : Array I64).my_product, 1);;
            assert_eq(|_|"prod F64", [1.5_F64, 2.0_F64, 4.0_F64].my_product, 12.0_F64);;

            pure()
        );
    "#;
    test_source(&source, Configuration::develop_mode());
}

/// An alias takes the kind of the traits it stands for, so one naming traits of two kinds — here a
/// trait of kind `*->*` beside one of kind `*` — is reported.
#[test]
pub fn test_trait_alias_kind_mismatch() {
    let source = r#"
        module Main; 
        
        trait BadTrait = Functor + ToString;

        main : IO ();
        main = pure();
    "#;
    test_source_fail(
        &source,
        Configuration::develop_mode(),
        "Kind mismatch in the definition of trait alias `Main::BadTrait`.",
    );
}

/// An `impl` whose head names an alias is reported, and the report says to implement each of the
/// traits the alias stands for.
#[test]
pub fn test_trait_alias_implement_trait_alias_directly() {
    let source = r#"
        module Main; 
        
        type Vector2 a = box struct { x : a, y : a };
        impl [a : Additive] Vector2 a : Zero {
            zero = Vector2 { x : Zero::zero, y : Zero::zero };
        }
        impl [a : Additive] Vector2 a : Add {
            add = |lhs, rhs| Vector2 { x : lhs.@x + rhs.@x, y : lhs.@y + rhs.@y };
        }

        // Error (cannot implement trait alias directly)
        impl [a : Additive] Vector2 a : Additive {}

        main : IO ();
        main = (
            pure()
        );
    "#;
    test_source_fail(
        &source,
        Configuration::develop_mode(),
        "A trait alias cannot be implemented directly. Implement each aliased trait instead.",
    );
}

/// Two aliases that stand for each other are reported as circular, so expanding either of them
/// stops at the report.
#[test]
pub fn test_trait_alias_circular_aliasing() {
    let source = r#"
        module Main; 
        
        // Error (circular aliasing)
        trait MyTraitA = MyTraitB + ToString;
        trait MyTraitB = MyTraitA + Eq;

        main : IO ();
        main = (
            pure()
        );
    "#;
    test_source_fail(
        &source,
        Configuration::develop_mode(),
        "Circular aliasing detected in trait alias `Main::MyTrait",
    );
}

/// An alias that stands for itself is reported as circular, and the report points at the
/// definition that names it.
#[test]
pub fn test_trait_alias_circular_aliasing_on_itself() {
    let source = r#"
        module Main;

        // Error (circular aliasing)
        trait MyTrait = MyTrait;

        main : IO ();
        main = (
            pure()
        );
    "#;
    let errmsg = run_source_assert_failed(&source, Configuration::develop_mode());
    assert!(
        errmsg.contains("Circular aliasing detected in trait alias `Main::MyTrait`."),
        "the alias standing for itself is reported, but the message is:\n{}",
        errmsg
    );
    assert!(
        errmsg.contains("trait MyTrait = MyTrait;"),
        "the report points at the definition, but the message is:\n{}",
        errmsg
    );
}

/// A trait that two aliases both stand for is reached twice while an alias naming both is
/// expanded, and expanding it has to end at the traits themselves either way.
#[test]
pub fn test_trait_alias_reachable_along_two_paths() {
    let source = r#"
        module Main;

        // `Additive` is reached through `Ordered` and again through `Showable`.
        trait Ordered = Additive + LessThan;
        trait Showable = Additive + ToString;
        trait Ring = Ordered + Showable;

        describe : [a : Ring] a -> a -> String;
        describe = |x, y| if x < y { (x + y).to_string } else { y.to_string };

        // A trait named beside an alias that already stands for it.
        trait MyShow = ToString;
        trait MyShowTwice = MyShow + ToString;

        show_twice : [a : MyShowTwice] a -> String;
        show_twice = |x| x.to_string + x.to_string;

        main : IO ();
        main = (
            assert_eq(|_|"case 1", describe(3, 5), "8");;
            assert_eq(|_|"case 2", describe(5, 3), "3");;
            assert_eq(|_|"case 3", show_twice(7), "77");;

            pure()
        );
    "#;
    test_source(&source, Configuration::develop_mode());
}

/// A trait of kind `*->*` that two aliases both stand for is reached twice while an alias
/// naming both is expanded, and the alias takes that kind. A trait named twice in one
/// definition is likewise arrived at twice.
#[test]
pub fn test_trait_alias_higher_kinded_reachable_along_two_paths() {
    let source = r#"
        module Main;

        // `Functor` is reached through `Mappable` and again through `Liftable`.
        trait Mappable = Functor;
        trait Liftable = Functor + Monad;
        trait Both = Mappable + Liftable;

        twice : [f : Both] (a -> a) -> f a -> f a;
        twice = |g, x| x.map(g).map(g);

        // One trait named twice in one definition.
        trait ShownTwice = ToString + ToString;

        show : [a : ShownTwice] a -> String;
        show = |x| x.to_string;

        main : IO ();
        main = (
            assert_eq(|_|"case 1", twice(|x| x + 1, [1, 2]), [3, 4]);;
            assert_eq(|_|"case 2", twice(|x| x + 1, Option::some(1)).as_some, 3);;
            assert_eq(|_|"case 3", show(7), "7");;

            pure()
        );
    "#;
    test_source(&source, Configuration::develop_mode());
}

/// An alias that stands for itself is reported as circular even where the aliases it names are
/// also named by a sibling, so what several paths share does not hide the cycle.
#[test]
pub fn test_trait_alias_circular_beside_shared_aliases() {
    let source = r#"
        module Main;

        trait Base = ToString;
        trait Left = Base;
        trait Right = Base;
        // Error (circular aliasing)
        trait Top = Left + Right + Top;

        show : [a : Top] a -> String;
        show = |x| x.to_string;

        main : IO ();
        main = println(show(42));
    "#;
    let errmsg = run_source_assert_failed(&source, Configuration::develop_mode());
    assert!(
        errmsg.contains("Circular aliasing detected in trait alias `Main::Top`."),
        "the alias standing for itself is reported, but the message is:\n{}",
        errmsg
    );
}

/// An implementation that defines a member the trait does not declare is reported, and the
/// report points at the definition of that member.
#[test]
pub fn test_trait_impl_defines_undeclared_member() {
    let source = r#"
        module Main;

        trait a : MyTrait {
            foo : a -> I64;
        }

        impl I64 : MyTrait {
            foo = |x| x;
            bar = |x| x + 1;
        }

        main : IO ();
        main = println(MyTrait::foo(1).to_string);
    "#;
    let errmsg = run_source_assert_failed(&source, Configuration::develop_mode());
    assert!(
        errmsg.contains("`bar` is not a member of trait `Main::MyTrait`."),
        "the undeclared member is reported, but the message is:\n{}",
        errmsg
    );
    assert!(
        errmsg.contains("bar = |x| x + 1;"),
        "the report points at the definition of the member, but the message is:\n{}",
        errmsg
    );
}

/// `to_bytes` and `from_bytes` carry a value of each numeric type through the byte array and back,
/// and `from_bytes` answers an error for a byte array that is not the type's width.
#[test]
pub fn test129() {
    let source = r#"
        module Main; 
        
        main : IO ();
        main = (
            // U8
            let case = "U8";
            let n = 1;
            let x = 127_U8;
            assert_eq(|_|case + " 1", x, x.to_bytes.from_bytes.as_ok);;
            let y : Result ErrMsg U8 = Array::fill(n-1, 127_U8).from_bytes;
            assert(|_|case + " 2", y.is_err);;

            // I8
            let case = "I8";
            let n = 1;
            let x = -128_I8;
            assert_eq(|_|case + " 1", x, x.to_bytes.from_bytes.as_ok);;
            let y : Result ErrMsg I8 = Array::fill(n-1, 127_U8).from_bytes;
            assert(|_|case + " 2", y.is_err);;

            // U16
            let case = "U16";
            let n = 2;
            let x = 65535_U16;
            assert_eq(|_|case + " 1", x, x.to_bytes.from_bytes.as_ok);;
            let y : Result ErrMsg U16 = Array::fill(n-1, 127_U8).from_bytes;
            assert(|_|case + " 2", y.is_err);;

            // I16
            let case = "I16";
            let n = 2;
            let x = -32768_I16;
            assert_eq(|_|case + " 1", x, x.to_bytes.from_bytes.as_ok);;
            let y : Result ErrMsg I16 = Array::fill(n-1, 127_U8).from_bytes;
            assert(|_|case + " 2", y.is_err);;

            // U32
            let case = "U32";
            let n = 4;
            let x = 90123456_U32;
            assert_eq(|_|case + " 1", x, x.to_bytes.from_bytes.as_ok);;
            let y : Result ErrMsg U32 = Array::fill(n-1, 127_U8).from_bytes;
            assert(|_|case + " 2", y.is_err);;

            // I32
            let case = "I32";
            let n = 4;
            let x = -12345678_I32;
            assert_eq(|_|case + " 1", x, x.to_bytes.from_bytes.as_ok);;
            let y : Result ErrMsg I32 = Array::fill(n-1, 127_U8).from_bytes;
            assert(|_|case + " 2", y.is_err);;

            // U64
            let case = "U64";
            let n = 8;
            let x = 123456789012345678_U64;
            assert_eq(|_|case + " 1", x, x.to_bytes.from_bytes.as_ok);;
            let y : Result ErrMsg U64 = Array::fill(n-1, 127_U8).from_bytes;
            assert(|_|case + " 2", y.is_err);;

            // I64
            let case = "I64";
            let n = 8;
            let x = 123456789012345678_I64;
            assert_eq(|_|case + " 1", x, x.to_bytes.from_bytes.as_ok);;
            let y : Result ErrMsg I64 = Array::fill(n-1, 127_U8).from_bytes;
            assert(|_|case + " 2", y.is_err);;

            // F32
            let case = "F32";
            let n = 4;
            let x = 3.14_F32;
            assert_eq(|_|case + " 1", x, x.to_bytes.from_bytes.as_ok);;
            let y : Result ErrMsg F32 = Array::fill(n-1, 127_U8).from_bytes;
            assert(|_|case + " 2", y.is_err);;

            // F64
            let case = "F64";
            let n = 8;
            let x = 3.14_F64;
            assert_eq(|_|case + " 1", x, x.to_bytes.from_bytes.as_ok);;
            let y : Result ErrMsg F64 = Array::fill(n-1, 127_U8).from_bytes;
            assert(|_|case + " 2", y.is_err);;

            pure()
        );
    "#;
    test_source(&source, Configuration::develop_mode());
}

/// Verifies that `to_bytes` and `from_bytes` access the number's bytes with no alignment assumed:
/// the buffer of a byte array is aligned only as far as the allocator aligns it, and the bytes of a
/// string literal can start at any address, so an access claiming the number's own alignment would
/// be undefined. A target whose loads tolerate a misaligned address runs either version alike, which
/// is why this reads the claim off the emitted IR.
#[test]
pub fn test_bytes_conversions_assume_no_alignment() {
    let source = r#"
        module Main;

        main : IO ();
        main = (
            let n = *get_arg_count;
            let x : U64 = from_bytes(n.u64.to_bytes).as_ok;
            let y : I16 = from_bytes(n.i16.to_bytes).as_ok;
            let z : F32 = from_bytes(n.f32.to_bytes).as_ok;
            println((x, y, z).to_string)
        );
    "#;
    let ir = generated_llvm_ir_modules(source, "none", &[]).join("\n");
    for (ty, llvm_ty) in [("U64", "i64"), ("I16", "i16"), ("F32", "float")] {
        // The body of the function that `to_bytes` of `ty` calls, which takes the number first.
        let to_bytes = ir
            .split("\ndefine ")
            .find(|f| {
                f.contains(&format!("@\"Std::{}::_to_bytes#", ty)) && f.contains("::closure#")
            })
            .unwrap_or_else(|| panic!("the IR defines no `Std::{}::_to_bytes`:\n{}", ty, ir));
        let store = to_bytes
            .lines()
            .find(|line| {
                line.trim_start()
                    .starts_with(&format!("store {} %0,", llvm_ty))
            })
            .unwrap_or_else(|| panic!("`_to_bytes` of `{}` stores no number:\n{}", ty, to_bytes));
        assert!(
            store.contains(", align 1,"),
            "`_to_bytes` of `{}` claims an alignment: {}",
            ty,
            store
        );
        let load = ir
            .lines()
            .find(|line| line.contains(&format!("\"number@from_bytes\" = load {},", llvm_ty)))
            .unwrap_or_else(|| panic!("the IR loads no `{}` from bytes:\n{}", ty, ir));
        assert!(
            load.contains(", align 1,"),
            "`from_bytes` of `{}` claims an alignment: {}",
            ty,
            load
        );
    }
}

/// Verifies that the byte array `to_bytes` returns has storage for the capacity it reports: it
/// grows past the number's width and accepts writes like any other array, and its original bytes
/// stay in place.
#[test]
pub fn test_to_bytes_answers_an_array_that_grows() {
    let source = r#"
        module Main;

        main : IO ();
        main = (
            let x = 0x0102030405060708_U64;
            let bytes = x.to_bytes;
            assert(|_|"U64 capacity", bytes.get_capacity >= bytes.get_size);;
            let grown = bytes.push_back(9_U8).set(0, 0_U8);
            assert_eq(|_|"U64 size", grown.get_size, 9);;
            assert_eq(|_|"U64 pushed byte", grown.@(8), 9_U8);;
            assert_eq(|_|"U64 written byte", grown.@(0), 0_U8);;
            assert_eq(|_|"U64 bytes kept", grown.get_sub(1, 8), x.to_bytes.get_sub(1, 8));;

            let bytes = 200_U8.to_bytes;
            assert(|_|"U8 capacity", bytes.get_capacity >= bytes.get_size);;
            let grown = bytes.push_back(7_U8);
            assert_eq(|_|"U8 grown", grown, [200_U8, 7_U8]);;
            pure()
        );
    "#;
    test_source(&source, Configuration::develop_mode());
}

/// `to_bytes` and `from_bytes` of a signed integer narrower than 32 bits carry the value through the
/// byte array and back, at both ends of the type's range; the bytes are the value's two's-complement
/// representation; and `from_bytes` answers an error for a byte array that is not the type's width.
#[test]
pub fn test_narrow_signed_integer_bytes_round_trip() {
    let source = r#"
        module Main;

        main : IO ();
        main = (
            let case = "I8";
            assert_eq(|_|case + " negative one", (-1_I8).to_bytes.from_bytes.as_ok, -1_I8);;
            assert_eq(|_|case + " minimum", I8::minimum.to_bytes.from_bytes.as_ok, I8::minimum);;
            assert_eq(|_|case + " maximum", I8::maximum.to_bytes.from_bytes.as_ok, I8::maximum);;
            assert_eq(|_|case + " width", (-1_I8).to_bytes.get_size, 1);;
            let short : Result ErrMsg I8 = Array::fill(0, 0_U8).from_bytes;
            assert(|_|case + " short", short.is_err);;

            let case = "I16";
            assert_eq(|_|case + " negative one", (-1_I16).to_bytes.from_bytes.as_ok, -1_I16);;
            assert_eq(|_|case + " minimum", I16::minimum.to_bytes.from_bytes.as_ok, I16::minimum);;
            assert_eq(|_|case + " maximum", I16::maximum.to_bytes.from_bytes.as_ok, I16::maximum);;
            assert_eq(|_|case + " width", (-1_I16).to_bytes.get_size, 2);;
            let short : Result ErrMsg I16 = Array::fill(1, 0_U8).from_bytes;
            assert(|_|case + " short", short.is_err);;

            // The bytes themselves. A round trip alone passes for any conversion that preserves the
            // value, so it says nothing about the two's-complement bytes a C caller reads.
            let case = "representation";
            assert_eq(|_|case + " I8 negative one", (-1_I8).to_bytes, [255_U8]);;
            assert_eq(|_|case + " I8 minimum", I8::minimum.to_bytes, [128_U8]);;
            assert_eq(|_|case + " I16 negative one", (-1_I16).to_bytes, [255_U8, 255_U8]);;
            assert_eq(|_|case + " I16 minimum", I16::minimum.to_bytes, [0_U8, 128_U8]);;
            let from_all_ones : Result ErrMsg I8 = [255_U8].from_bytes;
            assert_eq(|_|case + " I8 from 0xff", from_all_ones.as_ok, -1_I8);;
            let from_min : Result ErrMsg I16 = [0_U8, 128_U8].from_bytes;
            assert_eq(|_|case + " I16 from 0x8000", from_min.as_ok, I16::minimum);;

            pure()
        );
    "#;
    test_source(&source, Configuration::develop_mode());
}

/// `to_bytes` and `from_bytes` of a 32- or 64-bit signed integer carry the value through the byte
/// array and back, at both ends of the type's range, and the bytes are the value's two's-complement
/// representation.
#[test]
pub fn test_wide_signed_integer_bytes_round_trip() {
    let source = r#"
        module Main;

        main : IO ();
        main = (
            let case = "I32";
            assert_eq(|_|case + " negative one", (-1_I32).to_bytes.from_bytes.as_ok, -1_I32);;
            assert_eq(|_|case + " minimum", I32::minimum.to_bytes.from_bytes.as_ok, I32::minimum);;
            assert_eq(|_|case + " maximum", I32::maximum.to_bytes.from_bytes.as_ok, I32::maximum);;

            let case = "I64";
            assert_eq(|_|case + " negative one", (-1_I64).to_bytes.from_bytes.as_ok, -1_I64);;
            assert_eq(|_|case + " minimum", I64::minimum.to_bytes.from_bytes.as_ok, I64::minimum);;
            assert_eq(|_|case + " maximum", I64::maximum.to_bytes.from_bytes.as_ok, I64::maximum);;

            // The bytes of -1 are all ones in either byte order.
            let case = "representation";
            assert_eq(|_|case + " I32 negative one", (-1_I32).to_bytes, Array::fill(4, 255_U8));;
            assert_eq(|_|case + " I64 negative one", (-1_I64).to_bytes, Array::fill(8, 255_U8));;
            let from_all_ones : Result ErrMsg I32 = Array::fill(4, 255_U8).from_bytes;
            assert_eq(|_|case + " I32 from all ones", from_all_ones.as_ok, -1_I32);;
            let from_all_ones : Result ErrMsg I64 = Array::fill(8, 255_U8).from_bytes;
            assert_eq(|_|case + " I64 from all ones", from_all_ones.as_ok, -1_I64);;

            pure()
        );
    "#;
    test_source(&source, Configuration::develop_mode());
}

/// `from_bytes` and `to_bytes` of `F32` and `F64` carry a signaling NaN's bits through unchanged:
/// the value is stored and loaded as a `float` or a `double`, and nothing on the way may quiet it
/// or drop its payload. The payload is drawn from the argument count so that the optimizer
/// cannot fold the round trip.
#[test]
pub fn test_float_bytes_round_trip_keeps_signaling_nan() {
    let source = r#"
        module Main;

        main : IO ();
        main = (
            let payload = (*get_args).@size.u8;
            assert(|_|"the payload is not zero", payload != 0_U8);;

            let f32_bytes = [payload, 0_U8, 128_U8, 127_U8];
            let f : F32 = f32_bytes.from_bytes.as_ok;
            assert(|_|"F32 is a NaN", f != f);;
            assert_eq(|_|"F32 signaling NaN", f.to_bytes, f32_bytes);;

            let f64_bytes = [payload, 0_U8, 0_U8, 0_U8, 0_U8, 0_U8, 240_U8, 127_U8];
            let d : F64 = f64_bytes.from_bytes.as_ok;
            assert(|_|"F64 is a NaN", d != d);;
            assert_eq(|_|"F64 signaling NaN", d.to_bytes, f64_bytes);;

            pure()
        );
    "#;
    test_source(&source, Configuration::develop_mode());
}

/// `consumed_time_while_lazy` and `consumed_time_while_io` hand back the value their argument
/// produced along with the time it took, for a long computation and for file IO.
#[test]
pub fn test_consumed_time() {
    if env_vars::get_max_opt_level() <= FixOptimizationLevel::Basic {
        // The loop of a billion steps takes too long at a low optimization level.
        return;
    }
    let tmp_dir = PathBuf::from(format!(
        "{}/{}",
        COMPILER_TEST_WORKING_PATH,
        function_name!()
    ));
    let _ = fs::create_dir_all(&tmp_dir);
    let tmp_file = tmp_dir.join("tmp.txt");
    let source = r#"
        module Main; 
        
        main : IO ();
        main = (
            let (r, t) = consumed_time_while_lazy(|_| (
                loop((0, 0), |(i, sum)| if i == 1000000000 { break $ sum } else { continue $ (i + 1, sum + i) })
            ));
            assert_eq(|_|"consumed_time_while_lazy result", r, 499999999500000000);;
            println("loop time : " + t.to_string + ", sum : " + r.to_string);;

            let (r, t) = *consumed_time_while_io(
                let file_path = "{}";
                write_file_string(file_path, "Hello World!").try(exit_with_msg(1));;
                let read_content = *read_file_string(file_path).try(exit_with_msg(1));
                println $ read_content;;
                read_content.pure
            );
            assert_eq(|_|"consumed_time_while_io result", r, "Hello World!");;
            println("write/read/println time : " + t.to_string);;

            pure()
        );
    "#;
    let source = source.replace("{}", &tmp_file.to_string_lossy());
    test_source(&source, Configuration::develop_mode());
}

/// Verifies that `consumed_time_while_lazy` and `consumed_time_while_io` hand back the value
/// their argument produced, with a loop short enough to run at every optimization level.
#[test]
pub fn test_consumed_time_fast() {
    let tmp_dir = PathBuf::from(format!(
        "{}/{}",
        COMPILER_TEST_WORKING_PATH,
        function_name!()
    ));
    let _ = fs::create_dir_all(&tmp_dir);
    let tmp_file = tmp_dir.join("tmp.txt");
    let source = r#"
        module Main; 
        
        main : IO ();
        main = (
            let (r, t) = consumed_time_while_lazy(|_| (
                loop((0, 0), |(i, sum)| if i == 1000 { break $ sum } else { continue $ (i + 1, sum + i) })
            ));
            assert_eq(|_|"consumed_time_while_lazy result", r, 499500);;
            println("loop time : " + t.to_string + ", sum : " + r.to_string);;

            let (r, t) = *consumed_time_while_io(
                let file_path = "{}";
                write_file_string(file_path, "Hello World!").try(exit_with_msg(1));;
                let read_content = *read_file_string(file_path).try(exit_with_msg(1));
                println $ read_content;;
                read_content.pure
            );
            assert_eq(|_|"consumed_time_while_io result", r, "Hello World!");;
            println("write/read/println time : " + t.to_string);;

            pure()
        );
    "#;
    let source = source.replace("{}", &tmp_file.to_string_lossy());
    test_source(&source, Configuration::develop_mode());
}

/// Verifies that `abs` carries a negative value to its magnitude and leaves a positive one
/// alone, at each of the signed integer types.
#[test]
pub fn test_signed_integral_abs() {
    let source = r#"
        module Main; 
        main : IO ();
        main = (
            assert_eq(|_|"", -123_I8.abs, 123_I8);;
            assert_eq(|_|"", 123_I8.abs, 123_I8);;

            assert_eq(|_|"", -123_I16.abs, 123_I16);;
            assert_eq(|_|"", 123_I16.abs, 123_I16);;

            assert_eq(|_|"", -123_I32.abs, 123_I32);;
            assert_eq(|_|"", 123_I32.abs, 123_I32);;

            assert_eq(|_|"", -123.abs, 123);;
            assert_eq(|_|"", 123.abs, 123);;

            pure()
        );
    "#;
    test_source(&source, Configuration::develop_mode());
}

/// Pins `to_bits` and `from_bits` of `F64` and `F32`: the bits of the IEEE 754 encoding, and the
/// number read back from them unchanged for every kind of number, a NaN's sign and payload
/// included.
#[test]
pub fn test_float_to_bits_and_from_bits() {
    let source = r#"
        module Main;
        main : IO ();
        main = (
            assert_eq(|_|"1.0", 1.0.to_bits, 0x3FF0000000000000_U64);;
            assert_eq(|_|"-0.0", (-0.0).to_bits, 0x8000000000000000_U64);;
            assert_eq(|_|"the least subnormal", 5.0e-324.to_bits, 1_U64);;
            assert_eq(|_|"infinity", F64::infinity.to_bits, 0x7FF0000000000000_U64);;
            assert_eq(|_|"F32 1.0", 1.0_F32.to_bits, 0x3F800000_U32);;
            assert_eq(|_|"F32 -infinity", (-F32::infinity).to_bits, 0xFF800000_U32);;
            assert_eq(|_|"from the bits of 1.0", F64::from_bits(0x3FF0000000000000_U64), 1.0);;
            assert_eq(|_|"from the bits of -2.0", F64::from_bits(0xC000000000000000_U64), -2.0);;
            assert_eq(|_|"F32 from the bits of 1.5", F32::from_bits(0x3FC00000_U32), 1.5_F32);;

            // Every kind of number comes back with its bits: zeros, a subnormal, the greatest
            // finite number, the infinities, and NaNs signaling and quiet, with a sign and a
            // payload.
            let bits_f64 = [
                0_U64, 0x8000000000000000_U64, 1_U64, 0x7FEFFFFFFFFFFFFF_U64, 0x7FF0000000000000_U64,
                0xFFF0000000000000_U64, 0x7FF0000000000001_U64, 0xFFF8000000000123_U64, 0x7FFFFFFFFFFFFFFF_U64
            ];
            assert_eq(|_|"F64 bits read back", bits_f64.map(|b| F64::from_bits(b).to_bits), bits_f64);;
            let bits_f32 = [
                0_U32, 0x80000000_U32, 1_U32, 0x7F7FFFFF_U32, 0x7F800000_U32, 0xFF800000_U32,
                0x7F800001_U32, 0xFFC00123_U32, 0x7FFFFFFF_U32
            ];
            assert_eq(|_|"F32 bits read back", bits_f32.map(|b| F32::from_bits(b).to_bits), bits_f32);;
            assert_eq(|_|"a NaN from its bits", F64::from_bits(0x7FF0000000000001_U64).to_string, "nan");;
            pure()
        );
    "#;
    test_source(&source, Configuration::develop_mode());
}

/// Pins the text `to_string` writes: the shortest digits that read back as the number, spelled
/// positionally where the point falls within the window the type's digits justify and as a power
/// of ten outside it, and the widest text an `F64` reaches, which is what its buffer holds.
#[test]
pub fn test_float_to_string() {
    let source = r#"
        module Main;

        // Whether reading the text of `v` back gives `v`.
        round_trips_f64 : F64 -> Bool;
        round_trips_f64 = |v| (
            let back : Result ErrMsg F64 = v.to_string.from_string;
            match back { ok(w) => w == v, err(_) => false }
        );

        // Whether reading the text of `v` back gives `v`.
        round_trips_f32 : F32 -> Bool;
        round_trips_f32 = |v| (
            let back : Result ErrMsg F32 = v.to_string.from_string;
            match back { ok(w) => w == v, err(_) => false }
        );

        main : IO ();
        main = (
            // The point falls behind the digits: the zeros between them and the point follow, and
            // a point and a zero close the text.
            assert_eq(|_|"a whole number carries a point and a zero", 1.0.to_string, "1.0");;
            assert_eq(|_|"zero", 0.0.to_string, "0.0");;
            assert_eq(|_|"zero keeps the sign it is written with", (-0.0).to_string, "-0.0");;
            assert_eq(|_|"the widest F64 written positionally",
                      1.0e15.to_string, "1000000000000000.0");;

            // The point falls among the digits.
            assert_eq(|_|"a point among the digits", 123456.789.to_string, "123456.789");;

            // The point falls before the digits, within four places of them.
            assert_eq(|_|"a point before the digits", 0.1.to_string, "0.1");;
            assert_eq(|_|"the digits a third takes", (1.0 / 3.0).to_string, "0.3333333333333333");;
            assert_eq(|_|"the smallest F64 written positionally", 1.0e-5.to_string, "0.00001");;
            assert_eq(|_|"an F64 just under that window", 9.99e-6.to_string, "9.99e-6");;

            // The widest text an `F64` reaches is written this way too: the digits fill the type
            // and the point sits at the edge of the window below them, so the zeros between the
            // point and the digits are written out. Drawing the window one place wider takes this
            // text past the buffer `Std` writes into.
            let widest = -1.0000000000000003e-5;
            assert_eq(|_|"the widest F64 text written positionally",
                      widest.to_string, "-0.000010000000000000003");;
            assert_eq(|_|"the widest positional F64 text takes 24 bytes", widest.to_string.@size, 24);;

            // Outside that window the text carries the power of ten instead of the zeros.
            assert_eq(|_|"a power of ten just past the window", 1.0e16.to_string, "1.0e16");;
            assert_eq(|_|"a large power of ten", 1.0e300.to_string, "1.0e300");;
            assert_eq(|_|"a small power of ten", 1.0e-10.to_string, "1.0e-10");;
            assert_eq(|_|"the least positive F64", 5.0e-324.to_string, "5.0e-324");;
            assert_eq(|_|"the greatest F64",
                      1.7976931348623157e308.to_string, "1.7976931348623157e308");;

            // The widest text an `F64` reaches: a sign, 17 digits, a point and a power of ten of
            // 4 bytes. The buffer `Std` writes into holds these 24 bytes and a null.
            let widest = -2.2250738585072014e-308;
            assert_eq(|_|"the widest F64 text", widest.to_string, "-2.2250738585072014e-308");;
            assert_eq(|_|"the widest F64 text takes 24 bytes", widest.to_string.@size, 24);;

            // A number that is not finite is written the way `from_string` takes it back.
            let inf = 1.0 / 0.0;
            assert_eq(|_|"an infinity", inf.to_string, "inf");;
            assert_eq(|_|"a negative infinity", (0.0 - inf).to_string, "-inf");;
            assert_eq(|_|"a NaN", (inf - inf).to_string, "nan");;

            // `inf`, `-inf` and `nan` read back through `from_string` as what they were written
            // from.
            let read_back : String -> F64 = |text| text.from_string.as_ok;
            assert_eq(|_|"an infinity reads back as an infinity", read_back(inf.to_string), inf);;
            assert_eq(|_|"a negative infinity reads back as a negative infinity",
                      read_back((0.0 - inf).to_string), 0.0 - inf);;
            let nan = read_back((inf - inf).to_string);
            assert_eq(|_|"a NaN reads back as a NaN", nan != nan, true);;

            // An `F32` carries 9 digits where an `F64` carries 17, so the window it is written
            // positionally in is drawn narrower.
            assert_eq(|_|"an F32 whole number", 1.0_F32.to_string, "1.0");;
            assert_eq(|_|"an F32 with a point among its digits", 3.14159_F32.to_string, "3.14159");;
            assert_eq(|_|"the digits a third takes in an F32",
                      (1.0_F32 / 3.0_F32).to_string, "0.33333334");;
            assert_eq(|_|"the widest F32 written positionally",
                      1.0e12_F32.to_string, "1000000000000.0");;
            assert_eq(|_|"an F32 just past that window", 1.0e13_F32.to_string, "1.0e13");;
            assert_eq(|_|"the smallest F32 written positionally",
                      1.0e-6_F32.to_string, "0.000001");;
            assert_eq(|_|"an F32 just under that window", 9.99e-7_F32.to_string, "9.99e-7");;
            assert_eq(|_|"the greatest F32", 3.4028235e38_F32.to_string, "3.4028235e38");;
            assert_eq(|_|"the least positive F32", 1.4e-45_F32.to_string, "1.0e-45");;

            // The widest text an `F32` reaches: a sign, `0.`, the five zeros the window's
            // lower edge allows and the eight digits that follow them.
            let widest = -1.0000001e-6_F32;
            assert_eq(|_|"the widest F32 text", widest.to_string, "-0.0000010000001");;
            assert_eq(|_|"the widest F32 text takes 16 bytes", widest.to_string.@size, 16);;

            // An `F32` that is not finite goes through a translation unit of its own.
            let inf_f32 = 1.0_F32 / 0.0_F32;
            assert_eq(|_|"an F32 infinity", inf_f32.to_string, "inf");;
            assert_eq(|_|"a negative F32 infinity", (0.0_F32 - inf_f32).to_string, "-inf");;
            assert_eq(|_|"an F32 NaN", (inf_f32 - inf_f32).to_string, "nan");;

            // Reading any of these texts back gives the number it was written from, which is what
            // the shortest digits are chosen for.
            let values = [
                1.0, 0.1, 1.0 / 3.0, 1.0e300, 1.0e-10, 123456.789, -0.0, 0.0, 1.0e15, 1.0e16,
                1.0e-5, 5.0e-324, 1.7976931348623157e308, -2.2250738585072014e-308, 3.0e-7
            ];
            assert_eq(|_|"every F64 text reads back as the number it was written from",
                      values.to_iter.fold(true, |v, acc| acc && v.round_trips_f64), true);;

            let values : Array F32 = [
                1.0_F32, 0.1_F32, 1.0_F32 / 3.0_F32, 3.14159_F32, 1.0e12_F32, 1.0e13_F32,
                1.0e-6_F32, 3.4028235e38_F32, 1.4e-45_F32, -0.0_F32
            ];
            assert_eq(|_|"every F32 text reads back as the number it was written from",
                      values.to_iter.fold(true, |v, acc| acc && v.round_trips_f32), true);;

            pure()
        );
    "#;
    test_source(&source, Configuration::develop_mode());
}

/// Pins the text `to_string_precision` writes at precision 0, at 255, and for the widest `F32`
/// and `F64`, whose whole part is the widest either type reaches.
#[test]
pub fn test_float_to_string_precision() {
    let source = r#"
        module Main; 
        main : IO ();
        main = (
            let x = 3.14_F32;
            assert_eq(|_|"case to_string_precision F32 0", x.to_string_precision(0_U8), "3");;
            assert_eq(|_|"case to_string_precision F32 255", x.to_string_precision(255_U8), "3.140000104904174804687500000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000");;

            let x = -3.14;
            assert_eq(|_|"case to_string_precision F64 0", x.to_string_precision(0_U8), "-3");;
            assert_eq(|_|"case to_string_precision F64 255", x.to_string_precision(255_U8), "-3.140000000000000124344978758017532527446746826171875000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000");;

            // The widest text this writes for a `F32`: the least one, whose whole part takes
            // 39 digits, with a sign before it and 255 places behind the point.
            let widest = -3.4028235e38_F32;
            let text = widest.to_string_precision(255_U8);
            assert_eq(|_|"the widest F32 text is a sign, 39 digits, a point and 255 places",
                      text.@size, 1 + 39 + 1 + 255);;
            assert_eq(|_|"the widest F32 text opens with the digits of the least F32",
                      text.get_sub(0, 20), "-3402823466385288598");;
            assert_eq(|_|"the widest F32 text ends in the places behind its point",
                      text.get_sub(text.@size - 6, text.@size), "000000");;

            // The widest text this writes for a `F64`: the least one, whose whole part takes
            // 309 digits, with a sign before it and 255 places behind the point.
            let widest = -1.7976931348623157e308;
            let text = widest.to_string_precision(255_U8);
            assert_eq(|_|"the widest F64 text is a sign, 309 digits, a point and 255 places",
                      text.@size, 1 + 309 + 1 + 255);;
            assert_eq(|_|"the widest F64 text opens with the digits of the least F64",
                      text.get_sub(0, 20), "-1797693134862315708");;
            assert_eq(|_|"the widest F64 text ends in the places behind its point",
                      text.get_sub(text.@size - 6, text.@size), "000000");;

            pure()
        );
    "#;
    test_source(&source, Configuration::develop_mode());
}

/// Every text `to_string` writes for a number other than zero reads back as the number it was
/// written from, and every text `to_string`, `to_string_precision` and `to_string_exp_precision`
/// write, at a precision of 1 or more, is spelled as a floating point literal of Fix. The walk
/// crosses both edges of the window `to_string` writes the point positionally in, at every scale
/// either type reaches.
#[test]
pub fn test_float_texts_are_literals_and_the_shortest_reads_back_across_every_decade() {
    let source = r#"
        module Main;

        // `v` and a value just above and just below it.
        //
        // # Parameters
        // * `v` - The number to take the neighbours of.
        neighbours_f64 : F64 -> Array F64;
        neighbours_f64 = |v| [v, v * (1.0 + 1.0e-15), v * (1.0 - 1.0e-15)];

        // `v` and a value just above and just below it.
        //
        // # Parameters
        // * `v` - The number to take the neighbours of.
        neighbours_f32 : F32 -> Array F32;
        neighbours_f32 = |v| [v, v * (1.0_F32 + 1.0e-6_F32), v * (1.0_F32 - 1.0e-6_F32)];

        // Whether reading the text of `v` back gives `v`.
        //
        // # Parameters
        // * `v` - The number to write and read back.
        round_trips_f64 : F64 -> Bool;
        round_trips_f64 = |v| (
            let back : Result ErrMsg F64 = v.to_string.from_string;
            match back { ok(w) => w == v, err(_) => false }
        );

        // Whether reading the text of `v` back gives `v`.
        //
        // # Parameters
        // * `v` - The number to write and read back.
        round_trips_f32 : F32 -> Bool;
        round_trips_f32 = |v| (
            let back : Result ErrMsg F32 = v.to_string.from_string;
            match back { ok(w) => w == v, err(_) => false }
        );

        // Returns the index just past the run of digits that starts at `i` in `bytes`, or `none()`
        // when no digit is at `i`.
        //
        // # Parameters
        // * `bytes` - The text, without its null.
        // * `i` - Where the digits start.
        skip_digits : Array U8 -> I64 -> Option I64;
        skip_digits = |bytes, i| (
            let j = loop(i, |j|
                if j < bytes.get_size && '0' <= bytes.@(j) && bytes.@(j) <= '9' { continue $ j + 1 }
                else { break $ j }
            );
            if j == i { none() } else { some(j) }
        );

        // Whether `text` is spelled as a floating point literal of Fix: an optional `-`, digits, a
        // point and digits, then optionally `e`, an optional `-` and digits.
        //
        // # Parameters
        // * `text` - The text to look at.
        is_float_literal : String -> Bool;
        is_float_literal = |text| (
            let bytes = text.get_bytes.get_sub(0, text.get_size);
            let size = bytes.get_size;
            let is_at = |i, c| i < size && bytes.@(i) == c;
            let past_minus = |i| if is_at(i, '-') { i + 1 } else { i };
            // The index past the digits, the point and the digits after it.
            let past_point = skip_digits(bytes, past_minus(0)).bind(|i|
                if is_at(i, '.') { skip_digits(bytes, i + 1) } else { none() }
            );
            match past_point {
                none() => false,
                some(i) => i == size || (is_at(i, 'e') && skip_digits(bytes, past_minus(i + 1)) == some(size))
            }
        );

        // Whether every text `to_string`, `to_string_precision` and `to_string_exp_precision` write
        // for `v`, at a precision of 1 or more, is a floating point literal.
        //
        // # Parameters
        // * `v` - The number to write.
        texts_are_literals_f64 : F64 -> Bool;
        texts_are_literals_f64 = |v| [
            v.to_string, v.to_string_precision(1_U8), v.to_string_exp_precision(1_U8), v.to_string_exp
        ].to_iter.fold(true, |text, acc| acc && text.is_float_literal);

        // Whether every text `to_string`, `to_string_precision` and `to_string_exp_precision` write
        // for `v`, at a precision of 1 or more, is a floating point literal.
        //
        // # Parameters
        // * `v` - The number to write.
        texts_are_literals_f32 : F32 -> Bool;
        texts_are_literals_f32 = |v| [
            v.to_string, v.to_string_precision(1_U8), v.to_string_exp_precision(1_U8), v.to_string_exp
        ].to_iter.fold(true, |text, acc| acc && text.is_float_literal);

        main : IO ();
        main = (
            // `is_float_literal` accepts a literal with or without a power of ten, and rejects a
            // text with no point or with no digit after it.
            assert_eq(|_|"a literal with a power of ten", "-1.5e-10".is_float_literal, true);;
            assert_eq(|_|"a literal without one", "0.25".is_float_literal, true);;
            assert_eq(|_|"no point before the power of ten", "1e300".is_float_literal, false);;
            assert_eq(|_|"no digit after the point", "1.".is_float_literal, false);;

            // Every power of ten an `F64` reaches, the subnormal ones included.
            let ok = Iterator::range(-323, 309).fold(true, |e, acc|
                let p = Iterator::range(0, e.abs).fold(1.0, |_, x| if e < 0 { x / 10.0 } else { x * 10.0 });
                [p, -p].to_iter.fold(acc, |v, acc|
                    neighbours_f64(v).to_iter.fold(acc, |w, acc| acc && w.round_trips_f64 && w.texts_are_literals_f64)
                )
            );
            assert_eq(|_|"every F64 decade reads back as what it was written from, and every text of it is a literal", ok, true);;

            // Every power of ten an `F32` reaches, the subnormal ones included.
            let ok = Iterator::range(-44, 39).fold(true, |e, acc|
                let p = Iterator::range(0, e.abs).fold(1.0_F32, |_, x| if e < 0 { x / 10.0_F32 } else { x * 10.0_F32 });
                [p, -p].to_iter.fold(acc, |v, acc|
                    neighbours_f32(v).to_iter.fold(acc, |w, acc| acc && w.round_trips_f32 && w.texts_are_literals_f32)
                )
            );
            assert_eq(|_|"every F32 decade reads back as what it was written from, and every text of it is a literal", ok, true);;

            pure()
        );
    "#;
    test_source(&source, Configuration::develop_mode());
}

/// Every text `Std` writes for a floating point number, and the text `from_string` reads, is spelled
/// with a point, whatever `LC_NUMERIC` the program is running under. C's `strtod` follows the
/// locale, and this test uses that to prove the locale it set took effect rather than passing on a
/// machine where the locale is absent.
#[test]
pub fn test_float_text_is_read_and_written_under_one_locale() {
    let source = r#"
        module Main;

        // Asks the C library to run under `name`, for the category numbered `category`.
        //
        // # Parameters
        // * `category` - `LC_NUMERIC`, which is 1 where the C library is glibc's and 4 where it is
        //   Apple's. The other of the two names a category this test does not read.
        // * `name` - The locale to run under.
        set_locale : I32 -> String -> IO ();
        set_locale = |category, name| (
            name.borrow_c_str_io(|p| FFI_CALL_IO[Ptr setlocale(I32, Ptr), category, p]).forget
        );

        // The locales whose decimal point is a comma that a machine is likely to carry.
        candidates : Array String;
        candidates = [
            "de_DE.UTF-8", "de_DE.utf8", "fr_FR.UTF-8", "fr_FR.utf8", "en_DK.UTF-8", "en_DK.utf8"
        ];

        // What C's `strtod` reads from `text`, under the locale the program is running under.
        //
        // # Parameters
        // * `text` - The text to read.
        c_strtod : String -> IO F64;
        c_strtod = |text| (
            text.borrow_c_str_io(|p| FFI_CALL_IO[CDouble strtod(Ptr, Ptr), p, nullptr])
        );

        main : IO ();
        main = (
            // Walk the candidates until C's `strtod` reads a comma as the point, which is what
            // says the locale took.
            let took = *candidates.to_iter.fold_m(false, |name, took|
                if took { true.pure };
                set_locale(1_I32, name);;
                set_locale(4_I32, name);;
                (*c_strtod("1,5") == 1.5).pure
            );

            if !took {
                eprintln("Skipping the locale check: this machine carries no locale whose decimal point is a comma.");;
                pure()
            };

            // Under that locale, the two texts `Std` owns are still written and read with a point.
            assert_eq(|_|"to_string writes a point under a comma locale", 1.5.to_string, "1.5");;
            let back : Result ErrMsg F64 = 1.5.to_string.from_string;
            assert_eq(|_|"from_string reads a point under a comma locale", back.as_ok, 1.5);;
            assert_eq(|_|"an F32 text is written with a point too", 1.5_F32.to_string, "1.5");;
            let back : Result ErrMsg F32 = 1.5_F32.to_string.from_string;
            assert_eq(|_|"an F32 text is read with a point too", back.as_ok, 1.5_F32);;

            // The texts with a given number of places are written with a point as well, so
            // `from_string` reads them back.
            assert_eq(|_|"to_string_precision writes a point", 1.5.to_string_precision(1_U8), "1.5");;
            assert_eq(|_|"to_string_exp writes a point", 1.5.to_string_exp, "1.500000e0");;
            assert_eq(|_|"to_string_exp_precision writes a point", 1.5.to_string_exp_precision(1_U8), "1.5e0");;
            assert_eq(|_|"F32 to_string_precision writes a point", 1.5_F32.to_string_precision(1_U8), "1.5");;
            assert_eq(|_|"F32 to_string_exp writes a point", 1.5_F32.to_string_exp, "1.500000e0");;
            assert_eq(|_|"F32 to_string_exp_precision writes a point", 1.5_F32.to_string_exp_precision(1_U8), "1.5e0");;
            let back : Result ErrMsg F64 = 1.5.to_string_precision(3_U8).from_string;
            assert_eq(|_|"from_string reads what to_string_precision wrote", back.as_ok, 1.5);;
            let back : Result ErrMsg F64 = 1.5.to_string_exp.from_string;
            assert_eq(|_|"from_string reads what to_string_exp wrote", back.as_ok, 1.5);;

            pure()
        );
    "#;
    test_source(&source, Configuration::develop_mode());
}

/// `from_string` into `F64` and `F32` reads a decimal number with an optional sign, point and power
/// of ten, rounded to the nearest number of the type, and the names of the infinities and of NaN.
/// A text naming a number too large for the type, or one other than zero too small to hold at all,
/// is reported as out of range; any other text is reported as malformed, a hexadecimal one among
/// them.
#[test]
pub fn test_float_from_string_reads_decimal_texts() {
    let source = r#"
        module Main;

        // Reads `text` as the type of the first argument, and asserts that the answer, written as
        // text, or the error message is `expected`.
        expect : [a : FromString, a : ToString] a -> String -> String -> IO ();
        expect = |_, text, expected| (
            let read : Result ErrMsg a = text.from_string;
            let actual = if read.is_ok { read.as_ok.to_string } else { read.as_err };
            assert_eq(|_|"reading \"" + text + "\"", actual, expected)
        );

        out_of_range : String -> String;
        out_of_range = |text| "Failed to convert string to number (out of range): " + text;

        malformed : String -> String;
        malformed = |text| "Failed to convert string to number (invalid format): " + text;

        main : IO ();
        main = (
            // The shapes a decimal number takes.
            expect(0.0, "3.14", "3.14");;
            expect(0.0, "+1e3", "1000.0");;
            expect(0.0, "-2.5E-3", "-0.0025");;
            expect(0.0, ".5", "0.5");;
            expect(0.0, "5.", "5.0");;
            expect(0.0, "-0", "-0.0");;
            expect(0.0, "0e999999999999999999", "0.0");;

            // The digits beyond what the type holds still decide the rounding: the first text is
            // the midpoint between 1 and the next `F64` above it, which rounds to the even one,
            // and the second is a hair above that midpoint.
            expect(0.0, "1.00000000000000011102230246251565404236316680908203125", "1.0");;
            expect(0.0, "1.00000000000000011102230246251565404236316680908203125000000000000000001", "1.0000000000000002");;

            // A number between the least subnormal and the greatest finite number is read, and
            // one beyond either is out of range.
            expect(0.0, "5e-324", "5.0e-324");;
            expect(0.0, "1.7976931348623157e308", "1.7976931348623157e308");;
            expect(0.0, "1e-400", out_of_range("1e-400"));;
            expect(0.0, "-1e400", out_of_range("-1e400"));;
            expect(0.0_F32, "1e-45", "1.0e-45");;
            expect(0.0_F32, "3.4028235e38", "3.4028235e38");;
            expect(0.0_F32, "1e-50", out_of_range("1e-50"));;
            expect(0.0_F32, "3.5e38", out_of_range("3.5e38"));;

            // Each range ends where the nearest number of the type becomes zero or an infinity: at
            // half the least subnormal, and halfway from the greatest finite number to the next
            // power of two. A text inside either end is read as the number it rounds to.
            expect(0.0, "3e-324", "5.0e-324");;
            expect(0.0, "2e-324", out_of_range("2e-324"));;
            expect(0.0, "1.7976931348623158e308", "1.7976931348623157e308");;
            expect(0.0, "1.797693134862315808e308", out_of_range("1.797693134862315808e308"));;
            expect(0.0_F32, "8e-46", "1.0e-45");;
            expect(0.0_F32, "7e-46", out_of_range("7e-46"));;
            expect(0.0_F32, "3.4028235677e38", "3.4028235e38");;
            expect(0.0_F32, "3.4028235678e38", out_of_range("3.4028235678e38"));;

            // An `F32` is rounded from the text itself: this one lies a quarter of the least
            // subnormal from the answer and three quarters from the number below it.
            let text = "0.0000000000000000000000000000000000000063045493406544889317960527914668501756929742366064834797205325642109586224692829858895493089221417903900146484375";
            let read : Result ErrMsg F32 = text.from_string;
            assert_eq(|_|"an F32 near a subnormal midpoint", read.as_ok.to_bytes, [0x85_U8, 0xa6_U8, 0x44_U8, 0x00_U8]);;

            // The infinities and NaN, in any case.
            expect(0.0, "inf", "inf");;
            expect(0.0, "-Infinity", "-inf");;
            expect(0.0_F32, "+INF", "inf");;
            expect(0.0, "NaN", "nan");;
            expect(0.0, "-nan(payload_1)", "nan");;
            expect(0.0, "nan()", "nan");;

            // What is not one of those texts.
            expect(0.0, "", malformed(""));;
            expect(0.0, ".", malformed("."));;
            expect(0.0, "1e", malformed("1e"));;
            expect(0.0, "1e+", malformed("1e+"));;
            expect(0.0, " 1", malformed(" 1"));;
            expect(0.0, "1 ", malformed("1 "));;
            expect(0.0, "1,5", malformed("1,5"));;
            expect(0.0, "infinit", malformed("infinit"));;
            expect(0.0, "nan(", malformed("nan("));;
            expect(0.0, "nan(a-b)", malformed("nan(a-b)"));;
            expect(0.0, "0x1p3", malformed("0x1p3"));;
            expect(0.0_F32, "1e400x", malformed("1e400x"));;

            pure()
        );
    "#;
    test_source(&source, Configuration::develop_mode());
}

/// The head of a test source: the `Main` module declaration followed by assertions on what
/// `from_string` reads from a text into `F64` and `F32`. `expect_f64` and `expect_f32` compare the
/// bits of the number read, and `expect_out_of_range` and `expect_malformed` the error reported.
const MAIN_MODULE_WITH_FLOAT_READING_ASSERTIONS: &str = r#"
        module Main;

        expect_f64 : String -> U64 -> IO ();
        expect_f64 = |text, bits| (
            let read : Result ErrMsg F64 = text.from_string;
            assert_eq(|_|"reading \"" + text + "\"", read.as_ok.to_bits, bits)
        );

        expect_f32 : String -> U32 -> IO ();
        expect_f32 = |text, bits| (
            let read : Result ErrMsg F32 = text.from_string;
            assert_eq(|_|"reading \"" + text + "\"", read.as_ok.to_bits, bits)
        );

        // Asserts that reading `text` as the type of the first argument reports it out of range.
        expect_out_of_range : [a : FromString] a -> String -> IO ();
        expect_out_of_range = |_, text| (
            let read : Result ErrMsg a = text.from_string;
            assert_eq(|_|"reading \"" + text + "\"", read.as_err, "Failed to convert string to number (out of range): " + text)
        );

        // Asserts that reading `text` as the type of the first argument reports it malformed.
        expect_malformed : [a : FromString] a -> String -> IO ();
        expect_malformed = |_, text| (
            let read : Result ErrMsg a = text.from_string;
            assert_eq(|_|"reading \"" + text + "\"", read.as_err, "Failed to convert string to number (invalid format): " + text)
        );
"#;

/// `from_string` into `F64` and `F32` rounds a text by all of its digits where the first 19 do not
/// decide the answer. Each pair of texts lies just below and just above the midpoint between two
/// neighbouring numbers, written with 25 digits, at powers of ten for which the reading multiplies
/// by `5 ^ 135` once or twice. Then come the midpoint between two subnormal `F64`s, whose
/// 768 digits tie to the even neighbour, and the same text with a 1 at its 800th digit, past the 769
/// digits the reading compares one by one; and texts whose fractional part ends inside or after a
/// group of eight or four digits, which the reading takes at once.
#[test]
pub fn test_float_from_string_rounds_by_every_digit() {
    let source = MAIN_MODULE_WITH_FLOAT_READING_ASSERTIONS.to_string()
        + r#"
        main : IO ();
        main = (
            expect_f64("1.000000000000000054715201e200", 7598952565167317594_U64);;
            expect_f64("1.000000000000000054715202e200", 7598952565167317595_U64);;
            expect_f64("1.000000000000000054621150e-200", 1614679632300144556_U64);;
            expect_f64("1.000000000000000054621151e-200", 1614679632300144557_U64);;
            expect_f64("1.000000000000000126855605e300", 9094988921128908188_U64);;
            expect_f64("1.000000000000000126855606e300", 9094988921128908189_U64);;
            expect_f64("3.000000000000000572520039e-300", 126121232842798723_U64);;
            expect_f64("3.000000000000000572520040e-300", 126121232842798724_U64);;
            expect_f64("0.0000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000222507385850720064199176395546258779936602667813027328296362349540005779643539444484102225369938322261431279727704724131030539099297686371887094685146802422296858397735918514102854036197547684430319581327346934820113042116530855453208314936760676083249201067093840472615434740825730172168377656439210106482391161721588524757602313035270771562002841775343298712758123539074213191978739083589771549597066404661620550578925994422322342444472859570416955675758542375241712413480599907313780801813381104948904668664894425583448890100825972149614710420439919855653569753100552319354486638980954850896040660352681852824502078615102443513620912377597978521535770387775045705684361475530270683064113556748943345076587312006145811358486831521563686919762403704226016998291015625", 4503599627370494_U64);;
            expect_f64("0.000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000022250738585072006419917639554625877993660266781302732829636234954000577964353944448410222536993832226143127972770472413103053909929768637188709468514680242229685839773591851410285403619754768443031958132734693482011304211653085545320831493676067608324920106709384047261543474082573017216837765643921010648239116172158852475760231303527077156200284177534329871275812353907421319197873908358977154959706640466162055057892599442232234244447285957041695567575854237524171241348059990731378080181338110494890466866489442558344889010082597214961471042043991985565356975310055231935448663898095485089604066035268185282450207861510244351362091237759797852153577038777504570568436147553027068306411355674894334507658731200614581135848683152156368691976240370422601699829101562500000000000000000000000000000001", 4503599627370495_U64);;
            expect_f32("1.000000052826398082833850e30", 1900671690_U32);;
            expect_f32("1.000000052826398082833851e30", 1900671691_U32);;
            expect_f32("1.000000050190850883862551e-30", 228737632_U32);;
            expect_f32("1.000000050190850883862552e-30", 228737633_U32);;
            expect_f64("0.1234567", 4593560413433027186_U64);;
            expect_f64("0.12345678", 4593560419197634709_U64);;
            expect_f64("0.123456789", 4593560419846153055_U64);;
            expect_f64("0.123456789012", 4593560419847017746_U64);;
            expect_f64("0.1234567890123", 4593560419847039364_U64);;
            expect_f64("1.12345678e5", 4682456749416285995_U64);;
            expect_f64("1.1234e5", 4682456359227097088_U64);;
            expect_f64("1.123e5", 4682453610448027648_U64);;
            expect_f64("0.000000001", 4472406533629990549_U64);;
            pure()
        );
    "#;
    test_source(&source, Configuration::develop_mode());
}

/// `from_string` into `F64` and `F32` rounds a text whose integer part holds more than 19 significant
/// digits by all of its digits: a midpoint between two neighbouring `F64`s written as an integer,
/// which ties to the even one, and the same integer with a digit past the point; midpoints written
/// as integers longer than the digits the reading compares one by one, 114 for `F32` and 769 for
/// `F64`, with and without a 1 past them; and the integers on either side of the midpoint between
/// the greatest finite number and the next power of two, the midpoint itself tying to an infinity,
/// which is out of range.
#[test]
pub fn test_float_from_string_rounds_a_long_integer_part_by_every_digit() {
    let source = MAIN_MODULE_WITH_FLOAT_READING_ASSERTIONS.to_string()
        + r#"
        main : IO ();
        main = (
            expect_f64("1180591620717411434496", 4922434392715952128_U64);;
            expect_f64("1180591620717411434497", 4922434392715952129_U64);;
            expect_f64("1180591620717411434496.000000000000000000001", 4922434392715952129_U64);;
            expect_f32("100000005960464477539062500000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000e-125", 1065353216_U32);;
            expect_f32("100000005960464477539062500000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000001e-125", 1065353217_U32);;
            expect_f64("1000000000000000111022302462515654042363166809082031250000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000e-774", 4607182418800017408_U64);;
            expect_f64("1000000000000000111022302462515654042363166809082031250000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000001e-774", 4607182418800017409_U64);;
            expect_f64("179769313486231580793728971405303415079934132710037826936173778980444968292764750946649017977587207096330286416692887910946555547851940402630657488671505820681908902000708383676273854845817711531764475730270069855571366959622842914819860834936475292719074168444365510704342711559699508093042880177904174497791", 9218868437227405311_U64);;
            expect_out_of_range(0.0, "179769313486231580793728971405303415079934132710037826936173778980444968292764750946649017977587207096330286416692887910946555547851940402630657488671505820681908902000708383676273854845817711531764475730270069855571366959622842914819860834936475292719074168444365510704342711559699508093042880177904174497792");;
            expect_f32("340282356779733661637539395458142568447", 2139095039_U32);;
            expect_out_of_range(0.0_F32, "340282356779733661637539395458142568448");;
            pure()
        );
    "#;
    test_source(&source, Configuration::develop_mode());
}

/// `from_string` into `F64` and `F32` reports as malformed a text whose fractional part holds, among
/// the eight or four bytes the reading takes at once, a byte next to the digits: `/` and `:`, which
/// precede and follow them, and a byte of a character other than ASCII.
#[test]
pub fn test_float_from_string_rejects_a_byte_next_to_the_digits_in_a_group() {
    let source = MAIN_MODULE_WITH_FLOAT_READING_ASSERTIONS.to_string()
        + r#"
        main : IO ();
        main = (
            expect_malformed(0.0, "0.1234567:");;
            expect_malformed(0.0, "0.1234/678");;
            expect_malformed(0.0, "0.123456é");;
            expect_malformed(0.0, "0.123:");;
            expect_malformed(0.0_F32, "0.12/4");;
            expect_malformed(0.0_F32, "0.12345678123:");;
            pure()
        );
    "#;
    test_source(&source, Configuration::develop_mode());
}

/// `from_string` into `F64` and `F32` reads a power of ten written with `+`, and reports a power of
/// ten too large for `I64`, `2 ^ 64 + 5`, as out of range whichever its sign.
#[test]
pub fn test_float_from_string_reads_a_power_of_ten_of_any_length() {
    let source = MAIN_MODULE_WITH_FLOAT_READING_ASSERTIONS.to_string()
        + r#"
        main : IO ();
        main = (
            let read : Result ErrMsg F64 = "1e+5".from_string;
            assert_eq(|_|"reading \"1e+5\"", read.as_ok, 100000.0);;
            let read : Result ErrMsg F32 = "2.5E+3".from_string;
            assert_eq(|_|"reading \"2.5E+3\"", read.as_ok, 2500.0_F32);;
            expect_out_of_range(0.0, "1e18446744073709551621");;
            expect_out_of_range(0.0, "1e-18446744073709551621");;
            expect_out_of_range(0.0_F32, "1e18446744073709551621");;
            expect_out_of_range(0.0_F32, "1e-18446744073709551621");;
            pure()
        );
    "#;
    test_source(&source, Configuration::develop_mode());
}

/// Pins the exponential text `to_string_exp` writes: six places, and the widest exponent each type
/// reaches -- a negative one of two digits for `F32` and of three for `F64`.
#[test]
pub fn test_float_to_string_exp() {
    let source = r#"
        module Main; 
        main : IO ();
        main = (
            let x = 123.45_F32;
            assert_eq(|_|"case to_string_exp F32", x.to_string_exp, "1.234500e2");;

            let x = -123.45_F64;
            assert_eq(|_|"case to_string_exp F64", x.to_string_exp, "-1.234500e2");;

            // The widest text this writes for a `F32`: the greatest negative one, with a sign
            // before it, 6 places and a negative two-digit exponent.
            let widest = -1.4e-45_F32;
            assert_eq(|_|"the widest F32 text is a sign, a digit, a point, 6 places and `e-45`",
                      widest.to_string_exp, "-1.401298e-45");;

            // The widest text this writes for a `F64`: the greatest negative one, with a sign
            // before it, 6 places and a negative three-digit exponent.
            let widest = -5.0e-324;
            assert_eq(|_|"the widest F64 text is a sign, a digit, a point, 6 places and `e-324`",
                      widest.to_string_exp, "-4.940656e-324");;

            pure()
        );
    "#;
    test_source(&source, Configuration::develop_mode());
}

/// Pins the exponential text `to_string_exp_precision` writes at precision 0, at 255, and for the
/// widest `F32` and `F64`, whose exponent is the widest either type reaches.
#[test]
pub fn test_float_to_string_exp_precision() {
    let source = r#"
        module Main; 
        main : IO ();
        main = (
            let x = 123.45_F32;
            assert_eq(|_|"", x.to_string_exp_precision(0_U8), "1e2");;
            assert_eq(|_|"", x.to_string_exp_precision(255_U8), "1.234499969482421875000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000e2");;

            let x = -123.45_F64;
            assert_eq(|_|"", x.to_string_exp_precision(0_U8), "-1e2");;
            assert_eq(|_|"", x.to_string_exp_precision(255_U8), "-1.234500000000000028421709430404007434844970703125000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000e2");;

            // The widest text this writes for a `F32`: the greatest negative one, with a sign before
            // it, 255 places behind the point and a negative two-digit exponent.
            let widest = -1.4e-45_F32;
            let text = widest.to_string_exp_precision(255_U8);
            assert_eq(|_|"the widest F32 text is a sign, a digit, a point, 255 places and `e-45`",
                      text.@size, 1 + 1 + 1 + 255 + 4);;
            assert_eq(|_|"the widest F32 text opens with the digits of the greatest negative F32",
                      text.get_sub(0, 20), "-1.40129846432481707");;
            assert_eq(|_|"the widest F32 text ends in its exponent",
                      text.get_sub(text.@size - 6, text.@size), "00e-45");;

            // The widest text this writes for a `F64`: the greatest negative one, with a sign before
            // it, 255 places behind the point and a negative three-digit exponent.
            let widest = -5.0e-324;
            let text = widest.to_string_exp_precision(255_U8);
            assert_eq(|_|"the widest F64 text is a sign, a digit, a point, 255 places and `e-324`",
                      text.@size, 1 + 1 + 1 + 255 + 5);;
            assert_eq(|_|"the widest F64 text opens with the digits of the greatest negative F64",
                      text.get_sub(0, 20), "-4.94065645841246544");;
            assert_eq(|_|"the widest F64 text ends in its exponent",
                      text.get_sub(text.@size - 6, text.@size), "6e-324");;

            pure()
        );
    "#;
    test_source(&source, Configuration::develop_mode());
}

/// Pins the text the functions writing a given number of places write for a number that is not
/// finite: `inf` and `-inf`, which `from_string` reads back, and `nan`.
#[test]
pub fn test_float_to_string_precision_of_non_finite_numbers() {
    let source = r#"
        module Main;
        main : IO ();
        main = (
            let inf = F64::infinity;
            let nan = inf - inf;
            let texts = [
                inf.to_string_precision(2_U8), (-inf).to_string_precision(2_U8), nan.to_string_precision(2_U8),
                inf.to_string_exp, (-inf).to_string_exp, nan.to_string_exp,
                inf.to_string_exp_precision(2_U8), (-inf).to_string_exp_precision(2_U8), nan.to_string_exp_precision(2_U8)
            ];
            assert_eq(|_|"F64", texts, ["inf", "-inf", "nan", "inf", "-inf", "nan", "inf", "-inf", "nan"]);;

            let inf = F32::infinity;
            let nan = inf - inf;
            let texts = [
                inf.to_string_precision(2_U8), (-inf).to_string_precision(2_U8), nan.to_string_precision(2_U8),
                inf.to_string_exp, (-inf).to_string_exp, nan.to_string_exp,
                inf.to_string_exp_precision(2_U8), (-inf).to_string_exp_precision(2_U8), nan.to_string_exp_precision(2_U8)
            ];
            assert_eq(|_|"F32", texts, ["inf", "-inf", "nan", "inf", "-inf", "nan", "inf", "-inf", "nan"]);;

            let back : Result ErrMsg F64 = (-F64::infinity).to_string_precision(2_U8).from_string;
            assert_eq(|_|"from_string reads the negative infinity back", back.as_ok, -F64::infinity);;

            pure()
        );
    "#;
    test_source(&source, Configuration::develop_mode());
}

/// Pins the text the functions writing a given number of places write where rounding carries
/// through every digit: the carry adds a leading `1`, moving the point one place to the right, and
/// with a power of ten it raises the power.
#[test]
pub fn test_float_to_string_precision_carries_into_a_new_digit() {
    let source = r#"
        module Main;
        main : IO ();
        main = (
            assert_eq(|_|"9.5 to 0 places", 9.5.to_string_precision(0_U8), "10");;
            assert_eq(|_|"99.96 to 1 place", 99.96.to_string_precision(1_U8), "100.0");;
            assert_eq(|_|"-99.96 to 1 place", (-99.96).to_string_precision(1_U8), "-100.0");;
            assert_eq(|_|"0.96 to 1 place", 0.96.to_string_precision(1_U8), "1.0");;
            assert_eq(|_|"F32 99.96 to 1 place", 99.96_F32.to_string_precision(1_U8), "100.0");;

            assert_eq(|_|"9.5 to 0 places with a power of ten", 9.5.to_string_exp_precision(0_U8), "1e1");;
            assert_eq(|_|"99.96 to 1 place with a power of ten", 99.96.to_string_exp_precision(1_U8), "1.0e2");;
            assert_eq(|_|"-9.96 to 1 place with a power of ten", (-9.96).to_string_exp_precision(1_U8), "-1.0e1");;
            assert_eq(|_|"9.9999996 with the default places", 9.9999996.to_string_exp, "1.000000e1");;
            assert_eq(|_|"F32 99.96 to 1 place with a power of ten", 99.96_F32.to_string_exp_precision(1_U8), "1.0e2");;
            pure()
        );
    "#;
    test_source(&source, Configuration::develop_mode());
}

/// Pins how the functions writing a given number of places round a number lying exactly halfway
/// between two texts: to the one whose last digit is even, at a precision of 0 and above it, and
/// positionally and with a power of ten. A number whose magnitude is just below a half rounds to
/// zero.
#[test]
pub fn test_float_to_string_precision_rounds_a_tie_to_even() {
    let source = r#"
        module Main;
        main : IO ();
        main = (
            assert_eq(|_|"positional ties at 0 places",
                      [0.5, 1.5, 2.5, 3.5, -0.5, -2.5].map(to_string_precision(0_U8)),
                      ["0", "2", "2", "4", "-0", "-2"]);;
            assert_eq(|_|"just below a half at 0 places",
                      [0.49999999999999994, -0.4].map(to_string_precision(0_U8)),
                      ["0", "-0"]);;
            assert_eq(|_|"positional ties at 2 places",
                      [0.125, 0.375, -0.625].map(to_string_precision(2_U8)),
                      ["0.12", "0.38", "-0.62"]);;
            assert_eq(|_|"ties with a power of ten at 0 places",
                      [2.5, 3.5, 25.0, 0.25, -9.5].map(to_string_exp_precision(0_U8)),
                      ["2e0", "4e0", "2e1", "2e-1", "-1e1"]);;
            assert_eq(|_|"ties with a power of ten at 1 place",
                      [0.125, 1.25, 1.75].map(to_string_exp_precision(1_U8)),
                      ["1.2e-1", "1.2e0", "1.8e0"]);;
            assert_eq(|_|"F32 ties",
                      [0.5_F32.to_string_precision(0_U8), 2.5_F32.to_string_exp_precision(0_U8), 0.375_F32.to_string_precision(2_U8)],
                      ["0", "2e0", "0.38"]);;
            pure()
        );
    "#;
    test_source(&source, Configuration::develop_mode());
}

/// Pins the text the functions writing a given number of places write for zero: a negative zero,
/// and a negative number that rounds to zero, keep their sign, and `from_string` reads the negative
/// zero back.
#[test]
pub fn test_float_to_string_precision_of_zero() {
    let source = r#"
        module Main;
        main : IO ();
        main = (
            assert_eq(|_|"F64 zero",
                      [0.0.to_string_precision(2_U8), 0.0.to_string_exp_precision(3_U8), 0.0.to_string_exp_precision(0_U8)],
                      ["0.00", "0.000e0", "0e0"]);;
            assert_eq(|_|"F64 negative zero",
                      [(-0.0).to_string_precision(2_U8), (-0.0).to_string_exp_precision(0_U8), (-0.0).to_string_exp],
                      ["-0.00", "-0e0", "-0.000000e0"]);;
            assert_eq(|_|"F32 negative zero",
                      [(-0.0_F32).to_string_precision(2_U8), (-0.0_F32).to_string_exp],
                      ["-0.00", "-0.000000e0"]);;
            assert_eq(|_|"zero at 0 places",
                      [0.0.to_string_precision(0_U8), (-0.0).to_string_precision(0_U8), (-0.0_F32).to_string_precision(0_U8)],
                      ["0", "-0", "-0"]);;
            assert_eq(|_|"a negative number rounded to zero", (-0.001).to_string_precision(2_U8), "-0.00");;
            let back : Result ErrMsg F64 = (-0.0).to_string_precision(2_U8).from_string;
            assert_eq(|_|"from_string reads the negative zero back", back.as_ok.to_bytes, (-0.0).to_bytes);;
            pure()
        );
    "#;
    test_source(&source, Configuration::develop_mode());
}

/// Pins the text the functions writing a given number of places write for a subnormal number,
/// whose power of ten is negative and three digits wide, and `from_string` reads it back.
#[test]
pub fn test_float_to_string_precision_of_subnormal_numbers() {
    let source = r#"
        module Main;
        main : IO ();
        main = (
            let least = 4.9406564584124654e-324;
            assert_eq(|_|"the least subnormal with a power of ten", least.to_string_exp, "4.940656e-324");;
            assert_eq(|_|"the least subnormal positionally", least.to_string_precision(2_U8), "0.00");;
            assert_eq(|_|"the least normal with a power of ten",
                      2.2250738585072014e-308.to_string_exp_precision(3_U8), "2.225e-308");;
            let back : Result ErrMsg F64 = least.to_string_exp_precision(20_U8).from_string;
            assert_eq(|_|"from_string reads the least subnormal back", back.as_ok, least);;
            pure()
        );
    "#;
    test_source(&source, Configuration::develop_mode());
}

/// Pins that the functions writing a given number of places write a NaN as `nan` whether its sign
/// bit is clear or set. The NaNs are built from their bits, so each has the same sign on every
/// platform.
#[test]
pub fn test_float_to_string_precision_of_nan_of_either_sign() {
    let source = r#"
        module Main;
        main : IO ();
        main = (
            // `quiet_nan` has its sign bit clear, and the NaN read from bytes that are all `255`
            // has it set.
            let pos = F64::quiet_nan;
            let neg = (from_bytes([255_U8, 255_U8, 255_U8, 255_U8, 255_U8, 255_U8, 255_U8, 255_U8]) : Result ErrMsg F64).as_ok;
            let texts = [
                pos.to_string_precision(2_U8), pos.to_string_exp, pos.to_string_exp_precision(2_U8),
                neg.to_string_precision(2_U8), neg.to_string_exp, neg.to_string_exp_precision(2_U8)
            ];
            assert_eq(|_|"F64", texts, ["nan", "nan", "nan", "nan", "nan", "nan"]);;

            let pos = F32::quiet_nan;
            let neg = (from_bytes([255_U8, 255_U8, 255_U8, 255_U8]) : Result ErrMsg F32).as_ok;
            let texts = [
                pos.to_string_precision(2_U8), pos.to_string_exp, pos.to_string_exp_precision(2_U8),
                neg.to_string_precision(2_U8), neg.to_string_exp, neg.to_string_exp_precision(2_U8)
            ];
            assert_eq(|_|"F32", texts, ["nan", "nan", "nan", "nan", "nan", "nan"]);;
            pure()
        );
    "#;
    test_source(&source, Configuration::develop_mode());
}

/// Under `--check-integer-operations`, `to_string`, `to_string_precision` and
/// `to_string_exp_precision` write every scale of `F64` and `F32` without stopping the program.
/// The shift amounts and the signed arithmetic of the writers depend on the biased exponent alone,
/// so every biased exponent is written, with the least and the greatest stored significand, at the
/// least and the greatest precision. The shortest text and the text with a power of ten at
/// precision 255 read back as the number.
#[test]
pub fn test_float_texts_of_every_exponent_pass_the_integer_operation_checks() {
    let source = r#"
        module Main;

        // Asserts that the texts of `v` can be written, and that the shortest text and the text
        // with a power of ten at precision 255 read back as `v`.
        //
        // # Parameters
        // * `v` - The number to write.
        check_f64 : F64 -> IO ();
        check_f64 = |v| (
            let bits = v.to_bits;
            let back : Result ErrMsg F64 = v.to_string.from_string;
            assert_eq(|_| "shortest of " + bits.to_string, back.as_ok.to_bits, bits);;
            let back : Result ErrMsg F64 = v.to_string_exp_precision(255_U8).from_string;
            assert_eq(|_| "exp of " + bits.to_string, back.as_ok.to_bits, bits);;
            assert(|_| "exp of " + bits.to_string, v.to_string_exp_precision(0_U8).@size > 0);;
            assert(|_| "fixed of " + bits.to_string, v.to_string_precision(0_U8).@size > 0);;
            assert(|_| "fixed of " + bits.to_string, v.to_string_precision(255_U8).@size > 255)
        );

        // Asserts what `check_f64` asserts, for an `F32`.
        //
        // # Parameters
        // * `v` - The number to write.
        check_f32 : F32 -> IO ();
        check_f32 = |v| (
            let bits = v.to_bits;
            let back : Result ErrMsg F32 = v.to_string.from_string;
            assert_eq(|_| "shortest of " + bits.to_string, back.as_ok.to_bits, bits);;
            let back : Result ErrMsg F32 = v.to_string_exp_precision(255_U8).from_string;
            assert_eq(|_| "exp of " + bits.to_string, back.as_ok.to_bits, bits);;
            assert(|_| "exp of " + bits.to_string, v.to_string_exp_precision(0_U8).@size > 0);;
            assert(|_| "fixed of " + bits.to_string, v.to_string_precision(0_U8).@size > 0);;
            assert(|_| "fixed of " + bits.to_string, v.to_string_precision(255_U8).@size > 255)
        );

        main : IO ();
        main = (
            let greatest_64 = 1_U64.shift_left(52_U64) - 1_U64;
            Iterator::range(0, 2047).fold_m((), |e, _| (
                let high = e.u64.shift_left(52_U64);
                // At the biased exponent 0, the significand 0 is a zero, which has no scale.
                let significands = if e == 0 { [1_U64, greatest_64] } else { [0_U64, 1_U64, greatest_64] };
                significands.to_iter.fold_m((), |m, _| check_f64(F64::from_bits(high.bit_or(m))))
            ));;
            let greatest_32 = 1_U32.shift_left(23_U32) - 1_U32;
            Iterator::range(0, 255).fold_m((), |e, _| (
                let high = e.u32.shift_left(23_U32);
                let significands = if e == 0 { [1_U32, greatest_32] } else { [0_U32, 1_U32, greatest_32] };
                significands.to_iter.fold_m((), |m, _| check_f32(F32::from_bits(high.bit_or(m))))
            ));;
            pure()
        );
    "#;
    test_source(source, integer_operations_checked_config());
}

/// Pins the digits `F32::to_string` writes where two texts of the shortest length both read back as
/// the number: the one nearer the number, as `1.4e-45_F32` is written `1.0e-45`. Each of these
/// numbers has a neighbour text one unit lower in the last digit that reads back as it too.
#[test]
pub fn test_float_to_string_of_f32_writes_the_nearest_of_the_shortest_texts() {
    let source = r#"
        module Main;
        main : IO ();
        main = (
            assert_eq(|_|"F32 texts",
                      [578789570.0_F32, 6.7386187e24_F32, 0.89382905_F32, 5.7179215e-37_F32].map(to_string),
                      ["578789570.0", "6.7386187e24", "0.89382905", "5.7179215e-37"]);;
            pure()
        );
    "#;
    test_source(&source, Configuration::develop_mode());
}

/// Pins that `to_string` writes the shortest text that reads back as the number where that text
/// lies on the edge of the numbers reading back as it: halfway to the number below, which reads
/// back as this one because its significand is the even one.
#[test]
pub fn test_float_to_string_takes_the_shortest_text_on_the_edge_of_the_number() {
    let source = r#"
        module Main;
        main : IO ();
        main = (
            // `18014398509481990` lies halfway between this number and the one below it.
            assert_eq(|_|"F64", 1.8014398509481992e16.to_string, "1.801439850948199e16");;
            let back : Result ErrMsg F64 = "1.801439850948199e16".from_string;
            assert_eq(|_|"F64 reads back", back.as_ok, 1.8014398509481992e16);;
            // `36175870` lies halfway between this number and the one below it.
            assert_eq(|_|"F32", 36175872.0_F32.to_string, "36175870.0");;
            let back : Result ErrMsg F32 = "36175870.0".from_string;
            assert_eq(|_|"F32 reads back", back.as_ok, 36175872.0_F32);;
            pure()
        );
    "#;
    test_source(&source, Configuration::develop_mode());
}

/// Pins that the functions writing a given number of places round up where the removed digits
/// begin with a 5 and go on past it: the number lies above the halfway point, so it is no tie,
/// whatever the parity of the digit kept. With a power of ten the removed digits may lie in the
/// whole part, where a number exactly halfway still rounds to the even digit.
#[test]
pub fn test_float_to_string_precision_rounds_up_past_a_half() {
    let source = r#"
        module Main;
        main : IO ();
        main = (
            assert_eq(|_|"positionally",
                      [0.5625.to_string_precision(0_U8), 0.0546875.to_string_precision(1_U8), 0.005859375.to_string_precision(2_U8)],
                      ["1", "0.1", "0.01"]);;
            // `2 ^ -60`, whose digits run on far past the places written.
            assert_eq(|_|"positionally, far below one",
                      8.673617379884035e-19.to_string_precision(38_U8), "0.00000000000000000086736173798840354721");;
            assert_eq(|_|"with a power of ten, past a half in the whole part",
                      [256.0.to_string_exp_precision(0_U8), 65536.0.to_string_exp_precision(0_U8), 6656.0.to_string_exp_precision(1_U8)],
                      ["3e2", "7e4", "6.7e3"]);;
            assert_eq(|_|"with a power of ten, a tie in the whole part", 250.0.to_string_exp_precision(0_U8), "2e2");;
            pure()
        );
    "#;
    test_source(&source, Configuration::develop_mode());
}

/// Pins that the functions writing the text of a floating point number into a byte array write it
/// from the index given, answer with the index after it, and leave the bytes before it alone, a
/// rounding that carries past the first digit included.
#[test]
pub fn test_float_text_writers_write_from_the_index_given() {
    let source = r#"
        module Main;
        main : IO ();
        main = (
            // Each text is written after a `9`, which a carry running past the text would change. The
            // array holds the most bytes each writer can write after the texts before it.
            let writers : Array (I64 -> Array U8 -> (I64, Array U8)) = [
                |at, bytes| F64::_write_fixed_text(at, 1_U8, 9.96, bytes),
                |at, bytes| F64::_write_exp_text(at, 0_U8, 9.7, bytes),
                |at, bytes| F64::_write_exp_text(at, 1_U8, -9.96, bytes),
                |at, bytes| F64::_write_shortest_text(at, -0.00012, bytes),
                |at, bytes| F32::_write_shortest_text(at, 1.0e13_F32, bytes),
                |at, bytes| F64::_write_shortest_text(at, -F64::infinity, bytes),
                |at, bytes| F64::_write_fixed_text(at, 2_U8, -0.0, bytes)
            ];
            let (end, bytes) = writers.to_iter.fold((0, Array::fill(512, 0_U8)), |write, (at, bytes)|
                write(at + 1, bytes.set(at, '9'))
            );
            assert_eq(|_|"the texts written one after another",
                      String::_from_written_bytes((end, bytes)), "910.091e19-1.0e19-0.0001291.0e139-inf9-0.00");;
            pure()
        );
    "#;
    test_source(&source, Configuration::develop_mode());
}

/// Verifies that `loop_lines` reads a file line by line and that `break` ends the loop early:
/// the sum stops at the first line that does not parse as an integer, and an empty file gives
/// the initial value.
#[test]
pub fn test_loop_lines() {
    let source = r#"
    module Main;
    
    sum_up_while : Path -> IOFail I64;
    sum_up_while = |file_path| (
        // Process lines of a file.
        with_file(file_path, "r", |file| (
            loop_lines(file, 0, |cnt, line| (
                // Sum up the number while line can be parsed as an integer.
                let parse_res = from_string(line.strip_last_spaces); // Remove the trailing newline ("\n") and parse as `I64`.
                if parse_res.is_ok {
                    let res = parse_res.as_ok;
                    continue $ cnt + res
                } else {
                    break $ cnt
                }
            ))
        ))
    );
    
    main : IO ();
    main = (
        let file_path = "test_GndeZP399tLX.txt";
        do {
            write_file_string(file_path, ["0", "1", "2", "X", "3", "4"].to_iter.join("\n"));;
            assert_eq(|_|"", *sum_up_while(file_path), 0 + 1 + 2).lift;;

            write_file_string(file_path, ["0", "1", "2", "3", "4"].to_iter.join("\n"));;
            assert_eq(|_|"", *sum_up_while(file_path), 0 + 1 + 2 + 3 + 4).lift;;

            write_file_string(file_path, [].to_iter.join("\n"));;
            assert_eq(|_|"", *sum_up_while(file_path), 0).lift;;

            pure()
        }.try(exit_with_msg(1))
    );
    "#;
    test_source(&source, Configuration::develop_mode());
    remove_file("test_GndeZP399tLX.txt").unwrap();
}

/// Verifies that `Array::get_sub` returns the elements from the start index up to, and
/// excluding, the end index, cuts an end index past the size down to the size, and returns an
/// empty array for an empty range or an empty input, for unboxed and boxed elements.
#[test]
pub fn test_array_get_sub() {
    let source = r#"
    module Main;
        
    main : IO ();
    main = (
        // Unboxed case
        let arr = [0, 1, 2, 3, 4];
        let n = arr.@size;
        assert_eq(|_|"1", arr.get_sub(2, 4), [2, 3]);;
        assert_eq(|_|"2", arr.get_sub(0, 0), []);;
        assert_eq(|_|"3", arr.get_sub(3, n+1), [3, 4]);;
        assert_eq(|_|"4", arr.get_sub(1, n-1), [1, 2, 3]);;
        assert_eq(|_|"5", arr.get_sub(0, n), [0, 1, 2, 3, 4]);;
    
        let arr : Array I64 = [];
        assert_eq(|_|"6", arr.get_sub(2, 4), []);;
    
        // Boxed case
        let arr = [[0], [1], [2], [3], [4]];
        let n = arr.@size;
        assert_eq(|_|"7", arr.get_sub(2, 4), [[2], [3]]);;
        assert_eq(|_|"8", arr.get_sub(0, 0), []);;
        assert_eq(|_|"9", arr.get_sub(3, n+1), [[3], [4]]);;
        assert_eq(|_|"10", arr.get_sub(1, n-1), [[1], [2], [3]]);;
        assert_eq(|_|"11", arr.get_sub(0, n), [[0], [1], [2], [3], [4]]);;
    
        let arr : Array (Array I64) = [];
        assert_eq(|_|"12", arr.get_sub(2, 4), []);;
    
        pure()
    );
    "#;
    test_source(&source, Configuration::develop_mode());
}

/// Verifies that `loop_lines_io` visits every line of a file with its newline, by copying a
/// file line by line and checking that the copy equals the original.
#[test]
pub fn test_loop_lines_io() {
    let source = r#"
    module Main;
        
    main : IO ();
    main = (
        let content1 = "Hello\nWorld!";
        let file1 = "test_MsuHh3QEXKYN.txt";
        let file2 = "test_9A5bu4U57xTd.txt";
        do {
            write_file_string(file1, content1);;

            with_file(file1, "r", |file1| (
                with_file(file2, "w", |file2| (
                    loop_lines_io(file1, (), |_, line| (
                        continue_m $ *write_string(file2, line)
                    ))
                ))
            ));;

            let content2 = *read_file_string(file2);

            assert_eq(|_|"", content2, content1).lift;;

            pure()
        }.try(exit_with_msg(1))
    );
    "#;
    test_source(&source, Configuration::develop_mode());
    remove_file("test_MsuHh3QEXKYN.txt").unwrap();
    remove_file("test_9A5bu4U57xTd.txt").unwrap();
}

/// Verifies that names beginning with the literals `true`, `false` and `nullptr` are read as
/// ordinary global and local names.
#[test]
pub fn test_names_literal_prefix() {
    let source = r#"
    module Main;
    
    true_global_val : I64;
    true_global_val = 42;

    false_global_val : I64;
    false_global_val = 0;

    nullptr_global_val : I64;
    nullptr_global_val = 0;
    
    main : IO ();
    main = (
        let true_local_num = 42;
        let false_local_num = 0;
        let nullptr_local_num = 0;

        assert_eq(|_|"", true_global_val + false_global_val + nullptr_global_val + true_local_num + false_local_num + nullptr_local_num, 42 + 42);;

        pure()
    );
    "#;
    test_source(&source, Configuration::develop_mode());
}

/// Verifies the Takeuchi function `tarai`, a deep non-tail recursion, at `(12, 6, 0)`; the test
/// runs only above the lowest optimization level.
#[test]
pub fn test_tarai() {
    if env_vars::get_max_opt_level() <= FixOptimizationLevel::None {
        // The recursion takes too long without optimization.
        return;
    }
    let source = r#"
    module Main;
    
    tarai : (I64, I64, I64) -> I64;
    tarai = |(x, y, z)| (
        if x <= y {
            y
        } else {
            let a = tarai $ (x-1, y, z);
            let b = tarai $ (y-1, z, x);
            let c = tarai $ (z-1, x, y);
            tarai $ (a, b, c)
        }
    );

    main : IO ();
    main = (
        let n = tarai $ (12, 6, 0);
        assert_eq(|_|"", n, 12);;
        pure()
    );
    "#;
    test_source(&source, Configuration::develop_mode());
}

/// Verifies that the Takeuchi function `tarai`, which recurses deeply through a tuple
/// argument, returns 8 for `(8, 4, 0)`. The input is small enough to run at every optimization
/// level, where `test_tarai` runs only above `None`.
#[test]
pub fn test_tarai_fast() {
    let source = r#"
    module Main;
    
    tarai : (I64, I64, I64) -> I64;
    tarai = |(x, y, z)| (
        if x <= y {
            y
        } else {
            let a = tarai $ (x-1, y, z);
            let b = tarai $ (y-1, z, x);
            let c = tarai $ (z-1, x, y);
            tarai $ (a, b, c)
        }
    );

    main : IO ();
    main = (
        let n = tarai $ (8, 4, 0);
        assert_eq(|_|"", n, 8);;
        pure()
    );
    "#;
    test_source(&source, Configuration::develop_mode());
}

/// Pins the text `to_string` writes for the infinities and the quiet NaN of each float type, and
/// the bytes each type's quiet NaN carries.
#[test]
pub fn test_float_inf_nan() {
    let source = r##"
    module Main;
        
    main : IO ();
    main = (
        assert_eq(|_|"", F32::infinity.to_string, "inf");;

        assert_eq(|_|"", F64::infinity.to_string, "inf");;

        assert_eq(|_|"", (-F32::infinity).to_string, "-inf");;

        assert_eq(|_|"", (-F64::infinity).to_string, "-inf");;

        assert_eq(|_|"", F32::quiet_nan.to_bytes, [255_U8, 255_U8, 255_U8, 127_U8]);;

        assert_eq(|_|"", F64::quiet_nan.to_bytes, [255_U8, 255_U8, 255_U8, 255_U8, 255_U8, 255_U8, 255_U8, 127_U8]);;

        assert_eq(|_|"", F32::quiet_nan.to_string, "nan");;

        assert_eq(|_|"", F64::quiet_nan.to_string, "nan");;

        pure()
    );
    "##;
    test_source(&source, Configuration::develop_mode());
}

/// Verifies that a program binding a tuple of ten elements compiles and runs.
#[test]
pub fn test_large_tuple() {
    let source = r##"
    module Main;
        
    main : IO ();
    main = (
        let x = (1,2,3,4,5,6,7,8,9,10);
        pure()
    );
    "##;
    test_source(&source, Configuration::develop_mode());
}

/// Verifies that `fold` passes each element and the accumulator to the function in order, by
/// summing `Iterator::range(0, 100)` to 4950.
#[test]
pub fn test_iterator_fold() {
    let source = r##"
    module Main;
        
    main : IO ();
    main = (
        let n = 100;
        let ans = n * (n - 1) / 2;
        let res = Iterator::range(0, n).fold(0, |i, sum| sum + i);
        assert_eq(|_|"", res, ans);;
        pure()
    );
    "##;
    test_source(&source, Configuration::develop_mode());
}

/// Verifies that `loop_iter` stops at the first `break` and returns its value: summing
/// `Iterator::range(0, 200)` and breaking at 100 gives the sum of 0 through 99.
#[test]
pub fn test_iterator_loop_iter() {
    let source = r##"
    module Main;
        
    main : IO ();
    main = (
        let n = 100;
        let ans = n * (n - 1) / 2;

        let res = Iterator::range(0, 2*n).loop_iter(0, |i, sum| if i == n { break(sum) } else { continue(sum + i) });
        assert_eq(|_|"", res, ans);;
        pure()
    );
    "##;
    test_source(&source, Configuration::develop_mode());
}

/// Verifies that turning an array into an iterator and back gives the same elements in the
/// same order.
#[test]
pub fn test_iterator_to_array() {
    let source = r##"
    module Main;
        
    main : IO ();
    main = (

        let arr = ["0", "1", "2", "3", "4"];
        assert_eq(|_|"", arr.to_iter.to_array, arr);;

        pure()
    );
    "##;
    test_source(&source, Configuration::develop_mode());
}

/// Verifies that `flatten` concatenates the inner iterators in order, skipping the empty ones,
/// and yields nothing when every inner iterator is empty or there is none. The inner iterators
/// may come from arrays or from `Iterator::range`.
#[test]
pub fn test_iterator_flatten() {
    let source = r##"
    module Main;
        
    main : IO ();
    main = (
        assert_eq(|_|"", [[1, 2, 3], [], [4, 5, 6]].to_iter.map(to_iter).flatten.to_array, [1, 2, 3, 4, 5, 6]);;
        assert_eq(|_|"", [[] : Array I64].to_iter.map(Array::to_iter).flatten.to_array, []);;
        assert_eq(|_|"", ([] : Array (Array I64)).to_iter.map(Array::to_iter).flatten.to_array, []);;
        assert_eq(|_|"", [Iterator::range(1, 4), Iterator::range(4, 4), Iterator::range(4, 7)].to_iter.flatten.to_array, Iterator::range(1, 7).to_array);;

        pure()
    );
    "##;
    test_source(&source, Configuration::develop_mode());
}

/// Verifies that every Fix program under `examples` compiles and runs, at optimization levels
/// above `None`.
#[test]
pub fn test_run_examples() {
    if env_vars::get_max_opt_level() <= FixOptimizationLevel::None {
        // At optimization level `None`, the examples take too long to run.
        return;
    }
    test_files_in_directory(Path::new("./examples"));
}

/// Verifies that a block comment is skipped wherever it is written: at the head and the tail of a
/// file, spanning lines, holding what would otherwise be code, and between the tokens of an
/// expression, where it separates them.
#[test]
pub fn test_comment_0() {
    let source = r"/* head */ module Main;
        main : IO ();
        main = (
            let x = 5 in 
            let y = -3 in
            /* If the closing symbol is put on the end of this line, g will evaluate.
            let g = fix \f -> \x -> if x == 0 {0} else {add x (f (add x -1))};
            g 100
            /* */
            //
            /*
            multiple line 
            block comment
            */
            let z = /* sub 1 */add(x,/* This comment is parsed as a separater */y)/* comment */;
            pure()
        );
        /*tail*/";
    test_source(source, Configuration::develop_mode());
}

/// Verifies that a line comment is skipped wherever it is written: after a statement, on a line
/// of its own at any indentation, against the end of a token with no space before it, and between
/// the statements of a parenthesized expression.
#[test]
pub fn test_comment_1() {
    let source = r"
        module Main; //// /* */
        main : IO ();
        main = (
            let x = 5 in
            // let x = 3 in
// some excellent and brilliant comment
            let y = -3 in// comment
            let z = add(x, y);
            pure()
        //
        );";
    test_source(source, Configuration::develop_mode());
}

/// Verifies the values a hexadecimal, octal or binary literal takes: the digits of each radix in
/// either case, a leading minus sign, leading zeros, and the ends of the width of each type,
/// where such a literal fills the width and `0xFF_I8` is `-1`.
#[test]
pub fn test_hex_oct_bin_lit() {
    let source = r##"
    module Main;
        
    main : IO ();
    main = (
        assert_eq(|_|"", 0x0, 0);;
        assert_eq(|_|"", 0o0, 0);;
        assert_eq(|_|"", 0b0, 0);;
        assert_eq(|_|"", -0x0, 0);;
        assert_eq(|_|"", -0o0, 0);;
        assert_eq(|_|"", -0b0, 0);;
        assert_eq(|_|"", 0x0123456789abcdef, 81985529216486895);;
        assert_eq(|_|"", 0x0123456789ABCDEF, 81985529216486895);;
        assert_eq(|_|"", 0o01234567, 342391);;
        assert_eq(|_|"", 0b01, 1);;
        assert_eq(|_|"", -0x0123456789abcdef, -81985529216486895);;
        assert_eq(|_|"", -0x0123456789ABCDEF, -81985529216486895);;
        assert_eq(|_|"", -0o01234567, -342391);;
        assert_eq(|_|"", -0b01, -1);;
        assert_eq(|_|"", 0xdeadbeef, 3735928559);;
        assert_eq(|_|"", 0o33653337357, 3735928559);;
        assert_eq(|_|"", 0b11011110101011011011111011101111, 3735928559);;
        assert_eq(|_|"", 0x7FFFFFFFFFFFFFFF, 9223372036854775807);;
        assert_eq(|_|"", -0x8000000000000000, -9223372036854775808);;
        assert_eq(|_|"", 0o0777777777777777777777, 9223372036854775807);;
        assert_eq(|_|"", -0o1000000000000000000000, -9223372036854775808);;
        assert_eq(|_|"", 0b0111111111111111111111111111111111111111111111111111111111111111, 9223372036854775807);;
        assert_eq(|_|"", -0b1000000000000000000000000000000000000000000000000000000000000000, -9223372036854775808);;
        assert_eq(|_|"", 0xFFFFFFFFFFFFFFFF_U64, 18446744073709551615_U64);;
        assert_eq(|_|"", 0o1777777777777777777777_U64, 18446744073709551615_U64);;
        assert_eq(|_|"", 0b1111111111111111111111111111111111111111111111111111111111111111_U64, 18446744073709551615_U64);;
        assert_eq(|_|"", 0x7FFFFFFF_I32, 2147483647_I32);;
        assert_eq(|_|"", -0x80000000_I32, -2147483648_I32);;
        assert_eq(|_|"", 0xFFFFFFFF_U32, 4294967295_U32);;
        assert_eq(|_|"", 0xffffffffffffffff, -1);;
        assert_eq(|_|"", 0xFF_I8, -1_I8);;
        assert_eq(|_|"", -0x80_I8, -128_I8);;
        assert_eq(|_|"", 0b11111111_I8, -1_I8);;
        assert_eq(|_|"", 0x000ffffffffffffffff, -1);;
        assert_eq(|_|"", 0b00011111111_I8, -1_I8);;
        assert_eq(|_|"", 0o377_U8, 255_U8);;
        pure()
    );
    "##;
    test_source(&source, Configuration::develop_mode());
}

/// A program whose `main` compares the number literal `literal` against the zero of its type, so
/// that the literal is compiled.
///
/// # Arguments
/// * `ty_name` — the type the literal is written with, as in `-0xFF_I8`; `None` writes the literal
///   alone, so it takes the type its form implies.
fn program_naming_a_number_literal(literal: &str, ty_name: Option<&str>) -> String {
    let ty_suffix = ty_name.map_or(String::new(), |ty_name| format!("_{}", ty_name));
    let zero = if literal.contains('.') { "0.0" } else { "0" };
    format!(
        r#"
    module Main;
    main : IO ();
    main = (
        assert_eq(|_|"", {}{}, {}{});;
        pure()
    );
    "#,
        literal, ty_suffix, zero, ty_suffix
    )
}

/// Verifies that a negative hexadecimal or binary literal is reported when the type it is written
/// with cannot hold it, and that the report names that type. A non-negative literal of those
/// radices writes a bit pattern and may fill the type's width, so the sign decides how far the
/// literal may reach.
#[test]
pub fn test_negative_bit_pattern_literal_out_of_range_is_reported() {
    for (literal, ty_name) in [("-0xFF", "I8"), ("-0x1", "U8"), ("-0b1", "U8")] {
        test_source_fail(
            &program_naming_a_number_literal(literal, Some(ty_name)),
            Configuration::develop_mode(),
            &format!("out of range of `{}`", ty_name),
        );
    }
}

/// Verifies the interval a hexadecimal or binary literal of a signed type may name: it runs from
/// the minimum of that type to the largest value the type's width holds, so the values just
/// outside it are reported. A report about a literal too wide for its type names the type the
/// literal is written with.
#[test]
pub fn test_bit_pattern_literal_below_the_types_minimum_or_past_its_width_is_reported() {
    let i8_program = |literal: &str| program_naming_a_number_literal(literal, Some("I8"));

    // One below `-0x80_I8`, which `test_hex_oct_bin_lit` compiles as -128.
    test_source_fail(
        &i8_program("-0x81"),
        Configuration::develop_mode(),
        "`-0x81` is out of range of `I8`",
    );

    // One above `0xFF_I8`, which `test_hex_oct_bin_lit` compiles as -1.
    let report = run_source_assert_failed(&i8_program("0x100"), Configuration::develop_mode());
    assert!(
        report.contains("`0x100`") && report.contains("`I8`"),
        "the literal too wide for `I8` is reported naming the type it is written with, but the \
         report is:\n{}",
        report
    );
    assert!(
        !report.contains("`U8`"),
        "the report of a literal too wide does not name the unsigned type of that width, but the \
         report is:\n{}",
        report
    );
}

/// Verifies that an integer literal naming a value its type cannot hold is reported, at each of the
/// two ends the rules have: a decimal or octal literal stops at the maximum of its type, and a
/// hexadecimal or binary one at the largest value the type's width holds.
#[test]
pub fn test_integer_literal_past_what_its_type_holds_is_reported() {
    // The literal, the type it is written with, and the report it draws. A literal written without
    // a type is an `I64`.
    let cases = [
        ("0xffffffffffffffffff", None, "does not fit in the width"),
        (
            "0xffffffffffffffffff",
            Some("U64"),
            "does not fit in the width",
        ),
        ("256", Some("I8"), "out of range"),
        ("256", Some("U8"), "out of range"),
        ("0o377", Some("I8"), "out of range"),
    ];
    for (literal, ty_name, report) in cases {
        test_source_fail(
            &program_naming_a_number_literal(literal, ty_name),
            Configuration::develop_mode(),
            report,
        );
    }
}

/// Verifies that a decimal literal below the minimum of its type is reported, as one above its
/// maximum is: no `U8` holds `-1`, and no `I8` holds `-129`.
#[test]
pub fn test_decimal_literal_below_the_minimum_of_its_type_is_reported() {
    for (literal, ty_name) in [("-1", "U8"), ("-129", "I8")] {
        test_source_fail(
            &program_naming_a_number_literal(literal, Some(ty_name)),
            Configuration::develop_mode(),
            &format!("`{}` is out of range of `{}`", literal, ty_name),
        );
    }
}

/// Verifies the two ends of the range a floating point literal may name: the largest finite value
/// of its type is accepted, and the value where rounding first reaches an infinity is reported.
#[test]
pub fn test_floating_point_literal_range_ends_at_the_largest_finite_value_of_its_type() {
    for (literal, ty_name) in [
        ("3.4028236e38", "F32"),
        ("-3.4028236e38", "F32"),
        ("1.7976931348623159e308", "F64"),
        ("-1.7976931348623159e308", "F64"),
    ] {
        test_source_fail(
            &program_naming_a_number_literal(literal, Some(ty_name)),
            Configuration::develop_mode(),
            &format!("`{}` is out of range of `{}`", literal, ty_name),
        );
    }

    // A literal naming the largest finite value of each type, differing in its last digit from the
    // literals the loop reports. A finite value less itself is zero, where an infinity less itself
    // is a NaN.
    let source = r#"
    module Main;
    main : IO ();
    main = (
        assert_eq(|_|"", 3.4028235e38_F32 - 3.4028235e38_F32, 0.0_F32);;
        assert_eq(|_|"", 1.7976931348623158e308_F64 - 1.7976931348623158e308_F64, 0.0_F64);;
        pure()
    );
    "#;
    test_source(source, Configuration::develop_mode());
}

/// Verifies that a floating point literal its type rounds to zero is accepted and takes zero,
/// which is then the value of that type nearest what is written.
#[test]
pub fn test_floating_point_literal_too_small_for_its_type_takes_zero() {
    let source = r#"
    module Main;
    main : IO ();
    main = (
        assert_eq(|_|"", 1.0e-50_F32, 0.0_F32);;
        assert_eq(|_|"", 1.0e-400_F64, 0.0_F64);;
        pure()
    );
    "#;
    test_source(source, Configuration::develop_mode());
}

/// Verifies that an `F32` literal takes the `F32` value nearest the decimal written. This decimal
/// sits just below the midpoint of two `F32` values, so it rounds down to the lower one; reading it
/// as an `F64` first lands on that midpoint, which rounds up to the higher one.
#[test]
pub fn test_f32_literal_takes_the_f32_nearest_what_is_written() {
    let source = r#"
    module Main;
    main : IO ();
    main = (
        assert_eq(|_|"", 1.000000178813934326171874999999_F32, 1.00000011920928955078125_F32);;
        pure()
    );
    "#;
    test_source(source, Configuration::develop_mode());
}

/// Verifies that a floating point literal written with no type suffix is checked against the range
/// of `F64`, the type such a literal takes, whatever the size of the exponent written.
#[test]
pub fn test_floating_point_literal_without_a_suffix_is_checked_against_the_range_of_f64() {
    for literal in ["1.0e400", "-1.0e400", "1.0e999999999999999999999999"] {
        test_source_fail(
            &program_naming_a_number_literal(literal, None),
            Configuration::develop_mode(),
            &format!("`{}` is out of range of `F64`", literal),
        );
    }
}

/// Verifies that the range of an `F32` literal is decided by the `F32` value nearest what is
/// written: this decimal sits one below the midpoint of the largest finite `F32` and the power of
/// two above it, so it takes that largest finite value, where rounding through `F64` reaches the
/// midpoint and carries it up to an infinity.
#[test]
pub fn test_f32_literal_just_below_the_overflow_midpoint_takes_the_largest_finite_value() {
    let source = r#"
    module Main;
    main : IO ();
    main = (
        assert_eq(|_|"", 3.40282356779733661637539395458142568447e38_F32, 3.4028235e38_F32);;
        pure()
    );
    "#;
    test_source(source, Configuration::develop_mode());
}

/// Verifies that a floating point literal lying exactly between two values of its type takes the
/// one whose last significand bit is zero. Each literal here is the midpoint of a neighbouring
/// pair, and each value it is compared against is written as the finite decimal it equals, which
/// every width reads as itself.
#[test]
pub fn test_floating_point_literal_at_a_midpoint_takes_the_even_significand() {
    let source = r#"
    module Main;
    main : IO ();
    main = (
        assert_eq(|_|"", 1.000000059604644775390625_F32, 1.0_F32);;
        assert_eq(|_|"", 1.000000178813934326171875_F32, 1.0000002384185791015625_F32);;
        assert_eq(|_|"", 1.000000298023223876953125_F32, 1.0000002384185791015625_F32);;
        assert_eq(|_|"", 1.00000000000000011102230246251565404236316680908203125_F64, 1.0_F64);;
        assert_eq(|_|"", 1.00000000000000033306690738754696212708950042724609375_F64, 1.000000000000000444089209850062616169452667236328125_F64);;
        pure()
    );
    "#;
    test_source(source, Configuration::develop_mode());
}

/// Verifies the text `to_string` writes for an array: the elements separated by `, ` inside
/// brackets, and `[]` for an empty array.
#[test]
pub fn test_array_to_string() {
    let source = r##"
    module Main;
        
    main : IO ();
    main = (
        assert_eq(|_|"", ([] : Array Bool).to_string, "[]");;
        assert_eq(|_|"", [1, 2, 3].to_string, "[1, 2, 3]");;
        pure()
    );
    "##;
    test_source(&source, Configuration::develop_mode());
}

/// Verifies the text `to_string` writes for an `Option`: `none()`, and `some(42)` with the
/// text of the value inside.
#[test]
pub fn test_option_to_string() {
    let source = r##"
    module Main;
        
    main : IO ();
    main = (
        assert_eq(|_|"", (Option::none() : Option Bool).to_string, "none()");;
        assert_eq(|_|"", (Option::some(42) : Option I64).to_string, "some(42)");;
        pure()
    );
    "##;
    test_source(&source, Configuration::develop_mode());
}

/// Verifies the text `to_string` writes for tuples: `()` for the unit, and the elements
/// separated by `, ` inside parentheses, where a `String` element is written without quotes.
#[test]
pub fn test_unit_tuple_to_string() {
    let source = r##"
    module Main;
        
    main : IO ();
    main = (
        assert_eq(|_|"", ().to_string, "()");;
        assert_eq(|_|"", (42, true).to_string, "(42, true)");;
        assert_eq(|_|"", (42, true, "truth").to_string, "(42, true, truth)");;
        pure()
    );
    "##;
    test_source(&source, Configuration::develop_mode());
}

/// Verifies `==` on the unit and on tuples of two and three elements: two tuples are equal
/// exactly when every element is, so a difference in any one element makes them unequal.
#[test]
pub fn test_unit_tuple_eq() {
    let source = r##"
    module Main;
        
    main : IO ();
    main = (
        assert(|_|"", () == ());;
        assert(|_|"", (42, true) == (42, true));;
        assert(|_|"", (0, true) != (42, true));;
        assert(|_|"", (42, false) != (42, true));;

        assert(|_|"", (42, true, "truth") == (42, true, "truth"));;
        assert(|_|"", (0, true, "truth") != (42, true, "truth"));;
        assert(|_|"", (42, false, "truth") != (42, true, "truth"));;
        assert(|_|"", (42, false, "falsy") != (42, true, "truth"));;

        pure()
    );
    "##;
    test_source(&source, Configuration::develop_mode());
}

/// Verifies that `<` and `<=` order pairs lexicographically: the first element decides, and
/// the second decides only when the first ones are equal. `<` is false and `<=` is true for
/// equal pairs.
#[test]
pub fn test_tuple_less_than_and_less_than_or_eq() {
    let source = r##"
    module Main;
        
    main : IO ();
    main = (
        assert_eq(|_|"", (1, 2) < (2, 1), true);;
        assert_eq(|_|"", (2, 1) < (1, 2), false);;
        assert_eq(|_|"", (1, 2) < (1, 1), false);;
        assert_eq(|_|"", (1, 1) < (1, 2), true);;
        assert_eq(|_|"", (1, 1) < (1, 1), false);;

        assert_eq(|_|"", (1, 2) <= (2, 1), true);;
        assert_eq(|_|"", (2, 1) <= (1, 2), false);;
        assert_eq(|_|"", (1, 2) <= (1, 1), false);;
        assert_eq(|_|"", (1, 1) <= (1, 2), true);;
        assert_eq(|_|"", (1, 1) <= (1, 1), true);;

        pure()
    );
    "##;
    test_source(&source, Configuration::develop_mode());
}

/// Verifies the text `to_string` writes for a `Result`: `ok(true)` and `err(error)`, where the
/// `String` payload is written without quotes.
#[test]
pub fn test_result_to_string() {
    let source = r##"
    module Main;
        
    main : IO ();
    main = (
        let res : Result String Bool = Result::ok(true);
        assert_eq(|_|"", res.to_string, "ok(true)");;
        let res : Result String Bool = Result::err("error");
        assert_eq(|_|"", res.to_string, "err(error)");;
        pure()
    );
    "##;
    test_source(&source, Configuration::develop_mode());
}

/// Verifies `==` on `Result` over every pair of two `ok` and two `err` values: two values are
/// equal exactly when both the variant and the payload match.
#[test]
pub fn test_result_eq() {
    let source = r##"
    module Main;
        
    main : IO ();
    main = (
        let ok1 = Result::ok(true);
        let ok2 = Result::ok(false);
        let err1 = Result::err("err1");
        let err2 = Result::err("err2");

        let ress = [ok1, ok2, err1, err2];

        let indices = do {
            let i = *Iterator::range(0, ress.@size).to_dyn;
            let j = *Iterator::range(0, ress.@size).to_dyn;
            pure $ (i, j)
        };
        indices.loop_iter_m((), |(i, j), _| (
            if i == j {
                assert_eq(|_|"", ress.@(i) == ress.@(j), true)
            } else {
                assert_eq(|_|"", ress.@(i) == ress.@(j), false)
            };;
            continue_m $ ()
        ));;

        pure()
    );
    "##;
    test_source(&source, Configuration::develop_mode());
}

/// Verifies that `<` and `<=` order arrays lexicographically, with an array ordered before any
/// longer array it is a prefix of: `[] < [1] < [1, 1] < [1, 2] < [2]`, checked on every pair.
#[test]
pub fn test_array_less_than_and_less_than_or_eq() {
    let source = r##"
    module Main;
        
    main : IO ();
    main = (
        let arr1 = [];
        let arr2 = [1];
        let arr3 = [1, 1];
        let arr4 = [1, 2];
        let arr5 = [2];

        let arrs = [arr1, arr2, arr3, arr4, arr5];

        let indices = do {
            let i = *Iterator::range(0, arrs.@size).to_dyn;
            let j = *Iterator::range(0, arrs.@size).to_dyn;
            pure $ (i, j)
        };
        indices.loop_iter_m((), |(i, j), _| (
            assert_eq(|_|"", arrs.@(i) < arrs.@(j), i < j);;
            assert_eq(|_|"", arrs.@(i) <= arrs.@(j), i <= j);;
            continue_m $ ()
        ));;

        pure()
    );
    "##;
    test_source(&source, Configuration::develop_mode());
}

/// Verifies that a trait member and a global function of one name, `show`, coexist in a
/// module, and that `Main::show` and `Show::show` each reach the one it names.
#[test]
pub fn test_overlapping_trait_and_function() {
    let source = r##"
    module Main;
        
    trait a : Show {
        show : a -> String;
    }
    
    impl I64 : Show {
        show = |val| "(trait) " + val.to_string;
    }
    
    show : I64 -> String;
    show = |val| "(function) " + val.to_string;
    
    main : IO ();
    main = (
        assert_eq(|_|"", Main::show(42), "(function) 42");;
        assert_eq(|_|"", Show::show(42), "(trait) 42");;
        pure()
    );
    "##;
    test_source(&source, Configuration::develop_mode());
}

/// Verifies that implementing a trait of another module for a type of another module is
/// reported: here `Std::ToString` for `Std::Array a` in `Main`.
#[test]
pub fn test_orphan_rule_1() {
    let source = r##"
    module Main;

    impl Array a : ToString {
        to_string = "array!";
    }
    
    main : IO ();
    main = (
        println $ [1,2,3].to_string
    );
    "##;
    test_source_fail(
        &source,
        Configuration::develop_mode(),
        "Implementing trait `Std::ToString` for type `Std::Array a` in module `Main` is illegal; it is not allowed to implement an external trait for an external type.",
    );
}

/// Verifies that the orphan rule looks at the outermost type constructor of the head:
/// implementing `Std::ToString` for `Std::Array Main::MyType` is reported, although `MyType`
/// is defined in `Main`.
#[test]
pub fn test_orphan_rule_2() {
    let source = r##"
    module Main;

    type MyType = unbox struct { data : () };

    impl Array MyType : ToString {
        to_string = "array!";
    }
    
    main : IO ();
    main = (
        println $ [1,2,3].to_string
    );
    "##;
    test_source_fail(
        &source,
        Configuration::develop_mode(),
        "Implementing trait `Std::ToString` for type `Std::Array Main::MyType` in module `Main` is illegal; it is not allowed to implement an external trait for an external type.",
    );
}

/// Verifies that the orphan rule counts a function type as a type of another module:
/// implementing `Std::ToString` for `Main::MyType -> Main::MyType` is reported, although
/// `MyType` is defined in `Main`.
#[test]
pub fn test_orphan_rule_3() {
    let source = r##"
    module Main;

    type MyType = unbox struct { data : () };

    impl MyType -> MyType : ToString {
        to_string = "mytype!";
    }
    
    main : IO ();
    main = (
        println $ [1,2,3].to_string
    );
    "##;
    test_source_fail(
        &source,
        Configuration::develop_mode(),
        "Implementing trait `Std::ToString` for type `Main::MyType -> Main::MyType` in module `Main` is illegal; it is not allowed to implement an external trait for an external type.",
    );
}

/// Verifies that a trait can be implemented for function types with a fixed domain and a
/// constrained codomain, `I64 -> b`, and that a lambda resolves to that implementation, whose
/// member calls the function.
#[test]
pub fn test_implement_trait_on_arrow_1() {
    let source = r##"
    module Main;
    
    trait a : MyToString {
        to_string : a -> String;
    }

    impl [b : ToString] I64 -> b : MyToString {
        to_string = |f| "f(0) = " + f(0).ToString::to_string + ", f(1) = " + f(1).ToString::to_string;
    }
    
    main : IO ();
    main = (
        assert_eq(|_|"fail", (|x| x + 1).to_string, "f(0) = 1, f(1) = 2");;
        pure()
    );
    "##;
    test_source(&source, Configuration::develop_mode());
}

/// Verifies that a trait can be implemented for every function type `a -> b`, and that a
/// lambda resolves to that implementation.
#[test]
pub fn test_implement_trait_on_arrow_2() {
    let source = r##"
    module Main;
    
    trait a : MyToString {
        to_string : a -> String;
    }

    impl a -> b : MyToString {
        to_string = |f| "arrow";
    }
    
    main : IO ();
    main = (
        assert_eq(|_|"fail", (|x| x + 1).to_string, "arrow");;
        pure()
    );
    "##;
    test_source(&source, Configuration::develop_mode());
}

/// Two instance heads of the same shape overlap even when one of them carries a context: the
/// overlap check compares the heads and disregards the contexts.
#[test]
pub fn test_overlapping_instances_1() {
    let source = r##"
    module Main;
    
    trait a : MyToString {
        to_string : a -> String;
    }

    impl Array a : MyToString {
        to_string = |_| "array";
    }

    impl [a : ToString] Array a : MyToString {
        to_string = |_| "array";
    }
    
    main : IO ();
    main = (
        assert_eq(|_|"fail", [1,2,3].to_string, "array");;
        pure()
    );
    "##;
    test_source_fail(
        &source,
        Configuration::develop_mode(),
        "Two trait implementations for `Main::MyToString` are overlapping.",
    );
}

/// An instance head whose argument is a type variable overlaps a head that fixes that argument to
/// a concrete type, since the types the second head denotes are among those the first denotes.
#[test]
pub fn test_overlapping_instances_2() {
    let source = r##"
    module Main;
    
    trait a : MyToString {
        to_string : a -> String;
    }

    impl Array a : MyToString {
        to_string = |_| "array";
    }

    impl Array I64 : MyToString {
        to_string = |_| "array";
    }
    
    main : IO ();
    main = (
        assert_eq(|_|"fail", [1,2,3].to_string, "array");;
        pure()
    );
    "##;
    test_source_fail(
        &source,
        Configuration::develop_mode(),
        "Two trait implementations for `Main::MyToString` are overlapping.",
    );
}

/// The overlap check reaches function types: a head implementing the trait for every arrow type
/// overlaps a head that fixes the domain of the arrow.
#[test]
pub fn test_overlapping_instances_3() {
    let source = r##"
    module Main;
    
    trait a : MyToString {
        to_string : a -> String;
    }

    impl a -> b : MyToString {
        to_string = |f| "arrow";
    }

    impl [b : ToString] I64 -> b : MyToString {
        to_string = |f| "f(0) = " + f(0).ToString::to_string + ", f(1) = " + f(1).ToString::to_string;
    }
    
    main : IO ();
    main = (
        assert_eq(|_|"fail", [1,2,3].to_string, "array");;
        pure()
    );
    "##;
    test_source_fail(
        &source,
        Configuration::develop_mode(),
        "Two trait implementations for `Main::MyToString` are overlapping.",
    );
}

/// Two heads that are identical up to the naming of their type parameters overlap even when their
/// contexts constrain different parameters.
#[test]
pub fn test_overlapping_instances_4() {
    let source = r##"
    module Main;
    
    trait a : MyToString {
        to_string : a -> String;
    }

    impl [e : MyToString] Result e a : MyToString {
        to_string = |_| "result";
    }

    impl [a : MyToString] Result e a : MyToString {
        to_string = |_| "result";
    }

    impl I64 : MyToString {
        to_string = |_| "I64";
    }
    
    main : IO ();
    main = (
        assert_eq(|_|"fail", Result::ok(1), "result");;
        pure()
    );
    "##;
    test_source_fail(
        &source,
        Configuration::develop_mode(),
        "Two trait implementations for `Main::MyToString` are overlapping.",
    );
}

/// An instance head whose argument is a type variable of a higher kind overlaps a head whose
/// argument is a type constructor of that kind, and the pair is reported.
///
/// Which types a head denotes depends on the kinds of the type variables in it: a variable still
/// carrying the default kind `*` fails to unify with the type constructor it stands for, and the
/// pair reads as disjoint.
#[test]
pub fn test_overlapping_instances_higher_kinded_head() {
    let source = r##"
    module Main;

    type [f : *->*] Bar f = struct { data : f Bool };

    trait a : MyTrait {
        m : a -> I64;
    }

    impl [f : *->*] Bar f : MyTrait {
        m = |_| 0;
    }

    impl Bar Array : MyTrait {
        m = |_| 1;
    }

    main : IO ();
    main = (
        assert_eq(|_|"fail", Bar { data : [true] }.m, 0);;
        pure()
    );
    "##;
    test_source_fail(
        &source,
        Configuration::develop_mode(),
        "Two trait implementations for `Main::MyTrait` are overlapping.",
    );
}

/// Verifies that a type variable whose higher kind is given only by a trait constraint, `[f :
/// MyFunctor]`, reaches the overlap check with that kind, so the pair of heads is reported.
#[test]
pub fn test_overlapping_instances_higher_kind_from_constraint() {
    let source = r##"
    module Main;

    type [f : *->*] Bar f = struct { data : f Bool };

    trait [f : *->*] f : MyFunctor {
        fmap : (a -> b) -> f a -> f b;
    }

    impl Array : MyFunctor {
        fmap = |g, xs| xs.to_iter.map(g).to_array;
    }

    trait a : MyTrait {
        m : a -> I64;
    }

    impl [f : MyFunctor] Bar f : MyTrait {
        m = |_| 0;
    }

    impl Bar Array : MyTrait {
        m = |_| 1;
    }

    main : IO ();
    main = (
        assert_eq(|_|"fail", Bar { data : [true] }.m, 0);;
        pure()
    );
    "##;
    test_source_fail(
        &source,
        Configuration::develop_mode(),
        "Two trait implementations for `Main::MyTrait` are overlapping.",
    );
}

/// A head whose argument is a partially applied type constructor overlaps one taking a variable of
/// that kind, so the pair is reported.
#[test]
pub fn test_overlapping_instances_partially_applied_head() {
    let source = r##"
    module Main;

    type [f : *->*] Bar f = struct { data : f Bool };

    trait a : MyTrait {
        m : a -> I64;
    }

    impl [f : *->*] Bar f : MyTrait {
        m = |_| 0;
    }

    impl Bar (Result String) : MyTrait {
        m = |_| 1;
    }

    main : IO ();
    main = (
        assert_eq(|_|"fail", Bar { data : Result::ok(true) }.m, 0);;
        pure()
    );
    "##;
    test_source_fail(
        &source,
        Configuration::develop_mode(),
        "Two trait implementations for `Main::MyTrait` are overlapping.",
    );
}

/// Two heads that both take a variable of the same higher kind overlap, so the pair is reported.
#[test]
pub fn test_overlapping_instances_two_higher_kinded_heads() {
    let source = r##"
    module Main;

    type [f : *->*] Bar f = struct { data : f Bool };

    trait a : MyTrait {
        m : a -> I64;
    }

    impl [f : *->*] Bar f : MyTrait {
        m = |_| 0;
    }

    impl [g : *->*] Bar g : MyTrait {
        m = |_| 1;
    }

    main : IO ();
    main = (
        assert_eq(|_|"fail", Bar { data : [true] }.m, 0);;
        pure()
    );
    "##;
    test_source_fail(
        &source,
        Configuration::develop_mode(),
        "Two trait implementations for `Main::MyTrait` are overlapping.",
    );
}

/// Two instance heads whose arguments are different type constructors of the same higher kind
/// denote disjoint sets of types, and both implementations stand.
#[test]
pub fn test_disjoint_instances_higher_kinded_head() {
    let source = r##"
    module Main;

    type [f : *->*] Bar f = struct { data : f Bool };

    trait a : MyTrait {
        m : a -> I64;
    }

    impl Bar Array : MyTrait {
        m = |_| 1;
    }

    impl Bar Option : MyTrait {
        m = |_| 2;
    }

    main : IO ();
    main = (
        assert_eq(|_|"fail", Bar { data : [true] }.m, 1);;
        assert_eq(|_|"fail", Bar { data : Option::some(true) }.m, 2);;
        pure()
    );
    "##;
    test_source(&source, Configuration::develop_mode());
}

/// `eval` accepts an expression of any type, evaluating it and discarding its value.
#[test]
pub fn test_eval_non_unit() {
    let source = r##"
    module Main;
    
    main : IO ();
    main = (
        eval 1;
        pure()
    );
    "##;
    test_source(&source, Configuration::develop_mode());
}

/// Verifies that a trait member whose type does not mention the trait's type variable is
/// reported, since that variable is left ambiguous at every use.
#[test]
pub fn test_unrelated_trait_method() {
    let source = r##"
    module Main;

    trait a : MyTrait {
        value : I64;
    }

    main : IO ();
    main = pure();
    "##;
    test_source_fail(
        &source,
        Configuration::develop_mode(),
        "Type variable `a` is not fixed by this type signature, which makes it ambiguous.",
    );
}

/// Verifies that a trait member whose type mentions the trait's type variable only as the
/// argument of a type alias that drops it, `Alias a = I64`, is reported as leaving that
/// variable ambiguous.
#[test]
pub fn test_unrelated_trait_method_via_type_alias() {
    let source = r##"
    module Main;

    type Alias a = I64;

    trait a : MyTrait {
        value : Alias a;
    }

    main : IO ();
    main = pure();
    "##;
    test_source_fail(
        &source,
        Configuration::develop_mode(),
        "Type variable `a` is not fixed by this type signature, which makes it ambiguous.",
    );
}

/// Verifies that a trait member's type is reported when it puts a trait constraint on the
/// trait's own type variable, as `[b : MyTrait]` does.
#[test]
pub fn test_constrain_impl_type_in_trait_member_definition_0() {
    // Related to: Issue #73
    let source = r##"
module Main;

trait b : MyTrait {
    func : [b : MyTrait] b -> I64;
}

main: IO () = (
    pure()
);
    "##;
    test_source_fail(
        &source,
        Configuration::develop_mode(),
        "Type variable `b` used in trait definition cannot be constrained in the type of a member.",
    );
}

/// Verifies that a trait member's type is reported when it constrains the trait's own type
/// variable through an associated type equality, as `[MyItem b = I64]` does.
#[test]
pub fn test_constrain_impl_type_in_trait_member_definition_1() {
    // Related to: Issue #73
    let source = r##"
module Main;

trait b : MyTrait {
    type MyItem b;
    func : [MyItem b = I64] b -> I64;
}

main: IO () = (
    pure()
);
    "##;
    test_source_fail(
        &source,
        Configuration::develop_mode(),
        "Type variable `b` used in trait definition cannot be constrained in the type of a member.",
    );
}

/// Verifies that two definitions of one global value in one module, `Main::truth`, are
/// reported.
#[test]
pub fn test_duplicated_symbols() {
    let source = r##"
    module Main;

    truth : I64;
    truth = 42;

    truth : I64;
    truth = 0;
    
    main : IO ();
    main = pure();
    "##;
    test_source_fail(
        &source,
        Configuration::develop_mode(),
        "Duplicate definition for global value: `Main::truth`.",
    );
}

/// A value written under a namespace named after a struct carries the name of a method the
/// compiler generates for that struct, and the two are reported as one name defined twice, in the
/// sentence the compiler uses for a name defined twice anywhere.
#[test]
pub fn test_value_of_a_types_namespace_collides_with_a_compiler_defined_method() {
    let source = r##"
    module Main;

    type S = unbox struct { x : I64 };

    namespace S {
        set_x : I64 -> S -> S;
        set_x = |v, _| S { x : v };
    }

    main : IO ();
    main = println(S { x : 1 }.set_x(2).@x.to_string);
    "##;
    test_source_fail(
        &source,
        Configuration::develop_mode(),
        "Duplicate definition for global value: `Main::S::set_x`.",
    );
}

/// Verifies that a trait declaring one member twice is reported.
#[test]
pub fn test_duplicated_trait_member() {
    let source = r##"
    module Main;

    trait a : MyToString {
        to_string : a -> String;
        to_string : a -> String;
    }
    
    main : IO ();
    main = pure();
    "##;
    test_source_fail(
        &source,
        Configuration::develop_mode(),
        "Duplicate definitions of member `to_string`.",
    );
}

/// Verifies that a trait implementation defining one member twice is reported.
#[test]
pub fn test_duplicated_trait_member_impl() {
    let source = r##"
    module Main;

    trait a : MyToString {
        to_string : a -> String;
    }

    impl I64 : MyToString {
        to_string = |val| "(1) " + val.to_string;
        to_string = |val| "(2) " + val.to_string;
    }
    
    main : IO ();
    main = pure();
    "##;
    test_source_fail(
        &source,
        Configuration::develop_mode(),
        "Duplicate implementation of member `to_string`.",
    );
}

/// Verifies that a struct whose field type uses a type variable missing from the type's
/// parameters is reported.
#[test]
pub fn test_typedef_unknown_tyvar() {
    let source = r##"
    module Main;

    type Hoge = unbox struct { data : a };
    
    main : IO ();
    main = pure();
    "##;
    test_source_fail(
        &source,
        Configuration::develop_mode(),
        "Unknown type variable `a` in the definition of type `Main::Hoge`.",
    );
}

/// Verifies that the constraint of a type definition accepts kind signatures only, so a trait
/// constraint such as `[a : ToString]` is reported.
#[test]
pub fn test_typedef_trait_precondition() {
    let source = r##"
    module Main;

    type [a : ToString] Hoge a = unbox struct { data : a };
    
    main : IO ();
    main = pure();
    "##;
    test_source_fail(
        &source,
        Configuration::develop_mode(),
        "In the constraint of type definition, only kind signature is allowed.",
    );
}

/// Verifies that a type definition giving one type variable two kind signatures is reported.
#[test]
pub fn test_typedef_specify_kind_twice() {
    let source = r##"
    module Main;

    type [a : *, a : *->*] Hoge a = unbox struct { data : a };
    
    main : IO ();
    main = pure();
    "##;
    test_source_fail(
        &source,
        Configuration::develop_mode(),
        "Kind of type variable `a` is specified more than once.",
    );
}

/// Verifies that a kind mismatch in a type definition is reported: the field type `a b`
/// applies `a`, which has the default kind `*` since no kind signature gives it another.
#[test]
pub fn test_typedef_kind_mismatch() {
    let source = r##"
    module Main;

    type Hoge a b = unbox struct { data : a b };
    
    main : IO ();
    main = pure();
    "##;
    test_source_fail(&source, Configuration::develop_mode(), "Kind mismatch");
}

/// Verifies that a struct can take a type parameter of kind `*->*` and apply it in a field: `X
/// IO I64` holds an `IO I64`, whose result `main` reads back.
#[test]
pub fn test_typedef_struct_higher_kinded_type_variable() {
    let source = r##"
    module Main;
    
    type [m : *->*] X m a = struct { data : m a };

    main : IO ();
    main = (
        let x : X IO I64 = X { data : pure(42) };
        assert_eq(|_|"", *x.@data, 42);;
        pure()
    );
    "##;
    test_source(&source, Configuration::develop_mode());
}

/// Verifies that a program can define a state monad transformer `StateT` with a `Monad`
/// implementation over any monad, and use it over `IO`: three increments from 0 leave the
/// state at 3, and `lift` runs an `IO` action inside it.
#[test]
pub fn test_state_t() {
    let source = r##"
    module Main;
    
    type [m : *->*] StateT m s a = unbox struct {
        runner : s -> m (a, s)
    };

    impl [m : Monad] StateT m s : Monad {
        pure = |a| StateT { runner : |s| pure $ (a, s) };
        bind = |f, m| StateT { runner : |s| (
            let (a, s) = *(m.@runner)(s);
            (f(a).@runner)(s)
        ) };
    }

    namespace StateT {

        get_state : [m : Monad] StateT m s s;
        get_state = StateT { runner : |s| pure $ (s, s) };
    
        set_state : [m : Monad] s -> StateT m s ();
        set_state = |s| StateT { runner : |_| pure $ ((), s) };

        lift : [m : Monad] m a -> StateT m s a;
        lift = |m| StateT { runner : |s| (
            let a = *m;
            pure $ (a, s)
        ) };
    }

    namespace IOCounter {

        increment : StateT IO I64 ();
        increment = (
            let state = *get_state;
            set_state(state + 1)
        );

        print_counter : StateT IO I64 ();
        print_counter = (
            let state = *get_state;
            lift $ println $ "Counter: " + state.to_string
        );
    }

    main : IO ();
    main = (
        let action = do {
            print_counter;;
            increment;;
            increment;;
            increment;;
            print_counter;;
            pure()
        };
        let ((), counter) = *(action.@runner)(0);
        assert_eq(|_|"", counter, 3);;
        pure()
    );
    "##;
    test_source(&source, Configuration::develop_mode());
}

/// Verifies that two type definitions of one name in one namespace, `Main::Hoge`, are
/// reported.
#[test]
pub fn test_duplicated_struct_name() {
    let source = r##"
    module Main;
    
    type Hoge = unbox struct { data : I64 };
    type Hoge = unbox struct { data : I32 };

    main : IO ();
    main = (
        pure()
    );
    "##;
    test_source_fail(
        &source,
        Configuration::develop_mode(),
        "Duplicate definitions of type `Main::Hoge`.",
    );
}

/// Verifies that a type name used unqualified is reported as ambiguous when two namespaces
/// define it, with both full names listed.
#[test]
pub fn test_ambiguous_struct_name() {
    let source = r##"
    module Main;
    
    namespace A {
        type Hoge = unbox struct { data : I64 };
    }

    namespace B {
        type Hoge = unbox struct { data : I64 };
    }

    main : IO ();
    main = (
        let x = Hoge { data : 42 };
        pure()
    );
    "##;
    test_source_fail(
        &source,
        Configuration::develop_mode(),
        "Name `Hoge` is ambiguous: there are `Main::A::Hoge`, `Main::B::Hoge`.",
    );
}

/// Verifies that two trait definitions of one name in one namespace, `Main::Hoge`, are
/// reported.
#[test]
pub fn test_duplicated_trait_name() {
    let source = r##"
    module Main;
    
    trait a : Hoge {
        val : a;
    }
    trait a : Hoge {
        val : a;
    }

    main : IO ();
    main = (
        pure()
    );
    "##;
    test_source_fail(
        &source,
        Configuration::develop_mode(),
        "Duplicate definition for trait Main::Hoge.",
    );
}

/// Verifies that a trait name used unqualified in a constraint is reported as ambiguous when
/// two namespaces define it, with both full names listed.
#[test]
pub fn test_ambiguous_trait_name() {
    let source = r##"
    module Main;
    
    namespace A {
        trait a : Hoge {
            val : a;
        }
    }

    namespace B {
        trait a : Hoge {
            val : a;
        }
    }

    get_val : [a : Hoge] a;
    get_val = val;

    main : IO ();
    main = (
        pure()
    );
    "##;
    test_source_fail(
        &source,
        Configuration::develop_mode(),
        "Name `Hoge` is ambiguous: there are `Main::A::Hoge`, `Main::B::Hoge`.",
    );
}

/// Verifies that a trailing comma is accepted in struct and union definitions, struct literals
/// and patterns, array literals and tuple types and literals. `[,]` is an empty array, `(42)`
/// is the value 42, and `(x,)` is a tuple of one element, written `(42,)` by `to_string`.
#[test]
pub fn test_extra_comma() {
    let source = r##"
    module Main;
    
    type MyStruct0 a b = struct { fst : a, snd : b, };
    type MyStruct1 a b = struct { fst : a, snd : b ,};
    type MyStruct2 a b = struct { fst : a, snd : b , };
    
    type MyUnion0 a b = union { fst : a, snd : b, };
    type MyUnion1 a b = union { fst : a, snd : b ,};
    type MyUnion2 a b = union { fst : a, snd : b , };

    get_fst : MyStruct0 I64 Bool -> I64 = |MyStruct0 { fst : fst_val, snd : snd_val, }| fst_val;

    main : IO ();
    main = (
        let x = MyStruct0 { fst : 0, snd : false, };
        let MyStruct0 { fst : fst_val, snd : snd_val , } = x;

        match x {
            MyStruct0 { fst : fst_val, snd : snd_val, } => (
                assert_eq(|_|"", fst_val, 0);;
                assert_eq(|_|"", snd_val, false)
            )
        };;

        assert_eq(|_|"", x.get_fst, 0);;

        assert_eq(|_|"", [1, 2, 3,], [1, 2, 3]);;
        assert_eq(|_|"", [1, 2, 3, ], [1, 2, 3]);;
        assert_eq(|_|"", [,], [] : Array Bool);;

        assert_eq(|_|"", (42), 42);;

        let zero_tuple : () = ();
        assert_eq(|_|"", zero_tuple, ());;

        let two_tuple : (I64, I64, ) = (0, 1,);
        assert_eq(|_|"", two_tuple : (I64, I64), (0, 1));;

        let one_tuple : (I64,) = (0,);
        let one_tuple = one_tuple.set_0(42);
        assert_eq(|_|"", one_tuple, (42, ));;
        assert_eq(|_|"", one_tuple.to_string, "(42,)");;

        let unwrap_one_tuple = |(x,)| x;
        assert_eq(|_|"", one_tuple.unwrap_one_tuple, 42);;

        let (one_tuple_elem,) = one_tuple;
        assert_eq(|_|"", one_tuple_elem, 42);;

        pure()
    );
    "##;
    test_source(&source, Configuration::develop_mode());
}

/// Verifies that `Tuple0`, `Tuple1 I64` and `Tuple2 I64 Bool` name the same types as `()`,
/// `(I64,)` and `(I64, Bool)`.
#[test]
pub fn test_textual_name_of_tuples() {
    let source = r##"
    module Main;
    
    compare_tuple2 : Tuple2 I64 Bool -> (I64, Bool) -> Bool;
    compare_tuple2 = |x, y| x == y;

    compare_tuple1 : Tuple1 I64 -> (I64,) -> Bool;
    compare_tuple1 = |x, y| x == y;

    compare_tuple0 : Tuple0 -> () -> Bool;
    compare_tuple0 = |x, y| x == y;

    main : IO ();
    main = (
        assert_eq(|_|"", compare_tuple2((42, true), (42, true)), true);;
        assert_eq(|_|"", compare_tuple1((42,), (42,)), true);;
        assert_eq(|_|"", compare_tuple0((), ()), true);;
        pure()
    );
    "##;
    test_source(&source, Configuration::develop_mode());
}

/// Verifies the order in which `product` yields pairs, with the elements of the receiver
/// varying fastest, and that it yields nothing when either iterator is empty.
#[test]
pub fn test_iterator_product() {
    let source = r##"
    module Main;
    
    main : IO ();
    main = (
        assert_eq(|_|"", [1, 2, 3].to_iter.product(['a', 'b'].to_iter).to_array, [(1, 'a'), (2, 'a'), (3, 'a'), (1, 'b'), (2, 'b'), (3, 'b')]);;
        assert_eq(|_|"", [1, 2, 3].to_iter.product(([] : Array U8).to_iter).to_array, []);;
        assert_eq(|_|"", ([] : Array I64).to_iter.product(['a', 'b'].to_iter).to_array, []);;
        assert_eq(|_|"", ([] : Array I64).to_iter.product(([] : Array U8).to_iter).to_array, []);;
        pure()
    );
    "##;
    test_source(&source, Configuration::develop_mode());
}

/// Verifies that a pipeline of `product` and `filter_map` finds the Pythagorean triples with
/// `a <= b < 50` and `c < 5000`, and prints the time it takes. Between two triples `filter_map`
/// skips hundreds of thousands of elements on average by tail calls, so the test also checks that
/// those calls run in constant stack at every optimization level.
///
/// The depth makes this a stack test, so Valgrind is switched off to keep it fast;
/// `test_iterator_filtermap_fast` runs the same pipeline under Valgrind.
#[test]
pub fn test_iterator_filtermap() {
    let source = r##"
    module Main;
    
    main : IO ();
    main = (
        let n = 50;
        let (triples, time) = consumed_time_while_lazy(|_|
            let r1 = range(1, n);
            let r2 = range(1, 2*n*n);
            r1.product(r1).product(r2).filter_map(|((a, b), c)|
                if a > b { none() };
                if a*a + b*b != c*c { none() };
                some((a, b, c))
            ).to_array
        );
        println("pythagorean_triple: " + time.to_string);;
        assert_eq(|_|"pythagorean_triple", triples, [
            (3, 4, 5), (6, 8, 10), (5, 12, 13), (9, 12, 15), (8, 15, 17), (12, 16, 20), (15, 20, 25), (7, 24, 25), (10, 24, 26),
            (20, 21, 29), (18, 24, 30), (16, 30, 34), (21, 28, 35), (12, 35, 37), (15, 36, 39), (24, 32, 40), (9, 40, 41), (27, 36, 45),
            (30, 40, 50), (14, 48, 50), (24, 45, 51), (20, 48, 52), (28, 45, 53), (33, 44, 55), (40, 42, 58), (36, 48, 60)
        ]);;
        pure()
    );
    "##;
    let mut config = Configuration::develop_mode();
    config.set_valgrind(ValgrindTool::None);
    test_source(&source, config);
}

/// Verifies that a pipeline of `product` and `filter_map` finds the one Pythagorean triple
/// with `a <= b < 5` and `c < 50`, `(3, 4, 5)`. The input is small enough to run under
/// Valgrind.
#[test]
pub fn test_iterator_filtermap_fast() {
    let source = r##"
    module Main;
    
    main : IO ();
    main = (
        let n = 5;
        let (triples, time) = consumed_time_while_lazy(|_|
            let r1 = range(1, n);
            let r2 = range(1, 2*n*n);
            r1.product(r1).product(r2).filter_map(|((a, b), c)|
                if a > b { none() };
                if a*a + b*b != c*c { none() };
                some((a, b, c))
            ).to_array
        );
        println("pythagorean_triple: " + time.to_string);;
        assert_eq(|_|"pythagorean_triple", triples, [(3, 4, 5)]);;
        pure()
    );
    "##;
    test_source(&source, Configuration::develop_mode());
}

/// Verifies that `get_size` counts the elements of an iterator, including 0 for an empty one.
#[test]
pub fn test_iterator_get_size() {
    let source = r##"
    module Main;
    
    main : IO ();
    main = (
        assert_eq(|_|"", [1, 2, 3].to_iter.get_size, 3);;
        assert_eq(|_|"", ([] : Array I64).to_iter.get_size, 0);;
        pure()
    );
    "##;
    test_source(&source, Configuration::develop_mode());
}

/// Verifies that `Iterator::empty`, converted to a `DynIterator`, has no elements.
#[test]
pub fn test_iterator_empty() {
    let source = r##"
    module Main;
    
    main : IO ();
    main = (
        let it : DynIterator I64 = Iterator::empty.to_dyn;
        assert_eq(|_|"", it.get_size, 0);;
        pure()
    );
    "##;
    test_source(&source, Configuration::develop_mode());
}

/// Verifies that `pop_first` drops the first element, and leaves an empty iterator empty.
#[test]
pub fn test_iterator_pop_first() {
    let source = r##"
    module Main;
    
    main : IO ();
    main = (
        assert_eq(|_|"", range(1, 4).pop_first.to_array, [2, 3]);;
        assert_eq(|_|"", range(0, 0).pop_first.to_array, []);;
        pure()
    );
    "##;
    test_source(&source, Configuration::develop_mode());
}

/// Verifies that `is_empty` is false for an iterator with elements and true for one without.
#[test]
pub fn test_iterator_is_empty() {
    let source = r##"
    module Main;
    
    main : IO ();
    main = (
        assert_eq(|_|"", range(1, 4).is_empty, false);;
        assert_eq(|_|"", range(0, 0).is_empty, true);;
        pure()
    );
    "##;
    test_source(&source, Configuration::develop_mode());
}

/// Verifies that `fold_m` runs its step in the monad once per element, in order, passing the
/// accumulator along: the sum after element `i` is `i * (i + 1) / 2`.
#[test]
pub fn test_iterator_fold_m() {
    let source = r##"
    module Main;
    
    main : IO ();
    main = (
        range(0, 10).fold_m(0, |i, sum|
            let sum = sum + i;
            assert_eq(|_|"", sum, i * (i + 1) / 2);;
            pure $ sum
        );;
        pure()
    );
    "##;
    test_source(&source, Configuration::develop_mode());
}

/// Verifies that `loop_iter_m` carries the accumulator through `continue_m` in order, and that
/// `break_m` ends the loop before the remaining elements.
#[test]
pub fn test_iterator_loop_iter_m() {
    let source = r##"
    module Main;
    
    main : IO ();
    main = (
        range(0, 20).loop_iter_m(0, |i, sum|
            if i == 10 { break_m $ sum };
            let sum = sum + i;
            assert_eq(|_|"", sum, i * (i + 1) / 2);;
            continue_m $ sum
        );;
        pure()
    );
    "##;
    test_source(&source, Configuration::develop_mode());
}

/// Verifies that `Iterator::generate` yields the second element of each pair its function
/// returns and continues from the first, and yields nothing when the function first returns
/// `none()`.
#[test]
pub fn test_iterator_generate() {
    let source = r##"
    module Main;
    
    main : IO ();
    main = (
        let iter = Iterator::generate(0, |_| Option::none());
        assert_eq(|_|"", iter.to_array, [] : Array I64);;

        let iter = Iterator::generate(0, |i| if i == 3 { Option::none() } else { Option::some $ (i+1, i) });
        assert_eq(|_|"", iter.to_array, [0, 1, 2]);;

        pure()
    );
    "##;
    test_source(&source, Configuration::develop_mode());
}

/// Verifies that `intersperse` puts the separator between elements alone, so an iterator of
/// one element or of none is unchanged.
#[test]
pub fn test_iterator_intersperse() {
    let source = r##"
    module Main;
    
    main : IO ();
    main = (
        assert_eq(|_|"", range(1, 4).intersperse(0).to_array, [1, 0, 2, 0, 3]);;
        assert_eq(|_|"", range(1, 2).intersperse(0).to_array, [1]);;
        assert_eq(|_|"", range(1, 1).intersperse(0).to_array, [] : Array I64);;
        pure()
    );
    "##;
    test_source(&source, Configuration::develop_mode());
}

/// Verifies that `take(n)` yields the first `n` elements, and nothing for `n = 0`.
#[test]
pub fn test_iterator_take() {
    let source = r##"
    module Main;
    
    main : IO ();
    main = (
        assert_eq(|_|"", range(1, 4).take(2).to_array, [1, 2]);;
        assert_eq(|_|"", range(1, 4).take(0).to_array, [] : Array I64);;
        pure()
    );
    "##;
    test_source(&source, Configuration::develop_mode());
}

/// Verifies that `zip` pairs elements in order and stops when the shorter iterator ends.
#[test]
pub fn test_iterator_zip() {
    let source = r##"
    module Main;
    
    main : IO ();
    main = (
        assert_eq(|_|"", range(1, 4).zip(range(4, 10)).to_array, [(1, 4), (2, 5), (3, 6)]);;
        pure()
    );
    "##;
    test_source(&source, Configuration::develop_mode());
}

/// Verifies that `enumerate` pairs each element with its index counted from 0, whatever the
/// elements are, and yields nothing for an empty iterator.
#[test]
pub fn test_iterator_enumerate() {
    let source = r##"
    module Main;
    
    main : IO ();
    main = (
        assert_eq(|_|"", range(0, 0).enumerate.to_array, []);;
        assert_eq(|_|"", range(2, 5).enumerate.to_array, [(0, 2), (1, 3), (2, 4)]);;
        pure()
    );
    "##;
    test_source(&source, Configuration::develop_mode());
}

/// Verifies binding in a `do` block over `DynIterator`: it yields every combination of the
/// bound elements, with the later binding varying fastest.
#[test]
pub fn test_iterator_monad() {
    let source = r##"
    module Main;
    
    main : IO ();
    main = (
        let iter = do {
            let x = *Iterator::range(1, 4).to_dyn;
            let y = *['A', 'B'].to_iter.to_dyn;
            pure $ (x, y)
        };
        assert_eq(|_|"", iter.to_array, [(1, 'A'), (1, 'B'), (2, 'A'), (2, 'B'), (3, 'A'), (3, 'B')]);;

        pure()
    );
    "##;
    test_source(&source, Configuration::develop_mode());
}

/// Verifies that `collect_m` over `Option` elements gives `some` of all values when every
/// element is `some`, and `none()` when any element is `none()`.
#[test]
pub fn test_iterator_collect_m() {
    let source = r##"
    module Main;
    
    main : IO ();
    main = (
        let res = [some(1), some(2), some(3)].to_iter.collect_m;
        assert_eq(|_|"", res, some([1, 2, 3]));;

        let res = [some(1), some(2), none()].to_iter.collect_m;
        assert_eq(|_|"", res, none());;

        pure()
    );
    "##;
    test_source(&source, Configuration::develop_mode());
}

/// Verifies that `Iterator::range(0, n)` yields 0 through `n - 1`, and nothing when `n` is 0
/// or less.
#[test]
pub fn test_range() {
    let source = r##"
    module Main;
    
    main : IO ();
    main = (
        assert_eq(|_|"1", Iterator::range(0, -2).to_array, []);;
        assert_eq(|_|"1", Iterator::range(0, -1).to_array, []);;
        assert_eq(|_|"1", Iterator::range(0, 0).to_array, []);;
        assert_eq(|_|"1", Iterator::range(0, 1).to_array, [0]);;
        assert_eq(|_|"1", Iterator::range(0, 2).to_array, [0, 1]);;
        assert_eq(|_|"1", Iterator::range(0, 3).to_array, [0, 1, 2]);;

        pure()
    );
    "##;
    test_source(&source, Configuration::develop_mode());
}

/// `Iterator::range_step` from 0 to 10 with a positive step yields the start and every step
/// after it that stays below the end, down to the start alone once the step exceeds the range;
/// a negative step over that ascending range yields nothing.
#[test]
pub fn test_range_step_1() {
    let source = r##"
    module Main;
    
    main : IO ();
    main = (
        assert_eq(|_|"A-2", Iterator::range_step(0, 10, -1).get_size, 0);;
        assert_eq(|_|"A1", Iterator::range_step(0, 10, 1).to_array, [0, 1, 2, 3, 4, 5, 6, 7, 8, 9]);;
        assert_eq(|_|"A2", Iterator::range_step(0, 10, 2).to_array, [0, 2, 4, 6, 8]);;
        assert_eq(|_|"A3", Iterator::range_step(0, 10, 3).to_array, [0, 3, 6, 9]);;
        assert_eq(|_|"A4", Iterator::range_step(0, 10, 4).to_array, [0, 4, 8]);;
        assert_eq(|_|"A5", Iterator::range_step(0, 10, 5).to_array, [0, 5]);;
        assert_eq(|_|"A6", Iterator::range_step(0, 10, 6).to_array, [0, 6]);;
        assert_eq(|_|"A7", Iterator::range_step(0, 10, 7).to_array, [0, 7]);;
        assert_eq(|_|"A8", Iterator::range_step(0, 10, 8).to_array, [0, 8]);;
        assert_eq(|_|"A9", Iterator::range_step(0, 10, 9).to_array, [0, 9]);;
        assert_eq(|_|"A10", Iterator::range_step(0, 10, 10).to_array, [0]);;
        assert_eq(|_|"A11", Iterator::range_step(0, 10, 11).to_array, [0]);;

        pure()
    );
    "##;
    test_source(&source, Configuration::develop_mode());
}

/// `Iterator::range_step` from 10 down to 0 with a negative step yields the start and every
/// step after it that stays above the end; a positive step over that descending range yields
/// nothing, and an empty range yields nothing for either sign of the step.
#[test]
pub fn test_range_step_2() {
    let source = r##"
    module Main;
    
    main : IO ();
    main = (

        assert_eq(|_|"B2", Iterator::range_step(10, 0, 2).get_size, 0);;
        assert_eq(|_|"B-1", Iterator::range_step(10, 0, -1).to_array, [10, 9, 8, 7, 6, 5, 4, 3, 2, 1]);;
        assert_eq(|_|"B-2", Iterator::range_step(10, 0, -2).to_array, [10, 8, 6, 4, 2]);;
        assert_eq(|_|"B-3", Iterator::range_step(10, 0, -3).to_array, [10, 7, 4, 1]);;
        assert_eq(|_|"B-4", Iterator::range_step(10, 0, -4).to_array, [10, 6, 2]);;
        assert_eq(|_|"B-5", Iterator::range_step(10, 0, -5).to_array, [10, 5]);;
        assert_eq(|_|"B-6", Iterator::range_step(10, 0, -6).to_array, [10, 4]);;
        assert_eq(|_|"B-7", Iterator::range_step(10, 0, -7).to_array, [10, 3]);;
        assert_eq(|_|"B-8", Iterator::range_step(10, 0, -8).to_array, [10, 2]);;
        assert_eq(|_|"B-9", Iterator::range_step(10, 0, -9).to_array, [10, 1]);;
        assert_eq(|_|"B-10", Iterator::range_step(10, 0, -10).to_array, [10]);;
        assert_eq(|_|"B-11", Iterator::range_step(10, 0, -11).to_array, [10]);;

        assert_eq(|_|"C1", Iterator::range_step(0, 0, 1).get_size, 0);;
        assert_eq(|_|"C-1", Iterator::range_step(0, 0, -1).get_size, 0);;

        pure()
    );
    "##;
    test_source(&source, Configuration::develop_mode());
}

/// `flat_map` concatenates the iterators the function returns, in the order of the elements,
/// and an element mapped to an empty iterator contributes nothing. Nested `flat_map`s enumerate
/// the Pythagorean triples up to 100 in lexicographic order.
#[test]
pub fn test_iterator_flat_map() {
    let source = r##"
    module Main;
    
    pythagorean_triples : I64 -> DynIterator (I64, I64, I64);
    pythagorean_triples = |limit| (
        Iterator::range(1, limit+1).flat_map(|a| (
            Iterator::range(a, limit+1).flat_map(|b| (
                Iterator::range(b, limit+1).filter(|c| (
                    a*a + b*b == c*c
                )).map(|c| (a, b, c))
            ))
        )).to_dyn
    );

    main : IO ();
    main = (
        let f = |x| range(0, max(0, x));
        let it = [-1, 0, 1, 2, 3].to_iter.flat_map(f);
        assert(|_|"", it.is_equal([0, 0, 1, 0, 1, 2].to_iter));;

        assert(|_|"", [].to_iter.flat_map(f).is_equal(Iterator::empty));;

        assert(|_|"", pythagorean_triples(100).is_equal([(3, 4, 5), (5, 12, 13), (6, 8, 10), (7, 24, 25), (8, 15, 17), (9, 12, 15), (9, 40, 41), (10, 24, 26), (11, 60, 61), (12, 16, 20), (12, 35, 37), (13, 84, 85), (14, 48, 50), (15, 20, 25), (15, 36, 39), (16, 30, 34), (16, 63, 65), (18, 24, 30), (18, 80, 82), (20, 21, 29), (20, 48, 52), (21, 28, 35), (21, 72, 75), (24, 32, 40), (24, 45, 51), (24, 70, 74), (25, 60, 65), (27, 36, 45), (28, 45, 53), (28, 96, 100), (30, 40, 50), (30, 72, 78), (32, 60, 68), (33, 44, 55), (33, 56, 65), (35, 84, 91), (36, 48, 60), (36, 77, 85), (39, 52, 65), (39, 80, 89), (40, 42, 58), (40, 75, 85), (42, 56, 70), (45, 60, 75), (48, 55, 73), (48, 64, 80), (51, 68, 85), (54, 72, 90), (57, 76, 95), (60, 63, 87), (60, 80, 100), (65, 72, 97)].to_iter));;

        pure()
    );
    "##;
    test_source(&source, Configuration::develop_mode());
}

/// `to_iter` on an `Option` yields the payload once for `some` and nothing for `none`.
#[test]
pub fn test_option_iterator() {
    let source = r##"
    module Main;
    
    main : IO ();
    main = (
        assert(|_|"", some(42).to_iter.is_equal(Iterator::empty.push_front(42)));;
        assert(|_|"", (none() : Option I64).to_iter.is_equal(Iterator::empty));;
        pure()
    );
    "##;
    test_source(&source, Configuration::develop_mode());
}

/// A type alias stands for its type in a global value's signature, a struct field, a trait
/// member's signature, a `let` annotation, and the head of a trait implementation.
#[test]
pub fn test_type_alias() {
    let source = r#"
        module Main; 
        
        // Test of higher kinded type alias is covered by Std::Lazy.

        type Name = String;

        // Type alias in declaration of global value.
        greet : Name -> String;
        greet = |name| "My name is " + name;

        // Type alias in type definition.
        type Person = box struct { name : Name };

        // Type alias in definition of trait.
        trait a : Named {
            get_name : a -> Name;
        }
        impl Person : Named {
            get_name = @name;
        }
        
        // Implement trait on type alias.
        trait a : MyToString {
            to_string : a -> String;
        }
        impl Name : MyToString {
            to_string = |s : Name| s;
        }

        main : IO ();
        main = (
            assert_eq(|_|"", "John".greet + " " + get_name(Person { name : "Smith" }), "My name is John Smith");;

            // Type alias in type annotation.
            let names : Array Name = ["John Smith"];
            assert_eq(|_|"", names.@(0).MyToString::to_string, "John Smith");;

            pure()
        );
    "#;
    test_source(&source, Configuration::develop_mode());
}

/// A type alias whose parameter is a type constructor applies it in its body: `Swap () IO`
/// expands to `IO ()`, the type of `main`.
#[test]
pub fn test_type_alias_higher_kinded_argument() {
    let source = r#"
        module Main; 
        
        type Swap a f = f a;

        main : Swap () IO;
        main = (
            pure()
        );
    "#;
    test_source(&source, Configuration::develop_mode());
}

/// A signature may name a type variable that stands only in an argument the alias drops:
/// `f : Ignore a -> I64` stands for `I64 -> I64`, and the program compiles.
#[test]
pub fn test_a_type_variable_an_alias_drops_leaves_the_signature_valid() {
    let source = r##"
    module Main;

    type Ignore a = I64;

    f : Ignore a -> I64;
    f = |x| x + 1;

    main : IO ();
    main = assert_eq(|_|"", f(1), 2);
    "##;
    test_source(&source, Configuration::develop_mode());
}

/// Expanding `Ignore a` removes `a` from the type of `f`, so the body of `f` cannot name it.
#[test]
pub fn test_a_type_variable_an_alias_drops_is_unknown_in_the_body() {
    let source = r##"
    module Main;

    type Ignore a = I64;

    f : Ignore a -> I64;
    f = |x| (
        let y : Array a = [];
        x + y.@size
    );

    main : IO ();
    main = assert_eq(|_|"", f(1), 1);
    "##;
    test_source_fail(
        &source,
        Configuration::develop_mode(),
        "Unknown type variable `a`.",
    );
}

/// A type variable that an alias drops and that stands elsewhere in the signature as well is still
/// one of the signature: the body of `f : Ignore a -> a -> Array a` names `a`, and each use of `f`
/// chooses a type for it.
#[test]
pub fn test_a_type_variable_an_alias_drops_and_the_signature_also_writes_elsewhere() {
    let source = r##"
    module Main;

    type Ignore a = I64;

    f : Ignore a -> a -> Array a;
    f = |n, x| (
        let y : Array a = [x];
        y.resize(n, x)
    );

    main : IO ();
    main = (
        assert_eq(|_|"", f(2, 7), [7, 7]);;
        assert_eq(|_|"", f(2, "s"), ["s", "s"])
    );
    "##;
    test_source(&source, Configuration::develop_mode());
}

/// A type variable that an alias drops from the type and that a trait constraint still names,
/// `[a : ToString] Ignore a -> String`, is reported as leaving the signature ambiguous.
#[test]
pub fn test_a_type_variable_an_alias_drops_and_a_constraint_names_is_ambiguous() {
    let source = r##"
    module Main;

    type Ignore a = I64;

    f : [a : ToString] Ignore a -> String;
    f = |n| n.to_string;

    main : IO ();
    main = assert_eq(|_|"", f(1), "1");
    "##;
    test_source_fail(
        &source,
        Configuration::develop_mode(),
        "Type variable `a` is not fixed by this type signature",
    );
}

/// A type alias may stand wherever a signature writes a type: in the constraint and the equality of
/// a global value and of a trait member, in the head, the context and the associated type of an
/// implementation, in the signature the implementation writes for a member, and in a field of a type.
#[test]
pub fn test_type_alias_in_every_part_of_a_signature() {
    let source = r##"
    module Main;

    type Id x = x;
    type Num = I64;
    type Pair a b = (a, b);

    trait c : Holder {
        type Held c;
        held : Id c -> Id (Held c);
        label : [Id it : Iterator, Item (Id it) = Id Num] Id it -> Id c -> Id String;
    }

    impl [Id a : ToString, Id b : Iterator, Item (Id b) = Id Num] Pair a b : Holder {
        type Held (Pair a b) = Pair a Num;
        held : Pair (Id a) b -> Pair a Num;
        held = |(x, it)| (x, it.fold(0, |e, s| s + e));
        label = |nums, (x, _)| x.to_string + nums.fold(0, |e, s| s + e).to_string;
    }

    type Cell a = box struct { cell : Id (Array (Id a)) };
    type Choice = union { num : Id Num, text : Id String };

    sum_text : [Id it : Iterator, Item (Id it) = Id Num] Id it -> Id String;
    sum_text = |it| it.fold(0, |e, s| s + e).to_string;

    main : Id (IO ());
    main = (
        let pair = ("a", [1, 2].to_iter);
        let (name, sum) = pair.held;
        assert_eq(|_|"", (name, sum), ("a", 3));;
        assert_eq(|_|"", pair.label([3, 4].to_iter), "a7");;
        assert_eq(|_|"", sum_text([1, 2].to_iter), "3");;
        let cell = Cell { cell : [1] }.mod_cell(push_back(2));
        assert_eq(|_|"", cell.@cell, [1, 2]);;
        assert_eq(|_|"", num(1).as_num, 1)
    );
    "##;
    test_source(&source, Configuration::develop_mode());
}

/// A type alias used as its own argument, `MyArray (MyArray I64)`, expands to `Array (Array
/// I64)` and compiles.
#[test]
pub fn test_circular_aliasing_issue42() {
    let source = r##"
    module Main;

    type MyArray a = Array a;
    
    main: IO ();
    main = (
        let arr: MyArray (MyArray I64)  = [ [] ];
        pure()
    );
    "##;
    test_source(&source, Configuration::develop_mode());
}

/// A type alias given fewer arguments than it declares, here in the head of a trait
/// implementation, is reported as not fully applied.
#[test]
pub fn test_unsaturated_type_alias() {
    let source = r##"
    module Main;

    type Hoge a b = a -> b;

    impl Hoge a : Functor {
        map = |f, g| g >> f;
    }
    
    main: IO ();
    main = (
        let hoge : Hoge I64 String = to_string;
        pure()
    );
    "##;
    test_source_fail(
        &source,
        Configuration::develop_mode(),
        "Cannot resolve type alias `Main::Hoge` in `Main::Hoge a` because it is not fully applied.",
    );
}

/// Two type aliases each defined as the other are reported as circular.
#[test]
pub fn test_two_type_aliases_standing_for_each_other_are_circular() {
    let source = r##"
    module Main;

    type Fizz = Buzz;
    type Buzz = Fizz;
    
    main: IO ();
    main = (
        let fizz : Fizz = 42;
        pure()
    );
    "##;
    test_source_fail(
        &source,
        Configuration::develop_mode(),
        "Circular type aliasing is found in `Main::Fizz`.",
    );
}

/// A type alias whose definition contains the alias itself, `type Hoge = Array Hoge`, is
/// reported as circular.
#[test]
pub fn test_a_type_alias_holding_itself_in_its_value_is_circular() {
    let source = r##"
    module Main;

    type Hoge = Array Hoge;
    
    main: IO ();
    main = (
        let hoge : Hoge = [];
        pure()
    );
    "##;
    test_source_fail(
        &source,
        Configuration::develop_mode(),
        "Circular type aliasing is found in `Main::Hoge`.",
    );
}

/// A type alias with a parameter whose definition applies the alias again, `type Hoge a = Hoge
/// I64`, is reported as circular, and the report names the applied alias.
#[test]
pub fn test_a_type_alias_standing_for_itself_at_another_argument_is_circular() {
    let source = r##"
    module Main;

    type Hoge a = Hoge I64;
    
    main: IO ();
    main = (
        let hoge : Hoge Bool = [];
        pure()
    );
    "##;
    test_source_fail(
        &source,
        Configuration::develop_mode(),
        "Circular type aliasing is found in `Main::Hoge Std::I64`.",
    );
}

/// Calling a trait member on a type that has no implementation of the trait is reported as a
/// type mismatch that says the trait constraint cannot be deduced.
#[test]
pub fn test_call_unimplemented_trait_method_regression_issue_43() {
    let source = r##"
        module Main;

        trait a: Foo {
            foo: a -> IO ();
        }
        
        main: IO ();
        main = (
            123.foo
        );
    "##;
    test_source_fail(
        &source,
        Configuration::develop_mode(),
        "`Std::I64 : Main::Foo` cannot be deduced.\n`Main::Foo::foo` of type `[a : Main::Foo] a -> Std::IO ()` does not match the expected type `Std::I64 -> Std::IO ()`.",
    );
}

/// Each C type alias from `CChar` to `CDouble` has a conversion function, callable on both an
/// `I64` and an `F64`, whose result has that alias as its type.
#[test]
pub fn test_c_type_aliases() {
    let source = r##"
        module Main;
                
        main: IO ();
        main = (
            let x : CChar = 42.c_char;
            let x : CChar = 42.0.c_char;

            let x : CUnsignedChar = 42.c_unsigned_char;
            let x : CUnsignedChar = 42.0.c_unsigned_char;
            
            let x : CShort = 42.c_short;
            let x : CShort = 42.0.c_short;

            let x : CUnsignedShort = 42.c_unsigned_short;
            let x : CUnsignedShort = 42.0.c_unsigned_short;

            let x : CInt = 42.c_int;
            let x : CInt = 42.0.c_int;

            let x : CUnsignedInt = 42.c_unsigned_int;
            let x : CUnsignedInt = 42.0.c_unsigned_int;

            let x : CLong = 42.c_long;
            let x : CLong = 42.0.c_long;

            let x : CUnsignedLong = 42.c_unsigned_long;
            let x : CUnsignedLong = 42.0.c_unsigned_long;

            let x : CLongLong = 42.c_long_long;
            let x : CLongLong = 42.0.c_long_long;

            let x : CUnsignedLongLong = 42.c_unsigned_long_long;
            let x : CUnsignedLongLong = 42.0.c_unsigned_long_long;

            let x : CSizeT = 42.c_size_t;
            let x : CSizeT = 42.0.c_size_t;

            let x : CFloat = 42.c_float;
            let x : CFloat = 42.0.c_float;

            let x : CDouble = 42.c_double;
            let x : CDouble = 42.0.c_double;

            pure()
        );
    "##;
    test_source(&source, Configuration::develop_mode());
}

/// `mutate_boxed` hands a C function the pointer to the data of a unique boxed value, and the
/// value it returns holds what C wrote there.
#[test]
pub fn test_mutate_boxed() {
    let source = r##"
        module Main;
                
        main: IO ();
        main = (
            let x : Box I32 = Box { value : 0_I32 };
            let (x, _) = x.mutate_boxed(|ptr| IO::from_runner $ |ios|
                "%d".borrow_c_str(|c_str|
                    FFI_CALL_IOS[CInt snprintf(Ptr, CSizeT, Ptr, ...), ptr, 4.c_size_t, c_str, 123.c_int, ios]
                )
            );
            assert_eq(|_|"", x.@value, 0x00333231_I32);; // '1' = 0x31, '2' = 0x32, '3' = 0x33, '\0' = 0x00
            pure()
        );
    "##;
    test_source(&source, Configuration::develop_mode());
}

/// `mutate_boxed_io`, run as an `IO` action, hands a C function the pointer to the data of a
/// unique boxed value, and the value it returns holds what C wrote there.
#[test]
pub fn test_mutate_boxed_io() {
    let source = r##"
        module Main;
                
        main: IO ();
        main = (
            println("test_mutate_boxed_io");; // This makes the `x` local and therefore unique.
            let x : Box I32 = Box { value : 0_I32 };
            let (x, _) = *x.mutate_boxed_io(|ptr| IO::from_runner $ |ios|
                "%d".borrow_c_str(|c_str|
                    FFI_CALL_IOS[CInt snprintf(Ptr, CSizeT, Ptr, ...), ptr, 4.c_size_t, c_str, 123.c_int, ios]
                )
            );
            assert_eq(|_|"", x.@value, 0x00333231_I32);; // '1' = 0x31, '2' = 0x32, '3' = 0x33, '\0' = 0x00
            pure()
        );
    "##;
    test_source(&source, Configuration::develop_mode());
}

/// Verifies that updating a field of an unbox struct still clones a boxed field another holder shares.
///
/// An unbox struct is always value-unique, so its field update takes the in-place branch with no
/// uniqueness check; the force-unique plug in that branch is what clones a shared field, so a write
/// to the field must not overwrite what the other holder sees.
#[test]
pub fn test_field_update_on_unbox_struct_clones_shared_field() {
    let source = r##"
            module Main;

            main : IO ();
            main = (
                let arr = Array::fill(3, 0);
                let keep = [arr];
                let pair = (arr, 7);
                let pair = pair.mod_0(|a| a.set(0, 99));
                assert_eq(|_|"fail: the other holder was overwritten", keep.@(0).@(0), 0);;
                assert_eq(|_|"fail: the write did not land", pair.@0.@(0), 99);;
                pure()
            );
        "##;
    test_source(&source, Configuration::develop_mode());
}

/// Verifies that the uniqueness of a boxed field of an unbox struct can be tested by acting on the
/// field with `unsafe_is_unique` (the `(Bool, _)` functor).
///
/// `unsafe_is_unique` cannot be called on the unbox struct itself (it is not `Boxed`), and an unbox
/// value is trivially unique anyway. What a wrapper type like `Destructor`-holding `MPZ` needs is the
/// sharing of the *boxed field*, which the field `act` recovers: the punch hands the boxed value to
/// the action at the reference count the wrapper was held at, so the flag reads `true` only when the
/// field is genuinely unshared.
#[test]
pub fn test_field_uniqueness_via_act() {
    let source = r##"
            module Main;

            type Wrap = unbox struct { _0 : Box I64 };

            main : IO ();
            main = (
                // The boxed field is unshared here, so the flag is true.
                let w = Wrap { _0 : Box::make(42) };
                let (unique, w) = w.act__0(unsafe_is_unique);
                eval w;
                assert_eq(|_|"fail: the field should be unique", unique, true);;

                // Another holder keeps the same boxed field alive across the check, so the flag is false.
                let w = Wrap { _0 : Box::make(42) };
                let keep = w;
                let (unique, w) = w.act__0(unsafe_is_unique);
                assert_eq(|_|"fail: the field should be shared", unique, false);;
                assert_eq(|_|"fail: the other holder was disturbed", keep.@_0.@value, 42);;
                eval w;

                pure()
            );
        "##;
    test_source(&source, Configuration::develop_mode());
}

/// Verifies that consecutive `mutate_elements` writes to an unshared array accumulate in place.
///
/// Writing through the element pointer of an array nothing else holds updates it in place, so a
/// second write sees what the first one left — including where the check that clones a shared array
/// has been dropped as provably unnecessary.
#[test]
pub fn test_mutate_elements_repeated() {
    let source = r##"
        module Main;

        main: IO ();
        main = (
            let x = Array::fill(4, 0_U8);
            let (x, _) = x.mutate_elements(|ptr| FFI_CALL_IO[Ptr memset(Ptr, I32, I64), ptr, 1_I32, 4]);
            let (x, _) = x.mutate_elements(|ptr| FFI_CALL_IO[Ptr memset(Ptr, I32, I64), ptr, 2_I32, 2]);
            assert_eq(|_|"second write", x.@(0), 2_U8);;
            assert_eq(|_|"first write kept", x.@(3), 1_U8);;
            pure()
        );
    "##;
    test_source(&source, Configuration::develop_mode());
}

/// Verifies that consecutive `mutate_elements_io` writes to an unshared array accumulate in
/// place, with the written array read from the result of the `IO` action.
#[test]
pub fn test_mutate_elements_io_repeated() {
    let source = r##"
        module Main;

        main: IO ();
        main = (
            let x = Array::fill(4, 0_U8);
            let (x, _) = *x.mutate_elements_io(|ptr| FFI_CALL_IO[Ptr memset(Ptr, I32, I64), ptr, 1_I32, 4]);
            let (x, _) = *x.mutate_elements_io(|ptr| FFI_CALL_IO[Ptr memset(Ptr, I32, I64), ptr, 2_I32, 2]);
            assert_eq(|_|"second write", x.@(0), 2_U8);;
            assert_eq(|_|"first write kept", x.@(3), 1_U8);;
            pure()
        );
    "##;
    test_source(&source, Configuration::develop_mode());
}

/// `mutate_boxed` on a boxed value that another binding still holds writes to a copy: the
/// returned value holds what C wrote, and the original keeps its old value.
#[test]
pub fn test_mutate_boxed_shared() {
    let source = r##"
        module Main;
                
        main: IO ();
        main = (
            let x : Box I32 = Box { value : 0_I32 };
            let (y, _) = x.mutate_boxed(|ptr| IO::from_runner $ |ios|
                "%d".borrow_c_str(|c_str|
                    FFI_CALL_IOS[CInt snprintf(Ptr, CSizeT, Ptr, ...), ptr, 4.c_size_t, c_str, 123.c_int, ios]
                )
            );
            assert_eq(|_|"", x.@value, 0_I32);;
            assert_eq(|_|"", y.@value, 0x00333231_I32);; // '1' = 0x31, '2' = 0x32, '3' = 0x33, '\0' = 0x00
            pure()
        );
    "##;
    test_source(&source, Configuration::develop_mode());
}

/// `mutate_boxed_io` on a boxed value that another binding still holds writes to a copy: the
/// returned value holds what C wrote, and the original keeps its old value.
#[test]
pub fn test_mutate_boxed_io_shared() {
    let source = r##"
        module Main;
                
        main: IO ();
        main = (
            let x : Box I32 = Box { value : 0_I32 };
            let (y, _) = *x.mutate_boxed_io(|ptr| IO::from_runner $ |ios|
                "%d".borrow_c_str(|c_str|
                    FFI_CALL_IOS[CInt snprintf(Ptr, CSizeT, Ptr, ...), ptr, 4.c_size_t, c_str, 123.c_int, ios]
                )
            );
            assert_eq(|_|"", x.@value, 0_I32);;
            assert_eq(|_|"", y.@value, 0x00333231_I32);; // '1' = 0x31, '2' = 0x32, '3' = 0x33, '\0' = 0x00
            pure()
        );
    "##;
    test_source(&source, Configuration::develop_mode());
}

/// `mutate_elements` and `mutate_boxed` run in a global value's initializer, and a write through
/// either one to the global afterwards goes to a copy: the global keeps what its initializer wrote.
#[test]
pub fn test_mutate_elements_and_mutate_boxed_in_global_initializer() {
    let source = r##"
        module Main;

        g_arr : Array U8;
        g_arr = [0_U8, 0_U8].mutate_elements(|ptr| FFI_CALL_IO[Ptr memset(Ptr, CInt, CSizeT), ptr, 7.c_int, 1.c_size_t]).@0;

        g_box : Box I32;
        g_box = Box { value : 0_I32 }.mutate_boxed(|ptr| FFI_CALL_IO[Ptr memset(Ptr, CInt, CSizeT), ptr, 7.c_int, 1.c_size_t]).@0;

        main : IO ();
        main = (
            assert_eq(|_|"", g_arr, [7_U8, 0_U8]);;
            assert_eq(|_|"", g_box.@value, 7_I32);;
            let (arr, _) = g_arr.mutate_elements(|ptr| FFI_CALL_IO[Ptr memset(Ptr, CInt, CSizeT), ptr, 9.c_int, 2.c_size_t]);
            let (box, _) = g_box.mutate_boxed(|ptr| FFI_CALL_IO[Ptr memset(Ptr, CInt, CSizeT), ptr, 9.c_int, 1.c_size_t]);
            assert_eq(|_|"", arr, [9_U8, 9_U8]);;
            assert_eq(|_|"", box.@value, 9_I32);;
            assert_eq(|_|"", g_arr, [7_U8, 0_U8]);;
            assert_eq(|_|"", g_box.@value, 7_I32);;
            pure()
        );
    "##;
    test_source(&source, Configuration::develop_mode());
}

/// `get_errno` reads the `errno` that a failing C call (`fopen` with an invalid mode) sets
/// after `clear_errno`, so the value is nonzero.
#[test]
pub fn test_get_errno() {
    let source = r##"
        module Main;
                
        main: IO ();
        main = (
            let errno = *(IO::from_runner $ |state| "a_path_where_no_file_exists".borrow_c_str(|file|
                "invalid_file_mode".borrow_c_str(|mode|
                    let (state, _) = (clear_errno.@runner)(state);
                    let (state, _) = FFI_CALL_IOS[Ptr fopen(Ptr, Ptr), file, mode, state];
                    (get_errno.@runner)(state)
                )
            ));
            assert(|_|"", errno != 0.c_int);;
            pure()
        );
    "##;
    test_source(&source, Configuration::develop_mode());
}

/// `*` inside a struct literal or a tuple binds the components in the order they are written: the
/// value of the one written first is held while the later one runs through its values.
#[test]
pub fn test_monadic_bind_and_make_struct_ordering() {
    let source = r##"
        module Main;
        
        type Pair a b = struct { x : a, y : b };

        impl [a : ToString, b : ToString] Pair a b : ToString {
            to_string = |p| "(" + p.@x.to_string + ", " + p.@y.to_string + ")";
        }

        main: IO ();
        main = (
            let pairs = do { pure $ Pair { x : *[1, 2], y : *["a", "b"] } }; // Fix `x` first, and move `y`
            assert_eq(|_|"", 
                            pairs.to_iter.map(to_string).join(", "), 
                            "(1, a), (1, b), (2, a), (2, b)");;

            let pairs = do { pure $ Pair { y : *["a", "b"], x : *[1, 2] } }; // Fix `y` first, and move `x`.
            assert_eq(|_|"", 
                            pairs.to_iter.map(to_string).join(", "), 
                            "(1, a), (2, a), (1, b), (2, b)");;

            let pairs = do { pure $ (*[1, 2], *["a", "b"]) }; // Fix `0` first, and move `1`
            assert_eq(|_|"", 
                            pairs.to_iter.map(to_string).join(", "), 
                            "(1, a), (1, b), (2, a), (2, b)");;

            pure()
        );
    "##;
    test_source(&source, Configuration::develop_mode());
}

/// `*` in a function application binds in the order the two are written: in `f(x)` and `f $ x` the
/// function's value is held while the argument's runs through its values, and in `x.f` the
/// argument's is held while the function's runs.
#[test]
pub fn test_monadic_bind_and_function_application_ordering() {
    let source = r##"
        module Main;
    
        main: IO ();
        main = (
            let funs = [|x| (x, 0), |x| (x, 1)];
            let vals = [false, true];

            let xs = do { pure $ (*funs)(*vals) };
            assert_eq(|_|"", xs, [(false, 0), (true, 0), (false, 1), (true, 1)]);;

            let xs = do { pure $ (*funs) $ (*vals) };
            assert_eq(|_|"", xs, [(false, 0), (true, 0), (false, 1), (true, 1)]);;

            let xs = do { pure $ (*vals).(*funs) };
            assert_eq(|_|"", xs, [(false, 0), (false, 1), (true, 0), (true, 1)]);;

            pure()
        );
    "##;
    test_source(&source, Configuration::develop_mode());
}

/// `act` on a uniquely owned struct, over the four combinations of a boxed or unboxed struct with a
/// boxed or unboxed field, at an actor that yields a value and at one that yields nothing. The actor
/// asserts that the array field it is handed is unique.
#[test]
pub fn test_struct_act() {
    let source = MAIN_MODULE_WITH_ARRAY_ASSERT_UNIQUE.to_string()
        + r##"
                
        // Boxed struct with a boxed field.
        type BB = box struct { x : Array Bool, y : Array I64, z : I64 };
        impl BB : Eq {
            eq = |lhs, rhs| lhs.@x == rhs.@x && lhs.@y == rhs.@y && lhs.@z == rhs.@z;
        }

        // Boxed struct with an unboxed field.
        type BU = box struct { x : Bool, y : Array I64, z : I64 };
        impl BU : Eq {
            eq = |lhs, rhs| lhs.@x == rhs.@x && lhs.@y == rhs.@y && lhs.@z == rhs.@z;
        }

        // Unboxed struct with a boxed field.
        type UB = unbox struct { x : Array Bool, y : Array I64, z : I64 };
        impl UB : Eq {
            eq = |lhs, rhs| lhs.@x == rhs.@x && lhs.@y == rhs.@y && lhs.@z == rhs.@z;
        }

        // Unboxed struct with an unboxed field.
        type UU = unbox struct { x : Bool, y : Array I64, z : I64 };
        impl UU : Eq {
            eq = |lhs, rhs| lhs.@x == rhs.@x && lhs.@y == rhs.@y && lhs.@z == rhs.@z;
        }

        // Generic boxed struct with a boxed field.
        type GB a = box struct { x : Array a, y : Array I64, z : I64 };
        impl [a : Eq] GB a : Eq {
            eq = |lhs, rhs| lhs.@x == rhs.@x && lhs.@y == rhs.@y && lhs.@z == rhs.@z;
        }

        main: IO ();
        main = (
            pure();; // To make the `s` defined below not global and therefore unique.

            let actor_array = |x| let x = x.Array::assert_unique(|_|""); if x.Array::@size > 0 { Option::some(x) } else { Option::none() };
            let actor_bool = |x| if x { Option::some(x) } else { Option::none() };

            // BB case 1
            let s = BB { x : [true], y : [1, 2], z : 3 };
            assert_eq(|_|"", s.act_x(actor_array), Option::some(BB { x : [true], y : [1, 2], z : 3 }));;

            // BB case 2
            let s = BB { x : [], y : [1, 2], z : 3 };
            assert_eq(|_|"", s.act_x(actor_array), Option::none());;

            // BU case 1
            let s = BU { x : true, y : [1, 2], z : 3 };
            assert_eq(|_|"", s.act_x(actor_bool), Option::some(BU { x : true, y : [1, 2], z : 3 }));;

            // BU case 2
            let s = BU { x : false, y : [1, 2], z : 3 };
            assert_eq(|_|"", s.act_x(actor_bool), Option::none());;

            // UB case 1
            let s = UB { x : [true], y : [1, 2], z : 3 };
            assert_eq(|_|"", s.act_x(actor_array), Option::some(UB { x : [true], y : [1, 2], z : 3 }));;

            // UB case 2
            let s = UB { x : [], y : [1, 2], z : 3 };
            assert_eq(|_|"", s.act_x(actor_array), Option::none());;

            // UU case 1
            let s = UU { x : true, y : [1, 2], z : 3 };
            assert_eq(|_|"", s.act_x(actor_bool), Option::some(UU { x : true, y : [1, 2], z : 3 }));;

            // UU case 2
            let s = UU { x : false, y : [1, 2], z : 3 };
            assert_eq(|_|"", s.act_x(actor_bool), Option::none());;

            // GB case 1
            let s = GB { x : [true], y : [1, 2], z : 3 };
            assert_eq(|_|"", s.act_x(actor_array), Option::some(GB { x : [true], y : [1, 2], z : 3 }));;

            // GB case 2
            let s = GB { x : [], y : [1, 2], z : 3 };
            assert_eq(|_|"", s.act_x(actor_array), Option::none());;

            pure()
        );
    "##;
    test_source(&source, Configuration::develop_mode());
}

/// `act` on a struct the caller goes on holding, on one whose field is shared with another binding,
/// and on both at once: the update leaves what the other holder sees as it was. Also covers a
/// generic struct, and a functor whose `map` rebuilds the struct more than once.
#[test]
pub fn test_struct_act2() {
    let source = r##"
        module Main;
                
        // Boxed struct with a boxed field.
        type BB = box struct { x : Array Bool, y : Array I64, z : I64 };
        impl BB : Eq {
            eq = |lhs, rhs| lhs.@x == rhs.@x && lhs.@y == rhs.@y && lhs.@z == rhs.@z;
        }

        // Boxed struct with an unboxed field.
        type BU = box struct { x : Bool, y : Array I64, z : I64 };
        impl BU : Eq {
            eq = |lhs, rhs| lhs.@x == rhs.@x && lhs.@y == rhs.@y && lhs.@z == rhs.@z;
        }

        // Unboxed struct with a boxed field.
        type UB = unbox struct { x : Array Bool, y : Array I64, z : I64 };
        impl UB : Eq {
            eq = |lhs, rhs| lhs.@x == rhs.@x && lhs.@y == rhs.@y && lhs.@z == rhs.@z;
        }

        // Unboxed struct with an unboxed field.
        type UU = unbox struct { x : Bool, y : Array I64, z : I64 };
        impl UU : Eq {
            eq = |lhs, rhs| lhs.@x == rhs.@x && lhs.@y == rhs.@y && lhs.@z == rhs.@z;
        }

        // Generic boxed struct with a boxed field.
        type GB a = box struct { x : Array a, y : Array I64, z : I64 };
        impl [a : Eq] GB a : Eq {
            eq = |lhs, rhs| lhs.@x == rhs.@x && lhs.@y == rhs.@y && lhs.@z == rhs.@z;
        }

        main: IO ();
        main = (
            let actor_bool = |x| if x { Option::some(x) } else { Option::none() };

            // Case where BU is shared: the field is unboxed, so the update reads it and the struct
            // is left as it was.
            let s = BU { x : true, y : [1, 2], z : 3 };
            assert_eq(|_|"", s.act_x(actor_bool), Option::some(BU { x : true, y : [1, 2], z : 3 }));;
            assert_eq(|_|"", s, BU { x : true, y : [1, 2], z : 3 });;

            // Case where UU is shared.
            let s = UU { x : true, y : [1, 2], z : 3 };
            assert_eq(|_|"", s.act_x(actor_bool), Option::some(UU { x : true, y : [1, 2], z : 3 }));;
            assert_eq(|_|"", s, UU { x : true, y : [1, 2], z : 3 });;

            // Case where UB's field is shared with a binding that outlives the update.
            let actor_set = |x| if x.Array::@size > 0 { Option::some(x.set(0, false)) } else { Option::none() };
            let x = [true];
            let s = UB { x : x, y : [1, 2], z : 3 };
            assert_eq(|_|"", s.act_x(actor_set), Option::some(UB { x : [false], y : [1, 2], z : 3 }));;
            assert_eq(|_|"", x, [true]);;
            assert_eq(|_|"", s.@x, [true]);;

            // GB case 1
            let actor_array = |x| if x.Array::@size > 0 { Option::some(x) } else { Option::none() };
            let s = GB { x : [true], y : [1, 2], z : 3 };
            assert_eq(|_|"", s.act_x(actor_array), Option::some(GB { x : [true], y : [1, 2], z : 3 }));;

            // GB case 2
            let s = GB { x : [], y : [1, 2], z : 3 };
            assert_eq(|_|"", s.act_x(actor_array), Option::none());;

            // Case where BB is shared.
            let actor_array = |x| if x.Array::@size > 0 { Option::some(x.set(0, false)) } else { Option::none() };
            let s = BB { x : [true], y : [1, 2], z : 3 };
            assert_eq(|_|"", s.act_x(actor_array), Option::some(BB { x : [false], y : [1, 2], z : 3 }));;
            assert_eq(|_|"", s, BB { x : [true], y : [1, 2], z : 3 });;

            // Case where field is shared.
            let x = [true];
            let s = BB { x : x, y : [1, 2], z : 3 };
            assert_eq(|_|"", s.act_x(actor_array), Option::some(BB { x : [false], y : [1, 2], z : 3 }));;
            assert_eq(|_|"", x, [true]);;

            // Case where both of BB and field are shared.
            let x = [true];
            let s = BB { x : x, y : [1, 2], z : 3 };
            assert_eq(|_|"", s.act_x(actor_array), Option::some(BB { x : [false], y : [1, 2], z : 3 }));;
            assert_eq(|_|"", x, [true]);;
            assert_eq(|_|"", s, BB { x : [true], y : [1, 2], z : 3 });;

            // Case where `#plug_in(ps)` is called multiple times.
            let actor = |x| [x, x.push_back(false), x.push_back(true)];
            let s = BB { x : [true], y : [1, 2], z : 3 };
            assert_eq(|_|"", s.act_x(actor), [
                BB { x : [true],              y : [1, 2], z : 3 },
                BB { x : [true, false],       y : [1, 2], z : 3 },
                BB { x : [true, true],        y : [1, 2], z : 3 }
            ]);;

            pure()
        );
    "##;
    test_source(&source, Configuration::develop_mode());
}

/// `act` on the only field of an unboxed struct that holds a reference, where that field holds
/// a closure.
#[test]
pub fn test_struct_act_on_the_only_field_holding_a_closure() {
    let source = r##"
        module Main;

        type Maker = unbox struct { make : I64 -> Array I64, n : I64 };

        main : IO ();
        main = (
            let x = 7;
            let m = Maker { make : |n| Array::fill(n, x), n : 2 };
            let m = m.act_make(|f| Option::some(|n| f(n).push_back(9))).as_some;
            assert_eq(|_|"", (m.@make)(m.@n).@size, 3);;
            pure()
        );
    "##;
    test_source(&source, Configuration::develop_mode());
}

/// `act` on the only reference-counted field of an unboxed struct: while the actor runs, the struct
/// has that field punched out, so no part of it is reference-counted.
#[test]
pub fn test_struct_act_on_the_only_reference_counted_field() {
    let source = r##"
        module Main;

        type S = unbox struct { p : Array I64, n : I64 };

        main : IO ();
        main = (
            let s = S { p : [1, 2], n : 3 };
            let s = s.act_p(|p| Option::some(p.push_back(9))).as_some;
            assert_eq(|_|"", s.@p.@size + s.@n, 6);;
            pure()
        );
    "##;
    test_source(&source, Configuration::develop_mode());
}

/// `act` on the only reference-counted field of an unboxed struct, where the actor's functor
/// yields nothing: the struct with that field punched out is dropped, and the result is `none`.
#[test]
pub fn test_struct_act_yielding_nothing_on_the_only_reference_counted_field() {
    let source = r##"
        module Main;

        type S = unbox struct { p : Array I64, n : I64 };

        main : IO ();
        main = (
            let s = S { p : [1, 2], n : 3 };
            let r = s.act_p(|p| if p.@size == 0 { Option::some(p) } else { Option::none() });
            assert(|_|"", r.is_none);;
            pure()
        );
    "##;
    test_source(&source, Configuration::develop_mode());
}

/// `act` on the only reference-counted field of an unboxed struct at a functor whose `map` rebuilds
/// the struct more than once, so each rebuild reads the same punched struct.
#[test]
pub fn test_struct_act_plugging_in_more_than_once_on_the_only_reference_counted_field() {
    let source = r##"
        module Main;

        type S = unbox struct { p : Array I64, n : I64 };

        main : IO ();
        main = (
            let s = S { p : [1], n : 3 };
            let ss = s.act_p(|p| [p, p.push_back(2)]);
            assert_eq(|_|"", ss.map(|t| t.@p.@size + t.@n), [4, 5]);;
            pure()
        );
    "##;
    test_source(&source, Configuration::develop_mode());
}

/// `act` at the `Arrow` functor, whose `map` hands the plug back as a function: the caller decides
/// how many times the struct is rebuilt, and each rebuild reads the same punched struct, which here
/// still holds a field of its own beside the hole.
#[test]
pub fn test_struct_act_plugging_in_more_than_once_beside_a_sibling_field() {
    let source = r##"
        module Main;

        type S = unbox struct { p : Array I64, q : Array I64 };

        main : IO ();
        main = (
            let s = S { p : [1, 2], q : [10, 20] };
            let k = s.act_p(|p| |r| p.push_back(r));
            let a = k(7);
            let b = k(8);
            assert_eq(|_|"", a.@p, [1, 2, 7]);;
            assert_eq(|_|"", a.@q, [10, 20]);;
            assert_eq(|_|"", b.@p, [1, 2, 8]);;
            assert_eq(|_|"", b.@q, [10, 20]);;
            pure()
        );
    "##;
    test_source(&source, Configuration::develop_mode());
}

/// `act` at the `Arrow` functor where the function the update yields is dropped without being
/// called: the punched struct goes with it, and the field it still holds beside the hole is released
/// with it.
#[test]
pub fn test_struct_act_dropping_the_punched_struct_beside_a_sibling_field() {
    let source = r##"
        module Main;

        type S = unbox struct { p : Array I64, q : Array I64 };

        main : IO ();
        main = (
            let s = S { p : [1, 2], q : [10, 20] };
            let k = s.act_p(|p| |r| p.push_back(r));
            let _ = k;
            assert_eq(|_|"", 1, 1);;
            pure()
        );
    "##;
    test_source(&source, Configuration::develop_mode());
}

/// `act` at the pair functor, where the field is shared with a binding that outlives the update,
/// for a boxed and for an unboxed struct.
#[test]
pub fn test_struct_act_at_the_pair_functor() {
    let source = r##"
        module Main;

        type U = unbox struct { p : Array I64, q : Array I64 };
        type B = box struct { p : Array I64, q : Array I64 };

        main : IO ();
        main = (
            let a = [1, 2];
            let u = U { p : a, q : [7] };
            let (n, u2) = u.act_p(|p| (p.@size, p.push_back(9)));
            assert_eq(|_|"", n, 2);;
            assert_eq(|_|"", u2.@p, [1, 2, 9]);;
            assert_eq(|_|"", u2.@q, [7]);;

            let b = B { p : a, q : [8] };
            let (m, b2) = b.act_p(|p| (p.@size, p.push_back(9)));
            assert_eq(|_|"", m, 2);;
            assert_eq(|_|"", b2.@p, [1, 2, 9]);;
            assert_eq(|_|"", b2.@q, [8]);;
            assert_eq(|_|"", b.@p, [1, 2]);;

            assert_eq(|_|"", a, [1, 2]);;
            pure()
        );
    "##;
    test_source(&source, Configuration::develop_mode());
}

/// `act` and `mod` on a field whose neighbours also hold references: the middle field of an unboxed
/// struct of three arrays, a field holding a union, a field holding a nested unboxed struct, and a
/// field holding a closure. The update lands on that field and leaves the others as they were.
#[test]
pub fn test_struct_act_beside_fields_that_hold_references() {
    let source = r##"
        module Main;

        type Mid = unbox struct { a : Array I64, b : Array I64, c : Array I64 };
        type WithUnion = unbox struct { o : Option (Array I64), n : I64 };
        type Inner = unbox struct { v : Array I64, w : I64 };
        type Outer = unbox struct { i : Inner, s : String };
        type Closy = unbox struct { f : I64 -> I64, g : Array I64 };

        main : IO ();
        main = (
            let m = Mid { a : [1], b : [2, 2], c : [3, 3, 3] };
            let m = m.act_b(|b| Option::some(b.push_back(9))).as_some;
            assert_eq(|_|"", [m.@a.@size, m.@b.@size, m.@c.@size], [1, 3, 3]);;

            let m = Mid { a : [1], b : [2, 2], c : [3, 3, 3] };
            let m = m.mod_b(|b| b.push_back(9));
            assert_eq(|_|"", [m.@a.@size, m.@b.@size, m.@c.@size], [1, 3, 3]);;

            let m0 = Mid { a : [1], b : [2, 2], c : [3] };
            let m1 = m0.mod_b(|b| b.push_back(9));
            assert_eq(|_|"", m0.@b, [2, 2]);;
            assert_eq(|_|"", m1.@b, [2, 2, 9]);;

            let u = WithUnion { o : Option::some([1, 2]), n : 5 };
            let u = u.mod_o(|o| o.map(|a| a.push_back(3)));
            assert_eq(|_|"", u.@o.as_some, [1, 2, 3]);;
            assert_eq(|_|"", u.@n, 5);;

            let o = Outer { i : Inner { v : [1], w : 2 }, s : "abc" };
            let o = o.mod_i(|i| i.mod_v(|v| v.push_back(4)));
            assert_eq(|_|"", o.@i.@v, [1, 4]);;
            assert_eq(|_|"", o.@s, "abc");;

            let o = Outer { i : Inner { v : [1], w : 2 }, s : "abc" };
            let o = o.mod_s(|s| s + "d");
            assert_eq(|_|"", o.@s, "abcd");;
            assert_eq(|_|"", o.@i.@v, [1]);;

            let k = 3;
            let c = Closy { f : |x| x + k, g : [1, 2] };
            let c = c.mod_f(|f| |x| f(x) * 2);
            assert_eq(|_|"", (c.@f)(1), 8);;
            assert_eq(|_|"", c.@g, [1, 2]);;

            let m = Mid { a : [1], b : [2], c : [3] };
            let ms = m.act_b(|b| [b, b.push_back(8)]);
            assert_eq(|_|"", ms.map(|x| x.@b.@size), [1, 2]);;
            assert_eq(|_|"", ms.map(|x| x.@a.@size), [1, 1]);;

            pure()
        );
    "##;
    test_source(&source, Configuration::develop_mode());
}

/// `act` at a functor whose `map` defers the plug-in into a closure, so the punched struct outlives
/// the `act` and is plugged in only when the result is consumed. Covers a punched struct that holds
/// no value and one that still holds references.
#[test]
pub fn test_struct_act_whose_plug_in_is_deferred() {
    let source = r##"
        module Main;

        type S = unbox struct { p : Array I64, n : I64 };
        type Mid = unbox struct { a : Array I64, b : Array I64, c : I64 };

        main : IO ();
        main = (
            let s = S { p : [1, 2], n : 3 };
            let it : DynIterator S = s.act_p(|p| [p, p.push_back(9), p.push_back(8)].to_iter.to_dyn);
            assert_eq(|_|"", it.Iterator::map(|t| t.@p.@size + t.@n).to_array, [5, 6, 6]);;

            let m = Mid { a : [1], b : [2, 2], c : 5 };
            let it : DynIterator Mid = m.act_b(|b| [b, b.push_back(9)].to_iter.to_dyn);
            let got = it.Iterator::map(|t| t.@a.@size * 100 + t.@b.@size * 10 + t.@c).to_array;
            assert_eq(|_|"", got, [125, 135]);;

            pure()
        );
    "##;
    test_source(&source, Configuration::develop_mode());
}

/// `act` on the only reference-counted field of an unboxed struct, where that field is shared with a
/// binding that outlives the update: the update leaves that binding's value as it was.
#[test]
pub fn test_struct_act_on_a_shared_only_reference_counted_field() {
    let source = r##"
        module Main;

        type S = unbox struct { p : Array I64, n : I64 };

        main : IO ();
        main = (
            let a = [1, 2];
            let s = S { p : a, n : 3 };
            let t = s.act_p(|p| Option::some(p.push_back(9))).as_some;
            assert_eq(|_|"", t.@p, [1, 2, 9]);;
            assert_eq(|_|"", a, [1, 2]);;
            pure()
        );
    "##;
    test_source(&source, Configuration::develop_mode());
}

/// The `Functor` instance of a tuple maps its last component and leaves the earlier ones as they
/// are, for a 1-tuple and a 2-tuple.
#[test]
pub fn test_tuple_functor() {
    let source = r##"
        module Main;
                
        main: IO ();
        main = (
            assert_eq(|_|"", (1,).map(|x| x + 1), (2,));;
            assert_eq(|_|"", (1, 2).map(|x| x + 1), (1, 3));;

            pure()
        );
    "##;
    test_source(&source, Configuration::develop_mode());
}

/// The compiler writes the `ToString`, `Eq`, `LessThan`, `LessThanOrEq`, `Format`, `FormatArgs` and
/// `Functor` instances of a tuple for each size the program uses, so a size far above the ones the
/// other tests reach carries the same behavior as a small one.
#[test]
pub fn test_instances_of_a_tuple_of_many_components() {
    let source = r##"
        module Main;

        main: IO ();
        main = (
            let a = (1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12);
            let b = (1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 13);
            assert_eq(|_|"", a.to_string, "(1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12)");;
            assert_eq(|_|"", a == a, true);;
            assert_eq(|_|"", a == b, false);;
            assert_eq(|_|"", a < b, true);;
            assert_eq(|_|"", b < a, false);;
            assert_eq(|_|"", a <= a, true);;
            assert_eq(|_|"", b <= a, false);;
            assert_eq(|_|"", a.map(|x| x + 1), b);;
            assert_eq(|_|"", "{}".format((a,)), "(1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12)");;
            assert_eq(|_|"", "{}{}{}{}{}{}{}{}{}{}{}{}".format(a), "123456789101112");;

            pure()
        );
    "##;
    test_source(&source, Configuration::develop_mode());
}

/// `Tuple{N}` is the textual name of the type an `N`-component tuple has, so writing it names the
/// same type the parenthesized form does. The compiler declares the type of a tuple of each size
/// the program uses, and of the sizes up to `TUPLE_SIZE_BASE` whether the program uses them or not,
/// which is the range this test writes.
#[test]
pub fn test_textual_name_of_a_tuple_type() {
    let source = r##"
        module Main;

        unit : Tuple0;
        unit = ();

        single : Tuple1 I64;
        single = (1,);

        pair : Tuple2 I64 Bool -> I64;
        pair = |t| if t.@1 { t.@0 } else { 0 };

        triple : Tuple3 I64 I64 I64;
        triple = (1, 2, 3);

        main: IO ();
        main = (
            assert_eq(|_|"", unit, ());;
            assert_eq(|_|"", single.@0, 1);;
            assert_eq(|_|"", pair((7, true)), 7);;
            assert_eq(|_|"", triple.@2, 3);;

            pure()
        );
    "##;
    test_source(&source, Configuration::develop_mode());
}

/// Verifies that a struct declared with no fields can be constructed as
/// `Empty {}` and given a trait implementation, in each of the plain, `box`
/// and `unbox` forms.
#[test]
pub fn test_empty_struct() {
    let source = r##"
        module Main;
        
        type Empty = struct {};
        impl Empty : ToString {
            to_string = |e| "Empty";
        }

        type BoxEmpty = box struct {  };
        impl BoxEmpty : ToString {
            to_string = |e| "Box Empty";
        }

        type UnBoxEmpty = unbox struct {    };
        impl UnBoxEmpty : ToString {
            to_string = |e| "Unbox Empty";
        }
        
        main: IO ();
        main = (
            let empty = Empty {};
            assert_eq(|_|"", empty.to_string, "Empty");;
            let box_empty = BoxEmpty {};
            assert_eq(|_|"", box_empty.to_string, "Box Empty");;
            let unbox_empty = UnBoxEmpty {};
            assert_eq(|_|"", unbox_empty.to_string, "Unbox Empty");;
            pure()
        );
    "##;
    test_source(&source, Configuration::develop_mode());
}

/// Verifies that a struct literal whose head names a union is reported as an
/// error.
#[test]
pub fn test_make_struct_to_union() {
    let source = r##"
        module Main;

        // declare Foo as a union
        type Foo = unbox union {
            foo: String
        };

        // create Foo as a struct
        make_foo: String -> Foo;
        make_foo = |str| Foo { foo: str };

        main: IO ();
        main = (
            let foo = make_foo("aaa");
            pure()
        );
    "##;
    test_source_fail(
        &source,
        Configuration::develop_mode(),
        "Type `Main::Foo` is not a struct.",
    );
}

// The head of a struct pattern has to name a struct: the sub-patterns are matched against that
// struct's fields. Read as a field list, a union's variant list would make the pattern bind the
// tag of the value in place of the payload it names.

/// Verifies that a struct pattern headed by a union type is reported as an
/// error in a `let` binding.
#[test]
pub fn test_struct_pattern_head_is_union() {
    let source = r##"
        module Main;

        type Foo = union {
            foo: I64,
            bar: Bool
        };

        main: IO ();
        main = (
            let Foo { foo: x } = Foo::foo(1);
            println(x.to_string)
        );
    "##;
    test_source_fail(
        &source,
        Configuration::develop_mode(),
        "Type `Main::Foo` is not a struct.",
    );
}

/// Verifies that a struct pattern headed by a union type is reported as an
/// error in a `match` arm, where the type of the matched value already agrees
/// with the head.
#[test]
pub fn test_struct_pattern_head_is_union_in_match_arm() {
    let source = r##"
        module Main;

        type Foo = union {
            foo: I64,
            bar: Bool
        };

        main: IO ();
        main = (
            let x = match Foo::foo(1) {
                Foo { foo: x } => x
            };
            println(x.to_string)
        );
    "##;
    test_source_fail(
        &source,
        Configuration::develop_mode(),
        "Type `Main::Foo` is not a struct.",
    );
}

/// Verifies that a struct pattern headed by a union type is reported as an
/// error in a lambda parameter, where the pattern drives the inference of the
/// parameter's type.
#[test]
pub fn test_struct_pattern_head_is_union_in_lambda_parameter() {
    let source = r##"
        module Main;

        type Foo = union {
            foo: I64,
            bar: Bool
        };

        main: IO ();
        main = (
            let get_foo = |Foo { foo: x }| x;
            println(get_foo(Foo::foo(1)).to_string)
        );
    "##;
    test_source_fail(
        &source,
        Configuration::develop_mode(),
        "Type `Main::Foo` is not a struct.",
    );
}

/// Verifies that a struct pattern headed by a primitive type, which carries no
/// fields at all, is reported as an error.
#[test]
pub fn test_struct_pattern_head_is_primitive_type() {
    let source = r##"
        module Main;

        main: IO ();
        main = (
            let I64 { foo: x } = 42;
            println(x.to_string)
        );
    "##;
    test_source_fail(
        &source,
        Configuration::develop_mode(),
        "Type `Std::I64` is not a struct.",
    );
}

/// Verifies that a struct pattern headed by an associated type name is reported
/// as an error: such a name resolves like a type name, so it reaches the
/// pattern as a type constructor that no type declares.
#[test]
pub fn test_struct_pattern_head_is_associated_type() {
    let source = r##"
        module Main;

        main: IO ();
        main = (
            let Item { foo: x } = 42;
            println(x.to_string)
        );
    "##;
    test_source_fail(
        &source,
        Configuration::develop_mode(),
        "Unknown type name `Std::Iterator::Item`.",
    );
}

/// Verifies that `!` parses as negation whether or not a space separates it
/// from its operand, so `if ! (1 == 2) { .. }` compiles like `if !(1 == 2)`.
#[test]
pub fn test_regression_issue_46() {
    let source = r##"
        module Main;
        main: IO ();
        main = (
            // No problem
            if !(1 == 2) {
                println ("hello")
            };
            // Syntax error
            if ! (1 == 2) {
                println ("world")
            };
            println("foo")
        );
    "##;
    test_source(&source, Configuration::develop_mode());
}

/// Reading from a handle already given to `close_file` raises a catchable error naming the closed
/// handle.
#[test]
pub fn test_read_file_after_close() {
    let source = r##"
        module Main;
        
        main: IO ();
        main = do {
            let fh = *open_file("/dev/null", "r");
            close_file(fh).lift;;
            let line = *read_line(fh);
            println(line).lift
        }.try(|msg|
            assert_eq(|_|"", msg, "`Std::IO::_read_line_inner` failed!: the IOHandle is already closed.");;
            pure()
        );
    "##;
    test_source(&source, Configuration::develop_mode());
}

/// A struct and a union may each name their own type inside a field, as long as the occurrence
/// sits behind a function arrow.
#[test]
pub fn test_circular_type_definition() {
    let source = r##"
        module Main;
        type Foo = unbox struct { func: Foo -> Foo };
        type Bar = unbox union { func: Bar -> Bar };

        main: IO ();
        main = (
            let foo = Foo { func: |x| x };
            let bar = Bar::func(|x| x);
            pure()
        );
    "##;
    test_source(&source, Configuration::develop_mode());
}

/// A field of an unboxed type is laid out in place, so a cycle of such fields describes a value
/// of no size, and the compiler reports the cycle.
#[test]
pub fn test_circular_unboxed_types_have_no_size() {
    let source = r##"
        module Main;
        type A = unbox struct { b : B, n : I64 };
        type B = unbox struct { a : A, m : I64 };

        depth : A -> I64;
        depth = |x| x.@n;

        main : IO ();
        main = println(depth(undefined("no value")).to_string);
    "##;
    test_source_fail(
        &source,
        Configuration::develop_mode(),
        "`Main::A` -> `Main::B` -> `Main::A`",
    );
}

/// A cycle through a union has no layout either: a union holds its active variant's payload in
/// place, so the payload's fields lead back to the union. This is the declaration the manual gives
/// as the one to write with `box` instead.
#[test]
pub fn test_circular_unboxed_union_has_no_size() {
    let source = r##"
        module Main;
        type Tree = unbox union { leaf : (), node : (Tree, Tree) };

        main : IO ();
        main = (
            let t : Tree = Tree::leaf();
            println(t.is_leaf.to_string)
        );
    "##;
    test_source_fail(
        &source,
        Configuration::develop_mode(),
        "`Main::Tree` -> `(Main::Tree, Main::Tree)` -> `Main::Tree`",
    );
}

/// The declaration `test_circular_unboxed_union_has_no_size` rejects does have a layout once the
/// union is `box`, since a pointer bounds it there.
#[test]
pub fn test_circular_boxed_union_has_a_size() {
    let source = r##"
        module Main;
        type Tree = box union { leaf : (), node : (Tree, Tree) };

        main : IO ();
        main = (
            let t : Tree = Tree::node((Tree::leaf(), Tree::leaf()));
            assert_eq(|_|"", t.as_node.@0.is_leaf, true);;
            pure()
        );
    "##;
    test_source(&source, Configuration::develop_mode());
}

/// Declaring a cycle of unboxed types compiles as long as no value of one is used: nothing asks for
/// a layout, so nothing has to report that it does not exist.
#[test]
pub fn test_unused_circular_unboxed_types_compile() {
    let source = r##"
        module Main;
        type A = unbox struct { b : B, n : I64 };
        type B = unbox struct { a : A, m : I64 };

        main : IO ();
        main = println("ok");
    "##;
    test_source(&source, Configuration::develop_mode());
}

/// The report points at the expression whose value has no size, so the message carries that line of
/// the program with it.
#[test]
pub fn test_a_type_with_no_size_is_reported_at_its_expression() {
    let source = r##"
        module Main;
        type A = unbox struct { b : B, n : I64 };
        type B = unbox struct { a : A, m : I64 };

        depth : A -> I64;
        depth = |x| x.@n;

        main : IO ();
        main = println(depth(undefined("no value")).to_string);
    "##;
    test_source_fail(&source, Configuration::develop_mode(), "depth = |x| x.@n;");
}

/// A function returning a type with no size is caught as well as one taking it.
#[test]
pub fn test_function_returning_a_type_with_no_size() {
    let source = r##"
        module Main;
        type Bad = unbox struct { x : Bad, n : I64 };

        build_bad : I64 -> Bad;
        build_bad = |_| undefined("no value");

        main : IO ();
        main = (
            let f = build_bad;
            eval f;
            println("ok")
        );
    "##;
    test_source_fail(
        &source,
        Configuration::develop_mode(),
        "`Main::Bad` has no size",
    );
}

/// A type constructor reaching itself with an argument built out of its own arguments deepens at
/// every step, whichever of them the growth is spelled in: `Q b (a, b)` builds its second argument
/// out of both of `Q a b`'s.
#[test]
pub fn test_growing_type_with_two_arguments() {
    let source = r##"
        module Main;
        type Q a b = unbox struct { x : Q b (a, b), n : I64 };

        depth : Q I64 I64 -> I64;
        depth = |q| q.@n;

        main : IO ();
        main = println(depth(undefined("no value")).to_string);
    "##;
    test_source_fail(
        &source,
        Configuration::develop_mode(),
        "laying it out asks for types nested more than",
    );
}

/// A type constructor met again at unrelated arguments ends the descent: `K E I64` holds `E`, which
/// holds `K (I64, I64) I64`, whose arguments hold nothing further.
#[test]
pub fn test_two_argument_constructor_with_an_unrelated_argument_compiles() {
    let source = r##"
        module Main;
        type K a b = unbox struct { v : a, w : b };
        type E = unbox struct { z : K (I64, I64) I64 };

        main : IO ();
        main = (
            let k : K E I64 = K { v : E { z : K { v : (1, 2), w : 3 } }, w : 4 };
            assert_eq(|_|"", k.@v.@z.@w + k.@w, 7);;
            pure()
        );
    "##;
    test_source(&source, Configuration::develop_mode());
}

/// Making the function a union variant holds is what asks for the layout of the types it takes.
#[test]
pub fn test_making_a_function_over_a_type_with_no_size() {
    let source = r##"
        module Main;
        type Bad = unbox struct { b : Bad, n : I64 };
        type Holder = box union { none : (), f : Bad -> I64 };

        main : IO ();
        main = (
            let h = Holder::f(|b| b.@n);
            assert_eq(|_|"", h.is_none, false);;
            pure()
        );
    "##;
    test_source_fail(
        &source,
        Configuration::develop_mode(),
        "`Main::Bad` has no size",
    );
}

/// A struct holding a callback that takes the struct itself has a size: the field is a pair of
/// pointers, whatever the callback's own type mentions.
#[test]
pub fn test_struct_holding_a_callback_over_itself_compiles() {
    let source = r##"
        module Main;
        type S = unbox struct { f : (S, I64) -> I64 };

        run : S -> I64;
        run = |s| (s.@f)((s, 41)) + 1;

        main : IO ();
        main = (
            let s = S { f : |(_s, n)| n };
            assert_eq(|_|"", run(s), 42);;
            pure()
        );
    "##;
    test_source(&source, Configuration::develop_mode());
}

/// A type constructor reached again at an unrelated argument still has a size: laying out `Array E`
/// needs `E`, which needs the `Array (I64, I64)` it holds, and there it ends.
#[test]
pub fn test_array_of_a_struct_holding_an_array_compiles() {
    let source = r##"
        module Main;
        type E = unbox struct { a : Array (I64, I64) };

        main : IO ();
        main = (
            let arr : Array E = [ E { a : [(1, 2)] } ];
            assert_eq(|_|"", arr.@(0).@a.@(0).@0, 1);;
            pure()
        );
    "##;
    test_source(&source, Configuration::develop_mode());
}

/// A union variant holding a function keeps two pointers, so the types that function would take are
/// laid out only where such a function is compiled — here the program makes none.
#[test]
pub fn test_union_variant_holding_a_function_compiles() {
    let source = r##"
        module Main;
        type Bad = unbox struct { b : Bad, n : I64 };
        type Holder = box union { none : (), f : Bad -> I64 };

        main : IO ();
        main = (
            let h = Holder::none();
            assert_eq(|_|"", h.is_none, true);;
            pure()
        );
    "##;
    test_source(&source, Configuration::develop_mode());
}

/// A function value is a pair of pointers, but what it takes and returns is laid out where the
/// function is compiled. Here a field accessor is the only place the type is named at all.
#[test]
pub fn test_function_taking_a_type_with_no_size() {
    let source = r##"
        module Main;
        type A = unbox struct { b : B, n : I64 };
        type B = unbox struct { a : A, m : I64 };

        main : IO ();
        main = (
            let get_n = A::@n;
            eval get_n;
            println("ok")
        );
    "##;
    test_source_fail(
        &source,
        Configuration::develop_mode(),
        "`Main::A` has no size",
    );
}

/// The elements of an array are laid out inside its storage, so a type with no size has none there
/// either — the manual's rejected declaration, put in an array.
#[test]
pub fn test_array_of_a_type_with_no_size() {
    let source = r##"
        module Main;
        type Tree = unbox union { leaf : (), node : (Tree, Tree) };

        main : IO ();
        main = (
            let ts : Array Tree = Array::empty(4);
            println(ts.@size.to_string)
        );
    "##;
    test_source_fail(
        &source,
        Configuration::develop_mode(),
        "`Main::Tree` has no size",
    );
}

/// What a pointer points at is laid out too, so a type with no size is reported through a boxed
/// field — here the only type the program names is the one holding that field.
#[test]
pub fn test_type_with_no_size_behind_a_pointer() {
    let source = r##"
        module Main;
        type Bad = unbox struct { x : Bad, n : I64 };
        type Wrapper = box struct { p : Bad };
        type Outer = unbox struct { w : Wrapper, k : I64 };

        depth : Outer -> I64;
        depth = |o| o.@k;

        main : IO ();
        main = println(depth(undefined("no value")).to_string);
    "##;
    test_source_fail(
        &source,
        Configuration::develop_mode(),
        "`Main::Bad` has no size",
    );
}

/// Growth reaches past a pointer as well: every size settles (a pointer is a pointer), but the
/// objects the pointers lead to never repeat, so the program needs endlessly many types. Boxing is
/// already what this type does, so the report asks for the type argument to stop growing instead.
#[test]
pub fn test_growing_type_behind_a_pointer() {
    let source = r##"
        module Main;
        type P a = box struct { x : P (a, a), n : I64 };

        depth : P I64 -> I64;
        depth = |p| p.@n;

        main : IO ();
        main = println(depth(undefined("no value")).to_string);
    "##;
    test_source_fail(
        &source,
        Configuration::develop_mode(),
        "`Main::P Std::I64` has no size: laying it out asks for types nested more than",
    );
}

/// A boxed field is a pointer, so the walk passes over it and goes on to the field that holds the
/// type itself. A type whose fields are read in that order has no size all the same.
#[test]
pub fn test_unboxed_cycle_behind_a_boxed_field() {
    let source = r##"
        module Main;
        type T = unbox struct { p : Box I64, y : T, n : I64 };

        depth : T -> I64;
        depth = |t| t.@n;

        main : IO ();
        main = println(depth(undefined("no value")).to_string);
    "##;
    test_source_fail(
        &source,
        Configuration::develop_mode(),
        "`Main::T` has no size: its unboxed fields reach `Main::T` itself.",
    );
}

/// An unboxed field leading to the same type constructor at a larger type argument reaches a new
/// type at every step, so the depth bound is what reports it.
#[test]
pub fn test_growing_unboxed_type_has_no_size() {
    let source = r##"
        module Main;
        type P a = unbox struct { x : P (a, a), n : I64 };

        depth : P I64 -> I64;
        depth = |x| x.@n;

        main : IO ();
        main = println(depth(undefined("no value")).to_string);
    "##;
    test_source_fail(
        &source,
        Configuration::develop_mode(),
        "laying it out asks for types nested more than",
    );
}

/// Whether a layout exists is decided by the declarations together with the type arguments: `C U`
/// holds a `C U` in place, while the same declarations with a boxed argument, in
/// `test_boxed_type_argument_bounds_the_size`, stop at a pointer.
#[test]
pub fn test_unboxed_cycle_closed_by_a_type_argument_has_no_size() {
    let source = r##"
        module Main;
        type U b = unbox struct { y : b, m : I64 };
        type [f : *->*] C f = unbox struct { x : f (C f), n : I64 };

        depth : C U -> I64;
        depth = |c| c.@n;

        main : IO ();
        main = println(depth(undefined("no value")).to_string);
    "##;
    test_source_fail(
        &source,
        Configuration::develop_mode(),
        "`Main::C Main::U` has no size",
    );
}

/// A boxed type argument bounds the layout of the same declarations that `C U` cannot lay out in
/// `test_unboxed_cycle_closed_by_a_type_argument_has_no_size`, so this program compiles. The argument count
/// decides the branch at run time, which keeps `depth` — and with it the layout of `C Bx` — in the
/// program.
#[test]
pub fn test_boxed_type_argument_bounds_the_size() {
    let source = r##"
        module Main;
        type Bx b = box struct { y : b, m : I64 };
        type [f : *->*] C f = unbox struct { x : f (C f), n : I64 };

        depth : C Bx -> I64;
        depth = |c| c.@n;

        main : IO ();
        main = (
            let argc = *IO::get_arg_count;
            let n = if argc < 0 { depth(undefined("no value")) } else { 7 };
            assert_eq(|_|"", n, 7);;
            pure()
        );
    "##;
    test_source(&source, Configuration::develop_mode());
}

/// A type constructor may lead to itself with a smaller argument and still have a layout: laying
/// out `W (W (W I64))` needs `W (W I64)`, then `W I64`, then `I64`, and there it ends.
#[test]
pub fn test_repeated_type_constructor_with_a_smaller_argument() {
    let source = r##"
        module Main;
        type W a = unbox struct { x : a, n : I64 };

        depth : W (W (W I64)) -> I64;
        depth = |w| w.@n;

        main : IO ();
        main = (
            let argc = *IO::get_arg_count;
            let n = if argc < 0 { depth(undefined("no value")) } else { 7 };
            assert_eq(|_|"", n, 7);;
            pure()
        );
    "##;
    test_source(&source, Configuration::develop_mode());
}

/// A cycle of unboxed types is reported whichever of its types the program names first, so the
/// verdict does not turn on the order the symbols are walked in.
#[test]
pub fn test_unboxed_cycle_is_reported_whichever_type_is_named_first() {
    let cycle = r##"
        type A = unbox struct { b : B, n : I64 };
        type B = unbox struct { a : A, m : I64 };
    "##;
    for (first, second) in [("aaa : A", "zzz : B"), ("aaa : B", "zzz : A")] {
        let source = format!(
            r##"
            module Main;
            {}
            {} -> I64;
            aaa = |x| 1;

            {} -> I64;
            zzz = |x| 2;

            main : IO ();
            main = println((aaa(undefined("no value")) + zzz(undefined("no value"))).to_string);
            "##,
            cycle, first, second
        );
        test_source_fail(&source, Configuration::develop_mode(), "has no size");
    }
}

/// A lambda of several parameters is a lambda per parameter, so a parameter type with no size is
/// reported even where the body never names that parameter.
#[test]
pub fn test_multi_parameter_lambda_over_a_type_with_no_size() {
    let source = r##"
        module Main;
        type Bad = unbox struct { b : Bad, n : I64 };

        g : I64 -> Bad -> I64;
        g = |k, _| k;

        main : IO ();
        main = (
            let h = g;
            eval h;
            println("ok")
        );
    "##;
    test_source_fail(
        &source,
        Configuration::develop_mode(),
        "`Main::Bad` has no size",
    );
}

/// A container recursing through its own type argument — the shape an adjacency list takes — has a
/// layout: `Array Node` leads to `Array (I64, Node)`, and that leads back to a `Node` already laid
/// out. Reading the second as growth rejects a program that compiles.
#[test]
pub fn test_container_recursing_through_its_type_argument_compiles() {
    let source = r##"
        module Main;
        type Node = box struct { edges : Array (I64, Node) };

        first_weight : Array Node -> I64;
        first_weight = |nodes| nodes.@(0).@edges.@(0).@0;

        main : IO ();
        main = (
            let leaf = Node { edges : [] };
            let nodes = [Node { edges : [(7, leaf)] }];
            assert_eq(|_|"", first_weight(nodes), 7);;
            pure()
        );
    "##;
    test_source(&source, Configuration::develop_mode());
}

/// A type argument that no field holds asks for no layout, so a type that passes a larger version of
/// itself through such an argument stays finite.
#[test]
pub fn test_growth_through_an_unheld_type_argument_compiles() {
    let source = r##"
        module Main;
        type Phantom a = unbox struct { x : I64 };
        type C a = unbox struct { p : Phantom (C (a, a)), n : I64 };

        depth : C I64 -> I64;
        depth = |c| c.@n;

        main : IO ();
        main = (
            let c = C { p : Phantom { x : 1 }, n : 42 };
            assert_eq(|_|"", depth(c), 42);;
            pure()
        );
    "##;
    test_source(&source, Configuration::develop_mode());
}

/// A declaration reaching a higher-kinded one is specialized no further than the layout asks for,
/// so a type argument that grows through a field holding nothing stays finite.
#[test]
pub fn test_growth_reaching_a_higher_kinded_declaration_compiles() {
    let source = r##"
        module Main;
        type [f : *->*] H f = unbox struct { d : f I64 };
        type Ph a = unbox struct { z : I64 };
        type Y a = unbox struct { p : Ph (Y (Array a)), h : H Array };

        main : IO ();
        main = (
            let y : Y I64 = Y { p : Ph { z : 0 }, h : H { d : [1] } };
            assert_eq(|_|"", y.@p.@z, 0);;
            assert_eq(|_|"", y.@h.@d.@(0), 1);;
            pure()
        );
    "##;
    test_source(&source, Configuration::develop_mode());
}

/// A type reached only as what a function takes grows the same way one reached as a field does, and
/// stays finite the same way.
#[test]
pub fn test_growth_through_a_function_typed_field_compiles() {
    let source = r##"
        module Main;
        type [f : *->*] H f = unbox struct { d : f I64 };
        type Y a = unbox struct { step : Y (Array a) -> I64, q : a, h : H Array };

        main : IO ();
        main = (
            let y : Y I64 = Y { step : |_| 0, q : 3, h : H { d : [1] } };
            assert_eq(|_|"", y.@q, 3);;
            pure()
        );
    "##;
    test_source(&source, Configuration::develop_mode());
}

/// A type argument of a higher kind grows like any other: `Grow (Wrap (f I64))` reached from
/// `Grow f` wraps the argument one more time at every step.
#[test]
pub fn test_growth_at_a_higher_kinded_type_argument_compiles() {
    let source = r##"
        module Main;
        type Ph a = unbox struct { z : I64 };
        type Wrap a b = unbox struct { w : a -> b };
        type [f : *->*] Grow f = unbox struct { g : Ph (Grow (Wrap (f I64))), n : I64 };

        main : IO ();
        main = (
            let x : Grow (Wrap I64) = Grow { g : Ph { z : 0 }, n : 7 };
            assert_eq(|_|"", x.@n, 7);;
            pure()
        );
    "##;
    test_source(&source, Configuration::develop_mode());
}

/// A declaration reaches itself at a larger argument through a higher-kinded parameter as well:
/// `f b` names no constructor until `f` is given one, and `f := A` closes the circle.
#[test]
pub fn test_growth_through_a_higher_kinded_parameter_compiles() {
    let source = r##"
        module Main;
        type Ph a = unbox struct { z : I64 };
        type [f : *->*] B f b = unbox struct { x : Ph (f b), n : I64 };
        type A a = unbox struct { y : B A (a, a), n : I64 };

        main : IO ();
        main = (
            let v : A I64 = A { y : B { x : Ph { z : 0 }, n : 1 }, n : 2 };
            assert_eq(|_|"", v.@n, 2);;
            assert_eq(|_|"", v.@y.@n, 1);;
            pure()
        );
    "##;
    test_source(&source, Configuration::develop_mode());
}

/// A growing family can live entirely in an argument of a higher kind: `C (Wrap g)` reached from
/// `C g` wraps the argument one more time at every step.
#[test]
pub fn test_growth_confined_to_a_higher_kinded_argument_compiles() {
    let source = r##"
        module Main;
        type Ph a = unbox struct { z : I64 };
        type [f : *->*] Wrap f a = unbox struct { w : f a };
        type [g : *->*] C g = unbox struct { y : Ph (C (Wrap g)), n : I64 };

        main : IO ();
        main = (
            let c : C Array = C { y : Ph { z : 0 }, n : 9 };
            assert_eq(|_|"", c.@n, 9);;
            pure()
        );
    "##;
    test_source(&source, Configuration::develop_mode());
}

/// A type constructor reaching itself at a larger argument through a higher-kinded parameter grows
/// like any other: the application `f b` names no constructor until `f` is given one.
#[test]
pub fn test_growth_through_a_higher_kinded_parameter_has_no_size() {
    let source = r##"
        module Main;
        type [f : *->*] B f b = unbox struct { x : f b, n : I64 };
        type A a = unbox struct { x : B A (a, a), n : I64 };

        depth : A I64 -> I64;
        depth = |a| a.@n;

        main : IO ();
        main = println(depth(undefined("no value")).to_string);
    "##;
    test_source_fail(
        &source,
        Configuration::develop_mode(),
        "laying it out asks for types nested more than",
    );
}

/// The depth bound applies to each type on its own: a program keeps compiling however many
/// types it gains, as long as each of them is shallow.
#[test]
pub fn test_a_long_chain_of_shallow_types_compiles() {
    const CHAIN: usize = 300;
    let mut source = "module Main;\n".to_string();
    for i in 0..CHAIN {
        let held = if i + 1 == CHAIN {
            "I64".to_string()
        } else {
            format!("T{}", i + 1)
        };
        source += &format!("type T{} = unbox struct {{ x : {}, n : I64 }};\n", i, held);
    }
    source += r##"
        depth : T0 -> I64;
        depth = |t| t.@n;

        main : IO ();
        main = (
            let argc = *IO::get_arg_count;
            let n = if argc < 0 { depth(undefined("no value")) } else { 7 };
            assert_eq(|_|"", n, 7);;
            pure()
        );
    "##;
    test_source(&source, Configuration::develop_mode());
}

/// The bound is on how deeply one type nests, so a type just under it is laid out and one just over
/// it is reported.
#[test]
pub fn test_a_type_at_the_depth_bound_compiles_and_one_past_it_does_not() {
    /// Builds a program whose `depth` takes `I64` wrapped in `levels` applications of `W`, and
    /// which keeps `depth` in the program without calling it.
    fn source_nesting(levels: usize) -> String {
        let mut ty = "I64".to_string();
        for _ in 0..levels {
            ty = format!("W ({})", ty);
        }
        format!(
            r##"
            module Main;
            type W a = unbox struct {{ x : a, n : I64 }};

            depth : {} -> I64;
            depth = |w| w.@n;

            main : IO ();
            main = (
                let argc = *IO::get_arg_count;
                let n = if argc < 0 {{ depth(undefined("no value")) }} else {{ 7 }};
                assert_eq(|_|"", n, 7);;
                pure()
            );
            "##,
            ty
        )
    }
    test_source(&source_nesting(498), Configuration::develop_mode());
    test_source_fail(
        &source_nesting(505),
        Configuration::develop_mode(),
        "laying it out asks for types nested more than",
    );
}

/// A type with no size is reported once, however many values carry it: the walk answers a type the
/// first time it reaches it.
#[test]
pub fn test_a_type_with_no_size_is_reported_once() {
    let source = r##"
        module Main;
        type A = unbox struct { b : B, n : I64 };
        type B = unbox struct { a : A, m : I64 };

        one : A -> I64;
        one = |x| x.@n;

        two : A -> I64;
        two = |x| x.@n + 1;

        three : A -> I64;
        three = |x| x.@n + 2;

        main : IO ();
        main = println((one(undefined("v")) + two(undefined("v")) + three(undefined("v"))).to_string);
    "##;
    let errmsg = run_source_assert_failed(source, Configuration::develop_mode());
    assert_eq!(
        errmsg.matches("has no size").count(),
        1,
        "one type with no size, carried by three functions, was reported more than once:\n{}",
        errmsg
    );
}

/// Every type with no size gets a report of its own: the walk continues past the first type it
/// reports.
#[test]
pub fn test_every_type_with_no_size_is_reported() {
    let source = r##"
        module Main;
        type A = unbox struct { b : B, n : I64 };
        type B = unbox struct { a : A, m : I64 };
        type C = unbox struct { c : C, k : I64 };

        one : A -> I64;
        one = |x| x.@n;

        two : C -> I64;
        two = |x| x.@k;

        main : IO ();
        main = println((one(undefined("v")) + two(undefined("v"))).to_string);
    "##;
    let errmsg = run_source_assert_failed(source, Configuration::develop_mode());
    for reported in ["`Main::A` has no size", "`Main::C` has no size"] {
        assert!(
            errmsg.contains(reported),
            "`{}` is missing from the report:\n{}",
            reported,
            errmsg
        );
    }
}

/// Verifies that `number_to_varname` walks `a` through `z` and then repeats the letters with a
/// numeric suffix, so that distinct numbers give distinct names.
#[test]
pub fn test_number_to_varname() {
    assert_eq!(number_to_varname(0), "a");
    assert_eq!(number_to_varname(1), "b");
    assert_eq!(number_to_varname(25), "z");
    assert_eq!(number_to_varname(26), "a1");
    assert_eq!(number_to_varname(27), "b1");
    assert_eq!(number_to_varname(51), "z1");
    assert_eq!(number_to_varname(52), "a2");
}

/// Two `*` operators on one expression bind through two monad layers, so `**x` on a nested
/// `Option` reaches the innermost value.
#[test]
pub fn test_double_bind() {
    let source = r##"
        module Main;

        main: IO ();
        main = (
            let x = Option::some $ Option::some $ 42;
            let y = do { pure $ **x };
            assert(|_|"", y.is_some);;
            pure()
        );
    "##;
    test_source(&source, Configuration::develop_mode());
}

/// A `;;` in the right-hand side of a `let` binds the value before it and discards it, in the monad
/// of the value after: over the array monad, an array of two units ahead of `[1, 2, 3]` yields that
/// array twice over.
#[test]
pub fn test_double_semicolon_in_let() {
    let source = r##"
        module Main;

        main: IO ();
        main = (
            let x = [(), ()];; [1, 2, 3];
            assert_eq(|_|"", x, [1, 2, 3, 1, 2, 3]);;
            pure()
        );
    "##;
    test_source(&source, Configuration::develop_mode());
}

/// A struct holding a boxed value, produced by an `IO` action that `unsafe_perform` runs, is intact
/// once the action is over: the result outlives the action it came out of.
#[test]
pub fn test_regression_unsafe_perform_bug() {
    let source = r##"
        module Main;

        type Wrapper = struct {
            _0 : Box I64
        };

        main: IO ();
        main = (
            let x = do {
                pure $ Wrapper { _0 : Box { value : 1234 } }
            }.unsafe_perform;

            assert_eq(|_|"", x.@_0.@value, 1234)            
        );
    "##;
    test_source(&source, Configuration::develop_mode());
}

/// `debug_println` and `debug_eprintln` print from outside `IO`, so `eval` is enough to run them,
/// writing to stdout and stderr respectively.
#[test]
pub fn test_debug_println() {
    let source = r##"
        module Main;

        main: IO ();
        main = (
            eval debug_println("stdout");
            eval debug_eprintln("stderr");
            pure()
        );
    "##;
    test_source(&source, Configuration::develop_mode());
}

/// `Std::Boxed` is the compiler's own mark of a boxed type, so a hand-written implementation of it
/// is rejected.
#[test]
pub fn test_impl_boxed_by_hand() {
    let source = r##"
        module Main;

        type MyType = box struct {
            value : I64
        };

        impl MyType : Boxed {}

        main: IO ();
        main = (
            pure()
        );
    "##;
    test_source_fail(
        &source,
        Configuration::develop_mode(),
        "Implementing `Std::Boxed` by hand is not allowed.",
    );
}

/// `_get_boxed_ptr` on a union points at the payload, so C reading an `I64` through it sees the
/// value the union was built with.
#[test]
pub fn test_get_boxed_data_ptr_for_union() {
    let source = r##"
        module Main;

        type MyUnion = box union {
            a : I64,
            b : F64
        };

        main: IO ();
        main = (
            let instance = MyUnion::a(42);
            let val = instance.with_retained(|instance|
                let ptr = instance._get_boxed_ptr;
                FFI_CALL[I64 deref(Ptr), ptr]
            );
            assert_eq(|_|"", val, 42)
        );
    "##;
    let c_source = r##"
        #include <stdio.h>
        #include <stdint.h>

        int64_t deref(int64_t* ptr) {
            return *ptr;
        }
    "##;
    test_source_with_c(&source, &c_source, function_name!());
}

/// `mutate_boxed` on a unique boxed union hands a C function the pointer to the payload, and
/// the returned union's variant holds what C wrote there.
#[test]
pub fn test_mutate_boxed_union() {
    let source = r##"
        module Main;

        type MyUnion = box union {
            a : I64,
            b : Bool
        };

        main: IO ();
        main = (
            let uni = MyUnion::a(42);
            let (uni, _) = uni.mutate_boxed(|ptr| FFI_CALL_IO[() negate(Ptr), ptr]);
            assert_eq(|_|"", uni.as_a, -42)
        );
    "##;
    let c_source = r##"
        #include <stdio.h>
        #include <stdint.h>

        void negate(int64_t* ptr) {
            *ptr = -(*ptr);
        }
    "##;
    test_source_with_c(&source, &c_source, function_name!());
}

/// `mutate_boxed_io` on a unique boxed union hands a C function the pointer to the payload, and
/// the returned union's variant holds what C wrote there.
#[test]
pub fn test_mutate_boxed_io_union() {
    let source = r##"
        module Main;

        type MyUnion = box union {
            a : I64,
            b : Bool
        };

        main: IO ();
        main = (
            let uni = MyUnion::a(42);
            let (uni, _) = *uni.mutate_boxed_io(|ptr| FFI_CALL_IO[() negate(Ptr), ptr]);
            assert_eq(|_|"", uni.as_a, -42)
        );
    "##;
    let c_source = r##"
        #include <stdio.h>
        #include <stdint.h>

        void negate(int64_t* ptr) {
            *ptr = -(*ptr);
        }
    "##;
    test_source_with_c(&source, &c_source, function_name!());
}

/// `mutate_boxed` on a boxed union that another binding still holds writes to a copy: the
/// returned union holds what C wrote, and the original keeps its payload.
#[test]
pub fn test_mutate_boxed_union_shared() {
    let source = r##"
        module Main;

        type MyUnion = box union {
            a : I64,
            b : Bool
        };

        main: IO ();
        main = (
            let uni = MyUnion::a(42);
            let (uni2, _) = uni.mutate_boxed(|ptr| FFI_CALL_IO[() negate(Ptr), ptr]);
            assert_eq(|_|"", uni.as_a, 42);;
            assert_eq(|_|"", uni2.as_a, -42)
        );
    "##;
    let c_source = r##"
        #include <stdio.h>
        #include <stdint.h>

        void negate(int64_t* ptr) {
            *ptr = -(*ptr);
        }
    "##;
    test_source_with_c(&source, &c_source, function_name!());
}

/// With runtime checks on, reading a union through the accessor of a variant it does not hold
/// (`as_b` on a value made by `a`) fails at run time with a variant mismatch.
#[test]
pub fn test_union_variant_mismatch() {
    let source = r##"
        module Main;

        type MyUnion = union {
            a : I64,
            b : Bool
        };

        main: IO ();
        main = (
            let uni = MyUnion::a(42);
            eval uni.as_b;
            pure()
        );
    "##;
    test_source_fail(&source, runtime_checked_config(), "Union variant mismatch");
}

/// `mutate_boxed_io` on a boxed union that another binding still holds writes to a copy: the
/// returned union holds what C wrote, and the original keeps its payload.
#[test]
pub fn test_mutate_boxed_io_union_shared() {
    let source = r##"
        module Main;

        type MyUnion = box union {
            a : I64,
            b : Bool
        };

        main: IO ();
        main = (
            let uni = MyUnion::a(42);
            let (uni2, _) = *uni.mutate_boxed_io(|ptr| FFI_CALL_IO[() negate(Ptr), ptr]);
            assert_eq(|_|"", uni.as_a, 42);;
            assert_eq(|_|"", uni2.as_a, -42)
        );
    "##;
    let c_source = r##"
        #include <stdio.h>
        #include <stdint.h>

        void negate(int64_t* ptr) {
            *ptr = -(*ptr);
        }
    "##;
    test_source_with_c(&source, &c_source, function_name!());
}

/// A type annotation on an expression may name a type variable of the enclosing global value's
/// signature: `[] : Array a` in a value of type `Array a`.
#[test]
pub fn test_type_variable_in_type_annotation() {
    let source = r##"
        module Main;

        empty_array : Array a;
        empty_array = [] : Array a;

        main: IO ();
        main = (
            assert_eq(|_|"", empty_array : Array I64, [])
        );
    "##;
    test_source(&source, Configuration::develop_mode());
}

/// The type annotation of a `let` pattern may name a type variable of the enclosing global
/// value's signature: `let x : Array a` in a value of type `Array a`.
#[test]
pub fn test_type_variable_in_type_annotated_pattern() {
    let source = r##"
        module Main;

        empty_array : Array a;
        empty_array = (
            let x : Array a = [];
            x
        );

        main: IO ();
        main = (
            assert_eq(|_|"", empty_array : Array I64, [])
        );
    "##;
    test_source(&source, Configuration::develop_mode());
}

/// `_` in a type annotation stands for a type left to inference: in an expression annotation,
/// in a `let` pattern, and in a generic function's body. Each `_` of a tuple type is inferred
/// on its own, and `(_ : * -> *)` stands for a type constructor.
#[test]
pub fn test_type_wildcard_in_annotation() {
    let source = r##"
        module Main;

        // A `_` in a generic function body annotates the result as an
        // `Array` while leaving the element type (`a`) to be inferred.
        genfill : I64 -> a -> Array a;
        genfill = |n, x| Array::fill(n, x) : Array _;

        main : IO ();
        main = (
            // A kind-`*` wildcard in an expression annotation.
            let arr = [1, 2, 3] : Array _;
            assert_eq(|_|"arr", arr, [1, 2, 3]);;

            // Independent wildcards in a tuple type resolve to different types.
            let pair = (1, true) : (_, _);
            assert_eq(|_|"pair fst", pair.@0, 1);;
            assert_eq(|_|"pair snd", pair.@1, true);;

            // A wildcard in a pattern type annotation.
            let xs : Array _ = [10, 20];
            assert_eq(|_|"xs", xs, [10, 20]);;

            // A higher-kinded wildcard hides the container and pins the element,
            // resolving the otherwise-ambiguous `[]` to `Array I64`.
            let empty : (_ : * -> *) I64 = [];
            assert_eq(|_|"empty", empty.@size, 0);;

            assert_eq(|_|"genfill", genfill(3, 7), [7, 7, 7]);;
            pure()
        );
    "##;
    test_source(&source, Configuration::develop_mode());
}

/// Applying a bare `_` to an argument (`_ I64`) is reported as a kind mismatch: a bare `_` has
/// kind `*`, and a wildcard of a higher kind is written with its kind, as `(_ : * -> *) I64`.
#[test]
pub fn test_type_wildcard_applied_without_kind_is_error() {
    let source = r##"
        module Main;

        main : IO ();
        main = (
            let x = [] : _ I64;
            assert_eq(|_|"", x.@size, 0);;
            pure()
        );
    "##;
    test_source_fail(&source, Configuration::develop_mode(), "Kind mismatch");
}

/// A `_` type wildcard written outside the type annotation of an expression or a pattern is an
/// error at the `_`: in a signature, a trait member's type, an `impl`'s head, a struct field and a
/// type alias.
#[test]
pub fn test_type_wildcard_outside_an_annotation_is_error() {
    let message = ": A type wildcard `_` stands for a type to be inferred, and is written only in the type annotation of an expression or a pattern.";
    for (decl, span) in [
        ("f : Array _ -> I64;\nf = |x| 0;", "4:11-4:12"),
        ("trait a : Tr { g : a -> Array _ -> I64; }", "4:31-4:32"),
        (
            "trait a : Tr { g : a -> I64; }\nimpl Array _ : Tr { g = |x| 0; }",
            "5:12-5:13",
        ),
        ("type S = struct { x : Array (_ : *) };", "4:29-4:36"),
        ("type A = Array _;", "4:16-4:17"),
    ] {
        let source = format!(
            "\nmodule Main;\n\n{}\n\nmain : IO ();\nmain = pure();\n",
            decl
        );
        test_source_fail(
            &source,
            Configuration::develop_mode(),
            &format!("{}\nHINT: To leave a type unnamed in a signature or an `impl`, write a type variable such as `a`; in a type definition, also declare it as a parameter, as in `type S a = ...`.\n\n{} in ", message, span),
        );
    }
}

/// A `_` type wildcard in an annotation inside an `impl` member that has no signature of its own
/// is inferred like any other: only the named type variables there have to be ones the `impl`'s
/// type names.
#[test]
pub fn test_type_wildcard_in_an_impl_member_without_a_signature() {
    let source = r##"
module Main;

trait a : Tr { g : a -> I64; }
impl Array a : Tr { g = |x| (x : Array _).@size; }

main : IO ();
main = assert_eq(|_|"", [1, 2].g, 2);
"##;
    test_source(&source, Configuration::develop_mode());
}

/// A `_` type wildcard in a signature that follows a type annotation holding a `_` is an error: an
/// annotation allows `_` only up to its own end.
#[test]
pub fn test_type_wildcard_after_an_annotation_is_error() {
    let source = r##"
module Main;

x : I64 = 1 : _;

f : Array _ -> I64;
f = |a| 0;

main : IO ();
main = println((f([1]) + x).to_string);
"##;
    test_source_fail(
        &source,
        Configuration::develop_mode(),
        ": A type wildcard `_` stands for a type to be inferred, and is written only in the type annotation of an expression or a pattern.",
    );
}

/// A type annotation inside a definition that names the type variables of the definition's own
/// signature, one of them of a higher kind: `let reader : ReaderT e m e = ...` in a value of type
/// `[m : Monad] e -> m e` annotates with the `e` and the `m` the signature bound.
#[test]
pub fn test_regression_higher_kinded_type_variable_in_type_annotation() {
    let source = r##"
        // The following test code was written by pt9999, and is licensed under the MIT License.
        // Copyright (c) 2023 pt9999

        // Tests for type annotations which use type variables
        module Main;

        type Reader e a = unbox struct {
            data: e -> a
        };

        make_reader: (e -> a) -> Reader e a;
        make_reader = |f| Reader { data: f };

        run_reader: e -> Reader e a -> a;
        run_reader = |e, reader| (reader.@data)(e);

        // Test for identity reader
        test_reader: e -> e;
        test_reader = (
            let reader: Reader e e = make_reader(|env| env);
            |env| reader.run_reader(env)
        );


        type [m: *->*] ReaderT e m a = unbox struct {
            data: e -> m a
        };

        make_reader_t: [m: Monad] (e -> m a) -> ReaderT e m a;
        make_reader_t = |f| ReaderT { data: f };

        run_reader_t: [m: Monad] e -> ReaderT e m a -> m a;
        run_reader_t = |e, reader| (reader.@data)(e);

        // Test for identity reader_t
        test_reader_t: [m: Monad] e -> m e;
        test_reader_t = (
            let reader: ReaderT e m e = make_reader_t(|env| pure(env));
            |env| reader.run_reader_t(env)
        );

        main: IO ();
        main = (
            let str = test_reader("abc");
            assert_eq(|_|"test_reader", str, "abc");;
            let str = *test_reader_t("abc");
            assert_eq(|_|"test_reader_t", str, "abc")
        );
    "##;
    test_source(&source, Configuration::develop_mode());
}

/// `match` on an `Option`, over the representations its payload takes: unboxed, boxed, and a
/// closure. The boxed and the closure payload are also read out of the matched `Option` after the
/// match, where the arm has to have left them alive.
#[test]
pub fn test_match_option() {
    let source = r##"
    module Main;

    main: IO ();
    main = (
        // Value is unboxed 
        let x = Option::some(42);
        let v = match x {
            some(v) => v,
            none(_) => 0
        };
        assert_eq(|_|"", v, 42);;

        let x = Option::none();
        let v = match x {
            some(v) => v,
            none(_) => 0
        };
        assert_eq(|_|"", v, 0);;

        // Value is boxed
        let x = Option::some(Box::make(42));
        let v = match x {
            some(v) => v,
            none(_) => Box::make(0)
        };
        assert_eq(|_|"", v.@value, 42);;

        let x : Option (Box I64) = Option::none();
        let v = match x {
            some(v) => v,
            none(_) => Box::make(0)
        };
        assert_eq(|_|"", v.@value, 0);;

        // Value is boxed and shared
        let x = Option::some(Box::make(42));
        let v = match x {
            some(v) => v,
            none(_) => Box::make(0)
        };
        assert_eq(|_|"", v.@value, 42);;
        assert_eq(|_|"", x.as_some.@value, 42);;

        // Value is a closure
        let x = Option::some(|x| x + 1);
        let v = match x {
            some(v) => v(41),
            none(_) => 0
        };
        assert_eq(|_|"", v, 42);;

        // Value is a closure and shared
        let x = Option::some(|x| x + 1);
        let v = match x {
            some(v) => v(41),
            none(_) => 0
        };
        assert_eq(|_|"", v, 42);;
        assert_eq(|_|"", (x.as_some)(41), 42);;

        pure()
    );
    "##;
    test_source(&source, Configuration::develop_mode());
}

/// A `match` accepts a trailing comma after its last arm.
#[test]
pub fn test_match_extra_comma() {
    let source = r##"
    module Main;

    main: IO ();
    main = (
        let x = Option::some(42);
        let v = match x {
            some(v) => v,
            none(_) => 0, // Extra comma
        };
        assert_eq(|_|"", v, 42);;

        pure()
    );
    "##;
    test_source(&source, Configuration::develop_mode());
}

/// `match` on a boxed generic union, over the representations its payload takes: unboxed,
/// boxed, and a closure. The boxed and the closure payload are also read out of the matched
/// union after the match, where the arm has to have left them alive.
#[test]
pub fn test_match_boxed_union() {
    let source = r##"
    module Main;

    type MyEither a b = box union {
        left : a,
        right : b
    };

    main: IO ();
    main = (
        // Value is unboxed
        let x = MyEither::left(42);
        let v = match x {
            left(v) => v,
            right(_ : Bool) => 0
        };
        assert_eq(|_|"", v, 42);;

        let x = MyEither::right(false);
        let v = match x {
            left(v) => v,
            right(_) => 0
        };
        assert_eq(|_|"", v, 0);;

        // Value is boxed
        let x = MyEither::left(Box::make(42));
        let v = match x {
            left(v) => v,            
            right(_ : Bool) => Box::make(0)
        };
        assert_eq(|_|"", v.@value, 42);;

        let x = MyEither::right(false);
        let v = match x {
            left(v) => v,
            right(_ : Bool) => Box::make(0)
        };
        assert_eq(|_|"", v.@value, 0);;

        // Value is boxed and shared
        let x = MyEither::left(Box::make(42));
        let v = match x {
            left(v) => v,
            right(_ : Bool) => Box::make(0)
        };
        assert_eq(|_|"", v.@value, 42);;
        assert_eq(|_|"", x.as_left.@value, 42);;

        // Value is a closure
        let x = MyEither::left(|x| x + 1);
        let v = match x {
            left(v) => v(41),
            right(_ : Bool) => 0
        };
        assert_eq(|_|"", v, 42);;

        // Value is a closure and shared
        let x = MyEither::left(|x| x + 1);
        let v = match x {
            left(v) => v(41),
            right(_ : Bool) => 0
        };
        assert_eq(|_|"", v, 42);;
        assert_eq(|_|"", (x.as_left)(41), 42);;

        pure()
    );
    "##;
    test_source(&source, Configuration::develop_mode());
}

/// A `match` with no arm for one of the union's variants is reported, and the report names that
/// variant.
#[test]
pub fn test_match_non_exhaustive() {
    let source = r##"
    module Main;

    main: IO ();
    main = (
        let x = Option::some(42);
        let v = match x {
            some(v) => v
        };
        assert_eq(|_|"", v, 42);;

        pure()
    );
    "##;
    test_source_fail(
        &source,
        Configuration::develop_mode(),
        "Variant `none` of union `Std::Option` is not covered.",
    );
}

/// A variable pattern after the variant arms matches every remaining value and binds the whole
/// matched value.
#[test]
pub fn test_match_otherwise() {
    let source = r##"
    module Main;

    main: IO ();
    main = (
        let x = Option::none();
        let v = match x {
            some(v) => v,
            x => if x.is_none { 42 } else { 0 }
        };
        assert_eq(|_|"", v, 42);;

        pure()
    );
    "##;
    test_source(&source, Configuration::develop_mode());
}

/// A variable pattern ahead of other arms matches every value, so the arms after it are
/// reported as unreachable.
#[test]
pub fn test_early_otherwise() {
    let source = r##"
    module Main;

    main: IO ();
    main = (
        let x = Option::none();
        let v = match x {
            x => if x.is_none { 42 } else { 0 },
            some(v) => v
        };
        assert_eq(|_|"", v, 42);;

        pure()
    );
    "##;
    test_source_fail(
        &source,
        Configuration::develop_mode(),
        "Pattern after `x` is unreachable.",
    );
}

/// A variant pattern naming no variant of the matched union is reported.
#[test]
pub fn test_match_bad_variant() {
    let source = r##"
    module Main;

    main: IO ();
    main = (
        let x = Option::none();
        let v = match x {
            foo(v) => v
        };
        assert_eq(|_|"", v, 42);;

        pure()
    );
    "##;
    test_source_fail(
        &source,
        Configuration::develop_mode(),
        "`foo` is not a variant of union `Std::Option`.",
    );
}

/// A variant pattern may qualify the variant with the namespace of its union, as in
/// `Option::some(v)`.
#[test]
pub fn test_match_variant_with_namespace() {
    let source = r##"
    module Main;

    main: IO ();
    main = (
        let x = Option::none();
        let v = match x {
            Option::some(v) => v,
            Option::none(_) => 42
        };
        assert_eq(|_|"", v, 42);;

        pure()
    );
    "##;
    test_source(&source, Configuration::develop_mode());
}

/// A variant pattern qualified with a namespace other than the matched union's is reported as
/// naming no variant of that union.
#[test]
pub fn test_match_variant_with_bad_namespace() {
    let source = r##"
    module Main;

    main: IO ();
    main = (
        let x = Option::none();
        let v = match x {
            LoopState::some(v) => v,
            Option::none(_) => 42
        };
        assert_eq(|_|"", v, 42);;

        pure()
    );
    "##;
    test_source_fail(
        &source,
        Configuration::develop_mode(),
        "`LoopState::some` is not a variant of union `Std::Option`.",
    );
}

/// The payload pattern of a variant pattern may itself be a struct pattern or a tuple pattern,
/// which takes the payload apart inside the arm.
#[test]
pub fn test_struct_or_tuple_pattern_in_variant_pattern() {
    let source = r##"
    module Main;

    type MyPair a b = box struct { first : a, second : b };

    main: IO ();
    main = (
        let x = Option::some(MyPair { first: 6, second: 7 });
        let v = match x {
            some(MyPair { first: a, second: b }) => a * b,
            none(_) => 0
        };
        assert_eq(|_|"", v, 42);;

        let x = Option::some((6, 7));
        let v = match x {
            some((a, b)) => a * b,
            none(_) => 0
        };
        assert_eq(|_|"", v, 42);;

        pure()
    );
    "##;
    test_source(&source, Configuration::develop_mode());
}

/// A `match` on a union with a single variant is exhaustive with one variant arm.
#[test]
pub fn test_match_single_variant() {
    let source = r##"
    module Main;

    type MyUnion = box union { a : I64 };

    main: IO ();
    main = (
        let x = MyUnion::a(42);
        let v = match x {
            a(v) => v
        };
        assert_eq(|_|"", v, 42);;

        pure()
    );
    "##;
    test_source(&source, Configuration::develop_mode());
}

/// `match` works on values of non-union types: a variable pattern on a `Box`, a tuple pattern
/// on a tuple, and a struct pattern on a boxed struct, which stays readable after the match.
#[test]
pub fn test_match_on_nonunion_types() {
    let source = r##"
    module Main;

    type MyStruct = box struct { a : I64, b : I64 };

    main: IO ();
    main = (
        let x = Box::make(42);
        let v = match x {
            y => y.@value
        };
        assert_eq(|_|"", v, 42);;

        let v = match (6, 7) {
            (x, y) => x * y
        };
        assert_eq(|_|"", v, 42);;

        let x = MyStruct { a: 6, b: 7 };
        let v = match x {
            MyStruct { a: x, b: y } => x * y
        };
        assert_eq(|_|"", v, 42);;
        assert_eq(|_|"", x.@a * x.@b, 42);;

        pure()
    );
    "##;
    test_source(&source, Configuration::develop_mode());
}

/// A variant pattern on a value of a non-union type (`Array`) is reported, and the report names
/// the type and the pattern.
#[test]
pub fn test_match_on_variant_for_nonunion() {
    let source = r##"
    module Main;

    main: IO ();
    main = (
        let v = match [] {
            foo(_) => 0,
            _ => 42,
        };
        assert_eq(|_|"", v, 42);;

        pure()
    );
    "##;
    test_source_fail(&source, Configuration::develop_mode(), "The matched value has non-union type `Std::Array #1`, but it is matched on a variant pattern `foo(_)`.");
}

/// Verifies that a variant pattern on a value whose type is still unknown at the `match` is
/// reported as an error: the matched value is a lambda parameter whose type only the call site
/// below fixes, so no union is known to resolve the variant names against.
#[test]
pub fn test_match_on_variant_for_value_of_unknown_type() {
    let source = r##"
    module Main;

    main: IO ();
    main = (
        let unwrap = |o| match o {
            some(v) => v,
            none(_) => 0
        };
        assert_eq(|_|"", unwrap(Option::some(42)), 42);;

        pure()
    );
    "##;
    test_source_fail(
        &source,
        Configuration::develop_mode(),
        "The type of the matched value must be known at this point.",
    );
}

/// The variant pattern of a unit payload may leave the payload pattern out, as in `none()`.
#[test]
pub fn test_match_omit_parentheses() {
    let source = r##"
    module Main;

    main: IO ();
    main = (
        let x = Option::none();
        let v = match x {
            some(v) => v,
            none() => if x.is_none { 42 } else { 0 } // `none()` instead of `none(())`
        };
        assert_eq(|_|"", v, 42);;

        pure()
    );
    "##;
    test_source(&source, Configuration::develop_mode());
}

/// The `Functor` instance of functions composes: `f.map(g)` applies `f` and then `g`.
#[test]
pub fn test_arrow_functor() {
    let source = r##"
    module Main;

    main: IO ();
    main = (
        let f = Array::to_iter;
        let g = Iterator::advance;
        let h = f.map(g);
        assert_eq(|_|"", h([1,2,3,4]).as_some.@1, 1)
    );
    "##;
    test_source(&source, Configuration::develop_mode());
}

/// The `Monad` instance of functions hands one argument to every function a `do` block binds,
/// so `x4(*x1 + 1)` and its binomial expansion over `*x1` to `*x4` agree.
#[test]
pub fn test_arrow_monad() {
    let source = r##"
    module Main;

    main: IO ();
    main = (
        let x1 = |x| x;
        let x2 = |x| x*x;
        let x3 = |x| x*x*x;
        let x4 = |x| x*x*x*x;

        let p1 = do { pure $ 
            x4(*x1 + 1)
        };
        let p2 = do { pure $ 
            (*x4) + 4*(*x3) + 6*(*x2) + 4*(*x1) + 1
        };
        assert_eq(|_|"", p1(42), p2(42))
    );
    "##;
    test_source(&source, Configuration::develop_mode());
}

/// The kind arrow is right-associative: `* -> * -> *` means `* -> (* -> *)`, so `Arrow` can
/// implement a trait over a type constructor of two parameters.
#[test]
pub fn test_kind_arrow_right_associative() {
    let source = r##"
    module Main;

    trait [p: * -> * -> *] p: Profunctor {
        dimap: (a -> b) -> (c -> d) -> p b c -> p a d; // If `* -> * -> *` is parsed as `(* -> *) -> * -> *`, this line will cause a type error.
    }

    impl Arrow: Profunctor {
        dimap = |f, g, arr| f >> arr >> g;
    }

    main: IO ();
    main = (
        let arr: Arrow I64 String = |i| i.to_string;
        let arr = arr.dimap(|i| i * 2, |s| "s=" + s);
        assert_eq(|_|"", arr(42), "s=84")
    );
    "##;
    test_source(&source, Configuration::develop_mode());
}

/// A chain of calls binds more tightly than a lambda and than `.`: `|f| f(6)(7)` is a lambda
/// whose body is `f(6)(7)`, and `arr.set(1)(42)` applies `set(1)(42)` to `arr`.
#[test]
pub fn test_arrow_associativity() {
    let source = r##"
    module Main;

    main: IO ();
    main = (
        let app2 = |f| f(6)(7); // Should be parsed as `|f| (f(6)(7))`, not `|(f| f(6))(7)`.
        assert_eq(|_|"", app2(|x, y| x * y), 42);;

        let arr = [1,2,3];
        let arr2 = arr.set(1)(42); // Should be parsed as `arr.(set(1)(42))`, not `(arr.set(1))(42)`.
        assert_eq(|_|"", arr2, [1,42,3]);;

        pure()
    );
    "##;
    test_source(&source, Configuration::develop_mode());
}

/// A type error at a `let` whose right-hand side is a `*` bind (`let a : U64 = *pure()`) is
/// reported together with that line of the program.
#[test]
pub fn test_regression_issue_52() {
    let source = r##"
    module Main;

    main: IO ();
    main = (
        let a : U64 = *pure();
        pure()
    );
    "##;
    test_source_fail(
        &source,
        Configuration::develop_mode(),
        "6 |         let a : U64 = *pure();",
    );
}

/// An implementation of `Monad` for `Pipe a b`, whose type variables have the names that
/// `Pipe`'s definition gives its parameters, compiles together with a `do` block over it, and
/// the program starts running.
#[test]
pub fn test_regression_issue_54() {
    let source = r##"
module Main;

type Pipe a b r = box union {
    ret: r,
};

namespace Pipe {
    read: Pipe a b a;
    read = undefined("program running!");

    write: b -> Pipe a b ();
    write = undefined("program running!");
}

// The regression needs this implementation to name its type variables `a` and `b`, the names
// `Pipe`'s definition gives its parameters.
impl Pipe a b: Monad {
    pure = undefined("program running!");
    bind = undefined("program running!");
}

main: IO ();
main = (
    let pipe: Pipe I64 String () = do {
        write((*read).to_string)
    };
    eval pipe;
    pure()
);
    "##;
    // Verify that the compilation went well, and the program started running.
    test_source_fail(&source, runtime_checked_config(), "program running!");
}

/// Verifies that two global values, the full name of one ending with the full name of the other,
/// are both reachable: `::Main::x` reads the one at the module's top level, and `Main::Main::x` and
/// `::Main::Main::x` the one written under the `Main` namespace.
#[test]
pub fn test_absolute_namespace_value() {
    let source = r##"
module Main;

x : I64;
x = 0;

namespace Main {
    x : I64;
    x = 1;
}

main: IO ();
main = (
    // `Main::x` names both of these values, so each is written out to say which one it is.
    assert_eq(|_|"", ::Main::x, 0);; // top-level `x`
    assert_eq(|_|"", Main::Main::x, 1);; // `Main::x` in `Main` namespace
    assert_eq(|_|"", ::Main::Main::x, 1);; // `Main::x` in `Main` namespace
    pure()
);
    "##;
    test_source(&source, Configuration::develop_mode());
}

/// Verifies that a reference that could mean either of two global values, the full name of one
/// ending with the full name of the other, is reported as ambiguous.
#[test]
pub fn test_ambiguous_namespace_value() {
    let source = r##"
module Main;

x : I64;
x = 0;

namespace Main {
    x : I64;
    x = 1;
}

main: IO ();
main = (
    assert_eq(|_|"", Main::x, 0);; // ambiguous
    pure()
);
    "##;
    test_source_fail(
        &source,
        Configuration::develop_mode(),
        "Name `Main::x` is ambiguous",
    );
}

/// Verifies that two types, the full name of one ending with the full name of the other, are both
/// reachable in a type annotation: `::Main::X` names the one at the module's top level, and
/// `Main::Main::X` and `::Main::Main::X` the one written under the `Main` namespace.
#[test]
pub fn test_absolute_namespace_type() {
    let source = r##"
module Main;

type X = I64;

namespace Main {
    type X = I64;
}

main: IO ();
main = (
    // `Main::X` names both of these types, so each is written out to say which one it is.
    assert_eq(|_|"", 0 : ::Main::X, 0);; // top-level `X`
    assert_eq(|_|"", 0 : Main::Main::X, 0);; // `Main::X` in `Main` namespace
    assert_eq(|_|"", 0 : ::Main::Main::X, 0);; // `Main::X` in `Main` namespace
    pure()
);
    "##;
    test_source(&source, Configuration::develop_mode());
}

/// Verifies that a type name that could mean either of two types, the full name of one ending with
/// the full name of the other, is reported as ambiguous.
#[test]
pub fn test_ambiguous_namespace_type() {
    let source = r##"
module Main;

type X = I64;

namespace Main {
    type X = I64;
}

main: IO ();
main = (
    assert_eq(|_|"", 0 : X, 0);; // ambiguous
    pure()
);
    "##;
    test_source_fail(
        &source,
        Configuration::develop_mode(),
        "Name `X` is ambiguous",
    );
}

/// Verifies that two traits, the full name of one ending with the full name of the other, are both
/// declared and both usable: `::Main::Foo` reaches the one at the module's top level and
/// `::Main::Main::Foo` the one written under the `Main` namespace, in an implementation's head as
/// in a constraint, and the members of both are callable.
#[test]
pub fn test_absolute_namespace_trait() {
    let source = r##"
module Main;

trait a : Foo {
    foo : a -> I64;
}

namespace Main {
    trait a : Foo {
        bar : a -> I64;
    }
}

// `Main::Foo` names both of these traits, so each implementation writes out which one it is.
impl I64 : ::Main::Foo { // top-level `Foo`
    foo = |n| n + 1;
}
impl I64 : Main::Main::Foo { // `Main::Foo` in `Main` namespace
    bar = |n| n + 2;
}

double_foo : [a : ::Main::Foo] a -> I64;
double_foo = |x| 2 * x.foo;

double_bar : [a : ::Main::Main::Foo] a -> I64;
double_bar = |x| 2 * x.bar;

main: IO ();
main = (
    assert_eq(|_|"", 0.double_foo, 2);;
    assert_eq(|_|"", 0.double_bar, 4);;
    assert_eq(|_|"", 0.bar, 2);;
    pure()
);
    "##;
    test_source(&source, Configuration::develop_mode());
}

/// Verifies that a trait name in an implementation's head that could mean either of two traits,
/// the full name of one ending with the full name of the other, is reported as ambiguous.
#[test]
pub fn test_ambiguous_namespace_trait() {
    let source = r##"
module Main;

trait a : Foo {
    foo : a -> I64;
}

namespace Main {
    trait a : Foo {
        bar : a -> I64;
    }
}

impl I64 : Main::Foo { // ambiguous
    foo = |n| n + 1;
}

main: IO ();
main = (
    assert_eq(|_|"", 0.foo, 1);;
    pure()
);
    "##;
    test_source_fail(
        &source,
        Configuration::develop_mode(),
        "Name `Main::Foo` is ambiguous",
    );
}

/// Verifies that a trait and a trait alias, the full name of one ending with the full name of the
/// other, are both reachable: `::Main::Foo` names the trait an implementation's head takes, and
/// `Main::Main::Foo` names the alias a constraint takes.
#[test]
pub fn test_absolute_namespace_trait_alias() {
    let source = r##"
module Main;

trait a : Foo {
    foo : a -> I64;
}

namespace Main {
    trait Foo = Std::ToString;
}

// `Main::Foo` names the trait and the alias both, so each use writes out which one it is.
impl I64 : ::Main::Foo { // top-level `Foo`
    foo = |n| n + 1;
}

show : [a : Main::Main::Foo] a -> String; // the alias in the `Main` namespace
show = |x| x.to_string;

main: IO ();
main = (
    assert_eq(|_|"", 3.foo, 4);;
    assert_eq(|_|"", show(5), "5");;
    pure()
);
    "##;
    test_source(&source, Configuration::develop_mode());
}

/// Verifies that one compilation reports every unresolved name of a single trait
/// implementation: in the constraint context, in an associated type equality, in the head, and
/// in a member's type signature.
#[test]
pub fn test_all_unresolved_names_of_one_trait_implementation_are_reported() {
    let source = r##"
module Main;

trait a : Foo {
    foo : a -> I64;
}

impl [b : NoTraitInContext, NoAssocTyInEq b = I64] I64 : NoTraitInHead {
    foo : NoTypeInMemberSig -> I64;
    foo = |n| 0;
}

main : IO ();
main = println(3.foo.to_string);
    "##;
    let errmsg = run_source_assert_failed(&source, Configuration::develop_mode());
    for expected in [
        "Unknown trait name `NoTraitInContext`.",
        "Unknown associated type name `NoAssocTyInEq`.",
        "Unknown trait name `NoTraitInHead`.",
        "Unknown type or associated type name `NoTypeInMemberSig`.",
    ] {
        assert!(
            errmsg.contains(expected),
            "`{}` is expected among the reports, but they are:\n{}",
            expected,
            errmsg
        );
    }
}

/// `search_partition_point(pred, arr)` returns the index of the first element for which `pred`
/// fails, on an array where `pred` holds on a prefix: covers an empty array, an array all or
/// none of whose elements satisfy `pred`, and a boundary at index 1 and at the last index.
#[test]
pub fn test_array_search_partition_point() {
    let source = r##"
    module Main;

    main : IO ();
    main = (
        // Basic
        let arr = [-3, -2, -1, 0, 1, 2, 3];
        let pred = |x| x < 0;
        let x = search_partition_point(pred, arr);
        assert_eq(|_|"1", x, 3);;

        // Empty
        let arr = [];
        let x = search_partition_point(pred, arr);
        assert_eq(|_|"2", x, 0);;

        // All elements satisfy the condition
        let arr = [-3, -2, -1];
        let x = search_partition_point(pred, arr);
        assert_eq(|_|"3", x, 3);;

        // No element satisfies the condition
        let arr = [0, 1, 2, 3];
        let x = search_partition_point(pred, arr);
        assert_eq(|_|"4", x, 0);;

        // `pred(x)` changes at the index 1
        let arr = [-1, 0, 1, 2];
        let x = search_partition_point(pred, arr);
        assert_eq(|_|"5", x, 1);;

        // `pred(x)` changes at the index n-1
        let arr = [-3, -2, -1, 0];
        let x = search_partition_point(pred, arr);
        assert_eq(|_|"6", x, 3);;
        
        pure()
    );
    "##;
    test_source(&source, Configuration::develop_mode());
}

/// A no-break space (U+00A0) in the indentation of a program is read as whitespace.
#[test]
pub fn test_nobreak_space() {
    let source = r##"
module Main;
main : IO ();
main = (
    assert_eq(|_|"", 42, 42);;
    pure()
);
    "##;
    test_source(&source, Configuration::develop_mode());
}

/// Closures built across recursive calls keep their captures: at each level `h` composes the
/// closure passed in with one capturing the current `n`, so `h` adds every `n` seen so far.
#[test]
pub fn test_recursive_closure_capturing() {
    let source = r##"
module Main;

rec : (I64 -> I64) -> I64 -> Array I64 -> Array I64;
rec = |f, n, arr| (
    if n == 0 { arr };
    let g = |x| x + n;
    let h = f >> g;
    rec(h, n - 1, arr.push_back(h(n)))
);

main: IO ();
main = (
    let arr = rec(|x| x, 3, []);
    assert_eq(|_|"", arr, [6, 7, 7]);;
    pure()
);
    "##;
    test_source(&source, Configuration::develop_mode());
}

/// A missing `;` after a long chain of `let`s is reported as a syntax error, and the parser
/// reaches that report quickly.
#[test]
pub fn test_regression_issue_57() {
    let source = r##"
module Main;

f : I64 -> I64;
f = |x| (
    let x = x;let x = x;let x = x;let x = x;let x = x;let x = x;let x = x;let x = x;let x = x;let x = x;let x = x;
    let x = x;let x = x;let x = x;let x = x;let x = x;let x = x;let x = x;let x = x;let x = x;let x = x;let x = x;
    let x = x;let x = x;let x = x;let x = x;let x = x;let x = x;let x = x;let x = x;let x = x;let x = x;let x = x;
    let x = x;let x = x;let x = x;let x = x;let x = x;let x = x;let x = x;let x = x;let x = x;let x = x;let x = x;
    let x = x;let x = x;let x = x;let x = x;let x = x;let x = x;let x = x;let x = x;let x = x;let x = x;let x = x;
    let x = x;let x = x;let x = x;let x = x;let x = x;let x = x;let x = x;let x = x;let x = x;let x = x;let x = x;
    let x = x;let x = x;let x = x;let x = x;let x = x;let x = x;let x = x;let x = x;let x = x;let x = x;let x = x;
    let x = x;let x = x;let x = x;let x = x;let x = x;let x = x;let x = x;let x = x;let x = x;let x = x;let x = x;

    let x = x // forgot to add semicolon here
    x
);
    "##;
    test_source_fail(&source, Configuration::develop_mode(), "Expected `;`");
}

/// A `let` binding parses with no spaces around `=`, as in `let x=42;`.
#[test]
pub fn test_let_nospace_equal() {
    let source = r##"
module Main;

main : IO ();
main = (
    let x=42; // No space between `x=` and `42`
    assert_eq(|_|"", x, 42);;
    pure()
);
    "##;
    test_source(&source, Configuration::develop_mode());
}

/// `check_all` is true for an empty iterator and for one whose every element satisfies the
/// predicate, and false once any element fails it.
#[test]
pub fn test_check_all() {
    let source = r##"
module Main;

main : IO ();
main = (
    let is_positive = |x| x > 0;
    assert_eq(|_|"", [].to_iter.check_all(is_positive), true);;
    assert_eq(|_|"", [1, 2, 3].to_iter.check_all(is_positive), true);;
    assert_eq(|_|"", [0, 1, 2].to_iter.check_all(is_positive), false);;
    assert_eq(|_|"", [-1, -2, -3].to_iter.check_all(is_positive), false);;

    pure()
);
    "##;
    test_source(&source, Configuration::develop_mode());
}

/// `check_any` is false for an empty iterator and for one where no element satisfies the
/// predicate, and true once any element satisfies it.
#[test]
pub fn test_check_any() {
    let source = r##"
module Main;

main : IO ();
main = (
    let is_positive = |x| x > 0;
    assert_eq(|_|"", [].to_iter.check_any(is_positive), false);;
    assert_eq(|_|"", [1, 2, 3].to_iter.check_any(is_positive), true);;
    assert_eq(|_|"", [0, 1, 2].to_iter.check_any(is_positive), true);;
    assert_eq(|_|"", [-1, -2, -3].to_iter.check_any(is_positive), false);;

    pure()
);
    "##;
    test_source(&source, Configuration::develop_mode());
}

/// `loop_iter_s` returns the first `break` the body gives; when the iterator runs out, it
/// returns the last `continue` state, which is the initial state for an empty iterator.
#[test]
pub fn test_loop_iter_s() {
    let source = r##"
module Main;

main : IO ();
main = (
    // Look at natural numbers, and break when a multiple of 5 is found.

    // 1,2,3,4 => ends with continue(4)
    let res = range(1, 5).loop_iter_s(0, |n, _| if n % 5 == 0 { break $ n } else { continue $ n } );
    assert(|_|"loop_iter_s 1", res.is_continue);;
    assert_eq(|_|"loop_iter_s 1", res.as_continue, 4);;

    // 1,2,3,4,5 => ends with break(5)
    let res = range(1, 6).loop_iter_s(0, |n, _| if n % 5 == 0 { break $ n } else { continue $ n } );
    assert(|_|"loop_iter_s 2", res.is_break);;
    assert_eq(|_|"loop_iter_s 2", res.as_break, 5);;

    // [] => ends with continue(0)
    let res = range(1, 1).loop_iter_s(0, |n, _| if n % 5 == 0 { break $ n } else { continue $ n } );
    assert(|_|"loop_iter_s 3", res.is_continue);;
    assert_eq(|_|"loop_iter_s 3", res.as_continue, 0);;

    pure()
);
    "##;
    test_source(&source, Configuration::develop_mode());
}

/// `loop_iter_ms`, whose body is a monadic action, returns the first `break_m` the body gives;
/// when the iterator runs out, it returns the last `continue_m` state, which is the initial
/// state for an empty iterator.
#[test]
pub fn test_loop_iter_ms() {
    let source = r##"
module Main;

main : IO ();
main = (
    // Look at natural numbers, and break when a multiple of 5 is found.

    // 1,2,3,4 => ends with continue(4)
    let res = *range(1, 5).loop_iter_ms(0, |n, _| println(n.to_string);; if n % 5 == 0 { break_m $ n } else { continue_m $ n } );
    assert(|_|"loop_iter_ms 1", res.is_continue);;
    assert_eq(|_|"loop_iter_ms 1", res.as_continue, 4);;

    // 1,2,3,4,5 => ends with break(5)
    let res = *range(1, 6).loop_iter_ms(0, |n, _| println(n.to_string);; if n % 5 == 0 { break_m $ n } else { continue_m $ n } );
    assert(|_|"loop_iter_ms 2", res.is_break);;
    assert_eq(|_|"loop_iter_ms 2", res.as_break, 5);;

    // [] => ends with continue(0)
    let res = *range(1, 1).loop_iter_ms(0, |n, _| println(n.to_string);; if n % 5 == 0 { break_m $ n } else { continue_m $ n } );
    assert(|_|"loop_iter_ms 3", res.is_continue);;
    assert_eq(|_|"loop_iter_ms 3", res.as_continue, 0);;

    pure()
);
    "##;
    test_source(&source, Configuration::develop_mode());
}

/// `flush` flushes a handle that has text written to it and reports success as `fflush` does, with
/// 0.
#[test]
pub fn test_flush() {
    let source = r##"
module Main;

main : IO ();
main = (
    print("Hello, World!");;
    let res = *flush(stdout);
    assert_eq(|_|"flush", res, 0_I32);;

    pure()
);
    "##;
    test_source(&source, Configuration::develop_mode());
}

/// Checks `populate`: each `{}` is replaced by the next argument in order, and `{{` and `}}`
/// become literal braces, at the start, middle and end of the string.
#[test]
pub fn test_populate() {
    let source = r##"
module Main;

main : IO ();
main = (
    assert_eq(|_|"case 1", "".populate([]), "");;
    assert_eq(|_|"case 2", "123".populate([]), "123");;
    assert_eq(|_|"case 3", "{{".populate([]), "{");;
    assert_eq(|_|"case 4", "123{{".populate([]), "123{");;
    assert_eq(|_|"case 5", "{{123".populate([]), "{123");;
    assert_eq(|_|"case 6", "123{{123".populate([]), "123{123");;
    assert_eq(|_|"case 7", "}}".populate([]), "}");;
    assert_eq(|_|"case 8", "123}}".populate([]), "123}");;
    assert_eq(|_|"case 9", "}}123".populate([]), "}123");;
    assert_eq(|_|"case 10", "123}}123".populate([]), "123}123");;
    assert_eq(|_|"case 11", "{}".populate(["123"]), "123");;
    assert_eq(|_|"case 12", "{}{}".populate(["123", "456"]), "123456");;
    assert_eq(|_|"case 13", "{} {}".populate(["123", "456"]), "123 456");;
    assert_eq(|_|"case 14", " {} {}".populate(["123", "456"]), " 123 456");;
    assert_eq(|_|"case 15", " {} {} ".populate(["123", "456"]), " 123 456 ");;

    assert_eq(|_|"case example 1", "{}, {}!".populate(["Hello", "world"]), "Hello, world!");;

    assert_eq(|_|"case example 2", "{{ x = {}, y = {} }}".populate([1.to_string, 2.to_string]), "{ x = 1, y = 2 }");;

    pure()
);
    "##;
    test_source(&source, Configuration::develop_mode());
}

/// Checks that a function whose signature leaves out the trait predicates required by the
/// function it is defined as (`g = f`) is rejected, with an error saying that the missing
/// predicate `a : Main::Action` cannot be deduced.
#[test]
pub fn test_regression_issue_59() {
    let source = r##"
module Main;

trait a : Action {
    type Set a;
}

f : [a : Action, Set a = m] (m, a) -> m;
f = |tree| (
    undefined("")
);

g : /*[a : Action, Set a = m]*/ (m, a) -> m; // I forgot to add predicates here.
g = f;

main : IO ();
main = (
    let _ = ((), ()).g;
    pure()
);
    "##;
    test_source_fail(
        &source,
        Configuration::develop_mode(),
        "`a : Main::Action` cannot be deduced",
    );
}

/// Checks that a `match` arm written `forward => ...`, without the `()` of the variant pattern,
/// is read as a variable pattern that matches every value, so the compiler reports the next arm
/// as unreachable.
#[test]
pub fn test_regression_issue_60() {
    let source = r##"
module Main;

type FFTDirection = union {
    forward : (),
    inverse : (),
};

fft_zp : FFTDirection -> I64 -> I64;
fft_zp = |dir, n| (
    match dir {
        forward => n, // I forgot to add `()` here, then the compiler panics.
        inverse => 2*n,
    }
);

main : IO ();
main = (
    let res = fft_zp(inverse(), 42);
    assert_eq(|_|"", res, 84);;
    pure()
);
    "##;
    test_source_fail(
        &source,
        Configuration::develop_mode(),
        "Pattern after `forward` is unreachable.",
    );
}

/// Checks `Array::resize` growing an array with the fill value and shrinking it, down to size
/// 0, for unboxed and for boxed elements.
#[test]
pub fn test_array_resize() {
    let source = r##"
module Main;

main : IO ();
main = (
    let arr = [1, 2, 3];
    let resized = arr.resize(5, 0);
    assert_eq(|_|"1", resized, [1, 2, 3, 0, 0]);;

    let arr = arr.resize(2, 0);
    assert_eq(|_|"2", arr, [1, 2]);;

    let arr = [[1], [2], [3]];
    let resized = arr.resize(5, []);
    assert_eq(|_|"3", resized, [[1], [2], [3], [], []]);;

    let arr = arr.resize(2, []);
    assert_eq(|_|"4", arr, [[1], [2]]);;

    let arr = arr.resize(0, []);
    assert_eq(|_|"5", arr, []);;

   
    pure()
);
    "##;
    test_source(&source, Configuration::develop_mode());
}

/// Checks `Array::reverse` on arrays of size 0 to 3, and that reversing a shared array of boxed
/// elements leaves the original array unchanged.
#[test]
pub fn test_array_reverse() {
    let source = r##"
module Main;

main : IO ();
main = (
    // Basic case
    let arr = [] : Array I64;
    let arr = arr.reverse;
    assert_eq(|_|"1", arr, []);;

    let arr = [1];
    let arr = arr.reverse;
    assert_eq(|_|"2", arr, [1]);;

    let arr = [0, 1];
    let arr = arr.reverse;
    assert_eq(|_|"3", arr, [1, 0]);;

    let arr = [0, 1, 2];
    let arr = arr.reverse;
    assert_eq(|_|"3", arr, [2, 1, 0]);;

    // Boxed & shared case
    let arr = [[0], [1], [2]];
    let rev = arr.reverse;
    assert_eq(|_|"4", rev, [[2], [1], [0]]);;
    assert_eq(|_|"5", arr, [[0], [1], [2]]);;

    pure()
);
    "##;
    test_source(&source, Configuration::develop_mode());
}

/// Checks that a global value can be declared and defined in one statement, `name : Type =
/// expr`, written without spaces around `:`, `->` and `=`.
#[test]
pub fn test_concise_defn() {
    let source = r##"
module Main;

fib:I64->I64=|n|(
    if n <= 1 {
        1
    } else {
        fib(n-1) + fib(n-2)
    }
);

main : IO () = (
    let res = fib(5);
    res.to_string.println;;
    pure()
);
    "##;
    test_source(&source, Configuration::develop_mode());
}

/// Checks `Array::dedup` on unboxed elements: it removes only consecutive duplicates, keeps a
/// value that repeats after another value, and leaves the original array unchanged.
#[test]
pub fn test_array_dedup1() {
    let source = r##"
module Main;

test_unboxed : IO () = (
    let x = [] : Array I64;
    let y = x.dedup;
    assert_eq(|_|"empty", y, []);;
    assert_eq(|_|"empty,immu", x, []);;

    let x = [1];
    let y = x.dedup;
    assert_eq(|_|"single", y, [1]);;
    assert_eq(|_|"single,immu", x, [1]);;

    let x = [1, 2];
    let y = x.dedup;
    assert_eq(|_|"double,nodup", y, [1, 2]);;
    assert_eq(|_|"double,nodup,immu", x, [1, 2]);;

    let x = [1, 2, 3];
    let y = x.dedup;
    assert_eq(|_|"triple,nodup", y, [1, 2, 3]);;
    assert_eq(|_|"triple,nodup,immu", x, [1, 2, 3]);;

    let x = [1, 1];
    let y = x.dedup;
    assert_eq(|_|"double,dup", y, [1]);;
    assert_eq(|_|"double,dup,immu", x, [1, 1]);;

    let x = [1, 1, 3];
    let y = x.dedup;
    assert_eq(|_|"triple,dup1", y, [1, 3]);;
    assert_eq(|_|"triple,dup1,immu", x, [1, 1, 3]);;

    let x = [1, 2, 1];
    let y = x.dedup;
    assert_eq(|_|"triple,nodup2", y, [1, 2, 1]);;
    assert_eq(|_|"triple,nodup2,immu", x, [1, 2, 1]);;

    let x = [1, 1, 2];
    let y = x.dedup;
    assert_eq(|_|"triple,dup2", y, [1, 2]);;
    assert_eq(|_|"triple,dup2,immu", x, [1, 1, 2]);;

    let x = [1, 1, 1];
    let y = x.dedup;
    assert_eq(|_|"triple,dup3", y, [1]);;
    assert_eq(|_|"triple,dup3,immu", x, [1, 1, 1]);;

    let x = [1, 2, 2, 3, 3, 3, 4];
    let y = x.dedup;
    assert_eq(|_|"mixed_dups", y, [1, 2, 3, 4]);;
    
    let x = [5, 5, 5, 5, 5];
    let y = x.dedup;
    assert_eq(|_|"all_same", y, [5]);;

    pure()
);

main : IO ();
main = (
    test_unboxed;;
    pure()
);
    "##;
    test_source(&source, Configuration::develop_mode());
}

/// Checks `Array::dedup` on boxed elements (`Array (Array I64)`): it removes only consecutive
/// duplicates, keeps a value that repeats after another value, and leaves the original array
/// unchanged.
#[test]
pub fn test_array_dedup2() {
    let source = r##"
module Main;

test_boxed : IO () = (
    let x = [] : Array (Array I64);
    let y = x.dedup;
    assert_eq(|_|"empty", y, []);;
    assert_eq(|_|"empty,immu", x, []);;

    let x = [[1]];
    let y = x.dedup;
    assert_eq(|_|"single", y, [[1]]);;
    assert_eq(|_|"single,immu", x, [[1]]);;

    let x = [[1], [2]];
    let y = x.dedup;
    assert_eq(|_|"double,nodup", y, [[1], [2]]);;
    assert_eq(|_|"double,nodup,immu", x, [[1], [2]]);;

    let x = [[1], [2], [3]];
    let y = x.dedup;
    assert_eq(|_|"triple,nodup", y, [[1], [2], [3]]);;
    assert_eq(|_|"triple,nodup,immu", x, [[1], [2], [3]]);;

    let x = [[1], [1]];
    let y = x.dedup;
    assert_eq(|_|"double,dup", y, [[1]]);;
    assert_eq(|_|"double,dup,immu", x, [[1], [1]]);;

    let x = [[1], [1], [3]];
    let y = x.dedup;
    assert_eq(|_|"triple,dup1", y, [[1], [3]]);;
    assert_eq(|_|"triple,dup1,immu", x, [[1], [1], [3]]);;

    let x = [[1], [2], [1]];
    let y = x.dedup;
    assert_eq(|_|"triple,nodup2", y, [[1], [2], [1]]);;
    assert_eq(|_|"triple,nodup2,immu", x, [[1], [2], [1]]);;

    let x = [[1], [1], [2]];
    let y = x.dedup;
    assert_eq(|_|"triple,dup2", y, [[1], [2]]);;
    assert_eq(|_|"triple,dup2,immu", x, [[1], [1], [2]]);;

    let x = [[1], [1], [1]];
    let y = x.dedup;
    assert_eq(|_|"triple,dup3", y, [[1]]);;
    assert_eq(|_|"triple,dup3,immu", x, [[1], [1], [1]]);;

    pure()
);

main : IO ();
main = (
    test_boxed;;
    pure()
);
    "##;
    test_source(&source, Configuration::develop_mode());
}

/// Checks that comparing the polymorphic global `g : Array a` with itself, which leaves the
/// element type undetermined, is rejected with "Cannot infer the type of this expression".
#[test]
pub fn test_indeterminate_type_variable() {
    let source = r##"
module Main;

f : Bool = g == g;

g : Array a;
g = [];

main : IO ();
main = (
    f.to_string.println
);
    "##;
    test_source_fail(
        &source,
        Configuration::develop_mode(),
        "Cannot infer the type of this expression",
    );
}

/// Checks that taking the size of an empty array literal `[]`, whose element type nothing
/// determines, is rejected with "Cannot infer the type of this expression".
#[test]
pub fn test_indeterminate_type_variable2() {
    let source = r##"
module Main;

main : IO ();
main = (
    assert_eq(|_|"", [].@size, 0)
);
    "##;
    test_source_fail(
        &source,
        Configuration::develop_mode(),
        "Cannot infer the type of this expression",
    );
}

/// Checks the error message for `let x = [];`, whose element type is undetermined. The literal has
/// no element to point at, so the message names the type variable as the element type of `[]` and
/// points at the whole literal.
#[test]
pub fn test_indeterminate_type_variable_message_for_empty_array() {
    let source = r##"
module Main;

main : IO ();
main = (
    let x = [];
    pure()
);
    "##;
    test_source_fail(
        &source,
        Configuration::develop_mode(),
        "`#1` is the element type of `[]`.\n\n6:13-6:15 in",
    );
}

/// Checks the error message for an empty array literal written over two lines, whose source the
/// message cannot quote: it names the type variable as the element type of "this array".
#[test]
pub fn test_indeterminate_type_variable_message_for_empty_array_over_lines() {
    let source = r##"
module Main;

main : IO ();
main = (
    let x = [
    ];
    pure()
);
    "##;
    test_source_fail(
        &source,
        Configuration::develop_mode(),
        "`#1` is the element type of this array.\n\n6:13-7:6 in",
    );
}

/// Checks the error message for an empty array literal whose element type is unified with that of
/// another empty literal: the type variable the message names stays the element type of a `[]`.
#[test]
pub fn test_indeterminate_type_variable_message_for_empty_arrays_unified() {
    let source = r##"
module Main;

main : IO ();
main = (
    let x = if true { [] } else { [] };
    pure()
);
    "##;
    test_source_fail(
        &source,
        Configuration::develop_mode(),
        "`#1` is the element type of `[]`.",
    );
}

/// Checks that every C numeric type name parses in an `FFI_CALL` signature, including a name
/// that begins with a shorter one, such as `CLongLong` beginning with `CLong`: the grammar has
/// to try the longer name first. Only parsing is checked.
#[test]
pub fn test_regression_issue_62() {
    let source = r##"
module Main;

test : IO ();
test = (
    eval FFI_CALL[CUnsignedShort f_ushort(CUnsignedShort), undefined("")];
    eval FFI_CALL[CUnsignedLongLong f_ullong(CUnsignedLongLong), undefined("")];
    eval FFI_CALL[CUnsignedLong f_ulong(CUnsignedLong), undefined("")];
    eval FFI_CALL[CUnsignedInt f_uint(CUnsignedInt), undefined("")];
    eval FFI_CALL[CUnsignedChar f_uchar(CUnsignedChar), undefined("")];
    eval FFI_CALL[CSizeT f_sizet(CSizeT), undefined("")];
    eval FFI_CALL[CShort f_short(CShort), undefined("")];
    eval FFI_CALL[CLongLong f_llong(CLongLong), undefined("")];
    eval FFI_CALL[CLong f_long(CLong), undefined("")];
    eval FFI_CALL[CInt f_int(CInt), undefined("")];
    eval FFI_CALL[CFloat f_float(CFloat), undefined("")];
    eval FFI_CALL[CDouble f_double(CDouble), undefined("")];
    eval FFI_CALL[CChar f_char(CChar), undefined("")];
    pure()
);

main : IO ();
main = (
    eval test;
    pure()
);
    "##;
    assert_grammar_accepts(&source);
}

/// Checks that `eval debug_print(...)`, `eval debug_println(...)`, `eval debug_eprint(...)` and
/// `eval debug_eprintln(...)` write their text to stdout and stderr. `eval` evaluates its
/// argument for its side effect at every optimization level, so the discarded value must not be
/// dropped as a pure one.
#[test]
pub fn test_eval_debug_println_is_not_eliminated() {
    let source = r##"
module Main;

main : IO ();
main = (
    eval debug_print("STDOUT_PRINT_a1b2c3;");
    eval debug_println("STDOUT_PRINTLN_a1b2c3");
    eval debug_eprint("STDERR_PRINT_d4e5f6;");
    eval debug_eprintln("STDERR_PRINTLN_d4e5f6");
    pure()
);
    "##;
    // Run without valgrind so the program's own stderr is not mixed with the valgrind report.
    let mut config = Configuration::develop_mode();
    config.set_valgrind(ValgrindTool::None);
    let output = run_source_capture(&source, config);
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stdout.contains("STDOUT_PRINT_a1b2c3;STDOUT_PRINTLN_a1b2c3\n"),
        "debug_print / debug_println output missing from stdout.\nstdout:\n{}",
        stdout
    );
    assert!(
        stderr.contains("STDERR_PRINT_d4e5f6;STDERR_PRINTLN_d4e5f6\n"),
        "debug_eprint / debug_eprintln output missing from stderr.\nstderr:\n{}",
        stderr
    );
}

/// Checks that `println` and `eprintln` write the string followed by one newline, in order with
/// what `print` and `eprint` write to the same stream. An empty string makes an empty line.
#[test]
pub fn test_println_writes_the_string_and_a_newline() {
    let source = r##"
module Main;

main : IO ();
main = (
    print("a");;
    println("b");;
    println("");;
    println("c d");;
    eprint("x");;
    eprintln("y");;
    eprintln("");;
    pure()
);
    "##;
    let mut config = Configuration::develop_mode();
    config.set_valgrind(ValgrindTool::None);
    let output = run_source_capture(&source, config);
    assert_eq!(String::from_utf8_lossy(&output.stdout), "ab\n\nc d\n");
    assert_eq!(String::from_utf8_lossy(&output.stderr), "xy\n\n");
}

/// Checks that `debug_print` and `debug_println` flush stdout: what they write reaches it even when
/// the program then ends through `_exit` of libc, which discards the stdio buffers.
#[test]
pub fn test_debug_print_flushes_stdout_before_exiting_without_a_flush() {
    for (call, expected) in [
        (r#"debug_print("a")"#, "a"),
        (r#"debug_println("b")"#, "b\n"),
    ] {
        let source = format!(
            r##"
module Main;

main : IO ();
main = (
    eval {};
    FFI_CALL_IO[() _exit(CInt), 1.c_int]
);
    "##,
            call
        );
        let mut config = Configuration::develop_mode();
        config.set_valgrind(ValgrindTool::None);
        let output = run_source_capture(&source, config);
        assert_eq!(
            output.status.code(),
            Some(1),
            "`_exit` was expected to end the program after `{}`.",
            call
        );
        assert_eq!(
            String::from_utf8_lossy(&output.stdout),
            expected,
            "after `{}`",
            call
        );
    }
}

/// Checks `Bar (Foo I64)`, where `Foo I64` is the struct `Foo a b` applied to one of its two
/// parameters. `Bar` has a second field, so the compiler keeps it as a struct, and newtype
/// unwrapping reaches `Foo I64`. The test calls the function held in the nested field.
#[test]
pub fn test_unwrap_newtype_partial_application() {
    let source = r##"
module Main;

type Foo a b = struct { data : a -> b };

type [f : *->*] Bar f = struct { data : f Bool, dummy : () };
// By having `dummy`, `Bar` is no longer a newtype, and `unwrap_newtype` in types.rs is called for `Foo I64`.

main : IO () = (
    let f : Bar (Foo I64) = Bar { data : Foo { data : |x| (x + 1) > 0 }, dummy : () };
    assert_eq(|_|"", (f.@data.@data)(1), true);;
    assert_eq(|_|"", (f.@data.@data)(-1), false);;
    pure()
);
    "##;
    test_source(&source, Configuration::develop_mode());
}

/// Checks newtype unwrapping of the one-field unboxed struct `Reader e a`, declared with an
/// unused kind annotation `[m : * -> *]`, when a reader returns another reader and both are run
/// with `run_reader`.
#[test]
pub fn test_unwrap_newtype_bug_regression() {
    let source = r##"
module Main;

type [m: * -> *] Reader e a = unbox struct {
    data: e -> a
};

reader: (e -> a) -> Reader e a;
reader = |f| Reader { data: f };

run_reader: e -> Reader e a -> a;
run_reader = |e, ra| (ra.@data)(e);

main : IO () = (
    let r_sub  = |p:I64| reader $ |q:I64| (p,q);
    let r_main  = reader $ |p:I64| r_sub(p);
    let actual = r_main.run_reader(3).run_reader(4);
    
    pure()
);
    "##;
    test_source(&source, Configuration::develop_mode());
}

/// Checks `Foo Bar`, a struct over a parameter of kind `(* -> *) -> *` given another struct
/// over a higher-kinded parameter, whose nested field holds an `IO ()` that `main` runs.
/// Exercises the removal of higher-kinded type variables and newtype unwrapping.
#[test]
pub fn test_regression_issue_64() {
    let source = r##"
module Main;

type [f : (* -> *) -> *] Foo f = struct { data : f IO };
type [f : * -> *] Bar f = struct { data : f () };

main : IO () = (
    let foobar : Foo Bar = Foo { data : Bar { data : println("Hello, World!") } };
    foobar.@data.@data;;
    pure()
);
    "##;
    test_source(&source, Configuration::develop_mode());
}

/// Checks `Foo Bar`, a boxed struct over a parameter of kind `(* -> *) -> *` given another
/// boxed struct over a higher-kinded parameter, whose nested field holds an `IO ()` that `main`
/// runs. Exercises the removal of higher-kinded type variables and newtype unwrapping.
#[test]
pub fn test_regression_issue_64_boxed() {
    let source = r##"
module Main;

type [f : (* -> *) -> *] Foo f = box struct { data : f IO };
type [f : * -> *] Bar f = box struct { data : f () };

main : IO () = (
    let foobar : Foo Bar = Foo { data : Bar { data : println("Hello, World!") } };
    foobar.@data.@data;;
    pure()
);
    "##;
    test_source(&source, Configuration::develop_mode());
}

/// Checks `Foo Bar`, a struct over a parameter of kind `(* -> *) -> *` that wraps a
/// user-defined `Reader I64 I64`: reading the nested field, updating it with `mod_data`,
/// `set_data` and composed `act_data`, and running the reader's `Monad` instance in a `do`
/// block. Exercises the removal of higher-kinded type variables and newtype unwrapping.
#[test]
pub fn test_regression_issue_64_more_complex() {
    let source = r##"
module Main;

type [f : (* -> *) -> *] Foo f = struct { data : f (Reader I64) }; 
type [f : * -> *] Bar f = struct { data : f I64 };
// → Foo Bar is isomorphic to Reader I64 I64

type [m: * -> *] Reader e a = unbox struct {
    data: e -> a
};

impl Reader e : Monad {
    pure = |a| Reader { data: |_| a };
    bind = |f, ra| Reader { data: |e|
        let a = (ra.@data)(e);
        let rb = f(a);
        (rb.@data)(e)
    };
}   

impl Reader e : Functor {
    map = |f, ra| Reader { data: |e| f((ra.@data)(e)) };
}

reader: (e -> a) -> Reader e a;
reader = |f| Reader { data: f };

run_reader: e -> Reader e a -> a;
run_reader = |e, ra| (ra.@data)(e);

get_env : Reader e e;
get_env = Reader { data: |e| e };

main : IO () = (
    let foobar : Foo Bar = Foo { data : Bar { data : get_env } };
    let res = (foobar.@data.@data).run_reader(42);
    assert_eq(|_|"1", res, 42);;

    let foobar = foobar.mod_data(mod_data(map(|x| x / 6)));
    let res = (foobar.@data.@data).run_reader(42);
    assert_eq(|_|"2", res, 7);;

    let foobar = foobar.mod_data(set_data(reader $ |r| r + 1));
    let res = (foobar.@data.@data).run_reader(41);
    assert_eq(|_|"2", res, 42);;    

    let foobar = foobar.(Foo::act_data << Bar::act_data $ |r| some(r));
    let res = (foobar.as_some.@data.@data).run_reader(41);
    assert_eq(|_|"3", res, 42);;

    let ra : Reader I64 I64 = do { pure $ (*get_env) + 1 };
    assert_eq(|_|"4", ra.run_reader(41), 42);;

    pure()
);
    "##;
    test_source(&source, Configuration::develop_mode());
}

/// Checks `Foo Bar`, a boxed struct over a parameter of kind `(* -> *) -> *` that wraps a
/// user-defined `Reader I64 I64`: reading the nested field, updating it with `mod_data`,
/// `set_data` and composed `act_data`, and running the reader's `Monad` instance in a `do`
/// block. Exercises the removal of higher-kinded type variables and newtype unwrapping.
#[test]
pub fn test_regression_issue_64_more_complex_boxed() {
    let source = r##"
module Main;

type [f : (* -> *) -> *] Foo f = box struct { data : f (Reader I64) }; 
type [f : * -> *] Bar f = box struct { data : f I64 };
// → Foo Bar is isomorphic to Reader I64 I64

type [m: * -> *] Reader e a = unbox struct {
    data: e -> a
};

impl Reader e : Monad {
    pure = |a| Reader { data: |_| a };
    bind = |f, ra| Reader { data: |e|
        let a = (ra.@data)(e);
        let rb = f(a);
        (rb.@data)(e)
    };
}   

impl Reader e : Functor {
    map = |f, ra| Reader { data: |e| f((ra.@data)(e)) };
}

reader: (e -> a) -> Reader e a;
reader = |f| Reader { data: f };

run_reader: e -> Reader e a -> a;
run_reader = |e, ra| (ra.@data)(e);

get_env : Reader e e;
get_env = Reader { data: |e| e };

main : IO () = (
    let foobar : Foo Bar = Foo { data : Bar { data : get_env } };
    let res = (foobar.@data.@data).run_reader(42);
    assert_eq(|_|"1", res, 42);;

    let foobar = foobar.mod_data(mod_data(map(|x| x / 6)));
    let res = (foobar.@data.@data).run_reader(42);
    assert_eq(|_|"2", res, 7);;

    let foobar = foobar.mod_data(set_data(reader $ |r| r + 1));
    let res = (foobar.@data.@data).run_reader(41);
    assert_eq(|_|"2", res, 42);;    

    let foobar = foobar.(Foo::act_data << Bar::act_data $ |r| some(r));
    let res = (foobar.as_some.@data.@data).run_reader(41);
    assert_eq(|_|"3", res, 42);;

    let ra : Reader I64 I64 = do { pure $ (*get_env) + 1 };
    assert_eq(|_|"4", ra.run_reader(41), 42);;

    pure()
);
    "##;
    test_source(&source, Configuration::develop_mode());
}

/// Checks newtype unwrapping of the one-field unboxed struct `ContT r m a` in a continuation
/// monad: a `setjmp` / `longjmp` pair built on `call_cc` jumps back until its counter reaches
/// 5.
#[test]
pub fn test_unwrap_newtype_cont() {
    let source = r##"
// This test code is based on the continuation monad transformer implementation in:
// https://github.com/pt9999/fixlang-minilib-monad/blob/4f1b67d9f4328ce6ae8ec14f38cde5b4bea1737a/lib/monad/cont.fix
// 
// MIT License
// 
// Copyright (c) 2024 pt9999
// 
// Permission is hereby granted, free of charge, to any person obtaining a copy
// of this software and associated documentation files (the "Software"), to deal
// in the Software without restriction, including without limitation the rights
// to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
// copies of the Software, and to permit persons to whom the Software is
// furnished to do so, subject to the following conditions:
// 
// The above copyright notice and this permission notice shall be included in all
// copies or substantial portions of the Software.
// 
// THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
// IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
// FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
// AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
// LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
// OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
// SOFTWARE.

module Main;

type [m: * -> *] ContT r m a = unbox struct {
    data: (a -> m r) -> m r
};

trait MonadCont = Monad + MonadContIF;

// A trait for generic continuation  monads.
trait [cm: * -> *] cm: MonadContIF {
    // `call_cc(f)` calls `f` with the current continuation, and returns a continuation monad.
    // `f` takes the current continuation (the exit function) and should return a continuation monad.
    // For example, `call_cc(|exit| ... if condition { exit(false) }; ... pure(true))`.
    // The exit function can be passed to another function.
    call_cc: ((a -> cm b) -> cm a) -> cm a;
}

type [cm: * -> *] JmpBuf cm a b = box struct {
    // the argument of a jump
    arg: a,
    // current continuation of a jump
    cc: JmpBuf cm a b -> cm b
};

namespace JmpBuf {
    setjmp: [cm: MonadCont] a -> cm (JmpBuf cm a b);
    setjmp = |arg| (
        call_cc(|cc| pure $ JmpBuf { arg: arg, cc: cc })
    );

    longjmp: [cm: MonadCont] a -> JmpBuf cm a b -> cm b;
    longjmp = |arg, jmpbuf| (
        (jmpbuf.@cc)(jmpbuf.set_arg(arg))
    );
}

impl [m: Monad] ContT r m: MonadContIF {
    //call_cc: ((a -> cm b) -> cm a) -> cm a;
    call_cc = |fa_cmb_cma| (            // fa_cmb_cma: (a -> ContT r m b) -> ContT r m a
        cont_t $ |fa_mr|                // fa_mr: a -> m r
        let fa_cmb = |a| (              // fa_cmb: a -> ContT r m b  (exit function)
            cont_t $ |fb_mr|            // fb_mr: b -> m r (ignored)
            fa_mr(a)                    // ignores fb_mr and calls the final continuation function
        );
        let cma = fa_cmb_cma(fa_cmb);
        cma.run_cont_t(fa_mr)
    );
}

impl [m: Monad] ContT r m: Monad {
    pure = |a| cont_t $ |famr| famr(a);
    bind = |facmb, cma| (           // facmb: a -> ContT r m b, cma: ContT r m a
        cont_t $ |fbmr|             // fbmr: b -> m r
        cma.run_cont_t(|a|
            let cmb = facmb(a);     // cmb: ContT r m b
            cmb.run_cont_t(fbmr)
        )
    );
}

// Creates a ContT monad from a function which receives a continuation function and returns the monadic value of the result.
cont_t: [m: Monad] ((a -> m r) -> m r) -> ContT r m a;
cont_t = |f| ContT { data: f };

// Runs a ContT monad with the supplied continuation function.
run_cont_t: [m: Monad] (a -> m r) -> ContT r m a -> m r;
run_cont_t = |fa_mr, cma| (
    (cma.@data)(fa_mr)
);

main: IO ();
main = (
    let cma: ContT String IOFail String = do {
        let jmpbuf = *setjmp(0);
        let i = jmpbuf.@arg;
        if i < 5 { jmpbuf.longjmp(i + 1) };
        pure(i.to_string)
    };
    let actual = *cma.run_cont_t(|i| pure $ i).try(exit_with_msg(1));
    let expected = "5";
    assert_eq(|_|"", actual, expected)
);

    "##;
    test_source(&source, Configuration::develop_mode());
}

/// Checks type annotations inside a polymorphic definition, on the lambda's parameters, on an
/// argument and on the body, that name the type variables of the definition's signature.
#[test]
pub fn test_generic_type_annotation() {
    let source = r##"
module Main;

apply : (a -> b) -> a -> b;
apply = |f : a -> b, x : a| f(x : a) : b;

main: IO ();
main = (
    let x = apply(|y| y + 1, 41);
    assert_eq(|_|"", x, 42);;
    pure()
);
    "##;
    test_source(&source, Configuration::develop_mode());
}

/// Checks the one-field unboxed struct `Headers`, whose field is a `DynIterator`: updating the
/// field with `mod_iter` and reading back the element pushed to it.
#[test]
pub fn test_unwrap_newtype() {
    let source = r##"
module Main;

type Header = (String, String);

type Headers = unbox struct {
    iter: DynIterator Header
};

main: IO ();
main = (
    let headers = Headers { iter : DynIterator::empty };
    let headers = headers.mod_iter(|iter| iter.push_front(("Content-Type", "text/plain")).to_dyn);
    let (_, (key, value)) = headers.@iter.advance.as_some;
    assert_eq(|_|"", key, "Content-Type");;
    assert_eq(|_|"", value, "text/plain");;
    pure()
);

    "##;
    test_source(&source, Configuration::develop_mode());
}

/// `C` has one field of type `Phantom C`, and `Phantom a` holds one `I64` and nothing of type
/// `a`, so `C` names itself only through a type argument. Checks that reading, setting,
/// updating and destructuring the field of `C` work once `Phantom` is unwrapped and `C` is left
/// a one-field unboxed struct.
#[test]
pub fn test_newtype_naming_itself_through_a_phantom_type_argument() {
    let source = r##"
module Main;

type Phantom a = unbox struct { x : I64 };
type C = unbox struct { y : Phantom C };

main : IO ();
main = (
    let c = C { y : Phantom { x : 42 } };
    assert_eq(|_|"", c.@y.@x, 42);;
    let c = c.set_y(Phantom { x : 7 });
    assert_eq(|_|"", c.@y.@x, 7);;
    let c = c.mod_y(|p| Phantom { x : p.@x + 1 });
    assert_eq(|_|"", c.@y.@x, 8);;
    let C { y : p } = c;
    assert_eq(|_|"", p.@x, 8);;
    pure()
);
    "##;
    test_source(&source, Configuration::develop_mode());
}

/// `DynIterator` is a one-field unboxed struct whose field type names `DynIterator` itself, so
/// the compiler keeps it as a struct. Checks that `mod_next` and `act_next`, which split the
/// struct into its field and the rest, give back a whole iterator.
#[test]
pub fn test_field_update_of_a_std_type_naming_itself() {
    let source = r##"
module Main;

main : IO ();
main = (
    let it = [1, 2, 3].to_iter.to_dyn;
    let it = it.mod_next(|next| next);
    assert_eq(|_|"", it.to_array, [1, 2, 3]);;
    let it = [4, 5].to_iter.to_dyn.act_next(|next| Option::some(next)).as_some;
    assert_eq(|_|"", it.to_array, [4, 5]);;
    pure()
);
    "##;
    test_source(&source, Configuration::develop_mode());
}

/// `It f` has the one field `f (It f)`, so it names itself through the argument of its
/// higher-kinded parameter, and the compiler keeps `It Array` as a struct. Removing
/// higher-kinded type variables makes one copy of the type for each argument list. Checks that
/// the copy of `It Array` and its copy with the field punched out stay paired, so that
/// `mod_next` and destructuring work.
#[test]
pub fn test_higher_kinded_newtype_naming_itself_through_its_parameter() {
    let source = r##"
module Main;

type [f : *->*] It f = unbox struct { next : f (It f) };

main : IO ();
main = (
    let it : It Array = It { next : [] };
    assert_eq(|_|"", it.@next.@size, 0);;
    let it = it.mod_next(|n| n.push_back(It { next : [] }));
    assert_eq(|_|"", it.@next.@size, 1);;
    let It { next : n } = it;
    assert_eq(|_|"", n.@size, 1);;
    pure()
);
    "##;
    test_source(&source, Configuration::develop_mode());
}

/// `Wrap f` is a one-field struct over a higher-kinded parameter, used at two arguments. `Wrap
/// Array` holds only an `Array I64`, so the compiler replaces it with its field; `Wrap Holder`
/// names itself through `Holder`, so the compiler keeps it as a struct. Checks `mod_v` on both,
/// which needs the copy of `Wrap` made for each argument list to pair with the copy with the
/// field punched out made for the same argument list.
#[test]
pub fn test_higher_kinded_newtype_folded_at_one_type_argument_and_kept_at_another() {
    let source = r##"
module Main;

type [f : *->*] Wrap f = unbox struct { v : f I64 };
type Holder a = unbox struct { s : Array (Wrap Holder) };

main : IO ();
main = (
    // `Wrap Array` holds an `Array I64` and nothing more, so the compiler carries it as one.
    let folded = Wrap { v : [1, 2] } : Wrap Array;
    let folded = folded.mod_v(|a| a.push_back(3));
    assert_eq(|_|"", folded.@v.@size, 3);;
    // `Wrap Holder` holds a `Holder I64`, whose field names `Wrap Holder` back.
    let kept = Wrap { v : Holder { s : [] } } : Wrap Holder;
    let kept = kept.mod_v(|h| Holder { s : h.@s.push_back(Wrap { v : Holder { s : [] } }) });
    assert_eq(|_|"", kept.@v.@s.@size, 1);;
    pure()
);
    "##;
    test_source(&source, Configuration::develop_mode());
}

/// Types that name each other in a cycle and reach a type of a higher-kinded parameter, written once
/// in each field order, so that the type of the higher-kinded parameter is reached once before the
/// rest of the cycle and once after it.
#[test]
pub fn test_type_cycle_reaching_a_higher_kinded_type_variable() {
    let source = r##"
module Main;

type [f : *->*] H f = unbox struct { d : f I64 };

type FirstY a = unbox struct { p : Array FirstX, q : a };
type FirstX = unbox struct { r : FirstY I64, s : H Array };

type SecondY a = unbox struct { p : Array SecondX, q : a };
type SecondX = unbox struct { s : H Array, r : SecondY I64 };

main : IO ();
main = (
    let x = FirstX { r : FirstY { p : [], q : 7 }, s : H { d : [1, 2] } };
    assert_eq(|_|"", x.@r.@q, 7);;
    assert_eq(|_|"", x.@s.@d.@size, 2);;
    let y : FirstY String = FirstY { p : [], q : "hi" };
    assert_eq(|_|"", y.@q, "hi");;
    let x = SecondX { r : SecondY { p : [], q : 7 }, s : H { d : [1, 2] } };
    assert_eq(|_|"", x.@r.@q, 7);;
    assert_eq(|_|"", x.@s.@d.@size, 2);;
    let y : SecondY String = SecondY { p : [], q : "hi" };
    assert_eq(|_|"", y.@q, "hi");;
    pure()
);
    "##;
    test_source(&source, Configuration::develop_mode());
}

/// A union that takes a type parameter, sitting in a cycle that reaches a type of a higher-kinded
/// parameter through the struct it names. The variant types of a union are read at each type
/// argument it is used at, the way a struct's field types are, so the cycle is walked through a
/// union as well as through a struct.
#[test]
pub fn test_parameterized_union_in_a_type_cycle_reaching_a_higher_kinded_type_variable() {
    let source = r##"
module Main;

type [f : *->*] H f = unbox struct { d : f I64 };
type Y a = unbox union { p : Array X, q : a };
type X = unbox struct { r : Y I64, s : H Array };

main : IO ();
main = (
    let x = X { r : Y::q(7), s : H { d : [1, 2] } };
    assert_eq(|_|"", x.@r.as_q, 7);;
    assert_eq(|_|"", x.@s.@d.@size, 2);;
    let y : Y String = Y::q("hi");
    assert_eq(|_|"", y.as_q, "hi");;
    let y : Y I64 = Y::p([x]);
    assert_eq(|_|"", y.as_p.@(0).@s.@d.@size, 2);;
    pure()
);
    "##;
    test_source(&source, Configuration::develop_mode());
}

/// Reading, replacing, updating and destructuring the fields of a type that sits in a cycle reaching
/// a type of a higher-kinded parameter. Updating a field holds the rest of the struct in the type of
/// the struct with that field punched out, whose remaining fields are read from the same declaration
/// and so are laid out where the struct's are.
#[test]
pub fn test_field_operations_on_a_type_in_a_cycle_reaching_a_higher_kinded_type_variable() {
    let source = r##"
module Main;

type [f : *->*] H f = unbox struct { d : f I64 };
type Y a = unbox struct { p : Array X, q : a };
type X = unbox struct { r : Y I64, s : H Array };

main : IO ();
main = (
    let x = X { r : Y { p : [], q : 7 }, s : H { d : [1, 2] } };
    let x = x.mod_r(|y| y.set_q(y.@q + 1));
    assert_eq(|_|"", x.@r.@q, 8);;
    let x = x.mod_s(|h| H { d : h.@d.push_back(3) });
    assert_eq(|_|"", x.@s.@d.@size, 3);;
    let t : (I64, X) = x.act_r(|y| (y.@q * 10, y.set_q(0)));
    assert_eq(|_|"", t.@0, 80);;
    assert_eq(|_|"", t.@1.@r.@q, 0);;
    let X { r : y, s : h } = x;
    assert_eq(|_|"", y.@q, 8);;
    assert_eq(|_|"", h.@d.@size, 3);;
    pure()
);
    "##;
    test_source(&source, Configuration::develop_mode());
}

/// Checks a higher-kinded parameter given the one-element tuple `Std::Tuple1`, which the
/// compiler declares itself as a one-field unboxed struct and so replaces with its field. The
/// field type `f I64` names `Std::Tuple1` only after substitution applies it to `I64`. Covers
/// an unboxed struct, a boxed struct, a union and an array of such values.
#[test]
pub fn test_higher_kinded_parameter_given_the_one_element_tuple() {
    let source = r##"
module Main;

type [f : *->*] H f = unbox struct { d : f I64, n : I64 };
type [f : *->*] B f = box struct { d : f I64, n : I64 };
type [f : *->*] U f = unbox union { wrapped : f I64, plain : Bool };

main : IO ();
main = (
    let h : H Std::Tuple1 = H { d : (1,), n : 2 };
    assert_eq(|_|"", h.@d.@0, 1);;
    let h = h.mod_d(|(x,)| (x + 40,));
    assert_eq(|_|"", h.@d.@0, 41);;
    let t : (I64, H Std::Tuple1) = h.act_n(|n| (n, n + 1));
    assert_eq(|_|"", t.@0, 2);;
    assert_eq(|_|"", t.@1.@n, 3);;
    let b : B Std::Tuple1 = B { d : (3,), n : 4 };
    assert_eq(|_|"", b.@d.@0, 3);;
    let u : U Std::Tuple1 = U::wrapped((5,));
    assert_eq(|_|"", u.as_wrapped.@0, 5);;
    let a : Array (H Std::Tuple1) = [h, h];
    assert_eq(|_|"", a.@(1).@d.@0, 41);;
    pure()
);
    "##;
    test_source(&source, Configuration::develop_mode());
}

/// A parameter of kind `*->*->*` given a newtype that takes two parameters, and a parameter of kind
/// `*->*` given that same newtype with one argument already applied: the occurrence that takes no
/// arguments stays as it is, and the field the substitution saturates is replaced.
#[test]
pub fn test_higher_kinded_parameter_given_a_two_parameter_newtype() {
    let source = r##"
module Main;

type NT a b = unbox struct { fn : a -> b };
type [f : *->*->*] H2 f = unbox struct { d : f I64 Bool, n : I64 };
type [f : *->*] H1 f = unbox struct { d : f I64, n : I64 };

main : IO ();
main = (
    let h : H2 NT = H2 { d : NT { fn : |x| x > 0 }, n : 3 };
    assert_eq(|_|"", (h.@d.@fn)(5), true);;
    let h = h.mod_d(|nt| NT { fn : |x| (nt.@fn)(x) || x == 0 });
    assert_eq(|_|"", (h.@d.@fn)(0), true);;
    let g : H1 (NT Bool) = H1 { d : NT { fn : |b| if b { 1 } else { 0 } }, n : 4 };
    assert_eq(|_|"", (g.@d.@fn)(true), 1);;
    pure()
);
    "##;
    test_source(&source, Configuration::develop_mode());
}

/// A newtype whose one field is a newtype that stays, because that one and a third name each other.
/// The chain of replacements ends at the newtype that stays.
#[test]
pub fn test_newtype_replacement_stops_at_a_newtype_that_stays() {
    let source = r##"
module Main;

type A = unbox struct { x : B };
type B = unbox struct { y : C };
type C = unbox struct { z : Array B };

main : IO ();
main = (
    let a = A { x : B { y : C { z : [] } } };
    assert_eq(|_|"", a.@x.@y.@z.get_size, 0);;
    let a = a.mod_x(|b| B { y : C { z : [b] } });
    assert_eq(|_|"", a.@x.@y.@z.get_size, 1);;
    pure()
);
    "##;
    test_source(&source, Configuration::develop_mode());
}

/// `act_` on the field of a newtype in a functor that can fail: the value is punched out of the
/// type the newtype became, and where the action produces no value the punched form is dropped
/// without the field being plugged back.
#[test]
pub fn test_act_on_a_newtype_in_a_failing_functor() {
    let source = r##"
module Main;

type Bag = unbox struct { items : Array I64 };
type Pair = unbox struct { l : Bag, r : I64 };

main : IO ();
main = (
    let b = Bag { items : [1, 2, 3] };
    let shared = b.@items;
    let ok : Option Bag = b.act_items(|a| Option::some(a.push_back(4)));
    assert_eq(|_|"", ok.as_some.@items.get_size, 4);;
    assert_eq(|_|"", shared.get_size, 3);;
    let no : Option Bag = b.act_items(|_| Option::none());
    assert_eq(|_|"", no.is_none, true);;
    let r : Result String Bag = b.act_items(|a| Result::ok(a.set(0, 9)));
    assert_eq(|_|"", r.as_ok.@items.@(0), 9);;
    let p = Pair { l : b, r : 5 };
    let p3 : Option Pair = p.act_l(|_| Option::none());
    assert_eq(|_|"", p3.is_none, true);;
    assert_eq(|_|"", b.@items.get_size, 3);;
    pure()
);
    "##;
    test_source(&source, Configuration::develop_mode());
}

/// A replaced newtype standing at a type argument of a type that stays: inside an array's element
/// type, inside a union's payload, and where a declaration writes it out at a fixed argument.
#[test]
pub fn test_a_replaced_newtype_inside_a_type_argument() {
    let source = r##"
module Main;

type [f : *->*] H f = unbox struct { d : f I64 };
type Wrapper = unbox struct { w : Array (IO I64) };

main : IO ();
main = (
    let arr : Array (H IO) = [H { d : pure(1) }, H { d : pure(2) }];
    let a = *(arr.@(0).@d);
    let b = *(arr.@(1).@d);
    let wr = Wrapper { w : [pure(3), pure(4)] };
    let c = *(wr.@w.@(0));
    let d = *(wr.@w.@(1));
    let opt : Option (H IO) = Option::some(H { d : pure(5) });
    let e = *(opt.as_some.@d);
    assert_eq(|_|"", a + b + c + d + e, 15);;
    pure()
);
    "##;
    test_source(&source, Configuration::develop_mode());
}

/// A struct that takes a parameter of a higher kind holds its field at the type that parameter
/// gives it, and at `IO` that is a type the compiler replaces with its one field. Updating a field
/// holds the rest of the struct with that field punched out, so the field that stays is laid out at
/// the closure the replacement leaves, boxed and unboxed alike.
#[test]
pub fn test_field_operations_on_a_higher_kinded_type_whose_field_becomes_a_closure() {
    let source = r##"
module Main;

type [f : *->*] H f = unbox struct { d : f I64, n : I64 };
type [f : *->*] B f = box struct { d : f I64, n : I64 };

main : IO ();
main = (
    let h : H IO = H { d : pure(1), n : 10 };
    let v = *h.@d;
    assert_eq(|_|"", v, 1);;
    let h = h.mod_d(|io| io.map(|x| x + 100));
    let v = *h.@d;
    assert_eq(|_|"", v, 101);;
    let h = h.set_n(20);
    let t : (I64, H IO) = h.act_n(|n| (n, n + 1));
    assert_eq(|_|"", t.@0, 20);;
    let h = t.@1;
    assert_eq(|_|"", h.@n, 21);;
    let H { d : io, n : n } = h;
    let v = *io;
    assert_eq(|_|"", v, 101);;
    assert_eq(|_|"", n, 21);;
    let b : B IO = B { d : pure(2), n : 30 };
    let b = b.mod_d(|io| io.map(|x| x * 3));
    let v = *b.@d;
    assert_eq(|_|"", v, 6);;
    let t : (I64, B IO) = b.act_n(|n| (n, n + 1));
    assert_eq(|_|"", t.@0, 30);;
    assert_eq(|_|"", t.@1.@n, 31);;
    pure()
);
    "##;
    test_source(&source, Configuration::develop_mode());
}

/// A union that takes a parameter of a higher kind carries its variant at the type that parameter
/// gives it, and at `IO` that is a type the compiler replaces with its one field. Making a value of
/// the variant, asking which variant a value is, and taking the payload out all work on the closure
/// the replacement leaves, boxed and unboxed alike.
#[test]
pub fn test_higher_kinded_union_whose_variant_becomes_a_closure() {
    let source = r##"
module Main;

type [f : *->*] U f = unbox union { wrapped : f I64, plain : Bool };
type [f : *->*] B f = box union { wrapped : f I64, plain : Bool };

main : IO ();
main = (
    let u : U IO = U::wrapped(pure(42));
    let n = *u.as_wrapped;
    assert_eq(|_|"", n, 42);;
    let u : U IO = U::plain(true);
    assert_eq(|_|"", u.is_plain, true);;
    let b : B IO = B::wrapped(pure(7));
    let m = *b.as_wrapped;
    assert_eq(|_|"", m, 7);;
    let b : B IO = B::plain(false);
    assert_eq(|_|"", b.is_wrapped, false);;
    pure()
);
    "##;
    test_source(&source, Configuration::develop_mode());
}

/// A union and a boxed struct that carry a higher-kinded type variable, beside a struct that carries
/// one, all three reached from one cycle of types. A union keeps its variants and a boxed struct its
/// boxedness at every type argument it is used at, and one declaration used at two different type
/// arguments stays two types.
#[test]
pub fn test_higher_kinded_union_and_boxed_struct_reached_from_a_type_cycle() {
    let source = r##"
module Main;

type [f : *->*] H f = unbox struct { d : f I64, n : I64 };
type [f : *->*] U f = unbox union { left : f I64, right : I64 };
type [f : *->*] B f = box struct { b : f I64, tag : Bool };

type Y a = unbox struct { p : Array X, q : a };
type X = unbox struct { r : Y I64, s : H Array, t : U Option, u : B Array };

sum_x : X -> I64;
sum_x = |x| (
    let a = x.@r.@q;
    let b = x.@s.@d.to_iter.fold(0, Add::add) + x.@s.@n;
    let c = if x.@t.is_left {
        if x.@t.as_left.is_some { x.@t.as_left.as_some } else { 0 }
    } else { x.@t.as_right };
    let d = x.@u.@b.to_iter.fold(0, Add::add) + (if x.@u.@tag { 100 } else { 200 });
    a + b + c + d + x.@r.@p.@size
);

main : IO ();
main = (
    let x0 = X {
        r : Y { p : [], q : 3 },
        s : H { d : [1, 2, 3], n : 10 },
        t : U::left(Option::some(5)),
        u : B { b : [7, 8], tag : true }
    };
    assert_eq(|_|"", sum_x(x0), 139);;
    let x1 = x0.mod_s(|h| h.mod_d(|d| d.push_back(4)).set_n(20));
    assert_eq(|_|"", sum_x(x1), 153);;
    let x2 = x1.mod_t(|_| U::right(9));
    assert_eq(|_|"", sum_x(x2), 157);;
    let x3 = x2.mod_u(|b| b.set_tag(false));
    assert_eq(|_|"", sum_x(x3), 257);;
    let x4 = x3.mod_r(|y| y.mod_p(|ps| ps.push_back(x0)).set_q(30));
    assert_eq(|_|"", sum_x(x4), 285);;
    let (taken, rest) = x4.act_s(|h| (h.@n, h.set_n(0)));
    assert_eq(|_|"", taken, 20);;
    assert_eq(|_|"", sum_x(rest), 265);;
    let h_arr : H Array = H { d : [9], n : 1 };
    assert_eq(|_|"", h_arr.@d.@(0), 9);;
    let h_opt : H Option = H { d : Option::some(11), n : 2 };
    assert_eq(|_|"", h_opt.@d.as_some, 11);;
    pure()
);
    "##;
    test_source(&source, Configuration::develop_mode());
}

/// Updating and taking apart a field of a type that takes a type parameter and sits in a cycle
/// reaching a type of a higher-kinded parameter. Updating a field holds the rest of the value in the
/// type with that field punched out, which carries the type argument the value was made at, so the
/// punched form is laid out at that argument the way the type it is punched from is.
#[test]
pub fn test_field_update_on_a_parameterized_type_in_a_cycle_reaching_a_higher_kinded_type_variable()
{
    let source = r##"
module Main;

type [f : *->*] H f = unbox struct { d : f I64 };
type Y a = unbox struct { p : Array X, q : a };
type X = unbox struct { r : Y I64, s : H Array };

main : IO ();
main = (
    let y : Y I64 = Y { p : [], q : 7 };
    let y = y.mod_q(|v| v + 1);
    assert_eq(|_|"", y.@q, 8);;
    let t : (I64, Y I64) = y.act_p(|ps| (ps.@size, ps.push_back(X { r : y, s : H { d : [1] } })));
    assert_eq(|_|"", t.@0, 0);;
    assert_eq(|_|"", t.@1.@p.@(0).@s.@d.@size, 1);;
    let z : Y String = Y { p : [], q : "hi" };
    let z = z.mod_q(|s| s + "!");
    assert_eq(|_|"", z.@q, "hi!");;
    pure()
);
    "##;
    test_source(&source, Configuration::develop_mode());
}

/// `D` and `E` are one-field unboxed structs that name each other through the type argument of
/// `Phantom`, so each reaches itself in two steps and the compiler keeps both as structs.
/// Checks reading, updating and destructuring their fields once `Phantom` is unwrapped.
#[test]
pub fn test_two_newtypes_naming_each_other_through_a_phantom_type_argument() {
    let source = r##"
module Main;

type Phantom a = unbox struct { x : I64 };
type D = unbox struct { z : Phantom E };
type E = unbox struct { w : Phantom D };

main : IO ();
main = (
    let d = D { z : Phantom { x : 3 } };
    let e = E { w : Phantom { x : 5 } };
    assert_eq(|_|"", d.@z.@x + e.@w.@x, 8);;
    let d = d.mod_z(|p| Phantom { x : p.@x * 2 });
    let e = e.mod_w(|p| Phantom { x : p.@x * 2 });
    let D { z : dz } = d;
    let E { w : ew } = e;
    assert_eq(|_|"", dz.@x + ew.@x, 16);;
    pure()
);
    "##;
    test_source(&source, Configuration::develop_mode());
}

/// `C` is a one-field struct that the compiler keeps as a struct, and its field holds a
/// reference-counted `Array`. Checks every operation a program can perform on such a value:
/// reading, setting, updating and destructuring the field, its `Eq` and `ToString` instances,
/// holding it in an array, an unboxed struct, a boxed struct and a union, passing it to a
/// higher-order function, and sharing it between two bindings.
#[test]
pub fn test_kept_newtype_with_a_reference_counted_field_through_every_operation() {
    let source = r##"
module Main;

type Ph a = unbox struct { x : Array I64 };
type C = unbox struct { y : Ph C };

impl C : ToString {
    to_string = |c| "C(" + c.@y.@x.to_string + ")";
}

impl C : Eq {
    eq = |a, b| a.@y.@x == b.@y.@x;
}

type Holder = unbox struct { c : C, tag : I64 };
type BoxHolder = box struct { c : C };
type U = union { l : C, r : I64 };

apply : (C -> C) -> C -> C;
apply = |f, c| f(c);

main : IO ();
main = (
    let c = C { y : Ph { x : [1,2,3] } };
    assert_eq(|_|"", c.to_string, "C([1, 2, 3])");;
    let c2 = c.set_y(Ph { x : [4,5] });
    assert_eq(|_|"", c2.to_string, "C([4, 5])");;
    let c3 = c2.mod_y(|p| Ph { x : p.@x.push_back(6) });
    assert_eq(|_|"", c3.to_string, "C([4, 5, 6])");;
    let C { y : p } = c3;
    assert_eq(|_|"", p.@x, [4,5,6]);;
    let d = c3;
    assert_eq(|_|"", (c3 == d).to_string, "true");;
    let arr = [c, c2, c3];
    assert_eq(|_|"", arr.to_iter.map(to_string).join(","), "C([1, 2, 3]),C([4, 5]),C([4, 5, 6])");;
    let arr = arr.set(1, C { y : Ph { x : [9] } });
    assert_eq(|_|"", arr.@(1).to_string, "C([9])");;
    let h = Holder { c : c3, tag : 7 };
    assert_eq(|_|"", h.mod_c(|c| c.set_y(Ph { x : [0] })).@c.to_string, "C([0])");;
    let bh = BoxHolder { c : c3 };
    assert_eq(|_|"", bh.mod_c(|c| c.mod_y(|p| Ph { x : p.@x.push_back(100) })).@c.to_string, "C([4, 5, 6, 100])");;
    let u : U = U::l(c3);
    assert_eq(|_|"", u.as_l.to_string, "C([4, 5, 6])");;
    assert_eq(|_|"", apply(|c| c.set_y(Ph { x : [42] }), c3).to_string, "C([42])");;
    pure()
);
    "##;
    test_source(&source, Configuration::develop_mode());
}

/// Checks a one-field struct that the compiler keeps as a struct and whose field holds a
/// closure, the shape of `Std::DynIterator` written in the program: reading, updating, setting
/// and destructuring the field, and holding such values in an array.
#[test]
pub fn test_kept_newtype_with_a_closure_field() {
    let source = r##"
module Main;

type PhF a = unbox struct { f : I64 -> I64 };
type K = unbox struct { g : PhF K };

main : IO ();
main = (
    let k = K { g : PhF { f : |x| x + 1 } };
    assert_eq(|_|"", (k.@g.@f)(10), 11);;
    let k2 = k.mod_g(|p| PhF { f : |x| (p.@f)(x) * 2 });
    assert_eq(|_|"", (k2.@g.@f)(10), 22);;
    let k4 = k2.set_g(PhF { f : |x| x - 1 });
    assert_eq(|_|"", (k4.@g.@f)(10), 9);;
    let K { g : q } = k4;
    assert_eq(|_|"", (q.@f)(10), 9);;
    let arr = [k, k2, k4];
    assert_eq(|_|"", arr.to_iter.map(|k| (k.@g.@f)(1)).to_array, [2, 4, 0]);;
    pure()
);
    "##;
    test_source(&source, Configuration::develop_mode());
}

/// Checks the `next` field of `Std::DynIterator` through building, reading, setting, updating
/// and destructuring, holding iterators in an array, and sharing one between two bindings.
#[test]
pub fn test_dyn_iterator_through_every_field_operation() {
    let source = r##"
module Main;

main : IO ();
main = (
    let it = [1,2,3].to_iter.to_dyn;
    let n = it.@next;
    let it2 = DynIterator { next : n };
    let DynIterator { next : n2 } = it2;
    let it3 = it2.set_next(n2);
    let it4 = it3.mod_next(|f| f);
    assert_eq(|_|"", it4.to_array, [1,2,3]);;
    let arr = [[1,2].to_iter.to_dyn, [3,4].to_iter.to_dyn];
    assert_eq(|_|"", arr.@(0).to_array + arr.@(1).to_array, [1,2,3,4]);;
    let a = [5,6,7].to_iter.to_dyn;
    let b = a;
    assert_eq(|_|"", a.to_array + b.to_array, [5,6,7,5,6,7]);;
    pure()
);
    "##;
    test_source(&source, Configuration::develop_mode());
}

/// Checks reading and updating the field of one-field structs that the compiler keeps as
/// structs: one whose field holds a union (`Option (Array I64)`), one whose field holds a boxed
/// struct, and one held in an array inside another struct.
#[test]
pub fn test_kept_newtype_with_a_union_field_and_nested_kept_newtypes() {
    let source = r##"
module Main;

type Bx = box struct { value : I64 };

type PhU a = unbox struct { u : Option (Array I64) };
type V = unbox struct { m : PhU V };

type PhB a = unbox struct { b : Bx };
type W = unbox struct { n : PhB W };

type Inner = unbox struct { i : PhU Inner };
type Outer = unbox struct { o : Array Inner };

main : IO ();
main = (
    let v = V { m : PhU { u : Option::some([1,2]) } };
    assert_eq(|_|"", v.@m.@u.as_some, [1,2]);;
    let v = v.mod_m(|p| PhU { u : Option::none() });
    assert_eq(|_|"", v.@m.@u.is_none.to_string, "true");;
    let w = W { n : PhB { b : Bx { value : 5 } } };
    assert_eq(|_|"", w.@n.@b.@value, 5);;
    let w = w.mod_n(|p| PhB { b : Bx { value : p.@b.@value + 1 } });
    assert_eq(|_|"", w.@n.@b.@value, 6);;
    let inner = Inner { i : PhU { u : Option::some([3]) } };
    let outer = Outer { o : [inner] };
    assert_eq(|_|"", outer.@o.@(0).@i.@u.as_some, [3]);;
    let outer = outer.mod_o(|a| a.push_back(Inner { i : PhU { u : Option::none() } }));
    assert_eq(|_|"", outer.@o.@(1).@i.@u.is_none.to_string, "true");;
    pure()
);
    "##;
    test_source(&source, Configuration::develop_mode());
}

/// `It2 f g` has two higher-kinded parameters and names itself through both, so the compiler
/// keeps it as a struct. Checks reading, updating, setting and destructuring its field at `It2
/// Array Array` and at `It2 Array Option`.
#[test]
pub fn test_two_parameter_higher_kinded_kept_newtype() {
    let source = r##"
module Main;

type [f : *->*, g : *->*] It2 f g = unbox struct { n : f (g (It2 f g)) };

main : IO ();
main = (
    let x : It2 Array Array = It2 { n : [] };
    assert_eq(|_|"", x.@n.@size, 0);;
    let x = x.mod_n(|a| a.push_back([It2 { n : [] }]));
    assert_eq(|_|"", x.@n.@size, 1);;
    assert_eq(|_|"", x.@n.@(0).@size, 1);;
    let x = x.set_n([]);
    assert_eq(|_|"", x.@n.@size, 0);;
    let It2 { n : m } = x;
    assert_eq(|_|"", m.@size, 0);;
    let y : It2 Array Option = It2 { n : [Option::none()] };
    assert_eq(|_|"", y.@n.@(0).is_none.to_string, "true");;
    let y = y.mod_n(|a| a.push_back(Option::some(It2 { n : [] })));
    assert_eq(|_|"", y.@n.@size, 2);;
    pure()
);
    "##;
    test_source(&source, Configuration::develop_mode());
}

/// Checks that updating the field of a shared value of a one-field struct that the compiler
/// keeps as a struct leaves the other binding's value unchanged, for a value held by two
/// bindings and for one held in an array. A wrong uniqueness decision on such a type would
/// overwrite the shared value without any error. Also updates such a value in each of 100
/// `loop` iterations.
#[test]
pub fn test_a_shared_kept_newtype_is_copied_by_a_field_update() {
    let source = r##"
module Main;

type Ph a = unbox struct { x : Array I64 };
type C = unbox struct { y : Ph C };

main : IO ();
main = (
    let c = C { y : Ph { x : [1,2,3] } };
    let d = c;
    let e = c.mod_y(|p| Ph { x : p.@x.set(0, 99) });
    assert_eq(|_|"", (d.@y.@x.@(0), e.@y.@x.@(0)), (1, 99));;
    let arr = [c];
    let f = arr.@(0).mod_y(|p| Ph { x : p.@x.set(1, 55) });
    assert_eq(|_|"", (arr.@(0).@y.@x.@(1), f.@y.@x.@(1)), (2, 55));;
    let total = loop((0, C { y : Ph { x : [0] } }), |(i, c)|
        if i == 100 { break $ c.@y.@x.@(0) };
        continue $ (i + 1, c.mod_y(|p| Ph { x : p.@x.mod(0, |v| v + i) }))
    );
    assert_eq(|_|"", total, 4950);;
    pure()
);
    "##;
    test_source(&source, Configuration::develop_mode());
}

/// Checks `act_y` on a one-field struct that the compiler keeps as a struct, at three functors:
/// `Option`, which may discard the rest of the struct; a tuple, which carries it beside another
/// value; and `Identity`.
#[test]
pub fn test_kept_newtype_act_at_option_tuple_and_identity() {
    let source = r##"
module Main;

type Ph a = unbox struct { x : Array I64 };
type C = unbox struct { y : Ph C };

main : IO ();
main = (
    let c = C { y : Ph { x : [1,2,3] } };
    let o = c.act_y(|p| Option::some(Ph { x : p.@x.push_back(4) })).as_some;
    assert_eq(|_|"", o.@y.@x, [1,2,3,4]);;
    assert_eq(|_|"", c.act_y(|_| Option::none() : Option (Ph C)).is_none.to_string, "true");;
    let t : (I64, C) = c.act_y(|p| (p.@x.@size, Ph { x : p.@x.push_back(4) }));
    assert_eq(|_|"", t.@0, 3);;
    assert_eq(|_|"", t.@1.@y.@x, [1,2,3,4]);;
    let i : Identity C = c.act_y(|p| Identity { data : Ph { x : p.@x.push_back(9) } });
    assert_eq(|_|"", i.@data.@y.@x, [1,2,3,9]);;
    pure()
);
    "##;
    test_source(&source, Configuration::develop_mode());
}

/// Checks `act_next` on `Std::DynIterator`, whose one field is a closure, at the tuple and
/// `Identity` functors.
#[test]
pub fn test_dyn_iterator_act_at_the_tuple_and_identity_functors() {
    let source = r##"
module Main;

main : IO ();
main = (
    let it = [1,2,3].to_iter.to_dyn;
    let t : (I64, DynIterator I64) = it.act_next(|n| (7, n));
    assert_eq(|_|"", t.@0, 7);;
    assert_eq(|_|"", t.@1.to_array, [1,2,3]);;
    let i : Identity (DynIterator I64) = it.act_next(|n| Identity { data : n });
    assert_eq(|_|"", i.@data.to_array, [1,2,3]);;
    pure()
);
    "##;
    test_source(&source, Configuration::develop_mode());
}

/// `T` has two fields, and the type of one of them, `Phantom T`, names `T` itself. Checks
/// updating, setting and destructuring both fields of such a struct.
#[test]
pub fn test_field_operations_on_a_two_field_struct_naming_itself() {
    let source = r##"
module Main;

type Phantom a = unbox struct { x : I64 };
type T = unbox struct { a : Phantom T, b : Array I64 };

main : IO ();
main = (
    let t = T { a : Phantom { x : 1 }, b : [10, 20] };
    let t = t.mod_a(|p| Phantom { x : p.@x + 1 });
    let t = t.mod_b(|v| v.push_back(30));
    let t = t.set_b(t.@b.push_back(40));
    let T { a : pa, b : pb } = t;
    assert_eq(|_|"", pa.@x, 2);;
    assert_eq(|_|"", pb, [10, 20, 30, 40]);;
    pure()
);
    "##;
    test_source(&source, Configuration::develop_mode());
}

/// `G` is a one-field unboxed struct whose field type `Array G` names `G`, so the compiler
/// keeps it as a struct although its field is a single pointer. Checks building nested values
/// of it and updating, setting and destructuring its field.
#[test]
pub fn test_newtype_naming_itself_through_an_array() {
    let source = r##"
module Main;

type G = unbox struct { g : Array G };

main : IO ();
main = (
    let x = G { g : [] };
    let y = G { g : [x, x] };
    let y = y.mod_g(|a| a.push_back(x));
    let y = y.set_g(y.@g.push_back(x));
    let G { g : a } = y;
    assert_eq(|_|"", a.@size, 4);;
    pure()
);
    "##;
    test_source(&source, Configuration::develop_mode());
}

/// `Cell f` is a one-field struct over a higher-kinded parameter that names itself, and the
/// program reaches `Cell Array` with its field punched out (in `mod_v`) before it reaches the
/// whole `Cell Array`. Checks that the copy made for the punched form pairs with the copy made
/// for the struct.
#[test]
pub fn test_higher_kinded_newtype_punched_before_its_whole_form() {
    let source = r##"
module Main;

type [f : *->*] Cell f = unbox struct { v : f (Cell f) };

update : Cell Array -> Cell Array;
update = |c| c.mod_v(|a| a.push_back(Cell { v : [] }));

main : IO ();
main = (
    let c = Cell { v : [] } : Cell Array;
    let c = update(c);
    let c = update(c);
    assert_eq(|_|"", c.@v.@size, 2);;
    pure()
);
    "##;
    test_source(&source, Configuration::develop_mode());
}

/// Checks the `Std` operations on `DynIterator` (`to_array`, `advance`, `map`, `bind`, `+` and
/// `DynIterator::empty`) on an iterator whose field `mod_next` has taken apart and put back
/// together. The compiler keeps `DynIterator` as a struct because its field type names
/// `DynIterator` itself.
#[test]
pub fn test_dyn_iterator_through_the_std_operations_on_it() {
    let source = r##"
module Main;

main : IO ();
main = (
    let it = Iterator::range(0, 5).to_dyn;
    assert_eq(|_|"", it.to_array, [0,1,2,3,4]);;
    let it = it.mod_next(|n| n);
    assert_eq(|_|"", it.advance.as_some.@1, 0);;
    let it2 = it.map(|x| x * 2) : DynIterator I64;
    assert_eq(|_|"", it2.to_array, [0,2,4,6,8]);;
    let it3 = it.bind(|x| [x, x].to_iter.to_dyn) : DynIterator I64;
    assert_eq(|_|"", it3.to_array, [0,0,1,1,2,2,3,3,4,4]);;
    assert_eq(|_|"", (it + it).to_array.@size, 10);;
    assert_eq(|_|"", (DynIterator::empty : DynIterator I64).to_array, []);;
    pure()
);
    "##;
    test_source(&source, Configuration::develop_mode());
}

/// `It f` is a one-field struct over a higher-kinded parameter that names itself, so the
/// compiler keeps it as a struct. Checks it at `It Array` and at `It DynIterator`, where the
/// argument is `Std`'s `DynIterator`, which the compiler also keeps as a struct.
#[test]
pub fn test_higher_kinded_kept_newtype_at_a_std_kept_newtype_argument() {
    let source = r##"
module Main;

type [f : *->*] It f = unbox struct { next : f (It f) };

main : IO ();
main = (
    let ia : It Array = It { next : [] };
    let ia = ia.mod_next(|n| n.push_back(It { next : [] }));
    assert_eq(|_|"", ia.@next.@size, 1);;
    let iw : It DynIterator = It { next : DynIterator::empty };
    assert_eq(|_|"", iw.@next.to_array.@size, 0);;
    let iw = iw.mod_next(|n| [It { next : DynIterator::empty }].to_iter.to_dyn);
    assert_eq(|_|"", iw.@next.to_array.@size, 1);;
    pure()
);
    "##;
    test_source(&source, Configuration::develop_mode());
}

/// Folds ten million steps in a user-defined state monad over a twelve-word state. Its `run`
/// takes thirteen scalars and returns fourteen, so the recursion runs in constant stack only
/// when both parts of the tail-call ABI hold: the wide result goes through an out-pointer, and
/// the calling convention lets the tail call overwrite the arguments that do not fit in
/// registers.
#[test]
pub fn test_regression_issue_63() {
    let source = r##"
module Main;

type State s a = unbox struct { run : s -> (s, a) };

impl State s : Monad {
    bind = |f, x| State { run : |state| (
        let (state, r) = (x.@run)(state);
        (f(r).@run)(state)
    )};
    pure = |v| State { run : |state| (state, v) };
}

eval_state : s -> State s a -> a;
eval_state = |s, ma| let (s, a) = (ma.@run)(s); a;

type LargeState = (U64, U64, U64, U64, U64, U64, U64, U64, U64, U64, U64, U64);

init : LargeState = (0_U64, 0_U64, 0_U64, 0_U64, 0_U64, 0_U64, 0_U64, 0_U64, 0_U64, 0_U64, 0_U64, 0_U64);

type MyStateM = State LargeState;

main : IO ();
main = (
    eval range(0, 10000000).fold_m(false, |_, x| x.pure : MyStateM Bool).eval_state(init);
    pure()
);
    "##;
    test_source(&source, Configuration::develop_mode());
}

/// Checks memory management of the code generated for `eval` inside a global value's
/// definition, on an unboxed value and on a boxed array that the definition then returns.
#[test]
pub fn test_eval_0() {
    let source = r##"
module Main;

create_array : Array I64 = (
    let arr = [1,2,3,4,5];
    eval debug_println(arr.to_string); // eval unboxed value
    eval arr; // eval boxed value
    arr
);

main : IO () = (
    let sum = range(0, 100).fold(0, |_, sum| 
        let arr = create_array;
        sum + arr.@size
    );
    assert_eq(|_|"", sum, 5*100);;

    pure()
);
    "##;
    test_source(&source, Configuration::develop_mode());
}

/// Checks that reading the closure field of a struct and then updating its array field with
/// `mod_arr` leaves the array unique, so `push_back` updates it in place.
#[test]
pub fn test_regression_issue_66() {
    let source = MAIN_MODULE_WITH_ARRAY_ASSERT_UNIQUE.to_string()
        + r##"

type Obj = unbox struct {
    arr: Array I64,
    f: I64 -> I64,
};
execute: Obj -> Obj = |obj| (
    let f = obj.@f;
    obj.mod_arr(|arr|
        arr.assert_unique(|_| "arr")
        .push_back(f(4))
    )
);
main: IO () = (
    // An array literal of numbers is a constant the whole program shares, so the array is built at run time.
    let obj: Obj = Obj { arr: Array::from_map(3, |i| i + 1), f: add(10) };
    let obj = obj.execute;
    println(obj.@arr.to_string)
);
    "##;
    test_source(&source, Configuration::develop_mode());
}

/// Checks that reading an element out of a struct's array and keeping the value leaves no
/// reference to the array: the array is still unique when the same function then updates it
/// with `mod_arr`.
#[test]
pub fn test_regression_issue_67() {
    let source = MAIN_MODULE_WITH_ARRAY_ASSERT_UNIQUE.to_string()
        + r##"

type Obj = unbox struct {
    arr: Array I64,
};

execute: I64 -> Obj -> (Obj, I64) = |i, obj| (
    let val = obj.@arr.@(i);
    let obj2 = obj.mod_arr(|arr|
        arr.assert_unique(|_| "arr")
    );
    (obj2, val)
);

main: IO () = (
    let obj = Obj { arr: Array::from_map(1, |_| 42) };
    let (obj, val) = obj.execute(0);
    println(val.to_string)
);
    "##;
    test_source(&source, Configuration::develop_mode());
}

/// Checks that reading an element out of a struct's array leaves no reference to the array,
/// whatever kind of expression later uses the read value. Each function puts that use in a
/// different expression form (a tuple, an `if` branch, a struct literal, a `match` arm, a
/// lambda, a call of a global function), and the form decides whether the read may be moved to
/// the use.
#[test]
pub fn test_read_before_modify_keeps_the_array_unique() {
    let source = MAIN_MODULE_WITH_ARRAY_ASSERT_UNIQUE.to_string()
        + r##"

type Bx = unbox struct {
    arr: Array I64,
    tag: I64,
};

// The read value is returned in a tuple built after the modification.
via_tuple : I64 -> Bx -> (Bx, I64) = |i, b| (
    let v = b.@arr.@(i);
    let b = b.mod_arr(|a| a.assert_unique(|_| "via_tuple"));
    (b, v)
);

// The read value is used in one branch of an `if`.
via_branch : I64 -> Bx -> (Bx, I64) = |i, b| (
    let v = b.@arr.@(i);
    let b = b.mod_arr(|a| a.assert_unique(|_| "via_branch"));
    if i == 0 { (b, v) } else { (b, 0) }
);

// The read value becomes a field of a struct literal whose other field mentions no local name.
via_struct_field : I64 -> Bx -> (Bx, I64) = |i, b| (
    let v = b.@arr.@(i);
    let b = b.mod_arr(|a| a.assert_unique(|_| "via_struct_field"));
    let out = Bx { arr: Array::empty(0), tag: v };
    (b, out.@tag)
);

// The read value is used in a `match` arm.
via_match : I64 -> Bx -> (Bx, I64) = |i, b| (
    let v = b.@arr.@(i);
    let b = b.mod_arr(|a| a.assert_unique(|_| "via_match"));
    let o : Option I64 = some(v);
    match o {
        some(x) => (b, x),
        none(_) => (b, -1)
    }
);

// The read value is captured by a lambda that is applied afterwards.
via_lambda : I64 -> Bx -> (Bx, I64) = |i, b| (
    let v = b.@arr.@(i);
    let b = b.mod_arr(|a| a.assert_unique(|_| "via_lambda"));
    let f = |k| k + v;
    (b, f(1))
);

// The read value is the argument of a global function whose other argument is a literal.
via_global_call : I64 -> Bx -> (Bx, I64) = |i, b| (
    let v = b.@arr.@(i);
    let b = b.mod_arr(|a| a.assert_unique(|_| "via_global_call"));
    (b, max(1, v))
);

main : IO () = (
    let mk = |_| Bx { arr: Array::fill(4, 7), tag: 0 };
    let (b0, v0) = mk(()).via_tuple(1);
    let (b1, v1) = mk(()).via_branch(0);
    let (b2, v2) = mk(()).via_struct_field(2);
    let (b3, v3) = mk(()).via_match(3);
    let (b4, v4) = mk(()).via_lambda(0);
    let (b5, v5) = mk(()).via_global_call(1);
    eval b0;
    eval b1;
    eval b2;
    eval b3;
    eval b4;
    eval b5;
    assert_eq(|_|"via_tuple", v0, 7);;
    assert_eq(|_|"via_branch", v1, 7);;
    assert_eq(|_|"via_struct_field", v2, 7);;
    assert_eq(|_|"via_match", v3, 7);;
    assert_eq(|_|"via_lambda", v4, 8);;
    assert_eq(|_|"via_global_call", v5, 7);;
    pure()
);
    "##;
    test_source(&source, Configuration::develop_mode());
}

/// Checks `pure` and `bind` of `Identity`, a chain of `bind` calls, and the left and right
/// identity laws.
#[test]
pub fn test_identity_monad() {
    let source = r#"
    module Main;
    
    main : IO ();
    main = (
        // Test pure
        let id_val = pure(42);
        assert_eq(|_|"pure", id_val.@data, 42);;
        
        // Test bind with a simple function
        let id_result = id_val.bind(|x| pure(x + 10));
        assert_eq(|_|"bind", id_result.@data, 52);;
        
        // Test bind chaining
        let id_chain = pure(5)
            .bind(|x| pure(x * 2))
            .bind(|x| pure(x + 3))
            .bind(|x| pure(x * x));
        assert_eq(|_|"bind chain", id_chain.@data, 169);;
        
        // Test monad laws
        // Left identity: pure(a).bind(f) == f(a)
        let left_identity_lhs = pure(10).bind(|x| pure(x + 5));
        let left_identity_rhs = pure(10 + 5);
        assert_eq(|_|"left identity", left_identity_lhs.@data, left_identity_rhs.@data);;
        
        // Right identity: m.bind(pure) == m
        let right_identity_m = pure(20);
        let right_identity_result = right_identity_m.bind(pure);
        assert_eq(|_|"right identity", right_identity_result.@data, 20);;
        
        pure()
    );
    "#;
    test_source(source, Configuration::develop_mode());
}

/// Checks that global values defined by themselves (`x = x`) or by each other (`y = z`, `z =
/// y`) compile when `main` does not use them.
#[test]
pub fn test_recursive_reference() {
    let source = r#"
    module Main;

    x : I64;
    x = x;

    y : I64;
    y = z;

    z : I64;
    z = y;
    
    main : IO ();
    main = (
        pure()
    );
    "#;
    test_source(source, Configuration::develop_mode());
}

/// Checks that implementing a trait that is not declared anywhere is rejected with "Unknown
/// trait name `MyFunctor`."
#[test]
pub fn test_impl_undefined_trait() {
    let source = r#"
module Main;

type MyType a = struct {};

impl MyType : MyFunctor {
    mymap = |f, x| MyType{};
}

main : IO () = (
    eval (MyType{} : MyType I64).mymap(u64);
    pure()
);
    "#;
    test_source_fail(
        source,
        Configuration::develop_mode(),
        "Unknown trait name `MyFunctor`.",
    );
}

/// Checks that two implementations whose heads `(Array a, b)` and `(a, Array b)` both match a
/// pair of arrays are rejected as overlapping.
#[test]
pub fn test_regression_issue_69() {
    let source = r#"
module Main;

trait a: GetInt {
    get_int: a -> I64;
}

impl I64: GetInt {
    get_int = |a| a;
}

impl [a: GetInt] Array a: GetInt {
    get_int = |arr| arr.@(0).get_int;
}

impl [a: GetInt] (Array a, b): GetInt {
    get_int = |(a, b)| a.get_int;
}

impl [b: GetInt] (a, Array b): GetInt {
    get_int = |(a, b)| b.get_int;
}

main: IO ();
main = (
    println(("a", [2]).get_int.to_string);;    // impl (a, Array b) is used (OK)
    println(([1], "b").get_int.to_string);;    // impl (Array a, b) is used (OK)
    println(([1], [2]).get_int.to_string);;    // impl (Array a, b) is used (why?)
    // If two or more implementations are matched, the first implementation is used?
    pure()
);
    "#;
    test_source_fail(
        source,
        Configuration::develop_mode(),
        "Two trait implementations for `Main::GetInt` are overlapping.",
    );
}

/// Checks reading and writing the bytes of a `String` through the index syntax `s[i]` with
/// `iget` and `iset`, in a fold over every byte position. The result is printed and not
/// compared.
#[test]
pub fn test_string_at_and_index() {
    let source = r#"
module Main;

main: IO ();
main = (
    let s = "Hello, World!";
    let s = range(0, s.@size).fold(s, |i, s|
        let j = (i - 1 + s.@size) % s.@size;
        s[i].iset(s[j].iget)
    );
    s.println;;
    pure()
);
    "#;
    test_source(source, Configuration::develop_mode());
}

/// Checks trait resolution through nested type aliases: the `ToTypeName` instance of `Tuple3 a
/// b c` builds `zero : TypeList3 a b c`, which needs the `Zero` and `ToTypeName` instances of
/// `TCons` through three levels of aliases, and prints "I64:I32:I16:TNil".
#[test]
pub fn test_regression_issue_71() {
    let source = r#"
module Main;

trait a: ToTypeName {
    to_typename: a -> String;
}

impl I64: ToTypeName { to_typename: I64 -> String = |_| "I64"; }
impl I32: ToTypeName { to_typename: I32 -> String = |_| "I32"; }
impl I16: ToTypeName { to_typename: I16 -> String = |_| "I16"; }

type TNil = unbox struct {};
impl TNil: Zero { zero = TNil {}; }
impl TNil: ToTypeName { to_typename: TNil -> String = |_| "TNil"; }

type TCons a b = unbox struct { a:a, b:b };
impl [a: Zero, b: Zero] TCons a b: Zero { zero = TCons { a:zero, b: zero }; }
impl [a: ToTypeName, b: ToTypeName] TCons a b: ToTypeName { 
    to_typename: TCons a b -> String = |c| c.@a.to_typename + ":" + c.@b.to_typename; 
}

type TypeList0 = TNil;
type TypeList1 a = TCons a TypeList0;
type TypeList2 a b = TCons a (TypeList1 b);
type TypeList3 a b c = TCons a (TypeList2 b c);

impl [a: ToTypeName, b: ToTypeName, c: ToTypeName,
      a: Zero, b: Zero, c: Zero] Tuple3 a b c: ToTypeName { 
    to_typename: Tuple3 a b c -> String = |_| (zero: TypeList3 a b c).to_typename;
}

main: IO ();
main = (
    assert_eq(|_|"", (1_I64, 1_I32, 1_I16).to_typename, "I64:I32:I16:TNil")
);
    "#;
    test_source(source, Configuration::develop_mode());
}

/// Checks that a struct definition that lists the same type variable twice (`type A a a`) is
/// rejected.
#[test]
pub fn test_duplicated_type_var_in_type_defn() {
    let source = r#"
module Main;

type A a a = struct { x : a, y : a };

main: IO ();
main = (
    pure()
);
    "#;
    test_source_fail(
        source,
        Configuration::develop_mode(),
        "Type variable `a` is duplicated in the definition of type `Main::A`.",
    );
}

/// Checks that a type alias definition that lists the same type variable twice (`type Func a
/// a`) is rejected.
#[test]
pub fn test_duplicated_type_var_in_type_alias_defn() {
    let source = r#"
module Main;

type Func a a = a -> a;

main: IO ();
main = (
    pure()
);
    "#;
    test_source_fail(
        source,
        Configuration::develop_mode(),
        "Type variable `a` is duplicated in the definition of type `Main::Func`.",
    );
}

/// Checks a struct whose field type is `ReaderT e IO a`, where `ReaderT` is a struct with no
/// fields over a higher-kinded parameter `m`, by building a value of it and evaluating it.
#[test]
pub fn test_regression_72() {
    let source = r#"
module Main;

type [m: *->*] ReaderT e m a = struct {};

type Obj e a = struct {
    data: ReaderT e IO a 
};

main: IO () = (
    let obj: Obj I64 I64 = Obj { data: ReaderT {} };
    eval obj;
    pure()
);
    "#;
    test_source(source, Configuration::develop_mode());
}

/// Checks that unboxed struct arguments survive being passed as their leaf scalars. A zero-leaf
/// `()` argument before a capture must leave the capture read at the right offset; a wrong
/// offset would return a wrong captured value without any error. The zero-field state of
/// `Iterator::empty` must fold correctly. A nested unboxed struct must come out unchanged after
/// being split at the call and rebuilt at the function entry.
#[test]
pub fn test_unbox_struct_arg_abi() {
    let source = r#"
        module Main;

        type Nested = unbox struct { outer : (I64, I64), inner : I64 };

        bump : Nested -> Nested;
        bump = |n| (
            let (o0, o1) = n.@outer;
            Nested { outer : (o0 + 1, o1), inner : n.@inner + 10 }
        );

        main : IO ();
        main = (
            let captured = 42;
            let thunk : () -> I64 = |_| captured;
            assert_eq(|_|"zero-leaf arg preceding capture", thunk(), 42);;

            let empty_sum = Iterator::empty.fold(7, |x, acc| acc + x);
            assert_eq(|_|"empty-struct iterator state", empty_sum, 7);;

            let n = Nested { outer : (1, 2), inner : 3 };
            let m = bump(n);
            let (m0, m1) = m.@outer;
            assert_eq(|_|"nested struct round trip", m0 + m1 * 10 + m.@inner, 35);;

            pure()
        );
    "#;
    test_source(source, Configuration::develop_mode());
}

/// Checks that `build_scalar_phi` passes values through a merge block unchanged. It carries an
/// unboxed struct value as one scalar phi per leaf field and rebuilds the value at the merge
/// block; a non-tail `match`, a union field modifier and a diverging arm all merge their
/// results this way.
///
/// The cases are a nested tuple (leaf order), a union arm that returns a struct holding an
/// `Array`, a union `mod_p` that either matches the tag or passes the value through, an arm
/// that diverges with `undefined`, a struct whose `Bool` field sits between two `I64` fields
/// (the zero-sized payload leaf of `Bool` is dropped, so a miscount would scramble the
/// neighbors), and a `()` value, whose whole type is zero-sized.
#[test]
pub fn test_scalar_phi_value_roundtrip() {
    let source = r#"
        module Main;

        type Wrap = unbox struct { arr : Array I64, tag : I64 };
        type U = union { w : Wrap, other : I64 };
        type C = union { p : (I64, I64), q : I64 };

        nested : Option I64 -> ((I64, I64), (I64, I64));
        nested = |x| match x {
            some(v) => ((v, v + 1), (v + 2, v + 3)),
            none(_) => ((100, 200), (300, 400))
        };

        wrap : U -> Wrap;
        wrap = |u| match u {
            w(x) => x,
            other(n) => Wrap { arr : Array::fill(n, n * 2), tag : 0 - n }
        };

        pick : Option I64 -> (I64, I64);
        pick = |x| match x {
            some(v) => (v, v * 2),
            none(_) => undefined("unreachable at runtime")
        };

        type Mixed = unbox struct { lo : I64, flag : Bool, hi : I64 };

        mixed : U -> Mixed;
        mixed = |u| match u {
            w(_) => Mixed { lo : 11, flag : true, hi : 22 },
            other(n) => Mixed { lo : 0 - n, flag : false, hi : n + 5 }
        };

        unit_of : U -> ();
        unit_of = |u| match u {
            w(_) => (),
            other(_) => ()
        };

        main : IO ();
        main = (
            let ((a, b), (c, d)) = nested(Option::some(7));
            assert_eq(|_|"nested some", [a, b, c, d], [7, 8, 9, 10]);;
            let ((e, f), (g, h)) = nested(Option::none());
            assert_eq(|_|"nested none", [e, f, g, h], [100, 200, 300, 400]);;

            let a = wrap(U::w(Wrap { arr : Array::fill(3, 7), tag : 100 }));
            assert_eq(|_|"wrap w", [a.@arr.@size, a.@arr.@(0), a.@tag], [3, 7, 100]);;
            let b = wrap(U::other(5));
            assert_eq(|_|"wrap other", [b.@arr.@size, b.@arr.@(0), b.@tag], [5, 10, -5]);;

            let c1 = C::p((10, 20)).mod_p(|t| (t.@0 + 1, t.@1 + 2));
            let r1 = match c1 { p(t) => t.@0 * 1000 + t.@1, q(n) => 0 - n };
            assert_eq(|_|"union_mod match", r1, 11022);;
            let c2 = C::q(99).mod_p(|t| (t.@0 + 1, t.@1 + 2));
            let r2 = match c2 { p(_) => -1, q(n) => n };
            assert_eq(|_|"union_mod passthrough", r2, 99);;

            let (pa, pb) = pick(Option::some(21));
            assert_eq(|_|"diverging arm taken", pa + pb, 63);;

            let m0 = mixed(U::other(5));
            assert_eq(|_|"mixed other fields", [m0.@lo, m0.@hi], [-5, 10]);;
            assert_eq(|_|"mixed other flag", m0.@flag, false);;
            let m1 = mixed(U::w(Wrap { arr : Array::fill(1, 0), tag : 0 }));
            assert_eq(|_|"mixed w fields", [m1.@lo, m1.@hi], [11, 22]);;
            assert_eq(|_|"mixed w flag", m1.@flag, true);;
            eval unit_of(U::other(9));
            eval unit_of(U::w(Wrap { arr : Array::fill(1, 0), tag : 0 }));

            pure()
        );
    "#;
    test_source(source, Configuration::develop_mode());
}

/// Checks that merging an empty-payload union value through `build_scalar_phi` yields no phi of
/// its zero-sized payload; `Bool` is `{ i8 tag, [0 x i8] payload }`. LLVM's AArch64 GlobalISel,
/// the `-O0` default on Apple Silicon, crashes on a phi of a zero-sized aggregate, a crash
/// invisible on an x86_64 host and at `-O max`. The test emits the unoptimized IR and asserts
/// that it has no such phi.
#[test]
pub fn test_empty_union_emits_no_zero_sized_phi() {
    let source = r#"
        module Main;
        main : IO ();
        main = (
            // `||` materializes a `Bool`, whose arm values merge through `build_scalar_phi`.
            let b = (1 == 1) || (1 == 2);
            eval b;
            pure()
        );
    "#;
    let work_dir = PathBuf::from(format!(
        "{}/{}",
        COMPILER_TEST_WORKING_PATH,
        function_name!()
    ));
    let _ = fs::remove_dir_all(&work_dir);
    fs::create_dir_all(&work_dir).unwrap();
    File::create(work_dir.join("main.fix"))
        .unwrap()
        .write_all(source.as_bytes())
        .unwrap();

    let output = fix_command()
        .args([
            "build",
            "-O",
            "none",
            "--emit-llvm",
            "--file",
            "main.fix",
            "--output",
            "prog",
        ])
        .current_dir(&work_dir)
        .output()
        .unwrap();
    assert_eq!(
        output.status.code(),
        Some(0),
        "`fix build --emit-llvm` failed:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );

    // build_scalar_phi runs during code generation, so a zero-sized phi would stand in the
    // unoptimized module.
    let ir = emitted_llvm_ir(&work_dir, EmittedIr::BeforeOptimization);
    assert!(
        !ir.contains("phi [0 x"),
        "emitted IR contains a zero-sized-aggregate phi (crashes AArch64 GlobalISel):\n{}",
        ir
    );
}

/// A program whose types are pinned only by annotations selects the same trait instances and
/// computes the same values once instantiation has removed the annotations.
#[test]
fn test_annotation_stripping_is_value_neutral() {
    let source = r#"
        module Main;

        trait a : Deflt { deflt : a; }
        impl I64 : Deflt { deflt = -7; }
        impl Bool : Deflt { deflt = true; }

        main : IO ();
        main = (
            let di : I64 = deflt;
            let db : Bool = deflt;
            let sum : I64 = (deflt : I64) + ((deflt : I64) : I64) + 100;
            let e : Array I64 = Array::empty(0);
            let e2 = e.push_back(5).push_back(6);
            assert_eq(|_|"di", di, -7);;
            assert_eq(|_|"db", db, true);;
            assert_eq(|_|"sum", sum, 86);;
            assert_eq(|_|"efold", e2.to_iter.fold(0, Add::add), 11);;
            pure()
        );
    "#;
    test_source(source, Configuration::develop_mode());
}

/// Type annotations on variables nested inside tuple, struct and union patterns — of a `let`, a
/// `match` arm and a lambda's parameter — are removed with the rest, and the program computes the
/// values the patterns bind.
#[test]
fn test_annotations_nested_in_patterns_are_removed() {
    let source = r#"
        module Main;

        type Pair = struct { fst : I64, snd : Bool };

        main : IO ();
        main = (
            let (a : I64, (b : Bool, c : String)) = (1, (true, "x"));
            let Pair { fst : f : I64, snd : s : Bool } = Pair { fst : 2, snd : false };
            let m = match Option::some((3, 4)) {
                some((x : I64, y : I64)) => x + y,
                none(_) => 0
            };
            let mul = |(p : I64, q : I64)| p * q;
            assert_eq(|_|"tuple", (a, b, c), (1, true, "x"));;
            assert_eq(|_|"struct", (f, s), (2, false));;
            assert_eq(|_|"union of a tuple", m, 7);;
            assert_eq(|_|"lambda", mul((6, 7)), 42);;
            pure()
        );
    "#;
    test_source(source, Configuration::develop_mode());
}

/// Checks reading global values across compilation units. The unit that defines a global builds
/// its accessor from the type of the initializer, and a unit that reads the global builds the
/// declaration from the type recorded for the program's globals. `cu_size = 1` puts each symbol
/// in its own unit, so every read crosses a unit boundary.
///
/// The globals are a zero-sized one, whose accessor returns no value, a boxed one, an unboxed
/// one of several leaves, an array, one whose initializer reads other globals, a function
/// referred to by name, and one read inside a lifted lambda.
#[test]
fn test_global_accessors_across_compilation_units() {
    let source = r#"
    module Main;

    nothing : ();
    nothing = ();

    name : String;
    name = "fixlang";

    triple : (I64, F64, U8);
    triple = (7, 2.5, 9_U8);

    squares : Array I64;
    squares = Array::from_map(5, |i| i * i);

    digest : I64;
    digest = triple.@0 + squares.@(4) + name.@size;

    twice : I64 -> I64;
    twice = |n| n * 2;

    shift_all : Array I64 -> Array I64;
    shift_all = |xs| xs.to_iter.map(|x| twice(x) + triple.@0).to_array;

    main : IO ();
    main = (
        eval nothing;
        assert_eq(|_|"name", name, "fixlang");;
        assert_eq(|_|"triple", triple.@0 + (triple.@1 * 2.0).to_I64 + triple.@2.to_I64, 7 + 5 + 9);;
        assert_eq(|_|"digest", digest, 7 + 16 + 7);;
        assert_eq(|_|"twice", twice(21), 42);;
        let ys = shift_all(squares);
        assert_eq(|_|"read from a closure", ys.to_iter.fold(0, Add::add), (0 + 1 + 4 + 9 + 16) * 2 + 7 * 5);;
        pure()
    );
    "#;
    let mut config = Configuration::develop_mode();
    config.cu_size = 1;
    test_source(source, config);
}

/// Checks a method of a higher-kinded trait whose instance only the result type determines: the
/// type annotation at each use site selects a different instance for the same call `build(n)`.
#[test]
pub fn test_higher_kinded_instance_selected_by_annotation() {
    let source = r##"
    module Main;

    trait [f : * -> *] f : Container {
        cmap : (a -> b) -> f a -> f b;
        cone : a -> f a;
    }

    impl Array : Container {
        cmap = |g, xs| xs.to_iter.map(g).to_array;
        cone = |x| [x];
    }

    impl Option : Container {
        cmap = |g, x| x.map(g);
        cone = |x| Option::some(x);
    }

    build : [c : Container] I64 -> c I64;
    build = |n| Container::cone(n);

    main : IO ();
    main = (
        let a = (build(3) : Array I64);
        let o = (build(4) : Option I64);
        assert_eq(|_|"", a.@(0), 3);;
        assert_eq(|_|"", o.as_some, 4);;
        assert_eq(|_|"", a.cmap(|x| x + 1).@(0), 4);;
        assert_eq(|_|"", o.cmap(|x| x + 1).as_some, 5);;
        pure()
    );
    "##;
    test_source(&source, Configuration::develop_mode());
}

/// Verifies that a type alias declaring one type variable twice is reported at its own definition
/// even where the alias is applied, since expanding an alias at its use runs before the check that
/// rejects the definition.
#[test]
pub fn test_duplicated_type_var_in_used_type_alias() {
    let source = r#"
module Main;

type Al a a = a;

type S = unbox struct { x : Al I64 I64 };

main : IO ();
main = (
    pure()
);
    "#;
    test_source_fail(
        source,
        Configuration::develop_mode(),
        "Type variable `a` is duplicated in the definition of type `Main::Al`.",
    );
}

/// Verifies that the type an associated type is implemented for may be written as a type alias
/// standing for the implementation's head: the two are compared after both have been expanded.
#[test]
pub fn test_assoc_type_impl_head_written_as_type_alias() {
    let source = r#"
module Main;

trait a : Cont {
    type Itm a;
    get : a -> Itm a;
}

type T = unbox struct { x : I64 };
type Al = T;

impl T : Cont {
    type Itm Al = I64;
    get = |t| t.@x;
}

main : IO ();
main = (
    assert_eq(|_|"", T { x : 3 }.get, 3);;
    pure()
);
    "#;
    test_source(source, Configuration::develop_mode());
}

/// Verifies that a trait may be implemented for a type written as a type alias, with the
/// associated type line naming the type the alias stands for.
#[test]
pub fn test_trait_impl_head_written_as_type_alias() {
    let source = r#"
module Main;

trait a : Cont {
    type Itm a;
    get : a -> Itm a;
}

type T = unbox struct { x : I64 };
type Al = T;

impl Al : Cont {
    type Itm T = I64;
    get = |t| t.@x;
}

main : IO ();
main = (
    assert_eq(|_|"", T { x : 5 }.get, 5);;
    pure()
);
    "#;
    test_source(source, Configuration::develop_mode());
}

/// A write to the bytes of a global string leaves the global's own bytes alone.
///
/// The body of `greeting` is built once and the global holds it, so `get_bytes` hands the same
/// array to every reader and a write to it clones. The test reads both bytes, so a wrong answer
/// fails it as loudly as a write that never landed.
///
/// What it refuses is a write through one reader of a global reaching another reader of it.
#[test]
pub fn test_a_write_to_the_bytes_of_a_global_string_leaves_the_global_alone() {
    let source = r#"
            module Main;

            greeting : String;
            greeting = "hello";

            main : IO ();
            main = (
                let edited = greeting.get_bytes.set(0, 'H');
                assert_eq(|_|"fail: the write did not land", edited.@(0), 'H');;
                assert_eq(|_|"fail: the global's own bytes were overwritten", greeting.get_bytes.@(0), 'h');;
                pure()
            );
        "#;
    test_source(&source, Configuration::develop_mode());
}

/// Checks that a global function whose body is one builtin operation, named through an alias as the
/// payload of a union, and a literal global read through an alias as both operands of one
/// operation, compute what the program says.
#[test]
pub fn test_a_global_builtin_function_named_through_an_alias_as_an_operand() {
    let source = r#"
            module Main;

            type U = union { a : I64 -> I64, b : I64 -> I64 -> I64 };

            negate_it : I64 -> I64;
            negate_it = |x| -x;

            negate_alias : I64 -> I64;
            negate_alias = negate_it;

            plus : I64 -> I64 -> I64;
            plus = Std::Add::add;

            plus_alias : I64 -> I64 -> I64;
            plus_alias = plus;

            three : I64;
            three = 3;

            three_alias : I64;
            three_alias = three;

            u : U;
            u = U::a(negate_alias);

            w : U;
            w = U::b(plus_alias);

            apply_u : U -> I64 -> I64;
            apply_u = |u, i| if u.is_a { (u.as_a)(i) } else { (u.as_b)(i, three_alias) };

            main : IO ();
            main = (
                let v = U::a(negate_alias);
                let x = U::b(plus_alias);
                let acc = range(0, 1000).fold(0, |i, acc|
                    acc + apply_u(u, i) + apply_u(w, i) + apply_u(v, i) * three_alias + apply_u(x, i)
                        + (three_alias - 1) * three_alias
                );
                assert_eq(|_|"fail: the sum", acc, -987000);;
                pure()
            );
        "#;
    test_source(&source, Configuration::develop_mode());
}

/// `main` has type `IO ()`. A `main` declared at another type, or at a type more general than
/// `IO ()`, is rejected.
#[test]
pub fn test_main_of_a_type_other_than_io_unit_fails() {
    for main_decl in [
        "main : I64;\nmain = 0;",
        "main : [m : Monad] m ();\nmain = pure();",
    ] {
        let source = format!("module Main;\n\n{}\n", main_decl);
        test_source_fail(
            &source,
            Configuration::develop_mode(),
            "The value `Main::main` should have type `Std::IO ()`.",
        );
    }
}
