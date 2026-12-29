# Locality 推論の設計: global 由来の値を前向きに追う

> クロージャが捕捉した値の扱いは、この文書を書いた後に変わった。クロージャの本体の関数も、捕捉
> オブジェクトの locality ごとに複製する。その仕組みと正しさの論証は
> `dev-docs/2026-12-27-closure-capture-locality/design.md` にある。

## 概要

実行時の参照カウント状態バイト（LOCAL / THREADED / GLOBAL）は残したまま、RC IR 上の前向き
may 解析で「この site が触るオブジェクトは LOCAL」を site ごとに証明し、証明できた site だけ
状態ロードと分岐を落とす。`plan.md` の測定では実行される参照カウント操作のほぼ全部が LOCAL で、
ディスパッチを全部外した上限は命令数 -13.87%（`sort`）に達する。**site** とは状態バイトを読む
箇所のことで、その一覧は「注釈する site」にある。

- **性質**: 束縛の boxed leaf ごとに `DeepLocal ⊑ RootLocal ⊑ MayExt` の 3 値（「性質」）。
- **機構**: `unique_check_elim` と同じ骨格 — 記号的サマリの不動点と、キーごとの関数複製。
  パイプラインは `… -> unique_check_elim::specialize -> locality::specialize -> implement` で、
  `config.threaded` が偽のときだけ走る。
- **依存**: 前提 P1-P5（「前提」）。とくに 77 op の手書き宣言 (P1) と global 初期化子への
  契約 (P2)。`develop_mode` の実行時 assert が、注釈された全 site を全テストプログラムで
  動的に検査する。
- **コスト**: クローン数の増加とコンパイル時間（不動点 1 本 + 複製パス 1 本）。どちらも実測で
  確認する（「着地と検証」）。
- **対象外**: threaded ビルド（`threaded.md`）、単位間サマリ、状態なし traverser。

## 誤りの 2 方向は対称ではない

証明を諦めて `MayExt` に倒すのは無害で、その操作は今日の実行時ディスパッチのまま — だから精度は
いくら落としても正しさは動かない。逆向きの誤り、実際には非 LOCAL なオブジェクトの参照カウント
操作からディスパッチを外す方は、その場でメモリを壊す。global オブジェクトの参照カウントは維持
されていない（`build_branch_by_refcnt_state` の `global_bb` はカウントを触らない）一方で、`insert_rc` は global の
読み出しに retain を入れず callee は release するので、読むたびにカウントが 1 ずつ減る勘定に
なっている。今はその release が `global_bb` へ落ちて何もしないので釣り合っているが、
`RcState::Local` と注釈された release はディスパッチせず直接デクリメントするため、最初の消費
読み出しでカウントが 0 に落ち、global オブジェクトが解放される。以後の読み出しは
use-after-free になる。

したがってこの設計は全体として、**証明できたと明示的に言えるときだけディスパッチを外し、それ
以外は今日のまま残す**という向きに倒れていなければならない。扉の数え上げ（発生源）・転送の
既定（転送）・手続き間の受け皿（`specialize`）は、どれもその向きを保つために書かれている。

対象は `config.threaded` が偽のビルドの全 RC site。threaded ビルドへの拡張は `threaded.md`。

## 性質

束縛 `x` とその型の **boxed leaf** パス `π` — 型を unboxed 構造に沿って展開したとき boxed 型が
現れる位置（`boxed_leaf_paths`）— について、**3 点鎖**の値を割り当てる:

> `DeepLocal` — `x.π` が指すオブジェクトも、**そこから到達可能な任意のオブジェクト**も
> `REFCNT_STATE_LOCAL` であることが証明できた。
>
> `RootLocal` — `x.π` が指すオブジェクト**自身**は `REFCNT_STATE_LOCAL` であることが証明できた。
> そこから到達できるオブジェクトについては何も言わない。
>
> `MayExt` — 何も証明できなかった。

`DeepLocal ⊑ RootLocal ⊑ MayExt` で、join は `MayExt` 側。

**2 つの事実を分けるのが要点である。** 参照カウント操作は浅い — `Retain` は根オブジェクトの
カウントを増やすだけ、`Release` は根のカウントを減らし、0 になったときだけ型 traverser が
子を release する（その内部操作は `Unknown` のままディスパッチする）。`is_unique` も根の状態
バイトを読むだけ。**したがって注釈に必要なのは根の事実だけで、下の事実は要らない。** 下の事実
が要るのは、コンテナから取り出した値について言うときである。

```
let a = [g, g];   -- g は global。a のストレージは新規確保なので LOCAL
                  -- a は `RootLocal`（根は LOCAL、下は分からない）
retain a;         -- 根だけの操作なので `RcState::Local` を出せる
let x = a.@(0);   -- a が `RootLocal` 止まりなので、取り出した x は `MayExt`
```

これが 3 点にする理由のすべてである。2 点（到達閉包だけ）にすると `a` 自身が `MayExt` に落ち、
`a` に対する retain/release/`is_unique` がすべてディスパッチに戻る。逆に根だけを追うと、
`DeepLocal` な配列から取り出した要素まで `MayExt` になり、`plan.md` が測った取りこぼしの
主因（boxed コンテナからの読み出し）がそのまま残る。3 点鎖は両方を保つ。

site が状態ディスパッチを外せるのは、**その site が触る leaf がすべて `RootLocal` 以下**のとき
（`DeepLocal` か `RootLocal`）である。site ごとの条件は「注釈のしかた」にある。

非 threaded ビルドでは、あるオブジェクトが global から到達可能かどうかは**そのオブジェクトが
できた時点で決まり、後から変わらない**（`mark_global` は global 初期化子の結果グラフに 1 回
掛かるだけで、生きている束縛のオブジェクトを巻き込まない。論証は「前提」の「P2 の論証」）。
よって性質は
時間を量化せず、値のフローを前から追うだけの may 解析で正確に計算できる。Fix にループは無く、
本体は直線とパターン分岐の木なので、1 本体の走査は前向き 1 パスで済む（分岐の合流は join、
再帰は「手続き間」の相 2 のクローンのキーが受け持つ）。

**根が非 LOCAL になる道はちょうど 3 つ（「発生源」の扉）で、それ以外の操作は根を `RootLocal` に保つ。**
新規確保は `create_obj` が `LOCAL` で初期化し、in-place 更新も clone も根を動かさない。一方
**下の事実は、非 `DeepLocal` な値をコンテナに入れれば普通に壊れる** — `a.set(0, g)` でも、
生ポインタ経由の `mutate_elements` でも同じことが起きる。2 つの事実を分けたので、この 2 つは
同じ 1 つの規則（「入れたものの分だけ下が汚れる」）で扱えて、どちらも扉にはならない。

**`unique_check_elim` と同じ形である。** あちらは provenance の記号的サマリを不動点で求め、
uniqueness をキーに関数を複製し、キーが証明するチェックをクローンの中で畳み込む。こちらは
locality の記号的サマリを不動点で求め、locality をキーに複製し、キーが証明する site に
クローンの中で印を付ける（「注釈のしかた」）。同じ骨格の、別のパスになる
（「`unique_check_elim` とは別のパスにする」）。

## 発生源

オブジェクトが `LOCAL` を離れる扉はちょうど 3 つ。状態バイトの書き手は 4 つ —
`create_obj`（`LOCAL` で初期化）、`mark_global_one`、`mark_threaded_one`、`mark_local_one`
（unique-threaded 経路での `THREADED` から `LOCAL` への絞り込み。共有を増やす側ではない）—
なので、マークする 2 つの書き手の呼び出し元を数え上げれば扉は尽きる:

1. **global 値の読み出し。** `implement_rc_global` は初期化子の値を評価し終えた後、その値が
   到達するグラフ全体に `mark_global` を掛ける。global シンボルを値として使う場所はすべて、
   そのマーク済みグラフの読み出しである。
2. **`Std::mark_threaded`。** 引数のグラフを `THREADED` にマークする。`threaded = false` の
   ビルドは `Program::check_multi_threading_requirement` が使用箇所を引用したエラーで落とすので、
   **出来上がったバイナリ**にはこの扉が無い。検査は RC パイプラインより前に走るため、非 threaded
   ビルドの解析はこの op に到達しない。それでも「`result_locality`」の `always` を宣言するのは、
   `result_locality` に既定実装が無く、op ごとに著者が選ぶ規律のためである。
3. **`Std::boxed_from_retained_ptr`。** 生ポインタから値を復元する。状態は何も分からない —
   スレッドを跨いだかもしれないし、global のグラフ由来かもしれない。

**扉は根の話であり、内部ポインタを渡す公開 API も根を動かさない。** コンテナに何を入れても、
コンテナ自身のオブジェクトの状態バイトは動かない。`a.set(0, g)` はオペランドから見えるので
普通の転送規則が `deep` を汚し、生ポインタ経由の `mutate_boxed` / `mutate_elements` は
「要素型・payload 型に boxed leaf があれば、結果の下に非 LOCAL が居るものとして扱う」という
1 行の規則が受ける（記号的な書き方は「`result_locality`」の `build_shape` の表）。どちらも汚すのは
`deep` だけで `root` は `RootLocal` のまま — 扉ではない。`borrow_boxed` と
`Array::borrow_elements` は「借りたポインタを通して変更してはならない」と `std.fix` が定めるので
`deep` すら汚さない。`boxed_to_retained_ptr` が返すのは制御ブロックへのポインタで、payload が
要るなら `borrow_boxed` を使えとドキュメントが指している。

`_` で始まる内部関数（`_get_boxed_ptr`、`Array::_get_ptr`、`String::_get_c_str`）は書き込み
禁止を明示していない。`_` で始まる名前は生成ドキュメントから除外される（`commands/docs.rs`）
ので、これらは契約の外にある std の内部 API である。**「std は自分が渡した内部ポインタ経由で
Fix のオブジェクト参照を書き込まない」を std 側の不変条件として扱う**。

扉でないもの: `String::unsafe_from_c_str_ptr` は新しい配列へ複製する。
`FFI_EXPORT` は状態の分からない boxed 値を持ち込むが、**どのオブジェクトの状態も変えない**ので
扉ではない（受け皿は「手続き間」）。C ランタイムは参照カウント対象を作らない。`argc`/`argv` は生スカラーで、
`Std::get_args` は新しい文字列を作る。`boxed_to_retained_ptr` は状態を変えずにポインタを
貸し出すだけで、値の帰り道は扉 3。将来の 4 つ目の扉は静的メモリの作業（issue #122 の追記）:
静的に確保されたストレージは `create_obj` を通らないので、その作業は状態を宣言し、この一覧を
見直す必要がある。

**タイミングにより、global の扉は「読み出し側」の扉になる。** `mark_global` は初期化子の値が
完成した後に走るので、初期化の*最中*に実行される参照カウント操作 — 初期化子の本体とそこから
呼ばれるすべての関数の中 — はまだ `LOCAL` なオブジェクトに対して行われる。よって `MayExt` は
「global シンボルの読み出し」に付き、値を作ったコードには付かない。初期化子の本体も他のコードと
同じように解析・注釈できる。別の global の初期化子の中で global を読む場合、そのアクセサは先に
完走しているのでマーク済みであり、参照解決規則（「転送」）が `MayExt` にする。初期化子が循環して
いれば（`implement_rc_global` は評価を終えてからフラグを立てるので）再入して停止しないが、
停止しない以上マークも起きず、そこまでに実行される注釈済みの操作はすべて `LOCAL` な
オブジェクトを見ている。

## 前提

不動点の議論の外で担保するものが 5 つある。

