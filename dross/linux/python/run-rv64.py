#!/usr/bin/env python3
"""Run pinned Alpine CPython against an immutable RV64 Unix/QEMU cohort.

The root is an in-memory tar and the network uses Netstack3 loopback. This does
not test a hardware disk, DMA or an external Ethernet adapter.
"""
import argparse
import hashlib
import json
import os
from pathlib import Path
import selectors
import shutil
import subprocess
import sys
import tarfile
import time

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / 'rv64'))
from pack import pack

CORE = ['test_threading', 'test_thread', 'test_mmap', 'test_fork1', 'test_select',
        'test_selectors', 'test_tempfile', 'test_fcntl', 'test_pty', 'test_time',
        'test_subprocess', 'test_signal', 'test_shutil', 'test_os']
BATCHES = {
    'probe': ['probe.py'],
    'timers': ['timer_regression.py'],
    'core14': ['regr.py', '-v', *CORE],
    'socket-epoll': ['regr.py', '-v', 'test_socket', 'test_epoll'],
    'asyncio': ['regr.py', '-v', 'test_asyncio'],
    'one': ['one.py'],
}


def sha(path):
    result = hashlib.sha256()
    with Path(path).open('rb') as stream:
        while chunk := stream.read(1 << 20):
            result.update(chunk)
    return result.hexdigest()



def check_elf(prefix, name):
    if prefix[:4] == b'\x7fELF' and (prefix[:6] != b'\x7fELF\x02\x01' or int.from_bytes(prefix[18:20], 'little') != 243):
        raise RuntimeError(f'{name}: expected RV64 little-endian ELF')


def command(*args):
    return subprocess.check_output(args, cwd=ROOT, text=True).strip()


