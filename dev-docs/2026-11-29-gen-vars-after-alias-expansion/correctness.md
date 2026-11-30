# 型エイリアスを展開したあとに型シグネチャを一般化し直すことの正しさ

この文書は、コミット f7ed2ad8d (ブランチ `gen-vars-after-alias-expansion`) のコードについて書いた。以後のコードの変更には合わせない。性質を守り続けるのは、下に挙げる assert とテストである。

## 仕組み

グローバル値の型シグネチャは、`Scheme` の値で表される。

```rust
pub struct Scheme {
    /// The type variables the scheme is generalized over; a use site chooses a type for each.
    pub gen_vars: Vec<Arc<TyVar>>,
    pub kind_signs: Vec<KindSignature>,
    pub predicates: Vec<Predicate>,
    pub equalities: Vec<Equality>,
    pub ty: Arc<TypeNode>,
}
```

`gen_vars` は一般化した型変数の列である。グローバル値を使う箇所は、その一つ一つに型を選ぶ。グローバル値の本体は、`gen_vars` の型変数を、型が固定された型変数として参照できる。

`gen_vars` を作るのは `Scheme::generalize` である。この関数は、制約 (`predicates`)、等式の制約 (`equalities`)、型 (`ty`) に現れる型変数を集め、次の 2 種類を除いて `gen_vars` にする。

- opaque type の型変数 (`?it`)。
- opaque type についての等式の制約の、追加の引数 (`Equality` の `args[1..]`) に現れる型変数。`Rebuild ?c b = Array b` の `b` がそうである。等式の制約が opaque type についてのものかは、関連型の最初の引数が opaque type の型変数そのものかで判定する (`Equality::on_opaque_tyvar`)。

どちらも定義の側が決める変数で、使う箇所は型を選ばない。

型エイリアスを展開すると、この計算の材料が変わる。展開で `gen_vars` の変数の集まりが変わる場合は、次の 3 つである。

- **変数が型シグネチャから消える。** 右辺に現れない引数を持つ型エイリアスがある。`type Ignore a = I64;` の `a` がそうである。`f : Ignore a -> I64;` を展開すると `I64 -> I64` になり、`a` は型シグネチャのどこにも現れなくなる。`a` は `gen_vars` から外れる。
- **等式の制約が opaque type についてのものになる。** `type Id x = x;` のもとで、`Rebuild (Id ?c) b = Array b` は、展開する前は最初の引数が `Id ?c` なので opaque type についての等式の制約ではない。展開すると `Rebuild ?c b = Array b` になる。`b` は `gen_vars` から外れる。
- **変数が、opaque type についての等式の制約の追加の引数から消えて、型シグネチャの別の位置に残る。** `type Konst a b = a;` のもとで、`Rebuild ?c (Konst b x) = Array x` を展開すると `Rebuild ?c b = Array x` になる。`x` は `gen_vars` に入る。

ほかの場合がないことは、`gen_vars` の計算からわかる。変数が `gen_vars` に入るかは、型シグネチャに現れるか、opaque type の型変数か、opaque type についての等式の制約の追加の引数に現れるかで決まる。展開は変数を増やさない (前提 4) ので、型シグネチャに現れるかは、現れなくなる向きにだけ変わる。opaque type の型変数かは名前で決まり、変わらない。最初の引数が型変数 `?c` そのものである等式の制約は、展開してもそうなので、追加の引数に現れるかは、opaque type についての等式の制約が増えるか、追加の引数から変数が消えるかでだけ変わる。

`Scheme::resolve_type_aliases` は、型シグネチャの制約、等式の制約、型の中の型エイリアスを展開する関数である。この変更で、展開したあとの制約、等式の制約、型から、`Scheme::generalize` で型シグネチャを作り直すようにした。

```rust
let ty = self.ty.resolve_type_aliases(type_env)?;
Ok(Scheme::generalize(&self.kind_signs, predicates, equalities, ty))
```

もう 1 か所、`Scheme::validate_constraints` を変えた。この関数は、グローバル値の型シグネチャが決まりを満たすかを確かめる。変更後は、`gen_vars` が、その型シグネチャの制約、等式の制約、型から `Scheme::generalize` が作る `gen_vars` と等しいことを assert する。変更前は、型シグネチャに現れない一般化した型変数を検査から外していた。