| | 言明 | 担保する場所 | 崩す変更 |
| --- | --- | --- | --- |
| P1 | 各 op の `result_locality` が健全 — 宣言した条件が `RootLocal` 以下に解決するならその leaf のオブジェクトが `LOCAL`、`DeepLocal` なら到達先もすべて `LOCAL` | 「発生源」の扉の数え上げと、「`result_locality`」の 77 op の列挙 | 宣言を 1 つ誤る |
| P2 | 束縛の生存中にオブジェクトの `LOCAL` 性が変わらない | 「P2 の論証」（非 threaded ビルドでのみ成立し、global 初期化子への契約に寄りかかる） | threaded ビルド、初期化子が外部保持のオブジェクトを取り込む |
| P3 | 転送が単調 | join と代入で組み立てているので構造的 | — |
| P4 | 破棄の traverser が子ごとにディスパッチする | 「注釈する site」（根だけ `RootLocal` な値の `Release` に `RcState::Local` を出せる根拠） | traverser を状態なしにする（`DeepLocal` を条件にしない限り） |
| P5 | `fresh_holding` の契約が守られている — 返すコンテナは (a) 新しく確保したもの、(b) この op が直前に unique 化したもの、(c) 呼び出し側が uniqueness を保証したうえで in-place 更新したもの、のいずれか | 「`result_locality`」（`build_branch_by_is_unique` の `global_bb` が `shared_bb` へ行くので、unique なオブジェクトは `LOCAL`） | uniqueness の裏付けなしにオペランドをそのまま返す op に `fresh_holding` を宣言する |

(c) に当たるのは（`fresh_holding` は「`result_locality`」で定義する構成子）、`assuming_unique` 版、`struct_act` が実行時 `unsafe_is_unique` の下で呼ぶ
非 force-unique な `#punch_`、そして `struct_mod` / `struct_act_tuple2` / `struct_act_identity`
が `#punch_fu_` の後で呼ぶ非 force-unique な `#plug_in_` である。これらは op の外側にある
呼び出し形の不変条件なので、そこを崩す変更は P5 を崩す。

### P2 の論証: 非 threaded ビルドに依存する

この解析は束縛の値を 1 回だけ決める。それが健全なのは、**既に束縛されエイリアスされた
オブジェクトを `LOCAL` から遷移させる操作が存在しない**場合だけである:

- `threaded = false` のビルドでは、マークする遷移は `mark_global` だけで、その対象は初期化子の
  結果グラフ全体（結果の値から到達可能なオブジェクトすべて）である。初期化子は**遅延実行**で、
  その global を最初に読んだ時点、つまり呼び出し元のフレームが生きたまま中断している状態で
  走る。したがって「初期化子の結果グラフに、生きている束縛が指すオブジェクトが含まれない」
  ことを言う必要がある。

  初期化子が名指せる値を数え上げると、これは言える:

  1. **引数を取らない。** 呼び出し元の値は届かない。
  2. **他の global。** 読んだ時点でそのアクセサは完走しており、マーク済み。参照解決規則
     （「転送」）が `MayExt` にするので、`RootLocal` と証明された束縛ではない。
  3. **自分で確保したオブジェクト。** まだ誰にも渡していないので他に保持者がいない。

  純粋な Fix のコードで書ける初期化子は 1-3 で尽きるので、**この前提は成り立つ**。

  **抜け道は unsafe な経路だけである。** 外部が保持しているハンドルが結果グラフに入る道は
  2 つある: `boxed_from_retained_ptr` による復元（`[a : Boxed]` なので boxed 型に限る。
  `FFI_CALL` の型は C のスカラー型名しか受け付けないので、FFI 呼び出しが Fix のオブジェクトを
  直接返すことはできない）と、`mutate_boxed` / `mutate_elements` のコールバックが渡した生
  ポインタ経由で C 側に参照を書き込ませることである。どちらも形としては
  「`main` が `x.boxed_to_retained_ptr` で C にポインタを預け、その後で読まれた global の
  初期化子がそれを取り込む」。壊れ方は「誤りの 2 方向は対称ではない」と同じだが、ここでは retain と release の釣り合いも
  崩れる。束縛の生存中にオブジェクトが GLOBAL にマークされると、ディスパッチのまま残っている
  retain はその時点から no-op に落ちる一方、`RcState::Local` と注釈済みの `Release` は実カウントを
  減らし続ける。増える側だけが止まるので、カウントは操作のたびに一方的に減る。

  そこで「**global の初期化子は、外部が保持している Fix オブジェクトを結果グラフに取り込んでは
  ならない**」を契約として課す。`boxed_from_retained_ptr` は既に「引数が本当にその型への
  ポインタでなければ UB」と定めている公開の unsafe プリミティブなので、その UB 条件に 1 つ
  足す形でドキュメントに書く。純粋な Fix では表現できないことを禁じるだけなので、書ける
  プログラムは 1 つも失われない。前提 P2（「前提」）を担保しているのは、上の数え上げと
  この契約である。

  **「扉は読み出し側に付く」の論証はここを覆わない。** あちらは *初期化子の中で* 実行される
  操作の話（マークより前なのでまだ `LOCAL` を見る）で、ここで問題になるのは *初期化子の外で*、
  中断している呼び出し元の、既に注釈済みの操作である。

  初期化を遅延でなく `main` の前に一括で行う形にすれば、初期化中に生きている束縛が存在しえない
  ので契約なしに閉じる（#156 で定数初期化子を静的データにする作業は、その global について
  `mark_global` 自体を消すので、この穴を狭める方向に働く）。

- `mark_threaded : a -> a` は引数で壊す。引数を消費して物理的に同一のオブジェクトへの
  ハンドルを返す op なので、マーク後も元の束縛を使うコードは

  ```
  retain a;                 -- a は下でも使う
  let b = a.mark_threaded;  -- 同じオブジェクトが THREADED になる
  ... a を使う ...          -- a の解析値は呼び出しの前に決まっており、RootLocal のまま
  ```

  という形になる。`b` を `MayExt` にするだけでは足りず、同じオブジェクトを指す `a` が
  取り残される。threaded ビルドで `RootLocal` を証明するには「何が `mark_threaded` に流れ込み
  うるか」の escape 推論が必要 — `threaded.md` へ送る。

**注釈は `config.threaded` が偽のときだけ走る。** threaded ビルドは今日のまま全部
ディスパッチする。

## 束と用語

**パスの記法。** `[i] ++ σ` は「添字 `i` の後ろにパス `σ` を継いだパス」（`++` は `FieldPath`
の連結）。たとえば `(Array I64, Array I64)` の boxed leaf は `[0]` と `[1]` で、`Array I64`
自身の boxed leaf は `[]` の 1 個だけである。

**層が 2 つある。** 解決後の層（クローンの中。呼び出し元が決まっていて、値が具体的）と、
記号的な層（相 1 のサマリと `result_locality`。まだ呼び出し元が決まっていない）。既存の
provenance / uniqueness と同じ 2 層構造で、名前も層ごとに分ける:

| | leaf 1 個 | 値 1 個 | 対応する既存の型 |
| --- | --- | --- | --- |
| **解決後** | `Locality` = `DeepLocal` / `RootLocal` / `MayExt` | `LocalityKey(LeafKey<Locality>)` | `SharingVerdict` / `Uniqueness` |
| **記号的** | `LeafCond` = `root` と `deep` の 2 条件 | `ExtShape(LeafMap<LeafCond>)` | `LeafOrigins` / `Provenance` |

```
enum Locality { DeepLocal, RootLocal, MayExt }

/// 入力 leaf のどちらの事実を見るか。
enum Aspect { Root, Deep }

/// 1 つの条件。「これが成り立つと非 LOCAL」。
enum ExtCond {
    /// 入力に関わらず成り立つ。条件の束の頂。
    /// 別ヴァリアントにすることで吸収を構造で保つ: `Always` を含む join は `Always`。
    Always,
    /// 挙げた原子のどれかが成り立てば成り立つ。空集合が底で、決して成り立たない。
    /// 原子 `(i, σ, Root)` は「入力 i の leaf σ が `MayExt`」、
    /// 原子 `(i, σ, Deep)` は「入力 i の leaf σ が `DeepLocal` でない」。
    IfAny(Set<(usize, FieldPath, Aspect)>),
}

/// leaf 1 個の記号的な値。不変条件 `root ⊑ deep` は、`deep` を作るときに `root` の原子も
/// 入れることで構成で保つ。
struct LeafCond {
    root: ExtCond,   // この leaf のオブジェクト自身が非 LOCAL になる条件
    deep: ExtCond,   // この leaf から到達できる先に非 LOCAL が居る条件
}

/// 値 1 個ぶんの記号的な値。その型の boxed leaf パスごとに条件を持つ。
/// 関数のサマリと `result_locality` の戻り値が同じこの型で、`IfAny` の添字が指す先だけが違う。
/// `LeafMap<T>` は provenance と共有する葉ごとのコンテナ（「ファイル」の `leaf_map.rs`）。
struct ExtShape(LeafMap<LeafCond>);

/// 値 1 個ぶんの解決後の値。specialize のキーの成分になる。`LeafKey<T>` は同じ内容を
/// 正準順に持つ形で、等しい形が順序によらず同じハッシュ・同じ比較になる。
struct LocalityKey(LeafKey<Locality>);
```

**この文書では、`DeepLocal`/`RootLocal`/`MayExt` は解決後の層でだけ、`Always`/`IfAny` は記号的な
層でだけ使う。** `ExtCond::Always` は「無条件に成り立つ」の意味であって、`MayExt` の別名では
ない。

`IfAny` の添字 `i` は、サマリでは関数の入力（パラメータ列、その後に capture）、
`result_locality` では op のオペランドを指す。`Provenance` が `LeafOrigin::Arg(i, path)` を
2 つの索引空間で使い回しているのと同じ。

**原子は自分がどちらの事実を見るかを持つ。** 判定基準を決めるのは原子の `Aspect` であって、
条件が `root` と `deep` のどちらのフィールドに置かれているかではない。取り出し規則（「転送」）が
コンテナの `deep` 条件を結果の `root` フィールドへ**移す**ため、置き場所で判定すると移した先で
意味が変わるからである。

> 例: コンテナ leaf の `deep = IfAny({(0, [], Deep)})` のとき、そこから取り出した要素の `root` は
> この条件をそのまま受け取る。原子が `Deep` を持つので、`root` フィールドへ移っても判定は
> 「入力 0 の leaf `[]` が `DeepLocal` でないか」のままである。置き場所で判定すると移った先で
> 「入力 0 が `MayExt` か」と読まれ、`RootLocal` なコンテナでは成り立たなくなって、GLOBAL な
> 中身を取り出した値が根まで LOCAL と誤証明される。

恒等サマリは `root = IfAny({(i, σ, Root)})`、`deep = IfAny({(i, σ, Deep), (i, σ, Root)})`。

解決は `resolve(LeafCond, inputs: &[LocalityKey]) -> Locality`。原子は自分の `Aspect` に従って
判定する（`Root` なら入力が `MayExt` か、`Deep` なら入力が `DeepLocal` でないか）:

| `root` | `deep` | 結果 |
| --- | --- | --- |
| 成り立たない | 成り立たない | `DeepLocal` |
| 成り立たない | 成り立つ | `RootLocal` |
| 成り立つ | （不変条件より成り立つ） | `MayExt` |

### `Always` は吸収元

`Always` を含む条件は入力が何であっても成り立つので、そこに並ぶ入力 leaf は結果を一切変え
ない。これを不変条件として手で保つのではなく、`ExtCond` の形で持つ。join（`⊔`）は `Always ⊔ _ = Always`、`IfAny(a) ⊔ IfAny(b) = IfAny(a ∪ b)` — `Always` の吸収を
除けば集合の合併で計算する。原子の合併は `Aspect` 込み。`LeafCond` の join は成分ごと。

