# 値の rename が名前だけを書き換えることの正しさ

この文書は、コミット b9fc814a8 (ブランチ `lsp-rename-applies-cleanly`) のコードについて書いた。以後のコードの変更には合わせない。

## 仕組み

言語サーバーの rename (`handle_rename`、`src/commands/lsp/rename.rs`) は、名前の出現を集め、その span を新しい名前で置き換える編集 (`TextEdit`) を返す。値 (グローバル値、トレイトのメンバ、ローカル変数) の rename では、出現は次の 2 つの関数が集める。

- グローバル値とトレイトのメンバ: `find_global_value_references` (`src/commands/lsp/references.rs`)。find references も同じ関数を使う。
- ローカル変数: `find_local_occurrences` (`src/commands/lsp/util.rs`)。束縛箇所を探す `find_enclosing_binder` と、使用を集める `collect_uses_of_binding` が、スコープのスタックをたどる。

ソースのどこに名前が書かれているかは、パーサが AST の span として記録する。名前は、型注釈 (`y : I64`) や名前空間 (`::Lib::helper`) と一緒に書かれることがある。その場合でも、パーサは名前だけの span を次の場所に記録する。

- 変数のパターン: `PatternInfo::aux_src`。`PatternNode::var_name_srcs` が、束縛する変数ごとにこの span を返す。
- 変数の式: `ExprNode::aux_src`。`ExprNode::var_name_src` がこれを返し、`aux_src` がない変数の式では `source` を返す。
- import 文の名前空間: `ImportTreeNode::NameSpace` の span。

## 守る性質

値の rename が返す編集は、どれもその値の名前のトークンちょうどを覆う。だから、編集を適用しても、型注釈、名前空間、import 文の項目は元のまま残る。

## 前提と、それを守っているもの

- **(P1) 名前空間付きで書ける変数の式は、名前の span を持つ。** `parse_expr_var` (`src/parse/parser.rs`) は `parse_fullname` が返す末尾の `name` トークンの span を `aux_src` に入れる。`parse_fullname` は、文法の `fullname` の最後の要素が `name` であることを assert している。パーサが変数の式を作るほかの場所は、どれも名前空間を書かない形である。演算子、`*` による bind、`S { x }` の形のフィールド、合成した `#param` がそれに当たる。そのため `source` そのものが、その出現として書き換える範囲になる。このうち演算子と bind の変数は `Std` のメンバを指す。rename は `check_rename_allowed` が `Std` のメンバを拒むので、これらを書き換えない。
- **(P2) ソースに書かれた変数のパターンは、名前の span を持つ。** 変数のパターンに `source` を与えるのは `make_pattern_var` だけで、同時に `aux_src` に名前の span を入れる。この前提は `var_name_srcs` の assert が検査する。
- **(P3) トレイトの実装は、メンバの名前を書いた span を持つ。** パーサは実装の各メンバについて、定義と型シグネチャの左辺の名前の span を `TraitImpl::member_lhs_srcs` に入れる。`Program::trait_member_symbols` がそれを `TraitMemberImpl::lhs_srcs` に写す。
- **(P4) import 文の名前空間の span は、名前空間の名前だけを覆う。** `parse_import_item_node` が名前のトークンの span を入れる。

## 論証

1. **グローバル値。** `find_global_value_references` が返すのは次の span で、どれも名前のトークンちょうどを覆う。
   - 宣言と定義の左辺 (`decl_src`、`defn_src`)。
   - トレイトのメンバなら、各実装の `lhs_srcs` (P3)。
   - その値を指す変数の式ごとの `var_name_src` (P1)。
   - import 文の `Symbol` の span と、プラグマに書いた名前。

   したがって、置き換えた後もプログラムの形は変わらない。
2. **ローカル変数。** スコープのスタックの各要素は、束縛箇所の名前の span (`var_name_srcs`、P2) を鍵にする。使用はローカル変数を指す変数の式の `source` で、ローカル変数は名前空間を持たないので、これは名前のトークンである。
   - 束縛箇所の span が名前だけになっても、どの束縛箇所をどのスタックの要素に対応させるかは変わらない。そのため、shadowing の解決も変わらない。
   - P2 が破れて名前の span がないパターンがあると、その束縛箇所はスタックから落ちる。すると外側の同名の変数が rename の対象になってしまう。この場合を assert が止める。
3. **型の rename の import 文。** `collect_import_edits_for_type` が名前空間に出す編集は、`NameSpace` の span (P4) を覆う。そのため、`Point::{@x, act_x}` の `{@x, act_x}` は残る。
4. **import 文の中の位置の解決。** `ImportTreeNode::find_node_at` は、`NameSpace` の span で子の探索を打ち切らなくなった。子はそれぞれ自分の span でカーソルの位置を判定するので、子に届く位置は変わらない。

## この論証の外にある反例

反論の検討で、次の 3 つが見つかった。どれも main (2466f802c) でも起き、このブランチの変更とは独立している。

- トレイトの rename が、`import Lib::ToQ::{to_q};` の名前空間の `ToQ` を書き換えない。トレイトの rename には、import 文の名前空間を書き換える処理がない。#444 にコメントとして記録した。
- `::Lib::Point` のように名前空間付きで書いた型を rename すると、名前空間ごと置き換わる。型の式の span は、名前空間を含めた全体を覆う。#443 の型の側である。
- 新しい名前が既存の名前と衝突しても、rename は断らない。束縛を取り違えたプログラム、型エラー、二重定義ができる。#1127 に記録した。
