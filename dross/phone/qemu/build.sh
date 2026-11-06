#!/bin/sh
# Builds QEMU v11.1.0 plus patches/ in dross/target/qemu, which is disposable.
# The Mac build has no TCG, so it cannot run anything but HVF.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
tree=$here/../../target/qemu

if [ ! -d "$tree/.git" ]; then
    mkdir -p "$(dirname "$tree")"
    git clone --depth 1 --branch v11.1.0 https://gitlab.com/qemu-project/qemu.git "$tree"
fi

cd "$tree"
series=$(cat "$here"/patches/*.patch | shasum -a 256 | cut -d' ' -f1)
if [ "$(cat .git/sdm845-series 2>/dev/null)" != "$series" ]; then
    git am --abort 2>/dev/null || true
    git checkout -q --force --detach v11.1.0
    git clean -qfd --exclude=build
    git -c user.name=sdm845-lite -c user.email=sdm845-lite@invalid am -q "$here"/patches/*.patch
    echo "$series" > .git/sdm845-series
fi

common="--target-list=aarch64-softmmu --without-default-devices --disable-docs --disable-tools
    --disable-guest-agent --disable-capstone --disable-slirp --disable-curl --disable-gnutls
    --disable-nettle --disable-sdl --disable-gtk --disable-vnc --disable-libusb --disable-usb-redir
    --disable-spice --disable-virglrenderer --disable-opengl --disable-zstd --disable-bzip2
    --disable-lzo --disable-snappy --disable-libssh --disable-libnfs --disable-vde"
case $(uname) in
Darwin) accel="--enable-hvf --disable-tcg --disable-coreaudio --disable-vmnet --disable-lzfse" ;;
*) accel="--enable-tcg" ;;
esac

mkdir -p build
cd build
if [ ! -f build.ninja ]; then
    # shellcheck disable=SC2086 # the option lists are meant to split
    ../configure $common $accel
fi
ninja qemu-system-aarch64

if [ "$(uname)" = Darwin ]; then
    codesign --force --sign - --entitlements ../accel/hvf/entitlements.plist qemu-system-aarch64
    codesign -d --entitlements - qemu-system-aarch64 2>/dev/null | grep -q com.apple.security.hypervisor
fi