**順序が意味するのは含意である。** `c ⊑ c'` は「どの入力に対しても、`c` が成り立つなら `c'` も
成り立つ」。条件が成り立つとは非 LOCAL でありうることなので、小さい条件ほど `Local` を主張し、
底が `Local`、頂が `MayExt` になる。判定に使うのは**部分集合順**で、`a ⊆ b` なら `IfAny(a)` は
`IfAny(b)` を含意する。join が合併、収束判定が等号で済む。

**`root ⊑ deep` は構成で保つ。** `deep` を作るときは常に `root` の原子も入れる:

```
恒等サマリ  root = IfAny({(i, σ, Root)})
            deep = IfAny({(i, σ, Deep), (i, σ, Root)})
```

こうすれば不変条件が部分集合順のまま成り立ち、順序を 2 つ持たずに済む。おまけに
**`root ⊔ deep` が `deep` に等しくなる**ので、値を「下に非 LOCAL が居るか」で扱う場所は
`deep` を見るだけでよくなる。`deep` に入れた `Root`
原子は「入力が `MayExt`」を判定するが、それが成り立つときは `root` 側も成り立つので、解決結果は
変わらず精度も落ちない。代入も通る — `Root` 原子は入力の `root` に、`Deep` 原子は入力の `deep`
に置き換わるので、`deep` は `root` の置換結果を含んだままになる。

**この不変条件は取り出し規則の健全性を支えている。** 取り出しは `結果の root = 結果の deep =
コンテナの deep` なので、「コンテナの根は非 LOCAL かもしれないが中身は綺麗」という組み合わせを
許すと、GLOBAL なコンテナから取り出した要素が `DeepLocal` と証明されてしまう。`mark_global` は
グラフ全体をマークするので、その要素も GLOBAL である。

`root = IfAny(∅)` になるのはその場で確保した値と、確保済みのコンテナを並べ替えただけの値
である — `create_obj` は `LOCAL` で初期化し、扉以外は状態バイトを動かさない。
`deep = IfAny(∅)` になるのは、さらに中身も `DeepLocal` なものだけを入れた場合。leaf パスは型で、
入力は有限で抑えられるので、束は有限で不動点は停止する。

吸収を形で持つことは、複製のゲート（「相 2」）の精度にそのまま効く。ゲートの判定は
`IfAny(s)` の `s` が空でないことなので、原始的に「条件の集合」として持って合併すると、
`{Always, (0, σ)}` が入力への言及を含むので「依存する」と読まれ、
キーを変えても結果が動かない関数が複製されてしまう。`Always` に潰しておけばそれが起きない。

## 転送

RC IR ノードごとに、各ローカル束縛を `ExtShape` に写す環境の上で。**規則は記号的な層で 1 回だけ
定義する。** クローンの中の走査も同じ環境を持ち回り、site に来たところでその leaf の `ExtCond`
をキーで解決して 3 値にする。解決を site まで遅らせるのは、`join` も取り出し規則も代入も解決と
可換なので答えが変わらず、走査を 1 本に保てるからである。

**取り出し規則**（boxed コンテナからの読み出し）は独立の規則で、以下の各所から名前で参照する。
`RootLocal` は**根だけ**の主張（このオブジェクト自身は `LOCAL`、下は不明）なので、`RootLocal` な
コンテナの中身については何も分かっていない。取り出した値の**根**は、コンテナの `deep`
（コンテナの下に非 LOCAL が居るか）で決まる:

```
DeepLocal なコンテナから取り出す  ->  DeepLocal
RootLocal なコンテナから取り出す  ->  MayExt
MayExt なコンテナから取り出す     ->  MayExt
```

記号的には `結果の root = 結果の deep = コンテナ leaf の deep`。取り出しは合流ではなく
**下から根への昇格**なので、join では書けない。該当するのは `array_get`、boxed コンテナに対する
`Destructure` / `struct_get` / `union_as` / capture projection、boxed union の `Match` payload。

**参照解決規則 — 変数の参照はすべて名前の局所性を見る。** 環境は局所束縛だけを持ち、**環境に
無い名前（global シンボル）は全 leaf `Always` に解決する**。これが扉 1 であり、名前が local か
どうかを見る唯一の規則である。global は `let` の右辺に限らず、Llvm/App のオペランド、`Match` の
被検査値、`Destructure` のコンテナ、`Ret` のどこにでも現れる（`lower_var` は global を束縛せず
アトムのまま渡す）ので、規則はノード種別ごとではなく**参照の解決 1 か所**に置く。

**この解決規則が `Retain`/`Release` の唯一の防御である。** 対象が局所束縛に限られるのは
`insert_rc` の直後までで、`borrow_ify` は global を名指す `Release` を作る — `borrow.rs` の
`owns_object` はパラメータ表に無い root（producer か global）を own 扱いにするので、borrow 版の
callee の借用位置に global を渡すと、呼び出しの後に release が積まれる。

- `let x = y`（move）: コピー。
- global アトムの参照: 全 leaf `Always`。（funptr 型の global は boxed leaf を持たないので
  何も起きない。closure 型の global は capture leaf が `Always` — その capture object はマーク
  されているので正しい。）
- `let x = Closure(f, caps)`: capture leaf は `root = IfAny(∅)`（capture object は新規確保）、
  `deep` は caps の全 leaf の `deep` の join。
- `let x = App(callee, args)`:
  - callee がこの単位の `RcProgram` の関数を名指す — 直接呼び出し。手続き間の節へ。
  - それ以外（closure 値の変数、他単位の関数、global な closure 値）: 結果の全 leaf `Always`。
- `let x = Llvm(op, args)`: op の `result_locality`（同名の節）。
- `Destructure`: コンテナが boxed か unboxed かで分かれる。
  - **boxed** — leaf は `[]` の 1 個だけで、フィールドはヒープ上のオブジェクトの中にある。
    **取り出し規則**を当てる: 各フィールドの全 leaf に `root = deep =` コンテナの `[]` の `deep`。
  - **unboxed** — leaf はフィールドの中まで届いている。**射影**する: フィールド `i` に取り出した
    値の leaf `σ` は、コンテナの leaf `[i] ++ σ` の値を成分ごとそのまま受け取る。
    `(Array I64, Array I64)` をフィールド 0 に `a`、1 に `b` と分解するなら、`a : Array I64` の
    leaf は `[]` なので `a` の `[]` はコンテナの `[0]` を、`b` の `[]` は `[1]` を受け取る。
- `Match`: variant アーム（`tag = Some`）の payload は `Destructure` と同様。catch-all アーム
  （`tag = None`）の payload は**被検査値そのもの**なので、その値をコピーする。arm の結果は join。
- `Retain`/`Release`/`Eval`: 環境は不変。
- `ret x`: 関数の結果に `x` を join。

## `result_locality`

`LLVMGen` に足すメソッド。`result_prov` と同じ引数を取る — 配線が型に依存する（コンテナが
boxed か unboxed かで結果 leaf の出どころが変わる）ため。

```rust
fn result_locality(
    &self,
    result_ty: &Arc<TypeNode>,
    arg_tys: &[Arc<TypeNode>],
    type_env: &TypeEnv,
) -> ExtShape;

impl ExtShape {
    /// 結果の全 leaf は `root = IfAny(∅)`、`deep` は全オペランドの全 leaf の `deep` の join。
    /// **契約（前提 P5）**: この op が返すコンテナは、新規確保・この op が直前に unique 化
    /// したもの・呼び出し側が uniqueness を保証した in-place 更新、のいずれかである。
    fn fresh_holding(result_ty, arg_tys, type_env) -> ExtShape;
    /// 結果の全 leaf が `root = deep = Always`。
    fn always(result_ty, type_env) -> ExtShape;
    /// 結果の全 leaf が `root = deep = IfAny(∅)`。**オペランドを見ない**のが要点で、発散して
    /// 値を返さない op 用。新しく確保するだけの op は `fresh_holding` でよい（boxed leaf を持つ
    /// オペランドが無ければ join する相手が無く、結果は同じになる）。
    fn bottom(result_ty, type_env) -> ExtShape;
    /// 結果 leaf ごとに指定する。`Provenance::build_shape` と同じ形で、結果型の boxed leaf
    /// を全部歩いて呼ぶので、leaf の書き落としが起こらない。取り出し規則
    /// （`root = deep = コンテナの deep`）もここで書く。
    fn build_shape(result_ty, type_env, f: &dyn Fn(&FieldPath) -> LeafCond) -> ExtShape;
    /// 結果の全 leaf が同じ条件。`build_shape` の定数版で、これも全 leaf を歩く。
    fn uniform(result_ty, type_env, cond: LeafCond) -> ExtShape;
    /// 結果の全 leaf が入力 `i` の同じパスの leaf。パラメータの種として使う。
    fn identity(ty, type_env, input: usize) -> ExtShape;
}
```

**サマリと同じ `ExtShape` を返すことに意味がある。** `Llvm` ノードの転送は「op が宣言した
写像にオペランドの値を代入する」で、直接呼び出しの転送は「callee のサマリに引数の値を代入
する」。`IfAny` の添字が指す先が違うだけで操作は同一なので、代入は 1 つ書けば両方が使う。
`fresh_holding` / `always` はその写像を作る構成子であって、別扱いの分岐ではない。

この契約が `root = IfAny(∅)` を支える（前提 P5）。効いているのは、
`build_branch_by_is_unique` の `global_bb` が `shared_bb` へ行くので **GLOBAL なオブジェクトは
決して unique にならない**ことである。「扉以外は状態バイトを動かさない」だけでは足りない —
uniqueness の裏付けなしにオペランドのオブジェクトを**そのまま返す** op には `fresh_holding` を使えない。

**boxed コンテナからの読み出しも `fresh_holding` では書けない** — 取り出した値の根はコンテナの `deep`
から来るので、`build_shape` で取り出し規則を書く。

**既定実装を置かない。** `fresh_holding` を既定にすると、オペランドから到達できない boxed オブジェクト
を作る op を将来足したときに、何も書かなくても `RootLocal` が通る — 「誤りの 2 方向は対称ではない」の「壊れる側」の誤りが
黙って入ることになる。`always` を既定にすれば安全側だが、今度は書き忘れが黙って精度を殺し、症状が
出ないので気付けない。どちらの黙り方も避けたいので必須メソッドにして、op を足す人に必ず選ばせる。

`result_prov` の読み替えにせず独立のメソッドにするのは、provenance が別の問いに答えているから
（あちらの `Unknown` は「追跡していない共有」であって状態の共有ではない）。片方から導出すると、
uniqueness の都合の編集が健全性の論証を静かに変える。

### 全 op の値

`impl LLVMGen` は 77 個。構成子で分類すると `always` 7 個、`bottom` 2 個、`build_shape` 16 個、
`fresh_holding` 52 個。

**`always`（7）** — 結果が解析の外から来る。

| op | 理由 |
| --- | --- |
| `InlineLLVMBoxedFromRetainedPtrIOS` | 扉 3。生ポインタから値を復元する |
| `InlineLLVMMarkThreadedFunctionBody` | 扉 2 |
| `InlineLLVMFixBody` | 関数オペランドを呼び、その結果を返す |
| `InlineLLVMWithRetainedFunctionBody` | 同上 |
| `InlineLLVMArrayBorrowElementsBody` | 同上 |
| `InlineLLVMUnionModBody` | payload に関数を適用し、その結果を union に入れる。tag が合わない経路では**引数の union をそのまま返す**ので、`always` は保守的な選択ではなく必須である |
| `InlineLLVMFFICallBody` | C を呼ぶ |

