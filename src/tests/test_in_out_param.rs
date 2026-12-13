use crate::{
    configuration::{Configuration, FixOptimizationLevel},
    tests::test_util::{generated_llvm_ir, llvm_function_bodies, test_source},
};

// A lambda that takes a wide unbox struct and returns one of the same type gets the argument in
// place, through the buffer its result is written to (`Generator::in_out_param_index`). Each test
// below computes on such a value, `Wide`, and on a box struct of the same fields, `Boxed`, which
// travels as a pointer, and checks that the two answers agree. `Wide` has eight integers and an
// array, eleven parts in all, above the fewest a parameter needs to be passed in place.

/// The types and functions every test computes with. `bump` updates every field and appends to the
/// array now and then, so a field the callee or the caller drops shows in the checksum.
const WIDE_AND_BOXED: &str = r#"
    type Wide = struct { a : I64, b : I64, c : I64, d : I64, e : I64, f : I64, g : I64, h : I64, log : Array I64 };
    type Boxed = box struct { a : I64, b : I64, c : I64, d : I64, e : I64, f : I64, g : I64, h : I64, log : Array I64 };

    wide_zero : Wide;
    wide_zero = Wide { a : 0, b : 1, c : 2, d : 3, e : 4, f : 5, g : 6, h : 7, log : [] };

    boxed_zero : Boxed;
    boxed_zero = Boxed { a : 0, b : 1, c : 2, d : 3, e : 4, f : 5, g : 6, h : 7, log : [] };

    wide_bump : I64 -> Wide -> Wide;
    wide_bump = |k, w| Wide {
        a : w.@a + k, b : w.@b * 3 % 1000003, c : w.@c + w.@a, d : w.@d.bit_xor(k),
        e : w.@f, f : w.@e + 1, g : w.@g + w.@h, h : w.@h * 7 % 999983,
        log : if k % 5 == 0 { w.@log.push_back(k) } else { w.@log }
    };

    boxed_bump : I64 -> Boxed -> Boxed;
    boxed_bump = |k, w| Boxed {
        a : w.@a + k, b : w.@b * 3 % 1000003, c : w.@c + w.@a, d : w.@d.bit_xor(k),
        e : w.@f, f : w.@e + 1, g : w.@g + w.@h, h : w.@h * 7 % 999983,
        log : if k % 5 == 0 { w.@log.push_back(k) } else { w.@log }
    };

    wide_sum : Wide -> I64;
    wide_sum = |w| w.@a + w.@b + w.@c + w.@d + w.@e + w.@f + w.@g + w.@h + w.@log.@size + w.@log.to_iter.sum;

    boxed_sum : Boxed -> I64;
    boxed_sum = |w| w.@a + w.@b + w.@c + w.@d + w.@e + w.@f + w.@g + w.@h + w.@log.@size + w.@log.to_iter.sum;
"#;

/// Runs `body`, a module using `WIDE_AND_BOXED`, at the optimization levels `None` and
/// `Experimental`, both under valgrind's memcheck.
fn test_with_wide_and_boxed(body: &str) {
    let source = format!("module Main;\n{}\n{}", WIDE_AND_BOXED, body);
    for opt_level in [
        FixOptimizationLevel::None,
        FixOptimizationLevel::Experimental,
    ] {
        let mut config = Configuration::develop_mode();
        config.set_fix_opt_level(opt_level);
        test_source(&source, config);
    }
}

/// A function that calls in-place functions in other positions than the tail lends its own
/// out-pointer to them, and reads each result back before the next call writes over it.
#[test]
fn test_a_wide_value_updated_by_calls_in_sequence_keeps_every_field() {
    test_with_wide_and_boxed(
        r#"
    wide_step : I64 -> Wide -> Wide;
    wide_step = |k, w| (
        let w = wide_bump(k, w);
        let w = wide_bump(k + 1, w);
        let w = w.set_b(w.@a + w.@b);
        wide_bump(k + 2, w)
    );

    boxed_step : I64 -> Boxed -> Boxed;
    boxed_step = |k, w| (
        let w = boxed_bump(k, w);
        let w = boxed_bump(k + 1, w);
        let w = w.set_b(w.@a + w.@b);
        boxed_bump(k + 2, w)
    );

    main : IO ();
    main = (
        let wide = Iterator::range(0, 1000).fold(wide_zero, |k, w| wide_step(k, w));
        let boxed = Iterator::range(0, 1000).fold(boxed_zero, |k, w| boxed_step(k, w));
        assert_eq(|_|"the wide value disagrees with the boxed one", wide_sum(wide), boxed_sum(boxed));;
        pure()
    );
    "#,
    );
}

