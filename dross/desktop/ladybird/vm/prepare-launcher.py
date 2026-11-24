#!/usr/bin/env python3
"""Build production launcher resources for the native browser acceptance VM."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import subprocess
import sys
import importlib.util

sys.dont_write_bytecode = True
HERE = Path(__file__).resolve().parent
LADYBIRD = HERE.parent
DROSS = LADYBIRD.parents[1]
sys.path.insert(0, str(DROSS / 'desktop/tools'))
import app_catalog
import desktop_graph
import ship

TARGETS = {'x86_64': 'x86_64-unknown-none', 'aarch64': 'aarch64-unknown-none', 'riscv64': 'riscv64gc-unknown-none-elf'}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--arch', choices=TARGETS, required=True)
    args = parser.parse_args()
    out = LADYBIRD / 'target/vm-launcher' / args.arch
    out.mkdir(parents=True, exist_ok=True)
    cargo = LADYBIRD / 'target/vm-launcher/cargo'
    commands = []
    for package, binary in [('oscar-launcher', 'oscar-launcher'), ('oscar-resources', 'oscar-resourced'),
                            ('oscar-file-chooser', 'oscar-file-chooser')]:
        command = ['cargo', 'build', '--release', '--locked', '--manifest-path', str(DROSS / 'desktop/Cargo.toml'),
                   '-p', package, '--features', 'native', '--bin', binary, '--target', TARGETS[args.arch], '--target-dir', str(cargo)]
        commands.append(command)
        subprocess.run(command, cwd=DROSS, check=True, env=dict(os.environ, PYTHONDONTWRITEBYTECODE='1'))
        (out / binary).write_bytes(desktop_graph.packed_program((cargo / TARGETS[args.arch] / 'release' / binary).read_bytes()))
    (out / 'apps.conf').write_bytes(app_catalog.catalog(args.arch))
    (out / 'resources.pack').write_bytes(desktop_graph.resources_pack())
    spec = importlib.util.spec_from_file_location('ladybird_font_inventory', LADYBIRD / 'resources/fonts.py')
    font_inventory = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(font_inventory)
    ship.FONTS = font_inventory.font_files()
    (out / 'fonts.pack').write_bytes(desktop_graph.fonts_pack())
    names = {'OSCAR_LADYBIRD_LAUNCHER': 'oscar-launcher', 'OSCAR_LADYBIRD_RESOURCED': 'oscar-resourced',
             'OSCAR_LADYBIRD_CHOOSER': 'oscar-file-chooser',
             'OSCAR_LADYBIRD_APPS': 'apps.conf', 'OSCAR_LADYBIRD_RESOURCES_PACK': 'resources.pack', 'OSCAR_LADYBIRD_FONTS_PACK': 'fonts.pack'}
    record = {'arch': args.arch, 'commands': commands, 'environment': {key: str(out / name) for key, name in names.items()},
              'artifacts': {name: {'bytes': (out / name).stat().st_size,
                                   'sha256': hashlib.sha256((out / name).read_bytes()).hexdigest()} for name in names.values()},
              'programs_pack': 'Built in the VM from the already-staged, read-only browser, eight helpers and production file chooser; DROSSPK1 names and exact padded Memory sizes are logged.'}
    (out / 'build.json').write_text(json.dumps(record, indent=2) + '\n')
    print(out / 'build.json')


if __name__ == '__main__':
    main()
