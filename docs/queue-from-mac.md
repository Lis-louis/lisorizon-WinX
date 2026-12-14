# キュー（Mac で書いたもの・Windows で確かめること）

2026-12-12、lisorizon-MLX（Mac 版）と同じキューを入れた（MLX は 83c7aec）。ほかのアプリの頼みは 503 で断らず、順番が来るまで待つ（最大 30 分）。

## 変えたこと

- `crates/core/src/scheduling.rs`：`queue` モジュール（待つか進むかの判断 `step`・`blocked`、ストリームの知らせ `keep_alive`）と試験 `queue_waits_instead_of_refusing`
- `crates/core/src/error.rs`：`QUEUE_TIMEOUT`（`queue_timeout`）
- `crates/engine/src/pool.rs`
  - `load` は、使い中・使ったばかり・空きメモリ不足・保護中のとき、待って見直す
  - 待つ間は読み込みの順番（`loads`）を手放す。アプリの画面からの読み込みは High で先に通す
  - ほかのアプリのモデルは `Policy.app_keep_seconds`（「使っていないモデルを降ろす」の時間）だけ使われなくなるまで降ろさない。同じ鍵のアプリが最後に使ったモデルは待たずに入れ替える（`Slot.owner`）
  - `queued()`・`queue_position()` で待っている頼みを見せる
- `crates/engine/src/server.rs`
  - 保護で止まっている間も待つ（`wait_while_paused`）
  - `stream: true` は、3 秒で借りられなければ先にストリームを始め、10 秒ごとに `: lisorizon queue …` のコメント行を流す。最初の言葉が出るまで流し続ける
  - `/api/v1/status` に `queue`
- `app/src/state.rs`：`app_keep_seconds` を設定から渡す。画面からの読み込みは `from_app: false`（待たずにすぐ。Mac 版と同じ）
- `crates/engine/src/local.rs`：`lease` の引数（owner）

## Mac で確かめたこと

- `cargo test -p lisorizon-core --lib`：77 通過。落ちた 1 件（`tools::files::tests::stays_inside_the_folder`）は Windows のパスを使う試験で、Mac では前から落ちる
- `engine.rs`・`template.rs`（llama.cpp）を同じ形の空の部品に差し替えた写しで、`cargo check -p lisorizon-engine --tests`：エラー・警告なし
- `app`（Tauri）と `cli` は Mac では組み立てていない

## Windows で確かめること

1. `cargo build`（app も）と `cargo test`
2. 2 つのアプリから別のモデルを頼み、あとの頼みが 503 にならずに待ち、前のモデルが「使っていないモデルを降ろす」の時間で降りたあとに答えること
3. 待っている間、`curl -N` のストリームに `: lisorizon queue reason=model_recently_used …` が 10 秒ごとに届くこと。`/api/v1/status` の `queue` に出ること
4. 待っている途中で接続を切ると、列から消えること

---

# 初めからオン・理由の記録（2026-12-14 に追加。MLX 0.8.4 と同じ）

## 変えたこと

- `general.openAtLogin`・`cli.install`：どちらも初期値はオン（前の版の設定でも、項目が無ければオン）。切れば切ったまま
  - 自動で登録するのは、インストーラーで入れたアプリ（隣に `uninstall.exe` がある）だけ。`LISORIZON_HOME` のときは何もしない
  - 画面のスイッチは設定（`config.json`）を変え、`config_changed` がレジストリに写す。`set_open_at_login` は無くした
- `app/src/cli_install.rs`：利用者の PATH が**読めないときは何も書かない**（前は空とみなして書くので、PATH を消すおそれがあった）
- `crates/core/src/model_log.rs`：`logs\models.log` に、読み込み・待ち・降ろしの理由を残す
- `crates/core/src/scheduling.rs` の `PressureMargin`：メモリのために降ろしたあと 30 分は、同じ大きさ以上のモデルに 2 GB 広い空きを求める（ほかのアプリの頼みだけ）
- `/api/v1/status`：`queue` に `need_gb`・`free_gb`、ほかに `last_unload`・`cooldown_s`

## Mac で確かめたこと

- `cargo test -p lisorizon-core --lib`：81 通過。落ちた 1 件は前と同じ（Windows のパスを使う試験）
- llama.cpp と C の部品を空に差し替えた写しで、`cargo check --target x86_64-pc-windows-msvc`：engine・app・cli ともエラーなし（型だけ。動かしてはいない）

## Windows で確かめること（リリースの前に必ず）

1. `cargo test` と、インストーラーの組み立て
2. 前の版から入れ替えて開くと、`HKCU\...\Run` に `lisorizon-winX` が入り、利用者の PATH の**元の中身が残ったまま** `bin` が 1 つだけ足されること
3. 設定で「サインインしたら…」を切る・CLI を「外す」→ 開き直しても、入れ直されないこと
4. サインインし直すと、窓なしで API（8081）が答えること
5. 大きいモデルを頼んで空きを足りなくし、`/api/v1/status` の `queue` に `memory` と `need_gb`・`free_gb` が出て、`models.log` に `wait`・`load`・`unload` が残ること

---

# 置きっぱなしのアプリから順に閉じる（2026-12-14 に追加。MLX と同じ）

- 自動で閉じる順を、メモリの多い順から**長く使っていない順**に変えた（0.2 GB より小さいものは最後）
- 裏で働いているアプリ（音を出している・1 秒のあいだに CPU を 1 つの 20% 以上使う。手伝いのプログラムも見る）は、自動では閉じない
- `crates/procs`：`cpu_seconds`（GetProcessTimes）・`playing_pids`（音のセッション）。**Windows で動かして確かめていない**
- Mac 版にある「ブラウザの長く見ていないタブを閉じる」は入れていない（Mac の AppleScript にあたる、外からタブを閉じる仕組みが Windows の Chrome に無い。やるなら拡張機能を作る）

## Windows で確かめること

1. 音楽を流したまま 30 分（設定の分数）前に出さず、メモリを空けても閉じられないこと。音を止めると候補になること
2. 長い書き出しをしているアプリが閉じられないこと
