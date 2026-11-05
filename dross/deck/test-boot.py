#!/usr/bin/env python3
"""Check the Deck CPU image and persistent handoff trace on an actual FAT image.

QEMU has no WDAT: omit that hardware-only module, retain boot.trace and the same
native timer test. Requires mtools, QEMU and the firmware used by run-qemu.sh.
"""
from pathlib import Path
import os
import shutil
import struct
import subprocess

ROOT = Path(__file__).resolve().parents[1]
OUT = ROOT / 'target/deck-boot-test'


def run(args, **kwargs):
    return subprocess.run([str(x) for x in args], cwd=ROOT, check=True, **kwargs)


def main():
    OUT.mkdir(parents=True, exist_ok=True)
    run(['python3', ROOT / 'deck/build.py'])
    source = ROOT / 'target/deck-smoke/cargo/x86_64-unknown-none/release'
    files = {'dross.elf': (source / 'dross').read_bytes(),
             'init': (source / 'platform-smoke').read_bytes(), 'boot.trace': b'1\n'}
    bundle = OUT / 'bundle'
    with bundle.open('wb') as f:
        f.write(b'DROSSBND')
        for name, data in files.items():
            f.write(struct.pack('<H', len(name)) + name.encode() + struct.pack('<Q', len(data)) + data)
        f.write(b'\0\0')
    run(['cargo', 'build', '-p', 'dross-boot', '--release', '--features', 'bundle',
         '--target', 'x86_64-unknown-uefi', '--target-dir', OUT / 'cargo'],
        env={**os.environ, 'DROSS_BUNDLE': str(bundle)})
    # vvfat can corrupt repeated file replacement; use a real FAT filesystem.
    disk = OUT / 'esp.img'
    with disk.open('wb') as f:
        f.truncate(64 << 20)
    run(['mformat', '-i', disk, '-F', '-v', 'DROSSBOOT', '::'])
    run(['mmd', '-i', disk, '::/EFI', '::/EFI/BOOT'])
    run(['mcopy', '-i', disk, OUT / 'cargo/x86_64-unknown-uefi/release/dross-boot.efi',
         '::/EFI/BOOT/BOOTX64.EFI'])
    firmware = next((Path(p) for p in ['/opt/homebrew/share/qemu', '/usr/share/qemu']
                     if (Path(p) / 'edk2-x86_64-code.fd').exists()), None)
    assert firmware is not None, 'No QEMU EDK2 firmware found'
    variables = OUT / 'vars.fd'
    shutil.copy2(firmware / 'edk2-i386-vars.fd', variables)
    with (OUT / 'boot.log').open('w') as log:
        result = subprocess.run(['timeout', '60', 'qemu-system-x86_64', '-machine', 'q35,i8042=off',
            '-accel', 'tcg,thread=multi', '-cpu', 'EPYC,-x2apic,-fxsr-opt,-misalignsse,-osvw,-topoext,-nrip-save,-xsavec',
            '-smp', '8', '-m', '2G', '-drive', f'if=pflash,format=raw,readonly=on,file={firmware}/edk2-x86_64-code.fd',
            '-drive', f'if=pflash,format=raw,file={variables}', '-drive', f'format=raw,file={disk}',
            '-device', 'isa-debug-exit,iobase=0xf4,iosize=4', '-serial', 'stdio', '-display', 'none',
            '-no-reboot', '-net', 'none'], stdout=log, stderr=subprocess.STDOUT, cwd=ROOT)
    assert result.returncode == 33, f'QEMU exit {result.returncode}; see {OUT}/boot.log'
    log = (OUT / 'boot.log').read_text(errors='replace')
    for marker in ['boot ok: 8 cpus', 'xapic id', 'platform-smoke: timer wake passed']:
        assert marker in log, marker
    run(['mcopy', '-o', '-i', disk, '::/DROSS-BOOT.LOG', OUT / 'DROSS-BOOT.LOG'])
    trace = (OUT / 'DROSS-BOOT.LOG').read_text()
    assert 'runtime checkpoint available: Ok(())' in trace
    nvram = variables.read_bytes()
    assert 'DrossBootTrace'.encode('utf-16-le') in nvram
    assert b'DROS\x03\0\0\0' in nvram, 'Runtime pre-jump stage was not persisted'
    print(trace)
    print('Eight-CPU xAPIC boot, native timer, FAT trace and runtime checkpoint passed')


if __name__ == '__main__':
    main()
