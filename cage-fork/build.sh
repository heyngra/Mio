#!/bin/sh
set -eu

CAGE_TAG="${CAGE_TAG:-v0.2.0}"
HERE="$(cd "$(dirname "$0")" && pwd)"
DESTDIR="${1:-$HERE/out}"
WORK="${WORK:-${TMPDIR:-/tmp}/mio-cage-build}"

rm -rf "$WORK"
mkdir -p "$WORK"
git clone --quiet --depth 1 --branch "$CAGE_TAG" https://github.com/cage-kiosk/cage "$WORK/cage"
cd "$WORK/cage"

for p in "$HERE"/patches/*.patch; do
    echo "applying $(basename "$p")"
    git apply --index "$p"
done

meson setup build --buildtype=release --prefix=/usr -Dman-pages=disabled -Dxwayland=false >/dev/null
ninja -C build
meson test -C build --print-errorlogs

DESTDIR="$DESTDIR" meson install -C build --no-rebuild >/dev/null
echo "installed cage into $DESTDIR"
