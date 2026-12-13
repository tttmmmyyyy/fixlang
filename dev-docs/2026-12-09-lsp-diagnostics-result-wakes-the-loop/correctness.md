# 診断の結果で language server の main loop を起こすことと、`shutdown` の後の振る舞いの正しさ

この文書は、コミット 5fc9d8e2b (ブランチ `completion-incomplete-before-diagnostics`) のコードについて書いた。以後のコードの変更には合わせない。

## 仕組み

language server (`launch_language_server`、`src/commands/lsp/server.rs`) は 3 つのスレッドで動く。

- **stdin を読むスレッド** (`Inbox::spawn_stdin_reader`): クライアントのメッセージを 1 つずつ読み、channel へ送る。stdin が閉じると、送り手 `SendsStdinClosedOnDrop` が drop され、その `Drop` が `Arrival::StdinClosed` を送る。スレッドが panic で終わった場合も同じ。
- **診断のスレッド** (`diagnostics_thread`): 保存や編集のたびにプロジェクトを elaborate する。1 回の実行を pass と呼ぶ。pass ごとにクライアントへ progress の begin と end を送り、その間に `publishDiagnostics` を送る。elaborate が program を作ったときは、`run_diagnostics_and_publish` が `DiagnosticsResultSender::send` で結果 (`DiagnosticsResult`) を同じ channel へ送る。送るのは progress の end より前である。
- **main loop**: `Inbox::next` で次の 1 件を受け取り、処理する。

channel に入るものは `Arrival` で、次の 3 種類である。

```rust
enum Arrival {
    Message(JSONRPCMessage),          // クライアントのメッセージ
    StdinClosed,                      // stdin が閉じた
    Diagnostics(DiagnosticsResult),   // pass の結果
}
```

`Inbox::next` は、待たずに取れる `Arrival` をすべて取り込んでから、次の順で 1 件を返す。

1. 取り込んだ結果のうち最新のもの (`Incoming::Diagnostics`)。それより古く、まだ渡していない結果は捨てる。
2. キューの先頭のメッセージ。cancel された request は `Incoming::Cancelled` に置き換わっている。
3. stdin が閉じていれば `None`。
4. どれも無ければ channel を待つ。

`Inbox` は自分の channel の送り手を 1 つ持つので、channel が切断されることはない。stdin の終わりは `Arrival::StdinClosed` で知る。

main loop は `Incoming::Diagnostics` を受け取ると、`last_diag` を新しい結果にし、クライアントに `workspace/semanticTokens/refresh` を送り、`pending_requests` に積んだ request (program が無い間に来た `textDocument/documentSymbol` と `workspace/symbol`) にすべて答える。

client が `shutdown` を送ると、`handle_shutdown` が診断のスレッドに `Stop` を送り、`pending_requests` に積んだ request すべてに `RequestFailed` で答え、それから `shutdown` に答える。main loop はそのあと `answer_until_exit` に `Inbox` を渡して抜ける。`answer_until_exit` は、`exit` が届くか stdin が閉じるまで、次のように扱う。

- `exit`: 戻る。`launch_language_server` も戻り、process が終わる。
- それ以外の request: `InvalidRequest` で答える。queue にある間に client が cancel したもの (`Incoming::Cancelled`) は `RequestCancelled` で答える。
- notification、`Incoming::LateCancellation`、pass の結果: 捨てる。

`textDocument/completion` は、`last_diag` が無くても答える (`handle_completion`、`src/commands/lsp/completion/mod.rs`)。ドットの後なら、編集中のバッファを自分で elaborate して候補を作る。それ以外の文脈で program が無いとき、または `import` 文の中で program が無いときは、`reply_empty_and_incomplete` が空のリストに `isIncomplete: true` を付けて返す。この印を受けたクライアントは、利用者が文字を打つたびに completion を要求し直す。

## 性質

1. クライアントがある pass の progress の end を受け取った後に送った request は、その pass が作った program、またはそれより新しい program を `last_diag` に持つ状態で処理される。pass が program を作らなかったときは、この性質は何も言わない。
2. `pending_requests` に積まれた request は、program を作る pass が終わった時点で、クライアントからの次のメッセージを待たずに答えられる。
3. params の読める `textDocument/completion` には必ず答える。program が無いために候補を出せないときの答えは、`isIncomplete: true` の空のリストである。
4. `shutdown` が届いた時点で `pending_requests` にある request は、`shutdown` への答えより前に、`RequestFailed` でちょうど 1 回答えられる。
5. main thread は、`shutdown` に答えた後、client へ request を送らない。`exit` 以外の request には、`InvalidRequest` か `RequestCancelled` でちょうど 1 回答える。

## 前提

