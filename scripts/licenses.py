"""THIRD_PARTY_LICENSES.txt を作る：アプリに入る Rust の部品と llama.cpp のライセンス文を集める。

使い方：python scripts/licenses.py
"""

import json
import os
import subprocess
import sys

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
NAMES = ("LICENSE", "LICENSE-MIT", "LICENSE-APACHE", "LICENSE.md", "LICENSE.txt", "COPYING", "LICENSE-BSD", "LICENSE-ZLIB", "UNLICENSE", "NOTICE")


# scripts/build-media.sh が取ってくる場所
MEDIA = os.environ.get("SDCPP_DIR", "C:/lzw-media/sdcpp")


def media_licenses():
    """画像・動画を作る補助プログラムに入る、stable-diffusion.cpp とその部品のライセンス文"""
    if not os.path.isdir(MEDIA):
        sys.exit(f"{MEDIA} がありません。先に scripts/build-media.sh を動かしてください")
    out = []
    skip = {".git", "examples", "tests", "libwebp", "libwebm", "opus", "frontend"}  # 組み込まない部品
    for folder, _, names in sorted(os.walk(MEDIA)):
        if skip & set(os.path.relpath(folder, MEDIA).split(os.sep)):
            continue
        for n in sorted(names):
            if n.upper().startswith(("LICENSE", "COPYING")) and not n.lower().endswith((".cmake", ".py")):
                p = os.path.join(folder, n)
                where = os.path.relpath(p, MEDIA).replace(os.sep, "/")
                out += ["", "", f"stable-diffusion.cpp/{where}", "-" * 72, open(p, encoding="utf-8", errors="replace").read().strip()]
    # ライセンス文がソースの中だけにある部品
    text = open(os.path.join(MEDIA, "thirdparty", "miniz.h"), encoding="utf-8", errors="replace").read()
    at, end = text.rindex("Copyright 2013-2014 RAD"), "THE SOFTWARE."
    out += ["", "", "stable-diffusion.cpp/thirdparty/miniz.h", "-" * 72, text[at:text.index(end, at) + len(end)].strip()]
    out += ["", "", "stable-diffusion.cpp/thirdparty/json.hpp — MIT License", "-" * 72, "Copyright (c) 2013-2022 Niels Lohmann <https://nlohmann.me>"]
    return out


# scripts/build-train.sh が取ってくる場所
TRAIN = os.environ.get("FABRIC_DIR", "C:/lzw-train/fabric")


def train_licenses():
    """会話の学習の補助プログラムに入る、qvac-fabric（llama.cpp の派生版）とその部品のライセンス文"""
    if not os.path.isdir(TRAIN):
        sys.exit(f"{TRAIN} がありません。先に scripts/build-train.sh を動かしてください")
    out = []
    for top in (".", "licenses", "vendor"):
        for folder, below, names in sorted(os.walk(os.path.join(TRAIN, top))):
            if top == ".":
                below.clear()
            for n in sorted(names):
                if n.upper().startswith(("LICENSE", "COPYING")) and not n.lower().endswith((".cmake", ".py")):
                    p = os.path.join(folder, n)
                    where = os.path.relpath(p, TRAIN).replace(os.sep, "/")
                    out += ["", "", f"qvac-fabric/{where}", "-" * 72, open(p, encoding="utf-8", errors="replace").read().strip()]
    return out


def main():
    meta = json.loads(subprocess.check_output(
        ["cargo", "metadata", "--format-version", "1", "--filter-platform", "x86_64-pc-windows-msvc"], cwd=ROOT))
    ours = set(meta["workspace_members"])
    # アプリと CLI が実際に使う部品だけ（開発用の部品は除く）
    nodes = {n["id"]: n for n in meta["resolve"]["nodes"]}
    keep, todo = set(), [m for m in ours]
    while todo:
        i = todo.pop()
        if i in keep:
            continue
        keep.add(i)
        for d in nodes[i]["deps"]:
            if any(k["kind"] in (None, "normal", "build") for k in d["dep_kinds"]):
                todo.append(d["pkg"])
    pkgs = sorted((p for p in meta["packages"] if p["id"] in keep and p["id"] not in ours), key=lambda p: (p["name"], p["version"]))

    out = [
        "lisorizon-winX が使っている部品のライセンス / Third-party licenses",
        "=" * 72,
        "",
        "このアプリには、次の部品が入っています。それぞれの条件に従って使っています。",
        "This app includes the following components, used under their licenses.",
        "",
    ]
    for p in pkgs:
        out.append(f"- {p['name']} {p['version']}  ({p.get('license') or 'see below'})")
    out += ["", "", "llama.cpp / ggml (MIT License)", "-" * 72]
    llama = find_llama_license(meta)
    out.append(llama or "Copyright (c) 2023-2024 The ggml authors\n\nMIT License (see https://github.com/ggml-org/llama.cpp/blob/master/LICENSE)")
    out += ["", "", "Vulkan Loader (vulkan-1.dll) — Apache License 2.0", "-" * 72]
    out += [
        "Copyright (c) 2014-2026 The Khronos Group Inc.",
        "Copyright (c) 2014-2026 Valve Corporation",
        "Copyright (c) 2014-2026 LunarG, Inc.",
        "",
        'Licensed under the Apache License, Version 2.0 (the "License"); you may not use this file except in compliance with the License.',
        "You may obtain a copy of the License at http://www.apache.org/licenses/LICENSE-2.0",
        "(the full text is also included below, with the other components that use it).",
        "",
        'Unless required by applicable law or agreed to in writing, software distributed under the License is distributed on an "AS IS" BASIS,',
        "WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied. See the License for the specific language governing permissions and limitations under the License.",
        "Source: https://github.com/KhronosGroup/Vulkan-Loader",
    ]
    out += media_licenses() + train_licenses()
    seen = set()
    for p in pkgs:
        d = os.path.dirname(p["manifest_path"])
        for n in NAMES:
            f = os.path.join(d, n)
            if os.path.isfile(f):
                text = open(f, encoding="utf-8", errors="replace").read().strip()
                key = (n, hash(text))
                head = f"{p['name']} {p['version']} — {n}"
                out += ["", "", head, "-" * 72]
                out.append("(same text as above: " + seen_names[key] + ")" if key in seen else text)
                if key not in seen:
                    seen.add(key)
                    seen_names[key] = head
    open(os.path.join(ROOT, "THIRD_PARTY_LICENSES.txt"), "w", encoding="utf-8", newline="\n").write("\n".join(out) + "\n")
    print(f"{len(pkgs)} packages")


seen_names = {}


def find_llama_license(meta):
    for p in meta["packages"]:
        if p["name"] == "llama-cpp-sys-2":
            d = os.path.dirname(p["manifest_path"])
            for sub in ("llama.cpp/LICENSE", "LICENSE"):
                f = os.path.join(d, sub)
                if os.path.isfile(f):
                    return open(f, encoding="utf-8", errors="replace").read().strip()
    return None


if __name__ == "__main__":
    sys.exit(main())
