#!/usr/bin/env python3
"""Run the file-only test on enchilada. Invoke *under its gpuq lease*, on the USB host."""
import hashlib
import io
from pathlib import Path
import subprocess
import sys
import tarfile

from fixtures import CASES

HERE = Path(__file__).resolve().parent
SERIAL = '3563e30d'
BUNDLE = HERE.parents[2] / 'target/wake-replay/phone/bundle'
FILES = ['wake-replay', 'LICENSE.pocketsphinx', 'oscar.dict', 'silence.pcm',
         *[case + '.pcm' for case, _, _ in CASES],
         *['en-us/' + name for name in ('README', 'feat.params', 'mdef', 'means', 'noisedict',
                                        'sendump', 'transition_matrices', 'variances')]]


def main():
    payload = io.BytesIO()
    with tarfile.open(fileobj=payload, mode='w', format=tarfile.USTAR_FORMAT) as tar:
        # Explicit allowlist, regular files only. Do not send keys, a checkout or
        # anything else sharing the build directory. Set sane portable modes.
        for name in FILES:
            src = BUNDLE / name
            if src.is_symlink() or not src.is_file() or src.stat().st_size > 16 << 20:
                raise ValueError(f'invalid bundle member: {name}')
            b = src.read_bytes()
            entry = tarfile.TarInfo(name)
            entry.size, entry.mode = len(b), (0o700 if name == 'wake-replay' else 0o600)
            tar.addfile(entry, io.BytesIO(b))
    data = payload.getvalue()
    digest = hashlib.sha256(data).hexdigest()
    print(f'Serial {SERIAL}; replay bundle SHA-256 {digest}', flush=True)
    cmd = f'''set -e
umask 077
d=$(mktemp -d /tmp/wake-replay.XXXXXX)
trap 'cd /; rm -rf "$d"' EXIT
cd "$d"
cat > bundle.tar
h=$(sha256sum bundle.tar); test "${{h%% *}}" = '{digest}'
mkdir en-us; tar xf bundle.tar
./wake-replay
# Fail closed for missing model and malformed input, before any metadata event.
mv en-us model-off
if ./wake-replay >failure.log 2>&1; then exit 1; fi
grep -q 'decoder failure, no event' failure.log
if grep -q 'event=1' failure.log; then exit 1; fi
mv model-off en-us
printf x > phrase.pcm
if ./wake-replay >failure.log 2>&1; then exit 1; fi
grep -q 'invalid 16kHz s16le fixture length' failure.log
if grep -q 'event=1' failure.log; then exit 1; fi
echo 'missing-model and malformed-fixture controls passed'
'''
    key = Path.home() / '.config/dross/oneplus-6/phone-client'
    subprocess.run([sys.executable, HERE.parent / 'ssh6.py', SERIAL, key, cmd], input=data,
                   timeout=120, check=True)


if __name__ == '__main__':
    main()
