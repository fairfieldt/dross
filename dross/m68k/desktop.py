#!/usr/bin/env python3
"""Assemble the Q800 native desktop from the shared program table and graph."""
import argparse
import os
from pathlib import Path
import subprocess
import sys

DROSS = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(DROSS/'desktop/tools'))
sys.path.insert(0, str(DROSS/'rv64'))
import app_catalog
import desktop_graph
from pack import pack

# System programs not run by the launcher, from the same packages as the
# other native Oscar images. The launcher apps come from the catalog.
OWN = {
    'oscar-session': ['-p', 'oscar-desktop-native', '--features', 'native', '--bin', 'oscar-session'],
    'oscar-windowd': ['-p', 'oscar-desktop-native', '--features', 'native', '--bin', 'oscar-windowd'],
    'oscar-launcher': ['-p', 'oscar-launcher', '--features', 'native', '--bin', 'oscar-launcher'],
}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('out', type=Path)
    parser.add_argument('native', type=Path, help='kernel workspace release directory')
    args = parser.parse_args()
    out, native = args.out.resolve(), args.native.resolve()

    # Keep the smaller machines' boot bundle compact. These are existing
    # shared fonts and assets; we omit optional CJK faces, not app features.
    fonts = desktop_graph.pack({p.name: p.read_bytes() for p in sorted(
        (DROSS/'desktop/fonts').iterdir()) if p.suffix in ('.ttf', '.otf')})
    apps = app_catalog.build('q800', environment=dict(os.environ), desktop=OWN)
    ini = desktop_graph.init_conf(
        'q800', source_sha=os.environ['DROSS_SOURCE_SHA'], start='notepad',
        fonts='@module/fonts.pack=fonts-pack', resources='@module/resources.pack=pack',
        tailscale=False, read_only=True)
    init_conf = out/'init.conf'
    init_conf.write_text(ini)
    app_conf = out/'apps.conf'
    app_conf.write_bytes(app_catalog.apps_conf('q800'))
    guest = native.parent.parent/'stripped'
    guest.mkdir(exist_ok=True)
    (guest/'fonts.pack').write_bytes(fonts)
    (guest/'resources.pack').write_bytes(desktop_graph.resources_pack(catalog='q800'))
    modules = {'apps.conf': app_conf, 'init.conf': init_conf, 'fonts.pack': guest/'fonts.pack',
               'resources.pack': guest/'resources.pack',
               **{grant.module: grant.file for grant in app_catalog.platform('q800').grants}}
    for program, executable in {'init': native/'init', 'serviced': native/'serviced',
                                'q800-console': native/'q800-console', **apps}.items():
        # Preserve special notes and runtime symbol layout, without putting
        # debug sections in guest RAM. Fail if a recipe returned another ISA.
        with executable.open('rb') as elf:
            header = elf.read(20)
        if header[:6] != b'\x7fELF\x01\x02' or header[18:20] != b'\x00\x04':
            raise SystemExit(f'{program}: expected a native m68k ELF32/MSB')
        dest = guest/program
        subprocess.run(['m68k-elf-objcopy', '--strip-debug', executable, dest], check=True)
        modules[program] = dest
    pack(out/'boot.bundle', modules.items())


if __name__ == '__main__':
    main()
