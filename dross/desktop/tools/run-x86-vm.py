#!/usr/bin/env python3
"""Run a `cargo xtask image x86-vm` output in QEMU under KVM: q35 with an Intel IOMMU (interrupt remapping, as
run-qemu.sh runs it), an e1000 on QEMU's user network, the image's data.img as an NVMe drive, an xHCI controller with a
keyboard and mouse, and HDA (desktop/oscar/platforms/x86-vm.toml). Files saved in the VM stay in DIR/data.img.

With --check SECONDS it runs headless until the session is up (the launcher logs its list), checks that list against
the catalog (app_catalog.py check-log), stops the VM and exits 0; or exits 1 if the session isn't up in time. Each run
gets a new directory in DIR, with serial.log and run.json. Never under TCG: it needs /dev/kvm (an x86_64 Linux host)."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tempfile
import time


READY = 'launcher: lists '
FAILURES = ('panic', 'KERNEL PANIC', 'init: FAILED')


def firmware():
    for directory in ['/usr/share/qemu', '/usr/share/OVMF', '/usr/local/share/qemu', '/opt/homebrew/share/qemu']:
        for code, variables in [('edk2-x86_64-code.fd', 'edk2-i386-vars.fd'), ('OVMF_CODE.fd', 'OVMF_VARS.fd'),
                                ('OVMF_CODE_4M.fd', 'OVMF_VARS_4M.fd')]:
            if (Path(directory) / code).is_file():
                return Path(directory) / code, Path(directory) / variables
    sys.exit('no OVMF firmware found')


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('directory', type=Path)
    parser.add_argument('--check', type=int, metavar='SECONDS', help='headless: wait this long for the session, check it, stop')
    parser.add_argument('--headless', action='store_true')
    parser.add_argument('--ssh', type=int, metavar='PORT', help="forward this host port, on 127.0.0.1 only, to the guest's SSH")
    parser.add_argument('--smp', type=int, default=4)
    parser.add_argument('--memory', default='4G')
    parser.add_argument('--vnc', metavar='ADDRESS:DISPLAY', help="also show the screen over VNC there, with a password "
                        "QMP's set_password gives (tools/vm_session.py)")
    parser.add_argument('--qmp', type=Path, metavar='SOCKET', help="QEMU's QMP on this Unix socket")
    args = parser.parse_args()
    if not os.access('/dev/kvm', os.W_OK):
        sys.exit('Run on an x86_64 Linux host with KVM (/dev/kvm); this VM never runs under TCG.')
    directory = args.directory.resolve()
    manifest = json.loads((directory / 'manifest.json').read_text())
    for name, expected in manifest['files'].items():
        with (directory / name).open('rb') as source:
            if hashlib.file_digest(source, 'sha256').hexdigest() != expected['sha256']:
                sys.exit(f'Artifact hash mismatch: {name}')
    run = directory / f'run-{time.time_ns()}'
    (run / 'esp/EFI/BOOT').mkdir(parents=True)
    shutil.copy2(directory / 'DROSS.EFI', run / 'esp/EFI/BOOT/BOOTX64.EFI')
    code, variables = firmware()
    shutil.copy2(variables, run / 'vars.fd')
    sockets = tempfile.TemporaryDirectory(prefix='dross-x86-vm-')
    serial = run / 'serial.log'
    headless = args.headless or args.check is not None
    network = 'user,id=net0' + (f',hostfwd=tcp:127.0.0.1:{args.ssh}-:22' if args.ssh else '')
    command = ['qemu-system-x86_64', '-name', 'Dross x86-vm',
               '-machine', 'q35,i8042=off,kernel-irqchip=split', '-accel', 'kvm', '-cpu', 'host',
               '-smp', str(args.smp), '-m', args.memory,
               '-device', 'intel-iommu,intremap=on',
               '-drive', f'if=pflash,format=raw,readonly=on,file={code}', '-drive', f'if=pflash,format=raw,file={run}/vars.fd',
               '-drive', f'format=raw,file=fat:rw:{run}/esp',
               '-device', 'qemu-xhci,id=xhci', '-device', 'usb-kbd,bus=xhci.0,usb_version=1', '-device', 'usb-mouse,bus=xhci.0',
               '-drive', f'if=none,id=data,format=raw,file={directory}/data.img', '-device', 'nvme,drive=data,serial=dross-data',
               '-netdev', network, '-device', 'e1000,netdev=net0',
               '-audiodev', 'none,id=audio', '-device', 'intel-hda,id=hda', '-device', 'hda-output,bus=hda.0,audiodev=audio',
               '-device', 'isa-debug-exit,iobase=0xf4,iosize=4',
               '-serial', f'file:{serial}', '-monitor', f'unix:{sockets.name}/monitor.sock,server=on,wait=off',
               '-display', 'none' if headless else 'gtk', '-no-reboot',
               *(['-vnc', f'{args.vnc},password=on'] if args.vnc else []),
               *(['-qmp', f'unix:{args.qmp},server=on,wait=off'] if args.qmp else [])]
    (run / 'run.json').write_text(json.dumps({'source_sha': manifest['source_sha'], 'command': command}, indent=2) + '\n')
    print('SOURCE_SHA=' + manifest['source_sha'], flush=True)
    print('RUN_DIRECTORY=' + str(run), flush=True)
    if args.check is None:
        sys.exit(subprocess.run(command).returncode)
    qemu = subprocess.Popen(command, stdin=subprocess.DEVNULL)
    print(f'qemu pid {qemu.pid}', flush=True)
    end, text, problems = time.monotonic() + args.check, '', None
    try:
        while time.monotonic() < end and qemu.poll() is None:
            time.sleep(1)
            text = serial.read_text(errors='replace') if serial.exists() else ''
            if any(failure in text for failure in FAILURES):
                break
            if READY in text:
                # The list's line is complete once a newline follows it.
                if re.search(r'launcher: lists [^\r\n]*[\r\n]', text):
                    sys.path.insert(0, str(Path(__file__).resolve().parent))
                    import app_catalog
                    problems = app_catalog.check_log('x86-vm', text)
                    break
    finally:
        if qemu.poll() is None:
            qemu.terminate()
            try:
                qemu.wait(15)
            except subprocess.TimeoutExpired:
                qemu.kill()
        sockets.cleanup()
    text = serial.read_text(errors='replace') if serial.exists() else ''
    for line in text.splitlines():
        if re.search(r'launcher: (lists|hides)|panic|FAILED|init: ', line):
            print(line[:200])
    if problems is None:
        sys.exit(f'x86-vm: the session did not come up in {args.check} s (QEMU status {qemu.returncode}); see {serial}')
    for problem in problems:
        print(f'x86-vm: {problem}', file=sys.stderr)
    if problems:
        sys.exit(1)
    print(f'x86-vm: the session is up and the launcher listed the catalog\'s apps; see {serial}')


if __name__ == '__main__':
    main()
