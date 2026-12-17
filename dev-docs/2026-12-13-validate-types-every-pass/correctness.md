# 実体化で型の注釈を取り除くことの正しさ

この文書は、コミット c29861fae (ブランチ `validate-types-every-pass`) のコードについて書いた。以後のコードの変更には合わせない。

## 仕組み

Fix の型の注釈には 2 種類ある。式に付ける `(e : T)` (`Expr::TyAnno`) と、パターンの変数に付ける `let x : T = ...` (`Pattern::Var` の 2 つめの要素) である。どちらも型検査が型を決めるために読む。

総称のグローバル値は、使われる型ごとに `Program::instantiate_symbol` が 1 つの symbol に実体化する。実体化は、本体の型を具体的な型と unify し、`fix_types` で各ノードの型を確定する。`fix_types` はノードの型を書き換えるが、注釈の型は書き換えない。そのため、総称の本体に書いた注釈は、実体化のあとも本体の型変数のまま残る。たとえば `apply : (a -> b) -> a -> b` の本体の `let f : a -> b = ...` は、`I64` での実体化のあとも注釈が `a -> b` で、変数の型は `I64 -> I64` になる。

`Program::instantiate_expr` は、実体化した本体をたどるときに注釈を取り除く。

- `Expr::TyAnno(e, _)` は、実体化した `e` に置き換える。`e` には注釈のノードの span を与える。注釈の付いた式についての診断が、利用者の書いた注釈全体に下線を引くためである。
- `Let` と `Match` のパターンは `PatternNode::without_annotations` で、変数の注釈を取り除く。

その後ろの AST の最適化パス (`optimization::run`) と RC IR への lowering は、注釈に会うと `ExprNode::panic_annotation_remains` で panic する。develop mode では `validate_types` が、パスが受け取るプログラムと各パスの出力について、注釈が残っていないことと、型が出会う場所で一致することを確かめる。

## 性質

型検査を通ったプログラムでは、AST の最適化パスと RC IR への lowering に、`Expr::TyAnno` も `Pattern::Var(_, Some(_))` も届かない。取り除いても、どのノードの型も変わらない。

## 前提と、それを保つもの

1. **symbol の本体の入口は `instantiate_expr` だけである。** `Program::symbols` に入る本体は、`instantiate_symbols` が `instantiate_symbol` の結果として入れたものと、最適化パスが既存の symbol から作ったものだけである。entry の値と export する値は `instantiate_exported_value` が作り、注釈を持たない。この前提はコードの構造が保つ。
2. **`instantiate_expr` のたどり方は漏れがない。** `instantiate_expr` の `match` は `Expr` のすべての variant を扱い、すべての子の式をたどる。`without_annotations` の `match` は `Pattern` の 3 つの variant をすべてたどる。どちらにもワイルドカードの腕がないので、variant を足すとコンパイラが扱いを求める。`Lam` の引数は `Var` で、注釈を持たない。
3. **最適化パスは注釈を作らない。** 注釈を作る `expr_tyanno` と、変数の注釈を与える `PatternNode::make_var` の呼び出しは、型検査より前に走るパーサーと組み込みの定義の中にしかない。`set_var_tyanno` を呼ぶのは、型検査より前の名前の解決と型の別名の展開、そして `without_annotations` だけである。この前提は慣習で保たれている。develop mode では、`validate_types` が各パスの出力でこれを確かめ、破ったパスの名前を出して止まる。
4. **注釈を取り除いても型は変わらない。** 型検査は、`TyAnno` のノードの型を注釈の型と unify し、子の式をその型で検査する。そのため、`fix_types` のあとでは、子の式の型と注釈のノードの型は等しい。develop mode では、`validate_types` が最適化パスの入力でこれも確かめる。

## 手順

1. 前提 1 から、最適化パスが受け取る symbol の本体は、すべて `instantiate_expr` の出力か、それからパスが作ったものである。
2. 前提 2 から、`instantiate_expr` の出力には、式の注釈も変数の注釈もない。
3. 前提 3 から、パスが作った本体にも注釈はない。よって、どのパスにも lowering にも注釈は届かない。
4. 前提 4 から、注釈のノードを子の式に置き換えても、その位置の型は変わらない。パターンの変数の注釈を外すことは、パターンの型 (`PatternNode` の `info.type_`) を変えない。

## 反証

論証を書いていない reader に、論証を壊すプログラムを探させた。注釈を次の位置に書いたプログラムを、develop mode で `-O none`、`-O basic`、`-O max` のそれぞれでビルドして実行した。

- 型の別名、関数の位置、数のリテラルの配列、`eval` の両側、`FFI_CALL` の引数と結果
- 総称の本体の中の型変数と関連型、opaque type を返す関数、トレイトの実装
- 入れ子の struct と union のパターン、`loop` の状態のタプル
- トップレベルの式の全体

`fix test`、doc test、`FFI_EXPORT` を使う動的ライブラリの出力も試した。どれもビルドが通り、正しく動いた。反例は見つからなかった。