`always` の 7 個のうち 4 個（`InlineLLVMFixBody`、`InlineLLVMWithRetainedFunctionBody`、
`InlineLLVMArrayBorrowElementsBody`、`InlineLLVMUnionModBody`）は関数オペランドを呼ぶ op である。
呼ばれる関数は別の `RcFunc` として解析されるが、この op から見ると結果は間接呼び出しの結果で
あり、関数本体が global を読んで返すことを `fresh_holding` は捉えられない。**`fresh_holding` を既定にして
いたら、この 4 個が黙って `RootLocal` を通していた。**

**`bottom`（2）** — 発散するので結果の値が存在しない。何を主張しても空虚に真であり、束の底
（全 leaf `IfAny(∅)`）が健全かつ最も精密である。

**`fresh_holding` では駄目な理由はオペランドにある。** `undefined : String -> a` の op が受け取る
オペランドは `Array U8`（`String = unbox struct { _data : Array U8 }` の中身）なので、boxed leaf を
持つ。`fresh_holding` を当てると結果の `deep` にメッセージ文字列の条件が入り、
`if bad { undefined(msg) } else { v }` のようなガードで arm の join が汚染されて、存在しない値の
条件が `v` に伝わる。`result_prov` が `undefined` に `uniform_bottom` を使っているのと同じ理由。

| op | |
| --- | --- |
| `InlineLLVMUndefinedInternalBody` | abort する（`--no-runtime-check` では `unreachable`） |
| `InlineLLVMHoleBody` | `unreachable` を出す |

**`build_shape`（16）** — 集約の配管と、コンテナからの取り出し。成分ごとに別の値を保つ。

| op | 配線 |
| --- | --- |
| `InlineLLVMStructGetBody` | unboxed コンテナ: 結果 `σ` <- 引数 0 の `[field_idx]++σ`（成分そのまま）。boxed コンテナ: 取り出し規則 — 結果の全 leaf に `root = deep = 引数 0 の [] の deep` |
| `InlineLLVMMakeStructBody` | 結果 `[i]++σ` <- 引数 `i` の `σ`。boxed 結果は `fresh_holding` と同じ（全オペランドの join） |
| `InlineLLVMStructSetBody` | 結果 `[field_idx]++σ` <- 引数 0（値）の `σ`、他の leaf <- 引数 1（struct）の同じパス。boxed 結果は `fresh_holding` と同じ |
| `InlineLLVMStructPlugInBody` | 結果 `[field_idx]++σ` <- 引数 1（field）の `σ`、他 <- 引数 0（punched）。boxed 結果は `fresh_holding` と同じ（全オペランドの join） |
| `InlineLLVMStructPunchBody` | 結果は `(field, punched_struct)`（`PUNCHED_STRUCT_FIELD = 1`）。unboxed コンテナ: `[0]++σ` <- 引数 0 の `[field_idx]++σ`、`[1]` 以下 <- 引数 0 の残り（成分そのまま）。boxed コンテナ: punched 成分は `fresh_holding` 相当、**取り出した field 成分は取り出し規則** |
| `InlineLLVMArrayUnsafeGetBoundsUnchecked` | 取り出し規則 — 結果の全 leaf に `root = deep = 引数の配列 leaf の deep` |
| `InlineLLVMIsUniqueFunctionBody` | 結果は `(Bool, a)`。`a` 成分 <- 引数の同じ leaf（`root`/`deep` とも）。**`fresh_holding` ではない** — この op は uniqueness を*調べる*だけで unique 化しないので、共有・GLOBAL な値がそのまま出てくる |
| `InlineLLVMArrayIsStorageUniqueBody` | 同上（結果は `(Bool, Array a)`） |
| `InlineLLVMArrayPunchBody` | 結果は `(PunchedArray a, a)`（`PUNCHED_ARRAY_FIELD = 0`。`StructPunch` とは順序が逆）。punched 成分は `fresh_holding` 相当（force-unique する）。**取り出した要素成分は取り出し規則** — `read_from_array_buf_noretain` で中身を持ち出すだけなので `root = deep = 引数の配列 leaf の deep` |
| `InlineLLVMMakeUnionBody` | unboxed union: 結果 `[variant]++σ` <- 引数 0 の `σ`（成分そのまま）、他の variant は底（`IfAny(∅)`）。boxed union: `fresh_holding` 相当 |
| `InlineLLVMUnionAsBody` | unboxed union: 結果 `σ` <- 引数 0 の `[variant]++σ`。boxed union: 取り出し規則 |
| `InlineLLVMCaptureProjectBody` | 取り出し規則。オペランドは常に boxed な capture object（`lower.rs` が型を固定する） |
| `InlineLLVMUnsafeMutateBoxedInternalFunctionBody` | `[0]`（値）の `root` は底（この op が unique 化するので `fresh_holding` と同じ論証で局所）。payload 型に boxed leaf があれば `deep` は `Always`（コールバックが生ポインタ経由で参照を書き込みうる）、無ければ底。残り（コールバックの結果）は `Always` |
| `InlineLLVMUnsafeMutateBoxedIOSInternalBody` | 同上、値の位置は `[1, 0]` |
| `InlineLLVMArrayMutateElementsInternalBody` | `[0]`（配列）の `root` は底、要素型に boxed leaf があれば `deep` は `Always`。残りは `Always` |
| `InlineLLVMArrayMutateElementsIosInternalBody` | 同上、配列の位置は `[1, 0]` |

配線の位置は `result_prov` が使っている定数と同じもの（`STRUCT_SET_VALUE_ARG`,
`PLUG_IN_PUNCHED_ARG`, `PUNCHED_STRUCT_FIELD`, `MUTATE_BOXED_VALUE_FIELD` など）を読む。

**`fresh_holding`（52）**

- スカラーのみ（オペランドにも結果にも boxed leaf が無いので配線は空。29）:
  `InlineLLVMIntLit`, `InlineLLVMFloatLit`, `InlineLLVMNullPtrLit`,
  `InlineLLVMCastIntegralBody`, `InlineLLVMCastFloatBody`, `InlineLLVMCastIntToFloatBody`,
  `InlineLLVMCastFloatToIntBody`, `InlineLLVMShiftBody`, `InlineLLVMBitwiseOperationBody`,
  `InlineLLVMBitNotBody`, `InlineLLVMIntEqBody`, `InlineLLVMPtrEqBody`, `InlineLLVMFloatEqBody`,
  `InlineLLVMIntLessThanBody`, `InlineLLVMFloatLessThanBody`, `InlineLLVMIntLessThanOrEqBody`,
  `InlineLLVMFloatLessThanOrEqBody`, `InlineLLVMIntAddBody`, `InlineLLVMFloatAddBody`,
  `InlineLLVMIntSubBody`, `InlineLLVMFloatSubBody`, `InlineLLVMIntMulBody`,
  `InlineLLVMFloatMulBody`, `InlineLLVMIntDivBody`, `InlineLLVMFloatDivBody`,
  `InlineLLVMIntRemBody`, `InlineLLVMIntNegBody`, `InlineLLVMFloatNegBody`,
  `InlineLLVMBoolNegBody`
- 確保のみ（オペランドの leaf を join する。オペランドに leaf が無ければ全 leaf 両成分
  `IfAny(∅)`、解決すれば `DeepLocal`。5）:
  `InlineLLVMStringBuf`, `InlineLLVMArrayUnsafeEmpty`, `InlineLLVMArrayLitBody`,
  `InlineLLVMIOStateUnsafeCreate`, `InlineLLVMDestructorMake`
- 配列を通す（force-unique するので結果の根は LOCAL、下はオペランドから。8）:
  `InlineLLVMArrayTruncateBoundsUnchecked`,
  `InlineLLVMArrayAppendValueCapacityUnchecked`, `InlineLLVMArraySetCapacityBoundsUnchecked`,
  `InlineLLVMArrayAppendCapacityBoundsUnchecked`, `InlineLLVMArrayGrowSizeBody`,
  `InlineLLVMArraySetBody`, `InlineLLVMArraySwapBody`, `InlineLLVMPunchedArrayPlugBody`
- 配列からスカラーを取る（結果に boxed leaf が無い。5）:
  `InlineLLVMArrayCheckRange`, `InlineLLVMArrayCheckSize`, `InlineLLVMArrayGetPtrBody`,
  `InlineLLVMArrayGetSizeBody`, `InlineLLVMArrayGetCapacityBody`
- スカラーを返す（5）:
  `InlineLLVMUnionIsBody`, `InlineLLVMBoxedToRetainedPtrIOS`,
  `InlineLLVMGetReleaseFunctionOfBoxedValueFunctionBody`,
  `InlineLLVMGetRetainFunctionOfBoxedValueFunctionBody`, `InlineLLVMGetBoxedDataPtrFunctionBody`

### uniqueness のモードは locality を動かさない

いくつかの op は `assuming_unique` で「チェックしない版」に差し替わる（`array_set` ->
`array_set[unique]` など）。この 2 つの版の `result_locality` は同じ `fresh_holding` である。

チェック無し版が呼ばれている時点で uniqueness が証明されている、という事実を locality に
使うことはできない。**uniqueness は根オブジェクトの参照カウントの話で、locality はそこから
到達できるグラフ全体の話**だからである。根が unique でも、要素が global 由来でありうる:

```
g : Array I64;
g = [1, 2, 3];          -- 初期化後 GLOBAL にマークされる

let a = [g, g];         -- Array (Array I64)。新規確保なので静的に Unique
                        -- a 自身のストレージは LOCAL、要素は GLOBAL
let a = a.set(0, g);    -- array_set[unique]（チェックは畳まれている）
```

この `a` は転送規則により `root = IfAny(∅)`、`deep = Always`、すなわち `RootLocal` である。
`array_set[unique]` の flow を「`root` も `deep` も `IfAny(∅)`」すなわち `DeepLocal` にすると、
`a.@(0)` を読んだときに取り出し規則が `DeepLocal` を返し、その `Release` が非 atomic
デクリメントとして出る — 対象は `g` のストレージで、GLOBAL オブジェクトの参照カウントは維持
されていないから、最初の release で解放される。

**ただし `root` の側は、uniqueness から実際に従う。** 静的に Unique なら根オブジェクトは
`LOCAL` である（`Fresh` に遡れて、`create_obj` は `LOCAL` で初期化し、`mark_global` は初期化子
の本体が終わってから走る。実行時にも `is_unique` の `global_bb` は `shared_bb` へ行くので
GLOBAL は決して unique にならない）。そしてこの解析は `root` と `deep` を分けて持っているので、
その事実は素直に書ける — もっとも、扉以外の op は `root` を `IfAny(∅)` に保つので、`fresh_holding` が
既に同じ結論を出しており、uniqueness の情報を持ち込む必要は無い。

## 手続き間: 独立した specialize パス

2 相に分ける。相 1 で関数ごとの記号的サマリを不動点で求め、相 2 で locality をキーに関数を
複製して site に注釈する。

### 相 1 — 記号的サマリ

`provenance.rs` の `analyze_program` の phase 1 と同じ形。

状態は `summary : Map<FuncRef, ExtShape>` の 1 本だけ。`summary[f]` は「`f` の**結果**の各 leaf
の `ExtCond`」で、条件は `f` の入力（パラメータ列、その後に capture）の leaf を指す。

**初期値は束の底。** 全関数について、結果型の全 boxed leaf を両成分 `IfAny(∅)`（入力に関わらず
`DeepLocal`）に置く。

