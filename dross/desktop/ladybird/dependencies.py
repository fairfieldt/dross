#!/usr/bin/env python3
"""Authenticated, reproducible source preparation for native Ladybird libraries."""
import hashlib
import functools
import importlib.util
import json
import datetime
from pathlib import Path
import shutil
import subprocess
import sys
import tarfile
import tempfile

HERE = Path(__file__).resolve().parent
SHA256_LOCK = HERE / 'inputs-sha256.json'
_pinned_spec = importlib.util.spec_from_file_location('ladybird_pinned_inputs', HERE.parents[1] / 'tools/pinned.py')
pinned = importlib.util.module_from_spec(_pinned_spec)
_pinned_spec.loader.exec_module(pinned)


@functools.lru_cache(maxsize=None)
def native_toolchain_identity():
    """Inputs hidden behind the stable native compiler wrapper command."""
    sdk = Path(__file__).resolve().parents[2] / 'toolchain'
    files = [sdk / 'mesa/compiler.py', sdk / 'mesa/gpu_namespace.py']
    files += sorted(path for path in (sdk / 'c-runtime/include').rglob('*') if path.is_file())
    zig = Path(shutil.which('zig')).resolve()
    with zig.open('rb') as stream:
        zig_digest = hashlib.file_digest(stream, 'sha256').hexdigest()
    return {'sdk_files': {str(path.relative_to(sdk)): hashlib.sha256(path.read_bytes()).hexdigest() for path in files},
            'zig': {'path': str(zig), 'sha256': zig_digest,
                    'version': subprocess.check_output([str(zig), 'version'], text=True).strip()},
            'python': {'path': sys.executable, 'version': sys.version}}


def native_toolchain_hash():
    return hashlib.sha256(json.dumps(native_toolchain_identity(), sort_keys=True).encode()).hexdigest()


def native_toolchain_flag():
    # Build systems hash commands but do not follow our Python compiler wrapper's
    # imports or SDK headers. The unused definition gives those inputs an edge.
    return '-DDROSS_NATIVE_TOOLCHAIN_ID=0x' + native_toolchain_hash()[:16]


def prepare_cmake_cache(directory):
    """Refresh capability probes when the native compiler changes, retaining logs."""
    directory = Path(directory)
    stamp = directory / 'native-compiler-identity.json'
    key = {'toolchain': native_toolchain_hash(),
           'cmake': subprocess.check_output(['cmake', '--version'], text=True).strip()}
    if stamp.is_file() and json.loads(stamp.read_text()) == key:
        return [], stamp, key
    if not (directory / 'CMakeCache.txt').exists() and not (directory / 'CMakeFiles').exists():
        return [], stamp, key
    repo = Path(__file__).resolve().parents[3]
    common = Path(subprocess.check_output(['git', 'rev-parse', '--git-common-dir'], cwd=repo, text=True).strip())
    primary = (repo / common).resolve().parent
    evidence = primary / 'results/ladybird/build-cache' / (datetime.datetime.now(datetime.UTC).strftime('%Y%m%dT%H%M%S%fZ') + '-' + directory.name)
    evidence.mkdir(parents=True)
    for path in sorted(directory.rglob('*')):
        if path.is_file() and (path.suffix == '.log' or path.name in ['CMakeConfigureLog.yaml', 'CMakeCache.txt']):
            target = evidence / path.relative_to(directory)
            target.parent.mkdir(parents=True, exist_ok=True)
            shutil.copy2(path, target)
    (evidence / 'reset.json').write_text(json.dumps({'build_directory': str(directory),
        'previous': json.loads(stamp.read_text()) if stamp.is_file() else None, 'current': key}, indent=2) + '\n')
    print('Preserved CMake configuration before compiler reset:', evidence, flush=True)
    return ['--fresh'], stamp, key


