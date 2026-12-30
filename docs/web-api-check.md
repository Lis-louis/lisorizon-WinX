# Web の API を Windows で確かめる手順

`POST /api/v1/web/search`・`/api/v1/web/fetch` と「lis Office を閉じない」は、Mac で中核の試験と engine の型の確認だけを通した（2026-12-28）。**`app` のビルドと Windows での動作は未確認**。

1. `source scripts/env.sh` のあと `cargo test -p lisorizon-core` と、いつものビルド
2. 設定で Web を切ったまま:
   `curl -s -i http://127.0.0.1:8081/api/v1/web/search -H "Content-Type: application/json" -d "{\"query\":\"test\"}"` → 403 と `web_disabled`
3. 設定で Web をオンにして同じ命令 → 200 と `results`
4. `/api/v1/web/fetch` に `{"url":"https://www.stat.go.jp/"}` → 日本語が文字化けせずに返る。`{"url":"http://127.0.0.1:8081/"}` → 400
5. lis Office を開いて後ろに30分以上置き、大きいモデルを読み込む → lis Office が閉じられない
