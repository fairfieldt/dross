#!/usr/bin/env python3
"""Run a cohort of RV64 Linux programs on the Unmatched, through `unmatched-board run`, one bundle per run.

Build first: `unix/build.py --arch riscv64`, `rv64/build.sh rv-plain`, `rv64/cohort.py --build`; for CPython also the steps
in linux/python/RV64.md. Each run gets a new directory holding its configuration and logs. A run needs a marker and a clean
halt; failures inside a suite are for `linux/python/summarize.py`.
"""
import argparse
import hashlib
import io
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import tarfile
import time

from pack import pack

ROOT = Path(__file__).resolve().parents[1]
NATIVE = ROOT / "unix/target/riscv64/kernel/riscv64gc-unknown-none-elf/release"
STAGE = ROOT / 'unix/target/riscv64/esp/modules'
ABI = ROOT / 'target/linux-abi'
PYTHON = ROOT / 'target/python/riscv64'
LINK = ROOT / 'target/python-link/riscv64gc-unknown-none-elf/release/python-link'
UART = '/dev/cu.usbserial-211201'
BOARD_NAME = '#1858'
PEER_HOST = 'voyage.tdf.sh'
RUNNER = ROOT / 'rv64/run-unmatched.py'
# The board allows a run 300 s, reset and loading included.
RUN_LIMIT = 240


def shared_init(conf, modules):
    return {'init': NATIVE / 'init', 'unixd': NATIVE / 'unixd', **modules}, conf


def probes():
    tests = {name: ABI / f'{name}-riscv64' for name in ['ram-sparse', 'vm-reuse', 'socket-fill']}
    tests['rv-signal'] = ABI / 'rv-signal'
    tests['linux-abi'] = STAGE / 'linux-abi'
    conf = ''.join(f'check {name} 0\n' for name in tests)
    return shared_init('check-timeout 300000\n' + conf + 'reboot\n', {**tests, 'rootfs.tar': posix_root()})


def posix():
    return shared_init('check-timeout 300000\ncheck posixtest 0 --check\nreboot\n',
                       {'posixtest': ROOT / 'target/posixtest/riscv64gc-unknown-linux-musl/release/posixtest',
                        'rootfs.tar': posix_root()})


def keyless(member):
    """Whether a member of the staged root isn't the acceptance's identities. The runner refuses to send private keys."""
    return not member.name.startswith(('etc/test-', 'root/.ssh/'))


def posix_root():
    root = ROOT / 'target/rv64-cohort/posix-root.tar'
    root.parent.mkdir(parents=True, exist_ok=True)
    with tarfile.open(root, 'w', format=tarfile.USTAR_FORMAT) as tar:
        with tarfile.open(STAGE / 'rootfs.tar') as source:
            for member in source:
                if keyless(member):
                    tar.addfile(member, source.extractfile(member) if member.isfile() else None)
        tar.add(ROOT / 'linux/rootfs/etc/dross-test.txt', arcname='etc/dross-test.txt')
    return root


def personality():
    output = ROOT / 'target/personality-rv64/controller'
    return shared_init('check-timeout 300000\n'
                       'native-check personality-test 0 @module/unixd=server @module/personality-fixture=fixture '
                       '@module/rootfs.tar=rootfs @resource/system=system\nreboot\n',
                       {'personality-test': output / 'cargo/riscv64gc-unknown-none-elf/release/personality-test',
                        'personality-fixture': output / 'personality-fixture', 'rootfs.tar': output / 'rootfs.tar'})


def unix():
    # unix/init: the acceptance, with Dropbear and dbclient on Netstack3 loopback. With no staged keys it makes its own.
    names = ['unixd', 'serviced', 'unix-netd', 'native-net-test', 'unix-terminal-bridge', 'unix-probe']
    return {'init': STAGE / 'init', 'rootfs.tar': posix_root(), **{name: STAGE / name for name in names}}, None


