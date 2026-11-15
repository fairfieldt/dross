#!/usr/bin/env python3
"""Run Oscar validation in a fresh source snapshot; retain evidence on failure."""
import argparse
from datetime import datetime, timezone
import hashlib
import json
import os
from pathlib import Path
import platform
import re
import shutil
import shlex
import signal
import subprocess
import sys
import tarfile
import tempfile
import time
from watch import capture

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / 'dross/desktop/tools'))
from local_inputs import refuse_external


def write_json(path, value):
    temporary = path.with_suffix('.tmp')
    temporary.write_text(json.dumps(value, indent=2) + '\n')
    temporary.replace(path)


def digest(path):
    with path.open('rb') as stream:
        return hashlib.file_digest(stream, 'sha256').hexdigest()


def source_files(root):
    names = subprocess.check_output(
        ['git', 'ls-files', '-z', '--cached', '--others', '--exclude-standard'], cwd=root
    ).decode().split('\0')
    # Results and build caches are evidence, never source inputs. Include new
    # source files so a dirty integration build has an exact reproducible cohort.
    return sorted({name for name in names if name
                   and name.split('/')[0] != 'results'
                   and not {'target', '__pycache__', 'vendor-cache'}.intersection(Path(name).parts)
                   and (root / name).exists()})


def snapshot(root, work, out):
    manifest = []
    with tarfile.open(out / 'source.tar.gz', 'w:gz') as archive:
        for name in source_files(root):
            source, dest = root / name, work / name
            dest.parent.mkdir(parents=True, exist_ok=True)
            if source.is_symlink():
                dest.symlink_to(os.readlink(source))
                entry = {'path': name, 'link': os.readlink(source)}
            else:
                shutil.copy2(source, dest)
                entry = {'path': name, 'sha256': digest(dest), 'mode': dest.stat().st_mode & 0o777}
            archive.add(dest, arcname=name, recursive=False)
            manifest.append(entry)
    write_json(out / 'source.json', manifest)
    (out / 'source.patch').write_bytes(subprocess.check_output(['git', 'diff', 'HEAD', '--binary'], cwd=root))
    return subprocess.check_output(['git', 'rev-parse', 'HEAD'], cwd=root, text=True).strip()


def terminate_group(process):
    # Also reap descendants left behind by a failed shell runner.
    try:
        os.killpg(process.pid, signal.SIGTERM)
    except ProcessLookupError:
        return
    try:
        process.wait(timeout=3)
    except subprocess.TimeoutExpired:
        pass
    try:
        os.killpg(process.pid, signal.SIGKILL)
    except ProcessLookupError:
        pass
    process.wait()


def execute(command, cwd, env, log, timeout, append=False):
    started = time.monotonic()
    with log.open('ab' if append else 'wb') as stream:
        try:
            process = subprocess.Popen(command, cwd=cwd, env=env, stdout=stream,
                                       stderr=subprocess.STDOUT, start_new_session=True)
        except OSError as error:
            stream.write(str(error).encode())
            return {'status': 'error', 'error': str(error), 'seconds': 0}
        try:
            code = process.wait(timeout=timeout)
            status = 'pass' if code == 0 else 'fail'
        except subprocess.TimeoutExpired:
            code, status = None, 'timeout'
            monitors = [Path(cwd)/name for name in ['target/monitor.sock', 'unix/target/monitor.sock',
                                                    'desktop/target/doom-qemu/monitor.sock']]
            try:
                for index, monitor in enumerate(monitors):
                    if monitor.exists(): capture(monitor, log.parent / f'timeout-monitor-{index}.json')
            except Exception as error:
                # Diagnostic failure must never bypass descendant termination.
                stream.write(('\ndiagnostic capture failed: '+repr(error)+'\n').encode())
        except BaseException:
            terminate_group(process)
            raise
        terminate_group(process)
    return {'status': status, 'exit_code': code, 'seconds': round(time.monotonic() - started, 3)}


