use crate::{
    configuration::Configuration,
    misc::function_name,
    tests::test_util::{skipped_on_wasm, test_source, test_source_with_c, working_file_path},
};
use std::fs;

/// `read_file_string` reads back the whole string `write_file_string` wrote, and `read_line` reads
/// it back line by line, each line keeping its trailing newline and the last line having none.
#[test]
pub fn test_write_read_file_string() {
    let tmp_file = working_file_path(function_name!(), "txt");

    let source = format!(
        r#"
        module Main; 
        main : IO ();
        main = (
            let file_path = "{}";
            let lines = ["Hello", "World!"];
            let content = Iterator::from_array(lines).intersperse("\n").concat_iter;
            do {{
                write_file_string(file_path, content);;

                let read_content = *read_file_string(file_path);
                assert_eq(|_|"case 1", content, read_content).lift;;

                let read_lines = *with_file(file_path, "r", |file| (
                    pure $ [*read_line(file), *read_line(file)]
                ));
                assert_eq(|_|"case 2", read_lines.@(0), lines.@(0) + "\n").lift;;
                assert_eq(|_|"case 3", read_lines.@(1), lines.@(1)).lift;;

                pure()
            }}.try(exit_with_msg(1))
        );
    "#,
        tmp_file
    );
    test_source(&source, Configuration::develop_mode());
    fs::remove_file(tmp_file).unwrap();
}

/// `is_eof` answers `true` once `read_string` has read the file to its end.
#[test]
pub fn test_is_eof() {
    let tmp_file = working_file_path(function_name!(), "txt");

    let source = format!(
        r#"
        module Main; 
        
        main : IO ();
        main = (
            let file_path = "{}";
            let content = "Hello World!";
            do {{
                write_file_string(file_path, content);;

                let read_content = *with_file(file_path, "r", |file| (
                    let content = *read_string(file);
                    let is_eof = *is_eof(file).lift;
                    assert(|_|"file had not reached to EOF!", is_eof).lift;;
                    pure $ content
                ));
            
                assert_eq(|_|"read_content != content", content, read_content).lift;;

                pure()
            }}.try(exit_with_msg(1))
        );
    "#,
        tmp_file
    );
    test_source(&source, Configuration::develop_mode());
    fs::remove_file(tmp_file).unwrap();
}

/// `read_file_bytes` reads back the bytes `write_file_bytes` wrote, for data longer than the
/// 1024-byte chunks `read_bytes` reads it in.
#[test]
pub fn test_write_read_file_bytes() {
    let tmp_file = working_file_path(function_name!(), "dat");

    // Test write_file_bytes, read_file_bytes.
    let source = format!(
        r#"
        module Main; 
        main : IO ();
        main = (
            let file_path = "{}";
            let data = Array::from_map(1024 + 512, |n| n.u8);
            do {{
                write_file_bytes(file_path, data);;

                let read = *read_file_bytes(file_path);
                assert_eq(|_|"case 1", data, read).lift;;

                pure()
            }}.try(exit_with_msg(1))
        );
    "#,
        tmp_file
    );
    test_source(&source, Configuration::develop_mode());
    fs::remove_file(tmp_file).unwrap();
}

/// `write_bytes` reports an error for a handle that accepts no bytes, and `read_n_bytes` for a
/// handle that gives none.
#[test]
pub fn test_write_read_bytes_report_failure() {
    let tmp_file = working_file_path(function_name!(), "dat");

    let source = format!(
        r#"
        module Main;
        main : IO ();
        main = (
            let file_path = "{}";
            let res = *write_file_bytes(file_path, [1_U8, 2_U8, 3_U8]).to_result;
            assert(|_|"setup", res.is_ok);;

            // A handle opened only for reading accepts no bytes.
            let res = *with_file(file_path, "r", |handle| write_bytes(handle, [4_U8])).to_result;
            assert(|_|"write to a read-only handle", res.is_err);;

            // A handle opened only for appending gives no bytes.
            let res = *with_file(file_path, "a", |handle| read_n_bytes(handle, 1)).to_result;
            assert(|_|"read from a write-only handle", res.is_err);;

            pure()
        );
    "#,
        tmp_file
    );
    test_source(&source, Configuration::develop_mode());
    fs::remove_file(tmp_file).unwrap();
}

