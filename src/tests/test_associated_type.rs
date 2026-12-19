use crate::{
    configuration::Configuration,
    tests::test_util::{run_source_assert_failed, test_source, test_source_fail},
};

/// A trait with an associated type and value members, implemented for arrays, dynamic iterators,
/// and a wrapper whose element type is the element type of what it holds. Signatures that tie two
/// containers to one element type, that tie the element type to a concrete type, and that return it
/// all compile and produce the expected values.
#[test]
pub fn test_associated_type_collects() {
    let source = r##"
    module Main;

    import Std::* hiding Indexable::Elem;
    
    trait c : Collects {
        type Elem c;
        empty : c;
        insert : Elem c -> c -> c;
        to_array : c -> Array (Elem c);
    }

    impl Array a : Collects {
        type Elem (Array a) = a;
        empty = [];
        insert = |x, xs| xs.push_back(x);
        to_array = |xs| xs;
    }

    impl DynIterator a : Collects {
        type Elem (DynIterator a) = a;
        empty = DynIterator::empty;
        insert = |x, xs| xs.push_front(x).to_dyn;
        to_array = Iterator::to_array;
    }

    triple : [c : Collects, Elem c = e] e -> e -> e -> c;
    triple = |x, y, z| Collects::empty.insert(x).insert(y).insert(z);

    extend : [c1 : Collects, c2 : Collects, Elem c1 = e, Elem c2 = e] c1 -> c2 -> c2;
    extend = |xs, ys| xs.to_array.to_iter.fold(ys, |x, ys| ys.insert(x));

    has_equal_elements : [c1 : Collects, c2 : Collects, Elem c1 = e, Elem c2 = e, e : Eq] c1 -> c2 -> Bool;
    has_equal_elements = |xs, ys| xs.to_array == ys.to_array;

    stringify : [c : Collects, Elem c = e, e : ToString] c -> String;
    stringify = |xs| xs.to_array.to_iter.map(to_string).join(", ");

    type Wrapper c = struct { data : c };

    impl [c : Collects, Elem c = e, e : ToString] Wrapper c : ToString {
        to_string = |xs| xs.@data.to_array.to_iter.map(to_string).join(", ");
    }

    impl [c : Collects] Wrapper c : Collects {
        type Elem (Wrapper c) = Elem c;
        empty = Wrapper { data : Collects::empty };
        insert = |x, w| Wrapper { data : w.@data.insert(x) };
        to_array = |w| w.@data.to_array;
    }

    sum_elements1 : [c : Collects, Elem c = I64] c -> I64;
    sum_elements1 = |xs| xs.to_array.to_iter.fold(0, |x, acc| acc + x);

    sum_elements3 : [c : Collects, Elem c = e, e : Additive] c -> Elem c;
    sum_elements3 = |xs| xs.to_array.to_iter.sum;

    main : IO ();
    main = (
        assert_eq(|_|"", [].insert(1).insert(2).insert(3), [1, 2, 3]);;
        assert_eq(|_|"", DynIterator::empty.insert(3).insert(2).insert(1).Collects::to_array, [1, 2, 3]);;
        assert_eq(|_|"", triple(1, 2, 3).extend([4, 5, 6]), [1, 2, 3, 4, 5, 6]);;
        assert_eq(|_|"", triple(1, 2, 3).extend([4, 5, 6].to_iter.to_dyn), [1, 2, 3, 4, 5, 6]);;
        assert_eq(|_|"", [1, 2, 3].to_iter.to_dyn.extend([4, 5, 6]).Collects::to_array, [6, 5, 4, 1, 2, 3]);;
        assert_eq(|_|"", [1, 2, 3].to_iter.to_dyn.extend([4, 5, 6].to_iter.to_dyn).Collects::to_array, [6, 5, 4, 1, 2, 3]);;
        assert_eq(|_|"", [1, 2, 3].has_equal_elements([1, 2, 3]), true);;
        assert_eq(|_|"", [1, 2, 3].stringify, "1, 2, 3");;
        assert_eq(|_|"", Wrapper { data : [false, true, true] }.to_string, "false, true, true");;
        assert_eq(|_|"", Wrapper { data : [false, true, true] }.to_array, [false, true, true]);;
        assert_eq(|_|"", [1, 2, 3].sum_elements1, 6);;
        assert_eq(|_|"", [1, 2, 3].sum_elements3, 6);;
        pure()
    );
    "##;
    test_source(&source, Configuration::develop_mode());
}

/// An associated type of arity 2 standing for the sum of two type-level numbers, whose
/// implementation for `Succ n` gives it the same associated type on the smaller number. The
/// reduction runs to the end: `Value (Add One Two)` holds the value that `Value Three` holds.
#[test]
pub fn test_associated_type_type_level_arithmetic() {
    let source = r##"
    module Main;
    
    type Zero = unbox struct { data : () };
    type Succ n = unbox struct { data : () };

    type One = Succ Zero;
    type Two = Succ One;
    type Three = Succ Two;

    type Value n = unbox struct { data : I64 };

    trait n : Nat {
        type Add n m;
        value : Value n;
    }
    impl Zero : Nat {
        type Add Zero m = m;
        value = Value { data : 0 };
    }
    impl [n : Nat] Succ n : Nat {
        type Add (Succ n) m = Succ (Add n m);
        value = (
            let n = (Nat::value : Value n).@data;
            Value { data : n + 1 }
        );
    }

    main : IO ();
    main = (
        assert_eq(|_|"", (Nat::value : Value Zero).@data, 0);;
        assert_eq(|_|"", (Nat::value : Value One).@data, 1);;
        assert_eq(|_|"", (Nat::value : Value Two).@data, 2);;
        assert_eq(|_|"", (Nat::value : Value (Add One Two)).@data, 3);;
        pure()
    );
    "##;
    test_source(&source, Configuration::develop_mode());
}

/// An equality constraint in the context of a trait implementation. The body of the implementation
/// reads the associated type as the type the equality gives it, and the implementation is found for
/// a wrapper whose content satisfies the equality.
#[test]
pub fn test_associated_type_equality_in_impl_context() {
    let source = r##"
module Main;

trait a : MyTraitA {
    type MyTypeA a;
    to_mytype : a -> MyTypeA a;
}

trait a : MyTraitB {
    to_i64 : a -> I64;
}

type MyWrapper a = unbox struct {
    value: a
};

impl [a : MyTraitA, MyTypeA a = I64] MyWrapper a : MyTraitB {
    to_i64 = |w: MyWrapper a| w.@value.to_mytype;
}

impl I64 : MyTraitA {
    type MyTypeA I64 = I64;
    to_mytype = |x: I64| x;
}

main: IO () = (
    let x = MyWrapper { value : 42 }.to_i64;
    assert_eq(|_|"", x, 42);;
    pure()
);
    "##;
    test_source(&source, Configuration::develop_mode());
}

/// An equality constraint in the context of a trait implementation that the value it is used on
/// does not satisfy. The implementation is not found, and the report names the equality between the
/// two concrete types that fails.
#[test]
pub fn test_associated_type_equality_in_impl_context_unsatisfied() {
    let source = r##"
module Main;

trait a : MyTraitA {
    type MyTypeA a;
    to_mytype : a -> MyTypeA a;
}

trait a : MyTraitB {
    to_i64 : a -> I64;
}

type MyWrapper a = unbox struct {
    value: a
};

impl [a : MyTraitA, MyTypeA a = I64] MyWrapper a : MyTraitB {
    to_i64 = |w: MyWrapper a| w.@value.to_mytype;
}

impl U64 : MyTraitA {
    type MyTypeA U64 = U64;
    to_mytype = |x: U64| x;
}

main: IO () = (
    let x = MyWrapper { value : 42.u64 }.to_i64;
    assert_eq(|_|"", x, 42);;
    pure()
);
    "##;
    test_source_fail(
        &source,
        Configuration::develop_mode(),
        "`Std::U64` and `Std::I64` do not match.",
    );
}

/// An associated type named with no argument in the type of a trait's value member is rejected as
/// unsaturated.
#[test]
pub fn test_regression_f28ea22() {
    let source = r##"
// Compiling this code causes the compiler panic at f28ea221719275887e67220495f23b758ee2368e.

module Main;

trait c : C {
    type T c;
    call : c -> T;
}

main : IO ();
main = pure();
    "##;
    test_source_fail(
        &source,
        Configuration::develop_mode(),
        "All appearance of associated type has to be saturated.",
    );
}

/// A value whose signature carries an equality on the associated type of a trait with no value
/// member, called at the type a type alias names. The equality reduces through an implementation
/// that carries a constraint of its own, and the call compiles.
#[test]
pub fn test_regression_on_associated_type_bug() {
    let source = r##"
module Main;

import Std::* hiding Indexable::Elem;

type BinaryHeap p e = unbox struct { _d : Array e, _p : p };

trait p : Priority {
    type Elem p;
}

type PriorityMinimum e = struct {};

impl [e : LessThan] PriorityMinimum e : Priority {
    type Elem (PriorityMinimum e) = e;
}

type MinBinaryHeap e = BinaryHeap (PriorityMinimum e) e;

namespace MinBinaryHeap {
    // Create an empty minimum heap.
    empty : MinBinaryHeap e;
    empty = BinaryHeap { _d: [], _p: PriorityMinimum {} }; // Dummy implementation.
}

namespace BinaryHeap {
    push : [p : Priority, Elem p = e] e -> BinaryHeap p e -> BinaryHeap p e;
    push = |_, heap| heap; // Dummy implementation.
}

main: IO ();
main = (
    let heap = MinBinaryHeap::empty.push(0); // Error occurred here.
    pure()
);
    "##;
    test_source(&source, Configuration::develop_mode());
}

/// A signature that names an associated type on a type variable while assuming nothing about that
/// variable is rejected: the implementation the associated type needs cannot be deduced.
#[test]
pub fn test_associated_type_in_type_sign_missing_assumption() {
    let source = r#"
module Main;

trait a: MyTrait {
    type MyAssoc a;
}

impl I64: MyTrait {
    type MyAssoc I64 = ();
}

func : a -> MyAssoc a;
func = undefined("");

main: IO ();
main = (
    let x = func(0);
    pure()
);
    "#;
    test_source_fail(
        source,
        Configuration::develop_mode(),
        "`a : Main::MyTrait` cannot be deduced",
    );
}