def python(script, code=0):
    def cohort():
        conf = ('check-timeout 3200000\nchannel ethernet\nchannel netready\nnetservice net\n'
                'native python-link @ethernet=ethernet\n'
                'native unix-netd @ethernet=ethernet @net=service @netready=ready\nwait netready 60000\n'
                'start /bin/busybox sh /etc/heartbeat\n'
                f'check /usr/bin/python3 {code} -B /test/{script}\nreboot\n')
        return shared_init(conf, {'unix-netd': STAGE / 'unix-netd', 'python-link': LINK, 'rootfs.tar': python_root()})
    return cohort


def python_root():
    # As linux/python/run-rv64.py: no bytecode, to fit the RAM root's node limit; source and data unchanged.
    # Uncompressed, so the runner can see every member: it allows only CPython's test certificates' private keys, by hash.
    root = ROOT / 'target/rv64-cohort/python-root.tar'
    inputs = [STAGE / 'rootfs.tar', PYTHON / 'alpine-python.tar', *sorted((ROOT / 'linux/python/tests').glob('*.py'))]
    if root.exists() and all(root.stat().st_mtime > path.stat().st_mtime for path in inputs):
        return root
    root.parent.mkdir(parents=True, exist_ok=True)
    temporary = root.with_suffix('.partial')
    with tarfile.open(temporary, 'w', format=tarfile.PAX_FORMAT) as packed:
        for name in inputs[:2]:
            with tarfile.open(name) as source:
                for member in source:
                    if '__pycache__' in member.name.split('/') or member.name.endswith('.pyc') or not keyless(member):
                        continue
                    packed.addfile(member, source.extractfile(member) if member.isfile() else None)
        for path in inputs[2:]:
            packed.add(path, arcname='test/' + path.name)
        # The heartbeat tells a stuck test from a stopped system: py-epoll and py-asyncio-0 went silent in board3.
        names = {'etc/hosts': b'127.0.0.1 localhost\n::1 localhost\n', 'etc/resolv.conf': b'nameserver 127.0.0.1\n',
                 'etc/heartbeat': b'while sleep 20; do echo heartbeat > /dev/console; done\n'}
        for name, data in names.items():
            info = tarfile.TarInfo(name)
            info.size = len(data)
            packed.addfile(info, io.BytesIO(data))
    temporary.replace(root)
    return root


def doom():
    # desktop/doom/test-qemu.py's image, on a framebuffer in RAM. Built with its `acceptance` feature.
    check = ROOT / 'desktop/target/rv64-doom-check/riscv64gc-unknown-linux-musl/release'
    native = ROOT / 'desktop/target/riscv64gc-unknown-none-elf/release'
    root = ROOT / 'target/rv64-cohort/doom-root.tar'
    root.parent.mkdir(parents=True, exist_ok=True)
    with tarfile.open(root, 'w', format=tarfile.USTAR_FORMAT) as tar:
        for name in ['freedoom1.wad', 'COPYING.txt', 'CREDITS.txt', 'CREDITS-MUSIC.txt']:
            tar.add(ROOT / 'desktop/target/freedoom' / name, arcname=name)
    return {'init': native / 'oscar-desktop-test-init', 'unixd': NATIVE / 'unixd', 'oscar-windowd': native / 'oscar-windowd',
            'oscar-doom': check / 'oscar-doom', 'oscar-windowcheck': check / 'oscar-windowcheck', 'rootfs.tar': root}, None


# The LAN's router. netd doesn't yet use what its DHCP lease says.
DNS_SERVER = '192.168.0.1'


def desktop_root():
    root = ROOT / 'target/rv64-cohort/desktop-root.tar'
    root.parent.mkdir(parents=True, exist_ok=True)
    with tarfile.open(root, 'w', format=tarfile.USTAR_FORMAT) as tar:
        with tarfile.open(STAGE / 'rootfs.tar') as source:
            for member in source:
                if keyless(member):
                    tar.addfile(member, source.extractfile(member) if member.isfile() else None)
        resolv = f'nameserver {DNS_SERVER}\n'.encode()
        info = tarfile.TarInfo('etc/resolv.conf')
        info.size = len(resolv)
        tar.addfile(info, io.BytesIO(resolv))
        tar.add(ROOT / 'desktop/target/freedoom/freedoom1.wad', arcname='freedoom1.wad')
        tar.add(ROOT / 'desktop/target/freedoom/COPYING.txt', arcname='usr/share/licenses/freedoom/COPYING.txt')
    return root


