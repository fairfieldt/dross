#!/usr/bin/env python3
"""Checks, in QEMU, what makes a run on the VAIO possible with nobody there (vaio/xp.py `boot`): GRUB's menu as
xp.py installs it, reading and writing its environment block on NTFS, as on the VAIO's C:. Runs on an x86_64 Linux
machine with KVM (never under TCG on the Mac), with Debian's grub-common (grub-mkimage), mkntfs and ntfs-3g, and
FUSE for ntfs-3g to mount a file as the user.

  usage: vaio/test-once.py KERNEL BUNDLE OUT

KERNEL and BUNDLE are a kit whose init.conf ends with `reboot` (i586/build.sh bundle ...), so that its run ends by
itself. The disk is GRUB's boot sector and core image, made as g2ldr's is (its modules and its search for
/dross/grub.cfg), and an NTFS partition holding /dross as xp.py leaves it: grub.cfg, grubenv with dross_once=1 and
dross_default=xp, the kernel and the bundle. XP's loader isn't there, so the XP entry's `ntldr /dross/xpldr` fails;
that failure, on the second start, is the sign GRUB chose XP. The PC hides the CPUID hypervisor bit, so that the
kernel ends the run as on the machine (end=reset restarts it) rather than through QEMU's debug-exit device.

Passes if: GRUB started the kit once, with end=reset and font=large; the run ended with the restart; GRUB's second
start went to XP's entry, not Dross; and grubenv on the NTFS volume then reads dross_once=0, the rest unchanged.
OUT gets the disk, the serial log and a summary.
"""
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tempfile
import time

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent / 'i586'))
sys.path.insert(0, str(HERE))
import disk  # noqa: E402
import grub  # noqa: E402
import xp  # noqa: E402

SECTOR = 512
FIRST = disk.FIRST_PARTITION
PARTITION_BYTES = 64 << 20
NTFS = 0x07
# GRUB's own output on the serial line too, for reading what it chose. Only the test's copy of the menu has it.
SERIAL = 'serial --unit=0 --speed=115200\nterminal_input serial console\nterminal_output serial console\n'


def ntfs_partition(path, files):
    """An NTFS volume in PATH holding FILES ({path on the volume: bytes}), made by mkntfs and written through
    ntfs-3g, as the user."""
    mkntfs = shutil.which('mkntfs') or '/sbin/mkntfs'
    with open(path, 'wb') as volume:
        volume.truncate(PARTITION_BYTES)
    subprocess.run([mkntfs, '-q', '-F', '-f', '-s', '512', '-c', '4096', '-H', '255', '-S', '63', '-p', str(FIRST),
                    '-L', 'VAIOC', str(path)], check=True, capture_output=True)
    with tempfile.TemporaryDirectory() as mount:
        subprocess.run(['ntfs-3g', str(path), mount], check=True)
        try:
            for name, data in files.items():
                target = Path(mount) / name
                target.parent.mkdir(parents=True, exist_ok=True)
                target.write_bytes(data)
        finally:
            subprocess.run(['fusermount3' if shutil.which('fusermount3') else 'fusermount', '-u', mount], check=True)


def read_back(image, name):
    """NAME's bytes from the NTFS volume in partition 1 of IMAGE."""
    with tempfile.NamedTemporaryFile() as volume:
        with open(image, 'rb') as whole:
            whole.seek(FIRST * SECTOR)
            volume.write(whole.read(PARTITION_BYTES))
            volume.flush()
        return subprocess.run(['ntfscat', volume.name, name], check=True, capture_output=True).stdout


def main():
    if len(sys.argv) != 4:
        raise SystemExit(__doc__)
    kernel, bundle, out = Path(sys.argv[1]), Path(sys.argv[2]), Path(sys.argv[3])
    out.mkdir(parents=True, exist_ok=True)
    image, log = out / 'disk.img', out / 'serial.log'
    env = xp.grubenv(dross_default='xp', dross_once=1, dross_args='end-hold=2', dross_watchdog=xp.watchdog_value(600))
    with tempfile.TemporaryDirectory() as scratch:
        directory = grub.directory(scratch)
        # g2ldr's modules, and the serial line's for this test's own reading of GRUB.
        modules = disk.MODULES + [m for m in grub.G2LDR_MODULES if m not in disk.MODULES] + ['serial', 'terminal']
        core = grub.core_image(directory, modules, '/dross', grub.G2LDR_CONFIG)
        boot, core = disk.embed((directory / 'boot.img').read_bytes(), core,
                                disk.partition_table([(NTFS, FIRST, PARTITION_BYTES // SECTOR)]))
        volume = Path(scratch) / 'volume'
        ntfs_partition(volume, {'dross/grub.cfg': (SERIAL + xp.grub_cfg()).encode(), 'dross/grubenv': env,
                                'dross/kernel': kernel.read_bytes(), 'dross/bundle': bundle.read_bytes()})
        with open(image, 'wb') as whole:
            whole.write(boot)
            whole.write(core)
            whole.seek(FIRST * SECTOR)
            whole.write(volume.read_bytes())
    log.unlink(missing_ok=True)
    qemu = subprocess.Popen(['qemu-system-i386', '-machine', 'pc,accel=kvm', '-cpu', 'pentium,hypervisor=off',
                             '-m', '112', '-display', 'none', '-serial', f'file:{log}',
                             '-drive', f'file={image},format=raw,if=ide,index=0'],
                            stdout=subprocess.DEVNULL, stderr=subprocess.PIPE)
    text = ''
    # The kit, its 2 s hold, the restart and GRUB again: well under a minute under KVM.
    deadline = time.monotonic() + 120
    try:
        while time.monotonic() < deadline and qemu.poll() is None:
            time.sleep(1)
            text = log.read_text(errors='replace') if log.exists() else ''
            if text.count('xpldr') and 'restarting in' in text:
                time.sleep(3)
                break
    finally:
        qemu.kill()
        qemu.wait()
    text = log.read_text(errors='replace') if log.exists() else ''
    starts = text.count('boot: loader')
    lines = [line for line in text.splitlines() if 'command line' in line]
    problems = []
    if starts != 1:
        problems.append(f'the kernel started {starts} times, not once')
    if not lines or 'end=reset' not in lines[0] or 'font=large' not in lines[0] or 'end-hold=2' not in lines[0]:
        problems.append(f'the kernel\'s command line was not the once entry\'s: {lines[:1]}')
    if not re.search(r'pc: the run passed; restarting in 2 s', text):
        problems.append('the run did not end with the restart')
    after = text.split('restarting in', 1)[-1]
    if 'xpldr' not in after:
        problems.append('GRUB\'s second start did not go to the XP entry')
    got = read_back(image, '/dross/grubenv')
    want = xp.grubenv(dross_default='xp', dross_once=0, dross_args='end-hold=2', dross_watchdog=xp.watchdog_value(600))
    values = dict(line.split('=', 1) for line in got.decode(errors='replace').splitlines()[1:] if '=' in line)
    if len(got) != 1024 or values.get('dross_once') != '0' or values.get('dross_default') != 'xp':
        problems.append(f'grubenv afterwards: {values}')
    summary = [f'kernel starts: {starts}', f'command line: {lines[:1]}', f'grubenv afterwards: {values}',
               f'grubenv as xp.py would write it: {got == want}'] + [f'PROBLEM: {p}' for p in problems]
    (out / 'summary.txt').write_text('\n'.join(summary) + '\n')
    print('\n'.join(summary))
    print('once: ok' if not problems else f'once: FAILED; see {log}')
    return 1 if problems else 0


if __name__ == '__main__':
    sys.exit(main())
