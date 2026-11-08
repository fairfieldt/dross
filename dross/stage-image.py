#!/usr/bin/env python3
"""Build a self-contained test loader without changing the live netboot tree."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import struct
import subprocess

ROOT = Path(__file__).resolve().parent


def run(command, **kwargs):
    subprocess.run([str(value) for value in command], cwd=ROOT, check=True, **kwargs)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--out', required=True, type=Path)
    parser.add_argument('--init-conf', required=True, type=Path)
    parser.add_argument('--rootfs', required=True, type=Path)
    parser.add_argument('--features', default='audit-test')
    parser.add_argument('--native-only', action='store_true', help='Omit unixd from the build and boot bundle')
    parser.add_argument('--esp', type=Path, help='Use an already tested ESP snapshot instead of rebuilding its kernel and native programs')
    parser.add_argument('--module', action='append', default=[], metavar='NAME=FILE')
    parser.add_argument('--omit-module', action='append', default=[], metavar='NAME',
                        help='Leave a standard optional module out of a focused test bundle')
    args = parser.parse_args()
    if args.native_only and 'unix' in args.features.replace(',', ' ').split():
        parser.error('--native-only cannot enable the unix kernel feature')
    out = args.out.resolve()
    out.mkdir(parents=True, exist_ok=True)
    target = out / 'cargo'
    modules = out / 'modules'
    # A fresh manifest selects files; previous stage files cannot enter the image.
    modules.mkdir(exist_ok=True)
    features = ['--features', args.features] if args.features else []
    if not args.esp:
        run(['cargo', 'build', '-p', 'dross', '--release', '--target', 'x86_64-unknown-none',
             '--target-dir', target, *features])
        unixd = [] if args.native_only else ['-p', 'dross-unixd']
        run(['cargo', 'build', '-p', 'init', '-p', 'selftest', '-p', 'pcid', '-p', 'usbd', '-p', 'dross-serviced', *unixd,
             '--release', '--target', 'x86_64-unknown-none', '--target-dir', target])
        run([ROOT / 'user/c-api-test/build.sh'],
            env={**os.environ, 'OUT': str(out / 'c-api-test')})
    inputs = {'dross.elf': args.esp.resolve() / 'dross.elf' if args.esp else target / 'x86_64-unknown-none/release/dross',
              'rootfs.tar': args.rootfs.resolve(), 'init.conf': args.init_conf.resolve()}
    for name in ['init', 'selftest', 'pcid', 'usbd', 'unixd']:
        if args.native_only and name == 'unixd':
            continue
        inputs[name] = args.esp.resolve() / 'modules' / name if args.esp else target / 'x86_64-unknown-none/release' / name
    # New selftests exercise a real directory process and a freestanding C client.
    # Preserve older snapshot contents when explicitly using --esp.
    for name in ['serviced', 'c-api-test']:
        if args.esp:
            source = args.esp.resolve() / 'modules' / name
            if source.exists():
                inputs[name] = source
        else:
            inputs[name] = (out / 'c-api-test/c-api-test' if name == 'c-api-test'
                            else target / 'x86_64-unknown-none/release/serviced')
    supplied = set()
    for item in args.module:
        name, separator, path = item.partition('=')
        if not separator or not name or '/' in name or len(name.encode()) > 31:
            parser.error('module must be NAME=FILE with a name of at most 31 bytes')
        if name in supplied or name in {'dross.elf', 'rootfs.tar', 'init.conf'}:
            parser.error(f'duplicate module: {name}')
        if args.native_only and name == 'unixd':
            parser.error('--native-only cannot include unixd')
        supplied.add(name)
        inputs[name] = Path(path).resolve()
    for name in args.omit_module:
        if name not in {'selftest', 'pcid', 'usbd', 'unixd', 'serviced', 'c-api-test'}:
            parser.error(f'cannot omit required or unknown module: {name}')
        inputs.pop(name, None)
    # The loader stops on more than this, before it can show or log anything.
    limit = int(re.search(r'MAX_MODULES: usize = (\d+)', (ROOT / 'bootinfo/src/lib.rs').read_text())[1])
    if len(inputs) - 1 > limit:
        parser.error(f'{len(inputs) - 1} modules, and the loader takes at most {limit}')
    manifest = {}
    # Stripped test copies keep the ESP artifact compact. Originals stay intact.
    sysroot = Path(subprocess.check_output(['rustc', '--print', 'sysroot'], text=True).strip())
    objcopy = next(sysroot.glob('lib/rustlib/*/bin/llvm-objcopy'))
    staged = {}
    for name, source in sorted(inputs.items()):
        destination = modules / name
        shutil.copy2(source, destination)
        if destination.read_bytes()[:4] == b'\x7fELF':
            run([objcopy, '--strip-all', destination])
        staged[name] = destination
    bundle = out / 'bundle'
    with bundle.open('wb') as stream:
        stream.write(b'DROSSBND')
        for name, path in sorted(staged.items()):
            data = path.read_bytes()
            encoded = name.encode()
            stream.write(struct.pack('<H', len(encoded)) + encoded + struct.pack('<Q', len(data)) + data)
            manifest[name] = {'bytes': len(data), 'sha256': hashlib.sha256(data).hexdigest()}
        stream.write(struct.pack('<H', 0))
    run(['cargo', 'build', '-p', 'dross-boot', '--release', '--features', 'bundle',
         '--target', 'x86_64-unknown-uefi', '--target-dir', target],
        env={**os.environ, 'DROSS_BUNDLE': str(bundle)})
    loader = out / 'BOOTX64.EFI'
    shutil.copy2(target / 'x86_64-unknown-uefi/release/dross-boot.efi', loader)
    manifest['BOOTX64.EFI'] = {'bytes': loader.stat().st_size,
                              'sha256': hashlib.sha256(loader.read_bytes()).hexdigest()}
    (out / 'manifest.json').write_text(json.dumps(manifest, indent=2) + '\n')
    print(loader)


if __name__ == '__main__':
    main()
