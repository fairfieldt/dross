#!/bin/sh
# Build the Unmatched's card firmware from the official repositories, pinned: OpenSBI (fw_dynamic.bin) with reboot
# through the DA9063 PMIC and no power-off (no-power-off.patch, and no GPIO power-off driver), and U-Boot proper with
# its tree (u-boot-nodtb.bin, dt.dtb; u-boot-dtb.bin to start from RAM). README.md says how they go on the card.
# Usage: build.sh WORK; everything ends up in WORK/out/. Run on a Linux x86_64 host with bison and flex.
set -eu
work=$(mkdir -p "$1" && cd "$1" && pwd)
here=$(cd "$(dirname "$0")" && pwd)
tag=v1.9
commit=cbf9f6734dd85a982c63e3cb5db7ffe09da839ca
# The cross compiler rv64/uboot/README.md pins, through the input store (tools/pinned.py).
gcc_url=https://mirrors.edge.kernel.org/pub/tools/crosstool/files/bin/x86_64/14.2.0/x86_64-gcc-14.2.0-nolibc-riscv64-linux.tar.xz
gcc_sha=8c8d2fc9744a498e790fd19f887e6445ceb2b4f8237977e449e9d5c6fc17e42f
if [ ! -x "$work/tools/gcc-14.2.0-nolibc/riscv64-linux/bin/riscv64-linux-gcc" ]; then
  mkdir -p "$work/tools"
  python3 -c 'import sys; sys.path.insert(0, sys.argv[1]); import pinned; pinned.fetch(sys.argv[2], sys.argv[3], sys.argv[4])' \
    "$here/../../tools" "$gcc_url" "$gcc_sha" "$work/tools/gcc.tar.xz"
  tar -xf "$work/tools/gcc.tar.xz" -C "$work/tools"
fi
src=$work/src/opensbi
[ -d "$src" ] || git clone -q https://github.com/riscv-software-src/opensbi.git "$src"
git -C "$src" checkout -q --force "$commit"
[ "$(git -C "$src" rev-parse HEAD)" = "$commit" ] || { echo "unexpected OpenSBI commit" >&2; exit 1; }
git -C "$src" clean -q -ffdx
git -C "$src" apply "$here/no-power-off.patch"
# The generic platform's configuration without the GPIO power-off driver: the board's tree has a gpio-poweroff line.
sed '/^CONFIG_FDT_RESET_GPIO=/d' "$src/platform/generic/configs/defconfig" > "$src/platform/generic/configs/dross_defconfig"
echo '# CONFIG_FDT_RESET_GPIO is not set' >> "$src/platform/generic/configs/dross_defconfig"
export PATH="$work/tools/gcc-14.2.0-nolibc/riscv64-linux/bin:$PATH"
make -C "$src" -j"$(nproc)" CROSS_COMPILE=riscv64-linux- PLATFORM=generic PLATFORM_DEFCONFIG=dross_defconfig \
  FW_TEXT_START=0x80000000 >/dev/null
grep -q '^# CONFIG_FDT_RESET_GPIO is not set' "$src/build/platform/generic/kconfig/.config" || { echo "GPIO power-off still built" >&2; exit 1; }
mkdir -p "$work/out"
cp "$src/build/platform/generic/firmware/fw_dynamic.bin" "$work/out/fw_dynamic.bin"

# U-Boot proper: the board's defconfig, without binman (this builds no SPL FIT; firmware.py make-itb edits the card's)
# and without the host tools that need OpenSSL or GnuTLS. The commit rv64/uboot/build-uboot.sh pins.
uboot_tag=v2026.10
uboot_commit=5508406582f6f7120dce0c4b3059819a41788db2
usrc=$work/src/u-boot
[ -d "$usrc" ] || git clone -q --depth 1 --branch "$uboot_tag" https://source.denx.de/u-boot/u-boot.git "$usrc"
[ "$(git -C "$usrc" rev-parse HEAD)" = "$uboot_commit" ] || { echo "unexpected U-Boot commit" >&2; exit 1; }
git -C "$usrc" checkout -q -- board/sifive/unmatched/Kconfig
sed -i -e '/select BINMAN/d' "$usrc/board/sifive/unmatched/Kconfig"
# Reproducible: U-Boot embeds its build time.
export SOURCE_DATE_EPOCH="$(git -C "$usrc" log -1 --format=%ct)"
ubuild=$work/build-uboot
rm -rf "$ubuild"
m() { make -C "$usrc" O="$ubuild" CROSS_COMPILE=riscv64-linux- "$@"; }
m sifive_unmatched_defconfig >/dev/null
"$usrc/scripts/config" --file "$ubuild/.config" -d TOOLS_LIBCRYPTO -d TOOLS_KWBIMAGE -d TOOLS_MKEFICAPSULE
m olddefconfig >/dev/null
for option in CONFIG_RISCV_SMODE=y CONFIG_RISCV_TIMER=y CONFIG_OF_SEPARATE=y CONFIG_MMC_WRITE=y; do
  grep -qx "$option" "$ubuild/.config" || { echo "U-Boot lacks $option" >&2; exit 1; }
done
m -j"$(nproc)" u-boot-nodtb.bin u-boot-dtb.bin >/dev/null
cp "$ubuild/u-boot-nodtb.bin" "$ubuild/u-boot-dtb.bin" "$ubuild/dts/dt.dtb" "$ubuild/.config" "$work/out/"
mv "$work/out/.config" "$work/out/u-boot.config"
cd "$work/out" && sha256sum fw_dynamic.bin u-boot-nodtb.bin u-boot-dtb.bin dt.dtb
