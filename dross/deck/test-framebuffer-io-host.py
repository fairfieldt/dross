#!/usr/bin/env python3
"""CPU-side tests of the actual ABI and pure kernel owner/PCI-binding cores."""
from pathlib import Path
import json
import subprocess

workspace = Path(__file__).resolve().parents[1]
out = workspace / 'target/deck-fb-io-host'
out.mkdir(parents=True, exist_ok=True)
commands = [['cargo', 'test', '-p', 'dross-abi', '--target-dir', str(out)]]
with (out / 'abi-tests.log').open('w') as log:
    subprocess.run(commands[0], cwd=workspace, stdout=log, stderr=subprocess.STDOUT, check=True)
libs = list((out / 'debug/deps').glob('libdross_abi-*.rlib'))
if len(libs) != 1:
    raise SystemExit('ambiguous ABI test artifact')
for name in ('framebuffer_io_state', 'framebuffer_io_binding'):
    binary = out / name
    command = ['rustc', '--edition=2024', '--test', str(workspace / 'kernel/src' / (name + '.rs')),
               '--extern', f'dross_abi={libs[0]}', '-o', str(binary)]
    commands.extend([command, [str(binary)]])
    subprocess.run(command, cwd=workspace, check=True)
    with (out / (name + '.log')).open('w') as log:
        subprocess.run([str(binary)], stdout=log, stderr=subprocess.STDOUT, check=True)
(out / 'commands.json').write_text(json.dumps(commands, indent=2) + '\n')
print('Framebuffer ABI/owner/binding CPU tests passed:', out)
