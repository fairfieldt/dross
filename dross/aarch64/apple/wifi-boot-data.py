#!/usr/bin/env python3
"""Read hallow's loader Wi-Fi metadata from m1n1 into private evidence files."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import sys

ROOT = Path(__file__).resolve().parents[3]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--tools', type=Path, default=ROOT / 'target/apple-m2')
    parser.add_argument('--out', type=Path, required=True)
    args = parser.parse_args()
    out, tools = args.out.resolve(), args.tools.resolve()
    if out.exists() or 'results' not in out.parts or 'target' in out.parts:
        parser.error('--out must be NEW persistent results outside target/.')
    if os.environ.get('M1N1DEVICE') != '/dev/cu.usbmodemRP40JV9R5W1':
        parser.error('Run through the active hallow lease on its verified primary m1n1 port.')
    manifest = json.loads((tools / 'host-tools.json').read_text())
    source = tools / 'vendor/m1n1'
    os.environ['LLDDIR'] = manifest['proxy_linker_dir']
    sys.path.insert(0, str(source / 'proxyclient'))
    from m1n1.adt import build_prop
    from m1n1.setup import p, u
    if p.get_chipid() != 0x8112:
        raise RuntimeError('This reader requires T8112.')
    os.umask(0o077)
    out.mkdir(parents=True, mode=0o700)
    fields, missing = {}, []
    for node_path, name in [
        ('/arm-io/wlan', 'wifi-antenna-sku-info'),
        ('/arm-io/wlan', 'wifi-calibration-msf'),
        ('/chosen', 'mac-address-wifi0'),
        ('/chosen', 'target-type'),
        ('/chosen', 'board-id'),
    ]:
        try:
            node = u.adt[node_path]
            value = node._properties[name]
        except KeyError:
            missing.append(node_path + ':' + name)
            continue
        raw = build_prop(node._path, name, value, t=node._types[name][0])
        file = out / (name + '.bin')
        with file.open('xb') as output:
            output.write(raw)
        fields[node_path + ':' + name] = {
            'file': file.name, 'bytes': len(raw),
            'sha256': hashlib.sha256(raw).hexdigest(),
        }
    record = {
        'scope': 'Read-only current loader ADT properties. No radio MMIO, firmware load or RF operation.',
        'chip': 0x8112, 'port': os.environ['M1N1DEVICE'],
        'host_tools': manifest, 'fields': fields, 'missing': missing,
        'reader_sha256': hashlib.sha256(Path(__file__).read_bytes()).hexdigest(),
        'antenna_decoding': 'Pinned m1n1 dt_set_wifi copies eight bytes at offset8 of the16-byte wifi-antenna-sku-info; preserve raw input before decoding.',
    }
    (out / 'manifest.json').write_text(json.dumps(record, indent=2) + '\n')
    print(f'Wi-Fi loader metadata: {len(fields)} fields saved privately; {len(missing)} absent.')


if __name__ == '__main__':
    main()
