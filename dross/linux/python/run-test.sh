#!/bin/sh
# Boots Alpine's CPython on a root on disk, under the Unix kernel, running linux/python/tests/SCRIPT:
#   linux/python/run-test.sh SCRIPT [ARGS...]      the log is target/python/SCRIPT.log
# REMOTE=HOST:DIRECTORY builds here and boots there, for a machine with QEMU and no Rust.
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
printf 'nameserver 127.0.0.1\n' > "$d/extra/etc/resolv.conf"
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
devices="-drive if=none,id=stick,format=raw,file=$d/root.img -device usb-storage,bus=xhci.0,drive=stick
    -netdev user,id=net0 -device e1000,netdev=net0"
export KERNEL_FEATURES=unix PROFILE=${PROFILE:-release} INIT_CONF="$d/init.conf"
smp=${SMP:-4} mem=${MEM:-2G} limit=${TIMEOUT:-300}
if [ -n "${REMOTE:-}" ]; then
    host=${REMOTE%%:*} there=${REMOTE#*:}
    BUILD_ONLY=1 ./run-qemu.sh
    ssh "$host" "rm -rf $there/target/esp && mkdir -p $there/target/esp $there/$d $there/stability"
    lan-copy target/esp/ "$host:$there/target/esp/"
    lan-copy "$d/root.img" "$host:$there/$d/"
    lan-copy run-qemu.sh "$host:$there/"
    lan-copy stability/watch.py "$host:$there/stability/"
    ssh "$host" "cd $there && PREBUILT=1 ACCEL=${ACCEL:-} SMP=$smp MEM=$mem TIMEOUT=$limit bash run-qemu.sh" $devices > "$log" 2>&1 || status=$?
else
    SMP=$smp MEM=$mem TIMEOUT=$limit ./run-qemu.sh $devices > "$log" 2>&1 || status=$?
fi
grep -E "python3:|/usr/bin/python3|not supported|init: checks|init: all checks|panic|qemu: " "$log" | grep -v "boot/src" | cut -c1-170 | tail -${LINES_SHOWN:-40}
exit $status
