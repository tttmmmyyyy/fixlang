# 境界チェックの除去: union の中の値についての事実の、正しさの論証

この文書は commit `745037881` のコードについての論証である。以後の変更には合わせない。以後の正しさは、assertion とテスト (`src/tests/test_bounds_check_elim.rs`) が守る。

`eliminate_bounds_checks` (`src/rc_ir/bounds_check_elim/`) は、RC IR のプログラムから、範囲内だと証明できる境界チェックを外す。証明に使うのは、`I64` の値と配列の大きさについての不等式で、これを事実と呼ぶ。事実を述べる対象の `I64` と配列を、葉 (`Leaf`) と呼ぶ。関数の入力についての事実はすべての呼び出しで、戻り値についての事実はすべての戻りで成り立つものだけを、不動点の計算で残す。土台の論証は次の 2 つの文書にある。

- `dev-docs/2026-12-20-rc-ir-bounds-check-elim/correctness.md`: 仕組み全体と、ループの分割 (前提 P1 から P9)
- `dev-docs/2026-12-25-bounds-checks-of-computed-indices/correctness.md`: 計算した添字、戻り値の事実、まとめたチェック (前提 Q1 から Q8)

この文書は、unboxed な union の中の値へ事実を広げた部分を扱う。たとえば、配列の中を探すループが添字を `Option I64` で返すとき、`some(i)` の arm の中では `0 <= i` と `i < arr.@size` を使える。

## 難しいところ

union の中の値は、union がその variant を持つときにしか存在しない。だから、その値についての事実も、そのときにしか意味を持たない。

不動点の計算は、すべての候補の事実が成り立つと仮定して始め、呼び出しや戻りが成り立たせない事実を落としていく。いつも `none()` を返す関数では、`some` の中の値についての候補を確かめる戻りがないので、`i < arr.@size` と `i == arr.@size` のように矛盾する候補がすべて残る。矛盾した事実からは何でも証明できる。これを `some` の arm の外で使うと、外してはいけないチェックを外してしまう。

## 前提と、それぞれを守るもの

| | 前提 | 守るもの |
| --- | --- | --- |
| U1 | `match` の tag `t` の arm は、対象が variant `t` を持つときだけ動き、arm が束縛する値はその中身である。catch-all の arm が束縛する値は、対象そのものである | コード生成。`validate` が、tag の重複と漏れ、catch-all が最後にあることを確かめる (compiler development mode) |
| U2 | `MakeUnionOp` は、`variant_index()` の variant を、オペランドを中身として持つ union を作る | op の実装 |
| U3 | `UnionAsOp` は、その variant の中身を返す。union が別の variant を持つときは、プログラムを停止する | op の実装。停止するのは runtime check のあるビルドで、このパスはそのビルドでだけ動く (`Configuration::enable_bounds_check_elimination`)。tag を見ない `variant_known` の読み出しは、`validate` が確かめる |
| U4 | 後のパスは `UnionAsOp` の束縛を、結果が使われるかどうかによらず、消さず、後ろへ動かさない | 規約。`RcRhs::Builtin` の説明に書いてある。`test_as_some_of_a_payload_never_returned_stops` が、いまのパスについて確かめる |
| U5 | 1 つの関数の中で、どの名前も 1 回だけ束縛される | `validate` (compiler development mode) |

## 不変条件

パスは、値について知っていることを形 (`Shape`) で表す。union の形 `Shape::Union` は、variant ごとに `Variant` を持つ。その意味は「値がこの variant を持つなら、中身の形は `payload` で、`facts` が成り立つ」である。`is_never_held` は、値がこの variant を持たないことを表す。関数の入力と戻り値の事実 (`LeafFacts`) のうち union の中の葉についてのものも、「その葉があるなら成り立つ」という意味を持つ。

関数の本体をたどる `BodyWalk` は、次の不変条件を保つ。

> 実行が達するどの点でも、項 (`Term`) に、それが指す値を割り当て、存在しない中身の項には 0 を割り当てると、`Facts` にある事実はすべて成り立つ。また、どの変数の形も、上の意味で正しい。

