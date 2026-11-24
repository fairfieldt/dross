#!/usr/bin/env python3
"""Package a one-shot, file-only Browser check inside a finite OnePlus 6 RAM image.

Host tool only. Requires a clean, matching preserve-disk shell build. No SSH, remote
staging, slot change or installer. The command and both utterances travel with init.
"""
import argparse
import hashlib
import importlib.util
import io
import json
import os
from pathlib import Path
import sys
import tarfile
import time

PHONE = Path(__file__).resolve().parents[1]
sys.path[:0] = [str(PHONE), str(PHONE.parent / 'rv64')]
import abl_sim
import mkboot
import pack

spec = importlib.util.spec_from_file_location('inspect_probe', PHONE / 'browser-probe.py')
probe = importlib.util.module_from_spec(spec)
spec.loader.exec_module(probe)

MODEL = ('README', 'feat.params', 'mdef', 'means', 'noisedict', 'sendump', 'transition_matrices', 'variances')
FILES = ('wake-replay', 'LICENSE.pocketsphinx', 'oscar.dict', 'browser.kws', 'negated.pcm',
         'browser-samantha.pcm', *('en-us/' + n for n in MODEL))
CHECK = 'check /bin/busybox 0 sh /voice-check/check.sh'


def configuration(conf):
    lines = conf.splitlines()
    for prefix in ('service /usr/sbin/dropbear ', 'native tcp6-relay '):
        matches = [s for s in lines if s.startswith(prefix)]
        if len(matches) != 1:
            raise ValueError(f'expected one {prefix}')
        lines.remove(matches[0])
    # Do not choose a shipped replacement for any of the audited image's services.
    lines = [' '.join(w for w in s.split() if not w.startswith('%shipped=')) for s in lines]
    if lines.count('wait fsready 60000') != 1 or lines[-3:] not in (
        ['wait usbdone 192000', 'sleep 300', 'reboot'],
        ['wait-session usbdone 192000', 'sleep 300', 'reboot'],
    ):
        raise ValueError('unexpected filesystem readiness or shutdown')
    lines[lines.index('wait fsready 60000')] = 'require fsready 60000 7265616479'
    lines[-3:-3] = ['sleep 1200', 'check-timeout 60000', CHECK]
    return '\n'.join(lines) + '\n'


def archive(root, fixtures, run_id):
    # Copy and extend the archive in memory; do not extract paths into the host or follow links.
    buf = io.BytesIO(root)
    with tarfile.open(fileobj=buf, mode='a', format=tarfile.USTAR_FORMAT) as t:
        if any(n.split('/')[0] == 'voice-check' for n in t.getnames()):
            raise ValueError('already has a voice check')
        def add(name, data, mode):
            info = tarfile.TarInfo('voice-check/' + name)
            info.size, info.mode = len(data), mode
            t.addfile(info, io.BytesIO(data))
        for name in FILES:
            path = fixtures / name
            if path.is_symlink() or not path.is_file() or not 0 < path.stat().st_size <= 16 << 20:
                raise ValueError(f'bad fixture: {name}')
            add(name, path.read_bytes(), 0o755 if name == 'wake-replay' else 0o444)
        script = f'''set -eu
cd /voice-check
echo OSCAR_FILE_CHECK_{run_id}
s=0; ./wake-replay --check-browser <negated.pcm || s=$?
test "$s" = 3
echo VOICE_NEGATIVE_REJECTED
echo VOICE_POSITIVE_BEGIN
./wake-replay --open-browser <browser-samantha.pcm
echo VOICE_ACK_RETURNED
'''
        add('check.sh', script.encode(), 0o444)
    return buf.getvalue()


def prepare(image, record, fixtures, dest):
    if not record['worktree_clean']:
        raise ValueError('base record does not name a clean build')
    probe.inspect(image, record)
    loaded = abl_sim.load(image.read_bytes(), 8)
    m = pack.unpack(loaded.ramdisk)
    parent_epoch = m['boot-epoch']
    tag = os.urandom(8).hex()
    m['rootfs.tar'] = archive(m['rootfs.tar'], fixtures, tag)
    m['init.conf'] = configuration(m['init.conf'].decode()).encode()
    m['entropy.seed'] = os.urandom(32)
    m['boot-epoch'] = str(int(time.time())).encode()
    if m['boot-epoch'] == parent_epoch:
        raise ValueError('build in a new second')
    bundle = pack.deflate(pack.encode(m.items()))
    data = mkboot.build(loaded.image, loaded.appended_dtb, bundle)
    if len(data) > 64 << 20:
        raise ValueError('image exceeds OnePlus 6 limit')
    actual = abl_sim.load(data, 8)
    if (actual.image, actual.appended_dtb, actual.ramdisk) != (loaded.image, loaded.appended_dtb, bundle):
        raise ValueError('packed image roundtrip failed')
    result = dict(record, config=m['init.conf'].decode(), file_check=tag, parent_image=record['artifacts'][image.name],
                  scope='Finite read-only file-driven Browser launch. No radio service, SSH server or microphone.')
    result['artifacts'] = dict(record['artifacts'])
    for name, blob in [('dross-enchilada.img', data), ('native.bundle', bundle), *[(k, m[k]) for k in ('init.conf', 'rootfs.tar')]]:
        result['artifacts'][name] = {'bytes': len(blob), 'sha256': hashlib.sha256(blob).hexdigest()}
    dest.mkdir(parents=True, exist_ok=False)
    target = dest / 'dross-enchilada.img'
    target.write_bytes(data)
    epoch = probe.inspect(target, result)
    (dest / 'phone.json').write_text(json.dumps(result, indent=1) + '\n')
    print(f'Image epoch {epoch}, check {tag}, {len(data)} bytes. No phone contact.')


if __name__ == '__main__':
    p = argparse.ArgumentParser(description=__doc__)
    for k in ('image', 'record', 'fixtures', 'out'):
        p.add_argument('--'+k, required=True, type=Path)
    a = p.parse_args()
    prepare(a.image, json.loads(a.record.read_bytes()), a.fixtures, a.out)
