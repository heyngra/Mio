#!/bin/bash
set -euo pipefail

HERE="$(cd "$(dirname "$0")" && pwd)"
REPO="$(cd "$HERE/.." && pwd)"
WORK="${WORK:-/var/tmp/animeos-build}"
OUT="${OUT:-$WORK/out}"
VERSION="${VERSION:-0.0.0-spike}"
WITH_TEST=0
for arg in "$@"; do
    case "$arg" in
    --with-test-image) WITH_TEST=1 ;;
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
sed -i 's/^root:[^:]*:/root:x:/' "$ROOT/etc/passwd"
if grep -q '^root:' "$ROOT/etc/shadow"; then
    sed -i 's/^root:[^:]*:/root::/' "$ROOT/etc/shadow"
else
    sed -i '1i root::20746:0:99999:7:::' "$ROOT/etc/shadow"
fi
grep -q '^root:x:' "$ROOT/etc/passwd" && grep -q '^root::' "$ROOT/etc/shadow"     || { echo "could not clear the root password" >&2; exit 1; }

KERNEL="$(ls "$ROOT"/boot/vmlinuz-* | sort -V | tail -n1)"
INITRD="$ROOT/boot/initrd.img-${KERNEL##*/vmlinuz-}"
[ -f "$INITRD" ] || { echo "missing $INITRD" >&2; exit 1; }
rm -f "$WORK/root.sfs"
mksquashfs "$ROOT" "$WORK/root.sfs" -comp zstd -Xcompression-level 19 -b 1M -noappend -no-progress \
    -wildcards -e 'boot/*' 'var/cache/*' 'var/lib/apt/lists/*' >/dev/null
SFS_BYTES=$(stat -c %s "$WORK/root.sfs")
SFS_USED=$(od -An -v -tu8 -j 40 -N 8 "$WORK/root.sfs" | tr -d ' ')
SFS_COPY_MIB=$(( (SFS_USED + MIB - 1) / MIB ))
SFS_SHA=$(head -c "$SFS_USED" "$WORK/root.sfs" | sha256sum | cut -d' ' -f1)
echo "root image: $((SFS_BYTES / MIB)) MiB, kernel: ${KERNEL##*/}, initramfs: $(( $(stat -c %s "$INITRD") / MIB )) MiB"

make_disk() {
    local name="$1" cmdline="$2"
    local esp_tree="$WORK/esp-tree"
    rm -rf "$esp_tree"
    mkdir -p "$esp_tree/EFI/BOOT" "$esp_tree/EFI/debian"
    cp /usr/lib/shim/shimx64.efi.signed "$esp_tree/EFI/BOOT/BOOTX64.EFI"
    cp /usr/lib/shim/mmx64.efi.signed "$esp_tree/EFI/BOOT/mmx64.efi"
    cp /usr/lib/grub/x86_64-efi-signed/grubx64.efi.signed "$esp_tree/EFI/BOOT/grubx64.efi"
    cp "$KERNEL" "$esp_tree/vmlinuz"
    cp "$INITRD" "$esp_tree/initrd.img"
    cat >"$esp_tree/EFI/debian/grub.cfg" <<GRUBCFG
set timeout=0
set default=0
menuentry "Anime OS" {
    linux /vmlinuz boot=animeos ro $cmdline
    initrd /initrd.img
}
GRUBCFG
    local esp_content esp_mib slot_mib total_mib disk="$OUT/$name.img"
    esp_content=$(du -sb "$esp_tree" | cut -f1)
    esp_mib=$(( (esp_content * 3 + MIB - 1) / MIB ))
    [ "$esp_mib" -ge 256 ] || esp_mib=256
    rm -f "$WORK/esp.img"
    truncate -s "${esp_mib}M" "$WORK/esp.img"
    mkfs.vfat -F 32 -n ESP "$WORK/esp.img" >/dev/null
    mcopy -s -i "$WORK/esp.img" "$esp_tree"/* ::

    slot_mib=$(( (SFS_BYTES * 5 / 4 + MIB - 1) / MIB ))
    [ "$slot_mib" -ge $((SFS_COPY_MIB + 1)) ] || slot_mib=$((SFS_COPY_MIB + 1))
    rm -f "$disk" "$disk.xz"
    total_mib=$((1 + esp_mib + slot_mib + 1))
    truncate -s "${total_mib}M" "$disk"
    sfdisk --quiet "$disk" <<SFDISK
label: gpt
unit: sectors
first-lba: 2048

start=2048, size=$((esp_mib * 2048)), type=U, name="ESP"
size=$((slot_mib * 2048)), type=4F68BCE3-E8CD-4DB1-96E7-FBCAF984B709, name="root-a"
SFDISK
    dd if="$WORK/esp.img" of="$disk" bs=1M seek=1 conv=notrunc status=none
    dd if="$WORK/root.sfs" of="$disk" bs=1M seek=$((1 + esp_mib)) conv=notrunc status=none
    echo "animeos-root-sha256 $SFS_SHA $SFS_USED" \
        | dd of="$disk" bs=1M seek=$((1 + esp_mib + SFS_COPY_MIB)) conv=notrunc status=none
    sfdisk --list "$disk" | sed 's/^/    /'
    echo "built $disk"
}

echo "== 4/5 flashable image (ESP + disk)"
make_disk "animeos-$VERSION" "console=tty0 audit=0"
if [ "$WITH_TEST" = 1 ]; then
    echo "== 5/5 test image (serial console, powers off after the self-check)"
    make_disk "animeos-$VERSION-test" "console=tty0 console=ttyS0,115200 audit=0 animeos.test=poweroff"
fi
echo "done: $OUT/animeos-$VERSION.img"
