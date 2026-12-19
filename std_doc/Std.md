# Std

Defined in std-doc@1.7.0

Module `Std` provides basic types, traits and values.

This module is special in the sense that:

- It is always imported implicitly. If you don't want to import some or all of entities in this module, you should write `import Std {...entities...}` explicitly.
- It contains built-in types or values which are defined or implemented directly by Fix compiler, not by Fix source code.

NOTE on tuples:
The tuple types `Std::TupleN` are defined on demand, i.e., if the user uses N-tuple in the source code,
the compiler generates definition `TupleN` and related functions / trait implementations.
The document for `Std` module describes about them up to N=3, but you can use larger tuples in the same way.

## Values

### namespace Std

#### compose

Type: `(a -> b) -> (b -> c) -> a -> c`

Composes two functions. Composition operators `<<` and `>>` is translated to use of `compose`.

##### Parameters

* `first` - The first function to be composed.
* `second` - The second function to be composed.

##### Examples

```fix
let add_then_double = add(1) >> mul(2);
assert_eq(|_|"", add_then_double(3), 8);;
assert_eq(|_|"", compose(add(1), mul(2))(3), 8)
```

#### fix

Type: `((a -> b) -> a -> b) -> a -> b`

`fix` enables you to make a recursive function locally.

The idiom is `fix $ |loop, arg| -> {loop_body}`. In `{loop_body}`, you can call `loop` to make a recursion.

Example:
```fix
main : IO ();
main = (
    let fact = fix $ |loop, n| if n == 0 { 1 } else { n * loop (n-1) };
    println $ fact(5).to_string // evaluates to 5 * 4 * 3 * 2 * 1 = 120
);
```

#### loop

Type: `s -> (s -> Std::LoopState s r) -> r`

`loop` enables you to make a loop. `LoopState` is a union type defined as follows:

```fix
type LoopState s r = unbox union { continue : s, break : r };
```

`loop` takes two arguments: the initial state of the loop `s0` and the loop body function `body`.
It first calls `body` on `s0`.
If `body` returns `break(r)`, then the loop ends and returns `r` as the result.
If `body` returns `continue(s)`, then the loop calls again `body` on `s`.

##### Parameters

* `s0` - The initial state of the loop.
* `body` - The loop body function. It takes the current state of the loop and returns either `continue(s)` or `break(r)`.

##### Examples

```fix
let sum = loop((0, 0), |(i, sum)|
    if i == 100 { break $ sum };
    continue $ (i + 1, sum + i)
);
assert_eq(|_|"", sum, 4950) // 0 + 1 + ... + 99
```

#### loop_m

Type: `[m : Std::Monad] s -> (s -> m (Std::LoopState s r)) -> m r`

Monadic loop function. This is similar to `loop` but can be used to perform monadic action at each loop.

It is convenient to use `continue_m` and `break_m` to create monadic loop body function.

The following program prints "Hello World! (i)" for i = 0, 1, 2.

```fix
main : IO ();
main = (
    loop_m(0, |i| (
        if i == 3 { break_m $ () };
        println("Hello World! (" + i.to_string + ")");;
        continue_m $ i + 1
    ))
);
```

##### Parameters

* `s0` - The initial state of the loop.
* `body` - The body of the loop. It takes the current state and returns a monadic action that produces a new state or a break value.

#### mark_threaded

**Deprecated**: Use `Std::FFI::pack_for_thread` instead.

Type: `a -> a`

Puts the reference counters of all values reachable from the given value into multi-threaded mode.

This function is deprecated. Use `Std::FFI::pack_for_thread` instead: it changes the mode and returns the pointer to hand over in one call, so no operation can come between the two.

Building a program that calls this function requires multi-threading to be enabled by the `--threaded` compiler option or by the `threaded` field of the project file of the program being built.

##### Using this function

Code that still uses this function hands a value over by calling `Std::FFI::boxed_to_retained_ptr` on what this function returns, wrapping a value of an unboxed type in `Std::Box` first. **Pass the value this function returns straight to `Std::FFI::boxed_to_retained_ptr`, and do nothing else with it in between**: an operation on the value, reading it included, can put the object back into single-threaded mode. Each time a value is sent to another thread, pass it through this function again, even if the value came from another thread.

##### Parameters

* `value` - The value to make multi-threaded.

#### undefined

Type: `Std::String -> a`

Generates an undefined value.

Calling this function prints `msg` to the stderr, flush stderr, and aborts the program (calls `abort` in libc).
Since `undefined(msg)` has generic type `a`, you can put it anywhere and it will be type-checked.

This is useful when you want to write a placeholder that will be implemented later:

```fix
truth : I64;
truth = undefined("I will implement the truth later.");
```

Another use case is aborting the program when a certain branch of the code should not be reached:

```fix
if condition {
    // Do something.
} else {
    undefined("This branch should not be reached.");
}
```

When the `--no-runtime-check` option is enabled, the compiler assumes that the program will never reach `undefined`.
This may lead to improved performance by eliminating branches like the one in the above example,
but if the program does reach `undefined`, it will result in undefined behavior.

##### Parameters

* `msg` - The message to print to the stderr when the undefined value is reached.

#### unsafe_is_unique

Type: `[a : Std::Boxed] a -> (Std::Bool, a)`

This function checks if a boxed value is uniquely referenced by a name, and returns the result paired with the given value itself.

The `[a : Boxed]` constraint was added in Fix 1.5.0. Before 1.5.0 the constraint was absent and this returned `true` for any unboxed value.

Example: 
```fix
type Resource = box struct { id : I64 };

main : IO ();
main = (
    // For a boxed value, it returns true if the value isn't used later.
    let res = Resource { id : 42 };
    let (unique, res) = res.unsafe_is_unique;
    let use = res.@id; // This `res` is the one returned by `unsafe_is_unique`, not the one passed to it.
    eval use; // `eval` ensures that the computation of `use` is not optimized away
    assert_eq(|_|"fail: res is shared", unique, true);;

    // For a boxed value, it returns false if the value will be used later.
    let res = Resource { id : 42 };
    let (unique, _) = res.unsafe_is_unique;
    let use = res.@id;
    eval use; // `eval` ensures that the computation of `use` is not optimized away
    assert_eq(|_|"fail: res is unique", unique, false);;

    pure()
);
```

To test the uniqueness of a boxed value held in a field of an *unbox* struct (a common wrapper shape, e.g. an unbox struct holding a `Destructor`), act on that field with `unsafe_is_unique` as the `(Bool, _)`-functor action:

```fix
// `Wrap` is unboxed, so `unsafe_is_unique` cannot be called on it directly; what matters is the
// sharing of the boxed field `_0`, recovered by acting on the field.
type Wrap = unbox struct { _0 : SomeBoxedType };
is_field_unique : Wrap -> (Bool, Wrap);
is_field_unique = |w| w.act__0(unsafe_is_unique);
```

Extracting the field with `w.@_0` and calling `unsafe_is_unique` on it works only when `w` is not used afterwards (the extraction then moves the field out); if `w` is used later the extraction retains the field, and the answer is always `false`. Acting on the field is correct regardless.

NOTE: Changing outputs of your function depending on uniqueness breaks the referential transparency of the function. If you want to assert that a value is unique, consider using `Debug::assert_unique` instead.

NOTE: This function's return value may change depending on the optimization level. This is because optimizations may eliminate unnecessary computations and change a value from being shared to being unique.

##### Parameters

* `value` - The value to check for uniqueness.

#### with_retained

Type: `(a -> b) -> a -> b`

`x.with_retained(f)` runs `f` with retained `x`. 
It is guaranteed that `x` is keep alive until `with_retained` is finished, even after `f` has finished using `x` in it. 

A typical use case of this function is the implementation of `Std::FFI::Destructor::borrow`.

##### Parameters

* `f` - The function to run with the retained value.
* `x` - The value to retain.

### namespace Std::Add

#### add

Type: `[a : Std::Add] a -> a -> a`

Trait member of `Std::Add`

Adds two values. An expression `x + y` is translated to `add(x, y)`.

##### Parameters

* `lhs`
* `rhs`

### namespace Std::Array

#### @

Type: `Std::I64 -> Std::Array a -> a`

Gets an element of an array at the specified index.

##### Parameters

* `i` - The index of the element to get.
* `array` - The array to get the element from.

#### @capacity

Type: `Std::Array a -> Std::I64`

Gets the capacity of an array.

The capacity of an array is the number of elements that can be stored in the currently allocated memory region.
Up to this number of elements, you can add elements without additional memory allocation.
If you try to add more elements than this number, the array will automatically reallocate memory,
which may be a costly operation.

##### Parameters

* `array` - The array to get the capacity of.

#### @size

Type: `Std::Array a -> Std::I64`

Gets the size of an array.

##### Parameters

* `array` - The array to get the size from.

#### act

Type: `[f : Std::Functor] Std::I64 -> (a -> f a) -> Std::Array a -> f (Std::Array a)`

Modifies an array by a functorial action.

Semantically, `arr.act(idx, fun)` is equivalent to `fun(arr.@(idx)).map(|elm| arr.set(idx, elm))`.

This function can be defined for any functor `f` in general, but it is easier to understand the behavior when `f` is a monad:
the monadic action `act(idx, fun, arr)` first performs `fun(arr.@(idx))` to get a value `elm`, and returns a pure value `arr.set(idx, elm)`.

If you call `arr.act(idx, fun)` when both of `arr` and `arr.@(idx)` are unique, it is assured that `fun` receives the unique value.

If you call `act` on an array which is shared, this function clones the given array when inserting the result of your action into the array.
This means that you don't need to pay cloning cost when your action failed, as expected.

##### Parameters

* `i` - The index of the element to be acted on.
* `action` - The functorial action to be performed on the element at index `i`.
* `array` - The array.

##### Examples

```fix
let halve = |x| if x % 2 == 0 { some(x / 2) } else { none() };
assert_eq(|_|"", [4, 6, 8].act(1, halve), some([4, 3, 8]));;
assert_eq(|_|"", [4, 5, 8].act(1, halve), none()) // the action failed on the element
```

#### append

Type: `Std::Array a -> Std::Array a -> Std::Array a`

Appends an array to an array.

Note: Since `a1.append(a2)` puts `a2` after `a1`, `append(lhs, rhs)` puts `lhs` after `rhs`.

##### Parameters

* `second` - The array to be appended.
* `first` - The array to which `second` is appended.

##### Examples

```fix
assert_eq(|_|"", [1, 2].append([3, 4]), [1, 2, 3, 4])
```

#### borrow_elements

Type: `(Std::Ptr -> b) -> Std::Array a -> b`

Calls a function with a pointer to the first element of the array's element buffer.

The array is borrowed for the duration of the call, so the pointer is valid only while `f` runs. The pointer must not be used to mutate the array; to do that, use `mutate_elements`.

##### Parameters

* `f` - The function to call with the pointer to the first element.
* `x` - The array whose elements are borrowed.

#### borrow_elements_io

Type: `(Std::Ptr -> Std::IO b) -> Std::Array a -> Std::IO b`

Calls an IO action with a pointer to the first element of the array.

The array is borrowed for the duration of the action, so the pointer is valid only while it runs.
It is not allowed to mutate the array through the borrowed pointer; to do that, use `mutate_elements`.

##### Parameters

* `act` - The IO action to call with the pointer to the first element.
* `array` - The array whose elements are borrowed.

#### dedup

Type: `[a : Std::Eq] Std::Array a -> Std::Array a`

Remove consecutive duplicates from an array.

##### Parameters

* `arr` - The input array.

##### Examples

```fix
assert_eq(|_|"", [1,1,2,2,3].dedup, [1,2,3]);;
assert_eq(|_|"", [1,2,1,2].dedup, [1,2,1,2]) // non-consecutive duplicates are kept
```

#### empty

Type: `Std::I64 -> Std::Array a`

Creates an empty array with specified capacity.

##### Parameters

* `capacity` - The number of elements the array can hold without allocating more space. If negative, or so large that the elements exceed the address space, the program will abort.

#### fill

Type: `Std::I64 -> a -> Std::Array a`

Creates an array of the specified size filled with the initial value.

The capacity is set to the same value as the size.

##### Parameters

* `size` - The number of elements in the array. If negative, or so large that the elements exceed the address space, the program will abort.
* `value` - The value to fill the array with.

##### Examples

```fix
assert_eq(|_|"", fill(3, 'a'), ['a', 'a', 'a'])
```

#### find_by

Type: `(a -> Std::Bool) -> Std::Array a -> Std::Option Std::I64`

Finds the first index at which the element satisfies a condition.

##### Parameters

* `cond` - The condition to be satisfied.
* `array` - The array to be searched.

#### from_iter

Type: `[it : Std::Iterator, Std::Iterator::Item it = a] it -> Std::Array a`

Create an array from an iterator.

##### Parameters

* `it` - The iterator to be converted to an array.

#### from_map

Type: `Std::I64 -> (Std::I64 -> a) -> Std::Array a`

Creates an array by a mapping function.

##### Parameters

* `size` - The size of the array to be created.
* `map` - The mapping function. It takes an index and returns the value at that index.

#### get_capacity

**Deprecated**: Use `Std::Array::@capacity` instead.

Type: `Std::Array a -> Std::I64`

Deprecated alias for `Std::Array::@capacity`.

#### get_first

Type: `Std::Array a -> Std::Option a`

Gets the first element of an array. Returns none if the array is empty.

##### Parameters

* `arr` - The array.

#### get_last

Type: `Std::Array a -> Std::Option a`

Gets the last element of an array. Returns none if the array is empty.

##### Parameters

* `arr` - The array.

#### get_size

**Deprecated**: Use `Std::Array::@size` instead.

Type: `Std::Array a -> Std::I64`

Deprecated alias for `Std::Array::@size`.

#### get_sub

Type: `Std::I64 -> Std::I64 -> Std::Array a -> Std::Array a`

`arr.get_sub(start, end)` returns an array `[ arr.@(i) | i ∈ [start, end) ]`.

`start` and `end` are clamped to the range `[0, arr.@size]`.

##### Parameters

* `start` - The start index of the subarray.
* `end` - The end index of the subarray.
* `array` - The array to be sliced.

#### is_empty

Type: `Std::Array a -> Std::Bool`

Gets whether the array is empty.

##### Parameters

* `array` - The array to be checked.

#### mod

Type: `Std::I64 -> (a -> a) -> Std::Array a -> Std::Array a`

Updates an array by applying a function to the element at the specified index.

If the array is shared when the result of the function is written into it, this function clones the array.
The function may read the array: a reference to the array that the function holds is released when the function returns, so the result is written in place if the array is unique by then.

If you call `arr.mod(i, f)` when both of `arr` and `arr.@(i)` are unique, it is assured that `f` receives the element value which is unique.

##### Parameters

* `i` - The index of the element to modify.
* `modifier` - The function to apply to the element.
* `array` - The array to modify.

#### mutate_elements

Type: `(Std::Ptr -> Std::IO b) -> Std::Array a -> (Std::Array a, b)`

`arr.mutate_elements(io)` gets a pointer `ptr` to the first element of `arr`, executes `io(ptr)`,
and then returns the mutated `arr` paired with the result of `io(ptr)`.

The IO action `io(ptr)` is expected to modify the elements of `arr` through the obtained pointer.
Do not perform any IO operations other than mutating the elements of `arr`.

This function first clones the array if it is shared. The pointer is valid only while `io` runs.

NOTE:
The result of a global value's initializer must not include a boxed value that existed before the initializer started, except the values of other global values.
So, inside an initializer, do not use the pointer to write such a value into the array (for example, one given to C with `boxed_to_retained_ptr`). Doing so is undefined behavior.

##### Parameters

* `act` - The action to perform on the pointer to the first element.
* `array` - The array to mutate.

#### mutate_elements_io

Type: `(Std::Ptr -> Std::IO b) -> Std::Array a -> Std::IO (Std::Array a, b)`

`arr.mutate_elements_io(io)` gets a pointer `ptr` to the first element of `arr`, executes `io(ptr)`,
and then returns the mutated `arr` paired with the result of `io(ptr)`.

Similar to `mutate_elements`, but this function is used when you want to run the IO action in the existing IO context.

##### Parameters

* `act` - The action to perform on the pointer to the first element.
* `array` - The array to mutate.

#### mutate_elements_ios

Type: `(Std::Ptr -> Std::IO b) -> Std::Array a -> Std::IO::IOState -> (Std::IO::IOState, (Std::Array a, b))`

Internal implementation of the `mutate_elements` and `mutate_elements_io` functions.

##### Parameters

* `act` - The action to perform on the pointer to the first element.
* `array` - The array to mutate.
* `ios` - The `IOState` to thread through the action.

#### pop_back

Type: `Std::Array a -> Std::Array a`

Pops an element at the back of an array.
If the array is empty, this function does nothing.

##### Parameters

* `array` - The array to be popped.

#### push_back

Type: `a -> Std::Array a -> Std::Array a`

Pushes an element to the back of an array.

##### Parameters

* `element` - The element to be pushed.
* `array` - The array to which the element is pushed.

#### reserve

Type: `Std::I64 -> Std::Array a -> Std::Array a`

Reserves the memory region for an array.

##### Parameters

* `capacity` - The capacity to be reserved. If so large that the elements exceed the address space, the program will abort.
* `array` - The array to be reserved.

#### resize

Type: `Std::I64 -> a -> Std::Array a -> Std::Array a`

Resizes an array to the given size, filling with the given value if the new size is larger than the current size,
or truncating if the new size is smaller than the current size.

##### Parameters

* `new_size` - The new size of the array.
* `fill_value` - The value to fill if the new size is larger than the current size.
* `array` - The array to be resized.

#### reverse

Type: `Std::Array a -> Std::Array a`

Reverse an array.

##### Parameters

- `array` - The array to be reversed.

#### search_partition_point

Type: `(a -> Std::Bool) -> Std::Array a -> Std::I64`

`arr.search_partition_point(pred)` returns an index x such that `pred` is true on [0, x) and false on [x, n) by binary search.

When we put an order on `Bool` as `false < true`, `pred` must be monotonically decreasing on `arr`.

The returned value x satisfies 0 <= x <= `arr.@size`. If `arr` is empty, it returns 0.

##### Parameters

* `predicate` - The predicate function.
* `array` - The array to be searched.

##### Examples

```fix
assert_eq(|_|"", [1, 3, 5, 7].search_partition_point(|x| x < 5), 2) // the index of the first element not less than 5
```

#### set

Type: `Std::I64 -> a -> Std::Array a -> Std::Array a`

Updates an array by setting a value as the element at the specified index.

This function clones the given array if it is shared.

##### Parameters

* `i` - The index of the element to set.
* `value` - The value to set the element to.
* `array` - The array to modify.

#### sort

Type: `[a : Std::LessThan] Std::Array a -> Std::Array a`

Sort by `LessThan` trait.

Note: this can be an unstable sort.

##### Parameters

- `arr`: An array of elements to be sorted.

#### sort_by

Type: `((a, a) -> Std::Bool) -> Std::Array a -> Std::Array a`

Sort by a "less than" comparator.

Note: this can be an unstable sort.

##### Parameters

- `less_than`: A function that takes two elements and returns true if the first is
  less than the second.
- `arr`: An array of elements to be sorted.

##### Examples

```fix
assert_eq(|_|"", [3, 1, 2].sort_by(|(lhs, rhs)| lhs > rhs), [3, 2, 1]) // descending
```

#### sort_stable

Type: `[a : Std::LessThan] Std::Array a -> Std::Array a`

Stable sort by `LessThan` trait.

Implemented by merge sort, which allocates an array as large as the one being sorted.

##### Parameters

- `arr`: An array of elements to be sorted.

#### sort_stable_by

Type: `((a, a) -> Std::Bool) -> Std::Array a -> Std::Array a`

Stable sort by a "less than" comparator.

Implemented by merge sort, which allocates an array as large as the one being sorted.

##### Parameters

* `less_than` - The comparator function.
* `array` - The array to be sorted.

##### Examples

```fix
let pairs = [(2, "a"), (1, "b"), (2, "c"), (1, "d")];
let sorted = pairs.sort_stable_by(|(lhs, rhs)| lhs.@0 < rhs.@0);
assert_eq(|_|"", sorted, [(1, "b"), (1, "d"), (2, "a"), (2, "c")]) // equal keys keep their order
```

#### swap

Type: `Std::I64 -> Std::I64 -> Std::Array a -> Std::Array a`

Swaps the two elements of an array at indices `i` and `j`.

This function clones the given array if it is shared.

##### Parameters

* `i` - The index of the first element.
* `j` - The index of the second element.
* `array` - The array to modify.

#### to_iter

Type: `[?it : Std::Iterator, Std::Iterator::Item ?it = a] Std::Array a -> ?it`

Converts an array to an iterator.

##### Parameters

* `array` - The array to be converted.

#### truncate

Type: `Std::I64 -> Std::Array a -> Std::Array a`

Truncates an array, keeping the given number of first elements.

`truncate(len, arr)` does nothing if `len >= arr.@size`.

##### Parameters

* `new_length` - The number of elements to be kept.
* `array` - The array to be truncated.

#### unsafe_get_bounds_unchecked

Type: `Std::I64 -> Std::Array a -> a`

Gets the element of an array at the specified index, omitting the bounds check.

The caller must ensure `idx` is in range `[0, size)`; an out-of-range index causes undefined behavior. Alternatively, write the program with `@`, test it with the bounds checks on, and build it with `--no-runtime-check` where it needs the speed; that option removes the bounds checks of every array access.

##### Parameters

* `idx` - The index of the element to get.
* `array` - The array to get the element from.

#### unsafe_set_bounds_unchecked

Type: `Std::I64 -> a -> Std::Array a -> Std::Array a`

Sets an element of an array at the specified index, omitting the bounds check.

This function clones the given array if it is shared, and releases the element previously at the index. The caller must ensure `idx` is in range `[0, size)`; an out-of-range index causes undefined behavior. Alternatively, write the program with `set`, test it with the bounds checks on, and build it with `--no-runtime-check` where it needs the speed; that option removes the bounds checks of every array access.

##### Parameters

* `idx` - The index of the element to set.
* `value` - The value to set.
* `array` - The array to modify.

#### unsafe_swap_bounds_unchecked

Type: `Std::I64 -> Std::I64 -> Std::Array a -> Std::Array a`

Swaps the two elements of an array at indices `i` and `j`, omitting the bounds check.

This function clones the given array if it is shared. The caller must ensure `i` and `j` are in range `[0, size)`; an out-of-range index causes undefined behavior. Alternatively, write the program with `swap`, test it with the bounds checks on, and build it with `--no-runtime-check` where it needs the speed; that option removes the bounds checks of every array access.

##### Parameters

* `i` - The index of the first element.
* `j` - The index of the second element.
* `array` - The array to modify.

### namespace Std::Box

#### make

Type: `a -> Std::Box a`

### namespace Std::Debug

#### assert

Type: `Std::Lazy Std::String -> Std::Bool -> Std::IO ()`

Asserts that a condition (boolean value) is true.

If the assertion failed, prints a message to the stderr and aborts the program.

##### Parameters

* `lazy_msg`
* `condition`

#### assert_eq

Type: `[a : Std::Eq] Std::Lazy Std::String -> a -> a -> Std::IO ()`

Asserts that two values are equal.

If the assertion failed, prints a message to the stderr and aborts the program.

##### Parameters

* `lazy_msg`
* `lhs`
* `rhs`

#### assert_unique

Type: `[a : Std::Boxed] Std::Lazy Std::String -> a -> a`

Asserts that the given boxed value is unique, and returns the given value.
If the assertion failed, prints a message to the stderr and aborts the program.

An `Array` is unboxed, but it keeps its elements in reference-counted heap memory. To
assert that an array's element storage is uniquely referenced, use `assert_unique_array`.

The `[a : Boxed]` constraint was added in Fix 1.5.0. Before 1.5.0 the constraint was absent
and this treated any unboxed value as unique, so it never aborted for an unboxed argument.

This function should be limited to temporary use for debugging purposes and should be removed from the final code.

##### Parameters

* `lazy_msg`
* `value`

#### assert_unique_array

Type: `Std::Lazy Std::String -> Std::Array a -> Std::Array a`

Asserts that the storage buffer of the given array is uniquely referenced (not shared),
and returns the array. If the assertion failed, prints a message to the stderr and aborts
the program.

This function should be limited to temporary use for debugging purposes and should be removed from the final code.

##### Parameters

* `lazy_msg`
* `array`

#### consumed_time_while_io

Type: `Std::IO a -> Std::IO (a, Std::F64)`

Get clocks (cpu time) elapsed while executing an I/O action.

##### Parameters

* `action`

#### consumed_time_while_lazy

Type: `Std::Lazy a -> (a, Std::F64)`

Get clocks (cpu time) elapsed while evaluating a lazy value.

NOTE: This function is not pure and should only be used for temporary debugging purposes.

##### Parameters

* `lazy_value`

#### debug_eprint

Type: `Std::String -> ()`

Prints a string to stderr and flushes.

NOTE: This function is not pure and should only be used for temporary debugging purposes.

##### Parameters

* `msg` - The string to be printed.

#### debug_eprintf

Type: `[args : Std::FormatArgs] args -> Std::String -> ()`

Same as `eprintf`, but runs outside `IO` and flushes the standard error, like `debug_eprint`.

NOTE: This function is not pure and should only be used for temporary debugging purposes.

##### Parameters

* `values` - The values to write, in order.
* `template` - The template.

#### debug_eprintfln

Type: `[args : Std::FormatArgs] args -> Std::String -> ()`

Same as `eprintfln`, but runs outside `IO` and flushes the standard error, like
`debug_eprintln`.

NOTE: This function is not pure and should only be used for temporary debugging purposes.

##### Parameters

* `values` - The values to write, in order.
* `template` - The template.

#### debug_eprintln

Type: `Std::String -> ()`

Prints a string followed by a newline to stderr and flushes.

NOTE: This function is not pure and should only be used for temporary debugging purposes.

##### Parameters

* `msg` - The string to be printed.

#### debug_print

Type: `Std::String -> ()`

Prints a string to stdout and flushes.

NOTE: This function is not pure and should only be used for temporary debugging purposes.

##### Parameters

* `msg` - The string to be printed.

#### debug_printf

Type: `[args : Std::FormatArgs] args -> Std::String -> ()`

Same as `printf`, but runs outside `IO` and flushes the standard output, like `debug_print`.

NOTE: This function is not pure and should only be used for temporary debugging purposes.

##### Parameters

* `values` - The values to write, in order.
* `template` - The template.

#### debug_printfln

Type: `[args : Std::FormatArgs] args -> Std::String -> ()`

Same as `printfln`, but runs outside `IO` and flushes the standard output, like
`debug_println`.

NOTE: This function is not pure and should only be used for temporary debugging purposes.

##### Parameters

* `values` - The values to write, in order.
* `template` - The template.

#### debug_println

Type: `Std::String -> ()`

Prints a string followed by a newline to stdout and flushes.

NOTE: This function is not pure and should only be used for temporary debugging purposes.

##### Parameters

* `msg` - The string to be printed.

### namespace Std::Div

#### div

Type: `[a : Std::Div] a -> a -> a`

Trait member of `Std::Div`

Divides a value by another value. An expression `x / y` is translated to `div(x, y)`.

##### Parameters

* `lhs`
* `rhs`

### namespace Std::Eq

#### eq

Type: `[a : Std::Eq] a -> a -> Std::Bool`

Trait member of `Std::Eq`

Checks equality of two values. An expression `x == y` is translated to `eq(x, y)`.

##### Parameters

* `lhs`
* `rhs`

### namespace Std::F32

#### abs

Type: `Std::F32 -> Std::F32`

#### from_bits

Type: `Std::U32 -> Std::F32`

The number whose bits in the IEEE 754 binary format are `bits`: an `F64` from a `U64`, and an `F32` from a `U32`. `F64::from_bits(0x3FF0000000000000_U64)` is `1.0`.

Every value of `bits` is the bits of a number: a finite number, an infinity or a NaN. `bits.from_bits.to_bits` is `bits`, including the sign and the other bits of a NaN. An arithmetic operation on a NaN may change those bits, so they are kept only while the NaN passes through no operation.

##### Parameters

* `bits` - The bits of the number.

#### infinity

Type: `Std::F32`

The infinity value for the given floating point type.

#### quiet_nan

Type: `Std::F32`

A floating number represented by `01...1` in binary.

#### to_CChar

**Deprecated**: Use the trait member `ToCChar::c_char` instead.

Type: `Std::F32 -> Std::FFI::CChar`

Casts a value of `F32` into a value of `CChar`.

#### to_CDouble

**Deprecated**: Use the trait member `ToCDouble::c_double` instead.

Type: `Std::F32 -> Std::FFI::CDouble`

Casts a value of `F32` into a value of `CDouble`.

#### to_CFloat

**Deprecated**: Use the trait member `ToCFloat::c_float` instead.

Type: `Std::F32 -> Std::FFI::CFloat`

Casts a value of `F32` into a value of `CFloat`.

#### to_CInt

**Deprecated**: Use the trait member `ToCInt::c_int` instead.

Type: `Std::F32 -> Std::FFI::CInt`

Casts a value of `F32` into a value of `CInt`.

#### to_CLong

**Deprecated**: Use the trait member `ToCLong::c_long` instead.

Type: `Std::F32 -> Std::FFI::CLong`

Casts a value of `F32` into a value of `CLong`.

#### to_CLongLong

**Deprecated**: Use the trait member `ToCLongLong::c_long_long` instead.

Type: `Std::F32 -> Std::FFI::CLongLong`

Casts a value of `F32` into a value of `CLongLong`.

#### to_CShort

**Deprecated**: Use the trait member `ToCShort::c_short` instead.

Type: `Std::F32 -> Std::FFI::CShort`

Casts a value of `F32` into a value of `CShort`.

#### to_CSizeT

**Deprecated**: Use the trait member `ToCSizeT::c_size_t` instead.

Type: `Std::F32 -> Std::FFI::CSizeT`

Casts a value of `F32` into a value of `CSizeT`.

#### to_CUnsignedChar

**Deprecated**: Use the trait member `ToCUnsignedChar::c_unsigned_char` instead.

Type: `Std::F32 -> Std::FFI::CUnsignedChar`

Casts a value of `F32` into a value of `CUnsignedChar`.

#### to_CUnsignedInt

**Deprecated**: Use the trait member `ToCUnsignedInt::c_unsigned_int` instead.

Type: `Std::F32 -> Std::FFI::CUnsignedInt`

Casts a value of `F32` into a value of `CUnsignedInt`.

#### to_CUnsignedLong

**Deprecated**: Use the trait member `ToCUnsignedLong::c_unsigned_long` instead.

Type: `Std::F32 -> Std::FFI::CUnsignedLong`

Casts a value of `F32` into a value of `CUnsignedLong`.

#### to_CUnsignedLongLong

**Deprecated**: Use the trait member `ToCUnsignedLongLong::c_unsigned_long_long` instead.

Type: `Std::F32 -> Std::FFI::CUnsignedLongLong`

Casts a value of `F32` into a value of `CUnsignedLongLong`.

#### to_CUnsignedShort

**Deprecated**: Use the trait member `ToCUnsignedShort::c_unsigned_short` instead.

Type: `Std::F32 -> Std::FFI::CUnsignedShort`

Casts a value of `F32` into a value of `CUnsignedShort`.

#### to_F32

**Deprecated**: Use the trait member `ToF32::f32` instead.

Type: `Std::F32 -> Std::F32`

Casts a value of `F32` into a value of `F32`.

#### to_F64

**Deprecated**: Use the trait member `ToF64::f64` instead.

Type: `Std::F32 -> Std::F64`

Casts a value of `F32` into a value of `F64`.

#### to_I16

**Deprecated**: Use the trait member `ToI16::i16` instead.

Type: `Std::F32 -> Std::I16`

Casts a value of `F32` into a value of `I16`.

#### to_I32

**Deprecated**: Use the trait member `ToI32::i32` instead.

Type: `Std::F32 -> Std::I32`

