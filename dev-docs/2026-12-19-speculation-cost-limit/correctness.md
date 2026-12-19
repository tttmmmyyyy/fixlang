# `speculative-execution` がコストのある命令を移さないことの正しさ

この文書は、コミット 2e26b4abc (ブランチ `drop-spec-exec`) のコードについて書いた。以後のコードの変更には合わせない。

## 仕組み

`-O max` などの速度向けの最適化水準では、LLVM のパスを次の順に走らせる (`llvm_passes_for_speed`): `function(tailcallelim)`、`default<O3>` を 3 回、`LLVM_TAIL_PASSES` (`speculative-execution` と `loop-vectorize`)。

`speculative-execution` は、条件分岐の片側にしかない命令を、分岐の前へ移す (hoist する) パスである。どの側を移すかに、分岐の重み (どちらへ進みやすいか) を使わない。そのため、めったに通らない側の計算が、毎回通る経路で実行されることがある (fixlang issue #1180)。

コンパイラは、すべてのビルドで LLVM のオプション `-spec-exec-max-speculation-cost=0` を渡す (`LLVM_OPTIONS_OF_EVERY_BUILD`)。これは、このパスが 1 つの分岐から移す命令のコストの合計の上限である。既定は 7 である。

## 性質

x86 向けに出荷する設定では、`speculative-execution` は、コストが 0 でない命令を分岐の片側から移さない。移すのは、移す命令がすべてコスト 0 の側だけである。ここでコストは、LLVM のコストモデル (`TargetTransformInfo::getInstructionCost`、種類は `TCK_SizeAndLatency`) がその命令に付ける値を指す。

## 前提

- **P1 (オプションの名前)**: LLVM 22 は、このオプションを `SpecExecMaxSpeculationCost` という `cl::opt` として、この名前で読む。LLVM は知らない名前のオプションを黙って無視するので、名前が変わればこの性質は黙って失われる。`test_speculative_execution_hoists_only_what_costs_nothing` が、パスを走らせた結果からこれを確かめる。
- **P2 (パスより先に読まれる)**: コード生成は `build_object_files` の 1 本の経路で行われる。パスを走らせる `run_passes_or_panic` の前に、どのスレッドでも `get_target_machine` が `set_llvm_options` を呼び、オプションを LLVM に渡す。`set_llvm_options` は `OnceLock` で一度だけ渡す。
- **P3 (働くのは 1 つだけ)**: `default<O3>` の中にもこのパスがあるが、`OnlyIfDivergentTarget = true` で作られ、分岐発散を持たないターゲット (x86 を含む) では何もしない。`OnlyIfDivergentTarget = false` で働くのは、`LLVM_TAIL_PASSES` のものだけである。
- **P4 (コストは負にならない)**: `getInstructionCost` は、`TCK_SizeAndLatency` では負のコストを返さないことを LLVM 自身が assert している。無効なコスト (invalid) を持つ命令は、移す対象にならない。

## 論証

`considerHoistingFromTo` は、分岐の片側のブロックを先頭から見ていく。移せる命令 (コストが有効で、投機的に実行してよく、使う値がすべて移せるもの) なら、そのコストを `TotalSpeculationCost` に足し、合計が上限を超えたら、何も移さずに戻る。移せない命令は数え、その数が `-spec-exec-max-not-hoisted` (既定 5) を超えても、何も移さずに戻る。最後まで見終えたときだけ、移せる命令を分岐の前へ移す。

上限は 0 で、コストは負にならない (P4)。したがって、コストが 0 でない移せる命令が 1 つでもあれば、その命令を足した時点で合計は 0 を超え、その側からは何も移らない。移せる命令がすべてコスト 0 なら、合計は 0 のままなので、移せない命令の数の上限だけで決まる。P1 と P2 から、このパスは上限 0 で走る。P3 から、ほかに働くこのパスはない。

## 反例の検討

論証を書いていない reviewer が反例を探し、見つからなかった。確かめたこと:

- speedtest の 75 ケースについて、`LLVM_TAIL_PASSES` の直前の IR に、このパスを上限 0 と既定でかけ、移った命令のコストを調べた。上限 0 では 641 命令が移り、コストが 0 でないものは 0 件だった。既定では 1303 命令のうち 493 件だった。
- `fix build --emit-llvm` の最適化後の IR が、上限 0 でこのパスをかけた結果と一致することを、`--threaded` を含めて確かめた。
- 利用者が `--llvm-arg=-spec-exec-max-speculation-cost=7` を渡すと、後に渡したものが勝ち、既定の動きに戻る。利用者が選んだ上書きなので、この性質の外にある。
