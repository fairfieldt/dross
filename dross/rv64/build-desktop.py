#!/usr/bin/env python3
"""The Unmatched's whole desktop as one bundle: the OpenGL compositor, gpud and Mesa r600, the shell in a terminal, and the launcher with
its programs, Doom and Quake. Needs `python3 unix/build.py --arch riscv64` first. MESA names `desktop/gpu/build-mesa-rv64.sh`'s install root,
with its headers, and QUAKE_DATA the directory holding the player's `pak0.pak`. Writes target/rv64-gl/desktop-bundle, which holds that data,
and with --test what `desktop/quakegl/test-qemu.py` boots, target/rv64-gl/desktop-test-bundle and desktop-board-test-bundle: the same, with a
seat on the serial console."""
import argparse, os, subprocess, tarfile
from pathlib import Path

import cohort
from pack import pack

ROOT = cohort.ROOT
OUTPUT = ROOT / 'target/rv64-gl'


def root(data):
    path = OUTPUT / 'desktop-root.tar'
    with tarfile.open(path, 'w', format=tarfile.USTAR_FORMAT) as tar:
        with tarfile.open(cohort.desktop_root()) as source:
            for member in source:
                tar.addfile(member, source.extractfile(member) if member.isfile() else None)
        # Mesa, what reaches gpud, and the directory for gpud's socket.
        tar.add(OUTPUT / 'root/usr/lib', arcname='usr/lib')
        tar.add(OUTPUT / 'root/run', arcname='run')
        tar.add(data, arcname='root/quake/id1')
    return path


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--test', action='store_true')
    args = parser.parse_args()
    mesa, data = os.environ['MESA'], os.environ['QUAKE_DATA']
    # build-gl.sh takes the loader from its ROOTFS, and the staged root has one.
    environment = dict(os.environ, MESA=mesa, ROOTFS=str(cohort.STAGE / 'rootfs.tar'))
    subprocess.run(['sh', 'rv64/build-gl.sh'], cwd=ROOT, check=True, env=environment)
    cohort.build_desktop()
    subprocess.run(['sh', 'desktop/quakegl/build-musl.sh'], cwd=ROOT, check=True,
                   env=dict(environment, MUSL=str(OUTPUT / 'root/lib/ld-musl-riscv64.so.1')))
    modules, _ = cohort.desktop()
    modules = dict(modules, unixd=OUTPUT / 'unixd.elf', gpud=ROOT / '../driver/target/gpud-musl/bin/gpud')
    modules['rootfs.tar'] = root(data)
    modules['oscar-windowd-gl'] = OUTPUT / 'oscar-windowd-gl'
    modules['oscar-quakegl'] = ROOT / 'desktop/target/quakegl-musl/bin/oscar-quakegl'
    pack(OUTPUT / 'desktop-bundle', list(modules.items()), include_entropy=False)
    if args.test:
        marker = OUTPUT / 'seat-test'
        marker.write_text('The serial console is a seat.\n')
        pack(OUTPUT / 'desktop-board-test-bundle', [*modules.items(), ('seat-test', marker)], include_entropy=False)
        # QEMU gives the kernel no entropy of its own.
        pack(OUTPUT / 'desktop-test-bundle', [*modules.items(), ('seat-test', marker)])
    print((OUTPUT / 'desktop-bundle').stat().st_size, 'bytes')


if __name__ == '__main__':
    main()
