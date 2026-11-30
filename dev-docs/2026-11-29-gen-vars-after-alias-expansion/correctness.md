# 型エイリアスを展開したあとに型シグネチャを一般化し直すことの正しさ

この文書は、コミット 503c4d5fd (ブランチ `gen-vars-after-alias-expansion`) のコードについて書いた。以後のコードの変更には合わせない。性質を守り続けるのは、下に挙げる assert とテストである。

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
- opaque type についての等式の制約の、追加の引数に現れる型変数。`Rebuild ?c b = Array b` の `b` がそうである。等式の制約が opaque type についてのものかは、関連型の最初の引数が opaque type の型変数そのものかで判定する (`Equality::on_opaque_tyvar`)。

どちらも定義の側が決める変数で、使う箇所は型を選ばない。

型エイリアスを展開すると、この計算の材料が変わる。展開で `gen_vars` の変数の集まりが変わる場合は、次の 3 つである。

- **変数が型シグネチャから消える。** 右辺に現れない引数を持つ型エイリアスがある。`type Ignore a = I64;` の `a` がそうである。`f : Ignore a -> I64;` を展開すると `I64 -> I64` になり、`a` は型シグネチャのどこにも現れなくなる。`a` は `gen_vars` から外れる。
- **等式の制約が opaque type についてのものになる。** `type Id x = x;` のもとで、`Rebuild (Id ?c) b = Array b` は、展開する前は最初の引数が `Id ?c` なので opaque type についての等式の制約ではない。展開すると `Rebuild ?c b = Array b` になる。`b` は `gen_vars` から外れる。
- **変数が、opaque type についての等式の制約の追加の引数から消えて、型シグネチャの別の位置に残る。** `type Konst a b = a;` のもとで、`Rebuild ?c (Konst b x) = Array x` を展開すると `Rebuild ?c b = Array x` になる。`x` は `gen_vars` に入る。

ほかの場合がないことは、`gen_vars` の計算からわかる。変数が `gen_vars` に入るかは、型シグネチャに現れるか、opaque type の型変数か、opaque type についての等式の制約の追加の引数に現れるかで決まる。展開は変数を増やさない (前提 4) ので、1 つ目は現れなくなる向きにだけ変わる。2 つ目は名前で決まり、変わらない。最初の引数が型変数 `?c` そのものである等式の制約は、展開してもそうなので、3 つ目は、等式の制約が増えるか、追加の引数から変数が消えるかでだけ変わる。

`Scheme::resolve_type_aliases` は、型シグネチャの制約、等式の制約、型の中の型エイリアスを展開する関数である。この変更で、展開したあとの制約、等式の制約、型から、`Scheme::generalize` で型シグネチャを作り直すようにした。

```rust
let ty = self.ty.resolve_type_aliases(type_env)?;
Ok(Scheme::generalize(&self.kind_signs, predicates, equalities, ty))
```

もう 1 か所、`Scheme::validate_constraints` を変えた。この関数は、一般化した型変数がどれも、使う箇所の型から決まる位置にあるかを確かめ、そうでない変数を「Type variable `a` is not fixed by this type signature」のエラーにする。変更前は、型シグネチャに現れない一般化した型変数をこの検査から外していた。変更後は、そのような変数があれば panic する。

## 性質

**性質 (P)。** `resolve_type_aliases_not_in_expr` から `desugar_opaque` までの間、グローバル値の型シグネチャの `gen_vars` は、型エイリアスを展開したあとの制約、等式の制約、型から `Scheme::generalize` が作る `gen_vars` と等しい。`desugar_opaque` は、この `gen_vars` をそのまま本体の型検査へ渡す。

言い換えると、一般化する変数は、型エイリアスを手で展開して書いた型シグネチャと同じになる。(P) から次のことが言える。

