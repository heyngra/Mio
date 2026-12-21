#!/bin/sh
set -eu

root=${1:?image root is required}
cache=${2:?firmware cache directory is required}
version=2026.09.2
bundle=sof-bin-$version
sha256=5f7bc30b2b5c1e6b0da55a33fc44e2b7f56ae9b06952edcde614f51ef6b943e1

mkdir -p "$cache"
stage=$(mktemp -d "$cache/.sof.XXXXXXXX")
trap 'rm -rf -- "$stage"' EXIT

verify() {
    printf '%s  %s\n' "$sha256" "$1" | sha256sum --check --status
}

archive=$cache/$bundle.tar.gz
if [ ! -f "$archive" ] || ! verify "$archive"; then
    curl --fail --location --retry 3 --silent --show-error \
        "https://github.com/thesofproject/sof-bin/releases/download/v$version/$bundle.tar.gz" \
        --output "$stage/$bundle.tar.gz"
    if ! verify "$stage/$bundle.tar.gz"; then
        echo "SOF $version archive checksum mismatch" >&2
        exit 1
    fi
    mv -f "$stage/$bundle.tar.gz" "$archive"
fi

tar -xzf "$archive" -C "$stage" --no-same-owner \
    --exclude="$bundle/tools" \
    --exclude="$bundle/sof/community" \
    --exclude="$bundle/sof-ipc4/*/community" \
    --exclude="$bundle/sof-ipc4-lib/*/community" \
    "$bundle/LICENCE.Intel" \
    "$bundle/LICENCE.NXP" \
    "$bundle/sof" \
    "$bundle/sof-ipc4" \
    "$bundle/sof-ipc4-lib" \
    "$bundle/sof-ipc4-tplg" \
    "$bundle/sof-ace-tplg" \
    "$bundle/sof-tplg"

firmware=$root/usr/lib/firmware/intel
install -d "$firmware"
rm -rf -- \
    "$firmware/sof" \
    "$firmware/sof-ipc4" \
    "$firmware/sof-ipc4-lib" \
    "$firmware/sof-ipc4-tplg" \
    "$firmware/sof-ace-tplg" \
    "$firmware/sof-tplg"

cp -a \
    "$stage/$bundle/sof" \
    "$stage/$bundle/sof-ipc4" \
    "$stage/$bundle/sof-ipc4-lib" \
    "$stage/$bundle/sof-ipc4-tplg" \
    "$stage/$bundle/sof-ace-tplg" \
    "$stage/$bundle/sof-tplg" \
    "$firmware/"

# Drop empty platform dirs left behind in sof-ipc4-lib after excluding community/.
find "$firmware/sof-ipc4-lib" -mindepth 1 -type d -empty -delete

install -Dm644 "$stage/$bundle/LICENCE.Intel" \
    "$root/usr/share/licenses/mio-sof/LICENCE.Intel"
install -Dm644 "$stage/$bundle/LICENCE.NXP" \
    "$root/usr/share/licenses/mio-sof/LICENCE.NXP"
echo "Installed signed SOF $version firmware and topologies"
