#!/bin/bash
set -euo pipefail

HERE="$(cd "$(dirname "$0")" && pwd)"
OUT="${1:?usage: build.sh OUTDIR [--force]}"
FORCE="${2:-}"
WORK="${WORK:-/var/tmp/mio-ffmpeg-build}"
SUFFIX="+mio1"

DISABLE=(
    chromaprint frei0r ladspa lv2 opencl opengl openal sdl2 pocketsphinx
    libaom libbluray libbs2b libcaca libcdio libcodec2 libdc1394 libdvdnav libdvdread
    libflite libglslang libgme libgsm libiec61883 libjack libjxl libmp3lame libmysofa
    libopenjpeg libopenmpt libopus libplacebo libpulse librabbitmq librav1e librist
    librsvg librubberband libshine libspeex libsrt libssh libsvtav1 libtheora libtwolame
    libvidstab libvorbis libvpl libvpx libx264 libx265 libxvid libzmq libzvbi
)

EXTRA_CONFIG="--disable-static --disable-encoders --enable-encoder=png,mjpeg,libwebp,libwebp_anim \
--disable-muxers --enable-muxer=image2,null \
--disable-indevs --enable-indev=lavfi --disable-outdevs \
--disable-libxcb --disable-ffnvcodec --disable-cuda-llvm"

STRIP_DEPS=(
    clang glslang-dev flite1-dev frei0r-plugins-dev ladspa-sdk libaom-dev libaribb24-dev
    libbluray-dev libbs2b-dev libcaca-dev libcdio-paranoia-dev libchromaprint-dev libcodec2-dev
    libdvdnav-dev libdvdread-dev libdc1394-dev libffmpeg-nvenc-dev libgl-dev libgme-dev
    libgsm1-dev libiec61883-dev libavc1394-dev libjack-jackd2-dev libjxl-dev liblilv-dev
    libmp3lame-dev libmysofa-dev libopenal-dev libopencore-amrnb-dev libopencore-amrwb-dev
    libopenjp2-7-dev libopenmpt-dev libopus-dev libplacebo-dev libpocketsphinx-dev libpulse-dev
    librabbitmq-dev librav1e-dev librist-dev librubberband-dev librsvg2-dev libsctp-dev
    libsdl2-dev libshine-dev libsmbclient-dev libspeex-dev libsrt-gnutls-dev libssh-dev
    libsvtav1enc-dev libtesseract-dev libtheora-dev libtwolame-dev libvidstab-dev
    libvo-amrwbenc-dev libvorbis-dev libvpl-dev libvpx-dev libx264-dev libx265-dev
    libxcb-shape0-dev libxcb-shm0-dev libxcb-xfixes0-dev libxvidcore-dev libzmq3-dev
    libzvbi-dev ocl-icd-opencl-dev
)

edit() {
    local file="$1" expr="$2" before
    before="$(sha256sum "$file")"
    sed -i -E "$expr" "$file"
    [ "$(sha256sum "$file")" != "$before" ] || { echo "ffmpeg: '$expr' changed nothing in $file" >&2; exit 1; }
}

mkdir -p "$WORK/lists/partial" "$OUT"
cat >"$WORK/sources.list" <<EOF
deb-src https://deb.debian.org/debian trixie main
deb-src https://security.debian.org/debian-security trixie-security main
EOF
APT=(-o "Dir::Etc::SourceList=$WORK/sources.list" -o Dir::Etc::SourceParts=- -o "Dir::State::Lists=$WORK/lists" -o APT::Sandbox::User=root)
apt-get "${APT[@]}" update -qq
SRC_VERSION="$(apt-cache "${APT[@]}" showsrc ffmpeg | sed -n 's/^Version: //p' | sort -V | tail -n1)"
[ -n "$SRC_VERSION" ] || { echo "ffmpeg: no source package found" >&2; exit 1; }
KEY="$( (echo "$SRC_VERSION"; cat "$HERE/build.sh") | sha256sum | cut -d' ' -f1)"
if [ "$FORCE" = --key ]; then
    echo "$KEY"
    exit 0
fi

if [ "$FORCE" != --force ] && [ "$(cat "$OUT/.key" 2>/dev/null)" = "$KEY" ] && ls "$OUT"/*.deb >/dev/null 2>&1; then
    echo "reusing ffmpeg $SRC_VERSION$SUFFIX"
    exit 0
fi

echo "building ffmpeg $SRC_VERSION$SUFFIX, log in $WORK/build.log"
rm -rf "$WORK/src" "$WORK/dl" "$OUT" "$WORK"/*.deb "$WORK"/*.changes "$WORK"/*.buildinfo
mkdir -p "$WORK/dl" "$OUT"
(cd "$WORK/dl" && apt-get "${APT[@]}" source --download-only -qq "ffmpeg=$SRC_VERSION")
dpkg-source -x "$WORK"/dl/ffmpeg_*.dsc "$WORK/src" >/dev/null 2>&1
cd "$WORK/src"

for f in "${DISABLE[@]}"; do
    sed -i -E "s/--enable-$f([[:space:]\\\\]|\$)/--disable-$f\\1/g" debian/rules
done
if grep -nE -- "--enable-($(IFS='|'; echo "${DISABLE[*]}"))([[:space:]\\\\]|\$)" debian/rules; then
    echo "ffmpeg: some dropped features are still enabled" >&2
    exit 1
fi
edit debian/rules "s/^FLAVORS = standard static\$/FLAVORS = standard/"
edit debian/rules "s/^CONFIG_standard = --enable-shared\$/CONFIG_standard = --enable-shared $EXTRA_CONFIG/"
for f in debian/*-dev.install; do
    sed -i '/\.a$/d' "$f"
done
for p in "${STRIP_DEPS[@]}"; do
    sed -i -E "/^ $p([[:space:],(<[|]|\$)/d" debian/control
done

DATE="$(dpkg-parsechangelog -S Date)"
{
    printf 'ffmpeg (%s%s) trixie; urgency=medium\n\n  * Mio build with fewer external libraries.\n\n -- Mio <mio@localhost>  %s\n\n' \
        "$SRC_VERSION" "$SUFFIX" "$DATE"
    cat debian/changelog
} >debian/changelog.new
mv debian/changelog.new debian/changelog

export DEBIAN_FRONTEND=noninteractive
apt-get update -qq
apt-get build-dep -y -qq --arch-only -P pkg.ffmpeg.noextra --no-install-recommends ./ >"$WORK/deps.log" 2>&1 || { tail -n 30 "$WORK/deps.log"; exit 1; }

export DEB_BUILD_OPTIONS="nocheck nodoc noddebs parallel=$(nproc)"
export DEB_BUILD_PROFILES="pkg.ffmpeg.noextra"
dpkg-buildpackage -B -us -uc >"$WORK/build.log" 2>&1 || { tail -n 60 "$WORK/build.log"; exit 1; }

for deb in "$WORK"/*.deb; do
    case "$(dpkg-deb -f "$deb" Package)" in
    lib*-dev | *-extra*) ;;
    lib*) cp "$deb" "$OUT/" ;;
    esac
done
{
    sed -n 's/^#define FFMPEG_CONFIGURATION "\(.*\)"$/\1/p' debian/standard/config.h \
        | tr ' ' '\n' | grep -v -- '^--extra-version=' | sed 's/^/configure /'
    grep '^CONFIG_[A-Z0-9_]*=yes$' debian/standard/ffbuild/config.mak | sed 's/=yes$//' | sort
} >"$OUT/components.txt"
echo "$KEY" >"$OUT/.key"
echo "built ffmpeg $SRC_VERSION$SUFFIX into $OUT"
