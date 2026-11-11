#!/usr/bin/env python3
"""Compose a RAM-only bounded current-lid-state probe; do not boot hardware."""
import argparse
import hashlib
import json
from pathlib import Path
import shutil
import subprocess
import sys

ROOT = Path(__file__).resolve().parents[5]


def sha(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def artifact(item):
    path = Path(item['path']).resolve()
    assert path.is_relative_to(ROOT / 'target'), path
    assert path.stat().st_size == item['bytes'] and sha(path) == item['sha256'], path
    return path


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ['work', 'out', 'kernel-handoff', 'lid-handoff']:
        parser.add_argument('--' + name, type=Path, required=True)
    args = parser.parse_args()
    work, out = args.work.resolve(), args.out.resolve()
    if not work.is_relative_to(ROOT / 'target') or work.exists():
        parser.error('--work must be a NEW directory under this checkout target/')
    if out.exists() or 'results' not in out.parts or 'target' in out.parts:
        parser.error('--out must be a NEW persistent results directory')
    kernel = json.loads(args.kernel_handoff.read_text())
    lid = json.loads(args.lid_handoff.read_text())
    assert kernel['passed'] and lid['passed']
    for name, expected in kernel['sources_before'].items():
        assert sha(ROOT / name) == expected, name
    for group in ['owned_sources', 'reference_sources']:
        for name, expected in lid[group].items():
            assert sha(ROOT / name) == expected, name
    base = ROOT / 'dross/target/apple-m2-desktop'
    baseline = json.loads((base / 'manifest.json').read_text())
    modules = {}
    for name in ['unixd', 'unix-netd', 'apple-usbd', 'rootfs.tar']:
        path = base / 'modules' / name
        assert sha(path) == baseline['modules'][name]['sha256'], name
        modules[name] = path
    modules['init'] = artifact(kernel['artifacts']['init'])
    for name in ['apple-smc', 'powerd', 'serviced', 'power-lidcheck']:
        modules[name] = artifact(lid['artifacts'][name])
    image = artifact(kernel['artifacts']['kernel.Image'])
    conf = '''channel ethernet
channel netready
channel smcready
channel smcgpio
channel smcpower
channel smclid
channel powerready
channel power-admin
channel power-reader
channel epoch
netservice netservice
broker @power-admin=admin/power @power-reader=view/power-status %rules/power-status=power:power
native apple-usbd @resource/apple-usb-1-mmio=resource/mmio @resource/apple-usb-1-irq=resource/irq @resource/apple-usb-1-dma=resource/dma @ethernet=ethernet %base=$apple-usb-1-base %irq=$apple-usb-1-irq %device=$apple-usb-1-dma %granule=$apple-usb-1-granule %width=$display-width %height=$display-height
native unix-netd @ethernet=ethernet @netservice=service @netready=ready %ip=192.168.0.206 %prefix=24 %gateway=192.168.0.1 %dns-server=192.168.0.1
require netready 30000 7265616479
check /usr/sbin/dropbearconvert 0 openssh dropbear /etc/test-hostkey /tmp/m2-hostkey
start /usr/sbin/dropbear -F -s -p 192.168.0.206:22 -r /tmp/m2-hostkey
check /usr/bin/kmsg 0 /tmp/boot.log
native apple-smc @resource/apple-smc-mailbox=mailbox %mailbox-base=$apple-smc-mailbox-base %mailbox-size=$apple-smc-mailbox-size @resource/apple-smc-sram=sram %sram-base=$apple-smc-sram-base %sram-size=$apple-smc-sram-size @smcgpio=gpio @smcpower=power @smclid=lid @smcready=ready %chip=$apple-smc-chip %board=$apple-smc-board
require smcready 5000 7265616479
native powerd @smcpower=smc @smclid=lid @power-admin=services/broker-admin @powerready=ready
require powerready 5000 7265616479
native-check power-lidcheck 0 @power-reader=services
# Raw owners remain resident until the independently armed watchdog resets.
require epoch 90000000 646f6e65
'''
    work.mkdir(parents=True)
    (work / 'init.conf').write_text(conf)
    modules['init.conf'] = work / 'init.conf'
    sys.dont_write_bytecode = True
    sys.path.insert(0, str(ROOT / 'dross/rv64'))
    from pack import pack
    pack(work / 'desktop.bundle', sorted(modules.items()), include_entropy=False)
    shutil.copyfile(image, work / 'kernel.Image')
    record = {
        'head': subprocess.check_output(['git', 'rev-parse', 'HEAD'], cwd=ROOT, text=True).strip(),
        'input_records': {name: {'path': str(getattr(args, name)), 'sha256': sha(getattr(args, name))}
                          for name in ['kernel_handoff', 'lid_handoff']},
        'prepare_sha256': sha(Path(__file__)), 'base_manifest_sha256': sha(base / 'manifest.json'),
        'modules': {name: {'path': str(path), 'sha256': sha(path), 'bytes': path.stat().st_size} for name, path in modules.items()},
        'files': {name: {'sha256': sha(work / name), 'bytes': (work / name).stat().st_size} for name in ['kernel.Image', 'desktop.bundle', 'init.conf']},
        'init_conf': conf,
        'scope': 'Current-state query only through private fixed MSLD route and two restricted OPWR clients; RAM rootfs/network, no block endpoint, event enable, lid close, charging change or suspend operation',
        'physical_hardware_calls': 0, 'raw_owners_retained_until_reset': True,
        'requires_external_bounded_watchdog': True,
    }
    out.mkdir(parents=True)
    (out / 'pack.json').write_text(json.dumps(record, indent=2) + '\n')
    print(work)


if __name__ == '__main__':
    main()