/// An in-place function recursing a million deep through self tail calls runs in constant stack.
#[test]
fn test_a_self_tail_call_with_a_wide_argument_runs_in_constant_stack() {
    test_with_wide_and_boxed(
        r#"
    wide_iterate : I64 -> Wide -> Wide;
    wide_iterate = |n, w| if n == 0 { w } else { wide_iterate(n - 1, wide_bump(n, w)) };

    boxed_iterate : I64 -> Boxed -> Boxed;
    boxed_iterate = |n, w| if n == 0 { w } else { boxed_iterate(n - 1, boxed_bump(n, w)) };

    main : IO ();
    main = (
        let n = (*IO::get_args).@size * 1000000;
        assert_eq(|_|"the wide value disagrees with the boxed one",
            wide_sum(wide_iterate(n, wide_zero)), boxed_sum(boxed_iterate(n, boxed_zero)));;
        pure()
    );
    "#,
    );
}

/// Two in-place functions calling each other in tail position pass the out-pointer they were given
/// on, and a recursion a million deep runs in constant stack.
///
/// The test runs on x86-64 alone, where Fix lambdas are called under `tailcc`, which makes every
/// tail call a jump (see `test_growing_argument_area_mutual_recursion_runs_in_constant_stack`).
#[cfg(target_arch = "x86_64")]
#[test]
fn test_mutual_tail_calls_with_a_wide_argument_run_in_constant_stack() {
    test_with_wide_and_boxed(
        r#"
    wide_even : I64 -> Wide -> Wide;
    wide_even = |n, w| if n == 0 { w } else { wide_odd(n - 1, wide_bump(n, w)) };

    wide_odd : I64 -> Wide -> Wide;
    wide_odd = |n, w| if n == 0 { w } else { wide_even(n - 1, wide_bump(n * 2, w)) };

    boxed_even : I64 -> Boxed -> Boxed;
    boxed_even = |n, w| if n == 0 { w } else { boxed_odd(n - 1, boxed_bump(n, w)) };

    boxed_odd : I64 -> Boxed -> Boxed;
    boxed_odd = |n, w| if n == 0 { w } else { boxed_even(n - 1, boxed_bump(n * 2, w)) };

    main : IO ();
    main = (
        let n = (*IO::get_args).@size * 1000000;
        assert_eq(|_|"the wide value disagrees with the boxed one",
            wide_sum(wide_even(n, wide_zero)), boxed_sum(boxed_even(n, boxed_zero)));;
        pure()
    );
    "#,
    );
}

/// A call through a function value passes the argument in place as the function it reaches takes
/// it, since the choice reads the type alone.
#[test]
fn test_a_wide_argument_passed_through_function_values() {
    test_with_wide_and_boxed(
        r#"
    main : IO ();
    main = (
        let k = (*IO::get_args).@size;
        let wide_fs : Array (Wide -> Wide) = [wide_bump(k), wide_bump(k + 1), |w| w.set_c(w.@a * 2)];
        let boxed_fs : Array (Boxed -> Boxed) = [boxed_bump(k), boxed_bump(k + 1), |w| w.set_c(w.@a * 2)];
        let wide = Iterator::range(0, 300).fold(wide_zero, |i, w| (wide_fs.@(i % 3))(w));
        let boxed = Iterator::range(0, 300).fold(boxed_zero, |i, w| (boxed_fs.@(i % 3))(w));
        assert_eq(|_|"the wide value disagrees with the boxed one", wide_sum(wide), boxed_sum(boxed));;
        pure()
    );
    "#,
    );
}