**1 回の更新**は「全関数の本体を 1 回ずつ走査して `summary` を上げる」:

1. 環境を恒等サマリで初期化する — パラメータ `i` の leaf `σ` に
   `root = IfAny({(i, σ, Root)})`、`deep = IfAny({(i, σ, Deep), (i, σ, Root)})`。capture
   （添字は `params.len()`）も同様。
2. 本体を転送規則（「転送」の節）で前から走査する。直接呼び出し `let x = App(g, args)` では
   `summary[g]` を取り、その各 `ExtCond` に現れる原子を代入する — `(j, σ, Root)` は
   `env[args[j]][σ].root` に、`(j, σ, Deep)` は `env[args[j]][σ].deep` に置き換える
   （`Always` はそのまま）。原子が aspect を持つので代入先が一意に決まる。`result_locality` の
   代入と同じ操作。callee がこの単位に
   無い、または間接呼び出しなら、結果の全 leaf を `Always` にする。
   **`j` が callee の capture の添字（`g.params.len()`）のときは `Always` に解決する** — 直接
   呼び出しは capture を引数として渡さないので `args` に対応物が無い。`CaptureProject` の配線が
   capture leaf を本体へ流すので、closure-ABI 関数のサマリには実際に capture 添字が現れうる。
3. 走査の終端 `ret` の値の `ExtShape` が候補。`summary[f] = summary[f] ⊔ 候補` と join する。

1 つでも動いたらもう 1 周。何も動かなくなったら収束。

**停止する**のは昇鎖が有限だから。1 leaf の `ExtCond` は
`IfAny(∅) ⊑ … ⊑ IfAny(Atoms(f)) ⊑ Always` の高さ ≤ |Atoms(f)| + 2 で、leaf 数も関数数も
有限、更新は join なので単調にしか動かない。

**繰り返しが要るのは直接呼び出しのグラフに循環があるから。** Fix にループは無いが再帰はあり、
`-O max` の specialized `fold` クローンはループ本体を名前で直接呼ぶ。循環が無ければ逆トポロジ
順の 1 パスで済む。

**底から始めるのは精度のため。** 健全なのは post-fixpoint（`F(S) ⊑ S` を満たす `S`。「サマリの健全性」）であることによるので、頂から
始めても健全である。違うのは精度で、頂から始めると再帰関数が「自分はまだ `MayExt` かもしれ
ない」を自分に食わせて `Always` に落ち着く:

```
k() = if c { 新規確保 } else { k() }
```

底から始めれば両アームとも `IfAny(∅)` で `RootLocal`。頂から始めると 2 番目のアームが `Always` に
なって join も `Always` になる。Kleene 反復を底から回すと最小の post-fixpoint に着くので、
健全なものの中で最も精密なものが得られる。

**収束後にもう 1 周**して、各関数の本体を走査し、site ごとに「その site が参照する leaf のうち
入力に依存するものがあるか」を記録する（判定は「相 2」のゲートで定義する。leaf ごとに見るので
あって、条件を join してからではない）。これが相 2 のゲートの判定材料になる。global 初期化子は呼ばれる側ではないので不動点には参加せず、入力を
持たないので site が入力に依存することもない。ゲートの材料にはならないので、相 2 が
入力なしの clone として一度だけ走査する。

### サマリの健全性

**この節は前提 P1-P5（「前提」の節）を仮定する。** 抽象解釈の標準形で言う。具体側の意味論を
最小不動点として定め、`γ` で抽象側とつなぎ、**局所健全性**だけを手で確かめる。あとは
Knaster-Tarski が結論を出す。

**具体側**（プログラムが実際に何をするかを近似なしに述べた対象。計算はしない）。関数ごとに
「引数の組と、それを与えたとき返る値」の対の集合を取る:

```
C = Π_f P(In_f x Out_f)        順序は成分ごとの ⊆
G(R)_f = { (a, v) | f の本体を a で走らせて v を返す導出が存在する。
                    入れ子の直接呼び出し g(b) では R_g のいずれかの対 (b, v') を使ってよい }
```

- `In_f` は `f` の引数の組（パラメータ列 + capture）としてありうるもの全体、`Out_f` は返り値
  としてありうるもの全体。どちらも型が決める universe である。ここでの「値」は、レジスタ上の
  値だけでなく**そこから到達するオブジェクトのグラフと各オブジェクトの状態バイトまで込み**で
  ある — `γ` がそれを見るため。
- `P` はべき集合。`P(In_f x Out_f)` の 1 要素が「`f` の意味論の候補」1 つである。
  べき集合の直積なので `C` は完備束（`⊔` は成分ごとの `∪`、
  `⊥` は全成分 `∅`）。`In_f` は無限（任意長の配列など）なので `C` も無限だが、べき集合は濃度に
  よらず完備なので差し支えない — `C` の上では一度も反復せず、定理を 1 回適用するだけである。
- **要素は関数のグラフとは限らない。** 同じ `a` に複数の `v` が対応してよく、`G` は入れ子の
  呼び出しの結果の選び方について存在量化して、ありうる `v` を全部集める（この単調性が
  `G` の単調性である）。`R` で量化するのは直接呼び出しだけで、間接呼び出しと `FFI_CALL` は
  型が許すどの値を返してもよい — 抽象側がそこに `Always` を当てるので、この自由さがそのまま
  受かる。`FFI_CALL` は同じ引数でも実行ごとに違う値を返しうるので、
  `lfp G` は実際に関係になりうる。部分性も同じ枠で済む — 発散は「対が 1 つも無い」であって、
  `Out_⊥` のような持ち上げた領域を導入しなくてよい。`γ` の条件は対ごとの全称なので、
  関係のままで通る。

`G` は単調で、`lfp G` が関数の表示的意味論そのものである。相互再帰する関数の意味論は他方の
意味論なしには書けないので、1 段展開の最小不動点として定めるのが標準の定義であり、`C` は
その定義が住む場所である。

**戻らない呼び出しは対を 1 つも生まないので `lfp G` に現れない。** 発散の扱いはこの定義に
吸収されていて、後で場合分けする必要がない。

**抽象側**（コンパイラが実際に持って計算するもの）。`summary` の住む束を `A` とする:

```
A          = Π_f ExtShape_f                          -- Map<FuncRef, ExtShape>
ExtShape_f = Π_{π ∈ leaves(ret_f)} LeafCond_f        -- Map<FieldPath, LeafCond>
LeafCond_f = ExtCond_f x ExtCond_f （root ⊑ deep の部分束）
ExtCond_f  = P(Atoms(f)) に頂 Always を付け足した束
Atoms(f)   = { (i, σ, α) | i は f の入力の添字、σ は入力 i の型の boxed leaf パス、
                          α ∈ {Root, Deep} }
```

`⊥_A` は全 leaf 両成分 `IfAny(∅)`、`⊤_A` は全 leaf 両成分 `Always`。`ExtCond_f` の高さは `|Atoms(f)| + 2`、`LeafCond_f` の高さはその 2 倍以下、`leaves(ret_f)` も関数の数も有限なので `A` は有限、したがって完備。
`F : A -> A` は「全関数の本体を 1 回走査する」写像で、単調 (P3)。

**つなぎ。** `γ : A -> C`。条件を解決するには入力側の具体値を `LocalityKey` に読み取る必要が
あるので、それを先に定める: 具体値 `a` の各入力 leaf について、指すオブジェクトが
`REFCNT_STATE_LOCAL` でなければ `MayExt`、それ自身は LOCAL だが到達先に非 LOCAL が居れば
`RootLocal`、到達先まですべて LOCAL なら `DeepLocal` としたものを **`a` の実 locality** と呼ぶ。
成分ごとには `γ_f : ExtShape_f -> P(In_f x Out_f)` で、`S` が主張することを実際に満たす対の
集合を返す:

```
γ(S)_f = { (a, v) | 結果の各 leaf π について、r = resolve(S_f[π], a の実 locality) とおくと
                    r ⊑ RootLocal     ならば v.π のオブジェクトが REFCNT_STATE_LOCAL
                    r = DeepLocal ならば さらに v.π から到達できるオブジェクトもすべて同様 }
```

`S` が大きいほど（`Always` が多いほど）主張が弱く集合が広いので、`γ` は単調。逆向きの
`α : C -> A` は要らない — concretization だけの枠組みで足りる。

**局所健全性（手で確かめるのはここだけ）。**

> すべての `S` について `G(γ(S)) ⊆ γ(F(S))`。

`f` の本体 1 本を、直接呼び出しの振る舞いを `γ(S)` から取って走らせたとき、返る対が `F(S)_f`
の主張を満たす、という言明である。本体は前向き 1 パスの有限な木なので、その構造に関する場合
分けで済み、再帰は現れない。各ケースの根拠は転送規則の節に書いたとおりで、`Llvm` op が (P1)、
束縛の生存中に事実が変わらないことが (P2)、`Release` が根だけ `RootLocal` な値でも壊れないことが
(P4)、直接呼び出しが `γ` の定義そのもの、global アトム・間接呼び出し・単位外呼び出しは
`Always` なので主張が無く自明に成立する。

**使う定理。**

> **Knaster-Tarski の系（不動点帰納法）。** `(L, ≤)` を完備束、`F : L -> L` を単調写像と
> する。`F(x) ≤ x` を示せば `lfp F ≤ x` が従う。`F(x) ≤ x` を満たす `x` を本稿では
> **post-fixpoint** と呼ぶ（文献によっては pre-fixed point と呼ぶ）。

**有限性も連続性も要らない**（単調性と完備性だけでよい）。示すのは「`γ(S)` が `G` の
post-fixpoint であること」の 1 点である。`C` は完備（べき集合の直積）、`G` は単調（callee の振る舞いが
増えれば caller の振る舞いも増える）、`A` は有限なので完備。**定理を適用するのは `C` の側、
反復するのは `A` の側**という分業になる。

**結論。** アルゴリズムは `summary[f] = summary[f] ⊔ 候補` で更新して「1 つも動かない」で
抜けるので、抜けた時点で `F(S) ⊑ S`、すなわち `S` は `F` の post-fixpoint である。すると

```
G(γ(S)) ⊆ γ(F(S))     -- 局所健全性
        ⊆ γ(S)         -- F(S) ⊑ S と γ の単調性
```

なので `γ(S)` は `G` の post-fixpoint であり、系から `lfp G ⊆ γ(S)`。すなわち `S` は
プログラムの意味論を過大近似している。

健全性は post-fixpoint であることだけによる。底から始めるのは精度の選択である（相 1）。

**仮定した前提のうち P3（転送の単調性）は構成で成り立つので、手で保つのは (P1)、(P2)、(P4)、
(P5) である。** とくに P1 — 77 個の手書き宣言のどれか 1 つが誤っていれば局所健全性が破れ、
結論が崩れる。だから `develop_mode` の実行時 assert（`RcState::Local` と注釈した
site で状態バイトを読んで検査する）を実装と同時に入れ、結論そのものを全テストプログラムで
直接検査する。

### 相 2 — locality をキーにした複製

キーは「パラメータごと x leaf ごとの 3 値」。

- 全関数の canonical 版（全 leaf `MayExt`）を残す。間接呼び出し・単位外呼び出し・`FFI_EXPORT`・
  エントリポイントの受け皿である。**canonical の本体も他のクローンと同じ手順で注釈する** —
  入力について何も仮定できないだけで、入力に依存しない事実（その本体の中で確保した値など）は
  そのまま証明できる。パラメータを持たない `main` や global 初期化子はここで全部が決まる。