Casts a value of `F32` into a value of `I32`.

#### to_I64

**Deprecated**: Use the trait member `ToI64::i64` instead.

Type: `Std::F32 -> Std::I64`

Casts a value of `F32` into a value of `I64`.

#### to_I8

**Deprecated**: Use the trait member `ToI8::i8` instead.

Type: `Std::F32 -> Std::I8`

Casts a value of `F32` into a value of `I8`.

#### to_U16

**Deprecated**: Use the trait member `ToU16::u16` instead.

Type: `Std::F32 -> Std::U16`

Casts a value of `F32` into a value of `U16`.

#### to_U32

**Deprecated**: Use the trait member `ToU32::u32` instead.

Type: `Std::F32 -> Std::U32`

Casts a value of `F32` into a value of `U32`.

#### to_U64

**Deprecated**: Use the trait member `ToU64::u64` instead.

Type: `Std::F32 -> Std::U64`

Casts a value of `F32` into a value of `U64`.

#### to_U8

**Deprecated**: Use the trait member `ToU8::u8` instead.

Type: `Std::F32 -> Std::U8`

Casts a value of `F32` into a value of `U8`.

#### to_bits

Type: `Std::F32 -> Std::U32`

The bits of `v` in the IEEE 754 binary format, as an unsigned integer of the same width: a `U64` for an `F64`, and a `U32` for an `F32`. `1.0.to_bits` is `0x3FF0000000000000_U64`, and `-0.0.to_bits` is `0x8000000000000000_U64`.

`from_bits` reads the bits back: `v.to_bits.from_bits` has the bits of `v`.

##### Parameters

* `v` - The number whose bits are read.

#### to_string_exp

Type: `Std::F32 -> Std::String`

Writes this number with one digit before the point, six after it, and a power of ten, as
`to_string_exp_precision(6_U8)` does: `123.456_F32` is written `1.234560e2`.

#### to_string_exp_precision

Type: `Std::U8 -> Std::F32 -> Std::String`

Writes this number with one digit before the point, `prec` digits after it, and a power of
ten. The last digit is rounded to the nearest, a tie to the even one.

With `prec` 0, no point is written.

##### Parameters

* `prec` - The number of digits after the point.
* `v` - The number to write.

##### Examples

```fix
assert_eq(|_|"", 123.456_F32.to_string_exp_precision(2_U8), "1.23e2");;
assert_eq(|_|"", 0.0123_F32.to_string_exp_precision(1_U8), "1.2e-2");;
assert_eq(|_|"", 123.456_F32.to_string_exp_precision(0_U8), "1e2")
```

#### to_string_precision

Type: `Std::U8 -> Std::F32 -> Std::String`

Writes this number positionally with `prec` digits after the point. The last digit is
rounded to the nearest, a tie to the even one.

With `prec` 0, no point is written.

##### Parameters

* `prec` - The number of digits after the point.
* `v` - The number to write.

##### Examples

```fix
assert_eq(|_|"", 3.14159_F32.to_string_precision(2_U8), "3.14");;
assert_eq(|_|"", 2.5_F32.to_string_precision(0_U8), "2")
```

#### with_exp_precision

Type: `Std::U8 -> Std::F32 -> Std::Format::WithExpPrecision Std::F32`

Wraps `v` so that `format` writes it with one digit before the decimal point, `precision`
digits after it, and a power of ten, as `F32::to_string_exp_precision` does.

##### Examples

```fix
assert_eq(|_|"", "{}".format((123.456_F32.with_exp_precision(2_U8),)), "1.23e2")
```

##### Parameters

* `precision` - The number of digits after the decimal point.
* `v` - The number.

#### with_precision

Type: `Std::U8 -> Std::F32 -> Std::Format::WithPrecision Std::F32`

Wraps `v` so that `format` writes it with `precision` digits after the decimal point, as
`F32::to_string_precision` does.

##### Examples

```fix
assert_eq(|_|"", "{}".format((3.14159_F32.with_precision(2_U8),)), "3.14")
```

##### Parameters

* `precision` - The number of digits after the decimal point.
* `v` - The number.

### namespace Std::F64

#### abs

Type: `Std::F64 -> Std::F64`

#### from_bits

Type: `Std::U64 -> Std::F64`

The number whose bits in the IEEE 754 binary format are `bits`: an `F64` from a `U64`, and an `F32` from a `U32`. `F64::from_bits(0x3FF0000000000000_U64)` is `1.0`.

Every value of `bits` is the bits of a number: a finite number, an infinity or a NaN. `bits.from_bits.to_bits` is `bits`, including the sign and the other bits of a NaN. An arithmetic operation on a NaN may change those bits, so they are kept only while the NaN passes through no operation.

##### Parameters

* `bits` - The bits of the number.

#### infinity

Type: `Std::F64`

The infinity value for the given floating point type.

#### quiet_nan

Type: `Std::F64`

A floating number represented by `01...1` in binary.

#### to_CChar

**Deprecated**: Use the trait member `ToCChar::c_char` instead.

Type: `Std::F64 -> Std::FFI::CChar`

Casts a value of `F64` into a value of `CChar`.

#### to_CDouble

**Deprecated**: Use the trait member `ToCDouble::c_double` instead.

Type: `Std::F64 -> Std::FFI::CDouble`

Casts a value of `F64` into a value of `CDouble`.

#### to_CFloat

**Deprecated**: Use the trait member `ToCFloat::c_float` instead.

Type: `Std::F64 -> Std::FFI::CFloat`

Casts a value of `F64` into a value of `CFloat`.

#### to_CInt

**Deprecated**: Use the trait member `ToCInt::c_int` instead.

Type: `Std::F64 -> Std::FFI::CInt`

Casts a value of `F64` into a value of `CInt`.

#### to_CLong

**Deprecated**: Use the trait member `ToCLong::c_long` instead.

Type: `Std::F64 -> Std::FFI::CLong`

Casts a value of `F64` into a value of `CLong`.

#### to_CLongLong

**Deprecated**: Use the trait member `ToCLongLong::c_long_long` instead.

Type: `Std::F64 -> Std::FFI::CLongLong`

Casts a value of `F64` into a value of `CLongLong`.

#### to_CShort

**Deprecated**: Use the trait member `ToCShort::c_short` instead.

Type: `Std::F64 -> Std::FFI::CShort`

Casts a value of `F64` into a value of `CShort`.

#### to_CSizeT

**Deprecated**: Use the trait member `ToCSizeT::c_size_t` instead.

Type: `Std::F64 -> Std::FFI::CSizeT`

Casts a value of `F64` into a value of `CSizeT`.

#### to_CUnsignedChar

**Deprecated**: Use the trait member `ToCUnsignedChar::c_unsigned_char` instead.

Type: `Std::F64 -> Std::FFI::CUnsignedChar`

Casts a value of `F64` into a value of `CUnsignedChar`.

#### to_CUnsignedInt

**Deprecated**: Use the trait member `ToCUnsignedInt::c_unsigned_int` instead.

Type: `Std::F64 -> Std::FFI::CUnsignedInt`

Casts a value of `F64` into a value of `CUnsignedInt`.

#### to_CUnsignedLong

**Deprecated**: Use the trait member `ToCUnsignedLong::c_unsigned_long` instead.

Type: `Std::F64 -> Std::FFI::CUnsignedLong`

Casts a value of `F64` into a value of `CUnsignedLong`.

#### to_CUnsignedLongLong

**Deprecated**: Use the trait member `ToCUnsignedLongLong::c_unsigned_long_long` instead.

Type: `Std::F64 -> Std::FFI::CUnsignedLongLong`

Casts a value of `F64` into a value of `CUnsignedLongLong`.

#### to_CUnsignedShort

**Deprecated**: Use the trait member `ToCUnsignedShort::c_unsigned_short` instead.

Type: `Std::F64 -> Std::FFI::CUnsignedShort`

Casts a value of `F64` into a value of `CUnsignedShort`.

#### to_F32

**Deprecated**: Use the trait member `ToF32::f32` instead.

Type: `Std::F64 -> Std::F32`

Casts a value of `F64` into a value of `F32`.

#### to_F64

**Deprecated**: Use the trait member `ToF64::f64` instead.

Type: `Std::F64 -> Std::F64`

Casts a value of `F64` into a value of `F64`.

#### to_I16

**Deprecated**: Use the trait member `ToI16::i16` instead.

Type: `Std::F64 -> Std::I16`

Casts a value of `F64` into a value of `I16`.

#### to_I32

**Deprecated**: Use the trait member `ToI32::i32` instead.

Type: `Std::F64 -> Std::I32`

Casts a value of `F64` into a value of `I32`.

#### to_I64

**Deprecated**: Use the trait member `ToI64::i64` instead.

Type: `Std::F64 -> Std::I64`

Casts a value of `F64` into a value of `I64`.

#### to_I8

**Deprecated**: Use the trait member `ToI8::i8` instead.

Type: `Std::F64 -> Std::I8`

Casts a value of `F64` into a value of `I8`.

#### to_U16

**Deprecated**: Use the trait member `ToU16::u16` instead.

Type: `Std::F64 -> Std::U16`

Casts a value of `F64` into a value of `U16`.

#### to_U32

**Deprecated**: Use the trait member `ToU32::u32` instead.

Type: `Std::F64 -> Std::U32`

Casts a value of `F64` into a value of `U32`.

#### to_U64

**Deprecated**: Use the trait member `ToU64::u64` instead.

Type: `Std::F64 -> Std::U64`

Casts a value of `F64` into a value of `U64`.

#### to_U8

**Deprecated**: Use the trait member `ToU8::u8` instead.

Type: `Std::F64 -> Std::U8`

Casts a value of `F64` into a value of `U8`.

#### to_bits

Type: `Std::F64 -> Std::U64`

The bits of `v` in the IEEE 754 binary format, as an unsigned integer of the same width: a `U64` for an `F64`, and a `U32` for an `F32`. `1.0.to_bits` is `0x3FF0000000000000_U64`, and `-0.0.to_bits` is `0x8000000000000000_U64`.

`from_bits` reads the bits back: `v.to_bits.from_bits` has the bits of `v`.

##### Parameters

* `v` - The number whose bits are read.

#### to_string_exp

Type: `Std::F64 -> Std::String`

Writes this number with one digit before the point, six after it, and a power of ten, as
`to_string_exp_precision(6_U8)` does: `123.456` is written `1.234560e2`.

#### to_string_exp_precision

Type: `Std::U8 -> Std::F64 -> Std::String`

Writes this number with one digit before the point, `prec` digits after it, and a power of
ten. The last digit is rounded to the nearest, a tie to the even one.

With `prec` 0, no point is written.

##### Parameters

* `prec` - The number of digits after the point.
* `v` - The number to write.

##### Examples

```fix
assert_eq(|_|"", 123.456.to_string_exp_precision(2_U8), "1.23e2");;
assert_eq(|_|"", 0.0123.to_string_exp_precision(1_U8), "1.2e-2");;
assert_eq(|_|"", 123.456.to_string_exp_precision(0_U8), "1e2")
```

#### to_string_precision

Type: `Std::U8 -> Std::F64 -> Std::String`

Writes this number positionally with `prec` digits after the point. The last digit is
rounded to the nearest, a tie to the even one.

With `prec` 0, no point is written.

##### Parameters

* `prec` - The number of digits after the point.
* `v` - The number to write.

##### Examples

```fix
assert_eq(|_|"", 3.14159.to_string_precision(2_U8), "3.14");;
assert_eq(|_|"", 2.5.to_string_precision(0_U8), "2")
```

#### with_exp_precision

Type: `Std::U8 -> Std::F64 -> Std::Format::WithExpPrecision Std::F64`

Wraps `v` so that `format` writes it with one digit before the decimal point, `precision`
digits after it, and a power of ten, as `F64::to_string_exp_precision` does.

##### Examples

```fix
assert_eq(|_|"", "{}".format((123.456.with_exp_precision(2_U8),)), "1.23e2")
```

##### Parameters

* `precision` - The number of digits after the decimal point.
* `v` - The number.

#### with_precision

Type: `Std::U8 -> Std::F64 -> Std::Format::WithPrecision Std::F64`

Wraps `v` so that `format` writes it with `precision` digits after the decimal point, as
`F64::to_string_precision` does.

##### Examples

```fix
assert_eq(|_|"", "{}".format((3.14159.with_precision(2_U8),)), "3.14")
```

##### Parameters

* `precision` - The number of digits after the decimal point.
* `v` - The number.

### namespace Std::FFI

#### borrow_boxed

Type: `[a : Std::Boxed] (Std::Ptr -> b) -> a -> b`

Borrows a pointer to the data of a boxed value.

The returned pointer points to:

- if the value is a struct, the first field,
- if the value is a union, the data field (not the tag field).

Unlike `boxed_to_retained_ptr`, which returns a pointer to the boxed value itself (currently its reference counter), this function returns a pointer to the region where the payload of the boxed value is stored.

The value is borrowed for the duration of the call, so the pointer is valid only while `f` runs.
It is not allowed to mutate a boxed value through the borrowed pointer. If you want to do so, use `mutate_boxed`.

See also: `borrow_boxed_io`, `mutate_boxed`, `mutate_boxed_io`.

##### Parameters

* `f` - The function to call with the pointer.
* `x` - The boxed value to be borrowed.

#### borrow_boxed_io

Type: `[a : Std::Boxed] (Std::Ptr -> Std::IO b) -> a -> Std::IO b`

Performs an IO action borrowing a pointer to the data of a boxed value.

For the details of the pointer, see the document of `borrow_boxed`.

It is not allowed to mutate a boxed value through the borrowed pointer. If you want to do so, use `mutate_boxed`.

See also: `borrow_boxed`, `mutate_boxed`, `mutate_boxed_io`.

##### Parameters

* `act` - The IO action to be performed on the pointer.
* `value` - The boxed value to be borrowed.

#### boxed_from_retained_ptr

Type: `[a : Std::Boxed] Std::Ptr -> Std::IO a`

Creates a boxed value from a retained pointer obtained by `boxed_to_retained_ptr`.

NOTE:
It is the user's responsibility to ensure that the argument is actually a pointer to a value of the type this function returns; otherwise the behavior is undefined.

NOTE:
The result of a global value's initializer must not include a boxed value that existed before the initializer started, except the values of other global values.
So, inside an initializer, if the pointer was made before the initializer started, do not put the returned value into the initializer's result. Doing so is undefined behavior.

##### Parameters

* `retained_ptr` - The pointer to the value.

#### boxed_to_retained_ptr

Type: `[a : Std::Boxed] a -> Std::IO Std::Ptr`

Gets a retained pointer to a boxed value.
This function is used to share ownership of Fix's boxed values with foreign languages.

To get back the boxed value from the retained pointer, use `boxed_from_retained_ptr`.
To release or retain the value in a foreign language, call the function pointer that `get_funptr_release` or `get_funptr_retain` returns.

Note that the returned pointer points to the control block allocated by Fix, and does not necessary points to the data of the boxed value.
If you want to get a pointer to the data of the boxed value, use `borrow_boxed`.

##### Parameters

* `value` - The boxed value to get the pointer to.

#### clear_errno

Type: `Std::IO ()`

Sets errno to zero.

#### get_errno

Type: `Std::IO Std::FFI::CInt`

Gets errno which is set by C functions.

#### get_funptr_release

Type: `[a : Std::Boxed] Std::Lazy a -> Std::Ptr`

Returns a pointer to a function of type `void (*)(void*)`. The function releases a boxed value of type `a`.
This function is used to release a pointer obtained by `boxed_to_retained_ptr`.

This function takes a value of type `Lazy a`, which only names the type `a`.
So you can get the release function for a boxed type `T` even when you don't have a value of type `T` -- you can just use `|_| undefined("") : T`:

```fix
type VoidType = box struct {};
// No constructor for `VoidType` is provided.

main: IO ();
main = (
    let release = (|_| undefined("") : VoidType).get_funptr_release; // Release function of `VoidType`.
    pure()
);
```

##### Parameters

* `lazy_value` - A value of type `Lazy a`, where `a` is the type of the boxed value to release.

#### get_funptr_release_for_thread

Type: `Std::Lazy a -> Std::Ptr`

Returns a pointer to a function of type `void (*)(void*)`. The function releases a pointer that `pack_for_thread` returned for a value of type `a`.

The document of `get_funptr_release` explains why this function takes a value of type `Lazy a`.

##### Parameters

* `lazy_value` - A value of type `Lazy a`, where `a` is the type of the value the pointer was made from.

#### get_funptr_retain

Type: `[a : Std::Boxed] Std::Lazy a -> Std::Ptr`

Returns a pointer to a function of type `void (*)(void*)`. The function retains a boxed value of type `a`.
This function is used to retain a pointer obtained by `boxed_to_retained_ptr`.

The document of `get_funptr_release` explains why this function takes a value of type `Lazy a`.

##### Parameters

* `lazy_value` - A value of type `Lazy a`, where `a` is the type of the boxed value to retain.

#### get_funptr_retain_for_thread

Type: `Std::Lazy a -> Std::Ptr`

Returns a pointer to a function of type `void (*)(void*)`. The function retains a pointer that `pack_for_thread` returned for a value of type `a`.

The document of `get_funptr_release` explains why this function takes a value of type `Lazy a`.

##### Parameters

* `lazy_value` - A value of type `Lazy a`, where `a` is the type of the value the pointer was made from.

#### mutate_boxed

Type: `[a : Std::Boxed] (Std::Ptr -> Std::IO b) -> a -> (a, b)`

`x.mutate_boxed(io)` gets a pointer `ptr` to the data that `x` points to, executes `io(ptr)`, and then returns mutated `x` paired with the result of ``io(ptr)``.

The IO action `io(ptr)` is expected to modify the value of `x` through the obtained pointer.
Do not perform any IO operations other than mutating the value of `x`.

For more details on the pointer passed to `io`, see the document of `borrow_boxed`.

This function first clones the value if `x` is not unique.

NOTE:
The result of a global value's initializer must not include a boxed value that existed before the initializer started, except the values of other global values.
So, inside an initializer, do not use the pointer to write such a value into `x` (for example, one given to C with `boxed_to_retained_ptr`). Doing so is undefined behavior.

See also: `borrow_boxed`, `mutate_boxed_io`, `mutate_boxed`.

##### Parameters

* `act` - The action to perform on the pointer to the boxed value.
* `value` - The boxed value to mutate.

#### mutate_boxed_io

Type: `[a : Std::Boxed] (Std::Ptr -> Std::IO b) -> a -> Std::IO (a, b)`

`x.mutate_boxed_io(io)` gets a pointer `ptr` to the data that `x` points to, executes `io(ptr)`, and then returns mutated `x` paired with the result of `io(ptr)`.

Similar to `mutate_boxed`, but this function is used when you want to run the IO action in the existing IO context.

For more details on the pointer passed to `io`, see the document of `borrow_boxed`.

For more details, see the document of `mutate_boxed`.

See also: `borrow_boxed`, `borrow_boxed_io`, `mutate_boxed`.

##### Parameters

* `act` - The IO action to be performed on the pointer.
* `value` - The boxed value to be mutated.

#### mutate_boxed_ios

Type: `[a : Std::Boxed] (Std::Ptr -> Std::IO b) -> a -> Std::IO::IOState -> (Std::IO::IOState, (a, b))`

Internal implementation of the `mutate_boxed` and `mutate_boxed_io` functions.

##### Parameters

* `act` - The action to perform on the pointer to the boxed value.
* `value` - The boxed value to mutate.
* `ios` - The `IOState` to use for the action.

#### pack_for_thread

Type: `a -> Std::IO Std::Ptr`

Gets a pointer through which another thread can take the value.

This function puts the reference counters of all values reachable from the given value into multi-threaded mode, in which they are updated atomically, and returns a retained pointer to the value.
Hand the pointer to a threading library such as pthread, and take the value in the other thread with `unpack_from_thread`.
A value reaches another thread safely only through a pointer this function returns.

To release or retain the pointer in a foreign language, call the function pointer that `get_funptr_release_for_thread` or `get_funptr_retain_for_thread` returns.

Building a program that calls this function requires multi-threading to be enabled by the `--threaded` compiler option or by the `threaded` field of the project file of the program being built.

##### Parameters

* `value` - The value to send to another thread.

#### unpack_from_thread

Type: `Std::Ptr -> Std::IO a`

Takes the value from a pointer that `pack_for_thread` returned.

The returned value takes over the reference the pointer holds. To take the value from one pointer more than once, retain the pointer first by calling the function pointer that `get_funptr_retain_for_thread` returns.

NOTE:
It is the user's responsibility to ensure that the pointer was returned by `pack_for_thread` for a value of the type this function returns; otherwise the behavior is undefined.

NOTE:
The result of a global value's initializer must not include a boxed value that existed before the initializer started, except the values of other global values.
So, inside an initializer, if the pointer was made before the initializer started, do not put the returned value into the initializer's result. Doing so is undefined behavior.

##### Parameters

* `ptr` - The pointer `pack_for_thread` returned.

### namespace Std::FFI::Destructor

#### borrow

Type: `(a -> b) -> Std::FFI::Destructor a -> b`

Applies a function to the resource held by `Destructor` and returns the result.

The reason for not simply providing a function `get : Destructor a -> a` is as follows:
If the expression `fun(dtor.get)` is the last use of `dtor`, the compiler will call the destructor function after the call to `get`, and the released resource will be passed to `fun`.

##### Parameters

* `work` - The function to be called on the resource.
* `dtor` - The destructor value.

#### borrow_io

Type: `(a -> Std::IO b) -> Std::FFI::Destructor a -> Std::IO b`

Applies an IO action to the resource held by `Destructor` and returns the result.

It works the same as `borrow` except that it executes an `IO` action.

##### Parameters

* `action` - The IO action to be performed on the resource.
* `dtor` - The destructor value.

#### make

Type: `a -> (a -> Std::IO a) -> Std::IO (Std::FFI::Destructor a)`

Make a `Destructor` value.

Takes a resource and a destructor function, and creates a `Destructor` value.

After receiving a resource from a foreign language, you must create exactly one `Destructor` value from that resource.
To ensure this, you must implement as follows:
- Resource creation (calling a foreign function) must be done using `FFI_CALL_IO`.
- Call `Destructor::make` within the same `IO` context.
If resource creation is done with `FFI_CALL`, it will be treated as a pure function by the Fix compiler, so the number of calls may be changed by optimization.

##### Parameters

* `value` - The value to be wrapped.
* `dtor` - The destructor function to be called on the value.

##### Examples

```fix
let ptr = *FFI_CALL_IO[Ptr malloc(CSizeT), 8.c_size_t];
let buffer = *make(ptr, |ptr| FFI_CALL_IO[() free(Ptr), ptr];; pure(nullptr));
assert(|_|"", buffer.borrow(|ptr| ptr != nullptr))
```

#### mutate_unique

Type: `(a -> Std::IO a) -> (a -> Std::IO b) -> Std::FFI::Destructor a -> (Std::FFI::Destructor a, b)`

Makes `dtor` unique if necessary, then modifies the value of the resource.

For example, use this function when you have a `Destructor` managing a memory region allocated with `malloc`, and want to modify the contents of that memory region.

The first argument `ctor` is a "copy constructor" for that resource.
For example, it is an `IO` action that allocates a new memory region with `malloc` and copies the contents of the original memory region with `memcpy`.

The second argument `action` is an IO action to modify the value of the contained resource.

`dtor.mutate_unique(ctor, action)` creates a new resource using `ctor` if `dtor` is shared, and creates a new `Destructor` value containing it.
Then, it applies `action` to the contained resource and returns the result.

##### Parameters

* `ctor` - The copy constructor function of the resource.
* `action` - The action to be performed on the resource.
* `dtor` - The destructor value.

#### mutate_unique_io

Type: `(a -> Std::IO a) -> (a -> Std::IO b) -> Std::FFI::Destructor a -> Std::IO (Std::FFI::Destructor a, b)`

Makes `dtor` unique if necessary, then executes an IO action that modifies the value of the resource.

This is similar to `mutate_unique`, but the `ctor` and `action` is executed in the context of the external `IO` context.

##### Parameters

* `ctor` - The copy constructor function of the resource.
* `action` - The action to be performed on the resource.
* `dtor` - The destructor value.

### namespace Std::Format

#### left_aligned_to

Type: `Std::I64 -> a -> Std::Format::LeftAligned a`

Wraps `value` so that `format` pads its text with spaces on the right to `width` Unicode code
points. A text that already has `width` code points or more is written unchanged.

##### Examples

```fix
assert_eq(|_|"", "[{}]".format((42.left_aligned_to(5),)), "[42   ]")
```

##### Parameters

* `width` - The minimum width, in Unicode code points.
* `value` - The value to write.

#### right_aligned_to

Type: `Std::I64 -> a -> Std::Format::RightAligned a`

Wraps `value` so that `format` pads its text with spaces on the left to `width` Unicode code
points. A text that already has `width` code points or more is written unchanged.

##### Examples

```fix
assert_eq(|_|"", "[{}]".format((42.right_aligned_to(5),)), "[   42]")
```

##### Parameters

* `width` - The minimum width, in Unicode code points.
* `value` - The value to write.

#### write_text

Type: `[a : Std::Format, m : Std::Monad, m : Std::TextWriter] a -> Std::Format::TextOut -> m Std::Format::TextOut`

Trait member of `Std::Format`

Appends the text of `value` to `out`.

##### Parameters

* `value` - The value to write.
* `out` - The text written so far.

#### zero_padded_to

Type: `Std::I64 -> a -> Std::Format::ZeroPadded a`

Wraps `value` so that `format` pads its text with `0` to `width` Unicode code points. The
zeros go after the `-` that the text starts with, if it starts with one, and before the text
otherwise. A text that already has `width` code points or more is written unchanged.

##### Examples

```fix
assert_eq(|_|"", "{}:{}".format((9.zero_padded_to(2), 5.zero_padded_to(2))), "09:05");;
assert_eq(|_|"", "{}".format(((-5).zero_padded_to(3),)), "-05")
```

##### Parameters

* `width` - The minimum width, in Unicode code points.
* `value` - The value to write.

### namespace Std::FromBytes

#### from_bytes

Type: `[a : Std::FromBytes] Std::Array Std::U8 -> Std::Result Std::ErrMsg a`

Trait member of `Std::FromBytes`

Converts a byte array into a value by parsing it.

##### Parameters

* `byte_array` - The byte array to be converted.

### namespace Std::FromString

#### from_string

Type: `[a : Std::FromString] Std::String -> Std::Result Std::ErrMsg a`

Trait member of `Std::FromString`

Converts a string into a value by parsing it.

##### Parameters

* `str` - The string to be converted.

##### Examples

```fix
let n : Result ErrMsg I64 = "-42".from_string;
assert_eq(|_|"", n, ok(-42))
```

### namespace Std::Functor

#### forget

Type: `[f : Std::Functor] f a -> f ()`

Discards the value inside the functor and returns a functor containing `()`.

##### Parameters

* `value` - The functor value.

#### map

Type: `[f : Std::Functor] (a -> b) -> f a -> f b`

Trait member of `Std::Functor`

Applies a function to the value inside the functor.

##### Parameters

* `f` - The function to be applied.
* `value` - The functor value to be transformed.

### namespace Std::I128

#### abs

Type: `Std::I128 -> Std::I128`

#### bit_and

Type: `Std::I128 -> Std::I128 -> Std::I128`

Calculates bitwise AND of two values.

##### Parameters

* `x` - The first value.
* `y` - The second value.

#### bit_not

Type: `Std::I128 -> Std::I128`

Calculates bitwise NOT of a value.

##### Parameters

* `x` - The value to negate.

#### bit_or

Type: `Std::I128 -> Std::I128 -> Std::I128`

Calculates bitwise OR of two values.

##### Parameters

* `x` - The first value.
* `y` - The second value.

#### bit_xor

Type: `Std::I128 -> Std::I128 -> Std::I128`

Calculates bitwise XOR of two values.

##### Parameters

* `x` - The first value.
* `y` - The second value.

#### count_leading_zeros

Type: `Std::I128 -> Std::I128`

`v.count_leading_zeros` counts the zero bits of `v` above its most significant one bit: `1_U8.count_leading_zeros` is `7_U8`.

The sign bit of a signed type counts as the most significant bit, so the count is zero for a negative `v`. If `v` is zero, the count is the number of bits in its type: `0_U8.count_leading_zeros` is `8_U8`.

##### Parameters

* `v` - The value whose bits are counted.

#### count_ones

Type: `Std::I128 -> Std::I128`

`v.count_ones` counts the one bits of `v`: `11_U8.count_ones` is `3_U8`.

The sign bit of a signed type counts as one of its bits, so `-1_I8.count_ones` is `8_I8`.

##### Parameters

* `v` - The value whose bits are counted.

#### count_trailing_zeros

Type: `Std::I128 -> Std::I128`

`v.count_trailing_zeros` counts the zero bits of `v` below its least significant one bit: `12_U8.count_trailing_zeros` is `2_U8`.

If `v` is zero, the count is the number of bits in its type: `0_U8.count_trailing_zeros` is `8_U8`.

##### Parameters

* `v` - The value whose bits are counted.

#### maximum

Type: `Std::I128`

#### minimum

Type: `Std::I128`

#### shift_left

Type: `Std::I128 -> Std::I128 -> Std::I128`

`v.shift_left(bits)` shifts `v` to the left by `bits` bits.

`bits` must be at least zero and less than the number of bits in the type of `v`. Outside that range the result is an unspecified value of that type, and `--check-integer-operations` stops the program.

##### Parameters

* `bits` - The number of bits to shift.
* `v` - The value to shift.

#### shift_right

Type: `Std::I128 -> Std::I128 -> Std::I128`

`v.shift_right(bits)` shifts `v` to the right by `bits` bits.

`bits` must be at least zero and less than the number of bits in the type of `v`. Outside that range the result is an unspecified value of that type, and `--check-integer-operations` stops the program.

##### Parameters

* `bits` - The number of bits to shift.
* `v` - The value to shift.

### namespace Std::I16

#### abs

Type: `Std::I16 -> Std::I16`

#### bit_and

Type: `Std::I16 -> Std::I16 -> Std::I16`

Calculates bitwise AND of two values.

##### Parameters

* `x` - The first value.
* `y` - The second value.

#### bit_not

Type: `Std::I16 -> Std::I16`

Calculates bitwise NOT of a value.

##### Parameters

* `x` - The value to negate.

#### bit_or

Type: `Std::I16 -> Std::I16 -> Std::I16`

Calculates bitwise OR of two values.

##### Parameters

* `x` - The first value.
* `y` - The second value.

#### bit_xor

Type: `Std::I16 -> Std::I16 -> Std::I16`

Calculates bitwise XOR of two values.

##### Parameters

* `x` - The first value.
* `y` - The second value.

#### count_leading_zeros

Type: `Std::I16 -> Std::I16`

`v.count_leading_zeros` counts the zero bits of `v` above its most significant one bit: `1_U8.count_leading_zeros` is `7_U8`.

The sign bit of a signed type counts as the most significant bit, so the count is zero for a negative `v`. If `v` is zero, the count is the number of bits in its type: `0_U8.count_leading_zeros` is `8_U8`.

##### Parameters

* `v` - The value whose bits are counted.

#### count_ones

Type: `Std::I16 -> Std::I16`

`v.count_ones` counts the one bits of `v`: `11_U8.count_ones` is `3_U8`.

The sign bit of a signed type counts as one of its bits, so `-1_I8.count_ones` is `8_I8`.

##### Parameters

* `v` - The value whose bits are counted.

#### count_trailing_zeros

Type: `Std::I16 -> Std::I16`

`v.count_trailing_zeros` counts the zero bits of `v` below its least significant one bit: `12_U8.count_trailing_zeros` is `2_U8`.

If `v` is zero, the count is the number of bits in its type: `0_U8.count_trailing_zeros` is `8_U8`.

##### Parameters

* `v` - The value whose bits are counted.

#### maximum

Type: `Std::I16`

#### minimum

Type: `Std::I16`

#### shift_left

