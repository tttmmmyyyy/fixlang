# REPL で Shift+Enter が改行になることの正しさ

この文書は、コミット 76c344610 (ブランチ `repl-shift-enter`) のコードについて書いた。以後のコードの変更には合わせない。

## 仕組み

`fix repl` は、標準入力が端末のとき、行の編集に reedline を使う (`LineReader::new`)。reedline の値は `Reedline::create()` に、編集モード、bracketed paste、kitty keyboard protocol の 3 つを設定して作る。編集モードは `Emacs::new` で作り、キーの割り当ては reedline の既定 (`default_emacs_keybindings`) に、Shift+Backspace を `EditCommand::Backspace` とする割り当てを 1 つ足したものである。

端末は、特に頼まれなければ Shift+Enter を Enter と同じバイト `\r` として送る。kitty keyboard protocol は、アプリが端末に、修飾キーの付いたキーを `CSI <キー>;<修飾> u` の形で送るよう頼む約束事である。`use_kitty_keyboard_enhancement(true)` を付けると、reedline は端末がこの約束事を実装しているかを起動時に問い合わせ、実装していれば、入力を読む間だけ切り替えを頼む。

## 守る性質

- protocol を実装した端末では、Shift+Enter は入力の中に改行を入れ、Enter は入力を確定する。
- protocol を実装していない端末では、キーの扱いはこの変更の前と同じである。
- 入力を読んでいない間 (式を評価するプログラムが走っている間と、REPL が正常に、またはエラーで終わった後) は、端末は切り替えのない状態にある。そのため、評価中のプログラムを Ctrl+C で止められ、終了後のシェルのキーも変わらない。

## 前提

- **P1.**既定のキーの割り当て (`default_emacs_keybindings` から呼ぶ `add_common_edit_bindings`) は、Shift+Enter と Alt+Enter を `EditCommand::InsertNewline` に、修飾のない Enter を `ReedlineEvent::Enter` に割り当てる。reedline 0.49.0 のコードで確かめた。
- **P2.**`use_kitty_keyboard_enhancement(true)` は `KittyProtocolGuard::set` を呼ぶ。`set` は crossterm の `supports_keyboard_enhancement` で、protocol の問い合わせ `CSI ? u` と DA1 の問い合わせ `CSI c` を標準出力に書き、DA1 の応答より前に protocol の応答が来たときだけ切り替えを有効にする。
- **P3.**`Reedline::read_line` は、入力を読む前に切り替えを頼み (`CSI > 1 u`)、読み終えると、結果がエラーでも戻す (`CSI < u`)。`KittyProtocolGuard` の `Drop` も戻す。panic は unwind する (release の profile に `panic = "abort"` はない)。
- **P4.**kitty keyboard protocol の仕様では、切り替え (disambiguate) のもとでも、修飾のない Enter は `\r` のまま送られ、Shift+Enter は `CSI 13;2 u` で送られる。kitty の実装 (`key_encoding.c`) も、修飾がないときだけ Enter を `\r` で送る。この前提は端末の実装が守るもので、REPL のコードは検査しない。
- **P5.**REPL が reedline から受け取るのは `Signal::Success`、`Signal::CtrlC`、`Signal::CtrlD` だけで、キーの符号化に直接依存する処理を持たない。
- **P6.**切り替えのもとで符号化が変わるのは、修飾キー付きのキーのうち、切り替えのない端末では別のキーと同じバイトを送っていたものである。行の編集でふつうに押すキーのうち、既定の割り当てに当たらなくなるのは Shift+Backspace (切り替えのない端末では `0x7f`、つまり Backspace) で、`LineReader::new` が Backspace に割り当てる。kitty の実装の `key_encoding.c` で、修飾キーがあるときに Backspace が `CSI 127;<修飾> u` になることを確かめた。

## 論証

1. protocol を実装した端末では、P2 から切り替えが有効になる。入力を読む間、P3 から端末は切り替わっている。P4 から、Shift+Enter は `CSI 13;2 u` として届き、crossterm はこれを Shift の付いた `KeyCode::Enter` に読む。P1 から、これは改行の挿入になる。修飾のない Enter は `\r` として届き、P1 から入力の確定になる。
2. protocol を実装していない端末は、P2 の問い合わせに protocol の応答を返さないので、切り替えは有効にならず、reedline は何も頼まない。キーはこの変更の前と同じに届き、P1 の割り当ても同じなので、扱いは変わらない。
3. 式の評価は `read_line` が値を返した後に始まる。P3 から、そのときには切り替えは戻っているので、Ctrl+C は `0x03` として届き、端末がプログラムに SIGINT を送る。REPL の終わり方は、`:quit` と Ctrl+D (`read_line` が返った後)、エラー (P3 の `Drop`、または unwind) のどれでも、切り替えが戻った後である。
4. P5 から、切り替えのもとでキーの符号化が変わっても、REPL の処理は reedline の返す値しか見ないので、影響は reedline のキーの割り当てに閉じる。P6 から、その割り当てで意味が変わるキーのうち、行の編集でふつうに押すもの (Shift+Backspace) は、切り替えのない端末と同じ意味に割り当ててある。

## 範囲の外

- **シグナルで殺された場合。**プロンプトで待つ REPL が SIGTERM などで殺されると、P3 のどの経路も通らず、端末は切り替わったままになる。シェルの Ctrl+C が `^[[99;5u` として届き、`reset` を打つまで戻らない。起きるのは外から `kill` した場合にほぼ限られるので、シグナルを受けて戻す処理は入れていない。
- **DA1 に答えない端末。**protocol の問い合わせに答え、DA1 に答えない端末では、P2 の問い合わせが DA1 の応答を待ち続け、起動が止まる。そういう端末は確認できていない。
- **ほかに意味が変わるキー。**切り替えのもとでは、Ctrl+Enter (`CSI 13;5 u`) と Ctrl+M (`CSI 109;5 u`) はどの割り当てにも当たらず何もしない。切り替えのない端末では、どちらも `\r` として届き、入力を確定する。Ctrl+Backspace は、切り替えのない端末では `0x08` (Ctrl+H、1 文字を消す) として届き、切り替えのもとでは既定の割り当てどおり 1 語を消す。
