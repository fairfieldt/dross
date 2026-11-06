#!/bin/sh
# fsd on ufsd on QEMU's `-device ufs`, under KVM: reads and writes ext4 over two boots, proves the filesystem with Linux's
# e2fsck, and proves nothing else on four logical units changed. QEMU's model is independent of this driver but it is not
# silicon: no PHY, no gear switching, no timing, and caches can't go wrong.
#
# Writes only disposable images under target/ufsd-qemu. From `dross`: user/ufsd/tests/qemu-test.sh [PHASE...]
# PHASE: check refuse boundary write verify readonly (all by default). KVM is required: never TCG.
set -eu
cd "$(dirname "$0")/../../.."
[ -w /dev/kvm ] || { echo "qemu-test: needs KVM" >&2; exit 1; }
mkfs=${MKFS_EXT4:-$(command -v mkfs.ext4 || echo /usr/sbin/mkfs.ext4)}
e2fsck=${E2FSCK:-$(command -v e2fsck || echo /usr/sbin/e2fsck)}
phases=${*:-check refuse boundary write verify readonly}
d=$PWD/target/ufsd-qemu
export KERNEL_FEATURES=unix PROFILE=${PROFILE:-release} SMP=${SMP:-4} MEM=${MEM:-4G} TIMEOUT=${TIMEOUT:-300}

prepare() {
    rm -rf "$d"
    mkdir -p "$d/tree/test/a/b/c"
    echo "hello from ext4" > "$d/tree/test/hello.txt"
    ln -s hello.txt "$d/tree/test/link"
    i=1
    while [ $i -le 300 ]; do echo $i > "$d/tree/test/a/b/c/f$i"; i=$((i + 1)); done
    head -c 20000000 /dev/urandom > "$d/tree/test/random.bin"
    sum=$(sha256sum "$d/tree/test/random.bin" | cut -c1-64)
    cat > "$d/tree/test/boundary.sh" <<CHECK
set -e
[ "\$(cat /disk/test/hello.txt)" = "hello from ext4" ]
[ "\$(cat /disk/test/link)" = "hello from ext4" ]
[ "\$(ls /disk/test/a/b/c | wc -l)" = 300 ]
[ "\$(cat /disk/test/a/b/c/f123)" = 123 ]
[ "\$(sha256sum /disk/test/random.bin | cut -c1-64)" = $sum ]
echo written > /disk/boundary
sync
echo "disk test: ok"
CHECK
    cat > "$d/tree/test/read-after.sh" <<CHECK
set -e
[ "\$(sha256sum /disk/test/random.bin | cut -c1-64)" = $sum ]
[ "\$(cat /disk/persist/renamed)" = per ]
! touch /disk/test/new 2>/dev/null
echo "disk read after: ok"
CHECK
    cp linux/disk-write.sh "$d/tree/test/write.sh"
    cp linux/disk-verify.sh "$d/tree/test/verify.sh"
    "$mkfs" -q -b 4096 -O ^orphan_file,^metadata_csum_seed -L ufsd -d "$d/tree" "$d/fs.img" 64M
    python3 -I user/ufsd/tests/make-luns.py "$d"
    zig cc -target x86_64-linux-musl -static -O2 -UNDEBUG -pthread linux/disk-write-test.c -o target/linux/fswrite-test
    INIT_CONF=linux/qemu-disk.conf BUILD_ONLY=1 ./run-qemu.sh
    cargo build -p ufsd --features native --bin ufsd --bin ufsd-qemu-check --target x86_64-unknown-none --release
    cargo build -p fsd --bin block-boundary-test --target x86_64-unknown-none --release
    for m in ufsd ufsd-qemu-check block-boundary-test; do
        cp "target/x86_64-unknown-none/release/$m" target/esp/modules/
    done
    cp target/linux/fswrite-test target/esp/modules/
}

