#!/usr/bin/env python3
"""Retires a scratch tree: copies it to results/, checks the copy, and only then deletes it. A file is lost only if a --drop names it
and it isn't a log, so a merged branch or a saved summary never decides what another task can still read. It reports what it would do
unless given --delete. RETIRED.json in the copy says what was kept and what wasn't.
usage: retire-scratch.py [--delete] [--drop PATH]... [--referenced WHY] [HOST:]SCRATCH results/NAME"""
import argparse, json, os, shlex, shutil, subprocess, sys, time
from pathlib import Path

LOG_SUFFIXES = {'.log', '.summary', '.out', '.err', '.trace'}
REPO = Path(__file__).resolve().parent.parent

LIST = """
import json, os, stat, sys
top = sys.argv[1]
sizes = {}
if os.path.islink(top) or not os.path.isdir(top):
    sys.exit(f'{top} is not a directory')
for folder, dirs, files in os.walk(top):
    for name in files + [d for d in dirs if os.path.islink(os.path.join(folder, d))]:
        path = os.path.join(folder, name)
        info = os.lstat(path)
        if not (stat.S_ISREG(info.st_mode) or stat.S_ISLNK(info.st_mode)):
            sys.exit(f'{path} is a socket or device, so something may still be using this tree')
        sizes[os.path.relpath(path, top)] = info.st_size
print(json.dumps(sizes))
"""

HASH = """
import hashlib, json, os, sys
top = sys.argv[1]
hashes = {}
for name in json.load(sys.stdin):
    path = os.path.join(top, name)
    digest = hashlib.sha256()
    if os.path.islink(path):
        digest.update(os.readlink(path).encode())
    else:
        with open(path, 'rb') as source:
            while chunk := source.read(1 << 20):
                digest.update(chunk)
    hashes[name] = digest.hexdigest()
print(json.dumps(hashes))
"""


def refuse(why):
    sys.exit(f'refused, nothing deleted: {why}')


def shell(host, *command, stdin=None):
    """Runs a command here, or on host. ssh gives its command to a shell, so it needs quoting there."""
    argv = ['ssh', host, shlex.join(command)] if host else list(command)
    return subprocess.run(argv, input=stdin, capture_output=True, text=True)


def python(host, program, path, stdin=None):
    result = shell(host, 'python3', '-c', program, path, stdin=stdin)
    if result.returncode:
        refuse(f'reading {path}: {result.stderr.strip()}')
    return json.loads(result.stdout)


def users(host, path):
    """What has a file open in the tree, or runs from it. No lsof, or no answer from the host, is a refusal rather than a none."""
    result = shell(host, 'sh', '-c', 'command -v lsof >/dev/null || exit 127; exec lsof +D "$0"', path)
    if result.returncode in (0, 1):
        return result.stdout.strip()
    refuse(f"can't tell whether {path} is in use: {result.stderr.strip() or result.returncode}")


def references(path):
    """Where main names the tree. Text in main is how another task finds it, so this has to be answered, not assumed."""
    result = subprocess.run(['git', '-C', str(REPO), 'grep', '-n', '-F', '-e', path, 'origin/main'], capture_output=True, text=True)
    if result.returncode > 1:
        refuse(f"can't read origin/main: {result.stderr.strip()}")
    return result.stdout.strip()


def is_log(name):
    path = Path(name)
    return path.suffix in LOG_SUFFIXES or 'logs' in path.parts[:-1]


def under(name, drops):
    return any(name == drop or name.startswith(drop + '/') for drop in drops)


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument('--delete', action='store_true', help='copy, check and delete, instead of reporting')
    parser.add_argument('--drop', action='append', default=[], help='relative path a build can regenerate; logs in it are still kept')
    parser.add_argument('--referenced', help='why it is fine to delete a tree origin/main names')
    parser.add_argument('scratch')
    parser.add_argument('dest', type=Path)
    args = parser.parse_args()

    host, _, path = args.scratch.rpartition(':')
    depth = 5 if path.startswith(('/home/', '/Users/')) else 4
    if not path.startswith('/') or '..' in Path(path).parts or len(Path(path).parts) < depth:
        refuse(f'{path} is not a scratch tree: give its full path, at least /storage/work/NAME')
    dest = args.dest.resolve()
    if 'results' not in dest.parts or 'target' in dest.parts:
        refuse(f'{dest} is not under results/: target/ can vanish, and other tasks look in results/')
    if not host and dest.is_relative_to(path):
        refuse(f'{dest} is inside the tree it would keep')
    if dest.exists() and any(dest.iterdir()):
        refuse(f'{dest} is not empty; a copy must not overwrite what is kept')

    drops = [Path(drop).as_posix() for drop in args.drop]
    if '.' in drops or any(drop.startswith('/') or '..' in Path(drop).parts for drop in drops):
        refuse('a --drop must be a path inside the tree, not the whole tree')
    sizes = python(host, LIST, path)
    for drop in drops:
        if not any(under(name, [drop]) for name in sizes):
            refuse(f'--drop {drop} is not in the tree')
    keep = sorted(name for name in sizes if is_log(name) or not under(name, drops))
    dropped = {name: sizes[name] for name in sizes if name not in set(keep)}

    named = references(path)
    if named and not args.referenced:
        refuse(f'origin/main names this tree; check who needs it, then say why with --referenced:\n{named}')
    busy = users(host, path)
    if busy:
        refuse(f'in use:\n{busy}')

    volume = next(parent for parent in [dest, *dest.parents] if parent.exists())
    need = sum(sizes[name] for name in keep)
    print(f'would keep {len(keep)} files, {need >> 20} MB, in {dest}; would drop {len(dropped)} files, {sum(dropped.values()) >> 20} MB')
    for drop in drops:
        print(f'  drop {drop}: {sum(size for name, size in dropped.items() if under(name, [drop])) >> 20} MB')
    if not args.delete:
        return
    if shutil.disk_usage(volume).free < need * 1.1:
        refuse(f'{volume} has too little free space for {need >> 20} MB')

    dest.mkdir(parents=True, exist_ok=True)
    source = f'{host}:{path}/' if host else f'{path}/'
    copy = subprocess.run(['rsync', '-a', '--from0', '--files-from=-', source, f'{dest}/'],
                          input='\0'.join(keep) + '\0', capture_output=True, text=True)
    if copy.returncode:
        refuse(f'rsync: {copy.stderr.strip()}')
    names = json.dumps(keep)
    kept, copied = python(host, HASH, path, names), python('', HASH, str(dest), names)
    wrong = [name for name in keep if kept[name] != copied[name]]
    if wrong:
        refuse(f'the copy differs: {wrong[:5]}')

    if python(host, LIST, path) != sizes:
        refuse('the tree changed during the copy; run this again when it has stopped')
    busy = users(host, path)
    if busy:
        refuse(f'in use:\n{busy}')
    head = subprocess.run(['git', '-C', str(REPO), 'rev-parse', 'origin/main'], capture_output=True, text=True).stdout.strip()
    (dest / 'RETIRED.json').write_text(json.dumps({
        'source': args.scratch, 'retired': time.strftime('%Y-%m-%dT%H:%M:%SZ', time.gmtime()), 'main': head, 'referenced': args.referenced,
        'kept_sha256': kept, 'dropped_bytes': dropped}, indent=1) + '\n')
    gone = shell(host, 'rm', '-rf', '--', path)
    if gone.returncode:
        sys.exit(f'copied and checked, but deleting failed: {gone.stderr.strip()}')
    print(f'deleted {args.scratch}; see {dest / "RETIRED.json"}')


if __name__ == '__main__':
    main()
