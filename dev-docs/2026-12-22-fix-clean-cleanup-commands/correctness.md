# `fix clean` の cleanup_commands の正しさ

この論証は commit 9f4308990 のコードについて書いた。以後の変更には合わせない。性質を守るのは、`src/tests/test_clean.rs` と `src/tests/test_preliminary_commands.rs` のテストである。

## 仕組み

`fixproj.toml` の `[clean]` に `cleanup_commands` を書くと、`fix clean` (`clean_command`) は `.fixlang` の中身を消したあと、そのコマンドをプロジェクトのディレクトリで順に実行する。コマンドは `CommandLine` として読む。`CommandLine` は、読み込みの時点で空の配列を拒む。`build` と `build.test` の `preliminary_commands` も同じ型で読む。

## 保つ性質

1. `fix clean` は、どの場合も先に `.fixlang` の中身を消す。
2. カレントディレクトリに `fixproj.toml` が無ければ、それ以上何もしない。
3. `fixproj.toml` を読めれば、その `cleanup_commands` を書かれた順に 1 回ずつ、プロジェクトのディレクトリで実行し、最初の失敗で止めて 0 以外の終了ステータスで終わる。
4. `fixproj.toml` を読めなければ、コマンドを実行せずに 0 以外の終了ステータスで終わる。
5. どの場合も、コマンドの配列が空であることによるパニックは起きない。
6. 依存プロジェクトの `cleanup_commands` は実行しない。

## 前提と、それを守るもの

- **P1.** `ProjectFile::read_file` は、TOML を読んで `validate` を通してから値を返す。`CommandLine` の `Deserialize` が空の配列をエラーにするので、返った値の中のコマンドはどれもプログラムを持つ。型が守る。
- **P2.** `ProjectCommand` は `ProjectCommand::new` でしか作れず、`new` は `CommandLine` を受け取る。よって `ProjectCommand::process` が配列の先頭を読むとき、要素がある。型と可視性が守る。
- **P3.** `ProjectFile::absolute_project_dir` は、`fixproj.toml` の親ディレクトリを絶対パスにする。`clean_command` が読む `Path::new("fixproj.toml")` の親は空のパスで、`to_absolute_path` はそれをカレントディレクトリにする。

## 段階

1. `clean_command` は、`fixproj.toml` を調べる前に `remove_inside_dot_fixlang` を呼ぶ。これで性質 1 が成り立つ。削除の失敗は無視している (#289)。
2. `Path::exists` が偽なら `Ok(())` を返す。これで性質 2 が成り立つ。
3. `read_file` が失敗すれば、`?` でエラーを返し、`main` の `panic_if_err` が 0 以外の終了ステータスにする。これで性質 4 が成り立つ。
4. 読めたら、`cleanup_commands` が `commands_in_project_dir` を通して、P3 のディレクトリを作業ディレクトリに持つ `ProjectCommand` の列を作る。`ProjectCommand::run` は `status()` を 1 回呼び、起動の失敗と 0 以外の終了をエラーにする。`for` と `?` で最初のエラーで止まる。これで性質 3 が成り立つ。
5. P1 と P2 により、配列の先頭の読み出しは失敗しない。これで性質 5 が成り立つ。
6. `clean_command` は root の `fixproj.toml` しか読まず、依存も lock file も読まない。これで性質 6 が成り立つ。

## 反証で見つかったこと

正しさの論証を崩すプログラムを探すレビューでは、上の性質の反例は見つからなかった。性質の外で、次の 2 つが変わることを確かめた。どちらも意図した変化として受け入れた。

- `[build.test] preliminary_commands = [[]]` のように空のコマンドを含む `fixproj.toml` は、`fix check` や `fix clean` を含む、`fixproj.toml` を読むすべてのコマンドで読み込みエラーになる。前は `fix test` でコマンドを実行するときにパニックし、ほかのコマンドは通っていた。path で指定した依存の `fixproj.toml` に同じ形があると、依存元のビルドも読み込みエラーになる。
- `fix clean` は `fix_version` を確かめない。このコンパイラを除く `fix_version` を持つプロジェクトでも、`cleanup_commands` を実行する。

`preliminary_commands` の各コマンドは 2 回実行される (#667)。`ProjectCommand::run_reading_ld_flags` がその動作を保っている。`cleanup_commands` は `run` で 1 回だけ実行する。
