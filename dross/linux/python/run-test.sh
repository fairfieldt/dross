#!/bin/sh
# Boots Alpine's CPython on a root on disk, under the Unix kernel, running linux/python/tests/SCRIPT:
#   linux/python/run-test.sh SCRIPT [ARGS...]      the log is target/python/SCRIPT.log
# Needs the staged Unix userland (unix/stage-hw.py) for the root's files, and unix/build.sh for the network.
set -eu
cd "$(dirname "$0")/../.."
script=$1
shift
d=target/python
python3 linux/python/fetch-alpine.py
rm -rf "$d/extra"
mkdir -p "$d/extra/test"
cp linux/python/tests/* "$d/extra/test/"
cp unix/target/native/x86_64-unknown-none/release/unix-nic unix/target/native/x86_64-unknown-none/release/unix-netd target/linux/
mkdir -p "$d/extra/etc"
printf '127.0.0.1 localhost\n::1 localhost\n' > "$d/extra/etc/hosts"
python3 linux/mkroot.py "$d/root.img" 1024 target/linux/rootfs.tar "$d/alpine-python.tar" "$d/extra"
cat > "$d/init.conf" <<CONF
check-timeout ${CHECK_MS:-600000}
channel disk
channel rootup
channel ethernet
channel netready
netservice net
native unix-nic @ethernet=ethernet
native unix-netd @ethernet=ethernet @net=service @netready=ready
native usbd @disk=block
native fsd @disk=block @rootfs=service @rootup=ready %writable=1 %epoch=\$boot-epoch
root rootfs rootup 30000
wait netready 60000
check /usr/bin/python3 0 /test/$script $*
reboot
CONF
log="$d/$script.log"
status=0
KERNEL_FEATURES=unix PROFILE=${PROFILE:-release} SMP=${SMP:-4} MEM=${MEM:-2G} TIMEOUT=${TIMEOUT:-300} INIT_CONF="$d/init.conf" ./run-qemu.sh \
    -drive if=none,id=stick,format=raw,file="$d/root.img" -device usb-storage,bus=xhci.0,drive=stick \
    -netdev user,id=net0 -device e1000,netdev=net0 > "$log" 2>&1 || status=$?
grep -E "python3:|/usr/bin/python3|not supported|init: checks|init: all checks|panic|qemu: " "$log" | grep -v "boot/src" | cut -c1-170 | tail -${LINES_SHOWN:-40}
exit $status
