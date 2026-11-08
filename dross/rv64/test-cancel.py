#!/usr/bin/env python3
"""Finite RV64 pager/cancellation controls. Run only in an owned Voyage source tree."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import time
from pack import pack

ROOT = Path(__file__).resolve().parents[1]


def sha(path):
    with path.open('rb') as source:
        return hashlib.file_digest(source, 'sha256').hexdigest()


def verify(text):
    for number in range(1, 9):
        access = 'execute' if number % 2 == 0 else 'read'
        operation = ['supply', 'cancel', 'failed', 'invalid'][(number - 1) // 2]
        begin = f'cancel-check: begin {number} {access} {operation}'
        done = f'cancel-check: done {number} {access} {operation}'
        assert begin in text and done in text
        section = text.split(begin, 1)[1].split(done, 1)[0]
        fault = re.search(r'^(?:rv64: user fault|fault: ).*$', section, re.M)
        cancelled = 'paging: page-in cancelled ' in section
        if operation == 'cancel':
            assert cancelled and not fault, section
        elif operation == 'supply':
            assert not cancelled and not fault, section
        else:
            assert fault and not cancelled, section
        assert f'{done} exit=' in text
    assert text.count('account=0 PASS') == 8
    assert 'cancel-check: eight controlled cases and reclamation PASS' in text
    assert 'system: exit requested by init with code 0' in text


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--out', type=Path, required=True)
    parser.add_argument('--source-sha', required=True)
    args = parser.parse_args()
    out = args.out.resolve()
    if out.exists():
        parser.error('output exists; select a new evidence directory')
    out.mkdir(parents=True)
    env = dict(os.environ, CARGO_BUILD_JOBS='4', DROSS_BUILD_SHA=args.source_sha)
    with (out/'build.log').open('w') as log:
        for command in [
            ['cargo','build','--locked','--manifest-path','rv64/cancel-check/Cargo.toml',
             '--target','riscv64gc-unknown-none-elf','--release'],
            ['sh','rv64/build.sh','rv-unix'],
        ]:
            subprocess.run(command,cwd=ROOT,env=env,stdout=log,stderr=subprocess.STDOUT,check=True)
    kernel = out/'kernel.Image'
    child = out/'fixture.elf'
    shutil.copyfile(ROOT/'target/dross-rv64-rv-unix.Image', kernel)
    shutil.copyfile(ROOT/'rv64/cancel-check/target/riscv64gc-unknown-none-elf/release/rv64-cancel-check', child)
    for smp in [1,4]:
        directory = out/f'smp{smp}'
        directory.mkdir()
        bundle = directory/'private.modules'
        command = ['qemu-system-riscv64','-machine','virt','-cpu','sifive-u54','-smp',str(smp),
                   '-m','1G','-kernel',str(kernel),'-initrd',str(bundle),'-nographic',
                   '-monitor','none','-no-reboot','-nic','none']
        record = {'source':args.source_sha,'command':command,'kernel_sha256':sha(kernel),
                  'fixture_sha256':sha(child),'source_files':{str(p.relative_to(ROOT)):sha(p) for p in
                  [Path(__file__),ROOT/'rv64/cancel-check/src/main.rs',ROOT/'kernel/src/mem/address_space.rs',
                   ROOT/'kernel/src/arch/x86_64/paging.rs']}}
        (directory/'manifest.json').write_text(json.dumps(record,indent=2)+'\n')
        started = time.monotonic()
        pack(bundle,[('init',child),('child',child)])
        try:
            with (directory/'uart.log').open('wb') as log:
                result = subprocess.run(command,stdin=subprocess.DEVNULL,stdout=log,
                                        stderr=subprocess.STDOUT,timeout=30)
            assert result.returncode == 0
            verify((directory/'uart.log').read_text())
            record['passed'] = True
        finally:
            record['elapsed_seconds'] = time.monotonic()-started
            record['log_sha256'] = sha(directory/'uart.log')
            (directory/'result.json').write_text(json.dumps(record,indent=2)+'\n')
            bundle.unlink(missing_ok=True)


if __name__ == '__main__':
    main()
