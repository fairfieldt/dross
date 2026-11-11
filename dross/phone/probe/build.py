#!/usr/bin/env python3
"""Build a RAM-only inventory initramfs and attach it to a stock Android v1 kernel.

Requires Zig and mtools. Kernel and bootloader firmware are not modified.
The boot image uses the supplied stock kernel; only its ramdisk is replaced.
"""
import argparse
import gzip
import hashlib
from pathlib import Path
import struct
import subprocess

HERE = Path(__file__).resolve().parent


def archive(entries):
    out = bytearray()
    for ino, (name, mode, data, major, minor) in enumerate(entries, 1):
        encoded = name.encode() + b'\0'
        fields = [ino, mode, 0, 0, 1, 0, len(data), 0, 0, major, minor, len(encoded), 0]
        out += b'070701' + ''.join(f'{v:08x}' for v in fields).encode()
        out += encoded
        out += bytes(-len(out) % 4)
        out += data
        out += bytes(-len(out) % 4)
    return bytes(out) + bytes(-len(out) % 512)


def boot(stock, ramdisk):
    if stock[:8] != b'ANDROID!':
        raise ValueError('not an Android boot image')
    page, version = struct.unpack_from('<II', stock, 36)
    if page != 4096 or version != 1 or struct.unpack_from('<I', stock, 24)[0]:
        raise ValueError('requires a v1 stock image, 4096-byte pages, and no second stage')
    ks = struct.unpack_from('<I', stock, 8)[0]
    kernel = stock[page:page + ks]
    if len(kernel) != ks or kernel[:2] != b'\x1f\x8b':
        raise ValueError('missing stock gzip kernel')
    # Keep stock's kernel, appended DTBs, addresses, OS version, and cmdline.
    header = bytearray(stock[:page])
    struct.pack_into('<I', header, 16, len(ramdisk))
    digest = hashlib.sha1()
    for part in (kernel, ramdisk, b'', b''):
        digest.update(part + struct.pack('<I', len(part)))
    header[576:608] = digest.digest().ljust(32, b'\0')
    return bytes(header) + kernel + bytes(-len(kernel) % page) + ramdisk + bytes(-len(ramdisk) % page)


def main():
    p = argparse.ArgumentParser(description=__doc__.split('\n')[0])
    p.add_argument('--out', type=Path, required=True)
    p.add_argument('--stock', type=Path)
    p.add_argument('--timeout-test', action='store_true', help='QEMU-only: deliberately block collection; reboot after 5 seconds')
    a = p.parse_args()
    if a.timeout_test and a.stock is not None:
        p.error('--timeout-test does not produce a handset boot image')
    if not a.timeout_test and a.stock is None:
        p.error('--stock is required for a handset image')
    a.out.mkdir(parents=True, exist_ok=True)
    binary = a.out / 'init'
    cmd = ['zig', 'cc', '-target', 'aarch64-linux-musl', '-static', '-O2', '-Wall', '-Wextra']
    if a.timeout_test:
        cmd += ['-DPROBE_TEST_HANG', '-DPROBE_SECONDS=5']
    subprocess.run(cmd + [str(HERE / 'init.c'), '-o', str(binary)], check=True)
    # FAT stays in RAM. mtools formats a regular file without mounting it or needing root.
    fat = a.out / 'probe.fat'
    with fat.open('wb') as f:
        f.truncate(128 << 20)
    subprocess.run(['mformat', '-i', str(fat), '-v', 'DROSSPROBE', '::'], check=True)
    entries = [(d, 0o040755, b'', 0, 0) for d in ('dev', 'proc', 'sys', 'config', 'out')]
    entries += [('dev/console', 0o020600, b'', 5, 1), ('dev/null', 0o020666, b'', 1, 3),
                ('init', 0o100755, binary.read_bytes(), 0, 0)]
    if not a.timeout_test:
        entries += [('probe.fat', 0o100600, fat.read_bytes(), 0, 0)]
    entries += [('TRAILER!!!', 0, b'', 0, 0)]
    ramdisk = gzip.compress(archive(entries), mtime=0)
    (a.out / 'initramfs.gz').write_bytes(ramdisk)
    if a.stock:
        image = boot(a.stock.read_bytes(), ramdisk)
        (a.out / 'probe.img').write_bytes(image)
        print(f'{a.out / "probe.img"}: {len(image)} bytes, sha256 {hashlib.sha256(image).hexdigest()}')
    else:
        print(a.out / 'initramfs.gz')


if __name__ == '__main__':
    main()
