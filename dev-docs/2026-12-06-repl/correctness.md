# REPL の入力が見る名前と、キャッシュの正しさ

この文書は、コミット b7f63cf88 (ブランチ `repl-prototype`) のコードについて書いた。以後のコードの変更には合わせない。

## 仕組み

`fix repl` は、打たれた入力を 1 つずつパースする。入力は式、定義、`import` 文のどれかで、それぞれ自分だけのモジュール `Repl.Input<n>` に入る。モジュールの名前と、そのモジュールが持つ `import` 文は、`Session` (`src/commands/repl/session.rs`) が決める。

`Session` が持つ状態は次の 2 つの列である。

- `imports`: 打たれた `import` 文。打たれた順に並ぶ。
- `definitions`: 打たれた定義。1 つの定義は、名前 `name` と、そのモジュールを組み立てた `Arc<Assembled>` を持つ。同じ名前の定義を後から打つと、列の後ろに足される。

新しい入力のモジュールが何を見るかは `Session::scope` が決める。

```rust
fn scope(&self, hidden: Option<&Name>) -> Scope<'_>
```

`Scope` は、`imports` 全部と、名前ごとに最後の定義のモジュールを持つ。ただし `hidden` に渡した名前は除く。`Scope::module` は、それをモジュールの `import` 文に直す。

- 打たれた `import` 文は、取り込む側 (`importer`) を新しいモジュールに替えて、そのまま写す。
- 定義 1 つにつき、`import Repl.Input<k>::name;` と同じ文を 1 つ作る (`ImportStatement::import_to_use`、出どころは `ImportOrigin::Written`)。

入力の種類ごとの `scope` の呼び方は次のとおりである。

| 入力 | 呼び方 | 作るモジュール |
| --- | --- | --- |
| 定義 `f : T = e;` | `scope(Some(f))` | `f` だけを定義するモジュール (`Session::define`) |
| 式 `e` | `scope(None)` | `e` を本体に持つ入口を定義するモジュール (`Session::assemble_evaluation`) |
| `import` 文 | `scope(None)` | 入口だけを定義するモジュール (`Session::import`) |

式のモジュールでは、`Evaluation::wrap` が式を包んで入口の本体にする。たとえば値を表示するときは `::Std::IO::println(::Std::ToString::to_string(e))` になる。包むのに使う名前は、すべて `::` で始まる絶対パスで書く。`assemble_running` は、書いた絶対パスの名前を `Program::inject_abs_path_imports` に渡し、`ImportOrigin::AbsolutePath` の文としてモジュールに足す。

ビルドするたびに、`Session::config_of` が `definitions` のモジュールすべてと、いまの入力のモジュールを 1 つのプログラムに入れる (`GeneratedSources::Repl`)。

型検査の結果はキャッシュされ、モジュールのソースファイルのパスと内容で引かれる。入力のソースは `save_input` が書き出す。内容は打たれたテキストそのもので、パスにはモジュールの名前、入力の種類、`Scope` から作ったハッシュが入る。

## 守る性質

1. 定義 `f` の本体に現れる `f` は、その定義自身を指す。
2. 一度チェックを通った定義は、後からどの入力を打っても、チェックしたときと同じ定義を指し続ける。
3. 新しい入力は、名前ごとに最後に打たれた定義を見る。
4. 打たれた `import` 文が見えるようにした名前は、どの入力からも見える。定義と名前がぶつかったら、ソースファイルと同じく曖昧さのエラーになる。
5. REPL が式を包むのに書いた名前は、式の中の修飾なしの名前からは届かない。
6. キャッシュから読んだ型検査の結果は、いまのプログラムを検査した結果に等しい。

## 前提

- **P1. Fix の名前解決。** 修飾なしの名前は、そのモジュール自身の定義と、`import` 文が見えるようにした実体の中から探す。候補が複数あれば、型で 1 つに決まらない限り曖昧さのエラーになる。
  - コンパイラが守る。
- **P2. 組み立てたモジュールは変わらない。** `Assembled` は `Arc` で持ち、作った後に書き換えない。`Session` は `imports` と `definitions` に足すだけで、取り除くのは `:reset` がすべてを捨てるときだけである。
  - `Session` のメソッドが守る。`definitions` を書き換えるのは `define` の `push` と、`Session` を作り直す `reset` だけである。`:reset` の後の状態は `test_repl_forgets_everything_on_reset_and_ends_on_quit` が確かめる。
- **P3. どのビルドにも全部の定義が入る。** 後の定義に隠された定義も入る。
  - `config_of` が `self.definitions` を 1 つ残らず `ReplBuild` に入れる。
