#!/usr/bin/env bash
# Собирает .deb с клиентом FNLink.
#   build-deb.sh <версия> <путь к бинарнику fnlink> <папка для результата>
# Пример: bash packaging/linux/build-deb.sh 1.6.0 target/release/fnlink dist
set -euo pipefail

VERSION="${1:?укажите версию, например 1.6.0}"
BIN="${2:?укажите путь к бинарнику fnlink}"
OUT="${3:?укажите папку для результата}"
HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
NAME="FNLink-v${VERSION}-linux-x64.deb"

STAGE="$(mktemp -d)"
trap 'rm -rf "$STAGE"' EXIT
install -Dm755 "$BIN" "$STAGE/usr/bin/fnlink"
install -Dm644 "$HERE/fnlink.desktop" "$STAGE/usr/share/applications/fnlink.desktop"
install -Dm644 "$HERE/fnlink.png" "$STAGE/usr/share/icons/hicolor/256x256/apps/fnlink.png"

SIZE_KB=$(du -sk "$STAGE" | cut -f1)
mkdir -p "$STAGE/DEBIAN"
# Библиотеки интерфейса Slint подгружаются во время работы, поэтому их список задан вручную.
cat > "$STAGE/DEBIAN/control" <<CONTROL
Package: fnlink
Version: ${VERSION}
Section: net
Priority: optional
Architecture: amd64
Installed-Size: ${SIZE_KB}
Maintainer: ${DEB_MAINTAINER:-FNLink <noreply@users.noreply.github.com>}
Homepage: https://github.com/TechMagicInfinity13/FNLink
Depends: libc6 (>= 2.35), libfontconfig1, libxkbcommon0, libxkbcommon-x11-0, libx11-6, libxcursor1, libwayland-client0, libwayland-cursor0, libegl1, libgl1
Recommends: xdg-desktop-portal, fonts-noto-core | fonts-dejavu-core
Description: Мессенджер FNLink
 Личные и групповые чаты, друзья по @username, папки, темы оформления.
 Для работы нужен сервер FNLink; его адрес вводится на экране входа.
CONTROL

mkdir -p "$OUT"
dpkg-deb --root-owner-group --build "$STAGE" "$OUT/$NAME" >/dev/null
echo "Готово: $OUT/$NAME"
