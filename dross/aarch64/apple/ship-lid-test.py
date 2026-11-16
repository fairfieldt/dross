#!/usr/bin/env python3
"""Ship powerd with lid suspend on (feature lid-test) to a running hallow image built with --no-lid-suspend, for the
attended lid test; --normal ships the ordinary build back. Restarting powerd takes about a second; no lease needed.

  ship-lid-test.py [--host HOST] [--normal]

Without --host it finds hallow by name (hallow_host.py).
"""
import argparse
from pathlib import Path
import subprocess
import sys

import hallow_host

ROOT = Path(__file__).resolve().parents[2]
KEY = Path.home() / '.config/dross/apple-m2-20261110/aarch64/test-client'


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument('--host', help='default: hallow, found by hallow_host')
    parser.add_argument('--normal', action='store_true', help='ship the ordinary powerd back')
    args = parser.parse_args()
    target = ROOT / ('target/aarch64-unknown-none' if args.normal else 'target/lid-test')
    features = [] if args.normal else ['--features', 'lid-test']
    subprocess.run(['cargo', 'build', '--locked', '--release', '--target', 'aarch64-unknown-none', '-p', 'powerd',
                    '--target-dir', str(target.parent if args.normal else target), *features], cwd=ROOT, check=True)
    elf = (target if args.normal else target / 'aarch64-unknown-none') / 'release/powerd'
    sys.path.insert(0, str(ROOT / 'rv64'))
    from module import compact
    shipped = target.parent / 'powerd-shipped' if args.normal else target / 'powerd-shipped'
    # A trailing byte tells init this differs from the build it runs, so --normal restarts it too.
    shipped.write_bytes(compact(elf.read_bytes()) + (b'\0' if args.normal else b''))
    host = args.host or hallow_host.host()
    return subprocess.run([sys.executable, str(ROOT / 'desktop/tools/ship.py'), '--host', host, '--key', str(KEY),
                           '--restart', 'powerd', '--file', str(shipped)]).returncode


if __name__ == '__main__':
    sys.exit(main())