def files_modules():
    # What gives programs files on the NVMe drive that rv64/make-desktop-fs.py prepared.
    native = ROOT / 'target/riscv64gc-unknown-none-elf/release'
    return {'nvmed': native / 'nvmed', 'fsd': native / 'fsd'}


def app_font_grants(program, modules):
    """Grant bundled fonts to one app in the standalone desktop, which has no resource service."""
    if program not in modules:
        return b''
    return ''.join(f'grant {name} grant/{program}/file/{name}\n'
                   for name in modules if name.endswith('.ttf')).encode()


def desktop():
    # The real desktop: rv-desktop, the Unix server, a shell in the terminal, and the launcher's Linux programs.
    linux = ROOT / 'desktop/target/rv64-linux/riscv64gc-unknown-linux-musl/release'
    native = ROOT / 'desktop/target/riscv64gc-unknown-none-elf/release'
    fonts = {name: ROOT / 'desktop/fonts' / name for name in ['NotoSans-Regular.ttf', 'NotoSansMono-Regular.ttf']}
    dns = ROOT / 'target/rv64-cohort/dns-server'
    dns.parent.mkdir(parents=True, exist_ok=True)
    dns.write_text(DNS_SERVER + '\n')
    grants = dns.with_name('launcher-grants')
    grants.write_text('unix-instance-only\n')
    return {'launcher-grants': grants, 'init': ROOT / 'target/rv64-modules/rv-desktop.elf', 'unixd': STAGE / 'unixd', 'unix-netd': STAGE / 'unix-netd',
            'serviced': STAGE / 'serviced', 'dns-server': dns,
            'rv-net': ROOT / 'target/riscv64gc-unknown-none-elf/release/rv-net',
            'unix-terminal-bridge': STAGE / 'unix-terminal-bridge', 'rootfs.tar': desktop_root(),
            'oscar-terminal': native / 'oscar-terminal', 'oscar-launcher': native / 'oscar-launcher',
            'oscar-chat-gui': native / 'oscar-chat-gui',
            'oscar-term': linux / 'oscar-term', 'oscar-doom': linux / 'oscar-doom', **files_modules(), **fonts}, None


CORE = ['test_threading', 'test_thread', 'test_mmap', 'test_fork1', 'test_select', 'test_selectors', 'test_tempfile',
        'test_fcntl', 'test_pty', 'test_time', 'test_subprocess', 'test_signal', 'test_shutil', 'test_os']
