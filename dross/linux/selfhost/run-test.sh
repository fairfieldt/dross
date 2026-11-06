#!/bin/sh
# Boots a root on disk holding Rust, a C compiler and this source, under the Unix kernel, running linux/selfhost/tests/SCRIPT:
#   linux/selfhost/run-test.sh SCRIPT [ARGS...]      the log is target/selfhost/SCRIPT.log; the disk stays in target/selfhost/root.img
# KERNEL=FILE boots that kernel instead of the one built here. SSH_PORT forwards that port of the tailnet address here to the
# guest's port 22. Needs the staged Unix userland (unix/stage-hw.py),
# linux/selfhost/fetch.py and linux/selfhost/stage-source.sh. Run it on a machine with KVM.
set -eu
cd "$(dirname "$0")/../.."
script=$1
shift
d=target/selfhost
rm -rf "$d/extra"
mkdir -p "$d/extra/test" "$d/extra/work/tmp" "$d/extra/etc"
cp linux/selfhost/tests/* "$d/extra/test/"
cp -R linux/selfhost/work/. "$d/extra/work/"
cp unix/target/native/x86_64-unknown-none/release/unix-nic unix/target/native/x86_64-unknown-none/release/unix-netd target/linux/
printf '127.0.0.1 localhost\n::1 localhost\n' > "$d/extra/etc/hosts"
printf 'nameserver 10.0.2.3\n' > "$d/extra/etc/resolv.conf"
python3 linux/mkroot.py "$d/root.img" "${ROOT_MIB:-8192}" target/linux/rootfs.tar "$d/rust.tar" "$d/nightly.tar" "$d/zig.tar" "$d/alpine-cc.tar" "$d/cli" "$d/source" "$d/extra"
limit=${TIMEOUT:-1800}
cat > "$d/init.conf" <<CONF
check-timeout $((limit * 1000 - 20000))
channel disk
channel rootup
channel ethernet
channel netready
netservice net
native unix-nic @ethernet=ethernet
native unix-netd @ethernet=ethernet @net=service @netready=ready
native usbd @disk=block
native fsd @disk=block @rootfs=service @rootup=ready %writable=1 %epoch=\$boot-epoch
root rootfs rootup 60000
wait netready 60000
check /bin/sh 0 /test/$script $*
reboot
CONF
export KERNEL_FEATURES=unix PROFILE=release INIT_CONF="$d/init.conf"
BUILD_ONLY=1 ./run-qemu.sh
[ -z "${KERNEL:-}" ] || cp "$KERNEL" target/esp/dross.elf
log="$d/$script.log"
status=0
forward=${SSH_PORT:+,hostfwd=tcp:$(tailscale ip -4 | head -1):$SSH_PORT-:22}
PREBUILT=1 SMP=${SMP:-8} MEM=${MEM:-32G} TIMEOUT=$limit ./run-qemu.sh \
    -drive if=none,id=stick,format=raw,file="$d/root.img" -device usb-storage,bus=xhci.0,drive=stick \
    -netdev "user,id=net0$forward" -device e1000,netdev=net0 > "$log" 2>&1 || status=$?
grep -E "LADDER|: panic:|init: checks|init: all checks|qemu: " "$log" | grep -v test-gpud | cut -c1-170 | tail -"${LINES_SHOWN:-40}"
exit $status
