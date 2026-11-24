#!/usr/bin/env python3
"""Run the desktop bundle in a local QEMU window, using hardware virtualization."""
import argparse
import hashlib
import json
from pathlib import Path
import platform
import shutil
import signal
import subprocess
import sys
import tempfile
import time
from desktop_profile import display_arguments
sys.path.insert(0, str(Path(__file__).resolve().parents[1] / 'rv64'))
from boot_time import with_boot_time

parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument('directory', type=Path)
parser.add_argument('--headless', action='store_true')
parser.add_argument('--ssh', type=int, metavar='PORT', help="forward this host port, on 127.0.0.1 only, to the guest's SSH (ship.py --port)")
parser.add_argument('--vnc', metavar='ADDRESS:DISPLAY', help="also show the screen over VNC there, with a password QMP's "
                    "set_password gives (tools/vm_session.py)")
parser.add_argument('--qmp', type=Path, metavar='SOCKET', help="QEMU's QMP on this Unix socket (default a private one)")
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
display = manifest.get('geometry')
run_directory = directory / f'run-{time.time_ns()}'
run_directory.mkdir()
sockets = tempfile.TemporaryDirectory(prefix='dross-desktop-')
socket_directory = Path(sockets.name)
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
           '-device', 'virtio-blk-device,drive=disk',
           *(display_arguments(display) if display else ['-device', 'virtio-gpu-device']),
           '-device', 'virtio-keyboard-device', '-device', 'virtio-mouse-device', '-device', 'virtio-tablet-device',
           '-nic', 'none', '-netdev', 'user,id=net' + (f',hostfwd=tcp:127.0.0.1:{args.ssh}-:22' if args.ssh else ''),
           '-device', 'virtio-net-device,netdev=net',
           '-audiodev', 'none,id=audio',
           '-serial', f'file:{run_directory}/serial.log',
           '-qmp', f'unix:{args.qmp.resolve() if args.qmp else socket_directory / "qmp.sock"},server=on,wait=off',
           '-monitor', f'unix:{socket_directory}/monitor.sock,server=on,wait=off',
           '-display', 'none' if args.headless else ('cocoa,zoom-to-fit=on,swap-opt-cmd=on,left-command-key=on' if darwin else 'gtk'), '-no-reboot',
           *(['-vnc', f'{args.vnc},password=on'] if args.vnc else [])]
boot_dtb = socket_directory / 'boot.dtb'
# QEMU builds the exact device tree without starting a guest. Keep its RNG seed
# inside the private temporary directory and do not retain/hash the tree.
dump_command = command.copy()
machine = dump_command.index('-machine') + 1
dump_command[machine] += f',dumpdtb={boot_dtb}'
dump_command[dump_command.index('-display') + 1] = 'none'
dump_command[dump_command.index('-serial') + 1] = 'none'
for option in ['-qmp', '-monitor', *(['-vnc'] if args.vnc else [])]:
    at = dump_command.index(option)
    del dump_command[at:at + 2]
try:
    # Bounded VM controllers stop the process group with SIGTERM. Unwind through
    # subprocess.run's child reaping and our private DTB cleanup on that path.
    def terminate(number, _frame):
        raise SystemExit(128 + number)
    signal.signal(signal.SIGTERM, terminate)
    subprocess.run(dump_command, check=True, timeout=15, stdout=subprocess.DEVNULL)
    epoch = time.time_ns() // 1_000_000_000
    private_dtb = bytearray(boot_dtb.read_bytes())
    updated_dtb = None
    try:
        updated_dtb = with_boot_time(private_dtb, epoch)
        boot_dtb.write_bytes(updated_dtb)
    finally:
        private_dtb[:] = bytes(len(private_dtb))
        if updated_dtb is not None:
            updated_dtb[:] = bytes(len(updated_dtb))
    command += ['-dtb', str(boot_dtb)]
    (run_directory / 'run.json').write_text(json.dumps({'source_sha': manifest['source_sha'],
        'boot_epoch': epoch,
        'command': command, 'geometry': display, 'data': str(directory / 'data.img')}, indent=2) + '\n')
    print('RUN_DIRECTORY=' + str(run_directory), flush=True)
    sys.exit(subprocess.run(command).returncode)
finally:
    sockets.cleanup()
