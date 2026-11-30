# 型エイリアスを展開した型だけを一般化することの正しさ

この文書は、コミット a57cd7bb0 (ブランチ `gen-vars-after-alias-expansion`) のコードについて書いた。以後のコードの変更には合わせない。

## 仕組み

グローバル値の型シグネチャは、2 つの形で表される。

- `QualType`: 制約、等式の制約、型、カインドのシグネチャの組。書かれた型シグネチャを表す。
- `Scheme`: `QualType` の中身に、一般化した型変数の列 `gen_vars` を加えたもの。型検査が読む。

グローバル値を使う箇所は、`gen_vars` の一つ一つに型を選ぶ。グローバル値の本体は、`gen_vars` の型変数を、型が固定された型変数として参照できる。

`QualType` から `Scheme` を作るのは `Scheme::generalize` である。この関数は、制約、等式の制約、型に現れる型変数を集め、次の 2 種類を除いて `gen_vars` にする (`vars_to_generalize`)。

- opaque type の型変数 (`?it`)。
- opaque type についての等式の制約の、追加の引数 (`Equality` の `args[1..]`) に現れる型変数。`Rebuild ?c b = Array b` の `b` がそうである。等式の制約が opaque type についてのものかは、関連型の最初の引数が opaque type の型変数そのものかで判定する (`Equality::on_opaque_tyvar`)。

どちらも定義の側が決める変数で、使う箇所は型を選ばない。

型エイリアスを展開すると、この計算の材料が変わる。展開の前と後で `gen_vars` の変数の集まりが違うのは、次の 3 つの場合である。

- **変数が型シグネチャから消える。** 右辺に現れない引数を持つ型エイリアスがある。`type Ignore a = I64;` の `a` がそうである。`f : Ignore a -> I64;` を展開すると `I64 -> I64` になり、`a` は型シグネチャのどこにも現れなくなる。展開したあとの `gen_vars` には `a` がない。
- **等式の制約が opaque type についてのものになる。** `type Id x = x;` のもとで、`Rebuild (Id ?c) b = Array b` は、展開する前は最初の引数が `Id ?c` なので opaque type についての等式の制約ではない。展開すると `Rebuild ?c b = Array b` になる。展開したあとの `gen_vars` には `b` がない。
- **変数が、opaque type についての等式の制約の追加の引数から消えて、型シグネチャの別の位置に残る。** `type Konst a b = a;` のもとで、`Rebuild ?c (Konst b x) = Array x` を展開すると `Rebuild ?c b = Array x` になる。展開したあとの `gen_vars` には `x` がある。

ほかの場合がないことは、`gen_vars` の計算からわかる。変数が `gen_vars` に入るかは、型シグネチャに現れるか、opaque type の型変数か、opaque type についての等式の制約の追加の引数に現れるかで決まる。展開は変数を増やさない (前提 4) ので、型シグネチャに現れるかは、現れなくなる向きにだけ変わる。opaque type の型変数かは名前で決まり、変わらない。最初の引数が型変数 `?c` そのものである等式の制約は、展開してもそうなので、追加の引数に現れるかは、opaque type についての等式の制約が増えるか、追加の引数から変数が消えるかでだけ変わる。

ソースに書かれたグローバル値と組み込みの値は、次の順に処理される。

1. 構文解析と組み込みの値の登録が、書かれた型を `GlobalValue::syn_qual_ty` に `QualType` で入れる。`GlobalValue` の `scm` は `None` である。
2. 名前解決が、`syn_qual_ty` の名前を完全な名前にする。
3. `GlobalValue::make_scheme_from_declaration` が、`syn_qual_ty` の複製の型エイリアスを展開し、`Scheme::generalize` で `scm` を作る。

3 より前に `scm` を読むと panic する (`GlobalValue::scm`)。トレイトのメンバーとその impl、構造体と union のメソッドの `Scheme` は、型エイリアスを展開し終えた `QualType` から、3 より後に `Scheme::generalize` で作られる。`desugar_opaque` は、opaque typeを包む `#wrap_opaque` の値を、`GlobalValue::internal` で加える。

## 性質

以下で「型シグネチャの `Scheme`」とは、グローバル値の `scm` と、トレイトのメンバーの impl の `TraitMemberImpl::scm`、`scm_via_defn` を指す。

**性質 (P)。** 作られてから `desugar_opaque` が走るまで、型シグネチャの `Scheme` は、型エイリアスを展開し終えた `QualType` から `Scheme::generalize` が作ったものである (型変数のカインドを除く)。

(P) から次のことが言える。