/// `read_line` returns an empty line as `"\n"` and the empty string only at the end of the file, and
/// `loop_lines` and `loop_lines_io` pass `worker` the parts of a file between newlines: after a last
/// newline they pass the empty string once more, and on an empty file they pass it once.
#[test]
pub fn test_lines_read_from_a_file() {
    let tmp_file = working_file_path(function_name!(), "txt");

    let source = format!(
        r#"
        module Main;

        lines_of : String -> IOFail (Array String);
        lines_of = |content| (
            let file_path = "{}";
            write_file_string(file_path, content);;
            with_file(file_path, "r", |h| loop_lines(h, [], |lines, line| continue $ lines.push_back(line)))
        );

        lines_of_io : String -> IOFail (Array String);
        lines_of_io = |content| (
            let file_path = "{}";
            write_file_string(file_path, content);;
            with_file(file_path, "r", |h| loop_lines_io(h, [], |lines, line| pure $ continue $ lines.push_back(line)))
        );

        main : IO ();
        main = (
            let file_path = "{}";
            let res = *write_file_string(file_path, "x\n\ny\n").to_result;
            assert(|_|"setup", res.is_ok);;
            let res = *with_file(file_path, "r", |h| (
                let l0 = *read_line(h);
                let l1 = *read_line(h);
                let l2 = *read_line(h);
                let l3 = *read_line(h);
                let l4 = *read_line(h);
                pure $ [l0, l1, l2, l3, l4]
            )).to_result;
            assert_eq(|_|"read_line", res.as_ok, ["x\n", "\n", "y\n", "", ""]);;

            let res = *lines_of("x\ny\n").to_result;
            assert_eq(|_|"loop_lines, last newline", res.as_ok, ["x\n", "y\n", ""]);;
            let res = *lines_of("x\ny").to_result;
            assert_eq(|_|"loop_lines, no last newline", res.as_ok, ["x\n", "y"]);;
            let res = *lines_of("").to_result;
            assert_eq(|_|"loop_lines, empty file", res.as_ok, [""]);;
            let res = *lines_of("x\n\ny\n").to_result;
            assert_eq(|_|"loop_lines, empty line", res.as_ok, ["x\n", "\n", "y\n", ""]);;

            let res = *lines_of_io("x\ny\n").to_result;
            assert_eq(|_|"loop_lines_io, last newline", res.as_ok, ["x\n", "y\n", ""]);;
            let res = *lines_of_io("x\n\ny").to_result;
            assert_eq(|_|"loop_lines_io, empty line and no last newline", res.as_ok, ["x\n", "\n", "y"]);;
            let res = *lines_of_io("").to_result;
            assert_eq(|_|"loop_lines_io, empty file", res.as_ok, [""]);;

            pure()
        );
    "#,
        tmp_file, tmp_file, tmp_file
    );
    test_source(&source, Configuration::develop_mode());
    fs::remove_file(tmp_file).unwrap();
}

