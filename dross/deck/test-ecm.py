#!/usr/bin/env python3
"""Build an isolated native CDC-ECM test and run it behind a USB hub through AMD-Vi.

--kvm runs it under KVM through an Intel IOMMU instead, for hosts whose QEMU has no AMD-Vi DMA remapping (voyage).
"""
from pathlib import Path
import shutil
import sys
import subprocess

ROOT = Path(__file__).resolve().parents[1]
OUT = ROOT / 'target/deck-ecm-test'

def run(args, **kwargs):
    return subprocess.run([str(x) for x in args], cwd=ROOT, check=True, **kwargs)

def main():
    OUT.mkdir(parents=True, exist_ok=True)
    run(['cargo', 'build', '-p', 'usb-nettest', '--release', '--target', 'x86_64-unknown-none'])
    run(['tar', '-cf', OUT / 'empty.tar', '--files-from', '/dev/null'])
    config = OUT / 'init.conf'
    config.write_text('native usbd %controller=0x0018\n' + (ROOT / 'deck/ecm-test.conf').read_text())
    # A disk on the same controller, read while the network is busy.
    with (OUT / 'disk.img').open('wb') as disk:
        disk.truncate(64 << 20)
    run(['python3', 'stage-image.py', '--out', OUT, '--init-conf', config,
         '--rootfs', OUT / 'empty.tar', '--features', 'audit-test',
         '--module', f'usb-nettest={ROOT}/target/x86_64-unknown-none/release/usb-nettest'])
    esp = OUT / 'esp/EFI/BOOT'
    esp.mkdir(parents=True, exist_ok=True)
    shutil.copy2(OUT / 'BOOTX64.EFI', esp / 'BOOTX64.EFI')
    # QEMU's own edk2 build (Homebrew, some distributions) or Debian's OVMF package (voyage).
    firmware = next((p for p in [Path('/opt/homebrew/share/qemu'), Path('/usr/share/qemu')]
                     if (p / 'edk2-x86_64-code.fd').exists()), None)
    code, variables = ((firmware / 'edk2-x86_64-code.fd', firmware / 'edk2-i386-vars.fd') if firmware else
                       (Path('/usr/share/OVMF/OVMF_CODE_4M.fd'), Path('/usr/share/OVMF/OVMF_VARS_4M.fd')))
    shutil.copy2(variables, OUT / 'vars.fd')
    with (OUT / 'boot.log').open('w') as log:
        machine = (['-device', 'intel-iommu,intremap=off', '-accel', 'kvm', '-cpu', 'IvyBridge,+x2apic']
                   if '--kvm' in sys.argv else
                   ['-accel', 'tcg,thread=multi', '-cpu', 'EPYC,+x2apic,-fxsr-opt,-misalignsse,-osvw,-topoext,-nrip-save,-xsavec',
                    '-device', 'AMDVI-PCI,id=amdvi,addr=10.0', '-device', 'amd-iommu,intremap=off,dma-remap=on,pci-id=amdvi'])
        result = subprocess.run(['timeout', '90', 'qemu-system-x86_64', '-machine', 'q35,i8042=off', *machine,
            '-smp', '4', '-m', '2G',
            '-device', 'qemu-xhci,id=xhci,addr=2.0', '-device', 'usb-hub,bus=xhci.0,port=1',
            '-device', 'qemu-xhci,id=input,addr=3.0', '-device', 'usb-hub,bus=input.0,port=1',
            '-device', 'usb-kbd,bus=input.0,port=1.1', '-device', 'usb-mouse,bus=input.0,port=1.2',
            '-netdev', 'user,id=net', '-device', 'usb-net,bus=xhci.0,port=1.1,netdev=net,mac=52:54:00:12:34:57',
            # Throttled to 4 MB/s, so a 1 MiB read lasts about 250 ms, as hallow's USB 2 disk does.
            '-drive', f'if=none,id=disk,format=raw,file={OUT}/disk.img,throttling.bps-total=4194304', '-device', 'usb-storage,bus=xhci.0,port=1.2,drive=disk',
            '-drive', f'if=pflash,format=raw,readonly=on,file={code}',
            '-drive', f'if=pflash,format=raw,file={OUT}/vars.fd',
            '-drive', f'format=raw,file=fat:rw:{OUT}/esp', '-device', 'isa-debug-exit,iobase=0xf4,iosize=4',
            '-serial', 'stdio', '-display', 'none', '-no-reboot', '-net', 'none'], cwd=ROOT, stdout=log, stderr=subprocess.STDOUT)
    text = (OUT / 'boot.log').read_text(errors='replace')
    print(text[-6000:])
    assert result.returncode == 33, f'QEMU exited {result.returncode}'
    for marker in ['xhci 00:03.0', 'keyboard ready', 'mouse ready',
                   'Info and link notification passed', 'ARP round trip passed', '1514-byte echo passed', 'burst of 48 echoes passed', 'disk reads passed', 'init: all checks passed']:
        assert marker in text, marker
    print('CDC-ECM acceptance passed')

if __name__ == '__main__':
    main()