/// The argument passed in place is the first of the parameters of the result's type, wherever it
/// stands among the parameters, and a later parameter of the same type is passed as its parts.
#[test]
fn test_a_wide_argument_passed_in_place_before_another_of_its_type() {
    test_with_wide_and_boxed(
        r#"
    wide_merge : Wide -> Wide -> Wide;
    wide_merge = |x, y| Wide {
        a : x.@a * 2 + y.@a, b : x.@b + 3 * y.@c, c : x.@c - y.@b, d : x.@d.bit_xor(y.@e),
        e : x.@e + y.@h, f : x.@f * 5 % 1000003 + y.@g, g : x.@g - y.@f, h : x.@h + 7 * y.@d,
        log : x.@log.push_back(y.@log.@size)
    };

    boxed_merge : Boxed -> Boxed -> Boxed;
    boxed_merge = |x, y| Boxed {
        a : x.@a * 2 + y.@a, b : x.@b + 3 * y.@c, c : x.@c - y.@b, d : x.@d.bit_xor(y.@e),
        e : x.@e + y.@h, f : x.@f * 5 % 1000003 + y.@g, g : x.@g - y.@f, h : x.@h + 7 * y.@d,
        log : x.@log.push_back(y.@log.@size)
    };

    main : IO ();
    main = (
        let wide = Iterator::range(0, 300).fold(wide_zero, |k, w|
            wide_merge(wide_bump(k, w), wide_bump(3 * k, wide_bump(k, wide_zero))));
        let boxed = Iterator::range(0, 300).fold(boxed_zero, |k, w|
            boxed_merge(boxed_bump(k, w), boxed_bump(3 * k, boxed_bump(k, boxed_zero))));
        assert_eq(|_|"the wide value disagrees with the boxed one", wide_sum(wide), boxed_sum(boxed));;
        pure()
    );
    "#,
    );
}

/// A call of an in-place function to itself in other positions than the tail returns to its
/// caller with the result, while the self tail calls of the same function loop back to its head.
#[test]
fn test_an_in_place_function_calling_itself_outside_the_tail() {
    test_with_wide_and_boxed(
        r#"
    wide_tree : I64 -> Wide -> Wide;
    wide_tree = |n, w| if n == 0 { wide_bump(1, w) } else {
        let w = wide_tree(n - 1, w);
        wide_tree(n - 1, wide_bump(n, w))
    };

    boxed_tree : I64 -> Boxed -> Boxed;
    boxed_tree = |n, w| if n == 0 { boxed_bump(1, w) } else {
        let w = boxed_tree(n - 1, w);
        boxed_tree(n - 1, boxed_bump(n, w))
    };

    main : IO ();
    main = (
        let n = (*IO::get_args).@size * 10;
        assert_eq(|_|"the wide value disagrees with the boxed one",
            wide_sum(wide_tree(n, wide_zero)), boxed_sum(boxed_tree(n, boxed_zero)));;
        pure()
    );
    "#,
    );
}

/// A self tail call of an in-place func is generated as a branch back to the head of its body,
/// and the func calls itself nowhere.
///
/// On x86-64 every Fix tail call is a jump under `tailcc`, so a self tail call generated as a call
/// also runs in constant stack, and only the generated code tells the two apart.
#[test]
fn test_a_self_tail_call_of_an_in_place_func_branches_back_to_its_head() {
    let source = format!(
        "module Main;\n{}\n{}",
        WIDE_AND_BOXED,
        r#"
    wide_iterate : I64 -> Wide -> Wide;
    wide_iterate = |n, w| if n == 0 { w } else { wide_iterate(n - 1, wide_bump(n, w)) };

    main : IO ();
    main = (
        let n = (*IO::get_args).@size * 1000;
        println $ wide_sum(wide_iterate(n, wide_zero)).to_string
    );
    "#
    );
    let ir = generated_llvm_ir(&source, "max");
    let bodies = llvm_function_bodies(&ir, "@\"Main::wide_iterate#");
    let func_bodies = bodies
        .iter()
        .filter(|body| body.lines().next().unwrap().contains("#func"))
        .collect::<Vec<_>>();
    assert_eq!(
        func_bodies.len(),
        1,
        "`wide_iterate` should be generated as one func, but the IR holds:\n{}",
        bodies.join("\n\n")
    );
    let body = func_bodies[0];
    assert!(
        body.contains("self_tail_call_head"),
        "`wide_iterate` should have a head its self tail calls branch back to:\n{}",
        body
    );
    let calls_itself = body
        .lines()
        .skip(1)
        .any(|line| line.contains("call ") && line.contains("@\"Main::wide_iterate#"));
    assert!(
        !calls_itself,
        "`wide_iterate` should branch back to its head instead of calling itself:\n{}",
        body
    );
}
