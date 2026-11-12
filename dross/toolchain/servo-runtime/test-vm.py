#!/usr/bin/env python3
"""Run native VM/syscall/spawn lifecycle tests in an isolated ARM64 CPU guest."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import platform
import selectors
import subprocess
import sys
import time

sys.dont_write_bytecode = True
REPO = Path(__file__).resolve().parents[3]
sys.path.insert(0, str(REPO/'dross/rv64'))
from module import compact
from pack import pack


def sha(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ['kernel', 'init', 'vm', 'spawn', 'numbers', 'lifecycle', 'network', 'root', 'out']:
        parser.add_argument('--'+name, type=Path, required=True)
    apps = parser.add_mutually_exclusive_group()
    apps.add_argument('--engine', type=Path)
    apps.add_argument('--servo', type=Path)
    parser.add_argument('--normal-kernel', action='store_true', help='Use production kernel; paging self-audits are checked separately')
    parser.add_argument('--supervisor', type=Path)
    parser.add_argument('--tls-roots', type=Path)
    parser.add_argument('--servo-profile-denied', action='store_true')
    args = parser.parse_args()
    application = args.engine or args.servo
    if bool(application) != bool(args.supervisor):
        parser.error('application and supervisor are required together')
    if bool(args.servo) != bool(args.tls_roots) or (args.servo_profile_denied and not args.servo):
        parser.error('Servo requires explicit TLS roots; profile denial requires Servo')
    root, out = args.root.resolve(), args.out.resolve()
    root.mkdir(parents=True, exist_ok=True)
    out.mkdir(parents=True, exist_ok=True)
    modules = []
    inputs = {}
    for name, path in [('init', args.init), ('dross-c-native-vm', args.vm),
                       ('native-spawn-probe', args.spawn), ('dross-c-numbers', args.numbers), ('dross-c-fault-lifecycle', args.lifecycle), ('dross-c-network-authority', args.network),
                       *([('engine', application), ('oscar-native-supervisor', args.supervisor)] if application else [])]:
        path = path.resolve()
        target = root/(name+'.elf')
        data = path.read_bytes()
        if data[:6] != b'\x7fELF\x02\x01' or int.from_bytes(data[18:20], 'little') != 183:
            raise ValueError('native AArch64 executable required: '+str(path))
        target.write_bytes(compact(data))
        modules.append((name, target))
        inputs[str(path)] = sha(path)
    asset_options = ''
    if args.servo:
        roots = args.tls_roots.resolve()
        data = roots.read_bytes()
        if not 0 < len(data) <= 1 << 20 or b'-----BEGIN CERTIFICATE-----' not in data:
            raise ValueError('bounded PEM public root bundle required')
        target = root/'tls-roots.pem'
        target.write_bytes(data)
        modules.append(('tls-roots', target))
        inputs[str(roots)] = sha(roots)
        asset_options = (' @module/tls-roots=asset/tls-roots'
                         f' %asset-bytes/tls-roots={len(data)} %asset-sha256/tls-roots={sha(roots)}')
    supervised = ''
    if application:
        child = 'dross-mozjs-probe'
        if args.servo:
            mode = '--profile-denied' if args.servo_profile_denied else '--software'
            child = f'oscar-browser-native %arg={mode}'
        supervised = ('channel engine-owner\n'
                      f'native-check oscar-native-supervisor {1 if args.servo_profile_denied else 0}'
                      ' @module/engine=child @engine-owner=session-control'
                      f' %child-name={child}{asset_options} %run-ms=45000\n')
    configuration = root/'init.conf'
    configuration.write_text('check-timeout 60000\n'
        'native-check dross-c-native-vm 0\n'
        'native-check native-spawn-probe 0\n'
        'native-check dross-c-numbers 0\n'
        'native-check dross-c-fault-lifecycle 0\n'
        'native-check dross-c-network-authority 0\n' + supervised + 'reboot\n')
    modules.append(('init.conf', configuration))
    bundle = root/'modules.bundle'
    pack(bundle, modules)
    kernel = args.kernel.resolve()
    command = ['qemu-system-aarch64', '-name', 'Dross native runtime CPU tests',
               '-machine', 'virt,gic-version=3', '-accel', 'hvf' if platform.system() == 'Darwin' else 'kvm',
               '-cpu', 'host', '-smp', '4', '-m', '1G', '-kernel', str(kernel),
               '-initrd', str(bundle), '-nographic', '-monitor', 'none', '-no-reboot', '-nic', 'none']
    required = ['native-vm: PASS', 'native-spawn: PASS',
                'native-spawn: first instruction fault reached the preinstalled kernel endpoint',
                'native-spawn-probe exited with Ok(0)', 'dross-c-native-vm exited with Ok(0)',
                'dross-c-numbers exited with Ok(0)',
                'native-fault-lifecycle: serialized concurrent install/shutdown and repeated reopen/drain PASS',
                'dross-c-fault-lifecycle exited with Ok(0)',
                'native-network-authority: TCP/UDP/DNS denied without explicit factories PASS',
                'dross-c-network-authority exited with Ok(0)',
                'paging: native reservation decommit, shared-copy rejection and accounting passed',
                'paging: CoW completion respects concurrent protection revocation',
                'paging: sparse icache overlap visits requested pages and preserves empty-range convention',
                'all checks passed', 'aarch64: shutdown (success)']
    if args.normal_kernel:
        required = [message for message in required if not message.startswith('paging:')]
    if args.engine:
        required += ['native-mozjs: actual Ion frame entry passed',
                     'native-mozjs: Wasm load, OOB and illegal-instruction traps passed',
                     'native-mozjs: worker evaluation and teardown passed',
                     'native-mozjs: worker Wasm owner traps passed',
                     'native-mozjs: passed (evaluation/GC/thread/JIT/Wasm gate)',
                     'native-supervisor: child exit=0 faults=4 failure=None',
                     'oscar-native-supervisor exited with Ok(0)']
    if args.servo and not args.servo_profile_denied:
        required += ['servo-cohort: SQLite denied without a delegated namespace',
                     'servo-cohort: actual ephemeral SQL query passed; file-backed open denied',
                     'servo-cohort: local HTML/DOM/JavaScript/layout/native-GL pixels passed --software',
                     'servo-cohort: clean engine/context/fault shutdown PASS --software',
                     'native-supervisor: child exit=0 faults=0 failure=None',
                     'oscar-native-supervisor exited with Ok(0)']
    if args.servo_profile_denied:
        required += ['servo-cohort: actual ephemeral SQL query passed; file-backed open denied',
                     'servo-cohort: delegated TLS roots installed before resource workers',
                     'Failed to create ClientStorage storage directory', 'PermissionDenied',
                     'native-supervisor: child exit=101 faults=0 failure=None',
                     'oscar-native-supervisor exited with Ok(1)']
    inputs[str(kernel)] = sha(kernel)
    source_paths = ['dross/Cargo.toml', 'dross/Cargo.lock', 'dross/.cargo', '.cargo', 'dross/kernel', 'dross/abi', 'dross/user/rt', 'dross/user/init',
                    'dross/user/user.ld', 'dross/desktop/supervisor',
                    'dross/toolchain/c-runtime', 'dross/toolchain/host',
                    'dross/toolchain/std', 'dross/toolchain/c-smoke', 'dross/toolchain/sqlite',
                    'dross/desktop/browser/engine/m2', 'dross/desktop/browser/engine/native/context.rs',
                    'dross/toolchain/native-spawn-probe', 'dross/toolchain/servo-runtime',
                    'dross/toolchain/prepare.py', 'dross/toolchain/mesa/compiler.py',
                    'dross/toolchain/mesa/build-cxx.py', 'dross/toolchain/elf.py']
    source_names = subprocess.check_output(['git', 'ls-files', '--cached', '--others',
        '--exclude-standard', '--', *source_paths], cwd=REPO, text=True).splitlines()
    source = {name:sha(REPO/name) for name in sorted(set(source_names)) if (REPO/name).is_file()}
    (out/'source.json').write_text(json.dumps({
        'head':subprocess.check_output(['git', 'rev-parse', 'HEAD'], cwd=REPO, text=True).strip(),
        'source_files':source, 'scope':'Tested local kernel/ABI/RT/init/C/std/supervisor inputs; no source archive'},
        indent=2)+'\n')
    (out/'inputs.json').write_text(json.dumps({'command':command, 'inputs':inputs,
        'test_helper_sha256':sha(Path(__file__)), 'init_configuration':configuration.read_text(),
        'bundle_sha256':sha(bundle), 'required':required, 'timeout_s':60,
        'hardware_gpu_operations':0, 'normal_kernel':args.normal_kernel, 'sdk_preparation':False}, indent=2)+'\n')
    output = bytearray()
    started = time.monotonic()
    timed_out = early_failure = False
    failure_at = None
    with subprocess.Popen(command, cwd=REPO, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
                          stderr=subprocess.STDOUT) as child, (out/'serial.log').open('wb') as log:
        selector = selectors.DefaultSelector()
        selector.register(child.stdout, selectors.EVENT_READ)
        try:
            while True:
                if failure_at is not None and time.monotonic()-failure_at >= 1:
                    child.terminate()
                    break
                if time.monotonic()-started >= 60:
                    timed_out = True
                    child.kill()
                    break
                if not selector.select(.1):
                    if child.poll() is not None:
                        break
                    continue
                chunk = os.read(child.stdout.fileno(), 65536)
                if not chunk:
                    break
                output.extend(chunk)
                log.write(chunk)
                log.flush()
                if any(text in output for text in ([b'panic on cpu', b'checks FAILED'] +
                                                   ([] if args.servo_profile_denied else [b'panicked at']))):
                    early_failure = True
                    if failure_at is None:
                        failure_at = time.monotonic()
            code = child.wait(timeout=3)
        finally:
            if child.poll() is None:
                child.kill()
                child.wait()
            selector.close()
    text = output.decode(errors='replace')
    checks = {message:message in text for message in required}
    result = {'passed':code == 0 and all(checks.values()) and not timed_out and not early_failure,
              'status':code, 'checks':checks, 'timed_out':timed_out, 'early_failure':early_failure,
              'elapsed_s':time.monotonic()-started, 'hardware_gpu_operations':0,
              'cpu_guest_launches':1, 'sdk_preparation':False}
    result['source_unchanged'] = all(sha(REPO/name) == digest for name,digest in source.items())
    result['passed'] &= result['source_unchanged']
    if args.servo_profile_denied:
        result['no_volatile_success'] = 'servo-cohort: local HTML/' not in text
        result['passed'] &= result['no_volatile_success']
    (out/'result.json').write_text(json.dumps(result, indent=2)+'\n')
    print(json.dumps(result, indent=2))
    raise SystemExit(not result['passed'])


if __name__ == '__main__':
    main()
