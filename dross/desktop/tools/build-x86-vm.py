#!/usr/bin/env python3
"""The x86 QEMU desktop (`cargo xtask image x86-vm`): the one desktop graph on desktop/oscar/platforms/x86-vm.toml's
devices, with the catalog's apps for `x86-vm`. Writes OUT/DROSS.EFI (the loader with the kernel and modules),
OUT/data.img (the NVMe drive's first contents), OUT/init.conf and OUT/manifest.json. Run it with
desktop/tools/run-x86-vm.py on an x86_64 host with KVM. Software only: QEMU gives programs no GPU.

--camera-fake, for tests only, adds x86-vm.toml's [features.camera-fake]: camera-fake's test pattern as the camera
(desktop/photobooth/test-vm.py). No target passes it."""
import argparse
import hashlib
import io
import importlib.util
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tarfile

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / 'desktop/tools'))
sys.path.insert(0, str(ROOT / 'deck'))
import app_catalog
import browser_input
import desktop_graph
from build import package

PLATFORM = 'x86-vm'
# Regenerable intermediates; the image goes to --out.
WORK = ROOT / 'target/x86-vm'
UNIX = ROOT / 'unix/target'
NATIVE = ROOT / 'target/x86_64-unknown-none/release'
# Programs init starts from the graph, and pcid, which init starts itself as the PCI root.
DRIVERS = ['init', 'pcid', 'usbd', 'fsd', 'nvmed', 'audiod', 'powerd']
# The desktop's own programs: (cargo package, program).
DESKTOP_PROGRAMS = [('oscar-desktop-native', 'oscar-session'), ('oscar-desktop-native', 'oscar-windowd'),
                    ('oscar-launcher', 'oscar-launcher')]


def run(command, **kwargs):
    subprocess.run([str(word) for word in command], cwd=ROOT, check=True, **kwargs)


