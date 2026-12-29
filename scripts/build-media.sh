#!/usr/bin/env bash
# 画像・動画を作る補助プログラム（C:/lzw-media/build/lisorizon-media.exe）を組み立てる。
# stable-diffusion.cpp は版を固定して取る（Mac 版と同じ版）
set -euo pipefail
cd "$(dirname "$0")/.."
source scripts/env.sh
TAG=master-1352-400a530
COMMIT=400a53052b71177602590abfb33f8a39829d7d0a
S=$LZW_ROOT/lzw-media/sdcpp
[ -d "$S" ] || git -c advice.detachedHead=false clone -q --depth 1 --branch $TAG --recurse-submodules --shallow-submodules https://github.com/leejet/stable-diffusion.cpp "$S"
[ "$(git -C "$S" rev-parse HEAD)" = "$COMMIT" ] || { echo "error: $S is not at $COMMIT"; exit 1; }
cmake -S media -B "$LZW_ROOT/lzw-media/build" -G Ninja -DCMAKE_BUILD_TYPE=Release -DSDCPP_DIR="$S" -DSD_VULKAN=ON \
  -DSD_WEBP=OFF -DSD_WEBM=OFF -DBUILD_SHARED_LIBS=OFF -DGGML_NATIVE=OFF
cmake --build "$LZW_ROOT/lzw-media/build" --target lisorizon-media
