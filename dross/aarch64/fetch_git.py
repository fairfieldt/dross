"""Pinned Alpine AArch64 Git and its shared-library closure, never executed on the host."""
import hashlib
import json
from pathlib import Path, PurePosixPath
import tarfile
import urllib.request

MIRROR = 'https://dl-cdn.alpinelinux.org/alpine/v3.24/main/aarch64'
LOCK = Path(__file__).with_name('git-aarch64.lock')


def regular_record(data, name):
    if data[:4] == b'\x7fELF' and (data[:6] != b'\x7fELF\x02\x01' or int.from_bytes(data[18:20], 'little') != 183):
        raise ValueError(f'{name}: expected AArch64 ELF64 little-endian')
    return {'bytes': len(data), 'sha256': hashlib.sha256(data).hexdigest(),
            **({'elf_machine': 183} if data[:4] == b'\x7fELF' else {})}


def fetch(out):
    out.mkdir(parents=True, exist_ok=True)
    lock = json.loads(LOCK.read_text())
    manifest = {'architecture': 'aarch64', 'mirror': MIRROR, 'packages': lock, 'files': {}}
    target = out / 'git.tar'
    temporary = target.with_suffix('.partial')
    with tarfile.open(temporary, 'w', format=tarfile.PAX_FORMAT) as packed:
        for name, expected in sorted(lock.items()):
            filename = f"{name}-{expected['version']}.apk"
            archive = out / filename
            if not archive.exists():
                partial = archive.with_suffix('.partial')
                with urllib.request.urlopen(f'{MIRROR}/{filename}', timeout=120) as response:
                    partial.write_bytes(response.read())
                partial.replace(archive)
            raw = archive.read_bytes()
            if len(raw) != expected['bytes'] or hashlib.sha256(raw).hexdigest() != expected['sha256']:
                raise ValueError(f'{filename}: checksum/size mismatch')
            with tarfile.open(archive, 'r:gz', ignore_zeros=True) as apk:
                for member in apk:
                    path = PurePosixPath(member.name)
                    if member.name.startswith('.'):
                        continue  # APK signature/control, not guest files.
                    if path.is_absolute() or '..' in path.parts:
                        raise ValueError(f'{filename}: unsafe path {member.name}')
                    if not (member.isdir() or member.isfile() or member.issym() or member.islnk()):
                        raise ValueError(f'{filename}: unsupported file type {member.name}')
                    data = apk.extractfile(member) if member.isfile() else None
                    if data is not None:
                        manifest['files'][member.name] = regular_record(data.read(), member.name)
                        data.seek(0)
                    else:
                        manifest['files'][member.name] = {'type': 'directory' if member.isdir() else 'link',
                                                        'target': member.linkname}
                    member.pax_headers = {}
                    packed.addfile(member, data)
    temporary.replace(target)
    manifest['archive'] = regular_record(target.read_bytes(), 'git.tar')
    (out / 'manifest.json').write_text(json.dumps(manifest, indent=2) + '\n')
    return target, manifest
