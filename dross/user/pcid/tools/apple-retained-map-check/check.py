#!/usr/bin/env python3
"""Source-only retained-map companion qualification; no physical capabilities."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import time

SOURCE = Path(__file__).resolve().parents[5]
REPO = Path(subprocess.check_output(['git', '-C', str(SOURCE), 'rev-parse', '--show-toplevel'], text=True).strip())
CAPSULE = 'e115d3b13ad1335141fdfe8f21db8464cebb7b0791c1b46a340445b7f6a4bc4c'
UNIXD = 'b98a56ec97b70ac489a55b1d978e8f40c01eecb91e400bd5d8145e221cfacf18'


def sha(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def record(path):
    return {'path': str(path), 'bytes': path.stat().st_size, 'sha256': sha(path)}


def sources():
    return {str(p.relative_to(SOURCE)): sha(p) for p in sorted(SOURCE.rglob('*')) if p.is_file()}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ['kernel-handoff', 'unixd', 'capsule', 'work', 'out']:
        parser.add_argument('--' + name, type=Path, required=True)
    args = parser.parse_args()
    work, out = args.work.resolve(), args.out.resolve()
    assert work.is_relative_to(REPO / 'target') and SOURCE == work / 'projection'
    assert not out.exists() and 'results' in out.parts and 'target' not in out.parts
    assert sha(args.capsule) == CAPSULE
    before = sources()
    out.mkdir(parents=True)
    kernel = json.loads(args.kernel_handoff.read_text())
    assert kernel['passed'] and not kernel['source_changes_after_build'] and not kernel['source_changes_after_smoke']
    inputs = {}
    for name in ['kernel.Image', 'init']:
        item = kernel['artifacts'][name]
        path = Path(item['path']).resolve()
        assert path.is_relative_to(REPO / 'target') and sha(path) == item['sha256'] and path.stat().st_size == item['bytes']
        inputs[name] = path
    unixd = args.unixd.resolve()
    assert unixd.is_relative_to(REPO / 'target') or unixd.is_relative_to(REPO / 'dross/target')
    assert sha(unixd) == UNIXD
    inputs['unixd'] = unixd
    input_records = {name: record(path) for name, path in inputs.items()}
    external = {name: record(REPO / 'dross/rv64' / name) for name in ['pack.py', 'module.py']}
    image = work / 'cpu'
    assert not image.exists()
    image.mkdir()
    literal = re.search(r'pub const DESCRIPTION\s*:\s*&str\s*=\s*("(?:[^"\\]|\\.)*");', args.capsule.read_text())
    assert literal
    emitted = json.loads(literal.group(1))
    descriptor = image / 'kernel-descriptor.txt'
    descriptor.write_text(emitted)
    commands = []

    def run(command, label, flags=None):
        env = dict(os.environ)
        if flags is not None:
            env['RUSTFLAGS'] = flags
        log = out / (label + '.log')
        started = time.monotonic()
        with log.open('w') as output:
            result = subprocess.run(command, env=env, stdout=output, stderr=subprocess.STDOUT,
                                    timeout=45 if command[0] == 'qemu-system-aarch64' else 120)
        commands.append({'command': command, 'RUSTFLAGS': flags, 'status': result.returncode,
                         'elapsed_seconds': time.monotonic() - started, 'log': record(log)})
        (out / 'commands.json').write_text(json.dumps(commands, indent=2) + '\n')
        assert result.returncode == 0, log.read_text()[-6000:]

    here = Path(__file__).resolve().parent
    run(['cargo', 'test', '--offline', '--locked', '--manifest-path', str(SOURCE / 'dross/Cargo.toml'),
         '-p', 'pcid', '--no-default-features', '--lib', '--target-dir', str(work / 'host-pcid')], 'pcid-tests')
    run(['cargo', 'test', '--offline', '--locked', '--manifest-path', str(here / 'Cargo.toml'),
         '--target-dir', str(work / 'host-caller')], 'native-caller-tests')
    run(['cargo', 'run', '--offline', '--locked', '--manifest-path', str(here / 'Cargo.toml'),
         '--bin', 'contract', '--target-dir', str(work / 'host-caller'), '--', str(descriptor)], 'coupled-kernel-literal')
    flags = '-C link-arg=-zmax-page-size=4096'
    run(['cargo', 'build', '--offline', '--locked', '--release', '--manifest-path', str(SOURCE / 'dross/Cargo.toml'),
         '-p', 'pcid', '--bin', 'apple-pcie-link', '--target', 'aarch64-unknown-none',
         '--target-dir', str(work / 'a64-cargo')], 'build-native', flags)
    run(['cargo', 'build', '--offline', '--locked', '--release', '--manifest-path', str(here / 'native/Cargo.toml'),
         '--target', 'aarch64-unknown-none', '--target-dir', str(work / 'a64-cargo')],
        'build-cpu', flags + ' -C link-arg=-T' + str(SOURCE / 'dross/user/user.ld'))
    sys.dont_write_bytecode = True
    sys.path.insert(0, str(REPO / 'dross/rv64'))
    from module import compact
    from pack import pack
    artifacts = work / 'artifacts/retained-map-v1'
    artifacts.mkdir(parents=True, exist_ok=False)
    produced = {}
    for name in ['apple-pcie-link', 'apple-retained-map-cpucheck']:
        original = work / 'a64-cargo/aarch64-unknown-none/release' / name
        raw, packed = artifacts / (name + '.raw.elf'), artifacts / name
        shutil.copyfile(original, raw)
        packed.write_bytes(compact(raw.read_bytes()))
        produced[name] = {'raw': record(raw), 'compact': record(packed)}
    conf = image / 'init.conf'
    conf.write_text('native-check apple-retained-map-cpucheck 0\nreboot\n')
    bundle = image / 'modules.bundle'
    pack(bundle, [('init', inputs['init']), ('unixd', unixd),
                  ('apple-retained-map-cpucheck', artifacts / 'apple-retained-map-cpucheck'),
                  ('init.conf', conf)], include_entropy=False)
    qemu = ['qemu-system-aarch64', '-machine', 'virt,gic-version=3', '-accel', 'hvf', '-cpu', 'host',
            '-smp', '4', '-m', '512M', '-kernel', str(inputs['kernel.Image']), '-initrd', str(bundle),
            '-nographic', '-monitor', 'none', '-no-reboot', '-nic', 'none']
    run(qemu, 'serial')
    text = (out / 'serial.log').read_text()
    checks = {
        'actual_kernel_negative_CREATE_MAP': 'actual A64 CREATE/MAP wrong-type kernel rejections and four modeled retained failures PASS' in text,
        'owned_memory_guard_and_IPC': 'same Engine, exact six-window native RAM guards,4 real PMGR ReadState IPC, actual owned contiguous16KiB Memory; modeled DMA args, unchanged MMIO stores PASS' in text,
        'fixture_exit': 'apple-retained-map-cpucheck exited with Ok(0)' in text,
        'shutdown': 'aarch64: shutdown (success)' in text,
        'no_panic': not any(v in text for v in ['panicked at', 'panic on cpu', 'shutdown (failure)']),
    }
    match = re.search(r'cold_ns=(\d+) map_ns=(\d+) total_ns=(\d+) original_budget_ns=(\d+)', text)
    assert match
    timing = dict(zip(['cold_ns', 'map_ns', 'total_ns', 'original_budget_ns'], map(int, match.groups())))
    checks['original_deadline'] = timing['original_budget_ns'] == 2_000_000_000 and timing['total_ns'] < timing['original_budget_ns']
    checks['projection_source_unchanged'] = sources() == before
    checks['kernel_descriptor_unchanged'] = sha(args.capsule) == CAPSULE
    checks['immutable_inputs_unchanged'] = {name: record(path) for name, path in inputs.items()} == input_records
    checks['external_tools_unchanged'] = {name: record(REPO / 'dross/rv64' / name) for name in external} == external
    result = {
        'passed': all(checks.values()), 'scope': 'Source/CPU only. Actual A64 production caller packing/return ownership and ordinary owned aligned contiguous Memory; same Engine cold/BAR/chip and original2s history, exact native six-window group helper over RAM, production PMGR Client/Session/Engine IPC. Successful and failed DMA publication is explicitly modeled; actual kernel executes wrong-type CREATE/MAP rejections. No physical PCIe/DART authority, successful real DMA map, fault/death/stop/reclaim proof or hardware action.',
        'kernel_handoff': record(args.kernel_handoff),
        'kernel_source_basis': 'Explicit immutable passed CPU kernel artifact, not new PCIe profile publication or current-source compatibility.',
        'kernel_descriptor_source': record(args.capsule), 'emitted_descriptor': record(descriptor),
        'inputs': input_records,
        'artifacts': produced, 'bundle': record(bundle), 'config': record(conf),
        'commands': commands, 'checks': checks, 'timing': timing, 'projection_sources': before,
        'external_tools': external,
        'hardware_actions': False,
    }
    (out / 'result.json').write_text(json.dumps(result, indent=2) + '\n')
    assert result['passed']
    print('PASS source/CPU fixed mapping-only companion:', timing)


if __name__ == '__main__':
    main()