# test_subprocess by class: whole, it outlasted the board's limit in results/rv64-linuxprog-20261106/board3/py-subprocess-1/.
SUBPROCESS = ['-m *.ProcessTestCase.*', '-m *.ProcessTestCaseNoPoll.*', '-i *.ProcessTestCase.* -i *.ProcessTestCaseNoPoll.*']
# test_asyncio's modules, grouped by their time under QEMU to fit the board's limit: results/rv64-linuxprog-20261106/qemu3/.
ASYNCIO = [
    'test_asyncio.test_base_events test_asyncio.test_buffered_proto test_asyncio.test_context test_asyncio.test_eager_task_factory',
    'test_asyncio.test_events',
    'test_asyncio.test_free_threading test_asyncio.test_futures test_asyncio.test_futures2 test_asyncio.test_graph test_asyncio.test_locks test_asyncio.test_pep492 test_asyncio.test_proactor_events test_asyncio.test_protocols test_asyncio.test_queues test_asyncio.test_runners test_asyncio.test_selector_events test_asyncio.test_sendfile test_asyncio.test_server',
    'test_asyncio.test_sock_lowlevel',
    'test_asyncio.test_ssl',
    'test_asyncio.test_sslproto test_asyncio.test_staggered test_asyncio.test_streams test_asyncio.test_subprocess test_asyncio.test_taskgroups',
    'test_asyncio.test_tasks',
    'test_asyncio.test_threads test_asyncio.test_timeouts test_asyncio.test_tools test_asyncio.test_transports test_asyncio.test_unix_events test_asyncio.test_waitfor test_asyncio.test_windows_events test_asyncio.test_windows_utils',
]
MARKERS = {'doom': 'desktop test: ok', 'desktop': 'rv-desktop: native terminal first frame acknowledged PASS'}
# What the headless desktop's check must print, from rv-desktop: first terminal, its close, the launcher's terminal and Doom. Doom's log is buffered, so its window is the doom cohort's to prove.
QEMU_LINES = {'desktop': ['console: riscv64', 'Quit closed a terminal, desktop up', 'terminal closed, desktop up', 'terminal failed, desktop up', 'terminal ended Ok(1)', 'launcher: started oscar-chat-gui', 'launcher: started oscar-term', 'console: dross',
                          'launcher: started oscar-doom', 'adding /freedoom1.wad']}
# What a cohort types at the terminal through the UART, and what each must print.
# The cohorts for one pass over the board, each within its time limit, those that show a basic problem first.
BATCH = ['probes', 'desktop', 'unix', 'posix', 'personality', 'doom', 'py-probe', 'py-timers', *(f'py-{m[5:]}' for m in CORE if m != 'test_subprocess'),
         *(f'py-subprocess-{i}' for i in range(len(SUBPROCESS))),
         'py-socket', 'py-epoll', *(f'py-asyncio-{i}' for i in range(len(ASYNCIO)))]
TYPED = {'desktop': ['sleep 8; wget -O - http://example.com/ > /dev/console 2>&1; echo fetched-$? > /dev/console=>fetched-0',
                     'uname -m > /dev/console=>riscv64', '/usr/bin/dyntest > /dev/console 2>&1; echo dyn-$? > /dev/console=>dyn-0']}
COHORTS = {
    'unix': unix, 'probes': probes, 'posix': posix, 'personality': personality, 'doom': doom, 'desktop': desktop,
    # The probe's one failure is a large sparse file past the RAM root's 8 MiB limit: linux/ramfs-sparse-issue.md.
    'py-probe': python('probe.py', 1), 'py-timers': python('timer_regression.py'),
    'py-socket': python('regr.py -v test_socket'), 'py-epoll': python('regr.py -v test_epoll'),
    'py-asyncio': python('regr.py -v test_asyncio'),
    **{f'py-asyncio-{i}': python(f'regr.py -v {group}') for i, group in enumerate(ASYNCIO)},
    **{f'py-subprocess-{i}': python(f'regr.py -v test_subprocess {matching}') for i, matching in enumerate(SUBPROCESS)},
    **{f'py-{module[5:]}': python(f'regr.py -v {module}') for module in CORE},
}


def build():
    subprocess.run(['sh', 'linux/unix-regression-tests.sh'], cwd=ROOT, check=True)
    subprocess.run(['sh', 'linux/rv-signal-test.sh'], cwd=ROOT, check=True)
    target = 'riscv64gc-unknown-linux-musl'
    key = target.upper().replace('-', '_')
    environment = dict(os.environ, CARGO_TARGET_DIR=str(ROOT / 'target/posixtest'))
    environment[f'CARGO_TARGET_{key}_LINKER'] = 'rust-lld'
    environment[f'CARGO_TARGET_{key}_RUSTFLAGS'] = '-C link-self-contained=yes -C target-feature=+crt-static'
    subprocess.run(['cargo', 'build', '--release', '--target', target], cwd=ROOT / 'linux/posixtest', env=environment, check=True)
    build_desktop()