1. **本体は、展開で消えた型変数を参照できない。** 本体の型検査で固定される型変数は `gen_vars` から作られる。消えた変数は `gen_vars` にないので、本体の型注釈に書くと、`fix check` が「Unknown type variable」のエラーを出す。変更前は、`fix check` が通り、具体的な型の `f` を作る段階で「Cannot infer the type of this pattern」のエラーになっていた。
2. **`validate_constraints` は、一般化した型変数を 1 つも飛ばさずに検査する。** `gen_vars` の変数はどれも型シグネチャに現れるので、panic には届かない。検査を通った変数は、型の中の関連型の適用の外か、等式の制約の右辺に現れる。この検査がそもそも取りこぼすものは残る。opaque type についての等式の制約の右辺にだけ現れる変数 (`Rebuild ?c b = Array x` の `x`) は検査を通るが、`desugar_opaque` がその等式の制約を取り除くので、使う箇所の型と単一化しても決まらない。型エイリアスを使わなくても起き、変更の前後で同じである。
3. **展開する前と後で `Scheme::generalize` の `gen_vars` が同じ集まりになる型シグネチャは、変更前と同じに型検査される。** 変わりうるのは並び順だけである (前提 5)。集まりが変わるのは、「仕組み」に挙げた 3 つの場合に限る。それぞれの違いは次のとおりである。
   - 変数が型シグネチャから消える場合。本体がその変数を参照せず、opaque type もないなら、型検査の結果は変わらない。変更前は、消えた変数が使う箇所で新しい型変数に置き換えられ、何とも単一化されないまま捨てられていた。変更後はその型変数を作らないだけである。opaque type があると、変更前は消えた変数が opaque type の型引数になり、使う箇所で決まらずにエラーになっていた。
   - 等式の制約が opaque type についてのものになる場合。変更前は、追加の引数の変数が opaque type の型引数になり、使う箇所で決まらずにエラーになっていた。
   - 変数が追加の引数から消えて別の位置に残る場合。変数が型の中の関連型の適用の外に現れるなら、変更後は使う箇所の型から決まる。右辺に現れ、そこにしか決まる位置がないなら、その等式の制約が opaque type についてのものであれば帰結 2 の取りこぼしに当たり、変更前に通っていたプログラムが通らなくなることがある (付録の `Konst`)。どちらの位置にも現れないなら、「not fixed」のエラーになる。どの場合も、型エイリアスを手で展開して書いたプログラムと同じ振る舞いである。

## 前提と、それぞれを保つもの

- **前提 1。** `Scheme::generalize` は、受け取った制約、等式の制約、型だけから `gen_vars` を決める。
  - 保つもの: この関数の本体。`collect_free_vars` で集めた変数から、`is_opaque_tyvar` の変数と、`on_opaque_tyvar` の等式の制約の `args[1..]` の変数を除く。
- **前提 2。** 本体の型検査、`validate_constraints`、`desugar_opaque` が読む型シグネチャは、どれも `Scheme::resolve_type_aliases` を通っているか、型エイリアスを展開し終えた型から `Scheme::generalize` で作られている。
  - 保つもの: パイプラインの順 (`src/elaboration/mod.rs` の `elaborate`)。`resolve_type_aliases_not_in_expr` が、グローバル値の型シグネチャ (`GlobalValue::resolve_type_aliases`) と、トレイトと型の定義の中の型を展開する。そのあとに作られる型シグネチャ (構造体のメソッド、トレイトのメンバーとその impl) は、展開し終えた型から `Scheme::generalize` で作られる。
  - これは規約で保たれている前提である。破られた型シグネチャに展開で消えた変数が残っていて、それが `validate_constraints` に届けば、そこの panic で止まる。`validate_constraints` が読むのは `validate_global_value_type_constraints` が渡すグローバル値の型シグネチャであり、この経路は全テストで通っている。
- **前提 3。** `resolve_type_aliases` のあとで型シグネチャを書き換える処理は、`gen_vars` の変数を足しも除きもしない。`desugar_opaque` までに走る書き換えは、制約、等式の制約、型に現れる変数も変えない。
  - `desugar_opaque` までに走る書き換えは `Scheme::set_kinds` だけで、型変数のカインドを設定する。`TyVar` の等価性は名前だけを比べるので、変数の集まりは変わらない。
  - `desugar_opaque` の `apply_opaque_substitution` と、型検査の `Substitution::substitute_scheme` は、`gen_vars` を複製して引き継ぐ。前者は制約と等式の制約を取り除くので、そのあとの型シグネチャに `gen_vars` の変数が現れないことはある (`[?it : Iterator, Item ?it = b] I64 -> I64` の `b`)。`validate_constraints` は `desugar_opaque` より前に走るので、panic には届かない。