- **P4. モジュールの名前はセッションの中で重ならない。** `new_module_name` は番号を 1 ずつ増やし、読み込んだプロジェクトのモジュールが使っている名前を飛ばす。番号が最初に戻るのは、`:reset` がモジュールをすべて捨てたときだけである。
  - `new_module_name` が守る。読み込んだモジュールとの重なりは `test_repl_loads_a_project_with_modules_named_as_the_inputs` が確かめる。
- **P5. 依存のハッシュ。** `Program::module_dependency_hash` は、モジュールが `import` 文でたどれるモジュールすべてのソースのハッシュ (パスと内容) と、`Configuration::elaboration_hash` と、コンパイラのビルド時刻から作る。
  - `module_dependency_hash` が守る。
- **P6. 絶対パスが足す文は、名前を見えるようにしない。** `ImportOrigin::AbsolutePath` の文は依存とエラー検査のためにあり、`import::is_accessible` はこの文を数えない。
  - `ImportOrigin::makes_names_accessible` が守る。REPL では `test_repl_keeps_the_names_it_writes_out_of_the_expression` が確かめる。このテストは、`AbsolutePath` も名前を見えるようにする変更を入れると落ちる。
- **P7. モジュールの中身を決めるものは、すべてパスのハッシュに入る。** 中身を決めるのは、名前、入力の種類、打たれたテキスト、`Scope` である。`Scope::module` が読む `Scope` の部分は、すぐ隣の `Scope::push_to` がハッシュに入れる。
  - 2 つの関数を同じ `impl` に並べて置くことで守る。`Scope::module` が読むものを増やすときは、`push_to` にも足す必要がある。コンパイラはこれを検査しない。

## 論証

1. **性質 1 (再帰)。** 定義 `f` のモジュールは `scope(Some(f))` から作るので、`f` を取り込む文を持たない。P1 より、本体の `f` はモジュール自身の定義 `f` だけを指す。
2. **性質 2 (古い定義の固定)。** 定義のモジュールは、チェックしたときの `Scope` から作った `import` 文を持つ。P2 よりその文は後から変わらず、P3 より文が指すモジュールはどのビルドにも入っている。P4 より、同じ名前の別のモジュールが割り込むこともない。よって、その文が指す定義はチェックしたときと同じである。
3. **性質 3 (最新の定義)。** `scope(None)` は、名前ごとに `definitions` の最後の定義のモジュールを選ぶ。新しい入力のモジュールは、名前ごとにそのモジュールだけを取り込むので、P1 より最後の定義を見る。
4. **性質 4 (`import` 文)。** `Scope::module` は、打たれた `import` 文を新しいモジュールすべてに写す。定義を取り込む文が `import` 文を消すことはないので、`import` 文が見えるようにした名前はいつも見える。定義の名前とぶつかれば、P1 より曖昧さのエラーになる。
5. **性質 5 (包む名前)。** 包むのに書いた名前は絶対パスなので、モジュールに足されるのは `AbsolutePath` の文だけである。P6 より、その文は修飾なしの名前の届き先を増やさない。たとえば `import Std::{I64, String, IO};` の後で `to_string(5)` と打つと、包むのに書いた `::Std::ToString::to_string` があっても、`to_string` は見つからない名前として報告される。
6. **性質 6 (キャッシュ)。** P7 より、2 つのモジュールのパスと内容が等しければ、モジュールの中身も等しい。P5 より、依存のハッシュが等しければ、たどれるモジュールのソースもすべて等しい。よって、キャッシュから読んだ結果は、いまのプログラムを検査した結果に等しい。

## 反例として調べたもの

次の入力で、上の性質が破れないことを確かめた。

- `:reset` の後に、捨てたモジュールと同じ番号を使う入力。`:reset` は `definitions` を空にするので、古い番号のモジュールを取り込む文は残らない。同じ名前のモジュールが前と違う `Scope` を見るときは、P7 よりパスが変わる。テキストが同じで `import` 文が違う入力は `test_repl_compiles_one_text_anew_where_what_it_imports_differs` が確かめる。
- REPL を動かしている間に、プロジェクトのソースを書き換えること。書き換えたソースは `:reset` まで読み直さない。読み直したときは、P5 よりキャッシュの鍵が変わる。
- `:opt` で最適化の水準を変えること。型検査の結果は水準によらない。水準が決めるのは生成するコードで、オブジェクトファイルのキャッシュは `Configuration::object_generation_hash` で水準を区別する。
