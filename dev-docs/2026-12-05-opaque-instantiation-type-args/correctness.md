# 参照の型変数の型で実体化することの正しさ

この文書は、コミット 7903dbe99 (ブランチ `opaque-resolve-after-subst`) のコードについて書いた。以後のコードの変更には合わせない。

## 仕組み

総称のグローバル値は、使われる型ごとに 1 つの symbol として実体化される。実体化は `Program::instantiate_symbols` が、要求の待ち行列 `deferred_instantiation` が空になるまで繰り返す。

要求 (`InstantiationRequest`) は、グローバル値を参照する式 1 つごとに `Program::require_instantiation` が作り、次の 2 つの型を持つ。

- `ty_before_resolution`: 参照の型を、opaque type を解決する前の形で持つ。宣言の型の型変数に、参照する側が決めた型を与えたものである。
- `ty`: `ty_before_resolution` の opaque type を `resolve_opaque_type_in_type` で解決し、解決で現れた関連型を簡約した型。symbol の名前 (`determine_symbol_name`) はこの型から作る。

opaque type の解決は、opaque type の構築子の適用を、その具体型に置き換える書き換えである。書き換えの規則は `OpaqueTyConResolution` の左辺と右辺で、総称の値の opaque type には左辺が総称の規則が 1 つある。トレイトのメンバーの opaque type には、実装ごとに 1 つずつ規則がある。

`Program::instantiate_symbol` は、要求から symbol の式を次の順に作る。

1. `instance_type_with_resolved_args` が、宣言の型 `scm.ty` を `ty_before_resolution` と unify し、各型変数に与えられた型を読み取る。読み取った型の opaque type を解決し、それを `scm.ty` に代入した型 `instance_ty` を返す。`scm.ty` 自身が書く opaque type は、解決した型に適用された形で残る。
2. トレイトのメンバーなら、`scm_via_defn.ty` が `instance_ty` と unify できる実装を選ぶ。
3. 選んだ本体の型を `instance_ty` と unify し、本体の型の等式を unify し、`fix_types` で式の型を確定する。
4. 本体の中の参照を、opaque type を解決する前の型のまま `instantiate_expr` で実体化する。
5. 式の opaque type を解決し、もう一度 `fix_types` で関連型を簡約する。
6. 式の型が要求の `ty` と等しいことを assert で確かめる。

