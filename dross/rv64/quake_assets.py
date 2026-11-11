"""Package Quake data for the existing read-only fsd RAM block service."""
import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile


def build(data, output):
    data, output = Path(data), Path(output)
    files = sorted(data.iterdir())
    if not (data / 'pak0.pak').is_file() or any(not f.is_file() or f.is_symlink() for f in files):
        raise ValueError('Quake data must contain pak0.pak and only regular files')
    if (data / 'pak0.pak').read_bytes()[:4] != b'PACK':
        raise ValueError('pak0.pak is not a Quake PAK')
    output.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=output.parent) as temporary:
        root = Path(temporary)
        (root / 'id1').mkdir()
        for file in files:
            shutil.copyfile(file, root / 'id1' / file.name)
        # Leave metadata room; no journal or mutable runtime state is needed.
        mib = max(16, (sum(f.stat().st_size for f in files) + (1 << 20) - 1) // (1 << 20) + 16)
        output.unlink(missing_ok=True)
        subprocess.run(['mke2fs', '-q', '-F', '-t', 'ext4', '-b', '4096',
                        '-O', '^has_journal,^orphan_file,^metadata_csum_seed',
                        '-E', 'lazy_itable_init=0', '-d', root, output, f'{mib}M'], check=True)
    subprocess.run(['e2fsck', '-fn', output], check=True)
    def artifact(path):
        return {'bytes': path.stat().st_size, 'sha256': hashlib.sha256(path.read_bytes()).hexdigest()}
    record = {'image': artifact(output), 'files': {'id1/' + f.name: artifact(f) for f in files},
              'runtime': 'read-only fsd over an immutable RAM block image; no NVMe writes'}
    output.with_suffix('.json').write_text(json.dumps(record, indent=2) + '\n')
    return output


def verify_pak(image, root_archive):
    """Compare actual readonly-image PAK bytes with the hosted RAM rootfs PAK.

    This has no ELF/architecture assumptions. debugfs is invoked read-only and
    returns bytes through stdout; no private file is extracted onto the host.
    """
    import tarfile
    image = Path(image)
    record = json.loads(image.with_suffix('.json').read_text())
    def identity(data):
        return {'bytes': len(data), 'sha256': hashlib.sha256(data).hexdigest()}
    actual_image = identity(image.read_bytes())
    if actual_image != record['image']:
        raise ValueError('asset image and its JSON identity differ')
    native = subprocess.run(['debugfs', '-R', 'cat id1/pak0.pak', str(image)],
                            check=True, stdout=subprocess.PIPE, stderr=subprocess.PIPE).stdout
    actual_native = identity(native)
    if len(native) < 12 or native[:4] != b'PACK' or actual_native != record['files']['id1/pak0.pak']:
        raise ValueError('actual image PAK and its JSON identity differ')
    with tarfile.open(root_archive) as archive:
        matches = [member for member in archive
                   if member.name.removeprefix('./') == 'root/quake/id1/pak0.pak']
        if len(matches) != 1 or not matches[0].isfile():
            raise ValueError('RAM rootfs must contain exactly one regular Quake PAK')
        hosted = archive.extractfile(matches[0]).read()
    actual_hosted = identity(hosted)
    if actual_native != actual_hosted:
        raise ValueError('native assets and hosted server PAK differ')
    return {'image': actual_image, 'image_pak': actual_native, 'rootfs_pak': actual_hosted,
            'matched': True, 'path': 'id1/pak0.pak'}


def audit(modules, root_archive, output):
    """Record the actual native/hosted ABI and the matched packaged PAK/runtime."""
    import struct
    import sys
    import tarfile
    import fetch_tools
    sys.path.insert(0, str(Path(__file__).resolve().parents[1] / 'toolchain'))
    from elf import check
    def elf(data, name):
        record = fetch_tools.elf_record(data, name)
        if record is None:
            raise ValueError('expected RV64 ELF: ' + name)
        flags = struct.unpack_from('<I', data, 48)[0]
        if flags & 6 != 4:
            raise ValueError('expected RV64 double-float ABI: ' + name)
        return dict(record, flags=flags, sha256=hashlib.sha256(data).hexdigest(), bytes=len(data))
    images = {}
    for name in ['oscar-quake-wgpu', 'oscar-quake-session']:
        check(modules[name], 'riscv64')
        images[name] = elf(modules[name].read_bytes(), name)
    for name in ['oscar-wgpu-service', 'oscar-quakeserver']:
        images[name] = elf(modules[name].read_bytes(), name)
        if images[name]['interpreter'] != '/lib/ld-musl-riscv64.so.1':
            raise ValueError('hosted image loader mismatch: ' + name)
    root = {}
    with tarfile.open(root_archive) as archive:
        for member in archive:
            name = member.name.removeprefix('./')
            if member.isfile() and (name.startswith('usr/lib/') and '.so' in name or name == 'lib/ld-musl-riscv64.so.1'):
                data = archive.extractfile(member).read()
                if data.startswith(b'\x7fELF'):
                    root[name] = elf(data, name)
    assets = json.loads(modules['quake-assets'].with_suffix('.json').read_text())
    pak_identity = verify_pak(modules['quake-assets'], root_archive)
    record = {'images': images, 'build_runtime': root, 'assets': assets, 'pak_identity': pak_identity,
              'ram_runtime_packaged': 'rootfs.tar' in modules,
              'disk_runtime_audit_required': 'nvme-root' in modules,
              'source': os.environ.get('DROSS_SOURCE_SHA'), 'backend': 'gles',
              'gpu_delegation': 'launcher and native session each mint fresh protocol::gpu::connections',
              'qualification': 'packaging/ABI only; physical rendering and input require board acceptance'}
    output.write_text(json.dumps(record, indent=2) + '\n')
