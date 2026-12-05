# 絶対パスが修飾なしの名前に届く範囲を変えないことの正しさ

この文書は、コミット 995365384 (ブランチ `abs-path-not-relative`) のコードについて書いた。以後のコードの変更には合わせない。

## 仕組み

Fix のソースでは、名前を 2 つの形で書ける。

- **絶対パス**: `::Std::IO::println` のように `::` で始める。`import` していないモジュールの実体にも届く。
- **修飾なしの名前**: `println` や `IO::println` のように `::` で始めない。そのモジュールの `import` 文が見えるようにした実体のうち、名前が後ろから一致するものに届く。

各モジュールの `import` 文は `Program::mod_to_import_stmts` に入っている。1 つの文は `ImportStatement` で、取り込むモジュール、取り込む項目 (`items`)、外す項目 (`hiding`) と、文の出どころ `origin` を持つ。

```rust
pub enum ImportOrigin {
    /// ソースに書かれた `import` 文、またはコンパイラがソースに書き込む文。
    Written,
    /// どのモジュールも持つ、自分自身と `Std` の import。`Std` を明示して import すると置き換わる。
    Default,
    /// 絶対パスで書いた名前 1 つにつきコンパイラが足す文。
    AbsolutePath,
}
```

`AbsolutePath` の文は、パーサがモジュールを読み終えたときに `Program::inject_abs_path_imports` が足す。ソースに現れた絶対パスごとに、`import Mod::Ns::name;` と同じ形の文を作る (`ImportStatement::for_absolute_path`)。この文の役目は 2 つある。

- 絶対パスが指すモジュールを、書いたモジュールの依存として数えさせる。依存は、型検査のキャッシュの鍵 (`Program::module_dependency_hash`) を決める。
- 存在しないモジュールや実体を指す絶対パスを、ほかの `import` 文と同じ検査 (`check_imports`、`validate_import_statements`) で報告させる。

修飾なしの名前が届くかを判定するのは `import::is_accessible` で、`origin` が名前を見えるようにする文 (`ImportOrigin::makes_names_accessible`、`Written` と `Default`) だけを数える。

```rust
pub fn is_accessible(stmts: &[ImportStatement], name: &FullName) -> bool {
    stmts
        .iter()
        .any(|stmt| stmt.origin.makes_names_accessible() && stmt.covers(name))
}
```

**Examples**

```fix
module Main;
import Std hiding Tuple2;
type Tuple2 a b = struct { fst : a, snd : b };

first : Tuple2 a b -> a;     // Tuple2 は Main::Tuple2 だけを指す
first = |t| t.@fst;

std_pair : ::Std::Tuple2 I64 I64;   // Std::Tuple2 に届く。ほかの行の Tuple2 は変わらない
std_pair = (1, 2);
```

## 保つ性質

モジュール M で、修飾なしの名前が届く実体の集まりは、M の `Written` と `Default` の文が見えるようにする実体の集まりに等しい。M のどこに絶対パスを書いても、この集まりは変わらない。絶対パスは、`import` がなくてもその実体に届く。絶対パスが指すモジュールは、M の依存として数えられる。

## 前提

- **P1. 修飾なしの名前が届くかを判定するのは `import::is_accessible` だけである。** 型・トレイト・関連型の名前は `NameResolutionContext::resolve` (`src/elaboration/name_resolution.rs`) が、値の名前は `Scope::overloaded_candidates` (`src/elaboration/typecheck.rs`) が、この関数で候補を絞る。保っているのは慣習である。`ImportStatement::covers` は `origin` を見ずに判定し、`pub` なので、ほかの場所が直接呼べば絞り込みを通らない。いまの呼び出し元は `is_accessible` と `inject_abs_path_imports` の重複除去だけである。
- **P2. 絶対パスは、どちらの解決の経路でも `import` 文を見ない。** `resolve` は `!short_name.is_absolute() && !is_accessible(...)` で候補を外し、`overloaded_candidates` は `name == full_name && name.is_absolute()` で候補に入れる。コードが判定している。
- **P3. `AbsolutePath` の文を作るのは `ImportStatement::for_absolute_path` だけで、それを呼ぶのは `inject_abs_path_imports` だけである。** `origin` を引数に取る構築子 `importing_one` は非公開で、`ImportOrigin::AbsolutePath` の値を作っているのは `for_absolute_path` だけである。
- **P4. 依存の計算と存在の検査は、`origin` によらずすべての文を読む。** `importing_module_graph` (`dependent_modules` と `module_dependency_hash` が使う)、`check_imports`、`validate_import_statements`、プロジェクトが宣言していない依存の検査が、`import_statements()` か `mod_to_import_stmts` を絞らずに走査する。
- **P5. `inject_abs_path_imports` は、書かれた `import` 文を登録した後に走る。** `parse_module` (`src/parse/parser.rs`) の呼び出しの順序で決まっている。慣習である。
- **P6. コンパイラが利用者のモジュールの中に生成するグローバルな名前は、すべて絶対パスである。** リテラル、演算子、モナドの bind、構造体と union の構文、パターン、`FFI_CALL`、doc test の入口が組み立てる名前は、`global_to_absolute` か `set_absolute` を通る。慣習である。float リテラルの型だけがこれを破っていたので、このブランチで `expr_float_lit` を絶対パスにした。`test_float_literal_compiles_where_the_float_types_are_not_imported` が、この 1 件を固定している。

