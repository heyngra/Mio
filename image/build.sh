#!/bin/bash
set -euo pipefail

HERE="$(cd "$(dirname "$0")" && pwd)"
REPO="$(cd "$HERE/.." && pwd)"
WORK="${WORK:-/var/tmp/mio-build}"
OUT="${OUT:-$WORK/out}"
VERSION="${VERSION:-0.0.0}"
WITH_TEST=0
WITH_CLIPS=0
FULL=0
SFS_LEVEL=19
PRINT_HASH=0
for arg in "$@"; do
    case "$arg" in
    --with-test-image) WITH_TEST=1 ;;
    --with-clips) WITH_CLIPS=1 ;;
    --full) FULL=1 ;;
    --fast) SFS_LEVEL=3 ;;
    --inputs-hash) PRINT_HASH=1 ;;
    *) echo "unknown argument $arg" >&2; exit 2 ;;
    esac
done

ffmpeg_key() {
    if [ -n "${MIO_FFMPEG_KEY:-}" ]; then
        printf '%s\n' "$MIO_FFMPEG_KEY"
    elif [ -f "$WORK/ffmpeg-debs/.key" ]; then
        cat "$WORK/ffmpeg-debs/.key"
    else
        WORK="$WORK/ffmpeg-build" bash "$HERE/ffmpeg/build.sh" "$WORK/ffmpeg-debs" --key
    fi
}