# Boots with this init.conf (on standard input) and all four logical units.
boot() {
    name=$1
    cat > target/esp/modules/init.conf
    set +e
    PREBUILT=1 ./run-qemu.sh \
        -trace 'ufs_*' -D "$d/$name.trace" \
        -device ufs,serial=ufsd-test,id=ufs0 \
        -drive if=none,id=lun0,format=raw,file="$d/lun0.img" -device ufs-lu,bus=ufs0,lun=0,drive=lun0 \
        -drive if=none,id=lun1,format=raw,file="$d/lun1.img" -device ufs-lu,bus=ufs0,lun=1,drive=lun1 \
        -drive if=none,id=lun2,format=raw,file="$d/lun2.img" -device ufs-lu,bus=ufs0,lun=2,drive=lun2 \
        -drive if=none,id=lun3,format=raw,file="$d/lun3.img" -device ufs-lu,bus=ufs0,lun=3,drive=lun3 \
        > "$d/$name.log" 2>&1
    status=$?
    set -e
    grep -E 'ufsd|fsd:|disk (write|persistence|test|read)|fswrite|exited with|checks|qemu:' "$d/$name.log" | cut -c1-140 || true
    errors=$(grep -c 'ufs_err' "$d/$name.trace" || true)
    echo "qemu-test: $name: exit $status, QEMU reported $errors UFS errors"
    grep 'ufs_err' "$d/$name.trace" | sed 's/^[0-9.:@ ]*//' | sort | uniq -c | sort -rn | head -10 || true
    [ "$status" = 0 ] || { echo "qemu-test: $name FAILED" >&2; exit 1; }
    python3 -I user/ufsd/tests/make-luns.py "$d" verify
}

[ -d "$d" ] && [ "${REPREPARE:-1}" = 0 ] || prepare

for phase in $phases; do
    case $phase in
    # Refusals by the real controller, and taking one over while it runs.
    check) boot check <<CONF
native-check ufsd-qemu-check 0
reboot
CONF
    ;;
    # The binary itself, on configurations that must not start. Each exits 1 with nothing written.
    refuse) boot refuse <<CONF
channel c
native-check ufsd 1
native-check ufsd 1 @+c=block
native-check ufsd 1 @+c=block %lun=0
native-check ufsd 1 @+c=block %partition=userdata
native-check ufsd 1 @+c=block %lun=196 %partition=userdata
native-check ufsd 1 @+c=block %lun=1 %partition=xbl_a %writable=1
native-check ufsd 1 @+c=block %lun=2 %partition=abl_a %writable=1
native-check ufsd 1 @+c=block %lun=3 %partition=modemst1 %writable=1
native-check ufsd 1 @+c=block %lun=0 %partition=persist %writable=1
native-check ufsd 1 @+c=block %lun=0 %partition=scratch %writable=1
native-check ufsd 1 @+c=block %lun=0 %partition=userdata %block-start=0 %block-count=1 %writable=1
native-check ufsd 1 @+c=block %lun=0 %partition=userdata %block-count=1
reboot
CONF
    ;;
    # A client that sends what fsd never would, between fsd and the driver, then fsd mounts through it.
    boundary) blocks=$(python3 -I user/ufsd/tests/make-luns.py "$d" userdata-blocks); boot boundary <<CONF
channel raw
channel disk
channel bounds
mount root /disk
native ufsd @raw=block %lun=0 %partition=userdata %writable=1
native block-boundary-test @raw=block @disk=service @bounds=ready %blocks=$blocks
wait bounds 10000
native fsd @disk=block @root=service %writable=1
check busybox 0 sh /disk/test/boundary.sh
reboot
CONF
    ;;
    write) boot write <<CONF
channel disk
mount root /disk
native ufsd @disk=block %lun=0 %partition=userdata %writable=1
native fsd @disk=block @root=service %writable=1
check busybox 0 sh /disk/test/write.sh
check fswrite-test 0
reboot
CONF
        python3 -I user/ufsd/tests/make-luns.py "$d" extract
        "$e2fsck" -fn "$d/after.img"
    ;;
    verify) boot verify <<CONF
channel disk
mount root /disk
native ufsd @disk=block %lun=0 %partition=userdata %writable=1
native fsd @disk=block @root=service %writable=1
check busybox 0 sh /disk/test/verify.sh
check fswrite-test 0 verify
reboot
CONF
        python3 -I user/ufsd/tests/make-luns.py "$d" extract
        "$e2fsck" -fn "$d/after.img"
    ;;
    # The default: fsd can't write, and with nothing else different no block on any logical unit changes.
    readonly) python3 -I user/ufsd/tests/make-luns.py "$d" hash; boot readonly <<CONF
channel disk
mount root /disk
native ufsd @disk=block %lun=0 %partition=userdata
native fsd @disk=block @root=service
check busybox 0 sh /disk/test/read-after.sh
reboot
CONF
        python3 -I user/ufsd/tests/make-luns.py "$d" unchanged
    ;;
    *) echo "qemu-test: no phase $phase" >&2; exit 1 ;;
    esac
done
echo "qemu-test: passed: $phases"
