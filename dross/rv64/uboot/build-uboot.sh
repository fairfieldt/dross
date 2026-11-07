#!/bin/sh
# Build the network-boot U-Boot from the official repository; README.md lists the tools.
# Usage: build-uboot.sh WORK; the Image ends up at WORK/out/u-boot-netboot.Image.
# WORK needs tools/gcc-14.2.0-nolibc (kernel.org crosstool) and tools/root
# (bison and flex unpacked from Debian packages, nothing installed).
set -eu
work=$1
here=$(cd "$(dirname "$0")" && pwd)
tag=v2026.10
commit=5508406582f6f7120dce0c4b3059819a41788db2
src=$work/src/u-boot
[ -d "$src" ] || git clone --depth 1 --branch "$tag" https://source.denx.de/u-boot/u-boot.git "$src"
[ "$(git -C "$src" rev-parse HEAD)" = "$commit" ] || { echo "unexpected U-Boot commit" >&2; exit 1; }
# The board selects its SPI flash environment; this stage keeps it in RAM only.
# Binman packs SPL's FIT, which this stage doesn't have.
git -C "$src" checkout -q -- board/sifive/unmatched/Kconfig drivers/net/macb.c
git -C "$src" apply "$here/keep-link.patch"
sed -i -e '/select ENV_IS_IN_SPI_FLASH/d' -e '/select BINMAN/d' "$src/board/sifive/unmatched/Kconfig"
export PATH="$work/tools/gcc-14.2.0-nolibc/riscv64-linux/bin:$work/tools/root/usr/bin:$PATH"
export BISON_PKGDATADIR="$work/tools/root/usr/share/bison" M4=/usr/bin/m4
build=$work/build
out=$work/out
rm -rf "$build"; mkdir -p "$build" "$out"
m() { make -C "$src" O="$build" CROSS_COMPILE=riscv64-linux- "$@"; }
m sifive_unmatched_defconfig >/dev/null
(cd "$src" && KCONFIG_CONFIG="$build/.config" scripts/kconfig/merge_config.sh -m "$build/.config" "$here/uboot.config" ${UBOOT_EXTRA_CONFIG:+"$UBOOT_EXTRA_CONFIG"}) >/dev/null
m olddefconfig >/dev/null
# Fail if an option in the fragment did not survive Kconfig's dependencies.
fail=0
while read -r line; do
  case "$line" in
    CONFIG_*=*|"# CONFIG_"*" is not set")
      case "$line" in
        "# "*) name=${line#"# "}; name=${name%" is not set"}; grep -q "^$name=" "$build/.config" && { echo "still set: $name" >&2; fail=1; } ;;
        *) grep -qxF "$line" "$build/.config" || { echo "not applied: $line" >&2; fail=1; } ;;
      esac ;;
  esac
done < "$here/uboot.config"
[ "$fail" = 0 ]
m -j"$(nproc)" u-boot-dtb.bin
python3 "$here/wrap_image.py" "$build/u-boot-dtb.bin" "$out/u-boot-netboot.Image"
cp "$build/.config" "$out/u-boot-netboot.config"
sha256sum "$out/u-boot-netboot.Image"
