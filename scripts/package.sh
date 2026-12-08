#!/usr/bin/env bash
# 配る形（インストーラー）を作る：Git Bash で `bash scripts/package.sh`
# できたものは C:/lzw/release/bundle/nsis/ に置かれる
set -euo pipefail
cd "$(dirname "$0")/.."
source scripts/env.sh

stage="app/bundle"
rm -rf "$stage"
mkdir -p "$stage/bin"

# CLI：C のランタイムを中に入れて、それだけで動くようにする（別のフォルダでビルドしてアプリの部品を作り直さない）
CARGO_TARGET_DIR="C:/lzw-cli" RUSTFLAGS="-C target-feature=+crt-static" cargo build --release -p lisorizon
cp "C:/lzw-cli/release/lisorizon.exe" "$stage/bin/"

# アプリが使う Visual C++ のランタイムと OpenMP（llama.cpp）を、アプリの隣に置く
redist="$(cygpath -u "${VCToolsRedistDir:?Visual Studio の環境が読めません}")/x64"
cp "$redist"/Microsoft.VC143.CRT/{msvcp140.dll,vcruntime140.dll,vcruntime140_1.dll} "$stage/"
cp "$redist"/Microsoft.VC143.OpenMP/vcomp140.dll "$stage/"

python scripts/licenses.py

cd app
npx --yes @tauri-apps/cli@2 build --config tauri.bundle.json
ls -la "$(cygpath -u "$CARGO_TARGET_DIR")/release/bundle/nsis/"
