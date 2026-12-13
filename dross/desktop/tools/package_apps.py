"""Build the catalog's apps for an x86_64 platform and prepare a new data tree without touching a disk."""
import hashlib
import io
import json
import os
import shutil
import subprocess
import tarfile
from pathlib import Path

import ship
import app_catalog
import x86_tools

ROOT = ship.dross
DESKTOP = ship.desktop


def build(out, source_sha, *, musl_libc=None, platform='deck', browser=None, toolkit=None, desktop=None):
    """Every program the catalog ships on `platform` (an x86_64 one), stripped, and its record in apps-manifest.json.
    `browser` is the browser ELF the image takes as an input (browser_input.py).

    With `toolkit`, a directory, the native desktop programs among them, and `desktop`'s ({program: its cargo
    arguments}: the image's own, such as the session and the launcher), are built in one cargo invocation and linked
    against one shared toolkit there (desktop/tools/toolkit.py); the result holds those too, and oscar-toolkit."""
    environment = dict(os.environ)
    if musl_libc is not None:
        loader = Path(musl_libc).resolve(strict=True)
        if not loader.is_file():
            raise ValueError('musl_libc must name the packaged runtime loader')
        environment['DROSS_MUSL_LIBC'] = str(loader)
    subprocess.run([DESKTOP / 'fonts/fetch.sh'], check=True, env=environment)
    subprocess.run([DESKTOP / 'doom/build-musl.sh'], check=True, env=environment)
    linked = {}
    if toolkit is not None:
        import toolkit as shared
        wanted = {name: app_catalog.NATIVE_CARGO[name] for name in ship.PROGRAMS if name in app_catalog.NATIVE_CARGO}
        wanted.update(desktop or {})
        linked = {name: ship.stripped(Path(path).read_bytes(), env=environment)
                  for name, path in shared.build('x86_64', wanted, toolkit, environment).items()}
    programs = {name: linked[name] if name in linked else ship.built(name, recipe, directory, env=environment)
                for name, (recipe, directory) in ship.PROGRAMS.items() if name not in ship.BUILT_OUTSIDE}
    if browser is None:
        raise ValueError('every image carries the browser: pass the input (browser_input.py)')
    programs['oscar-browser-window'] = ship.stripped(Path(browser).read_bytes(), env=environment)
    record = app_catalog.record(platform, programs, source_sha, ship.protocol_version())
    directory = out / 'programs'
    directory.mkdir(parents=True, exist_ok=True)
    for name, data in programs.items():
        (directory / name).write_bytes(data)
    tailnet = out / 'tailnet'
    tailnet.mkdir(parents=True, exist_ok=True)
    for name, data in ship.tailscale_binaries():
        (tailnet / name).write_bytes(data)
    record.update(tailscale_version=ship.TAILSCALE_VERSION,tailscale_archive_sha256=ship.TAILSCALE_SHA256)
    (out / 'apps-manifest.json').write_text(json.dumps(record, indent=2) + '\n')
    return {**programs, **linked}