def publish_tree(source, destination):
    """Publish complete prepared files atomically, keeping identical mtimes.

    Consumers may compile against the published include tree concurrently. Do
    not temporarily replace its native headers with unpatched upstream files.
    """
    source, destination = Path(source), Path(destination)
    destination.mkdir(parents=True, exist_ok=True)
    for path in sorted(source.rglob('*')):
        target = destination / path.relative_to(source)
        if path.is_symlink():
            if target.is_symlink() and target.readlink() == path.readlink():
                continue
            with tempfile.TemporaryDirectory(dir=target.parent) as temporary:
                link = Path(temporary) / 'link'
                link.symlink_to(path.readlink())
                link.replace(target)
        elif path.is_dir():
            target.mkdir(parents=True, exist_ok=True)
        elif not target.is_file() or target.is_symlink() or path.read_bytes() != target.read_bytes():
            with tempfile.NamedTemporaryFile(dir=target.parent, delete=False) as temporary:
                replacement = Path(temporary.name)
            try:
                shutil.copy2(path, replacement)
                replacement.replace(target)
            finally:
                replacement.unlink(missing_ok=True)
    return destination


def fetch(url, archive, checksum):
    """Use the shared input store without accepting changed local archives.

    Existing upstream SHA-512 pins remain mandatory. Their additional SHA-256
    lock addresses the same authenticated bytes in Dross's shared input store.
    """
    archive = Path(archive)
    archive.parent.mkdir(parents=True, exist_ok=True)
    if len(checksum) not in (64, 128) or any(c not in '0123456789abcdef' for c in checksum):
        raise ValueError('Expected a pinned SHA-256 or SHA-512 checksum')
    algorithm = 'sha512' if len(checksum) == 128 else 'sha256'
    sha256, size = checksum, None
    if algorithm == 'sha512':
        entries = json.loads(SHA256_LOCK.read_text())['inputs']
        matches = [entry for entry in entries if entry['sha512'] == checksum]
        if len(matches) != 1:
            raise ValueError(f'Missing or duplicate SHA-256 lock for SHA-512 {checksum}')
        sha256, size = matches[0]['sha256'], matches[0]['bytes']
    def digest(path):
        with path.open('rb') as stream:
            return hashlib.file_digest(stream, algorithm).hexdigest()
    if archive.is_symlink() or (archive.exists() and not archive.is_file()):
        raise ValueError(f'{archive}: expected a regular archive')
    if archive.exists():
        if digest(archive) != checksum or pinned.file_sha256(archive) != sha256 or (size is not None and archive.stat().st_size != size):
            raise ValueError(f'{archive}: checksum mismatch')
        pinned.add(archive, sha256)
        return archive
    # The shared downloader verifies its SHA-256 pin before publication here.
    # A distinct staging path also supports concurrent architecture builds.
    with tempfile.TemporaryDirectory(prefix=archive.name + '.', dir=archive.parent) as directory:
        temporary = Path(directory) / archive.name
        pinned.fetch(url, sha256, temporary, size=size)
        if digest(temporary) != checksum:
            raise ValueError(f'{url}: checksum mismatch')
        temporary.replace(archive)
    return archive


def unpack(archive, destination, prefix='', patches=()):
    """Recreate from verified bytes, retaining mtimes of unchanged inputs."""
    destination = Path(destination)
    destination.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=destination.parent) as temporary:
        staging = Path(temporary)
        with tarfile.open(archive) as packed:
            for member in packed.getmembers():
                if not member.name.startswith(prefix):
                    continue
                member.name = member.name[len(prefix):]
                if member.name:
                    packed.extract(member, staging, filter='data')
        for patch in patches:
            subprocess.run(['patch', '--batch', '--fuzz=0', '--no-backup-if-mismatch', '-p1', '-d', str(staging),
                            '-i', str(Path(patch).resolve())], check=True)
        for source in sorted(staging.rglob('*')):
            target = destination / source.relative_to(staging)
            if source.is_symlink():
                if target.is_symlink() and target.readlink() == source.readlink():
                    continue
                target.unlink(missing_ok=True)
                target.symlink_to(source.readlink())
            elif source.is_dir():
                target.mkdir(parents=True, exist_ok=True)
            elif not target.is_file() or target.is_symlink() or source.read_bytes() != target.read_bytes():
                if target.is_symlink():
                    target.unlink()
                shutil.copyfile(source, target)
                shutil.copymode(source, target)
    return destination
