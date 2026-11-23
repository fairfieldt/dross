#!/usr/bin/env python3
"""Run the SDM845 muted playback reducer and grant denials in AArch64 QEMU virt."""
import argparse
from pathlib import Path
import platform
import subprocess
import sys

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / 'rv64'))
from pack import pack


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--work', type=Path, required=True, help='new directory for the bundle and console log')
    parser.add_argument('--accel', default='hvf' if platform.system() == 'Darwin' else 'tcg')
    args = parser.parse_args()
    work = args.work.resolve()
    work.mkdir(parents=True)
    subprocess.run(['sh', 'aarch64/build.sh', 'rv-smoke'], cwd=ROOT, check=True)
    subprocess.run(['cargo', 'build', '--locked', '--release', '--target', 'aarch64-unknown-none',
                    '-p', 'init', '-p', 'qcom-audiod', '-p', 'dross-serviced', '--features', 'qcom-audiod/vm-fixture',
                    '--bin', 'init', '--bin', 'serviced', '--bin', 'qcom-audiod', '--bin', 'qcom-audio-check'],
                   cwd=ROOT, check=True)
    output = ROOT / 'target/aarch64-unknown-none/release'
    config = work / 'init.conf'
    config.write_text(
        'check-timeout 12000\nchannel audioadmin\nchannel audioview\nchannel episode1\nchannel episode2\nchannel done\n'
        'broker @audioadmin=admin/audio @audioview=view/check %rules/check=audio:audio\n'
        'native-check qcom-audio-check 0 %denials=1\n'
        'native qcom-audio-check @audioview=audio-view @episode1=episode1 @episode2=episode2 @done=done %trials=2\n'
        'native-check qcom-audiod 23 @+audioadmin=audio-admin %vm=1 %owner-loss=1\n'
        'send episode1 crashed\n'
        'native-check qcom-audiod 0 @audioadmin=audio-admin %vm=1 %resumed=1\n'
        'send episode2 recovered\n'
        'wait done 3000\npoweroff\n')
    bundle = work / 'modules'
    programs = ('init', 'serviced', 'qcom-audio-check', 'qcom-audiod')
    pack(bundle, [(name, output / name) for name in programs] + [('init.conf', config)])
    log = work / 'qemu.log'
    with log.open('wb') as console:
        subprocess.run(['qemu-system-aarch64', '-machine', 'virt,gic-version=3', '-accel', args.accel,
                        '-cpu', 'max' if args.accel == 'tcg' else 'host', '-smp', '2', '-m', '512M', '-kernel',
                        str(ROOT / 'target/dross-aarch64.Image'), '-initrd', str(bundle), '-nographic',
                        '-monitor', 'none', '-no-reboot', '-nic', 'none'],
                       stdin=subprocess.DEVNULL, stdout=console, stderr=subprocess.STDOUT, timeout=40, check=True)
    lines = log.read_text(errors='replace')
    for marker in ('PASS denied ADSP grants and retired syscall',
                   'PASS Max98927 APR/codec order, timeout, NACK and modeled independent cutoff',
                   'PASS Tfa9894 APR/codec order, timeout, NACK and modeled independent cutoff',
                   'PASS playback client reconnected after owner loss',
                   'aarch64: shutdown (success)'):
        if marker not in lines:
            raise SystemExit(f'Missing {marker!r}, see {log}')
    if any(marker in lines for marker in ('panic:', 'panicked at', 'checks FAILED')):
        raise SystemExit(f'Guest failed, see {log}')
    print(f'QEMU muted playback and grant checks passed ({log})')


if __name__ == '__main__':
    main()