/// An implementation that gives an associated type a value naming a type variable its left side
/// does not bind is rejected as an unknown type variable.
#[test]
pub fn test_associated_type_use_unknown_type_variable_in_associated_type_implementation() {
    let source = r#"
module Main;

trait a : MyTrait {
    type MyType a;
}

impl I64 : MyTrait {
    type MyType I64 = a;
}

main: IO () = (
    pure()
);
    "#;
    test_source_fail(
        source,
        Configuration::develop_mode(),
        "Unknown type variable `a`",
    );
}

/// An implementation that gives an associated type a value naming another associated type on one of
/// its own parameters. Reducing it at a concrete argument asks for an implementation that argument
/// does not have, and the report names it.
#[test]
pub fn test_regression_issue_70() {
    let source = r#"
module Main;

trait a: MyTrait {
    type MyAssoc a;
    type MyAssoc2 a b;
}

impl I64: MyTrait {
    type MyAssoc I64 = ();
    type MyAssoc2 I64 b = MyAssoc b;
}

main: IO ();
main = (
    let f: MyAssoc2 I64 String -> () = |_| ();
    pure()
);
    "#;
    test_source_fail(
        source,
        Configuration::develop_mode(),
        "`Std::String : Main::MyTrait` cannot be deduced",
    );
}

/// An associated type of kind `* -> *`. The trait's value member applies it to a further type, a
/// signature ties it by an equality to a variable it constrains to be a functor, and the value runs
/// and produces the expected result.
#[test]
pub fn test_higher_kinded_associated_type() {
    let source = r#"
module Main;
 
trait [m : * -> *] m : MyTrait {
   type MyResult m : * -> *;
   some_method : m a -> IO (MyResult m a);
}
 
impl IOFail: MyTrait {
    type MyResult IOFail = Result ErrMsg;
    some_method = |iofail| iofail.to_result;
}

some_func : [m : MyTrait, f : Functor, MyResult m = f] (a -> b) -> m a -> IO (MyResult m b) = |f, ma| (
   ma.some_method.map(map(f))
);
 
main: IO () = do {
    let iof: IOFail I64 = pure(42);
    let io: IO (Result ErrMsg String) = iof.some_func(to_string);
    let expected = ok("42");
    let actual = *io.lift;
    println(actual.to_string).lift;;
    assert_eq(|_| "not eq", expected, actual).lift
}.try(exit_with_msg(1));
    "#;
    test_source(source, Configuration::develop_mode());
}

/// An associated type named with no argument in the signature of a global value is rejected as
/// unsaturated.
#[test]
pub fn test_unsaturated_associated_type_in_global_function_signature() {
    let source = r#"
module Main;

trait a : MyTrait {
    type MyAssoc a;
}

func : [a : MyTrait] a -> MyAssoc;
func = |x| undefined("");

main: IO ();
main = (
    eval func(0);
    pure()
);
    "#;
    test_source_fail(
        source,
        Configuration::develop_mode(),
        "All appearance of associated type has to be saturated.",
    );
}

/// An equality constraint whose left side gives an associated type of arity 2 a single argument is
/// rejected as a wrong number of arguments.
#[test]
pub fn test_unsaturated_associated_type_in_equality_constraint() {
    let source = r#"
module Main;

trait a : MyTrait {
    type MyAssoc a b;
}

func : [a : MyTrait, MyAssoc a = I64] a -> I64;
func = |x| undefined("");

main: IO ();
main = (
    eval func(0);
    pure()
);
    "#;
    test_source_fail(
        source,
        Configuration::develop_mode(),
        "Invalid number of arguments for associated type",
    );
}

/// An implementation that gives an associated type a value naming another associated type with no
/// argument is rejected as unsaturated.
#[test]
pub fn test_unsaturated_associated_type_in_impl_rhs() {
    let source = r#"
module Main;

trait a : MyTraitA {
    type Assoc1 a;
}

trait a : MyTraitB {
    type Assoc2 a;
}

impl I64 : MyTraitA {
    type Assoc1 I64 = Assoc2;
}

impl I64 : MyTraitB {
    type Assoc2 I64 = String;
}

main: IO ();
main = pure();
    "#;
    test_source_fail(
        source,
        Configuration::develop_mode(),
        "All appearance of associated type has to be saturated.",
    );
}

/// An associated type named with no argument in a type annotation inside an expression is rejected
/// as unsaturated.
#[test]
pub fn test_unsaturated_associated_type_in_type_annotation() {
    let source = r#"
module Main;

trait a : MyTrait {
    type MyAssoc a;
}

impl I64 : MyTrait {
    type MyAssoc I64 = String;
}

main: IO () = (
    let x : MyAssoc = "hello";
    pure()
);
    "#;
    test_source_fail(
        source,
        Configuration::develop_mode(),
        "All appearance of associated type has to be saturated.",
    );
}

/// A signature whose main type gives an associated type of arity 2 a single argument is rejected as
/// unsaturated.
#[test]
pub fn test_unsaturated_multi_param_associated_type() {
    let source = r#"
module Main;

trait a : MyTrait {
    type MyAssoc a b;
}

impl I64 : MyTrait {
    type MyAssoc I64 b = b;
}

func : [a : MyTrait] a -> MyAssoc a;
func = |x| undefined("");

main: IO ();
main = (
    eval func(0);
    pure()
);
    "#;
    test_source_fail(
        source,
        Configuration::develop_mode(),
        "All appearance of associated type has to be saturated.",
    );
}

/// The left side of an associated type implementation that names fewer parameters than the
/// declaration takes — the declaration takes one beyond the type implemented, and the
/// implementation names none — is rejected.
#[test]
pub fn test_unsaturated_associated_type_in_impl_lhs() {
    let source = r#"
    module Main;
    
    trait [a : *->*] a : MyTrait {
        type MyAssoc a b;
    }

    impl Array : MyTrait {
        type MyAssoc Array = I64;
    }

    main : IO ();
    main = pure();
    "#;
    test_source_fail(
        source,
        Configuration::develop_mode(),
        "Invalid number of parameters for associated type",
    );
}

/// A kind constraint written on a parameter of an associated type other than the first. The
/// implementation applies that parameter to a type, and a value annotated with the associated type
/// at `Array` is built and read.
#[test]
pub fn test_higher_kinded_second_param_of_associated_type() {
    let source = r#"
module Main;

trait a : MyTrait {
    type [f : *->*] MyAssoc a f;
}

impl I64 : MyTrait {
    type MyAssoc I64 f = f I64;
}

main: IO ();
main = (
    let x : MyAssoc I64 Array = Array::empty(0);
    let x = x.push_back(42);
    eval x.@(0);
    pure()
);
    "#;
    test_source(source, Configuration::develop_mode());
}

/// A type of kind `*` given for a parameter of an associated type declared of kind `* -> *` is
/// reported as a kind mismatch.
#[test]
pub fn test_higher_kinded_second_param_kind_mismatch() {
    let source = r#"
module Main;

trait a : MyTrait {
    type [f : *->*] MyAssoc a f;
}

impl I64 : MyTrait {
    type MyAssoc I64 f = f I64;
}

// String has kind *, but MyAssoc expects *->* for the 2nd param.
// `a` appears standalone so the signature is well-formed w.r.t. Fixv.
func : [a : MyTrait] (a, MyAssoc a String) -> I64;
func = |x| 0;

main: IO ();
main = pure();
    "#;
    test_source_fail(source, Configuration::develop_mode(), "Kind mismatch");
}

/// A type variable in an argument of the associated type application on the right side of an
/// equality takes the kind the associated type declares for that parameter.
#[test]
pub fn test_higher_kinded_param_of_associated_type_on_equality_right_side() {
    let source = r#"
module Main;

trait a : MyTrait {
    type [f : *->*] MyAssoc a f;
}

impl I64 : MyTrait {
    type MyAssoc I64 f = f I64;
}

impl Bool : MyTrait {
    type MyAssoc Bool f = f I64;
}

first : [a : MyTrait, b : MyTrait, MyAssoc a Option = MyAssoc b g] a -> b -> g I64 -> I64;
first = |_, _, _| 0;

main : IO ();
main = println(first(0, true, some(1)).to_string);
    "#;
    test_source(source, Configuration::develop_mode());
}

/// An equality constraint whose left side names an associated type with no argument at all. The
/// left side is then a bare name, and the report asks for the application of an associated type
/// there.
#[test]
pub fn test_opaque_unsaturated_associated_type_in_equality_lhs() {
    let source = r#"
module Main;

repeat : [?it : Iterator, Item = a] a -> I64 -> ?it;
repeat = |x, n| Iterator::range(0, n).map(|_| x);

main: IO ();
main = (
    eval repeat("hello", 3);
    pure()
);
    "#;
    test_source_fail(
        source,
        Configuration::develop_mode(),
        "The left side of an equality constraint should be the application of an associated type",
    );
}

/// An equality constraint whose right side gives an associated type fewer arguments than it takes
/// is rejected as unsaturated.
#[test]
pub fn test_opaque_unsaturated_associated_type_in_equality_rhs() {
    let source = r#"
module Main;

trait a : MyTraitA {
    type AssocA a;
}

trait a : MyTraitB {
    type AssocB a b;
}

impl I64 : MyTraitA {
    type AssocA I64 = String;
}

impl I64 : MyTraitB {
    type AssocB I64 b = b;
}

// AssocB takes 2 args but only 1 is provided on the RHS.
func : [?t : MyTraitA, ?t : MyTraitB, AssocA ?t = AssocB ?t] ?t -> I64;
func = |x| 0;

main: IO ();
main = (
    eval func(42);
    pure()
);
    "#;
    test_source_fail(
        source,
        Configuration::develop_mode(),
        "associated type has to be saturated",
    );
}

/// An opaque type variable in return position tied by an equality on `Std::Iterator::Item` to the
/// type of the elements it yields. The value compiles, and the caller folds what it returns.
#[test]
pub fn test_opaque_saturated_associated_type_in_equality() {
    let source = r#"
module Main;

repeat : [?it : Iterator, Item ?it = a] a -> I64 -> ?it;
repeat = |x, n| Iterator::range(0, n).map(|_| x);

main: IO ();
main = (
    let iter = repeat("hello", 3);
    let result = iter.fold("", |s, acc| acc + s);
    assert_eq(|_|"", result, "hellohellohello");;
    pure()
);
    "#;
    test_source(source, Configuration::develop_mode());
}

