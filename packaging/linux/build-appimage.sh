#!/usr/bin/env bash
# Собирает AppImage с клиентом FNLink.
#   build-appimage.sh <версия> <путь к бинарнику fnlink> <папка для результата>
# Нужны: curl и squashfs-tools (mksquashfs). Пример:
#   bash packaging/linux/build-appimage.sh 1.6.0 target/release/fnlink dist
#
# AppImage не включает системные библиотеки (шрифты, X11/Wayland, OpenGL): они берутся из системы пользователя.
# Чтобы запускать AppImage, в системе нужен libfuse2 (в Ubuntu 22.04 и новее: sudo apt install libfuse2).
set -euo pipefail

VERSION="${1:?укажите версию, например 1.6.0}"
BIN="${2:?укажите путь к бинарнику fnlink}"
OUT="${3:?укажите папку для результата}"
HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
NAME="FNLink-v${VERSION}-linux-x64.AppImage"

# Сборщик AppImage: берём конкретную версию и проверяем контрольную сумму (подмена файла заметна)
TOOL_VERSION="1.9.1"
TOOL_SHA256="ed4ce84f0d9caff66f50bcca6ff6f35aae54ce8135408b3fa33abfc3cb384eb0"
CACHE="${XDG_CACHE_HOME:-$HOME/.cache}/fnlink-packaging"
TOOL="$CACHE/appimagetool-$TOOL_VERSION"

command -v mksquashfs >/dev/null || { echo "Нужен mksquashfs: sudo apt install squashfs-tools" >&2; exit 1; }
if [ ! -x "$TOOL" ]; then
  mkdir -p "$CACHE"
  curl -fsSL -o "$TOOL.part" "https://github.com/AppImage/appimagetool/releases/download/$TOOL_VERSION/appimagetool-x86_64.AppImage"
  echo "$TOOL_SHA256  $TOOL.part" | sha256sum -c - >/dev/null || { echo "Контрольная сумма appimagetool не совпала" >&2; rm -f "$TOOL.part"; exit 1; }
  chmod +x "$TOOL.part"
  mv "$TOOL.part" "$TOOL"
fi

APPDIR="$(mktemp -d)/FNLink.AppDir"
trap 'rm -rf "$(dirname "$APPDIR")"' EXIT
install -Dm755 "$BIN" "$APPDIR/usr/bin/fnlink"
install -Dm644 "$HERE/fnlink.desktop" "$APPDIR/fnlink.desktop"
install -Dm644 "$HERE/fnlink.png" "$APPDIR/fnlink.png"
ln -s fnlink.png "$APPDIR/.DirIcon"
cat > "$APPDIR/AppRun" <<'RUN'
#!/bin/sh
HERE="$(dirname "$(readlink -f "$0")")"
exec "$HERE/usr/bin/fnlink" "$@"
RUN
chmod +x "$APPDIR/AppRun"

mkdir -p "$OUT"
# APPIMAGE_EXTRACT_AND_RUN: сам сборщик запускается без FUSE (его нет на CI)
ARCH=x86_64 APPIMAGE_EXTRACT_AND_RUN=1 "$TOOL" --no-appstream "$APPDIR" "$OUT/$NAME" >/dev/null
chmod +x "$OUT/$NAME"
echo "Готово: $OUT/$NAME"
