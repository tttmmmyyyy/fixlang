# スレッドごとの初期化フラグの正しさ

この論証は commit 2b2be07af のコードについて述べる。後の変更に合わせて書き換えることはしない。変更の後で性質を
守るのは、テスト（`src/tests/test_thread_safety.rs`、`src/tests/test_global_accessor.rs`）と表明である。

## 仕組み

Fix のグローバル値は、初めて読まれたときに 1 度だけ計算される。プログラムがグローバル値 X を読む箇所は、X の
アクセサ（コンパイラが X について作る、引数のない関数）の呼び出しになる。`--threaded` のビルドのアクセサは、
次の変数と関数を使う。

- `GlobalVar#X` — 値の置き場所
- `InitFlag#X` — 全スレッドが共有するフラグ。0 は未計算、2 は計算中、1 は格納済み
- `ThreadInitFlag#X` — スレッドごとのフラグ。X を読むコンパイル単位が 1 つずつ持ち、0 から始まる
- `InitOnce#X` — 値を計算して `GlobalVar#X` に格納する関数
- `fixruntime_run_once(flag, init)` — 最初に来たスレッドだけが `init` を呼び、他のスレッドはそれが終わるのを待つ

アクセサとランタイム関数の本体は次のとおり。

```text
アクセサ:
    if ThreadInitFlag#X != 1:                      -- 順序を持たない読み
        fixruntime_run_once(InitFlag#X, InitOnce#X)
        ThreadInitFlag#X = 1                       -- 順序を持たない書き込み
    return load(GlobalVar#X)

fixruntime_run_once(flag, init):
    until flag を acquire で読んだ値が 1:
        if flag を 0 から 2 へ compare-and-swap できた:
            init()
            flag に 1 を release で書く
            return
        sched_yield()
```

## 性質

`--threaded` のビルドで、アクセサを通して X を読んだスレッドは、初期化子が計算した値の全体を
読む。そのプログラムで、初期化子は多くとも 1 度しか走らない。

## 前提

- **P1.** `ThreadInitFlag#X` の読み書きは、それを実行したスレッドのものに届き、どのスレッドでも 0 から始まる。
  アドレスを使うのは、アクセサの 1 つの読みと 1 つの書き込みだけである。最適化の前の LLVM IR について述べて
  いて、最適化はこれを、同じ読み書きをする別の形に変えうる。
  保つもの: `implement_rc_global` と `add_thread_local_init_flag`（`src/rc_ir/codegen.rs`）。内部リンケージの
  `thread_local` 変数を作り、アドレスをほかへ渡さない。変数がスレッドごとに別にあり、スレッドが読み書きする間
  なくならないことは、OS とダイナミックリンカの TLS の仕組みに頼る。
- **P2.** `ThreadInitFlag#X` に 1 を書くのは、同じスレッドで `fixruntime_run_once(InitFlag#X, InitOnce#X)` から
  戻った後だけである。
  保つもの: アクセサの命令の順。
- **P3.** `fixruntime_run_once` は、呼んだスレッドが自分で `InitOnce#X` を呼んだ後か、`InitOnce#X` の後に release で
  書かれた 1 を acquire で読んだ後にだけ戻る。
  保つもの: `build_run_once_function`（`src/fixstd/runtime.rs`）。
- **P4.** `GlobalVar#X` に書くのは `InitOnce#X` だけで、それが走るのはプログラムで多くとも 1 度である。
  `InitOnce#X` は X を読むコンパイル単位ごとに 1 つあるが、`InitFlag#X` は 1 つなので、compare-and-swap に
  勝つ呼び出しは 1 つに限られる。
- **P5.** LLVM とハードウェアは、スレッド内の順序と happens-before を保つ。
- **P6.** Fix の関数のフレームは、作られてから消えるまで 1 つの OS スレッドの上にある。
  保つもの: コンパイラはフレームを途中で止めて別のスレッドへ移すコードを作らない。FFI のコードが移すことは、
  `Document.md` のマルチスレッドの節が禁じる。

## 論証

スレッド T がアクセサで `GlobalVar#X` を読むとする。

1. T が `ThreadInitFlag#X` から 1 を読んだ場合。P1 から、その 1 は T が以前に書いたものである。P2 から、それより
   前に T で `fixruntime_run_once` の呼び出しが戻っている。
2. T が 0 を読んだ場合。アクセサの順から、今の呼び出しで `fixruntime_run_once` が戻ったばかりである。
3. どちらの場合も、T の読みより前に、T で `fixruntime_run_once` の戻りがある。P3 から、P4 の格納はその戻りより
   前に起きている。よって P6 と合わせて、格納は T の読みより前に起きている。
4. P5 から、T は格納された値の全体を読む。

フラグの読み書きに順序が要らないのは、`ThreadInitFlag#X` を他のスレッドが読み書きしないからである（P1）。

## 範囲の外

- **OS スレッドを移るフレーム（P6）**: FFI のコードが `swapcontext` などでフレームを別の OS スレッドへ移すと、
  P6 が崩れ、動作は未定義になる。共有ライブラリの生成コードは、`__tls_get_addr` が返したアドレスを、FFI の
  呼び出しをまたいで使い回す。x86-64 で、フレームを移すプログラムが、終了したスレッドのフラグを読んで異常終了する
  ことを確かめた。AArch64 の実行ファイルの生成コードも、スレッドポインタから作ったアドレスを
  `fixruntime_run_once` の呼び出しをまたいで保つ（実行では確かめていない）。x86-64 の実行ファイルの生成コードは
  使うたびに `%fs` からアドレスを取り、試したプログラムは正しく動いた。
- **X に書き込む他のプログラム（P4）**: 同じモジュール名とシンボル名を持つ Fix の共有ライブラリをリンクすると、
  2 つのグローバル値が 1 つの記憶域を共有する。この変更の前からのことで、値の全体が読めることは変わらない。
