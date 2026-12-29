#!/usr/bin/env bash
# 会話の学習の補助プログラム（C:/lzw-train/build/lisorizon-train.exe）を組み立てる。
# LoRA の学習ができる llama.cpp の派生版（qvac-fabric、MIT）を、版を固定して取る。
# llama.cpp 本体で学習できるようになったら（PR #31258）、そちらに乗り換える
set -euo pipefail
cd "$(dirname "$0")/.."
source scripts/env.sh
TAG=b9257
COMMIT=6b83d2277393ac288dedeaabbef0d143a05cffbf
S=$LZW_ROOT/lzw-train/fabric
[ -d "$S" ] || git -c advice.detachedHead=false clone -q --depth 1 --branch $TAG https://github.com/tetherto/qvac-fabric "$S"
[ "$(git -C "$S" rev-parse HEAD)" = "$COMMIT" ] || { echo "error: $S is not at $COMMIT"; exit 1; }
cmake -S train -B "$LZW_ROOT/lzw-train/build" -G Ninja -DCMAKE_BUILD_TYPE=Release -DFABRIC_DIR="$S" -DGGML_VULKAN=ON \
  -DBUILD_SHARED_LIBS=OFF -DGGML_NATIVE=OFF
cmake --build "$LZW_ROOT/lzw-train/build" --target lisorizon-train
