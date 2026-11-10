"""Preserved-data Pi transaction. PiRuntime is supplied from the canonical builder."""
import hashlib
import json
import os
from pathlib import Path
import shutil
import stat
import subprocess
import sys
import tarfile

ROOTS = ('opt/pi', 'usr/bin/pi', 'usr/bin/webb3-daemon')
PROTECTED = ('home', 'root', 'models', 'trashcan', 'var')


def digest(path):
    with path.open('rb') as stream: return hashlib.file_digest(stream,'sha256').hexdigest()


def protected(tree):
    """Compare unrelated metadata; package allowlists enforce the write boundary."""
    result = {}
    for name in PROTECTED:
        root = tree/name; h = hashlib.sha256(); files = 0; size = 0
        def visit(path):
            nonlocal files,size
            info = path.lstat(); kind = stat.S_IFMT(info.st_mode)
            record = [str(path.relative_to(root)),info.st_ino,info.st_mode,info.st_uid,info.st_gid,info.st_mtime_ns,info.st_ctime_ns]
            if stat.S_ISLNK(info.st_mode): record += ['link',os.readlink(path)]
            elif stat.S_ISREG(info.st_mode):
                files += 1; size += info.st_size; record += [info.st_size]
            h.update(json.dumps(record,separators=(',',':')).encode()+b'\n')
            if kind == stat.S_IFDIR:
                for child in sorted(path.iterdir()): visit(child)
        exists = root.exists() or root.is_symlink()
        if exists: visit(root)
        result[name] = {'present':exists,'files':files,'bytes':size,'metadata_sha256':h.hexdigest()}
    return result


def package_manifest(runtime):
    result = {}
    with tarfile.open(runtime.path) as archive:
        for member in archive:
            if member.isfile():
                with archive.extractfile(member) as stream: sha = hashlib.file_digest(stream,'sha256').hexdigest()
                result[member.name] = {'type':'file','bytes':member.size,'mode':member.mode & 0o777,'sha256':sha}
            elif member.issym(): result[member.name] = {'type':'link','target':member.linkname}
    return result


def verify_package(tree, expected):
    for name in ROOTS:
        for parent in (tree/name).parents:
            if parent == tree: break
            if parent.is_symlink() or not parent.is_dir(): raise ValueError('invalid installed Pi parent')
    actual = {}
    def visit(path):
        info = path.lstat(); name = str(path.relative_to(tree))
        if stat.S_ISLNK(info.st_mode): actual[name] = {'type':'link','target':os.readlink(path)}
        elif stat.S_ISREG(info.st_mode):
            actual[name] = {'type':'file','bytes':info.st_size,'mode':stat.S_IMODE(info.st_mode),'sha256':digest(path)}
        elif stat.S_ISDIR(info.st_mode):
            for child in sorted(path.iterdir()): visit(child)
        else: raise ValueError('unexpected Pi file type')
    for name in ROOTS: visit(tree/name)
    if actual != expected: raise ValueError('installed Pi package differs from immutable archive')


def verify_tree(runtime, tree):
    tree = Path(tree)
    if tree.is_symlink() or not tree.is_dir(): raise ValueError('invalid data root')
    before = protected(tree); expected = package_manifest(runtime)
    verify_package(tree,expected); after = protected(tree)
    if after != before: raise ValueError('protected data changed during package verification')
    return {'verified':True,'runtime':runtime.record,'package_files':len(expected),
            'package_manifest_sha256':hashlib.sha256(json.dumps(expected,sort_keys=True).encode()).hexdigest(),
            'protected_before':before,'protected_after':after,'protected_unchanged':True,
            'protected_check':'metadata-only','protected_contents_hashed':False,'package_contents_hashed':True}


def preflight(tree):
    if tree.is_symlink() or not tree.is_dir(): raise ValueError('invalid data root')
    for name in ROOTS:
        path = tree/name
        if path.exists() or path.is_symlink(): raise ValueError('Pi destination already exists: '+name)
        for parent in path.parents:
            if parent == tree: break
            if parent.is_symlink() or (parent.exists() and not parent.is_dir()):
                raise ValueError('invalid Pi destination parent')


