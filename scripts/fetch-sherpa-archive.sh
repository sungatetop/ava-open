#!/usr/bin/env bash
# 预下载 sherpa-onnx 预编译静态库归档（供 SHERPA_ONNX_ARCHIVE_DIR 使用）。
#
# 背景：sherpa-onnx-sys 的 build.rs 会在编译期从 GitHub releases 下载 ~117MB
# 归档，但下载偶发截断时解压不报错、产出的库目录缺文件，直到链接阶段才报
# "could not find native static library"，且重跑仍可能复现。本脚本先落盘
# 归档（多次重试 + tar 完整性校验，截断/损坏即重下），再经 SHERPA_ONNX_ARCHIVE_DIR
# 交给 build.rs 本地解压，保证 CI 稳定。
#
# 用法: fetch-sherpa-archive.sh <version> <dest-dir>
# 归档名按运行平台推导，与 sherpa-onnx-sys build.rs archive_name() 的静态
# 链接分支一致（无 CARGO_FEATURE_STATIC/SHARED 特性时默认 Static）。
set -euo pipefail

VERSION="$1"
DEST="$2"
BASE="https://github.com/k2-fsa/sherpa-onnx/releases/download/v${VERSION}"

# 平台 → 归档名映射（uname 跨 Linux/macOS/Windows Git Bash 生效）。
os_name="$(uname -s)"
arch_name="$(uname -m)"
case "$os_name" in
  Darwin)
    case "$arch_name" in
      arm64) ARCHIVE="sherpa-onnx-v${VERSION}-osx-arm64-static-lib.tar.bz2" ;;
      *)     ARCHIVE="sherpa-onnx-v${VERSION}-osx-x64-static-lib.tar.bz2" ;;
    esac
    ;;
  MINGW* | MSYS* | CYGWIN*)
    case "$arch_name" in
      arm64) ARCHIVE="sherpa-onnx-v${VERSION}-win-arm64-static-MT-Release-lib.tar.bz2" ;;
      *)     ARCHIVE="sherpa-onnx-v${VERSION}-win-x64-static-MT-Release-lib.tar.bz2" ;;
    esac
    ;;
  Linux)
    case "$arch_name" in
      aarch64) ARCHIVE="sherpa-onnx-v${VERSION}-linux-aarch64-static-lib.tar.bz2" ;;
      *)       ARCHIVE="sherpa-onnx-v${VERSION}-linux-x64-static-lib.tar.bz2" ;;
    esac
    ;;
  *)
    echo "unsupported platform: $os_name" >&2
    exit 1
    ;;
esac

mkdir -p "$DEST"
OUT="$DEST/$ARCHIVE"

# 命中缓存且完整则直接复用。
if [ -f "$OUT" ] && tar -tjf "$OUT" >/dev/null 2>&1; then
  echo "sherpa archive cached & intact: $OUT"
  exit 0
fi

URL="$BASE/$ARCHIVE"
for attempt in 1 2 3 4 5 6; do
  echo "fetch attempt ${attempt}/6: $URL"
  rm -f "$OUT"
  # -f: HTTP 错误码即失败；完整性不达标视为截断，删除后整体重下。
  if curl -fSL --connect-timeout 30 --max-time 900 -o "$OUT" "$URL" \
    && tar -tjf "$OUT" >/dev/null 2>&1; then
    echo "sherpa archive OK: $OUT ($(du -m "$OUT" | cut -f1) MiB)"
    exit 0
  fi
  echo "archive missing/corrupt, retrying in 10s" >&2
  sleep 10
done

echo "failed to fetch a complete sherpa-onnx archive after 6 attempts" >&2
exit 1
