#!/usr/bin/env python3
"""Record native workspace path-package additions without changing upstream pins.

This explicit source-authoring step is separate from --locked native builds.
The existing qualified native external pins stay fixed. New shell packages
may use exact desktop-locked identities; no existing external name is retargeted.
"""
import argparse
import json
import os
from pathlib import Path
import subprocess
import tomllib

from native_sources import (COMPONENTS, NATIVE_CRATES, NATIVE_LOCK, prepare_components,
                            source_locks, tree_files, validate_lock, replacement_identities)
from prepare import HERE, OUT, PIN, sha256


def external_identities(text):
    return {tuple(package.get(key) for key in ['name', 'version', 'source', 'checksum'])
            for package in tomllib.loads(text)['package'] if 'source' in package}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--out', type=Path, required=True)
    args = parser.parse_args()
    evidence = args.out.resolve()
    if 'target' in evidence.parts:
        parser.error('retain lock evidence outside target/')
    evidence.mkdir(parents=True, exist_ok=False)
    env = dict(os.environ, RUSTUP_TOOLCHAIN=PIN['rust_version'], RUSTC_BOOTSTRAP='1')
    with source_locks(COMPONENTS):
        records = prepare_components(COMPONENTS, evidence / 'sources')
        source = OUT / 'native-servo'
        lock = source / 'Cargo.lock'
        original = lock.read_bytes()
        before = tree_files(source)
        target = HERE.parents[2] / 'dross/toolchain/target/x86_64-unknown-dross.json'
        command = ['cargo', 'metadata', '--offline', '--format-version', '1',
                   '--filter-platform', str(target), '-Zjson-target-spec',
                   '--manifest-path', str(source / 'Cargo.toml')]
        try:
            with (evidence / 'metadata.json').open('w') as metadata, (evidence / 'resolve.log').open('w') as log:
                subprocess.run(command, env=env, cwd=source, stdout=metadata, stderr=log,
                               timeout=300, check=True)
            (evidence / 'resolved.Cargo.lock').write_bytes(lock.read_bytes())
            # Preserve qualified native/ICU pins. The shared shell brings a
            # few additional packages from the independently locked desktop.
            before_ids = external_identities(original.decode())
            additions = external_identities(lock.read_text()) - before_ids
            desktop_lock = HERE.parent / 'Cargo.lock'
            desktop_ids = external_identities(desktop_lock.read_text())
            existing_names = {identity[0] for identity in before_ids}
            if any(identity not in desktop_ids or identity[0] in existing_names
                   for identity in additions):
                raise ValueError('native refresh changed pins outside new desktop-locked names')
            validate_lock(lock)
            validation = [*command, '--locked']
            with (evidence / 'locked-metadata.json').open('w') as metadata, (evidence / 'locked.log').open('w') as log:
                subprocess.run(validation, env=env, cwd=source, stdout=metadata, stderr=log,
                               timeout=300, check=True)
            metadata = json.loads((evidence / 'locked-metadata.json').read_text())
            if not metadata.get('resolve', {}).get('nodes'):
                raise ValueError('native Cargo lock was not validated with a complete resolve graph')
            (evidence / 'Cargo.lock').write_bytes(lock.read_bytes())
            after = tree_files(source)
            expected = dict(before, **{'Cargo.lock': after['Cargo.lock']})
            if after != expected:
                raise ValueError('native resolution changed a source file besides Cargo.lock')
            receipt = {'desktop_lock_sha256': sha256(desktop_lock),
                       'desktop_external_additions': sorted(additions),
                       'command': command, 'locked_validation': validation,
                       'target_sha256': sha256(target),
                       'resolved_nodes': len(metadata['resolve']['nodes']),
                       'sources': records, 'before_sha256':
                       before['Cargo.lock']['sha256'], 'lock': validate_lock(lock)}
        except BaseException:
            # Keep failed output for review and restore the verified source state.
            (evidence / 'failed.Cargo.lock').write_bytes(lock.read_bytes())
            lock.write_bytes(original)
            raise
        NATIVE_LOCK.write_bytes(lock.read_bytes())
        state_path = OUT / 'native-state/servo.json'
        state = json.loads(state_path.read_text())
        state['files'] = after
        state['identity']['native_lock'] = sha256(NATIVE_LOCK)
        state_path.write_text(json.dumps(state, sort_keys=True) + '\n')
        (evidence / 'lock.json').write_text(json.dumps(receipt, indent=2) + '\n')
    print(f'{NATIVE_LOCK}: {receipt["lock"]["packages"]} pinned packages')


if __name__ == '__main__':
    main()
