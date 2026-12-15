# RC IR validator

RC IR の well-formedness を静的に検査する、コンパイラ開発時専用のチェッカ。実装は `src/rc_ir/validate.rs`。
消費モデルの仕様は `rc-ownership-model.md` にある。

## 位置づけ

valgrind と uniqueness assert は「その入力でその経路を踏んで初めて」壊れる動的な網である。validator は
静的・全域で、**RC を書き換えたパスの直後**に走るので、壊した張本人のパスを名指しできる。両者は補完関係にある。

検査が失敗したら panic する。RC IR が malformed であることはコンパイラの内部エラーで、そのまま進めば
誤ったバイナリを吐くため、続行より停止が正しい。

## 走る場所と gate

`lower_and_insert_rc` と `optimize_rc_program`（`src/build/build_object_files.rs`）が、`validate_rc_ir`
を通して、lowering と各パスの直後に呼ぶ: lower_program / simplify / insert_rc / split_rc_units /
borrow_ify / cancel / specialize / locality / sink_retains / lend_reads と、その間の到達しない関数の除去。

`validate_rc_ir` は `config.develop_mode` のときだけ検査する。通常の `fix` ビルドでは走らない。

RC IR はプログラム全体で作って最適化し、コンパイル単位はその後で切り出す。そのため、グローバルへの参照
（直接呼び出しの callee・funptr atom・グローバルオペランド）は、どれもそのプログラムの関数かグローバル
値に解決される。ローカル名は大域一意な fresh 名なので、関数とグローバル値の名前を許しても、ぶら下がった
ローカルを見逃すことはない。

外部プロジェクト（fixlang_minilib / project_euler 等）で試すときは、`fix build --develop-mode` または
`fix test --develop-mode` でビルドする。

## 構造の検査

束縛名がプログラム全体で一意であること。シャドーイングを禁じ、2 つの関数やグローバル値が同じ名前を
束縛することもない。また、各変数使用がスコープ内の束縛か、関数かグローバル値に解決されること。match アームの payload はそのアームの本体でだけスコープに入る
（兄弟アームの間では外れる）。

さらに、型が示すだけで型検査では強制されない構造の不変条件:

- `Retain`/`Release` の path が `rc_units` の要素の上（またはちょうどその位置）で止まること。
- capture パラメータが closure ABI のときちょうど存在すること。
- match が 1 つ以上のアームを持ち、catch-all アームがあれば最後にあること。バリアントを選ぶアームは union の
  バリアントを選び、catch-all アームが続かないなら、すべてのバリアントを選ぶこと。code generation は、
  前のアームが選ばなかった値を最後のアームへ送るからである。
- 関数とグローバル値の名前がすべて異なること。
- `DestructureUnboxed` が unboxed な struct を分解すること。
- クロージャ値が、クロージャ ABI の関数（arrow 型の関数）を対象にすること。
- `Llvm` op の埋め込みオペランド名が `args` と一致すること。
- **closure の捕捉順**: `Closure(FuncRef, captures)` の格納レイアウトと、対象関数の
  `InlineLLVMCaptureProjectBody` が持つ `cap_tys` が一致すること。両者は同じレイアウトの二重記録で、
  片方だけ書き換えた rewrite は全射影を別スロットに向ける。射影自身についても、その関数の capture
  パラメータを読むこと・レイアウトにあるスロットを指すこと・関数内の他の射影とレイアウトが一致する
  ことを見る。

## 型の一致の検査

型が合うべき 2 つの場所の型が等しいことを、場所ごとに見る。

- 変数の使用の型が、その束縛の型と等しいこと。関数とグローバル値を名指す使用は、その定義の型と等しい
  こと。
- move の結果の型が、元の値の型と等しいこと。
- 呼び出し先 (callee) が関数の型を持ち、引数の型と結果の型が、callee の型の引数と結果の型と等しいこと。
  クロージャは arrow 型 (`A -> B`) の 1 引数を受け取り、func 型 (引数をまとめて受け取る関数の型) の関数は
  その引数をまとめて受け取る。
- closure 値の型が、対象の関数の型と等しいこと。
- match の各アームが、match の型の値で終わること。アームが束縛する変数の型が、受け取る値の型と等しい
  こと。バリアントを選ぶアームはバリアントの中身を、残りを受けるアーム (catch-all) は scrutinee 全体を
  受け取る。
- `DestructureUnboxed` が束縛する変数の型が、container のフィールドの型と等しいこと。
- 関数の引数・結果・本体と、グローバル値の初期化式の型が、宣言の型と等しいこと。

builtin 演算 (`RcRhs::Builtin`) が受け取る型と返す型、クロージャのキャプチャを受け取るパラメータの型は、
書かれたとおりに信用する。

## 参照カウントの検査（未マージ）

参照収支・use-after-consume・アーム出口の一致を見る検査は、**issue #105** の一部として実装済みで、
ブランチ `rc-ir-validate-reference-counting` にある。マージは次に RC のパスを触るときまで保留している。

保留の理由は保守コストである。この検査は `origin` の別名近似と `borrowed_units` の宣言に依存し、unbox
union（`Option` / `Result` / `LoopState` が該当する）を丸ごと除外している。モデルが codegen からずれると
偽陽性が panic として出て、他人のテストを止める。網が実際に働く場面 — RC のパスを新設または改造する
とき — に戻すのが釣り合う。

戻すときの陽性対照は 2 つある。修正前のコンパイラを worktree に建てて、その RC IR で検査が発火すること
を見る。

- `83a65cc8` 時点のコンパイラ + `match u { some(a) => a.@(0) + (if u.is_some {1} else {0}), none(_) => 0 }`
  （`box union`）。scrutinee をアーム内で読む形で、当時の RC 挿入は解放後使用と二重 release を出す。
- 同コンパイラ + boxed struct 引数を destructure するだけの関数。ownership 推論が `Borrow` と誤推論し、
  borrow 版が所有していないコンテナを release する。

## 検査を変えるときに通す検証

1. **単体テスト**: `validate.rs` 内で malformed な RcExpr を組み、`should_panic` で検出を確認する。
2. **偽陽性ゼロ**: 全テストスイートを 3 つの opt レベル（default / basic / none）で通す。加えて gate を
   一時的に無条件 true にして、fixlang_minilib 全サブプロジェクト（`fix test -O max`）と project_euler の
   ビルドを回す。実プログラム 60 本規模・毎回約 2,000 関数が掛かるので、除外規則の抜けはここで出る。
