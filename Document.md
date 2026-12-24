# Table of contents

- [Table of contents](#table-of-contents)
- [Tutorial](#tutorial)
    - [Set up the tools](#set-up-the-tools)
        - [Fix compiler](#fix-compiler)
            - [Use pre-built binary](#use-pre-built-binary)
            - [Build from source](#build-from-source)
            - [Use Docker image](#use-docker-image)
        - [(Optional) Editor extensions](#optional-editor-extensions)
    - [Running Your First Fix Program](#running-your-first-fix-program)
    - [Modules](#modules)
    - [Global values](#global-values)
        - [Namespaces](#namespaces)
    - [Types](#types)
    - [Expressions](#expressions)
    - [Let-expressions](#let-expressions)
    - [If-expressions](#if-expressions)
    - [Function application](#function-application)
    - [Function definition](#function-definition)
    - [The `.` and `$` Operators](#the--and--operators)
    - [Patterns](#patterns)
    - [The `loop`, `continue`, and `break` Functions](#the-loop-continue-and-break-functions)
    - [Unions](#unions)
    - [Structs](#structs)
    - [Iterators](#iterators)
    - [Mutability and Reference Counting in Fix](#mutability-and-reference-counting-in-fix)
    - [A bit on IO (or monads)](#a-bit-on-io-or-monads)
- [More on language and standard library](#more-on-language-and-standard-library)
    - [Boxed and Unboxed Types](#boxed-and-unboxed-types)
        - [Functions](#functions)
        - [Tuples and unit](#tuples-and-unit)
        - [Array](#array)
        - [Structs](#structs-1)
        - [Unions](#unions-1)
    - [Booleans and literals](#booleans-and-literals)
    - [Numbers and literals](#numbers-and-literals)
    - [Strings and literals](#strings-and-literals)
    - [Arrays and literals](#arrays-and-literals)
    - [Unit and tuples](#unit-and-tuples)
    - [Structs](#structs-2)
        - [`@f : S -> F`](#f--s---f)
        - [`set_f : F -> S -> S`](#set_f--f---s---s)
        - [`mod_f : (F -> F) -> S -> S`](#mod_f--f---f---s---s)
        - [`act_f : [f : Functor] (F -> f F) -> S -> f S`](#act_f--f--functor-f---f-f---s---f-s)
    - [Unions](#unions-2)
        - [`v : V -> U`](#v--v---u)
        - [`is_v : U -> Bool`](#is_v--u---bool)
        - [`as_v : U -> V`](#as_v--u---v)
        - [`mod_v : (V -> V) -> U -> U`](#mod_v--v---v---u---u)
    - [Index Syntax](#index-syntax)
    - [Modules and import statements](#modules-and-import-statements)
    - [Namespaces and overloading](#namespaces-and-overloading)
    - [More on import statements: filtering entities](#more-on-import-statements-filtering-entities)
    - [Absolute Namespace and Imports](#absolute-namespace-and-imports)
    - [Which is better: importing whole module or only necessary entities?](#which-is-better-importing-whole-module-or-only-necessary-entities)
    - [Private names](#private-names)
    - [Recursion](#recursion)
    - [Type annotation](#type-annotation)
    - [Pattern matching](#pattern-matching)
    - [Traits](#traits)
    - [Associated types](#associated-types)
    - [Trait alias](#trait-alias)
    - [Type alias](#type-alias)
        - [Dynamic Iterators](#dynamic-iterators)
    - [Opaque Types](#opaque-types)
    - [Monads](#monads)
        - [What is monad?](#what-is-monad)
        - [Stateful Monads](#stateful-monads)
            - [Failure Monads](#failure-monads)
        - [Sequence Monads](#sequence-monads)
        - [`do` Blocks and the monadic bind operator `*`](#do-blocks-and-the-monadic-bind-operator-)
        - [When an explicit `do` block is needed](#when-an-explicit-do-block-is-needed)
        - [Chaining monadic actions with the `;;` Syntax](#chaining-monadic-actions-with-the--syntax)
        - [Fix's Iterator is not a monad](#fixs-iterator-is-not-a-monad)
    - [Foreign Function Interface (FFI)](#foreign-function-interface-ffi)
        - [Calling External Functions from Fix](#calling-external-functions-from-fix)
        - [Exporting Fix Values and Functions to External Languages](#exporting-fix-values-and-functions-to-external-languages)
            - [Types an exported function can exchange](#types-an-exported-function-can-exchange)
            - [Names an exported function can take](#names-an-exported-function-can-take)
            - [Returning more than one value](#returning-more-than-one-value)
        - [Managing External Resources in Fix](#managing-external-resources-in-fix)
        - [Managing ownership of Fix's boxed value in a foreign language](#managing-ownership-of-fixs-boxed-value-in-a-foreign-language)
        - [Accessing fields of Fix's struct value from C](#accessing-fields-of-fixs-struct-value-from-c)
        - [Accessing elements of Fix's array from C](#accessing-elements-of-fixs-array-from-c)
    - [Multithreading](#multithreading)
        - [Checking for data races](#checking-for-data-races)
    - [WebAssembly (Experimental)](#webassembly-experimental)
    - [`eval` syntax](#eval-syntax)
    - [Runtime errors](#runtime-errors)
    - [Substitute Pattern](#substitute-pattern)
    - [Operator and Syntax Precedence](#operator-and-syntax-precedence)
- [Compiler and Tool Features](#compiler-and-tool-features)
    - [Passing Arguments to Programs](#passing-arguments-to-programs)
    - [Project file](#project-file)
        - [About Duplicated Build Settings](#about-duplicated-build-settings)
    - [Managing dependencies](#managing-dependencies)
        - [Pinning to a specific commit or tag](#pinning-to-a-specific-commit-or-tag)
        - [Test dependencies](#test-dependencies)
        - [Lock files](#lock-files)
    - [Configuration file](#configuration-file)
    - [Registry file](#registry-file)
    - [Deprecation](#deprecation)
    - [Tests](#tests)
        - [Declaring tests with `TEST` (Experimental)](#declaring-tests-with-test-experimental)
        - [Fix examples in comments (Experimental)](#fix-examples-in-comments-experimental)
    - [Generating documentation](#generating-documentation)
    - [REPL (Experimental)](#repl-experimental)
    - [Language Server Protocol](#language-server-protocol)
        - [Specifying parameter list in the documentation comment as a hint to the language server](#specifying-parameter-list-in-the-documentation-comment-as-a-hint-to-the-language-server)
    - [Debugging Fix program](#debugging-fix-program)
    - [Environment Variables](#environment-variables)
        - [FIX\_MAX\_OPT\_LEVEL](#fix_max_opt_level)
- [Other documents](#other-documents)

# Tutorial

## Set up the tools

### Fix compiler

Currently, Fix compiler is supported on macOS / Linux / Windows (via WSL). You can prepare the compiler one of the following ways.

#### Use pre-built binary

Run the following command to install `fix` to `~/.local/bin`:

```sh
curl --proto '=https' --tlsv1.2 -sSf https://raw.githubusercontent.com/tttmmmyyyy/fixlang/main/install.sh | sh
```

Alternatively, you can download a binary directly from [Releases](https://github.com/tttmmmyyyy/fixlang/releases/), rename it to `fix`, and place it somewhere on your `PATH`.

#### Build from source

Fix compiler is written in Rust and requires LLVM 22.1.x. The `fix` command will be installed to `~/.cargo/bin`.

##### Linux (Ubuntu)

**Prerequisites**: Install [Rust/Cargo](https://www.rust-lang.org/tools/install).

**Install**:

```sh
LLVM_URL="https://github.com/llvm/llvm-project/releases/download/llvmorg-22.1.8/LLVM-22.1.8-Linux-X64.tar.xz"
mkdir -p llvm
wget -q "$LLVM_URL" -O llvm.tar.xz
tar -xf llvm.tar.xz -C llvm --strip-components=1
export LLVM_SYS_221_PREFIX="$PWD/llvm"
git clone https://github.com/tttmmmyyyy/fixlang.git && cd fixlang
cargo install --locked --path .
```

##### macOS

**Prerequisites**:

- Install [Homebrew](https://brew.sh).
- Install [Rust/Cargo](https://www.rust-lang.org/tools/install).

**Install**:

```sh
brew install llvm@22 openssl
export LLVM_SYS_221_PREFIX=$(brew --prefix llvm@22)
export OPENSSL_DIR=$(brew --prefix openssl)
git clone https://github.com/tttmmmyyyy/fixlang.git && cd fixlang
cargo install --locked --path .
```

#### Use Docker image

Thanks to [pt9999](https://github.com/pt9999), [docker image](https://hub.docker.com/r/pt9999/fixlang) is available! 

### (Optional) Editor extensions

If you are using VSCode, install the [Fix extension](https://marketplace.visualstudio.com/items?itemName=tttmmmyyyy.fixlang-language-client).

If you are using Zed, install the [Fix extension](https://github.com/tttmmmyyyy/zed-fixlang-support).

If you are using Neovim (0.11 or later), thanks to [ButterPeanuts](https://github.com/ButterPeanuts), the plugin [fix.nvim](https://github.com/ButterPeanuts/fix.nvim) is available.

## Running Your First Fix Program

Below is a Fix program that calculates the first 30 numbers of the Fibonacci sequence.

```fix
module Main;

calc_fib : I64 -> Array I64;
calc_fib = |n| (
    let arr = Array::fill(n, 0);
    let arr = arr.set(0, 1);
    let arr = arr.set(1, 1);
    let arr = loop((2, arr), |(idx, arr)|
        if idx == arr.@size {
            break $ arr
        } else {
            let x = arr.@(idx-1);
            let y = arr.@(idx-2);
            let arr = arr.set(idx, x+y);
            continue $ (idx+1, arr)
        }
    );
    arr
);

main : IO ();
main = (
    let fib = calc_fib(30);
    println("The first 30 numbers of Fibonacci sequence are: ");;
    println $ fib.to_iter.map(to_string).join(", ")
);
```

To run this program, first create a working directory for your Fix project. In that directory, run `fix init` to create the Fix project templates (`"fixproj.toml"`, `"main.fix"`, and `"test.fix"`). Next, copy the source code above into the `"main.fix"` file.

The project file `"fixproj.toml"` tells the Fix compiler about your project's configuration and how to build it. The default project file created by `fix init` includes the following, so the `"main.fix"` source file is recognized as a build target:

```toml
[build]
files = ["main.fix"]
```

Running `fix run` in your working directory will compile and execute the program. The following output should be displayed on standard output:

```
The first 30 numbers of Fibonacci sequence are: 
1, 1, 2, 3, 5, 8, 13, 21, 34, 55, 89, 144, 233, 377, 610, 987, 1597, 2584, 4181, 6765, 10946, 17711, 28657, 46368, 75025, 121393, 196418, 317811, 514229, 832040
```

Alternatively, you can run `fix build` to have the compiler generate an executable binary (`"a.out"`), which you can then run with `./a.out`.

This is the basic usage of the Fix compiler. For more details, refer to the [Compiler and Tool Features](#compiler-and-tool-features) section.

Below, we'll explain the syntax and meaning of the sample program above.

## Modules

The first line of "main.fix" is a module definition.

```
module Main;
```

In Fix, values, functions, types, and traits defined in a source file are grouped into a single **module**. Each source file must specify the name of the module it defines using `module {module_name};`.

When a Fix program is executed, the `main` function defined in the `Main` module is called.

Module names must begin with a capital letter, optionally preceded by `_` (see [Private names](#private-names)). Additionally, you can use a string of these names concatenated with a period (e.g., `Main.Model.Impl`) as a module name, which is useful for representing a hierarchical module structure.

## Global values

The following parts are definitions of two global values `calc_fib` and `main`.

```fix
calc_fib : I64 -> Array I64;
calc_fib = {expression A};

main : IO ();
main = {expression B};
```

These lines means that:

- `calc_fib` global value has type `I64 -> Array I64` and its value is defined by `{expression A}`.
- `main` global value has type `IO ()` and its value is defined by `{expression B}`.

In Fix, you have to specify the type of a global value explicitly. 

NOTE: Since version 1.1.0 of Fix, the above can be written more concisely as follows.

```fix
calc_fib : I64 -> Array I64 = {expression A};
```

### Namespaces

In `Array::fill`, `Array` is a namespace. A namespace is like an address for a name, used to distinguish between two values (or types, traits, or anything defined globally) that have the same name.

In many cases, the namespace can be omitted. In fact, with the current version of the standard library, you can write `fill(n, 0)` instead of `Array::fill(n, 0)`. This is because the compiler can infer from the context that the value written as `fill` refers to `Array::fill`.

Actually, the "full name" of `fill` is `Std::Array::fill`, not just `Array::fill`. `Std` is the module for the standard library. Modules are used as top-level namespaces. `Std::Array::fill` means that the function `fill` is defined in the namespace `Array`, which is inside the module `Std`.

Even though you can simply write `fill(n, 0)`, the sample program uses `Array::fill(n, 0)` for the following reasons:

- `Array::fill(n, 0)` is considered more readable than `fill(n, 0)` because it expresses that this `fill` function creates an `Array` type.
- In the future, a function named `fill` might be added to a different namespace besides `Array`. In this case, the name `fill` would become ambiguous, and the sample program might fail to compile.

Similarly, the "full name" of the `calc_fib` function is `Main::calc_fib`.

## Types

Each value in Fix has a type. Using the terminology of mathematics, a type can be considered as a set, and a value in Fix is an element of that set.

The followings are examples of types:

- `I64`: the type of 64-bit signed integers.
- `Bool`: the type of boolean values (i.e., `true` and `false`).
- `Array a`: the type of arrays whose elements have type `a`. `Array` is called a type constructor, because it generates types `Array I64` or `Array Bool` when applied to a type. `a` is called a type parameter.
- `String`: the type of strings.
- `I64 -> Array I64`: the type of functions that takes an integer and returns an array of integers.
- `()`: the unit type. This type has a single value which is also written as `()`. 
- `(a, b)`: the type of pairs of values of `a` and `b`, where `a` and `b` are type parameters.
- `IO a`: the type whose value corresponds to an I/O action such as printing a string, opening a file and reading its content, etc. The type variable `a` is for the type of values returned by the I/O action. For example, if an I/O action reads the standard input as a `String` (and if we assume it never fails), it should have type `IO String`.
- `IO ()`: the type of I/O actions which returns no value. It is the type of `main` function of Fix program.
- `I64 -> Bool -> Array Bool`: this is equivalent to `I64 -> (Bool -> Array Bool)`, that is, the type of functions that receives an integer and returns a function that converts a boolean value into a boolean array. As an example, a function that produces a boolean array from its length and initial value has this type. In Fix, there is no concept of "two-variable functions". The type of something like "two-variable functions" can be represented as `a -> b -> c` or `(a, b) -> c`.

In Fix, the name of a specific type (such as `I64` or `Bool`) or a type constructor (such as `Array`) must start with a capital letter, optionally preceded by `_` (see [Private names](#private-names)).
A type that starts with a lowercase letter is interpreted as a type parameter. 
Each type parameter will be instanciated to a specific type when the program is compiled.

## Expressions

Expression is a sentence which describes a value. The followings are examples of expressions:

- `42`: a literal expression which means the number 42 represented as a signed 64-bit integer.
- `false`, `true`: literal expressions which means boolean value (represented as a 8-bit integer `0` and `1` internally).
- `[1, 2, 3]`: a literal expression which means an integer array with elements `1`, `2` and `3`.
- `"Hello World!"`: a string literal.
- `()`: the unit literal, whose type is also written as `()` and called "the unit type".
- `(1, true)`: a tuple literal, which produces a value of the type `(I64, Bool)`.
- `3 + 5`: an expression which means "the integer obtained by adding `3` and `5`".
- `let x = 3 + 5 in x * x`: an expression which means "Compute `3 + 5` and call the result `x`. Then compute `x * x`."
- `if c { x + y } else { x - y }`: an expression which means "If a boolean value `c` is `true`, then the value of this expression is `x + y`. Otherwise, the value of this expression is `x - y`".
- `f(x)`: an expression which means "the value obtained by applying a function `f` to the value `x`".
- `|x| x + 3`: an expression which means "the function which converts `x` to `x + 3`".

## Let-expressions

To define a local name by a value, use `let`-expression. The syntax is `let {name} = {expression_0} in {expression_1}` or `let {name} = {expression_0}; {expression_1}`.

This `in` and `;` are synonymous. Use the one you prefer.

If you want to put `{epxression_0}` and `{expression_1}` in other lines, it is better to use semicolon:

```
let x = 3;
let y = 5;
x + y
```

If `{expression_0}` ranges several lines, it is preferred to indent `{expression_0}` with parenthes. For example, the following expression:

```
let sixty_four = (
    let n = 3 + 5;
    n * n
);
sixty_four + sixty_four
```

which is evaluated to `128`, can also be written as 

```
let sixty_four = 
let n = 3 + 5;
n * n;
sixty_four + sixty_four
```

because the indent and parenthes are not mandatory, but the latter is less readable and not recommended.

Fix's `let`-expression doesn't allow recursive definition. For example, a program

```
use_rec_defn : I64;
use_rec_defn = let x = x + 3 in x * x;
```

cannot be compiled. A program

```
use_rec_defn : I64;
use_rec_defn = (
    let x = 5;
    let x = x + 3;
    x * x
);
```

will be compiled, but the name `x` in the right hand side of `let x = x + 3` is treated as the name `x` defined in the previous line (i.e., its value is `5`), not as the new one.

This means that you cannot define a local recursive function by let-expression naively. To do this, use `fix` built-in function.

## If-expressions

The syntax of `if` is the following: `if cond { expr_0 } (else|;) { expr_1 }` where curly braces around `expr_1` is optional.
The type of `cond` has to be `Bool`, and types of `expr_0` and `expr_1` must coincide.

For usual case, use `if cond { expr_0 } else { expr_1 }`:
```
if cond { 
    "cond is true!"
} else {
    "cond is false!"
}
```

To write "early return" pattern, it is useful to omit curly braces around `{expr_1}`:
```
if cache_is_available { "the cached value" };
"a long program which calculates a value, store it into cache, and returns the value."
```

## Function application

To apply a function `f` to a value `x`, write `f(x)`.

```
neg(3) // -3 -- `neg` is a built-in function that takes a I64 value and returns negative of it.
```

As I wrote before, there is no type of "two-variable functions" or "three-variable functions" in Fix. Instead, treat the value of type `a -> b -> c` (which is equal to `a -> (b -> c)`) as a thing like "two-variable function that takes a value of `a` and a value of `b`".

Let's consider a "two-variable function" `multiply : I64 -> I64 -> I64` that multiplies two integers. Then `multiply(3) : I64 -> I64` is a function that multiplies 3 to the given integer. So `multiply(3)(5)` results in 15. Now, the last expression can be written as `multiply(3, 5)`, because we have a syntax sugar that `f(x, y)` is equivalent to `f(x)(y)`. 

In the program of Fibonacci sequence, the expression `Array::fill(n, 0)` is an example of calling two-variable function `Array::fill` on two values `n` and `0`.

As a special syntax, writing `f()` implies `f(())`, i.e., application of function `f` to the unit value `()`.

## Function definition

You can make a function value (which is similar to things called "lambda" or "closure" in other languages) by `|{arg}| {body}`. To define a two-variable function, you can simply write `|{arg0}, {arg1}| {body}` which is a syntax sugar of `|{arg0}| |{arg1}| {body}`.

Functions in fix can "capture" a value defined outside the function definition. As an example, consider the following program.

```
fifteen : I64;
fifteen = (
    let x = 3;
    let add_x = |n| n + x;
    add_x(4) + add_x(5) // (4 + 3) + (5 + 3) = 15
);
```

In the expression `|n| n + x`, `n` is the argument of the function and `x` refers to the name defined in the previous line. The function `add_x` memorises the value `3` and uses it when called.

Since all values (including functions) in Fix are immutable, the behavior of the function `add_x` will never change after you have defined it. For example, 

```
fifteen : I64;
fifteen = (
    let x = 3;
    let add_x = |n| n + x;
    let x = 0;
    add_x(4) + add_x(5) // (4 + 3) + (5 + 3) = 15
);
```

still evaluates to 15, because `add_x` is not affected by the change of the value that the name `x` refers to.

If the `{body}` part of your function ranges multiple lines, it is preferred to indent `{body}` with parenthes. For example, the program

```
calc_fib = |n| (
    let arr = Array::fill(n, 0);
    let arr = arr.set(0, 1);
    let arr = arr.set(1, 1);
    let arr = loop((2, arr), |(idx, arr)|
        if idx == arr.@size {
            break $ arr
        } else {
            let x = arr.@(idx-1);
            let y = arr.@(idx-2);
            let arr = arr.set(idx, x+y);
            continue $ (idx+1, arr)
        }
    );
    arr
);
```

and the program

```
calc_fib = |n| 
let arr = Array::fill(n, 0);
let arr = arr.set(0, 1);
let arr = arr.set(1, 1);
let arr = loop((2, arr), |(idx, arr)|
    if idx == arr.@size {
        break $ arr
    } else {
        let x = arr.@(idx-1);
        let y = arr.@(idx-2);
        let arr = arr.set(idx, x+y);
        continue $ (idx+1, arr)
    }
);
arr;
```

has the same meaning, but the former is more readable and recommended.

## The `.` and `$` Operators

The `.` operator is another way to apply a function to a value. It is defined as `x.f == f(x)`.

The precedence of the `.` operator is lower than that of function application using parentheses. Therefore, if a function `method` has the type `Param -> Obj -> Result`, `obj.method(arg)` is interpreted as `obj.(method(arg)) == method(arg)(obj) == method(arg, obj)`, not `(obj.method)(arg)`.

In the Fibonacci program, here are examples of the `.` operator's usage:

* `arr.@size`: `@size` is a function of type `Array a -> I64` that returns the length of an array. You should not write `arr.@size()` like in other languages. Simply writing `arr.@size` has the same meaning as `@size(arr)`.
* `arr.set(0, 1)`: `set` is a function of type `I64 -> a -> Array a -> Array a` that updates an array's element with a specified value.
* `arr.@(idx-1)`: `@` is a function of type `I64 -> Array a -> a` that returns the element at a specified index.

A function of type `Param0 -> ... -> ParamN -> Obj -> Result` is sometimes called a "method" of type `Obj` that takes N+1 parameters and returns a value of type `Result`. A method can be called by writing `obj.method(arg0, ..., argN)` like in OOP languages.

Another way to apply a function is the `$` operator: `f $x = f(x)`. This operator is right-associative: `f$ g $ x = f(g(x))`.

The `$` operator is useful for reducing parentheses. In the Fibonacci program, here are examples of its usage:

* `continue $ (idx+1, arr)`: This applies the `continue` function to the tuple value `(idx+1, arr)`. In Fix, `continue` and `break` are regular functions, not keywords. Therefore, this expression could also be written as `continue((idx+1, arr))` or `(idx+1, arr).continue`. [The `loop`, `continue`, and `break` Functions](#the-loop-continue-and-break-functions) explains the `continue` and `break` functions in detail.
* `println $ fib.to_iter.map(to_string).join(", ")`: This applies the `println` function to the string expression `fib.to_iter.map(to_string).join(", ")`. Since the `println` function has the type `String -> IO ()`, applying it to a string produces a value of type `IO ()`. This expression could also be written as `println(fib.to_iter.map(to_string).join(", "))`, but using the `$` operator can reduce parentheses around long string expressions.

The precedence of the three function application methods is `f(x)` > `x.f` > `f $x`. For this reason, you cannot write `obj.method$ arg`. This would be equivalent to `method(obj) $arg == method(obj, arg)`, which tries to call the method with two arguments in the wrong order. On the other hand, you can write `method(arg)$ obj`, which reads as "apply `method` to `arg` to get a function of type `Obj -> Result`, and then apply that to `obj`."

## Patterns

In Fix, you can use pattern matching for structs and tuples in `let` expressions, `match` expressions, and function expressions.

For example, let's define a function `swap` that takes a value of the tuple type `(I64, Bool)` and returns a value of type `(Bool, I64)`. Without using patterns, you could write it like this, using the built-in functions `@0 : (a, b) -> a` and `@1 : (a, b) -> b` to extract elements from the tuple:

```
swap : (I64, Bool) -> (Bool, I64);
swap = |tuple| (
    let fst = tuple.@0;
    let snd = tuple.@1;
    (snd, fst)
);
```

By using a pattern in a `let` expression, the program can be written as follows:

```
swap : (I64, Bool) -> (Bool, I64);
swap = |tuple| (
    let (fst, snd) = tuple;
    (snd, fst)
);
```

Alternatively, you can use a pattern in the function expression to write it like this:

```
swap : (I64, Bool) -> (Bool, I64);
swap = |(fst, snd)| (snd, fst);
```

Note: Do not confuse `|(x, y)| ...` with `|x, y| ...`. The former defines a function that accepts a single tuple, while the latter defines a function that accepts two separate arguments.

The pattern `_` (a single underscore) is a wildcard: it matches any value and discards it. Unlike an ordinary variable pattern, `_` introduces no binding, so it can appear more than once in a single pattern and the matched value cannot be referred to afterwards. For example, to keep only the middle element of a triple, write `let (_, y, _) = triple;`.

## The `loop`, `continue`, and `break` Functions

The built-in `loop` function is used to implement loops in Fix. To continue or break a loop, you use the `continue` and `break` functions.

The types of `loop`, `continue`, and `break` are as follows:

  - `loop : s -> (s -> LoopState s b) -> b`
  - `continue : s -> LoopState s b`
  - `break : b -> LoopState s b`

The `loop` function takes two arguments: an initial state `s0` for the loop and a loop body function `body`. The `loop` function first calls `body` with `s0`. If `body` returns a `break(r)` value, the `loop` function terminates and returns `r` as the result. If `body` returns a `continue(s)` value, the `loop` function calls `body` again with `s`.

In the Fibonacci program, the `loop` function is used in the following expression:

```
loop((2, arr), |(idx, arr)|
    if idx == arr.@size {
        break $ arr
    } else {
        let x = arr.@(idx-1);
        let y = arr.@(idx-2);
        let arr = arr.set(idx, x+y);
        continue $ (idx+1, arr)
    }
);
```

The initial state of this loop is `(2, arr)`. The loop body accepts a state of tuple type `(idx, arr)`. Here, `idx` is the index of the array to be updated next, and `arr` is the array of Fibonacci numbers where indices from `0` to `idx-1` have already been computed.

If `idx` reaches `arr.@size`, the loop terminates by returning `break $arr`. Otherwise, it computes the Fibonacci number at index `idx`, stores it in `arr`, and then returns `continue$ (idx+1, arr)` to continue the loop.

## Unions

Then what is the type `LoopState s b`? It is defined as an union with two type parameters `s` and `b`. It can be defined as follows:

```
type LoopState s b = union { continue : s, break : b };
```

The above definition indicates that a `LoopState s b` value contains either of a value of type `s` or a value of type `b`. If you write the set of values of a type as `|type|`, then `|LoopState s b| = |s| ⨆ |b|`, where the symbol `⨆` represents the disjoint union of sets.

A union can have at most 256 variants. A definition of more variants is rejected with an error.

For each union type, some basic methods are automatically defined. For example, for `LoopState` as above, the following functions are defined in the namespace `LoopState`.

- `continue : s -> LoopState s b`: converts a value of type `s` into a `LoopState` value.
- `break : b -> LoopState s b`: converts a value of type `b` into a `LoopState` value.
- `is_continue : LoopState s b -> Bool`: checks if the `LoopState` value was created by `continue`.
- `is_break : LoopState s b -> Bool`: checks if the `LoopState` value was created by `break`.
- `as_continue : LoopState s b -> s`: extracts a value of type `s` from a `LoopState` value if it is created by `continue`. If not, this function aborts the program.
- `as_break : LoopState s b -> b`: extracts a value of type `b` from a `LoopState` value if it is created by `break`. If not, this function aborts the program.

Another example of union is `Option` which is used to represent a value "which may not contain a value". It is defined as follows: 

```
type Option a = union { none : (), some : a };
```

Note that, if you want to create a none value of `Option`, you need to write `none()`, because `none` is a function of type `() -> Option a`. (Remember that the syntax sugar `f() == f(())`.)

## Structs

Although it does not appear in the example Fibonacci program, here I explain how to define your own struct.

For example, you can define a struct called `Product` with two fields `price`  of type `I64` and `sold` of type `Bool` as follows.

```
type Product = struct { price: I64, sold: Bool };
```

You can construct a struct value by the syntax `{struct_name} { {field_name}: {field_value} } `:

```
let product = Product { price: 100, sold: false };
```

A field can be written by its name alone when its value is the value of that name. `Product { price, sold: false }` means `Product { price: price, sold: false }`.

As in the case of unions, there are methods that are automatically defined for structs. For `Product` as above, the following methods are defined in the namespace `Product`.

- `@price : Product -> I64` and `@sold : Product -> Bool`
    - Extracts the value of a field from a `Product` value.
- `set_price : I64 -> Product -> Product` and `set_sold : Bool -> Product -> Product`
    - Modify a `Product` value by setting a field.
- `mod_price : (I64 -> I64) -> Product -> Product` and `mod_sold : (Bool -> Bool) -> Product -> Product`
    - Modify a `Product` value by a function acting on a field.

I already explained that we can use patterns to destructure tuples. You can also use patterns to destructure a struct value. For example, you can define a function `get_price` that behaves the same as the field accessor function `@price : Product -> I64` as follows:

```
get_price : Product -> I64;
get_price = |product| (
    let Product { price: price, sold: sold } = product;
    price
);
```

or 

```
get_price : Product -> I64;
get_price = |Product { price: price, sold: sold }| price;
```

A field in a struct pattern can also be written by its name alone, which binds a variable of the same name: `Product { price, sold }` means `Product { price: price, sold: sold }`. So `get_price` can also be written as follows:

```
get_price : Product -> I64;
get_price = |Product { price, sold }| price;
```

A struct pattern names every field of the struct. To leave some fields out, write `_` after the fields you name:

```
get_price : Product -> I64;
get_price = |Product { price, _ }| price;
```

A pattern that leaves out fields without writing `_` is accepted with a warning. A future version of Fix will report such a pattern as an error.

## Iterators

Now I explain about the expression `fib.to_iter.map(to_string).join(", ")`, where `fib : Array I64` is the array of Fibonacci sequence. This expression 
- converts a Fibonacci array into an iterator of integers, 
- apply `to_string : I64 -> String` to each element to obtain the iterator of strings, and
- concatenates these strings separated by `", "`,
- results in a string "1, 1, 2, 3, 5, 8, 13, 21, 34, 55, 89, 144, 233, 377, 610, 987, 1597, 2584, 4181, 6765, 10946, 17711, 28657, 46368, 75025, 121393, 196418, 317811, 514229, 832040".

An iterator is a concept of a sequence of elements that can be iterated similar to arrays or singly linked lists.
More precisely, an iterator is a type whose data is "the current state" and has a method `advance` which returns the next element and the next state.

Since it does not store all data in memory at once like arrays or singly linked lists, iterators can use memory efficiently.
Also, it can represent an infinite sequence of data.

In Fix, an iterator is defined as the following trait.

```
// The trait of iterators.
// 
// Iterator is a concept of a sequence of elements that can be iterated.
// More precisely, an iterator is a type whose data is "the current state" and has a method `advance` which returns the next element and the next state.
trait iter : Iterator {
    type Item iter;
    advance : iter -> Option (iter, Item iter);
}
```

A trait is a concept that represents the properties that a type should satisfy.
The above definition indicates that a type `iter` should have a type `Item iter` and a state transition function `advance` to be an `Iterator`.

Let's see a simple example of an iterator.
An iterator that counts up from a number is created by the following function.

```
// Create an iterator that counts up from a number.
// 
// `count_up(start)` generates an infinite sequence of numbers starting from `start`.
count_up : I64 -> CountUpIterator;
count_up = |start| CountUpIterator { next: start };
```

Here is the definition of `CountUpIterator` and the implementation of `Iterator` trait.

```
type CountUpIterator = unbox struct { next : I64 };

impl CountUpIterator : Iterator {
    type Item CountUpIterator = I64;
    advance = |CountUpIterator { next : next }| some((CountUpIterator { next: next + 1 }, next));
}
```

In the expression `fib.to_iter.map(to_string).join(", ")` of the example program, first, the array is converted to an iterator by the `to_iter` function.
The type of the `to_iter` function is as follows.

```
// Converts an array to an iterator.
to_iter : Array a -> ArrayIterator a;
```

`ArrayIterator` is a type that holds an array and the current index as data, and an implementation of `ArrayIterator a : Iterator` is given in the standard library.

`map` is a function that applies a function to each element of an iterator and generates a new iterator.

```
// Map a function over an iterator.
// 
// `iter.map(f)` returns an iterator that applies `f` to each element of `iter`.
map : [i : Iterator, Item i = a] (a -> b) -> i -> MapIterator i a b;
```

`to_string` is a function that converts an integer to a string, and by `map(to_string)`, the iterator of integers is converted to the iterator of strings.

`join` is a function that takes an iterator of strings and a separator, and joins the strings.

```
// Joins (an iterator of) strings by a separator.
join : [ss : Iterator, Item ss = String] String -> ss -> String;
```

I hope you can understand the behavior of `fib.to_iter.map(to_string).join(", ")` now.

In the example program, I introduced the `loop` function to realize loops, but sometimes it is more concise to create an iterator of the range to loop over and use a function to loop along the iterator.

A representative example of a function that loops along an iterator is `fold`.

```
// Fold the elements of an iterator from left to right.
//
// Conceptually, `[a0, a1, a2, ...].fold(s, op) = s.op(a0).op(a1).op(a2)...`.
fold : [iter : Iterator, Item iter = a] s -> (a -> s -> s) -> iter -> s;
```

The `fold` function creates state update functions `op(a0)`, `op(a1)`, ... from the elements of the iterator, and applies these state update functions in order to calculate the final state.

By using `fold`, the `calc_fib` function in the example program can be written as follows.

```
calc_fib : I64 -> Array I64;
calc_fib = |n| (
    let arr = Array::fill(n, 0);
    let arr = arr.set(0, 1);
    let arr = arr.set(1, 1);
    let arr = Iterator::range(2, n).fold(arr, |idx, arr|
        let x = arr.@(idx-1);
        let y = arr.@(idx-2);
        arr.set(idx, x+y)
    );
    arr
);
```

Note that `fold` cannot break in the middle of the loop. If you need to break in the middle, use the `loop_iter` function.

```
// Loop over the elements of an iterator.
// 
// This function is similar to `fold` but a more general version of it. It allows the user to break out of the loop at any point.
loop_iter : [iter : Iterator, Item iter = a] s -> (a -> s -> LoopState s s) -> iter -> s;
```

## Mutability and Reference Counting in Fix

Remember that Fix expressions are just strings describing values. They are essentially the same as a mathematical expression like "1 + cos(pi/5)^2". The concept of "changing a variable's value," which is widely used in conventional languages, does not exist. All values in Fix are **immutable**.

For example, consider the following code:

```
main = (
    let arr0 = Array::fill(100, 1);
    let arr1 = arr0.set(0, 2);
    println("arr0.@(0): " + arr0.@(0).to_string + ".")
);
```

The code above will print `arr0.@(0): 1.`, not `2`. This is because `arr0.set(0, 2)` is an expression that represents "another array with the 0th element of `arr0` changed to `2`," not a command to "update the 0th element of `arr0` to `2`."

To achieve this behavior, the `set` function in the program above must create a copy of `arr0`, update its 0th element to `2`, and then return the new array.

Now, let's consider the implementation of `calc_fib`:

```
calc_fib : I64 -> Array I64;
calc_fib = |n| (
    let arr = Array::fill(n, 0);
    let arr = arr.set(0, 1);
    let arr = arr.set(1, 1);
    let arr = loop((2, arr), |(idx, arr)|
        if idx == arr.@size {
            break $ arr
        } else {
            let x = arr.@(idx-1);
            let y = arr.@(idx-2);
            let arr = arr.set(idx, x+y);
            continue $ (idx+1, arr)
        }
    );
    arr
);
```

The optimal time complexity for calculating an N-length Fibonacci sequence is O(N). However, if Fix were to copy the array in `let arr = arr.set(idx, x+y);` within the loop, each loop step would take O(N) time, and the total time complexity would become O(N^2).

In reality, the `set` in the program above does not copy the array, and `calc_fib` runs in the expected O(N) time. This is because `set` performs an optimization: it skips the copy and modifies the given array in place, but only if the given array will not be used again.

Consider the following program:

```
main = (
    let arr0 = Array::fill(100, 1);
    let arr1 = arr0.set(0, 2);
    println("arr1.@(0): " + arr1.@(0).to_string + ".")
);
```

(Note that `println` prints the 0th element of `arr1`, not `arr0`.) In this program, the call to `set` is the last use of `arr0`. In such a case, `set` updates the given array in place without copying it. This does not compromise Fix's immutability because the modification of `arr0` is never observed.

Let's return to the `calc_fib` function. In the line `let arr = arr.set(idx, x+y);`, the name `arr` is redefined and set to point to the new array returned by the `set` function. This ensures that the old array passed to the `set` function is never referenced after this line. Therefore, it is clear that the `set` function does not need to copy the given array, and in practice, no copy is made.

To summarize:

- Since Fix values are immutable, the `set : I64 -> a -> Array a -> Array a` function can fundamentally be interpreted as returning a new array.
- However, if the array is not used later, the copy is omitted, and the given array is updated in place.

Fix determines whether a value may be used later by its **reference count**. Fix assigns a reference counter to all boxed values (values that are always allocated on the heap and referenced by a pointer from a name or a struct field). Fix uses the reference counter to track the number of references to a boxed value. When the reference counter is 1, the value is called "unique"; otherwise, it is called "shared." For convenience, an unboxed value is always considered unique. An `Array` value is itself unboxed, but its elements are held in a reference-counted heap buffer; for an array, "unique" and "shared" refer to that element buffer.

Using these terms, the `set` function modifies the array directly if it is unique but copies it before modifying it if it is shared.

When implementing algorithms like dynamic programming that depend on modifying an array in O(1) time, it is critical to pass a unique array to `set`. So, how can you guarantee that the array passed to `set` is unique? As we saw, when `arr.set(idx, v)` is the last use of `arr`, `arr` is unique at the call to `set` (\*). Specifically, by writing `let arr = arr.set(idx, v);`, you guarantee that `set` receives a unique array, because the new, updated array shadows the old array's name, so the old array is never used after the call to `set`.

(\*): An exception is when `arr` is referenced by multiple threads.

## A bit on IO (or monads)

Let's see the last few lines of the sample code.

```
main : IO ();
main = (
    let fib = calc_fib(30);
    println("The first 30 numbers of Fibonacci sequence are: ");;
    println $ fib.to_iter.map(to_string).join(", ")
);
```

`println : String -> IO ()` is a function that takes a string and produces an IO action that prints the string to the screen. 
In this code, two IO actions created by two `println` are combined by double-semicolon syntax (`;;`) to create a larger IO action that prints two lines to the screen.

How to combine IO actions and more generally, how to combine monads to create more complex monads are explained in [Monads](#monads).

# More on language and standard library

## Boxed and Unboxed Types

Fix types are divided into **boxed** and **unboxed** types, which are similar to what other languages call "reference types" and "value types."

* **Boxed** type values are allocated on the heap. A local variable or a field in a struct/union with a boxed type is compiled as a pointer to the value.
* **Unboxed** type values are directly embedded in stack memory, structs, or unions.

A type's size therefore follows its unboxed fields, and following them has to end somewhere. A type whose unboxed fields reach the type itself again has no size, and a program using one is rejected. Make one of the types along the way boxed: the field holding it becomes a pointer, and the size is settled.

```
type Tree = unbox union { leaf : (), node : (Tree, Tree) };  // rejected: no size
type Tree = box union { leaf : (), node : (Tree, Tree) };    // fine
```

A type that leads to itself at a larger type argument is rejected as well, whether or not a pointer lies on the way: the compiler lays out one object per type, and this asks it for endlessly many. Give the recursive occurrence the same type arguments the declaration takes.

```
type P a = unbox struct { x : P (a, a) };  // rejected: `P I64` leads to `P (I64, I64)`
type P a =   box struct { x : P (a, a) };  // rejected for the same reason
type P a =   box struct { x : P a };       // fine
```

In general, it's recommended that types containing a large amount of data be **boxed** to reduce copying costs. On the other hand, types with little data (e.g., `I64`) can be **unboxed** to eliminate the overhead of incrementing and decrementing reference counters and to improve memory locality.

### Functions

Functions are unboxed, but captured values are stored to an unnamed boxed struct.

### Tuples and unit

Tuple types are unboxed, because tuple is intended to have only a few fields. If you want to use many fields, you should define a new struct.
Tuples are special forms of structs whose field names are `0`, `1`, `2`, etc. 

Since the unit type is a tuple type of length 0, the unit type is also unboxed.

### Array

`Std::Array` is an unboxed type. Its value holds the size, the capacity, and a pointer to a separate heap buffer that stores the elements, so its embedded representation is `{Ptr, I64, I64}`. That element buffer is reference-counted, which is what lets an array behave like a value while still avoiding copies: an array is mutated in place while its element buffer is uniquely referenced, and copied only when the buffer is shared.

### Structs

Structs are unboxed by default. To define boxed struct type, write `box` specifier before `struct`.

Example:
```
type Product = box struct { price: I64, sold: Bool };
```

### Unions

Unions are unboxed by default. To define boxed union type, write `box` specifier before `union`.

```
type Weight = box union { pound: I64, kilograms: I64 };
```

## Booleans and literals

The type for booleans is `Bool`, and literals for booleans are `true` and `false`.

## Numbers and literals

Types for numbers are `I8`, `I16`, `I32`, `I64`, `I128` (signed integers), `U8`, `U16`, `U32`, `U64`, `U128` (unsigned integers) and `F32`, `F64` (floating point values).

A number literal is interpreted as a floating point literal if it contains a decimal point, and as an integer literal otherwise.
For example, `42` is an `I64` type number literal, and `3.14` is an `F64` type number literal.

To write a number literal of a type other than `I64` and `F64`, write an underscore and the type name after the literal.
For example, `42_I32` is an `I32` type number literal, and `3.14_F32` is an `F32` type number literal.

Integer literals are represented in decimal by default, and can be represented in hexadecimal with a `0x` prefix, in octal with a `0o` prefix, and in binary with a `0b` prefix.
An integer literal has to be in the range of the type it is written with, so `256_I8` and `-0xFF_I8` are reported.
A hexadecimal or binary literal writes a bit pattern, so it may also fill the width of that type: `0xFF_I8` and `0b11111111_I8` are `-1`.
For example, `0x2A` represents 42, and `0o52` also represents 42.

In decimal literals, you can use "e" to represent the power of 10.
For example, `4e2` represents 400, and `1.5e2` represents 150.0.

Characters enclosed in single quotes are interpreted as `U8` type number literals.
For example, `'A'` represents 65.
The character between the quotes is an ASCII character other than a single quote, a backslash, or a line break; those three are written `'\''`, `'\\'` and `'\n'`.

Additionally, `\n`, `\r`, `\t`, `\0`, `\\`, `\'`, `\"` are interpreted as `U8` type number literals representing the character codes of newline, carriage return, tab, null character, backslash, single quote, and double quote, respectively.
`\xHH`, where `HH` is two hexadecimal digits, is interpreted as the `U8` type number literal `0xHH`. For example, `'\x7f'` represents 127.

Note that floating point literals must have at least one digit before and after the decimal point.
For example, `1.` and `.1` are not valid floating point literals (while they are valid in C).

A floating point literal has to be in the range of the type it is written with, so `3.5e38_F32` and `1.0e400` are reported.
Inside that range, the literal takes the value of its type nearest to what is written, so `1.0e-50_F32` is `0.0_F32`.

## Strings and literals

`String` is a type representing a string. Internally, it is represented as a null-terminated array of `U8`.

A string literal is a string enclosed in double quotes.
For example, `"Hello, world!"` is a string literal of type `String`.

In a string literal, `\n`, `\r`, `\t`, `\\`, `\"`, `\'` are interpreted as newline, carriage return, tab, backslash, double quote, and single quote, respectively.
`\uXXXX`, where `XXXX` is four hexadecimal digits, is interpreted as the Unicode character of the code point `0xXXXX`. For example, `"\u2764"` is `"❤"`.
A `String` ends at its null terminator, so a null character written into a string literal is reported; where a null byte is needed, build an `Array U8`.

## Arrays and literals

The type for arrays is `Array`. Array literals are enclosed in "[" and "]", and each elements are separated by ",", such as `[1, 2, 3]`.

## Unit and tuples

Textual names of tuples are `Tuple{N}` where `N` is a natural number (which can be 0). For example, `Tuple2 I64 Bool` is equivalent to `(I64, Bool)`.
The unit type `()` is in fact the tuple of length 0, i.e., `Tuple0`.

## Structs

If you define a struct named `S` with a field `f` of type `F`, the following methods are defined in the namespace `S`.

### `@f : S -> F`

Extract the value of a field from a struct value.

### `set_f : F -> S -> S`

Modify a struct value by inserting a value to a field.
This function clones the given struct value if it is shared.

### `mod_f : (F -> F) -> S -> S`

Modify a struct value by acting on a field value.
This function clones the given struct value if it is shared.
What is special about this function is that if you call `obj.mod_field(f)` when both of `obj` and `obj.@field` are unique, it is assured that `f` receives the field value which is unique. So `obj.mod_field(f)` is NOT equivalent to `let v = obj.@field; obj.set_field(f(v))`.

### `act_f : [f : Functor] (F -> f F) -> S -> f S`

Perform a functorial action on the field of a struct value.
Semantically, `s.act_f(a)` is equivalent to `a(s.@f).map(|f| s.set_f(f))`. 
What is special about `act_f` is that if you call `s.act_f(a)` when both of `s` and `s.@f` is unique, it is assured that `a` receives an unique value.
See also document for `Array::act`.

This is known as [Lens](https://hackage.haskell.org/package/lens-5.0.1/docs/Control-Lens-Combinators.html#t:Lens) in Haskell community.

## Unions

If you define a union named `U` with a variant `v` of type `V`, the following methods are defined in the namespace `U`.

### `v : V -> U`

Constructs a union value from a variant value.

### `is_v : U -> Bool`

Check if a union value is created as the specified variant.

### `as_v : U -> V`

Converts a union value into a variant value if it is created as the variant. If not so, this function aborts the program.

### `mod_v : (V -> V) -> U -> U`

Modify a union value by a function acting on a variant.
What is special about `mod_v` is that if you call `u.mod_v(a)` when both of `u` and the value stored in `u` is unique, then `a` receives an unique value.

## Index Syntax

Consider the following struct:
```
type Vector = struct { x: F64, y: F64 };
```

In this situation, suppose we define an array `vs` as follows:
```
let vs = [Vector { x: 1.0, y: 2.0 }, Vector { x: 3.0, y: 4.0 }];
```

If we want to change the value of the `x` field of the first element of `vs` to `5.0`, we can use the index syntax to write:

```
let vs = vs[0][^x].iset(5.0);
```

Here, `[0]` means accessing the 0th index of the array, and `[^x]` means accessing the `x` field.
The expression `vs[0][^x]` using index syntax generates a value called a "store" (of type `[f : Functor] (F64 -> f F64) -> f (Array Vector)`) to the region we want to access, and `iset` works to set a value to the store.

Without using index syntax, you can also write:
```
let vs = vs.mod(0, set_x(5.0));
```
The deeper the hierarchical structure of types becomes, the more concisely you can write using index syntax.

In addition to `iset`, there are other functions that operate on stores: `iget`, `imod`, and `iact`.

`iget` retrieves a value from the store.
```
let vs = [Vector { x: 1.0, y: 2.0 }, Vector { x: 3.0, y: 4.0 }];
let v0x = vs[0][^x].iget; // v0x == 1.0
```

`imod` modifies the entire value through a function acting on the store.
```
let vs = [Vector { x: 1.0, y: 2.0 }, Vector { x: 3.0, y: 4.0 }];
let vs = vs[0][^x].imod(|x| x + 10.0); // vs == [Vector { x: 11.0, y: 2.0 }, Vector { x: 3.0, y: 4.0 }]
```

`iact` is similar to `imod`, but modifies the entire value through a functorial action.
```
let f = |x| println(x.to_string + "!");; (-x).pure; // An IO action that prints `x` to the screen and returns its negative value
let vs = [Vector { x: 1.0, y: 2.0 }, Vector { x: 3.0, y: 4.0 }];
let vs = *vs[0][^x].iact(f); // Prints `1.0!` and results in `vs == [Vector { x: -1.0, y: 2.0 }, Vector { x: 3.0, y: 4.0 }]`
```

When specifying a field using index syntax (`obj[^field]`), if the field name is ambiguous and causes a compilation error, you can specify the namespace of the field like `obj[^NameSpace::field]`.

Index syntax is syntactic sugar. `vs[0][^x]` is expanded to `|f| vs.(act(0) << act_x)(f)`.

## Modules and import statements

In Fix, all entities (global values, types, traits) defined in a source file is collected to form a module.
Each source file has to declare the name of the module by `module {module_name};`.
A module name must start with a capital letter, optionally preceded by `_`.
Module name is used as the top-level namespace of entities defined in a source file.

You can import other module by `import {module_name};`. As an example, consider a program consists of two source files:

`lib.fix`:
```
module Lib;

module_name : String;
module_name = "Lib";
```

`main.fix`:
```
module Main;

import Lib;

module_name : String;
module_name = "Main";

main : IO ();
main = (
    println $ "This program consists of two modules, `" + Lib::module_name + "` and `" + Main::module_name + "`."
);
```

If you put these two files in a same directory and execute `fix run -f main.fix lib.fix`, it prints: 

```
This program consists of two modules, `Lib` and `Main`.
```

There is one special module: `Std`. This is a module of built-in entities. The `Std` module is implicitly imported into every module.

## Namespaces and overloading

Entities (global values, types and traits) in Fix can be overloaded in the sense that they can have conflicting name. 
All entities must be distinguished uniquely by their full name (name and namespaces).

Module name is used as the top-level namespace of entities defined in a source file. 
In addition, you can create a namespace explicitly by `namespace TheNameSpace { ... }`.

A namespace must start with a capital letter, optionally preceded by `_`.

For example, consider the following program.

```
module Main;

namespace BooleanTruth {
    truth : Bool;
    truth = true;
}

namespace IntegralTruth {
    truth : I64;
    truth = 42;
}
```

Then there are two entities named `truth`: `Main::BooleanTruth::truth` and `Main::IntegralTruth::truth`.

If you omit a prefix of (or all of) the namespaces of an entity, Fix tries to infer its full name by type information obtained up to the point where the entity is used.
For example, the follwing program

```
module Main;

namespace BooleanTruth {
    truth : Bool;
    truth = true;
}

namespace IntegralTruth {
    truth : I64;
    truth = 42;
}

main : IO ();
main = (
    println $ truth.to_string
);
```

failes to compile, because Fix cannot infer which `truth` should be used. 
On the other hand, the program

```
module Main;

namespace BooleanTruth {
    truth : Bool;
    truth = true;
}

namespace IntegralTruth {
    truth : I64;
    truth = 42;
}

main : IO ();
main = (
    println $ (0 + truth).to_string
);
```

will compile because Fix can infer the type of `truth` by the fact that it can be added to `0` of type `I64`.

A module name can contain periods, e.g., `Main.Model.Impl`.
In this case, an entity whose full name is `Main.Model.Impl::truth` can be referred to as `Impl::truth` or `Model.Impl::truth`.

## More on import statements: filtering entities

By writing `module {module_name};`, all entities defined in a module are imported. 
It is also possible to import only certain entities, or exclude certain entities.

For example, in the following program, every entity in the module `Std` is implicitly imported.
In fact, three types `Std::IO`, `Std::Tuple0` (which is the textual name of `()`), `Std::String` and a symbol `Std::IO::println` from `Std` module are used.

```
module Main;

main : IO ();
main = println("Hello, World!");
```

To import only entities that are actually used, you need to import `Std` explicitly and write:

```
module Main;
import Std::{IO, String, IO::println};

main : IO ();
main = println("Hello, World!");
```

If you want to import `Std::IO::eprintln` in addition, you can write:

```
import Std::{IO, String, IO::println, IO::eprintln};
```

or

```
import Std::{IO, String, IO::{println, eprintln}};
```

If importing any entities in the `Std::IO` namespace is OK, you can write:

```
module Main;
import Std::{IO, String, IO::*};

main : IO ();
main = println("Hello, World!");
```

Let's see another example. 
The `Std` module provides a type `Tuple2`, whose value is constructed by writing `(x, y)`. 
Assume that you are defining and using your own `Tuple2`:

```
module Main;

type Tuple2 a b = struct { fst : a, snd : b };

impl [a : ToString, b : ToString] Tuple2 a b : ToString {
    to_string = |t| "(" + t.@fst.to_string + ", " + t.@snd.to_string + ")";
}

main : IO ();
main = println $ Tuple2 { fst : "Hello", snd : "World!" }.to_string;
```

The above code cannot be compiled because there are two types named as `Tuple2`.

```
error: Type name `Tuple2` is ambiguous. There are `Main::Tuple2`, `Std::Tuple2`.
```

Of course, you can also resolve this issue by adding `Main::` in front of each occurrence of `Tuple2`.
Another solution for this issue is importing `Std` explicitly and hiding `Tuple2`:

```
module Main;

import Std hiding Tuple2;

type Tuple2 a b = struct { fst : a, snd : b };

impl [a : ToString, b : ToString] Tuple2 a b : ToString {
    to_string = |t| "(" + t.@fst.to_string + ", " + t.@snd.to_string + ")";
}

main : IO ();
main = println $ Tuple2 { fst : "Hello", snd : "World!" }.to_string;
```

You can hide multiple entities by writing such as `import Std hiding {symbol0, Type1, Namespace2::*}`.

## Absolute Namespace and Imports

Suppose you define `Main::truth` in the `Main` module.
Even if you fully specify the namespace as `Main::truth`, there may be cases where overload resolution fails.
This happens in situations like the following:

```
module Main;

truth : I64 = 42; // Main::truth

namespace Main {
    truth : I64 = 42; // Main::Main::truth
}

main : IO ();
main = Main::truth.to_string.println; // error: Name `Main::truth` is ambiguous: there are `Main::Main::truth`, `Main::truth`.
```

In this program, there are two `truth` values: `Main::truth` and `Main::Main::truth`, so just writing `Main::truth` doesn't clarify which `truth` you're referring to.

In such cases, you can tell Fix that you're writing a "fully qualified name" by adding `::` at the beginning of the namespace, like `::Main::truth`.

```
module Main;

truth : I64 = 42; // Main::truth

namespace Main {
    truth : I64 = 42; // Main::Main::truth
}

main : IO ();
main = ::Main::truth.to_string.println; // OK
```

Additionally, when you reference an entity using such an "absolute namespace", that entity can be used even if it hasn't been imported.
For example, the following program doesn't import anything from `Std`, but uses `IO`, `pure`, etc. by specifying their absolute namespace.

```
module Main;

import Std::{}; // Hide all standard library entities

main : ::Std::IO ();
main = ::Std::Monad::pure();
```

In Fix, import statements are syntax for adding or removing candidates in overload resolution.
When you reference an entity by specifying its absolute namespace, overload resolution is not needed, so import statements are ignored.

## Which is better: importing whole module or only necessary entities?

Which is better: importing an entire module like this:

```
import Lib;
```

or importing only the necessary entities like this:

```
import Lib::{value0, Type1};
```

The latter requires you to update the `import` statement every time you use an entity from `Lib`.
The former avoids this overhead.
If you want to code speedily, adopting this style is recommended.

On the other hand, the latter has advantages from a maintenance perspective.
Suppose your code defines a value named `value`.
Then, the library `Lib` is updated and adds a value with the same name `value`.
In this case, if you had imported the entire `Lib` module, `value` would become ambiguous in your code, potentially resulting in a compilation error.
If you only import the necessary entities, you can avoid this problem.

In Fix, to make it easy to start writing programs, `import Std;` is implicitly performed.
Therefore, when functionality is added to the `Std` module, there is a possibility that the names of entities defined in your code will collide with the names of newly added entities in the `Std` module, resulting in a compilation error.
If you want to avoid this, we recommend a style where you write `import Std::{};` at the beginning and import the necessary entities (entities that cause "Unknown name" errors) as needed.

When adopting a style of importing only the necessary entities, the following tools are useful:
- The Language Server Protocol support of the Fix compiler can automatically update `import` statements through entity name completion operations or Quick Fix for "Unknown name" errors.
- Using the `fix edit explicit-import` command, you can automatically rewrite `import` statements to import only the necessary entities based on the entities used in the source file.

## Private names

Fix treats a name starting with `_` as private. When any part of a namespace or module name starts with `_`, as in `RegExp._Impl`, every name defined in it is private as well.

`fix docs` leaves private names out of the documentation unless `--with-private` is given. In completion, the language server ranks private names defined outside the project (in `Std` and in dependencies) below the others.

Unlike in many languages, a private name can still be used from outside. Being private in Fix only states that the name is not part of the public API of its library.

The character after the `_` decides the kind of the name, as the first character does for a name without `_`:

- `_` followed by a capital letter starts the name of a type, a trait, a namespace or a module, such as `_Parser` or `RegExp._Impl`.
- `_` followed by a lowercase letter or another `_` starts the name of a value, a field or a variant, such as `_helper` or `__MAX_SIZE`.

So a private constant written in capital letters starts with two underscores.

## Recursion

You can make recursive global function as in usual programming languages.

```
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
main = print $ fib(30).to_string; // 832040
```
[Run in playground](https://tttmmmyyyy.github.io/fixlang-playground/index.html?src2=bW9kdWxlIE1haW47DQoNCmZpYiA6IEk2NCAtPiBJNjQ7DQpmaWIgPSB8bnwgKA0KICAgIGlmIG4gPT0gMCB7DQogICAgICAgIDANCiAgICB9IGVsc2UgaWYgbiA9PSAxIHsNCiAgICAgICAgMQ0KICAgIH0gZWxzZSB7DQogICAgICAgIGZpYihuLTEpICsgZmliKG4tMikNCiAgICB9DQopOw0KDQptYWluIDogSU8gKCk7DQptYWluID0gcHJpbnQgJCBmaWIoMzApLnRvX3N0cmluZzsgLy8gODMyMDQw)

On the other hand, Fix's `let`-binding doesn't allow to make recursive definition. To define a recursive function locally, use `fix` built-in function.

## Type annotation

You need to write types of global value explicity. You can specify the type of a local value for readability or for helping type / namespace inference of Fix compiler.

The following demonstrates type annotations for local values.

```
module Main;

main : IO ();
main = (
    let x = 42 : I64; // Type annotation on expression.
    let y : I64 = 42; // Type annotation on let-binding.
    let f = |v : I64| v * 3; // Type annotation on the parameter of a function.
    
    println $ x.to_string;;
    println $ y.to_string;;
    println $ f(14).to_string;;

    pure()
);
```

### Type wildcards (`_`)

Inside a type annotation you can write `_` for a type you want the compiler to infer. Each `_` becomes a fresh type variable, so you can spell out part of a type and leave the rest to inference: `arr : Array _` says that `arr` is an array without naming its element type, and `(_, _)` annotates a pair whose two components are inferred independently.

A bare `_` has kind `*`. Fix infers no kinds, so a wildcard of a higher kind is written with an explicit kind as `(_ : k)`. For example `(_ : * -> *) I64` is a wildcard of kind `* -> *` applied to `I64`, so it ranges over type constructors such as `Array` or `Option`.

```
module Main;

main : IO ();
main = (
    let arr = [1, 2, 3] : Array _;   // element type inferred as I64
    let pair = (1, true) : (_, _);   // (I64, Bool)

    // The element type of `[]` alone is ambiguous. Hiding the container
    // behind a `* -> *` wildcard and pinning the element to `I64` resolves
    // the type to `Array I64`.
    let empty : (_ : * -> *) I64 = [];

    assert_eq(|_|"", arr, [1, 2, 3]);;
    assert_eq(|_|"", empty.@size, 0);;
    pure()
);
```

## Pattern matching

Pattern matching is a syntax for extracting values from structs (including tuples) or unions.
Pattern matching for structs can be used in function arguments or let-bindings. 
Pattern matching for unions can be used in `match` expressions.

Examples:
```
module Main;

type IntBool = struct { i : I64, b : Bool };

to_pair : IntBool -> (I64, Bool);
to_pair = |IntBool { i : x, b : y }| (x, y); // Pattern matching for function argument

main : IO ();
main = (
    let int_bool = IntBool { i : 42, b : true };
    let (i, b) = to_pair(int_bool); // Pattern matching at let-binding
    println $ "(" + i.to_string + ", " + b.to_string + ")"
);
```

```
module Main;

main : IO ();
main = (
    let opt = Option::some(42);

    let x = match opt {
        some(v) => v,
        none(_) => 0
    };
    assert_eq(|_|"", x, 42);;

    let x = match opt {
        some(v) => v,
        none() => 0 // By a special syntax, you can omit the variable name for a variant of type `()`.
    };
    assert_eq(|_|"", x, 42);;

    let x = match opt {
        some(v) => v,
        _ => 0 // `_` is a wildcard that matches any value and discards it; here it serves as the default case.
    };
    assert_eq(|_|"", x, 42);;

    pure()
);
```

## Traits

A Trait is a set of types. 
A trait is defined by a set of "methods" to be implemented by each member of it.

```
module Main;

// A Trait is a set of types. 
// A trait is defined by a set of "members" to be implemented by each member of it.

// `Greeter` is a set of types, where...
trait a : Greeter {
    // whose element has a member `greeting` that converts a value of type `a` into a greeting message greeting.
    greeting : a -> String;
}

// Let `I64` belong to the trait `Greeter`, where 
impl I64 : Greeter {
    // the `greeting` member is defined as follows.
    greeting = |n| "Hi! I'm a 64-bit integer " + n.to_string + "!";
}

/*
Traits are used for overloading operators.
For example, `Eq` trait is defined in standard library as follows: 

trait a : Eq {
    eq : a -> a -> Bool
}

Each expression `x == y` is a syntax suger for `Eq::eq(x, y)`.
*/

// As another example, 
type Pair a b = struct { fst: a, snd: b };

// In the trait implementation, you can specify constraints on type variables in `[]` bracket after `impl`.
impl [a : Eq, b : Eq] Pair a b : Eq {
    eq = |lhs, rhs| (
        lhs.@fst == rhs.@fst && lhs.@snd == rhs.@snd
    );
}

// You can specify constraints on type variables in the `[]` bracket before a type signature.
search : [a : Eq] a -> Array a -> I64;
search = |elem, arr| loop(0, |idx|
    if idx == arr.@size { break $ -1 };
    if arr.@(idx) == elem { break $ idx };
    continue $ (idx + 1)
);

// An example of defining higher-kinded trait.
// All type variable has kind `*` by default, and any kind of higher-kinded type variable need to be annoted explicitly.
trait [f : *->*] f : MyFunctor {
    mymap : (a -> b) -> f a -> f b;
}

// An example of implementing higher-kinded trait.
// `Array` is a type of kind `* -> *`, so matches to the kind of trait `MyFunctor`.
impl Array : MyFunctor {
    // In trait implementation, you can write type signatures for members. This improves code readability.
    mymap : (a -> b) -> Array a -> Array b;
    // Also, type variables (like `a` and `b`) defined in the member's type signature can be used in type annotations in the member's implementation.
    mymap = |f : a -> b, arr : Array a| (
        Array::from_map(arr.@size, |idx| f(arr.@(idx)))
    );
}

main : IO ();
main = (
    let arr = Array::from_map(6, |x| x); // arr = [0,1,2,...,9].
    let arr = arr.mymap(|x| Pair { fst: x % 2, snd: x % 3 }); // arr = [(0, 0), (1, 1), (0, 2), ...].
    let x = arr.search(Pair { fst: 1, snd: 2}); // 5, the first number x such that x % 2 == 1 and x % 3 == 2.
    println $ x.greeting // This should print "Hi! I'm a 64-bit integer 5!".
);
```

The type of each member has to name the trait's type variable, outside of any associated type
application. A call picks the implementation by the type it writes, and that is what it has to read
the type variable off:

```
// This causes a compile error: `a` appears in no member's type.
trait a : Greeter {
    greeting : String;
}
```

## Associated types

Associated types can be thought of as type-level functions that take a trait (considered as a set of types) as their domain and return a new type.
A representative example is the `Iterator` trait in the standard library.

```
trait iter : Iterator {
    type Item iter;
    advance : iter -> Option (iter, Item iter);
}
```

Here, we define a type level function `Item`. 
`Item` takes an iterator type (i.e., a type implementing the `Iterator` trait) and returns the type of elements generated by it.

In a type signature of a function, you can write constraints on associated types.
For example, consider writing the type of a function that compares two iterators.
This function should take two iterators whose `Item`s are the same and implement the `Eq` trait.
Therefore, it has the following type:

```
is_equal : [iter1 : Iterator, iter2 : Iterator, Item iter1 = Item iter2, Item iter1 : Eq] iter1 -> iter2 -> Bool;
```

Associated type can have higher arity. 
The following is an example of defining type level function of arity 2 using associated types.

```
module Main;

// We define addition on type level numbers using associated types.

// First, we prepare type level numbers.
type Zero = unbox struct { data : () };
type Succ n = unbox struct { data : () };
type One = Succ Zero;
type Two = Succ One;
type Three = Succ Two;

// `Value` is a type which is parametrized by a type level number and holds a value of it.
type Value n = unbox struct { data : I64 };

// Define the trait for type level numbers, which requires
// - an associated type `Add` which performs addition of two type level numbers,
// - a value of type `Value n` which holds a value of the type level number.
trait n : Nat {
    type Add n m; // An associated type of arity 2.
    value : Value n;
}

// Implement `Nat` for type level by induction.
impl Zero : Nat {
    type Add Zero m = m;
    value = Value { data : 0 };
}
impl [n : Nat] Succ n : Nat {
    type Add (Succ n) m = Succ (Add n m);
    value = (
        // The following is how we extract a value from a type level number:
        // We select the appropriate implementation of the trait method `Nat::value` using type annotation.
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
```

You can define a higher-kinded associated type by explicitly specifying the kind after the associated type.

```
trait a : MyTrait {
    type MyAssocType a : *->*;
}
```

## Trait alias

You can define an alias of traits. Defining a trait alias by 

```
trait Foo = Bar + Baz;
```

allows you to write `a : Foo` instead of `a : Bar, a : Baz`.

You cannot implement a trait alias directly. If you want to implement `Foo` for a type `SomeType`, then implement `SomeType : Bar` and `SomeType : Baz` individually.

## Type alias

You can define type alias as follows:

```
type Name = String;
```

Type alias does NOT define a new type: it is merely another name of the aliased type.

You can also define higher-kinded type alias. The following is an example of such type alias defined in `Std`:

```
type Lazy a = () -> a;
```

which defines a type alias `Lazy` of kind `* -> *`.

### Dynamic Iterators

In Fix, `Iterator` is a trait, and many types implement it. Therefore, there's no single "iterator" type; instead, each function that generates an iterator produces an iterator of a different type.

For example, the type of an iterator created from `Array a` by `to_iter` is `ArrayIterator a`, while the type of an iterator created by `range` is `RangeIterator`.

This iterator design contributes significantly to improved performance. This is because the implementation of the `advance` function (a method of the `Iterator` trait) is uniquely determined by the iterator's type, allowing the compiler to perform optimizations such as inlining the `advance` function.

On the other hand, when a function returns different kinds of iterators depending on a condition, the return type cannot be written.

```
// Cannot write the return type: if-branches return different iterator types
make_iter = |flag| (
    if flag { Iterator::range(0, 10) }       // RangeIterator
    else { Iterator::count_up(0).take(10) }  // TakeIterator CountUpIterator
);
```

For such cases, the following type is provided:

```
type DynIterator a = unbox struct { next: () -> Option (DynIterator a, a) };
```

`DynIterator` implements the `Iterator` trait.

You can use the `to_dyn` function to convert any iterator into a `DynIterator`.

```
// Converts an iterator into a dynamic iterator.
to_dyn : [iter : Iterator, Item iter = a] iter -> DynIterator a;
```

With `DynIterator`, you can write a function that returns different iterators depending on a condition.

```
make_iter : Bool -> DynIterator I64;
make_iter = |flag| (
    if flag { Iterator::range(0, 10).to_dyn }
    else { Iterator::count_up(0).take(10).to_dyn }
);
```

`DynIterator` is similar to Haskell's lazy lists. If you're porting beautiful Haskell code that uses lists to Fix, `to_dyn` might come in handy.

However, `DynIterator` uses dynamic dispatch for iterator operations, so it has inferior performance compared to other iterators.

## Opaque Types

Opaque types are a feature that hides the concrete return type of a function, exposing only the traits that the type satisfies.
This is particularly useful for solving the problem of complex iterator combinator return types.

### Basic Syntax

An opaque type is a type whose name starts with `?`.
Opaque types can only appear in the **return type** of a function, and the compiler automatically infers the concrete type.

Here is a simple example.

```
repeat : [?it : Iterator, Item ?it = a] a -> I64 -> ?it;
repeat = |x, n| Iterator::range(0, n).map(|_| x);
```

In this example, the opaque type `?it` stands for the iterator `repeat` returns, whose concrete type is a large one such as `MapIterator RangeIterator I64 a`.
The type constraint `[?it : Iterator, Item ?it = a]` declares that `?it` implements the `Iterator` trait and its element type is `a`.

The caller works with a value of `?it` through the methods of the traits it is constrained by.

```
main : IO ();
main = (
    let arr = repeat("hello", 3).to_array;
    // arr == ["hello", "hello", "hello"]
    pure()
);
```

### Usage in Trait Methods

Opaque types can also be used in the return types of trait methods.
They are resolved to different concrete types in each `impl`.

```
trait c : ToIter {
    type Item c;
    to_iter : [?it : Iterator, Iterator::Item ?it = ToIter::Item c] c -> ?it;
}

impl Array a : ToIter {
    type Item (Array a) = a;
    to_iter = Array::to_iter;
}
```

Here, both the `ToIter` trait and the `Iterator` trait have an associated type named `Item`, so they are distinguished using namespaces: `Iterator::Item` and `ToIter::Item`.

In this example, the type of the iterator returned by `to_iter` differs for each implementation.
For `Array a`, it resolves to `ArrayIterator a`, while for other collection types, it resolves to different iterator types.

The trait's type variable has to appear in the member's type, as `c` does in `c -> ?it` above.
A call picks the implementation by the type it writes, and what stands behind an opaque type is the
implementation's choice, so a member that names the trait's type variable only in a constraint
leaves the call with nothing to pick by:

```
// This causes a compile error: `c` appears in a constraint alone.
trait c : Make {
    make : [?it : Iterator, Item ?it = c] I64 -> ?it;
}
```

### Higher-Kinded Opaque Types

Opaque types can have not only kind `*` (ordinary types) but also higher kinds such as `* -> *`.
The kind of an opaque type is inferred from its trait constraints.

```
safe_div : [?m : Monad] I64 -> I64 -> ?m I64;
safe_div = |x, y| if y == 0 { none() } else { some(x / y) };
```

Here, `?m` is an opaque type of kind `* -> *` (inferred from the kind of `Monad`), and the compiler resolves it to `Option`.
The caller only knows that `?m` is a `Monad` and can manipulate it through `Monad` methods.

### Restrictions

An opaque type must be resolved to **one** concrete type at compile time.
Therefore, you cannot return different types from different branches of a runtime conditional.

```
// This causes a compile error
choose_iter : [?it : Iterator, Item ?it = I64] Bool -> ?it;
choose_iter = |flag| (
    if flag { Iterator::range(0, 10) }       // RangeIterator
    else { count_up(0).take(10) }            // TakeIterator CountUpIterator
);
```

In such cases, you need to use `DynIterator` (dynamic iterators) for dynamic dispatch.

## Monads

### What is monad?

A Monad is a trait defined as follows:

```
trait [m : *->*] m : Monad {
    bind : (a -> m b) -> m a -> m b;
    pure : a -> m a;
}
```

In other words, a monad is a mapping `m` that creates a type from a type (like `Array` or `Option`), and it has two functions defined on it: `bind` and `pure`.

This is the only definition of a monad. To truly understand monads, it's crucial to know some examples. The following sections introduce three typical monads that are used in practice.

### Stateful Monads

A type that represents an "action (a computation that affects state)" is often a monad. We'll call such a monad a **"stateful monad."**

Consider the following definition:

```
type State s a = unbox struct { run : s -> (s, a) }
```

`State s` represents a computation that takes a value of type `s` (the "state") and returns a value of type `a` (the "result") along with a new state.

The following shows how to implement `State s : Monad` for any type `s`. Therefore, this `State s` provides an example of a stateful monad.

In a stateful monad, `bind` represents the combination of two actions. More specifically, the action `x.bind(f)` represents an action that does the following:

  * First, it executes action `x` (which updates the state). Let the result of action `x` be `r`.
  * Next, it executes action `f(r)` (which also updates the state).

The action `pure(v)` represents a computation that simply returns `v` without any interaction with the state.

To summarize, `State s : Monad` can be implemented as follows:

```
impl State s : Monad {
    bind = |f, x| State { run : |state| (
        let (state, r) = (x.@run)(state);
        (f(r).@run)(state)
    )};
    pure = |v| State { run : |state| (state, v) };
}
```

`IO`, as defined in Fix's standard library, is also an example of a stateful monad. `IO a` can be thought of as an "I/O action" that returns a value of type `a` while interacting with the computer's state. In fact, `IO` is defined as a wrapper for the type `IOState -> (IOState, a)`, where `IOState` should be imagined as a type that represents the "computer's state" (though it is actually defined as an empty struct).

Using `IO` as an example, let's see how `bind` works. `println(str) : IO ()` is an I/O action that prints `str` and a newline to standard output. `input_line : IO String` is an I/O action that reads a line from standard input and returns that line as a string. In this case, you can write an I/O action `echo1` that reads a line from standard input and prints it as-is, as follows:

```
echo1 : IO ();
echo1 = input_line.bind(|s| println(s));
```

#### Failure Monads

This type of monad represents a value that might have failed to compute.

In Fix's standard library, `Result` is defined as follows:

```
type Result e o = unbox union { ok : o, err: e };
```

`Result e o` contains either a value of type `o` or an error value of type `e`.

Another example is `Option`:

```
type Option a = union { none: (), some: a };
```

`Option a` represents a value that may or may not exist.

For any type `e`, `Result e` and `Option` implement `Monad`, providing examples of the failure monad.

In the failure monad, `bind` provides a way to perform short-circuit evaluation. `x.bind(f)` immediately returns a failure if `x` is a failure (or "none") value. The function `f` is called only if `x` is an "ok" (or "some") value `v`, and `x.bind(f)` becomes `f(v)`.

Additionally, `pure(v)` represents a successful computation with the value `v`.

Here is an example of the `Monad` implementation for `Option`:

```
impl Option : Monad {
    bind = |f, opt| match opt {
        none(_) => none(),
        some(v) => f(v)
    };
    pure = some;
}
```

As an example of `bind`'s usage, consider a function `add_opt : Option I64 -> Option I64 -> Option I64` that adds two integers wrapped in `Option`. This function is intended to perform the addition only if both are `some` values; otherwise, it should return `none`.

```
add_opt : Option I64 -> Option I64 -> Option I64;
add_opt = |x, y| (
    if x.is_none { none() };
    let x = x.as_some;
    if y.is_none { none() };
    let y = y.as_some;
    some(x+y)
);
```

Using `bind` for `Option`, the function above can be written concisely as:

```
add_opt : Option I64 -> Option I64 -> Option I64;
add_opt = |x, y| x.bind(|x| y.bind(|y| some(x+y)));
```

### Sequence Monads

Types that represent a sequence of elements, like an array, can also be instances of a monad. In the Fix standard library, both `Array` and `DynIterator` implement the `Monad` trait.

In a sequence monad, `[x, y, z, ...].bind(f)` represents `f(x) + f(y) + f(z) + ...`, where `+` denotes the concatenation of two sequences. This `bind` operation is often called **"flat\_map"** in other languages.

The `pure(x)` operation represents a single-element sequence `[x]`.

For example, consider a function `product : Array a -> Array b -> Array (a, b)` that computes the Cartesian product. It can be implemented like this:

```
product : Array a -> Array b -> Array (a, b);
product = |xs, ys| xs.bind(|x| ys.bind(|y| pure $ (x, y)));
```

If we let `xs == [x0, x1, ...]` and `ys == [y0, y1, ...]`, we can see how `product(xs, ys)` expands to compute the Cartesian product:

```
xs.bind(|x| ys.bind(|y| pure $ (x, y)))
== ys.bind(|y| pure $ (x0, y)) + ys.bind(|y| pure $ (x1, y)) + ...
== (pure $ (x0, y0)) + (pure $ (x0, y1)) + ... + (pure $ (x1, y0)) + (pure $ (x1, y1)) + ... + ...
== [(x0, y0)] + [(x0, y1)] + ... + [(x1, y0)] + [(x1, y1)] + ... + ...
== [(x0, y0), (x0, y1), ..., (x1, y0), (x1, y1), ..., ...]
```

### `do` Blocks and the monadic bind operator `*`

The Fix prefix unary operator `*` provides a more concise way to use `bind`. The code `B(*x)` is expanded to `x.bind(|v| B(v))`.

Here, `B(*x)` is the smallest **do block** that encloses the expression `*x`. A do block is created either explicitly or implicitly as follows:

  - You can explicitly create a do block with `do { ... }`.
  - A global definition `name = ...` implicitly defines a do block `...`.
  - A let definition `let name = val (in|;) ...` implicitly defines a do block `...`.
  - A lambda expression `|arg| ...` implicitly defines a do block `...`.
  - An if expression `if cond { ... } else { ... }` implicitly defines two do blocks `...`.
  - A match expression `match val { pat => ... }` implicitly defines a do block `...`.
  - The double semicolon syntax `act;; ...` (see [Chaining monadic actions with the `;;` Syntax](#chaining-monadic-actions-with-the--syntax)) implicitly defines a do block `...`.

[Stateful Monads](#stateful-monads) showed an example of creating `echo1 : IO ()` from `input_line : IO String` and `println : String -> IO ()` using `bind` in the stateful monad `IO`.

```
echo1 : IO ();
echo1 = input_line.bind(|s| println(s));
```

Using the `*` operator for a more concise way to use `bind`, the code above can be written as:

```
echo1 : IO ();
echo1 = println(*input_line);
```

This can be interpreted as the `*` operator extracting the content of the `input_line` monad value and passing that content to `println`. In fact, writing it like this is the same:

```
echo1 : IO ();
echo1 = (
    let s = *input_line;
    println(s)
);
```

Similarly,

```
add_opt : Option I64 -> Option I64 -> Option I64;
add_opt = |x, y| x.bind(|x| y.bind(|y| Option::some(x+y)));
```

can be written as:

```
add_opt : Option I64 -> Option I64 -> Option I64;
add_opt = |x, y| some $ *x + *y;
```

Here again, the `*` operator takes the content of the monad values `x` and `y`, adds them, and passes the result to `some` to create the final `Option I64` value.

```
product : Array a -> Array b -> Array (a, b);
product = |xs, ys| xs.bind(|x| ys.bind(|y| pure $ (x, y)));
```

can be written as:

```
product : Array a -> Array b -> Array (a, b);
product = |xs, ys| pure $ (*xs, *ys);
```

Here, `*xs` and `*ys` take one element at a time from each sequence and pass the pair to `pure` to compute the Cartesian product.

### When an explicit `do` block is needed

In the examples so far, you didn't need to explicitly create a `do` block when using the `*` operator. Here's an example where you do.

```
add_opt_unwrap : Option I64 -> Option I64 -> I64;
add_opt_unwrap = |x, y| do { some $ *x + *y }.as_some;
```

This function adds two `Option I64` values and returns the result as an `I64`. If either value is `none`, the program will halt.

The `add_opt_unwrap` definition above expands to the following and compiles successfully:

```
add_opt_unwrap = x.bind(|x| y.bind(|y| some $ x + y)).as_some;
```

On the other hand, if you don't create an explicit `do` block, like this:

```
add_opt_unwrap : Option I64 -> Option I64 -> I64;
add_opt_unwrap = |x, y| (some $ *x + *y).as_some;
```

it expands to:

```
add_opt_unwrap = |x, y| x.bind(|x| y.bind(|y| (some $ x + y).as_some));
```

The latter code, which doesn't use `do`, results in a type error and won't compile. In fact, the return value of the outer `bind` is of type `Option I64`, but the function `add_opt_unwrap` is required to return an `I64`.

While this may seem complex, once you get the feel that "the scope of a `do` block becomes a monad value," it becomes relatively easy to decide whether you need to explicitly create a `do` block when using `*`.

The code that compiles successfully:

```
add_opt_unwrap : Option I64 -> Option I64 -> I64;
add_opt_unwrap = |x, y| do { some $ *x + *y }.as_some;
```

is fine because the explicit `do`'s scope becomes an `Option I64` monad, and you can then apply `as_some` to it.

If we explicitly show the scope of the implicitly created `do` block for the code that fails to compile:

```
add_opt_unwrap : Option I64 -> Option I64 -> I64;
add_opt_unwrap = |x, y| (some $ *x + *y).as_some;
```

it would look like this:

```
add_opt_unwrap : Option I64 -> Option I64 -> I64;
add_opt_unwrap = |x, y| do { (some $ *x + *y).as_some };
```

Here, the scope of the `do` block becomes a value of type `Option I64`, but this function needs to return an `I64`, causing a type error.

### Chaining monadic actions with the `;;` Syntax

The function `println : String -> IO ()` creates an IO action that takes a string and prints it to standard output. If you want to perform `println` multiple times, you can use the `*` operator as shown below:

```
module Main;

main : IO ();
main = (
    let _ = *println("The sum of 1 + 2 is: ");
    let _ = *println((1 + 2).to_string);
    pure()
);
```

Since the result of the `println(...)` IO action isn't needed, we assign it to the variable `_` to ignore it. Additionally, `pure() : IO ()` represents a "do nothing" IO action.

The double-semicolon syntax `{expr0};; {expr1}` is equivalent to `let _ = *{expr0}; {expr1}`. Therefore, the code above can be written like this:

```
module Main;

main : IO ();
main = (
    println("The sum of 1 + 2 is: ");;
    println((1 + 2).to_string);;
    pure()
);
```

### Fix's Iterator is not a monad

As previously mentioned, types that represent a sequence of elements often become "sequence monads." However, `Iterator` is not a type in the Fix standard library but a trait, so `Iterator` itself is not a monad.

Among the iterators defined in `Std`, only `DynIterator` implements the `Monad` trait, making it a sequence monad. Therefore, you can use the `*` operator to manipulate a `DynIterator`.

The following program finds and lists all Pythagorean triples `(a, b, c)` that satisfy the condition `1 <= a <= b <= c <= limit`. The `to_dyn` method is used to convert an iterator created by `range(a, b)` into a `DynIterator`.

```
pythagorean_triples : I64 -> DynIterator (I64, I64, I64);
pythagorean_triples = |limit| (
    let a = *Iterator::range(1, limit+1).to_dyn;
    let b = *Iterator::range(a, limit+1).to_dyn;
    let c = *Iterator::range(b, limit+1).to_dyn;
    if a*a + b*b != c*c {
        DynIterator::empty
    };
    (a, b, c).pure
);
```

As stated in [Dynamic Iterators](#dynamic-iterators), `DynIterator` has inferior performance compared to other iterators. Therefore, here's how to rewrite the code above without using `DynIterator`.

As previously mentioned, `bind` in a sequence monad is known as the "flat map" operation. Fix's standard library provides `flat_map` for iterators. By recalling the definition of the `*` operator, rewriting the code above using explicit `bind`, and then replacing `bind` with `flat_map`, we can get a version of the code that doesn't use `DynIterator`.
The opaque type in the signature stands for the type of the resulting iterator.

```
pythagorean_triples : [?it : Iterator, Item ?it = (I64, I64, I64)] I64 -> ?it;
pythagorean_triples = |limit| (
    Iterator::range(1, limit+1).flat_map(|a| (
        Iterator::range(a, limit+1).flat_map(|b| (
            Iterator::range(b, limit+1).filter(|c| (
                a*a + b*b == c*c
            )).map(|c| (a, b, c))
        ))
    ))
);
```

## Foreign Function Interface (FFI)

By linking a static or shared library to a Fix program using the `--static-link` (`-s`) or `--dynamic-link` (`-d`) compiler flags, you can call native functions within a Fix program and call Fix functions within a library.

However, using FFI can allow external functions to break Fix's guarantees of immutability and memory safety. Programmers are responsible for hiding the side effects of external functions in `IO` and properly managing resources to avoid segmentation faults and memory leaks.

-----

### Calling External Functions from Fix

To call an external function from Fix, you use the `FFI_CALL(_IO)[...]` expression. The syntax is as follows:

```
FFI_CALL[{function_signature}, {arg_0}, {arg_1}, ...]
```

```
FFI_CALL_IO[{function_signature}, {arg_0}, {arg_1}, ...]
```

Use `FFI_CALL` to call a pure external function. `FFI_CALL[...]` takes the same arguments as the external function and returns a Fix value corresponding to the external function's return value.

If the external function has side effects, use `FFI_CALL_IO`, which returns an `IO` monad value.

As an example of `FFI_CALL` and `FFI_CALL_IO` usage, here is the implementation of `Std::consumed_time_while_io`.

```
// Gets the elapsed clock (CPU time) while an I/O action is running.
consumed_time_while_io : IO a -> IO (a, F64);
consumed_time_while_io = |io| (
    let s = *FFI_CALL_IO[I64 fixruntime_clock()];
    let r = *io;
    let t = *FFI_CALL_IO[I64 fixruntime_clock()];
    let t = FFI_CALL[F64 fixruntime_clocks_to_sec(I64), t - s];
    pure $ (r, t)
);
```

`fixruntime_clock` and `fixruntime_clocks_to_sec` are C language functions defined in the Fix runtime library.

Because `fixruntime_clock` is a function with side effects, it's called using `FFI_CALL_IO`. In contrast, `fixruntime_clocks_to_sec` is a pure function, so it's called using `FFI_CALL`.

In the `{c_function_signature}` of `FFI_CALL` (or `FFI_CALL_IO`), you specify the name and signature of the external function to be called.
The signature is specified in one of the following formats:
- `{return_type} {function_name}({arg_type_1}, ..., {arg_type_n})` (n >= 0)
    - Represents a function with a fixed number of arguments.
- `{return_type} {function_name}({arg_type_1}, ..., {arg_type_n}, ...)` (n >= 0)
    - Has `, ...` written after the last type. Represents a variadic function.

The following types can be used for `{return_type}` or `{arg_type_i}`:

* Pointers: `Ptr`
* Numeric types with explicit bit widths: `I8`, `U8`, `I16`, `U16`, `I32`, `U32`, `I64`, `U64`, `F32`, `F64`
* C numeric types: `CChar`, `CUnsignedChar`, `CShort`, `CUnsignedShort`, `CInt`, `CUnsignedInt`, `CLong`, `CUnsignedLong`, `CLongLong`, `CUnsignedLongLong`, `CSizeT`, `CFloat`, `CDouble`
    - Each is an alias of the numeric type above of the same width and sign on the target. `CChar` has the sign of C's `char` written without `signed` or `unsigned`: it is `I8` on x86-64 and on macOS, and `U8` on Linux on arm64. `CLong` is `I64` on Linux and macOS.
* Substitute for `void`: `()`, available as `{return_type}`. Giving it as an `{arg_type_i}` is an error.

FFI does not support the 128-bit integer types `I128` and `U128`, so they are available in neither position. Pass such a value as two `U64`s, its low and its high 64 bits.

An argument written past the declared parameters — one that goes through the `...` — is a value of one of the types an `{arg_type_i}` may be: a pointer or a number. C carries such an argument as one scalar, so write a `Bool` as a `U8` or a `CInt`, take a `Ptr` to a `String` with `Std::String::borrow_c_str`, and take a `Ptr` to a boxed value with `Std::FFI::boxed_to_retained_ptr` or `Std::FFI::borrow_boxed`.

The function signature must match what the C language header declares. A signature that does not match it has undefined behavior.
For example, `scanf` is declared as `int scanf(const char *format, ...);`.
Suppose that the pointer to the format string is `format_ptr : Ptr` and the pointer to a buffer to store the read value is `buf_ptr : Ptr`.
In this case, the correct way to call it is as follows:
```
FFI_CALL_IO[CInt scanf(Ptr, ...), format_ptr, buf_ptr];
```
You should **not** write it as follows, because it does not match the signature of `scanf` in C:
```
FFI_CALL_IO[CInt scanf(Ptr, Ptr), format_ptr, buf_ptr];
```

Note:
In addition to `FFI_CALL` and `FFI_CALL_IO`, `FFI_CALL_IOS` is also available.
Like `FFI_CALL_IO`, this is used to call C language functions with side effects.
However, it differs from `FFI_CALL_IO` in that it takes a value of type `IOState` as the last argument and returns `(IOState, a)` as the return value.

### Exporting Fix Values and Functions to External Languages

To use a Fix value from an external language, you use the `FFI_EXPORT[{fix_value_name}, {c_function_name}];` syntax.

```
fix_increment : CInt -> CInt;
fix_increment = |x| x + 1.c_int;
FFI_EXPORT[fix_increment, increment]; // Defines the function `int increment(int);`
```

For example, to call the `fix_increment` function from a C library, you would declare `int increment(int);` in your C source code and call `increment` where needed.

The first argument may also be a `::`-separated path. The path is interpreted **relative to the surrounding namespace**: only items reachable as a child of where `FFI_EXPORT[...]` is written can be exported. Absolute paths (starting with `::`) are rejected.

```
namespace Foo {
    bar : CInt -> CInt;
    bar = |x| x + 1.c_int;
}
FFI_EXPORT[Foo::bar, bar]; // Exports `Main::Foo::bar` as the C function `bar`.
```

The signature of the exported function is automatically determined by the type of the Fix value. The following examples show how the C function signature is determined from the Fix value's type.

```
x : CInt; 
FFI_EXPORT[x, f]; // int f(void);

x : CInt -> CInt;
FFI_EXPORT[x, f]; // int f(int);

x : CInt -> CInt -> CInt;
FFI_EXPORT[x, f]; // int f(int, int);

x : IO ();
FFI_EXPORT[x, f]; // void f(void);

x : IO CInt;
FFI_EXPORT[x, f]; // int f(void);

x : CInt -> IO CInt;
FFI_EXPORT[x, f]; // int f(int);
```

#### Types an exported function can exchange

Give the exported value a type the C ABI can carry:

* Integers: `I8`, `U8`, `I16`, `U16`, `I32`, `U32`, `I64`, `U64`
* Floating point numbers: `F32`, `F64`
* Pointers: `Ptr`
* The C numeric types listed in [Calling External Functions from Fix](#calling-external-functions-from-fix), such as `CInt`, which are aliases of the integer and floating point types listed here
* `()`, available as the result type, where it becomes `void`

Any other type is rejected when the program is compiled. FFI does not support the 128-bit integer types `I128` and `U128`: exchange such a value as two `U64`s, its low and its high 64 bits.

* To exchange a boxed value, convert it to a `Ptr` with `Std::FFI::boxed_to_retained_ptr` and back with `boxed_from_retained_ptr`, as described in [Managing ownership of Fix's boxed value in a foreign language](#managing-ownership-of-fixs-boxed-value-in-a-foreign-language).
* To exchange a struct, a tuple or a union, take a `Ptr` to memory the foreign language owns and copy through it, as described in [Returning more than one value](#returning-more-than-one-value).
* For a truth value, take a `U8` or a `CInt` and convert it on the Fix side.
* `String` and `Array` are structs. Wrap one in a boxed struct such as `Std::Box` and exchange that as a boxed value, or copy its bytes through a pointer.

#### Names an exported function can take

The exported function takes the C name written in the statement.

`main` and the names beginning with `fixruntime_` are functions the compiler implements, so exporting one of them is rejected. `main` is available to a dynamic library, which carries no entry point.

#### Returning more than one value

An exported function returns one value, so to hand several values back, let the foreign language own the memory: take a `Ptr` to it and copy into it.

To copy, you need a pointer to the Fix side of the exchange as well. For a boxed value, `Std::FFI::borrow_boxed_io` gives a pointer to read from and `Std::FFI::mutate_boxed_io` a pointer to write to; for an array's elements, `Std::Array::borrow_elements` and `Std::Array::mutate_elements` do the same. The fields of a boxed struct are laid out like the fields of a C structure declared in the same order, so copying the bytes across is enough. (See [Accessing fields of Fix's struct value from C](#accessing-fields-of-fixs-struct-value-from-c) and [Accessing elements of Fix's array from C](#accessing-elements-of-fixs-array-from-c).)

Take the number of bytes to copy as an argument, and pass `sizeof(struct pair)` from C.

```
type Pair = box struct { a : I64, b : F64 };

// Fills the `struct pair` that `dst` points to.
write_pair : Ptr -> CSizeT -> IO ();
write_pair = |dst, size| (
    let pair = Pair { a : 10, b : 0.5 };
    pair.borrow_boxed_io(|src| FFI_CALL_IO[Ptr memcpy(Ptr, Ptr, CSizeT), dst, src, size]);;
    pure()
);
FFI_EXPORT[write_pair, write_pair]; // void write_pair(struct pair* dst, size_t size);

// Reads the `struct pair` that `src` points to.
sum_pair : Ptr -> CSizeT -> IO F64;
sum_pair = |src, size| (
    let pair = Pair { a : 0, b : 0.0 };
    let (pair, _) = *pair.mutate_boxed_io(|dst|
        FFI_CALL_IO[Ptr memcpy(Ptr, Ptr, CSizeT), dst, src, size]
    );
    pure $ pair.@a.f64 + pair.@b
);
FFI_EXPORT[sum_pair, sum_pair]; // double sum_pair(const struct pair* src, size_t size);
```

### Managing External Resources in Fix

Some C functions allocate resources that must eventually be freed by another C function. The most famous examples are `malloc` / `free` and `fopen` / `fclose`. If you use `FFI_CALL` from Fix to allocate a resource, you must call the freeing function again using `FFI_CALL` at the end of that resource's lifetime.

To manage such resources, you can use `Std::FFI::Destructor`. A `Destructor a` is a boxed type holding a resource of type `a` together with a destructor of type `a -> IO a`. `Std::FFI::Destructor::make : a -> (a -> IO a) -> IO (Destructor a)` builds one from the two, and `Std::FFI::Destructor::borrow : (a -> b) -> Destructor a -> b` reads the resource. When the Fix compiler deallocates a `Destructor a` from heap memory, it calls the destructor on the resource.

A typical use case is to give `Destructor::make` a pointer to a resource obtained with `malloc` or `fopen`, together with the IO operation that calls `free` or `fclose` on it. This ensures the resource is automatically freed when the `Destructor Ptr` value goes out of scope.

However, using `Destructor` properly is not easy and requires attention to various details. Please also check the functions in the documentation for [`Destructor`](/std_doc/Std.md#Destructor) and [namespace Destructor](/std_doc/Std.md#namespace_Std::FFI::Destructor).

### Managing ownership of Fix's boxed value in a foreign language

[Managing External Resources in Fix](#managing-external-resources-in-fix) explained how to manage resources allocated by C functions (such as `fopen`) in Fix.
This section explains the reverse: how to manage Fix's boxed type values in a foreign language such as C.

The function `Std::FFI::boxed_to_retained_ptr : [a : Boxed] a -> IO Ptr` returns a pointer to a Fix boxed type value.
Also, `Std::FFI::boxed_from_retained_ptr : [a : Boxed] Ptr -> IO a` creates a Fix boxed type value from such a pointer.
Naturally, when creating a boxed type value from a pointer, you must correctly specify (using type annotations, etc.) the type of the value that the pointer points to. Otherwise, the behavior is undefined.

By converting a boxed type value to a pointer, you can pass Fix values to a foreign language.
Then, by exporting a Fix function that applies `boxed_from_retained_ptr` to the passed pointer and uses the resulting value to perform some processing,
you can enable the foreign language to use Fix values.

`Array` is an unboxed type, so wrap an array in a boxed struct such as `Std::Box` to hand it over as a retained pointer.

```
create_fix_array : IO Ptr;
create_fix_array = (
    let arr = Box::make([1,2,3,4,5]);
    arr.boxed_to_retained_ptr
);
FFI_EXPORT[create_fix_array, create_fix_array]; // void* create_fix_array(void); can be called from C.

get_fix_array_element : Ptr -> I64 -> IO I64;
get_fix_array_element = |ptr, idx| (
    let arr : Box (Array I64) = *boxed_from_retained_ptr(ptr);
    pure $ arr.@value.@(idx)
);
FFI_EXPORT[get_fix_array_element, get_fix_array_element]; // int64_t get_fix_array_element(void* ptr, int64_t idx); can be called from C.
```

The lifetime of Fix's boxed type values is managed by a reference counter.
Normally, the increment and decrement of the reference counter is done automatically by the Fix compiler,
but when you create a pointer from a boxed type value using `boxed_to_retained_ptr`, you must do **exactly one** of the following:
- Decrement the reference counter
- Return the responsibility of decrementing the reference counter to the Fix compiler

`Std::FFI::get_funptr_release : [a : Boxed] Lazy a -> Ptr` gives the function pointer, of type `void (*)(void*)`, that decrements the reference counter.
Its argument serves only to name the type to be released, so `|_| undefined("") : T` will do when no value of type `T` is at hand.
Hand that pointer to the foreign language — for example, from an exported function that returns it — and calling it there with the pointer to the value decrements the counter.

To return the responsibility of decrementing the reference counter to the Fix compiler, pass the pointer to `boxed_from_retained_ptr`.

Therefore, when using a Fix value **at most once** on the foreign language side, implement as follows:
- Use `boxed_to_retained_ptr` to get a pointer and pass it to the foreign language.
- When using the value on the foreign function side, pass the pointer to the Fix side and do the work using `boxed_from_retained_ptr`.
- When not using the value on the foreign function side, call the function obtained with `get_funptr_release` from the foreign language side to decrement the reference counter.

However, you may want to use a Fix value multiple times on the foreign language side.
For such cases, there is a way to increase "the number of times you should fulfill (or return) the responsibility".
To do this, obtain a function pointer of type `void (*)(void*)` from `Std::FFI::get_funptr_retain : [a : Boxed] Lazy a -> Ptr` the same way, and have the foreign language call it.

Therefore, when using a Fix value **multiple times** on the foreign language side, implement as follows:
- Use `boxed_to_retained_ptr` to get a pointer and pass it to the foreign language.
- When using the value on the foreign function side, call the function obtained with `get_funptr_retain`, then pass the pointer to the Fix side and do the work using `boxed_from_retained_ptr`.
- When the value is no longer needed on the foreign function side, call the function obtained with `get_funptr_release` to decrement the reference counter.

For example, suppose you use a Fix value N times on the foreign language side.
"The number of times you should fulfill (or return) the responsibility" is initially 1, but since `get_funptr_retain` is called N times, it becomes N+1 in total.
Since `boxed_from_retained_ptr` is called N times, the number of times the responsibility is returned to the Fix side is N times.
The remaining 1 responsibility is fulfilled by calling `get_funptr_release` on the foreign language side.

If the "foreign language" is C++, you can automate the above management by implementing a class that wraps Fix values as follows:
- Member variable
    - `void* ptr;`. Pointer to a Fix boxed type value.
- Constructor
    - Call a Fix function. In that Fix function, `boxed_to_retained_ptr` is performed to get a pointer, and that pointer is stored in the member variable `ptr`.
- Copy constructor
    - Call the function pointer obtained with `Std::FFI::get_funptr_retain` (type `void (*)(void*)`) with `ptr`.
- Destructor
    - Call the function pointer obtained with `Std::FFI::get_funptr_release` (type `void (*)(void*)`) with `ptr`.
- Member functions
    - Call a Fix function with `ptr`. On the Fix side, `boxed_from_retained_ptr` is performed to convert the pointer to a Fix value, and that value is used.

There are also some things to note in the implementation on the Fix side.
- The pointer obtained with `boxed_to_retained_ptr` must be passed to the foreign language side exactly once.
    - To achieve this, processing that exchanges pointers with foreign languages should use `IO`.
        - When calling a Fix function from the foreign language to request a pointer, that Fix function should be an `IO` action (like `create_fix_array` above). By executing the `IO` action returned by `boxed_to_retained_ptr` in it, it is guaranteed that the created pointer is passed to the foreign language only once.
        - When calling an external function from the Fix side to pass a pointer, you should use `FFI_CALL_IO` instead of `FFI_CALL`. Also, you should execute the `IO` action returned by `boxed_to_retained_ptr` and `FFI_CALL_IO` by connecting them with `bind`. If you want to pass a pointer to the foreign language in a pure context, execute that connected `IO` action with `unsafe_perform`.
    - If you don't follow the above, the optimization by the Fix compiler may cause the number of calls to `boxed_to_retained_ptr` and the number of times the pointer is passed to the foreign language to not match.
- The pointer received from the foreign language must be passed to `boxed_from_retained_ptr` exactly once.
    - To achieve this, the Fix function that is called from the foreign language and receives a pointer should be an `IO` action (like `get_fix_array_element` above). By executing the `IO` action returned by `boxed_from_retained_ptr` in it, it is guaranteed that the received pointer is converted to a Fix value only once.
    - If you don't follow the above, the optimization by the Fix compiler may cause the number of times the pointer is received from the foreign language and the number of calls to `boxed_from_retained_ptr` to not match.
- Fix's reference counting is not thread-safe by default. Therefore, if you distribute a pointer received from Fix to multiple threads on the foreign language side, data races may occur regarding the increment and decrement of the reference counter.
    - To avoid this, get the pointer with `Std::FFI::pack_for_thread` in place of `boxed_to_retained_ptr`. `Std::FFI::pack_for_thread` sets the reference counting to thread-safe mode. See [Multithreading](#multithreading).

### Accessing fields of Fix's struct value from C

Assume that you have a *boxed* struct type
```
type Vec = box struct { x : CDouble, y : CDouble };
```
and a C program
```
struct Vec {
    double x;
    double y;
};

void access_vec(struct Vec *v) {
    // Read `v->x` and `v->y`. To write through the pointer, borrow it from `mutate_boxed` instead.
}
```

If you want to access to the fields `x` and `y` of Fix's object `vec` from C side, `Std::FFI::borrow_boxed : [a : Boxed] (Ptr -> b) -> a -> b` will be useful: 
`vec.borrow_boxed(|p| FFI_CALL[() access_vec(Ptr), p])` will allows `access_vec` on work on `vec.@x` and `vec.@y`.

NOTE: 
At least in the current version of Fix, the memory layout of Fix's struct is determined by the default behaviour of LLVM, and as long as I know it is equivalent to C's struct memory layout. 
In a future version, the situation may be changed. I may introduce a specifier (suppose it is written as `expr_c`) for a programmer to assure that the layout is equivalent to C, and the struct layout with no `expr_c` specifier may be optimized (e.g., reorder field ordering).

### Accessing elements of Fix's array from C

An array keeps its elements in a heap buffer, and the following functions hand a pointer to the first element of that buffer to a callback.

- `Std::Array::borrow_elements : (Ptr -> b) -> Array a -> b` borrows the array for read-only access.
- `Std::Array::mutate_elements : (Ptr -> IO b) -> Array a -> (Array a, b)` clones the array first if it is shared, so the callback may write through the pointer. It returns the mutated array paired with the callback's result.
- `Std::Array::mutate_elements_io` is the variant to use when you are already in an `IO` context.

The pointer is valid only while the callback runs, so do not store it.

```
// Overwrite the elements of a byte array with `c`, using C's `memset`.
fill_bytes : U8 -> Array U8 -> Array U8;
fill_bytes = |c, arr| (
    let n = arr.@size.c_size_t;
    let (arr, _) = arr.mutate_elements(|p|
        pure $ FFI_CALL[Ptr memset(Ptr, CInt, CSizeT), p, c.c_int, n]
    );
    arr
);

// Tell whether a byte array contains `c`, using C's `memchr` on a read-only borrow.
contains_byte : U8 -> Array U8 -> Bool;
contains_byte = |c, arr| (
    let n = arr.@size.c_size_t;
    let found = arr.borrow_elements(|p|
        FFI_CALL[Ptr memchr(Ptr, CInt, CSizeT), p, c.c_int, n]
    );
    found != nullptr
);
```

## Multithreading

Fix has no function that starts a thread or creates a lock. A multi-threaded program uses the [FFI](#foreign-function-interface-ffi) to drive a threading library such as pthread. [fixlang-asynctask](https://github.com/tttmmmyyyy/fixlang-asynctask) is a reference implementation, providing asynchronous tasks and a shared variable on top of pthread.

Enable multi-threading with the `--threaded` compiler option or the `threaded` field of the project file. It adds a check of each object's mode to every reference counting operation, which lowers the run-time performance of the program. Leave it off for a single-threaded program.

The setting belongs to the project being built. When a library needs multi-threading, turn it on in the project of the program that uses the library. Building a program that calls `Std::FFI::pack_for_thread` with multi-threading off fails.

A Fix value reaches another thread as a pointer. Handing a value over goes as follows.

- `Std::FFI::pack_for_thread : a -> IO Ptr` puts the reference counters of all values reachable from a value into multi-threaded mode, in which they are updated atomically, and returns a retained pointer to the value. Pass the pointer to the threading library with `FFI_CALL_IO`.
- From the entry point of the thread, call a Fix function exported by `FFI_EXPORT` and give it the pointer. `Std::FFI::unpack_from_thread : Ptr -> IO a` takes the value from the pointer.
- To release or retain the pointer, the foreign language calls the function pointers that `Std::FFI::get_funptr_release_for_thread` and `Std::FFI::get_funptr_retain_for_thread` return.
- To send a value on to another thread, pass it through `Std::FFI::pack_for_thread` again, even if the value came from another thread. Such a value is in multi-threaded mode when it arrives, but an operation in the receiving thread can return it to single-threaded mode.

The pointer carries the responsibility for the reference count described in [Managing ownership of Fix's boxed value in a foreign language](#managing-ownership-of-fixs-boxed-value-in-a-foreign-language).

While another thread holds a reference to a value, the value is shared, so a function such as `Std::Array::set` copies it instead of updating it in place.

A call of a Fix function must run on one thread from its start to its end. A foreign function called during it, such as one of a coroutine library that switches stacks, must not resume the call on another thread. Doing so is undefined behavior.

### Checking for data races

`--sanitize thread`, or the `sanitize` field of the project file, builds the program with
[ThreadSanitizer](https://clang.llvm.org/docs/ThreadSanitizer.html), which reports a data race when one occurs while
the program runs, so that you can check that every value another thread reaches has been handed over
through `Std::FFI::pack_for_thread`.

`fix run` runs the program the way ThreadSanitizer needs. Run a program built by `fix build` as
follows on Linux, where ThreadSanitizer requires address space layout randomization to be off:

```
setarch $(uname -m) -R ./a.out
```

## WebAssembly (Experimental)

Fix builds a program into WebAssembly for the target `wasm32-unknown-emscripten`, which runs in a web browser and in [Node](https://nodejs.org/). Name the target with the `--target` compiler option or the `target` field of the project file:

```
fix build --target wasm32-unknown-emscripten
```

```toml
[build]
target = "wasm32-unknown-emscripten"
```

The build needs [Emscripten](https://emscripten.org/) 7.0.5 or later. Install it with emsdk, and load `emsdk_env.sh` so that `emcc` is on the `PATH`:

```
git clone https://github.com/emscripten-core/emsdk.git
cd emsdk
./emsdk install latest
./emsdk activate latest
source ./emsdk_env.sh
```

`fix build` writes a `.wasm` file holding the program, and beside it the files the `--wasm-output` option or the `wasm_output` field of the project file chooses:

- `js` (the default): JavaScript that runs the program in Node or in a web page that loads it. The program sees a file system that Emscripten keeps in memory, which is empty when the program starts.
- `node`: JavaScript that runs the program in Node, where the program reads and writes the files of the machine. It does not run in a web browser.
- `html`: the JavaScript of `js`, and an HTML page that runs it when a web browser opens the page. Open the page through a web server, such as the one `python3 -m http.server` starts, because a web browser refuses to load the `.wasm` file for a page opened as a local file.

A build for the machine the compiler runs on ignores the `wasm_output` field, so a project built natively can keep it for the builds given `--target`. Giving the `--wasm-output` option to such a build is an error.

`-o` names the file of the chosen kind as it is given, and the other files are named after it without its extension. For example, `fix build --target wasm32-unknown-emscripten --wasm-output html -o app.html` writes `app.html`, `app.js` and `app.wasm`. Keep the files side by side, because the JavaScript loads the `.wasm` file from the directory it is in.

The JavaScript is a CommonJS script. In a project whose `package.json` has `"type": "module"`, Node reads a `.js` file as an ES module, so give the file the extension `.cjs`, as in `-o app.cjs`.

`fix run` and `fix test` build the program as `node` builds it, and run it with the `node` command, which has to be on the `PATH`. The program sees the files of the machine, the environment variables of the `fix` process, and the arguments given to it, as a native program does.

A program run in Node gets the environment variables of the Node process, whichever kind it was built as.

To run in Node a program that reads the standard input, build the kind `node`. The JavaScript of `js` hands the program an input that is text, and reading a pipe that has nothing to give yet fails.

A program built for WebAssembly cannot use these settings, and a build that names one of them fails: `threaded`, linking object files (`objects`), linking a library that Emscripten does not provide (`static_links`, `dynamic_links`), `preliminary_commands`, and a dynamic library as the output (`output_type`). Emscripten provides the libraries `c`, `dl`, `m`, `pthread` and `rt`, and a build links them as a native build does. A build drops `backtrace`, `sanitize` and `memcheck` with a warning, so that a project written for a native build also builds for WebAssembly.

The memory of a program built for WebAssembly grows as the program allocates, up to 2 GiB. A program that allocates more than its memory can hold stops with an error. The stack of the program has 8 MiB.

`Std::Debug::consumed_time_while_io` and `Std::Debug::consumed_time_while_lazy` measure the time that passes in a program built for WebAssembly, because it cannot read the processor time it uses.

A tail call in a program built for WebAssembly may take stack, so a loop that runs many times, such as a `loop_m` of ten million iterations, may run out of stack. Build such a program with `-O max`, which turns most of these loops into ones that take no stack. Functions that call each other in turn may run out of stack at `-O max` as well, so write a long repetition with `loop` or `loop_m`.

The C types of `Std::FFI` follow the target: `CLong`, `CUnsignedLong` and `CSizeT` are 32 bits wide in a program built for WebAssembly.

## `eval` syntax

The expression `eval {expr0}; {expr1}` evaluates both `{expr0}` and `{expr1}`, and returns the value of `{expr1}`.

Fix may omit the evaluation of unnecessary expressions during optimization. For example, in a program like:
```
main : IO () = (
    let x = 1 + 2;
    println("Hello, World!");
);
```
the evaluation of `x = 1 + 2` does not affect the program's behavior, so the Fix compiler may omit this evaluation.

The `eval` syntax is used to instruct the Fix compiler not to omit the evaluation of expressions.

This syntax is primarily used for debugging purposes.
For example, `debug_eprint : String -> ()` is a function that outputs a message to standard error without using the `IO` monad.
This function should be used with the `eval` syntax like:
```
my_add : I64 -> I64 -> I64 = |x, y| (
    let z = x + y
    eval debug_eprint("The sum is: " + z.to_string);
    z
);
```
In this example, the call to `debug_eprint(...)` does not affect the result of `my_add`, but using `eval` guarantees that the message will be output.

Notes:
- If a program does not use the result of the entire `eval` expression (i.e., the result of `{expr1}`), the Fix compiler may omit the entire `eval` expression, resulting in `{expr0}` not being evaluated.
- Currently, the evaluation order of `{expr0}` and `{expr1}` is not guaranteed.
- As long as the `eval` expression is necessary for the program execution, the compiler guarantees that `{expr0}` will be evaluated at least once, but it does not guarantee how many times it will be evaluated. For example:
```
truth : I64 = eval debug_println("evaluated"); 42;
```
For code like this, there is no guarantee whether "evaluated" will be output every time `truth` is referenced, or only once when it is first referenced.

The `--skip-eval` compiler option and the `skip_eval` field of the project file compile `eval {expr0}; {expr1}` as `{expr1}`, leaving `{expr0}` unevaluated.

This is the setting for taking a debugging `eval` out of a build. Write `eval debug_println(...)` while developing, and turn this on to stop the output without editing the source.

## Runtime errors

Some operations, such as reading an array outside its range and `undefined`, print an error message and stop the program.

Which error stops the program, and at which point, depends on the compiler's optimizations.

- When a computation can fail with two or more errors, which of them stops the program is not guaranteed.
- The program may stop before it reaches the operation that fails.
- An error in a value that is not used may not happen (see [`eval` syntax](#eval-syntax)).
- The order between a pure computation and an IO action is not guaranteed. What is guaranteed is the order among IO actions, and that an IO action using the value of a failed computation is not performed.

A program that runs to its end without an error never stops with one.

## Substitute Pattern

This section explains a phenomenon that can be considered one of Fix's weaknesses and the "substitute pattern" as a workaround.

Consider a situation where you have the following type definition:
```
type MyType = struct {
    field1: Array I64,
    field2: Array I64,
    ... // many other fields
};
```

Also, suppose you have the following function:
```
modify_array : Array I64 -> Array I64;
```

Assume that `modify_array` is implemented to modify the given `Array I64` in-place (when it is unique).

If you have a value `x` of type `MyType` and want to modify its `field1` with `modify_array`, you can write:
```
x.mod_field1(modify_array)
```

When this code is executed on an `x` with a unique `field1`, the `field1` is modified in-place as expected.

Next, consider the following function:
```
modify_arrays : (Array I64, Array I64) -> (Array I64, Array I64);
```

This function is also assumed to be implemented to modify the two given `Array I64` values in-place (when they are unique).

Now, if you want to modify both `field1` and `field2` of `x: MyType` simultaneously with `modify_arrays`, how should you write it?

There is no built-in function like `mod_field1_and_field2`.
Therefore, you might consider writing something like this:
```
let (field1, field2) = modify_arrays((x.@field1, x.@field2));
x.set_field1(field1).set_field2(field2)
```

However, in this code, even if `field1` and `field2` of `x` were originally unique, copies may be created inside `modify_arrays`.
This is because the name `x` is still used after `modify_arrays`.
As a result, `x` and the array values reachable from it must remain unchanged even **after** the call to `modify_arrays`,
which means `modify_arrays` is not allowed to directly edit the memory regions pointed to by `x.@field1` and `x.@field2`.

One way to avoid this problem is to temporarily exchange `field1` and `field2` of `x` with substitute values (here we use empty arrays), and pass the extracted arrays to `modify_arrays`.
```
let (x, arr1) = x[^field1].ixchg([]); // exchange field1 with an empty array
let (x, arr2) = x[^field2].ixchg([]); // exchange field2 with an empty array
let (arr1, arr2) = modify_arrays((arr1, arr2));
x.set_field1(arr1).set_field2(arr2) // restore field1 and field2 to the original x
```

This method is only effective when there exists a value that can be used as a "substitute value" for the type of `field1` and `field2` (here `Array I64`) (here, the empty array `[]`).
If this is not the case, consider changing the type of `field1` and `field2` to an `Option` type or similar, and using `none()` as the substitute value.

## Operator and Syntax Precedence

The precedence and associativity of operators and some syntax in Fix are shown in the following table.

* Operators with higher precedence bind more tightly.
    * For example, `*` (binary operator) has higher precedence than `+`, so the expression `x + y * z` is interpreted as `x + (y * z)`.
* When multiple operators with the same precedence appear, they bind according to their associativity.
    * For example, `+` (binary operator) and `-` (binary operator) have the same precedence and are left-associative, so the expression `x - y + z` is interpreted as `(x - y) + z`.
* The index syntax `[...]` has special associativity.
    * Both `x[i]` and `x[i][j]` are valid expressions, but `x[i][j]` does not match `(x[i])[j]`.
    * Also, `x[i][j]` does not match `x([i][j])` (in fact, `[i][j]` is not an expression).
    * `x` and the consecutive sequence of `[...]` that follows form a single expression.
* The index syntax `[...]` and the dot syntax `.` have the same precedence and are left-associative.
    * Therefore, `x.f[i].iget` is interpreted as `((x.f)[i]).iget`.

<table>
    <thead>
        <tr>
            <th>Precedence</th>
            <th>Symbol</th>
            <th>Type</th>
            <th>Associativity</th>
            <th>Description</th>
        </tr>
    </thead>
    <tbody>
        <tr>
            <td>11</td>
            <td>(...)</td>
            <td>postfix</td>
            <td>left</td>
            <td>Function application: <code>f(x,y)</code></td>
        </tr>
        <tr>
            <td>10</td>
            <td>[...]</td>
            <td>postfix</td>
            <td>special</td>
            <td>Index syntax: <code>x[i][^field]</code> = <code>|a| x.(act_at_index(i) $ act_field $ a)</code></td>
        </tr>    
        <tr>
            <td>10</td>
            <td>.</td>
            <td>binary</td>
            <td>left</td>
            <td>Right-to-left function application: <code>x.f</code> = <code>f(x)</code></td>
        </tr>
        <tr>
            <td>9</td>
            <td>*</td>
            <td>prefix</td>
            <td>right</td>
            <td>Monadic bind: <code>Std::Monad::bind</code></td>
        </tr>
        <tr>
            <td>8</td>
            <td>&lt;&lt;</td>
            <td>binary</td>
            <td>left</td>
            <td>Right-to-left function composition: <code>g &lt;&lt; f</code> = <code>|x| g(f(x))</code> (<code>Std::compose</code>)</td>
        </tr>
        <tr>
            <td>8</td>        
            <td>&gt;&gt;</td>
            <td>binary</td>
            <td>left</td>
            <td>Left-to-right function composition: <code>(f &gt;&gt; g)(x)</code> = <code>|x| g(f(x))</code> (<code>Std::compose</code>)</td>
        </tr>
        <tr>
            <td>7</td>        
            <td>-</td>
            <td>prefix</td>
            <td>right</td>
            <td>Negation of number: <code>Std::Neg::neg</code></td>
        </tr>
        <tr>
            <td>7</td>        
            <td>!</td>
            <td>prefix</td>
            <td>right</td>
            <td>Logical NOT: <code>Std::Not::not</code></td>
        </tr>
        <tr>
            <td>6</td>        
            <td>*</td>
            <td>binary</td>
            <td>left</td>
            <td>Multiplication of numbers: <code>Std::Mul::mul</code></td>
        </tr>
        <tr>
            <td>6</td>        
            <td>/</td>
            <td>binary</td>
            <td>left</td>
            <td>Division of numbers: <code>Std::Div::div</code></td>
        </tr>
        <tr>
            <td>6</td>        
            <td>%</td>
            <td>binary</td>
            <td>left</td>
            <td>Remainder of division: <code>Std::Rem::rem</code></td>
        </tr>
        <tr>
            <td>5</td>        
            <td>+</td>
            <td>binary</td>
            <td>left</td>
            <td>Addition of numbers: <code>Std::Add::add</code></td>
        </tr>
        <tr>
            <td>5</td>        
            <td>-</td>
            <td>binary</td>
            <td>left</td>
            <td>Subtraction of numbers: <code>Std::Sub::sub</code></td>
        </tr>
        <tr>
            <td>4</td>        
            <td>==</td>
            <td>binary</td>
            <td>left</td>
            <td>Equality comparison: <code>Std::Eq::eq</code></td>
        </tr>
        <tr>
            <td>4</td>        
            <td>!=</td>
            <td>binary</td>
            <td>left</td>
            <td><code>x != y</code> = <code>!(x == y)</code></td>
        </tr>
        <tr>
            <td>4</td>        
            <td>&lt;=</td>
            <td>binary</td>
            <td>left</td>
            <td>Less-than-or-equal-to comparison: <code>Std::LessThanOrEq::less_than_or_eq</code></td>
        </tr>
        <tr>
            <td>4</td>        
            <td>&gt;=</td>
            <td>binary</td>
            <td>left</td>
            <td><code>x &gt;= y</code> = <code>y &lt;= x</code></td>
        </tr>
        <tr>
            <td>4</td>        
            <td>&lt;</td>
            <td>binary</td>
            <td>left</td>
            <td>Less-than comparison: <code>Std::LessThan::less_than</code></td>
        </tr>
        <tr>
            <td>4</td>        
            <td>&gt;</td>
            <td>binary</td>
            <td>left</td>
            <td><code>x &gt; y</code> = <code>y &lt; x</code></td>
        </tr>
        <tr>
            <td>3</td>        
            <td>&amp;&amp;</td>
            <td>binary</td>
            <td>right</td>
            <td>Short-circuit logical AND: <code>x &amp;&amp; y</code> = <code>if x { y } else { false }</code></td>
        </tr>
        <tr>
            <td>2</td>        
            <td>||</td>
            <td>binary</td>
            <td>right</td>
            <td>Short-circuit logical OR: <code>x || y</code> = <code>if x { true } else { y }</code></td>
        </tr>
        <tr>
            <td>1</td>
            <td>$</td>
            <td>binary</td>
            <td>right</td>
            <td>Right-associative function application: <code>f $ g $ x</code> = <code>f(g(x))</code></td>
        </tr>
        <tr>
            <td>0</td>
            <td>;;</td>
            <td>binary</td>
            <td>right</td>
            <td>Conjunction of monadic actions: <code>m0;; m1</code> = <code>let _ = *m0; m1</code></td>
        </tr>
    </tbody>
</table>


# Compiler and Tool Features

The Fix compiler and various tools are provided through the `fix` command. This section describes the features and specifications of the `fix` command.

## Passing Arguments to Programs

You can pass command-line arguments to your Fix program by adding them after `--` in the `fix run` command:

```bash
fix run -- arg1 arg2 arg3
```

These arguments can be accessed from your program using the `get_args : IO (Array String)` function from the standard library. For example:

```fix
module Main;

main : IO ();
main = (
    let args = *get_args;
    args.to_string.println
);
```

Running `fix run -- hello world` with the above program will output:

```
["path/to/executable", "hello", "world"]
```

Note that the first element of the array is the path to the executable itself, following the convention of C and many other programming languages.

## Project file

A project file is a TOML file which contains information about a Fix project, such as: 

- The project name, version or author, etc.,
- Which Fix source files are included in the project,
- Dependencies to the other Fix projects,
- Non-Fix programs (such as object files, static or dynamic libraries) to be linked,
- Commands to be executed before the compilation,
- Commands to be executed by `fix clean`.

The project file should have a name "fixproj.toml".
Many features of the "fix" command look for the project file in the current directory, and use the information in it when they find one.
Moreover, some subcommands (e.g., "fix deps", "fix docs" or "fix language-server") require the project file to be present.

"fix init" command generates [a template project file](./src/docs/project_template.toml).
This file contains a list of available fields (almost all of which are commented out by default), examples, and explanations, so please refer to it.

### About Duplicated Build Settings

When building a Fix program, settings can be specified in the following locations:

(In order of priority, from highest to lowest)
- Compiler options
- `build.test` section of the project file ("fixproj.toml")
    - This only affects the `fix test` command.
- `build` section of the project file ("fixproj.toml")
- `build` section of the dependent library's project file ("fixproj.toml")

When the same setting is specified in multiple locations, how the final setting value is determined varies depending on the setting item. There are the following patterns:
- (Overwrite) Overwritten by the setting in the location with higher priority (e.g., optimization level).
- (Merge) All setting values are merged (e.g., list of source files).

Additionally, some settings specified in a dependent library's project file have no effect on the main project's build at all.

The following table shows how each setting is handled.

- Field: Field name in "fixproj.toml"
- Option: Option name for the `fix` command
- Type: Whether settings with higher priority overwrite or are merged
- Dependent Project: Whether settings in a dependent library's project file affect the main project's build

<table>
    <thead>
        <tr>
            <th>Field</th>
            <th>Option</th>
            <th>Type</th>
            <th>Dependent Project</th>
            <th>Description</th>
        </tr>
    </thead>
    <tbody>
        <tr>
            <td>files</td>
            <td>-f, --file</td>
            <td>Merge</td>
            <td>Affects</td>
            <td>Source files</td>
        </tr>
        <tr>
            <td>objects</td>
            <td>-b, --object</td>
            <td>Merge</td>
            <td>Affects</td>
            <td>Object files to be linked</td>
        </tr>
        <tr>
            <td>static_links</td>
            <td>-s, --static-link</td>
            <td>Merge</td>
            <td>Affects</td>
            <td>Static libraries to be linked</td>
        </tr>
        <tr>
            <td>dynamic_links</td>
            <td>-d, --dynamic-link</td>
            <td>Merge</td>
            <td>Affects</td>
            <td>Dynamic libraries to be linked</td>
        </tr>
        <tr>
            <td>library_paths</td>
            <td>-L, --library-paths</td>
            <td>Merge</td>
            <td>Affects</td>
            <td>Library search paths</td>
        </tr>
        <tr>
            <td>ld_flags</td>
            <td>--ld-flags</td>
            <td>Merge</td>
            <td>Affects</td>
            <td>Linker flags</td>
        </tr>
        <tr>
            <td>preliminary_commands</td>
            <td>None</td>
            <td>Merge</td>
            <td>Affects</td>
            <td>Commands to be executed before compilation</td>
        </tr>
        <tr>
            <td>target</td>
            <td>--target</td>
            <td>Overwrite</td>
            <td>Does not affect</td>
            <td>Target triple to build the program for. Unset builds it for the machine the compiler runs on. See <a href="#webassembly-experimental">WebAssembly</a>.</td>
        </tr>
        <tr>
            <td>wasm_output</td>
            <td>--wasm-output</td>
            <td>Overwrite</td>
            <td>Does not affect</td>
            <td>What <code>fix build</code> writes beside the <code>.wasm</code> file for a WebAssembly target: <code>node</code>, <code>js</code> or <code>html</code>. See <a href="#webassembly-experimental">WebAssembly</a>.</td>
        </tr>
        <tr>
            <td>threaded</td>
            <td>--threaded</td>
            <td>Merge (OR)</td>
            <td>Does not affect</td>
            <td>Enable multi-threading</td>
        </tr>
        <tr>
            <td>sanitize</td>
            <td>--sanitize</td>
            <td>Overwrite</td>
            <td>Does not affect</td>
            <td>Sanitizer to instrument the program with</td>
        </tr>
        <tr>
            <td>debug</td>
            <td>-g, --debug</td>
            <td>Merge (OR)</td>
            <td>Does not affect</td>
            <td>Generate debugging information</td>
        </tr>
        <tr>
            <td>opt_level</td>
            <td>-O, --opt-level</td>
            <td>Overwrite</td>
            <td>Does not affect</td>
            <td>Optimization level</td>
        </tr>
        <tr>
            <td>output</td>
            <td>-o, --output</td>
            <td>Overwrite</td>
            <td>Does not affect</td>
            <td>Output file path. The field names the file <code>fix build</code> writes. <code>fix run</code> and <code>fix test</code> build an executable in a temporary place and run it; giving them <code>-o</code> keeps that executable at the path it names, which is how the program a failing test ran is kept for a debugger.</td>
        </tr>
        <tr>
            <td>output_type</td>
            <td>--output-type</td>
            <td>Overwrite</td>
            <td>Does not affect</td>
            <td>Output file type (executable/dynamic library). It is what <code>fix build</code> produces; <code>fix run</code> and <code>fix test</code> build an executable, and the <code>--output-type</code> option is available on <code>fix build</code> alone.</td>
        </tr>
        <tr>
            <td>backtrace</td>
            <td>--backtrace</td>
            <td>Merge (OR)</td>
            <td>Does not affect</td>
            <td>Generate backtrace</td>
        </tr>
        <tr>
            <td>disable_cpu_features</td>
            <td>--disable-cpu-feature</td>
            <td>Merge</td>
            <td>Does not affect</td>
            <td>CPU features to be disabled</td>
        </tr>
        <tr>
            <td>no_runtime_check</td>
            <td>--no-runtime-check</td>
            <td>Overwrite</td>
            <td>Does not affect</td>
            <td>Disable runtime checks. <code>fix test</code> reads it from the <code>build.test</code> section, which defaults to keeping the checks.</td>
        </tr>
        <tr>
            <td>check_integer_operations</td>
            <td>--check-integer-operations</td>
            <td>Overwrite</td>
            <td>Does not affect</td>
            <td>Stop the program on a signed integer overflow, on a shift by an amount outside the width of its type, or on a conversion of a floating-point value to an integer type that does not hold it. <code>fix test</code> reads it from the <code>build.test</code> section, or from <code>build</code> when <code>build.test</code> does not set it.</td>
        </tr>
        <tr>
            <td>skip_eval</td>
            <td>--skip-eval</td>
            <td>Overwrite</td>
            <td>Does not affect</td>
            <td>Skip the evaluation instructed by the <code>eval</code> syntax. <code>fix test</code> reads it from the <code>build.test</code> section, which defaults to keeping the evaluation.</td>
        </tr>
    </tbody>
</table>

Note:
The Fix build system compiles all the projects of a build as a single set of compilation units, so a setting such as the optimization level or the generation of debugging information takes one value across the whole build. The compiler options and the main project's project file decide that value.

## Security

`fix build`, as well as `fix run` and `fix test`, can run code written by the authors of a project and its dependencies. `fix clean` can run code written by the authors of the project. Run them only when you trust the project and its dependencies.

`fix check`, `fix deps add`, `fix deps install`, `fix deps update`, `fix docs`, `fix edit explicit-import` and the language server are specified to run no arbitrary code.

Build and run a project you are not sure you can trust inside a sandbox, such as a Docker container.

Fix 1.3.0 to 1.6.0-beta.1 asked the user to approve the `preliminary_commands` on `fix build`, `fix run` and `fix test`. The feature was removed for these reasons:

- Approving was tedious, and easily became a formality.
- A project has ways other than the `preliminary_commands` to run any command, and believing that `fix build` is safe because of the approval is more dangerous.

## Managing dependencies

Dependencies of a Fix project are represented by [[dependencies]] elements in the "fixproj.toml" file.
The following is an example of adding two dependencies: "hash" in the remote repository and "mylib" in the local repository.

```
[[dependencies]]
name = "hash"
version = "0.1.0"
git = { url = "https://github.com/tttmmmyyyy/fixlang-hash.git" }

[[dependencies]]
name = "mylib"
version = "*"
path = "/path/to/mylib"
```

Here, the notation `version = "0.1.0"` means that it requires version "0.1.0" or other versions that are SemVer compatible with it.
The definition of SemVer compatibility is the same as that of Cargo. See https://doc.rust-lang.org/cargo/reference/resolver.html#semver-compatibility for details.

You can add dependencies manually by adding [[dependencies]] elements, or by using "fix deps add {name}@{ver-req}" command.
The "fix deps add" command searches the specified Fix project from "registry file"s, and add the dependency to the project file if it is found.
The default registry file is managed in [this repo](https://github.com/tttmmmyyyy/fixlang-registry).
You can add other registry files by specifying them in the [configuration file](#configuration-file).
To list all available projects registered in the registry files, use "fix deps list" command.

### Pinning to a specific commit or tag

For git dependencies, you can pin to a specific commit hash or tag by specifying `rev` or `tag` in the `git` field:

```
# Pin to a specific commit hash
[[dependencies]]
name = "math"
git = { url = "https://github.com/tttmmmyyyy/fixlang-math.git", rev = "7602fba" }

# Pin to a specific tag
[[dependencies]]
name = "math"
git = { url = "https://github.com/tttmmmyyyy/fixlang-math.git", tag = "v1.0.0" }
```

When `rev` or `tag` is specified, the dependency resolver uses only the version at that commit instead of searching for the latest compatible version.
You can also specify `version` together with `rev` or `tag` to verify that the pinned version satisfies the given version requirement:

```
[[dependencies]]
name = "math"
version = "1.1"
git = { url = "https://github.com/tttmmmyyyy/fixlang-math.git", rev = "7602fba" }
```

Note:
- `rev` and `tag` cannot be specified at the same time.
- Pinning with `rev` or `tag` only applies to direct dependencies. If a transitive (indirect) dependency specifies `rev` or `tag`, it will be ignored with a warning.
- Running `fix deps update` will not change the resolved version for pinned dependencies.

### Test dependencies

Dependencies that are only needed for testing can be specified using [[test_dependencies]] elements.
These dependencies are used by `fix test`, `fix docs`, and `fix language-server` subcommands, but not by `fix build` or `fix run`.

```
[[test_dependencies]]
name = "test-helper"
version = "*"
git = { url = "https://github.com/example/test-helper.git" }
```

Test dependencies are managed in a separate lock file named "fixdeps.test.lock". You can manage test dependencies using the `--test` flag:

- `fix deps add --test {name}@{ver-req}` - Add a test dependency
- `fix deps update --test` - Update the test lock file
- `fix deps install --test` - Install test dependencies

Note that the same project cannot be specified as a dependency in both [[dependencies]] and [[test_dependencies]] sections.

### Lock files

As mentioned above, the [[dependencies]] element specifies a range of versions, not a specific version, for each dependency.
Specific version (commit) to use for each dependency is written in the "fixdeps.lock" file.
This file is automatically generated when you run the "fix deps add" command, and you can update it to use a newer version by running the "fix deps update" command.

When test dependencies are present, an additional lock file "fixdeps.test.lock" is created which includes both regular and test dependencies.

The "fix deps install" command installs the dependencies written in the "fixdeps.lock" file into the ".fixlang/deps" directory.
This command is automatically called from "fix build" or "fix run" command.

## Configuration file

You can specify the bahavior of "fix" command by a configuration file named ".fixconfig.toml" in the home directory.

The fields allowed in the configuration file are as follows:

```
# URLs / paths to the registry files.
# "fix deps add {proj-name}@{ver-req}" command will search the project in the registry files from the first to the last, and if found, adds "[[dependencies]]" section to the project file at the current directory.
# The default registry "https://raw.githubusercontent.com/tttmmmyyyy/fixlang-registry/refs/heads/main/registry.toml" is implicitly added to the end of the list.
registries = [
    "https://first-searched-registry.com/registry.toml",
    "https://second-searched-registry.com/registry.toml",
    "/path/to/my_registry.toml"
]

# The directory of the project "fix repl" loads when it is started outside a project (see "REPL (Experimental)"). A relative path is taken from the home directory.
repl_project = "/path/to/project"
```

## Registry file

A registry file is a TOML file that manages the list of projects referenced when adding dependencies with the `fix deps add` command.

The format of a registry file is as follows:

```
# Project entries (multiple entries allowed)
[[projects]]
# Project name (required). This is the name specified in "fix deps add {proj-name}@{ver-req}".
name = "fixlang-myproject"
# Git repository URL of the project (required).
git = "https://github.com/example/fixlang-myproject"
# Description of the project (optional). Shown in the output of "fix deps list".
description = "An example Fix project."

[[projects]]
name = "fixlang-anotherproject"
git = "https://github.com/example/fixlang-anotherproject"
```

To use a registry file you created, add its URL or file path to the `registries` field in the [configuration file](#configuration-file).

The default registry file is `https://raw.githubusercontent.com/tttmmmyyyy/fixlang-registry/refs/heads/main/registry.toml`, managed in [this repository](https://github.com/tttmmmyyyy/fixlang-registry). This default registry is implicitly added to the end of the `registries` list in the configuration file.

## Deprecation

Library authors can mark a global value or a trait member as **deprecated** with the `DEPRECATED[{target_path}, "{message}"];` pragma. References to a deprecated item produce a compiler warning carrying the author's message; compilation continues unless deprecation warnings are explicitly promoted to errors.

```
old_func : I64 -> I64;
old_func = |x| x + 1;
DEPRECATED[old_func, "Use `new_func` instead."];

new_func : I64 -> I64;
new_func = |x| x + 2;
```

`DEPRECATED[...]` may be written at:

- the top level of a file,
- inside `namespace { ... }`,
- inside `trait { ... }`.

The `target_path` is interpreted as a **path relative to the surrounding container** (top-level file, namespace, or trait body). Only items reachable as a child of that container can be deprecated. Absolute paths (starting with `::`) are rejected.

```
namespace Foo {
    bar : I64 -> I64;
    bar = |x| x + 1;
    DEPRECATED[bar, "Removed in next release."];   // bare name OK
}

trait a : MyTrait {
    old_method : a -> String;
    DEPRECATED[old_method, "Use `new_method` instead."];   // bare name OK

    new_method : a -> String;
}

// Refer to a trait member from outside the trait body using a path:
DEPRECATED[MyTrait::old_method, "Use `new_method` instead."];
```

Two CLI flags control how deprecation diagnostics are surfaced:

- `--allow-deprecated`: suppress deprecation warnings entirely.
- `--deny-deprecated`: promote deprecation warnings to errors (compilation fails on any use of a deprecated item).

The two flags are mutually exclusive.

In the LSP, deprecation warnings are published with `DiagnosticSeverity.WARNING` and `DiagnosticTag.DEPRECATED`, so editors typically render uses of deprecated items with a strikethrough.

## Tests

`fix test` runs the tests of a project, each in its own process, and reports the results. The following are run as tests if they are in a file listed in the `build` or `build.test` section of the project file:

- `Test::test : IO ()`
- Global values of type `IO ()` specified by `TEST[...]` pragmas (see [Declaring tests with `TEST` (Experimental)](#declaring-tests-with-test-experimental))
- Fix examples, i.e., code blocks marked `fix` in comments (see [Fix examples in comments (Experimental)](#fix-examples-in-comments-experimental))

The files listed in the `build.test` section are compiled in addition to those listed in the `build` section.

A test passes if its program exits with status 0. A failed `assert_eq`, `undefined`, or an out-of-range index makes the test fail. The output of a test (standard output and standard error) is shown if the test fails, and also if it passes when `--show-output` is given.

The report of `fix test` looks like this:

```
test Test::test ... ok
test Lib::parse_empty ... FAILED
doc test lib.fix:5 ... ok
doc test lib.fix:23 ... ignored

---- Lib::parse_empty (lib.fix:40) ----
The program ended with signal: 6 (SIGABRT) (core dumped).
Assertion failed!: parse("")

failures:
    Lib::parse_empty

test result:   2 passed, 1 failed, 1 ignored.
    tests:     1 passed, 1 failed, 0 ignored.
    doc tests: 1 passed, 0 failed, 1 ignored.
```

The name of a test is the full name of its value (`Test::test`, `Lib::parse_empty`). The name of a Fix example is the file and the line where it starts (`lib.fix:5`).

The following options control which tests run and how:

- `--doc` runs only the Fix examples, and `--no-doc` runs only the other tests.
- `--filter <text>` runs only the tests whose names contain `<text>`, for example `fix test --filter Lib::parse_`. If it is given more than once, the tests that match any of the texts are run.
- `--exact` makes `--filter` match the full name of a test.
- `--test-threads <n>` runs up to `<n>` tests in parallel. The default is the number of CPUs. If your tests write to the same file, use a different file for each test, or run them with `--test-threads 1`.
- `--show-output` also shows the output of the tests that pass. It is shown after all the tests have finished, under a heading naming each test, before the failures.
- Arguments after `--`, as in `fix test -- arg1 arg2`, are passed to every test.
- `-o <path>` runs a single test and saves its executable to `<path>`. Select the test by name, for example `fix test --filter Lib::parse_empty --exact -o a.out`.

`fix test` exits with a non-zero status if any test fails or no tests are selected.

### Declaring tests with `TEST` (Experimental)

This feature is experimental, and its specification may change in a later version.

The `TEST[{value_path}];` pragma declares a global value of type `IO ()` as a test:

```
parse_empty : IO ();
parse_empty = assert_eq(|_|"", parse(""), []);
TEST[parse_empty];
```

`TEST[...]` can be written at the top level of a file or inside `namespace { ... }`. As with `DEPRECATED[...]`, `value_path` is relative to where the pragma is written (see [Deprecation](#deprecation)).

`TEST[{value_path}, ignore];` makes `fix test` skip the test. Use it for tests that access the network or are too slow to run every time.

### Fix examples in comments (Experimental)

This feature is experimental, and its specification may change in a later version.

A comment is read as Markdown, and a fenced code block in any comment whose info string begins with the word `fix` is a Fix example. `fix test` compiles and runs it. An example is usually written in the [documentation comment](#generating-documentation) of what it shows, where `fix docs` shows it too:

```
// Doubles a number.
//
// ```fix
// let x = double(21);
// assert_eq(|_|"", x, 42)
// ```
double : I64 -> I64;
double = |x| 2 * x;
```

An example is written in one of two forms:

- **Source form**: the source of a module. It declares the module `DocTest`, imports what it uses, including the module the comment is written in, and defines `main : IO ()`.
- **Expression form**: an expression of type `IO ()`, which `import` statements may precede.

An example that begins with a `module` declaration is in the source form, and any other example is in the expression form.

For an example in the expression form, `fix test` adds the module declaration, `import Lib;` and the declaration of `main`, and runs the following source, where `Lib` stands for the module the comment is written in. As in any module without an `import` statement for `Std`, the whole of `Std` is imported too, so the expression can use the names of `Lib` and of `Std`:

```
module DocTest;
import Lib;
main : ::Std::IO () = (
    let x = double(21);
    assert_eq(|_|"", x, 42)
);
```

An example passes when its program exits with status 0. A failing `assert_eq`, `undefined` or an index out of range therefore makes the example fail.

To use the names of another module in an example in the expression form, write `import` statements before the expression. They are added to the imports of the module `DocTest`, so an `import` statement for `Std` narrows `Std` as it does in any module (see [More on import statements: filtering entities](#more-on-import-statements-filtering-entities)). Such lines are usually hidden (see below):

```
// ```fix
// # import Shapes::{square};
// assert_eq(|_|"", double(square(3)), 18)
// ```
```

Write an example in the source form to define types or functions:

```
// ```fix
// module DocTest;
// import Lib;
//
// type Pair = (I64, I64);
//
// main : IO () = (
//     let pair : DocTest::Pair = (double(1), double(2));
//     assert_eq(|_|"", pair, (2, 4))
// );
// ```
```

A line of an example whose text begins with `# ` after its indentation is hidden: it is compiled with the `# ` removed, and it is not shown in the documentation `fix docs` generates or in the hover of the language server. A line of `#` alone is a hidden empty line. Hidden lines usually hold the module declaration, the imports and the head of `main`, so that the documentation shows the definitions and how to use them. The following example is shown without its lines starting with `#`:

```
// ```fix
// # module DocTest;
// # import Lib;
// #
// type Pair = (I64, I64);
//
// add_pair : Pair -> I64;
// add_pair = |pair| pair.@0 + pair.@1;
//
// # main : IO () = (
// assert_eq(|_|"", add_pair((1, 2)), 3)
// # );
// ```
```

Marks after `fix`, separated by spaces, change what `fix test` does with an example:

| Info string | What `fix test` does |
| --- | --- |
| `fix` | Compiles the example and runs it. |
| `fix no_run` | Compiles the example (including type checking) without running it. Use it for an example that reads the standard input, touches files or the network, or does not terminate. |
| `fix ignore` | Does nothing. Use it for a fragment that does not compile on its own. |

`fix test` runs the Fix examples of every comment in the files listed in the `build` and `build.test` sections of the project file. The examples are built with the same settings as the other tests, so they can use the test dependencies.

## Generating documentation

`fix docs` subcommand generates documentations (markdown files) for a Fix project.
This command requires the project file to be present in the current directory.

Consecutive line comments above declarations are recognized as documentations, and they are read as Markdown. A code block whose info string begins with the word `fix` is shown without its hidden lines (see [Fix examples in comments (Experimental)](#fix-examples-in-comments-experimental)):

```
// This is a documentation comment for the module.
module Main;

// This is a documentation comment for a value.
truth : I64;
truth = 42;

// This is a documentation comment for a type.
type MyType = struct { x : I64 };

// This is a documentation comment for a trait.
trait a : MyTrait {
    // This is a documentation comment for a trait method.
    to_number : a -> I64;
}

// This is a documentation comment for a trait implementation.
impl MyType : MyTrait  {
    to_number = |mt| mt.@x;
}
```

## REPL (Experimental)

`fix repl` starts a session that evaluates what you type:

```
$ fix repl
fix> 1 + 2 * 3
7
fix> let x = 10; x * x
100
fix> sq = |n| n * n;
sq : [a : Std::Mul] a -> a
fix> sq(12)
144
fix> println("hello")
hello
```

Enter ends an input. To go on to a new line of the input, press Shift+Enter or Alt+Enter. Text pasted over several lines is one input. When the standard input is not a terminal, each of its lines is an input.

Each input is one of the following, written as in a source file.

- An expression. Its value is printed when its type implements `ToString`. When it is an `IO` action, it is run, and its result is printed when the type of the result implements `ToString`. `let` bindings in an expression hold for that expression alone.
- A global value definition `name = expression;` or `name : type = expression;`. The value can be used by the inputs that follow.
- An import statement `import Module;`.

A program runs in the directory the REPL was started in. When it exits with a status other than 0, the REPL prints the status. Pressing Ctrl+C while it runs stops it, and pressing Ctrl+C while typing an input discards the input. Ctrl+D quits.

The REPL loads one project, whose modules can be imported:

- Started in a directory with a project file, it loads that project.
- Started elsewhere, it loads the project in the directory that `repl_project` of the configuration file names (see [Configuration file](#configuration-file)). Add the libraries you use in the REPL to that project with `fix deps add`.
- With `--project <dir>`, it loads the project in `<dir>`. With `--no-project`, it loads no project, and only `Std` is available.

The REPL reads the project when it starts. After editing the sources of the project or its project file, type `:reset` to read it again, which returns the REPL to the state it started in.

The programs are built at the optimization level `max`. To change it, give `-O <level>` when starting the REPL, or type `:opt <level>` after it has started.

The REPL understands these commands:

| Command | What it does |
| --- | --- |
| `:type <expr>` | Prints the type of the expression. |
| `:opt <level>` | Builds at the optimization level `none`, `basic`, `max` or `experimental` from then on. |
| `:show` | Prints the import statements in scope now, and the name and the type of each definition in scope now, as in `sq : I64 -> I64`. |
| `:reset` | Returns to the state the REPL started in. |
| `:help` | Prints the help. |
| `:quit`, `:q` | Quits. |

## Language Server Protocol

Running `fix language-server` starts a language server which supports Language Server Protocol (LSP). 
Editor extensions that connect to this language server are available for [VSCode](https://marketplace.visualstudio.com/items?itemName=tttmmmyyyy.fixlang-language-client), [Zed](https://github.com/tttmmmyyyy/zed-fixlang-support) and [Neovim](https://github.com/ButterPeanuts/fix.nvim).

The language server requires [the project file](#project-file) to recognize the Fix source files.

The language server analyzes (diagnoses) the Fix program as you type, a short while after you stop typing.
The information obtained from the latest successful analysis is used for completion, hover, go-to-definition, etc.

### Configuring analysis (diagnostics)

The server re-analyzes your code shortly after you stop typing (the burst of edits is debounced into a single run). Two settings, delivered from the editor via `workspace/didChangeConfiguration`, control this:

| Setting | Type | Default | Meaning |
| --- | --- | --- | --- |
| `fix.analyze.delayMs` | number (milliseconds) | `400` | How long the server waits for typing to pause before re-analyzing. `0` disables on-type analysis (it then runs only on save and on initial load). |
| `fix.analyze.onSave` | boolean | `true` | Whether saving a file also triggers analysis. |

The initial analysis over the standard library and dependencies always runs to completion and is never interrupted by subsequent edits.

How to set them depends on the editor. The VSCode [Fix extension](https://marketplace.visualstudio.com/items?itemName=tttmmmyyyy.fixlang-language-client) lists them in the Settings editor, and the Zed [Fix extension](https://github.com/tttmmmyyyy/zed-fixlang-support#analysis-diagnostics) shows them in its README.

### Specifying parameter list in the documentation comment as a hint to the language server

The language server can provide better features if it knows the parameter list of a function.
For example, when you complete the function name `foo` which has parameters `x` and `y`, it can insert placeholder arguments like `foo(x, y)`.

However, since Fix is a functional programming language, it is ambiguous what the parameter list of a function is, as shown in the following example:

```
foo : I64 -> I64 -> I64 -> I64;
foo = |x, y| (
    if x == 1 {
        |z| x + y + z
    } else {
        |k| (x + y) * k
    }
);
```

The parameter list of this function is `x`, `y`, `z` or `x`, `y`, `k`?

To address this, you can specify the parameter list in the "Parameters" section of the documentation comment of a function.
To do this, write as follows:

```
// # Parameters
// * `x` - the first argument
// * `y` - the second argument
foo : I64 -> I64 -> I64 -> I64;
```

This comment indicates that `foo` is a function with two arguments `x` and `y` in typical cases.
Then, when you complete the function name `foo`, the language server will insert a text `foo(x, y)`.
If `foo` is completed after a dot, e.g., `y.foo`, it will be inserted as `y.foo(x)`.

The same section on a trait member's declaration is used by the quick fix "Insert stub implementations" for a missing trait member: it writes the stub as `foo : I64 -> I64 -> I64 = |x, y| ?;`. A member without the section is stubbed as `foo : I64 -> I64 -> I64 = ?;`.

Here, we explain the specification of the documentation comment in more detail.

- The language server interprets the documentation comment as a Markdown, and searches the "Parameters" section of level 1 or 2.
- If found, it extracts parameter names from all lists, i.e., lines starting with `* ` or `- `.
- The parameter names should be enclosed in backquotes ("`").
- You can contain type annotations in the backquotes, e.g., `x : I64`, which will be ignored by the language server.

## Debugging Fix program

Running `fix build`, `fix run` or `fix test` with `-g` option generates executable binary with DWARF debugging information. 
Then you can debug the binary by lldb, gdb or other GUI debuggers such as [CodeLLDB](https://marketplace.visualstudio.com/items?itemName=vadimcn.vscode-lldb). 

In VSCode, you cannot put a breakpoint in *.fix files by default. As a workaround, open "Preferences" and turn "Allow Breakpoints Everywhere" ON.

Moreover, if you add `--backtrace` option to `fix build`, `fix run` or `fix test`, a stack trace will be printed when a panic occurs. If you use it with `-g` option, function names and line numbers will be shown in the stack trace.

Other notes on debugging Fix program:
- Fix releases a local variable at its last point of use, so a breakpoint after that point may show an invalid value for the variable.
- The debug information records the element count of an `Array` (including the byte array inside a `String`) as a fixed value of 100, because the actual count is determined at run time and cannot be recorded. Debuggers display 100 elements, of which the first `<array size>` ones are the valid values: for an array shorter than 100, invalid values are displayed after the end, and for a longer one, elements after the 100th are hidden. The actual size can be checked by the `<array size>` member displayed together.

## Environment Variables

### FIX_MAX_OPT_LEVEL

(For compiler developers)

Limits the optimization level to the specified value or below.
Specify the name of an optimization level such as `none`, `basic`, `max`, or `experimental`.

# Other documents

*[Document for all modules in the default registry](https://tttmmmyyyy.github.io/fixlang-docpage-generator/)