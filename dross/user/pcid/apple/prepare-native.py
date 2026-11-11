#!/usr/bin/env python3
"""Pack only the read-only J413 PCIe probe with a frozen kernel handoff."""
import argparse
import hashlib
import json
import pathlib
import shutil
import subprocess
import sys

ROOT = pathlib.Path(__file__).resolve().parents[4]


def sha(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--work', type=pathlib.Path, required=True)
    parser.add_argument('--out', type=pathlib.Path, required=True,
                        help='NEW persistent results directory for pack.json')
    parser.add_argument('--kernel-handoff', type=pathlib.Path, required=True)
    parser.add_argument('--base-conf', type=pathlib.Path, required=True)
    args = parser.parse_args()
    work, out = args.work.resolve(), args.out.resolve()
    if not work.is_relative_to(ROOT / 'target'):
        parser.error('--work must be under this checkout target/')
    if 'results' not in out.parts or 'target' in out.parts or out.exists():
        parser.error('--out must be a NEW persistent results directory')
    handoff = json.loads(args.kernel_handoff.read_text())
    assert handoff['passed'] and not handoff['source_changes_after_build']
    assert not handoff['source_changes_after_smoke']
    for name, value in handoff['sources_before'].items():
        assert sha(ROOT / name) == value, name
    owners = {}
    for name in ['kernel.Image', 'init']:
        item = handoff['artifacts'][name]
        path = pathlib.Path(item['path']).resolve()
        assert path.is_relative_to(ROOT / 'target')
        assert sha(path) == item['sha256'] and path.stat().st_size == item['bytes']
        owners[name] = path
    base = ROOT / 'dross/target/apple-m2-desktop'
    manifest = json.loads((base / 'manifest.json').read_text())
    names = ['unixd', 'fsd', 'serviced', 'unix-netd', 'apple-watchdog',
             'apple-usbd', 'apple-smc', 'apple-mtp', 'tpmtfw-j413.bin', 'rootfs.tar']
    modules = {name: base / 'modules' / name for name in names}
    modules['tpmtfw-j413.bin'] = ROOT / 'target/apple-m2/fw-validated/tpmtfw-j413.bin'
    for name, path in modules.items():
        assert sha(path) == manifest['modules'][name]['sha256'], name
    modules['init'] = owners['init']
    modules['apple-pcie-inventory'] = work / 'artifacts/apple-pcie-inventory'
    lines = []
    for line in args.base_conf.read_text().splitlines():
        if (line in ['channel agx', 'channel launch']
                or line.startswith('native apple-agxd ')
                or line.startswith('native-check ')):
            continue
        if line.startswith('check /bin/busybox '):
            lines.append('native-check apple-pcie-inventory 0 '
                         '@resource/apple-pcie-port0-ro=port0 '
                         '@resource/apple-pcie-root-ro=root '
                         '@resource/apple-pcie-wifi-ro=wifi '
                         '@resource/apple-pcie-bluetooth-ro=bluetooth '
                         '%profile=$apple-pcie-profile '
                         '%version=$apple-pcie-inventory-version')
        lines.append(line)
    config = '\n'.join(lines) + '\n'
    assert config.count('native-check apple-pcie-inventory ') == 1
    assert config.count('native apple-smc ') == 1
    assert config.count('native apple-usbd ') == 1
    assert 'agx' not in config and '%writable=1' not in config
    assert 'apple-pmgr' not in config and 'powerd' not in config
    inputs = work / 'inputs'
    inputs.mkdir(parents=True, exist_ok=False)
    conf = inputs / 'init.conf'
    conf.write_text(config)
    modules['init.conf'] = conf
    sys.dont_write_bytecode = True
    sys.path.insert(0, str(ROOT / 'dross/rv64'))
    from pack import pack
    pack(inputs / 'desktop.bundle', sorted(modules.items()), include_entropy=False)
    shutil.copyfile(owners['kernel.Image'], inputs / 'kernel.Image')
    record = {
        'source_head': subprocess.check_output(['git', 'rev-parse', 'HEAD'], cwd=ROOT, text=True).strip(),
        'kernel_handoff_sha256': sha(args.kernel_handoff),
        'base_manifest_sha256': sha(base / 'manifest.json'),
        'base_conf_sha256': sha(args.base_conf),
        'frozen_kernel_sources_unchanged': True,
        'source_modules': {name: {'path': str(path), 'sha256': sha(path), 'bytes': path.stat().st_size}
                           for name, path in modules.items()},
        'files': {name: {'sha256': sha(inputs / name), 'bytes': (inputs / name).stat().st_size}
                  for name in ['kernel.Image', 'desktop.bundle', 'init.conf']},
        'pcie_scope': 'four read-only pages; no BAR/power/reset/IRQ/DMA/firmware operation',
        'usb_writable': False,
        'watchdog_runtime_seconds': 0,
    }
    out.mkdir(parents=True, exist_ok=False)
    (out / 'pack.json').write_text(json.dumps(record, indent=2) + '\n')
    print(inputs)


if __name__ == '__main__':
    main()
