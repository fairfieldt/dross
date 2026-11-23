#!/usr/bin/env python3
"""Storage shutdown outcomes on disposable ext4 images.

Build with `sh aarch64/build.sh` and `python3 unix/build.py --arch aarch64`.
Guest builds the native fixture programs it uses.
"""
import argparse
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import time

from guest import Guest, NATIVE, ROOT, VIRTIOD

SCRIPTS = {
    'refused': ['mount fault /fault', 'native hung-fs @fault=service %unmount-status=-16'],
    'missing': ['mount fault /fault', 'native hung-fs @fault=service'],
    'retry': ['mount fault /fault', 'native hung-fs @fault=service %unmount-status=0 %unmount-delay-ms=2200'],
}
CASES = ['clean', 'refused', 'missing', 'flush', 'controller', 'retry']


def ordered(output, markers):
    at = 0
    for marker in markers:
        at = output.index(marker, at) + len(marker)


def run(work, case, accel):
    image = work / 'disk.img'
    root = work / 'root'
    root.mkdir()
    (root / 'write.sh').write_text('echo lane-a > /disk/marker\n')
    subprocess.run([sys.executable, str(ROOT / 'linux/mkroot.py'), str(image), '64', str(root)], check=True)
    modules = [('initctl-fixture', NATIVE / 'initctl-fixture')]
    conf = ['channel disk', 'channel ready', 'channel controller', 'mount root /disk']
    conf += SCRIPTS.get(case, [])
    if case in SCRIPTS:
        modules.append(('hung-fs', NATIVE / 'hung-fs'))
    conf += [VIRTIOD.format(extra='@disk=disk').strip()]
    provider = 'disk'
    if case == 'flush':
        provider = 'relay'
        modules.append(('block-relay', NATIVE / 'block-relay'))
        conf += ['channel arm', 'channel relay', 'native block-relay @disk=upstream @relay=client @arm=arm']
    exit_code = int(case == 'controller')
    conf += [
        f'native fsd @{provider}=block @root=service @ready=ready %writable=1',
        f'service initctl-fixture %role=controller @controller=ready %end-stop=1 %exit={exit_code}',
        'require ready 10000 7265616479',
        'require controller 10000 7265616479',
        'check /bin/busybox 0 sh /disk/write.sh',
    ]
    if case == 'flush':
        conf += ['native-check initctl-fixture 0 %role=arm-flush-failure @arm=arm']
    elif case == 'retry':
        conf += ['native-check initctl-fixture 0 %role=prepare @resource/system=system']
    conf += ['reboot']
    guest = Guest(work, '\n'.join(conf) + '\n', disk=image, modules=modules, accel=accel)
    started = time.monotonic()
    try:
        guest.child.wait(timeout=40)
    finally:
        guest.close()
    output = guest.output.decode(errors='replace')
    assert not any(marker in output for marker in ['panic on cpu', 'panicked at', 'checks FAILED']), guest.log
    has_clean_result = case in ('clean', 'retry')
    assert ('power: disks finished' in output) == has_clean_result, guest.log
    assert ('storage drain incomplete' in output) != has_clean_result, guest.log
    expected_exit = 'success' if has_clean_result else 'failure'
    assert f'aarch64: shutdown ({expected_exit})' in output, guest.log
    if case == 'refused':
        ordered(output, ['vfs: /fault: unmount incomplete (Filesystem(-16))', 'vfs: /disk unmounted',
                         'power: Unix filesystem drain incomplete (Filesystem(-16))'])
    if case == 'missing':
        ordered(output, ['hung-fs: request 19', 'vfs: /fault: unmount incomplete (Transport(TimedOut))',
                         'vfs: /disk unmounted', 'power: Unix filesystem drain incomplete (Transport(TimedOut))'])
    if case == 'flush':
        ordered(output, ['block-relay: refusing flush', 'fsd: block flush failed (-5)', 'fsd: shutdown incomplete',
                         'power: Unix filesystem drain incomplete (Filesystem(-5))'])
    if case in ('clean', 'controller', 'retry'):
        ordered(output, ['vfs: /disk unmounted', f'shutdown fixture: controller received stop, exiting {exit_code}'])
    else:
        assert 'shutdown fixture: controller received stop' not in output, guest.log
    if case == 'controller':
        assert 'controller stop incomplete (exit Some(1))' in output, guest.log
    if case == 'retry':
        ordered(output, ['vfs: /fault: unmount incomplete (Transport(TimedOut))', 'vfs: /disk unmounted',
                         'shutdown fixture: first prepare returned Err(Transport(TimedOut))',
                         'hung-fs: replied to unmount with 0', 'vfs: /fault unmounted'])
        assert output.count('vfs: /disk unmounted') == 1, guest.log
    if case != 'flush':
        e2fsprogs = Path(os.environ.get('E2FSPROGS', '/opt/homebrew/opt/e2fsprogs/sbin' if sys.platform == 'darwin' else '/usr/sbin'))
        subprocess.run([e2fsprogs / 'e2fsck', '-fn', image], check=True)
        marker = subprocess.check_output([e2fsprogs / 'debugfs', '-R', 'cat /marker', image])
        assert marker == b'lane-a\n', marker
    print(f'PASS {case} ({time.monotonic() - started:.1f} s)', flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--accel')
    parser.add_argument('--logs', type=Path, help='retain serial logs for each case')
    parser.add_argument('cases', nargs='*')
    args = parser.parse_args()
    for case in args.cases or CASES:
        if case not in CASES:
            parser.error(f'unknown case {case}')
        with tempfile.TemporaryDirectory(prefix=f'storage-shutdown-{case}-') as directory:
            work = Path(directory)
            try:
                run(work, case, args.accel)
            finally:
                if args.logs and (work / 'qemu.log').exists():
                    args.logs.mkdir(parents=True, exist_ok=True)
                    (args.logs / f'{case}.log').write_bytes((work / 'qemu.log').read_bytes())


if __name__ == '__main__':
    main()
