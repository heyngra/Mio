#!/bin/sh
set -eu

DISLOCKER_VERSION="0.7.4"
DISLOCKER_SHA256="c39261727a4993af13f90beec5ce1b56932f8a6d813df26e437ed0a668cf4141"
HERE="$(cd "$(dirname "$0")" && pwd)"
DESTDIR="${1:-$HERE/out}"
WORK="${WORK:-${TMPDIR:-/tmp}/mio-dislocker-build}"
LIBDIR=/usr/lib/x86_64-linux-gnu

rm -rf "$WORK"
mkdir -p "$WORK"
curl -fsSL -o "$WORK/src.tar.gz" "https://github.com/Aorimn/dislocker/archive/refs/tags/v$DISLOCKER_VERSION.tar.gz"
echo "$DISLOCKER_SHA256  $WORK/src.tar.gz" | sha256sum -c --quiet
tar -xzf "$WORK/src.tar.gz" -C "$WORK"
cd "$WORK/dislocker-$DISLOCKER_VERSION"

for p in "$HERE"/patches/*.patch; do
    echo "applying $(basename "$p")"
    git apply "$p"
done

{
    cmake -S . -B build -DCMAKE_BUILD_TYPE=Release -DCMAKE_INSTALL_PREFIX=/usr -DLIB_INSTALL_DIR="$LIBDIR" \
        -DWITH_RUBY=OFF -DWITH_FUSE=ON -DCRYPTO_BACKEND=mbedtls -Wno-dev
    cmake --build build --parallel "$(nproc)"
} >"$WORK/build.log" 2>&1 || { tail -n 40 "$WORK/build.log"; exit 1; }
DESTDIR="$WORK/stage" cmake --install build >/dev/null

mkdir -p "$DESTDIR/usr/bin" "$DESTDIR$LIBDIR" "$DESTDIR/usr/share/licenses/dislocker"
cp -a "$WORK/stage/usr/bin/dislocker-fuse" "$DESTDIR/usr/bin/"
cp -a "$WORK/stage$LIBDIR"/libdislocker.so.* "$DESTDIR$LIBDIR/"
cp LICENSE.txt "$DESTDIR/usr/share/licenses/dislocker/"
echo "installed dislocker-fuse $DISLOCKER_VERSION into $DESTDIR"