def root_archive(path, tailnet):
    """The Linux root: the Unix build's (BusyBox, Dropbear, musl, the test host key), the catalog's tools, Tailscale,
    and what the one desktop graph's root holds on every platform."""
    tools = app_catalog.tool_root(PLATFORM)
    replaced = set(tools[0]) | set(tools[1]) | {'usr/bin/initctl'}
    with tarfile.open(path, 'w', format=tarfile.PAX_FORMAT) as archive:
        def data(name, content, mode=0o644):
            entry = tarfile.TarInfo(name)
            entry.size, entry.mode = len(content), mode
            archive.addfile(entry, io.BytesIO(content))

        def link(name, target):
            entry = tarfile.TarInfo(name)
            entry.type, entry.linkname, entry.mode = tarfile.SYMTYPE, target, 0o777
            archive.addfile(entry)
        with tarfile.open(UNIX / 'esp/modules/rootfs.tar') as base:
            for member in base:
                if member.name.removeprefix('./') not in replaced:
                    archive.addfile(member, base.extractfile(member) if member.isfile() else None)
        app_catalog.add_tools(archive, PLATFORM, tools)
        for program, binary in tailnet.items():
            archive.add(binary, arcname='usr/bin/' + program)
        data('etc/tailscale.sh', (ROOT / 'desktop/oscar/tailscale.sh').read_bytes().replace(b'/oscar/bin/', b'/usr/bin/'), 0o755)
        # tools/ship.py's side of the machine: the programs folder on the data disk at /oscar, and what this is.
        link('oscar', '/disk' + desktop_graph.PROGRAMS_ROOT)
        link('var/lib/tailscale', desktop_graph.tailscale_state(PLATFORM))
        data('etc/dross-platform', desktop_graph.record(PLATFORM))
        for source, name in [('open.sh', 'usr/bin/open'), ('booted-ok.sh', 'etc/booted-ok.sh'),
                             ('close.sh', 'usr/bin/close')]:
            data(name, (ROOT / 'desktop/oscar' / source).read_bytes(), 0o755)
        for name, binary in desktop_graph.unix_tools('x86_64', WORK).items():
            data(name, binary.read_bytes(), 0o755)
        for name in ['freedoom1.wad', 'COPYING.txt', 'CREDITS.txt', 'CREDITS-MUSIC.txt']:
            archive.add(ROOT / 'desktop/target/freedoom' / name,
                        arcname=name if name.endswith('.wad') else 'usr/share/licenses/freedoom/' + name)
        data(desktop_graph.FONTS_PACK, desktop_graph.fonts_pack())
        data(desktop_graph.RESOURCES_PACK, desktop_graph.resources_pack())
        for name in ['libc.so', 'libc.musl-x86_64.so.1']:
            link('lib/' + name, '/lib/ld-musl-x86_64.so.1')


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--out', type=Path, required=True)
    parser.add_argument('--source-sha', required=True)
    browser_input.add_arguments(parser, 'x86_64')
    parser.add_argument('--camera-fake', action='store_true',
                        help="tests only: camera-fake's test pattern as the camera (x86-vm.toml [features.camera-fake])")
    args = parser.parse_args()
    browser_input.resolve(parser, args, 'x86_64')
    if not re.fullmatch(r'[0-9a-f]{40}', args.source_sha):
        parser.error('--source-sha must be a full lowercase Git SHA')
    out = args.out.resolve()
    out.mkdir(parents=True, exist_ok=True)
    WORK.mkdir(parents=True, exist_ok=True)
    # BusyBox, Dropbear, the kernel, unixd, serviced, unix-netd and unix-nic, staged in unix/target/esp.
    run([sys.executable, 'unix/build.py'])
    release = ['--release', '--target', 'x86_64-unknown-none']
    run(['cargo', 'build', '--locked', '-p', 'init', '-p', 'pcid', '-p', 'usbd', '-p', 'fsd', '-p', 'powerd', *release])
    for driver in ['nvmed', 'audiod']:
        run(['cargo', 'build', '--locked', '-p', driver, '--features', 'native', '--bin', driver, *release])
    tests = ['camera-fake'] if args.camera_fake else []
    if args.camera_fake:
        run(['cargo', 'build', '--locked', '-p', 'oscar-camera', '--features', 'native', '--bin', 'camera-fake', *release])
    run(['sh', 'desktop/fonts/fetch.sh'])
    loader = WORK / 'ld-musl-x86_64.so.1'
    with tarfile.open(UNIX / 'esp/modules/rootfs.tar') as base:
        loader.write_bytes(base.extractfile('lib/ld-musl-x86_64.so.1').read())
    # The desktop's own programs and the catalog's native ones, linked against one shared toolkit
    # (desktop/tools/toolkit.py), a module of its own; apps holds all of them, and oscar-toolkit.
    apps = app_catalog.build(PLATFORM, dict(DROSS_MUSL_LIBC=str(loader), MUSL=str(loader)),
                             {'oscar-browser-window': args.browser}, toolkit=WORK / 'toolkit',
                             desktop={name: ['-p', crate, '--features', 'native', '--bin', name]
                                      for crate, name in DESKTOP_PROGRAMS})
    shipped = app_catalog.platform(PLATFORM)
    spec = importlib.util.spec_from_file_location('tailnet_fetch', ROOT / 'linux/tailnet/fetch.py')
    tailnet_fetch = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(tailnet_fetch)
    tailnet = tailnet_fetch.fetch('x86_64', WORK / 'tailnet')

    # The one desktop graph, with this platform's devices.
    features = {'browser', *(['camera-fake'] if args.camera_fake else [])}
    conf = desktop_graph.init_conf(PLATFORM, source_sha=args.source_sha, packs=True, features=features,
                                   launcher_extra=browser_input.launcher_words(), toolkit=True)
    (out / 'init.conf').write_text(conf)
    rootfs = WORK / 'rootfs.tar'
    root_archive(rootfs, tailnet)
    files = {'dross.elf': (UNIX / 'esp/dross.elf').read_bytes()}
    files.update({name: (NATIVE / name).read_bytes() for name in DRIVERS + tests})
    files.update({name: (UNIX / 'esp/modules' / name).read_bytes() for name in ['unixd', 'serviced', 'unix-netd', 'unix-nic']})
    files.update({name: Path(binary).read_bytes() for name, binary in sorted(apps.items())})
    files.update({name: Path(source).read_bytes() for name, source in sorted(shipped.grant_files.items())})
    files.update({'rootfs.tar': rootfs.read_bytes(), 'init.conf': conf.encode(), 'apps.conf': app_catalog.apps_conf(PLATFORM)})
    files[desktop_graph.BOOT_DISPLAY] = desktop_graph.boot_display(PLATFORM)
    # The launcher's programs as one pack (desktop_graph.launcher_packs), in place of a module each.
    files = desktop_graph.launcher_packs(PLATFORM, files)
    package(files, WORK / 'cargo', out)
    (out / 'bundle').unlink()

    # The NVMe drive's first contents: each app's data in its folder of the user's files (desktop/APPS.md).
    tree = WORK / 'initial-data'
    shutil.rmtree(tree, ignore_errors=True)
    (tree / 'home').mkdir(parents=True)
    app_catalog.install_data(PLATFORM, tree / 'home', {})
    (tree / 'home/README.txt').write_text('Files saved here stay on this virtual disk across VM restarts.\n')
    disk = out / 'data.img'
    disk.unlink(missing_ok=True)
    # Room for a game's own files (Diablo II's are 1.6 GB). The image is sparse.
    run([sys.executable, 'linux/mkroot.py', disk, '4096', tree])

    def artifact(path):
        with path.open('rb') as source:
            return {'bytes': path.stat().st_size, 'sha256': hashlib.file_digest(source, 'sha256').hexdigest()}
    modules = json.loads((out / 'manifest.json').read_text())
    manifest = {'source_sha': args.source_sha, 'platform': PLATFORM, 'architecture': 'x86_64',
                'display': 'firmware framebuffer', 'modules': modules,
                'apps': app_catalog.record(PLATFORM, {n: Path(p).read_bytes() for n, p in apps.items()}, args.source_sha,
                                           app_catalog.protocol_version()),
                'tailnet': json.loads((WORK / 'tailnet/manifest.json').read_text()),
                # data.img changes as the VM runs: its first contents are recorded, not checked by the runner.
                'data_initial': artifact(disk), 'files': {name: artifact(out / name) for name in ['DROSS.EFI', 'init.conf']}}
    (out / 'manifest.json').write_text(json.dumps(manifest, indent=2) + '\n')
    print(out, flush=True)


if __name__ == '__main__':
    main()
