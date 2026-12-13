#!/usr/bin/env python3
"""On Voyage in a private copy of this tree:
  python3 vaio/test-dma-resident.py prepare NEW_DIR PINNED_REGISTERED_BUILD_JSON
  python3 vaio/test-dma-resident.py run DIR bad|good

Use the vaio build's unmodified kernel, services, paged fonts and initial ext4 store. As in
test-resident, only init.conf, the NIC for QEMU, epoch and seed change. No XP/firmware inputs.
Start a normal desktop from a trial on QEMU's PIIX IDE under KVM. Model no Bluetooth device.
"""
from array import array
import gzip
import importlib.util
import json
import os
from pathlib import Path
import re
import shlex
import shutil
import subprocess as sp
import sys
import threading
import time

HERE = Path(__file__).resolve().parent
spec = importlib.util.spec_from_file_location('resident', HERE / 'test-resident.py')
r = importlib.util.module_from_spec(spec)
spec.loader.exec_module(r)
PAGE, BODY = 4096, 96 << 20
SCRATCH = '/dross/dma-47ca5ad1.tmp'


def guard(which):
    return (b'VAIO-DMA-47ca5ad1-e2d5-4987-92d5-508fc353853a:' + which).ljust(PAGE, b'\0')


def scratch(volume):
    volume.create(SCRATCH)
    # Put a different file between two allocations to exercise run translation.
    n = 17 << 20
    volume.write(SCRATCH, 0, guard(b'head') + bytes(n), step=1 << 20)
    volume.create('/dross/untouched')
    volume.write('/dross/untouched', 0, b'x' * (1 << 20))
    volume.write(SCRATCH, PAGE+n, bytes(BODY-n) + guard(b'tail'), step=1 << 20)
    return volume.lcns(SCRATCH, 2 + BODY // PAGE)


def prepare(out, record):
    out.mkdir()
    (out / 'out').mkdir()
    built = json.loads(record.read_text())
    assert built['target'] == 'vaio'
    host, path = built['directory'].split(':', 1)
    assert host == 'voyage.tdf.sh'
    base = Path(path)
    manifest = json.loads((base / 'manifest.json').read_text())
    sha = manifest['source_sha']
    assert sha == built['source']
    for name in ('data.img', 'boot.bin'):
        assert r.sha256(base / name) == built['image']['artifacts'][name]['sha256']
    sys.path[:0] = [str(r.ROOT / 'desktop/tools'), str(r.ROOT / 'rv64')]
    import app_catalog
    import pack
    graph = r.load('build_graph', r.ROOT / 'i586/build-graph.py')
    kernel, bundle, fonts = r.boot_parts(graph, base / 'boot.bin', out)
    assert fonts
    modules = pack.unpack(bundle)
    shipped = modules['init.conf'].decode().splitlines()
    conf = r.init_conf(sha, disk_programs=manifest['disk_programs_id'], storage_only=True)
    for service in ('atad', 'filedisk', 'boot-image', 'ali-watchdog'):
        line, = [line for line in shipped if line.startswith(f'service {service} ')]
        assert line in conf.splitlines(), service
    assert '%dma-proof=131072 %dma-write-proof=32768' in conf and '%scratch-check=47ca5ad1' in conf
    assert 'service btd ' not in conf and 'bluetooth-switch-fake' not in conf
    (out / 'init.conf').write_text(conf)
    r.run('cargo', 'build', '--manifest-path', 'unix/Cargo.toml', '--locked', '--release',
          *app_catalog.native_target('i586'), '-p', 'unix-nic', '--bin', 'unix-nic',
          env={**os.environ, **app_catalog.native_environment('i586')})
    nic = r.ROOT / 'unix/target' / app_catalog.NATIVE_TARGET['i586'] / 'release/unix-nic'
    r.run(sys.executable, 'i586/check-instructions.py', nic)
    modules.update({'init.conf': conf.encode(), 'unix-nic': graph.module(nic)})
    assert not r.named(conf) - modules.keys(), r.named(conf) - modules.keys()
    entries = [(k, v) for k, v in sorted(modules.items()) if k not in ('entropy.seed', 'boot-epoch')]
    bundle = out / 'bundle'
    bundle.write_bytes(pack.encode([*entries, ('entropy.seed', os.urandom(32)), ('boot-epoch', str(int(time.time())).encode())]))
    graph.boot_image(out / 'trial.bin', kernel, bundle, fonts)
    r.run('cargo', 'build', '--locked', '-q', '-p', 'boot-slots', '--features', 'host', '--bin', 'boot-slots-host')
    for cmd in (['format'], ['install', base / 'boot.bin'], ['install', out / 'trial.bin', '--trial']):
        r.run(r.xp.SLOTS_HOST, out / 'boot.img', 0, r.xp.SLOTS_MIB << 8, *cmd)
    with open(out / 'boot.img', 'rb') as src, gzip.open(out / 'boot.img.gz', 'wb', compresslevel=1) as dst:
        shutil.copyfileobj(src, dst)
    # Keep enough free clusters for this extra fully allocated 96 MiB file.
    r.D_MIB = 768
    image, layout = r.make_disk(out, base, scratch)
    assert image.is_file() and len(layout['allowed']['scratch']) >= 2
    shutil.copyfile(base / 'ssh-client', out / 'ssh-client')
    (out / 'ssh-client').chmod(0o600)


def inside(start, size, spans):
    return any(at <= start and start + size <= at+n for at, n in spans)


def at_offset(runs, offset):
    for at, n in runs:
        if offset < n:
            return at + offset
        offset -= n
    raise ValueError(offset)


def check_disk(original, image, allowed, mode, trace):
    # QEMU logs *requests*, including identical rewrites that sector diff alone would miss.
    writes = [(int(a), int(n)) for a, n in re.findall(r'blk_co_pwritev .*?offset (\d+) bytes (\d+)', trace.read_text())]
    # GRUB save_env writes its 1024-byte environment in two sectors before starting the kernel.
    env_at, _ = allowed['grubenv'][0]
    assert writes[:2] == [(env_at, 512), (env_at+512, 512)]
    if mode == 'bad':
        assert len(writes) == 2, writes[2:5]
    spans = []
    if mode == 'good':
        scratch_runs = [pair[:] for pair in allowed['scratch']]
        scratch_runs[0][0] += PAGE
        scratch_runs[0][1] -= PAGE
        scratch_runs[-1][1] -= PAGE
        # GRUB's trial marker precedes Dross. Before the first desktop write, exactly the
        # entire scratch body must have been written in order; no boot/data/NTFS writes.
        body_writes = iter(writes[2:])
        for at, n in scratch_runs:
            end = at + n
            while at < end:
                a, count = next(body_writes)
                assert a == at and 0 < count <= end-at, (a, count, at, end)
                at += count
        spans += allowed['boot'] + allowed['data']
        assert all(inside(a, n, spans) for a, n in body_writes), 'unexpected write after scratch'
        spans += scratch_runs
    spans += allowed['grubenv']
    assert all(inside(a, n, spans) for a, n in writes), 'unexpected block write'
    changed = r.changed_sectors(original, image)
    assert all(inside(a, r.SECTOR, spans) for a in changed)
    print(f'{mode}: {len(writes)} block writes, {len(changed)} changed sectors; all confined', flush=True)


def run(out, mode):
    assert mode in ('good', 'bad')
    layout = json.loads((out / 'out/layout.json').read_text())
    allowed = layout['allowed']
    folder = out / mode
    folder.mkdir()
    image = folder / 'guest.raw'
    original = out / 'vaio.disk'
    if mode == 'bad':
        sp.run(['cp', '--sparse=always', original, folder / 'before.raw'], check=True)
        original = folder / 'before.raw'
        with original.open('r+b') as file:
            file.seek(at_offset(allowed['scratch'], PAGE+BODY-1))
            file.write(b'!')
    sp.run(['cp', '--sparse=always', original, image], check=True)
    serial, trace = folder / 'serial.log', folder / 'writes.trace'
    port = r.free_port()
    qmp = folder / 'qmp.sock'
    cmd = [arg.replace('user,id=cable,', 'user,id=cable,restrict=on,') for arg in r.qemu_command(image, serial, qmp, port)]
    cmd += ['-trace', f'enable=blk_co_pwritev,file={trace}']
    (folder / 'qemu-command.txt').write_text(shlex.join(cmd) + '\n')
    def log(text):
        print(time.strftime('%T'), text, flush=True)
    m = r.Machine(cmd, qmp, log)
    m.final = True
    done = threading.Event()
    threading.Thread(target=r.watchdog, args=(m, serial, log, done), daemon=True).start()
    try:
        begin = time.monotonic()
        seen = 0
        while time.monotonic() - begin < r.xp.TRIAL_WATCHDOG_SECONDS:
            text = serial.read_text(errors='replace')
            complete = text.rfind('\n') + 1
            for line in text[seen:complete].splitlines():
                if re.search(r'proven:|filedisk:|ext4 ready|ali-watchdog:|paged files|booted-ok:', line):
                    log(line)
            seen = complete
            if mode == 'bad':
                if 'scratch check failed (-22); refusing all volumes' in text:
                    break
            elif 'ali-watchdog: trial confirmed;' in text:
                break
            if 'refusing all volumes' in text or m.process.poll() is not None or m.watchdog_resets:
                raise RuntimeError('unexpected refusal, shutdown or reset')
            time.sleep(0.25)
        else:
            raise RuntimeError('no decision before trial deadline')
        if mode == 'good':
            ssh = ['ssh', '-oBatchMode=yes', '-oStrictHostKeyChecking=no', '-oUserKnownHostsFile=/dev/null',
                   '-oConnectTimeout=8', '-i', out / 'ssh-client', '-p', str(port), 'root@127.0.0.1']
            check = sp.check_output([*ssh, f'cat /disk/{r.USER_FILE}; cat /disk/.dross-boot/update/result'], text=True)
            log(check)
            assert r.USER_TEXT in check and f'(sha256 {r.sha256(out / "trial.bin")})' in check
            sp.run([*ssh, 'sync; poweroff'], timeout=90, check=False)
            m.process.wait(90)
    finally:
        done.set()
        if m.process.poll() is None:
            m.execute('quit')
            m.process.wait(30)
        (folder / 'stderr.log').write_bytes(m.process.stderr.read())
    text = serial.read_text(errors='replace')
    assert '131072 sectors by DMA match programmed I/O byte for byte' in text
    assert 'filedisk: copying /WINDOWS/system32/drivers/SONYMCAP.DAT on request' in text
    assert 'DMA ends for this run' not in text
    if mode == 'bad':
        assert 'writes proven:' not in text and 'ext4 ready' not in text
    else:
        markers = ['32768 sectors written by DMA read back as asked in programmed I/O', 'filedisk: scratch 32 MiB',
                   'filedisk: scratch 64 MiB', 'guard pages intact; opening desktop', 'ext4 ready', 'ali-watchdog: trial confirmed;']
        indexes = [text.index(marker) for marker in markers]
        assert indexes == sorted(indexes)
        assert re.search(r'[1-9]\d* paged files', text) and 'boot-image: serving no files' not in text
        for marker in ('init: wait fsready 60000: Ok("ready")', 'resourced: shares fonts/IBMPlexMono-Regular.ttf from boot-image',
                       'launcher: started oscar-term', 'init: all checks passed', 'flushed=1 parked=1 quiet=1',
                       'bus mastering off, DMA memory given back'):
            assert marker in text, marker
    check_disk(original, image, allowed, mode, trace)
    if mode == 'good':
        scratch_file = folder / 'after.scratch'
        r.extract(image, allowed['scratch'], scratch_file)
        with scratch_file.open('rb') as data:
            assert data.read(PAGE) == guard(b'head')
            for i in range(0, BODY//4, 32768):
                expected = array('I', (((j*0x9e3779b1) & 0xffffffff) ^ 0x8c3167fd for j in range(i, i+32768)))
                if sys.byteorder != 'little':
                    expected.byteswap()
                assert data.read(131072) == expected.tobytes()
            assert data.read() == guard(b'tail')
        r.extract(image, allowed['data'], folder / 'after.ext4')
        fsck = sp.run(['/sbin/e2fsck', '-fn', folder / 'after.ext4'], capture_output=True)
        (folder / 'e2fsck.log').write_bytes(fsck.stdout + fsck.stderr)
        fsck.check_returncode()


if __name__ == '__main__':
    action, out, arg = sys.argv[1:]
    if action == 'prepare':
        prepare(Path(out).resolve(), Path(arg))
    elif action == 'run':
        run(Path(out).resolve(), arg)
    else:
        sys.exit(__doc__)