/// Two associated types of one trait, each tied to a concrete type by an equality on the same
/// opaque type variable in return position. The caller reads both through the trait and gets the
/// expected values.
#[test]
pub fn test_opaque_multiple_associated_types_in_equality() {
    let source = r##"
module Main;

import Std::* hiding Indexable::Elem;

trait a : Container {
    type Elem a;
    type Size a;
    get_elem : a -> Elem a;
    container_size : a -> Size a;
}

impl Array a : Container {
    type Elem (Array a) = a;
    type Size (Array a) = I64;
    get_elem = |arr| arr.@(0);
    container_size = |arr| arr.get_size;
}

make_container : [?c : Container, Elem ?c = I64, Size ?c = I64] () -> ?c;
make_container = |_| [42];

main: IO ();
main = (
    let c = make_container();
    let elem : I64 = c.get_elem;
    let size : I64 = c.container_size;
    assert_eq(|_|"elem", elem, 42);;
    assert_eq(|_|"size", size, 1);;
    pure()
);
    "##;
    test_source(source, Configuration::develop_mode());
}

/// An equality on an associated type of arity 2 whose extra argument is a type variable, written on
/// an opaque type variable in return position. The caller reads what it returns through the trait
/// and gets the expected array.
#[test]
pub fn test_opaque_higher_arity_associated_type_in_equality() {
    let source = r#"
module Main;

import Std::* hiding Indexable::Elem;

trait c : Rebuildable {
    type Elem c;
    type Rebuild c a;
    to_array : c -> Array (Elem c);
}

impl Array a : Rebuildable {
    type Elem (Array a) = a;
    type Rebuild (Array a) b = Array b;
    to_array = |arr| arr;
}

make_rebuildable : [?c : Rebuildable, Elem ?c = I64, Rebuild ?c b = Array b] () -> ?c;
make_rebuildable = |_| [1, 2, 3];

main: IO ();
main = (
    let c = make_rebuildable();
    let result : Array I64 = c.Rebuildable::to_array;
    assert_eq(|_|"", result, [1, 2, 3]);;
    pure()
);
    "#;
    test_source(source, Configuration::develop_mode());
}

/// An equality on an opaque type whose left side gives an associated type of arity 2 a single
/// argument is rejected as a wrong number of arguments.
#[test]
pub fn test_opaque_unsaturated_higher_arity_associated_type_in_equality() {
    let source = r#"
module Main;

trait c : Rebuildable {
    type Rebuild c a;
}

impl Array a : Rebuildable {
    type Rebuild (Array a) b = Array b;
}

// Rebuild takes 2 args (c + a) but only 1 is provided — unsaturated.
func : [?c : Rebuildable, Rebuild ?c = Array] ?c -> I64;
func = |x| 0;

main: IO ();
main = (
    eval func([1, 2, 3]);
    pure()
);
    "#;
    test_source_fail(
        source,
        Configuration::develop_mode(),
        "Invalid number of arguments for associated type",
    );
}

/// The left side of an associated type implementation names its type with a namespace qualifier.
/// The name resolves to the type the implementation is for, and the implementation's value member
/// runs.
#[test]
pub fn test_associated_type_namespace_qualified_impl_type() {
    let source = r#"
module Main;

type MyType = struct { data: I64 };

trait a : MyTrait {
    type MyElem a;
    get_elem : a -> MyElem a;
}

impl MyType : MyTrait {
    type MyElem Main::MyType = I64;
    get_elem = |mt| mt.@data;
}

main : IO ();
main = (
    let mt = MyType { data: 42 };
    let item: I64 = mt.get_elem;
    eval assert_eq(|_| "", item, 42);
    pure()
);
    "#;
    test_source(source, Configuration::develop_mode());
}

/// A namespace-qualified name on the left side of an associated type implementation that resolves
/// to nothing is reported as an unknown name.
#[test]
pub fn test_associated_type_wrong_namespace_impl_type() {
    let source = r#"
module Main;

type MyType = struct { data: I64 };

trait a : MyTrait {
    type MyElem a;
}

impl MyType : MyTrait {
    type MyElem Wrong::MyType = I64;
}

main : IO ();
main = pure();
    "#;
    test_source_fail(
        source,
        Configuration::develop_mode(),
        "Unknown type or associated type name `Wrong::MyType`",
    );
}

/// A namespace-qualified name on the left side of an associated type implementation that resolves
/// to a type other than the one implemented. Name resolution accepts the name, and
/// `validate_trait_impl` reports the disagreement, naming the type of the implementation.
#[test]
pub fn test_associated_type_namespace_qualified_wrong_impl_type() {
    let source = r#"
module Main;

type MyType1 = struct { data: I64 };
type MyType2 = struct { data: I64 };

trait a : MyTrait {
    type MyElem a;
}

impl MyType1 : MyTrait {
    type MyElem Main::MyType2 = I64;
}

main : IO ();
main = pure();
    "#;
    test_source_fail(
        source,
        Configuration::develop_mode(),
        "{impl_type} is `Main::MyType1`",
    );
}

/// The left side of an associated type implementation naming a type other than the one implemented
/// is reported, and the report names the type of the implementation.
#[test]
pub fn test_associated_type_mismatched_impl_type() {
    let source = r#"
module Main;

type MyType1 = struct { data: I64 };
type MyType2 = struct { data: I64 };

trait a : MyTrait {
    type MyElem a;
}

impl MyType1 : MyTrait {
    type MyElem MyType2 = I64;
}

main : IO ();
main = pure();
    "#;
    test_source_fail(
        source,
        Configuration::develop_mode(),
        "{impl_type} is `Main::MyType1`",
    );
}

/// A type alias names the type of an implementation and the left side of its associated type. Both
/// are read as the type the alias stands for, so the implementation is found for a value of that
/// type and its value member runs.
#[test]
pub fn test_associated_type_type_alias_in_impl_type() {
    let source = r#"
module Main;

type MyType = struct { data: I64 };
type MyAlias = MyType;

trait a : MyTrait {
    type MyElem a;
    get_elem : a -> MyElem a;
}

impl MyAlias : MyTrait {
    type MyElem MyAlias = I64;
    get_elem = |mt| mt.@data;
}

main : IO ();
main = (
    let mt: MyAlias = MyType { data: 42 };
    let item: I64 = mt.get_elem;
    eval assert_eq(|_| "", item, 42);
    pure()
);
    "#;
    test_source(source, Configuration::develop_mode());
}

/// A trait's value member whose type variable stands only as the argument of an associated type
/// application. A use site would leave the variable undetermined, so the member is rejected as
/// ambiguous.
#[test]
pub fn test_fixv_trait_method_under_assoc_ty_only() {
    let source = r#"
module Main;

trait a : MyTrait {
    type S a;
    op : S a -> I64;
}

main : IO ();
main = pure();
    "#;
    test_source_fail(
        source,
        Configuration::develop_mode(),
        "Type variable `a` is not fixed by this type signature, which makes it ambiguous.",
    );
}

/// A global value whose generalized type variable stands only as the argument of an associated type
/// application is rejected as ambiguous.
#[test]
pub fn test_fixv_global_value_under_assoc_ty_only() {
    let source = r#"
module Main;

import Std::* hiding Indexable::Elem;

trait c : Collects {
    type Elem c;
}

foo : [c : Collects] Elem c -> I64;
foo = |_| 0;

main : IO ();
main = pure();
    "#;
    test_source_fail(
        source,
        Configuration::develop_mode(),
        "Type variable `c` is not fixed by this type signature, which makes it ambiguous.",
    );
}

/// A trait's value member whose type variable also stands outside the associated type application,
/// in a tuple with it. The variable is fixed by the type, and the member is accepted.
#[test]
pub fn test_fixv_trait_method_with_standalone_occurrence() {
    let source = r#"
module Main;

trait a : MyTrait {
    type S a;
    op : (a, S a) -> I64;
}

impl I64 : MyTrait {
    type S I64 = I64;
    op = |_| 0;
}

main : IO ();
main = pure();
    "#;
    test_source(source, Configuration::develop_mode());
}

/// A global value whose signature carries an equality on an associated type with a type variable
/// on its right side, and names that variable nowhere else. The right side of an equality fixes
/// the variables it names, so the signature is accepted.
#[test]
pub fn test_fixv_global_value_fixed_via_equality_rhs() {
    let source = r#"
module Main;

trait a : MyTrait {
    type S a;
}

impl I64 : MyTrait {
    type S I64 = I64;
}

foo : [a : MyTrait, S a = b] a -> I64;
foo = |_| 0;

main : IO ();
main = pure();
    "#;
    test_source(source, Configuration::develop_mode());
}

/// An opaque type whose definition hides a type written through a nested associated type
/// application of the signature (`Item input` under `Item ?out = Item (Item input)`) is resolved
/// at a use site, and the value it types runs.
#[test]
pub fn test_opaque_type_hiding_an_associated_type_application_of_the_signature() {
    let source = r##"
    module Main;

    first_row : [?out : Iterator, Item ?out = Item (Item rows), rows : Iterator, Item rows : Iterator] rows -> ?out;
    first_row = |rows| rows.advance.as_some.@1;

    main : IO ();
    main = (
        let row = first_row([[1, 2], [3]].to_iter.map(Array::to_iter));
        assert_eq(|_|"", row.to_array, [1, 2]);;
        pure()
    );
    "##;
    test_source(&source, Configuration::develop_mode());
}

/// A type variable of a signature that is tied to the rest only through equality constraints —
/// the shape `Std::Iterator::flatten` has — is resolved and the value it types runs.
#[test]
pub fn test_associated_type_inner_bound_only_by_equalities() {
    let source = r##"
    module Main;

    import Std::* hiding Indexable::Elem;

    trait c : Coll {
        type Elem c;
        head : c -> Elem c;
        wrap : Elem c -> c;
    }

    impl Array a : Coll {
        type Elem (Array a) = a;
        head = |x| x.@(0);
        wrap = |x| [x];
    }

    flatten2 : [out : Coll, Elem out = e, inner : Coll, Elem inner = e, input : Coll, Elem input = inner] input -> out;
    flatten2 = |xs| Coll::wrap(xs.head.head);

    main : IO ();
    main = (
        let r : Array I64 = flatten2([[1, 2], [3]]);
        assert_eq(|_|"", r, [1]);;
        pure()
    );
    "##;
    test_source(&source, Configuration::develop_mode());
}

/// An equality constraint on an associated type of arity 2 whose extra argument is a concrete type:
/// the constraint is accepted, and the reduction at the call site takes the implementation's value
/// for that argument.
#[test]
pub fn test_equality_constraint_on_a_two_argument_associated_type() {
    let source = r#"
module Main;

trait c : Coll {
    type Conv c p;
    conv : c -> Conv c I64;
}

impl Array a : Coll {
    type Conv (Array a) p = p;
    conv = |_| 42;
}

show_conv : [c : Coll, Conv c I64 = e, e : ToString] c -> String;
show_conv = |x| x.conv.to_string;

main : IO ();
main = (
    assert_eq(|_|"", show_conv([1, 2, 3]), "42");;
    pure()
);
    "#;
    test_source(&source, Configuration::develop_mode());
}

