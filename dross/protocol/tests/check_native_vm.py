#!/usr/bin/env python3
"""Check native fsd, channel RPC failures and log parity without a Unix service.

Build the x86_64 kernel, UEFI loader, init, pcid, nvmed, fsd and selftest as
described in protocol/README.md. This uses only a new scratch NVMe image.
"""
import argparse
import re
from pathlib import Path
import shutil
import subprocess

ROOT = Path(__file__).resolve().parents[2]
TARGET = ROOT / 'target'
NATIVE = TARGET / 'x86_64-unknown-none/release'
CONFIG = '''check-timeout 45000
channel disk
channel files
native nvmed @disk=block %writable=1
native fsd @disk=block @files=files %writable=1
native-check protocol-check 0 @files=files %mode=native-protocols
native-check protocol-check 0 @resource/system=system @module/protocol-check=image %mode=native-log
reboot
'''


def firmware():
    for directory in map(Path, ['/usr/share/OVMF', '/usr/share/qemu', '/opt/homebrew/share/qemu']):
        for code, variables in [('OVMF_CODE_4M.fd', 'OVMF_VARS_4M.fd'), ('OVMF_CODE.fd', 'OVMF_VARS.fd'),
                                ('edk2-x86_64-code.fd', 'edk2-i386-vars.fd')]:
            if (directory / code).is_file() and (directory / variables).is_file():
                return directory / code, directory / variables
    raise SystemExit('x86_64 QEMU firmware images are missing')


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--work', type=Path, required=True)
    parser.add_argument('--accel', default='tcg,thread=multi')
    args = parser.parse_args()
    work = args.work.resolve()
    esp = work / 'esp'
    (esp / 'EFI/BOOT').mkdir(parents=True)
    (esp / 'modules').mkdir()
    shutil.copyfile(TARGET / 'x86_64-unknown-uefi/release/dross-boot.efi', esp / 'EFI/BOOT/BOOTX64.EFI')
    shutil.copyfile(NATIVE / 'dross', esp / 'dross.elf')
    for program in ('init', 'pcid', 'nvmed', 'fsd'):
        shutil.copyfile(NATIVE / program, esp / 'modules' / program)
    # init starts a module called selftest unconditionally, with its full suite.
    shutil.copyfile(NATIVE / 'selftest', esp / 'modules/protocol-check')
    (esp / 'modules/init.conf').write_text(CONFIG)
    code, variables = firmware()
    shutil.copyfile(variables, work / 'vars.fd')
    disk = work / 'disk.ext4'
    mke2fs = shutil.which('mke2fs') or '/opt/homebrew/opt/e2fsprogs/sbin/mke2fs'
    subprocess.run([mke2fs, '-q', '-F', '-t', 'ext4', '-b', '4096', str(disk), '128M'], check=True)
    command = [
        'qemu-system-x86_64', '-machine', 'q35,i8042=off', '-accel', args.accel,
        '-cpu', 'IvyBridge,+x2apic', '-smp', '2', '-m', '1G',
        '-device', 'intel-iommu,intremap=off',
        '-drive', f'if=pflash,format=raw,readonly=on,file={code}',
        '-drive', f'if=pflash,format=raw,file={work / "vars.fd"}',
        '-drive', f'format=raw,file=fat:rw:{esp}',
        '-drive', f'if=none,id=nvme0,format=raw,file={disk}', '-device', 'nvme,drive=nvme0,serial=DROSS-J',
        '-serial', f'file:{work / "serial.log"}', '-display', 'none', '-monitor', 'none', '-no-reboot', '-nic', 'none',
    ]
    (work / 'command.txt').write_text(' '.join(command) + '\n')
    with (work / 'qemu.log').open('wb') as qemu:
        subprocess.run(command, stdin=subprocess.DEVNULL, stdout=qemu, stderr=qemu, check=True, timeout=90)
    serial = (work / 'serial.log').read_text(errors='replace')
    for marker in ('native fsd read, write, sync and attenuated rights',
                   'log parity: early, joined, flushed and fault records passed',
                   'system: exit requested by init with code 0'):
        if marker not in serial:
            raise SystemExit(f'missing {marker!r} in {work / "serial.log"}')
    if not re.search(r'selftest native protocols: [1-9][0-9]* passed, 0 failed', serial):
        raise SystemExit(f'native protocol checks did not pass in {work / "serial.log"}')
    print(f'PASS native protocols and log parity: {work / "serial.log"}')


if __name__ == '__main__':
    main()