- **前提 4。** 型エイリアスの右辺に現れる型変数は、その型エイリアスの引数だけである。したがって展開は型変数を消すことはあっても、増やすことはない。
  - 保つもの: `TypeDefn::validate_tyvars` の検査。この検査は `validate_type_defns` で走る。
  - この前提は (P) には要らない。要るのは、`gen_vars` の集まりが変わる場合の数え上げ (「仕組み」と帰結 3) である。検査に通らない型エイリアスを持つプログラムは、`validate_type_defns` がエラーにする。
- **前提 5。** `gen_vars` の並び順は、同じ型シグネチャの中でだけ意味を持つ。
  - 作り直した `gen_vars` は、展開したあとに型変数が最初に現れる順に並ぶ。`type Flip a b = (b, a);` があると、展開する前とは順が変わりうる。
  - 保つもの: `gen_vars` を読む処理の作り。`desugar_opaque` は 1 つの型シグネチャの `gen_vars` から、opaque type の型引数と、その型シグネチャの `QualPredScheme` と `EqualityScheme` を作る。`rewrite_impl_scheme` は名前で変数を対応させる。型検査は `gen_vars` の変数をそれぞれ新しい型変数に置き換える。2 つの型シグネチャの `gen_vars` を位置で突き合わせる処理はない (`gen_vars` を読む箇所をすべて grep して確かめた)。

## 証明

1. 前提 2 により、本体の型検査、`validate_constraints`、`desugar_opaque` が読む型シグネチャは、どれも `resolve_type_aliases` を通っているか、展開し終えた型から `Scheme::generalize` で作られている。
2. どちらの場合も、`gen_vars` は、展開し終えた制約、等式の制約、型を `Scheme::generalize` が一般化した結果である。`resolve_type_aliases` は、展開したあとの 3 つを `Scheme::generalize` に渡して型シグネチャを作り直すからである。前提 1 により、その結果は展開する前の `gen_vars` によらない。
3. 前提 3 により、`desugar_opaque` までの書き換えは、`gen_vars` も、`Scheme::generalize` が読む変数の現れ方も変えない。したがって 2 の等しさは `desugar_opaque` まで成り立つ。
4. 前提 3 により、`desugar_opaque` とそのあとの型検査は、`gen_vars` をそのまま引き継ぐ。

## 反証の試み

変更の経緯を渡さない subagent に、議論と前提と差分を渡し、変更前後のコンパイラで壊すプログラムを探させた。`validate_constraints` の panic に届くプログラムは見つからなかった。見つかったのは付録の `Konst` の例と、帰結 2 の取りこぼしである。どちらも上の帰結に含めてある。

展開する前の `gen_vars` から、展開したあとの型シグネチャに現れない変数を除くだけでは、(P) は成り立たない。`Rebuild (Id ?c) b` の `b` は、展開したあとも型シグネチャに現れるので除かれず、opaque type についての等式の制約の追加の引数なのに一般化される。付録の `from_array` がその例で、このとき使う箇所は「the type variable `#1` is unresolved」のエラーになる。

## 付録: 試したプログラム

変更前 (bc9ee7095) と変更後のコンパイラで、`fix check` と `fix run` を比べた。

**変更後に通るようになったもの。** 変更前は、使う箇所で opaque type の型引数が決まらず、`fix check` が止まっていた。

- opaque type と、展開で消える型変数を並べた型シグネチャ。

  ```
  type Ignore a = I64;
  f : [?it : Iterator, Iterator::Item ?it = I64] Ignore a -> ?it;
  f = |n| Iterator::range(0, n);
  ```

  等式の制約の右辺に `Ignore a` を書いたもの、opaque type を 2 つの型で使うもの、再帰する `h : Ignore a -> Ignore b -> I64` も同じである。
- 型エイリアスを通して opaque type についての等式の制約になるもの。`Rebuild ?c b = Array b` と書いた型シグネチャは、変更前から通っていた。

  ```
  type Id x = x;
  from_array : [?c : Rebuildable, Elem ?c = a, Rebuild (Id ?c) b = Array b] Array a -> ?c;
  from_array = |arr| arr;
  ```

