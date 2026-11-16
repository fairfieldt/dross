"""A copy of everything readable on hallow's /system, kept on this host while a test may damage it.

The copy is one tar plus each file's SHA-256 as hallow read it, both 0600 in ~/.config/dross/hallow-system-backup/
(0700), never in results or a log. A copy is only taken if every file in the tar hashes as it did on hallow.
`ssh(command, timeout=, stdin=, address=)` is the caller's, returning (host, CompletedProcess) or (None, None).
"""
import hashlib
import io
import json
import os
from pathlib import Path
import re
import tarfile
import time

BACKUP = Path.home() / '.config/dross/hallow-system-backup'
# Every regular file under /system with its hash, one `HASH  ./path` line each; unreadable ones fail on stderr.
HASHES = "cd /system && find . -xdev -type f | while IFS= read -r f; do sha256sum \"$f\"; done"


def hashes(ssh, host):
    """{path: sha256} for every file sha256sum read on /system, and the stderr naming the ones it couldn't."""
    _, out = ssh(HASHES, timeout=300, address=host)
    if out is None:
        raise RuntimeError('no answer listing /system')
    found = {}
    for line in out.stdout.decode(errors='replace').splitlines():
        m = re.match(r'([0-9a-f]{64})\s+(\S.*)$', line)
        if m:
            found[os.path.normpath(m.group(2))] = m.group(1)
    return found, out.stderr.decode(errors='replace')


def compare(expected, found):
    """Paths whose hash differs or that are missing, and paths that weren't there before."""
    wrong = sorted(p for p, h in expected.items() if found.get(p) != h)
    return wrong, sorted(set(found) - set(expected))


class Copy:
    def __init__(self, tar, sums, expected):
        self.tar, self.sums, self.expected = tar, sums, expected

    def restore(self, ssh, host):
        """Puts the files back and syncs; the paths that then differ from the copy, or None if hallow didn't answer."""
        _, put = ssh('cd /system && tar -xf - && sync', stdin=self.tar.read_bytes(), timeout=600, address=host)
        if put is None or put.returncode != 0:
            return None
        return compare(self.expected, hashes(ssh, host)[0])[0]

    def delete(self):
        self.tar.unlink(missing_ok=True)
        self.sums.unlink(missing_ok=True)


def back_up(ssh, host, record):
    """Copies /system off; notes files, unreadable ones and sizes in `record` (no hashes, no contents)."""
    BACKUP.mkdir(parents=True, exist_ok=True)
    BACKUP.chmod(0o700)
    expected, unreadable = hashes(ssh, host)
    record['files'] = sorted(expected)
    record['unreadable'] = unreadable.strip().splitlines()[:40]
    _, out = ssh('cd /system && tar -cf - .', timeout=600, address=host)
    if out is None or not out.stdout:
        raise RuntimeError("couldn't copy /system off")
    copied = {}
    with tarfile.open(fileobj=io.BytesIO(out.stdout)) as tar:
        for member in tar:
            if member.isfile():
                copied[os.path.normpath(member.name)] = hashlib.sha256(tar.extractfile(member).read()).hexdigest()
    wrong, extra = compare(expected, copied)
    record['backup'] = {'files': len(copied), 'bytes': len(out.stdout), 'wrong_or_missing': wrong, 'extra': extra}
    if wrong:
        raise RuntimeError(f'the copy on this host differs from /system for {len(wrong)} files')
    stamp = time.strftime('%Y%m%dT%H%M%S')
    paths = BACKUP / f'system-{stamp}.tar', BACKUP / f'system-{stamp}.sha256.json'
    for path, data in zip(paths, (out.stdout, json.dumps(expected, indent=1).encode())):
        fd = os.open(path, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600)
        with os.fdopen(fd, 'wb') as f:
            f.write(data)
    return Copy(*paths, expected)
