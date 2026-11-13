#!/usr/bin/env python3
"""Package the native x86 client and launcher; never installs or boots them."""
import argparse
import hashlib
import json
from pathlib import Path
import subprocess
import sys
import tarfile
import tempfile

HERE = Path(__file__).resolve().parent
DESKTOP = HERE.parent
REPO = DESKTOP.parent.parent


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--out', type=Path, required=True)
    args = parser.parse_args()
    source = subprocess.check_output(['git', 'rev-parse', 'HEAD'], cwd=REPO, text=True).strip()
    if subprocess.check_output(['git', 'status', '--porcelain', '--untracked-files=no'], cwd=REPO):
        raise SystemExit('Commit source changes before packaging')
    subprocess.run(['cargo', 'build', '--locked', '--manifest-path', str(DESKTOP / 'Cargo.toml'), '--release',
        '--target', 'x86_64-unknown-none', '-p', 'oscar-lichess', '-p', 'oscar-launcher', '-p', 'oscar-desktop-native', '--no-default-features',
        '--features', 'oscar-lichess/app,oscar-desktop-native/native,oscar-launcher/native', '--bins'], cwd=DESKTOP.parent, check=True)
    native = DESKTOP / 'target/x86_64-unknown-none/release'
    files = {
        'README.md': HERE / 'README.md',
        'LICENSE': REPO / 'LICENSE',
        'oscar/fonts/NotoSans-Regular.ttf': DESKTOP / 'fonts/NotoSans-Regular.ttf',
        'oscar/fonts/texgyretermes-regular.otf': DESKTOP / 'fonts/texgyretermes-regular.otf',
        'licenses/OFL.txt': DESKTOP / 'fonts/OFL.txt',
        'licenses/LICENSE-TeXGyre.txt': DESKTOP / 'fonts/LICENSE-TeXGyre.txt',
        'oscar/data/lichess-ca.pem': HERE / 'ca/roots.pem',
        'oscar/data/lichess-pieces-attribution.md': HERE / 'assets/cburnett/ATTRIBUTION.md',
        'oscar/data/lichess-pieces-license.txt': HERE / 'assets/cburnett/LICENSE.txt',
    }
    # Ship the artwork's preferred source along with its CC BY-SA notice.
    files.update({f'artwork/{p.name}': p for p in (HERE / 'assets/cburnett').glob('*.svg')})
    sysroot = Path(subprocess.check_output(['rustc', '--print', 'sysroot'], text=True).strip())
    objcopy = next(sysroot.glob('lib/rustlib/*/bin/llvm-objcopy'))
    args.out.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=args.out.parent) as temporary:
        temporary = Path(temporary)
        for name in ['oscar-lichess', 'oscar-launcher']:
            binary = temporary / name
            subprocess.run([objcopy, '--strip-all', native / name, binary], check=True)
            files[f'oscar/bin/3/{name}'] = binary
        # The Mac Pro's list of programs, from the catalog.
        sys.path.insert(0, str(DESKTOP / 'tools'))
        import app_catalog
        apps = temporary / 'apps.conf'
        apps.write_bytes(app_catalog.apps_conf('indite'))
        files['oscar/apps.conf'] = apps
        manifest = temporary / 'manifest.json'
        manifest.write_text(json.dumps({'source': source, 'target': 'x86_64-unknown-none',
            'protocol': 3, 'sha256': {name: hashlib.sha256(path.read_bytes()).hexdigest()
                                    for name, path in sorted(files.items())}}, indent=2) + '\n')
        files['manifest.json'] = manifest
        with tarfile.open(args.out, 'w:gz') as archive:
            for name, path in sorted(files.items()):
                archive.add(path, arcname=name, recursive=False)
    print(args.out.resolve())


if __name__ == '__main__':
    main()
