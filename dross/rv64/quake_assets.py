"""Package Quake data for the existing read-only fsd RAM block service."""
import hashlib
import json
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
