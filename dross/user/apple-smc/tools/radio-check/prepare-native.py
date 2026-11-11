#!/usr/bin/env python3
"""Pack a ReadState-only Hallow radio diagnostic from qualified artifacts."""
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


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--work', type=Path, required=True)
    parser.add_argument('--out', type=Path, required=True)
    parser.add_argument('--kernel-handoff', type=Path, required=True)
    parser.add_argument('--radio-adoption', type=Path, required=True)
    args = parser.parse_args()
    work, out = args.work.resolve(), args.out.resolve()
    if not work.is_relative_to(ROOT / 'target') or work.exists():
        parser.error('--work must be a NEW directory under this checkout target/')
    if out.exists() or 'results' not in out.parts or 'target' in out.parts:
        parser.error('--out must be a NEW persistent results directory')
    kernel = json.loads(args.kernel_handoff.read_text())
    radio = json.loads(args.radio_adoption.read_text())
    if not kernel.get('passed') or not radio.get('all_qualified_sources_match'):
        parser.error('inputs lack successful qualification/adoption')
    changed = [p for p, digest in kernel['sources_before'].items() if sha(ROOT / p) != digest]
    if changed:
        parser.error('kernel source changed: ' + ', '.join(changed))
    base = ROOT / 'dross/target/apple-m2-desktop'
    baseline = json.loads((base / 'manifest.json').read_text())
    modules = {}
    for name in ['unixd', 'unix-netd', 'apple-usbd', 'rootfs.tar']:
        path = base / 'modules' / name
        if sha(path) != baseline['modules'][name]['sha256']:
            parser.error('base artifact changed: ' + name)
        modules[name] = path
    for name, item in {'init': kernel['artifacts']['init'], **radio['modules']}.items():
        path = Path(item['path']).resolve()
        if not path.is_relative_to(ROOT / 'target') or sha(path) != item['sha256']:
            parser.error('adopted module changed: ' + name)
        modules[name] = path
    image = Path(kernel['artifacts']['kernel.Image']['path'])
    if sha(image) != kernel['artifacts']['kernel.Image']['sha256']:
        parser.error('kernel image changed')
    conf = '''channel ethernet
channel netready
channel smcready
channel radio
channel smcgpio
channel epoch
netservice netservice
native apple-usbd @resource/apple-usb-1-mmio=resource/mmio @resource/apple-usb-1-irq=resource/irq @resource/apple-usb-1-dma=resource/dma @ethernet=ethernet %base=$apple-usb-1-base %irq=$apple-usb-1-irq %device=$apple-usb-1-dma %granule=$apple-usb-1-granule %width=$display-width %height=$display-height
native unix-netd @ethernet=ethernet @netservice=service @netready=ready %ip=192.168.0.206 %prefix=24 %gateway=192.168.0.1 %dns-server=192.168.0.1
require netready 30000 7265616479
check /usr/sbin/dropbearconvert 0 openssh dropbear /etc/test-hostkey /tmp/m2-hostkey
start /usr/sbin/dropbear -F -s -p 192.168.0.206:22 -r /tmp/m2-hostkey
check /usr/bin/kmsg 0 /tmp/boot.log
native apple-smc @resource/apple-smc-mailbox=mailbox %mailbox-base=$apple-smc-mailbox-base %mailbox-size=$apple-smc-mailbox-size @resource/apple-smc-sram=sram %sram-base=$apple-smc-sram-base %sram-size=$apple-smc-sram-size @smcgpio=gpio @radio=radio @smcready=ready %chip=$apple-smc-chip %board=$apple-smc-board %radio-profile=$apple-smc-radio-profile
require smcready 5000 7265616479
native-check smc-radio-statecheck 0 @radio=radio
# Retain the SMC owner and init until the already-armed hardware watchdog resets.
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
        'source_head': subprocess.check_output(['git', 'rev-parse', 'HEAD'], cwd=ROOT, text=True).strip(),
        'kernel_handoff_sha256': sha(args.kernel_handoff),
        'radio_adoption_sha256': sha(args.radio_adoption),
        'prepare_source_sha256': sha(Path(__file__)),
        'base_manifest_sha256': sha(base / 'manifest.json'),
        'init_conf': conf,
        'modules': {n: {'path': str(p), 'sha256': sha(p), 'bytes': p.stat().st_size} for n, p in modules.items()},
        'files': {n: {'sha256': sha(work / n), 'bytes': (work / n).stat().st_size} for n in ['kernel.Image', 'desktop.bundle']},
        'scope': 'one private ReadState; no EnsureOn, AP166/pin owner, PCIe sequencer, RF, MSI, DMA, filesystem/block endpoint or persistent write',
        'watchdog_runtime_seconds': 0,
        'epoch_retained': True,
    }
    out.mkdir(parents=True)
    (out / 'pack.json').write_text(json.dumps(record, indent=2) + '\n')
    print(work)


if __name__ == '__main__':
    main()
