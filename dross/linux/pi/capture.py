#!/usr/bin/env python3
"""Retain small diagnostic files from the stopped, hermetic pi test disk."""
import json
from pathlib import Path
import shutil
import subprocess
import sys

image, out = map(Path, sys.argv[1:])
out.mkdir(parents=True, exist_ok=False, mode=0o700)
debugfs = shutil.which('debugfs') or '/usr/sbin/debugfs'
commands = []
files = [
    ('/root/webb-test/daemon.log', 'daemon.log', False),
    ('/root/webb-test/owned-pi.log', 'owned-pi.log', False),
    ('/root/webb-test/state/workers', 'workers', True),
    ('/root/webb-test/pi', 'webb-pi', True),
    ('/root/pi-test', 'pi-rpc', True),
]
for index in range(8):
    base = f'/root/webb-test/startup-{index}'
    files += [(base + '/daemon.log', f'startup-{index}-daemon.log', False),
              (base + '/owned-pi.log', f'startup-{index}-owned-pi.log', False),
              (base + '/state/workers', f'startup-{index}-workers', True),
              (base + '/pi', f'startup-{index}-sessions', True)]
for source, destination, directory in files:
    target = out / destination
    if directory:
        target.mkdir()
    command = f'{"rdump" if directory else "dump"} {source} "{target}"'
    result = subprocess.run([debugfs, '-R', command, str(image)], capture_output=True, text=True)
    commands.append({'source': source, 'status': result.returncode,
                     'stdout': result.stdout, 'stderr': result.stderr})
(out / 'capture.json').write_text(json.dumps(commands, indent=2) + '\n')
print('Retained synthetic daemon, worker and session state:', out)