- クローンの実体化が本体を走査し（転送規則を呼び出し元クローンの具体的入力の下で回す。入れ子の
  直接呼び出しの結果だけを相 1 のサマリから取る）、各 call site の引数 locality から callee の
  キーを組んで worklist に積む。
- **ゲート**（この設計での唯一の定義）: 複製するのは「自分の RC site が入力に依存する関数」と
  「入力依存の leaf を、ゲートを通った callee へ直接呼び出しで渡す関数」。ここで数える site は
  `unique_check_elim` の後に残ったもので、site が入力に依存するとは、相 1 の収束後の走査で
  その site が参照した leaf の**いずれか**の `root` か `deep` が空でない `IfAny` であること
  （`Always` は入力に言及しないので依存に数えない）。leaf ごとに見るのは、`root` だけがキーで
  動く leaf を join が `Always` に潰してしまい、依存を見落とすからである。逆向きの誤り — 依存
  しない site を依存と数える — は余分なクローンを作るだけで、注釈は変わらない。`funcs_reaching_unique_check` と同じく直接呼び出し
  グラフ上の最小不動点で閉じる。推移的に閉じないと、自分では RC site を持たない転送関数
  （`h(x) = g(x)`）が canonical のままになり、その中で組む `g` のキーが全 `MayExt` に落ちて、
  `h` を経由する呼び出し元すべてで `g` の証明が黙って失われる。

クローンの中では入力が**具体値**なので、1 つのヘルパが `MayExt` な引数と `DeepLocal` な引数の
両方で呼ばれても、それぞれのクローンが別々に証明される。monovariant（関数入力ごとに全呼び
出し元の join を 1 つ持つ）は、混合文脈の呼び出し元が 1 つあるだけで全呼び出し元の証明を
落とすので、採らない。キーの値が 2 から 3 に増えるぶんクローン数は原理上ふくらむが、
`RootLocal`（根だけ）が `DeepLocal` と分かれるのは「global 由来の値をコンテナに入れた」場合
だけで、`plan.md` の測定ではコーパスの大半が marked object を 1 つも作らない。実測で確かめる。

**hot 経路はキーで届く。** `-O max` では decapturing がループ本体の識別を
specialized `fold` クローンに焼き込み、その本体はループ本体を**名前で**直接呼ぶ。
また uncurry/decap で capture は普通のパラメータになっているので、closure 由来の値もキーの
対象に入る（specialize のキーが capture を除外するのは closure-ABI 版だけで、そちらは
canonical のまま — 今日の uniqueness と同じ扱い）。

**このパスが走るビルドには単位が 1 つしかない。** 分割コンパイルは
`Configuration::enable_separated_compilation` が `None` / `Basic` でだけ真を返すので、`Max` 以上
では全シンボルが 1 つの main unit に入る。したがって外から届く経路はエントリポイントと
`FFI_EXPORT` だけである。単位の外から呼ばれうる関数を canonical で受ける規則は、`Basic` 以下へ
降ろす日のために残してある形になる。

**`FFI_EXPORT` の入口も同じ受け皿で足りる。** エクスポート関数は boxed 値を不透明ポインタと
して受け取れる（`has_c_abi` が `is_box` を許す。#114 が禁じたのは集約型と `Bool`）ので、C から
状態の分からない boxed 値が入ってくる。生成されるラッパは、エクスポートされた**global の
closure 値**を読み、`apply_lambda` で適用する（`export_statement.rs`）— すなわち
**global アトムの読み出しと間接呼び出し**である。specialize は closure を特殊化せず
（`g.capture.is_some()` なら retarget しない）、間接呼び出しを retarget することもないので、
C から届くのは常に canonical 版であり、そのキーは全 leaf `MayExt` で何も主張しない。健全性を
担っているのはこの経路である。

### 注釈の健全性

「サマリの健全性」とは別に、注釈には「クローン `(f, k)` の本体が実行されるとき、その活性化
の実引数は `k` を満たす」が要る。`specialize` の worklist は、全関数の canonical を基底とし
「クローンの中の call site が組んだ (callee, キー)」で閉じる Kleene 反復であり、基底が canonical
であることが、単位の外から届く経路（列挙は「相 2」）を一括で受ける。

この言明を証明の形にするには、具体側を **retarget 後のプログラム**の意味論として立て、call site
のキー算出に使う `ExtCond` 解決の正しさを本体内の各プログラム点まで強めた局所健全性が要る。
**この形式化はサマリ側の水準に達していない。** 実効的な検査は `develop_mode` の実行時 assert と
ダンプ回帰テスト（「着地と検証」）が担う。

### `unique_check_elim` とは別のパスにする

**キーを 1 本に混ぜない。** 2 つの性質は独立で、必要とするゲートが違う。uniqueness のゲートは
`reaches_unique_check`、locality のゲートは「相 2」のもので、後者はほぼ全関数
を通す。混合キーにすると、uniqueness チェックを持たない関数が呼び出し元ごとに違う uniqueness
成分を受け取って別クローンになり、中身が同一のクローンが増える。これを避けるには「その関数が
実際に使う成分だけにキーを射影する」正規化が要るが、その仕組みは結合させたことだけを理由に
生まれる。パスを分ければゲートは各パスのものがそのまま働く。

分けられるのは、**一方の解析結果が他方の解析を動かさない**からである。uniqueness の畳み込みは
op を `array_set` -> `array_set[unique]` に差し替えるが、両モードの `result_locality` は同じ
`fresh_holding` なので locality が各値に与える値は変わらない。locality の注釈は `RcState` フィールドを
書くだけで、provenance はそれを読まない。

ただし**クローン集合は順序で変わる**。locality のゲートが数える site は残った実行時チェックを
含むので、`unique_check_elim` がどれだけ畳んだ後かに依存する。可換なのは
「与えられた本体に付く値」までで、ゲートとクローン数は可換ではない。畳み込みを先に済ませた
ほうがクローンが少ないので、下の順序を採る。

**順序は `unique_check_elim` の後。** 結果が同じなら、決め手は `is_unique` の注釈になる。
locality が注釈するのは**実行時チェックが残っている** site だけで、uniqueness に畳まれて
`array_set[unique]` になった op では宣言されたチェックが消えている。畳み込みを先に済ませて
おけば、locality パスは残った site だけを見ればよく、ゲートも「実行時チェックにまだ到達する
関数」で組める。逆順にすると、消える運命の site のためにキーを分ける。

クローンの帳簿（worklist、命名、`borrowed_units` の renaming 追従）とゲートの道具
（呼び出しグラフ上の最小不動点、retarget できる callee の判定）は 2 つのパスで同一なので、
`unique_check_elim` から `specialization.rs` へ括り出し、キー型で径数化する。本体の走査は
括り出さない — locality の走査は記号的な環境を持ち回り、uniqueness の走査は別解析が記録した
表を引くので、共有できる形が残らない。

## 注釈する site

状態バイトを読む site は次のとおり。注釈するものと、意図してディスパッチを残すものがある。

| site | 状態バイトを読む所 | 注釈の置き場 |
| --- | --- | --- |
| `Retain` / `Release` | `retain_nonnull_boxed` / `build_release_boxed_with` | ノードの `RcState` フィールド（既存） |
| `is_unique` チェック | `build_branch_by_is_unique`。unique-check op の `generate` の中、`unique_check_operand` が宣言したもの（下記） | op インスタンスの属性フィールド |
| `Destructure` | `get_struct_fields`。ノード自身が retain/release する | ノードに `RcState` を足す |
| boxed union の `Match` | `eval_rc_match`。variant アームが payload を retain する | `MatchArm` に `RcState` を足す |
| op が内部で行う RC | 下記 | op インスタンスの属性フィールド |
| 破棄の traverser | `build_traverse`。カウントが 0 になったとき子を release する | **残す**。型ごとの関数なので site ごとの置き場が無く、しかも根だけ `RootLocal` な値の健全性がこのディスパッチに寄りかかる（前提 P4） |
| `Destructor` の前段 | `build_release_mark_nonnull_boxed_with`。`Std::FFI::Destructor` 型なら release の前にカウント 1 かを調べる | **残す**。原理的には注釈できる（対象は `Release` と同じオブジェクト）が、まずは通す |
| unboxed global の読み出し | `get_scoped_obj` の `retain_on_read`。unboxed global を読むたびに boxed 部分を retain する | **残す**。対象は常に GLOBAL なので、ディスパッチは no-op アームに落ちて実質的に最適である |

**畳めるのは宣言された uniqueness チェックだけである。** `unique_check_operand` は 1 op につき
1 つのチェックを宣言するが、`generate` が出すチェックが 1 つとは限らない。
`InlineLLVMArrayAppendCapacityBoundsUnchecked` は、`dst` を unique 化するチェック
（`force_unique` のときだけ。宣言しているのはこちら）に加えて、**`force_unique` と無関係に
無条件で** `src` のストレージに対するチェックを出す — 全範囲を append するとき、要素を retain
せず memcpy で移せるのは `src` が unique なときに限るからである。したがって「対象は `LOCAL`」版が
外してよいのは**宣言されたチェックだけ**で、`generate` は属性を読んでそのチェックだけを
差し替える。

宣言外のチェックまで外すと壊れる。GLOBAL なオブジェクトの参照カウントは維持されない
（retain も release も `global_bb` で何もしない）ので 1 のまま残り、状態を見ずにカウントだけ
比べれば unique と判定される。global な `src` を渡した append がそうなれば、要素を retain 抜きで
持ち出し、ストレージを解放する経路に入る。この op は `src` を `internal_rc_targets` にも挙げる
ので、global を渡した呼び出しにはそもそも注釈が付かない — その宣言を落とせば付いてしまうので、
`generate` 側でも無条件チェックを `RcState::Unknown` に固定して二重に塞ぐ。

**`unique_check_operand` の不変条件**: 宣言は、`generate` が出す `build_branch_by_is_unique` を
覆うか、覆わないものをディスパッチのまま残すかのどちらかでなければならない。前提 P1 と同じ
性質の、手書き宣言への依存である。宣言を複数持てるようにして `src` 側も畳むのは、`unique_check_elim` にも
共通する拡張なので別途 issue にしてある（#162）。

**op が内部で行う RC。** 一部の op は `LLVMGen::generate` の中で retain/release を出す。取り出し
系（`array_get` の要素 retain — `read_from_array_buf`、`struct_get` / `union_as` /
capture projection のコンテナからの取り出し）と、書き込み系（`array_set` / `struct_set` が上書き
した旧値を release、`array_truncate` が落ちた末尾を release、append 系の内部 retain/release）が
これに当たる。RC IR のノードを持たないので、`is_unique` と同じ op 属性で届ける。

**注釈の対象にするのは取り出し系と書き込み系である。** `generate` の中で参照カウントする op は
ほかにもあり、それらは対象を宣言せずディスパッチのまま残す（下記の表）。

**`internal_rc_targets` の対と不変条件**: op の `generate` が属性を読むのは、その op が
`unique_check_operand` か `internal_rc_targets` のどちらかを宣言しているときに限る（1 つの
`assume_local` が両方を担う）。そして**宣言は、注釈が変えうる retain/release を漏れなく覆わなければ
ならない** — すなわち `generate` が `assumed_state` を通して出すものすべてである。宣言し損ねた
操作が 1 つでもあると、注釈が「対象はすべて `LOCAL`」と言いながらその操作が非 LOCAL なオブジェクトに
当たる — 「誤りの 2 方向は対称ではない」の「壊れる側」の誤りである。前提 P1 と同じ性質の、
手書き宣言への依存になる。

