# RC IR の検証器の型の一致の検査の正しさ

この文書は、コミット 5fbdf96bf (ブランチ `rc-ir-validate-types`) のコードについて書いた。以後のコードの変更には合わせない。

## 仕組み

RC IR の検証器 `validate` (`src/rc_ir/validate.rs`) は、develop mode のビルドで、RC IR を作った直後と RC IR のパスのそれぞれの直後に走る (`build_object_files.rs` の `validate_rc_ir`)。走る場所は、`lower_program`、`simplify`、`insert_rc`、`split_rc_units`、`borrow_ify`、`cancel`、`specialize`、`locality`、`sink_retains`、`lend_reads` と、その間の到達しない関数の除去の後である。

検証器は、関数の本体とグローバル値の初期化式を、束縛を有効範囲に入れながらたどる (`Validator`)。この変更で、2 つの型が突き合わさる場所ごとに、両者が等しいことを確かめるようにした。

- 束縛 (`bind`) は、変数の名前とその型を有効範囲 `scope` に記録する。
- 変数の使用 (`use_callee`) は、名前を `scope` で引き、なければ関数とグローバル値の表 `global_types` で引く。どちらにもない名前は panic する。見つかった型と、使用が持つ型が等しいことを確かめる。
- 束縛を作るもの (`Var`、`App`、`Closure`、`Match`、アームの binder、`DestructureUnboxed` のフィールド) のそれぞれで、束縛の型が、それを定める側の型と等しいことを確かめる。
- 関数の引数・結果・本体と、グローバル値の初期化式の型が、宣言の型と等しいことを確かめる (`check_signature`)。

`Builtin` 演算が受け取る型と返す型、capture パラメータの型は、書かれたとおりに信用する。

## 性質

検証器が受け入れた RC IR では、上に挙げたすべての突き合わせの場所で、2 つの型が等しい。したがって、`Builtin` 演算と capture パラメータを除いて、RC IR は型が整合している。

## 前提と、それを保つもの

1. **`TypeNode` の等しさは、型の式の等しさである。** `PartialEq for TypeNode` は `eq_key` で型の式だけを比べ、ソース上の位置などの付帯情報を比べない。コードが保つ。
2. **`RcExpr` の継続の鎖は、ちょうど 1 つの `Ret` で終わる。** `Ret` 以外の構築子はどれも継続をちょうど 1 つ持ち、`returned_var` の match はすべての構築子を扱う。`RcExpr` の形が保つ。
3. **アームの binder は、variant のアームでは variant の payload を、catch-all のアームでは scrutinee 全体を受け取る。** code generation は、前のアームが選ばない値を最後のアームへ送る。そのため、この前提は、variant のアームが union の variant を選び、catch-all が続かないならすべての variant を選ぶときに成り立つ。検証器はこの条件も確かめる。
4. **RC IR の型は、1 つの正規の形で書かれている。** 型の別名は展開され、型変数は残らない。lowering が、実体化を終えた AST の型を使うことで保たれる。慣例で保たれている前提である。
5. **名前は、関数かグローバル値の 1 つを指す。** RC IR はプログラム全体で作って最適化し、コンパイル単位はその後で切り出す。検証器は、関数とグローバル値の名前が互いに異なることも確かめる。

## 手順

1. 前提 2 から、関数の本体、グローバル値の初期化式、match の各アームの値は、`returned_var` が返す変数に定まる。
2. 束縛の型は `bind` が記録し、使用の型は `use_callee` が記録された型と比べる。前提 5 から、関数とグローバル値を名指す使用も、ただ 1 つの定義の型と比べられる。
3. 束縛を作るもののそれぞれで、束縛の型が定める側の型と等しいことを確かめる。前提 3 から、アームの binder の型の照合は、実際に受け取る値の型との照合である。
4. 前提 1 から、2 と 3 の等しさは型の式の等しさで、前提 4 から、同じ型は等しいと判定される。

## 反証

論証を書いていないレビュアーに、論証を壊すものを探させた。

- **誤検出:** テストスイート全体、speedtest の 74 ケースの 4 つの最適化レベルと threaded のビルド、型の別名・関連型・opaque な型・newtype・ラムダの集合・FFI を含む手書きのプログラム、外部のプロジェクトの `fix test` で、検証器の誤った panic は出なかった。
- **すり抜け:** 5 種類が見つかった。関数とグローバル値の名前の重複、catch-all のない網羅的でない variant のアーム、union でない scrutinee への variant のアーム、union の `DestructureUnboxed`、func ABI の関数を対象にする closure である。どれも今の lowering は作らない。この変更で、5 種類すべてを検証器が止めるようにした。