/// `read_line` returns a line that spans several of `fgets`'s buffers whole, a last line without a
/// newline, and the empty string once the file is exhausted, after which `is_eof` holds;
/// `read_n_bytes` returns nothing for a count of zero, the rest of the file for a count past it, and
/// nothing at the end; and writing no bytes succeeds and leaves the file empty.
#[test]
pub fn test_read_write_boundaries() {
    let tmp_file = working_file_path(function_name!(), "txt");

    let source = format!(
        r#"
        module Main;
        main : IO ();
        main = (
            let file_path = "{}";
            let long1 = Array::fill(1023, "a").to_iter.concat_iter;
            let long2 = Array::fill(2500, "b").to_iter.concat_iter;
            let content = long1 + "\n" + long2 + "\n" + "tail";
            let res = *write_file_string(file_path, content).to_result;
            assert(|_|"setup", res.is_ok);;

            let res = *with_file(file_path, "r", |h| (
                let l1 = *read_line(h);
                let l2 = *read_line(h);
                let l3 = *read_line(h);
                let l4 = *read_line(h);
                let eof = *is_eof(h).lift;
                pure $ (l1, l2, l3, l4, eof)
            )).to_result;
            let (l1, l2, l3, l4, eof) = res.as_ok;
            assert_eq(|_|"line of 1023 bytes", l1, long1 + "\n");;
            assert_eq(|_|"line of 2500 bytes", l2, long2 + "\n");;
            assert_eq(|_|"last line without newline", l3, "tail");;
            assert_eq(|_|"read past the end", l4, "");;
            assert(|_|"eof after the end", eof);;

            let res = *read_file_string(file_path).to_result;
            assert_eq(|_|"read_string", res.as_ok, content);;

            let res = *with_file(file_path, "r", |h| (
                let zero = *read_n_bytes(h, 0);
                let all = *read_n_bytes(h, 100000);
                let after = *read_n_bytes(h, 10);
                pure $ (zero, all, after)
            )).to_result;
            let (zero, all, after) = res.as_ok;
            assert_eq(|_|"zero bytes", zero, []);;
            assert_eq(|_|"more than remain", all, content.get_bytes.pop_back);;
            assert_eq(|_|"at the end", after, []);;

            let res = *with_file(file_path, "w", |h| write_bytes(h, []);; write_string(h, "")).to_result;
            assert(|_|"write nothing", res.is_ok);;
            let res = *read_file_bytes(file_path).to_result;
            assert_eq(|_|"file is empty", res.as_ok, []);;

            pure()
        );
    "#,
        tmp_file
    );
    test_source(&source, Configuration::develop_mode());
    fs::remove_file(tmp_file).unwrap();
}

/// `with_file` closes the file when the action it runs succeeds, which leaves the handle's file
/// pointer null.
#[test]
pub fn test_with_file_closed_when_ok() {
    let tmp_file = working_file_path(function_name!(), "txt");

    let source = format!(
        r#"
module Main; 

main : IO ();
main = (
    let file_path = "{}";
    let content = "Hello, This is a test file.";
    do {{
        write_file_string(file_path, content);;
        with_file(file_path, "r", |file|
            let dtor = file.@_data;
            let ptr = *dtor.boxed_to_retained_ptr.lift;
            FFI_CALL_IO[() store(Ptr), ptr].lift;;
            pure() : IOFail ()
        )
    }}.try(|_| pure());;

    let ptr = *FFI_CALL_IO[Ptr load()];
    let dtor = *ptr.boxed_from_retained_ptr;
    let handle = IOHandle {{ _data : dtor }};
    let file_ptr = *get_file_ptr(handle);
    assert_eq(|_|"file_ptr is not closed!", file_ptr, nullptr);;

    pure()
);
    "#,
        tmp_file
    );

    let c_source = r#"
#include <stdlib.h>

void *storage = NULL;

void store(void *ptr)
{
    storage = ptr;
}

void *load()
{
    return storage;
}
    "#;

    test_source_with_c(&source, c_source, function_name!());
    fs::remove_file(tmp_file).unwrap();
}

/// `with_file` closes the file when the action it runs fails, which leaves the handle's file pointer
/// null.
#[test]
pub fn test_with_file_closed_when_err() {
    let tmp_file = working_file_path(function_name!(), "txt");

    let source = format!(
        r#"
module Main; 

main : IO ();
main = (
    let file_path = "{}";
    let content = "Hello, This is a test file.";
    do {{
        write_file_string(file_path, content);;
        with_file(file_path, "r", |file|
            let dtor = file.@_data;
            let ptr = *dtor.boxed_to_retained_ptr.lift;
            FFI_CALL_IO[() store(Ptr), ptr].lift;;
            throw("Error") : IOFail ()
        )
    }}.try(|_| pure());;

    let ptr = *FFI_CALL_IO[Ptr load()];
    let dtor = *ptr.boxed_from_retained_ptr;
    let handle = IOHandle {{ _data : dtor }};
    let file_ptr = *get_file_ptr(handle);
    assert_eq(|_|"file_ptr is not closed!", file_ptr, nullptr);;

    pure()
);
    "#,
        tmp_file
    );

    let c_source = r#"
#include <stdlib.h>

void *storage = NULL;

void store(void *ptr)
{
    storage = ptr;
}

void *load()
{
    return storage;
}
    "#;

    test_source_with_c(&source, c_source, function_name!());
    fs::remove_file(tmp_file).unwrap();
}

/// The C source of `forbid_growing_files`, after which every write of the process that would lengthen a
/// file fails.
const FORBID_GROWING_FILES: &str = r#"
#include <signal.h>
#include <sys/resource.h>

