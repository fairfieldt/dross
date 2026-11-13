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
    parser.add_argument('--profile', choices=['desktop', '6t'], default='desktop')
    parser.add_argument('--orientation', choices=['portrait', 'landscape'], default='portrait')
    parser.add_argument('--unix-ready', action='store_true', help='use this tree\'s completed Unix build')
    parser.add_argument('--browser', type=Path, help='Servo browser ELF from desktop/browser/tools/build-m2.py --bin oscar-browser-window')
    parser.add_argument('--browser-roots', type=Path, help='PEM bundle of the certificate authorities the browser trusts; required with --browser')
    parser.add_argument('--quake-timedemo', action='store_true', help='Quake runs `timedemo demo1` when it starts and logs the frame rate')
    args = parser.parse_args()
    if bool(args.browser) != bool(args.browser_roots):
        parser.error('--browser and --browser-roots go together')
    if not re.fullmatch(r'[0-9a-f]{40}', args.source_sha):
        parser.error('--source-sha must be a full lowercase Git SHA')
    if not os.environ.get('MESA') or not os.environ.get('QUAKE_DATA'):
        parser.error('set MESA to the AArch64 Mesa install and QUAKE_DATA to the folder containing pak0.pak')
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
    if args.browser:
        run(['cargo', 'build', '--locked', '--manifest-path', 'desktop/Cargo.toml', '--release',
             '--target', 'aarch64-unknown-none', '-p', 'oscar-native-supervisor', '--features', 'native', '--bin', 'oscar-native-supervisor'])
    for package, feature in [('oscar-launcher', 'native'), ('oscar-notepad', 'app'), ('oscar-recorder', 'app'),
                             ('oscar-scrawl', 'app'), ('oscar-six', 'app'), ('oscar-ui-native', 'native'),
                             ('oscar-trash', 'app'), ('oscar-tray', 'native')]:
        run(['cargo', 'build', '--locked', '--manifest-path', 'desktop/Cargo.toml', '--release',
             '--target', 'aarch64-unknown-none', '-p', package, '--features', feature, '--bins'])
    if display:
        run(['cargo', 'build', '--locked', '--manifest-path', 'desktop/Cargo.toml', '--release',
             '--target', 'aarch64-unknown-none', '-p', 'oscar-keyboard', '--features', 'native', '--bins'])
    run(['cargo', 'build', '--locked', '--manifest-path', 'desktop/Cargo.toml', '--release',
         '--target', 'aarch64-unknown-none', '-p', 'oscar-webb3', '--no-default-features', '--features', 'app', '--bin', 'oscar-webb3'],
        env=dict(os.environ, CC_aarch64_unknown_none=str(ROOT / 'desktop/tools/cc-native-aarch64'),
                 AR_aarch64_unknown_none=str(ROOT / 'desktop/tools/ar-native')))
    run(['cargo', 'build', '--locked', '--manifest-path', 'desktop/Cargo.toml', '--release',
         '--target', 'aarch64-unknown-none', '-p', 'oscar-lichess', '--no-default-features', '--features', 'app', '--bin', 'oscar-lichess'],
        env=dict(os.environ, CC_aarch64_unknown_none=str(ROOT / 'desktop/tools/cc-native-aarch64'),
                 AR_aarch64_unknown_none=str(ROOT / 'desktop/tools/ar-native')))
    run(['cargo', 'build', '--locked', '--manifest-path', 'desktop/Cargo.toml', '--release',
         '--target', 'aarch64-unknown-none', '-p', 'oscar-rag', '--no-default-features', '--features', 'app', '--bin', 'oscar-rag'],
        env=dict(os.environ, CC_aarch64_unknown_none=str(ROOT / 'desktop/tools/cc-native-aarch64'),
                 AR_aarch64_unknown_none=str(ROOT / 'desktop/tools/ar-native')))
    run(['cargo', 'build', '--locked', '--manifest-path', 'desktop/Cargo.toml', '--release',
         '--target', 'aarch64-unknown-none', '-p', 'oscar-chat', '--no-default-features', '--features', 'gui', '--bin', 'oscar-chat-gui'],
        env=dict(os.environ, CC_aarch64_unknown_none=str(ROOT / 'desktop/tools/cc-native-aarch64'),
                 AR_aarch64_unknown_none=str(ROOT / 'desktop/tools/ar-native')))
    run([sys.executable, 'user/python/build.py', 'aarch64'])
    environment = dict(os.environ, CARGO_TARGET_AARCH64_UNKNOWN_LINUX_MUSL_LINKER='rust-lld',
                       CARGO_TARGET_AARCH64_UNKNOWN_LINUX_MUSL_RUSTFLAGS='-C link-self-contained=yes -C target-feature=+crt-static')
    for package in ['oscar-term', 'six-run']:
        run(['cargo', 'build', '--locked', '--manifest-path', 'desktop/Cargo.toml', '--release',
             '--target', 'aarch64-unknown-linux-musl', '-p', package, '--features', 'app', '--bins'], env=environment)
    run(['sh', 'desktop/doom/build-musl.sh'], env=dict(os.environ, DROSS_LINUX_ARCH='aarch64'))
    unix = ROOT / 'unix/target/aarch64/esp/modules'
    loader = out / 'ld-musl-aarch64.so.1'
    with tarfile.open(unix / 'rootfs.tar') as archive:
        loader.write_bytes(archive.extractfile('lib/ld-musl-aarch64.so.1').read())
    run(['sh', 'desktop/quakegl/build-musl.sh'],
        env=dict(os.environ, DROSS_LINUX_ARCH='aarch64', MESA=str(mesa), MUSL=str(loader)))
    run(['sh', 'desktop/fonts/fetch.sh'])
    native = ROOT / 'target/aarch64-unknown-none/release'
    desktop = ROOT / 'desktop/target/aarch64-unknown-none/release'
    musl = ROOT / 'desktop/target/aarch64-unknown-linux-musl/release'
    fonts = (sorted((ROOT / 'desktop/fonts').glob('*.ttf')) + sorted((ROOT / 'desktop/fonts').glob('*.otf'))
             + sorted((ROOT / 'desktop/fonts/cjk').glob('*.otf')))
    font_args = ' '.join(f'@/usr/share/fonts/{p.name}=file/{p.name}' for p in fonts)
    app_names = ['oscar-term', 'oscar-notepad', 'oscar-recorder', 'oscar-scrawl', 'oscar-six', 'oscar-controls', 'oscar-webb3', 'oscar-lichess', 'oscar-rag',
                 'oscar-chat-gui', 'oscar-python', 'oscar-doom', 'oscar-quakegl', 'six-run', 'oscar-terminal']
    grants = ' '.join(f'@module/{n}=module/{n}' for n in app_names)
    # The browser gets copies of exactly these read-only assets, checked against their lengths and hashes.
    browser_assets = [('tls-roots.pem', args.browser_roots, 'asset/tls-roots', 'tls-roots'),
                      ('NotoSans-Regular.ttf', ROOT / 'desktop/fonts/NotoSans-Regular.ttf', 'font/noto-sans', 'noto-sans'),
                      ('NotoSans-Bold.ttf', ROOT / 'desktop/fonts/NotoSans-Bold.ttf', 'font/noto-sans-bold', 'noto-sans-bold')] if args.browser else []
    browser = ''
    if args.browser:
        browser = (' @module/oscar-browser-window=module/oscar-browser-window'
                   ' @module/oscar-native-supervisor=module/oscar-native-supervisor'
                   ' @resolver=grant/oscar-browser-window/resolver %gpu-software=1')
        for name, path, role, key in browser_assets:
            data = path.read_bytes()
            assert 0 < len(data) <= 1 << 20, path
            kind = 'asset' if role.startswith('asset/') else 'font'
            browser += (f' @module/{name}={role} %{kind}-bytes/{key}={len(data)}'
                        f' %{kind}-sha256/{key}={hashlib.sha256(data).hexdigest()}')
    conf = f'''channel disk
channel seat
channel launch
channel fsadmin
channel services
channel fsready
channel ethernet
channel netready
channel netadmin
{'channel resolver' + chr(10) if args.browser else ''}mount root /disk
netservice netservice
channel tray
channel trayview
broker @fsadmin=admin/files @netadmin=admin/net @services=view/desktop %rules/desktop=files:files,source:files,net/connect:network @trayview=view/tray %rules/tray=files:files,net/connect:network
native virtiod @resource/virtio=resource/virtio @resource/virtio-irq=resource/virtio-irq @resource/dma-physical=resource/dma @disk=disk @ethernet=ethernet @seat=seat @display=display %base=$virtio-base %count=$virtio-count %irq=$virtio-irq %display-phys=$display-phys %width=$display-width %height=$display-height %stride=$display-stride
native fsd @disk=block @root=service @fsadmin=services @fsready=ready %writable=1 %files-root=/home %source-root=/home %epoch=$boot-epoch
native unix-netd @ethernet=ethernet @netservice=service @netadmin=services @netready=ready{' @resolver=native/resolver %dns-server=10.0.2.3' if args.browser else ''}
require fsready 60000 7265616479
check /bin/busybox 0 mkdir -p /disk/.tailscale
check /bin/busybox 0 chmod 700 /disk/.tailscale
start /bin/busybox sh /etc/tailscale.sh
native oscar-session @module/oscar-windowd=module/oscar-windowd @display=display @seat=input @launch=launcher @tray=tray %app=none %width=$display-width %height=$display-height %stride=$display-stride %format=$display-format
native oscar-launcher @launch=windowd @services=services {grants} {font_args} @module/en-words.txt=grant/oscar-scrawl/file/en-words.txt @module/webb3-ca=grant/oscar-webb3/ca @module/lichess-ca=grant/oscar-lichess/ca @module/webb3-ca=grant/oscar-rag/ca %rag=rd.tdf.sh %start=terminal %proxy=127.0.0.1:1055 %source-path=/disk/home %epoch=$boot-epoch %iwad=/freedoom1.wad %quake=/root/quake %LD_LIBRARY_PATH=/usr/lib:/lib %EGL_PLATFORM=surfaceless %LIBGL_ALWAYS_SOFTWARE=1 %GALLIUM_DRIVER=softpipe{browser}
TRAY
check /bin/busybox 0 echo DROSS_SOURCE_SHA={args.source_sha}
check /bin/busybox 0 uname -m
sleep 604800000
reboot
'''
    # The taskbar's status icons, run as a service so a new build can replace them on a running desktop. A touch
    # shell has no taskbar to show them on.
    conf = conf.replace('TRAY\n', '' if display else f'service oscar-tray @tray=tray @trayview=services {font_args}\n')
    if display:
        conf = phone_configuration(conf, display)
        conf = conf.replace('require fsready 60000 7265616479\n',
                            'require fsready 60000 7265616479\n'
                            'check /bin/busybox 0 mkdir -p /disk/.cargo /disk/.cache /disk/.tmp-tools\n'
                            'check /bin/busybox 0 chmod 700 /disk/.cargo /disk/.cache /disk/.tmp-tools\n')
    (out / 'init.conf').write_text(conf)
    modules = [(n, native / n) for n in ['init', 'unixd', 'virtiod', 'fsd', 'serviced']]
    modules += [(n, desktop / n) for n in ['oscar-session', 'oscar-windowd', 'oscar-launcher',
                                          'oscar-notepad', 'oscar-recorder', 'oscar-scrawl', 'oscar-six', 'oscar-controls', 'oscar-webb3', 'oscar-lichess', 'oscar-rag',
                                          'oscar-chat-gui', 'oscar-terminal', 'oscar-tray']]
    if display:
        modules += [('oscar-keyboard', desktop / 'oscar-keyboard')]
    modules += [('oscar-python', ROOT / 'target/micropython/cargo/aarch64-unknown-none/release/oscar-python')]
    modules += [(n, musl / n) for n in ['oscar-term', 'six-run', 'oscar-doom']]
    modules += [('oscar-quakegl', ROOT / 'desktop/target/quakegl-musl-aarch64/bin/oscar-quakegl')]
    modules += [('unix-netd', unix / 'unix-netd')]
    if args.browser:
        modules += [('oscar-browser-window', args.browser.resolve()), ('oscar-native-supervisor', desktop / 'oscar-native-supervisor')]
    programs = {}
    for name, path in modules:
        with path.open('rb') as executable:
            header = executable.read(64)
            if header[:6] != b'\x7fELF\x02\x01' or int.from_bytes(header[18:20], 'little') != 183:
                raise SystemExit(f'{name}: expected an AArch64 ELF executable')
        programs[name] = {'bytes': path.stat().st_size,
                          'sha256': hashlib.file_digest(path.open('rb'), 'sha256').hexdigest()}
    rootfs = out / 'rootfs.tar'
    with tarfile.open(rootfs, 'w', format=tarfile.PAX_FORMAT) as archive:
        with tarfile.open(unix / 'rootfs.tar') as base:
            profile_loader = base.extractfile('lib/ld-musl-aarch64.so.1').read()
            for member in base:
                archive.addfile(member, base.extractfile(member) if member.isfile() else None)
        for program, path in tailnet.items():
            archive.add(path, arcname='oscar/bin/' + program)
        archive.add(ROOT / 'desktop/oscar/tailscale.sh', arcname='etc/tailscale.sh')
        state = tarfile.TarInfo('var/lib/tailscale')
        state.type = tarfile.SYMTYPE
        state.linkname = '/disk/.tailscale'
        state.mode = 0o777
        archive.addfile(state)
        for name in ['freedoom1.wad', 'COPYING.txt', 'CREDITS.txt', 'CREDITS-MUSIC.txt']:
            archive.add(ROOT / 'desktop/target/freedoom' / name,
                        arcname=name if name.endswith('.wad') else 'usr/share/licenses/freedoom/' + name)
        for font in fonts:
            archive.add(font, arcname='usr/share/fonts/' + font.name)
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
    modules += [('rootfs.tar', rootfs), ('init.conf', out / 'init.conf'),
                ('en-words.txt', ROOT / 'desktop/scrawl/data/en-words.txt')]
    modules += [('webb3-ca', ROOT / 'desktop/webb3/ca/roots.pem'),
                ('lichess-ca', ROOT / 'desktop/lichess/ca/roots.pem')]
    modules += [(name, path.resolve()) for name, path, _, _ in browser_assets]
    pack(out / 'desktop.bundle', modules)
    shutil.copyfile(ROOT / 'target/dross-aarch64.Image', out / 'kernel.Image')
    disk = out / 'data.img'
    if not disk.exists():
        tree = out / 'initial-data'
        (tree / 'home').mkdir(parents=True, exist_ok=True)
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
    manifest = {'source_sha': args.source_sha, 'profile': args.profile, 'geometry': display,
                'git': git_manifest, 'tools': tools_manifest,
                'data_initial': {'bytes': disk.stat().st_size,
                                 'sha256': hashlib.file_digest(disk.open('rb'), 'sha256').hexdigest()}, 'architecture': 'aarch64', 'display': 'software virtio-gpu',
                'programs': programs,
                'browser_assets': {name: hashlib.sha256(path.read_bytes()).hexdigest() for name, path, _, _ in browser_assets},
                'tailnet': json.loads((out / 'tailnet/manifest.json').read_text()),
                'files': {p.name: {'sha256': hashlib.file_digest(p.open('rb'), 'sha256').hexdigest(),
                                   'bytes': p.stat().st_size}
                          for p in [out / 'kernel.Image', out / 'desktop.bundle']}}
    (out / 'manifest.json').write_text(json.dumps(manifest, indent=2) + '\n')
    print(out, flush=True)


if __name__ == '__main__':
    main()