**同じ `generate` が `RcState::Unknown` を直に渡して出す RC は、構成上この宣言の外側である。**
注釈はそこに届かないので、宣言が何と答えてもディスパッチのまま残る。ほぼ全 op に現れるのは
オペランドの読み出しで、`Generator::get_scoped_obj` は unboxed な global を読むときその boxed
subobject を retain する（「注釈する site」の「残す」の 3 つ目）。将来そこへ state を通すなら、
そのとき初めて宣言の担当になる。

対象は op ごとに違うので、どの値を触るかを宣言させる — `unique_check_operand` が「どのオペランド
のどのパスを見るか」を宣言しているのと同じ形である:

```rust
/// この op が `generate` の中で参照カウントする対象。結果の leaf は呼び出し側が持つ結果の
/// shape で解決するので、宣言はオペランドの型だけを見る。
fn internal_rc_targets(&self, arg_tys, type_env) -> Vec<RcTarget>;

enum RcTarget {
    /// 結果の leaf（取り出した要素・フィールド・payload）。
    Result(FieldPath),
    /// オペランドの leaf（`struct_get` が release するコンテナなど）。
    Operand(usize, FieldPath),
    /// オペランド `i` の leaf `σ` の中身（`array_set` が release する旧値など）。
    /// その値は IR のどの変数でもないので、判定にはオペランド leaf の `deep` を使う。
    Contents(usize, FieldPath),
}
```

使う場所は 3 つある。

- **サマリの走査**: `internal_rc_targets` が空でない op を RC site として数える。RC site が
  op の中にしかない関数もあるので、複製のゲートはこれを見る。
- **クローンの実体化**: 各対象を解決し（`Result(π)` は結果の leaf `π`、`Operand(i, π)` は
  `env[args[i]]` の leaf `π`、`Contents(i, π)` はその `deep`）、全部が `RootLocal` 以下なら
  op を「対象は `LOCAL`」版に差し替える。差し替えは `assuming_unique` と同じパターン（`assuming_local`）で、
  uniqueness の属性とは独立に立つ。
- **コード生成**: op の `generate` が自分の属性を読み、内部の retain/release をディスパッチ
  なしで出す。

注釈は `Destructure` と同じく op あたり 1 つの `RcState` で、**挙がった対象がすべて
`RootLocal` 以下のときだけ**付く。対象ごとに状態を分ける精密化は、実測が要求したら足す。

**clone 経路の対象は宣言から導出する。** force-unique な op は共有時にコンテナを複製し、その中で
要素・フィールドを retain-copy して旧オブジェクトを release する。対象はどれも
「`unique_check_operand` が宣言した容器と、その中身」なので、**force-unique な op には
`Operand(i, π)` と `Contents(i, π)` を対象に足す**を `internal_rc_targets` の既定合成にして、
手書きを取り出し系・書き込み系の残りだけにする。手で列挙すれば必ず落ちる面が、これで消える。

既定合成が意味を持つのは**チェックを宣言し、かつ unique 化する** op である。`is_unique` と
`_unsafe_is_storage_unique` はチェックを宣言するが uniqueness を*調べる*だけで（「全 op の値」の
`build_shape` 表）、`generate` は旗を立てるほかに参照カウントを出さないので、対象は空になる。
既定はチェックの宣言だけを見るので、この 2 op は空リストを返す override で自分に clone 経路が
無いことを述べる。既定の向きは**過剰宣言**の側に置く: 落とした対象はメモリを壊し、余分な対象は
精度だけを失う。clone 経路は共通のヘルパを通るとは限らない — `ArraySetCapacityBoundsUnchecked` は
`generate` の中に直接書いている — ので、監査はヘルパの呼び出し元の数え上げではなく、この
性質で行う。

**op ごとの宣言値は、op 内部の RC を入れる段（「着地と検証」）の着手時に書く。** 先行する段の
実測を見てからこの段をやるかを決めるので、ここでは手書きが要る op の顔ぶれだけ挙げておく（`builtin.rs` を機械的に
走査して、既定合成で覆われない retain/release を `generate` が出すもの）:

| 内部 RC の実体 | op |
| --- | --- |
| コンテナから取り出した値を retain | `ArrayUnsafeGetBoundsUnchecked`（`read_from_array_buf`）、`StructGetBody`（`get_struct_fields`）、`UnionAsBody`（`get_union_value`）、`CaptureProjectBody` |
| コンテナを release | `StructGetBody`、`UnionAsBody`（boxed のとき） |
| 上書きした旧値を release | `ArraySetBody`（`write_to_array_buf(…, true)`）、`StructSetBody`（`gc.release(old_value)`） |
| 落とした要素を release | `ArrayTruncateBoundsUnchecked`（`release_or_mark_array_slice`）、`ArrayAppendCapacityBoundsUnchecked`（copy 経路の `clone_array_buf` と `src` の release も） |
| 足した値を retain | `ArrayAppendValueCapacityUnchecked`（`append_value_into_array_buf` が個数分 retain し、渡された値を release する） |
| 既定合成だけで足りる | `StructPlugInBody`、`PunchedArrayPlugBody`（穴に move するだけで、旧値は `#punch_` が持ち出し済み。残るのは clone 経路）ほか、clone 経路しか持たない force-unique op すべて |
| 対象にしない | `WithRetainedFunctionBody`（オペランドを retain/release する）、`UnionModBody`（modifier を release し、boxed union では payload も retain/release する）。どちらも宣言すれば注釈できるが、まず宣言せずに置き、実測が要求したら足す |
| データフロー上に内部 RC が無い | `GetRetainFunctionOfBoxedValue` / `GetReleaseFunctionOfBoxedValue`（RC を出すのは生成する補助関数の本体の中で、この op のオペランドに対してではない）、`ArrayLitBody`、`DestructorMake`（新品への書き込みだけ） |

**取り出し系を落とすと、3 点鎖の狙いが半分しか実現しない。** `DeepLocal` な配列に対する
`a.@(0)` は、後続の `Release` ノードには注釈が付くが、**op 内部の retain は `array_get` の中で
ディスパッチしたまま**になる。`plan.md` が測った取りこぼしの主因がまさに boxed コンテナからの
読み出しなので、ここを覆わないと上限表（`plan.md` の、ディスパッチを全部外した測定）と
比べられない。

**4 番目の traverser は、まず健全性の前提として押さえる。** `Release` が 0 に到達したとき
呼ぶ型 traverser は、子ごとに状態バイトを読んでディスパッチする（`build_traverse` ->
`build_release_mark_nonnull_boxed_with` -> `build_release_boxed_with` ->
`build_branch_by_refcnt_state`）。**根だけ `RootLocal` な値の release に `RcState::Local` を出せるのは、
このディスパッチが子を正しく捌くからである。** `[g, g]` のような値は自分のストレージが LOCAL
なので根の非 atomic デクリメントは正しく、GLOBAL な子は traverser の `global_bb` で no-op に
なる。traverser をディスパッチなしに変えると、この注釈がそのまま壊れる（前提 P4）。状態なし版を
足す条件は「着地と検証」にある。

### 注釈のしかた

クローンの実体化のとき、入力の具体値の下で本体を前向きに 1 回走査する。

- `Retain(x, π, Unknown)` / `Release(x, π, Unknown)`: `π` 以下の**全** leaf が `DeepLocal` なら
  `RcState::DeepLocal`（新設。「コード生成」）、そうでなく全 leaf が `RootLocal` 以下なら
  `RcState::Local` に書き換える。
  `π` が複数の leaf を覆う（unboxed union の unit、部分木）ときは、その全部で判定する。
- op（unique-check と op 内部 RC）: **1 つの旗が両方を担う**ので、判定も両方を満たしたときだけ
  立つ — 宣言されたチェックが指す leaf が `RootLocal` 以下で、**かつ** `internal_rc_targets` が
  挙げた対象がすべて局所（`Result` と `Operand` は `RootLocal` 以下、`Contents` は `DeepLocal`）
  のとき、op を「対象は `LOCAL`」版に差し替える。片方だけで差し替えると、もう片方が非 LOCAL な
  オブジェクトに当たる（「誤りの 2 方向は対称ではない」の壊れる側）。チェックも対象も宣言しない
  op は差し替えの対象にならない。外れるのは宣言されたチェックだけで、同じ op が出す宣言外の
  チェックはディスパッチのまま残る（「注釈する site」）。差し替えは `assuming_unique` と同じ
  パターン — 対象 op の struct にフィールドを足し、それを立てたクローンを返すメソッドを生やす。
  `unique_check_elim` を先に走らせてあるので（「`unique_check_elim` とは別のパスにする」）、
  ここで見るのは実行時チェックが残った site だけである。
- boxed union の `Match`: variant アームは payload を retain するので、取り出し規則により
  **被検査値の leaf が `DeepLocal` のときに限り** `MatchArm` に印を付ける。印は
  `RcState::Local` — retain は根だけの操作なので、`DeepLocal` を出しても同じコードになる。
  catch-all アームは被検査値そのものを束縛するだけで retain しない。
- `Destructure`: ノードが行う参照カウント操作**すべて**が `LOCAL` なオブジェクトに対するもの
  なら `RcState::Local`。boxed コンテナならコンテナの release（コンテナ leaf の `root`）と各
  フィールドの retain（取り出し規則により、コンテナが `DeepLocal` のときだけフィールドの根が
  `RootLocal` 以下）なので、**コンテナが `DeepLocal` のときに限る**。unboxed コンテナなら名前の
  付かなかったフィールドの release で、**そのすべてが `RootLocal` 以下のときに限る**。状態を
  コンテナ側とフィールド側に分ければ boxed の `RootLocal` コンテナでも release だけは畳めるが、
  その精密化は実測が要求したら足す。

それ以外は `Unknown` のまま。global 初期化子本体は入力なしで同様に解釈する（specialize が今
`&[]` でやっているのと同じ形）。

パイプラインでの位置:
`… -> borrow_ify -> cancel -> unique_check_elim::specialize -> locality::specialize -> implement`。
相 1 のサマリ計算は locality パスの入口で、`unique_check_elim` の出力に対して行う。ゲートは
他の Max 以上のパスと同じものに加えて `!config.threaded`（threaded ビルドではパスごと走らせ
ない）。

## コード生成

**状態ディスパッチの置かれ方は 2 通りあり、注釈の届け方もそれぞれ違う。** どちらも
`build_branch_by_refcnt_state` に行き着くが、そこまでの道が違う。

| 経路 | site | ディスパッチの場所 | 注釈の届け方 |
| --- | --- | --- | --- |
| インライン | boxed 値の `Retain`（`build_retain`）、`skip_null_check` の `Retain`/`Release`（`retain_nonnull_boxed` / `release_nonnull_boxed`）、boxed union の `Match` の payload retain（payload が boxed leaf を持つ unboxed 値なら `build_retain` が降下して補助関数側へ回る） | site の位置に直接展開される | `build_retain` / `retain_nonnull_boxed` / `build_release_mark_nonnull_boxed_with` に `RcState` を通し、`Local` 以下では `local_bb` の本体だけを出す |
| 補助関数 | `Release`（`Generator::release`）、unboxed 値の子孫への降下（`build_retain` が `Generator::retain` を呼ぶ）、`Destructure`（`get_struct_fields`） | 型ごとの `retain_<型のハッシュ>` / `release_<型のハッシュ>` の中。unboxed の値ではさらにその中の traverser（`trav_release_(Array a)`） | **状態でキーした補助関数と traverser を足す** |

補助関数側の名前:

```
release_<hash>              Unknown（今日のもの）
release_local_<hash>        Local と DeepLocal
trav_release_local_(T)      unboxed の値が経由する traverser も同様
```

