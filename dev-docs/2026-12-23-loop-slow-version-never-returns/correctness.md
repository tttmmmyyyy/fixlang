# loop versioning の遅い版が戻らないこと: 正しさの論証

この文書は commit `4029d9cf8` のコードについての論証である。以後の変更には合わせない。以後の正しさは、assertion とテスト (`src/tests/test_bounds_check_elim.rs`) が守る。

loop versioning そのものの論証は `dev-docs/2026-12-20-rc-ir-loop-versioning/correctness.md` にある。この文書はそれを前提にする。

## 仕組み

loop versioning は、ループ `f` を、入口で条件を判定する関数、チェックを外した複製 `#verF`、元のままの複製 `#verS` に分ける。条件が成り立たなければ `#verS` を呼ぶ。

条件が成り立たないままループに入ると、どこかのチェックが必ず失敗するループがある。

```text
f(k, n, row) = if k < n { let x = row.@(k); f(k + 1, n, row) } else { .. }
```

`k < n` かつ `row.@size < n` で入ると、`k` は `n` に達する前に `row.@size` に達する。このようなループでは、`#verS` の呼び出しから戻ることはない。そのことを LLVM に伝えると、`#verS` の結果が後の処理に合流しなくなる。

`src/rc_ir/bounds_check_elim/stopping.rs` の `guard_of_loop_stopping_unless` がこれを証明する。証明できたとき、入口の関数は次の形になる。

```text
f(k, n, row) =
  if k < n {
    if n <= row.@size { f#verF(k, n, row) }
    else { let r = f#verS(k, n, row); after_never_returning(r) }
  } else { .. }
```

- ループの先頭の判定 (guard) を複製し、すぐに抜ける場合はその場で抜ける。
- `after_never_returning` (`AfterNeverReturningOp`) は、プログラムを停止するランタイム関数の呼び出しになる。この関数は `noreturn` なので、LLVM は後の処理への合流を消す。証明に誤りがあって `#verS` から戻った場合も、未定義動作にはならず、内部エラーとして停止する。

## 守る性質

guard がループを続けると言い、かつ条件のどれかが成り立たない入力について、`#verS` の呼び出しは戻らない。よって、`after_never_returning` に実行が達することはない。

## 前提と、それぞれを守るもの

- S1. `known` は、`f` のすべての呼び出しで成り立つ。境界チェックの除去の不動点の結果である。`#verS` は `f` の複製なので、`#verS` が自分を呼ぶときにも成り立つ。
- S2. guard が比べる 2 つの値は、定数か、ループの入力から読んだ値である。ループの中で計算した値を比べる guard は、`substitute_inputs` が `None` を返し、自分への呼び出しで証明が失敗する。
- S3. guard までの束縛は、値を計算するだけである。`only_computes` が、許す操作を列挙している。よって、入口の関数と `#verS` で 2 回計算しても、プログラムの動作は変わらない。
- S4. guard の `match` の結果が、そのまま関数の戻り値である。よって、ループを続ける側の腕を、同じ型の別の式に置き換えられる。`guard_of_loop_stopping_unless` が継続の形を調べる。
- S5. 境界チェックは、添字とサイズを符号なしで比べる。サイズが非負で、添字が負かサイズ以上なら、必ず停止する (`BodyWalk::is_out_of_range`)。`--no-runtime-check` ではチェックがないので、`Configuration::enable_bounds_check_elimination` がこのパスを動かさない。
- S6. 後のパスは、結果が使われないチェックも `#verS` に残す。RC IR の後のパスは束縛を消さず、LLVM は停止する呼び出しへの分岐を消さない。
- S7. `counter + 1` は、`counter < b` となる `I64` の `b` があれば、桁あふれせず、`b` 以下である (`Facts::add_successor_facts`)。

## 論証

条件を 1 つ選び、不変条件 I を「guard がループを続け、かつその条件が成り立たない」とする。

1. `never_returns` は、I の下で 1 回の反復をたどり、どの経路も次のどちらかに達することを確かめる。
   - 必ず失敗するチェック (S5)。
   - ループ自身の呼び出しで、渡す引数が再び I を満たすもの。
2. I を満たす呼び出しが戻ったと仮定する。戻った実行は有限個の呼び出しからなるので、I を満たして戻った呼び出しのうち、最も早く戻ったものがある。
3. 1 により、その呼び出しは失敗するチェックか、I を満たす自分への呼び出しに達する。前者なら停止するので、戻らない。後者なら、内側の呼び出しが先に戻っていなければならず、最も早いことに反する。よって、I を満たす呼び出しは戻らない。
4. 入口の関数が `#verS` を呼ぶのは、guard がループを続け、条件のどれかが成り立たないときだけである。1 はすべての条件について確かめるので、成り立たない条件についての I が成り立つ。3 により、呼び出しは戻らない。

チェック以外の理由 (`undefined` や無限ループ) で戻らない場合も、性質は保たれる。

## `#verS` の関数に `noreturn` を付けないこと

`noreturn` を関数に付けると、`#verS` が自分を呼ぶ箇所の後ろも、LLVM は到達しないものとして扱う。すると、その呼び出しは末尾呼び出しではなくなり、長い配列でスタックがあふれうる。`after_never_returning` は入口の関数の呼び出しの後だけに置くので、`#verS` の本体は変わらない。`test_slow_version_reaches_the_end_of_a_long_array` が、要素 300 万個の配列で確かめる。
