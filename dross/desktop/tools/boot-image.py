#!/usr/bin/env python3
"""Builds a machine's boot image: the kernel and what reaches the disk and the network. The rest comes from the disk, put
there by ship.py --system. usage: boot-image.py MACHINE OUT"""
import subprocess, sys, tarfile, tempfile
from pathlib import Path

desktop = Path(__file__).resolve().parents[1]
dross = desktop.parent


def main():
    if len(sys.argv) != 3:
        sys.exit(__doc__)
    machine, out = sys.argv[1], Path(sys.argv[2]).resolve()
    out.mkdir(parents=True, exist_ok=True)
    subprocess.run(['cargo', 'build', '-p', 'fsd', '--release', '--target', 'x86_64-unknown-none'], cwd=dross, check=True, stderr=subprocess.DEVNULL)
    modules = {'fsd': dross / 'target/x86_64-unknown-none/release/fsd', 'ethd': dross / 'target/linux/ethd',
               'unix-netd': dross / 'unix/target/esp/modules/unix-netd'}
    with tempfile.TemporaryDirectory() as scratch:
        rootfs = Path(scratch) / 'empty.tar'
        with tarfile.open(rootfs, 'w', format=tarfile.USTAR_FORMAT):
            pass
        subprocess.run([sys.executable, dross / 'stage-image.py', '--out', out, '--init-conf', desktop / f'oscar/boot-{machine}.conf',
                        '--rootfs', rootfs, '--features', 'unix', *[f'--module={name}={path}' for name, path in modules.items()]],
                       cwd=dross, check=True, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    print(out / 'BOOTX64.EFI')


if __name__ == '__main__':
    main()
