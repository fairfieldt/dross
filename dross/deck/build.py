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
import tempfile
import sys

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / 'stability'))
import boot_return_policy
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


def validate_boot_modules(files):
    """Only the loader can manufacture the authenticated return-status handoff."""
    for name in files:
        effective=name.encode()[:31].split(b'\0',1)[0]
        if effective==b'boot.return.status':
            raise ValueError('boot.return.status is reserved for the loader')
        if effective==b'boot.return' and name!='boot.return':
            raise ValueError('boot.return requires its exact module name')
    if 'boot.return' in files:
        boot_return_policy.parse_policy(files['boot.return'])
        image=files.get('init',b'')
        if (len(image)<64 or image[:7]!=b'\x7fELF\x02\x01\x01'
                or struct.unpack_from('<HH',image,16)!=(2,62)):
            raise ValueError('boot.return requires the native x86-64 init image')
        if 'boot.trace' in files:
            raise ValueError('boot.return cannot be packaged with boot.trace')


def package(files, target, out, private_names=()):
    """Package prebuilt kernel/modules with the same loader and hash manifest."""
    validate_boot_modules(files)
    private_names = frozenset(private_names)
    private = bool(private_names)
    if not private_names.issubset(files):
        raise ValueError('private module is absent')
    if private:
        if out.is_symlink():
            raise ValueError('private output must be a directory, not a symlink')
        out.mkdir(parents=True, exist_ok=True, mode=0o700)
        out.chmod(0o700)
        if not target.resolve().is_relative_to(out.resolve()):
            raise ValueError('private Cargo target must be inside the private output directory')
    bundle = out / 'bundle'
    temporary = tempfile.NamedTemporaryFile(dir=out, prefix='.bundle-', delete=False) if private else None
    with (temporary if private else bundle.open('wb')) as stream:
        stream.write(b'DROSSBND')
        for name, data in files.items():
            encoded = name.encode()
            stream.write(struct.pack('<H', len(encoded)) + encoded + struct.pack('<Q', len(data)) + data)
        stream.write(struct.pack('<H', 0))
    if private:
        os.replace(temporary.name, bundle)
    run(['cargo', 'build', '-p', 'dross-boot', '--release', '--features', 'bundle',
         '--target', 'x86_64-unknown-uefi', '--target-dir', str(target)],
        env={**os.environ, 'DROSS_BUNDLE': str(bundle)})
    loader = out / 'DROSS.EFI'
    source = target / 'x86_64-unknown-uefi/release/dross-boot.efi'
    if private:
        with tempfile.NamedTemporaryFile(dir=out, prefix='.efi-', delete=False) as stream:
            with source.open('rb') as image:
                shutil.copyfileobj(image, stream)
            image_name = stream.name
        os.replace(image_name, loader)
        source.chmod(0o600)
    else:
        shutil.copy2(source, loader)
    # A hash of a password-containing DWFI object is a fast password oracle.
    # Redact both that module and its enclosing EFI, including length metadata.
    manifest = {name: ({'private': True} if name in private_names else
        {'bytes': len(data), 'sha256': hashlib.sha256(data).hexdigest()}) for name, data in files.items()}
    manifest['DROSS.EFI'] = ({'private': True} if private else
        {'bytes': loader.stat().st_size, 'sha256': hashlib.sha256(loader.read_bytes()).hexdigest()})
    encoded = (json.dumps(manifest, indent=2) + '\n').encode()
    if private:
        with tempfile.NamedTemporaryFile(dir=out, prefix='.manifest-', delete=False) as stream:
            stream.write(encoded)
            manifest_name = stream.name
        os.replace(manifest_name, out / 'manifest.json')
    else:
        (out / 'manifest.json').write_bytes(encoded)
    print(loader)

if __name__ == '__main__':
    main()
