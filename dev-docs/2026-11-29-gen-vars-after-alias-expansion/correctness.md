# 型エイリアスの展開で消える型変数を一般化から外すことの正しさ

この文書は、コミット eb18270a5 (ブランチ `gen-vars-after-alias-expansion`) のコードについて書いた。以後のコードの変更には合わせない。性質を守り続けるのは、下に挙げる assert とテストである。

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

型エイリアスには、右辺に現れない引数を持つものがある。`type Ignore a = I64;` の `a` がそうである。`f : Ignore a -> I64;` の型シグネチャを展開すると `I64 -> I64` になり、`a` は型シグネチャのどこにも現れなくなる。

`Scheme::resolve_type_aliases` は、型シグネチャの制約と型の中の型エイリアスを展開する関数である。この変更で、展開のあとに次の 2 行を実行するようにした。

```rust
let remaining = res.all_vars();
res.gen_vars.retain(|tv| remaining.contains(tv));
```

`Scheme::all_vars` は、制約 (`predicates`)、等式の制約 (`equalities`)、型 (`ty`) に現れる型変数を集める。つまり、展開で消えた型変数を `gen_vars` から除く。

もう 1 か所、`Scheme::validate_constraints` を変えた。この関数は、一般化した型変数がどれも、使う箇所の型から決まる位置にあるかを確かめ、そうでない変数を「Type variable `a` is not fixed by this type signature」のエラーにする。変更前は、型シグネチャに現れない一般化した型変数をこの検査から外していた。変更後は、そのような変数があれば panic する。

## 性質

**性質 (P)。** 本体の型検査、`validate_constraints`、`desugar_opaque` が読むグローバル値の型シグネチャでは、`gen_vars` の型変数がどれも、その型シグネチャの制約、等式の制約、型のどこかに現れる。

(P) から次のことが言える。

1. **本体は、展開で消えた型変数を参照できない。** 本体の型検査で固定される型変数は `gen_vars` から作られる。消えた変数は `gen_vars` にないので、本体の型注釈に書くと、`fix check` が「Unknown type variable」のエラーを出す。変更前は、`fix check` が通り、具体的な型の `f` を作る段階で「the type variable `a` is unresolved」のエラーになっていた。
2. **使う箇所は、一般化した型変数をすべて決める。** (P) により、`validate_constraints` の検査は、一般化した型変数をどれも飛ばさない。検査を通った変数は、型の中の関連型の適用の外か、等式の制約の右辺に現れる。そのような変数は、使う箇所の型と単一化するか等式の制約を簡約すると決まる (この検査がもともと拠る、論文 "Associated Type Synonyms" の Fixv の性質)。`desugar_opaque` は `gen_vars` を opaque type の型引数にするので、型引数もすべて決まる。変更前は、消えた変数が型引数になり、使う箇所で決まらずにエラーになっていた。
3. **本体で消えた変数を参照せず、opaque type も持たないプログラムは、変更前と同じに型検査される。** 変更前、消えた変数は使う箇所で新しい型変数に置き換えられ、何とも単一化されないまま捨てられていた。変更後はその型変数を作らないだけである。エラーの文言が変わりうる箇所は付録に挙げた。

## 前提と、それぞれを保つもの

- **前提 1。** ソースから作られる型シグネチャの `gen_vars` は、`Scheme::generalize` が作る。この関数は、制約、等式の制約、型に現れる型変数から、opaque type の型変数と、opaque type についての等式の制約の追加の引数に現れる型変数を除いたものを `gen_vars` にする。
  - 保つもの: 作り方そのもの。パーサ (`parse_global_value_decl`)、トレイトのメンバーと impl の型シグネチャ (`TraitDefn::member_scheme`、`TraitImpl::qualify_by_context`)、組み込みの値が、どれもこの関数を通る。ほかの作り方 (`Scheme::new_arc` を呼ぶ `substitute_scheme`、`apply_opaque_substitution`、`desugar_opaque` の `build_wrap_scheme`、`global_to_absolute`) は、既にある `gen_vars` を引き継ぐだけである。
