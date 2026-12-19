# LLVM が読めないパスを 1 度だけ報告することの正しさ

この文書は、コミット 8b854967a (ブランチ `llvm-pass-tooling-fixes`) のコードについて書いた。以後のコードの変更には合わせない。

## 仕組み

`build_object_files` は、プログラムをコンパイル単位に分け、単位ごとにスレッドを起こしてコードを生成する。各スレッドは、生成したモジュールに `config.llvm_passes()` のパスの並びを `run_passes_or_panic` で走らせる。パスの並びは、最適化の水準が決めるか、`--llvm-passes-file` が置き換える。

`check_llvm_passes` は、スレッドを起こす前に呼び出し元のスレッドで、同じパスの並びを空のモジュールに走らせる。LLVM が並びのどれかを読めなければ、`run_passes_or_panic` がエラーを 1 行書いてコンパイルを止める。

## 性質

LLVM がパスの並びのどれかを読めない (パスの名前やパラメータを知らない) とき、ビルドはそのエラーをちょうど 1 度だけ書いて失敗する。

## 前提

- **P1 (読めるかは並びとターゲットだけで決まる)**: inkwell の `Module::run_passes` は LLVM の `LLVMRunPasses` を呼ぶ。これがエラーを返すのは、パスの並びの文字列を読む `parsePassPipeline` が失敗したときだけで、読めるかどうかは文字列と、ターゲットマシンが登録するパスだけで決まる。モジュールの中身は見ない (LLVM 22 の `PassBuilderBindings.cpp` の `runPasses`)。
- **P2 (同じターゲットマシン)**: `check_llvm_passes` も各スレッドも、`get_target_machine(config.get_llvm_opt_level(), config)` でターゲットマシンを作り、`Generator::create_module` でモジュールを作る。
- **P3 (同じ並び)**: 各スレッドの `optimize_instrument_and_verify` は `config.llvm_passes()` を同じ順に走らせる。ほかに走らせる文字列 (`verify` と sanitizer の計装のパス) は固定で、利用者の入力ではない。
- **P4 (スレッドより先に止まる)**: `check_llvm_passes` は、どのスレッドよりも先に呼び出し元のスレッドで走る。`panic_with_msg` はエラーを 1 度書いてそのスレッドを止め、コンパイルはそこで終わる。

## 論証

P1 と P2 から、`check_llvm_passes` が読める並びと、各スレッドが読める並びは同じである。P3 から、スレッドが最初に読めない文字列は、`check_llvm_passes` が最初に読めない文字列と同じである。したがって、読めない文字列があれば `check_llvm_passes` が止まり、P4 から、エラーはその 1 度だけ書かれ、スレッドは起こされない。読めない文字列がなければ、どのスレッドもパスの並びを読むことには失敗しない。

## 反例の検討

論証の作成に関わっていない reviewer が反例を探し、見つからなかった。範囲の外に、変更の前からある問題が 1 つある。マシンレベルのパス (`function(machine-function(no-op-machine-function))`) は読めるので `check_llvm_passes` を通るが、関数を含むモジュールに走らせると LLVM が segfault で落ちる。`runPasses` が `MachineFunctionAnalysis` を登録しないためで、空のモジュールでは関数がないので起きない。