def remote_native(command, cwd, env, log, timeout, host, remote):
    """Build the snapshot locally, then boot only its private ESP on a KVM host."""
    for name in ['qemu.log', 'hang.json']:
        (cwd/'target'/name).unlink(missing_ok=True)
    result = execute(command, cwd, {**env, 'BUILD_ONLY': '1'}, log, timeout)
    if result['status'] != 'pass':
        return result
    build_seconds = result['seconds']
    ssh = ['ssh', '-o', 'BatchMode=yes', '-o', 'ConnectTimeout=5', host]
    def transfer(arguments):
        arguments.insert(1, '--rsync-path=nice -n 19 ionice -c 3 rsync')
        subprocess.run(arguments, check=True, timeout=120, stdout=subprocess.DEVNULL)
    transfer(['rsync', '-a', '--delete', str(cwd/'target/esp')+'/', f'{host}:{remote}/target/esp/'])
    transfer(['rsync', '-a', str(cwd/'run-qemu.sh'), f'{host}:{remote}/run-qemu.sh'])
    transfer(['rsync', '-a', str(cwd/'stability/watch.py'), f'{host}:{remote}/stability/watch.py'])
    subprocess.run(ssh+[f'rm -f {remote}/target/qemu.log {remote}/target/hang.json {remote}/target/monitor.sock'],
                   check=True, timeout=15)
    boot = ['nice', '-n', '19', 'ionice', '-c', '3', 'env', 'PREBUILT=1']
    boot += [f'{name}={env[name]}' for name in ['SMP', 'MEM', 'TIMEOUT']]
    boot += ['bash', './run-qemu.sh']
    remote_command = f'cd {shlex.quote(remote)} && exec '+shlex.join(boot)
    result = execute(ssh+[remote_command], cwd, env, log, timeout, append=True)
    result.update(seconds=round(build_seconds+result['seconds'], 3), build_seconds=build_seconds,
                  qemu_host=host, remote_command=remote_command)
    # Preserve diagnostic artifacts from a failed boot too. The remote watchdog
    # bounds QEMU independently if this controller or its SSH connection dies.
    for name in ['qemu.log', 'hang.json']:
        exists = subprocess.run(ssh+[f'test -f {remote}/target/{name}'], timeout=15)
        if exists.returncode == 0:
            transfer(['rsync', '-a', f'{host}:{remote}/target/{name}', str(cwd/'target'/name)])
    return result


def plan(suite):
    # Commands always run with dross as cwd, selecting its freestanding config.
    steps = [
        ('host-core', ['cargo', 'test', '--locked', '-p', 'acpi-tables', '-p', 'pmm']),
        ('host-unixd', ['cargo', 'test', '--locked', '-p', 'dross-unixd', '--no-default-features', '--lib']),
        ('host-ethernet', ['cargo', 'test', '--locked', '--manifest-path', 'unix/Cargo.toml', '-p', 'oscar-ethernet']),
        ('host-desktop', ['cargo', 'test', '--locked', '--manifest-path', 'desktop/Cargo.toml', '-p', 'oscar-desktop', '-p', 'oscar-chat']),
    ]
    # init.conf capacities (channel ends, bootstrap messages, broker seed) checked at build time, not on hardware.
    steps.append(('host-init-conf', [sys.executable, 'user/init/tools/test_init_conf_check.py']))
    # One app catalog for every platform: builders take their apps from it and images are checked against it.
    steps.append(('host-app-catalog', [sys.executable, 'desktop/tools/test_app_catalog.py']))
    for script in ['check.py', 'check_network.py', 'check_network_extensions.py']:
        steps.append(('codec-' + Path(script).stem, [sys.executable, 'protocol/tests/' + script]))
    if suite == 'host':
        return steps
    steps.append(('build-linux', ['./build-linux.sh']))
    steps.append(('build-log-reader', ['rustc', '--edition=2024', '--target', 'x86_64-unknown-linux-musl',
                                      '-C', 'opt-level=2', '-C', 'linker=rust-lld', '-C', 'link-self-contained=yes',
                                      'stability/log-reader.rs', '-o', 'target/linux/log-reader']))
    for features in ['', 'audit-test']:
        for cpus in [1, 4]:
            name = f'native-{features or "normal"}-smp{cpus}'
            steps.append((name, ['./run-qemu.sh'], {'KERNEL_FEATURES': features, 'SMP': str(cpus)},
                          ['target/qemu.log', 'target/hang.json', 'target/esp']))
    for cpus in [1, 4]:
        steps.append((f'native-soak-smp{cpus}', ['./run-qemu.sh'],
                      {'KERNEL_FEATURES': 'audit-test', 'SMP': str(cpus), 'INIT_CONF': 'stability/soak-init.conf'},
                      ['target/qemu.log', 'target/hang.json', 'target/esp']))
    steps.append(('native-soak-log-reader-smp4', ['./run-qemu.sh'],
                  {'KERNEL_FEATURES': 'audit-test', 'SMP': '4', 'INIT_CONF': 'stability/soak-log-init.conf'},
                  ['target/qemu.log', 'target/hang.json', 'target/esp']))
    if suite == 'full':
        steps.append(('build-unix', [sys.executable, 'unix/build.py']))
        for cpus in [1, 4]:
            steps.append((f'unix-smp{cpus}', [sys.executable, 'unix/test.py'], {'SMP': str(cpus)},
                          ['unix/target/qemu.log', 'unix/target/qemu-stderr.log', 'unix/target/hang.json',
                           'unix/target/ssh-pty.log', 'unix/target/ssh-interactive.log', 'unix/target/esp']))
        for cpus in [1, 4]:
            steps.append((f'desktop-smp{cpus}', [sys.executable, 'desktop/doom/test-qemu.py'], {'SMP': str(cpus)},
                          ['desktop/target/doom-qemu/qemu.log', 'desktop/target/doom-qemu/hang.json', 'desktop/target/doom-qemu/esp',
                           'desktop/target/doom-qemu/oscar-doom.ppm']))
    return steps