変更の前は、要求が持つのは解決したあとの型だけで、本体の型を解決してから要求の型と unify していた。本体の opaque type がトレイトのメンバーの opaque type を本体の型変数に適用したもの (`Inner::inner_iter::?y a`) に解決されるとき、その適用は実装ごとの規則のどれとも照合できず、`resolve_opaque_type_in_type` が panic した (#337)。

## 性質

型検査を通ったプログラムでは、`instantiate_symbol` は panic せず、symbol `n` の式は次の 2 つを満たす。

- 式の型は `n` の型 `ty` に等しい。
- 式は、`n` を要求したどの参照についても、その参照が型変数に与えた型で本体を特殊化したものである。

## 前提

- **P1 (参照の型)**: 型検査と `fix_types` を経た参照の型は、宣言の型 `scm.ty` の型変数に閉じた型を代入し、関連型を簡約したものである。opaque type の構築子は、解決されずに残る。`TypeCheckContext::unify` は両辺を `substitute_and_reduce_type` してから比べるので、`scm.ty` と参照の型の unify は成功する。
- **P2 (型変数の決定)**: 型シグネチャの型変数は、どれも、型の中の関連型の適用の外か、等式の右辺に現れる。`Scheme::validate_constraints` が、そうでない型シグネチャを `unfixed_type_variable_error` で拒否する。トレイトのメンバーの型シグネチャでは、トレイトの型変数が型の中に現れることを `src/ast/traits.rs` の検査が求める。
- **P3 (等式)**: opaque type についての等式 (`Item ?x = a`) は、本体の型について型検査が確かめている。
- **P4 (実装)**: 1 つのトレイトの実装の頭部は重ならない。トレイトのメンバーの opaque type の構築子は、すべての実装で共有され、解決の規則だけが実装ごとにある。
- **P5 (解決の停止)**: 型変数を含まない opaque type の適用は、規則のどれかと照合でき、書き換えは止まる。照合できる規則があるのは、型検査がその型でのトレイトの実装を確かめているからである。止まるのは、`validate_opaque_types_are_acyclic` が、具体型がその opaque type 自身を経由する規則を拒否するからである。

## 論証

**手順 1。** P1 により、`scm.ty` と `ty_before_resolution` の unify は成功し、`scm.ty` のどの型変数にも閉じた型 σ(a) が与えられる。opaque type の適用 `?x a` の中にしか現れない型変数も、`ty_before_resolution` の中の `?x Leaf` との unify で型を得る。解決したあとの型からはこの情報が消えることがあり、変更の前の実装が失っていたのはこれである。σ(a) は閉じた型なので、P5 により解決は止まり、結果 σ'(a) は opaque type を含まない。

**手順 2。** トレイトのメンバーの `scm.ty` は `c -> ... ?z c ...` の形で、`instance_ty` は `c` に σ'(c) を代入したものである。実装の `scm_via_defn.ty` は、`c` に実装の頭部を代入したもので、opaque type の構築子 `?z` は P4 により同じものである。したがって 2 つの型が unify できるのは、実装の頭部が σ'(c) と照合できるときだけである。σ'(c) は opaque type を含まないので、実装の頭部との照合は通常の型の照合であり、P4 によりちょうど 1 つの実装が選ばれる。

**手順 3。** 本体の型は、宣言の型 (トレイトのメンバーなら `scm_via_defn`) を書き換えた型と同じ形で、同じ opaque type の構築子を同じ位置に持つ。そのため本体の型と `instance_ty` の unify は成功し、本体の型変数は σ' の型を得る。等式の unify は P3 により成功する。

**手順 4。** 本体の中の参照の型は、手順 3 の代入を受けた、opaque type を解決する前の型である。P1 はこの参照にも成り立つので、本体の参照から作る要求は、この論証の手順 1 をそのまま満たす。

**手順 5 と 6。** 式の型は、本体の型に σ' を代入した型の opaque type を解決し、関連型を簡約したものである。要求の `ty` は `ty_before_resolution` の opaque type を解決し、関連型を簡約したものである。2 つは、同じ代入を受けた同じ型を、同じ手順で書き換えたものなので等しい。assert はこれを確かめる。

**名前の重複の除去。** symbol の名前は `ty` から作り、同じ名前の 2 つ目の要求は捨てられる。捨てても正しいのは、`ty` が σ' を一つに決めるからである。P2 により、各型変数 `a` は次のどちらかである。

- 型の中の、関連型の適用の外に現れる。opaque type の解決は型の構造を保つので、`ty` のその位置に σ'(a) そのものがある。
- 等式の右辺に現れる。P3 により、σ'(a) は `ty` の部分の関連型として決まる (`Item ?x = a` なら、`?x` の位置の具体型の `Item`)。

したがって、名前が同じ 2 つの要求は同じ σ' を与え、同じ式を作る。

## 慣習で守っている前提

`optimize_act` の 2 か所 (`run_on_array_act`、`run_on_struct_field_act`) は、opaque type を解決したあとの symbol の型を `ty_before_resolution` として渡す。これで正しいのは、そこで要求する `act_*` の関数の型が opaque type を書かないからである。このとき `scm.ty` との unify は、解決する前の型との unify と同じ型を型変数に与える。この前提は `require_instantiation` の doc comment に書いてあり、検査はしていない。opaque type を書く値をこの経路で要求すると、手順 1 の unify が失敗して panic する。

`instantiate_exported_value` が渡すのは、宣言の型か、エントリポイントに求める型 `IO ()` で、どちらも解決する前の型である。

## 反駁の試み

変更を知らない読み手が、この論証を破るプログラムを探した。変更の前と後のコンパイラで、次の形を含む 14 のプログラムをビルドして実行した。反例はなかった。

- 解決したあとの型では関連型が簡約済みで、`scm.ty` には関連型が残る参照。
- 等式の右辺にしか現れない型変数を、opaque type の値と具体型の両方で与える参照と、解決したあとに同じ型になる 2 つの参照。
- 種が `* -> *` の opaque type と、追加の引数を持つ等式。
- 受け手の型が opaque type であるトレイトのメンバーの呼び出し。
- `FFI_EXPORT` した関数の本体からの参照と、構造体のフィールドの `act_*` を通る参照。

変更の前に panic していたプログラムは変更の後に正しい出力を出し、変更の前にビルドできたプログラムは同じ出力を出した。
