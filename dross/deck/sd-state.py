#!/usr/bin/env python3
"""Prepare the captured, stopped USB namespace offline. Never opens a device."""
import argparse
import base64
import hashlib
import io
import json
import os
from pathlib import Path, PurePosixPath
import stat
import subprocess
import tarfile

NAMESPACE = 'release-deck-main-42d75aea366f'
PREFIX = '/disk/' + NAMESPACE
FACTORY_ROOTS = {'tools', 'quake'}


def digest(path):
    h = hashlib.sha256()
    with path.open('rb') as stream:
        while chunk := stream.read(8 << 20):
            h.update(chunk)
    return h.hexdigest()


def paths(members):
    """Validate the complete archive before privileged extraction."""
    names = {}
    for member in members:
        path = PurePosixPath(member.name)
        if path.is_absolute() or '..' in path.parts or not path.parts or path.parts[0] != NAMESPACE:
            raise ValueError('archive leaves the owned namespace')
        name = path.as_posix()
        if name in names or not (member.isfile() or member.isdir() or member.issym() or member.islnk()):
            raise ValueError('duplicate or unsupported archive entry')
        names[name] = member
        if member.islnk():
            target = PurePosixPath(member.linkname)
            if target.is_absolute() or '..' in target.parts or not target.parts or target.parts[0] != NAMESPACE:
                raise ValueError('hard link leaves the owned namespace')
    if NAMESPACE not in names or not names[NAMESPACE].isdir():
        raise ValueError('namespace root is missing')
    for name, member in names.items():
        for parent in PurePosixPath(name).parents:
            if parent.as_posix() in names and names[parent.as_posix()].issym():
                raise ValueError('archive traverses a symbolic link')
        if member.islnk():
            seen = {name}
            target = member.linkname
            while target in names and names[target].islnk():
                if target in seen:
                    raise ValueError('cyclic archive hard link')
                seen.add(target)
                target = names[target].linkname
            if target not in names or not names[target].isfile():
                raise ValueError('hard link does not refer to a regular archived file')
    return names


def inventory(root):
    result, links = {}, {}
    for base, dirs, files in os.walk(root, followlinks=False):
        dirs.sort()
        for name in sorted(dirs + files):
            path = Path(base) / name
            relative = path.relative_to(root).as_posix()
            info = path.lstat()
            entry = dict(mode=info.st_mode, uid=info.st_uid, gid=info.st_gid, mtime_ns=info.st_mtime_ns)
            entry['xattrs'] = {key: base64.b64encode(os.getxattr(path, key, follow_symlinks=False)).decode()
                               for key in os.listxattr(path, follow_symlinks=False)}
            if stat.S_ISLNK(info.st_mode):
                entry.update(type='symlink', target=os.readlink(path))
            elif stat.S_ISDIR(info.st_mode):
                entry.update(type='directory')
            elif stat.S_ISREG(info.st_mode):
                entry.update(type='file', bytes=info.st_size, sha256=digest(path))
                key = (info.st_dev, info.st_ino)
                if info.st_nlink > 1:
                    if key in links:
                        entry['hardlink_to'] = links[key]
                    else:
                        links[key] = relative
            else:
                raise ValueError('unsupported persistent entry in namespace: ' + relative)
            result[relative] = entry
    return result


def content(entry):
    return {key: entry[key] for key in ('type', 'bytes', 'sha256', 'target') if key in entry}


def factory_reference(factory):
    record = inventory(factory)
    result = {}
    for name, entry in record.items():
        if name.split('/')[0] not in FACTORY_ROOTS:
            continue
        item = content(entry)
        if name.startswith('tools/wrappers/') and item['type'] == 'file':
            data = (factory / name).read_bytes()
            data = data.replace(b'/disk/tools', (PREFIX + '/tools').encode())
            data = data.replace(b'/disk/.six-tools', (PREFIX + '/.six-tools').encode())
            item.update(bytes=len(data), sha256=hashlib.sha256(data).hexdigest())
        result[name] = item
    return result


def rebase_root(rootfs):
    """Only known immutable runtime links/configuration change; user files never do."""
    output = io.BytesIO()
    replacements = [(b'/disk/tools', (PREFIX + '/tools').encode()),
                    (b'/disk/src', (PREFIX + '/src').encode()),
                    (b'/disk/var/lib/tailscale', (PREFIX + '/var/lib/tailscale').encode())]
    configs = {'etc/ld-musl-x86_64.path', 'etc/gitconfig', 'etc/tailscale.sh'}
    changed = []
    with tarfile.open(fileobj=io.BytesIO(rootfs)) as source, tarfile.open(fileobj=output, mode='w', format=tarfile.PAX_FORMAT) as target:
        for member in source:
            data = source.extractfile(member).read() if member.isfile() else None
            if member.issym() and member.linkname.startswith('/disk/tools'):
                member.linkname = PREFIX + '/tools' + member.linkname[len('/disk/tools'):]
                changed.append(member.name)
            if data is not None and member.name in configs:
                previous = data
                for before, after in replacements:
                    data = data.replace(before, after)
                if data != previous:
                    changed.append(member.name)
                    member.size = len(data)
            target.addfile(member, io.BytesIO(data) if data is not None else None)
    return output.getvalue(), changed