def evidence(cwd, paths, dest):
    manifest = []
    for relative in paths:
        source = cwd / relative
        if not source.exists():
            continue
        files = sorted(source.rglob('*')) if source.is_dir() else [source]
        for file in files:
            if not file.is_file():
                continue
            name = file.relative_to(cwd)
            target = dest / name
            target.parent.mkdir(parents=True, exist_ok=True)
            shutil.copy2(file, target)
            manifest.append({'path': str(name), 'sha256': digest(target), 'bytes': target.stat().st_size})
    return manifest


def memory_samples(output):
    fields = ['epoch', 'physical_free', 'heap_committed', 'heap_used', 'stack_tables']
    pattern = r'stability: sample epoch=(\d+) physical_free=(\d+) heap_committed=(\d+) heap_used=(\d+) stack_tables=(\d+)'
    return [dict(zip(fields, map(int, match))) for match in re.findall(pattern, output)]


def check_memory(samples, epochs=12):
    expected = 13 if epochs == 12 else len(samples) if epochs is None else epochs + 1
    if expected < 2 or [s['epoch'] for s in samples] != list(range(expected)):
        return 'Expected exactly epochs 0 through 12' if epochs == 12 else 'Missing or out-of-order memory samples'
    baseline = samples[0]
    # A heap segment emptied or filled between samples moves exactly its committed bytes (frames and tables)
    # to or from free memory; the sum and the heap's occupancy must stay exact.
    held = lambda s: s['physical_free'] + s['heap_committed']
    for sample in samples:
        if held(sample) != held(baseline):
            return 'Physical memory did not return to baseline'
        if sample['stack_tables'] != baseline['stack_tables']:
            return 'Stack table frames did not return to baseline'
        if sample['heap_used'] != baseline['heap_used']:
            return 'Kernel heap changed after warmup'
        if sample['heap_used'] > sample['heap_committed']:
            return 'Invalid heap counters'
    return None


