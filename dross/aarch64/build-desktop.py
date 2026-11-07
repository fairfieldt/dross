#!/usr/bin/env python3
"""Build an interactive software desktop for QEMU virt; preserve an existing data disk."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / 'rv64'))
from pack import pack


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--out', type=Path, required=True)
    parser.add_argument('--source-sha', required=True)
    parser.add_argument('--unix-ready', action='store_true', help='use this tree\'s completed Unix build')
    args = parser.parse_args()
    out = args.out.resolve()
    out.mkdir(parents=True, exist_ok=True)
    print(f'SOURCE_SHA={args.source_sha}', flush=True)
    def run(command, **kwargs):
        subprocess.run(command, cwd=ROOT, check=True, **kwargs)
    if not args.unix_ready:
        run([sys.executable, 'unix/build.py', '--arch', 'aarch64'])
    run(['sh', 'aarch64/build.sh', 'virtio'])
    for package, feature in [('oscar-launcher', 'native'), ('oscar-notepad', 'app'),
                             ('oscar-scrawl', 'app'), ('oscar-six', 'app'), ('oscar-ui-native', 'native')]:
        run(['cargo', 'build', '--locked', '--manifest-path', 'desktop/Cargo.toml', '--release',
             '--target', 'aarch64-unknown-none', '-p', package, '--features', feature, '--bins'])
    environment = dict(os.environ, CARGO_TARGET_AARCH64_UNKNOWN_LINUX_MUSL_LINKER='rust-lld',
                       CARGO_TARGET_AARCH64_UNKNOWN_LINUX_MUSL_RUSTFLAGS='-C link-self-contained=yes -C target-feature=+crt-static')
    for package in ['oscar-term', 'six-run']:
        run(['cargo', 'build', '--locked', '--manifest-path', 'desktop/Cargo.toml', '--release',
             '--target', 'aarch64-unknown-linux-musl', '-p', package, '--features', 'app', '--bins'], env=environment)
    run(['sh', 'desktop/fonts/fetch.sh'])
    native = ROOT / 'target/aarch64-unknown-none/release'
    desktop = ROOT / 'desktop/target/aarch64-unknown-none/release'
    unix = ROOT / 'unix/target/aarch64/esp/modules'
    musl = ROOT / 'desktop/target/aarch64-unknown-linux-musl/release'
    fonts = (sorted((ROOT / 'desktop/fonts').glob('*.ttf')) + sorted((ROOT / 'desktop/fonts').glob('*.otf'))
             + sorted((ROOT / 'desktop/fonts/cjk').glob('*.otf')))
    font_args = ' '.join(f'@module/{p.name}=file/{p.name}' for p in fonts)
    app_names = ['oscar-term', 'oscar-notepad', 'oscar-scrawl', 'oscar-six', 'oscar-controls', 'six-run']
    grants = ' '.join(f'@module/{n}=module/{n}' for n in app_names)
    conf = f'''channel disk
channel root
channel seat
channel launch
channel files 3
channel ethernet
channel netready
mount root /disk
netservice netservice
native virtiod @resource/virtio=resource/virtio @resource/virtio-irq=resource/virtio-irq @resource/dma-physical=resource/dma @disk=disk @ethernet=ethernet @seat=seat @display=display %base=$virtio-base %count=$virtio-count %irq=$virtio-irq %display-phys=$display-phys %width=$display-width %height=$display-height %stride=$display-stride
native fsd @disk=block @root=service @files=files %writable=1 %files-root=/home %epoch=$boot-epoch
native unix-netd @ethernet=ethernet @netservice=service @netready=ready
native oscar-session @module/oscar-windowd=module/oscar-windowd @display=display @seat=input @launch=launcher %app=none %width=$display-width %height=$display-height %stride=$display-stride %format=$display-format
native oscar-launcher @launch=windowd {grants} @files=grant/oscar-notepad/files @files=grant/oscar-scrawl/files @files=grant/oscar-six/source {font_args} @module/en-words.txt=file/en-words.txt %start=terminal
check /bin/busybox 0 echo DROSS_SOURCE_SHA={args.source_sha}
check /bin/busybox 0 uname -m
sleep 604800000
reboot
'''
    (out / 'init.conf').write_text(conf)
    modules = [(n, native / n) for n in ['init', 'unixd', 'virtiod', 'fsd']]
    modules += [(n, desktop / n) for n in ['oscar-session', 'oscar-windowd', 'oscar-launcher',
                                          'oscar-notepad', 'oscar-scrawl', 'oscar-six', 'oscar-controls']]
    modules += [(n, musl / n) for n in ['oscar-term', 'six-run']]
    modules += [('unix-netd', unix / 'unix-netd')]
    modules += [('rootfs.tar', unix / 'rootfs.tar'), ('init.conf', out / 'init.conf'),
                ('en-words.txt', ROOT / 'desktop/scrawl/data/en-words.txt')]
    modules += [(p.name, p) for p in fonts]
    pack(out / 'desktop.bundle', modules)
    shutil.copyfile(ROOT / 'target/dross-aarch64.Image', out / 'kernel.Image')
    disk = out / 'data.img'
    if not disk.exists():
        tree = out / 'initial-data'
        (tree / 'home').mkdir(parents=True, exist_ok=True)
        (tree / 'home/README.txt').write_text('Files saved here stay on this virtual disk across VM restarts.\n')
        run([sys.executable, 'linux/mkroot.py', str(disk), '1024', str(tree)])
    manifest = {'source_sha': args.source_sha, 'architecture': 'aarch64', 'display': 'software virtio-gpu',
                'files': {p.name: {'sha256': hashlib.file_digest(p.open('rb'), 'sha256').hexdigest(),
                                   'bytes': p.stat().st_size}
                          for p in [out / 'kernel.Image', out / 'desktop.bundle']}}
    (out / 'manifest.json').write_text(json.dumps(manifest, indent=2) + '\n')
    print(out, flush=True)


if __name__ == '__main__':
    main()
