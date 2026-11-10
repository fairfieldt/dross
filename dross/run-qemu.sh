#!/bin/sh
# Boots dross in QEMU (q35, OVMF) shaped like a Mac Pro 6,1: an Ivy Bridge CPU with 24 threads, an Intel
# IOMMU with interrupt remapping, the kernel log on stdio (and in target/qemu.log), plus QEMU's edu test
# device for the driver path, and a USB keyboard and mouse on an xHCI controller (typed on through the
# monitor). Exits 0 when init reports that every check passed and the IOMMU stopped the edu driver's deliberate
# DMA to an unmapped address.
# NETBOOT=1 boots the network-boot loader (kernel and modules built in) from an otherwise empty volume.
# KVM where there is one; ACCEL chooses otherwise.
#   SMP=24 MEM=8G ./run-qemu.sh [extra qemu args]
#   IOMMU=amd SMP=8 runs the same DMA and USB checks with AMD-Vi (with interrupt remapping) and an AMD CPU.
#   CPU=host replaces the CPU model (KVM only).
#   USB_HUBS=1 or 2 puts the keyboard and mouse behind hubs instead of on root ports.
set -eu
cd "$(dirname "$0")"
SMP=${SMP:-24}
MEM=${MEM:-8G}
TIMEOUT=${TIMEOUT:-120}
IOMMU=${IOMMU:-intel}
case "$IOMMU" in
    intel) cpu=IvyBridge,+x2apic ;;
    amd) cpu=EPYC,+x2apic,-fxsr-opt,-misalignsse,-osvw,-topoext,-nrip-save,-xsavec ;;
    *) echo "IOMMU must be intel or amd" >&2; exit 1 ;;
esac
# CPU=host under KVM covers what Ivy Bridge lacks, such as SMAP.
cpu=${CPU:-$cpu}
run_vm() {
    # Interrupt remapping (the Deck's AMD-Vi; QEMU's VT-d declares it in DMAR); under KVM it needs the IOAPIC in
    # QEMU (split irqchip).
    split=""
    case "$accel" in kvm*) split="-machine kernel-irqchip=split" ;; esac
    if [ "$IOMMU" = amd ]; then
        python3 stability/watch.py --seconds "$TIMEOUT" --monitor target/monitor.sock --out target/hang.json -- qemu-system-x86_64 -device AMDVI-PCI,id=amdvi,addr=10.0 \
            -device amd-iommu,intremap=on,dma-remap=on,pci-id=amdvi $split "$@"
    else
        python3 stability/watch.py --seconds "$TIMEOUT" --monitor target/monitor.sock --out target/hang.json -- qemu-system-x86_64 -device intel-iommu,intremap=on $split "$@"
    fi
}
case "${USB_HUBS:-0}" in
    0) set -- -device usb-kbd,bus=xhci.0,usb_version=1 -device usb-mouse,bus=xhci.0 "$@" ;;
    1) set -- -device usb-hub,bus=xhci.0,port=1 -device usb-kbd,bus=xhci.0,port=1.1,usb_version=1 -device usb-mouse,bus=xhci.0,port=1.2 "$@" ;;
    2) set -- -device usb-hub,bus=xhci.0,port=1 -device usb-hub,bus=xhci.0,port=1.1 -device usb-kbd,bus=xhci.0,port=1.1.1,usb_version=1 -device usb-mouse,bus=xhci.0,port=1.1.2 "$@" ;;
    *) echo "USB_HUBS must be 0, 1 or 2" >&2; exit 1 ;;
esac
# BUILD_ONLY=1 stops after building; PREBUILT=1 boots what is already in target/esp.
[ -n "${PREBUILT:-}" ] || INIT_CONF=${INIT_CONF:-linux/qemu-init.conf} ./build.sh >&2
[ -z "${BUILD_ONLY:-}" ] || exit 0
esp=target/esp
if [ -n "${NETBOOT:-}" ]; then
    esp=target/netboot/esp
    rm -rf "$esp"
    mkdir -p "$esp/EFI/BOOT"
    cp target/netboot/dross.efi "$esp/EFI/BOOT/BOOTX64.EFI"
fi

