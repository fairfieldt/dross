"""Verified Pi dependencies on the desktop data volume; no account provisioning."""
import hashlib
import io
import json
import posixpath
import re
import tarfile
from pathlib import Path, PurePosixPath

LOCKS = Path(__file__).resolve().parents[2] / 'linux/pi'
ROOTS = ('opt/pi', 'usr/bin/pi', 'usr/bin/webb3-daemon')
CONTENTS = {'native', 'node_modules', 'webb3-daemon', 'webb3.ts', 'node', 'build.json'}


def digest(path):
    with path.open('rb') as stream:
        return hashlib.file_digest(stream, 'sha256').hexdigest()


class PiRuntime:
    def __init__(self, path, sha256):
        self.path = Path(path).resolve(strict=True)
        if not re.fullmatch('[0-9a-f]{64}', sha256 or ''):
            raise ValueError('Pi runtime needs its recorded SHA-256')
        if not self.path.is_file() or digest(self.path) != sha256:
            raise ValueError('Pi runtime checksum mismatch')
        self.sha256 = sha256
        with tarfile.open(self.path) as archive:
            members = archive.getmembers()
            if not 1 <= len(members) <= 50000 or sum(m.size for m in members) > 512 << 20:
                raise ValueError('Pi runtime exceeds package bounds')
            names = set()
            links = set()
            for member in members:
                name = member.name.rstrip('/')
                parts = PurePosixPath(name).parts
                if (not parts or name.startswith('/') or '..' in parts or
                        str(PurePosixPath(name)) != name or name in names or
                        not (name in ROOTS or name.startswith('opt/pi/'))):
                    raise ValueError('unexpected Pi runtime path: ' + name)
                if name.startswith('opt/pi/') and parts[2] not in CONTENTS:
                    raise ValueError('unexpected Pi runtime content: ' + name)
                if not (member.isfile() or member.isdir() or member.issym()):
                    raise ValueError('unsupported Pi runtime entry: ' + name)
                names.add(name)
                if member.issym():
                    target = posixpath.normpath(posixpath.join(posixpath.dirname(name), member.linkname))
                    if member.linkname.startswith('/') or not target.startswith('opt/pi/'):
                        raise ValueError('Pi runtime link escapes package: ' + name)
                    links.add(name)
            for name in names:
                if any(str(parent) in links for parent in PurePosixPath(name).parents):
                    raise ValueError('Pi runtime contains a symlink parent: ' + name)
            required = {'opt/pi/build.json', 'opt/pi/node', 'opt/pi/native/usr/bin/node',
                        'opt/pi/webb3-daemon', 'opt/pi/webb3.ts',
                        'opt/pi/node_modules/@earendil-works/pi-coding-agent/dist/bundle/cli.js',
                        'usr/bin/pi', 'usr/bin/webb3-daemon'}
            if not required.issubset(names):
                raise ValueError('Pi runtime is incomplete')
            build = archive.getmember('opt/pi/build.json')
            if not build.isfile() or build.size > 16384:
                raise ValueError('invalid Pi runtime metadata')
            self.build = json.load(archive.extractfile(build))
            for key, filename in [('npmLockSha256', 'package-lock.json'), ('alpineLockSha256', 'packages.lock')]:
                if self.build.get(key) != digest(LOCKS / filename):
                    raise ValueError('Pi runtime does not match ' + filename)
            node = archive.getmember('opt/pi/native/usr/bin/node')
            if not node.isfile():
                raise ValueError('Pi runtime needs a regular Node executable')
            with archive.extractfile(node) as stream:
                elf = stream.read(20)
            if elf[:6] != b'\x7fELF\x02\x01' or elf[18:20] != b'\x3e\x00':
                raise ValueError('Pi runtime needs x86_64 Linux Node')
            self.record = {'sha256': sha256, 'package': self.build, 'members': len(members),
                           'unpacked_bytes': sum(m.size for m in members), 'data_path': '/data/opt/pi',
                           'data_archive': 'pi-runtime-data.tar'}

    def install(self, tree):
        """Add only package-owned paths; never replace an installation or home."""
        tree = Path(tree)
        if tree.is_symlink():
            raise ValueError('Pi data tree is a symlink')
        for name in ROOTS:
            path = tree / name
            if path.exists() or path.is_symlink():
                raise ValueError('Pi destination already exists: ' + name)
            for parent in path.parents:
                if parent == tree:
                    break
                if parent.is_symlink() or (parent.exists() and not parent.is_dir()):
                    raise ValueError('invalid Pi destination parent: ' + str(parent))
        if digest(self.path) != self.sha256:
            raise ValueError('Pi runtime changed after validation')
        with tarfile.open(self.path) as archive:
            archive.extractall(tree, filter='data')
        if digest(self.path) != self.sha256:
            raise ValueError('Pi runtime changed during extraction')

    def add_root(self, archive):
        """The boot RAM archive contains links and tiny entrypoints, not dependencies."""
        existing = {m.name: m for m in archive.getmembers()}

        def parents(name):
            if name == '.':
                return
            parents(str(PurePosixPath(name).parent))
            if name in existing:
                if not existing[name].isdir():
                    raise ValueError('invalid Pi root parent: ' + name)
                return
            info = tarfile.TarInfo(name)
            info.type, info.mode = tarfile.DIRTYPE, 0o755
            archive.addfile(info)
            existing[name] = info

        for name in ROOTS:
            if name in existing or any(p.startswith(name + '/') for p in existing):
                raise ValueError('Pi root destination already exists: ' + name)
            parents(str(PurePosixPath(name).parent))
            info = tarfile.TarInfo(name)
            if name == 'opt/pi':
                info.type, info.linkname, info.mode = tarfile.SYMTYPE, '/data/opt/pi', 0o777
                archive.addfile(info)
            else:
                command = PurePosixPath(name).name
                body = entrypoint(command)
                info.mode, info.size = 0o755, len(body)
                archive.addfile(info, io.BytesIO(body))
            existing[name] = info


def entrypoint(command):
    if command not in ('pi', 'webb3-daemon'):
        raise ValueError('unknown Pi entrypoint')
    state = ('  export WEBB3_STATE_DIR="${WEBB3_STATE_DIR:-/data/home/.local/state/webb3}"\n'
             if command == 'webb3-daemon' else '')
    return ('#!/bin/sh\n'
            'if [ "${HOME:-/root}" = /root ]; then\n'
            '  export PI_CODING_AGENT_DIR="${PI_CODING_AGENT_DIR:-/data/home/.pi/agent}"\n'
            + state + 'fi\nexec /data/usr/bin/' + command + ' "$@"\n').encode()
