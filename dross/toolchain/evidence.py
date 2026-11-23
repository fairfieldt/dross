"""Record the exact local overlay and runtime alongside VM results."""
import hashlib
import json
import subprocess
import tarfile


def snapshot(dross, out, image, command, *, paths=None, archive_source=True):
    if paths is None:
        paths = ['toolchain', 'user/rt', 'stage-image.py']
    files = sorted(set(subprocess.check_output(
        ['git', 'ls-files', '--cached', '--others', '--exclude-standard', '--',
         *paths], cwd=dross, text=True).splitlines()))
    hashes = {}
    for name in files:
        path = dross / name
        if path.is_file():
            hashes[name] = hashlib.sha256(path.read_bytes()).hexdigest()
    if archive_source:
        with tarfile.open(out / 'source.tar.gz', 'w:gz') as archive:
            for name in hashes:
                archive.add(dross / name, arcname=name)
    record = {
        'command': command,
        'source': subprocess.check_output(['git', 'rev-parse', 'HEAD'], cwd=dross, text=True).strip(),
        'rustc': subprocess.check_output(['rustc', '-Vv'], text=True),
        'executable_sha256': hashlib.sha256(image.read_bytes()).hexdigest(),
        'source_files': hashes,
    }
    if archive_source:
        record['source_snapshot_sha256'] = hashlib.sha256((out / 'source.tar.gz').read_bytes()).hexdigest()
    return record