- **前提 2。** 型エイリアスの右辺に現れる型変数は、その型エイリアスの引数だけである。したがって展開は型変数を消すことはあっても、増やすことはない。
  - 保つもの: `TypeDefn::validate_tyvars` の検査。この検査は `validate_type_defns` で走り、型エイリアスの展開 (`resolve_type_aliases_not_in_expr`) より後、`validate_constraints` より前である。検査に通らない型エイリアスは、展開で型変数を増やしうるが、増えた変数は `gen_vars` にないので (P) を崩さない。そのプログラムは `validate_type_defns` がエラーにする。
  - この前提は (P) には要らない。(P) は `retain` だけから出る。前提 2 が要るのは、「`gen_vars` が、展開したあとの型シグネチャを `Scheme::generalize` で一般化し直した結果と等しい」こと、つまり一般化すべき変数を `retain` が落とさないことを言うときである。
- **前提 3。** 本体の型検査、`validate_constraints`、`desugar_opaque` が読む型シグネチャは、どれも `Scheme::resolve_type_aliases` を通っている。
  - 保つもの: パイプラインの順 (`src/elaboration/mod.rs` の `elaborate`)。`resolve_type_aliases_not_in_expr` が、グローバル値の型シグネチャ (`GlobalValue::resolve_type_aliases`) の型エイリアスを展開する。そのあとに作られる型シグネチャ (構造体のメソッド、トレイトのメンバー、トレイトのメンバーの impl) は、型エイリアスを展開し終えた型から `Scheme::generalize` で作られるので、前提 1 から (P) を満たす。
  - これは規約で保たれている前提である。破られた型シグネチャが `validate_constraints` に届けば、そこの panic で止まる。`validate_constraints` が読むのは `validate_global_value_type_constraints` が渡すグローバル値の型シグネチャであり、この経路は全テストで通っている。
- **前提 4。** `resolve_type_aliases` のあとで型シグネチャを書き換える処理は、一般化した型変数を型シグネチャから消さない。
  - `Substitution::substitute_scheme` は、一般化した型変数を置き換えないことを assert している。
  - `Scheme::set_kinds` は型変数のカインドを設定するだけである。
  - `apply_opaque_substitution` が消すのは、opaque type の型変数についての制約と等式の制約だけである。同じ書き換えで、`desugar_opaque` は型の中の opaque type の型変数を、`gen_vars` をすべて型引数に持つ型に置き換える。そのため、opaque type の型変数が型に現れる限り、一般化した型変数は型に残る。opaque type の型変数が型に現れない型シグネチャ (`[?it : Iterator, Item ?it = b] I64 -> I64`) では `b` が消えるが、その型シグネチャは変更の前後でどちらも、型検査の段階でエラーになる。
  - `TyVar` の等価性は名前だけを比べるので、`retain` の `contains` と、`validate_constraints` が出現を探す `find` は、同じ変数を同じとみなす。カインドが後から設定されても変わらない。

## 証明

1. 前提 1 により、型エイリアスを展開する前の型シグネチャでは、`gen_vars` の型変数はどれも型シグネチャに現れる。
2. `resolve_type_aliases` の `retain` は、展開したあとの型シグネチャに現れない変数を `gen_vars` から除く。したがって展開したあとも、`gen_vars` の型変数はどれも型シグネチャに現れる。この段は `retain` だけから出る。
3. 前提 3 により、本体の型検査、`validate_constraints`、`desugar_opaque` が読む型シグネチャは、どれも段 2 を通っているか、段 2 を通った型から前提 1 の作り方で作られている。どちらでも (P) が成り立つ。
4. 前提 4 により、そのあとの書き換えは (P) を崩さない。

## 反証の試み

変更の経緯を渡さない subagent に、この議論と前提と差分を渡し、壊すプログラムを探させた。前提はどれも、引用したコードを開いて確かめられた (上の前提 2 と前提 4 の書き方は、そのときの指摘で直した)。反例は見つからなかった。試したプログラムの一覧は付録にある。

## 付録: 試したプログラム

変更前 (bc9ee7095) と変更後 (c272e5859) のコンパイラで、`fix check` と `fix run` を比べた。

**変更後に通るようになったもの。** opaque type と、展開で消える型変数を並べた型シグネチャ。変更前は、使う箇所で opaque type の型引数が決まらず、`fix check` が止まっていた。

```
type Ignore a = I64;
f : [?it : Iterator, Iterator::Item ?it = I64] Ignore a -> ?it;
f = |n| Iterator::range(0, n);
```

等式の制約の右辺に `Ignore a` を書いたもの、opaque type を 2 つの型で使うもの、再帰する `h : Ignore a -> Ignore b -> I64` も同じである。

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
