#!/usr/bin/env python3
"""Deletes the build output of this repo's worktrees that nobody has touched lately. Everything under a target/ can be rebuilt
(see AGENTS.md), so this only needs to avoid builds in use. It lists what it would delete unless given --delete.
usage: clean-builds.py [--delete] [--days N] [--skip PATH]..."""
import argparse, os, shutil, subprocess, time
from pathlib import Path


def git(*args):
    return subprocess.run(['git', *args], capture_output=True, text=True).stdout


def worktrees():
    return [Path(line.split(' ', 1)[1]) for line in git('worktree', 'list', '--porcelain').splitlines() if line.startswith('worktree ')]


def targets(tree):
    """The target directories in a worktree, not those of a worktree nested in it."""
    for folder, dirs, _ in os.walk(tree):
        if 'target' in dirs:
            yield Path(folder) / 'target'
        dirs[:] = [d for d in dirs if d not in ('target', '.git', '.claude', 'results', 'vendor', 'node_modules')]


def scan(target, cutoff):
    """Its size, and whether anything in it is newer than the cutoff."""
    size, recent = 0, False
    for folder, _, files in os.walk(target):
        for name in files:
            try:
                stat = os.lstat(os.path.join(folder, name))
            except OSError:
                continue
            size += stat.st_blocks * 512
            recent = recent or stat.st_mtime > cutoff
    return size, recent


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--delete', action='store_true', help='delete, instead of listing')
    parser.add_argument('--days', type=float, default=3, help='keep a target with anything newer than this')
    parser.add_argument('--skip', action='append', default=[], type=Path, help='keep the targets in this worktree')
    args = parser.parse_args()
    cutoff = time.time() - args.days * 86400
    # A build's command line names where it runs, or it is running from there.
    running = subprocess.run(['ps', '-axo', 'command'], capture_output=True, text=True).stdout
    skipped = [path.resolve() for path in args.skip]
    freed = 0
    for tree in worktrees():
        if tree.resolve() in skipped:
            continue
        for target in targets(tree):
            if git('-C', str(tree), 'ls-files', '--', str(target)).strip():
                print(f'tracked by git, keeping {target}')
                continue
            size, recent = scan(target, cutoff)
            if recent or str(target) in running:
                print(f'in use, keeping   {size >> 20:7} MB  {target}')
                continue
            print(f'{"deleting" if args.delete else "would delete"} {size >> 20:7} MB  {target}')
            freed += size
            if args.delete:
                shutil.rmtree(target, ignore_errors=True)
    print(f'{"freed" if args.delete else "would free"} {freed >> 30} GB')


if __name__ == '__main__':
    main()
