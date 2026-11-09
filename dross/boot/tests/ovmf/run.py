#!/usr/bin/env python3
"""Build and run the disposable return-policy fixture on Linux with OVMF/KVM."""
import argparse
import hashlib
import json
from pathlib import Path
import shutil
import subprocess
import time

p=argparse.ArgumentParser(description=__doc__);p.add_argument('--out',type=Path,required=True);a=p.parse_args()
out=a.out.resolve();out.mkdir(mode=0o700,parents=True,exist_ok=False)
here=Path(__file__).resolve().parent
if 'target' in out.parts:raise ValueError('fixture evidence belongs outside target')
started=time.monotonic()
with (out/'build.log').open('wb') as log:
    subprocess.run(['nice','-n19','ionice','-c3','cargo','build','--manifest-path',str(here/'Cargo.toml'),
                    '--target','x86_64-unknown-uefi','--release','--target-dir',str(here/'target')],
                   stdout=log,stderr=subprocess.STDOUT,check=True)
esp=out/'esp';(esp/'EFI/BOOT').mkdir(parents=True);(esp/'EFI/DROSS').mkdir()
exe=here/'target/x86_64-unknown-uefi/release/boot-return-ovmf.efi'
for path in ['EFI/BOOT/BOOTX64.EFI','EFI/DROSS/RETURN.EFI']:shutil.copyfile(exe,esp/path)
shutil.copyfile('/usr/share/OVMF/OVMF_VARS_4M.fd',out/'vars.fd')
command=['nice','-n19','ionice','-c3','qemu-system-x86_64','-machine','q35','-accel','kvm','-cpu','host',
         '-smp','2','-m','1G','-drive','if=pflash,format=raw,readonly=on,file=/usr/share/OVMF/OVMF_CODE_4M.fd',
         '-drive',f'if=pflash,format=raw,file={out}/vars.fd','-drive',f'format=raw,file=fat:rw:{esp}',
         '-device','isa-debug-exit,iobase=0xf4,iosize=4','-serial',f'file:{out}/serial.log',
         '-display','none','-monitor','none','-net','none']
with (out/'qemu.log').open('wb') as log:
    try:r=subprocess.run(command,stdout=log,stderr=subprocess.STDOUT,timeout=45)
    except subprocess.TimeoutExpired:r=subprocess.CompletedProcess(command,124)
text=(out/'serial.log').read_text(errors='replace')
passed=r.returncode==33 and 'OVMF_RETURN_LIFECYCLE_PASS' in text and 'fixture policy and rejection checks passed' in text
result=dict(passed=passed,exit_code=r.returncode,seconds=round(time.monotonic()-started,3),command=command,
            fixture_sha256=hashlib.sha256(exe.read_bytes()).hexdigest(),
            exercised=['opt-out','malformed-policy-no-write','wrong-current-no-write','existing-BootNext-no-write',
                       'exact-load-option-check','owned-BootNext-write-readback','status-handoff',
                       'ExitBootServices','CF9-reset','firmware-consumed-BootNext','arbitrary-return-BootCurrent','unchanged-BootOrder-before-reset','post-reset-BootOrder-captured'],
            scope='OVMF/KVM fixture; physical Deck return remains unproved')
(out/'result.json').write_text(json.dumps(result,indent=2)+'\n');print(json.dumps(result,indent=2))
raise SystemExit(0 if passed else 1)
