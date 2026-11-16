#!/usr/bin/env python3
"""Five's desktop from the one desktop graph (desktop/tools/desktop_graph.py): user/init with the platform's driver and
service lines from desktop/oscar/platforms/PLATFORM.toml, and the catalog's apps for `five`. --platform five-vm is the
same graph on QEMU virt (rv64/run-graph.py runs it); five is the Unmatched's.

MESA names the RISC-V Mesa install (desktop/gpu/build-mesa-rv64.sh) and QUAKE_DATA the folder holding pak0.pak. Writes
OUT: kernel.Image, desktop.bundle, data.img (the data disk's first contents, kept if it exists) and manifest.json."""
import argparse
import hashlib
import io
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import tarfile

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / 'rv64'))
from pack import pack
sys.path.insert(0, str(ROOT / 'desktop/tools'))
import app_catalog
import desktop_graph
from local_inputs import refuse_external
import browser_input

TARGET = 'riscv64gc-unknown-none-elf'
NATIVE = ROOT / 'target' / TARGET / 'release'
DESKTOP = ROOT / 'desktop/target' / TARGET / 'release'
UNIX = ROOT / 'unix/target/riscv64'
STAGE = UNIX / 'esp/modules'
# The drivers and services each platform's lines start, built here: (cargo package, features, binary).
SERVICES = {'five-vm': [('init', '', 'init'), ('pcid', 'native', 'pcid'), ('vm-display', '', 'vm-display'), ('nvmed', 'native', 'nvmed'), ('usbd', '', 'usbd'),
                        ('fsd', '', 'fsd'), ('dross-serviced', '', 'serviced')],
            'five': [('init', '', 'init'), ('pcid', 'native', 'pcid'), ('nvmed', 'native', 'nvmed'), ('usbd', '', 'usbd'),
                     ('rv-net', 'native', 'rv-net'), ('audiod', 'native', 'audiod'), ('fsd', '', 'fsd'),
                     ('dross-serviced', '', 'serviced')]}
# The graph's features each platform's image has: five's Cedar is the platform's [gpu].
FEATURES = {'five-vm': set(), 'five': {'gpu'}}
# Check programs a batch image may start as its session's first app (--start-app): its apps.conf line.
CHECK_APPS = {'audio-check': 'audio-check audio-check native 320x132 audio Audio check'}
DESKTOP_PROGRAMS = [('oscar-desktop-native', 'native', 'oscar-session'), ('oscar-desktop-native', 'native', 'oscar-windowd'),
                    ('oscar-launcher', 'native', 'oscar-launcher'), ('oscar-settingsd', 'native', 'oscar-settingsd')]


def run(command, **kwargs):
    subprocess.run(command, cwd=ROOT, check=True, **kwargs)


def cargo(package, features, binary, desktop=False):
    command = ['cargo', 'build', '--locked', '--release', '--target', TARGET, '--config', 'profile.release.debug=0',
               '-p', package, '--bin', binary]
    if desktop:
        command[2:2] = ['--manifest-path', 'desktop/Cargo.toml']
    if features:
        command += ['--features', features]
    run(command, env=dict(os.environ, **app_catalog.native_environment('riscv64')))
    return (DESKTOP if desktop else NATIVE) / binary


def add(archive, name, data, mode=0o644):
    entry = tarfile.TarInfo(name)
    entry.size, entry.mode = len(data), mode
    archive.addfile(entry, io.BytesIO(data))


def link(archive, name, target):
    entry = tarfile.TarInfo(name)
    entry.type, entry.linkname, entry.mode = tarfile.SYMTYPE, target, 0o777
    archive.addfile(entry)


def gpud(out):
    """gpud, a Rust program on the dross toolchain's std, and libgpud_drm.so, through which Mesa reaches it."""
    run([sys.executable, 'toolchain/build.py', '--arch', 'riscv64', '../driver/gpud/Cargo.toml', '--bin', 'gpud'])
    run([sys.executable, 'rv64/module.py', 'toolchain/target/build/riscv64-unknown-dross/release/gpud', str(out / 'gpud')])
    client = out / 'gpud-client'
    run(['sh', '../driver/client/build.sh', str(client)], env=dict(os.environ, CC='zig cc -target riscv64-linux-musl'),
        stdout=subprocess.DEVNULL)
    return out / 'gpud', client / 'libgpud_drm.so'