/// An equality constraint is accepted only where the signature also assumes that its first argument
/// implements the trait the associated type belongs to.
#[test]
pub fn test_equality_constraint_whose_trait_is_not_assumed() {
    let source = r#"
module Main;

trait c : Coll {
    type Ele c;
    first : c -> Ele c;
}

impl Array a : Coll {
    type Ele (Array a) = a;
    first = |xs| xs.@(0);
}

bad : [Ele c = I64] c -> I64;
bad = |_| 0;

main : IO ();
main = println(bad([1, 2]).to_string);
    "#;
    test_source_fail(source, Configuration::develop_mode(), "is not assumed");
}

/// An equality constraint is accepted only where its first argument is assumed to implement the
/// trait: assuming the trait of another type variable leaves the equality invalid.
#[test]
pub fn test_equality_constraint_whose_trait_is_assumed_of_another_variable() {
    let source = r#"
module Main;

trait c : Coll {
    type Ele c;
    first : c -> Ele c;
}

impl Array a : Coll {
    type Ele (Array a) = a;
    first = |xs| xs.@(0);
}

bad : [d : Coll, Ele c = I64] c -> d -> I64;
bad = |_, _| 0;

main : IO ();
main = println(bad([1, 2], [true]).to_string);
    "#;
    test_source_fail(source, Configuration::develop_mode(), "is not assumed");
}

/// An equality constraint is accepted only where its first argument is assumed to implement the
/// trait the associated type belongs to: assuming that the variable implements another trait leaves
/// the equality invalid.
#[test]
pub fn test_equality_constraint_whose_variable_is_assumed_to_implement_another_trait() {
    let source = r#"
module Main;

trait c : Coll {
    type Ele c;
    first : c -> Ele c;
}

impl Array a : Coll {
    type Ele (Array a) = a;
    first = |xs| xs.@(0);
}

bad : [c : ToString, Ele c = I64] c -> I64;
bad = |_| 0;

main : IO ();
main = println(bad([1, 2]).to_string);
    "#;
    test_source_fail(
        source,
        Configuration::develop_mode(),
        "because `c : Main::Coll` is not assumed",
    );
}

/// The definition of an associated type in a trait takes the trait's type variable as its first
/// argument; a definition naming another type variable there is rejected.
#[test]
pub fn test_associated_type_defined_on_another_type_variable() {
    let source = r#"
module Main;

trait c : Coll {
    type Ele d;
    first : c -> Ele c;
}

impl Array a : Coll {
    type Ele (Array a) = a;
    first = |xs| xs.@(0);
}

main : IO ();
main = println([1, 2].first.to_string);
    "#;
    test_source_fail(
        source,
        Configuration::develop_mode(),
        "The definition of an associated type should be in the form",
    );
}

/// Two equality constraints giving one associated type application two different values are
/// rejected, which is what leaves the reduction of a type by the assumed equalities a single answer.
#[test]
pub fn test_two_equality_constraints_giving_one_application_two_values() {
    let source = r#"
module Main;

trait c : Coll {
    type Ele c;
    first : c -> Ele c;
}

impl Array a : Coll {
    type Ele (Array a) = a;
    first = |xs| xs.@(0);
}

bad : [c : Coll, Ele c = I64, Ele c = Bool] c -> I64;
bad = |_| 0;

main : IO ();
main = println(bad([1, 2]).to_string);
    "#;
    test_source_fail(
        source,
        Configuration::develop_mode(),
        "The equality constraints make `Main::Coll::Ele c` equal to both `Std::I64` and `Std::Bool`.",
    );
}

/// Two equality constraints giving one associated type application one value are accepted.
#[test]
pub fn test_two_equality_constraints_giving_one_application_one_value() {
    let source = r#"
module Main;

f : [c : Iterator, Item c = a, Item c = a] c -> a;
f = |it| it.advance.as_some.@1;

main : IO ();
main = assert_eq(|_| "", f([7].to_iter), 7);
    "#;
    test_source(source, Configuration::develop_mode());
}

/// Two implementations of a trait that declares an associated type and no value member are reported
/// as overlapping. This is the check that keeps such an associated type a single answer: a trait
/// with no value member contributes no global value for the checks that walk those to reach.
#[test]
pub fn test_overlapping_instances_of_a_trait_without_value_members() {
    let source = r#"
module Main;

type [f : *->*] Hoge f = unbox struct { d : f I64 };

trait c : Marker {
    type Tag c;
}

impl [f : *->*] Hoge f : Marker {
    type Tag (Hoge f) = I64;
}

impl Hoge Array : Marker {
    type Tag (Hoge Array) = Bool;
}

pick : [c : Marker, Tag c = t, t : ToString] c -> t -> String;
pick = |_, x| x.to_string;

main : IO ();
main = println(pick(Hoge { d : [1, 2] }, 42));
    "#;
    test_source_fail(
        source,
        Configuration::develop_mode(),
        "Two trait implementations for `Main::Marker` are overlapping.",
    );
}

/// Two values of one name whose constraints differ only in an equality on an associated type: the
/// one whose equality holds for the receiver is the one the overloading resolves to.
#[test]
pub fn test_equality_constraint_alone_resolves_the_overload() {
    let source = r##"
module Main;

trait c : Holder {
    type Held c;
}

type W a = unbox struct { x : a };

impl W a : Holder {
    type Held (W a) = I64;
}

namespace NS1 {
    f : [c : Holder, Held c = String] c -> I64;
    f = |_| 0;
}

namespace NS2 {
    f : [c : Holder, Held c = I64] c -> I64;
    f = |_| 1;
}

main : IO ();
main = (
    assert_eq(|_|"", (W { x : 1 }).f, 1);;
    pure()
);
    "##;
    test_source(&source, Configuration::develop_mode());
}

/// Equality constraints between associated types make them one type, however the equalities are
/// ordered.
#[test]
pub fn test_equality_constraints_between_associated_types() {
    let source = r##"
        module Main;

        first : [c : Iterator] c -> Item c;
        first = |it| it.advance.as_some.@1;

        f : [c : Iterator, d : Iterator, e : Iterator, Item c = Item d, Item d = Item e, Item e = I64]
            c -> d -> e -> I64;
        f = |x, y, z| first(x) + first(y) + first(z);

        g : [c : Iterator, d : Iterator, e : Iterator, Item e = I64, Item d = Item e, Item c = Item d]
            c -> d -> e -> I64;
        g = |x, y, z| first(x) + first(y) + first(z);

        main : IO ();
        main = (
            assert_eq(|_| "f", f([1].to_iter, [2].to_iter, Iterator::range(3, 4)), 6);;
            assert_eq(|_| "g", g([1].to_iter, [2].to_iter, Iterator::range(3, 4)), 6)
        );
    "##;
    test_source(&source, Configuration::develop_mode());
}

/// Equality constraints between associated types that lead from one application back to itself
/// make every application on the way one type.
#[test]
pub fn test_equality_constraints_between_associated_types_going_round() {
    let source = r##"
        module Main;

        first : [c : Iterator] c -> Item c;
        first = |it| it.advance.as_some.@1;

        f : [c : Iterator, d : Iterator, Item c = Item d, Item d = Item c, Item c : ToString]
            c -> d -> String;
        f = |x, y| first(x).to_string + first(y).to_string;

        main : IO ();
        main = assert_eq(|_| "", f([1].to_iter, [2].to_iter), "12");
    "##;
    test_source(&source, Configuration::develop_mode());
}

/// An equality constraint that makes an associated type application equal to a type containing
/// that application is rejected.
#[test]
pub fn test_equality_constraint_making_an_application_contain_itself_is_rejected() {
    let source = r##"
        module Main;

        f : [c : Iterator, Item c = Array (Item c)] c -> I64;
        f = |_| 0;

        main : IO ();
        main = println(f([1].to_iter).to_string);
    "##;
    test_source_fail(
        &source,
        Configuration::develop_mode(),
        "The equality constraints make `Std::Iterator::Item c` equal to \
         `Std::Array (Std::Iterator::Item c)`, which contains `Std::Iterator::Item c`.",
    );
}

/// An equality on an opaque type whose right side is the same associated type on the same opaque
/// type, so reducing that type asks for the reduction again.
#[test]
pub fn test_equality_on_an_opaque_type_naming_itself_is_reported() {
    let source = r##"
        module Main;

        f : [?out : Iterator, Item ?out = Item ?out] I64 -> ?out;
        f = |n| Iterator::range(0, n);

        main : IO ();
        main = println(f(3).to_array.to_string);
    "##;
    test_source_fail(&source, Configuration::develop_mode(), "is circular");
}

/// Two equalities on opaque types, each naming the associated type the other is on. Neither gives
/// its own type back, so the reduction moves between them without end.
#[test]
pub fn test_equalities_on_opaque_types_naming_each_other_are_reported() {
    let source = r##"
        module Main;

        g : [?a : Iterator, ?b : Iterator, Item ?a = Item ?b, Item ?b = Item ?a] I64 -> (?a, ?b);
        g = |n| (Iterator::range(0, n), Iterator::range(0, n));

        main : IO ();
        main = println(g(3).@0.to_array.to_string);
    "##;
    test_source_fail(&source, Configuration::develop_mode(), "is circular");
}

/// An equality on an opaque type whose right side carries the associated type it is on inside a
/// larger type, so each replacement leaves a larger type to reduce.
#[test]
pub fn test_equality_on_an_opaque_type_growing_at_each_step_is_reported() {
    let source = r##"
        module Main;

        h : [?out : Iterator, Item ?out = (I64, Item ?out)] I64 -> ?out;
        h = |n| Iterator::range(0, n).map(|x| (x, x));

        main : IO ();
        main = println(h(3).to_array.to_string);
    "##;
    test_source_fail(&source, Configuration::develop_mode(), "is circular");
}

/// An implementation that gives an associated type itself as its value, so reducing that type asks
/// for the reduction again.
#[test]
pub fn test_associated_type_implemented_as_itself_is_reported() {
    let source = r##"
        module Main;

        import Std::* hiding Indexable::Elem;

        trait a : HasElem { type Elem a; }

        impl Array a : HasElem {
            type Elem (Array a) = Elem (Array a);
        }

        g : [c : HasElem, Elem c = e] c -> e;
        g = |_| undefined("");

        main : IO ();
        main = ( let x : I64 = g([1, 2, 3]); println(x.to_string) );
    "##;
    test_source_fail(&source, Configuration::develop_mode(), "is circular");
}

