#!/usr/bin/env python3
"""Prepare a native m1n1 payload candidate; never installs or contacts a device."""
import argparse
import gzip
import hashlib
import json
from pathlib import Path
import struct
import sys

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / 'rv64'))
from pack import encode, unpack

M1N1 = 'cf37927d6bf47c502136e7d2c9e61f946b0b8745'
INITRAMFS = b'm1n1_initramfs'


def payload(image, dtb, bundle):
    if len(image) < 64 or image[56:60] != b'ARM\x64':
        raise ValueError('expected Linux AArch64 Image')
    size, flags = struct.unpack_from('<QQ', image, 16)
    # Native decompressor reserves image_size bytes; never let it truncate the Image.
    if size < len(image) or size > 512 * 1024 * 1024 or (flags >> 1 & 3) != 1 or flags & 1:
        raise ValueError('expected bounded little-endian 4 KiB Image')
    if (len(dtb) < 40 or dtb[:4] != b'\xd0\x0d\xfe\xed'
            or struct.unpack_from('>I', dtb, 4)[0] != len(dtb)):
        raise ValueError('invalid DTB size or magic')
    modules = unpack(bundle)
    if 'entropy.seed' in modules:
        raise ValueError('stored entropy is forbidden; require fresh m1n1 rng-seed')
    if not {'init', 'init.conf'} <= modules.keys():
        raise ValueError('missing init bootstrap')
    # Packaging UTC is not boot UTC. Without a target RTC implementation the kernel reports zero.
    modules.pop('boot-epoch', None)
    bundle = encode(modules.items())
    if len(bundle) >= 2**32:
        raise ValueError('initramfs exceeds m1n1 uint32 size')
    # A raw Image stops m1n1's scanner; gzip gives it an explicit consumed length.
    return (dtb + INITRAMFS + struct.pack('<I', len(bundle)) + bundle
            + gzip.compress(image, mtime=0) + bytes(64))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--tools', type=Path, required=True, help='this checkout\'s host-setup.py output')
    parser.add_argument('--desktop', type=Path, required=True, help='this checkout\'s composed desktop')
    parser.add_argument('--out', type=Path, required=True)
    args = parser.parse_args()
    for path in (args.tools, args.desktop, args.out):
        if not path.resolve().is_relative_to(ROOT / 'target'):
            parser.error('Inputs and output must be under this checkout\'s target/.')
    manifest = json.loads((args.tools / 'host-tools.json').read_text())
    if (manifest['m1n1_revision'] != M1N1 or manifest['personalized'] is not False
            or manifest.get('dross_initrd_alignment') != 16384):
        parser.error('Require pinned m1n1 and an unpersonalized DTB template.')
    boot = (args.tools / 'vendor/m1n1/build/m1n1.bin').read_bytes()
    dtb = (args.tools / 't8112-j413.dtb').read_bytes()
    for data, key in ((boot, 'm1n1_sha256'), (dtb, 'dtb_sha256')):
        if hashlib.sha256(data).hexdigest() != manifest[key]:
            parser.error('Host tools hash mismatch: ' + key)
    image = (args.desktop / 'kernel.Image').read_bytes()
    bundle = (args.desktop / 'desktop.bundle').read_bytes()
    candidate = boot + payload(image, dtb, bundle)
    args.out.mkdir(parents=True, exist_ok=True)
    (args.out / 'boot.bin').write_bytes(candidate)
    receipt = {'format': 'm1n1-native-payload-v1', 'm1n1_revision': M1N1,
               'inputs': {name: hashlib.sha256(data).hexdigest() for name, data in
                          [('m1n1.bin', boot), ('template.dtb', dtb), ('kernel.Image', image), ('desktop.bundle', bundle)]},
               'boot_sha256': hashlib.sha256(candidate).hexdigest(), 'boot_bytes': len(candidate),
               'qualification': 'source-tested candidate; no physical boot qualification',
               'clock': 'no host epoch; target RTC/time synchronization remains required'}
    (args.out / 'manifest.json').write_text(json.dumps(receipt, indent=2) + '\n')


if __name__ == '__main__':
    main()