def install_tree(runtime, tree, token):
    """Shared by identity-checked Indite and Deck mounts; never overwrite a package."""
    tree = Path(tree); preflight(tree)
    stage = tree/('.dross-pi-'+token)
    expected = package_manifest(runtime); before = protected(tree)
    stats = os.statvfs(tree)
    if stats.f_bavail*stats.f_frsize < runtime.record['unpacked_bytes']+(32 << 20): raise ValueError('insufficient Pi data space')
    stage.mkdir(mode=0o700); moved = []; parents = []
    try:
        runtime.install(stage); verify_package(stage,expected)
        if protected(tree) != before: raise ValueError('protected data changed during staging')
        preflight(tree)
        for name in ROOTS:
            destination = tree/name
            missing = []; parent = destination.parent
            while parent != tree and not parent.exists(): missing.append(parent); parent = parent.parent
            for parent in reversed(missing): parent.mkdir(mode=0o755); parents.append(parent)
            (stage/name).replace(destination); moved.append(name)
        verify_package(tree,expected)
        after = protected(tree)
        if after != before: raise ValueError('protected data changed during install')
        # Only empty staging directories are removed after a successful commit.
        for path in sorted(stage.rglob('*'),key=lambda p:len(p.parts),reverse=True): path.rmdir()
        stage.rmdir()
        return {'installed':True,'runtime':runtime.record,'package_files':len(expected),
                'package_manifest_sha256':hashlib.sha256(json.dumps(expected,sort_keys=True).encode()).hexdigest(),
                'protected_before':before,'protected_after':after,'protected_unchanged':True,
                'protected_check':'metadata-only','protected_contents_hashed':False,'package_contents_hashed':True}
    except BaseException:
        # The original destinations were absent. Move only our committed roots back.
        for name in reversed(moved):
            destination = stage/name; destination.parent.mkdir(parents=True,exist_ok=True)
            (tree/name).replace(destination)
        for parent in reversed(parents):
            if not any(parent.iterdir()): parent.rmdir()
        if protected(tree) != before: raise RuntimeError('protected data changed; keep controller custody')
        raise


def command(args, timeout=60):
    return subprocess.run(args,check=True,capture_output=True,text=True,timeout=timeout).stdout.strip()


def indite_volume():
    if command(['hostname']) != 'indite' or Path('/sys/class/dmi/id/product_name').read_text().strip() != 'MacPro6,1':
        raise ValueError('unexpected Indite identity')
    uuid = 'ae4d7674-36e6-44ff-ae43-a815af3a9299'
    device = Path('/dev/disk/by-uuid')/uuid; device = device.resolve(strict=True)
    if not stat.S_ISBLK(device.stat().st_mode): raise ValueError('data device is not a block device')
    for key,expected in [('UUID',uuid),('LABEL','oscar'),('TYPE','ext4')]:
        if command(['blkid','-s',key,'-o','value',str(device)]) != expected: raise ValueError('data filesystem identity changed')
    mounted = subprocess.run(['findmnt','-n','-S',str(device)],capture_output=True,timeout=15)
    if mounted.returncode != 1 or mounted.stdout: raise ValueError('data filesystem is already mounted')
    return device,uuid


def main():
    config = json.loads(sys.argv[1])
    if config['target'] != 'indite': raise ValueError('Deck uses its existing SD identity guard with install_tree')
    device,uuid = indite_volume()
    mode = config.get('mode','install')
    if mode not in ('install','verify'): raise ValueError('unknown Pi data operation')
    stats = os.statvfs('/run')
    if stats.f_bavail*stats.f_frsize < config['size']+(32<<20): raise ValueError('insufficient RAM staging space')
    ram = Path('/run')/('dross-pi-'+config['token']); ram.mkdir(mode=0o700)
    runtime_path = ram/'runtime.tar'; remaining = config['size']
    with runtime_path.open('xb') as stream:
        while remaining:
            data = sys.stdin.buffer.read(min(4<<20,remaining))
            if not data: raise ValueError('truncated Pi runtime input')
            stream.write(data); remaining -= len(data)
        stream.flush(); os.fsync(stream.fileno())
    if sys.stdin.buffer.read(1): raise ValueError('trailing Pi runtime input')
    if digest(runtime_path) != config['sha256']: raise ValueError('Pi runtime input hash mismatch')
    runtime = PiRuntime(runtime_path,config['sha256'])
    mount = ram/'data'; mount.mkdir(mode=0o700)
    options = ('rw' if mode=='install' else 'ro')+',nosuid,nodev,noexec,noatime'
    command(['mount','-t','ext4','-o',options,str(device),str(mount)],30)
    try:
        result = install_tree(runtime,mount,config['token']) if mode=='install' else verify_tree(runtime,mount)
        if mode=='install': command(['sync','-f',str(mount)],120)
    finally:
        command(['umount',str(mount)],60)
    result.update(target='indite',data_uuid=uuid,unmounted=True)
    # Immutable input remains retained at its original source; RAM copies can go.
    mount.rmdir(); runtime_path.unlink()
    for path in ram.iterdir(): path.unlink()
    ram.rmdir()
    print(json.dumps(result))


if __name__=='__main__': main()
