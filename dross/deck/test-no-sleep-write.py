#!/usr/bin/env python3
"""QEMU-only actual no-final-sleep-write selector with retained AMDVI/CPU/MSI proof."""
import argparse
import json
from pathlib import Path
import shutil
import socket
import subprocess
import time

parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument('--smp', type=int, choices=(4, 8), default=8)
parser.add_argument('--cpu', choices=('amd', 'intel'), default='amd')
args = parser.parse_args()
workspace = Path(__file__).resolve().parents[1]
build = workspace / 'target/deck-no-write-pm'
out = build / f'qemu-{args.cpu}-{args.smp}'
out.mkdir(parents=True, exist_ok=True)
for package, target, features in [
    ('dross-boot', 'x86_64-unknown-uefi', []),
    ('init', 'x86_64-unknown-none', []),
    ('dross', 'x86_64-unknown-none', ['--features', 'unix,pm-platform-test,pm-no-sleep-write']),
]:
    subprocess.run(['cargo', 'build', '-p', package, '--release', '--target', target,
                    '--target-dir', str(build), *features], cwd=workspace, check=True)
esp = out / 'esp'
(esp / 'EFI/BOOT').mkdir(parents=True, exist_ok=True)
(esp / 'modules').mkdir(exist_ok=True)
shutil.copy2(build / 'x86_64-unknown-uefi/release/dross-boot.efi', esp / 'EFI/BOOT/BOOTX64.EFI')
shutil.copy2(build / 'x86_64-unknown-none/release/dross', esp / 'dross.elf')
shutil.copy2(build / 'x86_64-unknown-none/release/init', esp / 'modules/init')
(esp / 'modules/init.conf').write_bytes(b'reboot\n')
for prefix in ['/opt/homebrew/share/qemu', '/usr/local/share/qemu', '/usr/share/qemu']:
    firmware = Path(prefix)
    if (firmware / 'edk2-x86_64-code.fd').exists():
        break
else:
    raise SystemExit('OVMF firmware not found')
shutil.copy2(firmware / 'edk2-i386-vars.fd', out / 'vars.fd')
qmp_path = out / 'qmp.sock'
qmp_path.unlink(missing_ok=True)
log = out / 'serial.log'
log.unlink(missing_ok=True)
cpu = ('EPYC,-x2apic,-fxsr-opt,-misalignsse,-osvw,-topoext,-nrip-save,-xsavec'
       if args.cpu == 'amd' else 'IvyBridge,+x2apic')
command = [
    'qemu-system-x86_64', '-machine', 'q35,i8042=off', '-accel', 'tcg,thread=multi',
    '-cpu', cpu, '-smp', str(args.smp), '-m', '1G',
    '-device', 'AMDVI-PCI,id=amdvi,addr=10.0',
    '-device', 'amd-iommu,intremap=off,dma-remap=on,pci-id=amdvi',
    '-device', 'edu,addr=2.0',
    '-drive', f'if=pflash,format=raw,readonly=on,file={firmware / "edk2-x86_64-code.fd"}',
    '-drive', f'if=pflash,format=raw,file={out / "vars.fd"}',
    '-drive', f'format=raw,file=fat:rw:{esp}',
    '-device', 'isa-debug-exit,iobase=0xf4,iosize=4', '-serial', f'file:{log}',
    '-qmp', f'unix:{qmp_path},server=on,wait=off', '-display', 'none', '-no-reboot', '-net', 'none',
]
(out / 'command.json').write_text(json.dumps(command, indent=2) + '\n')
events = []
def qmp(stream, name):
    stream.write((json.dumps({'execute': name}) + '\n').encode())
    while True:
        reply = json.loads(stream.readline())
        events.append(reply)
        if 'error' in reply:
            raise RuntimeError(reply)
        if 'return' in reply:
            return reply['return']
connection = stream = None
wakes = 0
suspends = 0
with (out / 'qemu.log').open('w') as output:
    child = subprocess.Popen(command, stdout=output, stderr=output)
    try:
        deadline = time.monotonic() + 100
        while time.monotonic() < deadline and child.poll() is None:
            if stream is None and qmp_path.exists():
                connection = socket.socket(socket.AF_UNIX)
                connection.settimeout(2)
                connection.connect(str(qmp_path))
                stream = connection.makefile('rwb', buffering=0)
                events.append(json.loads(stream.readline()))
                qmp(stream, 'qmp_capabilities')
            if stream is not None and wakes == 0:
                if qmp(stream, 'query-status').get('status') == 'suspended':
                    suspends += 1
                    raise RuntimeError('No-write diagnostic unexpectedly suspended; no wake issued')
            time.sleep(.05)
        text = log.read_text(errors='replace') if log.exists() else ''
        passed = (child.poll() == 33 and wakes == 0 and suspends == 0 and
                  not any(e.get('event')=='SUSPEND' for e in events) and
                  f'exact diagnostic boundary passed with {args.smp} retained CPUs and AMDVI; READY1, no RESUMED' in text and
                  'original live domain/mapped frame survived diagnostic boundary; teardown revoked DMA' in text and
                  'exact-boundary live TLS/x87/MXCSR/vector state retained' in text and
                  text.count('retained EDU MSI fresh delivery passed')==3 and
                  text.count('flush_completed=true, resumed=false; kernel owners/CPUs restored')==2 and
                  text.count('flush_completed=false, resumed=false; kernel owners/CPUs restored')==1 and
                  'expired final callback rejected; no READY or driver-restore authority returned' in text and
                  'private S3 boundary passed' not in text)
        (out / 'result.json').write_text(json.dumps({'passed': passed, 'exit': child.poll(), 'qmp_wakes': wakes,'suspends':suspends,'actual_selector':True,'ready_flags':1,'resumed':False,'msi_proofs':text.count('retained EDU MSI fresh delivery passed'),'flush_receipts':text.count('flush_completed=true, resumed=false; kernel owners/CPUs restored'),'expired_callback_rejected':'expired final callback rejected; no READY or driver-restore authority returned' in text}, indent=2))
    finally:
        if child.poll() is None:
            child.terminate()
            child.wait(timeout=5)
        if stream is not None:
            stream.close()
        if connection is not None:
            connection.close()
        (out / 'qmp-events.json').write_text(json.dumps(events, indent=2) + '\n')
print('\n'.join(text.splitlines()[-30:]))
print(f'Exact no-write PM diagnostic: {passed}; {out}')
raise SystemExit(0 if passed else 1)
