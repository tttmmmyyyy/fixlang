# 分岐のない partition と整列済みの配列の走査の正しさ

この論証は、コミット 20f5f759e (ブランチ `sort-branchless-partition`) のコードについて書いた。以後のコードの変更には合わせない。変更の後で性質を守るのは、`src/tests/test_basic.rs` の `test_sort_by` である。

## 仕組み

`Array::sort_by(less_than, arr)` は、`less_than` で比べて `arr` を並べ替える。中身は introsort である。

1. 先頭から始まる run を 1 回走査する。run が配列全体に及べば、配列をそのまま、または反転して返す。
2. そうでなければ `_introsort_by_internal` に渡す。これは範囲の中央の要素を pivot に選び、`_move_to_front_by_ranged` で範囲を pivot より小さい要素とそれ以外に分け、両側を再帰で並べ替える。

この 2 つの部分を変えた。

**`_move_to_front_by_ranged(pred, start, end, arr)`** は、範囲 `[start, end)` のうち `pred` が成り立つ要素を、出会った順に範囲の前へ集める。返り値は、配列と、集めた要素の直後の添字である。各要素を、`pred` の結果によらず位置 `i` の要素と入れ替え、`pred` が成り立つときだけ `i` を進める。

```
i = start
for j in start .. end:
    holds = pred(arr[j])
    swap(arr[i], arr[j])
    if holds: i = i + 1
return (arr, i)
```

ループは `pred` の結果で分岐しない。順序がばらばらの範囲では、この分岐の予測がほぼ半分の要素で外れる。

**`_introsort_by_internal`** は、pivot を範囲の末尾 `end - 1` へ移し、`[start, end - 1)` を `_move_to_front_by_ranged` に渡す。返された添字 `pivot_i` と `end - 1` の要素を入れ替えて、pivot を両側の境目に置く。pivot より小さい要素が 1 つもなかったとき (`pivot_i == start`) は、`[start + 1, end)` を述語「pivot より大きくない」で分け、pivot と等しい要素を pivot の隣に集める。

**`sort_by` の走査**は、`descending = less_than(arr[1], arr[0])` を決め、`_run_end_by(less_than, descending, 2, arr)` を呼ぶ。`_run_end_by` は、`i` から添字を 1 ずつ進め、`less_than(arr[i], arr[i - 1]) != descending` となった最初の `i` を返す。そういう `i` がなければ `arr.@size` を返す。

## 保つ性質

1. `_move_to_front_by_ranged` は、範囲 `[start, end)` の要素を並べ替えるだけで、範囲の外の要素には触れない。返す添字を `k` とすると、`[start, k)` には `pred` が成り立つ要素が出会った順に並び、`[k, end)` には成り立たない要素が並ぶ。
2. `_introsort_by_internal` の分割のあとでは、pivot が位置 `pivot_i` にある。その前には pivot より小さい要素が、その後ろにはそれ以外の要素が並ぶ。
3. `sort_by` が走査だけで返す配列では、どの隣り合う 2 要素 `(x, y)` についても `less_than(y, x)` が成り立たない。

## 前提

- (P1) `pred` と `less_than` は純粋な関数である。Fix の関数はすべて純粋なので、言語が保証している。
- (P2) `unsafe_swap_bounds_unchecked(i, i)` は配列を変えない。
- (P3) `_move_to_front_by_ranged` の呼び出し元は `0 <= start <= end <= arr.@size` を守る。`_introsort_by_internal` は自分の範囲 `[start, end)` の内側しか渡さない。
- (P4) `less_than` は非対称である。つまり `less_than(x, y)` が成り立てば、`less_than(y, x)` は成り立たない。`sort_by` の結果が整列していると言えるのは、`less_than` が strict weak order のときだけである。非対称はその一部である。

## 論証

### 性質 1

ループの各回の前に、次の不変条件が成り立つ。

- `start <= i <= j`
- `[start, i)` には、`pred` が成り立つ要素が出会った順に並ぶ。
- `[i, j)` には、`pred` が成り立たない要素だけが並ぶ。

最初は `i = j = start` で、どちらの区間も空なので成り立つ。

`j` の回で `x = arr[j]` とする。

- `i == j` のとき: P2 より swap は配列を変えない。`pred(x)` が成り立てば `i` が進み、`x` は `[start, i)` の末尾に入る。成り立たなければ `x` は `[i, j + 1)` に入る。
- `i < j` のとき: `arr[i]` は `[i, j)` の要素なので `pred` が成り立たない。swap で `x` は位置 `i` へ、`arr[i]` は位置 `j` へ移る。
  - `pred(x)` が成り立てば `i` が進む。`x` は `[start, i + 1)` の末尾に出会った順で入る。位置 `j` へ移った要素は `pred` が成り立たないので、`[i + 1, j + 1)` は不変条件を満たす。
  - `pred(x)` が成り立たなければ `i` は進まない。位置 `i` と `j` の要素はどちらも `pred` が成り立たないので、`[i, j + 1)` は不変条件を満たす。

`j = end` でループが終わると、不変条件がそのまま性質 1 になる。範囲の外に触れないことは、swap の添字がいつも `[start, end)` にあることから従う。

### 性質 2

pivot は位置 `end - 1` にあり、分割の範囲 `[start, end - 1)` の外にある。性質 1 より、分割は pivot を動かさない。分割のあと、`[start, pivot_i)` には pivot より小さい要素が、`[pivot_i, end - 1)` にはそれ以外の要素が並ぶ。`pivot_i` と `end - 1` を入れ替えると、pivot が位置 `pivot_i` に来る。位置 `end - 1` へ移った要素は `[pivot_i, end - 1)` から来たので、pivot より小さくない。

等しい要素を集める呼び出しでは、pivot は位置 `start` にあり、範囲 `[start + 1, end)` の外にある。こちらも性質 1 より pivot を動かさない。

分割の範囲から pivot を外すことは、この形では欠かせない。範囲に pivot が入っていると、pivot が `pred` の結果によらず位置 `i` へ動き、直後の入れ替えが別の要素を境目に置く。

### 性質 3

`n >= 2` で、走査は `i = 2` から始まる。`_run_end_by` が読む添字は `i - 1` と `i` で、`1 <= i - 1 < i < n` を満たす。

`_run_end_by` が `n` を返すのは、`2 <= i < n` のすべての `i` で `less_than(arr[i], arr[i - 1]) == descending` が成り立つときである。`i = 1` でも、`descending` の定義からこれが成り立つ。

- `descending` が偽のとき: どの `i` でも `less_than(arr[i], arr[i - 1])` が成り立たない。`sort_by` は配列をそのまま返し、性質 3 が成り立つ。
- `descending` が真のとき: どの `i` でも `less_than(arr[i], arr[i - 1])` が成り立つ。反転した配列 `b` では `b[k] = arr[n - 1 - k]` なので、隣り合う `(b[k], b[k + 1])` について `less_than(b[k], b[k + 1])` が成り立つ。P4 より `less_than(b[k + 1], b[k])` は成り立たず、性質 3 が成り立つ。

`descending` が真で、等しい 2 要素が隣り合う配列では、そこで `less_than` が成り立たない。そのため走査は止まり、配列は introsort に渡る。等しい要素を含む降順の配列は、反転しても整列する。ただし `sort_by` は安定性を約束していないので、ここで反転しないことはどの性質にも関わらない。
