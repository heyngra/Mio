#!/bin/bash
set -euo pipefail

HERE="$(cd "$(dirname "$0")" && pwd)"
REPO="$(cd "$HERE/.." && pwd)"
WORK="${WORK:-/var/tmp/animeos-build}"
OUT="${OUT:-$WORK/out}"
VERSION="${VERSION:-0.0.0-spike}"
CMDLINE_EXTRA="console=tty0 console=ttyS0,115200"
for arg in "$@"; do
    case "$arg" in
    --test-cmdline) CMDLINE_EXTRA="$CMDLINE_EXTRA animeos.test=poweroff" ;;
    *) echo "unknown argument $arg" >&2; exit 2 ;;
    esac
done

[ "$(id -u)" = 0 ] || { echo "run as root" >&2; exit 1; }
mkdir -p "$WORK" "$OUT"
MIB=$((1024 * 1024))

echo "== 1/5 cage fork"
rm -rf "$WORK/cage-root"
WORK="$WORK/cage-build" "$REPO/cage-fork/build.sh" "$WORK/cage-root"

echo "== 2/5 root tree (mkosi)"
rm -rf "$WORK/mkosi.output"
mkosi --directory "$HERE" \
    --force \
    --output-directory "$WORK/mkosi.output" \
    --cache-directory "$WORK/mkosi.cache" \
    --extra-tree "$WORK/cage-root:/" \
    build
ROOT="$(ls -d "$WORK"/mkosi.output/animeos* 2>/dev/null | head -n1)"
[ -d "$ROOT" ] || { echo "mkosi did not produce a root tree in $WORK/mkosi.output" >&2; exit 1; }

echo "== 3/5 root image"
KERNEL="$(ls "$ROOT"/boot/vmlinuz-* | sort -V | tail -n1)"
INITRD="$ROOT/boot/initrd.img-${KERNEL##*/vmlinuz-}"
[ -f "$INITRD" ] || { echo "missing $INITRD" >&2; exit 1; }
rm -f "$WORK/root.sfs"
mksquashfs "$ROOT" "$WORK/root.sfs" -comp zstd -Xcompression-level 19 -b 1M -noappend -no-progress \
    -wildcards -e 'boot/*' 'var/cache/*' 'var/lib/apt/lists/*' >/dev/null
SFS_BYTES=$(stat -c %s "$WORK/root.sfs")
echo "root image: $((SFS_BYTES / MIB)) MiB, kernel: ${KERNEL##*/}, initramfs: $(( $(stat -c %s "$INITRD") / MIB )) MiB"

echo "== 4/5 EFI system partition"
ESP_TREE="$WORK/esp-tree"
rm -rf "$ESP_TREE"
mkdir -p "$ESP_TREE/EFI/BOOT" "$ESP_TREE/EFI/debian"
cp /usr/lib/shim/shimx64.efi.signed "$ESP_TREE/EFI/BOOT/BOOTX64.EFI"
cp /usr/lib/shim/mmx64.efi.signed "$ESP_TREE/EFI/BOOT/mmx64.efi"
cp /usr/lib/grub/x86_64-efi-signed/grubx64.efi.signed "$ESP_TREE/EFI/BOOT/grubx64.efi"
cp "$KERNEL" "$ESP_TREE/vmlinuz"
cp "$INITRD" "$ESP_TREE/initrd.img"
cat >"$ESP_TREE/EFI/debian/grub.cfg" <<EOF
set timeout=0
set default=0
menuentry "Anime OS" {
    linux /vmlinuz boot=animeos ro $CMDLINE_EXTRA
    initrd /initrd.img
}
EOF
ESP_CONTENT=$(du -sb "$ESP_TREE" | cut -f1)
ESP_MIB=$(( (ESP_CONTENT * 3 + MIB - 1) / MIB ))
[ "$ESP_MIB" -ge 256 ] || ESP_MIB=256
rm -f "$WORK/esp.img"
truncate -s "${ESP_MIB}M" "$WORK/esp.img"
mkfs.vfat -F 32 -n ESP "$WORK/esp.img" >/dev/null
mcopy -s -i "$WORK/esp.img" "$ESP_TREE"/* ::

echo "== 5/5 disk image"
SLOT_MIB=$(( (SFS_BYTES * 5 / 4 + MIB - 1) / MIB ))
DISK="$OUT/animeos-$VERSION.img"
rm -f "$DISK" "$DISK.xz"
TOTAL_MIB=$((1 + ESP_MIB + SLOT_MIB + 1))
truncate -s "${TOTAL_MIB}M" "$DISK"
sfdisk --quiet "$DISK" <<EOF
label: gpt
unit: sectors
first-lba: 2048

start=2048, size=$((ESP_MIB * 2048)), type=U, name="ESP"
size=$((SLOT_MIB * 2048)), type=4F68BCE3-E8CD-4DB1-96E7-FBCAF984B709, name="root-a"
EOF
dd if="$WORK/esp.img" of="$DISK" bs=1M seek=1 conv=notrunc status=none
dd if="$WORK/root.sfs" of="$DISK" bs=1M seek=$((1 + ESP_MIB)) conv=notrunc status=none
sfdisk --list "$DISK" | sed 's/^/    /'

xz -T0 -k -3 "$DISK"
ls -l "$DISK" "$DISK.xz"
echo "done: $DISK"
