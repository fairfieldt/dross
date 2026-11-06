#!/usr/bin/env python3
"""Compares what two whole-tree builds produced, file by file, looking inside tar files, and fails on any difference not
expected. Reads only; it never unpacks anything.

  usage: linux/selfhost/compare.py TREE_A TREE_B      each a dross directory (with target/esp, unix/target/esp, ...)"""
import hashlib, sys, tarfile
from pathlib import Path

OUTPUTS = ['target/esp', 'target/netboot/dross.efi', 'target/image/BOOTX64.EFI', 'target/image/modules', 'unix/target/esp']
# Random on purpose: unix/stage.py's seed for the guest's generator.
RANDOM = {'unix/target/esp/modules/entropy.seed'}


def files(root):
    found = {}
    for output in OUTPUTS:
        path = root / output
        for file in sorted(path.rglob('*')) if path.is_dir() else [path]:
            if file.is_file():
                found[str(file.relative_to(root))] = file
    return found


def digest(data):
    return hashlib.sha256(data).hexdigest()[:16]


def tar_members(path):
    """Name to digest of data, mode and link target, in the order of the archive."""
    members = {}
    with tarfile.open(path) as tar:
        for member in tar:
            data = tar.extractfile(member).read() if member.isfile() else b''
            members[member.name] = (digest(data), member.mode, member.linkname, len(data))
    return members


def main():
    if len(sys.argv) != 3:
        raise SystemExit(__doc__)
    a, b = files(Path(sys.argv[1])), files(Path(sys.argv[2]))
    same = expected = 0
    unexpected = []
    for name in sorted(a.keys() | b.keys()):
        if name not in a or name not in b:
            print(f'only in {"A" if name in a else "B"}: {name}')
            unexpected.append(name)
            continue
        data_a, data_b = a[name].read_bytes(), b[name].read_bytes()
        if data_a == data_b:
            same += 1
            print(f'same {digest(data_a)} {len(data_a):>10} {name}')
        elif name in RANDOM:
            expected += 1
            print(f'random {name}')
        else:
            print(f'DIFFERENT {len(data_a):>10} {len(data_b):>10} {name}')
            unexpected.append(name)
            if name.endswith('.tar'):
                members_a, members_b = tar_members(a[name]), tar_members(b[name])
                different = [m for m in sorted(members_a.keys() | members_b.keys()) if members_a.get(m) != members_b.get(m)]
                for member in different:
                    print(f'  member {member}: {members_a.get(member)} {members_b.get(member)}')
                print(f'  {len(members_a)} and {len(members_b)} members, {len(different)} differ; same order: {list(members_a) == list(members_b)}')
    print(f'compare: {same} files the same, {expected} random, {len(unexpected)} different')
    sys.exit(1 if unexpected else 0)


if __name__ == '__main__':
    main()