1. **構文解析と型エイリアスの展開を通った型シグネチャは、型エイリアスを手で展開して書いたものと同じに読まれる。** 2 つの型シグネチャを展開した `QualType` は、制約、等式の制約、型が同じである。`gen_vars` はこの 3 つだけから決まる (前提 1) ので、並び順まで同じである。違いうるのは、ソース上の位置と、展開で消えた型変数のカインドのシグネチャだけである。展開する前に検査されるもの (`f : Ignore _ -> I64` の `_` など) は、この限りでない。
2. **展開で消えた型変数は、本体で固定された型変数にならない。** 本体の型検査で固定される型変数は、`desugar_opaque` が書き換えた `Scheme` の `gen_vars` から作られ、`desugar_opaque` は `gen_vars` を引き継ぐ (前提 5)。消えた変数を本体の型注釈に書き、注釈の型エイリアスを展開しても残るなら、`fix check` が「Unknown type variable」のエラーを出す。`let y : Ignore a = x` のように、注釈の展開でも消えるなら、エラーにならない。
3. **`Scheme::validate_constraints` が、`gen_vars` の変数の位置を探せないことはない。** `gen_vars` の変数はどれも型シグネチャに現れる。

## 前提と、それぞれを保つもの

- **前提 1。** `Scheme::generalize` の `gen_vars` は、受け取った `QualType` の制約、等式の制約、型だけから決まる。
  - 保つもの: `vars_to_generalize` が引数に取るのは、この 3 つだけである。
- **前提 2。** 型シグネチャの `Scheme` は、どれも、型エイリアスを展開し終えた `QualType` から `Scheme::generalize` が作る。
  - 保つもの: `Program::validate_global_value_type_constraints` の assert。型シグネチャの `Scheme` のどれにも、型エイリアスが残っていないことを確かめる (`Scheme::names_type_alias`)。展開は `Ignore a` のような適用を頭ごと置き換えるので、展開していない `Scheme` には型エイリアスが残る。
  - `Scheme::generalize` を呼ぶのは 4 か所で、どれも次のように展開した型を渡す。
    - `GlobalValue::make_scheme_from_declaration`: すぐ前の文で展開する。
    - `Program::trait_member_symbols` (トレイトのメンバー) と `TraitImpl::qualify_by_context` (impl): `TraitEnv::resolve_type_aliases` が展開した型を使う。`TraitImpl::member_scheme_by_defn` の代入は、展開した型を展開した型に入れるので、型エイリアスを作らない。`Program::add_boxed_impls` が展開のあとに加える impl の頭は、定義された型をその引数に適用したもので、型エイリアスを含まない。
    - `Program::add_compiler_defined_method`: 型の定義から作ったメソッドの型を使う。型の定義は `TypeDefn::resolve_type_aliases` が展開している。
  - `elaborate` (`src/elaboration/mod.rs`) は、後の 3 つを `resolve_type_aliases_not_in_expr` より後に走らせる。
  - `Scheme::generalize` を通らずに `Scheme` を作るのは、`Scheme::from_type` (局所変数の型)、`Substitution::substitute_scheme` (型検査の途中)、`Scheme::set_kinds`、`desugar_opaque` である。
- **前提 3。** 作られてから `desugar_opaque` が走るまでに、型シグネチャの `Scheme` を置き換えるのは `GlobalValue::set_kinds` だけで、型変数のカインドだけを変える。
  - 保つもの: `GlobalValue::scm` は `src/ast/program.rs` の外からは `GlobalValue::set_scm` でだけ書き換えられる。呼ぶのは `make_scheme_from_declaration`、`set_kinds`、`desugar_opaque` である。`TraitMemberImpl` の `scm` と `scm_via_defn` を書き換えるのは、`GlobalValue::set_kinds` と `desugar_opaque` だけである。`Program::global_values` に値を加えるのは、同じ名前を拒否する `add_global_value_gv` と、`#wrap_opaque` を加える `desugar_opaque` だけである。
- **前提 4。** 型エイリアスの右辺に現れる型変数は、その型エイリアスの引数だけである。したがって展開は型変数を消すことはあっても、増やすことはない。
  - 保つもの: `TypeDefn::validate_tyvars` の検査。この検査は展開より後に走るので、展開の時点では確かめられていない。通らないプログラムは、検査に届けばエラーになる。この前提は (P) には要らない。要るのは、`gen_vars` の集まりが違う場合の数え上げ (「仕組み」) である。

- **前提 5。** `desugar_opaque` は、型シグネチャの `Scheme` を書き換えるとき、`gen_vars` を引き継ぐ。
  - 保つもの: `apply_opaque_substitution` が `gen_vars` を複製すること。`#wrap_opaque` の `Scheme` は、`build_wrap_scheme` が `gen_vars` に型変数を足して作る別のものである。

## 証明

1. 前提 2 から、型シグネチャの `Scheme` は、作られた時点で、展開し終えた `QualType` から `Scheme::generalize` が作ったものである。
2. 前提 3 から、`desugar_opaque` までの書き換えは、型変数のカインドだけを変える。したがって (P) が成り立つ。

