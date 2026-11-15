#!/usr/bin/env python3
"""The Unmatched's whole desktop as one bundle: the OpenGL compositor, gpud and Mesa r600, the shell in a terminal with CPython, and the
launcher with the catalog's apps for `five` (desktop/oscar/catalog.toml). Needs `python3 unix/build.py --arch riscv64` and
`python3 linux/python/fetch-alpine.py --arch riscv64` first. MESA names `desktop/gpu/build-mesa-rv64.sh`'s install root,
with its headers, and QUAKE_DATA the directory holding the player's `pak0.pak`. With WEBB3_KEY, a file holding webb3's device key for this
machine, the client signs in by itself; without it, it asks for a server in Settings. Writes target/rv64-gl/desktop-bundle, which holds that data and any key,
and with --test what `desktop/quakegl/test-qemu.py` boots, target/rv64-gl/desktop-test-bundle and desktop-board-test-bundle: the same, with a
seat on the serial console."""
import argparse, hashlib, json, os, subprocess, sys, tarfile, tempfile
from pathlib import Path

import cohort
from pack import pack

ROOT = cohort.ROOT
OUTPUT = ROOT / 'target/rv64-gl'


sys.path.insert(0, str(ROOT / 'desktop/tools'))
import app_catalog
from local_inputs import refuse_external