## 性質

**性質 (P)。** `resolve_type_aliases_not_in_expr` から `desugar_opaque` までの間、グローバル値の型シグネチャの `gen_vars` は、型エイリアスを展開したあとの制約、等式の制約、型から `Scheme::generalize` が作る `gen_vars` と等しい。`desugar_opaque` は、この `gen_vars` をそのまま本体の型検査へ渡す。

(P) から次のことが言える。

1. **型シグネチャは、型エイリアスを手で展開して書いたものと同じに読まれる。** `Scheme` の中身は、`gen_vars`、カインドのシグネチャ、制約、等式の制約、型である。展開した型シグネチャと手で展開して書いた型シグネチャは、制約、等式の制約、型が同じなので、(P) により `gen_vars` も並び順まで同じである。違いうるのは、ソース上の位置と、展開で消えた型変数のカインドのシグネチャだけである。
2. **本体は、展開で消えた型変数を参照できない。** 本体の型検査で固定される型変数は `gen_vars` から作られる。消えた変数は `gen_vars` にないので、本体の型注釈に書くと、`fix check` が「Unknown type variable」のエラーを出す。
3. **`gen_vars` が変更前と同じ列になる型シグネチャは、変更前と同じに読まれる。** 展開した制約、等式の制約、型は変更の前後で同じだからである。集まりが変わるのは「仕組み」の 3 つの場合に限り、集まりが同じでも並び順は変わりうる (前提 5)。

変更前と同じ答えになることは、集まりが変わる 3 つの場合には言えない。変更前は、型エイリアスを使った型シグネチャと、手で展開した型シグネチャで、答えが食い違っていた。変更後の答えは後者に揃う。その結果、通るようになるプログラムと、通らなくなるプログラムの両方がある (付録)。

