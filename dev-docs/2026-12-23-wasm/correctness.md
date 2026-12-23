# WebAssembly で、配列の確保の失敗が必ずプログラムを止めることの正しさ

この文書は、コミット 201af165f (ブランチ `wasm`) のコードについて書いた。以後のコードの変更には合わせない。

## 仕組み

コンパイラは、オブジェクトを確保するときに `malloc` か `realloc` を呼び、結果が null かどうかを調べずに使う。ネイティブでは、null を受け取ったプログラムは、オブジェクトの先頭のヘッダへ書き込んだところで SIGSEGV になって止まる (`build_malloc`)。WebAssembly では番地 0 にも書き込めるので、null を受け取ったプログラムは止まらず、メモリを壊しながら動き続ける。

また、確保するバイト数は 64 ビットで計算するが、`wasm32-unknown-emscripten` の `size_t` は 32 ビットである。`build_size_t` が、64 ビットの値の下位 32 ビットを取って `malloc` に渡す。

そこで、次の 2 つで守る。

- **容量の検査** (`build_capacity_check`): 配列のバイト数が `BuildTarget::max_allocation_bytes` を超える容量なら、確保の前にプログラムを止める。wasm での値は 2 GiB - 128 KiB である。
- **リンクの設定** (`wasm_link_flags`): `-sABORTING_MALLOC=1` を渡す。メモリを広げられないとき、Emscripten のランタイムがプログラムを abort する。

## 性質

`--no-runtime-check` を付けずに wasm 向けにビルドしたプログラムでは、コンパイラが出す `malloc` と `realloc` の呼び出しは、求めたバイト数の領域を返すか、プログラムを止めるかのどちらかである。

## 前提

- **P1 (検査を通らない容量はない)**: 配列の容量は、`build_capacity_check` を通ったものか、上限よりはるかに小さい定数である。検査を省く `CapacityCheck::Skip` を使うのは、数値をバイト列にする数バイトの配列、すでにある配列の容量をそのまま使う複製、直前に同じ容量を検査した `set_capacity` だけである。配列以外のオブジェクトの大きさは、型で決まる小さい定数である。
- **P2 (メモリの上限は 2 GiB)**: リンクに `-sMAXIMUM_MEMORY` を渡さないので、Emscripten の既定の 2 GiB が上限になる。
- **P3 (`malloc` の切り上げ)**: Emscripten の既定の `malloc` (dlmalloc) がメモリに求める量は、要求に数十バイトの管理領域を足し、64 KiB の倍数に切り上げたものを超えない (`sys_alloc`)。`realloc` は、その場で伸ばせなければ同じ `malloc` の経路を通る。
- **P4 (null を返す条件)**: dlmalloc は、4 GiB に近い要求 (`MAX_REQUEST` 以上か、切り上げが 32 ビットで桁あふれするもの) には、メモリを求めずに null を返す。それより小さい要求では `sbrk` を呼ぶ。`sbrk` は、使用中の末尾の番地と要求の和が 4 GiB 以上なら失敗を返し、このとき `malloc` は null を返す。和が 4 GiB 未満で、いまのメモリに収まらなければ、`emscripten_resize_heap` を呼ぶ。
- **P5 (広げられなければ止まる)**: `emscripten_resize_heap` は、求められた大きさが P2 の上限を超えると、`ABORTING_MALLOC` の下では `abort` を呼ぶ。

P2 から P5 は Emscripten 7.0.5 のソースで確かめた。`test_an_allocation_the_memory_cannot_supply_stops_the_program` が、リンクの設定が効いていることを確かめる。

## 論証

P1 から、確保するバイト数は 2 GiB - 128 KiB 以下である。32 ビットに収まるので、`build_size_t` が落とす上位のビットは 0 で、`malloc` は計算したとおりのバイト数を受け取る。

P3 から、`malloc` がメモリに求める量は 2 GiB 未満である。4 GiB に近い要求ではないので、P4 から `sbrk` に進む。使用中の末尾の番地は P2 から 2 GiB 以下なので、和は 4 GiB 未満で、`sbrk` は桁あふれによる失敗を返さない。残るのは、メモリに収まって領域を返すか、P5 で abort するかの 2 つである。

## 性質の外にあるもの

- **`--no-runtime-check`**: 容量の検査がなくなるので、バイト数が 32 ビットに収まらない要求や、和が 4 GiB 以上になる要求で、メモリを壊しうる。範囲外の添字と同じく、このオプションを付けた利用者が引き受ける。
- **上限を大きくしたとき**: `-sMAXIMUM_MEMORY=4GB` を渡すと、末尾の番地が 2 GiB を超えうるので、和が 4 GiB 以上になって null が返る。メモリの上限を上げるには、`malloc` の結果が null かどうかを調べる必要がある。