/// An implementation whose associated type asks for the same associated type on a larger type, so
/// the reduction meets a type it has not met before at every step and ends at the depth the
/// compiler reduces to.
#[test]
pub fn test_associated_type_implemented_as_itself_on_a_larger_type_is_reported() {
    let source = r##"
        module Main;

        trait a : C {
            type El a;
            cval : a -> El a;
        }

        type Wrap a = box struct { x : a };

        impl I64 : C {
            type El I64 = I64;
            cval = |x| x;
        }

        impl [a : C] Wrap a : C {
            type El (Wrap a) = El (Wrap (Wrap a));
            cval = |_w| undefined("");
        }

        main : IO ();
        main = ( let _r = Wrap { x : 1 }.cval; println("ok") );
    "##;
    test_source_fail(&source, Configuration::develop_mode(), "grew too large");
}

/// An implementation that gives an associated type a value carrying that same associated type
/// inside a type constructor, so each replacement leaves a larger type to reduce.
#[test]
pub fn test_associated_type_implemented_as_itself_inside_a_type_constructor_is_reported() {
    let source = r##"
        module Main;

        trait a : C {
            type El a;
            cval : a -> El a;
        }

        impl I64 : C {
            type El I64 = Array (El I64);
            cval = |_x| [];
        }

        main : IO ();
        main = ( let _r = (5).cval; println("ok") );
    "##;
    test_source_fail(&source, Configuration::develop_mode(), "is circular");
}

/// The check that compares an implementation's type signature with the trait's reduces the types
/// it compares, and a reduction that does not end is an error of its own. It is reported as
/// itself: here the implementation's signature and the trait's are one and the same type, so
/// reading the failure as a disagreement between them says that a type differs from itself.
///
/// `main` leaves `cval` alone on purpose. A use of it would report the same reduction from the use
/// site, and the test would no longer say which check reported it.
#[test]
pub fn test_reduction_that_does_not_end_in_an_implementation_signature_is_reported() {
    let source = r##"
        module Main;

        trait a : C {
            type El a;
            cval : a -> El a;
        }

        impl I64 : C {
            type El I64 = Array (El I64);
            cval : I64 -> El I64 = |_x| [];
        }

        main : IO ();
        main = println("ok");
    "##;
    let errmsg = run_source_assert_failed(&source, Configuration::develop_mode());
    assert!(
        errmsg.contains("is circular"),
        "the reduction that does not end went unreported:\n{}",
        errmsg
    );
    assert!(
        !errmsg.contains("does not match trait definition"),
        "the reduction that does not end was reported as a signature that disagrees:\n{}",
        errmsg
    );
}

/// A reduction that closes on a round after a first step reports the round alone. Reducing
/// `Ta I64` leads to `Tb I64`, which leads back to itself through `Tc I64`; `Ta I64` is the step
/// that led in, and is not on the round.
#[test]
pub fn test_reduction_that_leads_round_after_a_first_step_reports_the_round() {
    let source = r##"
        module Main;

        trait a : A {
            type Ta a;
            aval : a -> Ta a;
        }

        trait a : B {
            type Tb a;
        }

        trait a : C {
            type Tc a;
        }

        impl I64 : A {
            type Ta I64 = Tb I64;
            aval = |_| undefined("");
        }

        impl I64 : B {
            type Tb I64 = Tc I64;
        }

        impl I64 : C {
            type Tc I64 = Tb I64;
        }

        main : IO ();
        main = ( let _r = (5).aval; println("ok") );
    "##;
    let errmsg = run_source_assert_failed(&source, Configuration::develop_mode());
    assert!(
        errmsg
            .contains("`Main::B::Tb Std::I64` -> `Main::C::Tc Std::I64` -> `Main::B::Tb Std::I64`"),
        "the round the reduction closes on went unreported:\n{}",
        errmsg
    );
    assert!(
        !errmsg.contains("Main::A::Ta"),
        "the step that led into the round was reported as part of it:\n{}",
        errmsg
    );
}

/// An equality constraint on an associated type that takes an argument beyond the type it is on,
/// whose value disagrees with what the implementation gives for those arguments. The arguments
/// stand for themselves, so the constraint cannot be deduced and the use of the member is reported.
#[test]
pub fn test_equality_on_an_extra_argument_that_the_implementation_denies_is_reported() {
    let source = r#"
        module Main;

        trait c : Paired {
            type Pair c x y;
            make_pair : c -> Pair c I64 Bool;
        }

        impl Array a : Paired {
            type Pair (Array a) x y = (x, y);
            make_pair = |_| (7, true);
        }

        swapped : [c : Paired, Pair c p q = (q, p)] c -> (Bool, I64);
        swapped = |c| c.make_pair;

        main : IO ();
        main = println(swapped([1, 2, 3]).to_string);
    "#;
    test_source_fail(
        &source,
        Configuration::develop_mode(),
        "cannot be deduced from assumptions",
    );
}

/// A reduction asked about a type already nested past the depth the compiler reduces to says where
/// that type is written. No equality has been applied, so the type itself is the only place the
/// report can point at, and a report that points nowhere reaches the user attached to the project
/// file rather than to the type.
#[test]
pub fn test_type_too_deep_to_reduce_is_reported_where_it_is_written() {
    let mut deep_ty = "I64".to_string();
    for _ in 0..499 {
        deep_ty = format!("({},)", deep_ty);
    }
    let source = format!(
        r##"
        module Main;

        trait a : C {{
            type El a;
            cval : a -> El a;
        }}

        impl I64 : C {{
            type El I64 = I64;
            cval = |x| x;
        }}

        f : El {} -> I64;
        f = |_| 0;

        main : IO ();
        main = println("ok");
    "##,
        deep_ty
    );
    let errmsg = run_source_assert_failed(&source, Configuration::develop_mode());
    assert!(
        errmsg.contains("is nested too deep"),
        "the type too deep to reduce went unreported:\n{}",
        errmsg
    );
    assert!(
        errmsg.contains(" in \""),
        "the report does not say where the type is written:\n{}",
        errmsg
    );
}

/// A type signature puts a trait constraint on an associated type application, and the body uses
/// the trait on values of that type.
#[test]
pub fn test_trait_constraint_on_an_associated_type() {
    let source = r##"
        module Main;

        show_first : [c : Iterator, Item c : ToString] c -> String;
        show_first = |it| it.advance.as_some.@1.to_string;

        main : IO ();
        main = assert_eq(|_| "", show_first([1, 2].to_iter), "1");
    "##;
    test_source(&source, Configuration::develop_mode());
}

/// A type signature puts a trait constraint and an equality constraint on associated type
/// applications nested in one another.
#[test]
pub fn test_constraints_on_nested_associated_types() {
    let source = r##"
        module Main;

        show_inner : [c : Iterator, Item c : Iterator, Item (Item c) : ToString] c -> String;
        show_inner = |it| it.advance.as_some.@1.advance.as_some.@1.to_string;

        sum_inner : [c : Iterator, Item c : Iterator, Item (Item c) = I64] c -> I64;
        sum_inner = |it| it.advance.as_some.@1.fold(0, add);

        main : IO ();
        main = (
            assert_eq(|_| "show_inner", show_inner([[5].to_iter].to_iter), "5");;
            assert_eq(|_| "sum_inner", sum_inner([[5, 6].to_iter].to_iter), 11)
        );
    "##;
    test_source(&source, Configuration::develop_mode());
}

/// The context of a trait implementation puts a trait constraint on an associated type
/// application, and the implementation uses the trait on values of that type.
#[test]
pub fn test_trait_constraint_on_an_associated_type_in_an_implementation_context() {
    let source = r##"
        module Main;

        type Bx a = box struct { v : a };

        impl [it : Iterator, Item it : ToString] Bx it : ToString {
            to_string = |b| b.@v.map(to_string).to_array.to_iter.join(",");
        }

        main : IO ();
        main = assert_eq(|_| "", Bx { v : [1, 2, 3].to_iter }.to_string, "1,2,3");
    "##;
    test_source(&source, Configuration::develop_mode());
}

/// A trait constraint on a type other than a type variable or an associated type application is
/// rejected.
#[test]
pub fn test_trait_constraint_on_a_type_constructor_application_is_rejected() {
    let source = r##"
        module Main;

        f : [Array a : ToString] a -> I64;
        f = |_| 0;

        main : IO ();
        main = println(f(0).to_string);
    "##;
    test_source_fail(
        &source,
        Configuration::develop_mode(),
        "A trait constraint has to be on a type variable or on an associated type, as in \
         `a : ToString` or `Item c : ToString`.",
    );
}

/// A trait constraint on an associated type of an opaque type states that the type the definition
/// hides there implements the trait, and a use site can rely on it.
#[test]
pub fn test_trait_constraint_on_an_associated_type_of_an_opaque_type() {
    let source = r##"
        module Main;

        numbers : [?it : Iterator, Item ?it : ToString] I64 -> ?it;
        numbers = |n| Iterator::range(0, n);

        main : IO ();
        main = assert_eq(|_| "", numbers(3).map(to_string).join(","), "0,1,2");
    "##;
    test_source(&source, Configuration::develop_mode());
}

/// Trait constraints on nested associated types of an opaque type state what the hidden types at
/// each depth implement, whichever order they are written in.
#[test]
pub fn test_trait_constraints_on_nested_associated_types_of_an_opaque_type() {
    for constraints in [
        "Item ?it : Iterator, Item (Item ?it) : ToString",
        "Item (Item ?it) : ToString, Item ?it : Iterator",
    ] {
        let source = format!(
            r##"
            module Main;

            nested : [?it : Iterator, {}] I64 -> ?it;
            nested = |n| Iterator::range(0, n).map(|k| Iterator::range(0, k));

            main : IO ();
            main = assert_eq(|_| "", nested(4).map(|it| it.map(to_string).join("+")).join(","), ",0,0+1,0+1+2");
        "##,
            constraints
        );
        test_source(&source, Configuration::develop_mode());
    }
}

/// A trait constraint on an associated type of kind `* -> *` of an opaque type states what the
/// hidden type constructor implements, and a use site can rely on it.
#[test]
pub fn test_trait_constraint_on_a_higher_kinded_associated_type_of_an_opaque_type() {
    let source = r##"
        module Main;

        trait c : Container {
            type Wrap c : * -> *;
            wrap : c -> Wrap c I64;
        }

        impl I64 : Container {
            type Wrap I64 = Option;
            wrap = |n| some(n);
        }

        wrapper : [?c : Container, Wrap ?c : Functor] I64 -> ?c;
        wrapper = |n| n;

        main : IO ();
        main = (eval wrapper(3).wrap.map(|x| x + 1); pure());
    "##;
    test_source(&source, Configuration::develop_mode());
}