def prepare(args, directory):
    directory.mkdir(parents=True, exist_ok=False)
    native = ROOT / 'target/riscv64gc-unknown-none-elf/release'
    netd = ROOT / 'unix/target/riscv64/native/riscv64gc-unknown-none-elf/release/unix-netd'
    link = ROOT / 'target/python-link/riscv64gc-unknown-none-elf/release/python-link'
    paths = {'kernel': args.kernel or ROOT / 'target/dross-rv64-rv-unix.Image',
             'init': args.init or native / 'init', 'unixd': args.daemon or native / 'unixd',
             'unix-netd': args.netd or netd, 'python-link': args.link or link,
             'base-rootfs.tar': args.rootfs,
             'python.tar': args.python or ROOT / 'target/python/riscv64/alpine-python.tar'}
    for path in paths.values():
        if path is None or not path.is_file():
            raise SystemExit(f'missing cohort input: {path}')
    for name in ['init', 'unixd', 'unix-netd', 'python-link']:
        with paths[name].open('rb') as stream: prefix = stream.read(64)
        if prefix[:4] != b'\x7fELF': raise RuntimeError(f'{name}: expected ELF executable')
        check_elf(prefix, name)
    manifest = {'architecture': 'RV64 little-endian ELF machine243', 'created_utc': time.strftime('%Y-%m-%dT%H:%M:%SZ', time.gmtime()),
                'git_head': command('git', 'rev-parse', 'HEAD'), 'inputs': {},
                'scope': 'RV64GC Linux ABI, RAM root, Netstack3 loopback; no hardware DMA'}
    (directory / 'git-status.txt').write_text(command('git', 'status', '--short') + '\n')
    patch = subprocess.check_output(['git', 'diff', '--binary', 'HEAD'], cwd=ROOT)
    (directory / 'source.patch').write_bytes(patch)
    manifest['patch_sha256'] = sha(directory / 'source.patch')
    # Hash uncommitted/new source too: a merge checkpoint alone is not proof of
    # the bytes used to build the copied executables.
    names = subprocess.check_output(['git', 'ls-files', '--cached', '--others', '--exclude-standard', '-z'], cwd=ROOT)
    sources = {}
    for raw in names.split(b'\0'):
        if raw:
            path = ROOT / os.fsdecode(raw)
            if path.is_file() and not path.is_symlink():
                sources[os.fsdecode(raw)] = sha(path)
    (directory / 'source-sha256.json').write_text(json.dumps(sources, indent=2, sort_keys=True) + '\n')
    for name, path in paths.items():
        target = directory / name
        shutil.copy2(path, target)
        if sha(path) != sha(target):
            raise RuntimeError(f'input changed during copy: {path}')
        manifest['inputs'][name] = {'source': str(path.resolve()), 'sha256': sha(target)}
    shutil.copy2(__file__, directory / 'run-rv64.py')
    manifest['controller_sha256'] = sha(directory / 'run-rv64.py')
    shutil.copytree(ROOT / 'linux/python/tests', directory / 'tests', ignore=shutil.ignore_patterns('__pycache__'))
    (directory / 'hosts').write_text('127.0.0.1 localhost\n::1 localhost\n')
    (directory / 'resolv.conf').write_text('nameserver 127.0.0.1\n')
    with tarfile.open(directory / 'rootfs.tar', 'w', format=tarfile.PAX_FORMAT) as packed:
        for name in ['base-rootfs.tar', 'python.tar']:
            with tarfile.open(directory / name) as source:
                for member in source:
                    # Bytecode caches are redundant with the unchanged .py files
                    # and exceed the RAM filesystem's supported node budget.
                    if '__pycache__' in member.name.split('/') or member.name.endswith('.pyc'):
                        continue
                    if member.name.startswith('/') or '..' in member.name.split('/'):
                        raise RuntimeError(f'unsafe archive member: {member.name}')
                    data = source.extractfile(member) if member.isfile() else None
                    if data is not None:
                        check_elf(data.read(64), member.name)
                        data.seek(0)
                    packed.addfile(member, data)
        for path in sorted((directory / 'tests').iterdir()):
            if path.is_file(): packed.add(path, arcname='test/' + path.name)
        packed.add(directory / 'hosts', arcname='etc/hosts')
        packed.add(directory / 'resolv.conf', arcname='etc/resolv.conf')
    manifest['root_filter'] = 'exclude __pycache__ directories and .pyc caches; retain Python source and data unchanged'
    manifest['python_flags'] = ['-B']
    manifest['rootfs_sha256'] = sha(directory / 'rootfs.tar')
    (directory / 'manifest.json').write_text(json.dumps(manifest, indent=2, sort_keys=True) + '\n')
    return manifest


def verify(directory):
    manifest = json.loads((directory / 'manifest.json').read_text())
    for name, entry in manifest['inputs'].items():
        if sha(directory / name) != entry['sha256']:
            raise RuntimeError(f'cohort input changed: {name}')
    if sha(directory / 'rootfs.tar') != manifest['rootfs_sha256']:
        raise RuntimeError('cohort rootfs changed')
    return manifest