def data_tree(out, quake=None, source=None, tools=False, *, musl_libc=None, pi=None, platform='deck'):
    """A regenerable initial ext4 tree; the caller decides how and where to install it. Each app's data goes in its
    folder of the user's files, home/ (desktop/APPS.md)."""
    loader = None
    if tools:
        if musl_libc is None:
            raise ValueError('tools need the selected runtime musl loader')
        loader_name = Path(musl_libc).name
        loader = Path(musl_libc).resolve(strict=True)
        if not loader.is_file():
            raise ValueError('musl_libc must name the packaged runtime loader')
    tree = out / 'data-root'
    if tree.exists():
        shutil.rmtree(tree)
    for name in ['home', 'src']:
        (tree / name).mkdir(parents=True, exist_ok=True)
    if quake and not (quake / 'id1/pak0.pak').is_file():
        raise ValueError('Quake data must contain id1/pak0.pak')
    app_catalog.install_data(platform, tree / 'home', {'quake-data': quake / 'id1'} if quake else {})
    if source:
        shutil.copytree(source, tree / 'src', dirs_exist_ok=True,
                        ignore=shutil.ignore_patterns('target', 'results', '.git', '__pycache__'))
        config = tree / 'src/.config/six/config.toml'
        if not config.exists():
            project = '' if (tree / 'src/Cargo.toml').exists() else '/dross' if (tree / 'src/dross/Cargo.toml').exists() else None
            if project is not None:
                config.parent.mkdir(parents=True, exist_ok=True)
                config.write_text(f'rundir = "/disk/src{project}"\n')
        for command in [['init', '-q'], ['add', '.'],
                        ['-c', 'user.name=Dross source', '-c', 'user.email=source@example.invalid', 'commit', '-qm', 'Packaged source']]:
            subprocess.run(['git', '-C', tree / 'src', *command], check=True)
    if tools:
        for name in ship.TOOLS:
            with tarfile.open(ROOT / 'target/selfhost' / name) as archive:
                def guest_links(member, destination):
                    # Absolute links refer to the guest root. Keep extraction inside the prepared tree.
                    if member.issym() and member.linkname.startswith('/'):
                        member = member.replace(linkname=os.path.relpath(member.linkname.lstrip('/'), Path(member.name).parent))
                    return tarfile.data_filter(member, destination)
                archive.extractall(tree / 'tools', filter=guest_links)
        # Alpine's usr/lib/libc.so points to ../../lib/ld-musl-*.so.1, but
        # its compiler archive omits that loader. Use the image's exact one.
        destination = tree / 'tools/lib' / loader_name
        destination.parent.mkdir(parents=True, exist_ok=True)
        if destination.exists() and destination.read_bytes() != loader.read_bytes():
            raise ValueError('tool archive loader differs from the selected runtime')
        shutil.copy2(loader, destination)
        x86_tools.prepare_data(tree)
    if pi is not None:
        pi.install(tree)
    return tree


def add_root_assets(archive, packed_fonts=False, platform=None):
    """The runtime's own pinned fonts and freely distributable Doom data. A desktop's fonts are one pack
    (desktop_graph.fonts_pack), beside the resource service's other files (desktop_graph.resources_pack) and the
    `platform`'s apps' data for its user's files (desktop_graph.user_data); other images' sessions are given the fonts
    one by one (font_grants)."""
    if packed_fonts:
        import desktop_graph
        # The fonts, the resource service's other files (the CA roots and the word list), and the apps' data.
        for path, data in [(desktop_graph.FONTS_PACK, desktop_graph.fonts_pack()),
                           (desktop_graph.RESOURCES_PACK, desktop_graph.resources_pack()),
                           *(desktop_graph.user_data(platform).items() if platform else [])]:
            entry = tarfile.TarInfo(path)
            entry.mode, entry.size = 0o644, len(data)
            archive.addfile(entry, io.BytesIO(data))
    else:
        for font in ship.FONTS:
            archive.add(font, arcname='usr/share/fonts/' + font.name)
    for notice in sorted((DESKTOP / 'fonts').glob('*.txt')):
        archive.add(notice, arcname='usr/share/licenses/fonts/' + notice.name)
    for name, path in ship.DATA.items():
        archive.add(path, arcname='usr/share/dross/' + name)
    # What the catalog grants each app (desktop/oscar/catalog.toml), by module name.
    for name, path in sorted(app_catalog.load_grant_files().items()):
        archive.add(path, arcname='usr/share/dross/apps/' + name)
    # A desktop's Doom reads its IWAD from the user's Doom folder (desktop_graph.DOOM_IWAD); other images from the root.
    if not packed_fonts:
        archive.add(DESKTOP / 'target/freedoom/freedoom1.wad', arcname='freedoom1.wad')
    for name in ['COPYING.txt', 'CREDITS.txt', 'CREDITS-MUSIC.txt']:
        archive.add(DESKTOP / 'target/freedoom' / name, arcname='usr/share/licenses/freedoom/' + name)
    # These names are read from the boot root, so a launcher gets the complete
    # same font set without spending one loader module per font.
    return ' '.join(f'@/usr/share/fonts/{font.name}=file/{font.name}' for font in ship.FONTS)


def font_grants():
    return ' '.join(f'@/usr/share/fonts/{font.name}=file/{font.name}' for font in ship.FONTS)