/// A trait constraint on an associated type of an opaque type that an equality constraint gives
/// another opaque type is a trait constraint on that opaque type.
#[test]
pub fn test_trait_constraint_on_an_associated_type_given_an_opaque_type() {
    let source = r##"
        module Main;

        numbers : [?it : Iterator, Item ?it = ?e, Item ?it : ToString] I64 -> ?it;
        numbers = |n| Iterator::range(0, n);

        main : IO ();
        main = assert_eq(|_| "", numbers(3).map(to_string).join(","), "0,1,2");
    "##;
    test_source(&source, Configuration::develop_mode());
}

/// A use site that asks of an associated type of an opaque type more than the trait constraints on
/// it promise is reported with the associated type written as the signature writes it.
#[test]
pub fn test_use_site_report_writes_an_associated_type_of_an_opaque_type() {
    let cases = [
        (
            "numbers : [?it : Iterator, Item ?it : ToString] I64 -> ?it;\n\
             numbers = |n| Iterator::range(0, n);",
            "numbers(3).map(|x| x + 1).map(to_string).join(\",\")",
            "`Std::Iterator::Item Main::numbers::?it : Std::Add` cannot be deduced.",
        ),
        (
            "numbers : [?it : Iterator, Item ?it : Iterator, Item (Item ?it) : ToString] I64 -> ?it;\n\
             numbers = |n| Iterator::range(0, n).map(|k| Iterator::range(0, k));",
            "numbers(3).map(|it| it.map(|x| x + 1).map(to_string).join(\"+\")).join(\",\")",
            "`Std::Iterator::Item (Std::Iterator::Item Main::numbers::?it) : Std::Add` cannot be \
             deduced.",
        ),
        (
            "numbers : [?it : Iterator, Item ?it : ToString] a -> I64 -> ?it;\n\
             numbers = |_, n| Iterator::range(0, n);",
            "numbers(\"a\", 3).map(|x| x + 1).map(to_string).join(\",\")",
            "`Std::Iterator::Item (Main::numbers::?it Std::String) : Std::Add` cannot be deduced.",
        ),
    ];
    for (definition, use_, message) in cases {
        let source = format!(
            r##"
            module Main;

            {}

            main : IO ();
            main = println({});
        "##,
            definition, use_
        );
        test_source_fail(&source, Configuration::develop_mode(), message);
    }
}

/// A type required to equal an associated type of an opaque type of a value taking a type argument
/// is reported against the whole opaque type, written as the signature writes it.
#[test]
pub fn test_mismatch_with_an_associated_type_of_an_opaque_type_taking_a_type_argument() {
    let cases = [
        (
            "[?it : Iterator, Item ?it : ToString]",
            "`Std::Iterator::Item (Main::numbers::?it Std::String)` and \
             `Std::Result Std::String Std::I64` do not match.",
        ),
        (
            "[?it : Iterator, Item ?it = ?e, ?e : ToString]",
            "`Main::numbers::?e Std::String` and `Std::Result Std::String Std::I64` do not match.",
        ),
    ];
    for (constraints, message) in cases {
        let source = format!(
            r##"
            module Main;

            numbers : {} a -> I64 -> ?it;
            numbers = |_, n| Iterator::range(0, n);

            main : IO ();
            main = (
                let y : Result String I64 = numbers("s", 3).advance.as_some.@1;
                println(y.to_string)
            );
        "##,
            constraints
        );
        test_source_fail(&source, Configuration::develop_mode(), message);
    }
}

/// A definition giving the hidden associated type of an opaque type a type that contains it is
/// reported with that associated type written as the signature writes it.
#[test]
pub fn test_cycle_through_an_associated_type_of_an_opaque_type_is_reported_as_written() {
    let source = r##"
        module Main;

        f : [?it : Iterator, Item ?it : ToString] I64 -> ?it;
        f = |n| (
            let x = f(n - 1).advance.as_some.@1;
            Iterator::range(0, n).map(|_| [x])
        );

        main : IO ();
        main = println(f(3).map(to_string).join(","));
    "##;
    test_source_fail(
        &source,
        Configuration::develop_mode(),
        "The concrete type of the opaque type `Std::Iterator::Item Main::f::?it` cannot be \
         determined, because the definition gives it a type which contains that opaque type itself.",
    );
}

/// A cycle running through the hidden associated type of an opaque type and another opaque type is
/// reported with that associated type written as the signature writes it.
#[test]
pub fn test_cycle_of_two_opaque_types_through_an_associated_type_is_reported_as_written() {
    let source = r##"
        module Main;

        f : [?it : Iterator, Item ?it : ToString] I64 -> ?it;
        f = |n| Iterator::range(0, n).map(|_| [g(n - 1)]);

        g : [?a : ToString] I64 -> ?a;
        g = |n| [f(n - 1).advance.as_some.@1];

        main : IO ();
        main = println(g(3).to_string);
    "##;
    let errmsg = run_source_assert_failed(&source, Configuration::develop_mode());
    assert!(
        errmsg.contains("cannot be determined, because they are written in terms of each other"),
        "{}",
        errmsg
    );
    assert!(
        errmsg.contains("`Std::Iterator::Item Main::f::?it`"),
        "{}",
        errmsg
    );
    assert!(errmsg.contains("`Main::g::?a`"), "{}", errmsg);
}

/// A trait member declared with a trait constraint on an associated type of an opaque type is
/// implemented with a signature written the same way, with the constraint written on an opaque
/// type that an equality gives the associated type, and with no signature.
#[test]
pub fn test_trait_member_with_a_trait_constraint_on_an_associated_type_of_an_opaque_type() {
    let source = r##"
        module Main;

        trait c : Items {
            items : [?it : Iterator, Item ?it : ToString] c -> ?it;
        }

        impl I64 : Items {
            items : [?out : Iterator, Item ?out : ToString] I64 -> ?out;
            items = |n| Iterator::range(0, n);
        }

        impl String : Items {
            items : [?it : Iterator, Item ?it = ?e, ?e : ToString] String -> ?it;
            items = |s| [s, s].to_iter;
        }

        impl Bool : Items {
            items = |b| [b, !b].to_iter;
        }

        main : IO ();
        main = (
            assert_eq(|_| "", items(3).map(to_string).join(","), "0,1,2");;
            assert_eq(|_| "", items("a").map(to_string).join(","), "a,a");;
            assert_eq(|_| "", items(true).map(to_string).join(","), "true,false")
        );
    "##;
    test_source(&source, Configuration::develop_mode());
}

/// An implementation whose signature disagrees with a trait member declared with a trait constraint
/// on an associated type of an opaque type is reported with both signatures as they are written.
#[test]
pub fn test_impl_signature_disagreeing_with_a_trait_constraint_on_an_associated_type_of_an_opaque_type(
) {
    let source = r##"
        module Main;

        trait c : Items {
            items : [?it : Iterator, Item ?it : ToString] c -> ?it;
        }

        impl I64 : Items {
            items : [?out : Iterator, Item ?out = I64] I64 -> ?out;
            items = |n| Iterator::range(0, n);
        }

        main : IO ();
        main = println(items(3).map(to_string).join(","));
    "##;
    test_source_fail(
        &source,
        Configuration::develop_mode(),
        "Expected: `[?it : Std::Iterator, Std::Iterator::Item ?it : Std::ToString] Std::I64 -> ?it`\n\
         Found: `[?out : Std::Iterator, Std::Iterator::Item ?out = Std::I64] Std::I64 -> ?out`",
    );
}

/// A trait constraint on a nested associated type of an opaque type, as `Item (Item ?out)`, is
/// rejected where the signature does not assume `Item ?out : Iterator`, and the error writes both
/// as the signature writes them.
#[test]
pub fn test_trait_constraint_on_a_nested_associated_type_of_an_opaque_type_needs_the_inner_constraint(
) {
    let source = r##"
        module Main;

        f : [?out : Iterator, it : Iterator, Item (Item ?out) : ToString] it -> ?out;
        f = |it| it;

        main : IO ();
        main = println(f([1].to_iter).advance.as_some.@1.to_string);
    "##;
    test_source_fail(
        &source,
        Configuration::develop_mode(),
        "The associated type application `Std::Iterator::Item (Std::Iterator::Item ?out)` is \
         invalid here because `Std::Iterator::Item ?out : Std::Iterator` is not assumed.",
    );
}

/// A trait constraint on an associated type of an opaque type that an equality constraint gives a
/// type other than an opaque type is rejected, with a hint that writes the constraint in terms of
/// that type or drops it.
#[test]
pub fn test_trait_constraint_on_an_associated_type_of_an_opaque_type_given_another_type_is_rejected(
) {
    let cases = [
        (
            "Item ?out = Item it, Item ?out : ToString",
            "The trait constraint `Std::Iterator::Item ?out : Std::ToString` is not allowed, \
             because the equality constraint `Std::Iterator::Item ?out = Std::Iterator::Item it` \
             gives `Std::Iterator::Item ?out` a type other than an opaque type.\nHINT: Write the \
             trait constraint in terms of the type the equality constraint \
             `Std::Iterator::Item ?out = Std::Iterator::Item it` gives, as in \
             `Std::Iterator::Item it : Std::ToString`.",
        ),
        (
            "Item ?out = a, Item it = a, Item ?out : ToString",
            "The trait constraint `Std::Iterator::Item ?out : Std::ToString` is not allowed, \
             because the equality constraint `Std::Iterator::Item ?out = a` gives \
             `Std::Iterator::Item ?out` a type other than an opaque type.\nHINT: Write the trait \
             constraint in terms of the type the equality constraint \
             `Std::Iterator::Item ?out = a` gives, as in `a : Std::ToString`.",
        ),
        (
            "Item ?out = I64, Item ?out : ToString",
            "The trait constraint `Std::Iterator::Item ?out : Std::ToString` is not allowed, \
             because the equality constraint `Std::Iterator::Item ?out = Std::I64` gives \
             `Std::Iterator::Item ?out` a type other than an opaque type.\nHINT: Remove the trait \
             constraint. The equality constraint `Std::Iterator::Item ?out = Std::I64` shows the \
             use site the type, and with it the traits the type implements.",
        ),
        (
            "Item ?out = Array I64, Item (Item ?out) : ToString",
            "The trait constraint `Std::Iterator::Item (Std::Iterator::Item ?out) : Std::ToString` \
             is not allowed, because the equality constraint \
             `Std::Iterator::Item ?out = Std::Array Std::I64` gives `Std::Iterator::Item ?out` a \
             type other than an opaque type.\nHINT: Remove the trait constraint. The equality \
             constraint `Std::Iterator::Item ?out = Std::Array Std::I64` shows the use site the \
             type, and with it the traits the type implements.",
        ),
    ];
    for (constraints, message) in cases {
        let source = format!(
            r##"
            module Main;

            f : [?out : Iterator, it : Iterator, {}] it -> ?out;
            f = |it| it;

            main : IO ();
            main = println(f([1].to_iter).advance.as_some.@1.to_string);
        "##,
            constraints
        );
        test_source_fail(&source, Configuration::develop_mode(), message);
    }
}