class Keyless:
    """An archive that takes no private key: the unix build's test identities stay out, as the board's network boot
    refuses them (rv64/netboot.py check_public). root/.ssh/authorized_keys, a public key, stays."""
    def __init__(self, archive):
        self.archive = archive
    def addfile(self, member, data=None):
        name = member.name.removeprefix('./')
        if name.startswith('etc/test-') and not name.endswith('.pub'):
            return
        self.archive.addfile(member, data)
    def add(self, *args, **kwargs):
        self.archive.add(*args, **kwargs)


def root(out, platform, mesa, quake, extra=()):
    """The Linux root: the desktop's own (desktop_graph.linux_root), what this machine is, Mesa, the fonts and the
    resource pack, and the player's Quake data."""
    path = out / 'rootfs.tar'
    with tarfile.open(path, 'w', format=tarfile.PAX_FORMAT) as archive:
        desktop_graph.linux_root(Keyless(archive), 'five', 'riscv64', out)
        # The host key Dropbear makes on the first connection, kept on the data disk (`ssh-hostkey = device:...`).
        kind, folder = desktop_graph.ssh_hostkey(platform)
        if kind == 'device':
            link(archive, 'etc/dropbear', folder)
        add(archive, 'etc/dross-platform', desktop_graph.record(platform))
        add(archive, 'etc/tailscale.sh', (ROOT / 'desktop/oscar/tailscale.sh').read_bytes(), 0o755)
        link(archive, 'var/lib/tailscale', desktop_graph.tailscale_state(platform))
        add(archive, desktop_graph.FONTS_PACK, desktop_graph.fonts_pack())
        add(archive, desktop_graph.RESOURCES_PACK, desktop_graph.resources_pack())
        archive.add(mesa / 'usr/lib', arcname='usr/lib')
        for source, place in extra:
            archive.add(source, arcname=place)
        archive.add(quake / 'pak0.pak', arcname='root/quake/id1/pak0.pak')
    return path