(P) は、変更の前後で答えが同じになることまでは言わない。変更前は、型エイリアスを使った型シグネチャと、手で展開した型シグネチャで、答えが食い違っていた。変更後の答えは後者に揃う。その結果、通るようになるプログラムと、通らなくなるプログラムの両方がある (付録)。

揃う先の、手で展開した型シグネチャの扱いには、既知の欠陥がある (issue #514)。opaque type についての等式の制約の追加の引数は、定義の検査では固定されない型変数になるので、実装が与えない等式が受け入れられ、`fix run` でコンパイラが panic することがある。型エイリアスを使った型シグネチャも、変更後は同じ欠陥を持つ。

## 付録: 変更前後で答えの変わるプログラム

変更前 (bc9ee7095) と変更後のコンパイラで、`fix check` と `fix run` を実行して比べた。どのプログラムも、変更後の答えは、型エイリアスを手で展開したプログラムの変更前の答えと同じである。どの項目も、使う箇所によって変わらないことがある。`Rebuildable` は `test_opaque_equality_reached_through_an_alias` のトレイトである。型エイリアスは次のものを使う。

```
type Ignore a = I64;
type Id x = x;
type Konst a b = a;
```

**通るようになるもの。**

- opaque type と、展開で消える型変数を並べたもの。変更前は、使う箇所で opaque type の型引数が決まらなかった。

  ```
  f : [?it : Iterator, Iterator::Item ?it = I64] Ignore a -> ?it;
  f = |n| Iterator::range(0, n);
  ```
- 等式の制約が opaque type についてのものになるもの。`test_opaque_equality_reached_through_an_alias` の `from_array` がそうである。
- 変数が追加の引数から消え、型に残るもの。`Rebuild ?c (Konst b x) = Array b` と `x -> Array a -> ?c` の型シグネチャがそうである。

**通らなくなるもの。**

- 本体で消えた変数を参照するもの。`f` を使わなければ、変更前は `fix check` も `fix run` も通った。

  ```
  f : Ignore a -> I64;
  f = |x| ( let g : a -> I64 = |_| 0; x + 1 );
  ```
- 等式の制約が opaque type についてのものになるもの。変更前は `b` が一般化され、本体が参照でき、使う箇所が `Elem ?c = b` から決められた。

  ```
  f : [?c : Rebuildable, Elem ?c = b, Rebuild (Id ?c) b = Array b] I64 -> ?c;
  f = |_| ([] : Array b);
  ```
- 変数が追加の引数から消え、右辺に残るもの。使う箇所によって、`fix check` か `fix run` のエラーになる。

  ```
  from_array : [?c : Rebuildable, Elem ?c = a, Rebuild ?c (Konst b x) = Array x] Array a -> ?c;
  from_array = |arr| arr;
  ```
- 変数が追加の引数から消え、トレイトの制約にだけ残るもの (`x : ToString`)。「not fixed」のエラーになる。

**`fix check` のエラーが、`fix run` のコンパイラの panic に変わるもの。** 実装が与えない等式を書いた定義で、issue #514 の欠陥に当たる。

```
type S = struct { x : I64 };
impl S : Rebuildable { type Elem S = I64; type Rebuild S b = Array I64; rebuild = |f, s| [s.@x]; }
f : [?c : Rebuildable, Elem ?c = I64, Rebuild (Id ?c) b = Array b] I64 -> ?c;
f = |n| S { x : n };
main = ( let r : Array String = f(3).rebuild(|x| x.to_string); println(r.@(0)) );
```

**利用者に見える表示の変化。** どれも、手で展開した型シグネチャの表示に揃う。

- 言語サーバーのドキュメントシンボルの詳細。`Ignore z -> y -> y` は `Std::I64 -> b -> b` から `Std::I64 -> a -> a` に変わる。opaque type の型引数も変わる。
- 言語サーバーの hover の「Instantiated as」。opaque type の型引数が変わる。
- 型の食い違いのエラーの文。`gen_vars` が空になった値では、`create_use_mismatch_report` が「`X` and `Y` do not match.」の文を省く。

hover の型シグネチャ、補完、`fix docs` は、書かれた型シグネチャを表示するので変わらない。この表示 (`QualType::to_scheme_string_normalize`) は、展開していない型から選んだ変数の名前を付け直す。そのため、変わらずに残る変数と名前が重なることがある。

標準レジストリの 37 件のプロジェクトと、その中の 15 件の別のプロジェクトには、依存ライブラリも含めて、`gen_vars` の集まりが変わる型シグネチャがなかった。37 件は、変更の前後とも `fix check` が通り、テストを持つ 36 件は `fix test` も通った。15 件のうち 14 件は、変更の前後とも `fix build` が通り、残りの 1 件は、変更の前後とも同じ、この変更と関係のないエラーで止まった。
