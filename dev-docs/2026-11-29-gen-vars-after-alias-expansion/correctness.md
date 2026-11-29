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

型エイリアスを展開すると、この 2 つの判定の材料が変わる。

- 右辺に現れない引数を持つ型エイリアスがある。`type Ignore a = I64;` の `a` がそうである。`f : Ignore a -> I64;` を展開すると `I64 -> I64` になり、`a` は型シグネチャのどこにも現れなくなる。
- `type Id x = x;` のもとで、`Rebuild (Id ?c) b = Array b` は、展開する前は関連型の最初の引数が `Id ?c` なので opaque type についての等式の制約ではない。展開すると `Rebuild ?c b = Array b` になり、opaque type についての等式の制約になる。

`Scheme::resolve_type_aliases` は、型シグネチャの制約、等式の制約、型の中の型エイリアスを展開する関数である。この変更で、展開したあとの制約、等式の制約、型から、`Scheme::generalize` で型シグネチャを作り直すようにした。

```rust
let ty = self.ty.resolve_type_aliases(type_env)?;
Ok(Scheme::generalize(&self.kind_signs, predicates, equalities, ty))
```

もう 1 か所、`Scheme::validate_constraints` を変えた。この関数は、一般化した型変数がどれも、使う箇所の型から決まる位置にあるかを確かめ、そうでない変数を「Type variable `a` is not fixed by this type signature」のエラーにする。変更前は、型シグネチャに現れない一般化した型変数をこの検査から外していた。変更後は、そのような変数があれば panic する。

## 性質

**性質 (P)。** 本体の型検査、`validate_constraints`、`desugar_opaque` が読むグローバル値の型シグネチャでは、`gen_vars` が、型エイリアスを展開したあとの制約、等式の制約、型を `Scheme::generalize` が一般化した結果と等しい。とくに、`gen_vars` の型変数はどれも、その型シグネチャの制約、等式の制約、型のどこかに現れ、opaque type の型変数でも、opaque type についての等式の制約の追加の引数でもない。

(P) から次のことが言える。

1. **本体は、展開で消えた型変数を参照できない。** 本体の型検査で固定される型変数は `gen_vars` から作られる。消えた変数は `gen_vars` にないので、本体の型注釈に書くと、`fix check` が「Unknown type variable」のエラーを出す。変更前は、`fix check` が通り、具体的な型の `f` を作る段階で「Cannot infer the type of this pattern」のエラーになっていた。
2. **使う箇所は、一般化した型変数をすべて決める。** (P) により、`validate_constraints` の検査は、一般化した型変数をどれも飛ばさない。検査を通った変数は、型の中の関連型の適用の外か、等式の制約の右辺に現れる。そのような変数は、使う箇所の型と単一化するか等式の制約を簡約すると決まる (この検査がもともと拠る、論文 "Associated Type Synonyms" の Fixv の性質)。`desugar_opaque` は `gen_vars` を opaque type の型引数にするので、型引数もすべて決まる。変更前は、消えた変数や、型エイリアスを通して opaque type についての等式の制約の追加の引数になった変数が型引数になり、使う箇所で決まらずに「the type variable `#1` is unresolved」のエラーになっていた。
3. **型エイリアスが (P) の判定の材料を変えないプログラムは、変更前と同じに型検査される。** 展開で型変数が消えず、opaque type についての等式の制約も増えないなら、作り直した `gen_vars` は、展開する前に作った `gen_vars` と同じ変数の集まりになる (並び順は変わりうる。下の前提 5)。展開で型変数が消えても、本体がその変数を参照せず、opaque type もないなら、変更前は消えた変数が使う箇所で新しい型変数に置き換えられ、何とも単一化されないまま捨てられていた。変更後はその型変数を作らないだけである。エラーの文言が変わりうる箇所は付録に挙げた。

## 前提と、それぞれを保つもの

- **前提 1。** `Scheme::generalize` は、受け取った制約、等式の制約、型だけから `gen_vars` を決める。
  - 保つもの: この関数の本体。`collect_free_vars` で集めた変数から、`is_opaque_tyvar` の変数と、`on_opaque_tyvar` の等式の制約の `args[1..]` の変数を除く。