揃う先の、手で展開した型シグネチャの扱いには、既知の欠陥がある (issue #514)。opaque type についての等式の制約の追加の引数は、定義の検査では固定されない型変数になるので、実装が与えない等式が受け入れられ、`fix run` でコンパイラが panic することがある。型エイリアスを使った型シグネチャも、変更後は同じ欠陥を持つ。

## 前提と、それぞれを保つもの

- **前提 1。** `Scheme::generalize` は、受け取った制約、等式の制約、型だけから `gen_vars` を決める。
  - 保つもの: この関数の本体。`collect_free_vars` で集めた変数から、`is_opaque_tyvar` の変数と、`on_opaque_tyvar` の等式の制約の `args[1..]` の変数を除く。
- **前提 2。** 本体の型検査、`validate_constraints`、`desugar_opaque` が読む型シグネチャは、どれも `Scheme::resolve_type_aliases` を通っているか、型エイリアスを展開し終えた型から `Scheme::generalize` で作られている。
  - 保つもの: パイプラインの順 (`src/elaboration/mod.rs` の `elaborate`)。`resolve_type_aliases_not_in_expr` が、グローバル値の型シグネチャ (`GlobalValue::resolve_type_aliases`) と、トレイトと型の定義の中の型を展開する。そのあとに作られる型シグネチャ (構造体のメソッド、トレイトのメンバーとその impl) は、展開し終えた型から `Scheme::generalize` で作られる。
  - これは規約で保たれている前提である。破られた型シグネチャが `validate_constraints` に届けば、そこの assert で止まる。`validate_constraints` が読むのは `validate_global_value_type_constraints` が渡す型シグネチャ (グローバル値と、トレイトのメンバーの impl) である。
- **前提 3。** `resolve_type_aliases` のあとで型シグネチャを書き換える処理は、`gen_vars` の変数を足しも除きもしない。`desugar_opaque` までに走る書き換えは、制約、等式の制約、型に現れる変数も変えない。
  - `desugar_opaque` までに走る書き換えは `Scheme::set_kinds` だけで、型変数のカインドを設定する。`TyVar` の等価性は名前だけを比べるので、変数の集まりは変わらない。
  - `desugar_opaque` の `apply_opaque_substitution` と、型検査の `Substitution::substitute_scheme` は、`gen_vars` を複製して引き継ぐ。前者は opaque type の型変数についての制約と等式の制約を取り除くので、そのあとの型シグネチャでは (P) の等しさは成り立たなくてよい。`validate_constraints` は `desugar_opaque` より前に走る。`build_wrap_scheme` は、本体を包む `#wrap_opaque` のために、`gen_vars` に型変数を足した別の型シグネチャを作る。本体の型検査で固定される型変数は、元の型シグネチャの `gen_vars` から作られる。
- **前提 4。** 型エイリアスの右辺に現れる型変数は、その型エイリアスの引数だけである。したがって展開は型変数を消すことはあっても、増やすことはない。
  - 保つもの: `TypeDefn::validate_tyvars` の検査。この検査は `validate_type_defns` で走る。
  - この前提は (P) には要らない。要るのは、`gen_vars` の集まりが変わる場合の数え上げ (「仕組み」と帰結 3) である。右辺に自分の引数でない型変数を書いたプログラムは、`validate_type_defns` がエラーにする。
- **前提 5。** `gen_vars` の並び順は、同じ型シグネチャの中でだけ意味を持つ。
  - 作り直した `gen_vars` は、展開したあとに型変数が最初に現れる順に並ぶ。`type Flip a b = (b, a);` があると、展開する前とは順が変わりうる。
  - 保つもの: `gen_vars` を読む処理の作り。`desugar_opaque` は 1 つの型シグネチャの `gen_vars` から、opaque type の型引数と、その型シグネチャの `QualPredScheme` と `EqualityScheme` を作る。`rewrite_impl_scheme` は名前で変数を対応させる。型検査は `gen_vars` の変数をそれぞれ新しい型変数に置き換える。2 つの型シグネチャを位置で突き合わせるのは、型変数に `gen_vars` の順の名前を付けて表示する `Scheme::to_string_normalize` の結果を、型検査のキャッシュの鍵に使うところだけである。鍵が変わると、型検査をやり直す。`validate_constraints` は、「not fixed」の変数が 2 つ以上あると、`gen_vars` の順で先のものを報告する。

## 証明

1. 前提 2 により、本体の型検査、`validate_constraints`、`desugar_opaque` が読む型シグネチャは、どれも `resolve_type_aliases` を通っているか、展開し終えた型から `Scheme::generalize` で作られている。
2. どちらの場合も、`gen_vars` は、展開し終えた制約、等式の制約、型を `Scheme::generalize` が一般化した結果である。`resolve_type_aliases` は、展開したあとの 3 つを `Scheme::generalize` に渡して型シグネチャを作り直すからである。前提 1 により、その結果は展開する前の `gen_vars` によらない。
3. 前提 3 により、`desugar_opaque` までの書き換えは、`gen_vars` も、`Scheme::generalize` が読む変数の現れ方も変えない。したがって、`gen_vars` と、展開し終えた 3 つを一般化した結果との等しさは `desugar_opaque` まで成り立つ。
4. 前提 3 により、`desugar_opaque` とそのあとの型検査は、`gen_vars` をそのまま引き継ぐ。

## 反証の試み

変更の経緯を渡さない 2 つの subagent に、議論と前提と差分を渡し、変更前後のコンパイラで壊すプログラムを探させた。(P)、3 つの場合の数え上げ、「手で展開した型シグネチャと同じ」を破るプログラムは見つからなかった。変更の前後で答えの変わるプログラムは見つかり、付録に挙げた。

展開する前の `gen_vars` から、展開したあとの型シグネチャに現れない変数を除くだけでは、(P) は成り立たない。`Rebuild (Id ?c) b = Array b` の `b` は、展開したあとも型シグネチャに現れるので除かれない。

## 付録: 変更前後で答えの変わるプログラム

変更前 (bc9ee7095) と変更後のコンパイラで、`fix check` と `fix run` を実行して比べた。どのプログラムも、変更後の答えは、型エイリアスを手で展開したプログラムの変更前の答えと同じである。`Rebuildable` は `test_opaque_equality_reached_through_an_alias` のトレイトである。型エイリアスは次のものを使う。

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

標準レジストリの 37 件のプロジェクトと、その中の 15 件の別のプロジェクトには、依存ライブラリも含めて、`gen_vars` の集まりが変わる型シグネチャがなかった。37 件は、変更の前後とも `fix check` が通り、テストを持つ 36 件は `fix test` も通った。15 件のうち 14 件は、変更の前後とも `fix build` が通り、残りの 1 件は、変更の前後とも同じ、この変更と関係のないエラーで止まった。