Type: `Std::I16 -> Std::I16 -> Std::I16`

`v.shift_left(bits)` shifts `v` to the left by `bits` bits.

`bits` must be at least zero and less than the number of bits in the type of `v`. Outside that range the result is an unspecified value of that type, and `--check-integer-operations` stops the program.

##### Parameters

* `bits` - The number of bits to shift.
* `v` - The value to shift.

#### shift_right

Type: `Std::I16 -> Std::I16 -> Std::I16`

`v.shift_right(bits)` shifts `v` to the right by `bits` bits.

`bits` must be at least zero and less than the number of bits in the type of `v`. Outside that range the result is an unspecified value of that type, and `--check-integer-operations` stops the program.

##### Parameters

* `bits` - The number of bits to shift.
* `v` - The value to shift.

#### to_CChar

**Deprecated**: Use the trait member `ToCChar::c_char` instead.

Type: `Std::I16 -> Std::FFI::CChar`

Casts a value of `I16` into a value of `CChar`.

#### to_CDouble

**Deprecated**: Use the trait member `ToCDouble::c_double` instead.

Type: `Std::I16 -> Std::FFI::CDouble`

Casts a value of `I16` into a value of `CDouble`.

#### to_CFloat

**Deprecated**: Use the trait member `ToCFloat::c_float` instead.

Type: `Std::I16 -> Std::FFI::CFloat`

Casts a value of `I16` into a value of `CFloat`.

#### to_CInt

**Deprecated**: Use the trait member `ToCInt::c_int` instead.

Type: `Std::I16 -> Std::FFI::CInt`

Casts a value of `I16` into a value of `CInt`.

#### to_CLong

**Deprecated**: Use the trait member `ToCLong::c_long` instead.

Type: `Std::I16 -> Std::FFI::CLong`

Casts a value of `I16` into a value of `CLong`.

#### to_CLongLong

**Deprecated**: Use the trait member `ToCLongLong::c_long_long` instead.

Type: `Std::I16 -> Std::FFI::CLongLong`

Casts a value of `I16` into a value of `CLongLong`.

#### to_CShort

**Deprecated**: Use the trait member `ToCShort::c_short` instead.

Type: `Std::I16 -> Std::FFI::CShort`

Casts a value of `I16` into a value of `CShort`.

#### to_CSizeT

**Deprecated**: Use the trait member `ToCSizeT::c_size_t` instead.

Type: `Std::I16 -> Std::FFI::CSizeT`

Casts a value of `I16` into a value of `CSizeT`.

#### to_CUnsignedChar

**Deprecated**: Use the trait member `ToCUnsignedChar::c_unsigned_char` instead.

Type: `Std::I16 -> Std::FFI::CUnsignedChar`

Casts a value of `I16` into a value of `CUnsignedChar`.

#### to_CUnsignedInt

**Deprecated**: Use the trait member `ToCUnsignedInt::c_unsigned_int` instead.

Type: `Std::I16 -> Std::FFI::CUnsignedInt`

Casts a value of `I16` into a value of `CUnsignedInt`.

#### to_CUnsignedLong

**Deprecated**: Use the trait member `ToCUnsignedLong::c_unsigned_long` instead.

Type: `Std::I16 -> Std::FFI::CUnsignedLong`

Casts a value of `I16` into a value of `CUnsignedLong`.

#### to_CUnsignedLongLong

**Deprecated**: Use the trait member `ToCUnsignedLongLong::c_unsigned_long_long` instead.

Type: `Std::I16 -> Std::FFI::CUnsignedLongLong`

Casts a value of `I16` into a value of `CUnsignedLongLong`.

#### to_CUnsignedShort

**Deprecated**: Use the trait member `ToCUnsignedShort::c_unsigned_short` instead.

Type: `Std::I16 -> Std::FFI::CUnsignedShort`

Casts a value of `I16` into a value of `CUnsignedShort`.

#### to_F32

**Deprecated**: Use the trait member `ToF32::f32` instead.

Type: `Std::I16 -> Std::F32`

Casts a value of `I16` into a value of `F32`.

#### to_F64

**Deprecated**: Use the trait member `ToF64::f64` instead.

Type: `Std::I16 -> Std::F64`

Casts a value of `I16` into a value of `F64`.

#### to_I16

**Deprecated**: Use the trait member `ToI16::i16` instead.

Type: `Std::I16 -> Std::I16`

Casts a value of `I16` into a value of `I16`.

#### to_I32

**Deprecated**: Use the trait member `ToI32::i32` instead.

Type: `Std::I16 -> Std::I32`

Casts a value of `I16` into a value of `I32`.

#### to_I64

**Deprecated**: Use the trait member `ToI64::i64` instead.

Type: `Std::I16 -> Std::I64`

Casts a value of `I16` into a value of `I64`.

#### to_I8

**Deprecated**: Use the trait member `ToI8::i8` instead.

Type: `Std::I16 -> Std::I8`

Casts a value of `I16` into a value of `I8`.

#### to_U16

**Deprecated**: Use the trait member `ToU16::u16` instead.

Type: `Std::I16 -> Std::U16`

Casts a value of `I16` into a value of `U16`.

#### to_U32

**Deprecated**: Use the trait member `ToU32::u32` instead.

Type: `Std::I16 -> Std::U32`

Casts a value of `I16` into a value of `U32`.

#### to_U64

**Deprecated**: Use the trait member `ToU64::u64` instead.

Type: `Std::I16 -> Std::U64`

Casts a value of `I16` into a value of `U64`.

#### to_U8

**Deprecated**: Use the trait member `ToU8::u8` instead.

Type: `Std::I16 -> Std::U8`

Casts a value of `I16` into a value of `U8`.

### namespace Std::I32

#### abs

Type: `Std::I32 -> Std::I32`

#### bit_and

Type: `Std::I32 -> Std::I32 -> Std::I32`

Calculates bitwise AND of two values.

##### Parameters

* `x` - The first value.
* `y` - The second value.

#### bit_not

Type: `Std::I32 -> Std::I32`

Calculates bitwise NOT of a value.

##### Parameters

* `x` - The value to negate.

#### bit_or

Type: `Std::I32 -> Std::I32 -> Std::I32`

Calculates bitwise OR of two values.

##### Parameters

* `x` - The first value.
* `y` - The second value.

#### bit_xor

Type: `Std::I32 -> Std::I32 -> Std::I32`

Calculates bitwise XOR of two values.

##### Parameters

* `x` - The first value.
* `y` - The second value.

#### count_leading_zeros

Type: `Std::I32 -> Std::I32`

`v.count_leading_zeros` counts the zero bits of `v` above its most significant one bit: `1_U8.count_leading_zeros` is `7_U8`.

The sign bit of a signed type counts as the most significant bit, so the count is zero for a negative `v`. If `v` is zero, the count is the number of bits in its type: `0_U8.count_leading_zeros` is `8_U8`.

##### Parameters

* `v` - The value whose bits are counted.

#### count_ones

Type: `Std::I32 -> Std::I32`

`v.count_ones` counts the one bits of `v`: `11_U8.count_ones` is `3_U8`.

The sign bit of a signed type counts as one of its bits, so `-1_I8.count_ones` is `8_I8`.

##### Parameters

* `v` - The value whose bits are counted.

#### count_trailing_zeros

Type: `Std::I32 -> Std::I32`

`v.count_trailing_zeros` counts the zero bits of `v` below its least significant one bit: `12_U8.count_trailing_zeros` is `2_U8`.

If `v` is zero, the count is the number of bits in its type: `0_U8.count_trailing_zeros` is `8_U8`.

##### Parameters

* `v` - The value whose bits are counted.

#### maximum

Type: `Std::I32`

#### minimum

Type: `Std::I32`

#### shift_left

Type: `Std::I32 -> Std::I32 -> Std::I32`

`v.shift_left(bits)` shifts `v` to the left by `bits` bits.

`bits` must be at least zero and less than the number of bits in the type of `v`. Outside that range the result is an unspecified value of that type, and `--check-integer-operations` stops the program.

##### Parameters

* `bits` - The number of bits to shift.
* `v` - The value to shift.

#### shift_right

Type: `Std::I32 -> Std::I32 -> Std::I32`

`v.shift_right(bits)` shifts `v` to the right by `bits` bits.

`bits` must be at least zero and less than the number of bits in the type of `v`. Outside that range the result is an unspecified value of that type, and `--check-integer-operations` stops the program.

##### Parameters

* `bits` - The number of bits to shift.
* `v` - The value to shift.

#### to_CChar

**Deprecated**: Use the trait member `ToCChar::c_char` instead.

Type: `Std::I32 -> Std::FFI::CChar`

Casts a value of `I32` into a value of `CChar`.

#### to_CDouble

**Deprecated**: Use the trait member `ToCDouble::c_double` instead.

Type: `Std::I32 -> Std::FFI::CDouble`

Casts a value of `I32` into a value of `CDouble`.

#### to_CFloat

**Deprecated**: Use the trait member `ToCFloat::c_float` instead.

Type: `Std::I32 -> Std::FFI::CFloat`

Casts a value of `I32` into a value of `CFloat`.

#### to_CInt

**Deprecated**: Use the trait member `ToCInt::c_int` instead.

Type: `Std::I32 -> Std::FFI::CInt`

Casts a value of `I32` into a value of `CInt`.

#### to_CLong

**Deprecated**: Use the trait member `ToCLong::c_long` instead.

Type: `Std::I32 -> Std::FFI::CLong`

Casts a value of `I32` into a value of `CLong`.

#### to_CLongLong

**Deprecated**: Use the trait member `ToCLongLong::c_long_long` instead.

Type: `Std::I32 -> Std::FFI::CLongLong`

Casts a value of `I32` into a value of `CLongLong`.

#### to_CShort

**Deprecated**: Use the trait member `ToCShort::c_short` instead.

Type: `Std::I32 -> Std::FFI::CShort`

Casts a value of `I32` into a value of `CShort`.

#### to_CSizeT

**Deprecated**: Use the trait member `ToCSizeT::c_size_t` instead.

Type: `Std::I32 -> Std::FFI::CSizeT`

Casts a value of `I32` into a value of `CSizeT`.

#### to_CUnsignedChar

**Deprecated**: Use the trait member `ToCUnsignedChar::c_unsigned_char` instead.

Type: `Std::I32 -> Std::FFI::CUnsignedChar`

Casts a value of `I32` into a value of `CUnsignedChar`.

#### to_CUnsignedInt

**Deprecated**: Use the trait member `ToCUnsignedInt::c_unsigned_int` instead.

Type: `Std::I32 -> Std::FFI::CUnsignedInt`

Casts a value of `I32` into a value of `CUnsignedInt`.

#### to_CUnsignedLong

**Deprecated**: Use the trait member `ToCUnsignedLong::c_unsigned_long` instead.

Type: `Std::I32 -> Std::FFI::CUnsignedLong`

Casts a value of `I32` into a value of `CUnsignedLong`.

#### to_CUnsignedLongLong

**Deprecated**: Use the trait member `ToCUnsignedLongLong::c_unsigned_long_long` instead.

Type: `Std::I32 -> Std::FFI::CUnsignedLongLong`

Casts a value of `I32` into a value of `CUnsignedLongLong`.

#### to_CUnsignedShort

**Deprecated**: Use the trait member `ToCUnsignedShort::c_unsigned_short` instead.

Type: `Std::I32 -> Std::FFI::CUnsignedShort`

Casts a value of `I32` into a value of `CUnsignedShort`.

#### to_F32

**Deprecated**: Use the trait member `ToF32::f32` instead.

Type: `Std::I32 -> Std::F32`

Casts a value of `I32` into a value of `F32`.

#### to_F64

**Deprecated**: Use the trait member `ToF64::f64` instead.

Type: `Std::I32 -> Std::F64`

Casts a value of `I32` into a value of `F64`.

#### to_I16

**Deprecated**: Use the trait member `ToI16::i16` instead.

Type: `Std::I32 -> Std::I16`

Casts a value of `I32` into a value of `I16`.

#### to_I32

**Deprecated**: Use the trait member `ToI32::i32` instead.

Type: `Std::I32 -> Std::I32`

Casts a value of `I32` into a value of `I32`.

#### to_I64

**Deprecated**: Use the trait member `ToI64::i64` instead.

Type: `Std::I32 -> Std::I64`

Casts a value of `I32` into a value of `I64`.

#### to_I8

**Deprecated**: Use the trait member `ToI8::i8` instead.

Type: `Std::I32 -> Std::I8`

Casts a value of `I32` into a value of `I8`.

#### to_U16

**Deprecated**: Use the trait member `ToU16::u16` instead.

Type: `Std::I32 -> Std::U16`

Casts a value of `I32` into a value of `U16`.

#### to_U32

**Deprecated**: Use the trait member `ToU32::u32` instead.

Type: `Std::I32 -> Std::U32`

Casts a value of `I32` into a value of `U32`.

#### to_U64

**Deprecated**: Use the trait member `ToU64::u64` instead.

Type: `Std::I32 -> Std::U64`

Casts a value of `I32` into a value of `U64`.

#### to_U8

**Deprecated**: Use the trait member `ToU8::u8` instead.

Type: `Std::I32 -> Std::U8`

Casts a value of `I32` into a value of `U8`.

### namespace Std::I64

#### abs

Type: `Std::I64 -> Std::I64`

#### bit_and

Type: `Std::I64 -> Std::I64 -> Std::I64`

Calculates bitwise AND of two values.

##### Parameters

* `x` - The first value.
* `y` - The second value.

#### bit_not

Type: `Std::I64 -> Std::I64`

Calculates bitwise NOT of a value.

##### Parameters

* `x` - The value to negate.

#### bit_or

Type: `Std::I64 -> Std::I64 -> Std::I64`

Calculates bitwise OR of two values.

##### Parameters

* `x` - The first value.
* `y` - The second value.

#### bit_xor

Type: `Std::I64 -> Std::I64 -> Std::I64`

Calculates bitwise XOR of two values.

##### Parameters

* `x` - The first value.
* `y` - The second value.

#### count_leading_zeros

Type: `Std::I64 -> Std::I64`

`v.count_leading_zeros` counts the zero bits of `v` above its most significant one bit: `1_U8.count_leading_zeros` is `7_U8`.

The sign bit of a signed type counts as the most significant bit, so the count is zero for a negative `v`. If `v` is zero, the count is the number of bits in its type: `0_U8.count_leading_zeros` is `8_U8`.

##### Parameters

* `v` - The value whose bits are counted.

#### count_ones

Type: `Std::I64 -> Std::I64`

`v.count_ones` counts the one bits of `v`: `11_U8.count_ones` is `3_U8`.

The sign bit of a signed type counts as one of its bits, so `-1_I8.count_ones` is `8_I8`.

##### Parameters

* `v` - The value whose bits are counted.

#### count_trailing_zeros

Type: `Std::I64 -> Std::I64`

`v.count_trailing_zeros` counts the zero bits of `v` below its least significant one bit: `12_U8.count_trailing_zeros` is `2_U8`.

If `v` is zero, the count is the number of bits in its type: `0_U8.count_trailing_zeros` is `8_U8`.

##### Parameters

* `v` - The value whose bits are counted.

#### maximum

Type: `Std::I64`

#### minimum

Type: `Std::I64`

#### shift_left

Type: `Std::I64 -> Std::I64 -> Std::I64`

`v.shift_left(bits)` shifts `v` to the left by `bits` bits.

`bits` must be at least zero and less than the number of bits in the type of `v`. Outside that range the result is an unspecified value of that type, and `--check-integer-operations` stops the program.

##### Parameters

* `bits` - The number of bits to shift.
* `v` - The value to shift.

#### shift_right

Type: `Std::I64 -> Std::I64 -> Std::I64`

`v.shift_right(bits)` shifts `v` to the right by `bits` bits.

`bits` must be at least zero and less than the number of bits in the type of `v`. Outside that range the result is an unspecified value of that type, and `--check-integer-operations` stops the program.

##### Parameters

* `bits` - The number of bits to shift.
* `v` - The value to shift.

#### to_CChar

**Deprecated**: Use the trait member `ToCChar::c_char` instead.

Type: `Std::I64 -> Std::FFI::CChar`

Casts a value of `I64` into a value of `CChar`.

#### to_CDouble

**Deprecated**: Use the trait member `ToCDouble::c_double` instead.

Type: `Std::I64 -> Std::FFI::CDouble`

Casts a value of `I64` into a value of `CDouble`.

#### to_CFloat

**Deprecated**: Use the trait member `ToCFloat::c_float` instead.

Type: `Std::I64 -> Std::FFI::CFloat`

Casts a value of `I64` into a value of `CFloat`.

#### to_CInt

**Deprecated**: Use the trait member `ToCInt::c_int` instead.

Type: `Std::I64 -> Std::FFI::CInt`

Casts a value of `I64` into a value of `CInt`.

#### to_CLong

**Deprecated**: Use the trait member `ToCLong::c_long` instead.

Type: `Std::I64 -> Std::FFI::CLong`

Casts a value of `I64` into a value of `CLong`.

#### to_CLongLong

**Deprecated**: Use the trait member `ToCLongLong::c_long_long` instead.

Type: `Std::I64 -> Std::FFI::CLongLong`

Casts a value of `I64` into a value of `CLongLong`.

#### to_CShort

**Deprecated**: Use the trait member `ToCShort::c_short` instead.

Type: `Std::I64 -> Std::FFI::CShort`

Casts a value of `I64` into a value of `CShort`.

#### to_CSizeT

**Deprecated**: Use the trait member `ToCSizeT::c_size_t` instead.

Type: `Std::I64 -> Std::FFI::CSizeT`

Casts a value of `I64` into a value of `CSizeT`.

#### to_CUnsignedChar

**Deprecated**: Use the trait member `ToCUnsignedChar::c_unsigned_char` instead.

Type: `Std::I64 -> Std::FFI::CUnsignedChar`

Casts a value of `I64` into a value of `CUnsignedChar`.

#### to_CUnsignedInt

**Deprecated**: Use the trait member `ToCUnsignedInt::c_unsigned_int` instead.

Type: `Std::I64 -> Std::FFI::CUnsignedInt`

Casts a value of `I64` into a value of `CUnsignedInt`.

#### to_CUnsignedLong

**Deprecated**: Use the trait member `ToCUnsignedLong::c_unsigned_long` instead.

Type: `Std::I64 -> Std::FFI::CUnsignedLong`

Casts a value of `I64` into a value of `CUnsignedLong`.

#### to_CUnsignedLongLong

**Deprecated**: Use the trait member `ToCUnsignedLongLong::c_unsigned_long_long` instead.

Type: `Std::I64 -> Std::FFI::CUnsignedLongLong`

Casts a value of `I64` into a value of `CUnsignedLongLong`.

#### to_CUnsignedShort

**Deprecated**: Use the trait member `ToCUnsignedShort::c_unsigned_short` instead.

Type: `Std::I64 -> Std::FFI::CUnsignedShort`

Casts a value of `I64` into a value of `CUnsignedShort`.

#### to_F32

**Deprecated**: Use the trait member `ToF32::f32` instead.

Type: `Std::I64 -> Std::F32`

Casts a value of `I64` into a value of `F32`.

#### to_F64

**Deprecated**: Use the trait member `ToF64::f64` instead.

Type: `Std::I64 -> Std::F64`

Casts a value of `I64` into a value of `F64`.

#### to_I16

**Deprecated**: Use the trait member `ToI16::i16` instead.

Type: `Std::I64 -> Std::I16`

Casts a value of `I64` into a value of `I16`.

#### to_I32

**Deprecated**: Use the trait member `ToI32::i32` instead.

Type: `Std::I64 -> Std::I32`

Casts a value of `I64` into a value of `I32`.

#### to_I64

**Deprecated**: Use the trait member `ToI64::i64` instead.

Type: `Std::I64 -> Std::I64`

Casts a value of `I64` into a value of `I64`.

#### to_I8

**Deprecated**: Use the trait member `ToI8::i8` instead.

Type: `Std::I64 -> Std::I8`

Casts a value of `I64` into a value of `I8`.

#### to_U16

**Deprecated**: Use the trait member `ToU16::u16` instead.

Type: `Std::I64 -> Std::U16`

Casts a value of `I64` into a value of `U16`.

#### to_U32

**Deprecated**: Use the trait member `ToU32::u32` instead.

Type: `Std::I64 -> Std::U32`

Casts a value of `I64` into a value of `U32`.

#### to_U64

**Deprecated**: Use the trait member `ToU64::u64` instead.

Type: `Std::I64 -> Std::U64`

Casts a value of `I64` into a value of `U64`.

#### to_U8

**Deprecated**: Use the trait member `ToU8::u8` instead.

Type: `Std::I64 -> Std::U8`

Casts a value of `I64` into a value of `U8`.

### namespace Std::I8

#### abs

Type: `Std::I8 -> Std::I8`

#### bit_and

Type: `Std::I8 -> Std::I8 -> Std::I8`

Calculates bitwise AND of two values.

##### Parameters

* `x` - The first value.
* `y` - The second value.

#### bit_not

Type: `Std::I8 -> Std::I8`

Calculates bitwise NOT of a value.

##### Parameters

* `x` - The value to negate.

#### bit_or

Type: `Std::I8 -> Std::I8 -> Std::I8`

Calculates bitwise OR of two values.

##### Parameters

* `x` - The first value.
* `y` - The second value.

#### bit_xor

Type: `Std::I8 -> Std::I8 -> Std::I8`

Calculates bitwise XOR of two values.

##### Parameters

* `x` - The first value.
* `y` - The second value.

#### count_leading_zeros

Type: `Std::I8 -> Std::I8`

`v.count_leading_zeros` counts the zero bits of `v` above its most significant one bit: `1_U8.count_leading_zeros` is `7_U8`.

The sign bit of a signed type counts as the most significant bit, so the count is zero for a negative `v`. If `v` is zero, the count is the number of bits in its type: `0_U8.count_leading_zeros` is `8_U8`.

##### Parameters

* `v` - The value whose bits are counted.

#### count_ones

Type: `Std::I8 -> Std::I8`

`v.count_ones` counts the one bits of `v`: `11_U8.count_ones` is `3_U8`.

The sign bit of a signed type counts as one of its bits, so `-1_I8.count_ones` is `8_I8`.

##### Parameters

* `v` - The value whose bits are counted.

#### count_trailing_zeros

Type: `Std::I8 -> Std::I8`

`v.count_trailing_zeros` counts the zero bits of `v` below its least significant one bit: `12_U8.count_trailing_zeros` is `2_U8`.

If `v` is zero, the count is the number of bits in its type: `0_U8.count_trailing_zeros` is `8_U8`.

##### Parameters

* `v` - The value whose bits are counted.

#### maximum

Type: `Std::I8`

#### minimum

Type: `Std::I8`

#### shift_left

Type: `Std::I8 -> Std::I8 -> Std::I8`

`v.shift_left(bits)` shifts `v` to the left by `bits` bits.

`bits` must be at least zero and less than the number of bits in the type of `v`. Outside that range the result is an unspecified value of that type, and `--check-integer-operations` stops the program.

##### Parameters

* `bits` - The number of bits to shift.
* `v` - The value to shift.

#### shift_right

Type: `Std::I8 -> Std::I8 -> Std::I8`

`v.shift_right(bits)` shifts `v` to the right by `bits` bits.

`bits` must be at least zero and less than the number of bits in the type of `v`. Outside that range the result is an unspecified value of that type, and `--check-integer-operations` stops the program.

##### Parameters

* `bits` - The number of bits to shift.
* `v` - The value to shift.

#### to_CChar

**Deprecated**: Use the trait member `ToCChar::c_char` instead.

Type: `Std::I8 -> Std::FFI::CChar`

Casts a value of `I8` into a value of `CChar`.

#### to_CDouble

**Deprecated**: Use the trait member `ToCDouble::c_double` instead.

Type: `Std::I8 -> Std::FFI::CDouble`

Casts a value of `I8` into a value of `CDouble`.

#### to_CFloat

**Deprecated**: Use the trait member `ToCFloat::c_float` instead.

Type: `Std::I8 -> Std::FFI::CFloat`

Casts a value of `I8` into a value of `CFloat`.

#### to_CInt

**Deprecated**: Use the trait member `ToCInt::c_int` instead.

Type: `Std::I8 -> Std::FFI::CInt`

Casts a value of `I8` into a value of `CInt`.

#### to_CLong

**Deprecated**: Use the trait member `ToCLong::c_long` instead.

Type: `Std::I8 -> Std::FFI::CLong`

Casts a value of `I8` into a value of `CLong`.

#### to_CLongLong

**Deprecated**: Use the trait member `ToCLongLong::c_long_long` instead.

Type: `Std::I8 -> Std::FFI::CLongLong`

Casts a value of `I8` into a value of `CLongLong`.

#### to_CShort

**Deprecated**: Use the trait member `ToCShort::c_short` instead.

Type: `Std::I8 -> Std::FFI::CShort`

Casts a value of `I8` into a value of `CShort`.

#### to_CSizeT

**Deprecated**: Use the trait member `ToCSizeT::c_size_t` instead.

Type: `Std::I8 -> Std::FFI::CSizeT`

Casts a value of `I8` into a value of `CSizeT`.

#### to_CUnsignedChar

**Deprecated**: Use the trait member `ToCUnsignedChar::c_unsigned_char` instead.

Type: `Std::I8 -> Std::FFI::CUnsignedChar`

Casts a value of `I8` into a value of `CUnsignedChar`.

#### to_CUnsignedInt

**Deprecated**: Use the trait member `ToCUnsignedInt::c_unsigned_int` instead.

Type: `Std::I8 -> Std::FFI::CUnsignedInt`

Casts a value of `I8` into a value of `CUnsignedInt`.

#### to_CUnsignedLong

**Deprecated**: Use the trait member `ToCUnsignedLong::c_unsigned_long` instead.

Type: `Std::I8 -> Std::FFI::CUnsignedLong`

Casts a value of `I8` into a value of `CUnsignedLong`.

#### to_CUnsignedLongLong

**Deprecated**: Use the trait member `ToCUnsignedLongLong::c_unsigned_long_long` instead.

Type: `Std::I8 -> Std::FFI::CUnsignedLongLong`

Casts a value of `I8` into a value of `CUnsignedLongLong`.

#### to_CUnsignedShort

**Deprecated**: Use the trait member `ToCUnsignedShort::c_unsigned_short` instead.

Type: `Std::I8 -> Std::FFI::CUnsignedShort`

Casts a value of `I8` into a value of `CUnsignedShort`.

#### to_F32

**Deprecated**: Use the trait member `ToF32::f32` instead.

Type: `Std::I8 -> Std::F32`

Casts a value of `I8` into a value of `F32`.

#### to_F64

**Deprecated**: Use the trait member `ToF64::f64` instead.

Type: `Std::I8 -> Std::F64`

Casts a value of `I8` into a value of `F64`.

#### to_I16

**Deprecated**: Use the trait member `ToI16::i16` instead.

Type: `Std::I8 -> Std::I16`

Casts a value of `I8` into a value of `I16`.

#### to_I32

**Deprecated**: Use the trait member `ToI32::i32` instead.

Type: `Std::I8 -> Std::I32`

Casts a value of `I8` into a value of `I32`.

#### to_I64

**Deprecated**: Use the trait member `ToI64::i64` instead.

Type: `Std::I8 -> Std::I64`

Casts a value of `I8` into a value of `I64`.

#### to_I8

**Deprecated**: Use the trait member `ToI8::i8` instead.

Type: `Std::I8 -> Std::I8`

Casts a value of `I8` into a value of `I8`.

#### to_U16

**Deprecated**: Use the trait member `ToU16::u16` instead.

Type: `Std::I8 -> Std::U16`

Casts a value of `I8` into a value of `U16`.

#### to_U32

**Deprecated**: Use the trait member `ToU32::u32` instead.

Type: `Std::I8 -> Std::U32`

Casts a value of `I8` into a value of `U32`.

#### to_U64

**Deprecated**: Use the trait member `ToU64::u64` instead.

Type: `Std::I8 -> Std::U64`

Casts a value of `I8` into a value of `U64`.

#### to_U8

**Deprecated**: Use the trait member `ToU8::u8` instead.

Type: `Std::I8 -> Std::U8`

Casts a value of `I8` into a value of `U8`.

### namespace Std::IO

#### close_file

Type: `Std::IO::IOHandle -> Std::IO ()`

Closes a file.

Unlike C's `fclose`, closing an already closed `IOHandle` is safe and does nothing.

##### Parameters

* `handle` - The IOHandle to be closed.

#### eprint

Type: `Std::String -> Std::IO ()`

Prints a string to stderr.

##### Parameters

* `msg` - The string to be printed.

#### eprintf

Type: `[args : Std::FormatArgs] args -> Std::String -> Std::IO ()`

Same as `printf`, but writes to the standard error.

##### Parameters

* `values` - The values to write, in order.
* `template` - The template.

#### eprintfln

Type: `[args : Std::FormatArgs] args -> Std::String -> Std::IO ()`

Same as `printf`, but writes to the standard error and adds a newline at the end.

##### Parameters

* `values` - The values to write, in order.
* `template` - The template.

#### eprintln

Type: `Std::String -> Std::IO ()`

Prints a string followed by a newline to stderr.

##### Parameters

* `msg` - The string to be printed.

#### exit

Type: `Std::I64 -> Std::IO a`

Exits the program with an error code.

##### Parameters

* `code` - The error code to be returned.

#### exit_with_msg

Type: `Std::I64 -> Std::String -> Std::IO a`

Exits the program with an error message and an error code.

The error message is written to the standard error output.

##### Parameters

* `code` - The error code to be returned.
* `msg` - The error message to be printed.

#### flush

Type: `Std::IO::IOHandle -> Std::IO Std::I32`

Flushes an `IOHandle`.

##### Parameters

* `handle` - The `IOHandle` to be flushed.

#### from_runner

Type: `(Std::IO::IOState -> (Std::IO::IOState, a)) -> Std::IO a`

Creates an IO action from a IO runner function, which is a function of type `IOState -> (IOState, a)`.

##### Parameters

* `io_runner` - The IO runner function.

#### get_arg

Type: `Std::I64 -> Std::IO (Std::Option Std::String)`

`get_arg(i)` returns the i-th (0-indexed) command line argument.

If i is greater than or equal to the number of command line arguments, this function returns none.

##### Parameters

* `i` - The index of the command line argument.

#### get_arg_count

Type: `Std::IO Std::I64`

Gets the number of command line arguments.

#### get_args

Type: `Std::IO (Std::Array Std::String)`

Gets command line arguments.

#### input_line

Type: `Std::IO Std::String`

Reads a line from stdin.

This function's return value contains a newline code.

If an error occurs while reading from stdin, this function exits the program.
If you want to handle errors, use `read_line(stdin)` instead.

#### input_line_s

Type: `Std::IO Std::String`

Reads a line from stdin.

This function strips the newline code at the end of the line.

If an error occurs while reading from stdin, this function exits the program.
If you want to handle errors, use `read_line(stdin)` instead.

#### is_eof

Type: `Std::IO::IOHandle -> Std::IO Std::Bool`

Checks if an `IOHandle` reached to the EOF.

##### Parameters

* `handle` - The IOHandle to be checked.

#### loop_lines

Type: `Std::IO::IOHandle -> s -> (s -> Std::String -> Std::LoopState s s) -> Std::IO::IOFail s`

Loop on lines read from an `IOHandle`.

`loop_lines(handle, initial_state, worker)` calls `worker` on the pair of current state and a line string read from `handle`.
The function `worker` should return an updated state as `LoopState` value, i.e., a value created by `continue` or `break`.
When the `handle` reaches to the EOF or `worker` returns a `break` value, `loop_lines` returns the last state value.

Note that the line string passed to `worker` may contain a newline code at the end. To remove it, use `String::strip_last_spaces`.

The file is divided into lines at each newline, as a text editor numbers them. After a last line
that ends in a newline, `worker` is called once more with the empty string, and on an empty file
it is called once with the empty string. These are the only cases in which `worker` receives the
empty string: an empty line elsewhere comes as `"\n"`. To skip that empty string, `break` when
`worker` receives it.