## 論証

1. P1 と P3 から、M で修飾なしの名前が届く実体の集まりは、M の文のうち `origin` が `Written` か `Default` であるものが `covers` する実体の集まりである。`hiding` と `import Std::{}` は `Written` の文の `covers` に効くので、書いたとおりに効く。`AbsolutePath` の文は数えられないので、絶対パスを書いても集まりは変わらない。
2. P2 から、絶対パスが届く範囲は `import` 文に依存しない。`AbsolutePath` の文を数えなくしても、絶対パスは同じ実体に届く。
3. `inject_abs_path_imports` が絶対パスに文を足さないのは、M の既存の文のどれかがそのパスを `covers` するときだけである。`covers` は同じモジュールを取り込む文にしか成り立たないので、そのとき依存の辺はすでにある。P4 から、M の依存、キャッシュの鍵、存在の検査は、文の `origin` を変える前と同じである。
4. `Std` を明示して import したときに外す文は、`origin` が `Default` の `Std` の文だけである。P5 から、外す時点で `AbsolutePath` の文はまだない。
5. P6 から、コンパイラが生成した名前は 2 によって `import` 文なしに届く。修飾なしの名前の集まりが狭まっても、生成されたコードは同じ実体に届く。

1 から 5 で、保つ性質が成り立つ。

## 性質から出る、変わった振る舞い

次の 2 つは、修飾なしの名前が、同じモジュールのどこかに書かれた絶対パスに頼っていた例である。性質のとおりに振る舞いが変わる。

- **doc test の例。** `fix test` は、式の形の例を `main : ::Std::IO () = ( ... );` で包んで 1 つのモジュールにする。例が `import Std::{Debug::assert_eq, String};` のように `Std` を絞り、`IO` を import せずに `IO ()` と書いていると、以前は包んだ側の `::Std::IO` のおかげで通った。いまは ``Unknown type or associated type name `IO`.`` になる。標準レジストリの 37 プロジェクトの doc test の例 107 個と、`Std` の doc test の例には、`Std` を絞るものがない。
- **別のモジュールの構造体のフィールドを、インデックスの構文 `s[^f]` で書く例。** パーサは `[^f]` から修飾なしの名前 `act_f` を作る。以前は、同じモジュールのどこかに `::Lib::S::act_f` と書いてあれば、`Lib` を import しなくても届いた。いまは `Lib` の `S::act_f` を import する必要がある。

## LSP の補完が足す import

言語サーバーは、補完の候補を確定するときに、その名前を取り込む `import` 文の編集を付ける (`handle_completion_resolve_document`)。打っている名前が絶対パスのとき、つまりカーソルの前の名前 (`typed_name`) が `::` で始まるときは、この編集を付けない。

絶対パスは `import` なしで届く (論証の 2)。そこへ `import` を足すと、修飾なしの名前が届く実体の集まりが広がる (保つ性質)。モジュールが同じ名前の実体を自分でも持つと、修飾なしで書いたその名前が曖昧になる。

```fix
module Main;

other_value : I64 = 3;

main : IO () = (
    let _ = other_value;          // Main::other_value
    let _ = ::Lib::other_v|       // ここで Lib::other_value を補完する
    pure()
);
```

ここで `import Lib::other_value;` を足すと、`let _ = other_value;` が ``Name `other_value` is ambiguous`` になる。

**前提。** 候補を確定したとき、クライアントが置き換えるのは打っている名前の最後の成分だけで、`::Lib::` は残る。補完の項目は `insert_text` に名前の最後の成分だけを持ち、置き換える範囲を指定しないので、この前提はクライアントが語をどこで区切るかに任されている。慣習である。

## この変更の外にある反例

- **インデックスの構文に絶対パスのフィールドを書くと、モジュールの `import` 文がそのパスを覆わないとき、存在しない値の名前として報告される。** `Std` を絞って import するモジュールでは、`t[^::Std::Tuple3::1]` は ``Cannot find value named `Std::Tuple3::1`.`` になる。パーサがフィールドのパスそのものを絶対パスの使用として記録するので、`inject_abs_path_imports` が存在しない `import Std::Tuple3::1;` を足し、`validate_import_statements` がそれを報告する。このブランチの前から同じである (#440)。

## 付録: 確かめたこと

- **標準レジストリ。** `fixlang-registry` の `registry.toml` にある 37 プロジェクトを clone し、03a87de66 の `fix` で `fix check` をかけた。すべて「No errors found.」だった。37 プロジェクトのソースのうち絶対パスを書いているのは、fixlang-cairo のテストの `::Cairo::create` の 1 か所である。
- **反例探し。** 文脈を持たない 2 つの subagent に、この論証を破るプログラムを探させた。1 回目は float リテラルの型を見つけ、P6 を足して直した。2 回目は、リテラル、演算子、モナドの構文、構造体と union の構文、タプル、`FFI_CALL` と `FFI_EXPORT`、トレイトと関連型、`TEST[...]`、複数ファイルのプロジェクト、キャッシュの無効化を、`import Std::{}` のもとで変更の前後のコンパイラで動かし、性質の反例を見つけなかった。
