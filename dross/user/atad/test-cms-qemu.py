#!/usr/bin/env python3
"""Builds and runs the guarded CMS IDE-DMA capture in QEMU.

The IDE image has one MBR partition and an unpartitioned tail. QEMU preloads the capture's physical source with a
known pattern. The guest checks all 16 MiB through the read-only handoff; the host checks the disk image is byte-for-
byte unchanged, including the scratch tail.

  test-cms-qemu.py build OUT
  test-cms-qemu.py run OUT
  test-cms-qemu.py remote HOST OUT
"""
import argparse
import hashlib
import os
from pathlib import Path
import shutil
import struct
import subprocess
import sys

DROSS = Path(__file__).resolve().parents[2]
SECTOR = 512
DISK_SECTORS = 131_072
PARTITION_FIRST = 2_048
PARTITION_SECTORS = 100_000
CMS_BYTES = 16 << 20


def command(*words, **kwargs):
    return subprocess.run([str(word) for word in words], check=True, **kwargs)


def build(out):
    out.mkdir(parents=True, exist_ok=True)
    command(
        DROSS / 'i586/build.sh', 'bundle', 'atad-cms-qemu', DROSS / 'user/atad/tests/cms-qemu.conf',
        'pcid', 'atad', 'atad=cms-check', cwd=DROSS,
    )
    for name in ('atad-cms-qemu.kernel', 'atad-cms-qemu.bundle'):
        shutil.copy(DROSS / 'target/i586' / name, out / name)
    shutil.copy(DROSS / 'i586/run-qemu.sh', out / 'run-qemu.sh')
    shutil.copy(Path(__file__), out / 'test-cms-qemu.py')


def pattern(at):
    return (at ^ (at >> 8) ^ (at >> 16) ^ 0x6d) & 0xff


def prepare(out):
    disk = out / 'cms-disk.img'
    with disk.open('wb') as image:
        image.truncate(DISK_SECTORS * SECTOR)
        mbr = bytearray(SECTOR)
        entry = 446
        mbr[entry + 4] = 0x07
        struct.pack_into('<II', mbr, entry + 8, PARTITION_FIRST, PARTITION_SECTORS)
        mbr[510:512] = b'\x55\xaa'
        image.seek(0)
        image.write(mbr)
        # Nonzero tail bytes make a failed or incomplete restore visible in the whole-image digest.
        tail = (PARTITION_FIRST + PARTITION_SECTORS + 16) * SECTOR
        image.seek(tail)
        image.write(bytes((at * 29 + 7) & 0xff for at in range(256 * SECTOR)))
    source = out / 'cms-source.bin'
    with source.open('wb') as output:
        piece = 1 << 20
        for first in range(0, CMS_BYTES, piece):
            output.write(bytes(pattern(at) for at in range(first, first + piece)))
    return disk, source


def digest(path):
    hashed = hashlib.sha256()
    with path.open('rb') as source:
        for piece in iter(lambda: source.read(1 << 20), b''):
            hashed.update(piece)
    return hashed.hexdigest()


def run(out):
    disk, source = prepare(out)
    before = digest(disk)
    log = out / 'cms-qemu.log'
    result = subprocess.run(
        [
            'sh', 'run-qemu.sh', 'atad-cms-qemu.kernel', 'atad-cms-qemu.bundle', log.name,
            '-nic', 'none', '-drive', f'file={disk.name},if=ide,index=0,format=raw',
            '-device', f'loader,file={source.name},addr=0x07000000,force-raw=on',
        ],
        cwd=out,
        env={**os.environ, 'MEM': '256', 'TIMEOUT': '180'},
        text=True,
        capture_output=True,
    )
    text = log.read_text(errors='replace')
    failures = []
    if result.returncode != 0:
        failures.append(result.stderr.strip())
    if 'cms-check: CMS capture matches 16777216 preloaded bytes' not in text:
        failures.append('the guest did not match the capture')
    if 'atad: master: the scratch sectors were restored and verified' not in text:
        failures.append('atad did not verify the scratch restore')
    if digest(disk) != before:
        failures.append('the IDE image changed')
    print(f'cms-qemu: {"FAIL: " + "; ".join(failures) if failures else "PASS"}; log {log}')
    if not failures:
        disk.unlink()
        source.unlink()
    return not failures


def remote(host, out):
    local = DROSS / 'target/atad-cms-test'
    build(local)
    command('ssh', host, f'mkdir -p {out}')
    command('scp', *local.iterdir(), f'{host}:{out}/')
    status = subprocess.run(['ssh', host, f'python3 {out}/test-cms-qemu.py run {out}'])
    command('rsync', '-a', f'{host}:{out}/cms-qemu.log', f'{local}/')
    return status.returncode == 0


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    sub = parser.add_subparsers(dest='action', required=True)
    sub.add_parser('build').add_argument('out', type=Path)
    sub.add_parser('run').add_argument('out', type=Path)
    far = sub.add_parser('remote')
    far.add_argument('host')
    far.add_argument('out')
    args = parser.parse_args()
    if args.action == 'build':
        build(args.out.resolve())
    elif args.action == 'run':
        sys.exit(0 if run(args.out.resolve()) else 1)
    else:
        sys.exit(0 if remote(args.host, args.out) else 1)


if __name__ == '__main__':
    main()
