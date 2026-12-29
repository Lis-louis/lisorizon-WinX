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
CARGO_TARGET_DIR="$LZW_ROOT/lzw-cli" RUSTFLAGS="-C target-feature=+crt-static" cargo build --release -p lisorizon
cp "$LZW_ROOT/lzw-cli/release/lisorizon.exe" "$stage/bin/"

# アプリが使う Visual C++ のランタイムと OpenMP（llama.cpp）を、アプリの隣に置く
redist="$(cygpath -u "${VCToolsRedistDir:?Visual Studio の環境が読めません}")/x64"
cp "$redist"/Microsoft.VC*.CRT/{msvcp140.dll,vcruntime140.dll,vcruntime140_1.dll} "$stage/"
cp "$redist"/Microsoft.VC*.OpenMP/vcomp140.dll "$stage/"

# Vulkan の読み込み役（Khronos の Vulkan Loader）。アプリは起動に vulkan-1.dll が要るが、
# Vulkan に対応していない GPU ドライバーの PC には入っていない（入っていないと起動できない）。
# 隣に置けば必ず起動でき、Vulkan が使えなければ CPU で動く
cp /c/Windows/System32/vulkan-1.dll "$stage/"

# 画像・動画を作る補助プログラム。アプリの隣に置き、同じ vulkan-1.dll とランタイムを使う
bash scripts/build-media.sh
cp "$LZW_ROOT/lzw-media/build/lisorizon-media.exe" "$stage/"

# 会話の学習の補助プログラム
bash scripts/build-train.sh
cp "$LZW_ROOT/lzw-train/build/lisorizon-train.exe" "$stage/"

SDCPP_DIR="$LZW_ROOT/lzw-media/sdcpp" FABRIC_DIR="$LZW_ROOT/lzw-train/fabric" python scripts/licenses.py

cd app
npx --yes @tauri-apps/cli@2 build --config tauri.bundle.json
ls -la "$(cygpath -u "$CARGO_TARGET_DIR")/release/bundle/nsis/"