def build_desktop():
    target = 'riscv64gc-unknown-linux-musl'
    subprocess.run(['sh', 'desktop/doom/build-musl.sh'], cwd=ROOT, check=True,
                   env=dict(os.environ, DROSS_LINUX_ARCH='riscv64', DOOM_FEATURES='acceptance', CARGO_TARGET_DIR=str(ROOT / 'desktop/target/rv64-doom-check')))
    subprocess.run(['sh', 'desktop/doom/build-musl.sh'], cwd=ROOT, check=True,
                   env=dict(os.environ, DROSS_LINUX_ARCH='riscv64', CARGO_TARGET_DIR=str(ROOT / 'desktop/target/rv64-linux')))
    key = 'CARGO_TARGET_RISCV64GC_UNKNOWN_LINUX_MUSL'
    subprocess.run(['cargo', 'build', '--manifest-path', 'desktop/Cargo.toml', '--release', '--target', target, '-p', 'oscar-term',
                    '--features', 'app', '--bin', 'oscar-term'], cwd=ROOT, check=True,
                   env=dict(os.environ, CARGO_TARGET_DIR=str(ROOT / 'desktop/target/rv64-linux'), **{f'{key}_LINKER': 'rust-lld',
                            f'{key}_RUSTFLAGS': '-C link-self-contained=yes -C target-feature=+crt-static'}))
    subprocess.run(['cargo', 'build', '--release', '--target', 'riscv64gc-unknown-none-elf', '--config', 'profile.release.debug=0',
                    '-p', 'nvmed', '--features', 'native', '--bin', 'nvmed'], cwd=ROOT, check=True)
    subprocess.run(['cargo', 'build', '--release', '--target', 'riscv64gc-unknown-none-elf', '--config', 'profile.release.debug=0',
                    '-p', 'fsd', '--bin', 'fsd'], cwd=ROOT, check=True)
    subprocess.run(['cargo', 'build', '--manifest-path', 'desktop/Cargo.toml', '--release', '--target', 'riscv64gc-unknown-none-elf',
                    '--config', 'profile.release.debug=0', '-p', 'oscar-chat', '--no-default-features', '--features', 'gui',
                    '--bin', 'oscar-chat-gui'], cwd=ROOT, check=True)
    subprocess.run(['cargo', 'build', '--release', '--target', 'riscv64gc-unknown-none-elf', '--config', 'profile.release.debug=0',
                    '-p', 'rv-net', '--features', 'native', '--bin', 'rv-net'], cwd=ROOT, check=True)
    subprocess.run(['cargo', 'build', '--manifest-path', 'desktop/Cargo.toml', '--release', '--target', 'riscv64gc-unknown-none-elf',
                    '--config', 'profile.release.debug=0', '-p', 'oscar-launcher', '--features', 'native', '--bin', 'oscar-launcher'], cwd=ROOT, check=True)
    subprocess.run(['cargo', 'build', '--manifest-path', 'desktop/Cargo.toml', '--release', '--target', 'riscv64gc-unknown-none-elf',
                    '--config', 'profile.release.debug=0', '-p', 'oscar-desktop-native', '--features', 'native', '--bin', 'oscar-windowd',
                    '--bin', 'oscar-desktop-test-init'], cwd=ROOT, check=True)
    subprocess.run(['cargo', 'build', '--manifest-path', 'desktop/Cargo.toml', '--release', '--target', 'riscv64gc-unknown-none-elf',
                    '--config', 'profile.release.debug=0', '-p', 'oscar-trash', '--features', 'app', '--bin', 'oscar-terminal'],
                   cwd=ROOT, check=True)


def sha(path):
    digest = hashlib.sha256()
    with Path(path).open('rb') as source:
        while chunk := source.read(1 << 20):
            digest.update(chunk)
    return digest.hexdigest()


