#!/bin/sh
# Build the TM5 and i386 C1MSX machines from a verified release.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
work=$here/../../../target/vaio-tm5-qemu
version=11.1.0
archive=qemu-$version.tar.xz
sha=6ee1d1a61f68212476b27108c26da5f449dc09b626d42f8279ba0dc2e08fa858
mkdir -p "$work"
cd "$work"
work=$(pwd -P)
if [ ! -f "$archive" ]; then
    curl --fail --location --retry 2 -o "$archive.part" "https://download.qemu.org/$archive"
    mv "$archive.part" "$archive"
fi
printf '%s  %s\n' "$sha" "$archive" | shasum -a 256 -c -
series=$(shasum -a 256 "$here/0001-native-tm5.patch" | cut -d' ' -f1)
source_dir=qemu-$version
if [ ! -d "$source_dir" ]; then
    tar -xf "$archive"
    (cd "$source_dir" &&
        GIT_CEILING_DIRECTORIES="$work" git apply --no-index "$here/0001-native-tm5.patch")
    printf '%s\n' "$series" > tm5-series
fi
if [ "$(cat tm5-series 2>/dev/null || true)" != "$series" ]; then
    echo "Source or patch changed. Move the prior build out of $work first." >&2
    exit 1
fi

mkdir -p "$source_dir/build"
cd "$source_dir/build"
if [ ! -f build.ninja ]; then
    ../configure --target-list=tm5-softmmu,i386-softmmu --enable-tcg --disable-hvf \
        --disable-docs --disable-tools --disable-fdt \
        --disable-guest-agent --disable-capstone --disable-slirp --disable-curl \
        --disable-gnutls --disable-nettle --disable-sdl --disable-gtk --disable-vnc \
        --disable-libusb --disable-usb-redir --disable-spice --disable-opengl \
        --disable-zstd --disable-bzip2 --disable-lzo --disable-snappy --disable-libssh \
        --disable-libnfs --disable-vde --disable-coreaudio --disable-vmnet \
        --disable-lzfse --disable-werror
fi
ninja -j "${JOBS:-12}" qemu-system-tm5 qemu-system-i386
python3 -B "$here/compare.py" "$PWD/qemu-system-tm5"
if [ -n "${VAIO_CMS_EVIDENCE:-}" ]; then
    python3 -B "$here/boot_sony.py" "$PWD/qemu-system-i386"
    python3 -B "$here/boot_tm5.py" "$PWD/qemu-system-tm5"
fi