##### Parameters

* `handle` - The IOHandle to be read.
* `state` - The initial state.
* `worker` - The function to be called on the pair of current state and a line string read from `handle`.

#### loop_lines_io

Type: `Std::IO::IOHandle -> s -> (s -> Std::String -> Std::IO::IOFail (Std::LoopState s s)) -> Std::IO::IOFail s`

Loop on lines read from an `IOHandle`.

Similar to `loop_lines`, but the worker function can perform an IO action. It passes `worker` the
same lines as `loop_lines`, the empty string after a last newline included.

##### Parameters

* `handle` - The IOHandle to be read.
* `state` - The initial state.
* `worker` - The function to be called on the pair of current state and a line string read from `handle`.

#### open_file

Type: `Std::Path -> Std::String -> Std::IO::IOFail Std::IO::IOHandle`

Openes a file. The second argument is a mode string for `fopen` C function.

##### Parameters

* `path` - The path to the file to be opened.
* `mode` - The mode string for `fopen` C function.

#### print

Type: `Std::String -> Std::IO ()`

Prints a string to stdout.

##### Parameters

* `msg` - The string to be printed.

#### printf

Type: `[args : Std::FormatArgs] args -> Std::String -> Std::IO ()`

Formats `values` into `template`, as `format` does, and writes the result to the standard
output.

##### Examples

```fix
main : IO () = "{} + {} = {}\n".printf((1, 2.5, "three"));
```

##### Parameters

* `values` - The values to write, in order.
* `template` - The template.

#### printfln

Type: `[args : Std::FormatArgs] args -> Std::String -> Std::IO ()`

Same as `printf`, but adds a newline at the end.

##### Parameters

* `values` - The values to write, in order.
* `template` - The template.

#### println

Type: `Std::String -> Std::IO ()`

Prints a string followed by a newline to stdout.

##### Parameters

* `msg` - The string to be printed.

#### read_bytes

Type: `Std::IO::IOHandle -> Std::IO::IOFail (Std::Array Std::U8)`

Reads all bytes from an IOHandle.

##### Parameters

* `handle` - The IOHandle to be read.

#### read_file_bytes

Type: `Std::Path -> Std::IO::IOFail (Std::Array Std::U8)`

Reads all bytes from a file.

##### Parameters

* `path` - The path to the file to be read.

#### read_file_string

Type: `Std::Path -> Std::IO::IOFail Std::String`

Reads all characters from a file.

##### Parameters

* `path` - The path to the file to be read.

#### read_line

Type: `Std::IO::IOHandle -> Std::IO::IOFail Std::String`

Reads one line from an IOHandle: the characters up to and including the next newline, or up to
the end of the file where the last line has no newline.

A line keeps its newline, so an empty line is returned as `"\n"`. Once every line has been read,
this function returns the empty string, and it is the only case in which it does. To read every
line, call this function until it returns the empty string.

##### Parameters

* `handle` - The IOHandle to be read.

#### read_n_bytes

Type: `Std::IO::IOHandle -> Std::I64 -> Std::IO::IOFail (Std::Array Std::U8)`

Reads at most n bytes from an IOHandle.

##### Parameters

* `handle` - The IOHandle to be read.
* `n` - The maximum number of bytes to be read.

#### read_string

Type: `Std::IO::IOHandle -> Std::IO::IOFail Std::String`

Reads all characters from an IOHandle.

##### Parameters

* `handle` - The IOHandle to be read.

#### stderr

Type: `Std::IO::IOHandle`

The handle for standard error.

#### stdin

Type: `Std::IO::IOHandle`

The handle for standard input.

#### stdout

Type: `Std::IO::IOHandle`

The handle for standard output.

#### unsafe_perform

Type: `Std::IO a -> a`

Executes an IO action and returns the result.

This function is unsafe because it breaks the purity of Fix.

##### Parameters

- `io` - An IO action to be performed.

#### with_file

Type: `Std::Path -> Std::String -> (Std::IO::IOHandle -> Std::IO::IOFail a) -> Std::IO::IOFail a`

Performs a function with a file handle. The second argument is a mode string for `fopen` C function.

The file handle will be closed automatically.

##### Parameters

* `path` - The path to the file to be opened.
* `mode` - The mode string for `fopen` C function.
* `action` - The function to be called on the opened file handle.

#### write_bytes

Type: `Std::IO::IOHandle -> Std::Array Std::U8 -> Std::IO::IOFail ()`

Writes a byte array into an IOHandle.

##### Parameters

* `handle` - The IOHandle to be written.
* `array` - The byte array to be written.

#### write_file_bytes

Type: `Std::Path -> Std::Array Std::U8 -> Std::IO::IOFail ()`

Writes a byte array into a file.

##### Parameters

* `path` - The path to the file to be written.
* `content` - The byte array to be written.

#### write_file_string

Type: `Std::Path -> Std::String -> Std::IO::IOFail ()`

Writes a string into a file.

##### Parameters

* `path` - The path to the file to be written.
* `content` - The string to be written.

#### write_format

Type: `[args : Std::FormatArgs] Std::IO::IOHandle -> args -> Std::String -> Std::IO::IOFail ()`

Formats `values` into `template`, as `format` does, and writes the result to `handle`.

Stops at the first write that fails, and returns its error.

##### Examples

```fix
main : IO () = write_format(stdout, (1, 2.5), "{} + {}\n").try(eprintln);
```

##### Parameters

* `handle` - The handle to write to.
* `values` - The values to write, in order.
* `template` - The template.

#### write_string

Type: `Std::IO::IOHandle -> Std::String -> Std::IO::IOFail ()`

Writes a string into an IOHandle.

##### Parameters

* `handle` - The IOHandle to be written.
* `content` - The string to be written.

### namespace Std::IO::IOFail

#### from_io_result

Type: `Std::IO (Std::Result Std::ErrMsg a) -> Std::IO::IOFail a`

Create from IO action of which returns `Result ErrMsg a`.

##### Parameters

* `io_res` - The IO action to be converted.

#### from_result

Type: `Std::Result Std::ErrMsg a -> Std::IO::IOFail a`

Creates an pure `IOFail` value from a `Result` value.

##### Parameters

* `res` - The result value to be converted.

#### lift

Type: `Std::IO a -> Std::IO::IOFail a`

Lifts an `IO` action to a successful `IOFail` action.

##### Parameters

* `io` - The IO action to be lifted.

#### throw

Type: `Std::ErrMsg -> Std::IO::IOFail a`

Creates an error `IOFail` action.

##### Parameters

* `err_msg` - The error message to be thrown.

#### to_result

Type: `Std::IO::IOFail a -> Std::IO (Std::Result Std::ErrMsg a)`

Converts an `IOFail` to an `Result` value (wrapped by `IO`).

##### Parameters

* `io_fail` - The `IOFail` value to be converted.

#### try

Type: `(Std::ErrMsg -> Std::IO a) -> Std::IO::IOFail a -> Std::IO a`

Converts an `IOFail` value to an `IO` value by an error handler (i.e., a `catch`) function.

##### Parameters

* `catch` - The error handler function to be called on the error.
* `io_fail` - The `IOFail` value to be run.

### namespace Std::IO::IOHandle

#### from_file_ptr

Type: `Std::Ptr -> Std::IO Std::IO::IOHandle`