- **前提 2。** 本体の型検査、`validate_constraints`、`desugar_opaque` が読む型シグネチャは、どれも `Scheme::resolve_type_aliases` を通っているか、型エイリアスを展開し終えた型から `Scheme::generalize` で作られている。
  - 保つもの: パイプラインの順 (`src/elaboration/mod.rs` の `elaborate`)。`resolve_type_aliases_not_in_expr` が、グローバル値の型シグネチャ (`GlobalValue::resolve_type_aliases`) と、トレイトのメンバーの impl の型シグネチャ (`TraitMemberImpl::resolve_type_aliases` の `scm` と `scm_via_defn`) を展開する。そのあとに作られる型シグネチャ (構造体のメソッド、トレイトのメンバー) は、展開し終えた型から `Scheme::generalize` で作られる。
  - これは規約で保たれている前提である。破られた型シグネチャに展開で消えた変数が残っていて、それが `validate_constraints` に届けば、そこの panic で止まる。`validate_constraints` が読むのは `validate_global_value_type_constraints` が渡すグローバル値の型シグネチャであり、この経路は全テストで通っている。
- **前提 3。** `resolve_type_aliases` のあとで型シグネチャを書き換える処理は、(P) を崩さない。
  - `Substitution::substitute_scheme` は `gen_vars` を引き継ぎ、一般化した型変数を置き換えないことを assert している。置き換えるのは一般化していない変数だけなので、`gen_vars` の変数はどれも型シグネチャに残る。
  - `Scheme::set_kinds` は型変数のカインドを設定するだけである。`TyVar` の等価性は名前だけを比べるので、カインドを設定しても、`validate_constraints` が出現を探す `find` は同じ変数を同じとみなす。
  - `desugar_opaque` の `apply_opaque_substitution` が消すのは、opaque type の型変数についての制約と等式の制約だけである。同じ書き換えで、`desugar_opaque` は型の中の opaque type の型変数を、`gen_vars` をすべて型引数に持つ型に置き換える。そのため、opaque type の型変数が型に現れる限り、一般化した型変数は型に残る。opaque type の型変数が型に現れない型シグネチャ (`[?it : Iterator, Item ?it = b] I64 -> I64`) では `b` が消えるが、その型シグネチャは変更の前後でどちらも、型検査の段階でエラーになる。`desugar_opaque` は `validate_constraints` より後に走るので、この消え方は panic に届かない。
- **前提 4。** 型エイリアスの右辺に現れる型変数は、その型エイリアスの引数だけである。したがって展開は型変数を消すことはあっても、増やすことはない。
  - 保つもの: `TypeDefn::validate_tyvars` の検査。この検査は `validate_type_defns` で走る。
  - この前提は (P) には要らない。(P) は作り直しだけから出る。前提 4 が要るのは帰結 3、つまり型エイリアスが判定の材料を変えないとき `gen_vars` が変更前と同じ集まりになることを言うときである。検査に通らない型エイリアスを持つプログラムは、`validate_type_defns` がエラーにする。
- **前提 5。** `gen_vars` の並び順は、同じ型シグネチャの中でだけ意味を持つ。
  - 作り直した `gen_vars` は、展開したあとに型変数が最初に現れる順に並ぶ。`type Flip a b = (b, a);` があると、展開する前とは順が変わりうる。
  - 保つもの: `gen_vars` を読む処理の作り。`desugar_opaque` は 1 つの型シグネチャの `gen_vars` から、opaque type の型引数と、その型シグネチャの `QualPredScheme` と `EqualityScheme` を作る。`rewrite_impl_scheme` は名前で変数を対応させる。型検査は `gen_vars` の変数をそれぞれ新しい型変数に置き換える。2 つの型シグネチャの `gen_vars` を位置で突き合わせる処理はない (`gen_vars` を読む箇所をすべて grep して確かめた)。

## 証明

1. 前提 2 により、本体の型検査、`validate_constraints`、`desugar_opaque` が読む型シグネチャは、どれも `resolve_type_aliases` を通っているか、展開し終えた型から `Scheme::generalize` で作られている。
2. どちらの場合も、`gen_vars` は、展開し終えた制約、等式の制約、型を `Scheme::generalize` が一般化した結果である。`resolve_type_aliases` は、展開したあとの 3 つを `Scheme::generalize` に渡して型シグネチャを作り直すからである。前提 1 により、その結果は展開する前の `gen_vars` によらない。
3. 前提 3 により、そのあとの書き換えは (P) を崩さない。

## 反証の試み

変更の経緯を渡さない subagent に、この議論と前提と差分を渡し、壊すプログラムを探させた。前提はどれも、引用したコードを開いて確かめられた。反例は見つからなかった。試したプログラムの一覧は付録にある。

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