- **P1.** pass の結果は、その pass の progress の end より前に channel へ送られる。`run_diagnostics_pass` が `run_diagnostics_and_publish` を呼び終えてから `send_work_done_progress_end` を呼ぶ、という文の順序で守られる。この順序はテストの `LspClient::wait_for_one_more_pass` も当てにしており、`run_diagnostics_and_publish` の `res_send.send(res)` の前のコメントがそれを述べる。
- **P2.** クライアントは、progress の end を受け取ってから request を送る。性質 1 はこの順序で送られた request についてだけ述べる。
- **P3.** `std::sync::mpsc` の channel は、別々のスレッドの送信を、happens-before と矛盾しない 1 つの順序で受信側へ渡す。P1 と P2 から、結果の送信は request の送信より happens-before で前にある (診断のスレッドの送信 -> progress の end の書き出し -> クライアントの受信と送信 -> stdin を読むスレッドの読み出しと送信)。
- **P4.** `Inbox::next` は、取り込んだ結果をキューのメッセージより先に返す。コードの分岐の順序で守られる。
- **P5.** `last_diag` が `None` から `Some` に変わるのは、`Incoming::Diagnostics` の腕だけである。`last_diag` に代入するのはこの腕だけ、という形で守られる。
- **P6.** `pending_requests` に request を積むのは、`last_diag` が `None` のときだけである。`textDocument/documentSymbol` と `workspace/symbol` の分岐が、`last_diag` を見て、`Some` ならその場で答え、`None` なら積む。
- **P7.** stdin を読むスレッドは、どう終わっても `Arrival::StdinClosed` を送る。`SendsStdinClosedOnDrop` の `Drop` が送るので、return でも panic による unwind でも送られる。
- **P8.** main thread で client へ request を送るのは、main loop の `Incoming::Diagnostics` の腕 (`workspace/semanticTokens/refresh`) だけである。`answer_until_exit` は request を送らない。もう 1 つの送り手 `send_work_done_progress_create` は、診断のスレッドの `run_diagnostics_pass` からだけ呼ばれる。 `send_request` の呼び出し元の並びで守られ、型では強制されない。`answer_until_exit` に request を送る処理を足すと、この前提が崩れる。
- **P9.** `Inbox::next` は、queue の request を 1 回だけ渡す。cancel された request は、`Incoming::Cancelled` に置き換えて 1 回だけ渡す。

## 段

**性質 1.** pass が program を作ったとする。P1 と P2 と P3 から、channel はその結果を request より先に受信側へ渡す。main loop が `Inbox::next` で request を受け取るとき、`take_arrived` は request と同時かそれより前に結果を取り込んでいる。P4 から、`next` は request より先に結果を返す。その結果か、より新しい結果が `Incoming::Diagnostics` として処理され、`last_diag` に入る。そのあとで request が処理される。

**性質 2.** P6 から、request が積まれるとき `last_diag` は `None` である。P5 から、それが `Some` になるのは `Incoming::Diagnostics` の腕で、その腕は同じ処理の中で `pending_requests` をすべて答える。pass の結果が channel に入れば、main loop は `recv` から起きてこの腕に入る。そのためにクライアントのメッセージは要らない。積まれた request が cancel されたときは、`Incoming::LateCancellation` の腕が `pending_requests` から取り除き、`RequestCancelled` で答える。

**性質 3.** `handle_completion` は、`import` 文の文脈で `last_diag` が無ければ `reply_empty_and_incomplete` を呼んで戻る。それ以外の文脈では、ドットの後の elaborate の結果か `last_diag` の program のどちらかを使い、どちらも無ければ `reply_empty_and_incomplete` を呼んで戻る。program があれば候補を集めて答える。どの道でも応答を 1 つ送る。クライアントは `isIncomplete: true` の答えを受けると次の打鍵で要求し直し、program を作る pass が終わった後の要求は、性質 1 によってその program から答えられる。

**性質 4.** P6 から、`pending_requests` に積むのは main loop の分岐だけである。`shutdown` の分岐では、`handle_shutdown` が `pending_requests` を空にしながら各 request に `RequestFailed` で答え、そのあとで `shutdown` に答える。main loop はそのまま `answer_until_exit` へ移って抜けるので、以後 `pending_requests` に積まれることはなく、積まれていた request に 2 度目の答えが送られることもない。

**性質 5.** `shutdown` に答えた後、main thread は `answer_until_exit` の中にいて、main loop の分岐には戻らない。P8 から、そこで request を送る経路は無い。P9 から、各 request は `Incoming::Message` か `Incoming::Cancelled` として 1 回だけ渡り、`answer_until_exit` はそれぞれに 1 回答える。

**main loop が終わること.** P7 から、stdin が閉じれば `Arrival::StdinClosed` が届き、キューが空になった時点で `next` が `None` を返して loop が終わる。`answer_until_exit` も同じく `None` で戻り、`exit` が届けばそこで戻る。

## 変更の外にある反例

- **#565**: 文字列の id や u32 に収まらない id を持つ request は、`JSONRPCMessage` として読めずに捨てられ、答えが返らない。性質 5 の「ちょうど 1 回答える」は、`JSONRPCMessage` として読める request についてだけ成り立つ。
- **id を付けた `exit`**: `exit` は notification だが、client が id を付けて送り、さらに `$/cancelRequest` でその id を cancel すると、`Inbox` はそれを `Incoming::Cancelled` に置き換える。server は `exit` を受け取らず、終わらない。client のプロトコル違反なので、issue にはしていない。
- **診断のスレッドの送信**: 性質 5 は main thread についてだけ述べる。`shutdown` の時点で走っていた pass は、`shutdown` への答えの後にも `$/progress` と `publishDiagnostics` を送る。`Stop` が届く直前に debounce の待ちが切れると、診断のスレッドが pass を始め、`window/workDoneProgress/create` を `shutdown` への答えの後に送ることがある。
- **#299**: program が無い間に来た `completionItem/resolve`、`textDocument/hover`、`textDocument/definition`、`textDocument/references`、`textDocument/rename`、`textDocument/prepareRename`、`textDocument/prepareCallHierarchy`、`callHierarchy/incomingCalls`、`callHierarchy/outgoingCalls` は、答えないまま捨てられる。性質 2 は `pending_requests` に積まれる 2 種類の request についてだけ成り立つ。
