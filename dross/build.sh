#!/bin/sh
# Builds the loader and the kernel and lays out an EFI system partition in target/esp:
#   EFI/BOOT/BOOTX64.EFI  the loader
#   dross.elf             the kernel
#   modules/              user programs the kernel starts or hands to init (and Oscar's desktop)
# PROFILE=release for an optimized build.
set -eu
cd "$(dirname "$0")"
PROFILE=${PROFILE:-debug}
flag=""
[ "$PROFILE" = release ] && flag=--release
cargo build -p dross-boot --target x86_64-unknown-uefi $flag
# Unix policy runs in the unixd module; KERNEL_FEATURES selects optional kernel diagnostics.
cargo build -p dross --target x86_64-unknown-none $flag ${KERNEL_FEATURES:+--features dross/$KERNEL_FEATURES}
cargo build -p init -p selftest -p pcid -p edutest -p usbd -p fsd -p dross-serviced -p dross-unixd --target x86_64-unknown-none $flag
# This native C fixture checks the public protocol without a Rust runtime.
OUT="$PWD/target/c-api-test" ./user/c-api-test/build.sh >&2
# Oscar's desktop (desktop/README.md): its own workspace.
cargo build --manifest-path desktop/Cargo.toml -p oscar-desktop-native --features native --bins --target x86_64-unknown-none $flag
cargo build --manifest-path desktop/Cargo.toml -p oscar-trash --features app --bins --target x86_64-unknown-none $flag
cargo build --manifest-path desktop/Cargo.toml -p oscar-keyboard --features native --bins --target x86_64-unknown-none $flag
cargo build --manifest-path desktop/Cargo.toml -p oscar-chat --no-default-features --features gui --bin oscar-chat-gui --target x86_64-unknown-none $flag
esp=target/esp
rm -rf "$esp"
mkdir -p "$esp/EFI/BOOT"
cp "target/x86_64-unknown-uefi/$PROFILE/dross-boot.efi" "$esp/EFI/BOOT/BOOTX64.EFI"
cp "target/x86_64-unknown-none/$PROFILE/dross" "$esp/dross.elf"
mkdir -p "$esp/modules"
cp target/c-api-test/c-api-test "$esp/modules/c-api-test"
# linux/rwfs/native-files-test.py's program, which it builds.
[ -n "${FILETEST:-}" ] && cp "target/x86_64-unknown-none/$PROFILE/filetest" "$esp/modules/filetest"
for m in oscar-session oscar-windowd oscar-terminal trash oscar-chat-gui oscar-keyboard; do
    cp "desktop/target/x86_64-unknown-none/$PROFILE/$m" "$esp/modules/$m"
done
# The toolkit's fonts, read-only memory objects programs get as file/NAME.
cp desktop/fonts/*.ttf "$esp/modules/"
# Linux programs and their files, if build-linux.sh made them.
if [ -d target/linux ]; then
    cp target/linux/* "$esp/modules/"
fi
# After those: unix/stage-hw.py leaves a unixd there, which may be older than what was just built.
for m in init selftest pcid edutest usbd fsd serviced unixd; do
    cp "target/x86_64-unknown-none/$PROFILE/$m" "$esp/modules/$m"
done
# What init starts (INIT_CONF, e.g. linux/qemu-init.conf for run-qemu.sh).
if [ -n "${INIT_CONF:-}" ]; then
    cp "$INIT_CONF" "$esp/modules/init.conf"
    # Fail on a channel, bootstrap or broker capacity it exceeds, before booting it.
    python3 user/init/tools/init_conf_check.py "$esp/modules/init.conf" >&2
fi
# NETBOOT=1: also target/netboot/dross.efi, the loader with the kernel and modules (stripped) built in, for
# booting over the network (README, "Network boot").
if [ -n "${NETBOOT:-}" ]; then
    objcopy=$(ls "$(rustc --print sysroot)"/lib/rustlib/*/bin/llvm-objcopy | head -1)
    rm -rf target/netboot/files
    mkdir -p target/netboot/files
    cp "$esp/dross.elf" "$esp"/modules/* target/netboot/files/
    for f in target/netboot/files/*; do
        if [ "$(head -c 4 "$f" | od -An -tx1 | tr -d ' ')" = 7f454c46 ]; then
            "$objcopy" --strip-all "$f"
        fi
    done
    python3 - target/netboot/files target/netboot/bundle <<'PY'
import os, struct, sys
src, out = sys.argv[1:]
with open(out, "wb") as f:
    f.write(b"DROSSBND")
    for name in sorted(os.listdir(src)):
        data = open(os.path.join(src, name), "rb").read()
        f.write(struct.pack("<H", len(name)) + name.encode() + struct.pack("<Q", len(data)) + data)
    f.write(struct.pack("<H", 0))
PY
    DROSS_BUNDLE="$PWD/target/netboot/bundle" cargo build -p dross-boot --target x86_64-unknown-uefi $flag --features bundle \
        --target-dir target/netboot/cargo
    cp "target/netboot/cargo/x86_64-unknown-uefi/$PROFILE/dross-boot.efi" target/netboot/dross.efi
    ls -l target/netboot/dross.efi
fi
echo "$esp"
