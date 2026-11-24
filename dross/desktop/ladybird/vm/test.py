#!/usr/bin/env python3
"""Exercise the real Ladybird application through production Oscar services."""
import argparse
import hashlib
import importlib.util
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import tempfile

HERE = Path(__file__).resolve().parent
LADYBIRD = HERE.parent
REPO = LADYBIRD.parents[2]
DROSS = REPO / 'dross'
SDK = DROSS / 'toolchain'
ARCHES = {'x86_64': 'x86_64-unknown-none', 'aarch64': 'aarch64-unknown-none', 'riscv64': 'riscv64gc-unknown-none-elf'}
HELPERS = ['compositor', 'request-server', 'image-decoder', 'web-content', 'media-server', 'audio-server', 'video-decoder', 'web-rtc']
MARKER = 'ladybird-browser-vm: rendering, input, navigation, resize, shutdown and restart PASS'


def source_hashes():
    sources = subprocess.check_output(['git', 'ls-files', '--cached', '--others', '--exclude-standard', '--',
        'dross', 'driver'], cwd=REPO, text=True).splitlines()
    return {name: hashlib.sha256((REPO / name).read_bytes()).hexdigest()
            for name in sorted(set(sources)) if (REPO / name).is_file()}


def graphics_evidence(serials):
    """Keep page observations separate from native execution and retirement."""
    reports, report_errors, backends, retirements, driver_calls, native_errors, compositor_exits = [], [], [], [], [], [], []
    for filename, contents in serials:
        for line in contents.splitlines():
            marker = 'ladybird-graphics-report: '
            if marker in line:
                try:
                    reports.append(json.loads(line.split(marker, 1)[1]))
                except ValueError as error:
                    report_errors.append({'file': filename, 'error': str(error), 'line': line})
            if match := re.search(r'ladybird-graphics: backend=(\S+) hardware=(true|false)', line):
                backends.append({'name': match[1], 'hardware': match[2] == 'true'})
            if match := re.search(r'ladybird-graphics: retired contexts=(\d+) completed-drains=(\d+) hardware=(\d+)', line):
                retirements.append(dict(zip(('contexts', 'completed_drains', 'hardware'), map(int, match.groups()))))
            if match := re.search(r'ladybird-graphics: driver-call (\S+) (\d+) (\d+) (\d+)', line):
                driver_calls.append({'operation': match[1], 'count': int(match[2]),
                                     'total_ns': int(match[3]), 'max_ns': int(match[4])})
            if match := re.search(r'ladybird: compositor retired status=(-?\d+)', line):
                compositor_exits.append(int(match[1]))
            if any(message in line for message in ('ladybird-graphics: GPU_CUSTODY_RETAINED',
                    'ladybird-graphics: live contexts at shutdown', 'ladybird-graphics: completion failed:',
                    'software compositor ended without retirement')):
                native_errors.append({'file': filename, 'line': line})
    expected_phases = ['ready', 'canvas-resized', 'window-resized', 'contexts-restored']
    reports_valid = (not report_errors and len(reports) == 8 and all(isinstance(item, dict) for item in reports)
        and all([item.get('phase') for item in reports if item.get('cycle') == cycle] == expected_phases
                for cycle in range(2))
        and all(not item.get('error') and [ctx.get('version') for ctx in item.get('contexts', [])] == [1, 2]
                and item.get('filterCycles') == (2 if item.get('phase') == 'contexts-restored' else 1)
                and all(ctx.get('drawCalls', 0) > 0 and ctx.get('readbacks', 0) > 0 for ctx in item['contexts'])
                for item in reports)
        and all(ctx.get('lost') == 1 and ctx.get('restored') == 1
                for item in reports if item.get('phase') == 'contexts-restored' for ctx in item['contexts']))
    # This fixture delegates no GPU authority. Each graphics cycle must retire
    # the compositor owning ANGLE and the test-only software Ganesh backend.
    native_valid = (bool(backends) and all(item == {'name': 'softpipe', 'hardware': False} for item in backends)
        and not native_errors and sum(item['contexts'] > 0 for item in retirements) >= 2
        and len(compositor_exits) >= 2 and all(status == 0 for status in compositor_exits)
        and all(item['hardware'] == 0 and item['completed_drains'] >= item['contexts'] for item in retirements)
        and all(item['count'] == 0 for item in driver_calls if item['operation'] in ('SubmitSuccess', 'WaitSuccess')))
    return {'page_reports': reports, 'reports_valid': reports_valid, 'report_errors': report_errors,
        'native_valid': native_valid, 'native_backends': backends, 'native_retirements': retirements,
        'native_driver_calls': driver_calls, 'native_errors': native_errors, 'compositor_exits': compositor_exits,
        'backend_expected': 'software', 'gpu_authority_granted': False, 'hardware_rendering_validated': False,
        'note': 'Page GL strings and draw/readback call counts do not establish hardware execution.'}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--arch', choices=ARCHES, required=True)
    parser.add_argument('--suite', choices=['full', 'graphics'], default='full',
                        help='Run all browser checks or just the graphics lifecycle')
    parser.add_argument('--out', type=Path, required=True, help='New evidence directory in the primary checkout results/')
    args = parser.parse_args()
    out = args.out.resolve()
    if 'target' in out.parts:
        parser.error('evidence belongs outside target/')
    programs = LADYBIRD / f'target/runtime-js/cargo/{args.arch}-unknown-dross/release'
    netd = DROSS / 'unix/target' / ('' if args.arch == 'x86_64' else args.arch) / 'native' / ARCHES[args.arch] / 'release/unix-netd'
    grants = [('netd-image', netd), ('app-image', SDK / f'target/build/{args.arch}-unknown-dross/release/ladybird-browser-vm'), ('ladybird-browser-image', programs / 'oscar-ladybird')]
    grants += [(f'ladybird-{helper}-image', programs / f'oscar-ladybird-{helper}') for helper in HELPERS]
    grants += [('ladybird-resources', LADYBIRD / 'target/resources/ladybird-resources')]
    for name, path in grants:
        if name in ("app-image", "netd-image"): continue
        if not path.is_file():
            parser.error(f'build the native browser and helpers first: missing {path}')
    out.mkdir(parents=True, exist_ok=False)
    target = LADYBIRD / 'target/vm-services'
    env = dict(os.environ, OSCAR_LADYBIRD_SESSION=str(target / ARCHES[args.arch] / 'release/oscar-session'),
               OSCAR_LADYBIRD_WINDOWD=str(target / ARCHES[args.arch] / 'release/oscar-windowd'))
    supervisor = LADYBIRD / 'target/network/supervisor'
    commands = [
        [sys.executable, str(DROSS / 'netstack3/build-netd.py'), '--arch', args.arch],
        ['cargo', 'build', '--release', '--locked', '--manifest-path', str(LADYBIRD / 'network/probe-supervisor/Cargo.toml'), '--target', ARCHES[args.arch], '--target-dir', str(supervisor)],
        ['cargo', 'build', '--release', '--locked', '--manifest-path', str(DROSS / 'desktop/Cargo.toml'),
         '-p', 'oscar-desktop-native', '--features', 'native', '--bin', 'oscar-session', '--bin', 'oscar-windowd',
         '--target', ARCHES[args.arch], '--target-dir', str(target)],
        [sys.executable, str(HERE / 'prepare-launcher.py'), '--arch', args.arch],
        [sys.executable, str(SDK / 'build.py'), '--arch', args.arch, '--locked',
         *(['--features', 'graphics-only'] if args.suite == 'graphics' else []), str(HERE / 'Cargo.toml')],
        [sys.executable, str(SDK / ('test-vm.py' if args.arch == 'x86_64' else 'test-cross-vm.py')),
         *([] if args.arch == 'x86_64' else ['--arch', args.arch]), '--out', str(out / 'vm'), '--filesystem',
         # The browser supervisor allows 300 seconds. Leave time for native
         # startup and filesystem drain; the expanded RV suite exceeded 240.
         '--source-manifest-only', '--seconds', '360', '--memory-mib', '4096',
         '--program', str(supervisor / ARCHES[args.arch] / 'release/ladybird-network-supervisor'),
         '--marker', MARKER,
         *[word for name, path in grants for word in ['--grant', f'{name}={path}:{name}']]],
    ]
    hashes = source_hashes()
    record = {'arch': args.arch, 'suite': args.suite, 'head': subprocess.check_output(['git', 'rev-parse', 'HEAD'], cwd=REPO, text=True).strip(),
              'commands': commands, 'sources': hashes, 'grants': {name: {'path': str(path), 'sha256': hashlib.sha256(path.read_bytes()).hexdigest() if path.is_file() else 'built by commands above'} for name, path in grants},
              'environment': {name: env[name] for name in ['OSCAR_LADYBIRD_SESSION', 'OSCAR_LADYBIRD_WINDOWD']}}
    (out / 'inputs.json').write_text(json.dumps(record, indent=2) + '\n')
    staging = LADYBIRD / 'target/vm-grants'
    staging.mkdir(parents=True, exist_ok=True)
    spec = importlib.util.spec_from_file_location('ladybird_vm_elf', SDK / 'elf.py')
    elf = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(elf)
    # Ship uses stripped executables too. Retain each load-segment equivalence
    # proof while keeping the generated copies out of the evidence directory.
    failed_step = None
    with tempfile.TemporaryDirectory(prefix=args.arch + '-', dir=staging) as temporary:
        for index, command in enumerate(commands):
            if index == len(commands)-1:
                record['grants'] = {name: {'path': str(path), 'sha256': hashlib.sha256(path.read_bytes()).hexdigest()} for name, path in grants}
                record['staged_programs'] = {}
                replacements = {}
                for name, path in grants:
                    staged = Path(temporary) / name
                    if name == 'ladybird-resources':
                        contents = path.read_bytes()
                        digest = hashlib.sha256(contents).hexdigest()
                        if digest != record['grants'][name]['sha256']:
                            raise SystemExit('resource bundle changed during staging')
                        staged.write_bytes(contents)
                        record['staged_resources'] = {'path': str(staged), 'sha256': digest, 'bytes': len(contents)}
                        replacements[f'{name}={path}:{name}'] = f'{name}={staged}:{name}'
                        continue
                    record['staged_programs'][name] = elf.stage_stripped(path, staged, args.arch)
                    replacements[f'{name}={path}:{name}'] = f'{name}={staged}:{name}'
                command = [replacements.get(word, word) for word in command]
                record['commands'][index] = command
                record['supervisor_rustflags'] = f'-C relocation-model=static -C link-arg=-T{DROSS / "user/user.ld"}'
                (out / 'inputs.json').write_text(json.dumps(record, indent=2) + '\n')
            with (out / f'step-{index}.log').open('w') as log:
                command_env = env
                if index == 1:
                    command_env = dict(env, RUSTFLAGS=f'-C relocation-model=static -C link-arg=-T{DROSS / "user/user.ld"}')
                result = subprocess.run(command, cwd=DROSS, env=command_env, stdout=log, stderr=subprocess.STDOUT)
            if result.returncode:
                failed_step = {'index': index, 'returncode': result.returncode, 'log': f'step-{index}.log'}
                break
            if index == 3:
                launcher = json.loads((LADYBIRD / 'target/vm-launcher' / args.arch / 'build.json').read_text())
                env.update(launcher['environment'])
                record['environment'].update(launcher['environment'])
                record['launcher'] = launcher
                (out / 'inputs.json').write_text(json.dumps(record, indent=2) + '\n')
    final_hashes = source_hashes()
    changed = [name for name in sorted(hashes.keys() | final_hashes.keys()) if hashes.get(name) != final_hashes.get(name)]
    graphics = graphics_evidence([(str(serial), serial.read_text(errors='replace'))
                                 for serial in (out / 'vm').rglob('serial.log')])
    (out / 'graphics.json').write_text(json.dumps(graphics, indent=2) + '\n')
    (out / 'result.json').write_text(json.dumps({'passed': failed_step is None and not changed
        and graphics['reports_valid'] and graphics['native_valid'], 'failed_step': failed_step,
        'changed_during_run': changed, 'graphics_reports_valid': graphics['reports_valid'],
        'graphics_native_valid': graphics['native_valid']}, indent=2) + '\n')
    if failed_step:
        raise SystemExit(f'VM acceptance failed; see {out / failed_step["log"]}')
    if changed:
        raise SystemExit('source changed during acceptance; inspect inputs.json and rerun')
    if not graphics['reports_valid'] or not graphics['native_valid']:
        raise SystemExit('graphics receipts are incomplete or invalid; inspect graphics.json')
    print('Ladybird native browser VM passed:', args.arch, out)


if __name__ == '__main__':
    main()
