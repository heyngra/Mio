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

tar -xzf "$archive" -C "$stage" --wildcards \
    "$bundle/LICENCE.Intel" \
    "$bundle/sof-ipc4/ptl/intel-signed/sof-ptl.ri" \
    "$bundle/sof-ipc4-tplg/sof-ptl-*.tplg" \
    "$bundle/sof-ipc4-tplg/sof-sdca-*.tplg" \
    "$bundle/sof-ipc4-tplg/sof-sdw-generic.tplg" \
    "$bundle/sof-ipc4-tplg/sof-hdmi-pcm5-*.tplg" \
    "$bundle/sof-ipc4-tplg/sof-uaol-*.tplg" \
    "$bundle/sof-ipc4-tplg/sof-dmic-*.tplg"

firmware=$root/usr/lib/firmware/intel
install -Dm644 "$stage/$bundle/sof-ipc4/ptl/intel-signed/sof-ptl.ri" \
    "$firmware/sof-ipc4/ptl/sof-ptl.ri"
install -d "$firmware/sof-ipc4-tplg"
install -m644 "$stage/$bundle/sof-ipc4-tplg/"*.tplg "$firmware/sof-ipc4-tplg/"
install -Dm644 "$stage/$bundle/LICENCE.Intel" \
    "$root/usr/share/licenses/mio-sof/LICENCE.Intel"
echo "Installed SOF $version Panther Lake firmware and SoundWire topologies"
