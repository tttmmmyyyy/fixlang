# threaded ビルドの locality 推論

この文書は commit 7cc06f83d の時点のコードについて書いた。`design.md` は `config.threaded` が偽の
ビルドを対象にしている。この文書はそれを threaded ビルドへ広げる仕組みと、その正しさの論証を
述べる。`design.md` の束、転送の規則、手続き間の扱いはそのまま前提とする。

## 何が取れるか

`build_branch_by_refcnt_state` は、threaded ビルドでは状態バイトを読んで local / threaded / global
の 3 つに分岐し、非 threaded ビルドでは local / global の 2 つに分岐する。実行時に `LOCAL` の
オブジェクトは、threaded ビルドでも非 atomic な local の分岐を通る。だから `Local` を証明して
得られるのは、この分岐を消すことである。atomic な命令が消えるのは実際に `THREADED` のオブジェクト
の場合だけで、それは定義から `Local` とは証明できない。

## 問題: 印付けは既存の束縛を古くする

非 threaded ビルドでは、束縛の値の状態は束縛した時点で決まり、その後は変わらない。threaded
ビルドでは、`Std::FFI::pack_for_thread` と `Std::mark_threaded` がこれを破る。2 つとも、オペランド
から届くすべてのオブジェクトを `THREADED` にする。

```
let a = [n, n + 1];          -- a は Local
let p = pack_for_thread(a);  -- a が指すオブジェクトは THREADED になった
release a;                   -- a を Local と注釈すると、非 atomic な release になる
```

結果の値だけを `MayExt` にする前向きの伝播では、`THREADED` にしたオブジェクトに届く既存の束縛が
漏れる。コードはこの 2 つの操作がオブジェクトを渡すことを publish と呼び、届きうる葉を
`published_leaves` が求める。以下では「公開」と書く。

もう 1 つの経路は外部のコードである。`Std::FFI::boxed_to_retained_ptr` はオブジェクトを外部の
コードへ渡し、`Std::FFI::boxed_from_retained_ptr` は外部のコードから受け取ったポインタで値を
作り直す。作り直した値は、それまでに渡したどの値とも同じオブジェクトでありうる。

## 仕組み

### publication 解析（`src/rc_ir/publication.rs`）

`published_leaves(prog, type_env) -> Option<PublishedLeaves>` は、公開されるオブジェクトに届き
うる束縛の葉を、本体（関数か、グローバル値の初期化子）ごとに返す。葉は、束縛の型の中の boxed
な位置（`FieldPath`）である。

各本体について、葉ごとに「どこからオブジェクトを受け取りうるか」の辺（`Pred`）を作る。

- `RcRhs::Var`、`DestructureUnboxed` のフィールド、`Match` の binder と arm の結果は、元の値の
  対応する葉から受け取る。
- 組み込み操作の結果の葉は、その操作の `result_locality` がその葉の条件に名前を出すオペランドの
  葉から受け取る。名前を出さないオペランドのオブジェクトは持たない、というのが
  `result_locality` の宣言の約束である。
- `Closure` は、捕捉したすべての値から受け取る。
- 関数値の呼び出しの結果は、すべての引数と、呼び出した関数値から受け取る。
- 関数の直接呼び出しの結果は、`Pred::Call` で呼び出しを指す。
- 関数のパラメータと捕捉は `Source::Param` と `Source::Capture`、外部から作り直した値は
  `Source::Foreign` を指す。

直接呼び出しの結果のために、関数ごとの要約を不動点まで計算する（`summarize`）。要約は、結果の
葉ごとに、それが受け取りうる本体の外の場所（`Source` の集合）である。

辺を、公開する操作のオペランドから逆向きにたどる。`steps_back` が 1 つの葉からの 1 歩を返す。

- 同じ本体の葉へ進む。
- 直接呼び出しの結果からは、2 方向へ進む。
  - 呼び出される関数の要約が名前を出すパラメータを、この呼び出しの引数の葉に置き換えて進む。
  - 呼び出される関数の本体に、結果の葉から入る（`Step::Callee`）。中では本体と、さらにその中の
    呼び出しをたどり、パラメータから外へは出ない（`Reach::Within`）。外へ出る分は、要約が
    この呼び出しの引数へ置き換え済みだからである。
- パラメータからは、その関数のすべての直接呼び出しの引数へ進む（`Reach::Out` のとき）。
- 捕捉からは、その関数のすべての `Closure` が捕捉した値へ進む。
- `Source::Foreign` からは、`boxed_to_retained_ptr` に渡したすべての値へ進む。

たどり着いた葉が、公開された葉である。

呼び出し元がこの解析から見えない関数がある。クロージャとして作られる関数、呼び出し以外の位置で
名前が使われる関数、エントリポイントのような root である。そのパラメータに外からたどり着いたら、
`published_leaves` は `None` を返す。このとき locality 推論はプログラム全体で行わない。

どの操作がどれに当たるかは、`BuiltinOp::crossing` が `Crossing` で宣言する。

| 操作 | `crossing` |
| --- | --- |
| `pack_for_thread`、`mark_threaded` | `MarksThreaded(i)`: オペランド `i` を `THREADED` にする |
| `boxed_to_retained_ptr` | `HandsToForeign(i)`: オペランド `i` を外部へ渡す |
| `boxed_from_retained_ptr` | `RebuildsFromForeign`: 結果を外部から作り直す |
| それ以外 | `None` |

