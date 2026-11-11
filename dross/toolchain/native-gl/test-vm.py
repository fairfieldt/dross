#!/usr/bin/env python3
"""Run real native GL/Surfman software acceptance in an isolated CPU guest."""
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
    for name in ['kernel', 'init', 'software', 'surfman', 'root', 'out']:
        parser.add_argument('--'+name, type=Path, required=True)
    args = parser.parse_args()
    root, out = args.root.resolve(), args.out.resolve()
    root.mkdir(parents=True, exist_ok=True)
    out.mkdir(parents=True, exist_ok=True)
    modules = []
    inputs = {}
    for name, path in [('init', args.init), ('dross-gl-check', args.software),
                       ('dross-surfman-check', args.surfman)]:
        path = path.resolve()
        target = root/(name+'.elf')
        data = path.read_bytes()
        if data[:6] != b'\x7fELF\x02\x01' or int.from_bytes(data[18:20], 'little') != 183:
            raise ValueError('native AArch64 executable required: '+str(path))
        target.write_bytes(compact(data))
        modules.append((name, target))
        inputs[str(path)] = sha(path)
    configuration = root/'init.conf'
    configuration.write_text('check-timeout 30000\nnative-check dross-gl-check 0\n'
                             'native-check dross-surfman-check 0\nreboot\n')
    modules.append(('init.conf', configuration))
    bundle = root/'modules.bundle'
    pack(bundle, modules)
    kernel = args.kernel.resolve()
    command = ['qemu-system-aarch64', '-name', 'Dross native GL software',
               '-machine', 'virt,gic-version=3', '-accel', 'hvf' if platform.system() == 'Darwin' else 'kvm',
               '-cpu', 'host', '-smp', '4', '-m', '1G', '-kernel', str(kernel),
               '-initrd', str(bundle), '-nographic', '-monitor', 'none', '-no-reboot', '-nic', 'none']
    required = ['native-gl: repeated create/close and independent thread contexts passed',
                'native-gl: PASS (software context; hardware and EGL acceptance remain separate)',
                'native-surfman: GL/GLES completed snapshots, row/state preservation and cross-thread transfer PASS (software)',
                'dross-gl-check exited with Ok(0)', 'dross-surfman-check exited with Ok(0)',
                'all checks passed', 'aarch64: shutdown (success)']
    inputs[str(kernel)] = sha(kernel)
    (out/'inputs.json').write_text(json.dumps({'command':command, 'inputs':inputs,
        'test_helper_sha256':sha(Path(__file__)), 'init_configuration':configuration.read_text(),
        'bundle_sha256':sha(bundle), 'required':required, 'timeout_s':60,
        'hardware_gpu_operations':0, 'sdk_preparation':False}, indent=2)+'\n')
    output = bytearray()
    started = time.monotonic()
    timed_out = early_failure = False
    with subprocess.Popen(command, cwd=REPO, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
                          stderr=subprocess.STDOUT) as child, (out/'serial.log').open('wb') as log:
        selector = selectors.DefaultSelector()
        selector.register(child.stdout, selectors.EVENT_READ)
        try:
            while True:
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
                if any(text in output for text in [b'panic on cpu', b'panicked at', b'checks FAILED']):
                    early_failure = True
                    child.terminate()
                    break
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
    (out/'result.json').write_text(json.dumps(result, indent=2)+'\n')
    print(json.dumps(result, indent=2))
    raise SystemExit(not result['passed'])


if __name__ == '__main__':
    main()