def artifact(path):
    with Path(path).open('rb') as source:
        return {'bytes': Path(path).stat().st_size, 'sha256': hashlib.file_digest(source, 'sha256').hexdigest()}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--platform', choices=sorted(SERVICES), required=True)
    parser.add_argument('--out', type=Path, required=True)
    parser.add_argument('--source-sha', required=True)
    parser.add_argument('--check', type=Path, help='a batch image: this shell script runs once the session is up, '
                        'as /etc/batch-check.sh (rv64/checks/)')
    parser.add_argument('--start-app', choices=sorted(CHECK_APPS), help='a batch image: this check program (an app, '
                        'with the launcher\'s grants for its reach) starts with the session')
    browser_input.add_arguments(parser, 'riscv64')
    parser.add_argument('--unix-ready', action='store_true', help='use this tree\'s completed unix/build.py --arch riscv64')
    args = parser.parse_args()
    if not re.fullmatch(r'[0-9a-f]{40}', args.source_sha):
        parser.error('--source-sha must be a full lowercase Git SHA')
    if not os.environ.get('MESA') or not os.environ.get('QUAKE_DATA'):
        parser.error('set MESA to the RISC-V Mesa install and QUAKE_DATA to the folder containing pak0.pak')
    browser_input.resolve(parser, args, 'riscv64')
    for what, path in [('MESA', os.environ['MESA']), ('QUAKE_DATA', os.environ['QUAKE_DATA']), ('--browser', args.browser)]:
        refuse_external(path, what)
    mesa, quake = Path(os.environ['MESA']).resolve(), Path(os.environ['QUAKE_DATA']).resolve()
    out = args.out.resolve()
    out.mkdir(parents=True, exist_ok=True)
    print(f'SOURCE_SHA={args.source_sha}', flush=True)
    if not args.unix_ready:
        run([sys.executable, 'unix/build.py', '--arch', 'riscv64'])
    run(['sh', 'rv64/build.sh', 'rv-plain'])
    run(['sh', 'desktop/fonts/fetch.sh'])
    # init from this tree, as every other line's program: unix/build.py's is its own Unix image's.
    modules = {'unixd': STAGE / 'unixd', 'unix-netd': STAGE / 'unix-netd'}
    for package, features, binary in SERVICES[args.platform]:
        modules[binary] = cargo(package, features, binary)
    extra = []
    if 'gpu' in FEATURES[args.platform]:
        modules['gpud'], library = gpud(out)
        extra.append((library, 'usr/lib/libgpud_drm.so'))
    for package, features, binary in DESKTOP_PROGRAMS:
        modules[binary] = cargo(package, features, binary, desktop=True)
    loader = out / 'ld-musl-riscv64.so.1'
    with tarfile.open(STAGE / 'rootfs.tar') as archive:
        loader.write_bytes(archive.extractfile('lib/ld-musl-riscv64.so.1').read())
    apps = app_catalog.build('five', dict(MESA=str(mesa), MUSL=str(loader), DROSS_MUSL_LIBC=str(loader)),
                             {'oscar-browser-window': args.browser})
    shipped = app_catalog.platform('five')
    modules.update(apps)
    modules.update(shipped.grant_files)
    conf = desktop_graph.init_conf(args.platform, source_sha=args.source_sha, catalog='five', packs=True,
                                   features=FEATURES[args.platform], launcher_extra=browser_input.launcher_words(),
                                   **({'start': args.start_app} if args.start_app else {}))
    if args.check:
        # Before the session's end lines: a test image's check, never a normal one's.
        lines = conf.splitlines()
        at = next(i for i, line in enumerate(lines) if line.startswith('sleep '))
        lines.insert(at, 'start /bin/busybox sh /etc/batch-check.sh')
        conf = '\n'.join(lines) + '\n'
        extra.append((args.check.resolve(), 'etc/batch-check.sh'))
    (out / 'init.conf').write_text(conf)
    (out / 'apps.conf').write_bytes(app_catalog.apps_conf('five') + (f'{CHECK_APPS[args.start_app]}\n'.encode() if args.start_app else b''))
    modules.update({'init.conf': out / 'init.conf', 'apps.conf': out / 'apps.conf', 'rootfs.tar': root(out, args.platform, mesa, quake, extra)})
    packed = desktop_graph.launcher_packs(args.platform, modules, catalog='five')
    if args.start_app:
        # Into the launcher's programs pack with the catalog's, where it looks for every app.
        programs = desktop_graph.unpack(packed[desktop_graph.PROGRAMS_PACK])
        programs[args.start_app] = desktop_graph.packed_program(cargo('service-check', '', args.start_app).read_bytes())
        packed[desktop_graph.PROGRAMS_PACK] = desktop_graph.pack(dict(sorted(programs.items())))
    (out / desktop_graph.PROGRAMS_PACK).write_bytes(packed[desktop_graph.PROGRAMS_PACK])
    packed[desktop_graph.PROGRAMS_PACK] = out / desktop_graph.PROGRAMS_PACK
    # The board's loader gives the kernel fresh entropy in the device tree, and refuses a bundle with a seed of its own;
    # QEMU's virt gives none, so its bundle carries one.
    pack(out / 'desktop.bundle', list(packed.items()), include_entropy=args.platform == 'five-vm')
    (out / 'kernel.Image').write_bytes((ROOT / 'target/dross-rv64-plain.Image').read_bytes())
    disk = out / 'data.img'
    # The board's data disk is its 600p, prepared once (rv64/make-desktop-fs.py); only the VM's is an image.
    if args.platform == 'five-vm' and not disk.exists():
        tree = out / 'initial-data'
        (tree / 'home').mkdir(parents=True, exist_ok=True)
        app_catalog.install_data('five', tree / 'home', {'quake-data': quake})
        run([sys.executable, 'linux/mkroot.py', str(disk), '1024', str(tree)])
    manifest = {'source_sha': args.source_sha, 'platform': args.platform, 'catalog': 'five', 'architecture': 'riscv64',
                'modules': {name: artifact(path) for name, path in sorted(packed.items())},
                'files': {name: artifact(out / name) for name in ['kernel.Image', 'desktop.bundle', 'init.conf']},
                'data_initial': artifact(disk) if disk.exists() else None}
    (out / 'manifest.json').write_text(json.dumps(manifest, indent=2) + '\n')
    print(out, flush=True)


if __name__ == '__main__':
    main()
