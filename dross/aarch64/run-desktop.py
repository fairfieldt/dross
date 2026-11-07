#!/usr/bin/env python3
"""Run the desktop bundle in a local QEMU window, using hardware virtualization."""
import argparse
import hashlib
import json
from pathlib import Path
import platform
import shutil
import subprocess
import sys

parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument('directory', type=Path)
parser.add_argument('--headless', action='store_true')
args = parser.parse_args()
directory = args.directory.resolve()
if platform.machine().lower() not in ('arm64', 'aarch64'):
    sys.exit('Run on an ARM64 host with HVF or KVM.')
for name in ['kernel.Image', 'desktop.bundle', 'data.img', 'manifest.json']:
    if not (directory / name).is_file():
        sys.exit(f'Missing {directory / name}')
manifest = json.loads((directory / 'manifest.json').read_text())
for name, expected in manifest['files'].items():
    with (directory / name).open('rb') as source:
        digest = hashlib.file_digest(source, 'sha256').hexdigest()
    if digest != expected['sha256']:
        sys.exit(f'Artifact hash mismatch: {name}')
print('SOURCE_SHA=' + manifest['source_sha'], flush=True)
qemu = shutil.which('qemu-system-aarch64')
if not qemu:
    sys.exit('Install qemu-system-aarch64 and add it to PATH.')
darwin = platform.system() == 'Darwin'
command = [qemu, '-name', 'Dross — AArch64', '-machine', 'virt,gic-version=3',
           '-accel', 'hvf' if darwin else 'kvm', '-cpu', 'host', '-smp', '4', '-m', '4G',
           '-global', 'virtio-mmio.force-legacy=false',
           '-kernel', str(directory / 'kernel.Image'), '-initrd', str(directory / 'desktop.bundle'),
           '-drive', f'if=none,id=disk,format=raw,file={directory}/data.img',
           '-device', 'virtio-blk-device,drive=disk', '-device', 'virtio-gpu-device',
           '-device', 'virtio-keyboard-device', '-device', 'virtio-mouse-device', '-device', 'virtio-tablet-device',
           '-nic', 'none', '-netdev', 'user,id=net', '-device', 'virtio-net-device,netdev=net',
           '-audiodev', 'none,id=audio',
           '-serial', f'file:{directory}/serial.log',
           '-qmp', f'unix:{directory}/qmp.sock,server=on,wait=off',
           '-monitor', f'unix:{directory}/monitor.sock,server=on,wait=off',
           '-display', 'none' if args.headless else ('cocoa,swap-opt-cmd=on,left-command-key=on' if darwin else 'gtk'), '-no-reboot']
sys.exit(subprocess.run(command).returncode)
