#!/usr/bin/env python3
"""Make a Hallow browser packet that loads a network page, from an ordinary-launcher Servo packet.

The base is the bundle and kernel of a tested boot-start Browser packet (Native83's
layout: servo-window-script, oscar-session, oscar-launcher %start=browser, unix-netd
on wired Ethernet and the service broker). This replaces the named program modules,
then changes only the browser's page and grants in init.conf:

- the launcher gets the broker view (`@services`), from which it connects each
  browser start to `net/connect`, and the one resolver channel netd serves;
- `%browser-page=fixture` becomes `%browser-url=URL`;
- the script waits for `%page-title` and runs `%flow` (full or load);
- with --tls-roots, the browser's CA asset is that file (e.g. the public bundle
  plus a test CA).

Writes kernel.Image (unchanged), desktop.bundle, init.conf and manifest.json.
"""
import argparse
import hashlib
import json
from pathlib import Path
import shutil
import sys

REPO = Path(__file__).resolve().parents[3]
sys.path[:0] = [str(REPO/'dross/rv64')]
from module import compact
from pack import encode, unpack


def sha(data):
    return hashlib.sha256(data).hexdigest()


def replace_once(text, old, new):
    assert text.count(old) == 1, old
    return text.replace(old, new)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--base', type=Path, required=True, help='Directory with kernel.Image and desktop.bundle')
    parser.add_argument('--module', action='append', default=[], metavar='NAME=ELF', help='Replace a program module')
    parser.add_argument('--url', required=True)
    parser.add_argument('--title', required=True, help='Page title the script waits for; one word')
    parser.add_argument('--flow', choices=['full', 'load'], default='full')
    parser.add_argument('--tls-roots', type=Path, help='PEM bundle to give the browser instead of the base one')
    parser.add_argument('--out', type=Path, required=True)
    a = parser.parse_args()
    for word in [a.url, a.title]:
        assert word and not any(c.isspace() for c in word), 'init.conf words cannot contain spaces'
    out = a.out.resolve()
    out.mkdir(parents=True)
    base = a.base.resolve()
    bundle = base/'desktop.bundle'
    modules = unpack(bundle.read_bytes())
    replaced = {}
    for item in a.module:
        name, path = item.split('=', 1)
        assert name in modules, name
        data = compact(Path(path).read_bytes())
        replaced[name] = {'source': str(Path(path).resolve()), 'sha256': sha(Path(path).read_bytes()),
                          'module_sha256': sha(data), 'old_module_sha256': sha(modules[name])}
        modules[name] = data
    config = modules['init.conf'].decode()
    lines = config.splitlines()
    launcher = [line for line in lines if line.startswith('native-check oscar-launcher ')]
    script = [line for line in lines if line.startswith('native servo-window-script ')]
    netd = [line for line in lines if line.startswith('native unix-netd ')]
    assert len(launcher) == len(script) == len(netd) == 1
    assert 'broker ' in config and 'net/connect:network' in config and 'channel services' in config
    assert ' %dns-server=' in netd[0] and '@resolver=' not in netd[0]
    new_launcher = replace_once(launcher[0], ' %browser-page=fixture', f' %browser-url={a.url}')
    new_launcher += ' @services=services @resolver=grant/oscar-browser-window/resolver'
    if a.tls_roots:
        roots = a.tls_roots.read_bytes()
        assert 0 < len(roots) <= 1 << 20
        old = modules['tls-roots.pem']
        new_launcher = replace_once(new_launcher, f'%asset-bytes/tls-roots={len(old)}', f'%asset-bytes/tls-roots={len(roots)}')
        new_launcher = replace_once(new_launcher, f'%asset-sha256/tls-roots={sha(old)}', f'%asset-sha256/tls-roots={sha(roots)}')
        replaced['tls-roots.pem'] = {'source': str(a.tls_roots.resolve()), 'module_sha256': sha(roots), 'old_module_sha256': sha(old)}
        modules['tls-roots.pem'] = roots
    config = replace_once(config, launcher[0], new_launcher)
    config = replace_once(config, script[0], script[0] + f' %page-title={a.title} %flow={a.flow}')
    config = replace_once(config, netd[0], netd[0] + ' @resolver=native/resolver')
    config = replace_once(config, 'channel services\n', 'channel services\nchannel resolver\n')
    modules['init.conf'] = config.encode()
    packet = encode(modules.items())
    assert unpack(packet) == modules
    (out/'desktop.bundle').write_bytes(packet)
    shutil.copyfile(base/'kernel.Image', out/'kernel.Image')
    (out/'init.conf').write_text(config)
    manifest = {
        'base': {'bundle': str(bundle), 'bundle_sha256': sha(bundle.read_bytes()),
                 'kernel_sha256': sha((base/'kernel.Image').read_bytes())},
        'replaced': replaced, 'url': a.url, 'title': a.title, 'flow': a.flow,
        'bundle_sha256': sha(packet), 'kernel_sha256': sha((out/'kernel.Image').read_bytes()),
        'init_conf_sha256': sha(config.encode()), 'configuration': config,
    }
    (out/'manifest.json').write_text(json.dumps(manifest, indent=2) + '\n')
    print('packet:', out)


if __name__ == '__main__':
    main()
