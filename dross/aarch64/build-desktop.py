#!/usr/bin/env python3
"""Build the software desktop; MESA names its ARM install and QUAKE_DATA contains the user's pak0.pak."""
import argparse
import hashlib
import io
import importlib.util
import json
import os
import re
from pathlib import Path
import shutil
import subprocess
import sys
import tarfile

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / 'rv64'))
from pack import pack
from desktop_profile import geometry, phone_configuration
from fetch_git import fetch as fetch_git
sys.path.insert(0, str(ROOT / 'desktop/tools'))
import app_catalog
import desktop_graph
from local_inputs import refuse_external
# rv64 is on sys.path for the shared bundle packer, but has a different
# fetch_tools module. Bind this profile to its own pinned architecture even if
# another builder has already imported the unqualified module name.
tools_spec = importlib.util.spec_from_file_location('aarch64_tools', Path(__file__).with_name('fetch_tools.py'))
tools_module = importlib.util.module_from_spec(tools_spec)
tools_spec.loader.exec_module(tools_module)
fetch_tools, configure_tool_root = tools_module.pack, tools_module.configure_root


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--out', type=Path, required=True)
    parser.add_argument('--source-sha', required=True)
    parser.add_argument('--platform', choices=['aarch64', 'hallow'], default='aarch64',
                        help='the catalog platform whose apps it carries (desktop/oscar/catalog.toml)')
    parser.add_argument('--profile', choices=['desktop', '6t'], default='desktop')
    parser.add_argument('--orientation', choices=['portrait', 'landscape'], default='portrait')
    parser.add_argument('--unix-ready', action='store_true', help='use this tree\'s completed Unix build')
    parser.add_argument('--browser', type=Path, help='Servo browser ELF from desktop/browser/tools/build-m2.py --bin oscar-browser-window')
    parser.add_argument('--browser-roots', type=Path, help='PEM bundle of the certificate authorities the browser trusts; required with --browser')
    parser.add_argument('--quake-timedemo', action='store_true', help='Quake runs `timedemo demo1` when it starts and logs the frame rate')
    args = parser.parse_args()
    if bool(args.browser) != bool(args.browser_roots):
        parser.error('--browser and --browser-roots go together')
    # Every hallow image carries the whole catalog: its base is never built without the browser.
    if args.platform == 'hallow' and not args.browser:
        parser.error('a hallow base carries the whole catalog: give --browser ELF (desktop/browser/tools/build-m2.py '
                     '--bin oscar-browser-window) and --browser-roots PEM')
    if not re.fullmatch(r'[0-9a-f]{40}', args.source_sha):
        parser.error('--source-sha must be a full lowercase Git SHA')
    if not os.environ.get('MESA') or not os.environ.get('QUAKE_DATA'):
        parser.error('set MESA to the AArch64 Mesa install and QUAKE_DATA to the folder containing pak0.pak')
    for what, path in [('MESA', os.environ['MESA']), ('QUAKE_DATA', os.environ['QUAKE_DATA']), ('--browser', args.browser),
                       ('--browser-roots', args.browser_roots)]:
        refuse_external(path, what)
    mesa = Path(os.environ['MESA']).resolve()
    quake = Path(os.environ['QUAKE_DATA']).resolve()
    for path in [mesa / 'usr/include/EGL/egl.h', mesa / 'usr/lib/libEGL.so.1', quake / 'pak0.pak']:
        if not path.is_file():
            parser.error(f'missing game dependency: {path}')
    out = args.out.resolve()
    out.mkdir(parents=True, exist_ok=True)
    if args.profile == '6t' and any(out.iterdir()):
        parser.error('the full 6T build output must be new or empty; keep runtime data separately')
    display = geometry(args.orientation) if args.profile == '6t' else None
    if display and any(os.environ.get(name) != args.source_sha for name in ['DROSS_SOURCE_SHA', 'DROSS_BUILD_SHA']):
        parser.error('set DROSS_SOURCE_SHA and DROSS_BUILD_SHA to --source-sha before building the full 6T desktop')
    git_archive, git_manifest = fetch_git(out / 'git') if display else (None, None)
    tools_archive, tools_manifest = fetch_tools(out / 'tools', out / 'tool-inputs') if display else (None, None)
    spec = importlib.util.spec_from_file_location('tailnet_fetch', ROOT / 'linux/tailnet/fetch.py')
    tailnet_fetch = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(tailnet_fetch)
    tailnet = tailnet_fetch.fetch('aarch64', out / 'tailnet')
    print(f'SOURCE_SHA={args.source_sha}', flush=True)
    def run(command, **kwargs):
        subprocess.run(command, cwd=ROOT, check=True, **kwargs)
    if not args.unix_ready:
        run([sys.executable, 'unix/build.py', '--arch', 'aarch64'])
    run(['sh', 'aarch64/build.sh', 'virtio'])
    run(['cargo', 'build', '--locked', '--release', '--target', 'aarch64-unknown-none', '-p', 'dross-serviced'])
    # The desktop itself; the apps come from the catalog, below.
    run(['cargo', 'build', '--locked', '--manifest-path', 'desktop/Cargo.toml', '--release',
         '--target', 'aarch64-unknown-none', '-p', 'oscar-launcher', '--features', 'native', '--bins'])
    if display:
        run(['cargo', 'build', '--locked', '--manifest-path', 'desktop/Cargo.toml', '--release',
             '--target', 'aarch64-unknown-none', '-p', 'oscar-keyboard', '--features', 'native', '--bins'])
    unix = ROOT / 'unix/target/aarch64/esp/modules'
    loader = out / 'ld-musl-aarch64.so.1'
    with tarfile.open(unix / 'rootfs.tar') as archive:
        loader.write_bytes(archive.extractfile('lib/ld-musl-aarch64.so.1').read())
    inputs = {'oscar-browser-window': args.browser} if args.browser else {}
    apps = app_catalog.build(args.platform, dict(MESA=str(mesa), MUSL=str(loader)), inputs)
    apps_conf = out / 'apps.conf'
    apps_conf.write_bytes(app_catalog.apps_conf(args.platform, {'browser'} if args.browser else ()))
    shipped = app_catalog.platform(args.platform, {'browser'} if args.browser else ())
    run(['sh', 'desktop/fonts/fetch.sh'])
    native = ROOT / 'target/aarch64-unknown-none/release'
    desktop = ROOT / 'desktop/target/aarch64-unknown-none/release'
    browser_assets = ({'tls-roots.pem': args.browser_roots, 'NotoSans-Regular.ttf': ROOT / 'desktop/fonts/NotoSans-Regular.ttf',
                       'NotoSans-Bold.ttf': ROOT / 'desktop/fonts/NotoSans-Bold.ttf'} if args.browser else {})
    browser = desktop_graph.browser_words({n: p.read_bytes() for n, p in browser_assets.items()}) if args.browser else ''
    # The one desktop graph, with this platform's devices (desktop/oscar/platforms/aarch64.toml).
    inputs = {'browser'} if args.browser else set()
    conf = desktop_graph.init_conf('aarch64', source_sha=args.source_sha, inputs=inputs,
                                   features={'browser'} if args.browser else set(), launcher_extra=browser.strip(),
                                   catalog=args.platform, packs=True)
    if display:
        conf = phone_configuration(conf, display)
        conf = conf.replace('require fsready 60000 7265616479\n',
                            'require fsready 60000 7265616479\n'
                            'check /bin/busybox 0 mkdir -p /disk/.cargo /disk/.cache /disk/.tmp-tools\n'
                            'check /bin/busybox 0 chmod 700 /disk/.cargo /disk/.cache /disk/.tmp-tools\n')
    (out / 'init.conf').write_text(conf)
    modules = [(n, native / n) for n in ['init', 'unixd', 'virtiod', 'fsd', 'serviced']]
    modules += [(n, desktop / n) for n in ['oscar-session', 'oscar-windowd', 'oscar-launcher']]
    if display:
        modules += [('oscar-keyboard', desktop / 'oscar-keyboard')]
    modules += sorted(apps.items())
    modules += [('unix-netd', unix / 'unix-netd')]
    programs = {}
    for name, path in modules:
        with path.open('rb') as executable:
            header = executable.read(64)
            if header[:6] != b'\x7fELF\x02\x01' or int.from_bytes(header[18:20], 'little') != 183:
                raise SystemExit(f'{name}: expected an AArch64 ELF executable')
        programs[name] = {'bytes': path.stat().st_size,
                          'sha256': hashlib.file_digest(path.open('rb'), 'sha256').hexdigest()}
    rootfs = out / 'rootfs.tar'
    # The catalog's command-line tools (curl, iperf3, ping...), in place of any the base root has at those places.
    tools = app_catalog.tool_root(args.platform)
    replaced = set(tools[0]) | set(tools[1])
    with tarfile.open(rootfs, 'w', format=tarfile.PAX_FORMAT) as archive:
        with tarfile.open(unix / 'rootfs.tar') as base:
            profile_loader = base.extractfile('lib/ld-musl-aarch64.so.1').read()
            for member in base:
                if member.name.removeprefix('./') not in replaced:
                    archive.addfile(member, base.extractfile(member) if member.isfile() else None)
        app_catalog.add_tools(archive, args.platform, tools)
        # Tailscale in /usr/bin, as on x86: /oscar is the programs folder.
        for program, path in tailnet.items():
            archive.add(path, arcname='usr/bin/' + program)
        script = (ROOT / 'desktop/oscar/tailscale.sh').read_bytes().replace(b'/oscar/bin/', b'/usr/bin/')
        entry = tarfile.TarInfo('etc/tailscale.sh')
        entry.size, entry.mode = len(script), 0o755
        archive.addfile(entry, io.BytesIO(script))
        # tools/ship.py's side of the machine: the programs folder on the data disk at /oscar, and what this is.
        link = tarfile.TarInfo('oscar')
        link.type, link.linkname, link.mode = tarfile.SYMTYPE, '/disk' + desktop_graph.PROGRAMS_ROOT, 0o777
        archive.addfile(link)
        identity = desktop_graph.record(args.platform, inputs)
        entry = tarfile.TarInfo('etc/dross-platform')
        entry.size, entry.mode = len(identity), 0o644
        archive.addfile(entry, io.BytesIO(identity))
        # The shell's `open APP`: the user's session starts it (desktop/oscar/open.sh, unixd's /dev/open/APP).
        archive.add(ROOT / 'desktop/oscar/open.sh', arcname='usr/bin/open')
        # SSH whenever the network can take it, started before the disk is waited for (desktop_graph).
        archive.add(ROOT / 'desktop/oscar/sshd-loop.sh', arcname='etc/sshd-loop.sh')
        archive.add(ROOT / 'desktop/oscar/booted-ok.sh', arcname='etc/booted-ok.sh')
        archive.add(ROOT / 'desktop/oscar/close.sh', arcname='usr/bin/close')
        for name, path in desktop_graph.unix_tools('aarch64', out).items():
            archive.add(path, arcname=name)
        state = tarfile.TarInfo('var/lib/tailscale')
        state.type = tarfile.SYMTYPE
        state.linkname = desktop_graph.tailscale_state(args.platform)
        state.mode = 0o777
        archive.addfile(state)
        for name in ['freedoom1.wad', 'COPYING.txt', 'CREDITS.txt', 'CREDITS-MUSIC.txt']:
            archive.add(ROOT / 'desktop/target/freedoom' / name,
                        arcname=name if name.endswith('.wad') else 'usr/share/licenses/freedoom/' + name)
        # The fonts, once: one pack the resource service, the launcher and the tray are given; and the resource
        # service's other files, the CA roots and the word list.
        for path, data in [(desktop_graph.FONTS_PACK, desktop_graph.fonts_pack()),
                           (desktop_graph.RESOURCES_PACK, desktop_graph.resources_pack())]:
            entry = tarfile.TarInfo(path)
            entry.mode, entry.size = 0o644, len(data)
            archive.addfile(entry, io.BytesIO(data))
        archive.add(mesa / 'usr/lib', arcname='usr/lib',
                    filter=lambda member: None if git_manifest and member.name in git_manifest['files'] and not member.isdir() else member)
        if git_archive:
            with tarfile.open(git_archive) as git:
                for member in git:
                    archive.addfile(member, git.extractfile(member) if member.isfile() else None)
            archive.add(out / 'git/manifest.json', arcname='usr/share/licenses/git/APK-SOURCES.json')
        for name in ['libc.so', 'libc.musl-aarch64.so.1']:
            alias = tarfile.TarInfo('lib/' + name)
            alias.type = tarfile.SYMTYPE
            alias.linkname = '/lib/ld-musl-aarch64.so.1'
            alias.mode = 0o777
            archive.addfile(alias)
        archive.add(quake / 'pak0.pak', arcname='root/quake/id1/pak0.pak')
        # Repeatable timedemo gain in the CPU VM: results/continuing-work-20261107/hallow-games/.
        settings = b'r_scale 2\n' + (b'timedemo demo1\n' if args.quake_timedemo else b'')
        config = tarfile.TarInfo('root/quake/id1/autoexec.cfg')
        config.size = len(settings)
        archive.addfile(config, io.BytesIO(settings))
        if (mesa / 'SOURCES').exists():
            archive.add(mesa / 'SOURCES', arcname='usr/share/licenses/mesa/SOURCES')
        if tools_manifest:
            configure_tool_root(archive, tools_manifest, profile_loader)
        notices = mesa / 'licenses'
        if not notices.exists():
            notices = mesa.parent / 'licenses'
        if notices.exists():
            archive.add(notices, arcname='usr/share/licenses/mesa/licenses')
    modules += [('rootfs.tar', rootfs), ('init.conf', out / 'init.conf'), ('apps.conf', apps_conf)]
    modules += sorted(shipped.grant_files.items())
    modules += [(name, Path(path).resolve()) for name, path in browser_assets.items()]
    # The launcher's programs as one pack (desktop_graph.launcher_packs), in place of a module each.
    packed = desktop_graph.launcher_packs(args.platform, dict(modules), inputs)
    name = desktop_graph.PROGRAMS_PACK
    (out / name).write_bytes(packed[name])
    packed[name] = out / name
    modules = list(packed.items())
    pack(out / 'desktop.bundle', modules)
    shutil.copyfile(ROOT / 'target/dross-aarch64.Image', out / 'kernel.Image')
    disk = out / 'data.img'
    if not disk.exists():
        tree = out / 'initial-data'
        (tree / 'home').mkdir(parents=True, exist_ok=True)
        # Each app's data, in its folder of the user's files (desktop/APPS.md).
        app_catalog.install_data(args.platform, tree / 'home', {'quake-data': quake})
        if display:
            shutil.copytree(ROOT.parent, tree / 'home/src',
                ignore=shutil.ignore_patterns('target', 'results', '.git', '__pycache__'))
            source_tree = tree / 'home/src'
            git_env = {key: value for key, value in os.environ.items() if not key.startswith('GIT_')}
            git_env.update(GIT_CONFIG_NOSYSTEM='1', GIT_CONFIG_GLOBAL='/dev/null',
                           GIT_CONFIG_SYSTEM='/dev/null', GIT_AUTHOR_DATE='2000-01-01T00:00:00+0000',
                           GIT_COMMITTER_DATE='2000-01-01T00:00:00+0000')
            for command in [['init', '--template=', '-b', 'main'], ['add', '--all'],
                            ['-c', 'user.name=Dross source', '-c', 'user.email=source@example.invalid',
                             '-c', 'commit.gpgsign=false', 'commit', '-qm', 'Packaged source']]:
                subprocess.run(['git', *command], cwd=source_tree, env=git_env, check=True)
        (tree / 'home/README.txt').write_text('Files saved here stay on this virtual disk across VM restarts.\n')
        run([sys.executable, 'linux/mkroot.py', str(disk), '4096' if display else '1024', str(tree)]
            + ([str(tools_archive)] if tools_archive else []))
    manifest = {'source_sha': args.source_sha, 'platform': args.platform, 'profile': args.profile, 'geometry': display,
                'git': git_manifest, 'tools': tools_manifest,
                'data_initial': {'bytes': disk.stat().st_size,
                                 'sha256': hashlib.file_digest(disk.open('rb'), 'sha256').hexdigest()}, 'architecture': 'aarch64', 'display': 'software virtio-gpu',
                'programs': programs,
                'apps': app_catalog.record(args.platform, {n: p.read_bytes() for n, p in apps.items()}, args.source_sha,
                                           app_catalog.protocol_version(), {'browser'} if args.browser else ()),
                'browser_assets': {name: hashlib.sha256(Path(path).read_bytes()).hexdigest() for name, path in browser_assets.items()},
                'tailnet': json.loads((out / 'tailnet/manifest.json').read_text()),
                'files': {p.name: {'sha256': hashlib.file_digest(p.open('rb'), 'sha256').hexdigest(),
                                   'bytes': p.stat().st_size}
                          for p in [out / 'kernel.Image', out / 'desktop.bundle']}}
    (out / 'manifest.json').write_text(json.dumps(manifest, indent=2) + '\n')
    print(out, flush=True)


if __name__ == '__main__':
    main()