### locality 推論の側（`src/rc_ir/locality.rs`）

`locality::specialize` は `PublishedLeaves` を受け取る。本体を前向きにたどるとき、束縛するたびに
（`Walk::bind`）、その束縛の公開された葉を `LeafCond::always()` に置き換える
（`ExtShape::unproved_at`）。あとは既存の前向きの伝播が、そこから作られた値へ広げる。

`build_object_files` は、threaded ビルドでは `published_leaves` を呼び、`None` なら locality 推論を
飛ばす。非 threaded ビルドでは `THREADED` にする操作が拒まれるので、`PublishedLeaves::none()` を
渡す。

## 正しさの論証

### 守る性質

local と注釈した参照カウントの site は、実行時に `LOCAL` のオブジェクトにしか触れない。
develop mode では `build_assert_refcnt_state_local` が、注釈したすべての site でこれを確かめる。

### 前提

- (a) `RcRhs` と `RcExpr` の `match` は網羅的である。コンパイラが確かめる。
- (b) 各組み込み操作の `result_locality` は、結果が持ちうるオブジェクトのオペランドをすべて
  名前に出す。宣言の約束であり、確かめる仕組みはない。
- (c) オブジェクトを `THREADED` にする操作、外部へ渡す操作、外部から作り直す操作は、`crossing` を
  上書きする。`crossing` の既定値は `None` なので、上書きを忘れた新しい操作は黙って不健全になる。
  確かめる仕組みはない。
- (d) 一意な `THREADED` のオブジェクトは、一意性の分岐（`build_branch_by_is_unique`）で `LOCAL`
  に戻る。実行時の振る舞いである。
- (e) グローバル値のオブジェクトは印を付け直されない。`mark_threaded_one` は `GLOBAL` の
  オブジェクトの状態を保つ。
- (f) 別のスレッドが local のオブジェクトに届く道は、`THREADED` にする 2 つの操作と、外部へ渡して
  作り直す 1 組だけである。

### 手順

1. オブジェクト o が、本体 B の操作 M によって、時刻 t にオペランド m を通して `THREADED` に
   なったとする。o が最後に root-local と主張された束縛を r とする。r は o を確保した束縛か、
   一意な o をその場で更新した束縛で、どの本体にあってもよい。
2. m は o を持つので、r から値の流れの辺をたどって m に着く。この辺は、引数（呼び出される関数の
   パラメータへ）、結果（呼び出される関数の返り値から）、捕捉、外部のコードを通って本体の境界を
   越えうる。
3. その辺を逆にしたものは、どれも上の walk の 1 歩である。前提 (a) が本体の中のすべての形を
   覆い、前提 (b) が組み込み操作の辺を覆い、前提 (c) と (f) が外部の経路を覆う。直接呼び出しの
   結果からは要約と本体の両方へ進むので、呼び出される関数の中で作られた o にも届く。よって walk
   は r を公開された葉として返す。見えない呼び出し元のパラメータに着いたら `None` になり、
   何も証明しない。
4. t より後に o に触れる束縛 w は、r から前向きにたどって着く。locality の前向きの伝播は、r の
   `LeafCond::always()` を w まで運ぶ。同じ本体の中は `bind`、呼び出しの結果は呼び出される関数の
   要約、引数は clone のキーの `MayExt`、捕捉は常に `MayExt`、関数値の呼び出しは canonical clone
   で運ぶ。よって w は local と注釈されない。
5. t より後に o をその場で更新して root-local と主張し直すには、o が一意でなければならない。
   前提 (d) により、そのとき o は `LOCAL` に戻っているので、主張は正しい。
6. 注釈はフローに依存しないので、後のパスが参照カウントの操作を動かしても注釈は正しいままである。

### 反例の探索

この論証をコードと照らし、反例のプログラムを探した。見つかった反例は 1 つで、手順 3 の
直接呼び出しの結果の扱いにあった。呼び出される関数の中で作った配列を 2 回返すと、呼び出し側が
一方を公開しても、もう一方の束縛は呼び出される関数の要約から local と証明されていた。要約は
パラメータしか名前に出さないので、関数の中で作られたオブジェクトに walk が届かなかったためである。
walk が呼び出される関数の本体に結果から入るようにして直した。
`src/tests/test_locality/cases/published/main.fix` の `make_twice`、`make_nested`、`make_held` の
節が、この形を固定している。

## 粗く扱っているもの

粗い順に並べる。

1. 見えない呼び出し元のパラメータに着くと、プログラム全体で locality 推論を失う。クロージャの
   本体、destructor、エクスポートした関数、エントリポイントがこれに当たる。
2. 外部から作り直した値に着くと、`boxed_to_retained_ptr` に渡したすべての値が公開される。
3. 捕捉に着くと、その関数のすべての `Closure` が捕捉したすべての値が公開される。
4. 関数値の呼び出しの結果に着くと、すべての引数と、呼び出した関数値が公開される。
5. 組み込み操作の結果に着くと、`result_locality` が名前を出すオペランドがすべて公開される。
6. フローに依存しない。公開より前に走る操作でも証明を失う。単スレッドで値を組み立ててから公開
   する形では、組み立ての間の操作がすべてこれに当たる。
