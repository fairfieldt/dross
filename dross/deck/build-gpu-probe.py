#!/usr/bin/env python3
"""Build bounded native Van Gogh hardware checks. Does not select a boot entry."""
from pathlib import Path
import argparse
import io
import subprocess
import tarfile
from build import ROOT, package, run

OUT = ROOT / 'target/deck-gpu-probe'


def main():
    parser = argparse.ArgumentParser()
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument('--display', action='store_true', help='test scanout flips and restoration')
    mode.add_argument('--memory', action='store_true', help='test GMC initialization and invalidation')
    mode.add_argument('--sdma-firmware', type=Path, help='test the SDMA ring with this vangogh_sdma.bin')
    mode.add_argument('--graphics-firmware', type=Path, help='test GFX and SDMA with captured vangogh_*.bin files in this directory')
    args = parser.parse_args()
    OUT.mkdir(parents=True, exist_ok=True)
    driver = ROOT.parent / 'driver'
    subprocess.run(['sh', 'gpud/build-musl.sh'], cwd=driver, check=True)
    target = OUT / 'cargo'
    run(['cargo', 'build', '-p', 'dross', '--features', 'unix', '--release',
         '--target', 'x86_64-unknown-none', '--target-dir', str(target)])
    run(['cargo', 'build', '-p', 'init', '-p', 'pcid', '-p', 'usbd', '-p', 'dross-unixd', '--release',
         '--target', 'x86_64-unknown-none', '--target-dir', str(target)])
    binaries = target / 'x86_64-unknown-none/release'
    rootfs = io.BytesIO()
    # Explicit captured metadata for the NBIO bridge; hardware discovery intake is separate.
    discovery = (driver / 'platform/tests/data/steamdeck-lcd-discovery.bin').read_bytes()
    with tarfile.open(fileobj=rootfs, mode='w') as archive:
        entry = tarfile.TarInfo('discovery.bin')
        entry.size = len(discovery)
        entry.mode = 0o444
        archive.addfile(entry, io.BytesIO(discovery))
        firmware_paths = ([args.graphics_firmware / f'vangogh_{name}.bin'
                           for name in ['sdma', 'pfp', 'me', 'ce', 'mec', 'mec2', 'rlc', 'asd', 'toc']]
                          if args.graphics_firmware else [args.sdma_firmware] if args.sdma_firmware else [])
        for path in firmware_paths:
            firmware = path.read_bytes()
            entry = tarfile.TarInfo(f'lib/firmware/amdgpu/{path.name}')
            entry.size, entry.mode = len(firmware), 0o444
            archive.addfile(entry, io.BytesIO(firmware))
    files = {name: (binaries / name).read_bytes() for name in ['init', 'pcid', 'usbd', 'unixd']}
    command = ('init --discovery /discovery.bin' if args.graphics_firmware else
               'deck-sdma-test --discovery /discovery.bin' if args.sdma_firmware else
               'deck-memory-test --discovery /discovery.bin' if args.memory else
               'deck-display-test --discovery /discovery.bin' if args.display
               else 'probe --read-only --discovery /discovery.bin')
    files.update({'dross.elf': (binaries / 'dross').read_bytes(),
        'rootfs.tar': rootfs.getvalue(),
        'gpud': (driver / 'target/gpud-musl/bin/gpud').read_bytes(),
        'watchdog.seconds': b'120\n', 'boot.trace': b'1\n',
        'init.conf': f'native usbd\ncheck gpud 0 {command} 0000:04:00.0\nsleep 5000\nreboot\n'.encode()})
    package(files, target, OUT)


if __name__ == '__main__':
    main()
