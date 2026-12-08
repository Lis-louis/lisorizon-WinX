# 開発用：ビルドに要る道具の場所（Git Bash から `source scripts/env.sh` する）
_here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
# Visual Studio の C++ の環境（cl・link・ninja）を取り込む
if [ -z "${VCINSTALLDIR:-}" ]; then
  while IFS='=' read -r k v; do
    case "$k" in
      Path|PATH) export PATH="$(cygpath -u -p "$v"):$PATH" ;;
      INCLUDE|LIB|LIBPATH|VCINSTALLDIR|VCToolsInstallDir|WindowsSdkDir|WindowsSDKVersion|UCRTVersion|UniversalCRTSdkDir|VSINSTALLDIR|VisualStudioVersion|VCToolsVersion|VCToolsRedistDir|WindowsSdkBinPath|WindowsSdkVerBinPath|WindowsLibPath|ExtensionSdkDir) export "$k=$v" ;;
    esac
  done < <(powershell.exe -NoProfile -ExecutionPolicy Bypass -File "$(cygpath -w "$_here/vcvars-env.ps1")" | tr -d '\r')
fi
_cmake="$(ls -d "$(cygpath -u "$LOCALAPPDATA")"/Microsoft/WinGet/Packages/Kitware.CMake_*/cmake-*/bin 2>/dev/null | head -1)"
export PATH="$HOME/.cargo/bin:$_cmake:/c/Program Files/LLVM/bin:$PATH"
export VULKAN_SDK="$(ls -d /c/VulkanSDK/* | sort | tail -1 | sed 's#^/c/#C:/#')"
export LIBCLANG_PATH="C:/Program Files/LLVM/bin"
# Visual Studio のプロジェクト形式は道すじが 260 文字を超えて失敗するので、Ninja でビルドする
export CMAKE_GENERATOR="Ninja"
export CARGO_TARGET_DIR="C:/lzw"