/// A trait constraint on an associated type of an opaque type that takes arguments after the
/// opaque type, with no equality constraint giving it a type, is rejected, and so is one on an
/// associated type whose first argument is not the opaque type.
#[test]
pub fn test_trait_constraint_on_an_associated_type_of_an_opaque_type_with_further_arguments_is_rejected(
) {
    let cases = [
        (
            "Rebuild ?c I64 : ToString",
            "The trait constraint `Main::Rebuildable::Rebuild ?c Std::I64 : Std::ToString` is not \
             allowed, because `Main::Rebuildable::Rebuild ?c Std::I64` has arguments after the \
             opaque type, and no equality constraint gives it a type.",
        ),
        (
            "Rebuild d ?c : ToString",
            "The trait constraint `Main::Rebuildable::Rebuild d ?c : Std::ToString` is not \
             allowed, because it is on an associated type of an opaque type.",
        ),
    ];
    for (constraint, message) in cases {
        let source = format!(
            r##"
            module Main;

            trait c : Rebuildable {{
                type Rebuild c a;
            }}

            impl Array a : Rebuildable {{
                type Rebuild (Array a) b = Array b;
            }}

            make : [?c : Rebuildable, d : Rebuildable, {}] d -> I64 -> ?c;
            make = |_, n| [n];

            main : IO ();
            main = (eval make([true], 1); pure());
        "##,
            constraint
        );
        test_source_fail(&source, Configuration::develop_mode(), message);
    }
}

/// An associated type application in a constraint whose first argument is written as a type
/// constructor application, or as an associated type application applied to a further type, is
/// rejected, naming that argument.
#[test]
pub fn test_associated_type_on_a_type_constructor_application_in_a_constraint_is_rejected() {
    let cases = [
        (
            "Item (Array a) : ToString",
            "The associated type application `Std::Iterator::Item (Std::Array a)` is not allowed \
             in a constraint, because its first argument `Std::Array a` is neither a type variable \
             nor an associated type application.",
        ),
        (
            "Item (Item a a) : ToString",
            "The associated type application `Std::Iterator::Item (Std::Iterator::Item a a)` is \
             not allowed in a constraint, because its first argument `Std::Iterator::Item a a` is \
             neither a type variable nor an associated type application.",
        ),
    ];
    for (constraint, message) in cases {
        let source = format!(
            r##"
            module Main;

            f : [a : Iterator, {}] a -> I64;
            f = |_| 0;

            main : IO ();
            main = println(f([1].to_iter).to_string);
        "##,
            constraint
        );
        test_source_fail(&source, Configuration::develop_mode(), message);
    }
}

/// An associated type application whose first argument the equality constraints make equal to a
/// type constructor application is rejected.
#[test]
pub fn test_associated_type_on_an_application_equal_to_a_type_constructor_application_is_rejected()
{
    let source = r##"
        module Main;

        f : [c : Iterator, Item c = Array b, Item (Item c) = I64] c -> b -> I64;
        f = |_, _| 0;

        main : IO ();
        main = println(f([[1]].to_iter, 0).to_string);
    "##;
    test_source_fail(
        &source,
        Configuration::develop_mode(),
        "The associated type application `Std::Iterator::Item (Std::Iterator::Item c)` is not \
         allowed, because the equality constraints make its first argument \
         `Std::Iterator::Item c` equal to `Std::Array b`, which is not a type variable.",
    );
}

/// A trait constraint on an associated type application is accepted only where the signature also
/// assumes that the first argument of the application implements the trait of the associated
/// type.
#[test]
pub fn test_trait_constraint_on_an_associated_type_needs_its_trait_assumed() {
    let source = r##"
        module Main;

        f : [Item c : ToString] c -> I64;
        f = |_| 0;

        main : IO ();
        main = println(f([1].to_iter).to_string);
    "##;
    test_source_fail(
        &source,
        Configuration::develop_mode(),
        "The associated type application `Std::Iterator::Item c` is invalid here because \
         `c : Std::Iterator` is not assumed.",
    );
}

/// A type error in a body whose signature constrains an associated type names that associated
/// type as the signature writes it.
#[test]
pub fn test_type_error_names_a_constrained_associated_type_as_written() {
    let source = r##"
        module Main;

        f : [c : Iterator, Item c : ToString] c -> Bool;
        f = |it| it.advance.as_some.@1 == it.advance.as_some.@1;

        main : IO ();
        main = println(f([1].to_iter).to_string);
    "##;
    test_source_fail(
        &source,
        Configuration::develop_mode(),
        "`Std::Iterator::Item c : Std::Eq` cannot be deduced.",
    );
}

/// The report that an implementation's type signature disagrees with the trait's writes the
/// constraints on associated types as the signatures write them.
#[test]
pub fn test_implementation_signature_mismatch_writes_associated_type_constraints() {
    let source = r##"
        module Main;

        trait a : Foo {
            foo : [c : Iterator, Item c : ToString] c -> a -> String;
        }

        impl I64 : Foo {
            foo : [c : Iterator, Item c : Eq] c -> I64 -> String;
            foo = |_, x| x.to_string;
        }

        main : IO ();
        main = println(foo([1].to_iter, 3));
    "##;
    test_source_fail(
        &source,
        Configuration::develop_mode(),
        "Expected: `[Std::Iterator::Item c : Std::ToString, c : Std::Iterator] c -> Std::I64 -> \
         Std::String`\nFound: `[Std::Iterator::Item c : Std::Eq, c : Std::Iterator] c -> \
         Std::I64 -> Std::String`",
    );
}

/// Equality constraints that make the first arguments of two nested associated type applications
/// equal make the two applications one type, whether the equality between the first arguments
/// comes before or after the constraints on the nested applications.
#[test]
pub fn test_equality_constraints_making_nested_associated_types_one_type() {
    let source = r##"
        module Main;

        first : [c : Iterator] c -> Item c;
        first = |it| it.advance.as_some.@1;

        f : [a : Iterator, b : Iterator, Item a : Iterator,
             Item (Item a) = I64, Item (Item b) = I64, Item a = Item b] a -> b -> I64;
        f = |x, y| first(first(x)) + first(first(y));

        g : [a : Iterator, b : Iterator, Item a : Iterator,
             Item a = Item b, Item (Item a) = I64, Item (Item b) = I64] a -> b -> I64;
        g = |x, y| first(first(x)) + first(first(y));

        main : IO ();
        main = (
            assert_eq(|_| "f", f([[1].to_iter].to_iter, [[2].to_iter].to_iter), 3);;
            assert_eq(|_| "g", g([[1].to_iter].to_iter, [[2].to_iter].to_iter), 3)
        );
    "##;
    test_source(&source, Configuration::develop_mode());
}

/// Equality constraints that make the first arguments of two nested associated type applications
/// equal, and give the two applications different types, are rejected.
#[test]
pub fn test_equality_constraints_giving_merged_nested_associated_types_two_values_are_rejected() {
    let source = r##"
        module Main;

        f : [a : Iterator, b : Iterator, Item a : Iterator,
             Item (Item a) = I64, Item (Item b) = Bool, Item a = Item b] a -> b -> I64;
        f = |_, _| 0;

        main : IO ();
        main = println(f([[1].to_iter].to_iter, [[true].to_iter].to_iter).to_string);
    "##;
    test_source_fail(&source, Configuration::develop_mode(), "equal to both");
}

/// Constraints on an associated type of kind `* -> *`: a trait constraint on it, and an equality
/// between two such associated types.
#[test]
pub fn test_constraints_on_higher_kinded_associated_types() {
    let source = r##"
        module Main;

        trait [m : * -> *] m : MyTrait {
            type MyResult m : * -> *;
            some_method : m a -> IO (MyResult m a);
        }

        impl IOFail : MyTrait {
            type MyResult IOFail = Result ErrMsg;
            some_method = |iofail| iofail.to_result;
        }

        impl Option : MyTrait {
            type MyResult Option = Result ErrMsg;
            some_method = |opt| pure $ opt.map_or(err("none"), ok);
        }

        mapped : [m : MyTrait, MyResult m : Functor] (a -> b) -> m a -> IO (MyResult m b);
        mapped = |f, ma| ma.some_method.map(map(f));

        second : [m : MyTrait, n : MyTrait, MyResult m = MyResult n] m a -> n a -> IO (MyResult m a);
        second = |_, y| y.some_method;

        main : IO ();
        main = (
            let iof : IOFail I64 = pure(42);
            assert_eq(|_| "mapped", *iof.mapped(to_string), ok("42"));;
            assert_eq(|_| "second", *second(iof, some(2)), ok(2))
        );
    "##;
    test_source(&source, Configuration::develop_mode());
}

/// A trait constraint naming a trait alias on an associated type application gives the body every
/// trait the alias stands for.
#[test]
pub fn test_trait_alias_constraint_on_associated_type() {
    let source = r##"
        module Main;

        trait Shown = ToString + Eq;

        show_alias : [c : Iterator, Item c : Shown] c -> String;
        show_alias = |it| let x = it.advance.as_some.@1; if x == x { x.to_string } else { "" };

        main : IO ();
        main = assert_eq(|_| "alias", show_alias([2].to_iter), "2");
    "##;
    test_source(&source, Configuration::develop_mode());
}

