#!/bin/bash
set -euo pipefail

WORK="${WORK:-/var/tmp/animeos-build}"
CAGE="$WORK/cage-root/usr/bin/cage"
APP="$WORK/target/release/animeos"
CLIP="$WORK/app-root/usr/share/animeos/testclip-small.mp4"
for f in "$CAGE" "$APP" "$CLIP"; do
    [ -e "$f" ] || { echo "missing $f: run 'cargo x image' first" >&2; exit 1; }
done

export XDG_RUNTIME_DIR="${XDG_RUNTIME_DIR:-/tmp/animeos-xdg}"
mkdir -p "$XDG_RUNTIME_DIR"
chmod 700 "$XDG_RUNTIME_DIR"
export WLR_BACKENDS=headless WLR_RENDERER=pixman LIBGL_ALWAYS_SOFTWARE=1 LIBSEAT_BACKEND=builtin

if [ "$#" -eq 0 ]; then
    set -- --selftest --mute --data /tmp/animeos-test-data "$CLIP"
fi
timeout ${CAGE_TIMEOUT:-300} "$CAGE" -s -- "$APP" "$@" 2>&1 | grep -vE 'libcuda|Xwayland|XWayland'
exit "${PIPESTATUS[0]}"
