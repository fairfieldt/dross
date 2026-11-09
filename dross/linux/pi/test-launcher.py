#!/usr/bin/env python3
"""Check the packaged shell launcher's extension selection without invoking a provider."""
import ast
import os
from pathlib import Path
import shlex
import subprocess
import tempfile

here = Path(__file__).resolve().parent
wrapper = next(node.args[1].value for node in ast.walk(ast.parse((here / 'prepare.py').read_text()))
               if isinstance(node, ast.Call) and isinstance(node.func, ast.Name) and node.func.id == 'data'
               and node.args and isinstance(node.args[0], ast.Constant) and node.args[0].value == 'usr/bin/pi')
with tempfile.TemporaryDirectory(prefix='dross-pi-launcher-') as folder:
    root = Path(folder)
    home = root / 'home'
    home.mkdir()
    spy = root / 'node-argv'
    spy.write_text('#!/bin/sh\nprintf "%s\\000" "$@"\n')
    spy.chmod(0o755)
    script = root / 'pi'
    script.write_bytes(wrapper.replace(b'exec /opt/pi/node ', ('exec ' + shlex.quote(str(spy)) + ' ').encode(), 1))
    args = ['--mode', 'rpc', '--model', 'an argument with spaces']
    def check(agent_dir, bundled):
        env = dict(os.environ, HOME=str(home))
        env.pop('PI_CODING_AGENT_DIR', None)
        if agent_dir is not None:
            env['PI_CODING_AGENT_DIR'] = str(agent_dir)
        seen = subprocess.check_output(['/bin/sh', str(script), *args], env=env).split(b'\0')[:-1]
        expected = ['/opt/pi/node_modules/@earendil-works/pi-coding-agent/dist/bundle/cli.js']
        if bundled:
            expected += ['--extension', '/opt/pi/webb3.ts']
        expected += args
        assert seen == [arg.encode() for arg in expected], seen
    check(None, True)
    paired = home / '.pi/agent/extensions'
    paired.mkdir(parents=True)
    (paired / 'webb3.ts').touch()
    check(None, False)
    custom = root / 'custom agent directory'
    check(custom, True)
    (custom / 'extensions').mkdir(parents=True)
    (custom / 'extensions/webb3.ts').touch()
    check(custom, False)
print('PASS launcher: unpaired fallback, paired extension, custom directory and argument preservation')
