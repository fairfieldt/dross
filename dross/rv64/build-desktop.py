#!/usr/bin/env python3
"""The Unmatched's whole desktop as one bundle: the OpenGL compositor, gpud and Mesa r600, the shell in a terminal with CPython, and the
launcher with the catalog apps, classic QuakeSpasm and a separate hardware GLES Quake wgpu session. Needs `python3 unix/build.py --arch riscv64` and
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


# The native programs in apps.conf, as desktop/tools/ship.py builds them.
NATIVE = {
    'oscar-scrawl': ('-p', 'oscar-scrawl', '--features', 'app', '--bins'),
    'oscar-notepad': ('-p', 'oscar-notepad', '--features', 'app', '--bins'),
    'oscar-recorder': ('-p', 'oscar-recorder', '--features', 'app', '--bin', 'oscar-recorder'),
    'oscar-lichess': ('-p', 'oscar-lichess', '--no-default-features', '--features', 'app', '--bin', 'oscar-lichess'),
    'oscar-webb3': ('-p', 'oscar-webb3', '--no-default-features', '--features', 'app', '--bin', 'oscar-webb3'),
    'oscar-chat-gui': ('-p', 'oscar-chat', '--no-default-features', '--features', 'gui', '--bins'),
    'oscar-controls': ('-p', 'oscar-ui-native', '--features', 'native', '--bins'),
    'oscar-six': ('-p', 'oscar-six', '--features', 'app', '--bin', 'oscar-six'),
}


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
    # build-gl.sh takes the loader from its ROOTFS, and the staged root has one.
    environment = dict(os.environ, MESA=mesa, ROOTFS=str(cohort.STAGE / 'rootfs.tar'))
    subprocess.run(['sh', 'rv64/build-gl.sh'], cwd=ROOT, check=True, env=environment)
    cohort.build_desktop()
    tools = ROOT / 'desktop/tools'
    native = dict(os.environ, CC_riscv64gc_unknown_none_elf=str(tools / 'cc-native-rv64'), AR_riscv64gc_unknown_none_elf=str(tools / 'ar-native'))
    for arguments in NATIVE.values():
        subprocess.run(['cargo', 'build', '--manifest-path', 'desktop/Cargo.toml', '--release', '--target', 'riscv64gc-unknown-none-elf',
                        '--config', 'profile.release.debug=0', *arguments], cwd=ROOT, check=True, env=native)
    subprocess.run(['python3', 'user/python/build.py', 'riscv64'], cwd=ROOT, check=True)
    # Six's Linux helper, as oscar-term is built in cohort.build_desktop().
    key = 'CARGO_TARGET_RISCV64GC_UNKNOWN_LINUX_MUSL'
    subprocess.run(['cargo', 'build', '--manifest-path', 'desktop/Cargo.toml', '--release', '--target', 'riscv64gc-unknown-linux-musl',
                    '-p', 'six-run', '--features', 'app', '--bin', 'six-run'], cwd=ROOT, check=True,
                   env=dict(os.environ, CARGO_TARGET_DIR=str(ROOT / 'desktop/target/rv64-linux'), **{f'{key}_LINKER': 'rust-lld',
                            f'{key}_RUSTFLAGS': '-C link-self-contained=yes -C target-feature=+crt-static'}))
    subprocess.run(['sh', 'desktop/quakegl/build-musl.sh'], cwd=ROOT, check=True,
                   env=dict(environment, MUSL=str(OUTPUT / 'root/lib/ld-musl-riscv64.so.1')))
    # The wgpu frontend uses the existing GLES/r600 runtime on the board.
    # Keep QuakeSpasm too: it supplies save/load/audio and the software-QEMU path.
    wgpu_env=dict(environment, DROSS_MUSL_LIBC=str(OUTPUT / 'root/lib/ld-musl-riscv64.so.1'))
    subprocess.run(['python3','desktop/quake-wgpu/build-native.py','--arch','riscv64'],cwd=ROOT,check=True,env=wgpu_env)
    subprocess.run(['sh','desktop/quake-wgpu/server/build-musl.sh','riscv64'],cwd=ROOT,check=True,env=wgpu_env)
    modules, _ = cohort.desktop()
    modules = dict(modules, unixd=OUTPUT / 'unixd.elf', gpud=OUTPUT / 'gpud.elf')
    # Keep the full RAM tools profile within the loader bound. Static program
    # loading uses program headers; module.compact verifies all loaded bytes.
    import module
    terminal = OUTPUT / 'oscar-term.elf'
    terminal.write_bytes(module.compact(modules['oscar-term'].read_bytes()))
    modules['oscar-term'] = terminal
    root_archive = root(data)
    if args.nvme_root:
        modules.pop('rootfs.tar', None)
        marker = OUTPUT / 'nvme-root'
        marker.write_text('Require the UUID-checked NVMe root; no RAM archive.\n')
        modules['nvme-root'] = marker
    else:
        modules['rootfs.tar'] = root_archive
    modules['oscar-windowd-gl'] = OUTPUT / 'oscar-windowd-gl'
    modules['oscar-quakegl'] = ROOT / 'desktop/target/quakegl-musl/bin/oscar-quakegl'
    for name in ['oscar-quake-wgpu','oscar-quake-session','oscar-wgpu-service']:
        modules[name]=ROOT/'desktop/quake-wgpu/target/native-riscv64/bin'/name
    import quake_assets
    modules['quake-assets'] = quake_assets.build(data, OUTPUT / 'quake-assets.ext4')
    modules['oscar-quakeserver']=ROOT/'desktop/quake-wgpu/server/target/musl-riscv64/bin/oscar-quakeserver'
    for name in NATIVE:
        modules[name] = ROOT / 'desktop/target/riscv64gc-unknown-none-elf/release' / name
    modules['six-run'] = ROOT / 'desktop/target/rv64-linux/riscv64gc-unknown-linux-musl/release/six-run'
    modules['oscar-python'] = ROOT / 'target/micropython/cargo/riscv64gc-unknown-none-elf/release/oscar-python'
    # Scrawl's spelling.
    modules['en-words.txt'] = ROOT / 'desktop/scrawl/data/en-words.txt'
    modules['webb3-ca'] = ROOT / 'desktop/webb3/ca/roots.pem'
    modules['lichess-ca'] = ROOT / 'desktop/lichess/ca/roots.pem'
    if os.environ.get('WEBB3_KEY'):
        modules['webb3-key'] = Path(os.environ['WEBB3_KEY'])
    # Match the actual RV module names, and distinguish the hardware-only app
    # from the classic software-compatible catalog for acceptance controllers.
    sys.path.insert(0,str(ROOT/'desktop/tools'))
    import app_catalog, ship
    catalog=OUTPUT/'apps.conf';catalog.write_bytes(app_catalog.catalog('riscv64'));modules['apps.conf']=catalog
    names={row[1] for row in app_catalog.entries(catalog.read_bytes())}
    names.update(['six-run','oscar-terminal','oscar-quake-wgpu','oscar-quakeserver','oscar-wgpu-service'])
    record=app_catalog.manifest({n:modules[n].read_bytes() for n in sorted(names)},os.getenv('DROSS_SOURCE_SHA'),ship.protocol_version(),'riscv64')
    (OUTPUT/'apps-manifest.json').write_text(json.dumps(record,indent=2)+'\n')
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
