# rename の編集がプロジェクトのソースファイルに収まることの正しさ

この文書は、コミット 035a9064d (ブランチ `lsp-rename-dependency-mixed-import`) のコードについて書いた。以後のコードの変更には合わせない。

## 仕組み

言語サーバーの rename (`handle_rename`、`src/commands/lsp/rename.rs`) は、編集を 2 つの所から作る (`rename_edits`)。

- (a) 名前を変えるもの `symbol` を指す出現 (`diag.index.occurrences_of(symbol)`) ごとに、その span を新しい名前で置き換える編集。
- (b) `symbol` が構造体かユニオンの型のとき (`struct_or_union_of`)、その型のアクセサとほかの項目を、型の名前空間の下に並べて import する文 (`mixed_imports_of_type`) ごとに、文全体を書き直す編集 (`rebuild_mixed_imports_for_type`)。構造体の名前を変えるとアクセサは新しい名前の名前空間へ移り、ほかの項目は元の名前空間に残るので、こうした文は書き直しが要る。

rename は、編集を作る前に `check_rename_allowed` を通る。この関数は、(a) の出現の span と (b) の文の span を連ね、どれか 1 つでもプロジェクトのソースファイルの外にあれば、`` Cannot rename: `<file>`, outside this project, refers to this symbol. `` で拒否する。`prepareRename` (`handle_prepare_rename`) も同じ関数を通る。

## 守る性質

`rename_edits` が返す編集は、どれもプロジェクトのソースファイル (`DiagnosticsResult::project_source_contents` のキー) の中にある。

そのため、名前の変更の後の検査が編集をソースに適用する `EditMoves::edited_sources` の `unwrap` は失敗せず、依存先のファイルを書き換える編集も返らない。

## 前提

- P1 (構成): `rename_edits` の編集の span は、(a) の span と (b) の span の和に含まれる。`rebuild_mixed_imports_for_type` は `mixed_imports_of_type` の結果を 1 対 1 に写す。(a) の編集のうち (b) の文の中にあるものを除く `retain` は、編集を削るだけである。
- P2 (呼び出しの順): `handle_rename` は、同じ `diag` と `symbol` で `check_rename_allowed` を呼び、それが通ったときだけ `rename_edits` を呼ぶ。
- P3 (構成): `check_rename_allowed` と `rename_edits` は、同じ `struct_or_union_of` と `mixed_imports_of_type` を同じ `Program` に対して呼ぶ。
- P4 (構成): ファイルの照合はどこでも同じ形で行う。`is_in_project` は `project_source_of(span).is_some()` であり、`project_source_of` と `edited_sources` は、どちらも `to_absolute_path(&span.input.file_path)` を鍵に `project_source_contents` を引く。

## 論証

1. `check_rename_allowed` が通ったとき、(a) と (b) の span はどれもプロジェクトのソースファイルの中にある (P3 により、(b) は `rename_edits` が使うものと同じ集合である)。
2. P2 により、`rename_edits` はそのときだけ呼ばれる。P1 により、その編集はどれも (a) か (b) の span にあるので、プロジェクトのソースファイルの中にある。
3. P4 により、`edited_sources` は各編集のファイルを `project_source_contents` の中に見つける。

`rename_edits` は、この性質を assert でも述べる。(a) の出現がプロジェクトの外にあれば `project_source_of` の `unwrap_or_else` が、(b) の文がプロジェクトの外にあれば新しい `assert!` が止める。

## 反証で調べたこと

論証を書いていない読み手が、次の形を LSP の統合テストとして実行し、どれも `prepareRename` と rename の両方が拒否されることを確かめた。

- 依存先が `hiding` の側に、アクセサとほかの項目を並べる (`import Main hiding Point::{act_x, user_helper};`)。
- 入れ子の名前空間の型 (`Geo::Point`) を、依存先が `import Main::{Geo::Point::{act_x, user_helper}};` で import する。
- 依存先がアクセサだけを import するときの、フィールドの rename。
- ユニオンの型と、そのバリアントの rename。

この変更の外に残る弱点が 1 つある。`check_rename_allowed` と `edited_sources` の間にプロジェクトのファイルがディスクから消えると、`edited_sources` の `to_absolute_path(..).unwrap()` が失敗する。間はごく短く、テストでは再現できていない。
