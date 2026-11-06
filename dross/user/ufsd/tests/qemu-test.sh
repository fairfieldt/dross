#!/bin/sh
# fsd on ufsd on QEMU's `-device ufs`, under KVM: reads and writes ext4 over several boots, one of them cut off with its
# write cache lost, proves the filesystem with Linux's e2fsck, and proves nothing else on four logical units changed. QEMU's
# model is independent of this driver but it is not silicon: no PHY, no gear switching, no timing, and caches can't go wrong.
#
# Writes only disposable images under target/ufsd-qemu. From `dross`: user/ufsd/tests/qemu-test.sh [PHASE...]
# PHASE: check refuse boundary powercut write verify readonly (all by default). KVM is required: never TCG.
set -eu
cd "$(dirname "$0")/../../.."
[ -w /dev/kvm ] || { echo "qemu-test: needs KVM" >&2; exit 1; }
mkfs=${MKFS_EXT4:-$(command -v mkfs.ext4 || echo /usr/sbin/mkfs.ext4)}
e2fsck=${E2FSCK:-$(command -v e2fsck || echo /usr/sbin/e2fsck)}
debugfs=${DEBUGFS:-$(command -v debugfs || echo /usr/sbin/debugfs)}
phases=${*:-check refuse boundary powercut write verify readonly}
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
    # What fswrite-test expects, as in linux/disk-write-test.sh: a sparse file past 5 GiB.
    "$debugfs" -w -R 'write /dev/null /test/large' "$d/fs.img" >/dev/null 2>&1
    "$debugfs" -w -R 'set_inode_field /test/large size 5368709243' "$d/fs.img" >/dev/null 2>&1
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

# Boots with this init.conf (on standard input) and all four logical units. LUN0_DRIVE overrides how LUN 0 is attached.
boot() {
    name=$1
    cat > target/esp/modules/init.conf
    lun0_drive=${LUN0_DRIVE:-format=raw,file=$d/lun0.img}
    set +e
    PREBUILT=1 ./run-qemu.sh \
        -trace 'ufs_*' -D "$d/$name.trace" \
        -device ufs,serial=ufsd-test,id=ufs0 \
        -drive if=none,id=lun0,"$lun0_drive" -device ufs-lu,bus=ufs0,lun=0,drive=lun0 \
        -drive if=none,id=lun1,format=raw,file="$d/lun1.img" -device ufs-lu,bus=ufs0,lun=1,drive=lun1 \
        -drive if=none,id=lun2,format=raw,file="$d/lun2.img" -device ufs-lu,bus=ufs0,lun=2,drive=lun2 \
        -drive if=none,id=lun3,format=raw,file="$d/lun3.img" -device ufs-lu,bus=ufs0,lun=3,drive=lun3 \
        > "$d/$name.log" 2>&1
    status=$?
    set -e
    grep -E 'ufsd|fsd:|disk (write|persistence|test|read)|fswrite|block range|checks|qemu:' "$d/$name.log" | cut -c1-140 || true
    errors=$(grep -c 'ufs_err' "$d/$name.trace" || true)
    echo "qemu-test: $name: exit $status, QEMU reported $errors UFS errors"
    grep ufs_exec_scsi_cmd "$d/$name.trace" | sed 's/.*lun/lun/' | sort | uniq -c | sort -rn | head -8 || true
    grep 'ufs_err' "$d/$name.trace" | sed 's/^[0-9.:@ ]*//' | sort | uniq -c | sort -rn | head -10 || true
    [ "$status" = 0 ] || { echo "qemu-test: $name FAILED" >&2; exit 1; }
    python3 -I user/ufsd/tests/make-luns.py "$d" verify
}

# A copy of userdata, its journal replayed as a power cut would leave it, must have nothing for Linux to repair.
fsck() {
    python3 -I user/ufsd/tests/make-luns.py "$d" extract
    "$e2fsck" -E journal_only -y "$d/after.img" || [ $? -le 1 ]
    "$e2fsck" -fn "$d/after.img"
}

write_config='channel disk
mount root /disk
native ufsd @disk=block %lun=0 %partition=userdata %writable=1
native fsd @disk=block @root=service %writable=1'

# Runs write.sh and then this line with LUN 0 on a disk with a volatile cache, which goes when this appears in the log.
power_cut() {
    cp "$d/lun0.img" "$d/lun0.saved"
    python3 -I user/ufsd/tests/volatile-disk.py "$d/lun0.img" "$d/lun0.sock" &
    disk=$!
    for _ in 1 2 3 4 5 6 7 8 9 10; do [ -S "$d/lun0.sock" ] && break; sleep 0.2; done
    : > target/qemu.log
    (until grep -q "$2" target/qemu.log; do sleep 0.02; done; kill "$disk") &
    watcher=$!
    LUN0_DRIVE="driver=nbd,server.type=unix,server.path=$d/lun0.sock" boot "$1" <<CONF
$write_config
check busybox 0 sh /disk/test/write.sh
$3
sleep 3000
reboot
CONF
    kill "$watcher" 2>/dev/null || true
    wait "$disk" 2>/dev/null || true
    fsck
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
    # Over a disk that loses what wasn't flushed. It goes when the workload is done, and again in the middle of one, and
    # always before QEMU, whose own exit would flush it. What fsd reported durable must still be there, which only a
    # working FLUSH can give it. Afterwards LUN 0 goes back to how it was.
    powercut)
        power_cut powercut-end 'fswrite-test exited' 'check fswrite-test 0'
        boot powercut-end-verify <<CONF
$write_config
check busybox 0 sh /disk/test/verify.sh
check fswrite-test 0 verify
reboot
CONF
        fsck
        mv "$d/lun0.saved" "$d/lun0.img"
        power_cut powercut-middle 'disk write: ok' 'start fswrite-test'
        boot powercut-middle-verify <<CONF
$write_config
check busybox 0 sh /disk/test/verify.sh
reboot
CONF
        fsck
        mv "$d/lun0.saved" "$d/lun0.img"
    ;;
    write) boot write <<CONF
$write_config
check busybox 0 sh /disk/test/write.sh
check fswrite-test 0
reboot
CONF
        fsck
    ;;
    verify) boot verify <<CONF
$write_config
check busybox 0 sh /disk/test/verify.sh
check fswrite-test 0 verify
reboot
CONF
        fsck
    ;;
    # The default: fsd can't write, and no block on any logical unit changes. A read-only mount won't touch a journal that
    # needs replaying, and init.conf's reboot leaves one, so that's done first.
    readonly) fsck; python3 -I user/ufsd/tests/make-luns.py "$d" restore; python3 -I user/ufsd/tests/make-luns.py "$d" hash; boot readonly <<CONF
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
