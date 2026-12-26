use crate::{
    configuration::{Configuration, ValgrindTool},
    misc::{function_name, platform_valgrind_supported},
    tests::test_util::{skipped_on_wasm, test_source, test_source_fail},
};

#[test]
pub fn test_use_undefined_value() {
    if skipped_on_wasm("memcheck") {
        return;
    }
    // A read of memory that was never written reaches the test as a failure. This is what gives
    // weight to the tests that assert memory safety by running a program under memcheck and
    // expecting it to succeed.
    if !platform_valgrind_supported() {
        eprintln!(
            "Skipping {}: Valgrind not available on this platform.",
            function_name!()
        );
        return;
    }
    let source = r#"
        module Main;
        
        main : IO ();
        main = (
            let arr = Array::empty(2) : Array U64;
            arr.@(1).to_string.println
        );
    "#;
    let mut config = Configuration::develop_mode();
    config.no_runtime_check = true;
    config.set_valgrind(ValgrindTool::MemCheck);
    test_source_fail(&source, config, "uninitialised value");
}

#[test]
pub fn test_memory_leak() {
    if skipped_on_wasm("memcheck") {
        return;
    }
    // Memory that is allocated and never freed reaches the test as a failure, so a program under
    // memcheck that leaks is caught even though it exits successfully.
    if !platform_valgrind_supported() {
        eprintln!(
            "Skipping {}: Valgrind not available on this platform.",
            function_name!()
        );
        return;
    }
    let source = r#"
        module Main;

        main : IO ();
        main = (
            println("");;
            FFI_CALL_IO[Ptr malloc(CSizeT), 128.c_size_t];;
            pure()
        );
    "#;
    let mut config = Configuration::develop_mode();
    config.set_valgrind(ValgrindTool::MemCheck);
    test_source_fail(&source, config, "definitely lost");
}

#[test]
pub fn test_use_after_free() {
    if skipped_on_wasm("memcheck") {
        return;
    }
    // A read of freed memory reaches the test as a failure. This is what gives weight to the tests
    // that assert memory safety by running a program under memcheck and expecting it to succeed.
    if !platform_valgrind_supported() {
        eprintln!(
            "Skipping {}: Valgrind not available on this platform.",
            function_name!()
        );
        return;
    }
    let source = r#"
        module Main;

        main : IO ();
        main = (
            let ptr = *FFI_CALL_IO[Ptr malloc(CSizeT), 128.c_size_t];
            FFI_CALL_IO[Ptr memset(Ptr, CInt, CSizeT), ptr, 0.c_int, 128.c_size_t];;
            FFI_CALL_IO[() free(Ptr), ptr];;
            let found = *FFI_CALL_IO[Ptr memchr(Ptr, CInt, CSizeT), ptr, 0.c_int, 8.c_size_t];
            println((found != nullptr).to_string)
        );
    "#;
    let mut config = Configuration::develop_mode();
    config.set_valgrind(ValgrindTool::MemCheck);
    test_source_fail(&source, config, "Invalid read");
}

#[test]
pub fn test_double_free() {
    if skipped_on_wasm("memcheck") {
        return;
    }
    // Freeing the same pointer twice reaches the test as a failure, so a program under memcheck
    // that frees twice is caught even though it runs to completion.
    if !platform_valgrind_supported() {
        eprintln!(
            "Skipping {}: Valgrind not available on this platform.",
            function_name!()
        );
        return;
    }
    let source = r#"
        module Main;

        main : IO ();
        main = (
            let ptr = *FFI_CALL_IO[Ptr malloc(CSizeT), 128.c_size_t];
            FFI_CALL_IO[() free(Ptr), ptr];;
            FFI_CALL_IO[() free(Ptr), ptr];;
            pure()
        );
    "#;
    let mut config = Configuration::develop_mode();
    config.set_valgrind(ValgrindTool::MemCheck);
    test_source_fail(&source, config, "Invalid free");
}

#[test]
pub fn test_leaked_array_is_an_error() {
    if skipped_on_wasm("memcheck") {
        return;
    }
    // An array large enough to have its elements aligned sits above the base of its allocation, so
    // a live one is reached only by a pointer into its block and the leak checker calls it possibly
    // lost -- the one kind the memcheck invocation leaves out of its errors. A stranded array is
    // reported all the same, because the block that holds it is lost too. The leak repeats because
    // the leak checker reads the stack as a root, and a frame can leave a pointer to the most
    // recent allocation there.
    if !platform_valgrind_supported() {
        eprintln!(
            "Skipping {}: Valgrind not available on this platform.",
            function_name!()
        );
        return;
    }
    let source = r#"
        module Main;

        type Big = box struct { xs : Array I64 };

        main : IO ();
        main = (
            let nulls = *loop_m((0, 0), |(i, nulls)| (
                if i == 10 { break_m $ nulls };
                let big = Big { xs : Array::from_map(1000, |j| j) };
                let ptr = *big.boxed_to_retained_ptr;
                continue_m $ (i + 1, nulls + if ptr == nullptr { 1 } else { 0 })
            ));
            println $ nulls.to_string
        );
    "#;
    let mut config = Configuration::develop_mode();
    config.set_valgrind(ValgrindTool::MemCheck);
    test_source_fail(&source, config, "are definitely lost");
}

/// A vectorized loop over bytes runs under memcheck. On a host with GFNI, LLVM compiles the byte
/// shifts of such a loop to `vgf2p8affineqb`, which valgrind cannot decode, so the program is built
/// with only the CPU features valgrind decodes. The array's contents depend on the program's
/// arguments, so the compiler cannot compute the result ahead of time and vectorizes the loop.
#[test]
pub fn test_vectorized_byte_shifts_run_under_memcheck() {
    if !platform_valgrind_supported() {
        eprintln!(
            "Skipping {}: Valgrind not available on this platform.",
            function_name!()
        );
        return;
    }
    let source = r#"
        module Main;

        main : IO ();
        main = (
            let args = *IO::get_args;
            let n = 4096 + args.@size;
            let bytes = Array::from_map(n, |i| (i * i + args.@size).u8);
            let shifted = Array::from_map(n, |i| bytes.@(i).shift_right(3_U8));
            let sum = shifted.to_iter.fold(0, |x, acc| acc + x.i64);
            println(sum.to_string)
        );
    "#;
    let mut config = Configuration::develop_mode();
    config.set_valgrind(ValgrindTool::MemCheck);
    test_source(&source, config);
}
