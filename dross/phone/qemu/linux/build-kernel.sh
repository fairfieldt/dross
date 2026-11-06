#!/bin/bash
# Builds the cross-check's kernel and initramfs on an x86_64 machine, into WORK/out.
# Usage: build-kernel.sh WORK, where WORK holds linux/ at 5619b098e2fb, tools/gcc from
# kernel.org's crosstool, and tools/root with flex, bison, bc and m4 unpacked from
# Debian packages. See this directory's README section in ../README.md.
set -eux
work=$1
here=$(cd "$(dirname "$0")" && pwd)
export PATH=$work/tools/gcc/bin:$work/tools/root/usr/bin:$PATH
export BISON_PKGDATADIR=$work/tools/root/usr/share/bison
export M4=$work/tools/root/usr/bin/m4
kmake() {
    nice -n 19 make -C "$work/linux" O="$work/build" ARCH=arm64 \
        CROSS_COMPILE=aarch64-linux- -j"${JOBS:-12}" "$@"
}
mkdir -p "$work/out"
kmake defconfig
"$work/linux/scripts/kconfig/merge_config.sh" -m -O "$work/build" "$work/build/.config" \
    "$here/kernel.config"
# Other platforms' drivers only cost build time.
grep -E '^config ARCH_' "$work/linux/arch/arm64/Kconfig.platforms" | awk '{print $2}' |
    grep -v '^ARCH_QCOM$' | while read -r name; do
        "$work/linux/scripts/config" --file "$work/build/.config" --disable "$name"
    done
kmake olddefconfig
kmake Image headers
cp "$work/build/arch/arm64/boot/Image" "$work/out/Image"
cp "$work/build/.config" "$work/out/kernel.config"
aarch64-linux-gcc -static -nostdlib -Os -s -fno-asynchronous-unwind-tables -fno-ident \
    -I "$work/build/usr/include" -include "$work/linux/tools/include/nolibc/nolibc.h" \
    "$here/init.c" -lgcc -o "$work/out/init"
(cd "$work/out" && echo init | cpio -o -H newc --quiet > ramdisk)
echo KERNEL-BUILD-DONE
