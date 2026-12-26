# ターゲットごとの設定: ビルドがどのセクションを読むか

この文書は、コミット d77d394e8 のコードについて述べる。

`fixproj.toml` の `[build]` の下には、ターゲットの名前をつけたセクションを書ける。`[build.native]`、`[build.wasm]`、`[build.wasm32-unknown-emscripten]` の 3 つである。C などのコードをコンパイルしてリンクするための設定を、ターゲットごとに分けるためのもので、次の 6 つのフィールドを持つ。

- `preliminary_commands`
- `objects`
- `static_links`
- `dynamic_links`
- `library_paths`
- `ld_flags`

## 守る性質

ビルドのターゲットを T とする。T は、`--target` があればその値、なければメインプロジェクトの `[build]` の `target`、どちらもなければコンパイラを実行しているマシンである。依存ライブラリの `target` は使わない。

メインプロジェクトとすべての依存ライブラリについて、ビルドは次の順でセクションを読み、値をこの順に並べる。ほかのターゲットのセクションは読まない。

1. `[build]`
2. `[build.native]` か `[build.wasm]` のうち、T が当てはまるほう
3. T のターゲットトリプルの名前のセクション (`[build.wasm32-unknown-emscripten]`)
4. `fix test` のメインプロジェクトだけ、`[build.test]`

ライブラリだけは、1 つのプロジェクトの中で、静的にリンクするものを全セクション分並べてから、動的にリンクするものを並べる。プロジェクトの間では、メインプロジェクトの分がすべて先に来て、依存ライブラリの分が続く。

## 前提

- **P1. 依存ライブラリの設定を読むとき、ターゲットは決まっている。** `ProjectFile::set_config` が、依存ライブラリのときに `Configuration::is_target_set` を assert する。
- **P2. コマンドラインの `--target` は、プロジェクトファイルの `target` に上書きされない。** `Configuration::of_project_in_current_dir` は、`--target` の値を設定してからプロジェクトファイルを読む。`set_config` が使う `Configuration::set_target_if_unset` は、決まっているターゲットを変えない。
- **P3. 一度決まったターゲットは変わらない。** `Configuration` の `target` は非公開のフィールドで、値を代入するのは `set_target` だけである。テストのほかで `set_target` を呼ぶのは、P2 の 2 つの関数だけである。
- **P4. 読むセクションは、ターゲットについての網羅的な `match` で決まる。** `ProjectFileBuild::foreign_code_sections` の `match` には `_` の腕がない。ターゲットを増やすと、対応を書くまでコンパイルが通らない。
- **P5. 6 つの設定をプロジェクトファイルから読むのは `ProjectFile::add_foreign_code_settings` だけである。** フィールドはどれも `project_file.rs` の外から見えない。

## 理由

1. `set_config` は、セクションを読む前に、ターゲットを決めるか、決まっていることを確かめる。メインプロジェクトでは `set_target_if_unset` が決める。依存ライブラリでは P1 による。
2. P2 と P3 から、そのターゲットは T で、最後まで変わらない。だから、どのプロジェクトのセクションも同じ T で選ばれる。
3. P4 から、選ばれるのは「守る性質」に挙げたセクションで、並びもその順になる。`add_foreign_code_settings` は、その並びのまま値を追加する。
4. P5 から、ほかの経路で値が混ざることはない。

ターゲットのトリプルは、`target_triple.rs` の定数 `WASM32_EMSCRIPTEN_TRIPLE` と、`ProjectFileBuild` の serde の属性の 2 か所に書かれている。属性には文字列リテラルしか書けないためで、2 つが食い違うと `test_the_target_of_the_project_file_picks_the_sections` が失敗する。