def root(data):
    """Later sources give way to earlier ones. CPython without bytecode, to fit the RAM root's node limit, as cohort.python_root, and
    without its own tests, whose certificates include private keys."""
    path = OUTPUT / 'desktop-root.tar'
    seen = set()
    def keep(name):
        name = name.removeprefix('./').rstrip('/')
        if name in seen:
            return False
        seen.add(name)
        return True
    with tarfile.open(path, 'w', format=tarfile.PAX_FORMAT) as tar:
        # The catalog's command-line tools (curl, iperf3, ping...), first, so they win over the staged root's.
        files, links = app_catalog.tool_root('five')
        for name in [*files, *links]:
            keep(name)
        app_catalog.add_tools(tar, 'five', (files, links))
        # Mesa, what reaches gpud, and the player's data.
        for local, inside in [(OUTPUT / 'root/usr/lib', 'usr/lib'), (Path(data), 'root/quake/id1')]:
            for file in [Path(local), *sorted(Path(local).rglob('*'))]:
                name = str(Path(inside) / file.relative_to(local))
                if keep(name):
                    tar.add(file, arcname=name, recursive=False)
        for source in [cohort.PYTHON / 'alpine-python.tar', cohort.desktop_root()]:
            with tarfile.open(source) as members:
                for member in members:
                    parts = member.name.removeprefix('./').split('/')
                    if '__pycache__' in parts or member.name.endswith('.pyc') or parts[:2] == ['usr', 'lib'] and 'test' in parts[3:4]:
                        continue
                    if keep(member.name):
                        tar.addfile(member, members.extractfile(member) if member.isfile() else None)
    return path


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--test', action='store_true')
    parser.add_argument('--nvme-root', action='store_true', help='load the Linux root from the UUID-checked NVMe filesystem')
    parser.add_argument('--six-tools', type=Path, help='audited RV64 tools directory from rv64/fetch_tools.py; RAM binaries and owned NVMe home sources')
    args = parser.parse_args()
    if args.six_tools and args.nvme_root:
        parser.error('--six-tools uses the RAM root beside the existing NVMe home')
    mesa, data = os.environ['MESA'], os.environ['QUAKE_DATA']
    for what, path in [('MESA', mesa), ('QUAKE_DATA', data), ('--six-tools', args.six_tools)]:
        refuse_external(path, what)
    # build-gl.sh takes the loader from its ROOTFS, and the staged root has one.
    environment = dict(os.environ, MESA=mesa, ROOTFS=str(cohort.STAGE / 'rootfs.tar'))
    subprocess.run(['sh', 'rv64/build-gl.sh'], cwd=ROOT, check=True, env=environment)
    cohort.build_desktop()
    # Every app in the catalog for this platform (desktop/oscar/catalog.toml). The wgpu frontend uses the existing
    # GLES/r600 runtime on the board.
    apps = app_catalog.build('five', dict(MUSL=str(OUTPUT / 'root/lib/ld-musl-riscv64.so.1'),
                                          DROSS_MUSL_LIBC=str(OUTPUT / 'root/lib/ld-musl-riscv64.so.1')))
    modules, _ = cohort.desktop()
    modules = dict(modules, unixd=OUTPUT / 'unixd.elf', gpud=OUTPUT / 'gpud.elf')
    root_archive = root(data)
    if args.nvme_root:
        modules.pop('rootfs.tar', None)
        marker = OUTPUT / 'nvme-root'
        marker.write_text('Require the UUID-checked NVMe root; no RAM archive.\n')
        modules['nvme-root'] = marker
    else:
        modules['rootfs.tar'] = root_archive
    modules['oscar-windowd-gl'] = OUTPUT / 'oscar-windowd-gl'
    import quake_assets
    modules['quake-assets'] = quake_assets.build(data, OUTPUT / 'quake-assets.ext4')
    modules.update(apps)
    # Keep the full RAM tools profile within the loader bound. Static program
    # loading uses program headers; module.compact verifies all loaded bytes.
    import module
    terminal = OUTPUT / 'oscar-term.elf'
    terminal.write_bytes(module.compact(modules['oscar-term'].read_bytes()))
    modules['oscar-term'] = terminal
    # What each app is granted, which rv-desktop gives the launcher from `launcher-grants`.
    shipped = app_catalog.platform('five')
    modules.update(shipped.grant_files)
    grants = OUTPUT / 'launcher-grants'
    grants.write_bytes(shipped.launcher_conf())
    modules['launcher-grants'] = grants
    if os.environ.get('WEBB3_KEY'):
        modules['webb3-key'] = Path(os.environ['WEBB3_KEY'])
    catalog = OUTPUT / 'apps.conf'
    catalog.write_bytes(app_catalog.apps_conf('five'))
    modules['apps.conf'] = catalog
    record = app_catalog.record('five', {n: Path(p).read_bytes() for n, p in apps.items()}, os.getenv('DROSS_SOURCE_SHA'),
                                app_catalog.protocol_version())
    (OUTPUT / 'apps-manifest.json').write_text(json.dumps(record, indent=2) + '\n')
    if args.six_tools:
        import ram_tools
        # Each build retains an independent, fully audited composed root.
        profile = Path(tempfile.mkdtemp(prefix='six-tools-', dir=OUTPUT)) / 'profile'
        modules = ram_tools.apply_profile(modules, args.six_tools.resolve(), profile)
    quake_assets.audit(modules, modules.get('rootfs.tar', root_archive), OUTPUT / 'quake-native-manifest.json')
    pack(OUTPUT / 'desktop-bundle', list(modules.items()), include_entropy=False)
    if (OUTPUT / 'desktop-bundle').stat().st_size > 1024 ** 3:
        raise ValueError('desktop bundle exceeds the 1 GiB run-unmatched loader limit')
    def artifact(path):
        with path.open('rb') as source:
            return {'bytes': path.stat().st_size, 'sha256': hashlib.file_digest(source, 'sha256').hexdigest()}
    runtime = {'source': os.getenv('DROSS_SOURCE_SHA'), 'bundle': artifact(OUTPUT / 'desktop-bundle'),
               'modules': {name: artifact(path) for name, path in sorted(modules.items())},
               'entropy': 'fresh loader FDT; bundle is seedless'}
    kernel = ROOT / 'target/dross-rv64-plain.Image'
    runtime['kernel'] = artifact(kernel) if kernel.exists() else None
    (OUTPUT / 'runtime-manifest.json').write_text(json.dumps(runtime, indent=2) + '\n')
    if args.test:
        marker = OUTPUT / 'seat-test'
        marker.write_text('The serial console is a seat.\n')
        pack(OUTPUT / 'desktop-board-test-bundle', [*modules.items(), ('seat-test', marker)], include_entropy=False)
        # QEMU gives the kernel no entropy of its own.
        pack(OUTPUT / 'desktop-test-bundle', [*modules.items(), ('seat-test', marker)])
    print((OUTPUT / 'desktop-bundle').stat().st_size, 'bytes')


if __name__ == '__main__':
    main()