def check_required(name, directory, result):
    active_log = name == 'native-soak-log-reader-smp4'
    if name.startswith('native-soak-'):
        output = (directory / 'output.log').read_text(errors='replace')
        samples = memory_samples(output)
        write_json(directory / 'memory.json', samples)
        result['memory'] = samples
        error = check_memory(samples, epochs=None if active_log else 12)
        if not error and active_log:
            match = re.search(r'timed churn passed epochs=(\d+) measured_workers=(\d+) elapsed_ms=(\d+) requested_ms=(\d+)', output)
            if not match:
                error = 'Missing timed churn completion with active log reader'
            else:
                epochs, workers, elapsed, requested = map(int, match.groups())
                if epochs != samples[-1]['epoch'] or workers != epochs * 32 or elapsed < 30000 or requested != 30000:
                    error = 'Invalid timed churn completion with active log reader'
                else:
                    heartbeats = list(re.finditer(r'log-reader: active records=(\d+)', output))
                    first_epoch = output.find('stability: sample epoch=0 ')
                    final_epoch = output.rfind(f'stability: sample epoch={epochs} ')
                    ready = output.find('log-reader: ready')
                    if (not 0 <= ready < first_epoch or len(heartbeats) < 2
                        or int(heartbeats[-1][1]) <= int(heartbeats[0][1])
                        or not any(heartbeat.start() < first_epoch for heartbeat in heartbeats)
                        or not any(heartbeat.start() > final_epoch for heartbeat in heartbeats)
                        or re.search(r'log-reader:.*panicked', output)):
                        error = 'Log reader did not remain active throughout timed churn'
        if result['status'] == 'pass' and error:
            result.update(status='fail', error=error)
    if result['status'] != 'pass':
        return
    required = []
    if name.startswith('native-'):
        required = ['qemu: boot ok',
                    'selftest: ok   recovery: 32 quota, peer-close, timeout and mapping retries reclaim backing',
                    'selftest: ok   recovery: 8 failed launches preserve bootstrap and successful children reclaim account']
        required.append('selftest: ok   recovery: 4 exhausted IPC admission cycles preserve ownership and recover')
        if 'audit-test' in name or name.startswith('native-soak-'):
            required.append('ipc: owner-funded waiter allocation failures and wait-history footprints passed')
            required.append('recovery: all 4 page-table allocation failures roll back and retry')
            required.append('memory: stack table reclamation preserves neighbors and retries all 5 allocation failures')
            required.extend([
                'recovery: event subscribe preparation and rearm failures retry without publication',
                'recovery: all 4 partial ELF preparation failures reclaim account and retry',
                'recovery: all 4 partial thread failures reclaim account and scheduler count'])
        required.extend([
            'race: controlled close/send schedules preserve attachment ownership',
            'race: controlled event-rearm schedules deliver exactly once',
            'race: controlled exit/wait schedules retain exit status'])
        if name.startswith('native-soak-'):
            required.append('stability: timed churn passed' if active_log else
                            'stability: bounded churn passed epochs=12 measured_workers=384 warmup_workers=16')
    if required:
        output = (directory / 'output.log').read_text(errors='replace')
        missing = [text for text in required if text not in output]
        if missing:
            result.update(status='fail', error='Missing required evidence: ' + repr(missing))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--suite', choices=['host', 'qemu', 'full'], default='full')
    parser.add_argument('--out', type=Path, help='New evidence directory (default: results/stability/UTC timestamp)')
    parser.add_argument('--qemu-host', help='Build locally and boot native ESPs in a private directory on this SSH host')
    args = parser.parse_args()
    if args.qemu_host and not re.fullmatch(r'[a-zA-Z0-9][a-zA-Z0-9.-]*', args.qemu_host):
        parser.error('--qemu-host must be a hostname')
    stamp = datetime.now(timezone.utc).strftime('%Y%m%dT%H%M%SZ')
    out = args.out or ROOT / 'results/stability' / stamp
    refuse_external(out, '--out' if args.out else 'the default evidence directory (pass --out)')
    out = out.resolve()
    # Source inventory must never recursively ingest a prior validation snapshot.
    if out == ROOT or ROOT in out.parents and out.relative_to(ROOT).parts[0] != 'results':
        parser.error('--out must be outside the checkout or under results/')
    out.mkdir(parents=True, exist_ok=False)
    # Short absolute paths also fit QEMU's Unix monitor socket length limit.
    work = Path(tempfile.mkdtemp(prefix='oscar-', dir='/tmp')).resolve()
    report = {'schema': 1, 'suite': args.suite, 'started': stamp, 'status': 'running',
              'work': str(work), 'host': platform.platform(), 'steps': [],
              'planned_steps': [step[0] for step in plan(args.suite)]}
    write_json(out / 'result.json', report)
    env = os.environ.copy()
    # Do not inherit staging/build switches that would change the suite contract.
    for key in list(env):
        if key.startswith('CARGO_') or key in {'RUSTFLAGS', 'RUSTDOCFLAGS', 'RUSTUP_TOOLCHAIN', 'NETBOOT', 'NO_DRIVERS', 'FIRMWARE',
                                              'INIT_CONF', 'KERNEL_FEATURES', 'SMP', 'MEM', 'TIMEOUT', 'PROFILE', 'DROSS_BUNDLE'}:
            env.pop(key)
    env.update(PROFILE='release', MEM='2G', TIMEOUT='180')
    try:
        report['head'] = snapshot(ROOT, work, out)
        report['source_sha256'] = digest(out / 'source.tar.gz')
        (out / 'git-status.txt').write_bytes(subprocess.check_output(['git', 'status', '--short'], cwd=ROOT))
        remote = '/tmp/'+work.name+'-native'
        if args.qemu_host:
            subprocess.run(['ssh', '-o', 'BatchMode=yes', '-o', 'ConnectTimeout=5', args.qemu_host,
                            f'test ! -e {remote} && mkdir -p {remote}/target {remote}/stability'],
                           check=True, timeout=15)
            report.update(qemu_host=args.qemu_host, remote_work=remote)
            execute(['ssh', args.qemu_host, 'qemu-system-x86_64 --version'], work/'dross', env,
                    out/'version-qemu-remote.log', 15)
        versions = [('rustc', ['rustc', '-Vv']), ('cargo', ['cargo', '-V']), ('zig', ['zig', 'version']),
                    ('qemu', ['qemu-system-x86_64', '--version']), ('cc', ['cc', '--version']),
                    ('python', [sys.executable, '--version'])]
        for name, command in versions:
            execute(command, work / 'dross', env, out / f'version-{name}.log', 15)
        if args.suite == 'full':
            execute(['rustc', '-Vv'], work / 'dross/netstack3', env, out / 'version-netstack-rustc.log', 180)
        for raw in plan(args.suite):
            name, command, *extra = raw
            overrides = extra[0] if extra else {}
            artifacts = extra[1] if len(extra) > 1 else []
            directory = out / name
            directory.mkdir()
            step = {'name': name, 'command': command, 'cwd': str(work / 'dross'),
                    'environment': {**{k: env[k] for k in ['PROFILE', 'MEM', 'TIMEOUT']}, **overrides},
                    'status': 'running'}
            report['steps'].append(step)
            write_json(out / 'result.json', report)
            print(f'Running {name}; {directory / "output.log"}', flush=True)
            if args.qemu_host and name.startswith('native-'):
                step.update(remote_native(command, work/'dross', {**env, **overrides}, directory/'output.log',
                                          1800, args.qemu_host, remote))
            else:
                step.update(execute(command, work / 'dross', {**env, **overrides}, directory / 'output.log', 1800))
            check_required(name, directory, step)
            step['artifacts'] = evidence(work / 'dross', artifacts, directory / 'artifacts')
            # Optional transcripts depend on which failure path was reached, but
            # a passing guest step must retain both its serial log and boot image.
            if step['status'] == 'pass' and artifacts:
                for relative in artifacts:
                    if relative.endswith(('qemu.log', '/esp')) and not (work / 'dross' / relative).exists():
                        step.update(status='fail', error=f'Missing required artifact: {relative}')
                    if relative.endswith('/esp') and not (work / 'dross' / relative / 'EFI/BOOT/BOOTX64.EFI').is_file():
                        step.update(status='fail', error=f'Missing boot loader in {relative}')
            print(f'{name}: {step["status"]}', flush=True)
            write_json(out / 'result.json', report)
            if step['status'] != 'pass':
                report['status'] = 'fail'
                break
        else:
            report['status'] = 'pass'
    except BaseException as error:
        report.update(status='error', error=f'{type(error).__name__}: {error}')
        raise
    finally:
        report['finished'] = datetime.now(timezone.utc).isoformat()
        write_json(out / 'result.json', report)
        print(f'Result: {report["status"]}; {out / "result.json"}', flush=True)
    return 0 if report['status'] == 'pass' else 1


if __name__ == '__main__':
    sys.exit(main())
