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
                    '-p', 'init', '-p', 'qcom-audiod', '--bin', 'init', '--bin', 'qcom-audio-check'], cwd=ROOT, check=True)
    output = ROOT / 'target/aarch64-unknown-none/release'
    config = work / 'init.conf'
    config.write_text('check-timeout 15000\nnative-check qcom-audio-check 0 %vm=1\npoweroff\n')
    bundle = work / 'modules'
    pack(bundle, [('init', output / 'init'), ('qcom-audio-check', output / 'qcom-audio-check'), ('init.conf', config)])
    log = work / 'qemu.log'
    with log.open('wb') as console:
        subprocess.run(['qemu-system-aarch64', '-machine', 'virt,gic-version=3', '-accel', args.accel,
                        '-cpu', 'max' if args.accel == 'tcg' else 'host', '-smp', '2', '-m', '512M', '-kernel',
                        str(ROOT / 'target/dross-aarch64.Image'), '-initrd', str(bundle), '-nographic',
                        '-monitor', 'none', '-no-reboot', '-nic', 'none'],
                       stdin=subprocess.DEVNULL, stdout=console, stderr=subprocess.STDOUT, timeout=40, check=True)
    lines = log.read_text(errors='replace')
    for marker in ('PASS denied ADSP grants and retired syscall',
                   'PASS muted APR order, teardown after timeout and not-ready refusal',
                   'aarch64: shutdown (success)'):
        if marker not in lines:
            raise SystemExit(f'Missing {marker!r}, see {log}')
    if any(marker in lines for marker in ('panic:', 'panicked at', 'checks FAILED')):
        raise SystemExit(f'Guest failed, see {log}')
    print(f'QEMU muted playback and grant checks passed ({log})')


if __name__ == '__main__':
    main()