**変更後に `fix check` がエラーにするようになったもの。** 本体で消えた変数を参照するプログラム。

- `f` を使うプログラムは、変更前は `fix check` が通り、`fix run` が「Cannot infer the type of this pattern」で止まっていた。関数でない値 `x : Ignore a` と、等式の制約の右辺でも同じである。
- `f` を使わないプログラムは、変更前は `fix check` も `fix run` も通っていた。具体的な型の `f` を作らないからである。変更後はこれも「Unknown type variable `a`」になる。

  ```
  type Ignore a = I64;
  f : Ignore a -> I64;
  f = |x| ( let g : a -> I64 = |_| 0; x + 1 );
  ```

**変更後に `fix run` がエラーになるもの。** 追加の引数から消えた変数が、右辺にだけ残るもの。

```
type Konst a b = a;
from_array : [?c : Rebuildable, Elem ?c = a, Rebuild ?c (Konst b x) = Array x] Array a -> ?c;
from_array = |arr| arr;
```

- `c.rebuild(|x| x.to_string)` の結果を `["1", "2", "3"]` と比べる `main` は、変更前は通り、変更後は `fix run` が「the type variable `x` is unresolved」で止まる。展開した形 `Rebuild ?c b = Array x` は、変更前も変更後もそのエラーになる。
- 結果を `Array I64` と注釈した `main` は、変更の前後とも `fix check` が通り、`fix run` でコンパイラが panic する。`from_array` の本体の型 `Array a` では `Rebuild (Array a) b` は `Array b` であり、型シグネチャの等式は成り立たない。それでも定義が受け入れられることが原因で、展開した形でも同じである。
- 逆に、`Rebuild ?c (Konst b x) = Array b` と `x -> Array a -> ?c` の型シグネチャは、変更前は通らず、変更後は通る。

標準レジストリの 37 件のプロジェクトと、その中の 15 件の別のプロジェクトには、依存ライブラリも含めて、`gen_vars` の集まりが変わる型シグネチャがなかった。37 件は、変更の前後とも `fix check` が通り、テストを持つ 36 件は `fix test` も通った。

**変更の前後で同じ答えのもの。**

- 本体で消えた変数を参照しない `f : Ignore a -> I64`。
- 引数が型コンストラクタの型エイリアスで消える変数 (カインドのシグネチャ `[m : * -> *]` の有無の両方)。
- 型エイリアスの入れ子 (`Ig2 b = Ignore (Array b)`、`Fst (Ignore x) (y -> z)`)。
- 関数でない値 `x : Ignore a`、構造体のフィールドの型 `Ignore a` とそのメソッド。
- トレイトのメンバーの型、impl の頭 (`impl Ignore c : Foo`)、impl のメンバーの型シグネチャの中の `Ignore`。
- `FFI_EXPORT` した `f : Ignore a -> I64`、多相な呼び出し元から使う `f`。
- 本体の型注釈の中の `Ignore a` (`let y : Ignore a`、`|x : Ignore a|`)。注釈の型エイリアスは、本体の型検査が注釈を読む前に展開される。
- 制約にも現れる変数 (`[a : ToString] Ignore a -> String`、impl の文脈 `[c : ToString] Ignore c`)。どちらも「not fixed」のエラーになる。
- 消えた変数が型の別の位置にも現れるもの (`Ignore a -> a -> a`)。
- `fix docs` の出力。文書は型エイリアスを展開する前の型シグネチャ (`syn_scm`) を読む。

**読んで確かめたもの。**

- 言語サーバーのホバーと補完は `syn_scm` を読むので変わらない。ドキュメントシンボルの詳細は `scm.to_string_normalize()` を読むので、`Ignore a -> b -> b` の表示が `I64 -> b -> b` から `I64 -> a -> a` に変わる。型変数の名前の付け直しだけである。
- 型検査のキャッシュの鍵は `gen_vars` で型変数の名前を付け直すので、鍵の文字列が変わるだけである。
- 型の食い違いを報告する `create_use_mismatch_report` には、`gen_vars` が空のときの分岐がある。`f : Ignore a -> I64` は `gen_vars` が空になるので、この関数の報告の文言が変わりうる。
