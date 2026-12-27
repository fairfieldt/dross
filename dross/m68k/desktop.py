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

    # The same core faces as the native phone bring-up. Avoid optional
    # full-script and symbol faces in this small offline image.
    core = ('NotoSans-Regular.ttf', 'NotoSans-Bold.ttf', 'NotoSansMono-Regular.ttf')
    fonts = desktop_graph.pack({name: (DROSS/'desktop/fonts'/name).read_bytes() for name in core})
    apps = app_catalog.build('q800', environment=dict(os.environ), desktop=OWN)
    # A calibration-tone client for m68k/test-audio.py: test images only, started by the launcher.
    audio_test = bool(os.environ.get('DROSS_Q800_AUDIO_TEST'))
    start = os.environ.get('DROSS_Q800_START', 'q800-audio-check' if audio_test else 'notepad')
    ini = desktop_graph.init_conf(
        'q800', source_sha=os.environ['DROSS_SOURCE_SHA'], start=start,
        fonts='@module/fonts.pack=fonts-pack', resources='@module/resources.pack=pack',
        tailscale=False, read_only=False,
        launcher_extra='@module/q800-audio-check=module/q800-audio-check' if audio_test else '')
    init_conf = out/'init.conf'
    init_conf.write_text(ini)
    app_conf = out/'apps.conf'
    app_list = app_catalog.apps_conf('q800')
    if audio_test:
        app_list += b'q800-audio-check q800-audio-check native 320x132 audio,test Audio calibration\n'
    app_conf.write_bytes(app_list)
    guest = native.parent.parent/'stripped'
    guest.mkdir(exist_ok=True)
    (guest/'fonts.pack').write_bytes(fonts)
    (guest/'resources.pack').write_bytes(desktop_graph.resources_pack(catalog='q800'))
    modules = {'apps.conf': app_conf, 'init.conf': init_conf, 'fonts.pack': guest/'fonts.pack',
               'resources.pack': guest/'resources.pack',
               **{grant.module: grant.file for grant in app_catalog.platform('q800').grants}}
    extra = {'q800-audio-check': native/'q800-audio-check'} if audio_test else {}
    for program, executable in {'init': native/'init', 'serviced': native/'serviced',
                                'q800-console': native/'q800-console', 'q800-input': native/'q800-input',
                                'q800-audio': native/'q800-audio', 'q800-scsi': native/'q800-scsi',
                                'fsd': native/'fsd', **apps, **extra}.items():
        # The kernel loads these static executables from program headers, not
        # the symbol table. Keep the original for offline symbolization; don't
        # reserve guest RAM for its debug sections or symbol names.
        with executable.open('rb') as elf:
            header = elf.read(20)
        if header[:6] != b'\x7fELF\x01\x02' or header[18:20] != b'\x00\x04':
            raise SystemExit(f'{program}: expected a native m68k ELF32/MSB')
        dest = guest/program
        subprocess.run(['m68k-elf-objcopy', '--strip-all', executable, dest], check=True)
        modules[program] = dest
    pack(out/'boot.bundle', modules.items())


if __name__ == '__main__':
    main()
