// A value read out of a union, a struct, a closure or a tuple keeps the reference its container
// holds, so mutating that value copies it and leaves the container's own copy as it was. Each case
// keeps the container alive across the mutation and asserts that what it holds still reads as it
// did.

#[cfg(test)]
mod rc_ir_aliasing_tests {
    use crate::{configuration::Configuration, tests::test_util::test_source};

    /// Reading a value out of a container and mutating it leaves the container's own copy as it was.
    /// The containers covered are an `Option::some` built on the spot, a boxed and an unboxed union,
    /// a boxed and an unboxed struct, a closure capture, and one array stored in both fields of a
    /// tuple.
    #[test]
    pub fn test_container_keeps_its_reference_across_a_read_out() {
        let source = r#"
            module Main;

            type BU = box union { a : Array I64, b : I64 };
            type UU = unbox union { p : Array I64, q : I64 };
            type S = struct { xs : Array I64, n : I64 };
            type BS = box struct { xs : Array I64, n : I64 };

            main : IO ();
            main = (
                // A union built on the spot, whose payload the enclosing scope also holds.
                let base = Array::fill(4, 0);
                let taken = match Option::some(base) { some(x) => x.set(0, 111), none() => base };
                assert_eq(|_|"payload mutated", taken.@(0), 111);;
                assert_eq(|_|"payload unchanged", base.@(0), 0);;

                // A boxed union still alive after its payload is read out.
                let boxed = BU::a(Array::fill(4, 0));
                let out_of_boxed = match boxed { a(x) => x, b(_) => Array::fill(1, 0) };
                let mutated_boxed = out_of_boxed.set(1, 222);
                assert_eq(|_|"boxed union payload mutated", mutated_boxed.@(1), 222);;
                assert_eq(
                    |_|"boxed union payload unchanged",
                    match boxed { a(x) => x.@(1), b(_) => -1 }, 0
                );;

                // An unboxed union still alive after its payload is read out.
                let unboxed = UU::p(Array::fill(4, 0));
                let out_of_unboxed = match unboxed { p(x) => x, q(_) => Array::fill(1, 0) };
                let mutated_unboxed = out_of_unboxed.set(2, 333);
                assert_eq(|_|"unboxed union payload mutated", mutated_unboxed.@(2), 333);;
                assert_eq(
                    |_|"unboxed union payload unchanged",
                    match unboxed { p(x) => x.@(2), q(_) => -1 }, 0
                );;

                // An unboxed struct destructured while the struct is still alive.
                let plain = S { xs : Array::fill(4, 0), n : 1 };
                let S { xs : plain_field, n : _ } = plain;
                assert_eq(|_|"unboxed struct field mutated", plain_field.set(3, 444).@(3), 444);;
                assert_eq(|_|"unboxed struct field unchanged", plain.@xs.@(3), 0);;

                // A boxed struct destructured while the struct is still alive.
                let boxed_struct = BS { xs : Array::fill(4, 0), n : 1 };
                let BS { xs : boxed_field, n : _ } = boxed_struct;
                assert_eq(|_|"boxed struct field mutated", boxed_field.set(3, 555).@(3), 555);;
                assert_eq(|_|"boxed struct field unchanged", boxed_struct.@xs.@(3), 0);;

                // A closure capturing an array the enclosing scope also holds.
                let captured = Array::fill(4, 0);
                let writer = |k| captured.set(0, k);
                assert_eq(|_|"capture mutated", writer(666).@(0), 666);;
                assert_eq(|_|"capture unchanged", captured.@(0), 0);;

                // One array stored in both fields of a tuple.
                let twice = Array::fill(4, 0);
                let pair = (twice, twice);
                assert_eq(|_|"tuple field mutated", pair.@0.set(0, 777).@(0), 777);;
                assert_eq(|_|"tuple field unchanged", pair.@1.@(0), 0);;

                pure()
            );
        "#;
        test_source(&source, Configuration::develop_mode());
    }

    /// A loop body captures `base`, and its even rounds update a copy of `base` that its odd rounds
    /// do not see. The capture the body destructures `base` out of is retained for the next round,
    /// and moving that retain down to the update leaves `base` bound before it: the update still
    /// copies `base`, which the next round reads as it was.
    #[test]
    pub fn test_a_captured_array_updated_in_some_rounds_of_a_loop_stays_as_it_was() {
        let source = r#"
            module Main;

            run : I64 -> I64;
            run = |n| (
                let base = Array::fill(3, 1);
                loop((0, 0), |(i, s)|
                    if i == n { break $ s };
                    if i % 2 == 0 {
                        let a = base.set(0, 100 + i);
                        continue $ (i + 1, s + a.@(0))
                    };
                    continue $ (i + 1, s + base.@(0))
                )
            );

            main : IO ();
            main = (
                assert_eq(|_|"the odd rounds read `base` as it was", run(6), 100 + 102 + 104 + 3);;
                pure()
            );
        "#;
        test_source(&source, Configuration::develop_mode());
    }