**`DeepLocal` は `Local` と同じ補助関数を指す。** 両者を分ける唯一の材料は子孫のディスパッチを
外した traverser で、それは下の「3 版の違い」のとおり本設計の対象外だからである。`DeepLocal` は
解析の側でだけ意味を持ち、コード生成には `Local` として届く。

`create_traverser` は既に work ごとに名前を分けており（`trav_release_` / `trav_mark_global_` /
`trav_mark_threaded_`）、`emit_rc_helper_call` も `create_traverser` も**名前で memoize して、
最初に必要になった呼び出し地点で初めて生成する**。キーに状態を足すだけで、注釈が実際に出た
(型, 状態) の組だけが生成される。

**インライン側を落とすと段 1 の取り分が半分になる。** `Retain` は補助関数を通らず
`build_retain` が展開する（`Generator::retain` を通るのは unboxed 値の子孫への降下だけ）ので、
補助関数のキーだけを増やしても boxed 値の retain には何も届かない。`plan.md` の実行回数で
retain は release と同規模の site 種別である。

**3 版の違いと、同一になる条件。**

| 版 | 根のディスパッチ | 子孫のディスパッチ |
| --- | --- | --- |
| `Unknown` | する | する |
| `Local` | しない | する |
| `DeepLocal` | しない | しない |

`DeepLocal` 版の traverser を足すのは「対象外」なので、この段では `DeepLocal` も `Local` 版を
指す（「補助関数側の名前」）。足すときに一つ効くのは、**根の下に boxed な子を持たない型では
`Local` 版と `DeepLocal` 版が一致する**ことである — 子孫のディスパッチが存在しないので違いの
出る場所が無い。`Array I64`、スカラーだけの boxed struct がこれに当たり、1 本だけ生成して
両方の注釈から指せる。判定は「この型の traverser が子の release を出すか」で静的にできる。
boxed leaf を持たない型にはそもそも補助関数も traverser も生成されない（`create_traverser` が
`is_fully_unboxed` で `None` を返す）。

各版の中身:

- `Retain`: 非 atomic インクリメント。状態ロードなし、分岐なし（今日の `local_bb` の本体）。
  develop モードでは代わりに「検証」の assert が 1 つ入るので、状態ロードと分岐が 1 組残る。
- `Release`: 非 atomic デクリメント、読んだカウントが 1 なら破棄。**差し替えるのは
  `build_release_boxed_with` の中のディスパッチだけで、その呼び出し元
  `build_release_mark_nonnull_boxed_with` が持つ `Std::FFI::Destructor` の前段（カウント 1 の
  ときに dtor を走らせる）はそのまま通す。** 別ヘルパとして書き起こすと FFI の destructor が
  黙って発火しなくなる。
- `Destructure`: `get_struct_fields` が呼ぶ retain/release を上の 2 つに差し替える。
- boxed union の `Match`: `eval_rc_match` が variant アームで出す payload の retain を、上の
  `Retain` と同じインライン形に差し替える。
- unique-check op（対象が `LOCAL` 版）: `unique_check_operand` が宣言したチェックについて
  `build_branch_by_is_unique` の状態ディスパッチを外し、参照カウントを 1 と比べる分岐だけを出す
  （今日の `local_bb` の本体）。同じ `generate` が出す宣言外のチェックはそのまま。

`RcState` に `DeepLocal` を足す（値の割り当ては「注釈のしかた」）。`implement_rc_program` の
`Retain`/`Release` アームは今 `Unknown` を assert しているので、`Local` と `DeepLocal` も
受けるようにする。

null チェックの包み（`skip_null_check`、dynamic object のチェック）は直交で不変。破棄が呼ぶ
型 traverser の**子ごとのディスパッチは残す**（前提 P4）。`DeepLocal` 版でそれも外すのは
「着地と検証」の精密化。

## 着地と検証

**設計は 1 つ、着地は site の種類ごとに分ける。** 解析も転送規則も site の種類で変わらないので
設計は割らない。一方で実装は次の順で入れ（以下、段 1-4）、各段で `benchmark/speedtest` を測る:

1. `Retain` / `Release`（RC IR ノード。`RcState` は既にある）
2. `is_unique`（op 属性）
3. `Destructure` と boxed union の `Match`（ノードのフィールド）
4. op 内部の RC（op 属性 + `internal_rc_targets`）

各段は単独で健全なので、途中で止めても壊れない。分ける利点は 2 つある。退行したときに段で
切り分けられること、そして**どの site がどれだけ効いたかの内訳が実測で出る**こと — いまは
`plan.md` のディスパッチ回数からの推測しかない（`fannkuch` の 57% が `is_unique`、
`cp_lib_lsegtree` は 15%）。

**上限表と比べられるのは 4 段目まで入れた後だけである。** 上限は
`build_branch_by_refcnt_state` のディスパッチを**全部**外して測ったものなので、途中の段の
数字はそれ自体で読む。

### `DeepLocal` 版 traverser

**`DeepLocal` は状態なし traverser を呼んでよい条件そのもの**である。`DeepLocal`
は「ここから到達できる任意のオブジェクトが LOCAL」なので、破棄が辿る先は定義上すべて LOCAL で、
子の状態を読む理由が無い。traverser は call site ごとではなく**型ごと**の関数なので site に
属性を付ける方式が使えず、実体としては型ごとに 2 本目（状態なし版）を出して `Release(DeepLocal)`
から呼び分けることになる。一族はちょうど 2 本で、`Release(DeepLocal)` が実際に出た型についてだけ
生成すればよい。上限表は traverser 内部の release も含めて測っているので、これを外したままでは
破棄が再帰する形（`binary_trees` の木の解体など）で上限に届かない。上の段の実測で `RootLocal` と
`DeepLocal` の内訳と traverser 経由の release の割合を数えてから足す。

### 検証

- **`develop_mode` の実行時 assert**: `RcState::Local` または `RcState::DeepLocal` と注釈された全 site で状態バイトを
  読み、`REFCNT_STATE_LOCAL` でなければ abort。「壊れる側」の誤りを、静かなメモリ破壊から
  その場の abort に変えるもので、手書き宣言 (P1) の誤りに対する唯一の実効的な防御なので、実装と
  同時に入れる（後追いにしない）。テストスイート全体が `develop_mode` で走るので、注釈された全
  site が全テストプログラムで動的に検査される。わざと 1 site を誤注釈してスイートが落ちる
  ことを一度示し、その破壊を戻す。
- **ダンプ水準の回帰テスト**（`--emit-rc-ir`）: 実行時 assert は「誤注釈した site を非 LOCAL な
  オブジェクトに対して実行するテストがある」ときしか鳴らない。コーパスの大半は marked object を
  1 つも作らない（`plan.md`）ので、global の近くでしか誤らない分類ミスは動的検査を素通りする。
  扉の形ごとに、注釈が付かないこと（ダンプに `@local` が出ないこと）を静的に固定する:
  `destructure <global>`、`let a = [g, g]; a.set(0, g)`、`boxed_from_retained_ptr` の流れ、
  borrow 版の呼び出しに global を渡した後に `borrow_ify` が積む `Release`、
  コンテナ経由の global 読み出し、boxed 要素型に対する `mutate_elements`。
- **カバレッジ測定**（一時プローブ、読んだら revert）: speedtest corpus で実行された
  `RcState::Local` / `RcState::DeepLocal` / `RcState::Unknown` の操作を site の種類ごとに数え、
  `plan.md` の上限測定（オペランドの leaf が確保・引数に解決される割合）と
  突き合わせる。併せてクローン数（specialize の出力関数数）を拡張の前後で比べる。
- **コンパイル時間**: 全プログラムの不動点 1 本と 2 本目の複製パスが増えるので、パス自体の
  所要時間を測る。RC パイプラインはコンパイル時間に敏感な履歴がある（#144、#76）。
- **全スイート** 3 水準、**`benchmark/speedtest`** を現 `main` の行と比較。状態ディスパッチの
  分岐構造が変わると global アクセサの合流点の形も変わるため裏返りやすいベンチ（`nbody`、
  `nbody_fold`。GH #156）を注視する。

## ファイル

| ファイル | 変更 |
| --- | --- |
| `src/rc_ir/locality.rs`（新規） | `Locality` / `ExtCond` / `ExtShape` / `LocalityKey`、転送、相 1 の記号的サマリ、相 2 と注釈 |
| `src/rc_ir/leaf_map.rs`（新規） | 葉ごとの事実を持つコンテナ `LeafMap<T>` / `LeafKey<T>` と `boxed_leaf_paths`。`Provenance` / `Uniqueness` もこれに載せ替える |
| `src/rc_ir/specialization.rs`（新規） | `unique_check_elim` から括り出した複製 skeleton |
| `src/rc_ir/ast.rs` | `RcState` に `DeepLocal`、`Destructure` と `MatchArm` に `RcState`、`RcTarget` |
| `src/ast/inline_llvm.rs` | `LLVMGen::result_locality`（既定実装なし）、`internal_rc_targets`、`assuming_local` / `assumes_local` |
| `src/fixstd/builtin.rs` | 全 77 op の `result_locality`、注釈を受ける 22 op の属性と `assuming_local`（unique-check を宣言する 18 と、内部 RC だけを宣言する 4） |
| `src/rc_ir/unique_check_elim.rs` | skeleton を括り出し、uniqueness 固有部分だけ残す |
| `src/rc_ir/codegen.rs` | ノードの `RcState` を下のヘルパへ通す |
| `src/generator.rs` | 状態を見る retain/release/is_unique 生成ヘルパ、`develop_mode` の実行時 assert |
| `src/object.rs` | 構造体フィールドの取り出し、配列バッファの読み書きと複製、union の retain、traverser 生成への状態の配線 |
| `src/ast/types.rs` | `traverser_name` が状態をキーに含める（`trav_release_local_<hash>`） |
| `src/rc_ir/` の `lower.rs`, `print.rs`, `validate.rs`, `simplify.rs`, `rc_insert.rs`, `borrow.rs`, `ownership.rs`, `provenance.rs`, `rename.rs`, `unique_check_elim.rs` | `Destructure` のフィールド追加に追従（`RcExpr::Destructure` を触る全 13 ファイルから、別行に挙げた `ast.rs` / `codegen.rs` / `locality.rs` を除いたもの） |
| `src/build/build_object_files.rs` | `specialize` の後に locality パスを差し込む |
| `src/rc_ir/mod.rs` | 新規 3 モジュールの宣言 |
| `src/fixstd/std.fix` | 初期化子の契約を、外部保持ハンドルが入る 2 つの扉のドキュメントに追記（`boxed_from_retained_ptr`、および生ポインタを渡す `mutate_boxed` / `mutate_elements`）。`std_doc/Std.md` を再生成 |

`RcState::Local` とダンプの `@local` 形は既にある。`validate` は状態を見ない。
`retain_<hash>` / `release_<hash>` と `trav_release_(T)` は名前で memoize されるので、状態を
キーに足せば生成の重複は起きない（コード生成）。

## 対象外

- 単位間サマリ（`Max` 以上には単位が 1 つしかないので、`Basic` 以下へ降ろすときに要る）。
- `DeepLocal` 用の状態なし traverser（「`DeepLocal` 版 traverser」。実測で内訳を見てから）。
- threaded ビルド（`threaded.md`）。
- 複数の uniqueness チェックを宣言できるようにする拡張（#162）。
- changelog: 最適化そのものは観測可能な振る舞いを変えない。初期化子の契約は公開ドキュメントの
  変更なので、そちらは載せる — 契約が掛かる扉は 2 つあるので、両方が読み取れる書き方にする。
