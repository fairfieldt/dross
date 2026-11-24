#!/usr/bin/env python3
"""`cargo xtask install deck` (tools/platform.py): replaces the EFI image on the Deck's microSD card from SteamOS.

install(config, image, source, out, ticket) runs inside the controller's gpuq deck run lease (and /tmp/deck.lock, which
the caller holds). It touches only the captured card's ESP file that the boot target's Dross entry names
(deck_boot_target.media_target): it reads the image there now into OUT/previous.EFI and checks that copy, writes the new
image beside it, checks its hash and renames it over the old one, and checks that every other ESP file and both GPT
copies are unchanged. The card's data partition is never opened for writing. SteamOS's EFI variables must be in their
idle form, without the Dross entry (deck_boot_target.idle_state), before and after: install never creates a boot entry.

config is the boot target (platforms.toml inputs.deck-boot-target, boot-target.json). The returned config adds what
deck_boot_target.py checks a session against: installed_efi_sha256 and native_source_commit."""
import json
import os
from pathlib import Path
import shlex
import subprocess
import time

import controller_identity
import deck_boot_target as boot
import deck_run
import run_manifest


def program(config, body, writable=False):
    """The verify-installed remote program (card identity, GPT, idle SD data, ESP mounted read-only) with `body` in
    place of its image check, against the idle EFI variables; writable mounts the ESP read-write and syncs it."""
    code = boot.remote_code(config, 'verify-installed')
    start = code.index('  image=mount/EFI_RELATIVE;')
    end = code.index('\n finally:subprocess.run', start)
    code = code[:start] + ''.join('  ' + line + '\n' for line in body.splitlines()).rstrip() + code[end:]
    code = code[:code.index('\nprint(json.dumps(dict(**report()')]
    idle = boot.idle_state(config['raw_base64'], config['dross_entry'])
    code = code.replace("assert raw()==cfg['raw_base64']", 'assert raw()==INSTALL_RAW')
    if writable:
        code = code.replace("'ro,nosuid,nodev,noexec'", "'rw,nosuid,nodev,noexec'")
        code = code.replace(" finally:subprocess.run(['umount'",
                            " finally:\n  subprocess.run(['sync','-f',str(mount)],check=True,timeout=60)\n  subprocess.run(['umount'")
    code += '''
block,numbers=identity()
fd=os.open('/dev/'+block.name,os.O_RDONLY|os.O_EXCL|os.O_NOFOLLOW)
try:
 a,b=tables()
 assert os.pread(fd,len(a),0)==a and os.pread(fd,len(b),(BLOCKS-33)*512)==b,'SD GPT changed'
finally:os.close(fd)
'''
    return 'INSTALL_RAW=' + repr(idle) + '\nimport sys,shutil\n' + code


# The image there now, to stdout; nothing if there is none (an earlier install stopped between its two steps).
BACKUP = """image=mount/EFI_RELATIVE
assert not image.is_symlink()
if image.exists():
 assert image.is_file()
 with image.open('rb') as stream:shutil.copyfileobj(stream,sys.stdout.buffer,4<<20)
sys.stdout.buffer.flush()"""

