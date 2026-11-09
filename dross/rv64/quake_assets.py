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
        pak = archive.extractfile('root/quake/id1/pak0.pak').read()
    assets = json.loads(modules['quake-assets'].with_suffix('.json').read_text())
    if hashlib.sha256(pak).hexdigest() != assets['files']['id1/pak0.pak']['sha256']:
        raise ValueError('native assets and hosted server PAK differ')
    record = {'images': images, 'build_runtime': root, 'assets': assets,
              'ram_runtime_packaged': 'rootfs.tar' in modules,
              'disk_runtime_audit_required': 'nvme-root' in modules,
              'source': os.environ.get('DROSS_SOURCE_SHA'), 'backend': 'gles',
              'gpu_delegation': 'launcher and native session each mint fresh protocol::gpu::connections',
              'qualification': 'packaging/ABI only; physical rendering and input require board acceptance'}
    output.write_text(json.dumps(record, indent=2) + '\n')