fw=""
for d in /opt/homebrew/share/qemu /usr/local/share/qemu /usr/share/qemu /usr/share/OVMF; do
    [ -f "$d/edk2-x86_64-code.fd" ] && fw="$d/edk2-x86_64-code.fd" && vars="$d/edk2-i386-vars.fd" && break
    [ -f "$d/OVMF_CODE.fd" ] && fw="$d/OVMF_CODE.fd" && vars="$d/OVMF_VARS.fd" && break
    [ -f "$d/OVMF_CODE_4M.fd" ] && fw="$d/OVMF_CODE_4M.fd" && vars="$d/OVMF_VARS_4M.fd" && break
done
[ -n "$fw" ] || { echo "no OVMF firmware found" >&2; exit 1; }
cp "$vars" target/ovmf-vars.fd

# 12 cores x 2 threads, as on the E5-2697 v2.
accel=${ACCEL:-}
[ -n "$accel" ] || { [ -w /dev/kvm ] && accel=kvm || accel=tcg,thread=multi; }
threads=1
[ "$SMP" -ge 2 ] && [ $((SMP % 2)) -eq 0 ] && threads=2
[ "$IOMMU" = amd ] && threads=1
log=target/qemu.log
: > "$log"
# Once usbd has set up the keyboard and mouse, type "ab", move the mouse and click, through QEMU's monitor.
python3 -I - "$log" target/monitor.sock >/dev/null 2>&1 <<'PY' &
import socket, sys, time
log, sock = sys.argv[1], sys.argv[2]
for _ in range(1200):
    time.sleep(0.1)
    try:
        if "usbd: input ready" in open(log, errors="replace").read():
            break
    except OSError:
        pass
else:
    sys.exit(0)
s = socket.socket(socket.AF_UNIX)
s.connect(sock)
for cmd in ["sendkey a", "sendkey b", "mouse_move 20 10", "mouse_button 1", "mouse_button 0"]:
    time.sleep(0.3)
    s.sendall(cmd.encode() + b"\n")
time.sleep(0.5)
PY
set +e
injector=$!
set -o pipefail
run_vm \
    -machine q35,i8042=off -accel "$accel" \
    -cpu "$cpu" \
    -smp "$SMP",sockets=1,threads=$threads -m "$MEM" \
    -device edu \
    -device qemu-xhci,id=xhci \
    -monitor unix:target/monitor.sock,server,nowait \
    -drive if=pflash,format=raw,readonly=on,file="$fw" \
    -drive if=pflash,format=raw,file=target/ovmf-vars.fd \
    -drive format=raw,file=fat:rw:"$esp" \
    -device isa-debug-exit,iobase=0xf4,iosize=4 \
    -serial stdio -display none -no-reboot -net none "$@" | tee "$log"
status=$?
kill $injector 2>/dev/null
set -e
# The edu driver's DMA to an unmapped address must have been stopped by the IOMMU.
fault_pattern='iommu: fault: 00:02.0 write at iova'
# QEMU 11.1 AMD event records use synthetic access flags; backing-memory checks in edutest verify denial.
[ "$IOMMU" = amd ] && fault_pattern='iommu: fault: 00:02.0 .* at iova'
if [ $status -eq 33 ] && ! grep -q "$fault_pattern" "$log"; then
    echo "qemu: no IOMMU fault for the edu device's unmapped DMA" >&2
    exit 1
fi
# selftest's log-wait child logs part of a line, waits with LOG WAIT, then writes straight to COM1: the line must be on
# the console before the wait returned.
logged=$(grep -abo 'log wait: partial line' "$log" | head -1 | cut -d: -f1 || true)
returned=$(grep -abo 'log wait returned' "$log" | head -1 | cut -d: -f1 || true)
if [ -n "$logged$returned" ] && { [ -z "$logged" ] || [ -z "$returned" ] || [ "$logged" -gt "$returned" ]; }; then
    echo "qemu: selftest's partial log line was not on the console when LOG WAIT returned" >&2
    exit 1
fi
# isa-debug-exit: (value << 1) | 1; the kernel writes 0x10 for success.
case $status in
33) echo "qemu: boot ok"; exit 0 ;;
35) echo "qemu: kernel reported failure" >&2; exit 1 ;;
124) echo "qemu: timed out after ${TIMEOUT}s" >&2; exit 1 ;;
*) echo "qemu: exit status $status" >&2; exit 1 ;;
esac
