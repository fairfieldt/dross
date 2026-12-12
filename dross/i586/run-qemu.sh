#!/bin/sh
# Boots a 32-bit x86 kernel and bundle (i586/build.sh) in QEMU shaped like the Sony VAIO PCG-C1MSX as far as QEMU
# goes: one CPU without SSE, 112 MB (what ours shows: 128 MB less the 16 MB the CPU keeps), two 8259s and the 8254 doing the work (no APIC or HPET in use), PIIX IDE.
# The kernel's log (COM1) goes to LOG; QEMU exits through the debug exit port: 0 when the run reports success.
#   run-qemu.sh KERNEL BUNDLE [LOG] [extra QEMU arguments]
# KVM only (never TCG on the Mac): run it on an x86_64 Linux machine. ACCEL=tcg is for checking, on such a machine,
# that nothing executes an instruction a Pentium lacks; CPU and MEM replace the model and the megabytes.
set -eu
kernel=$1
bundle=$2
log=${3:-serial.log}
[ $# -ge 3 ] && shift 3 || shift 2
accel=${ACCEL:-kvm}
if [ "$accel" = kvm ] && [ ! -w /dev/kvm ]; then
    echo "run-qemu.sh: no /dev/kvm here; run this on an x86_64 Linux machine" >&2
    exit 2
fi
: > "$log"
status=0
timeout "${TIMEOUT:-120}" qemu-system-i386 -machine "pc,accel=$accel" -cpu "${CPU:-pentium}" -m "${MEM:-112}" \
    -display none -serial "file:$log" -no-reboot -device isa-debug-exit,iobase=0xf4,iosize=0x04 \
    -kernel "$kernel" -initrd "$bundle" "$@" || status=$?
# The debug exit port gives (value << 1) | 1: 33 for the kernel's "ok" (0x10), 35 for a failure (0x11).
case "$status" in
    33) echo "run-qemu.sh: passed" >&2; exit 0 ;;
    35) echo "run-qemu.sh: the kernel reported failure" >&2; exit 1 ;;
    124) echo "run-qemu.sh: timed out" >&2; exit 1 ;;
    *) echo "run-qemu.sh: QEMU exited with $status" >&2; exit 1 ;;
esac