## 論証

**関数の入り口と、呼び出しの結果。** union の外の葉についての事実は `Facts` に、中の葉についての事実は、その葉がある variant の `facts` に入る (`LeafFacts::add_to`)。例外は配列の大きさの上限で、これは中の配列についても `Facts` に入れる (`BodyWalk::add_size_limits`)。大きさ 0 は上限を満たすので、存在しない配列に 0 を割り当てれば成り立つ。

2 つの入力の項を 1 つにまとめるのは、どちらも union の外にある葉の等式だけである (`InputTerms::under`)。union の中の配列の大きさに等しい、という事実を通して、外の 2 つの `I64` が同じ項になることはない。

**union を作る。** 作った variant には、オペランドの形をそのまま入れ、事実は加えない。ほかの variant は `is_never_held` とする。どちらも U2 により正しい。

**union を開く。** tag `t` の arm の中と、`UnionAsOp` を過ぎた点では、値は variant `t` を持つ (U1、U3)。だから、その variant の `facts` は成り立ち、`Facts` に加えてよい。arm で加えたものは、arm を出るときに取り下げる。`UnionAsOp` で加えたものは、それより後ろの点がすべて `UnionAsOp` を通過しているので、残してよい。加えた事実が矛盾していれば、その点に達する実行はない。そこでチェックを外しても、U4 により、どの実行にも影響しない。

**`match` の結果をまとめる。** `match` の値が variant `v` を持つなら、その値はどれか 1 つの arm から来た。ある arm の形が `v` を `is_never_held` としていれば、その arm から来たのではないので、もう一方の arm が述べることだけで正しい。どちらの arm もありうるなら、両方が述べることだけを残す (`Variant::in_common_with`)。このとき、arm の中で束縛された変数の項が arm の外へ出ることがある。U5 により、その名前がほかの値を指すことはない。

**不動点。** 1 つの事実が関係づける 2 つの葉は、一方があるときには他方も必ずあるものに限る (`SubjectGroup::about`)。だから、深いほうの葉の中身があることが、その事実の条件のすべてになる。`LeafFacts::established` は、途中の union がその variant を持つと仮定して事実を足し、その下で候補を確かめ、仮定を取り下げる。示しているのは「中身があるなら事実が成り立つ」なので、呼び出しと戻りの番号についての帰納法が、この条件つきの文にそのまま使える。

中身を一度も渡さず、返しもしない variant には、矛盾した候補が残る。それは variant の `facts` の中に留まり、その variant の arm は動かない。

**戻り値の事実と入力。** 戻り値の事実は、入力の葉のうち union の外のものだけを参照する (`result_subjects`)。だから、事実の条件は戻り値だけで決まる。

**ループの分割。** 分割したループの入り口で判定する関係は、union の外の葉についてのものだけである (`facts_a_test_may_add`)。union の中の葉については、すべての呼び出しで成り立つと分かっている事実だけを使う。だから、分割の論証はそのまま使える。非負かどうかだけを判定する分割も、判定する条件の選び方の 1 つであり、分割の論証は条件の選び方によらない。

**まとめたチェック。** `UnionAsOp` は `only_computes` に false を返すので、まとめたチェックがこれをまたぐことはない。

## 計算の量

union の中の葉の数は、union の入れ子の深さに対して指数的に増えることがある。葉を `SubjectGroup` に分ける計算には、葉の数の 2 乗に比例する時間がかかる。候補の数は、variant の数と、1 つの variant の中の葉の数の 2 乗に比例して増える。

そこで `SubjectGroup::about` は、1 つの関数の入力、または戻り値について、2 つの数を順に調べる。はじめに、union の中の葉を数える。これが `MAX_FACTS_INSIDE_UNIONS` を超えなければ葉を分け、候補を述べる対象の数、つまり `I64` の葉と葉の対を合わせた数 (`SubjectGroup::count`) を数える。どちらかが `MAX_FACTS_INSIDE_UNIONS` を超えると、union の中については何も述べない。候補を減らすだけなので、証明できるものが減るほかに影響はない。