// Makes every write that would lengthen a file fail with `EFBIG`.
void forbid_growing_files(void)
{
    struct rlimit limit;
    getrlimit(RLIMIT_FSIZE, &limit);
    limit.rlim_cur = 0;
    setrlimit(RLIMIT_FSIZE, &limit);
    signal(SIGXFSZ, SIG_IGN);
}
"#;

/// `write_file_string`, `write_file_bytes` and `with_file` return an error naming the file when the
/// data reaches the file only as it is closed and cannot be written there. The write fails because
/// the process may not make a file longer than 0 bytes.
#[test]
pub fn test_write_failure_on_closing_is_reported() {
    if skipped_on_wasm("limits on the size of a file") {
        return;
    }
    let tmp_file = working_file_path(function_name!(), "txt");

    let source = format!(
        r#"
module Main;

main : IO ();
main = (
    let file_path = "{}";
    let expected = "Failed to close a file, so data written to it may be lost: " + file_path;
    FFI_CALL_IO[() forbid_growing_files()];;

    let res = *write_file_string(file_path, "abc").to_result;
    assert_eq(|_|"write_file_string", res.as_err, expected);;

    let res = *write_file_bytes(file_path, [1_U8, 2_U8]).to_result;
    assert_eq(|_|"write_file_bytes", res.as_err, expected);;

    // The write into the buffer succeeds, and so does the action.
    let res = *with_file(file_path, "w", |h| write_string(h, "abc");; pure(42)).to_result;
    assert_eq(|_|"with_file", res.as_err, expected);;

    // An action that fails is reported by its own error.
    let res : Result ErrMsg () = *with_file(file_path, "w", |h|
        write_string(h, "abc");;
        throw("the action failed")
    ).to_result;
    assert_eq(|_|"a failed action", res.as_err, "the action failed");;

    // Writing nothing leaves nothing to fail.
    let res = *write_file_string(file_path, "").to_result;
    assert(|_|"an empty write", res.is_ok);;

    pure()
);
    "#,
        tmp_file
    );

    test_source_with_c(&source, FORBID_GROWING_FILES, function_name!());
    fs::remove_file(tmp_file).unwrap();
}

/// `with_file` succeeds when its action has already closed the handle, and `close_file` may be
/// called on a closed handle again. What the action wrote is in the file.
#[test]
pub fn test_with_file_whose_action_closes_the_handle() {
    let tmp_file = working_file_path(function_name!(), "txt");

    let source = format!(
        r#"
module Main;

main : IO ();
main = (
    let file_path = "{}";
    let res = *with_file(file_path, "w", |h|
        write_string(h, "abc");;
        close_file(h).lift;;
        close_file(h).lift;;
        pure(42)
    ).to_result;
    assert(|_|"with_file succeeds", res.is_ok);;
    assert_eq(|_|"the result of the action", res.as_ok, 42);;

    let content = *read_file_string(file_path).try(exit_with_msg(1));
    assert_eq(|_|"content", content, "abc");;

    pure()
);
    "#,
        tmp_file
    );
    test_source(&source, Configuration::develop_mode());
    fs::remove_file(tmp_file).unwrap();
}

/// `flush` returns a number other than 0 when the data in the buffer cannot be written to the file.
/// The write fails because the process may not make a file longer than 0 bytes.
#[test]
pub fn test_flush_reports_a_failed_write() {
    if skipped_on_wasm("limits on the size of a file") {
        return;
    }
    let tmp_file = working_file_path(function_name!(), "txt");

    let source = format!(
        r#"
module Main;

main : IO ();
main = (
    FFI_CALL_IO[() forbid_growing_files()];;
    let handle = *open_file("{}", "w").try(exit_with_msg(1));

    let res = *flush(handle);
    assert_eq(|_|"nothing to write", res, 0_I32);;

    write_string(handle, "abc").try(exit_with_msg(1));;
    let res = *flush(handle);
    assert(|_|"a write that fails", res != 0_I32);;

    close_file(handle)
);
    "#,
        tmp_file
    );
    test_source_with_c(&source, FORBID_GROWING_FILES, function_name!());
    fs::remove_file(tmp_file).unwrap();
}
