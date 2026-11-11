#!/usr/bin/env python3
"""Stage the pinned Surfman crate and only the native dross adapter/patch."""
import argparse
import hashlib
import json
from pathlib import Path
import shutil
import subprocess
import tarfile
import urllib.request

HERE = Path(__file__).resolve().parent
REPO = HERE.parents[2]


def sha(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def content(root):
    return {str(p.relative_to(root)):sha(p) for p in sorted(root.rglob('*')) if p.is_file()}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--root', type=Path, required=True)
    parser.add_argument('--out', type=Path, required=True)
    args = parser.parse_args()
    root, out = args.root.resolve(), args.out.resolve()
    root.mkdir(parents=True, exist_ok=True)
    out.mkdir(parents=True, exist_ok=True)
    pin = json.loads((HERE/'imports.json').read_text())['surfman']
    name = 'surfman-'+pin['version']
    archive = root/(name+'.crate')
    if not archive.is_file() or sha(archive) != pin['crate_sha256']:
        candidates = list((Path.home()/'.cargo/registry/cache').glob('*/'+name+'.crate'))
        cached = next((p for p in candidates if sha(p) == pin['crate_sha256']), None)
        if cached:
            shutil.copyfile(cached, archive)
        else:
            with urllib.request.urlopen('https://static.crates.io/crates/surfman/'+name+'.crate') as response:
                archive.write_bytes(response.read())
    if sha(archive) != pin['crate_sha256']:
        raise ValueError('pinned Surfman archive checksum mismatch')
    adapter = REPO/'dross/desktop/browser/engine/surfman/dross.rs'
    patch = REPO/'dross/desktop/browser/engine/patches/surfman/10-dross-backend.patch'
    identity = {'archive_sha256':sha(archive), 'adapter_sha256':sha(adapter),
                'patch_sha256':sha(patch), 'prepare_sha256':sha(Path(__file__)),
                'native_gl_path':str(HERE), 'honeykrisp_path':str(HERE.parent/'native-honeykrisp')}
    directory = root/'source'/name
    stamp, ledger = root/'inputs.json', root/'content.json'
    valid = (stamp.is_file() and json.loads(stamp.read_text()) == identity
             and directory.is_dir() and ledger.is_file()
             and json.loads(ledger.read_text()) == content(directory))
    if not valid:
        if directory.exists():
            shutil.rmtree(directory)
        directory.parent.mkdir(parents=True, exist_ok=True)
        with tarfile.open(archive) as source:
            source.extractall(directory.parent, filter='data')
        command = ['patch', '--fuzz=0', '--no-backup-if-mismatch', '-p1', '-i', str(patch)]
        with (out/'patch.log').open('wb') as log:
            subprocess.run(command, cwd=directory, stdout=log, stderr=subprocess.STDOUT, check=True)
        shutil.copyfile(adapter, directory/'src/dross.rs')
        manifest = directory/'Cargo.toml'
        text = manifest.read_text()
        for old, new in [('../../../../../toolchain/native-gl', HERE),
                         ('../../../../../toolchain/native-honeykrisp', HERE.parent/'native-honeykrisp')]:
            needle = 'path = '+json.dumps(old)
            if text.count(needle) != 1:
                raise ValueError('unexpected native Surfman dependency path')
            text = text.replace(needle, 'path = '+json.dumps(str(new)))
        manifest.write_text(text)
        stamp.write_text(json.dumps(identity, indent=2)+'\n')
        ledger.write_text(json.dumps(content(directory), sort_keys=True, indent=2)+'\n')
    result = {'source':str(directory), 'identity':identity, 'source_ledger_sha256':sha(ledger),
              'cargo_config':'patch.crates-io.surfman.path='+json.dumps(str(directory)),
              'hardware_operations':0, 'sdk_preparation':False}
    (out/'result.json').write_text(json.dumps(result, indent=2)+'\n')
    print(json.dumps(result, indent=2))


if __name__ == '__main__':
    main()