def run(name, results, kernel, timeout, repeat):
    modules, conf = COHORTS[name]()
    directory = results / (f'{name}-{repeat}' if repeat else name)
    directory.mkdir(parents=True, exist_ok=False)
    items = dict(modules)
    if conf is not None:
        (directory / 'init.conf').write_text(conf)
        items['init.conf'] = directory / 'init.conf'
    for module, path in items.items():
        if not Path(path).is_file():
            raise SystemExit(f'missing {module}: {path}')
    bundle = directory / 'modules'
    pack(bundle, list(items.items()), include_entropy=False)
    runner = [str(RUNNER), str(kernel), '--initrd', str(bundle), '--port', UART, '--log', str(directory / 'uart.log'),
              '--expect', MARKERS.get(name, 'all checks passed'), '--timeout', str(timeout)]
    for typed in TYPED.get(name, []):
        runner += ['--type', typed]
    record = {'cohort': name, 'git_head': subprocess.check_output(['git', 'rev-parse', 'HEAD'], cwd=ROOT, text=True).strip(),
              'git_status': subprocess.check_output(['git', 'status', '--short'], cwd=ROOT, text=True),
              'runner': runner, 'kernel_sha256': sha(kernel), 'bundle_sha256': sha(bundle),
              'modules': {module: sha(path) for module, path in items.items()}}
    (directory / 'record.json').write_text(json.dumps(record, indent=2) + '\n')
    started = time.monotonic()
    # 75: this name already has a run waiting. 124: the board's limit stopped it.
    code = subprocess.call(['unmatched-board', 'run', '--name', BOARD_NAME, '--', sys.executable, *runner],
                           stdout=(directory / 'runner.log').open('wb'), stderr=subprocess.STDOUT)
    print(f'{name}: runner exit {code} after {time.monotonic() - started:.0f} s; {directory}', flush=True)
    # The inputs and hash are recorded; these only copy them.
    bundle.unlink()
    directory.joinpath('uart.initrd').unlink(missing_ok=True)
    return code


def prepared_qemu_command(kernel, bundle):
    """The existing Voyage virt cohort configuration, with retained inputs."""
    return ['/storage/work/dross-aarch64/bin/qemu-system-riscv64', '-machine', 'virt', '-cpu', 'sifive-u54',
            '-smp', '4', '-m', '16G', '-kernel', str(kernel), '-initrd', str(bundle), '-nographic',
            '-monitor', 'none', '-no-reboot', '-nic', 'none']


def qemu(name, results, kernel, timeout):
    """The same cohort on QEMU virt on voyage, for comparison: never TCG on this Mac."""
    modules, conf = COHORTS[name]()
    directory = results / f'{name}-qemu'
    directory.mkdir(parents=True, exist_ok=False)
    items = dict(modules)
    if conf is not None:
        (directory / 'init.conf').write_text(conf)
        items['init.conf'] = directory / 'init.conf'
    bundle = directory / 'modules'
    pack(bundle, list(items.items()))
    # This run's own folder, so no two runs share one and nothing else's scratch is written into. It holds only copies of what's in
    # results, and goes when the run ends: the log is in results.
    scratch = f'/storage/work/rv64-cohort/{name}-{os.getpid()}-{int(time.time())}'
    subprocess.run(['ssh', PEER_HOST, f'mkdir -p {scratch}'], check=True)
    subprocess.run(['rsync', '-a', str(bundle), f'{PEER_HOST}:{scratch}/modules-{name}'], check=True)
    subprocess.run(['rsync', '-a', str(kernel), f'{PEER_HOST}:{scratch}/Image-{name}'], check=True)
    bundle.unlink()
    command = (f'timeout {int(timeout)} nice /storage/work/dross-aarch64/bin/qemu-system-riscv64 -machine virt -cpu sifive-u54 '
               f'-smp 4 -m 16G -kernel {scratch}/Image-{name} -initrd {scratch}/modules-{name} -nographic -monitor none -no-reboot -nic none </dev/null')
    done = [b'rv64: shutdown unavailable; halted', b'system: exit requested', b'panic on cpu', b'init: panic']
    with (directory / 'uart.log').open('wb') as log, subprocess.Popen(['ssh', '-T', PEER_HOST, command], stdout=subprocess.PIPE) as child:
        tail = b''
        for line in child.stdout:
            log.write(line)
            log.flush()
            tail = line
            if any(mark in line for mark in done):
                break
        child.terminate()
    # The bracket: pkill -f would otherwise match this very command's shell, and end it before the cleanup.
    subprocess.run(['ssh', PEER_HOST, f"pkill -f '[q]emu-system-riscv64.*{scratch}/Image-{name} '; sleep 1; rm -f {scratch}/Image-{name} {scratch}/modules-{name}; rmdir {scratch}"])
    text = (directory / 'uart.log').read_bytes()
    required = [MARKERS.get(name, 'all checks passed'), *QEMU_LINES.get(name, [])]
    passed = all(line.encode() in text for line in required) and b'panic on cpu' not in text and b'init: panic' not in text
    print(f'{name}: QEMU {"marker seen" if passed else "FAILED"}; last line {tail[:120]!r}; {directory}', flush=True)
    return 0 if passed else 1


