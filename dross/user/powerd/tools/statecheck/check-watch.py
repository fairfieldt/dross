#!/usr/bin/env python3
"""Qualify the actual two-session observer with a synthetic-source CPU guest."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import selectors
import shutil
import subprocess
import sys
import time

ROOT = Path(__file__).resolve().parents[5]
CRATE = ROOT / 'dross/user/powerd/tools/statecheck'


def sha(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ['base', 'power-adoption', 'work', 'evidence']:
        parser.add_argument('--' + name, type=Path, required=True)
    args = parser.parse_args()
    base, work, evidence = args.base.resolve(), args.work.resolve(), args.evidence.resolve()
    if not base.is_relative_to(ROOT) or not work.is_relative_to(ROOT / 'target'):
        parser.error('base/work must be in this checkout; work under target/')
    if evidence.exists() or 'results' not in evidence.parts or 'target' in evidence.parts:
        parser.error('evidence must be a NEW persistent results directory')
    evidence.mkdir(parents=True)
    inputs = work / 'inputs'
    inputs.mkdir(parents=True, exist_ok=False)
    baseline = json.loads((base / 'manifest.json').read_text())
    power = json.loads(args.power_adoption.read_text())
    owner = Path(power['artifact']['path']).resolve()
    assert owner.is_relative_to(ROOT / 'target') and sha(owner) == power['artifact']['sha256']
    imported = {}
    for source, destination, expected in [
        (base / 'kernel.Image', inputs / 'kernel.Image', baseline['files']['kernel.Image']['sha256']),
        (base / 'modules/init', inputs / 'init', baseline['modules']['init']['sha256']),
        (owner, inputs / 'powerd', power['artifact']['sha256']),
    ]:
        assert sha(source) == expected, source
        shutil.copyfile(source, destination)
        imported[str(destination)] = {'source': str(source), 'sha256': expected, 'bytes': destination.stat().st_size}
    source_paths = sorted({
        p for directory in ['dross/user/powerd', 'dross/user/rt', 'dross/user/serviced', 'dross/abi']
        for p in (ROOT / directory).rglob('*') if p.is_file() and 'target' not in p.parts
        and (p.suffix in ['.rs', '.py', '.ld'] or p.name in ['Cargo.toml', 'Cargo.lock', 'README.md', 'POWER.md'])
    } | {ROOT / 'dross/Cargo.toml', ROOT / 'dross/Cargo.lock', ROOT / 'dross/user/user.ld'})
    record = {
        'head': subprocess.check_output(['git', 'rev-parse', 'HEAD'], cwd=ROOT, text=True).strip(),
        'scope': 'Actual reporter + Directory + adopted powerd in CPU guest; synthetic source, no physical calls/kernel build/SDK build',
        'sources': {str(p.relative_to(ROOT)): sha(p) for p in source_paths},
        'base_manifest_sha256': sha(base / 'manifest.json'),
        'power_adoption_sha256': sha(args.power_adoption), 'imported': imported, 'commands': [],
        'hardware_access': False, 'kernel_builds': 0, 'sdk_builds': 0,
    }

    def save():
        (evidence / 'manifest.json').write_text(json.dumps(record, indent=2) + '\n')

    def run(name, command, cwd=ROOT):
        with (evidence / (name + '.log')).open('w') as log:
            result = subprocess.run(command, cwd=cwd, stdout=log, stderr=subprocess.STDOUT)
        record['commands'].append({'name': name, 'command': command, 'cwd': str(cwd), 'status': result.returncode})
        save()
        print(name, result.returncode, flush=True)
        if result.returncode:
            print((evidence / (name + '.log')).read_text()[-12000:], flush=True)
            raise SystemExit(result.returncode)

    common = ['--locked', '--offline', '--target-dir', str(work / 'cargo')]
    tool = ['--manifest-path', str(CRATE / 'Cargo.toml')]
    run('host', ['cargo', 'test', *common, *tool, '--lib'])
    run('native', ['cargo', 'build', *common, *tool, '--release', '--target', 'aarch64-unknown-none',
                   '--features', 'cpu-fixture', '--bin', 'power-watchcheck', '--bin', 'power-watchcheck-cpu'])
    for target, name in [('x86_64-unknown-none', 'x86'), ('riscv64gc-unknown-none-elf', 'rv64')]:
        run(name, ['cargo', 'check', *common, *tool, '--target', target, '--features', 'native', '--bin', 'power-watchcheck'])
    run('serviced', ['cargo', 'build', *common, '--release', '--config', 'profile.release.debug=0',
                     '--target', 'aarch64-unknown-none', '-p', 'dross-serviced'], cwd=ROOT / 'dross')
    for name in ['power-watchcheck', 'power-watchcheck-cpu', 'serviced']:
        run(name + '-module', ['python3', str(ROOT / 'dross/rv64/module.py'),
                              str(work / 'cargo/aarch64-unknown-none/release' / name), str(inputs / name)])
    conf = inputs / 'init.conf'
    conf.write_text('native-check power-watchcheck-cpu 0 @module/powerd=module/powerd '
                    '@module/serviced=module/serviced @module/power-watchcheck=module/reporter\nreboot\n')
    sys.dont_write_bytecode = True
    sys.path.insert(0, str(ROOT / 'dross/rv64'))
    from pack import pack
    bundle = inputs / 'desktop.bundle'
    pack(bundle, [(p.name, p) for p in inputs.iterdir() if p.is_file() and p.name != 'kernel.Image'], include_entropy=False)
    command = ['qemu-system-aarch64', '-machine', 'virt,gic-version=3', '-accel', 'hvf', '-cpu', 'host',
               '-smp', '8', '-m', '2G', '-kernel', str(inputs / 'kernel.Image'), '-initrd', str(bundle),
               '-nographic', '-monitor', 'none', '-no-reboot', '-nic', 'none']
    record['guest_command'] = command
    record['sources_after_build'] = {str(p.relative_to(ROOT)): sha(p) for p in source_paths}
    record['changed_during_build'] = [p for p, h in record['sources'].items() if record['sources_after_build'][p] != h]
    save()
    started = time.monotonic()
    panic_seen = None
    output = bytearray()
    with subprocess.Popen(command, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.STDOUT) as guest, (evidence / 'serial.log').open('wb') as log:
        select = selectors.DefaultSelector()
        select.register(guest.stdout, selectors.EVENT_READ)
        try:
            while time.monotonic() - started < 45:
                if select.select(.1):
                    chunk = os.read(guest.stdout.fileno(), 65536)
                    if chunk:
                        output.extend(chunk)
                        log.write(chunk)
                        log.flush()
                    elif guest.poll() is not None:
                        break
                if panic_seen is None and any(s in output for s in [b'panicked at', b'panic on cpu']):
                    panic_seen = time.monotonic()
                if panic_seen is not None and time.monotonic() - panic_seen >= 2:
                    break
                if guest.poll() is not None:
                    break
        finally:
            if guest.poll() is None:
                guest.terminate()
            try:
                status = guest.wait(timeout=3)
            except subprocess.TimeoutExpired:
                guest.kill()
                status = guest.wait()
            select.close()
    text = output.decode(errors='replace')
    markers = [
        'independent cursors received two identical fresh observations PASS',
        'same session reusable PASS',
        'actual reporter two independent sessions, fresh generations and reusable timeout PASS',
        'actual reporter returns Unavailable on terminal source loss; owner retained PASS',
        'actual reporter refuses/closes extra bootstrap authority before Directory request PASS',
        'PASS filesystem-free synthetic-source gate; no physical transition or owner drain claim',
    ]
    checks = {m: m in text for m in markers}
    checks.update({'guest_exit0': status == 0, 'shutdown_success': 'aarch64: shutdown (success)' in text,
                   'no_panic': not any(s in text for s in ['panicked at', 'panic on cpu'])})
    record['sources_after_guest'] = {str(p.relative_to(ROOT)): sha(p) for p in source_paths}
    record['changed_after_guest'] = [p for p, h in record['sources'].items() if record['sources_after_guest'][p] != h]
    record['artifacts'] = {str(p.relative_to(work)): {'sha256': sha(p), 'bytes': p.stat().st_size}
                           for p in inputs.iterdir() if p.is_file()}
    save()
    result = {'passed': all(checks.values()) and not record['changed_during_build'] and not record['changed_after_guest'],
              'checks': checks, 'status': status, 'seconds': time.monotonic() - started,
              'hardware_access': False, 'sources_stable': not record['changed_during_build'] and not record['changed_after_guest']}
    (evidence / 'result.json').write_text(json.dumps(result, indent=2) + '\n')
    print(json.dumps(result, indent=2), flush=True)
    raise SystemExit(0 if result['passed'] else 1)


if __name__ == '__main__':
    main()