def run(args, directory):
    manifest = verify(directory)
    batch = args.batch
    label = args.label or batch
    if not label or label in ('.', '..') or Path(label).name != label:
        raise SystemExit('--label must be one directory name')
    output = directory / label
    output.mkdir(exist_ok=False)
    script, *parameters = BATCHES[batch]
    if args.case:
        if batch != 'one': raise SystemExit('--case requires --batch one')
        parameters += args.case
    elif batch == 'one':
        raise SystemExit('--batch one requires at least one --case')
    configuration = '\n'.join([
        f'check-timeout {int(args.timeout * 1000)}',
        'channel ethernet', 'channel netready', 'netservice net',
        'native python-link @ethernet=ethernet',
        'native unix-netd @ethernet=ethernet @net=service @netready=ready',
        'wait netready 60000',
        'check /usr/bin/python3 0 -B /test/' + ' '.join([script, *parameters]), 'reboot', ''])
    conf = output / 'init.conf'
    conf.write_text(configuration)
    modules = [(name, directory / name) for name in ['init', 'unixd', 'unix-netd', 'python-link']]
    modules += [('rootfs.tar', directory / 'rootfs.tar'), ('init.conf', conf)]
    bundle = output / 'modules'
    pack(bundle, modules)
    argv = ['qemu-system-riscv64', '-machine', 'virt', '-cpu', 'sifive-u54',
            '-smp', str(args.cpus), '-m', args.memory, '-kernel', str(directory / 'kernel'),
            '-initrd', str(bundle), '-nographic', '-monitor', 'none', '-no-reboot', '-nic', 'none']
    record = {'command': argv, 'qemu_version': command('qemu-system-riscv64', '--version'),
              'manifest_sha256': sha(directory / 'manifest.json'),
              'controller_sha256': sha(__file__), 'bundle_sha256': sha(bundle),
              'init_conf_sha256': sha(conf), 'started_utc': time.strftime('%Y-%m-%dT%H:%M:%SZ', time.gmtime())}
    (output / 'command.json').write_text(json.dumps(record, indent=2) + '\n')
    started = time.monotonic()
    status = 'running'
    tail = bytearray()
    log_path = output / 'serial.log'
    with log_path.open('wb') as log, subprocess.Popen(argv, stdin=subprocess.DEVNULL,
            stdout=subprocess.PIPE, stderr=subprocess.STDOUT, cwd=ROOT) as child:
        poll = selectors.DefaultSelector()
        poll.register(child.stdout, selectors.EVENT_READ)
        try:
            while True:
                if time.monotonic() - started > args.timeout:
                    status = 'timeout'
                    break
                if not poll.select(.2): continue
                chunk = os.read(child.stdout.fileno(), 65536)
                if not chunk:
                    status = 'completed'
                    break
                log.write(chunk); log.flush()
                tail.extend(chunk)
                if b'panic on cpu' in tail:
                    status = 'kernel-panic'
                    break
                # Print test progress without retaining the full transcript in RAM.
                while b'\n' in tail:
                    line, _, tail = tail.partition(b'\n')
                    if b'python3:' in line or b'init:' in line or b'panic' in line:
                        print(line.decode(errors='replace').rstrip('\r'), flush=True)
        finally:
            poll.close()
            if child.poll() is None:
                child.kill()
            child.wait()
    text = log_path.read_text(errors='replace')
    passed = status == 'completed' and child.returncode == 0 and 'init: all checks passed' in text and 'panic on cpu' not in text
    result = {'status': status, 'guest_checks_passed': passed, 'qemu_exit_code': child.returncode,
              'seconds': round(time.monotonic() - started, 3), 'serial_sha256': sha(log_path),
              'scope': manifest['scope'],
              'interpretation': 'regr.py and one.py complete with code0 even when upstream cases fail; inspect full test results'}
    (output / 'result.json').write_text(json.dumps(result, indent=2) + '\n')
    print(json.dumps(result, indent=2), flush=True)
    return 0 if passed else 1


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--cohort', required=True, type=Path)
    parser.add_argument('--prepare', action='store_true', help='copy binaries and construct a fresh root before running')
    parser.add_argument('--prepare-only', action='store_true')
    parser.add_argument('--rootfs', type=Path, help='source-built RV64 base root tar, required with --prepare')
    for name in ['kernel', 'init', 'daemon', 'netd', 'link', 'python']:
        parser.add_argument('--' + name, type=Path)
    parser.add_argument('--batch', choices=BATCHES, default='probe')
    parser.add_argument('--label', help='new evidence directory name when repeating a focused run')
    parser.add_argument('--case', action='append', default=[], help='dotted unittest name for --batch one')
    parser.add_argument('--cpus', type=int, choices=range(1, 65), default=4, metavar='1-64',
                        help="harts, up to the kernel's 64")
    parser.add_argument('--memory', default='2G')
    parser.add_argument('--timeout', type=float, default=7200)
    args = parser.parse_args()
    directory = args.cohort.resolve()
    if args.prepare or args.prepare_only:
        prepare(args, directory)
    if not args.prepare_only:
        raise SystemExit(run(args, directory))


if __name__ == '__main__':
    main()