    /// An array read out of an unboxed tuple is kept on one path of an `if`, read for the last time,
    /// and then updated in the tuple. The array kept is still as it was, whether the update writes to
    /// the storage or grows it.
    #[test]
    pub fn test_a_tuple_field_kept_on_one_path_stays_as_it_was_across_an_update_of_the_tuple() {
        let source = r#"
            module Main;

            work : (Array I64 -> Array I64) -> Bool -> Array I64 -> (Array I64, I64)
                -> (Array I64, (Array I64, I64), I64);
            work = |update, c, other, t| (
                let a = t.@0;
                let kept = if c { a } else { other };
                let first = a.@(0);
                let t = t.mod_0(update);
                (kept, t, first)
            );

            main : IO ();
            main = (
                let n = (*IO::get_args).@size;
                let run = |update| work(update, n > 0, Array::fill(3, -1), (Array::fill(3, n), n));

                let (kept, t, first) = run(set(0, 99));
                assert_eq(|_|"kept across a write", kept, [1, 1, 1]);;
                assert_eq(|_|"written", t.@0, [99, 1, 1]);;
                assert_eq(|_|"read before the write", first, 1);;

                let (kept, t, first) = run(|b| b.reserve(100000).push_back(7));
                assert_eq(|_|"kept across a reallocation", kept, [1, 1, 1]);;
                assert_eq(|_|"grown", t.@0, [1, 1, 1, 7]);;
                assert_eq(|_|"read before the reallocation", first, 1);;

                pure()
            );
        "#;
        test_source(&source, Configuration::develop_mode());
    }

    /// A loop updates an array in its state each round, and one round keeps the array it had. The
    /// array kept is as it was in that round.
    #[test]
    pub fn test_an_array_kept_from_one_round_of_a_loop_stays_as_it_was() {
        let source = r#"
            module Main;

            main : IO ();
            main = (
                let best = Array::fill(4, 0);
                let state = (Array::fill(4, 1), 1);
                let (best, state, total) = loop((0, best, state, 0), |(i, best, state, total)|
                    if i == 6 { break $ (best, state, total) };
                    let cur = state.@0;
                    let best = if i == 2 { cur } else { best };
                    let total = total + cur.@(1);
                    let state = state.mod_0(set(1, i * 10));
                    continue $ (i + 1, best, state, total)
                );
                assert_eq(|_|"kept from round 2", best, [1, 10, 1, 1]);;
                assert_eq(|_|"the last state", state.@0, [1, 50, 1, 1]);;
                assert_eq(|_|"read in each round", total, 1 + 0 + 10 + 20 + 30 + 40);;
                pure()
            );
        "#;
        test_source(&source, Configuration::develop_mode());
    }

    /// An array read out of an unboxed tuple is put into an unboxed union beside another array, and
    /// that other array is moved out of the union into a container. The array left in the union is
    /// still as it was once the tuple updates its own.
    #[test]
    pub fn test_a_tuple_field_kept_in_a_union_stays_as_it_was_across_an_update_of_the_tuple() {
        let source = r#"
            module Main;

            work : Array I64 -> (Array I64, I64)
                -> (Option (Array I64, Array I64), (Array I64, I64), Array (Array I64), I64);
            work = |q, t| (
                let a = t.@0;
                let u = some((a, q));
                let (p, q2) = u.as_some;
                let bag = [q2];
                let first = p.@(0);
                let t = t.mod_0(set(0, 99));
                (u, t, bag, first)
            );

            main : IO ();
            main = (
                let n = (*IO::get_args).@size;
                let (u, t, bag, first) = work(Array::fill(3, -1), (Array::fill(3, n), n));
                let (kept, beside) = u.as_some;
                assert_eq(|_|"kept in the union", kept, [1, 1, 1]);;
                assert_eq(|_|"beside it in the union", beside, [-1, -1, -1]);;
                assert_eq(|_|"updated in the tuple", t.@0, [99, 1, 1]);;
                assert_eq(|_|"moved into the container", bag, [[-1, -1, -1]]);;
                assert_eq(|_|"read before the update", first, 1);;
                pure()
            );
        "#;
        test_source(&source, Configuration::develop_mode());
    }

    /// An array read out of an unboxed tuple is put into another tuple on both paths of an `if`, and
    /// what the `if` yields is kept in one round of a recursion and read for the last time before the
    /// first tuple updates its array. The array kept is as it was in that round.
    #[test]
    pub fn test_a_tuple_field_kept_through_both_paths_of_an_if_stays_as_it_was() {
        let source = r#"
            module Main;

            work : I64 -> Array I64 -> (Array I64, I64) -> (Array I64, (Array I64, I64), I64);
            work = |k, best, t| (
                let a = t.@0;
                let u = if a.@(1) % 2 == 0 { (a, k) } else { (a, a.@(2)) };
                let kept = if k == 2 { u.@0 } else { best };
                let read = u.@0.@(0) + u.@1;
                let t = t.mod_0(set(0, 100 + k));
                if k == 0 { (kept, t, read) };
                let (kept, t, rest) = work(k - 1, kept, t);
                (kept, t, read + rest)
            );

            main : IO ();
            main = (
                let n = (*IO::get_args).@size;
                let t = (Array::fill(3, 2 * n + 1), n);
                let (kept, t, read) = work(3, Array::fill(3, -1), t);
                let odd = 2 * n + 1;
                assert_eq(|_|"kept from the round of 2", kept, [103, odd, odd]);;
                assert_eq(|_|"the last update", t.@0, [100, odd, odd]);;
                assert_eq(|_|"read in each round", read, odd + 103 + 102 + 101 + 4 * odd);;
                pure()
            );
        "#;
        test_source(&source, Configuration::develop_mode());
    }
}