# The new image beside the old one, checked, then renamed over it; with too little room for both, the old one goes
# first (its copy is already checked on the controller).
REPLACE = """image=mount/EFI_RELATIVE
assert not image.is_symlink()
if OLD_SHA is None:assert not image.exists(),'an EFI image appeared since the backup'
else:assert image.is_file() and digest(image)==OLD_SHA,'previous EFI changed'
before={str(p.relative_to(mount)):dict(size=p.stat().st_size,sha256=digest(p)) for p in mount.rglob('*') if p.is_file() and p!=image}
temporary=image.with_name(image.name+'.install-new')
assert not temporary.exists(),'unfinished EFI installation exists'
free=os.statvfs(mount).f_bavail*os.statvfs(mount).f_frsize
old=image.stat().st_size if image.exists() else 0
assert free+old>NEW_SIZE+(16<<20),'insufficient ESP space'
if free<NEW_SIZE+(16<<20):image.unlink()
remaining=NEW_SIZE
with temporary.open('xb') as stream:
 while remaining:
  chunk=sys.stdin.buffer.read(min(4<<20,remaining));assert chunk,'truncated EFI input'
  stream.write(chunk);remaining-=len(chunk)
 assert not sys.stdin.buffer.read(1),'trailing EFI input'
 stream.flush();os.fsync(stream.fileno())
if digest(temporary)!=NEW_SHA:
 temporary.unlink();raise AssertionError('new EFI hash differs')
temporary.replace(image)
assert digest(image)==NEW_SHA
after={str(p.relative_to(mount)):dict(size=p.stat().st_size,sha256=digest(p)) for p in mount.rglob('*') if p.is_file() and p!=image}
assert before==after,'unrelated ESP files changed'
print(json.dumps(dict(installed=True,sha256=NEW_SHA,bytes=NEW_SIZE,unrelated_ESP_files=after,exact_GPT=True,data_partition_untouched=True)))"""


def remote(code, out, label, source=None, destination=None):
    command = deck_run.STEAMOS + [shlex.join(['sudo', '-n', 'python3', '-c', code])]
    with (out / (label + '.stderr')).open('xb') as errors:
        if destination:
            with destination.open('xb') as stream:
                result = subprocess.run(command, stdout=stream, stderr=errors, timeout=240)
        elif source:
            with (out / (label + '-producer.stderr')).open('xb') as producer_errors:
                producer = (subprocess.Popen(run_manifest.fetch_command(source), stdout=subprocess.PIPE,
                                             stderr=producer_errors) if run_manifest.remote(source) else None)
                stream = producer.stdout if producer else Path(source).open('rb')
                try:
                    result = subprocess.run(command, stdin=stream, stdout=subprocess.PIPE, stderr=errors, timeout=240)
                    stream.close()
                    if producer and producer.wait(timeout=15):
                        raise RuntimeError('EFI input transfer failed')
                finally:
                    if producer and producer.poll() is None:
                        producer.terminate()
                        producer.wait(timeout=10)
        else:
            result = subprocess.run(command, stdout=subprocess.PIPE, stderr=errors, timeout=240)
    result.check_returncode()
    if destination:
        return None
    (out / (label + '.stdout')).write_bytes(result.stdout)
    return json.loads(result.stdout)


def install(config, image, source, out, ticket):
    if os.environ.get('GPUQ_TICKET') != str(ticket):
        raise RuntimeError('requires the controller\'s gpuq deck run lease')
    if config.get('format') != 'dross-boot-target-v1':
        raise ValueError('not a Deck boot target')
    identity = controller_identity.inspect('deck')
    if boot.lease_state(ticket).get('yield_requested'):
        raise RuntimeError('yield requested before installation')
    out = Path(out)
    out.mkdir(mode=0o700, parents=True, exist_ok=False)
    artifact = run_manifest.artifact_info(image)
    if not 1 << 20 <= artifact['size'] <= 2 << 30:
        raise ValueError('invalid EFI size')
    archive = out / 'previous.EFI'
    remote(program(config, BACKUP), out, 'backup', destination=archive)
    old_sha = run_manifest.digest(archive) if archive.stat().st_size else None
    code = (f'NEW_SIZE={artifact["size"]!r}\nNEW_SHA={artifact["sha256"]!r}\nOLD_SHA={old_sha!r}\n'
            + program(config, REPLACE, True))
    deck_run.save(out / 'inputs.json', dict(config=config, artifact=artifact, source=source, ticket=ticket,
                                            identity=identity, previous_sha256=old_sha))
    result = remote(code, out, 'install', source=artifact['path'])
    new = dict(config, native_source_commit=source, installed_efi_sha256=artifact['sha256'])
    deck_run.save(out / 'receipt.json', dict(**result, previous=str(archive), previous_sha256=old_sha, source=source,
                                             installed_unix=time.time()))
    deck_run.save(out / 'boot-config.json', new)
    return new
