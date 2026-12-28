# 画像・動画をつくる（Mac で書いたもの・Windows で確かめること）

2026-12-28、lisorizon-MLX（Mac 版）と同じ画像・動画の機能を入れた。**Windows では、まだ一度も組み立てていない・動かしていない。**

## 作り

- `media/`：補助プログラム `lisorizon-media`（stable-diffusion.cpp を使う。Mac 版と同じソース）。1 回の仕事ごとに起動し、標準入力の JSON で仕事を受け、1 ステップごとに `wait` で待つ
- `crates/core/src/media.rs`：頼みの読み取り、モデルの表（版と SHA-256 を固定）、動画の仕事の一覧
- `crates/engine/src/media.rs`：補助プログラムを動かす・見張る、部品のダウンロード、MP4（Media Foundation）
- `crates/engine/src/pool.rs` の `lease_media`：会話のモデルを降ろして場所を空け、終わるまで生成と読み込みを待たせる
- `crates/engine/src/server.rs`：`/v1/images/generations`・`/v1/videos`
- `app/src/state/create.rs`・`app/ui/create.js`：画面「画像・動画をつくる」と、会話の道具 `generate_image`・`generate_video`
- `scripts/build-media.sh`：補助プログラムの組み立て（Vulkan）。`scripts/package.sh` から呼ぶ

## Windows で確かめること（リリースの前に必ず、本物の GPU のある PC で）

1. `cargo build`（app も）と `cargo test --workspace`、`bash scripts/package.sh`。`THIRD_PARTY_LICENSES.txt` に stable-diffusion.cpp が入ること
2. 画面でモデルを 2 つともダウンロードし、途中で止めて続きから取れること
3. 画像（1024²・4 枚・元の画像あり）と動画（832x480・2 秒、1280x704・5 秒）を作り、**時間・PC のメモリ・GPU のメモリ**を測ること。`crates/core/src/media.rs` の `memory_gb`（いまは Mac で測った値）と、`app/ui/create.js` の時間の目安・README を直す
4. MP4 が「映画 & テレビ」とブラウザで再生でき、色がおかしくないこと。GPU なしの PC・N 版（Media Feature Pack なし）では、分かる言葉で失敗すること
5. 作っている途中の「中止」・アプリの終了で、`lisorizon-media.exe` が残らないこと。終わったあとメモリが戻ること
6. 温度の保護で止まったとき、ステップの間で待ち、下がると続くこと
7. 会話 → 画像 → 会話で、モデルが入れ替わって続けられること。会話の中で頼んだ画像・動画が見えること
8. API：別の鍵から動画が見えない（404）こと、作っている途中の `DELETE` で止まること
9. 利用者の名前が日本語の PC で動くこと（補助プログラムは `utf8.manifest` で UTF-8 にしている）

---

# 資料から答える・埋め込み（2026-12-28 に追加。これも Windows では動かしていない）

- `crates/core/src/library.rs`：文を区切る・索引・検索・道具 `search_library`
- `crates/engine/src/embedder.rs`：埋め込みのモデル（会話のモデルとは別に 1 つだけ持つ。計算の順番は同じ列）
- `crates/engine/src/server.rs`：`POST /v1/embeddings`、`app/src/state/library.rs`、設定の「資料」

## Windows で確かめること

1. `Qwen/Qwen3-Embedding-0.6B-GGUF:Q8_0` を設定の「資料」からダウンロードでき、会話のモデルの一覧に出ないこと
2. PDF・docx・日本語の文書のフォルダを足し、会話でたずねると、ファイルの名前つきで正しく答えること
3. 会話のモデルと並べて読み込んでもメモリが足りること。使わないまま時間がたつと降りること
4. `POST /v1/embeddings`：似た文どうしの内積が、違う文より大きいこと。`dimensions`・`base64` も