def verify_inventory(root, expected):
    actual = inventory(root)
    if set(actual) != set(expected):
        raise ValueError('captured namespace object set differs after extraction')
    for name, old in expected.items():
        new = actual[name]
        for key in ['type', 'mode', 'uid', 'gid', 'mtime_ns']:
            if old[key] != new[key]:
                raise ValueError(f'captured metadata differs: {name}: {key}')
        if new['type'] == 'file' and new['bytes'] != old['bytes']:
            raise ValueError('captured file length differs: ' + name)
        if new['type'] == 'symlink' and new['target'] != old['target']:
            raise ValueError('captured link differs: ' + name)
    return actual


def prepare(snapshot, receipt_path, inventory_path, factory, out):
    if os.geteuid() != 0:
        raise ValueError('run the offline preparation as root to preserve captured ownership')
    receipt = json.loads(receipt_path.read_text())
    if not (receipt['passed'] and receipt['namespace'] == NAMESPACE and receipt['clean_no_journal_replay']
            and receipt['source_superblock_unchanged'] and receipt['own_mount_absent'] and receipt['USB_data_unmounted']
            and receipt['no_media_firmware_write_or_reboot']):
        raise ValueError('a completed clean read-only export receipt is required')
    if snapshot.is_symlink() or not snapshot.is_file() or digest(snapshot) != receipt['archive_sha256']:
        raise ValueError('captured archive hash differs')
    if digest(inventory_path) != receipt['inventory_sha256']:
        raise ValueError('captured inventory hash differs')
    with tarfile.open(snapshot) as source:
        members = source.getmembers()
        paths(members)
    out.mkdir(mode=0o700, exist_ok=False)
    tree = out / 'tree'
    tree.mkdir(mode=0o700)
    subprocess.run(['tar', '--extract', '--gzip', '--same-owner', '--preserve-permissions', '--acls', '--xattrs', '--xattrs-include=*',
                    '--delay-directory-restore', '--file', str(snapshot), '--directory', str(tree)], check=True)
    expected = json.loads(inventory_path.read_text())
    current = verify_inventory(tree / NAMESPACE, expected)
    baseline = factory_reference(factory)
    unchanged = [name for name, item in current.items() if name in baseline and content(item) == baseline[name]]
    mutable = sorted(set(current) - set(unchanged))
    removed = sorted(set(baseline) - set(current))
    for name, data in [('state-files.json', current), ('factory-reference.json', baseline),
                       ('mutable-overlay.json', dict(namespace=NAMESPACE, payload=mutable, removed_factory_paths=removed,
                                                     authoritative_roots=['home', 'src', '.six-tools'],
                                                     full_snapshot_sha256=receipt['archive_sha256']))]:
        (out / name).write_text(json.dumps(data, indent=2, sort_keys=True) + '\n')
    archive = out / 'mutable-overlay.tar.gz'
    selected = b'\0'.join(os.fsencode(NAMESPACE + '/' + name) for name in mutable) + b'\0'
    subprocess.run(['tar', '--create', '--format=pax', '--numeric-owner', '--acls', '--xattrs', '--sparse',
                    '--no-recursion', '--null', '--directory', str(tree), '--files-from=-',
                    '--use-compress-program=gzip -1 -n', '--file', str(archive)], input=selected, check=True)
    if inventory(tree / NAMESPACE) != current:
        raise ValueError('captured tree changed during offline preparation')
    result = dict(passed=True, preserved_current_USB_state=True, namespace=NAMESPACE,
                  snapshot_sha256=receipt['archive_sha256'], export_receipt_sha256=digest(receipt_path),
                  export_inventory_sha256=receipt['inventory_sha256'],
                  state_files_sha256=digest(out / 'state-files.json'),
                  factory_reference_sha256=digest(out / 'factory-reference.json'),
                  mutable_overlay_sha256=digest(archive), mutable_overlay_bytes=archive.stat().st_size,
                  mutable_entries=len(mutable), unchanged_factory_entries=len(unchanged),
                  changed_or_added_factory_entries=sum(name.split('/')[0] in FACTORY_ROOTS for name in mutable),
                  removed_factory_entries=len(removed), total_entries=len(current),
                  total_regular_bytes=sum(v['bytes'] for v in current.values() if v['type'] == 'file'),
                  no_user_file_rewritten=True, physical_installed=False)
    (out / 'state.json').write_text(json.dumps(result, indent=2) + '\n')
    return result


def main():
    p = argparse.ArgumentParser(description=__doc__)
    for name in ['snapshot', 'receipt', 'inventory', 'factory', 'out']:
        p.add_argument('--' + name, type=Path, required=True)
    a = p.parse_args()
    print(json.dumps(prepare(a.snapshot, a.receipt, a.inventory, a.factory, a.out)), flush=True)


if __name__ == '__main__':
    main()
