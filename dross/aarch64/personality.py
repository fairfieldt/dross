#!/usr/bin/env python3
"""Runs the native controller suite (user/personality-test) on QEMU virt under HVF. Needs unix/build.py --arch aarch64."""
import argparse
from pathlib import Path
import subprocess
import sys
import tarfile

ROOT = Path(__file__).resolve().parents[1]
parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument('--cpus', default='4')
args = parser.parse_args()
out = ROOT / 'target/personality-aarch64'
out.mkdir(parents=True, exist_ok=True)
subprocess.run(['cargo', 'build', '--release', '--target', 'aarch64-unknown-none', '-p', 'personality-test'], cwd=ROOT, check=True)
subprocess.run(['sh', str(ROOT / 'user/personality-test/build-fixture.sh'), 'aarch64'], check=True)
rootfs = out / 'rootfs.tar'
with tarfile.open(rootfs, 'w', format=tarfile.USTAR_FORMAT) as archive:
    archive.add(out / 'personality-fixture', arcname='fixture')
    archive.add(ROOT / 'linux/rootfs/etc', arcname='etc')
conf = out / 'init.conf'
conf.write_text('native-check personality-test 0 @module/unixd=server @module/personality-fixture=fixture '
                '@module/rootfs.tar=rootfs @resource/system=system\nreboot\n')
subprocess.run([sys.executable, str(ROOT / 'aarch64/unix.py'), '--conf', str(conf), '--cpus', args.cpus, '--rootfs', str(rootfs),
                '--module', f'personality-test={ROOT}/target/aarch64-unknown-none/release/personality-test',
                '--module', f'personality-fixture={out}/personality-fixture', '--log', str(out / 'qemu.log'), '--timeout', '180'], check=True)