def failure(directory):
    """What a failed run's logs say, without what differs between runs."""
    text = (directory / 'runner.log').read_text(errors='replace').splitlines()
    return re.sub(r'0x[0-9a-f]+|\d+', '#', text[-1] if text else 'no output')[:100]


def batch(results, kernel, timeout):
    """One pass in BATCH's order; run again to go on from where it stopped. Stops on a kernel panic or on three failures alike."""
    results.mkdir(parents=True, exist_ok=True)
    state = results / 'batch.log'
    finished = {line.split()[0] for line in state.read_text().splitlines()} if state.exists() else set()
    alike, last = 0, None
    for name in BATCH:
        if name in finished:
            continue
        retried = False
        while True:
            attempt = 1 + sum(1 for path in results.glob(f'{name}-*') if path.is_dir())
            code = run(name, results, kernel, timeout, attempt)
            directory = results / f'{name}-{attempt}'
            if code == 75:
                # This name already has a run waiting.
                time.sleep(30)
                continue
            log = (directory / 'uart.log').read_text(errors='replace') if (directory / 'uart.log').exists() else ''
            if name == 'desktop' and 'gpud did not come up' in log and not retried:
                print(f'{name}: gpud missed its deadline; once more', flush=True)
                with state.open('a') as out:
                    out.write(f'# {name}-{attempt} gpud did not come up\n')
                retried = True
                continue
            break
        with state.open('a') as out:
            out.write(f'{name} {attempt} exit {code}\n')
        if 'panic on cpu' in log:
            print(f'STOP {name}: kernel panic; {directory}', flush=True)
            return 2
        if code:
            signature = failure(directory)
            alike = alike + 1 if signature == last else 1
            last = signature
            if alike == 3:
                print(f'STOP {name}: three failures alike: {signature}', flush=True)
                return 2
        else:
            alike, last = 0, None
    return 0


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('cohorts', nargs='*', help=' '.join(COHORTS) + ' batch')
    parser.add_argument('--build', action='store_true', help='build the test programs')
    parser.add_argument('--results', type=Path)
    parser.add_argument('--kernel', type=Path, default=ROOT / 'target/dross-rv64-plain.Image')
    parser.add_argument('--qemu', action='store_true', help='on QEMU on voyage, not the board')
    parser.add_argument('--timeout', type=float, default=RUN_LIMIT)
    parser.add_argument('--repeat', default='')
    args = parser.parse_args()
    if args.build:
        build()
    if args.qemu:
        raise SystemExit(1 if [name for name in args.cohorts if qemu(name, args.results, args.kernel, args.timeout)] else 0)
    if args.cohorts == ['batch']:
        raise SystemExit(batch(args.results, args.kernel, min(args.timeout, RUN_LIMIT)))
    failed = [name for name in args.cohorts if run(name, args.results, args.kernel, min(args.timeout, RUN_LIMIT), args.repeat)]
    raise SystemExit(1 if failed else 0)


if __name__ == '__main__':
    main()
