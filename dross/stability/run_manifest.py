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


def remote(value):
    """An artifact on another machine, `HOST:/absolute/path`, reached with `ssh HOST`: (host, path); None for a local path."""
    host, separator, path = str(value).partition(':')
    if separator and path.startswith('/') and re.fullmatch(r'[A-Za-z0-9][A-Za-z0-9.-]*', host):
        return host, path
    return None


def ssh(host):
    return ['ssh', '-oBatchMode=yes', '-oConnectTimeout=5', host]


def fetch_command(value):
    """The command whose output is a remote artifact's bytes."""
    host, path = remote(value)
    return ssh(host)+['cat -- '+shlex.quote(path)]


def artifact_info(value):
    value = str(value)
    if remote(value):
        host, path = remote(value)
        if '..' in Path(path).parts or 'target' in Path(path).parts:
            raise ValueError('a remote artifact must be a retained file outside target')
        program = ("import hashlib,json,sys;from pathlib import Path;"
                   "p=Path(sys.argv[1]).resolve(strict=True);"
                   "assert p.is_file() and 'target' not in p.parts;"
                   "f=p.open('rb');h=hashlib.file_digest(f,'sha256').hexdigest();"
                   "print(json.dumps({'path':str(p),'size':p.stat().st_size,'sha256':h}))")
        result = subprocess.run(ssh(host)+[shlex.join(['python3', '-c', program, path])],
                                capture_output=True, text=True, timeout=600, check=True)
        item = json.loads(result.stdout)
        canonical = Path(item['path'])
        if not canonical.is_absolute() or 'target' in canonical.parts or not re.fullmatch('[0-9a-f]{64}', item['sha256']):
            raise ValueError('invalid remote artifact hash response')
        return {'path': host+':'+str(canonical), 'size': int(item['size']), 'sha256': item['sha256']}
    path = outside_target(Path(value))
    return {'path': str(path), 'size': path.stat().st_size, 'sha256': digest(path)}


def prepare(target, source, profile, seconds, paths, options=None):
    if target not in TARGETS or not re.fullmatch(r'[0-9a-f]{40}', source):
        raise ValueError('target and full source commit are required')
    if not profile.strip() or seconds < 1:
        raise ValueError('a named finite profile and a positive duration are required')
    if not paths:
        raise ValueError('at least one artifact is required')
    files = [artifact_info(p) for p in paths]
    if len({p['path'] for p in files}) != len(files):
        raise ValueError('duplicate artifact')
    manifest = {'version': 1, 'target': target, 'source_commit_claimed': source,
                'profile': profile, 'duration_seconds': seconds, 'artifacts': files}
    # The profile's settings (indite-check: network log, markers, steps), recorded with the inputs.
    if options is not None:
        if not isinstance(options, dict): raise ValueError('options must be a JSON object')
        manifest['options'] = options
    return manifest


def verify(manifest):
    if manifest.get('version') != 1:
        raise ValueError('unsupported manifest version')
    entries = manifest['artifacts']
    current = prepare(manifest['target'], manifest['source_commit_claimed'], manifest['profile'],
                      manifest['duration_seconds'], [e['path'] for e in entries], manifest.get('options'))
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
    new.add_argument('--options', type=Path, help="the profile's settings, a JSON file (indite-check: see mac_check.py)")
    new.add_argument('--out', required=True, type=Path)
    check = sub.add_parser('verify')
    check.add_argument('manifest', type=Path)
    args = parser.parse_args()
    try:
        if args.command == 'prepare':
            if 'target' in args.out.resolve().parts:
                raise ValueError('manifest must be retained outside target')
            options = json.loads(args.options.read_text()) if args.options else None
            value = prepare(args.target, args.source, args.profile, args.seconds, args.artifact, options)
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