/// A signature with thirty trait constraints on associated types, each of which the compiler gives
/// a type variable of its own, is accepted and runs.
#[test]
pub fn test_many_trait_constraints_on_associated_types() {
    let vars: Vec<String> = (0..30).map(|k| format!("i{}", k)).collect();
    let constraints = vars
        .iter()
        .map(|v| format!("{} : Iterator", v))
        .chain(vars.iter().map(|v| format!("Item {} : ToString", v)))
        .collect::<Vec<_>>()
        .join(", ");
    let source = format!(
        r##"
        module Main;

        show_last : [{constraints}] {params} -> String;
        show_last = |{args}| {last}.advance.as_some.@1.to_string;

        main : IO ();
        main = assert_eq(|_| "", show_last({iters}), "29");
    "##,
        constraints = constraints,
        params = vars.join(" -> "),
        args = vars.join(", "),
        last = vars.last().unwrap(),
        iters = (0..30)
            .map(|k| format!("[{}].to_iter", k))
            .collect::<Vec<_>>()
            .join(", "),
    );
    test_source(&source, Configuration::develop_mode());
}

/// Two equality constraints on one associated type of an opaque type are reported, whether they
/// give it one type or two.
#[test]
pub fn test_two_equalities_on_an_associated_type_of_an_opaque_type() {
    for values in [("I64", "I64"), ("I64", "Bool")] {
        let source = format!(
            r##"
            module Main;

            count_up : [?it : Iterator, Item ?it = {}, Item ?it = {}] I64 -> ?it;
            count_up = |n| Iterator::range(0, n);

            main : IO ();
            main = assert_eq(|_| "", count_up(3).fold(0, add), 3);
        "##,
            values.0, values.1
        );
        test_source_fail(
            &source,
            Configuration::develop_mode(),
            "Multiple equality constraints on one associated type of an opaque type are not \
             allowed.",
        );
    }
}

/// An implementation of a trait member whose type has an opaque type may write its signature with
/// a trait constraint on an associated type where the trait writes a type variable with the trait
/// constraint: the two signatures agree, whether or not the type the implementation hides holds
/// that associated type.
#[test]
pub fn test_impl_signature_of_an_opaque_member_with_a_trait_constraint_on_an_associated_type() {
    let source = r##"
        module Main;

        trait c : Counter {
            count_after : [?it : Iterator, Item ?it = I64, d : Iterator, Item d = e, e : ToString] c -> d -> ?it;
        }

        impl I64 : Counter {
            count_after : [?it : Iterator, Item ?it = I64, d : Iterator, Item d : ToString] I64 -> d -> ?it;
            count_after = |n, it| Iterator::range(0, n + it.advance.as_some.@1.to_string.get_size);
        }

        impl Bool : Counter {
            count_after : [?it : Iterator, Item ?it = I64, d : Iterator, Item d : ToString] Bool -> d -> ?it;
            count_after = |_, it| it.map(|x| x.to_string.get_size);
        }

        main : IO ();
        main = (
            assert_eq(|_| "I64", Counter::count_after(1, ["ab"].to_iter).fold(0, add), 3);;
            assert_eq(|_| "Bool", Counter::count_after(true, ["ab", "c"].to_iter).fold(0, add), 3)
        );
    "##;
    test_source(&source, Configuration::develop_mode());
}

/// An equality constraint giving an associated type of kind `*` a type variable that a trait
/// constraint gives kind `*->*` is reported at the equality, with both kinds.
#[test]
pub fn test_kind_mismatch_on_the_value_of_an_equality_constraint() {
    let source = r##"
        module Main;

        first_count : [c : Iterator, a : Functor, Item c = a] c -> I64;
        first_count = |_| 0;

        main : IO ();
        main = assert_eq(|_| "", first_count([1].to_iter), 0);
    "##;
    test_source_fail(
        &source,
        Configuration::develop_mode(),
        "Kind mismatch in `a`. Expect: *, found: *->*.",
    );
}

/// Equality constraints that give one associated type application two values, which hold
/// applications of their own, are reported with the values as written, and with the pair of types
/// that cannot be made equal where it lies inside them.
#[test]
pub fn test_equality_constraints_failing_inside_the_values_they_give() {
    let cases = [
        (
            "Item c = (Item d, I64), Item c = (Array (Item d), I64)",
            "The equality constraints make `Std::Iterator::Item c` equal to both \
             `(Std::Iterator::Item d, Std::I64)` and `(Std::Array (Std::Iterator::Item d), Std::I64)`, \
             and so make `Std::Iterator::Item d` equal to `Std::Array (Std::Iterator::Item d)`, which \
             contains `Std::Iterator::Item d`.",
        ),
        (
            "Item c = (Item d, Item d), Item c = (Bool, I64)",
            "The equality constraints make `Std::Iterator::Item c` equal to both \
             `(Std::Iterator::Item d, Std::Iterator::Item d)` and `(Std::Bool, Std::I64)`.",
        ),
    ];
    for (equalities, message) in cases {
        let source = format!(
            r##"
            module Main;

            f : [c : Iterator, d : Iterator, {}] c -> d -> I64;
            f = |_, _| 0;

            main : IO ();
            main = println(f([(1, 2)].to_iter, [1].to_iter).to_string);
        "##,
            equalities
        );
        test_source_fail(&source, Configuration::develop_mode(), message);
    }
}

/// Two equality constraints on one associated type of an opaque type are reported where they write
/// different formal parameters for its extra argument.
#[test]
pub fn test_two_equalities_on_a_higher_arity_associated_type_of_an_opaque_type() {
    let source = r##"
        module Main;

        trait c : Rebuildable {
            type Rebuild c a;
        }

        impl Array a : Rebuildable {
            type Rebuild (Array a) b = Array b;
        }

        make_rebuildable : [?c : Rebuildable, Rebuild ?c a = Array a, Rebuild ?c b = Array b] () -> ?c;
        make_rebuildable = |_| [1, 2, 3];

        main : IO ();
        main = (eval make_rebuildable(); pure());
    "##;
    test_source_fail(
        &source,
        Configuration::develop_mode(),
        "Multiple equality constraints on one associated type of an opaque type are not allowed.",
    );
}

/// The hint for a trait constraint on an associated type application of an opaque type gives the
/// formal parameters of the equality constraint on it the arguments the application writes.
#[test]
pub fn test_hint_for_a_constraint_on_a_higher_arity_associated_type_of_an_opaque_type() {
    let source = r##"
        module Main;

        trait c : Rebuildable {
            type Rebuild c a;
        }

        impl Array a : Rebuildable {
            type Rebuild (Array a) b = b;
        }

        make_rebuildable : [?c : Rebuildable, Rebuild ?c b = b, Rebuild ?c a : ToString] a -> ?c;
        make_rebuildable = |_| [1, 2, 3];

        main : IO ();
        main = (eval make_rebuildable(1); pure());
    "##;
    test_source_fail(
        &source,
        Configuration::develop_mode(),
        "HINT: Write the trait constraint in terms of the type the equality constraint \
         `Main::Rebuildable::Rebuild ?c b = b` gives, as in `a : Std::ToString`.",
    );
}

/// An implementation of a trait member whose type has an opaque type may write trait constraints on
/// two associated types where the trait writes type variables with the trait constraints, and each
/// use of the member finds the implementation's opaque type.
#[test]
pub fn test_impl_signature_of_an_opaque_member_with_trait_constraints_on_two_associated_types() {
    let source = r##"
        module Main;

        trait c : Counter {
            count_after : [?it : Iterator, Item ?it = I64, d : Iterator, Item d = e, e : ToString, f : Iterator, Item f = g, g : ToString] c -> d -> f -> ?it;
        }

        impl I64 : Counter {
            count_after : [?it : Iterator, Item ?it = I64, d : Iterator, Item d : ToString, f : Iterator, Item f : ToString] I64 -> d -> f -> ?it;
            count_after = |n, it, jt| Iterator::range(0, n + it.advance.as_some.@1.to_string.get_size + jt.advance.as_some.@1.to_string.get_size);
        }

        main : IO ();
        main = assert_eq(|_| "", Counter::count_after(1, ["ab"].to_iter, [100].to_iter).fold(0, add), 15);
    "##;
    test_source(&source, Configuration::develop_mode());
}

/// A trait constraint on an associated type application whose first argument is a type constructor
/// applied to an opaque type, as in `Item (Array ?it) : ToString`, is reported for that first
/// argument, which is neither a type variable nor an associated type application.
#[test]
pub fn test_trait_constraint_on_an_application_unfit_for_constraints_involving_an_opaque_type() {
    let source = r##"
        module Main;

        count_up : [?it : Iterator, Item (Array ?it) : ToString] I64 -> ?it;
        count_up = |n| Iterator::range(0, n);

        main : IO ();
        main = assert_eq(|_| "", count_up(3).fold(0, add), 3);
    "##;
    test_source_fail(
        &source,
        Configuration::develop_mode(),
        "The associated type application `Std::Iterator::Item (Std::Array ?it)` is not allowed in a \
         constraint, because its first argument `Std::Array ?it` is neither a type variable nor an \
         associated type application.",
    );
}

/// A signature whose equality on an opaque type has a concrete type as an extra argument, and which
/// also writes a trait constraint on that associated type with other extra arguments, is rejected
/// with a diagnostic.
#[test]
pub fn test_trait_constraint_on_an_opaque_associated_type_beside_an_equality_with_a_concrete_parameter(
) {
    let source = r##"
        module Main;

        import Std::* hiding Indexable::Elem;

        trait c : Rebuildable {
            type Elem c;
            type Rebuild c a;
            rebuild : (Elem c -> a) -> c -> Rebuild c a;
        }

        foo : [?c : Rebuildable, Elem ?c = a, Rebuild ?c I64 = Array I64, Rebuild ?c Bool : ToString] Array a -> ?c;
        foo = |arr| arr;

        main : IO ();
        main = assert_eq(|_| "", foo([1]).rebuild(|x| x).get_size, 1);
    "##;
    test_source_fail(
        &source,
        Configuration::develop_mode(),
        "Extra arguments on the left side of an equality constraint involving an opaque type must \
         be type variables.",
    );
}

/// The hidden associated types of two opaque types of one value are two types, even where the
/// definition gives them one concrete type.
#[test]
pub fn test_hidden_associated_types_of_two_opaque_types_differ() {
    let source = r##"
        module Main;

        two : [?a : Iterator, ?b : Iterator, Item ?a : ToString, Item ?b : ToString] I64 -> (?a, ?b);
        two = |n| (Iterator::range(0, n), Iterator::range(0, n));

        main : IO ();
        main = (
            let (a, b) = two(2);
            println([a.advance.as_some.@1, b.advance.as_some.@1].map(to_string).to_string)
        );
    "##;
    test_source_fail(
        &source,
        Configuration::develop_mode(),
        "`Std::Iterator::Item Main::two::?b` and `Std::Iterator::Item Main::two::?a` do not match.",
    );
}
