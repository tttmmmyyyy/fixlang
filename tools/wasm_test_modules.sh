#!/usr/bin/env bash
#
# Prints the filters that select, for `cargo test`, the test files that check builds for WebAssembly:
# `test_wasm`, and every file that builds a program through a helper of `src/tests/test_util.rs`
# that heeds `FIX_TEST_TARGET`. The other test files run nothing on WebAssembly.

set -euo pipefail
cd "$(dirname "$0")/../src/tests"

helpers='test_source|test_sources|test_source_fail|test_sources_fail|test_source_fail_excludes'
helpers+='|run_source_capture|run_source_assert_failed|assert_source_prints|deprecation_report'
helpers+='|test_source_with_c|test_source_with_c_under|test_files_in_directory'
helpers+='|test_with_a_runtime_zero|assert_the_check_stops_running'

echo "tests::test_wasm::"
grep -lE "\b($helpers)\(" -- *.rs | grep -vx 'test_util.rs' | sed 's/^\(.*\)\.rs$/tests::\1::/'
