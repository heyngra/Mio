#!/bin/bash
set -euo pipefail

OUT="${1:?usage: make-bitlocker-disk.sh OUT.img [--eow]}"
EOW="${2:-}"
HERE="$(cd "$(dirname "$0")" && pwd)"
WORK="${WORK:-/var/tmp/mio-build}"
DISLOCKER="$WORK/dislocker-root"
IMAGES_URL="https://gitlab.com/cryptsetup/cryptsetup/-/raw/v2.8.8/tests/bitlk-images.tar.xz"
IMAGES_SHA256="68bf5669f777668112d497234ebe2166b5feaf0e33b206b095b917f82937bd30"
VOLUME="bitlk-images/bitlk-aes-xts-128-clearkey-only.img"

[ "$(id -u)" = 0 ] || { echo "run as root" >&2; exit 1; }
[ -x "$DISLOCKER/usr/bin/dislocker-fuse" ] || { echo "build the image first: $DISLOCKER is missing" >&2; exit 1; }
tmp="$(mktemp -d)"
trap 'umount "$tmp/ntfs" "$tmp/fuse" 2>/dev/null || true; rm -rf "$tmp"' EXIT
mkdir "$tmp/fuse" "$tmp/ntfs"

curl -fsSL -o "$tmp/images.tar.xz" "$IMAGES_URL"
echo "$IMAGES_SHA256  $tmp/images.tar.xz" | sha256sum -c --quiet
tar -xJf "$tmp/images.tar.xz" -C "$tmp" "$VOLUME"
cp "$tmp/$VOLUME" "$tmp/disk.img"

LD_LIBRARY_PATH="$DISLOCKER/usr/lib/x86_64-linux-gnu" "$DISLOCKER/usr/bin/dislocker-fuse" \
    --clearkey -V "$tmp/disk.img" -- "$tmp/fuse" </dev/null >/dev/null
mkntfs -F -Q -q -L "BitLocker test" "$tmp/fuse/dislocker-file" 2>/dev/null
ntfs-3g "$tmp/fuse/dislocker-file" "$tmp/ntfs"
mkdir "$tmp/ntfs/Anime"
if [ -f "$WORK/clips/testclip-small.mp4" ]; then
    cp "$WORK/clips/testclip-small.mp4" "$tmp/ntfs/Anime/Episode 01.mp4"
else
    : >"$tmp/ntfs/Anime/Episode 01.mp4"
fi
umount "$tmp/ntfs"
pidwait -f "ntfs-3g .*$tmp/ntfs" || true
if [ "$EOW" = --eow ]; then
    cp "$tmp/fuse/dislocker-file" "$tmp/clear.bin"
    umount "$tmp/fuse"
    eow="$(python3 -I "$HERE/bitlocker-eow.py" convert "$tmp/disk.img" "$tmp/clear.bin" | tail -n1)"
    LD_LIBRARY_PATH="$DISLOCKER/usr/lib/x86_64-linux-gnu" "$DISLOCKER/usr/bin/dislocker-fuse"         -r --clearkey -V "$tmp/disk.img" -- "$tmp/fuse" </dev/null >/dev/null
    python3 -I "$HERE/bitlocker-eow.py" compare "$tmp/clear.bin" "$tmp/fuse/dislocker-file" "$eow"
    echo "encrypt-on-write volume reads back unchanged"
fi
umount "$tmp/fuse"
mv "$tmp/disk.img" "$OUT"
echo "built $OUT"
