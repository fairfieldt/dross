#!/usr/bin/env python3
"""Record and verify inputs for a finite hardware or VM run.

This only records inputs. It does not reserve a device or run a controller.
"""
import argparse
import hashlib
import json
from pathlib import Path
import re
import shlex
import subprocess
import sys

TARGETS = ('indite', 'enlight', 'deck', 'five', 'phone-vm', 'cohort-vm')


def digest(path):
    with path.open('rb') as f:
        return hashlib.file_digest(f, 'sha256').hexdigest()


def outside_target(path):
    path = path.resolve(strict=True)
    if 'target' in path.parts or not path.is_file():
        raise ValueError(f'input must be a retained file outside target: {path}')
    return path


def artifact_info(value):
    value = str(value)
    prefix = 'voyage.tdf.sh:'
    if value.startswith(prefix):
        remote = value[len(prefix):]
        path = Path(remote)
        if not path.is_absolute() or '..' in path.parts or 'target' in path.parts or not remote.startswith('/storage/'):
            raise ValueError('Voyage artifact must be a retained /storage file outside target')
        program = ("import hashlib,json,sys;from pathlib import Path;"
                   "p=Path(sys.argv[1]).resolve(strict=True);"
                   "assert p.is_file() and str(p).startswith('/storage/') and 'target' not in p.parts;"
                   "f=p.open('rb');h=hashlib.file_digest(f,'sha256').hexdigest();"
                   "print(json.dumps({'path':str(p),'size':p.stat().st_size,'sha256':h}))")
        result = subprocess.run(['ssh', '-oBatchMode=yes', '-oConnectTimeout=5', 'voyage.tdf.sh',
                                 shlex.join(['python3', '-c', program, remote])],
                                capture_output=True, text=True, timeout=600, check=True)
        item = json.loads(result.stdout)
        canonical = Path(item['path'])
        if not str(canonical).startswith('/storage/') or 'target' in canonical.parts or not re.fullmatch('[0-9a-f]{64}', item['sha256']):
            raise ValueError('invalid Voyage artifact hash response')
        return {'path': prefix+str(canonical), 'size': int(item['size']), 'sha256': item['sha256']}
    path = outside_target(Path(value))
    return {'path': str(path), 'size': path.stat().st_size, 'sha256': digest(path)}


def prepare(target, source, profile, seconds, paths):
    if target not in TARGETS or not re.fullmatch(r'[0-9a-f]{40}', source):
        raise ValueError('target and full source commit are required')
    if not profile.strip() or not 1 <= seconds <= 86400:
        raise ValueError('a named finite profile and duration between 1 and 86400 seconds are required')
    if not paths:
        raise ValueError('at least one artifact is required')
    files = [artifact_info(p) for p in paths]
    if len({p['path'] for p in files}) != len(files):
        raise ValueError('duplicate artifact')
    return {'version': 1, 'target': target, 'source_commit_claimed': source,
            'profile': profile, 'duration_seconds': seconds, 'artifacts': files}


def verify(manifest):
    if manifest.get('version') != 1:
        raise ValueError('unsupported manifest version')
    entries = manifest['artifacts']
    current = prepare(manifest['target'], manifest['source_commit_claimed'], manifest['profile'],
                      manifest['duration_seconds'], [e['path'] for e in entries])
    if current != manifest:
        raise ValueError('manifest or artifact changed')
    return current


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    sub = parser.add_subparsers(dest='command', required=True)
    new = sub.add_parser('prepare')
    new.add_argument('--target', required=True, choices=TARGETS)
    new.add_argument('--source', required=True, help='full source commit claimed by the build')
    new.add_argument('--profile', required=True)
    new.add_argument('--seconds', required=True, type=int)
    new.add_argument('--artifact', required=True, action='append')
    new.add_argument('--out', required=True, type=Path)
    check = sub.add_parser('verify')
    check.add_argument('manifest', type=Path)
    args = parser.parse_args()
    try:
        if args.command == 'prepare':
            if 'target' in args.out.resolve().parts:
                raise ValueError('manifest must be retained outside target')
            value = prepare(args.target, args.source, args.profile, args.seconds, args.artifact)
            with args.out.open('x') as stream:
                json.dump(value, stream, indent=2)
                stream.write('\n')
        else:
            verify(json.loads(args.manifest.read_text()))
        return 0
    except (OSError, ValueError, KeyError, TypeError, json.JSONDecodeError, subprocess.SubprocessError) as error:
        print(f'run manifest: {error}', file=sys.stderr)
        return 1


if __name__ == '__main__':
    sys.exit(main())
