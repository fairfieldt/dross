#!/usr/bin/env python3
"""Build an isolated Deck CPU/timer or USB/Ethernet test. Does not select a boot entry."""
import argparse
import ipaddress
import hashlib
import json
import os
from pathlib import Path
import shutil
import struct
import subprocess

ROOT = Path(__file__).resolve().parents[1]
OUT = ROOT / 'target/deck-smoke'

def run(args, **kwargs):
    subprocess.run(args, cwd=ROOT, check=True, **kwargs)

def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--io', action='store_true', help='Build the dock USB/Ethernet acceptance image')
    parser.add_argument('--address', type=ipaddress.IPv4Address, help='An address reserved for this dock MAC')
    parser.add_argument('--gateway', type=ipaddress.IPv4Address)
    args = parser.parse_args()
    if (args.io and not (args.address and args.gateway)) or (not args.io and (args.address or args.gateway)):
        parser.error('--io requires --address and --gateway; the CPU image needs neither')
    OUT.mkdir(parents=True, exist_ok=True)
    target = OUT / 'cargo'
    programs = ['init', 'pcid', 'usbd', 'usb-nettest'] if args.io else ['platform-smoke']
    packages = [item for name in ['dross', *programs] for item in ['-p', name]]
    run(['cargo', 'build', *packages, '--release',
         '--target', 'x86_64-unknown-none', '--target-dir', str(target)])
    binaries = target / 'x86_64-unknown-none/release'
    files = {'dross.elf': (binaries / 'dross').read_bytes(),
             'watchdog.seconds': b'120\n', 'boot.trace': b'1\n'}
    if args.io:
        files.update({name: (binaries / name).read_bytes() for name in programs})
        files['init.conf'] = (f'channel ethernet\nnative usbd @ethernet=ethernet\n'
            'native usbd %controller=0x0404\n'
            f'native-check usb-nettest 0 @ethernet=ethernet %address={args.address} %gateway={args.gateway}\n'
            'sleep 5000\nreboot\n').encode()
    else:
        files['init'] = (binaries / 'platform-smoke').read_bytes()
    package(files, target, OUT)


def package(files, target, out):
    """Package prebuilt kernel/modules with the same loader and hash manifest."""
    bundle = out / 'bundle'
    with bundle.open('wb') as stream:
        stream.write(b'DROSSBND')
        for name, data in files.items():
            encoded = name.encode()
            stream.write(struct.pack('<H', len(encoded)) + encoded + struct.pack('<Q', len(data)) + data)
        stream.write(struct.pack('<H', 0))
    run(['cargo', 'build', '-p', 'dross-boot', '--release', '--features', 'bundle',
         '--target', 'x86_64-unknown-uefi', '--target-dir', str(target)],
        env={**os.environ, 'DROSS_BUNDLE': str(bundle)})
    loader = out / 'DROSS.EFI'
    shutil.copy2(target / 'x86_64-unknown-uefi/release/dross-boot.efi', loader)
    manifest = {name: {'bytes': len(data), 'sha256': hashlib.sha256(data).hexdigest()} for name, data in files.items()}
    manifest['DROSS.EFI'] = {'bytes': loader.stat().st_size, 'sha256': hashlib.sha256(loader.read_bytes()).hexdigest()}
    (out / 'manifest.json').write_text(json.dumps(manifest, indent=2) + '\n')
    print(loader)

if __name__ == '__main__':
    main()
