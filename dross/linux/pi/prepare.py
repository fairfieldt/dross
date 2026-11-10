#!/usr/bin/env python3
"""Build a credential-free pi + Webb3 add-on for an existing x86 Unix root."""
import argparse
import copy
import hashlib
import io
import json
import os
from pathlib import Path
import shutil
import subprocess
import tarfile

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
OUT = ROOT / 'target/pi'


def prepare(webb3_source):
    source = Path(webb3_source).resolve()
    subprocess.run(['git', '-C', str(source), 'diff', '--quiet', 'HEAD', '--', 'Cargo.toml', 'Cargo.lock', 'crates', 'plugins'], check=True)
    version = subprocess.check_output(['git', '-C', str(source), 'rev-parse', 'HEAD'], text=True).strip()
    runtime = OUT / 'extra/opt/pi'
    runtime.mkdir(parents=True, exist_ok=True)
    for name in ['package.json', 'package-lock.json']:
        shutil.copy(HERE / name, runtime / name)
    def run(args, **kwargs):
        subprocess.run(list(map(str, args)), cwd=ROOT, check=True, **kwargs)
    run(['python3', HERE / 'fetch-alpine.py'])
    run(['npm', 'ci', '--prefix', runtime, '--ignore-scripts', '--no-audit', '--no-fund', '--os=linux', '--cpu=x64', '--libc=musl'])
    # Build the real daemon from an immutable upstream snapshot. Dross has no
    # inotify ABI; notify's supported polling backend supplies file events.
    port = OUT / ('webb3-source-' + version)
    if not port.exists():
        archive_bytes = subprocess.check_output(['git', '-C', str(source), 'archive', version, 'Cargo.toml', 'Cargo.lock', 'crates', 'plugins'])
        with tarfile.open(fileobj=io.BytesIO(archive_bytes)) as archive:
            archive.extractall(port, filter='data')
    for asset in ['deploy/sh.tdf.webb3-daemon.plist', 'deploy/webb3-daemon.service']:
        file = port / asset
        file.parent.mkdir(parents=True, exist_ok=True)
        file.write_bytes(subprocess.check_output(['git', '-C', str(source), 'show', version + ':' + asset]))
    main = port / 'crates/daemon/src/main.rs'
    text = main.read_text()
    old = 'let mut watcher = notify::recommended_watcher(move |res: notify::Result<notify::Event>| {'
    if old in text:
        text = text.replace(old, 'let mut watcher = notify::PollWatcher::new(move |res: notify::Result<notify::Event>| {', 1)
        end = '    })?;\n    for r in roots.iter()'
        if end not in text: raise RuntimeError('Webb3 watcher context changed; review the Dross adaptation')
        text = text.replace(end, '    }, notify::Config::default().with_poll_interval(Duration::from_millis(500)))?;\n    for r in roots.iter()', 1)
        main.write_text(text)
    elif 'notify::PollWatcher::new' not in text:
        raise RuntimeError('Webb3 watcher changed; review the Dross adaptation')
    config = port / 'crates/daemon/src/config.rs'
    text = config.read_text()
    anchor = '        if !(cfg.server.starts_with('
    if anchor not in text: raise RuntimeError('Webb3 config changed; review the Dross adaptation')
    if 'cfg.auto_update = false;' not in text:
        config.write_text(text.replace(anchor, '        cfg.auto_update = false; // Updated with the Dross runtime package.\n' + anchor, 1))
    build = OUT / 'webb3-build'
    run(['cargo', 'zigbuild', '--manifest-path', port / 'Cargo.toml', '-p', 'daemon', '--release', '--target', 'x86_64-unknown-linux-musl', '--locked'], env=dict(os.environ, CARGO_TARGET_DIR=str(build), WEBB3_REVISION=version))
    daemon = build / 'x86_64-unknown-linux-musl/release/webb3-daemon'
    archive = OUT / 'runtime.tar'
    with tarfile.open(archive, 'w', format=tarfile.PAX_FORMAT) as packed:
        def data(name, body, mode=0o644):
            m = tarfile.TarInfo(name); m.size = len(body); m.mode = mode
            packed.addfile(m, io.BytesIO(body))
        # Keep Node's shared libraries private; don't replace a guest's packages,
        # shell, loader, certificate configuration, or account files.
        with tarfile.open(OUT / 'alpine-node.tar') as alpine:
            for member in alpine:
                if member.name == 'usr/bin/node' or member.name.startswith('usr/share/icu/') or (member.name.startswith('usr/lib/') and '.so' in Path(member.name).name):
                    m = copy.copy(member); m.name = 'opt/pi/native/' + member.name
                    if m.issym() and m.linkname.startswith('/'):
                        m.linkname = os.path.relpath('/opt/pi/native' + m.linkname, '/' + str(Path(m.name).parent))
                    packed.addfile(m, alpine.extractfile(member) if m.isfile() else None)
        packed.add(runtime / 'node_modules', arcname='opt/pi/node_modules')
        packed.add(daemon, arcname='opt/pi/webb3-daemon')
        packed.add(port / 'plugins/pi/webb3.ts', arcname='opt/pi/webb3.ts')
        with tarfile.open(OUT / 'alpine-node.tar') as alpine:
            icu_data = [m.name for m in alpine if m.name.endswith('.dat') and m.name.startswith('usr/share/icu/')]
        if len(icu_data) != 1: raise RuntimeError('Expected one pinned ICU data file')
        data('opt/pi/node', ('#!/bin/sh\nexport LD_LIBRARY_PATH="/opt/pi/native/usr/lib${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}"\nexport NODE_ICU_DATA="/opt/pi/native/' + str(Path(icu_data[0]).parent) + '"\nexec /opt/pi/native/usr/bin/node "$@"\n').encode(), 0o755)
        data('usr/bin/pi', b'#!/bin/sh\nif [ ! -f "${PI_CODING_AGENT_DIR:-$HOME/.pi/agent}/extensions/webb3.ts" ]; then\n  set -- --extension /opt/pi/webb3.ts "$@"\nfi\nexec /opt/pi/node /opt/pi/node_modules/@earendil-works/pi-coding-agent/dist/bundle/cli.js "$@"\n', 0o755)
        m = tarfile.TarInfo('usr/bin/webb3-daemon'); m.type = tarfile.SYMTYPE; m.linkname = '../../opt/pi/webb3-daemon'; packed.addfile(m)
        data('opt/pi/build.json', json.dumps({'webb3': version, 'adaptations': ['notify PollWatcher at 500 ms', 'updates through the Dross build'], 'pi': '1.3.0', 'npmLockSha256': hashlib.sha256((HERE / 'package-lock.json').read_bytes()).hexdigest(), 'alpineLockSha256': hashlib.sha256((HERE / 'packages.lock').read_bytes()).hexdigest()}).encode() + b'\n')
    return archive


if __name__ == '__main__':
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument('--webb3-source', type=Path, required=True)
    print(prepare(p.parse_args().webb3_source))
