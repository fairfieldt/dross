#!/usr/bin/env python3
"""Qualify additive lid API with actual native services, synthetic source only."""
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


def sha(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ['base', 'work', 'evidence']:
        parser.add_argument('--' + name, type=Path, required=True)
    args = parser.parse_args()
    base, work, evidence = args.base.resolve(), args.work.resolve(), args.evidence.resolve()
    if not base.is_relative_to(ROOT) or not work.is_relative_to(ROOT / 'target'):
        parser.error('base must belong to this checkout; work must be under its target/')
    if evidence.exists() or 'results' not in evidence.parts or 'target' in evidence.parts:
        parser.error('evidence must be a NEW persistent results directory')
    evidence.mkdir(parents=True)
    inputs = work / 'inputs'
    inputs.mkdir(parents=True, exist_ok=False)
    baseline = json.loads((base / 'manifest.json').read_text())
    imported = {}
    for source, destination, expected in [
        (base / 'kernel.Image', inputs / 'kernel.Image', baseline['files']['kernel.Image']['sha256']),
        (base / 'modules/init', inputs / 'init', baseline['modules']['init']['sha256']),
    ]:
        assert sha(source) == expected, source
        shutil.copyfile(source, destination)
        imported[str(destination)] = {'source': str(source), 'sha256': expected, 'bytes': destination.stat().st_size}
    paths = sorted({
        p for directory in ['user/powerd', 'user/apple-smc', 'user/apple-rtkit', 'user/serviced', 'user/rt', 'abi']
        for p in (ROOT / 'dross' / directory).rglob('*') if p.is_file() and 'target' not in p.parts
        and (p.suffix in ['.rs', '.py', '.md', '.ld'] or p.name in ['Cargo.toml', 'Cargo.lock'])
    } | {ROOT / ('dross/' + p) for p in ['Cargo.toml', 'Cargo.lock', '.cargo/config.toml', 'user/user.ld', 'protocol/schema.def', 'protocol/include/oscar_schema.h']})
    record = {
        'head': subprocess.check_output(['git', 'rev-parse', 'HEAD'], cwd=ROOT, text=True).strip(),
        'scope': 'Actual native Directory + new powerd + public Client + fixed SMC lid Service; explicitly synthetic Source only',
        'sources_before': {str(p.relative_to(ROOT)): sha(p) for p in paths},
        'base_manifest_sha256': sha(base / 'manifest.json'), 'imported': imported, 'commands': [],
        'physical_hardware_calls': 0, 'kernel_builds': 0, 'sdk_builds': 0,
    }

    def save():
        (evidence / 'manifest.json').write_text(json.dumps(record, indent=2) + '\n')

    def run(name, command):
        with (evidence / (name + '.log')).open('w') as log:
            result = subprocess.run(command, cwd=ROOT / 'dross', stdout=log, stderr=subprocess.STDOUT)
        record['commands'].append({'name': name, 'command': command, 'status': result.returncode})
        save()
        print(name, result.returncode, flush=True)
        if result.returncode:
            print((evidence / (name + '.log')).read_text()[-14000:], flush=True)
            raise SystemExit(result.returncode)

    common = ['--locked', '--offline', '--target-dir', str(work / 'cargo')]
    tool = ['--manifest-path', str(ROOT / 'dross/user/powerd/tools/lidcheck/Cargo.toml')]
    radio = ['--manifest-path', str(ROOT / 'dross/user/apple-smc/tools/radio-check/Cargo.toml')]
    run('host', ['cargo', 'test', *common, '-p', 'powerd', '-p', 'apple-smc', '--lib', '--no-default-features'])
    run('checked-transport', ['cargo', 'test', *common, '-p', 'apple-rtkit', '--lib'])
    run('radio-host', ['cargo', 'test', *common, *radio, '--lib'])
    run('owners', ['cargo', 'build', *common, '--release', '--config', 'profile.release.debug=0', '--target', 'aarch64-unknown-none',
                   '-p', 'powerd', '-p', 'apple-smc', '-p', 'dross-serviced'])
    run('native', ['cargo', 'build', *common, *tool, '--release', '--target', 'aarch64-unknown-none', '--features', 'native', '--bins'])
    run('radio-native', ['cargo', 'build', *common, *radio, '--release', '--target', 'aarch64-unknown-none', '--features', 'native', '--bins'])
    for target, name in [('x86_64-unknown-none', 'x86'), ('riscv64gc-unknown-none-elf', 'rv64')]:
        run(name + '-powerd', ['cargo', 'check', *common, '--target', target, '-p', 'powerd'])
        run(name + '-reporter', ['cargo', 'check', *common, *tool, '--target', target, '--features', 'native', '--bin', 'power-lidcheck'])
    modules = {'init': inputs / 'init'}
    for name in ['apple-smc', 'powerd', 'serviced', 'power-lidcheck', 'power-lidcheck-cpu', 'smc-radio-cpu-check', 'smc-radio-statecheck']:
        destination = inputs / name
        run(name + '-module', ['python3', str(ROOT / 'dross/rv64/module.py'), str(work / 'cargo/aarch64-unknown-none/release' / name), str(destination)])
        if name != 'apple-smc':
            modules[name] = destination
    conf = inputs / 'init.conf'
    conf.write_text('native-check smc-radio-cpu-check 0 @module/smc-radio-statecheck=module/reporter\n'
                    'native-check power-lidcheck-cpu 0 @module/powerd=module/powerd @module/serviced=module/serviced @module/power-lidcheck=module/reporter\nreboot\n')
    (evidence / 'init.conf').write_text(conf.read_text())
    sys.dont_write_bytecode = True
    sys.path.insert(0, str(ROOT / 'dross/rv64'))
    from pack import pack
    bundle = inputs / 'desktop.bundle'
    pack(bundle, [*modules.items(), ('init.conf', conf)], include_entropy=False)
    command = ['qemu-system-aarch64', '-machine', 'virt,gic-version=3', '-accel', 'hvf', '-cpu', 'host', '-smp', '8', '-m', '2G',
               '-kernel', str(inputs / 'kernel.Image'), '-initrd', str(bundle), '-nographic', '-monitor', 'none', '-no-reboot', '-nic', 'none']
    record['guest_command'] = command
    record['sources_after_build'] = {str(p.relative_to(ROOT)): sha(p) for p in paths}
    save()
    start = time.monotonic()
    output = bytearray()
    panic_seen = None
    with subprocess.Popen(command, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.STDOUT) as guest, (evidence / 'serial.log').open('wb') as log:
        select = selectors.DefaultSelector()
        select.register(guest.stdout, selectors.EVENT_READ)
        try:
            while time.monotonic() - start < 40:
                if select.select(.1):
                    chunk = os.read(guest.stdout.fileno(), 65536)
                    if chunk:
                        output.extend(chunk); log.write(chunk); log.flush()
                    elif guest.poll() is not None:
                        break
                if panic_seen is None and any(x in output for x in [b'panicked at', b'panic on cpu']):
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
                guest.kill(); status = guest.wait()
            select.close()
    text = output.decode(errors='replace')
    markers = [
        'SMC radio CPU: PASS synthetic source only; no physical rail/PERST/PCIe/radio acceptance',
        'consumed tiny wait sends no private query and same public endpoint is reusable PASS',
        'actual two-client queries serialize fresh captures while peer Describe State Watch progress PASS',
        'abandoned short public caller cannot shorten cancel replay or poison intrinsic private query; next client healthy PASS',
        'wrong metadata stays Unavailable without READ or fabricated Open while battery clients remain healthy PASS',
        'absent route clears additive Describe bit and returns Unsupported without changing battery protocol PASS',
        'private correlation attachment and accepted-send timeout isolate source with retained endpoint and no replay PASS',
        'reporter refuses extra authority and private source requires actual Channel type PASS',
        'power-lidcheck: PASS two independent current-state queries and reusable consumed timeout; no physical lid transition or sleep claim',
        'power lid CPU: PASS actual native common API pipeline with synthetic source only; no hardware lid transition or sleep claim',
    ]
    checks = {m: m in text for m in markers}
    checks.update({'guest_exit0': status == 0, 'shutdown_success': 'aarch64: shutdown (success)' in text,
                   'no_panic': not any(x in text for x in ['panicked at', 'panic on cpu'])})
    record['sources_after_guest'] = {str(p.relative_to(ROOT)): sha(p) for p in paths}
    record['source_changes'] = [p for p, h in record['sources_before'].items()
                                if record['sources_after_build'][p] != h or record['sources_after_guest'][p] != h]
    record['artifacts'] = {str(p.relative_to(work)): {'sha256': sha(p), 'bytes': p.stat().st_size} for p in inputs.iterdir() if p.is_file()}
    save()
    result = {'passed': all(checks.values()) and not record['source_changes'], 'checks': checks, 'status': status,
              'seconds': time.monotonic() - start, 'sources_stable': not record['source_changes'],
              'physical_hardware_calls': 0, 'kernel_builds': 0, 'sdk_builds': 0}
    (evidence / 'result.json').write_text(json.dumps(result, indent=2) + '\n')
    print(json.dumps(result, indent=2), flush=True)
    raise SystemExit(0 if result['passed'] else 1)


if __name__ == '__main__':
    main()