Creates an `IOHandle` from a file pointer (i.e., pointer to C's `FILE`).

Creating two `IOHandle`s from a single file pointer is forbidden.

##### Parameters

* `file_ptr` - The file pointer to be wrapped.

#### get_file_ptr

Type: `Std::IO::IOHandle -> Std::IO Std::Ptr`

Gets pointer to C's `FILE` value from an `IOHandle`.

If the `IOHandle` is already closed, the function returns `nullptr`.

NOTE:
Do not directly close the file pointer by `fclose` or other functions.
Instead you should close `IOHandle` by `IO::close_file`.

NOTE:
If `IO::close` is called while using the `Ptr` obtained by this function, the `Ptr` becomes invalid and may cause undefined behavior.

##### Parameters

* `handle` - The IOHandle to get the file pointer from.

### namespace Std::Indexable

#### act_at_index

Type: `[c : Std::Indexable, f : Std::Functor] Std::Indexable::Index c -> (Std::Indexable::Elem c -> f (Std::Indexable::Elem c)) -> c -> f c`

Trait member of `Std::Indexable`

Act on an index.

##### Parameters

* `i` - The index.
* `f` - The functorial action to be performed on the element at the specified index.
* `c` - The collection.

#### iact

Type: `[f : Std::Functor] (a -> f a) -> ((a -> f a) -> f b) -> f b`

Modify a value in a store using a functorial action.

Stores can be created using index syntax on `Indexable`s or structs.

##### Examples

```fix
let arr = [1, 2, 3];
let arr = arr[1].iact(|x| some(x * 10));
assert_eq(|_|"", arr, some([1, 20, 3]))
```

##### Parameters

* `f` - The functorial action to modify the value.
* `store` - The store.

#### iget

Type: `((a -> Std::Const a a) -> Std::Const a b) -> a`

Get a value from a store.

Stores can be created using index syntax on `Indexable`s or structs.

##### Examples

```fix
let arr = [1, 2, 3];
assert_eq(|_|"", arr[1].iget, 2)
```

##### Parameters

* `store` - The store.

#### imod

Type: `(a -> a) -> ((a -> Std::Identity a) -> Std::Identity b) -> b`

Modify a value in a store using a function.

Stores can be created using index syntax on `Indexable`s or structs.

##### Examples

```fix
let arr = [1, 2, 3];
let arr = arr[1].imod(|x| x * 10);
assert_eq(|_|"", arr, [1, 20, 3])
```

##### Parameters

* `f` - The function to modify the value.
* `store` - The store.

#### iset

Type: `a -> ((a -> Std::Identity a) -> Std::Identity b) -> b`

Set a value into a store.

Stores can be created using index syntax on `Indexable`s or structs.

##### Examples

```fix
let arr = [1, 2, 3];
let arr = arr[1].iset(42);
assert_eq(|_|"", arr, [1, 42, 3])
```

##### Parameters

* `x` - The value to be set.
* `store` - The store.

#### ixchg

Type: `a -> ((a -> (a, a)) -> (a, b)) -> (b, a)`

Exchange a value in a store with a new value.

Stores can be created using index syntax on `Indexable`s or structs.

##### Examples

```fix
let arr = [1, 2, 3];
let (arr, x) = arr[1].ixchg(42);
assert_eq(|_|"", x, 2);;
assert_eq(|_|"", arr, [1, 42, 3])
```

##### Parameters

* `new` - The new value to be set.
* `store` - The store.

### namespace Std::Iterator

#### advance

Type: `[iter : Std::Iterator] iter -> Std::Option (iter, Std::Iterator::Item iter)`

Trait member of `Std::Iterator`

Advances the iterator and returns the next element and the next state.
If the iterator has no more elements, it returns `none()`.

##### Parameters

* `iter` - The iterator to be advanced.

#### append

Type: `[?out : Std::Iterator, input1 : Std::Iterator, input2 : Std::Iterator, Std::Iterator::Item ?out = a, Std::Iterator::Item input1 = a, Std::Iterator::Item input2 = a] input2 -> input1 -> ?out`

Append two iterators.

NOTE: Since this function is designed so that `iter1.append(iter2)` appends `iter2` after `iter1`, `append(iter1, iter2)` appends iterators in the opposite order.

##### Parameters

* `second` - The second iterator.
* `first` - The first iterator.

##### Examples

```fix
assert_eq(|_|"", [1, 2].to_iter.append([3, 4].to_iter).to_array, [1, 2, 3, 4])
```

#### bang

Type: `[?out : Std::Iterator, input : Std::Iterator, Std::Iterator::Item ?out = a, Std::Iterator::Item input = a] input -> ?out`

Convert any iterator to an array iterator.

All elements of the input iterator are collected into an array. Therefore, this function may consume a lot of memory.
On the other hand, iteration may be faster by banging.

##### Parameters

* `iter` - The iterator.

#### check_all

Type: `[it : Std::Iterator, Std::Iterator::Item it = a] (a -> Std::Bool) -> it -> Std::Bool`

Check if all elements of an iterator satisfy a given predicate.

##### Parameters

* `pred` - The predicate function to be applied to each element of the iterator.
* `iter` - The iterator to be checked.

#### check_any

Type: `[it : Std::Iterator, Std::Iterator::Item it = a] (a -> Std::Bool) -> it -> Std::Bool`

Check if any element of an iterator satisfies a given predicate.

##### Parameters

* `pred` - The predicate function to be applied to each element of the iterator.
* `iter` - The iterator to be checked.

#### collect_m

Type: `[iter : Std::Iterator, m : Std::Monad, Std::Iterator::Item iter = m a] iter -> m (Std::Array a)`

Executes monadic actions and collects the results into an array.

##### Parameters

* `iter` - The iterator of monads to be collected.

##### Examples

```fix
assert_eq(|_|"", [some(1), some(2)].to_iter.collect_m, some([1, 2]));;
assert_eq(|_|"", [some(1), none()].to_iter.collect_m, none())
```

#### count_up

Type: `[?it : Std::Iterator, Std::Iterator::Item ?it = Std::I64] Std::I64 -> ?it`

Create an iterator that counts up from a number.

`count_up(start)` generates an infinite sequence of numbers starting from `start`.

##### Parameters

* `start` - The start of the count.

#### empty

Type: `[?it : Std::Iterator, Std::Iterator::Item ?it = a] ?it`

An iterator that yields no elements.

NOTE: When using this iterator, you may need to specify the element type explicitly, e.g., via a type annotation on the surrounding expression.

#### enumerate

Type: `[?out : Std::Iterator, input : Std::Iterator, Std::Iterator::Item ?out = (Std::I64, Std::Iterator::Item input)] input -> ?out`

Creates an iterator that yields elements along with their index.

##### Parameters

* `iter` - The iterator to be enumerated.

#### filter

Type: `[?out : Std::Iterator, input : Std::Iterator, Std::Iterator::Item ?out = a, Std::Iterator::Item input = a] (a -> Std::Bool) -> input -> ?out`

Filter the elements of an iterator by a predicate.

`iter.filter(pred)` returns an iterator that only yields elements of `iter` for which `pred` returns `true`.

##### Parameters

* `predicate` - The predicate function to be applied to each element of the iterator.
* `iter` - The iterator to be filtered.

#### filter_map

Type: `[?out : Std::Iterator, input : Std::Iterator, Std::Iterator::Item ?out = b, Std::Iterator::Item input = a] (a -> Std::Option b) -> input -> ?out`

Filter and map the elements of an iterator.

`iter.filter_map(f)` returns an iterator that applies `f` to each element of `iter` and yields the result if it is `some`.

##### Parameters

* `f` - The function to be applied to each element of the iterator.
* `iter` - The iterator to be filtered and mapped.

#### flat_map

Type: `[?out : Std::Iterator, inner : Std::Iterator, input : Std::Iterator, Std::Iterator::Item ?out = b, Std::Iterator::Item inner = b, Std::Iterator::Item input = a] (a -> inner) -> input -> ?out`

Apply a function to each element of an iterator and flatten the result.

##### Parameters

* `f` - The function to be applied to each element of the iterator.
* `iter` - The iterator.

#### flatten

Type: `[?out : Std::Iterator, inner : Std::Iterator, input : Std::Iterator, Std::Iterator::Item ?out = Std::Iterator::Item inner, Std::Iterator::Item input = inner] input -> ?out`

Flatten an iterator of iterators.

##### Parameters

* `iter_iter` - The iterator of iterators.

#### fold

Type: `[iter : Std::Iterator, Std::Iterator::Item iter = a] s -> (a -> s -> s) -> iter -> s`

Fold the elements of an iterator from left to right.

Conceptually, `[a0, a1, a2, ...].to_iter.fold(s, op) = s.op(a0).op(a1).op(a2)...`.

##### Parameters

* `s` - The initial state.
* `body` - The function to be called on the pair of an element and the current state.
* `iter` - The iterator to be folded.

##### Examples

```fix
assert_eq(|_|"", ["a", "b", "c"].to_iter.fold("", |x, acc| acc + x), "abc")
```

#### fold_m

Type: `[iter : Std::Iterator, m : Std::Monad, Std::Iterator::Item iter = a] s -> (a -> s -> m s) -> iter -> m s`

Fold the elements of an iterator from left to right by monadic action.

##### Parameters

* `s` - The initial state.
* `body` - The function to be called on the pair of an element and the current state.
* `iter` - The iterator to be folded.

#### from_array

Type: `[?it : Std::Iterator, Std::Iterator::Item ?it = a] Std::Array a -> ?it`

Create an iterator from an array.

##### Parameters

* `array` - The array to be converted to an iterator.

#### from_map

Type: `[?it : Std::Iterator, Std::Iterator::Item ?it = a] (Std::I64 -> a) -> ?it`

Create an iterator by a function that returns element at each index.

##### Parameters

* `map` - The function that takes an index and returns the element at that index.

##### Examples

```fix
assert_eq(|_|"", Iterator::from_map(|i| i * i).take(4).to_array, [0, 1, 4, 9])
```

#### generate

Type: `[?it : Std::Iterator, Std::Iterator::Item ?it = a] s -> (s -> Std::Option (s, a)) -> ?it`

Create an iterator that generates elements by the state transition function.

##### Parameters

* `state` - The initial state.
* `transition` - The state transition function that takes the current state and returns the next state and the next element.

##### Examples

```fix
// The powers of 2 up to 100.
let powers = generate(1, |n| if n > 100 { none() } else { some((n * 2, n)) });
assert_eq(|_|"", powers.to_array, [1, 2, 4, 8, 16, 32, 64])
```

#### get_first

Type: `[iter : Std::Iterator] iter -> Std::Option (Std::Iterator::Item iter)`

Get the first element of an iterator.

If the iterator is empty, this function returns `none()`.

##### Parameters

* `iter` - The iterator.

#### get_last

Type: `[iter : Std::Iterator] iter -> Std::Option (Std::Iterator::Item iter)`

Get the last element of an iterator.

If the iterator is empty, this function returns `none()`.

##### Parameters

* `iter` - The iterator.

#### get_size

Type: `[iter : Std::Iterator] iter -> Std::I64`

Get the number of elements in an iterator.

##### Parameters

* `iter` - The iterator to be counted.

#### get_tail

Type: `[iter : Std::Iterator] iter -> Std::Option iter`

Get the tail of an iterator.

If the iterator is empty, this function returns `none()`.

##### Parameters

* `iter` - The iterator.

#### intersperse

Type: `[?out : Std::Iterator, input : Std::Iterator, Std::Iterator::Item ?out = a, Std::Iterator::Item input = a] a -> input -> ?out`

Intersperse an element between elements of an iterator.

Example:
```fix
assert_eq(|_|"", [1, 2, 3].to_iter.intersperse(0).to_array, [1, 0, 2, 0, 3])
```

##### Parameters

* `sep` - The element to be interspersed.
* `iter` - The iterator.

#### is_empty

Type: `[iter : Std::Iterator] iter -> Std::Bool`

Is an iterator empty?

##### Parameters

* `iter` - The iterator.

#### is_equal

Type: `[a : Std::Eq, iter1 : Std::Iterator, iter2 : Std::Iterator, Std::Iterator::Item iter1 = a, Std::Iterator::Item iter2 = a] iter1 -> iter2 -> Std::Bool`

Compare two iterators by their elements.

##### Parameters

* `iter1` - The first iterator to be compared.
* `iter2` - The second iterator to be compared.

#### joined_with

Type: `Std::String -> it -> Std::Format::Joined it`

Wraps `elements` so that `format` writes them with `separator` between them, as `String::join`
joins strings.

##### Examples

```fix
assert_eq(|_|"", "{}".format(([1, 2, 3].to_iter.joined_with(", "),)), "1, 2, 3")
```

##### Parameters

* `separator` - The text to write between two elements.
* `elements` - The elements.

#### loop_iter

Type: `[iter : Std::Iterator, Std::Iterator::Item iter = a] s -> (a -> s -> Std::LoopState s s) -> iter -> s`

Loop over the elements of an iterator.

This function is similar to `fold` but a more general version of it. It allows the user to break out of the loop at any point.

##### Parameters

* `s` - The initial state.
* `body` - The function to be called on the pair of an element and the current state.
* `iter` - The iterator to be looped.

##### Examples

```fix
// Sum the elements until the sum would exceed 10.
let sum = range(1, 100).loop_iter(0, |i, acc| if acc + i > 10 { break $ acc } else { continue $ acc + i });
assert_eq(|_|"", sum, 10)
```

#### loop_iter_m

Type: `[iter : Std::Iterator, m : Std::Monad, Std::Iterator::Item iter = a] s -> (a -> s -> m (Std::LoopState s s)) -> iter -> m s`

Loop over the elements of an iterator by monadic action.

##### Parameters

* `s` - The initial state.
* `body` - The function to be called on the pair of an element and the current state.
* `iter` - The iterator to be looped.

#### loop_iter_ms

Type: `[iter : Std::Iterator, m : Std::Monad, Std::Iterator::Item iter = a] s -> (a -> s -> m (Std::LoopState s b)) -> iter -> m (Std::LoopState s b)`

Loop over the elements of an iterator by monadic action.

This function is similar to `loop_iter_s`, but it returns a `LoopState`.
This allows you to return different types for `break_m` and `continue_m`.

##### Parameters

* `s` - The initial state.
* `body` - The function to be called on the pair of an element and the current state.
* `iter` - The iterator to be looped.

#### loop_iter_s

Type: `[iter : Std::Iterator, Std::Iterator::Item iter = a] s -> (a -> s -> Std::LoopState s b) -> iter -> Std::LoopState s b`

Loop over the elements of an iterator.

This function is similar to `loop_iter`, but it returns a `LoopState`.
This allows you to return different types for `break` and `continue`.

##### Parameters

* `s` - The initial state.
* `body` - The function to be called on the pair of an element and the current state.
* `iter` - The iterator to be looped.

##### Examples

```fix
// Find the index of the first even element.
let res = [3, 5, 8, 9].to_iter.loop_iter_s(0, |x, i| if x % 2 == 0 { break $ i } else { continue $ i + 1 });
assert_eq(|_|"", res.as_break, 2)
```

#### map

Type: `[?out : Std::Iterator, input : Std::Iterator, Std::Iterator::Item ?out = b, Std::Iterator::Item input = a] (a -> b) -> input -> ?out`

Map a function over an iterator.

`iter.map(f)` returns an iterator that applies `f` to each element of `iter`.

##### Parameters

* `f` - The function to be applied to each element of the iterator.
* `iter` - The iterator to be mapped.

#### pop_first

Type: `[iter : Std::Iterator] iter -> iter`

Remove the first element of an iterator.

If the iterator is empty, this function does nothing.

##### Parameters

* `iter` - The iterator.

#### product

Type: `[?out : Std::Iterator, input1 : Std::Iterator, input2 : Std::Iterator, Std::Iterator::Item ?out = (a, b), Std::Iterator::Item input1 = a, Std::Iterator::Item input2 = b] input2 -> input1 -> ?out`

Create an iterator that yields the Cartesian product of two iterators.

NOTE: Since this function is designed so that `iter1.product(iter2)` yields the Cartesian product, the elements of `product(iter2, iter1)` are in the opposite order.

Example:
```fix
assert_eq(|_|"", range(1, 4).product(['a', 'b'].to_iter).to_array, [(1, 'a'), (2, 'a'), (3, 'a'), (1, 'b'), (2, 'b'), (3, 'b')])
```

##### Parameters

* `second` - The second iterator.
* `first` - The first iterator.

#### push_front

Type: `[?out : Std::Iterator, input : Std::Iterator, Std::Iterator::Item ?out = a, Std::Iterator::Item input = a] a -> input -> ?out`

Push an element to the front of an iterator.

##### Parameters

* `head` - The element to be pushed.
* `tail` - The iterator to be pushed to.

#### range

Type: `[?it : Std::Iterator, Std::Iterator::Item ?it = Std::I64] Std::I64 -> Std::I64 -> ?it`

Create an iterator that generates a range of numbers.

`range(a, b)` generates a range of numbers from `a` to `b - 1`.

If `a` is greater than or equal to `b`, the iterator will an empty iterator.

##### Parameters

* `start` - The start of the range.
* `end` - The end of the range.

#### range_step

Type: `[?it : Std::Iterator, Std::Iterator::Item ?it = Std::I64] Std::I64 -> Std::I64 -> Std::I64 -> ?it`

Create an iterator that generates a range of numbers with a step.

`range_step(a, b, s)` yields `a, a + s, a + 2*s, ...`, stopping before it would pass `b`:
values stay below `b` when `s > 0` and above `b` when `s < 0`. It is empty when `s` points
away from `b`. `s` must not be 0.

##### Parameters

* `start` - The start of the range.
* `end` - The end of the range.
* `step` - The step of the range.

##### Examples

```fix
assert_eq(|_|"", range_step(10, 0, -3).to_array, [10, 7, 4, 1])
```

#### reverse

Type: `[?out : Std::Iterator, input : Std::Iterator, Std::Iterator::Item ?out = a, Std::Iterator::Item input = a] input -> ?out`

Reverses an iterator.

NOTE: This function puts all elements of the iterator into an array, so it may consume a lot of memory.

##### Parameters

* `iter` - The iterator to be reversed.

#### sum

Type: `[a : Std::Additive, iter : Std::Iterator, Std::Iterator::Item iter = a] iter -> a`

Calculate the sum of the elements of an iterator.

##### Parameters

* `iter` - The iterator of elements to be summed.

#### take

Type: `[?out : Std::Iterator, input : Std::Iterator, Std::Iterator::Item ?out = Std::Iterator::Item input] Std::I64 -> input -> ?out`

Take the first `n` elements of an iterator.

##### Parameters

* `n` - The number of elements to be taken.
* `iter` - The iterator to be taken from.

#### take_while

Type: `[?out : Std::Iterator, input : Std::Iterator, Std::Iterator::Item ?out = a, Std::Iterator::Item input = a] (a -> Std::Bool) -> input -> ?out`

Take elements from an iterator while a predicate holds.

##### Parameters

* `predicate` - The predicate function to be applied to each element of the iterator.
* `iter` - The iterator to be taken from.

#### to_array

Type: `[iter : Std::Iterator, Std::Iterator::Item iter = a] iter -> Std::Array a`

Convert an iterator to an array.

##### Parameters

* `iter` - The iterator to be converted.

#### to_dyn

Type: `[iter : Std::Iterator, Std::Iterator::Item iter = a] iter -> Std::Iterator::DynIterator a`

Convert an iterator into a dynamic iterator.

##### Parameters

* `iter` - The iterator to be converted.

#### zip

Type: `[?out : Std::Iterator, input1 : Std::Iterator, input2 : Std::Iterator, Std::Iterator::Item ?out = (Std::Iterator::Item input1, Std::Iterator::Item input2)] input2 -> input1 -> ?out`

Zip two iterators.

NOTE: Since this function is designed so that `iter1.zip(iter2)` zips `iter1` and `iter2`, the elements of `zip(iter2, iter1)` are in the opposite order.

##### Parameters

* `second` - The second iterator.
* `first` - The first iterator.

##### Examples

```fix
assert_eq(|_|"", [1, 2].to_iter.zip(['a', 'b'].to_iter).to_array, [(1, 'a'), (2, 'b')])
```

### namespace Std::Iterator::DynIterator

#### empty

Type: `Std::Iterator::DynIterator a`

Creates an empty dynamic iterator.

### namespace Std::LessThan

#### less_than

Type: `[a : Std::LessThan] a -> a -> Std::Bool`

Trait member of `Std::LessThan`

Compares two values. An expression `x < y` is translated to `less_than(x, y)`.

##### Parameters

* `lhs`
* `rhs`

#### max

Type: `[a : Std::LessThan] a -> a -> a`

The maximum of two values.

##### Parameters

* `lhs` - The first value.
* `rhs` - The second value.

#### min

Type: `[a : Std::LessThan] a -> a -> a`

The minimum of two values.

##### Parameters

* `lhs` - The first value.
* `rhs` - The second value.

### namespace Std::LessThanOrEq

#### less_than_or_eq

Type: `[a : Std::LessThanOrEq] a -> a -> Std::Bool`

Trait member of `Std::LessThanOrEq`

Compares two values. An expression `x <= y` is translated to `less_than_or_eq(x, y)`.

##### Parameters

* `lhs`
* `rhs`

### namespace Std::LoopState

#### break_m

Type: `[m : Std::Monad] r -> m (Std::LoopState s r)`

Make a break value wrapped in a monad.

This is used with `loop_m` function.

#### continue_m

Type: `[m : Std::Monad] s -> m (Std::LoopState s r)`

Make a continue value wrapped in a monad.

This is used with `loop_m` function.

### namespace Std::Monad

#### bind

Type: `[m : Std::Monad] (a -> m b) -> m a -> m b`

Trait member of `Std::Monad`

Evaluate a monadic action, and pass the result to the next action.

##### Parameters

* `continuation` - The following action.
* `action` - The first action.

#### flatten

Type: `[m : Std::Monad] m (m a) -> m a`

Flattens a nested monadic action.

##### Parameters

* `nested_monad`

#### pure

Type: `[m : Std::Monad] a -> m a`

Trait member of `Std::Monad`

Creates a pure monadic action which just returns a specified value.

##### Parameters

* `value`

#### unless

Type: `[m : Std::Monad] Std::Bool -> m () -> m ()`

`unless(cond, act)` where `act` is a monadic value which returns `()` perfoms `act` only when `cond` is false.

##### Parameters

* `condition`
* `action`

#### when

Type: `[m : Std::Monad] Std::Bool -> m () -> m ()`

`when(cond, act)` where `act` is a monadic value which returns `()` perfoms `act` only when `cond` is true.

##### Parameters

* `condition`
* `action`

### namespace Std::Mul

#### mul

Type: `[a : Std::Mul] a -> a -> a`

Trait member of `Std::Mul`

Multiplies a value by another value. An expression `x * y` is translated to `mul(x, y)`.

##### Parameters

* `lhs`
* `rhs`

### namespace Std::Neg

#### neg

Type: `[a : Std::Neg] a -> a`

Trait member of `Std::Neg`

Negates a value. An expression `-x` is translated to `neg(x)`.

### namespace Std::Not

#### not

Type: `[a : Std::Not] a -> a`

Trait member of `Std::Not`

Logical NOT of a value. An expression `!x` is translated to `not(x)`.

### namespace Std::One

#### one

Type: `[a : Std::One] a`

Trait member of `Std::One`

### namespace Std::Option

#### as_some_or

Type: `a -> Std::Option a -> a`

Unwrap an option value if it is `some`, or returns given default value if it is `none`.

##### Parameters

* `default` - The default value to be returned if the option is `none`.
* `opt` - The option value to be unwrapped.

#### map_or

Type: `b -> (a -> b) -> Std::Option a -> b`

Returns the provided default value if the option is none, or applies a function to the contained value if the option is some.

##### Parameters

* `default` - The default value to be returned if the option is `none`.
* `f` - The function to be applied to the contained value if the option is `some`.

#### to_iter

Type: `[?it : Std::Iterator, Std::Iterator::Item ?it = a] Std::Option a -> ?it`

Converts an option into an iterator.

### namespace Std::Ptr

#### add_offset

Type: `Std::I64 -> Std::Ptr -> Std::Ptr`

Adds an offset to a pointer.

##### Parameters

* `offset` - The number of bytes to add. It may be negative.
* `ptr` - The pointer whose address the offset is added to.

#### offset_from

Type: `Std::Ptr -> Std::Ptr -> Std::I64`

The distance in bytes from one pointer to another.

`ptr.offset_from(origin)` is the number of bytes from `origin` to `ptr`. It is negative when `ptr`
holds the lower address.

##### Parameters

* `origin` - The pointer the distance is measured from.
* `ptr` - The pointer the distance is measured to.

#### subtract_ptr

**Deprecated**: Use `Std::Ptr::offset_from` instead.

Type: `Std::Ptr -> Std::Ptr -> Std::I64`

Deprecated alias for `Std::Ptr::offset_from`.

### namespace Std::Rem

#### rem

Type: `[a : Std::Rem] a -> a -> a`

Trait member of `Std::Rem`

Calculate remainder of a value dividing another value. An expression `x % y` is translated to `rem(x, y)`.

##### Parameters

* `lhs`
* `rhs`

### namespace Std::Result

#### unwrap

Type: `Std::Result e o -> o`

Returns the containing value if the value is ok, or otherwise aborts the program.

##### Parameters

* `res` - The result value to be unwrapped.

### namespace Std::String

#### @size

Type: `Std::String -> Std::I64`

Gets the size of a string without counting the null-terminator.

##### Parameters

* `string` - The string to get the size from.

#### borrow_c_str

Type: `(Std::Ptr -> a) -> Std::String -> a`

Call a function with a null-terminated C string.

##### Parameters

* `borrower` - The function to be called with the C string.
* `str` - The string.

#### borrow_c_str_io

Type: `(Std::Ptr -> Std::IO a) -> Std::String -> Std::IO a`

Call an IO action with a null-terminated C string.

##### Parameters

* `borrower` - The IO action to be called with the C string.
* `str` - The string.

#### concat

Type: `Std::String -> Std::String -> Std::String`

Concatenate two strings.

Note: Since `s1.concat(s2)` puts `s2` after `s1`, the argument written first is the one that
goes second in the result.

##### Parameters

* `rhs` - The string that goes second.
* `lhs` - The string that goes first.

##### Examples

```fix
assert_eq(|_|"", "ab".concat("cd"), "abcd")
```

#### concat_iter

Type: `[strs : Std::Iterator, Std::Iterator::Item strs = Std::String] strs -> Std::String`

Concatenate an iterator of strings.

##### Parameters

* `iter` - The iterator of strings.

#### contains

Type: `Std::String -> Std::String -> Std::Bool`

Checks if a string contains a given substring.

##### Parameters

* `substr` - The substring to be checked.
* `str` - The string to be searched.

#### empty

Type: `Std::I64 -> Std::String`

Create an empty string with a given capacity.

##### Parameters

* `capacity` - The capacity of the string to be created.

#### ends_with

Type: `Std::String -> Std::String -> Std::Bool`

Checks if a string ends with a given suffix.

##### Parameters

* `suffix` - The suffix to be checked.
* `str` - The string

#### find

Type: `Std::String -> Std::I64 -> Std::String -> Std::Option Std::I64`

`str.find(token, start_idx)` finds the index where `token` first appears in `str`, searching
from `start_idx`. A negative `start_idx` searches from the beginning of `str`.

The index it answers with is at least `start_idx`, with one exception:
`str.find("", start_idx)` with `start_idx >= str.@size` answers with `str.@size`.

##### Parameters

* `token` - The token to be searched.
* `start_idx` - The index to start searching from.
* `str` - The string to be searched.

##### Examples

```fix
assert_eq(|_|"", "abcabc".find("bc", 0), some(1));;
assert_eq(|_|"", "abcabc".find("bc", 2), some(4))
```

#### format

Type: `[args : Std::FormatArgs] args -> Std::String -> Std::String`

Replaces the placeholders `{}` in a template with values.

Each `{}` is replaced with the text of the next value, as `Format` writes it. `{{` and `}}` are
written as `{` and `}`.

Pass the values as a tuple. The values may have different types. Write `(x,)` for one value and
`()` for none.

The program aborts if the number of placeholders differs from the number of values, or if the
template has a `{` or `}` that is not part of a placeholder or an escape.

`IO::printf` writes the same text to the standard output, and `IO::write_format` writes it to
any handle, such as a file. A wrapper such as `with_precision` or `right_aligned_to` changes how
a value is written, and one wrapper can wrap another:
`"[{}]".format((3.14159.with_precision(2_U8).right_aligned_to(6),))` is `"[  3.14]"`.

##### Examples

```fix
assert_eq(|_|"", "{} + {} = {}".format((1, 2.5, "three")), "1 + 2.5 = three");;
assert_eq(|_|"", "x = {}".format((42,)), "x = 42");;
assert_eq(|_|"", "{{{}}}".format((1,)), "{1}")
```

##### Parameters

* `values` - The values to write, in order.
* `template` - The template.

#### from_U8

Type: `Std::U8 -> Std::String`

Creates a string from a byte.

Example:
```fix
assert_eq(|_|"", String::from_U8('a'), "a");;
assert_eq(|_|"", String::from_U8('\x00'), "")
```

##### Parameters

* `byte` - The byte to be converted.

#### get_bytes

Type: `Std::String -> Std::Array Std::U8`

Gets the byte array of a string, containing null-terminator.

##### Parameters

* `str` - The string to be converted.

#### get_first_byte

Type: `Std::String -> Std::Option Std::U8`

Gets the first byte of a string. Returns none if the string is empty.

##### Parameters

* `str` - The string to be converted.

#### get_last_byte

Type: `Std::String -> Std::Option Std::U8`

Gets the last byte of a string. Returns none if the string is empty.

##### Parameters

* `str` - The string to be converted.

#### get_size

**Deprecated**: Use `Std::String::@size` instead.

Type: `Std::String -> Std::I64`

Gets the length of a string without counting the null-terminator.

##### Parameters

* `str` - The string to be converted.

#### get_sub

Type: `Std::I64 -> Std::I64 -> Std::String -> Std::String`

`String` version of `Array::get_sub`.

##### Parameters

* `start` - The start index of the substring.
* `end` - The end index of the substring.
* `str` - The string to be sliced.

##### Examples

```fix
assert_eq(|_|"", "hello".get_sub(1, 3), "el")
```

#### is_empty

Type: `Std::String -> Std::Bool`

Returns if the string is empty or not.

##### Parameters

* `str` - The string to be checked.

#### join

Type: `[ss : Std::Iterator, Std::Iterator::Item ss = Std::String] Std::String -> ss -> Std::String`

Joins (an iterator of) strings by a separator.

##### Parameters

* `sep` - The separator to be used for joining.
* `iter` - The iterator of strings to be joined.

##### Examples

```fix
assert_eq(|_|"", ["a", "b", "c"].to_iter.join(", "), "a, b, c")
```

#### pop_back_byte

Type: `Std::String -> Std::String`

Removes the last byte.

If the string is empty, this function does nothing.

##### Parameters

* `str` - The string to be modified.

#### populate

**Deprecated**: Use `Std::String::format` instead.

Type: `Std::Array Std::String -> Std::String -> Std::String`

Populate strings into a template string. `String::format` does the same with values of any
types implementing `Format`.

i-th "{}" in the template string is replaced by i-th string.

 "{{" and "}}" are escaped to "{" and "}".

If the number of placeholders does not match with the number of strings, this function halts the program.

##### Parameters

- `vs`: The array of strings ("values") to be inserted into the template string.
- `template`: The template string.

##### Examples

```fix
assert_eq(|_|"", "{}, {}!".populate(["Hello", "world"]), "Hello, world!");;
assert_eq(|_|"", "{{ x = {}, y = {} }}".populate([1.to_string, 2.to_string]), "{ x = 1, y = 2 }")
```

#### split

Type: `[?it : Std::Iterator, Std::Iterator::Item ?it = Std::String] Std::String -> Std::String -> ?it`

`str.split(sep)` splits `str` by `sep` into an iterator.

Example:
```fix
assert_eq(|_|"Ex. 1", "ab,c,".split(",").to_array, ["ab", "c", ""]);;
assert_eq(|_|"Ex. 2", "abc".split(",").to_array, ["abc"]);;
assert_eq(|_|"Ex. 3", "abc".split("").to_array, ["a", "b", "c"]) // Special behavior when the separator is empty.
```

##### Parameters

* `sep` - The separator to be used for splitting.
* `str` - The string to be split.

#### starts_with

Type: `Std::String -> Std::String -> Std::Bool`

Checks if a string starts with a given prefix.

##### Parameters

* `prefix` - The prefix to be checked.
* `str` - The string

#### strip_first_bytes

Type: `(Std::U8 -> Std::Bool) -> Std::String -> Std::String`

Removes the first byte of a string while it satisifies the specified condition.

##### Parameters

* `cond` - The condition for the byte to be removed.
* `str` - The string to be modified.

#### strip_first_spaces

Type: `Std::String -> Std::String`

Removes leading whitespace characters.

##### Parameters

* `str` - The string to be modified.

#### strip_last_bytes

Type: `(Std::U8 -> Std::Bool) -> Std::String -> Std::String`

Removes the last byte of a string while it satisifies the specified condition.

##### Parameters

* `cond` - The condition for the byte to be removed.

#### strip_last_newlines

Type: `Std::String -> Std::String`

Removes newlines and carriage returns at the end of the string.

##### Parameters

* `str` - The string to be modified.

#### strip_last_spaces

Type: `Std::String -> Std::String`

Removes trailing whitespace characters.

##### Parameters

* `str` - The string to be modified.

#### strip_spaces

Type: `Std::String -> Std::String`

Strips leading and trailing whitespace characters.

##### Parameters

* `str` - The string to be modified.

#### to_iter_bytes

Type: `[?it : Std::Iterator, Std::Iterator::Item ?it = Std::U8] Std::String -> ?it`

Creates an iterator over the bytes of a string, excluding null-terminator.

##### Parameters

* `s` - The string to iterate over.

#### unsafe_from_c_str_ptr

Type: `Std::Ptr -> Std::String`

Create a `String` from a pointer to a null-terminated C string.

If the pointer is not pointing to a valid null-terminated C string, this function causes undefined behavior.

If you have an `Array U8` containing a null-terminated C string, use `FromBytes::from_bytes` instead.

There is also an IO version of this function, `unsafe_from_c_str_ptr_io`.

Since this function is not an `IO` action, the compiler does not guarantee the order of execution between this function and `IO` actions.
Do not use this function if you perform `IO` operations that modify the content pointed to by `ptr` or free `ptr`.

For example,
```fix
let str = unsafe_from_c_str_ptr(ptr);
FFI_CALL_IO[() free(Ptr), ptr];;
```
may be rewritten to:
```fix
FFI_CALL_IO[() free(Ptr), ptr];;
let str = unsafe_from_c_str_ptr(ptr);
```
which can cause undefined behavior.

##### Parameters

* `ptr` - The pointer to a null-terminated C string.

#### unsafe_from_c_str_ptr_io

Type: `Std::Ptr -> Std::IO Std::String`

Create a `String` from a pointer to a null-terminated C string, via an IO action.

If the pointer is not pointing to a valid null-terminated C string, this function causes undefined behavior.

If you have an `Array U8` containing a null-terminated C string, use `FromBytes::from_bytes` instead.

### namespace Std::Sub

#### sub

Type: `[a : Std::Sub] a -> a -> a`

Trait member of `Std::Sub`

Subtracts a value from another value. An expression `x - y` is translated to `sub(x, y)`.

##### Parameters

* `lhs`
* `rhs`

### namespace Std::TextWriter

#### flush_if_full

Type: `[m : Std::TextWriter] Std::Format::TextOut -> m Std::Format::TextOut`

Trait member of `Std::TextWriter`

If `out` is longer than a threshold, writes it to the destination and returns an empty
`TextOut`. Otherwise returns `out` unchanged. Each implementation of this trait sets its own
threshold.

##### Parameters

* `out` - The text written so far.

### namespace Std::ToBytes

#### to_bytes

Type: `[a : Std::ToBytes] a -> Std::Array Std::U8`

Trait member of `Std::ToBytes`

### namespace Std::ToCChar

#### c_char

Type: `[a : Std::ToCChar] a -> Std::FFI::CChar`

Trait member of `Std::ToCChar`

Casts a value into `CChar` type.

A floating-point value is rounded towards zero. Where the rounded value lies outside the range of `CChar`, and where the value is a NaN, the result is unspecified; `--check-integer-operations` stops the program there.

### namespace Std::ToCDouble

#### c_double

Type: `[a : Std::ToCDouble] a -> Std::FFI::CDouble`

Trait member of `Std::ToCDouble`

Casts a value into `CDouble` type.

### namespace Std::ToCFloat

#### c_float

Type: `[a : Std::ToCFloat] a -> Std::FFI::CFloat`

Trait member of `Std::ToCFloat`

Casts a value into `CFloat` type.

### namespace Std::ToCInt

#### c_int

Type: `[a : Std::ToCInt] a -> Std::FFI::CInt`

Trait member of `Std::ToCInt`

Casts a value into `CInt` type.

A floating-point value is rounded towards zero. Where the rounded value lies outside the range of `CInt`, and where the value is a NaN, the result is unspecified; `--check-integer-operations` stops the program there.

### namespace Std::ToCLong

#### c_long

Type: `[a : Std::ToCLong] a -> Std::FFI::CLong`

Trait member of `Std::ToCLong`

Casts a value into `CLong` type.

A floating-point value is rounded towards zero. Where the rounded value lies outside the range of `CLong`, and where the value is a NaN, the result is unspecified; `--check-integer-operations` stops the program there.

### namespace Std::ToCLongLong

#### c_long_long

Type: `[a : Std::ToCLongLong] a -> Std::FFI::CLongLong`

Trait member of `Std::ToCLongLong`

Casts a value into `CLongLong` type.

A floating-point value is rounded towards zero. Where the rounded value lies outside the range of `CLongLong`, and where the value is a NaN, the result is unspecified; `--check-integer-operations` stops the program there.

### namespace Std::ToCShort

#### c_short

Type: `[a : Std::ToCShort] a -> Std::FFI::CShort`

Trait member of `Std::ToCShort`

Casts a value into `CShort` type.

A floating-point value is rounded towards zero. Where the rounded value lies outside the range of `CShort`, and where the value is a NaN, the result is unspecified; `--check-integer-operations` stops the program there.

### namespace Std::ToCSizeT

#### c_size_t

Type: `[a : Std::ToCSizeT] a -> Std::FFI::CSizeT`

Trait member of `Std::ToCSizeT`

Casts a value into `CSizeT` type.

A floating-point value is rounded towards zero. Where the rounded value lies outside the range of `CSizeT`, and where the value is a NaN, the result is unspecified; `--check-integer-operations` stops the program there.

### namespace Std::ToCUnsignedChar

#### c_unsigned_char

Type: `[a : Std::ToCUnsignedChar] a -> Std::FFI::CUnsignedChar`

Trait member of `Std::ToCUnsignedChar`

Casts a value into `CUnsignedChar` type.

A floating-point value is rounded towards zero. Where the rounded value lies outside the range of `CUnsignedChar`, and where the value is a NaN, the result is unspecified; `--check-integer-operations` stops the program there.

### namespace Std::ToCUnsignedInt

#### c_unsigned_int

Type: `[a : Std::ToCUnsignedInt] a -> Std::FFI::CUnsignedInt`

Trait member of `Std::ToCUnsignedInt`

Casts a value into `CUnsignedInt` type.

A floating-point value is rounded towards zero. Where the rounded value lies outside the range of `CUnsignedInt`, and where the value is a NaN, the result is unspecified; `--check-integer-operations` stops the program there.

### namespace Std::ToCUnsignedLong

#### c_unsigned_long

Type: `[a : Std::ToCUnsignedLong] a -> Std::FFI::CUnsignedLong`

Trait member of `Std::ToCUnsignedLong`

Casts a value into `CUnsignedLong` type.

A floating-point value is rounded towards zero. Where the rounded value lies outside the range of `CUnsignedLong`, and where the value is a NaN, the result is unspecified; `--check-integer-operations` stops the program there.

### namespace Std::ToCUnsignedLongLong

#### c_unsigned_long_long

Type: `[a : Std::ToCUnsignedLongLong] a -> Std::FFI::CUnsignedLongLong`

Trait member of `Std::ToCUnsignedLongLong`

Casts a value into `CUnsignedLongLong` type.

A floating-point value is rounded towards zero. Where the rounded value lies outside the range of `CUnsignedLongLong`, and where the value is a NaN, the result is unspecified; `--check-integer-operations` stops the program there.

### namespace Std::ToCUnsignedShort

#### c_unsigned_short

Type: `[a : Std::ToCUnsignedShort] a -> Std::FFI::CUnsignedShort`

Trait member of `Std::ToCUnsignedShort`

Casts a value into `CUnsignedShort` type.

A floating-point value is rounded towards zero. Where the rounded value lies outside the range of `CUnsignedShort`, and where the value is a NaN, the result is unspecified; `--check-integer-operations` stops the program there.

### namespace Std::ToF32

#### f32

Type: `[a : Std::ToF32] a -> Std::F32`

Trait member of `Std::ToF32`

Casts a value into `F32` type.

### namespace Std::ToF64

#### f64

Type: `[a : Std::ToF64] a -> Std::F64`

Trait member of `Std::ToF64`

Casts a value into `F64` type.

### namespace Std::ToI128

#### i128

Type: `[a : Std::ToI128] a -> Std::I128`

Trait member of `Std::ToI128`

Casts a value into `I128` type.

A floating-point value is rounded towards zero. Where the rounded value lies outside the range of `I128`, and where the value is a NaN, the result is unspecified; `--check-integer-operations` stops the program there.

### namespace Std::ToI16

#### i16

Type: `[a : Std::ToI16] a -> Std::I16`

Trait member of `Std::ToI16`

Casts a value into `I16` type.

A floating-point value is rounded towards zero. Where the rounded value lies outside the range of `I16`, and where the value is a NaN, the result is unspecified; `--check-integer-operations` stops the program there.

### namespace Std::ToI32

#### i32

Type: `[a : Std::ToI32] a -> Std::I32`

Trait member of `Std::ToI32`

Casts a value into `I32` type.

A floating-point value is rounded towards zero. Where the rounded value lies outside the range of `I32`, and where the value is a NaN, the result is unspecified; `--check-integer-operations` stops the program there.

### namespace Std::ToI64

#### i64

Type: `[a : Std::ToI64] a -> Std::I64`

Trait member of `Std::ToI64`

Casts a value into `I64` type.

A floating-point value is rounded towards zero. Where the rounded value lies outside the range of `I64`, and where the value is a NaN, the result is unspecified; `--check-integer-operations` stops the program there.

### namespace Std::ToI8

#### i8

Type: `[a : Std::ToI8] a -> Std::I8`

Trait member of `Std::ToI8`

Casts a value into `I8` type.

A floating-point value is rounded towards zero. Where the rounded value lies outside the range of `I8`, and where the value is a NaN, the result is unspecified; `--check-integer-operations` stops the program there.

### namespace Std::ToString

#### to_string

Type: `[a : Std::ToString] a -> Std::String`

Trait member of `Std::ToString`

### namespace Std::ToU128

#### u128

Type: `[a : Std::ToU128] a -> Std::U128`

Trait member of `Std::ToU128`

Casts a value into `U128` type.

A floating-point value is rounded towards zero. Where the rounded value lies outside the range of `U128`, and where the value is a NaN, the result is unspecified; `--check-integer-operations` stops the program there.

### namespace Std::ToU16

#### u16

Type: `[a : Std::ToU16] a -> Std::U16`

Trait member of `Std::ToU16`

Casts a value into `U16` type.

A floating-point value is rounded towards zero. Where the rounded value lies outside the range of `U16`, and where the value is a NaN, the result is unspecified; `--check-integer-operations` stops the program there.

### namespace Std::ToU32

#### u32

Type: `[a : Std::ToU32] a -> Std::U32`

Trait member of `Std::ToU32`

Casts a value into `U32` type.

A floating-point value is rounded towards zero. Where the rounded value lies outside the range of `U32`, and where the value is a NaN, the result is unspecified; `--check-integer-operations` stops the program there.

### namespace Std::ToU64

#### u64

Type: `[a : Std::ToU64] a -> Std::U64`

Trait member of `Std::ToU64`

Casts a value into `U64` type.

A floating-point value is rounded towards zero. Where the rounded value lies outside the range of `U64`, and where the value is a NaN, the result is unspecified; `--check-integer-operations` stops the program there.

### namespace Std::ToU8

#### u8

Type: `[a : Std::ToU8] a -> Std::U8`

Trait member of `Std::ToU8`

Casts a value into `U8` type.

A floating-point value is rounded towards zero. Where the rounded value lies outside the range of `U8`, and where the value is a NaN, the result is unspecified; `--check-integer-operations` stops the program there.

### namespace Std::U128

#### bit_and

Type: `Std::U128 -> Std::U128 -> Std::U128`

Calculates bitwise AND of two values.

##### Parameters

* `x` - The first value.
* `y` - The second value.

#### bit_not

Type: `Std::U128 -> Std::U128`

Calculates bitwise NOT of a value.

##### Parameters

* `x` - The value to negate.

#### bit_or

Type: `Std::U128 -> Std::U128 -> Std::U128`

Calculates bitwise OR of two values.

##### Parameters

* `x` - The first value.
* `y` - The second value.

#### bit_xor

Type: `Std::U128 -> Std::U128 -> Std::U128`

Calculates bitwise XOR of two values.

##### Parameters

* `x` - The first value.
* `y` - The second value.

#### count_leading_zeros

Type: `Std::U128 -> Std::U128`

`v.count_leading_zeros` counts the zero bits of `v` above its most significant one bit: `1_U8.count_leading_zeros` is `7_U8`.

The sign bit of a signed type counts as the most significant bit, so the count is zero for a negative `v`. If `v` is zero, the count is the number of bits in its type: `0_U8.count_leading_zeros` is `8_U8`.

##### Parameters

* `v` - The value whose bits are counted.

#### count_ones

Type: `Std::U128 -> Std::U128`

`v.count_ones` counts the one bits of `v`: `11_U8.count_ones` is `3_U8`.

The sign bit of a signed type counts as one of its bits, so `-1_I8.count_ones` is `8_I8`.

##### Parameters

* `v` - The value whose bits are counted.

#### count_trailing_zeros

Type: `Std::U128 -> Std::U128`

`v.count_trailing_zeros` counts the zero bits of `v` below its least significant one bit: `12_U8.count_trailing_zeros` is `2_U8`.

If `v` is zero, the count is the number of bits in its type: `0_U8.count_trailing_zeros` is `8_U8`.

##### Parameters

* `v` - The value whose bits are counted.

#### maximum

Type: `Std::U128`

#### minimum

Type: `Std::U128`

#### shift_left

Type: `Std::U128 -> Std::U128 -> Std::U128`

`v.shift_left(bits)` shifts `v` to the left by `bits` bits.

`bits` must be at least zero and less than the number of bits in the type of `v`. Outside that range the result is an unspecified value of that type, and `--check-integer-operations` stops the program.

##### Parameters

* `bits` - The number of bits to shift.
* `v` - The value to shift.

#### shift_right

Type: `Std::U128 -> Std::U128 -> Std::U128`

`v.shift_right(bits)` shifts `v` to the right by `bits` bits.

`bits` must be at least zero and less than the number of bits in the type of `v`. Outside that range the result is an unspecified value of that type, and `--check-integer-operations` stops the program.

##### Parameters

* `bits` - The number of bits to shift.
* `v` - The value to shift.

### namespace Std::U16

#### bit_and

Type: `Std::U16 -> Std::U16 -> Std::U16`

Calculates bitwise AND of two values.

##### Parameters

* `x` - The first value.
* `y` - The second value.

#### bit_not

Type: `Std::U16 -> Std::U16`

Calculates bitwise NOT of a value.

##### Parameters

* `x` - The value to negate.

#### bit_or

Type: `Std::U16 -> Std::U16 -> Std::U16`

Calculates bitwise OR of two values.

##### Parameters

* `x` - The first value.
* `y` - The second value.

#### bit_xor

Type: `Std::U16 -> Std::U16 -> Std::U16`

Calculates bitwise XOR of two values.

##### Parameters

* `x` - The first value.
* `y` - The second value.

#### count_leading_zeros

Type: `Std::U16 -> Std::U16`

`v.count_leading_zeros` counts the zero bits of `v` above its most significant one bit: `1_U8.count_leading_zeros` is `7_U8`.

The sign bit of a signed type counts as the most significant bit, so the count is zero for a negative `v`. If `v` is zero, the count is the number of bits in its type: `0_U8.count_leading_zeros` is `8_U8`.

##### Parameters

* `v` - The value whose bits are counted.

#### count_ones

Type: `Std::U16 -> Std::U16`

`v.count_ones` counts the one bits of `v`: `11_U8.count_ones` is `3_U8`.

The sign bit of a signed type counts as one of its bits, so `-1_I8.count_ones` is `8_I8`.

##### Parameters

* `v` - The value whose bits are counted.

#### count_trailing_zeros

Type: `Std::U16 -> Std::U16`

`v.count_trailing_zeros` counts the zero bits of `v` below its least significant one bit: `12_U8.count_trailing_zeros` is `2_U8`.

If `v` is zero, the count is the number of bits in its type: `0_U8.count_trailing_zeros` is `8_U8`.

##### Parameters

* `v` - The value whose bits are counted.

#### maximum

Type: `Std::U16`

#### minimum

Type: `Std::U16`

#### shift_left

Type: `Std::U16 -> Std::U16 -> Std::U16`

`v.shift_left(bits)` shifts `v` to the left by `bits` bits.

`bits` must be at least zero and less than the number of bits in the type of `v`. Outside that range the result is an unspecified value of that type, and `--check-integer-operations` stops the program.

##### Parameters

* `bits` - The number of bits to shift.
* `v` - The value to shift.

#### shift_right

Type: `Std::U16 -> Std::U16 -> Std::U16`

`v.shift_right(bits)` shifts `v` to the right by `bits` bits.

`bits` must be at least zero and less than the number of bits in the type of `v`. Outside that range the result is an unspecified value of that type, and `--check-integer-operations` stops the program.

##### Parameters

* `bits` - The number of bits to shift.
* `v` - The value to shift.

#### to_CChar

**Deprecated**: Use the trait member `ToCChar::c_char` instead.

Type: `Std::U16 -> Std::FFI::CChar`

Casts a value of `U16` into a value of `CChar`.

#### to_CDouble

**Deprecated**: Use the trait member `ToCDouble::c_double` instead.

Type: `Std::U16 -> Std::FFI::CDouble`

Casts a value of `U16` into a value of `CDouble`.

#### to_CFloat

**Deprecated**: Use the trait member `ToCFloat::c_float` instead.

Type: `Std::U16 -> Std::FFI::CFloat`

Casts a value of `U16` into a value of `CFloat`.

#### to_CInt

**Deprecated**: Use the trait member `ToCInt::c_int` instead.

Type: `Std::U16 -> Std::FFI::CInt`

Casts a value of `U16` into a value of `CInt`.

#### to_CLong

**Deprecated**: Use the trait member `ToCLong::c_long` instead.

Type: `Std::U16 -> Std::FFI::CLong`

Casts a value of `U16` into a value of `CLong`.

#### to_CLongLong

**Deprecated**: Use the trait member `ToCLongLong::c_long_long` instead.

Type: `Std::U16 -> Std::FFI::CLongLong`

Casts a value of `U16` into a value of `CLongLong`.

#### to_CShort

**Deprecated**: Use the trait member `ToCShort::c_short` instead.

Type: `Std::U16 -> Std::FFI::CShort`

Casts a value of `U16` into a value of `CShort`.

#### to_CSizeT

**Deprecated**: Use the trait member `ToCSizeT::c_size_t` instead.

Type: `Std::U16 -> Std::FFI::CSizeT`

Casts a value of `U16` into a value of `CSizeT`.

#### to_CUnsignedChar

**Deprecated**: Use the trait member `ToCUnsignedChar::c_unsigned_char` instead.

Type: `Std::U16 -> Std::FFI::CUnsignedChar`

Casts a value of `U16` into a value of `CUnsignedChar`.

#### to_CUnsignedInt

**Deprecated**: Use the trait member `ToCUnsignedInt::c_unsigned_int` instead.

Type: `Std::U16 -> Std::FFI::CUnsignedInt`

Casts a value of `U16` into a value of `CUnsignedInt`.

#### to_CUnsignedLong

**Deprecated**: Use the trait member `ToCUnsignedLong::c_unsigned_long` instead.

Type: `Std::U16 -> Std::FFI::CUnsignedLong`

Casts a value of `U16` into a value of `CUnsignedLong`.

#### to_CUnsignedLongLong

**Deprecated**: Use the trait member `ToCUnsignedLongLong::c_unsigned_long_long` instead.

Type: `Std::U16 -> Std::FFI::CUnsignedLongLong`

Casts a value of `U16` into a value of `CUnsignedLongLong`.

#### to_CUnsignedShort

**Deprecated**: Use the trait member `ToCUnsignedShort::c_unsigned_short` instead.

Type: `Std::U16 -> Std::FFI::CUnsignedShort`

Casts a value of `U16` into a value of `CUnsignedShort`.

#### to_F32

**Deprecated**: Use the trait member `ToF32::f32` instead.

Type: `Std::U16 -> Std::F32`

Casts a value of `U16` into a value of `F32`.

#### to_F64

**Deprecated**: Use the trait member `ToF64::f64` instead.

Type: `Std::U16 -> Std::F64`

Casts a value of `U16` into a value of `F64`.

#### to_I16

**Deprecated**: Use the trait member `ToI16::i16` instead.

Type: `Std::U16 -> Std::I16`

Casts a value of `U16` into a value of `I16`.

#### to_I32

**Deprecated**: Use the trait member `ToI32::i32` instead.

Type: `Std::U16 -> Std::I32`

Casts a value of `U16` into a value of `I32`.

#### to_I64

**Deprecated**: Use the trait member `ToI64::i64` instead.

Type: `Std::U16 -> Std::I64`

Casts a value of `U16` into a value of `I64`.

#### to_I8

**Deprecated**: Use the trait member `ToI8::i8` instead.

Type: `Std::U16 -> Std::I8`

Casts a value of `U16` into a value of `I8`.

#### to_U16

**Deprecated**: Use the trait member `ToU16::u16` instead.

Type: `Std::U16 -> Std::U16`

Casts a value of `U16` into a value of `U16`.

#### to_U32

**Deprecated**: Use the trait member `ToU32::u32` instead.

Type: `Std::U16 -> Std::U32`

Casts a value of `U16` into a value of `U32`.

#### to_U64

**Deprecated**: Use the trait member `ToU64::u64` instead.

Type: `Std::U16 -> Std::U64`

Casts a value of `U16` into a value of `U64`.

#### to_U8

**Deprecated**: Use the trait member `ToU8::u8` instead.

Type: `Std::U16 -> Std::U8`

Casts a value of `U16` into a value of `U8`.

### namespace Std::U32

#### bit_and

Type: `Std::U32 -> Std::U32 -> Std::U32`

Calculates bitwise AND of two values.

##### Parameters

* `x` - The first value.
* `y` - The second value.

#### bit_not

Type: `Std::U32 -> Std::U32`

Calculates bitwise NOT of a value.

##### Parameters

* `x` - The value to negate.

#### bit_or

Type: `Std::U32 -> Std::U32 -> Std::U32`

Calculates bitwise OR of two values.

##### Parameters

* `x` - The first value.
* `y` - The second value.

#### bit_xor

Type: `Std::U32 -> Std::U32 -> Std::U32`

Calculates bitwise XOR of two values.

##### Parameters

* `x` - The first value.
* `y` - The second value.

#### count_leading_zeros

Type: `Std::U32 -> Std::U32`

`v.count_leading_zeros` counts the zero bits of `v` above its most significant one bit: `1_U8.count_leading_zeros` is `7_U8`.

The sign bit of a signed type counts as the most significant bit, so the count is zero for a negative `v`. If `v` is zero, the count is the number of bits in its type: `0_U8.count_leading_zeros` is `8_U8`.

##### Parameters

* `v` - The value whose bits are counted.

#### count_ones

Type: `Std::U32 -> Std::U32`

`v.count_ones` counts the one bits of `v`: `11_U8.count_ones` is `3_U8`.

The sign bit of a signed type counts as one of its bits, so `-1_I8.count_ones` is `8_I8`.

##### Parameters

* `v` - The value whose bits are counted.

#### count_trailing_zeros

Type: `Std::U32 -> Std::U32`

`v.count_trailing_zeros` counts the zero bits of `v` below its least significant one bit: `12_U8.count_trailing_zeros` is `2_U8`.

If `v` is zero, the count is the number of bits in its type: `0_U8.count_trailing_zeros` is `8_U8`.

##### Parameters

* `v` - The value whose bits are counted.

#### maximum

Type: `Std::U32`

#### minimum

Type: `Std::U32`

#### shift_left

Type: `Std::U32 -> Std::U32 -> Std::U32`

`v.shift_left(bits)` shifts `v` to the left by `bits` bits.

`bits` must be at least zero and less than the number of bits in the type of `v`. Outside that range the result is an unspecified value of that type, and `--check-integer-operations` stops the program.

##### Parameters

* `bits` - The number of bits to shift.
* `v` - The value to shift.

#### shift_right

Type: `Std::U32 -> Std::U32 -> Std::U32`

`v.shift_right(bits)` shifts `v` to the right by `bits` bits.

`bits` must be at least zero and less than the number of bits in the type of `v`. Outside that range the result is an unspecified value of that type, and `--check-integer-operations` stops the program.

##### Parameters

* `bits` - The number of bits to shift.
* `v` - The value to shift.

#### to_CChar

**Deprecated**: Use the trait member `ToCChar::c_char` instead.

Type: `Std::U32 -> Std::FFI::CChar`

Casts a value of `U32` into a value of `CChar`.

#### to_CDouble

**Deprecated**: Use the trait member `ToCDouble::c_double` instead.

Type: `Std::U32 -> Std::FFI::CDouble`

Casts a value of `U32` into a value of `CDouble`.

#### to_CFloat

**Deprecated**: Use the trait member `ToCFloat::c_float` instead.

Type: `Std::U32 -> Std::FFI::CFloat`

Casts a value of `U32` into a value of `CFloat`.

#### to_CInt

**Deprecated**: Use the trait member `ToCInt::c_int` instead.

Type: `Std::U32 -> Std::FFI::CInt`

Casts a value of `U32` into a value of `CInt`.

#### to_CLong

**Deprecated**: Use the trait member `ToCLong::c_long` instead.

Type: `Std::U32 -> Std::FFI::CLong`

Casts a value of `U32` into a value of `CLong`.

#### to_CLongLong

**Deprecated**: Use the trait member `ToCLongLong::c_long_long` instead.

Type: `Std::U32 -> Std::FFI::CLongLong`

Casts a value of `U32` into a value of `CLongLong`.

#### to_CShort

**Deprecated**: Use the trait member `ToCShort::c_short` instead.

Type: `Std::U32 -> Std::FFI::CShort`

Casts a value of `U32` into a value of `CShort`.

#### to_CSizeT

**Deprecated**: Use the trait member `ToCSizeT::c_size_t` instead.

Type: `Std::U32 -> Std::FFI::CSizeT`

Casts a value of `U32` into a value of `CSizeT`.

#### to_CUnsignedChar

**Deprecated**: Use the trait member `ToCUnsignedChar::c_unsigned_char` instead.

Type: `Std::U32 -> Std::FFI::CUnsignedChar`

Casts a value of `U32` into a value of `CUnsignedChar`.

#### to_CUnsignedInt

**Deprecated**: Use the trait member `ToCUnsignedInt::c_unsigned_int` instead.

Type: `Std::U32 -> Std::FFI::CUnsignedInt`

Casts a value of `U32` into a value of `CUnsignedInt`.

#### to_CUnsignedLong

**Deprecated**: Use the trait member `ToCUnsignedLong::c_unsigned_long` instead.

Type: `Std::U32 -> Std::FFI::CUnsignedLong`

Casts a value of `U32` into a value of `CUnsignedLong`.

#### to_CUnsignedLongLong

**Deprecated**: Use the trait member `ToCUnsignedLongLong::c_unsigned_long_long` instead.

Type: `Std::U32 -> Std::FFI::CUnsignedLongLong`

Casts a value of `U32` into a value of `CUnsignedLongLong`.

#### to_CUnsignedShort

**Deprecated**: Use the trait member `ToCUnsignedShort::c_unsigned_short` instead.

Type: `Std::U32 -> Std::FFI::CUnsignedShort`

Casts a value of `U32` into a value of `CUnsignedShort`.

#### to_F32

**Deprecated**: Use the trait member `ToF32::f32` instead.

Type: `Std::U32 -> Std::F32`

Casts a value of `U32` into a value of `F32`.

#### to_F64

**Deprecated**: Use the trait member `ToF64::f64` instead.

Type: `Std::U32 -> Std::F64`

Casts a value of `U32` into a value of `F64`.

#### to_I16

**Deprecated**: Use the trait member `ToI16::i16` instead.

Type: `Std::U32 -> Std::I16`

Casts a value of `U32` into a value of `I16`.

#### to_I32

**Deprecated**: Use the trait member `ToI32::i32` instead.

Type: `Std::U32 -> Std::I32`

Casts a value of `U32` into a value of `I32`.

#### to_I64

**Deprecated**: Use the trait member `ToI64::i64` instead.

Type: `Std::U32 -> Std::I64`

Casts a value of `U32` into a value of `I64`.

#### to_I8

**Deprecated**: Use the trait member `ToI8::i8` instead.

Type: `Std::U32 -> Std::I8`

Casts a value of `U32` into a value of `I8`.

#### to_U16

**Deprecated**: Use the trait member `ToU16::u16` instead.

Type: `Std::U32 -> Std::U16`

Casts a value of `U32` into a value of `U16`.

#### to_U32

**Deprecated**: Use the trait member `ToU32::u32` instead.

Type: `Std::U32 -> Std::U32`

Casts a value of `U32` into a value of `U32`.

#### to_U64

**Deprecated**: Use the trait member `ToU64::u64` instead.

Type: `Std::U32 -> Std::U64`

Casts a value of `U32` into a value of `U64`.

#### to_U8

**Deprecated**: Use the trait member `ToU8::u8` instead.

Type: `Std::U32 -> Std::U8`

Casts a value of `U32` into a value of `U8`.

### namespace Std::U64

#### bit_and

Type: `Std::U64 -> Std::U64 -> Std::U64`

Calculates bitwise AND of two values.

##### Parameters

* `x` - The first value.
* `y` - The second value.

#### bit_not

Type: `Std::U64 -> Std::U64`

Calculates bitwise NOT of a value.

##### Parameters

* `x` - The value to negate.

#### bit_or

Type: `Std::U64 -> Std::U64 -> Std::U64`

Calculates bitwise OR of two values.

##### Parameters

* `x` - The first value.
* `y` - The second value.

#### bit_xor

Type: `Std::U64 -> Std::U64 -> Std::U64`

Calculates bitwise XOR of two values.

##### Parameters

* `x` - The first value.
* `y` - The second value.

#### count_leading_zeros

Type: `Std::U64 -> Std::U64`

`v.count_leading_zeros` counts the zero bits of `v` above its most significant one bit: `1_U8.count_leading_zeros` is `7_U8`.

The sign bit of a signed type counts as the most significant bit, so the count is zero for a negative `v`. If `v` is zero, the count is the number of bits in its type: `0_U8.count_leading_zeros` is `8_U8`.

##### Parameters

* `v` - The value whose bits are counted.

#### count_ones

Type: `Std::U64 -> Std::U64`

`v.count_ones` counts the one bits of `v`: `11_U8.count_ones` is `3_U8`.

The sign bit of a signed type counts as one of its bits, so `-1_I8.count_ones` is `8_I8`.

##### Parameters

* `v` - The value whose bits are counted.

#### count_trailing_zeros

Type: `Std::U64 -> Std::U64`

`v.count_trailing_zeros` counts the zero bits of `v` below its least significant one bit: `12_U8.count_trailing_zeros` is `2_U8`.

If `v` is zero, the count is the number of bits in its type: `0_U8.count_trailing_zeros` is `8_U8`.

##### Parameters

* `v` - The value whose bits are counted.

#### maximum

Type: `Std::U64`

#### minimum

Type: `Std::U64`

#### shift_left

Type: `Std::U64 -> Std::U64 -> Std::U64`

`v.shift_left(bits)` shifts `v` to the left by `bits` bits.

`bits` must be at least zero and less than the number of bits in the type of `v`. Outside that range the result is an unspecified value of that type, and `--check-integer-operations` stops the program.

##### Parameters

* `bits` - The number of bits to shift.
* `v` - The value to shift.

#### shift_right

Type: `Std::U64 -> Std::U64 -> Std::U64`

`v.shift_right(bits)` shifts `v` to the right by `bits` bits.

`bits` must be at least zero and less than the number of bits in the type of `v`. Outside that range the result is an unspecified value of that type, and `--check-integer-operations` stops the program.

##### Parameters

* `bits` - The number of bits to shift.
* `v` - The value to shift.

#### to_CChar

**Deprecated**: Use the trait member `ToCChar::c_char` instead.

Type: `Std::U64 -> Std::FFI::CChar`

Casts a value of `U64` into a value of `CChar`.

#### to_CDouble

**Deprecated**: Use the trait member `ToCDouble::c_double` instead.

Type: `Std::U64 -> Std::FFI::CDouble`

Casts a value of `U64` into a value of `CDouble`.

#### to_CFloat

**Deprecated**: Use the trait member `ToCFloat::c_float` instead.

Type: `Std::U64 -> Std::FFI::CFloat`

Casts a value of `U64` into a value of `CFloat`.

#### to_CInt

**Deprecated**: Use the trait member `ToCInt::c_int` instead.

Type: `Std::U64 -> Std::FFI::CInt`

Casts a value of `U64` into a value of `CInt`.

#### to_CLong

**Deprecated**: Use the trait member `ToCLong::c_long` instead.

Type: `Std::U64 -> Std::FFI::CLong`

Casts a value of `U64` into a value of `CLong`.

#### to_CLongLong

**Deprecated**: Use the trait member `ToCLongLong::c_long_long` instead.

Type: `Std::U64 -> Std::FFI::CLongLong`

Casts a value of `U64` into a value of `CLongLong`.

#### to_CShort

**Deprecated**: Use the trait member `ToCShort::c_short` instead.

Type: `Std::U64 -> Std::FFI::CShort`

Casts a value of `U64` into a value of `CShort`.

#### to_CSizeT

**Deprecated**: Use the trait member `ToCSizeT::c_size_t` instead.

Type: `Std::U64 -> Std::FFI::CSizeT`

Casts a value of `U64` into a value of `CSizeT`.

#### to_CUnsignedChar

**Deprecated**: Use the trait member `ToCUnsignedChar::c_unsigned_char` instead.

Type: `Std::U64 -> Std::FFI::CUnsignedChar`

Casts a value of `U64` into a value of `CUnsignedChar`.

#### to_CUnsignedInt

**Deprecated**: Use the trait member `ToCUnsignedInt::c_unsigned_int` instead.

Type: `Std::U64 -> Std::FFI::CUnsignedInt`

Casts a value of `U64` into a value of `CUnsignedInt`.

#### to_CUnsignedLong

**Deprecated**: Use the trait member `ToCUnsignedLong::c_unsigned_long` instead.

Type: `Std::U64 -> Std::FFI::CUnsignedLong`

Casts a value of `U64` into a value of `CUnsignedLong`.

#### to_CUnsignedLongLong

**Deprecated**: Use the trait member `ToCUnsignedLongLong::c_unsigned_long_long` instead.

Type: `Std::U64 -> Std::FFI::CUnsignedLongLong`

Casts a value of `U64` into a value of `CUnsignedLongLong`.

#### to_CUnsignedShort

**Deprecated**: Use the trait member `ToCUnsignedShort::c_unsigned_short` instead.

Type: `Std::U64 -> Std::FFI::CUnsignedShort`

Casts a value of `U64` into a value of `CUnsignedShort`.

#### to_F32

**Deprecated**: Use the trait member `ToF32::f32` instead.

Type: `Std::U64 -> Std::F32`

Casts a value of `U64` into a value of `F32`.

#### to_F64

**Deprecated**: Use the trait member `ToF64::f64` instead.

Type: `Std::U64 -> Std::F64`

Casts a value of `U64` into a value of `F64`.

#### to_I16

**Deprecated**: Use the trait member `ToI16::i16` instead.

Type: `Std::U64 -> Std::I16`

Casts a value of `U64` into a value of `I16`.

#### to_I32

**Deprecated**: Use the trait member `ToI32::i32` instead.

Type: `Std::U64 -> Std::I32`

Casts a value of `U64` into a value of `I32`.

#### to_I64

**Deprecated**: Use the trait member `ToI64::i64` instead.

Type: `Std::U64 -> Std::I64`

Casts a value of `U64` into a value of `I64`.

#### to_I8

**Deprecated**: Use the trait member `ToI8::i8` instead.

Type: `Std::U64 -> Std::I8`

Casts a value of `U64` into a value of `I8`.

#### to_U16

**Deprecated**: Use the trait member `ToU16::u16` instead.

Type: `Std::U64 -> Std::U16`

Casts a value of `U64` into a value of `U16`.

#### to_U32

**Deprecated**: Use the trait member `ToU32::u32` instead.

Type: `Std::U64 -> Std::U32`

Casts a value of `U64` into a value of `U32`.

#### to_U64

**Deprecated**: Use the trait member `ToU64::u64` instead.

Type: `Std::U64 -> Std::U64`

Casts a value of `U64` into a value of `U64`.

#### to_U8

**Deprecated**: Use the trait member `ToU8::u8` instead.

Type: `Std::U64 -> Std::U8`

Casts a value of `U64` into a value of `U8`.

### namespace Std::U8

#### bit_and

Type: `Std::U8 -> Std::U8 -> Std::U8`

Calculates bitwise AND of two values.

##### Parameters

* `x` - The first value.
* `y` - The second value.

#### bit_not

Type: `Std::U8 -> Std::U8`

Calculates bitwise NOT of a value.

##### Parameters

* `x` - The value to negate.

#### bit_or

Type: `Std::U8 -> Std::U8 -> Std::U8`

Calculates bitwise OR of two values.

##### Parameters

* `x` - The first value.
* `y` - The second value.

#### bit_xor

Type: `Std::U8 -> Std::U8 -> Std::U8`

Calculates bitwise XOR of two values.

##### Parameters

* `x` - The first value.
* `y` - The second value.

#### count_leading_zeros

Type: `Std::U8 -> Std::U8`

`v.count_leading_zeros` counts the zero bits of `v` above its most significant one bit: `1_U8.count_leading_zeros` is `7_U8`.

The sign bit of a signed type counts as the most significant bit, so the count is zero for a negative `v`. If `v` is zero, the count is the number of bits in its type: `0_U8.count_leading_zeros` is `8_U8`.

##### Parameters

* `v` - The value whose bits are counted.

#### count_ones

Type: `Std::U8 -> Std::U8`

`v.count_ones` counts the one bits of `v`: `11_U8.count_ones` is `3_U8`.

The sign bit of a signed type counts as one of its bits, so `-1_I8.count_ones` is `8_I8`.

##### Parameters

* `v` - The value whose bits are counted.

#### count_trailing_zeros

Type: `Std::U8 -> Std::U8`

`v.count_trailing_zeros` counts the zero bits of `v` below its least significant one bit: `12_U8.count_trailing_zeros` is `2_U8`.

If `v` is zero, the count is the number of bits in its type: `0_U8.count_trailing_zeros` is `8_U8`.

##### Parameters

* `v` - The value whose bits are counted.

#### maximum

Type: `Std::U8`

#### minimum

Type: `Std::U8`

#### shift_left

Type: `Std::U8 -> Std::U8 -> Std::U8`

`v.shift_left(bits)` shifts `v` to the left by `bits` bits.

`bits` must be at least zero and less than the number of bits in the type of `v`. Outside that range the result is an unspecified value of that type, and `--check-integer-operations` stops the program.

##### Parameters

* `bits` - The number of bits to shift.
* `v` - The value to shift.

#### shift_right

Type: `Std::U8 -> Std::U8 -> Std::U8`

`v.shift_right(bits)` shifts `v` to the right by `bits` bits.

`bits` must be at least zero and less than the number of bits in the type of `v`. Outside that range the result is an unspecified value of that type, and `--check-integer-operations` stops the program.

##### Parameters

* `bits` - The number of bits to shift.
* `v` - The value to shift.

#### to_CChar

**Deprecated**: Use the trait member `ToCChar::c_char` instead.

Type: `Std::U8 -> Std::FFI::CChar`

Casts a value of `U8` into a value of `CChar`.

#### to_CDouble

**Deprecated**: Use the trait member `ToCDouble::c_double` instead.

Type: `Std::U8 -> Std::FFI::CDouble`

Casts a value of `U8` into a value of `CDouble`.

#### to_CFloat

**Deprecated**: Use the trait member `ToCFloat::c_float` instead.

Type: `Std::U8 -> Std::FFI::CFloat`

Casts a value of `U8` into a value of `CFloat`.

#### to_CInt

**Deprecated**: Use the trait member `ToCInt::c_int` instead.

Type: `Std::U8 -> Std::FFI::CInt`

Casts a value of `U8` into a value of `CInt`.

#### to_CLong

**Deprecated**: Use the trait member `ToCLong::c_long` instead.

Type: `Std::U8 -> Std::FFI::CLong`

Casts a value of `U8` into a value of `CLong`.

#### to_CLongLong

**Deprecated**: Use the trait member `ToCLongLong::c_long_long` instead.

Type: `Std::U8 -> Std::FFI::CLongLong`

Casts a value of `U8` into a value of `CLongLong`.

#### to_CShort

**Deprecated**: Use the trait member `ToCShort::c_short` instead.

Type: `Std::U8 -> Std::FFI::CShort`

Casts a value of `U8` into a value of `CShort`.

#### to_CSizeT

**Deprecated**: Use the trait member `ToCSizeT::c_size_t` instead.

Type: `Std::U8 -> Std::FFI::CSizeT`

Casts a value of `U8` into a value of `CSizeT`.

#### to_CUnsignedChar

**Deprecated**: Use the trait member `ToCUnsignedChar::c_unsigned_char` instead.

Type: `Std::U8 -> Std::FFI::CUnsignedChar`

Casts a value of `U8` into a value of `CUnsignedChar`.

#### to_CUnsignedInt

**Deprecated**: Use the trait member `ToCUnsignedInt::c_unsigned_int` instead.

Type: `Std::U8 -> Std::FFI::CUnsignedInt`

Casts a value of `U8` into a value of `CUnsignedInt`.

#### to_CUnsignedLong

**Deprecated**: Use the trait member `ToCUnsignedLong::c_unsigned_long` instead.

Type: `Std::U8 -> Std::FFI::CUnsignedLong`

Casts a value of `U8` into a value of `CUnsignedLong`.

#### to_CUnsignedLongLong

**Deprecated**: Use the trait member `ToCUnsignedLongLong::c_unsigned_long_long` instead.

Type: `Std::U8 -> Std::FFI::CUnsignedLongLong`

Casts a value of `U8` into a value of `CUnsignedLongLong`.

#### to_CUnsignedShort

**Deprecated**: Use the trait member `ToCUnsignedShort::c_unsigned_short` instead.

Type: `Std::U8 -> Std::FFI::CUnsignedShort`

Casts a value of `U8` into a value of `CUnsignedShort`.

#### to_F32

**Deprecated**: Use the trait member `ToF32::f32` instead.

Type: `Std::U8 -> Std::F32`

Casts a value of `U8` into a value of `F32`.

#### to_F64

**Deprecated**: Use the trait member `ToF64::f64` instead.

Type: `Std::U8 -> Std::F64`

Casts a value of `U8` into a value of `F64`.

#### to_I16

**Deprecated**: Use the trait member `ToI16::i16` instead.

Type: `Std::U8 -> Std::I16`

Casts a value of `U8` into a value of `I16`.

#### to_I32

**Deprecated**: Use the trait member `ToI32::i32` instead.

Type: `Std::U8 -> Std::I32`

Casts a value of `U8` into a value of `I32`.

#### to_I64

**Deprecated**: Use the trait member `ToI64::i64` instead.

Type: `Std::U8 -> Std::I64`

Casts a value of `U8` into a value of `I64`.

#### to_I8

**Deprecated**: Use the trait member `ToI8::i8` instead.

Type: `Std::U8 -> Std::I8`

Casts a value of `U8` into a value of `I8`.

#### to_U16

**Deprecated**: Use the trait member `ToU16::u16` instead.

Type: `Std::U8 -> Std::U16`

Casts a value of `U8` into a value of `U16`.

#### to_U32

**Deprecated**: Use the trait member `ToU32::u32` instead.

Type: `Std::U8 -> Std::U32`

Casts a value of `U8` into a value of `U32`.

#### to_U64

**Deprecated**: Use the trait member `ToU64::u64` instead.

Type: `Std::U8 -> Std::U64`

Casts a value of `U8` into a value of `U64`.

#### to_U8

**Deprecated**: Use the trait member `ToU8::u8` instead.

Type: `Std::U8 -> Std::U8`

Casts a value of `U8` into a value of `U8`.

### namespace Std::Zero

#### zero

Type: `[a : Std::Zero] a`

Trait member of `Std::Zero`

## Types and aliases

### namespace Std

#### Array

Defined as: `type Array a = unbox { built-in }`

The type of variable length arrays.

#### Arrow

Defined as: `type Arrow a b = unbox { built-in }`

`Arrow a b` represents the type of a function that takes a value of type `a` and returns a value of type `b`. Usually written as `a -> b`.

#### Bool

Defined as: `type Bool = unbox union { ...variants... }`

The type of boolean values. The `true` / `false` keywords desugar to the constructors
`_true()` / `_false()`.

#### Box

Defined as: `type Box a = box struct { ...fields... }`

Boxed wrapper for a type.

##### field `value`

Type: `a`

#### Const

Defined as: `type Const a b = unbox struct { ...fields... }`

The constant functor.

##### field `data`

Type: `a`

#### ErrMsg

Defined as: `type ErrMsg = Std::String`

A type (alias) for error message.

#### F32

Defined as: `type F32 = unbox { built-in }`

The type of 32-bit floating point values.

#### F64

Defined as: `type F64 = unbox { built-in }`

The type of 64-bit floating point values.

#### I128

Defined as: `type I128 = unbox { built-in }`

The type of 128-bit signed integers.

#### I16

Defined as: `type I16 = unbox { built-in }`

The type of 16-bit signed integers.

#### I32

Defined as: `type I32 = unbox { built-in }`

The type of 32-bit signed integers.

#### I64

Defined as: `type I64 = unbox { built-in }`

The type of 64-bit signed integers.

#### I8

Defined as: `type I8 = unbox { built-in }`

The type of 8-bit signed integers.

#### IO

Defined as: `type IO a = unbox struct { ...fields... }`

`IO a` is a type representing I/O actions which return values of type `a`.

##### field `runner`

Type: `Std::IO::IOState -> (Std::IO::IOState, a)`

#### Identity

Defined as: `type Identity a = unbox struct { ...fields... }`

The identity functor.

##### field `data`

Type: `a`

#### Lazy

Defined as: `type Lazy a = () -> a`

The type of lazily generated values.

You can create a lazy value by `|_| (...an expression to generate the value...)`,
and you can evaluate a lazy value `v` by `v()`.

#### LoopState

Defined as: `type LoopState s r = unbox union { ...variants... }`

A union type with variants `continue` and `break`.

This type is used to represent the result of a loop body function passed to `Std::loop` or other similar functions.

##### variant `continue`

Type: `s`

##### variant `break`

Type: `r`

#### Option

Defined as: `type Option a = unbox union { ...variants... }`

##### variant `none`

Type: `()`

##### variant `some`

Type: `a`

#### Path

Defined as: `type Path = Std::String`

The type for file path.

#### Ptr

Defined as: `type Ptr = unbox { built-in }`

The type of pointers.

#### PunchedArray

Defined as: `type PunchedArray a = unbox struct { ...fields... }`

The type of punched arrays: an array with one element moved out. Used internally by `Array::act`.

#### Result

Defined as: `type Result e o = unbox union { ...variants... }`

A type of result value for a computation that may fail.

##### variant `ok`

Type: `o`

##### variant `err`

Type: `e`

#### String

Defined as: `type String = unbox struct { ...fields... }`

The string type.

A string is represented as a null-terminated byte array.

#### Tuple0

Defined as: `type Tuple0 = unbox struct { ...fields... }`

#### Tuple1

Defined as: `type Tuple1 t0 = unbox struct { ...fields... }`

##### field `0`

Type: `t0`

#### Tuple2

Defined as: `type Tuple2 t0 t1 = unbox struct { ...fields... }`

##### field `0`

Type: `t0`

##### field `1`

Type: `t1`

#### Tuple3

Defined as: `type Tuple3 t0 t1 t2 = unbox struct { ...fields... }`

##### field `0`

Type: `t0`

##### field `1`

Type: `t1`

##### field `2`

Type: `t2`

#### Tuple4

Defined as: `type Tuple4 t0 t1 t2 t3 = unbox struct { ...fields... }`

##### field `0`

Type: `t0`

##### field `1`

Type: `t1`

##### field `2`

Type: `t2`

##### field `3`

Type: `t3`

#### Tuple5

Defined as: `type Tuple5 t0 t1 t2 t3 t4 = unbox struct { ...fields... }`

##### field `0`

Type: `t0`

##### field `1`

Type: `t1`

##### field `2`

Type: `t2`

##### field `3`

Type: `t3`

##### field `4`

Type: `t4`

#### Tuple6

Defined as: `type Tuple6 t0 t1 t2 t3 t4 t5 = unbox struct { ...fields... }`

##### field `0`

Type: `t0`

##### field `1`

Type: `t1`

##### field `2`

Type: `t2`

##### field `3`

Type: `t3`

##### field `4`

Type: `t4`

##### field `5`

Type: `t5`

#### Tuple7

Defined as: `type Tuple7 t0 t1 t2 t3 t4 t5 t6 = unbox struct { ...fields... }`

##### field `0`

Type: `t0`

##### field `1`

Type: `t1`

##### field `2`

Type: `t2`

##### field `3`

Type: `t3`

##### field `4`

Type: `t4`

##### field `5`

Type: `t5`

##### field `6`

Type: `t6`

#### U128

Defined as: `type U128 = unbox { built-in }`

The type of 128-bit unsigned integers.

#### U16

Defined as: `type U16 = unbox { built-in }`

The type of 16-bit unsigned integers.

#### U32

Defined as: `type U32 = unbox { built-in }`

The type of 32-bit unsigned integers.

#### U64

Defined as: `type U64 = unbox { built-in }`

The type of 64-bit unsigned integers.

#### U8

Defined as: `type U8 = unbox { built-in }`

The type of 8-bit unsinged integers.

### namespace Std::FFI

#### CChar

Defined as: `type CChar = Std::I8`

C's `char`, with the sign `char` has on the target: `I8` on x86-64 and on macOS, and `U8` on Linux on arm64.

#### CDouble

Defined as: `type CDouble = Std::F64`

C's `double`.

#### CFloat

Defined as: `type CFloat = Std::F32`

C's `float`.

#### CInt

Defined as: `type CInt = Std::I32`

C's `int`.

#### CLong

Defined as: `type CLong = Std::I64`

C's `long`, which is `I64` on Linux and macOS.

#### CLongLong

Defined as: `type CLongLong = Std::I64`

C's `long long`.

#### CShort

Defined as: `type CShort = Std::I16`

C's `short`.

#### CSizeT

Defined as: `type CSizeT = Std::U64`

C's `size_t`.

#### CUnsignedChar

Defined as: `type CUnsignedChar = Std::U8`

C's `unsigned char`.

#### CUnsignedInt

Defined as: `type CUnsignedInt = Std::U32`

C's `unsigned int`.

#### CUnsignedLong

Defined as: `type CUnsignedLong = Std::U64`

C's `unsigned long`, which is `U64` on Linux and macOS.

#### CUnsignedLongLong

Defined as: `type CUnsignedLongLong = Std::U64`

C's `unsigned long long`.

#### CUnsignedShort

Defined as: `type CUnsignedShort = Std::U16`

C's `unsigned short`.

#### Destructor

Defined as: `type Destructor a = box struct { ...fields... }`

`Destructor` is a type for managing resources allocated in foreign languages.
It contains a handle to the resource (of type `a`) and a destructor function `a -> IO a` to release the resource.
The Fix compiler calls the destructor function to release the resource just before destroying the `Destructor`.

##### Why does the destructor function return `a`?

For those who only want to know what to return, not the reason: Please return any (valid) value of type `a`.

Let the two fields of `Destructor` be `value : a` and `dtor : a -> IO a` respectively.

When destroying a `Destructor`, the Fix compiler performs the following operations:
1. Similar to calling `mod` or `act` functions, it updates the value of the `value` field of `Destructor` using `dtor`.
2. Similar to destroying a normal Fix struct, it performs the process to destroy `value : a` and `dtor : a -> IO a`, and then releases the memory region occupied by `Destructor`.

By being implemented as in step 1, it is guaranteed that `dtor` receives a unique value.
Therefore, for example, when `a` is `Array Ptr` (a collection of handles to multiple resources), the received `Array a` can be directly edited,
enabling efficient processing.

Also, to properly execute step 2, a valid value of type `a` must remain in the `value` field after step 1, so the destructor function is designed to return a value of type `a`.

##### Notes

As with other FFI features, improper use of `Destructor` may compromise Fix's purity or cause undefined behavior.
The following are some examples of such precautions, but not all:
- Performing operations other than "releasing resources" in the destructor function will compromise Fix's purity.
- Creating multiple `Destructor`s from a handle to a single resource will cause double-free.
- Copying a handle to a single resource, putting one in a `Destructor` and continuing to use the other directly, may result in accessing a released resource.

### namespace Std::Format

#### Joined

Defined as: `type Joined it = unbox struct { ...fields... }`

The elements of an iterator, written with a separator between them. Created by
`Iterator::joined_with`.

#### LeftAligned

Defined as: `type LeftAligned a = unbox struct { ...fields... }`

A value padded with spaces on the right to a width. Created by `left_aligned_to`.

#### RightAligned

Defined as: `type RightAligned a = unbox struct { ...fields... }`

A value padded with spaces on the left to a width. Created by `right_aligned_to`.

#### TextOut

Defined as: `type TextOut = unbox struct { ...fields... }`

Text that has been written but not yet flushed. `Format::write_text` appends to it, and
`TextWriter::flush_if_full` flushes it.

#### WithExpPrecision

Defined as: `type WithExpPrecision a = unbox struct { ...fields... }`

A floating-point number written with one digit before the decimal point, a fixed number of
digits after it, and a power of ten. Created by `F32::with_exp_precision` or
`F64::with_exp_precision`.

#### WithPrecision

Defined as: `type WithPrecision a = unbox struct { ...fields... }`

A floating-point number written with a fixed number of digits after the decimal point. Created by
`F32::with_precision` or `F64::with_precision`.

#### ZeroPadded

Defined as: `type ZeroPadded a = unbox struct { ...fields... }`

A value padded with zeros on the left to a width, after its minus sign if it has one. Created
by `zero_padded_to`.

### namespace Std::IO

#### IOFail

Defined as: `type IOFail a = unbox struct { ...fields... }`

The type for I/O actions which may fail.

In an `IOFail` action, `*` on an `IOFail` value stops the action at the first error.
`throw` fails with an error message, `from_result` turns a `Result` into an `IOFail` value, and
`lift` turns an `IO` action into one. `try` turns an `IOFail` action back into an `IO` action
by handling the error.

##### Examples

```fix
let parse_positive = |text : String| (
    let n : I64 = *from_result(text.from_string);
    if n <= 0 { throw("not positive: " + text) };
    pure(n)
);
assert_eq(|_|"", *parse_positive("42").try(|_| pure(0)), 42);;
assert_eq(|_|"", *parse_positive("-1").try(|_| pure(0)), 0)
```

#### IOHandle

Defined as: `type IOHandle = unbox struct { ...fields... }`

A handle type for read / write operations on files, stdin, stdout, stderr.

You can create `IOHandle` value by `IO::open_file`, and close it by `IO::close_file`.
There are also global `IO::IOHandle::stdin`, `IO::IOHandle::stdout`, `IO::IOHandle::stderr`.

`IOHandle` is different from C's `FILE` structure in that it is safe to close it twice.
If you try to get a file pointer by `file_ptr` from a closed `IOHandle`, you will get `nullptr`.

NOTE:
`IOHandle` is implemented by `Destructor`, but the destructor function does not close the file pointer.
(The destructor function only frees the management memory area.)
You should explicitly close the file pointer by `IO::close_file`.

#### IOState

Defined as: `type IOState = unbox { built-in }`

The type of the "state"s modified by I/O operations. 

The type `IO a` is isomorphic to `IOState -> (IOState, a)`.

Values of type `IOState` must be used linearly, i.e., each value must be used exactly once and must not be duplicated or discarded.

Values of type `IOState` are generated by the runtime when executing `IO` actions like `main` and passed linearly to various places in the program. At some places, `IOState` values are consumed by `FFI_CALL_IOS` expressions and new `IOState` values are generated. When `IO` actions like `main` finish, they are consumed by the runtime and disappear.

Technically, `IOState` exists to specify the execution of I/O operations to the optimizer in the compiler.

### namespace Std::Iterator

#### AppendIterator

Defined as: `type AppendIterator i1 i2 = unbox struct { ...fields... }`

##### field `iter1`

Type: `Std::Option i1`

##### field `iter2`

Type: `i2`

#### ArrayIterator

Defined as: `type ArrayIterator a = unbox struct { ...fields... }`

Iterators that yields elements of an array.

##### field `arr`

Type: `Std::Array a`

##### field `idx`

Type: `Std::I64`

#### ConsIterator

Defined as: `type ConsIterator i a = unbox struct { ...fields... }`

##### field `head`

Type: `Std::Option a`

##### field `tail`

Type: `i`

#### CountUpIterator

Defined as: `type CountUpIterator = unbox struct { ...fields... }`

##### field `next`

Type: `Std::I64`

#### DynIterator

Defined as: `type DynIterator a = unbox struct { ...fields... }`

The type of dynamic iterators.

`DynIterator` has a field, `next`, which is a function that returns the next element and the next iterator.
Therefore, the process to advance `DynIterator` can be determined dynamically at runtime, not at compile time.

The main advantage of dynamic iterator is that since it has a simple type, `DynIterator a`,
- `DynIterator` can be instances of traits such as `Monad`, `Eq`, etc.
- it is possible to return two dynamic iterators with different constructions depending on the branch.

However, iterating over `DynIterator` are much slower than iterating over other iterators provided in this namespace.
Therefore, if performance is important, you should avoid using `DynIterator`.
In particular, if you iterate over the same `DynIterator` multiple times,
consider converting it to an `ArrayIterator` using `bang` before iterating.

##### Examples

```fix
// Two branches return iterators built differently, as one type.
let evens_or_all = |only_evens| (
    if only_evens { range(0, 5).filter(|i| i % 2 == 0).to_dyn } else { range(0, 5).to_dyn }
);
assert_eq(|_|"", evens_or_all(true).to_array, [0, 2, 4]);;
assert_eq(|_|"", evens_or_all(false).to_array, [0, 1, 2, 3, 4])
```

##### field `next`

Type: `() -> Std::Option (Std::Iterator::DynIterator a, a)`

#### EmptyIterator

Defined as: `type EmptyIterator a = unbox struct { ...fields... }`

Iterators that yields no elements.

#### EnumerateIterator

Defined as: `type EnumerateIterator it = unbox struct { ...fields... }`

##### field `it`

Type: `it`

##### field `index`

Type: `Std::I64`

#### FilterIterator

Defined as: `type FilterIterator i a = unbox struct { ...fields... }`

##### field `iter`

Type: `i`

##### field `pred`

Type: `a -> Std::Bool`

#### FilterMapIterator

Defined as: `type FilterMapIterator i a b = unbox struct { ...fields... }`

##### field `iter`

Type: `i`

##### field `f`

Type: `a -> Std::Option b`

#### FlatMapIterator

Defined as: `type FlatMapIterator i1 a i2 = Std::Iterator::FlattenIterator (Std::Iterator::MapIterator i1 a i2) i2`

#### FlattenIterator

Defined as: `type FlattenIterator i2 i1 = unbox struct { ...fields... }`

##### field `i2`

Type: `i2`

##### field `i1`

Type: `Std::Option i1`

#### IntersperseIterator

Defined as: `type IntersperseIterator i a = unbox struct { ...fields... }`

##### field `iter`

Type: `i`

##### field `sep`

Type: `a`

##### field `next_is_sep`

Type: `Std::Bool`

#### MapIterator

Defined as: `type MapIterator i a b = unbox struct { ...fields... }`

##### field `iter`

Type: `i`

##### field `f`

Type: `a -> b`

#### ProductIterator

Defined as: `type ProductIterator i1 i2 a b = unbox struct { ...fields... }`

##### field `iter1`

Type: `i1`

##### field `iter2`

Type: `i2`

##### field `e2`

Type: `Std::Option b`

##### field `iter1_org`

Type: `i1`

#### RangeIterator

Defined as: `type RangeIterator = unbox struct { ...fields... }`

The iterator over the integers from `next` up to `end`, excluding `end`.

##### field `next`

Type: `Std::I64`

##### field `end`

Type: `Std::I64`

#### RangeStepIterator

Defined as: `type RangeStepIterator = unbox struct { ...fields... }`

##### field `next`

Type: `Std::I64`

##### field `end`

Type: `Std::I64`

##### field `step`

Type: `Std::I64`

#### ReverseIterator

Defined as: `type ReverseIterator i a = unbox struct { ...fields... }`

##### field `idx`

Type: `Std::I64`

##### field `arr`

Type: `Std::Array a`

#### StateIterator

Defined as: `type StateIterator s a = unbox struct { ...fields... }`

##### field `state`

Type: `Std::Option s`

##### field `transit`

Type: `s -> Std::Option (s, a)`

#### TakeIterator

Defined as: `type TakeIterator i = unbox struct { ...fields... }`

##### field `iter`

Type: `i`

##### field `n`

Type: `Std::I64`

#### TakeWhileIterator

Defined as: `type TakeWhileIterator i a = unbox struct { ...fields... }`

##### field `iter`

Type: `i`

##### field `pred`

Type: `a -> Std::Bool`

#### ZipIterator

Defined as: `type ZipIterator i1 i2 = unbox struct { ...fields... }`

##### field `iter1`

Type: `i1`

##### field `iter2`

Type: `i2`

### namespace Std::Option

#### OptionIterator

Defined as: `type OptionIterator opt = unbox struct { ...fields... }`

##### field `opt`

Type: `opt`

### namespace Std::String

#### StringBytesIterator

Defined as: `type StringBytesIterator = unbox struct { ...fields... }`

The iterator over bytes of a string, excluding null-terminator.

#### StringSplitIterator

Defined as: `type StringSplitIterator = unbox struct { ...fields... }`

The iterator over the parts a string is split into by a separator.

##### field `idx`

Type: `Std::I64`

##### field `str`

Type: `Std::String`

##### field `strlen`

Type: `Std::I64`

##### field `sep`

Type: `Std::String`

##### field `sep_len`

Type: `Std::I64`

## Traits and aliases

### namespace Std

#### trait `a : Add`

Trait for infix operator `+`.

##### method `add`

Type: `a -> a -> a`

Adds two values. An expression `x + y` is translated to `add(x, y)`.

###### Parameters

* `lhs`
* `rhs`

#### trait `Additive = Std::Add + Std::Zero`

Kind: `*`

The trait (alias) for types that support addition and have zero element.

#### trait `a : Boxed`

Marker trait for boxed types.

This trait is automatically implemented for all boxed types.
Implementing this trait manually is not allowed.

#### trait `a : Div`

Trait for infix operator `/`.

##### method `div`

Type: `a -> a -> a`

Divides a value by another value. An expression `x / y` is translated to `div(x, y)`.

###### Parameters

* `lhs`
* `rhs`

#### trait `a : Eq`

Trait for infix operator `==`.

##### method `eq`

Type: `a -> a -> Std::Bool`

Checks equality of two values. An expression `x == y` is translated to `eq(x, y)`.

###### Parameters

* `lhs`
* `rhs`

#### trait `a : Format`

A type whose values `format` and `printf` can write.

`write_text` appends the text of a value to `out` and returns the new `out` in the monad `m`. To
implement it, write the parts of the value one by one:

```fix
impl Point : Format {
    write_text = |p, out| (
        let out = *out.write_text("(");
        let out = *out.write_text(p.@x);
        let out = *out.write_text(", ");
        let out = *out.write_text(p.@y);
        out.write_text(")")
    );
}
```

Calling `TextWriter::flush_if_full` flushes `out` if it is longer than the threshold: the text is
written out, or moved to a lower-level buffer. So when writing a large value, call
`flush_if_full` at suitable points to keep memory use low. For reference, `printf` and the other
output functions use a threshold of 8192 bytes. For example, the implementation of `Format` for
`Joined`, which also writes arrays, calls it after each element.

The implementations in `Std` write the same text as `to_string`.

##### method `write_text`

Type: `[m : Std::Monad, m : Std::TextWriter] a -> Std::Format::TextOut -> m Std::Format::TextOut`

Appends the text of `value` to `out`.

###### Parameters

* `value` - The value to write.
* `out` - The text written so far.

#### trait `args : FormatArgs`

The values that `format` writes into a template: `()`, or a tuple of values whose types
implement `Format`.

#### trait `a : FromBytes`

##### method `from_bytes`

Type: `Std::Array Std::U8 -> Std::Result Std::String a`

Converts a byte array into a value by parsing it.

###### Parameters

* `byte_array` - The byte array to be converted.

#### trait `a : FromString`

##### method `from_string`

Type: `Std::String -> Std::Result Std::String a`

Converts a string into a value by parsing it.

###### Parameters

* `str` - The string to be converted.

###### Examples

```fix
let n : Result ErrMsg I64 = "-42".from_string;
assert_eq(|_|"", n, ok(-42))
```

#### trait `[f : *->*] f : Functor`

The trait for functors.

##### method `map`

Type: `(a -> b) -> f a -> f b`

Applies a function to the value inside the functor.

###### Parameters

* `f` - The function to be applied.
* `value` - The functor value to be transformed.

#### trait `c : Indexable`

The trait for indexable types.

Implementing this trait for an aggregate value `xs` enables the use of the index syntax `xs[i]`.

The index syntax `xs[i]` returns a "store", which is a value of type `[f : Functor] Elem c -> f (Elem c) -> f c`.
By applying `Indexable::iget`, `Indexable::iset`, `Indexable::imod`, and `Indexable::iact` to the store,
various operations can be performed on the specified index.

##### type `Index`

Defined as: `Index c`

The type of indices.

##### type `Elem`

Defined as: `Elem c`

The type of elements.

##### method `act_at_index`

Type: `[f : Std::Functor] Std::Indexable::Index c -> (Std::Indexable::Elem c -> f (Std::Indexable::Elem c)) -> c -> f c`

Act on an index.

###### Parameters

* `i` - The index.
* `f` - The functorial action to be performed on the element at the specified index.
* `c` - The collection.

#### trait `iter : Iterator`

The trait of iterators.

Iterator is a concept of a sequence of elements that can be iterated.
More precisely, an iterator is a type whose data is "the current state" and has a method `advance` which returns the next element and the next state.

##### type `Item`

Defined as: `Item iter`

The type of the element of the iterator.

##### method `advance`

Type: `iter -> Std::Option (iter, Std::Iterator::Item iter)`

Advances the iterator and returns the next element and the next state.
If the iterator has no more elements, it returns `none()`.

###### Parameters

* `iter` - The iterator to be advanced.

#### trait `a : LessThan`

Trait for infix operator `<`.

##### method `less_than`

Type: `a -> a -> Std::Bool`

Compares two values. An expression `x < y` is translated to `less_than(x, y)`.

###### Parameters

* `lhs`
* `rhs`

#### trait `a : LessThanOrEq`

Trait for infix operator `<=`.

##### method `less_than_or_eq`

Type: `a -> a -> Std::Bool`

Compares two values. An expression `x <= y` is translated to `less_than_or_eq(x, y)`.

###### Parameters

* `lhs`
* `rhs`

#### trait `[m : *->*] m : Monad`

The trait for monads.

##### method `bind`

Type: `(a -> m b) -> m a -> m b`

Evaluate a monadic action, and pass the result to the next action.

###### Parameters

* `continuation` - The following action.
* `action` - The first action.

##### method `pure`

Type: `a -> m a`

Creates a pure monadic action which just returns a specified value.

###### Parameters

* `value`

#### trait `a : Mul`

Trait for infix operator `*`.

##### method `mul`

Type: `a -> a -> a`

Multiplies a value by another value. An expression `x * y` is translated to `mul(x, y)`.

###### Parameters

* `lhs`
* `rhs`

#### trait `Multiplicative = Std::Mul + Std::One`

Kind: `*`

The trait (alias) for types that support multiplication and have unit element.

#### trait `a : Neg`

Trait for prefix operator `-`.

##### method `neg`

Type: `a -> a`

Negates a value. An expression `-x` is translated to `neg(x)`.

#### trait `a : Not`

Trait for prefix operator `!`.

##### method `not`

Type: `a -> a`

Logical NOT of a value. An expression `!x` is translated to `not(x)`.

#### trait `a : One`

##### method `one`

Type: `a`

#### trait `a : Rem`

Trait for infix operator `%`.

##### method `rem`

Type: `a -> a -> a`

Calculate remainder of a value dividing another value. An expression `x % y` is translated to `rem(x, y)`.

###### Parameters

* `lhs`
* `rhs`

#### trait `a : Sub`

Trait for infix operator `-`.

##### method `sub`

Type: `a -> a -> a`

Subtracts a value from another value. An expression `x - y` is translated to `sub(x, y)`.

###### Parameters

* `lhs`
* `rhs`

#### trait `[m : *->*] m : TextWriter`

A destination for text: the monad in which `Format::write_text` runs.

Writers append text to a `TextOut`, and may call `flush_if_full` to let the destination write it
out.

##### method `flush_if_full`

Type: `Std::Format::TextOut -> m Std::Format::TextOut`

If `out` is longer than a threshold, writes it to the destination and returns an empty
`TextOut`. Otherwise returns `out` unchanged. Each implementation of this trait sets its own
threshold.

###### Parameters

* `out` - The text written so far.

#### trait `a : ToBytes`

##### method `to_bytes`

Type: `a -> Std::Array Std::U8`

#### trait `a : ToCChar`

##### method `c_char`

Type: `a -> Std::I8`

Casts a value into `CChar` type.

A floating-point value is rounded towards zero. Where the rounded value lies outside the range of `CChar`, and where the value is a NaN, the result is unspecified; `--check-integer-operations` stops the program there.

#### trait `a : ToCDouble`

##### method `c_double`

Type: `a -> Std::F64`

Casts a value into `CDouble` type.

#### trait `a : ToCFloat`

##### method `c_float`

Type: `a -> Std::F32`

Casts a value into `CFloat` type.

#### trait `a : ToCInt`

##### method `c_int`

Type: `a -> Std::I32`

Casts a value into `CInt` type.

A floating-point value is rounded towards zero. Where the rounded value lies outside the range of `CInt`, and where the value is a NaN, the result is unspecified; `--check-integer-operations` stops the program there.

#### trait `a : ToCLong`

##### method `c_long`

Type: `a -> Std::I64`

Casts a value into `CLong` type.

A floating-point value is rounded towards zero. Where the rounded value lies outside the range of `CLong`, and where the value is a NaN, the result is unspecified; `--check-integer-operations` stops the program there.

#### trait `a : ToCLongLong`

##### method `c_long_long`

Type: `a -> Std::I64`

Casts a value into `CLongLong` type.

A floating-point value is rounded towards zero. Where the rounded value lies outside the range of `CLongLong`, and where the value is a NaN, the result is unspecified; `--check-integer-operations` stops the program there.

#### trait `a : ToCShort`

##### method `c_short`

Type: `a -> Std::I16`

Casts a value into `CShort` type.

A floating-point value is rounded towards zero. Where the rounded value lies outside the range of `CShort`, and where the value is a NaN, the result is unspecified; `--check-integer-operations` stops the program there.

#### trait `a : ToCSizeT`

##### method `c_size_t`

Type: `a -> Std::U64`

Casts a value into `CSizeT` type.

A floating-point value is rounded towards zero. Where the rounded value lies outside the range of `CSizeT`, and where the value is a NaN, the result is unspecified; `--check-integer-operations` stops the program there.

#### trait `a : ToCUnsignedChar`

##### method `c_unsigned_char`

Type: `a -> Std::U8`

Casts a value into `CUnsignedChar` type.

A floating-point value is rounded towards zero. Where the rounded value lies outside the range of `CUnsignedChar`, and where the value is a NaN, the result is unspecified; `--check-integer-operations` stops the program there.

#### trait `a : ToCUnsignedInt`

##### method `c_unsigned_int`

Type: `a -> Std::U32`

Casts a value into `CUnsignedInt` type.

A floating-point value is rounded towards zero. Where the rounded value lies outside the range of `CUnsignedInt`, and where the value is a NaN, the result is unspecified; `--check-integer-operations` stops the program there.

#### trait `a : ToCUnsignedLong`

##### method `c_unsigned_long`

Type: `a -> Std::U64`

Casts a value into `CUnsignedLong` type.

A floating-point value is rounded towards zero. Where the rounded value lies outside the range of `CUnsignedLong`, and where the value is a NaN, the result is unspecified; `--check-integer-operations` stops the program there.

#### trait `a : ToCUnsignedLongLong`

##### method `c_unsigned_long_long`

Type: `a -> Std::U64`

Casts a value into `CUnsignedLongLong` type.

A floating-point value is rounded towards zero. Where the rounded value lies outside the range of `CUnsignedLongLong`, and where the value is a NaN, the result is unspecified; `--check-integer-operations` stops the program there.

#### trait `a : ToCUnsignedShort`

##### method `c_unsigned_short`

Type: `a -> Std::U16`

Casts a value into `CUnsignedShort` type.

A floating-point value is rounded towards zero. Where the rounded value lies outside the range of `CUnsignedShort`, and where the value is a NaN, the result is unspecified; `--check-integer-operations` stops the program there.

#### trait `a : ToF32`

##### method `f32`

Type: `a -> Std::F32`

Casts a value into `F32` type.

#### trait `a : ToF64`

##### method `f64`

Type: `a -> Std::F64`

Casts a value into `F64` type.

#### trait `a : ToI128`

##### method `i128`

Type: `a -> Std::I128`

Casts a value into `I128` type.

A floating-point value is rounded towards zero. Where the rounded value lies outside the range of `I128`, and where the value is a NaN, the result is unspecified; `--check-integer-operations` stops the program there.

#### trait `a : ToI16`

##### method `i16`

Type: `a -> Std::I16`

Casts a value into `I16` type.

A floating-point value is rounded towards zero. Where the rounded value lies outside the range of `I16`, and where the value is a NaN, the result is unspecified; `--check-integer-operations` stops the program there.

#### trait `a : ToI32`

##### method `i32`

Type: `a -> Std::I32`

Casts a value into `I32` type.

A floating-point value is rounded towards zero. Where the rounded value lies outside the range of `I32`, and where the value is a NaN, the result is unspecified; `--check-integer-operations` stops the program there.

#### trait `a : ToI64`

##### method `i64`

Type: `a -> Std::I64`

Casts a value into `I64` type.

A floating-point value is rounded towards zero. Where the rounded value lies outside the range of `I64`, and where the value is a NaN, the result is unspecified; `--check-integer-operations` stops the program there.

#### trait `a : ToI8`

##### method `i8`

Type: `a -> Std::I8`

Casts a value into `I8` type.

A floating-point value is rounded towards zero. Where the rounded value lies outside the range of `I8`, and where the value is a NaN, the result is unspecified; `--check-integer-operations` stops the program there.

#### trait `a : ToString`

##### method `to_string`

Type: `a -> Std::String`

#### trait `a : ToU128`

##### method `u128`

Type: `a -> Std::U128`

Casts a value into `U128` type.

A floating-point value is rounded towards zero. Where the rounded value lies outside the range of `U128`, and where the value is a NaN, the result is unspecified; `--check-integer-operations` stops the program there.

#### trait `a : ToU16`

##### method `u16`

Type: `a -> Std::U16`

Casts a value into `U16` type.

A floating-point value is rounded towards zero. Where the rounded value lies outside the range of `U16`, and where the value is a NaN, the result is unspecified; `--check-integer-operations` stops the program there.

#### trait `a : ToU32`

##### method `u32`

Type: `a -> Std::U32`

Casts a value into `U32` type.

A floating-point value is rounded towards zero. Where the rounded value lies outside the range of `U32`, and where the value is a NaN, the result is unspecified; `--check-integer-operations` stops the program there.

#### trait `a : ToU64`

##### method `u64`

Type: `a -> Std::U64`

Casts a value into `U64` type.

A floating-point value is rounded towards zero. Where the rounded value lies outside the range of `U64`, and where the value is a NaN, the result is unspecified; `--check-integer-operations` stops the program there.

#### trait `a : ToU8`

##### method `u8`

Type: `a -> Std::U8`

Casts a value into `U8` type.

A floating-point value is rounded towards zero. Where the rounded value lies outside the range of `U8`, and where the value is a NaN, the result is unspecified; `--check-integer-operations` stops the program there.

#### trait `a : Zero`

##### method `zero`

Type: `a`

## Trait implementations

### impl `() : Std::Eq`

### impl `() : Std::Format`

Writes `()`, as `to_string` does.

### impl `() : Std::FormatArgs`

### impl `() : Std::ToString`

Returns "()".

### impl `[t0 : Std::Eq, t1 : Std::Eq] (t0, t1) : Std::Eq`

### impl `[t0 : Std::Format, t1 : Std::Format] (t0, t1) : Std::Format`

### impl `[t0 : Std::Format, t1 : Std::Format] (t0, t1) : Std::FormatArgs`

### impl `[t0 : Std::Eq, t0 : Std::LessThan, t1 : Std::Eq, t1 : Std::LessThan] (t0, t1) : Std::LessThan`

### impl `[t0 : Std::Eq, t0 : Std::LessThanOrEq, t1 : Std::Eq, t1 : Std::LessThanOrEq] (t0, t1) : Std::LessThanOrEq`

### impl `[t0 : Std::ToString, t1 : Std::ToString] (t0, t1) : Std::ToString`

### impl `[t0 : Std::Eq, t1 : Std::Eq, t2 : Std::Eq] (t0, t1, t2) : Std::Eq`

### impl `[t0 : Std::Format, t1 : Std::Format, t2 : Std::Format] (t0, t1, t2) : Std::Format`

### impl `[t0 : Std::Format, t1 : Std::Format, t2 : Std::Format] (t0, t1, t2) : Std::FormatArgs`

### impl `[t0 : Std::Eq, t0 : Std::LessThan, t1 : Std::Eq, t1 : Std::LessThan, t2 : Std::Eq, t2 : Std::LessThan] (t0, t1, t2) : Std::LessThan`

### impl `[t0 : Std::Eq, t0 : Std::LessThanOrEq, t1 : Std::Eq, t1 : Std::LessThanOrEq, t2 : Std::Eq, t2 : Std::LessThanOrEq] (t0, t1, t2) : Std::LessThanOrEq`

### impl `[t0 : Std::ToString, t1 : Std::ToString, t2 : Std::ToString] (t0, t1, t2) : Std::ToString`

### impl `[t0 : Std::Eq, t1 : Std::Eq, t2 : Std::Eq, t3 : Std::Eq] (t0, t1, t2, t3) : Std::Eq`

### impl `[t0 : Std::Format, t1 : Std::Format, t2 : Std::Format, t3 : Std::Format] (t0, t1, t2, t3) : Std::Format`

### impl `[t0 : Std::Format, t1 : Std::Format, t2 : Std::Format, t3 : Std::Format] (t0, t1, t2, t3) : Std::FormatArgs`

### impl `[t0 : Std::Eq, t0 : Std::LessThan, t1 : Std::Eq, t1 : Std::LessThan, t2 : Std::Eq, t2 : Std::LessThan, t3 : Std::Eq, t3 : Std::LessThan] (t0, t1, t2, t3) : Std::LessThan`

### impl `[t0 : Std::Eq, t0 : Std::LessThanOrEq, t1 : Std::Eq, t1 : Std::LessThanOrEq, t2 : Std::Eq, t2 : Std::LessThanOrEq, t3 : Std::Eq, t3 : Std::LessThanOrEq] (t0, t1, t2, t3) : Std::LessThanOrEq`

### impl `[t0 : Std::ToString, t1 : Std::ToString, t2 : Std::ToString, t3 : Std::ToString] (t0, t1, t2, t3) : Std::ToString`

### impl `[t0 : Std::Eq, t1 : Std::Eq, t2 : Std::Eq, t3 : Std::Eq, t4 : Std::Eq] (t0, t1, t2, t3, t4) : Std::Eq`

### impl `[t0 : Std::Format, t1 : Std::Format, t2 : Std::Format, t3 : Std::Format, t4 : Std::Format] (t0, t1, t2, t3, t4) : Std::Format`

### impl `[t0 : Std::Format, t1 : Std::Format, t2 : Std::Format, t3 : Std::Format, t4 : Std::Format] (t0, t1, t2, t3, t4) : Std::FormatArgs`

### impl `[t0 : Std::Eq, t0 : Std::LessThan, t1 : Std::Eq, t1 : Std::LessThan, t2 : Std::Eq, t2 : Std::LessThan, t3 : Std::Eq, t3 : Std::LessThan, t4 : Std::Eq, t4 : Std::LessThan] (t0, t1, t2, t3, t4) : Std::LessThan`

### impl `[t0 : Std::Eq, t0 : Std::LessThanOrEq, t1 : Std::Eq, t1 : Std::LessThanOrEq, t2 : Std::Eq, t2 : Std::LessThanOrEq, t3 : Std::Eq, t3 : Std::LessThanOrEq, t4 : Std::Eq, t4 : Std::LessThanOrEq] (t0, t1, t2, t3, t4) : Std::LessThanOrEq`

### impl `[t0 : Std::ToString, t1 : Std::ToString, t2 : Std::ToString, t3 : Std::ToString, t4 : Std::ToString] (t0, t1, t2, t3, t4) : Std::ToString`

### impl `[t0 : Std::Eq, t1 : Std::Eq, t2 : Std::Eq, t3 : Std::Eq, t4 : Std::Eq, t5 : Std::Eq] (t0, t1, t2, t3, t4, t5) : Std::Eq`

### impl `[t0 : Std::Format, t1 : Std::Format, t2 : Std::Format, t3 : Std::Format, t4 : Std::Format, t5 : Std::Format] (t0, t1, t2, t3, t4, t5) : Std::Format`

### impl `[t0 : Std::Format, t1 : Std::Format, t2 : Std::Format, t3 : Std::Format, t4 : Std::Format, t5 : Std::Format] (t0, t1, t2, t3, t4, t5) : Std::FormatArgs`

### impl `[t0 : Std::Eq, t0 : Std::LessThan, t1 : Std::Eq, t1 : Std::LessThan, t2 : Std::Eq, t2 : Std::LessThan, t3 : Std::Eq, t3 : Std::LessThan, t4 : Std::Eq, t4 : Std::LessThan, t5 : Std::Eq, t5 : Std::LessThan] (t0, t1, t2, t3, t4, t5) : Std::LessThan`

### impl `[t0 : Std::Eq, t0 : Std::LessThanOrEq, t1 : Std::Eq, t1 : Std::LessThanOrEq, t2 : Std::Eq, t2 : Std::LessThanOrEq, t3 : Std::Eq, t3 : Std::LessThanOrEq, t4 : Std::Eq, t4 : Std::LessThanOrEq, t5 : Std::Eq, t5 : Std::LessThanOrEq] (t0, t1, t2, t3, t4, t5) : Std::LessThanOrEq`

### impl `[t0 : Std::ToString, t1 : Std::ToString, t2 : Std::ToString, t3 : Std::ToString, t4 : Std::ToString, t5 : Std::ToString] (t0, t1, t2, t3, t4, t5) : Std::ToString`

### impl `[t0 : Std::Eq, t1 : Std::Eq, t2 : Std::Eq, t3 : Std::Eq, t4 : Std::Eq, t5 : Std::Eq, t6 : Std::Eq] (t0, t1, t2, t3, t4, t5, t6) : Std::Eq`

### impl `[t0 : Std::Format, t1 : Std::Format, t2 : Std::Format, t3 : Std::Format, t4 : Std::Format, t5 : Std::Format, t6 : Std::Format] (t0, t1, t2, t3, t4, t5, t6) : Std::Format`

### impl `[t0 : Std::Format, t1 : Std::Format, t2 : Std::Format, t3 : Std::Format, t4 : Std::Format, t5 : Std::Format, t6 : Std::Format] (t0, t1, t2, t3, t4, t5, t6) : Std::FormatArgs`

### impl `[t0 : Std::Eq, t0 : Std::LessThan, t1 : Std::Eq, t1 : Std::LessThan, t2 : Std::Eq, t2 : Std::LessThan, t3 : Std::Eq, t3 : Std::LessThan, t4 : Std::Eq, t4 : Std::LessThan, t5 : Std::Eq, t5 : Std::LessThan, t6 : Std::Eq, t6 : Std::LessThan] (t0, t1, t2, t3, t4, t5, t6) : Std::LessThan`

### impl `[t0 : Std::Eq, t0 : Std::LessThanOrEq, t1 : Std::Eq, t1 : Std::LessThanOrEq, t2 : Std::Eq, t2 : Std::LessThanOrEq, t3 : Std::Eq, t3 : Std::LessThanOrEq, t4 : Std::Eq, t4 : Std::LessThanOrEq, t5 : Std::Eq, t5 : Std::LessThanOrEq, t6 : Std::Eq, t6 : Std::LessThanOrEq] (t0, t1, t2, t3, t4, t5, t6) : Std::LessThanOrEq`

### impl `[t0 : Std::ToString, t1 : Std::ToString, t2 : Std::ToString, t3 : Std::ToString, t4 : Std::ToString, t5 : Std::ToString, t6 : Std::ToString] (t0, t1, t2, t3, t4, t5, t6) : Std::ToString`

### impl `[t0 : Std::Eq] (t0,) : Std::Eq`

### impl `[t0 : Std::Format] (t0,) : Std::Format`

### impl `[t0 : Std::Format] (t0,) : Std::FormatArgs`

### impl `[t0 : Std::Eq, t0 : Std::LessThan] (t0,) : Std::LessThan`

### impl `[t0 : Std::Eq, t0 : Std::LessThanOrEq] (t0,) : Std::LessThanOrEq`

### impl `[t0 : Std::ToString] (t0,) : Std::ToString`

### impl `Std::Array : Std::Functor`

### impl `Std::Array : Std::Monad`

### impl `Std::Array a : Std::Add`

Concatenates two arrays.

### impl `[a : Std::Eq] Std::Array a : Std::Eq`

### impl `[a : Std::Format] Std::Array a : Std::Format`

Writes the elements between `[` and `]`, separated by `, `, as `to_string` does.

### impl `Std::Array a : Std::Indexable`

### impl `[a : Std::Eq, a : Std::LessThan] Std::Array a : Std::LessThan`

`LessThan` implementation for `Array a`.

Compares two arrays by lexicographic order.

### impl `[a : Std::Eq, a : Std::LessThanOrEq] Std::Array a : Std::LessThanOrEq`

`LessThanOrEq` implementation for `Array a`.

Compares two arrays by lexicographic order.

### impl `[a : Std::ToString] Std::Array a : Std::ToString`

### impl `Std::Array a : Std::Zero`

The empty array with zero capacity.

### impl `Std::Arrow a : Std::Functor`

### impl `Std::Arrow a : Std::Monad`

### impl `Std::Bool : Std::Eq`

### impl `Std::Bool : Std::Format`

Writes `true` or `false`, as `to_string` does.

### impl `Std::Bool : Std::Not`

### impl `Std::Bool : Std::ToString`

### impl `Std::Box a : Std::Boxed`

### impl `Std::Const a : Std::Functor`

### impl `Std::F32 : Std::Add`

### impl `Std::F32 : Std::Div`

### impl `Std::F32 : Std::Eq`

### impl `Std::F32 : Std::Format`

Writes the shortest decimal text that reads back as the same number, as `to_string` does.

### impl `Std::F32 : Std::FromBytes`

### impl `Std::F32 : Std::FromString`

### impl `Std::F32 : Std::LessThan`

### impl `Std::F32 : Std::LessThanOrEq`

### impl `Std::F32 : Std::Mul`

### impl `Std::F32 : Std::Neg`

### impl `Std::F32 : Std::One`

### impl `Std::F32 : Std::Sub`

### impl `Std::F32 : Std::ToBytes`

### impl `Std::F32 : Std::ToCChar`

### impl `Std::F32 : Std::ToCDouble`

### impl `Std::F32 : Std::ToCFloat`

### impl `Std::F32 : Std::ToCInt`

### impl `Std::F32 : Std::ToCLong`

### impl `Std::F32 : Std::ToCLongLong`

### impl `Std::F32 : Std::ToCShort`

### impl `Std::F32 : Std::ToCSizeT`

### impl `Std::F32 : Std::ToCUnsignedChar`

### impl `Std::F32 : Std::ToCUnsignedInt`

### impl `Std::F32 : Std::ToCUnsignedLong`

### impl `Std::F32 : Std::ToCUnsignedLongLong`

### impl `Std::F32 : Std::ToCUnsignedShort`

### impl `Std::F32 : Std::ToF32`

### impl `Std::F32 : Std::ToF64`

### impl `Std::F32 : Std::ToI128`

### impl `Std::F32 : Std::ToI16`

### impl `Std::F32 : Std::ToI32`

### impl `Std::F32 : Std::ToI64`

### impl `Std::F32 : Std::ToI8`

### impl `Std::F32 : Std::ToString`

### impl `Std::F32 : Std::ToU128`

### impl `Std::F32 : Std::ToU16`

### impl `Std::F32 : Std::ToU32`

### impl `Std::F32 : Std::ToU64`

### impl `Std::F32 : Std::ToU8`

### impl `Std::F32 : Std::Zero`

### impl `Std::F64 : Std::Add`

### impl `Std::F64 : Std::Div`

### impl `Std::F64 : Std::Eq`

### impl `Std::F64 : Std::Format`

Writes the shortest decimal text that reads back as the same number, as `to_string` does.

### impl `Std::F64 : Std::FromBytes`

### impl `Std::F64 : Std::FromString`

### impl `Std::F64 : Std::LessThan`

### impl `Std::F64 : Std::LessThanOrEq`

### impl `Std::F64 : Std::Mul`

### impl `Std::F64 : Std::Neg`

### impl `Std::F64 : Std::One`

### impl `Std::F64 : Std::Sub`

### impl `Std::F64 : Std::ToBytes`

### impl `Std::F64 : Std::ToCChar`

### impl `Std::F64 : Std::ToCDouble`

### impl `Std::F64 : Std::ToCFloat`

### impl `Std::F64 : Std::ToCInt`

### impl `Std::F64 : Std::ToCLong`

### impl `Std::F64 : Std::ToCLongLong`

### impl `Std::F64 : Std::ToCShort`

### impl `Std::F64 : Std::ToCSizeT`

### impl `Std::F64 : Std::ToCUnsignedChar`

### impl `Std::F64 : Std::ToCUnsignedInt`

### impl `Std::F64 : Std::ToCUnsignedLong`

### impl `Std::F64 : Std::ToCUnsignedLongLong`

### impl `Std::F64 : Std::ToCUnsignedShort`

### impl `Std::F64 : Std::ToF32`

### impl `Std::F64 : Std::ToF64`

### impl `Std::F64 : Std::ToI128`

### impl `Std::F64 : Std::ToI16`

### impl `Std::F64 : Std::ToI32`

### impl `Std::F64 : Std::ToI64`

### impl `Std::F64 : Std::ToI8`

### impl `Std::F64 : Std::ToString`

### impl `Std::F64 : Std::ToU128`

### impl `Std::F64 : Std::ToU16`

### impl `Std::F64 : Std::ToU32`

### impl `Std::F64 : Std::ToU64`

### impl `Std::F64 : Std::ToU8`

### impl `Std::F64 : Std::Zero`

### impl `Std::FFI::Destructor a : Std::Boxed`

### impl `[it : Std::Iterator, a : Std::Format, Std::Iterator::Item it = a] Std::Format::Joined it : Std::Format`

Writes each element with `write_text`, and calls `flush_if_full` after it.

### impl `[a : Std::Format] Std::Format::LeftAligned a : Std::Format`

### impl `[a : Std::Format] Std::Format::RightAligned a : Std::Format`

### impl `Std::Format::WithExpPrecision Std::F32 : Std::Format`

### impl `Std::Format::WithExpPrecision Std::F64 : Std::Format`

### impl `Std::Format::WithPrecision Std::F32 : Std::Format`

### impl `Std::Format::WithPrecision Std::F64 : Std::Format`

### impl `[a : Std::Format] Std::Format::ZeroPadded a : Std::Format`

### impl `Std::I128 : Std::Add`

### impl `Std::I128 : Std::Div`

### impl `Std::I128 : Std::Eq`

### impl `Std::I128 : Std::Format`

### impl `Std::I128 : Std::FromBytes`

### impl `Std::I128 : Std::FromString`

### impl `Std::I128 : Std::LessThan`

### impl `Std::I128 : Std::LessThanOrEq`

### impl `Std::I128 : Std::Mul`

### impl `Std::I128 : Std::Neg`

### impl `Std::I128 : Std::One`

### impl `Std::I128 : Std::Rem`

### impl `Std::I128 : Std::Sub`

### impl `Std::I128 : Std::ToBytes`

### impl `Std::I128 : Std::ToCChar`

### impl `Std::I128 : Std::ToCDouble`

### impl `Std::I128 : Std::ToCFloat`

### impl `Std::I128 : Std::ToCInt`

### impl `Std::I128 : Std::ToCLong`

### impl `Std::I128 : Std::ToCLongLong`

### impl `Std::I128 : Std::ToCShort`

### impl `Std::I128 : Std::ToCSizeT`

### impl `Std::I128 : Std::ToCUnsignedChar`

### impl `Std::I128 : Std::ToCUnsignedInt`

### impl `Std::I128 : Std::ToCUnsignedLong`

### impl `Std::I128 : Std::ToCUnsignedLongLong`

### impl `Std::I128 : Std::ToCUnsignedShort`

### impl `Std::I128 : Std::ToF32`

### impl `Std::I128 : Std::ToF64`

### impl `Std::I128 : Std::ToI128`

### impl `Std::I128 : Std::ToI16`

### impl `Std::I128 : Std::ToI32`

### impl `Std::I128 : Std::ToI64`

### impl `Std::I128 : Std::ToI8`

### impl `Std::I128 : Std::ToString`

### impl `Std::I128 : Std::ToU128`

### impl `Std::I128 : Std::ToU16`

### impl `Std::I128 : Std::ToU32`

### impl `Std::I128 : Std::ToU64`

### impl `Std::I128 : Std::ToU8`

### impl `Std::I128 : Std::Zero`

### impl `Std::I16 : Std::Add`

### impl `Std::I16 : Std::Div`

### impl `Std::I16 : Std::Eq`

### impl `Std::I16 : Std::Format`

### impl `Std::I16 : Std::FromBytes`

### impl `Std::I16 : Std::FromString`

### impl `Std::I16 : Std::LessThan`

### impl `Std::I16 : Std::LessThanOrEq`

### impl `Std::I16 : Std::Mul`

### impl `Std::I16 : Std::Neg`

### impl `Std::I16 : Std::One`

### impl `Std::I16 : Std::Rem`

### impl `Std::I16 : Std::Sub`

### impl `Std::I16 : Std::ToBytes`

### impl `Std::I16 : Std::ToCChar`

### impl `Std::I16 : Std::ToCDouble`

### impl `Std::I16 : Std::ToCFloat`

### impl `Std::I16 : Std::ToCInt`

### impl `Std::I16 : Std::ToCLong`

### impl `Std::I16 : Std::ToCLongLong`

### impl `Std::I16 : Std::ToCShort`

### impl `Std::I16 : Std::ToCSizeT`

### impl `Std::I16 : Std::ToCUnsignedChar`

### impl `Std::I16 : Std::ToCUnsignedInt`

### impl `Std::I16 : Std::ToCUnsignedLong`

### impl `Std::I16 : Std::ToCUnsignedLongLong`

### impl `Std::I16 : Std::ToCUnsignedShort`

### impl `Std::I16 : Std::ToF32`

### impl `Std::I16 : Std::ToF64`

### impl `Std::I16 : Std::ToI128`

### impl `Std::I16 : Std::ToI16`

### impl `Std::I16 : Std::ToI32`

### impl `Std::I16 : Std::ToI64`

### impl `Std::I16 : Std::ToI8`

### impl `Std::I16 : Std::ToString`

### impl `Std::I16 : Std::ToU128`

### impl `Std::I16 : Std::ToU16`

### impl `Std::I16 : Std::ToU32`

### impl `Std::I16 : Std::ToU64`

### impl `Std::I16 : Std::ToU8`

### impl `Std::I16 : Std::Zero`

### impl `Std::I32 : Std::Add`

### impl `Std::I32 : Std::Div`

### impl `Std::I32 : Std::Eq`

### impl `Std::I32 : Std::Format`

### impl `Std::I32 : Std::FromBytes`

### impl `Std::I32 : Std::FromString`

### impl `Std::I32 : Std::LessThan`

### impl `Std::I32 : Std::LessThanOrEq`

### impl `Std::I32 : Std::Mul`

### impl `Std::I32 : Std::Neg`

### impl `Std::I32 : Std::One`

### impl `Std::I32 : Std::Rem`

### impl `Std::I32 : Std::Sub`

### impl `Std::I32 : Std::ToBytes`

### impl `Std::I32 : Std::ToCChar`

### impl `Std::I32 : Std::ToCDouble`

### impl `Std::I32 : Std::ToCFloat`

### impl `Std::I32 : Std::ToCInt`

### impl `Std::I32 : Std::ToCLong`

### impl `Std::I32 : Std::ToCLongLong`

### impl `Std::I32 : Std::ToCShort`

### impl `Std::I32 : Std::ToCSizeT`

### impl `Std::I32 : Std::ToCUnsignedChar`

### impl `Std::I32 : Std::ToCUnsignedInt`

### impl `Std::I32 : Std::ToCUnsignedLong`

### impl `Std::I32 : Std::ToCUnsignedLongLong`

### impl `Std::I32 : Std::ToCUnsignedShort`

### impl `Std::I32 : Std::ToF32`

### impl `Std::I32 : Std::ToF64`

### impl `Std::I32 : Std::ToI128`

### impl `Std::I32 : Std::ToI16`

### impl `Std::I32 : Std::ToI32`

### impl `Std::I32 : Std::ToI64`

### impl `Std::I32 : Std::ToI8`

### impl `Std::I32 : Std::ToString`

### impl `Std::I32 : Std::ToU128`

### impl `Std::I32 : Std::ToU16`

### impl `Std::I32 : Std::ToU32`

### impl `Std::I32 : Std::ToU64`

### impl `Std::I32 : Std::ToU8`

### impl `Std::I32 : Std::Zero`

### impl `Std::I64 : Std::Add`

### impl `Std::I64 : Std::Div`

### impl `Std::I64 : Std::Eq`

### impl `Std::I64 : Std::Format`

### impl `Std::I64 : Std::FromBytes`

### impl `Std::I64 : Std::FromString`

### impl `Std::I64 : Std::LessThan`

### impl `Std::I64 : Std::LessThanOrEq`

### impl `Std::I64 : Std::Mul`

### impl `Std::I64 : Std::Neg`

### impl `Std::I64 : Std::One`

### impl `Std::I64 : Std::Rem`

### impl `Std::I64 : Std::Sub`

### impl `Std::I64 : Std::ToBytes`

### impl `Std::I64 : Std::ToCChar`

### impl `Std::I64 : Std::ToCDouble`

### impl `Std::I64 : Std::ToCFloat`

### impl `Std::I64 : Std::ToCInt`

### impl `Std::I64 : Std::ToCLong`

### impl `Std::I64 : Std::ToCLongLong`

### impl `Std::I64 : Std::ToCShort`

### impl `Std::I64 : Std::ToCSizeT`

### impl `Std::I64 : Std::ToCUnsignedChar`

### impl `Std::I64 : Std::ToCUnsignedInt`

### impl `Std::I64 : Std::ToCUnsignedLong`

### impl `Std::I64 : Std::ToCUnsignedLongLong`

### impl `Std::I64 : Std::ToCUnsignedShort`

### impl `Std::I64 : Std::ToF32`

### impl `Std::I64 : Std::ToF64`

### impl `Std::I64 : Std::ToI128`

### impl `Std::I64 : Std::ToI16`

### impl `Std::I64 : Std::ToI32`

### impl `Std::I64 : Std::ToI64`

### impl `Std::I64 : Std::ToI8`

### impl `Std::I64 : Std::ToString`

### impl `Std::I64 : Std::ToU128`

### impl `Std::I64 : Std::ToU16`

### impl `Std::I64 : Std::ToU32`

### impl `Std::I64 : Std::ToU64`

### impl `Std::I64 : Std::ToU8`

### impl `Std::I64 : Std::Zero`

### impl `Std::I8 : Std::Add`

### impl `Std::I8 : Std::Div`

### impl `Std::I8 : Std::Eq`

### impl `Std::I8 : Std::Format`

### impl `Std::I8 : Std::FromBytes`

### impl `Std::I8 : Std::FromString`

### impl `Std::I8 : Std::LessThan`

### impl `Std::I8 : Std::LessThanOrEq`

### impl `Std::I8 : Std::Mul`

### impl `Std::I8 : Std::Neg`

### impl `Std::I8 : Std::One`

### impl `Std::I8 : Std::Rem`

### impl `Std::I8 : Std::Sub`

### impl `Std::I8 : Std::ToBytes`

### impl `Std::I8 : Std::ToCChar`

### impl `Std::I8 : Std::ToCDouble`

### impl `Std::I8 : Std::ToCFloat`

### impl `Std::I8 : Std::ToCInt`

### impl `Std::I8 : Std::ToCLong`

### impl `Std::I8 : Std::ToCLongLong`

### impl `Std::I8 : Std::ToCShort`

### impl `Std::I8 : Std::ToCSizeT`

### impl `Std::I8 : Std::ToCUnsignedChar`

### impl `Std::I8 : Std::ToCUnsignedInt`

### impl `Std::I8 : Std::ToCUnsignedLong`

### impl `Std::I8 : Std::ToCUnsignedLongLong`

### impl `Std::I8 : Std::ToCUnsignedShort`

### impl `Std::I8 : Std::ToF32`

### impl `Std::I8 : Std::ToF64`

### impl `Std::I8 : Std::ToI128`

### impl `Std::I8 : Std::ToI16`

### impl `Std::I8 : Std::ToI32`

### impl `Std::I8 : Std::ToI64`

### impl `Std::I8 : Std::ToI8`

### impl `Std::I8 : Std::ToString`

### impl `Std::I8 : Std::ToU128`

### impl `Std::I8 : Std::ToU16`

### impl `Std::I8 : Std::ToU32`

### impl `Std::I8 : Std::ToU64`

### impl `Std::I8 : Std::ToU8`

### impl `Std::I8 : Std::Zero`

### impl `Std::IO : Std::Functor`

### impl `Std::IO : Std::Monad`

### impl `Std::IO::IOFail : Std::Functor`

### impl `Std::IO::IOFail : Std::Monad`

### impl `Std::Identity : Std::Functor`

### impl `Std::Identity : Std::Monad`

### impl `Std::Identity : Std::TextWriter`

`format` runs in `Identity`, which keeps the whole text.

### impl `[i1 : Std::Iterator, i2 : Std::Iterator, Std::Iterator::Item i1 = a, Std::Iterator::Item i2 = a] Std::Iterator::AppendIterator i1 i2 : Std::Iterator`

### impl `Std::Iterator::ArrayIterator a : Std::Iterator`

### impl `[i : Std::Iterator, Std::Iterator::Item i = a] Std::Iterator::ConsIterator i a : Std::Iterator`

### impl `Std::Iterator::CountUpIterator : Std::Iterator`

### impl `Std::Iterator::DynIterator : Std::Functor`

### impl `Std::Iterator::DynIterator : Std::Monad`

### impl `Std::Iterator::DynIterator a : Std::Add`

Concatenates two dynamic iterators.

### impl `[a : Std::Eq] Std::Iterator::DynIterator a : Std::Eq`

### impl `Std::Iterator::DynIterator a : Std::Iterator`

### impl `Std::Iterator::DynIterator a : Std::Zero`

Creates an empty dynamic iterator.

### impl `Std::Iterator::EmptyIterator a : Std::Iterator`

### impl `[it : Std::Iterator] Std::Iterator::EnumerateIterator it : Std::Iterator`

### impl `[i : Std::Iterator, Std::Iterator::Item i = a] Std::Iterator::FilterIterator i a : Std::Iterator`

### impl `[i : Std::Iterator, Std::Iterator::Item i = a] Std::Iterator::FilterMapIterator i a b : Std::Iterator`

### impl `[i2 : Std::Iterator, i1 : Std::Iterator, Std::Iterator::Item i2 = i1] Std::Iterator::FlattenIterator i2 i1 : Std::Iterator`

### impl `[i : Std::Iterator, Std::Iterator::Item i = a] Std::Iterator::IntersperseIterator i a : Std::Iterator`

### impl `[i : Std::Iterator, Std::Iterator::Item i = a] Std::Iterator::MapIterator i a b : Std::Iterator`

### impl `[i1 : Std::Iterator, i2 : Std::Iterator, Std::Iterator::Item i1 = a, Std::Iterator::Item i2 = b] Std::Iterator::ProductIterator i1 i2 a b : Std::Iterator`

### impl `Std::Iterator::RangeIterator : Std::Iterator`

### impl `Std::Iterator::RangeStepIterator : Std::Iterator`

### impl `[i : Std::Iterator, Std::Iterator::Item i = a] Std::Iterator::ReverseIterator i a : Std::Iterator`

### impl `Std::Iterator::StateIterator s a : Std::Iterator`

### impl `[i : Std::Iterator] Std::Iterator::TakeIterator i : Std::Iterator`

### impl `[i : Std::Iterator, Std::Iterator::Item i = a] Std::Iterator::TakeWhileIterator i a : Std::Iterator`

### impl `[i1 : Std::Iterator, i2 : Std::Iterator] Std::Iterator::ZipIterator i1 i2 : Std::Iterator`

### impl `Std::Option : Std::Functor`

### impl `Std::Option : Std::Monad`

### impl `[a : Std::Eq] Std::Option a : Std::Eq`

### impl `[a : Std::Format] Std::Option a : Std::Format`

Writes `some(x)` or `none()`, as `to_string` does.

### impl `[a : Std::ToString] Std::Option a : Std::ToString`

### impl `Std::Option::OptionIterator (Std::Option a) : Std::Iterator`

### impl `Std::Ptr : Std::Eq`

### impl `Std::Ptr : Std::Format`

Writes sixteen hexadecimal digits, as `to_string` does.

### impl `Std::Ptr : Std::ToString`

### impl `Std::Result e : Std::Functor`

### impl `Std::Result e : Std::Monad`

### impl `[e : Std::Eq, a : Std::Eq] Std::Result e a : Std::Eq`

### impl `[e : Std::Format, a : Std::Format] Std::Result e a : Std::Format`

Writes `ok(x)` or `err(e)`, as `to_string` does.

### impl `[e : Std::ToString, a : Std::ToString] Std::Result e a : Std::ToString`

### impl `Std::String : Std::Add`

Concatenates two strings.

### impl `Std::String : Std::Eq`

### impl `Std::String : Std::Format`

### impl `Std::String : Std::FromBytes`

Creates a string from a byte array.

The byte array must include a null terminator (`'\0'`). If not, `from_bytes` returns an error.

The length of the string is the number of bytes until the first null character.

If you have a pointer to a null-terminated byte array, use `String::unsafe_from_c_str_ptr` instead.

### impl `Std::String : Std::Indexable`

### impl `Std::String : Std::LessThan`

### impl `Std::String : Std::LessThanOrEq`

### impl `Std::String : Std::ToBytes`

Converts a string into a byte array.

The byte array ends with a null terminator (`'\0'`).

### impl `Std::String : Std::ToString`

### impl `Std::String : Std::Zero`

The empty string.

### impl `Std::String::StringBytesIterator : Std::Iterator`

### impl `Std::String::StringSplitIterator : Std::Iterator`

### impl `Std::Tuple1 : Std::Functor`

### impl `Std::Tuple2 t0 : Std::Functor`

### impl `Std::Tuple3 t0 t1 : Std::Functor`

### impl `Std::Tuple4 t0 t1 t2 : Std::Functor`

### impl `Std::Tuple5 t0 t1 t2 t3 : Std::Functor`

### impl `Std::Tuple6 t0 t1 t2 t3 t4 : Std::Functor`

### impl `Std::Tuple7 t0 t1 t2 t3 t4 t5 : Std::Functor`

### impl `Std::U128 : Std::Add`

### impl `Std::U128 : Std::Div`

### impl `Std::U128 : Std::Eq`

### impl `Std::U128 : Std::Format`

### impl `Std::U128 : Std::FromBytes`

### impl `Std::U128 : Std::FromString`

### impl `Std::U128 : Std::LessThan`

### impl `Std::U128 : Std::LessThanOrEq`

### impl `Std::U128 : Std::Mul`

### impl `Std::U128 : Std::Neg`

### impl `Std::U128 : Std::One`

### impl `Std::U128 : Std::Rem`

### impl `Std::U128 : Std::Sub`

### impl `Std::U128 : Std::ToBytes`

### impl `Std::U128 : Std::ToCChar`

### impl `Std::U128 : Std::ToCDouble`

### impl `Std::U128 : Std::ToCFloat`

### impl `Std::U128 : Std::ToCInt`

### impl `Std::U128 : Std::ToCLong`

### impl `Std::U128 : Std::ToCLongLong`

### impl `Std::U128 : Std::ToCShort`

### impl `Std::U128 : Std::ToCSizeT`

### impl `Std::U128 : Std::ToCUnsignedChar`

### impl `Std::U128 : Std::ToCUnsignedInt`

### impl `Std::U128 : Std::ToCUnsignedLong`

### impl `Std::U128 : Std::ToCUnsignedLongLong`

### impl `Std::U128 : Std::ToCUnsignedShort`

### impl `Std::U128 : Std::ToF32`

### impl `Std::U128 : Std::ToF64`

### impl `Std::U128 : Std::ToI128`

### impl `Std::U128 : Std::ToI16`

### impl `Std::U128 : Std::ToI32`

### impl `Std::U128 : Std::ToI64`

### impl `Std::U128 : Std::ToI8`

### impl `Std::U128 : Std::ToString`

### impl `Std::U128 : Std::ToU128`

### impl `Std::U128 : Std::ToU16`

### impl `Std::U128 : Std::ToU32`

### impl `Std::U128 : Std::ToU64`

### impl `Std::U128 : Std::ToU8`

### impl `Std::U128 : Std::Zero`

### impl `Std::U16 : Std::Add`

### impl `Std::U16 : Std::Div`

### impl `Std::U16 : Std::Eq`

### impl `Std::U16 : Std::Format`

### impl `Std::U16 : Std::FromBytes`

### impl `Std::U16 : Std::FromString`

### impl `Std::U16 : Std::LessThan`

### impl `Std::U16 : Std::LessThanOrEq`

### impl `Std::U16 : Std::Mul`

### impl `Std::U16 : Std::Neg`

### impl `Std::U16 : Std::One`

### impl `Std::U16 : Std::Rem`

### impl `Std::U16 : Std::Sub`

### impl `Std::U16 : Std::ToBytes`

### impl `Std::U16 : Std::ToCChar`

### impl `Std::U16 : Std::ToCDouble`

### impl `Std::U16 : Std::ToCFloat`

### impl `Std::U16 : Std::ToCInt`

### impl `Std::U16 : Std::ToCLong`

### impl `Std::U16 : Std::ToCLongLong`

### impl `Std::U16 : Std::ToCShort`

### impl `Std::U16 : Std::ToCSizeT`

### impl `Std::U16 : Std::ToCUnsignedChar`

### impl `Std::U16 : Std::ToCUnsignedInt`

### impl `Std::U16 : Std::ToCUnsignedLong`

### impl `Std::U16 : Std::ToCUnsignedLongLong`

### impl `Std::U16 : Std::ToCUnsignedShort`

### impl `Std::U16 : Std::ToF32`

### impl `Std::U16 : Std::ToF64`

### impl `Std::U16 : Std::ToI128`

### impl `Std::U16 : Std::ToI16`

### impl `Std::U16 : Std::ToI32`

### impl `Std::U16 : Std::ToI64`

### impl `Std::U16 : Std::ToI8`

### impl `Std::U16 : Std::ToString`

### impl `Std::U16 : Std::ToU128`

### impl `Std::U16 : Std::ToU16`

### impl `Std::U16 : Std::ToU32`

### impl `Std::U16 : Std::ToU64`

### impl `Std::U16 : Std::ToU8`

### impl `Std::U16 : Std::Zero`

### impl `Std::U32 : Std::Add`

### impl `Std::U32 : Std::Div`

### impl `Std::U32 : Std::Eq`

### impl `Std::U32 : Std::Format`

### impl `Std::U32 : Std::FromBytes`

### impl `Std::U32 : Std::FromString`

### impl `Std::U32 : Std::LessThan`

### impl `Std::U32 : Std::LessThanOrEq`

### impl `Std::U32 : Std::Mul`

### impl `Std::U32 : Std::Neg`

### impl `Std::U32 : Std::One`

### impl `Std::U32 : Std::Rem`

### impl `Std::U32 : Std::Sub`

### impl `Std::U32 : Std::ToBytes`

### impl `Std::U32 : Std::ToCChar`

### impl `Std::U32 : Std::ToCDouble`

### impl `Std::U32 : Std::ToCFloat`

### impl `Std::U32 : Std::ToCInt`

### impl `Std::U32 : Std::ToCLong`

### impl `Std::U32 : Std::ToCLongLong`

### impl `Std::U32 : Std::ToCShort`

### impl `Std::U32 : Std::ToCSizeT`

### impl `Std::U32 : Std::ToCUnsignedChar`

### impl `Std::U32 : Std::ToCUnsignedInt`

### impl `Std::U32 : Std::ToCUnsignedLong`

### impl `Std::U32 : Std::ToCUnsignedLongLong`

### impl `Std::U32 : Std::ToCUnsignedShort`

### impl `Std::U32 : Std::ToF32`

### impl `Std::U32 : Std::ToF64`

### impl `Std::U32 : Std::ToI128`

### impl `Std::U32 : Std::ToI16`

### impl `Std::U32 : Std::ToI32`

### impl `Std::U32 : Std::ToI64`

### impl `Std::U32 : Std::ToI8`

### impl `Std::U32 : Std::ToString`

### impl `Std::U32 : Std::ToU128`

### impl `Std::U32 : Std::ToU16`

### impl `Std::U32 : Std::ToU32`

### impl `Std::U32 : Std::ToU64`

### impl `Std::U32 : Std::ToU8`

### impl `Std::U32 : Std::Zero`

### impl `Std::U64 : Std::Add`

### impl `Std::U64 : Std::Div`

### impl `Std::U64 : Std::Eq`

### impl `Std::U64 : Std::Format`

### impl `Std::U64 : Std::FromBytes`

### impl `Std::U64 : Std::FromString`

### impl `Std::U64 : Std::LessThan`

### impl `Std::U64 : Std::LessThanOrEq`

### impl `Std::U64 : Std::Mul`

### impl `Std::U64 : Std::Neg`

### impl `Std::U64 : Std::One`

### impl `Std::U64 : Std::Rem`

### impl `Std::U64 : Std::Sub`

### impl `Std::U64 : Std::ToBytes`

### impl `Std::U64 : Std::ToCChar`

### impl `Std::U64 : Std::ToCDouble`

### impl `Std::U64 : Std::ToCFloat`

### impl `Std::U64 : Std::ToCInt`

### impl `Std::U64 : Std::ToCLong`

### impl `Std::U64 : Std::ToCLongLong`

### impl `Std::U64 : Std::ToCShort`

### impl `Std::U64 : Std::ToCSizeT`

### impl `Std::U64 : Std::ToCUnsignedChar`

### impl `Std::U64 : Std::ToCUnsignedInt`

### impl `Std::U64 : Std::ToCUnsignedLong`

### impl `Std::U64 : Std::ToCUnsignedLongLong`

### impl `Std::U64 : Std::ToCUnsignedShort`

### impl `Std::U64 : Std::ToF32`

### impl `Std::U64 : Std::ToF64`

### impl `Std::U64 : Std::ToI128`

### impl `Std::U64 : Std::ToI16`

### impl `Std::U64 : Std::ToI32`

### impl `Std::U64 : Std::ToI64`

### impl `Std::U64 : Std::ToI8`

### impl `Std::U64 : Std::ToString`

### impl `Std::U64 : Std::ToU128`

### impl `Std::U64 : Std::ToU16`

### impl `Std::U64 : Std::ToU32`

### impl `Std::U64 : Std::ToU64`

### impl `Std::U64 : Std::ToU8`

### impl `Std::U64 : Std::Zero`

### impl `Std::U8 : Std::Add`

### impl `Std::U8 : Std::Div`

### impl `Std::U8 : Std::Eq`

### impl `Std::U8 : Std::Format`

### impl `Std::U8 : Std::FromBytes`

### impl `Std::U8 : Std::FromString`

### impl `Std::U8 : Std::LessThan`

### impl `Std::U8 : Std::LessThanOrEq`

### impl `Std::U8 : Std::Mul`

### impl `Std::U8 : Std::Neg`

### impl `Std::U8 : Std::One`

### impl `Std::U8 : Std::Rem`

### impl `Std::U8 : Std::Sub`

### impl `Std::U8 : Std::ToBytes`

### impl `Std::U8 : Std::ToCChar`

### impl `Std::U8 : Std::ToCDouble`

### impl `Std::U8 : Std::ToCFloat`

### impl `Std::U8 : Std::ToCInt`

### impl `Std::U8 : Std::ToCLong`

### impl `Std::U8 : Std::ToCLongLong`

### impl `Std::U8 : Std::ToCShort`

### impl `Std::U8 : Std::ToCSizeT`

### impl `Std::U8 : Std::ToCUnsignedChar`

### impl `Std::U8 : Std::ToCUnsignedInt`

### impl `Std::U8 : Std::ToCUnsignedLong`

### impl `Std::U8 : Std::ToCUnsignedLongLong`

### impl `Std::U8 : Std::ToCUnsignedShort`

### impl `Std::U8 : Std::ToF32`

### impl `Std::U8 : Std::ToF64`

### impl `Std::U8 : Std::ToI128`

### impl `Std::U8 : Std::ToI16`

### impl `Std::U8 : Std::ToI32`

### impl `Std::U8 : Std::ToI64`

### impl `Std::U8 : Std::ToI8`

### impl `Std::U8 : Std::ToString`

### impl `Std::U8 : Std::ToU128`

### impl `Std::U8 : Std::ToU16`

### impl `Std::U8 : Std::ToU32`

### impl `Std::U8 : Std::ToU64`

### impl `Std::U8 : Std::ToU8`

### impl `Std::U8 : Std::Zero`