inputs_hash() {
    (
        cd "$REPO"
        printf '%s\n' "${MIO_BUILDER_IMAGE:-}"
        ffmpeg_key
        sha256sum image/build.sh image/install-sof.sh image/mkosi.conf image/mkosi.postinst.chroot cage-fork/build.sh cage-fork/patches/*.patch dislocker/build.sh dislocker/patches/*.patch
        find image/mkosi.extra image/mkosi.sandbox -type f -print0 | LC_ALL=C sort -z | xargs -0 sha256sum
        find image/mkosi.extra image/mkosi.sandbox -type l -printf '%p -> %l\0' | LC_ALL=C sort -z
    ) | sha256sum | cut -d' ' -f1
}

if [ "$PRINT_HASH" = 1 ]; then
    inputs_hash
    exit 0
fi

[ "$(id -u)" = 0 ] || { echo "run as root" >&2; exit 1; }
mkdir -p "$WORK" "$OUT"
MIB=$((1024 * 1024))

make_clips() {
    local sum
    sum=$(sha256sum "$HERE/make-test-clips.sh" | cut -d' ' -f1)
    if [ "$(cat "$WORK/clips/.sha" 2>/dev/null)" != "$sum" ]; then
        rm -rf "$WORK/clips"
        bash "$HERE/make-test-clips.sh" "$WORK/clips"
        echo "$sum" >"$WORK/clips/.sha"
    fi
}

build_app() {
    local share="$WORK/app-root/usr/share/mio"
    rm -rf "$WORK/app-root"
    mkdir -p "$WORK/app-root/usr/bin" "$share"
    local bin="${MIO_APP_BIN:-}"
    if [ -z "$bin" ]; then
        local target="${MIO_TARGET_DIR:-$WORK/target}"
        PATH="$HOME/.cargo/bin:$PATH" CARGO_TARGET_DIR="$target" \
            CARGO_PROFILE_RELEASE_STRIP=symbols \
            CARGO_PROFILE_RELEASE_PACKAGE_MIO_UI_VIEW_OPT_LEVEL=s \
            CARGO_PROFILE_RELEASE_PACKAGE_MIO_UI_VIEW_CODEGEN_UNITS=1 \
            python3 "$HERE/cargo-build.py" --release --locked --manifest-path "$REPO/Cargo.toml" -p mio-os -p mio-devd -p mio-update
        bin="$target/release/mio"
    fi
    install -m 755 "$bin" "$WORK/app-root/usr/bin/mio"
    install -m 755 "$(dirname "$bin")/mio-devd" "$WORK/app-root/usr/bin/mio-devd"
    if [ -x "$(dirname "$bin")/mio-chunks" ]; then
        install -m 755 "$(dirname "$bin")/mio-chunks" "$WORK/mio-chunks"
    else
        rm -f "$WORK/mio-chunks"
    fi
    make_clips
    if [ "$WITH_CLIPS" = 1 ]; then
        cp -a "$WORK/clips/." "$share/"
        rm -f "$share/.sha"
    fi
}

echo "== 0/6 ffmpeg (Debian source, fewer external libraries)"
WORK="$WORK/ffmpeg-build" bash "$HERE/ffmpeg/build.sh" "$WORK/ffmpeg-debs" "$([ "$FULL" = 1 ] && echo --force || true)"
cp "$WORK/ffmpeg-debs/components.txt" "$HERE/ffmpeg/components.txt"
rm -rf -- "${WORK:?}/ffmpeg-build/src" "$WORK/ffmpeg-build/dl"
rm -f -- "$WORK/ffmpeg-build/"*.deb "$WORK/ffmpeg-build/"*.buildinfo "$WORK/ffmpeg-build/"*.changes
apt-get clean

QUICK=0
if [ "$FULL" != 1 ] && [ "$(cat "$WORK/inputs.sha" 2>/dev/null)" = "$(inputs_hash)" ] \
    && [ -d "$WORK/cage-root" ] && [ -d "$WORK/dislocker-root" ] && ls -d "$WORK"/mkosi.output/mio* >/dev/null 2>&1; then
    QUICK=1
    echo "reusing the cage and dislocker builds and the Debian root tree (pass --full to rebuild them)"
fi

if [ "$QUICK" = 1 ]; then
    echo "== 1/6 app (binary, test clips)"
    build_app
    echo "== 2/6 cage fork, dislocker"
    echo "reused"
    echo "== 3/6 root tree (mkosi)"
    ROOT="$(ls -d "$WORK"/mkosi.output/mio* | head -n1)"
    cp -a "$HERE/mkosi.extra/." "$ROOT/"
    cp -a "$WORK/cage-root/." "$ROOT/"
    cp -a "$WORK/dislocker-root/." "$ROOT/"
    chmod 755 "$ROOT"/usr/local/bin/mio-*
    chmod 644 "$ROOT"/etc/systemd/system/mio-*.service
else
    echo "== 1/6 app (binary, test clips), in the background: $WORK/app.log"
    build_app >"$WORK/app.log" 2>&1 &
    APP_PID=$!
    trap 'kill "$APP_PID" 2>/dev/null || true' EXIT

    echo "== 2/6 cage fork, dislocker"
    rm -rf "$WORK/cage-root" "$WORK/dislocker-root"
    WORK="$WORK/cage-build" sh "$REPO/cage-fork/build.sh" "$WORK/cage-root"
    WORK="$WORK/dislocker-build" sh "$REPO/dislocker/build.sh" "$WORK/dislocker-root"
    rm -rf -- "$WORK/cage-build" "$WORK/dislocker-build"

    echo "== 3/6 root tree (mkosi)"
    rm -rf "$WORK/mkosi.output" "$WORK/inputs.sha"
    mkosi --directory "$HERE" \
        --force \
        --output-directory "$WORK/mkosi.output" \
        --cache-directory "$WORK/mkosi.cache" \
        --extra-tree "$WORK/cage-root:/" \
        --extra-tree "$WORK/dislocker-root:/" \
        --package-directory "$WORK/ffmpeg-debs" \
        build
    if [ "${GITHUB_ACTIONS:-}" = true ]; then
        rm -rf -- "$WORK/mkosi.cache"
    fi
    inputs_hash >"$WORK/inputs.sha"

    echo "== 1/6 app: waiting for the background build"
    if ! wait "$APP_PID"; then
        cat "$WORK/app.log"
        echo "the app build failed" >&2
        exit 1
    fi
    trap - EXIT
    tail -n 3 "$WORK/app.log"
fi
ROOT="$(ls -d "$WORK"/mkosi.output/mio* 2>/dev/null | head -n1)"
[ -d "$ROOT" ] || { echo "mkosi did not produce a root tree in $WORK/mkosi.output" >&2; exit 1; }
cp -a "$WORK/app-root/." "$ROOT/"
sh "$HERE/install-sof.sh" "$ROOT" "$WORK/firmware"
sed -i '/^IMAGE_VERSION=/d' "$ROOT/usr/lib/os-release"
echo "IMAGE_VERSION=$VERSION" >>"$ROOT/usr/lib/os-release"
python3 "$HERE/check-needed.py" "$ROOT"

echo "== 4/6 root image"
sed -i 's/^root:[^:]*:/root:x:/' "$ROOT/etc/passwd"
if grep -q '^root:' "$ROOT/etc/shadow"; then
    sed -i 's/^root:[^:]*:/root:!*:/' "$ROOT/etc/shadow"
else
    sed -i '1i root:!*:20746:0:99999:7:::' "$ROOT/etc/shadow"
fi
grep -q '^root:x:' "$ROOT/etc/passwd" && grep -q '^root:!\*:' "$ROOT/etc/shadow"     || { echo "could not lock the root password" >&2; exit 1; }
grep -q '^mio:' "$ROOT/etc/passwd" || { echo "the image has no mio user" >&2; exit 1; }
chmod 644 "$ROOT"/etc/systemd/system/mio-*.service "$ROOT"/etc/udev/rules.d/70-mio-*.rules
while IFS= read -r -d '' file; do
    installed="$ROOT/${file#"$HERE/mkosi.extra/"}"
    chown root:root "$installed"
    chmod go-w "$installed"
done < <(find "$HERE/mkosi.extra" -mindepth 1 \( -type f -o -type d \) -print0)

KERNEL="$(ls "$ROOT"/boot/vmlinuz-* | sort -V | tail -n1)"
INITRD="$ROOT/boot/initrd.img-${KERNEL##*/vmlinuz-}"
[ -f "$INITRD" ] || { echo "missing $INITRD" >&2; exit 1; }
rm -f "$WORK/root.sfs"
mksquashfs "$ROOT" "$WORK/root.sfs" -comp zstd -Xcompression-level "$SFS_LEVEL" -b 1M -noappend -no-progress \
    -wildcards -e 'boot/*' 'var/cache/*' 'var/lib/apt/lists/*' 'usr/lib/modules/*/vmlinuz' 'var/lib/dpkg' \
    'usr/bin/dpkg*' 'usr/bin/perl*' 'usr/lib/x86_64-linux-gnu/perl-base' \
    'usr/bin/busybox' 'usr/bin/zstd*' 'usr/bin/unzstd' 'usr/share/initramfs-tools' 'etc/initramfs-tools' \
    'usr/sbin/mkinitramfs' 'usr/sbin/update-initramfs' 'usr/lib/klibc' >/dev/null
SFS_BYTES=$(stat -c %s "$WORK/root.sfs")
SFS_USED=$(od -An -v -tu8 -j 40 -N 8 "$WORK/root.sfs" | tr -d ' ')
SFS_COPY_MIB=$(( (SFS_USED + MIB - 1) / MIB ))
SFS_SHA=$(head -c "$SFS_USED" "$WORK/root.sfs" | sha256sum | cut -d' ' -f1)
KERNEL_ID=$(cat "$KERNEL" "$INITRD" | sha256sum | cut -c1-16)
echo "root image: $((SFS_BYTES / MIB)) MiB (zstd $SFS_LEVEL), kernel: ${KERNEL##*/}, initramfs: $(( $(stat -c %s "$INITRD") / MIB )) MiB"

make_disk() {
    local name="$1" cmdline="$2" player_cmdline="$3" timeout="$4" hidden="${5:-0}" quiet="${6:-}" initrd="${7:-$INITRD}" prod_entry="" menu_start="set timeout=$4"
    local boot_args='boot=mio ro mio.slot=${slot} ${root_arg} ${slot_args}'
    if [ "$player_cmdline" = "mio.mode=player" ]; then
        prod_entry="menuentry \"Mio\" {
    linux /k/\${k}/vmlinuz $boot_args $cmdline $quiet mio.mode=player mio.player=prod
    initrd /k/\${k}/initrd.img
}"
    fi
    if [ "$hidden" = 1 ]; then
        menu_start="set timeout_style=hidden
set timeout=0
set gfxpayload=keep
if keystatus --shift; then
    set timeout_style=menu
    set timeout=-1
fi"
    fi
    local esp_tree="$WORK/esp-tree"
    rm -rf "$esp_tree"
    mkdir -p "$esp_tree/EFI/BOOT" "$esp_tree/EFI/debian"
    cp /usr/lib/shim/shimx64.efi.signed "$esp_tree/EFI/BOOT/BOOTX64.EFI"
    cp /usr/lib/shim/mmx64.efi.signed "$esp_tree/EFI/BOOT/mmx64.efi"
    cp /usr/lib/grub/x86_64-efi-signed/grubx64.efi.signed "$esp_tree/EFI/BOOT/grubx64.efi"
    mkdir -p "$esp_tree/k/$KERNEL_ID"
    cp "$KERNEL" "$esp_tree/k/$KERNEL_ID/vmlinuz"
    cp "$initrd" "$esp_tree/k/$KERNEL_ID/initrd.img"
    grub-editenv "$esp_tree/EFI/debian/grubenv" set "a_k=$KERNEL_ID" a_root= b_k= b_root= trial= tries=0
    cat >"$esp_tree/EFI/debian/grub.cfg" <<GRUBCFG
load_env -f \$prefix/grubenv a_k a_root b_k b_root trial tries
set slot=a
set k=\$a_k
set slot_args=
set root_arg=
if [ -n "\$a_root" ]; then
    set root_arg=mio.root=PARTUUID=\$a_root
fi
if [ "\$trial" = b ]; then
    if [ -n "\$b_k" ]; then
        if [ "\$tries" = 3 ]; then
            set tries=2
            set slot=b
        elif [ "\$tries" = 2 ]; then
            set tries=1
            set slot=b
        elif [ "\$tries" = 1 ]; then
            set tries=0
            set slot=b
        fi
        save_env -f \$prefix/grubenv tries
    fi
fi
if [ "\$slot" = b ]; then
    set k=\$b_k
    set slot_args=panic=5
    set root_arg=
    if [ -n "\$b_root" ]; then
        set root_arg=mio.root=PARTUUID=\$b_root
    fi
fi
export slot k slot_args root_arg
$menu_start
set default=0
$prod_entry
menuentry "Mio: player test (cage + video, self-test first, Esc exits)" {
    linux /k/\${k}/vmlinuz $boot_args $cmdline systemd.journald.forward_to_console=1 $player_cmdline
    initrd /k/\${k}/initrd.img
}
menuentry "Mio: console only" {
    linux /k/\${k}/vmlinuz $boot_args $cmdline systemd.journald.forward_to_console=1
    initrd /k/\${k}/initrd.img
}
GRUBCFG
    local esp_content esp_mib slot_mib total_mib disk="$OUT/$name.img"
    esp_content=$(du -sb "$esp_tree" | cut -f1)
    esp_mib=$(( (esp_content * 5 / 2 + MIB - 1) / MIB ))
    [ "$esp_mib" -ge 64 ] || esp_mib=64
    rm -f "$WORK/esp.img"
    truncate -s "${esp_mib}M" "$WORK/esp.img"
    mkfs.vfat -F 32 -n ESP "$WORK/esp.img" >/dev/null
    mcopy -s -i "$WORK/esp.img" "$esp_tree"/* ::

    slot_mib=$(( (SFS_BYTES * 21 / 20 + MIB - 1) / MIB ))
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
    echo "mio-root-sha256 $SFS_SHA $SFS_USED" \
        | dd of="$disk" bs=1M seek=$((1 + esp_mib + SFS_COPY_MIB)) conv=notrunc status=none
    sfdisk --list "$disk" | sed 's/^/    /'
    echo "built $disk"
}

make_update() {
    local dir="$OUT/update" file
    rm -rf "$dir"
    mkdir -p "$dir"
    cp "$WORK/root.sfs" "$dir/root.img"
    truncate -s "${SFS_COPY_MIB}M" "$dir/root.img"
    echo "mio-root-sha256 $SFS_SHA $SFS_USED" >>"$dir/root.img"
    cp "$KERNEL" "$dir/vmlinuz"
    cp "$INITRD" "$dir/initrd.img"
    info() { echo "{\"size\":$(stat -c %s "$dir/$1"),\"sha256\":\"$(sha256sum "$dir/$1" | cut -d' ' -f1)\"}"; }
    local chunks=""
    if [ -x "$WORK/mio-chunks" ] && "$WORK/mio-chunks" "$dir/root.img" "$dir/root.chunks"; then
        chunks=",\"chunks\":$(info root.chunks)"
    else
        rm -f "$dir/root.chunks"
        echo "no chunk list, so updates to this build download the whole system"
    fi
    echo "{\"version\":\"$VERSION\",\"kernel\":\"$KERNEL_ID\",\"root\":$(info root.img),\"vmlinuz\":$(info vmlinuz),\"initrd\":$(info initrd.img)$chunks}" \
        >"$dir/manifest.json"
    local key="${MIO_SIGNING_KEY:-$REPO/.local/keys/release.der}"
    if [ -f "$key" ]; then
        openssl pkeyutl -sign -keyform DER -inkey "$key" -rawin -in "$dir/manifest.json" -out "$dir/manifest.sig"
        echo "signed the manifest with $key"
    else
        echo "no signing key at $key, so the update bundle is not signed"
    fi
    echo "built the update bundle $dir"
}

echo "== 5/6 flashable image (ESP + disk)"
make_disk "mio-$VERSION" "console=tty0 audit=0" "mio.mode=player" 10 1 \
    "quiet splash loglevel=3 rd.udev.log_level=3 vt.global_cursor_default=0 systemd.show_status=false"
make_update
if [ "$WITH_TEST" = 1 ]; then
    echo "== 6/6 test image (serial console, software-rendered headless player test, powers off after the self-check)"
    test_initrd="$WORK/initrd-test.img"
    cp "$INITRD" "$test_initrd"
    overlay="$WORK/test-overlay"
    rm -rf "$overlay"
    mkdir -p "$overlay/mio-dev"
    cp -a "$REPO/image/dev-overlay/." "$overlay/mio-dev/"
    find "$overlay/mio-dev" -type d -exec chmod 755 {} +
    find "$overlay/mio-dev" -type f -exec chmod 644 {} +
    if [ "$WITH_CLIPS" != 1 ]; then
        mkdir -p "$overlay/mio-dev/usr/share/mio"
        cp -a "$WORK/clips/." "$overlay/mio-dev/usr/share/mio/"
        rm -f "$overlay/mio-dev/usr/share/mio/.sha"
    fi
    truncate -s $(( ($(stat -c %s "$test_initrd") + 3) / 4 * 4 )) "$test_initrd"
    (cd "$overlay" && find mio-dev | sort | cpio -o -H newc -R 0:0 --quiet) >>"$test_initrd"
    make_disk "mio-$VERSION-test" "console=tty0 console=ttyS0,115200 audit=0 usb-storage.delay_use=0 mio.test=poweroff" \
        "mio.mode=player mio.player=test" 0 0 "" "$test_initrd"
fi
rm -rf -- "$WORK/esp-tree" "$WORK/test-overlay"
rm -f -- "$WORK/esp.img" "$WORK/root.sfs" "$WORK/initrd-test.img"
fstrim / >/dev/null 2>&1 || true
echo "done: $OUT/mio-$VERSION.img"
