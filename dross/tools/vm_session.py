#!/usr/bin/env python3
"""The virtual machines' sessions, for `cargo xtask run|stop|status TARGET` where platforms.toml says run = "vm".

`run` copies the last build to the VM's host (vm.host: voyage for the KVM and TCG machines, pinkerton for HVF) and
starts a keeper there (`vm_session.py serve RUN`), which boots the image with the machine's own runner
(desktop/tools/run-x86-vm.py, aarch64/run-desktop.py, rv64/run-graph.py) headless, with the screen on VNC and the
guest's SSH forwarded, both on the host's 127.0.0.1 only. The session is ready when the launcher has listed exactly the
catalog's apps and started the terminal, and no program has panicked or gone without its fonts. It stays up until
`stop` or its lifetime, and the keeper ends it as a shell's `reboot` would (over SSH, or typed into the terminal where
the machine has no network card): powerd ends the session, init finishes the disks and QEMU exits at the reset.
Each run boots a fresh copy of the build, its data disk included; the copies go when the session ends, the logs stay.
The Quadra uses serial instead of SSH, and its persistent disk is outside RUN/image.

Everything the keeper records is in RUN on the host: session.json (what to run), vm.json (ports, pids), the runner's
output, serial.log, READY.json and ready.ppm (the screen at readiness), and result.json (phase, status, clean end)."""
import hashlib
import json
import os
from pathlib import Path
import re
import secrets
import shlex
import shutil
import signal
import socket
import stat
import string
import struct
import subprocess
import sys
import tempfile
import time
import uuid

HERE = Path(__file__).resolve()

# What each kind of machine runs: its runner (relative to dross/), the build's files it needs (relative to the build
# directory; they land in RUN/image), its catalog platform, how a session is ended, and how long a boot may take.
# `log`: the runner writes the serial log to RUN/serial.log and boots RUN/image's own disk (--log, --hold, --keep-disk);
# other runners make a run directory of their own (RUN_DIRECTORY in their output).
KINDS = {
    'q800': {'direct': True, 'catalog': 'q800', 'end': 'q800-drain', 'ready_seconds': 120, 'log': True, 'audio': True,
             'files': ['kernel.elf', 'boot.bundle', 'apps.conf', 'init.conf', 'image.json'], 'nice': 10},
    'x86-vm': {'runner': 'desktop/tools/run-x86-vm.py', 'catalog': 'x86-vm', 'end': 'ssh', 'ready_seconds': 300,
               'files': ['DROSS.EFI', 'esp.img', 'data.img', 'init.conf', 'manifest.json']},
    'aarch64': {'runner': 'aarch64/run-desktop.py', 'catalog': 'aarch64', 'end': 'ssh', 'ready_seconds': 300,
                'files': ['image/kernel.Image', 'image/desktop.bundle', 'image/data.img', 'image/manifest.json']},
    # TCG: boots take minutes, and QEMU runs at low priority beside the host's other work.
    'five-vm': {'runner': 'rv64/run-graph.py', 'catalog': 'five', 'end': 'type', 'ready_seconds': 1800,
                'files': ['kernel.Image', 'desktop.bundle', 'data.img', 'manifest.json'], 'nice': 10, 'log': True},
    # The VAIO PCG-C1MSX's graph on QEMU's pc machine under KVM, with a USB network adapter for SSH (`ssh`), as the
    # VAIO's network is one.
    'vaio-vm': {'runner': 'i586/run-vm.py', 'catalog': 'vaio', 'end': 'ssh', 'ready_seconds': 300,
                'files': ['disk.img', 'init.conf', 'apps.conf', 'manifest.json'], 'log': True, 'ssh': True, 'optional': ['boot.img']},
}
# What a finished session keeps of RUN/image (its copy of the build and the runner's files): the records.
KEEP_SUFFIXES = {'.log', '.json', '.conf'}

READY = ['launcher: started oscar-term']
LISTS = re.compile(r'launcher: lists ([^\r\n]*)[\r\n]')
FAILURES = ['panicked', 'panic on cpu', 'KERNEL PANIC', 'kernel fault', 'user fault', 'init: FAILED', 'checks FAILED',
            'boot failure', 'no fonts', 'power request failed', 'storage drain incomplete']
# What the launcher reports about a program or service going wrong (aarch64/apple/platform_session.py's rule, less
# the browser rendering on the CPU: these machines give programs no GPU).
LAUNCHER_ERRORS = re.compile(r"launcher: [^\r\n]*(could not|couldn't|didn't|failed|[Ee]rror|Err\(|Denied|NotFound|"
                             r"TimedOut|Closed|lost its GPU)[^\r\n]*")
END_REQUESTED = re.compile(r'powerd: \w+ requested|power: Unix instance requested')
END_DONE = 'power: disks finished in '


def save(path, value):
    partial = path.with_name(path.name+'.partial')
    partial.write_text(json.dumps(value, indent=2)+'\n')
    partial.replace(path)


def load(path):
    try:
        return json.loads(path.read_text())
    except (OSError, ValueError):
        return None


# ---- on the VM's host: the keeper --------------------------------------------------------------------------

def free_port(low=None):
    """A TCP port free on 127.0.0.1: any, or the first from `low` up (VNC's displays start at 5900)."""
    for port in (range(low, low+100) if low else [0]):
        with socket.socket() as probe:
            try:
                probe.bind(('127.0.0.1', port))
            except OSError:
                continue
            return probe.getsockname()[1]
    raise RuntimeError(f'no free port from {low}')


def qmp(path, command, **arguments):
    with socket.socket(socket.AF_UNIX) as s:
        s.settimeout(30)
        s.connect(str(path))
        reader = s.makefile('rb')
        reader.readline()
        for message in [{'execute': 'qmp_capabilities'}, {'execute': command, 'arguments': arguments}]:
            s.sendall(json.dumps(message).encode()+b'\n')
            while True:
                reply = json.loads(reader.readline())
                if 'return' in reply or 'error' in reply:
                    break
        return reply


# QEMU key names for what a typed end request needs.
KEYS = {' ': ['spc'], '\n': ['ret'], '-': ['minus'], '/': ['slash'], '.': ['dot']}


def qmp_type(path, text):
    """Types text on the VM's keyboard, a key at a time (slowly: usbd polls QEMU's controller on five-vm)."""
    for c in text:
        names = [c] if c.isalnum() and not c.isupper() else ['shift', c.lower()] if c.isupper() else KEYS[c]
        qmp(path, 'send-key', keys=[{'type': 'qcode', 'data': n} for n in names], **{'hold-time': 80})
        time.sleep(0.35)


def problems(text):
    """What in a serial log fails a session: a panic, a program without its fonts, a launcher error."""
    found = [f'failed: {marker}' for marker in FAILURES if marker in text]
    found += [f'failed: {m.group(0).strip()}' for m in LAUNCHER_ERRORS.finditer(text)
              if 'rendering on the CPU' not in m.group(0)]
    return found


def readiness(text, source, catalog_apps=None, ready=READY):
    """(ready, problems) for a serial log: ready once the build's commit, the launcher's list (exactly the catalog's
    apps, when given) and the terminal's start are there and nothing failed."""
    found = problems(text)
    missing = [m for m in ['launcher: lists ', *ready] if m not in text]
    # The commit as BusyBox's echo prints it: the line ends there. init's report of an echo that couldn't run names
    # it too, with the reason after it.
    if not re.search(f'DROSS_SOURCE_SHA={re.escape(source)}\\s*$', text, re.MULTILINE):
        missing.insert(0, f'DROSS_SOURCE_SHA={source}')
    lists = LISTS.findall(text)
    if catalog_apps is not None and lists and lists[-1].split() != catalog_apps:
        found.append(f'failed: the launcher listed {lists[-1]}; the catalog has {" ".join(catalog_apps)}')
    if 'launcher: lists ' not in missing and not lists:
        missing.append('launcher: lists (a whole line)')
    return not found and not missing, found + ['missing: '+m for m in missing]


Q800_PROMPT = 'dross-q800> '
Q800_INIT = 'init: all checks passed\n'
Q800_UNAME = 'Dross m68k 68040 QEMU Quadra 800 (shared kernel)\ndross-q800> '
Q800_OFF = 'system: power off requested by init'
Q800_OFF_FAILED = 'system: power off not signalled by '
Q800_FS_DRAINED = 'power: filesystem q800-fs drained'
Q800_SCSI_STOPPED = "power: q800-scsi stopped for the session's end ("
Q800_DISK_SIZE = 256 << 20
Q800_DISK_UUID = 'd0550000-0000-4000-8000-713830300001'


def q800_boot_command(image, serial, initrd='boot.bundle', desktop=False, serial_b='null', disk=None, audio=None):
    """QEMU's ROM-free Quadra 800 entry; serial is the modem port backend."""
    command = ['qemu-system-m68k', '-M', 'q800' if audio is None else 'q800,audiodev=snd',
            '-cpu', 'm68040', '-accel', 'tcg', '-m', '128M' if desktop else '32M',
            '-display', 'none', '-monitor', 'none', '-serial', serial, '-serial', serial_b,
            '-nic', 'none', '-no-reboot', '-kernel', image/'kernel.elf', '-initrd', image/initrd]
    if disk is not None:
        # JSON filename, not QEMU's comma-separated options; host path is data.
        disk_node = {'driver': 'raw', 'node-name': 'q800disk', 'file': {'driver': 'file', 'filename': str(disk)}}
        command += ['-blockdev', json.dumps(disk_node), '-device', 'scsi-hd,drive=q800disk,bus=scsi.0,scsi-id=0,lun=0']
    if audio is not None:
        command += ['-audiodev', f'wav,id=snd,path={str(audio).replace(",", ",,")}']
    return command


def ext4_formatter():
    # Do not use an arbitrary mke2fs from PATH. Android platform-tools ships
    # a program with that name which can hang at startup on this Mac.
    if tool := shutil.which('mkfs.ext4'):
        return tool
    if sys.platform == 'darwin' and (brew := shutil.which('brew')):
        prefix = subprocess.run([brew, '--prefix', 'e2fsprogs'], text=True, capture_output=True, timeout=10)
        if prefix.returncode == 0 and prefix.stdout.strip():
            tool = Path(prefix.stdout.strip())/'sbin/mkfs.ext4'
            if tool.is_file() and os.access(tool, os.X_OK):
                return str(tool)
    raise FileNotFoundError('mkfs.ext4 from e2fsprogs is required to create the Quadra disk')


def q800_disk(store):
    """Return the per-host ext4 image and its keeper lock, creating it once."""
    import fcntl
    store.mkdir(mode=0o700, parents=True, exist_ok=True)
    private = store.lstat()
    if not stat.S_ISDIR(private.st_mode) or private.st_uid != os.getuid() or private.st_mode & 0o077:
        raise ValueError(f'not a private q800 state directory: {store}')
    lock = os.fdopen(os.open(store/'disk.lock', os.O_RDWR | os.O_CREAT | os.O_NOFOLLOW, 0o600), 'r+')
    disk = store/'data.img'
    try:
        fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        if not os.path.lexists(disk):
            # Format only a new regular file in our own directory. Publish
            # it atomically and never pass an existing image to mke2fs.
            with tempfile.TemporaryDirectory(prefix='new-', dir=store) as temp:
                temp = Path(temp)
                root = temp/'root'
                root.mkdir()
                for folder in ('home', 'settings'):
                    (root/folder).mkdir()
                new_disk = temp/'data.img'
                new_disk.touch(mode=0o600, exist_ok=False)
                subprocess.run([ext4_formatter(), '-q', '-F', '-t', 'ext4', '-b', '4096',
                                '-U', Q800_DISK_UUID, '-L', 'dross-q800', '-J', 'size=16',
                                '-O', '^orphan_file,^metadata_csum_seed', '-E', 'lazy_itable_init=0,lazy_journal_init=0',
                                '-d', root, new_disk, '256M'], check=True, timeout=60, stdin=subprocess.DEVNULL)
                # Link, rather than replace: even if something created the
                # destination during formatting, don't overwrite it.
                os.link(new_disk, disk, follow_symlinks=False)
        with os.fdopen(os.open(disk, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK), 'rb') as fp:
            meta = os.fstat(fp.fileno())
            if (not stat.S_ISREG(meta.st_mode) or meta.st_uid != os.getuid()
                    or meta.st_nlink != 1 or meta.st_mode & 0o077 or meta.st_size != Q800_DISK_SIZE):
                raise ValueError(f'not a q800 private disk image: {disk}')
            fp.seek(1024)
            sb = fp.read(128)
            if sb[56:58] != b'\x53\xef' or sb[104:120] != uuid.UUID(Q800_DISK_UUID).bytes:
                raise ValueError(f'wrong filesystem or UUID (not reformatted): {disk}')
        return disk, lock
    except BaseException:
        lock.close()
        raise


def serial_readiness(text, source):
    failed = serial_problems(text)
    missing = [f'missing: {line}' for line in (f'DROSS_SOURCE_SHA={source}\n', Q800_INIT, Q800_UNAME) if line not in text]
    return not failed and not missing, failed + missing


def finalize_q800_wave(path):
    """QEMU may quit before writing the length fields in its PCM header."""
    if not path.exists():
        return
    with path.open('r+b') as wave:
        header = wave.read(44)
        if (len(header) != 44 or header[:4] != b'RIFF' or header[8:16] != b'WAVEfmt '
                or header[16:22] != b'\x10\x00\x00\x00\x01\x00' or header[36:40] != b'data'
                or header[40:44] != b'\0' * 4):
            return
        size = wave.seek(0, os.SEEK_END)
        frame = int.from_bytes(header[32:34], 'little')
        if not 44 <= size <= 0xffffffff or frame == 0 or (size - 44) % frame:
            raise ValueError('unexpected length in QEMU WAV capture')
        wave.seek(4)
        wave.write(struct.pack('<I', size - 8))
        wave.seek(40)
        wave.write(struct.pack('<I', size - 44))


def q800_readiness(text, source, catalog_apps=None):
    ready, found = readiness(text, source, catalog_apps, [
        'windowd: first frame on the display', 'first window frame "Untitled - Notepad"',
        'launcher: started oscar-notepad', Q800_INIT])
    faults = serial_problems(text)
    return ready and not faults, found + [f'failed: {line}' for line in faults]


def serial_problems(text):
    return re.findall(r'(?:Dross/m68k: (?:KERNEL PANIC|(?:user|kernel) fault)|panic on cpu \d+:|crash: pid \d+)[^\n]*', text, re.MULTILINE)


def q800_storage_finished(text, *, require_fs=True):
    """Proof that init finished its storage, the SCSI controller stopped with exit 0, and the kernel called the
    clean power-off. A failed/unclean power-off marker or controller status never counts."""
    requested = text.rfind('initctl: power-off requested by pid ')
    if requested == -1:
        return False
    tail = text[requested:]
    if Q800_OFF_FAILED in tail or 'storage drain incomplete' in tail:
        return False
    if any(marker in tail for marker in (
            'controller stop incomplete', 'controller unavailable for shutdown',
            "did not stop for the session's end")):
        return False
    drained = text.find(END_DONE, requested)
    filesystem = text.find(Q800_FS_DRAINED, requested)
    if drained == -1 or text.find(Q800_OFF, drained) <= drained:
        return False
    if require_fs:
        scsi = text.find(Q800_SCSI_STOPPED, requested)
        if filesystem == -1 or not requested < filesystem < drained or scsi == -1 or scsi > drained:
            return False
        if 'exit 0)' not in text[scsi:drained]:
            return False
    return True


def q800_clean_end(text, returncode):
    """A Quadra ended cleanly only with QEMU's zero exit after the exact guest drain/clean-power-off proof.
    A spontaneous QEMU exit (the VIA2 handshake) or zero exit never substitutes for that proof, and failed
    controller/SCSI status is never hidden."""
    return returncode == 0 and Q800_OFF_FAILED not in text and q800_storage_finished(text)


def q800_request_poweroff(path):
    # This is the same recovery console the user can type `shutdown` at.
    # Clear any partly typed command before sending the exact command.
    with socket.socket(socket.AF_UNIX) as console:
        console.settimeout(2)
        console.connect(str(path))
        for byte in b'\x7f' * 128 + b'shutdown\n':
            console.sendall(bytes([byte]))
            time.sleep(.02)


def q800_drain(child, serial, console, wait=60):
    text = serial()
    # The user may already have requested a shutdown in the recovery console.
    if not q800_storage_finished(text) and Q800_OFF not in text and Q800_OFF_FAILED not in text:
        q800_request_poweroff(console)
    deadline = time.monotonic() + wait
    while True:
        text = serial()
        if q800_storage_finished(text):
            return
        if Q800_OFF in text or Q800_OFF_FAILED in text or child.poll() is not None or time.monotonic() >= deadline:
            raise RuntimeError('the Quadra did not prove a clean storage shutdown')
        time.sleep(.25)


def probe_serial(path):
    """Exercise both directions of the SCC before giving a session to its user."""
    expected = Q800_UNAME.encode()
    with socket.socket(socket.AF_UNIX) as console:
        console.settimeout(2)
        console.connect(str(path))
        for byte in b'uname\n':
            console.sendall(bytes([byte]))
            time.sleep(.02)  # one-byte SCC receive register
        received = b''
        deadline = time.monotonic() + 2
        while expected not in received.replace(b'\r\n', b'\n'):
            console.settimeout(max(0.001, deadline - time.monotonic()))
            data = console.recv(4096)
            if not data or len(received) + len(data) > 4096:
                raise OSError('unexpected output from q800 serial console')
            received += data


def serve(run):
    """The keeper: boots RUN/image, waits for readiness, holds the session and ends it normally."""
    run = Path(run).resolve()
    config = load(run/'session.json')
    kind = KINDS[config['kind']]
    direct = kind.get('direct', False)
    stateless = kind['end'] == 'qmp'
    checked_storage = kind['end'] == 'q800-drain'
    state = {'phase': 'booting', 'status': 'running', 'kind': config['kind'], 'source': config['source'],
             'keeper_pid': os.getpid(), 'started_unix': time.time()}

    def update(**values):
        state.update(values)
        save(run/'result.json', state)
    update()
    qmp_socket = run/'qmp.sock'
    # Sessions on one host choose their ports one at a time, each holding the choice until its QEMU has bound them
    # (its QMP socket is there): two keepers starting together took the same VNC display.
    import fcntl
    ports = (run.parent.parent/'.ports.lock').open('w')
    fcntl.flock(ports, fcntl.LOCK_EX)
    image = run/'image'
    vnc_port = free_port(5900)
    password = ''.join(secrets.choice(string.ascii_letters+string.digits) for _ in range(8))
    ssh_port = None
    disk = disk_lock = audio = None
    if direct:
        os.chmod(run, 0o700)
        console_socket = run/'serial.sock'
        hostlink_socket = run/'host.sock'
        try:
            if checked_storage:
                disk, disk_lock = q800_disk(run.parents[2]/'state'/config['kind'])
        except (OSError, ValueError, subprocess.SubprocessError) as error:
            ports.close()
            update(phase='finished', status='fail', error=f'cannot open q800 disk: {error}', finished_unix=time.time())
            return
        audio = 'audio.wav' if kind.get('audio') else None
        command = q800_boot_command(image, 'chardev:scc', desktop=True, serial_b='chardev:hostlink',
                                    disk=disk, audio=audio)
        command += ['-chardev', 'socket,id=scc,path=serial.sock,server=on,wait=off,logfile=serial.log',
                    '-chardev', 'socket,id=hostlink,path=host.sock,server=on,wait=off',
                    '-qmp', 'unix:qmp.sock,server=on,wait=off',
                    '-vnc', f'127.0.0.1:{vnc_port-5900},password=on']
        cwd = run
    else:
        runner = Path(config['runner'])
        cwd = runner.parent
        command = [sys.executable, runner, image, '--vnc', f'127.0.0.1:{vnc_port-5900}', '--qmp', qmp_socket]
        if kind.get('log'):
            command += ['--log', run/'serial.log', '--hold', '--keep-disk']
            if kind.get('ssh'):
                ssh_port = free_port()
                command += ['--ssh', str(ssh_port)]
        else:
            ssh_port = free_port()
            command += ['--headless', '--ssh', str(ssh_port)]
    if kind.get('nice'):
        command = ['nice', '-n', str(kind['nice']), *command]
    try:
        with (run/'runner.log').open('ab') as log:
            child = subprocess.Popen([str(c) for c in command], stdin=subprocess.DEVNULL, stdout=log,
                                     stderr=subprocess.STDOUT, start_new_session=True, cwd=cwd)
    except OSError as error:
        ports.close()
        update(phase='finished', status='fail', error=str(error), finished_unix=time.time())
        return
    bound_by = time.monotonic()+60
    while child.poll() is None and not qmp_socket.exists() and time.monotonic() < bound_by:
        time.sleep(0.5)
    time.sleep(1)
    ports.close()
    vm = {'runner_pid': child.pid, 'command': [str(c) for c in command], 'vnc_port': vnc_port, 'vnc_password': password,
          'ssh_port': ssh_port, 'qmp': str(qmp_socket), 'cwd': str(cwd)}
    if direct:
        vm['console'] = str(console_socket)
        if hostlink_socket.exists():
            hostlink_socket.chmod(0o600)
        vm['hostlink'] = str(hostlink_socket)
        if disk is not None:
            vm['disk'] = str(disk)
        if audio is not None:
            vm['audio'] = str(run/audio)
    save(run/'vm.json', vm)
    os.chmod(run/'vm.json', 0o600)

    def stopping(*_):
        (run/'STOP').touch()
    signal.signal(signal.SIGTERM, stopping)
    signal.signal(signal.SIGHUP, signal.SIG_IGN)

    def serial():
        path = serial_path(run, kind)
        return path.read_text(errors='replace') if path and path.exists() else ''

    password_set = False
    ready_by = time.monotonic()+kind['ready_seconds']
    deadline = time.monotonic()+config['seconds']
    reason = None
    while child.poll() is None:
        time.sleep(2)
        if not password_set and qmp_socket.exists():
            try:
                password_set = 'return' in qmp(qmp_socket, 'set_password', protocol='vnc', password=password)
            except OSError:
                pass
        text = serial()
        if state['phase'] == 'booting':
            check = q800_readiness if direct else readiness
            done, found = check(text, config['source'], config.get('catalog_apps'))
            if checked_storage and 'ext4 ready' not in text:
                done = False
                found.append('missing: ext4 ready')
            if done:
                # Give the just-started app time to load fonts and get through its first frame.
                time.sleep(5)
                text = serial()
                done, found = check(text, config['source'], config.get('catalog_apps'))
                done = done and (not checked_storage or 'ext4 ready' in text)
            done = done and password_set
            failed = [f for f in found if not f.startswith('missing: ')]
            if failed:
                update(error='; '.join(failed))
                reason = 'failed before ready'
                break
            if done:
                try:
                    qmp(qmp_socket, 'screendump', filename=str(run/'ready.ppm'))
                except OSError:
                    pass
                lines = [line.strip() for line in text.splitlines()
                         if 'launcher: ' in line or 'DROSS_SOURCE_SHA' in line]
                update(phase='ready', ready_unix=time.time())
                save(run/'READY.json', {'source': config['source'], 'kind': config['kind'], 'ready_unix': time.time(),
                                        'boot_seconds': round(time.time()-state['started_unix'], 1),
                                        'launcher_lines': lines[:40],
                                        'vnc_port': vnc_port, 'ssh_port': ssh_port})
                continue
            if time.monotonic() > ready_by:
                update(error=f'not ready after {kind["ready_seconds"]} s: ' + '; '.join(found))
                reason = 'not ready in time'
                break
            if (run/'STOP').exists():
                reason = 'stop before ready'
                break
        else:
            # Once the desktop is up it is the user's: what goes wrong is recorded, and the session goes on.
            found = problems(text) + (serial_problems(text) if direct else [])
            if found != state.get('problems', []):
                update(problems=found)
            if checked_storage and (Q800_OFF in text or Q800_OFF_FAILED in text):
                reason = 'ended from inside'
                break
            if not stateless and END_REQUESTED.search(text):
                # A user's Restart or Shut Down, or a shell's reboot in the VM: it ends as asked.
                reason = 'ended from inside'
                break
            if (run/'STOP').exists():
                reason = 'stop'
                break
            if time.monotonic() > deadline:
                reason = 'lifetime'
                break
    update(phase='stopping', stop_reason=reason or 'QEMU exited')
    if checked_storage:
        # Refuse to force-quit a live QEMU process with a mounted disk. Give
        # the user the console for investigation and allow an explicit retry.
        while child.poll() is None:
            try:
                q800_drain(child, serial, vm['console'])
                update(end_error=None, end_request='init storage drain, then QMP quit')
                # The kernel's clean VIA2 handshake should end QEMU by itself; let it before forcing QMP quit.
                try:
                    child.wait(2)
                    update(end_request='guest clean power-off (VIA2)')
                except subprocess.TimeoutExpired:
                    pass
                break
            except (OSError, RuntimeError) as error:
                (run/'STOP').unlink(missing_ok=True)
                update(phase='retained', end_error=str(error), retained_at=time.time())
                while child.poll() is None and not (run/'STOP').exists():
                    time.sleep(1)
                update(phase='stopping', end_error=None)
        if child.poll() is None:
            qmp(qmp_socket, 'quit')
    # The other desktops end through powerd and reset (-no-reboot).
    end_wait = 10 if stateless or checked_storage else 600 if config['kind'] == 'five-vm' else 180
    if not checked_storage and child.poll() is None and (stateless or not END_REQUESTED.search(serial())):
        how = request_end(run, kind, vm, config)
        update(end_request=how)
    try:
        child.wait(end_wait)
    except subprocess.TimeoutExpired:
        update(end_error=f'QEMU still running {end_wait} s after the end request: quit over QMP')
        try:
            qmp(qmp_socket, 'quit')
            child.wait(30)
        except (OSError, subprocess.TimeoutExpired):
            os.killpg(child.pid, signal.SIGKILL)
            child.wait()
    text = serial()
    clean = (state.get('end_request') == 'QMP quit (stateless guest)' and child.returncode == 0
            if stateless else q800_clean_end(text, child.returncode)
            if checked_storage else bool(END_REQUESTED.search(text)) and END_DONE in text)
    if checked_storage and clean and state.get('end_request') is None:
        state['end_request'] = 'guest clean power-off (VIA2)'
    # The copies of the build (and a runner's own, such as x86's ESP) go; logs and records stay.
    for path in sorted(image.rglob('*')) if image.exists() else []:
        if path.is_file() and path.suffix not in KEEP_SUFFIXES:
            path.unlink()
    passed = clean and not state.get('error') and 'ready_unix' in state
    if direct:
        passed = passed and not problems(text) and not serial_problems(text)
    status = 'pass' if passed else 'fail'
    if disk_lock is not None:
        disk_lock.close()
    if audio is not None:
        try:
            finalize_q800_wave(run/audio)
        except (OSError, ValueError) as error:
            state['audio_error'] = str(error)
    update(phase='finished', status=status, clean_end=clean, runner_exit=child.returncode, finished_unix=time.time())


def request_end(run, kind, vm, config):
    """Ends a desktop normally, or quits the diskless guest."""
    if kind['end'] == 'qmp':
        try:
            reply = qmp(vm['qmp'], 'quit')
            return 'QMP quit (stateless guest)' if 'return' in reply else f'QMP quit failed: {reply}'
        except OSError as error:
            return f'no end request: {error}'
    if kind['end'] == 'ssh' and vm['ssh_port'] and (run/'ssh-client').exists():
        command = ['ssh', '-i', str(run/'ssh-client'), '-p', str(vm['ssh_port']), '-o', 'BatchMode=yes',
                   '-o', 'ConnectTimeout=15', '-o', 'StrictHostKeyChecking=no', '-o', 'UserKnownHostsFile=/dev/null',
                   '-o', 'LogLevel=ERROR', 'root@127.0.0.1', 'reboot']
        try:
            result = subprocess.run(command, capture_output=True, text=True, timeout=60)
            if result.returncode in (0, 255) and wait_for(run, END_REQUESTED, 30, config):
                return 'ssh reboot'
        except subprocess.TimeoutExpired:
            if wait_for(run, END_REQUESTED, 5, config):
                return 'ssh reboot'
    try:
        qmp_type(vm['qmp'], 'reboot\n')
        return 'typed reboot'
    except OSError as error:
        return f'no end request: {error}'


def serial_path(run, kind):
    """Where a session's serial log is: RUN's own, or in the run directory the runner made."""
    if kind.get('log'):
        return run/'serial.log'
    found = re.findall(r'RUN_DIRECTORY=(\S+)', (run/'runner.log').read_text(errors='replace'))
    return Path(found[-1])/'serial.log' if found else None


def wait_for(run, pattern, seconds, config):
    end = time.monotonic()+seconds
    while time.monotonic() < end:
        path = serial_path(run, KINDS[config['kind']])
        if path and path.exists() and pattern.search(path.read_text(errors='replace')):
            return True
        time.sleep(1)
    return False


# ---- on the controller: what platform.py calls -------------------------------------------------------------

def is_local(host):
    return host in ('', 'localhost') or host.split('.')[0].lower() == socket.gethostname().split('.')[0].lower()


def on_host(host, command, **kwargs):
    """Runs a shell command on host: here, or over SSH."""
    argv = ['bash', '-c', command] if is_local(host) else ['ssh', '-o', 'BatchMode=yes', host, command]
    return subprocess.run(argv, **kwargs)


def host_json(host, path):
    if is_local(host):
        return load(Path(path))
    result = on_host(host, f'cat {shlex.quote(path)} 2>/dev/null', capture_output=True, text=True)
    try:
        return json.loads(result.stdout) if result.returncode == 0 and result.stdout else None
    except ValueError:
        return None


def run_root(config, host):
    """Where sessions live on host: under the builder root of the builder on that host (runs/), or the state dir."""
    for b in config['builders'].values():
        if is_local(b['host']) == is_local(host) and (is_local(host) or b['host'] == host):
            return f'{b["root"]}/runs'
    return str(Path.home()/'.local/state/dross/vm-runs')


def catalog_apps(dross, catalog, image=None):
    """Use the build's checked apps.conf where it exports one, even from a newer controller checkout."""
    sys.path.insert(0, str(dross/'desktop/tools'))
    import app_catalog
    if image is not None:
        host, directory = image
        text = on_host(host, f'cat {shlex.quote(directory + "/apps.conf")}', capture_output=True, check=True).stdout
        manifest = host_json(host, directory + '/manifest.json')
        if manifest is None:
            # A direct xtask image's catalog itself is a recorded artifact.
            manifest = host_json(host, directory + '/image.json') or {}
            info = manifest.get('artifacts', {})
        else:
            info = manifest.get('modules', {})
        if hashlib.sha256(text).hexdigest() != info.get('apps.conf', {}).get('sha256'):
            raise SystemExit('the VM image catalog does not match its build manifest')
    else:
        text = app_catalog.apps_conf(catalog)
    return [row[0] for row in app_catalog.entries(text)]


def start(name, target, built, seconds, out, config, dross, say):
    """Boots the last build and returns the session record once it is ready (or raises SystemExit)."""
    kind_name = target['vm']['kind']
    kind = KINDS[kind_name]
    host = target['vm']['host']
    build_host, build_dir = built['directory'].split(':', 1)
    stamp = out.name
    remote = f'{run_root(config, host)}/{name}/{stamp}'
    say(f'{name}: copying build {built["source"][:12]} to {host}:{remote}')
    on_host(host, f'mkdir -p {shlex.quote(remote)}/image', check=True)
    files = [*kind['files'], *(['ssh-client'] if target.get('ssh_key') else [])]

    def place(file):
        return f'{remote}/image/{Path(file).name}' if file != 'ssh-client' else f'{remote}/ssh-client'
    if build_host == host or is_local(build_host) and is_local(host):
        # The same machine: a copy beside the build (a clone where the filesystem has them).
        copy = 'cp -c' if sys.platform == 'darwin' and is_local(host) else 'cp --reflink=auto'
        source = lambda f: shlex.quote(build_dir + '/' + f)
        on_host(host, ' && '.join([*(f'{copy} {source(f)} {shlex.quote(place(f))}' for f in files),
                                   *(f'{{ [ ! -e {source(f)} ] || {copy} {source(f)} {shlex.quote(place(f))}; }}'
                                     for f in kind.get('optional', []))]), check=True)
    elif is_local(host):
        for f in files:
            subprocess.run(['scp', '-q', '-o', 'BatchMode=yes', f'{build_host}:{build_dir}/{f}', place(f)], check=True)
        for f in kind.get('optional', []):
            subprocess.run(['scp', '-q', '-o', 'BatchMode=yes', f'{build_host}:{build_dir}/{f}', place(f)],
                           stderr=subprocess.DEVNULL)
    else:
        raise SystemExit(f'{name}: the build is on {build_host} and the VM runs on {host}; one of them must be this '
                         f'machine')
    on_host(host, f'chmod 600 {shlex.quote(remote)}/ssh-client 2>/dev/null; true')
    # The keeper and, where the host is another machine, the runner, from this checkout.
    runner = None
    if is_local(host):
        if 'runner' in kind:
            runner = str(dross/kind['runner'])
        shutil.copy2(HERE, Path(remote)/'vm_session.py')
    else:
        scripts = [HERE]
        if 'runner' in kind:
            runner = f'{remote}/{Path(kind["runner"]).name}'
            scripts.append(dross/kind['runner'])
        subprocess.run(['scp', '-q', '-o', 'BatchMode=yes', *scripts, f'{host}:{remote}/'],
                       check=True)
    session = {'kind': kind_name, 'source': built['source'], 'seconds': seconds, 'runner': runner}
    if 'catalog' in kind:
        session['catalog_apps'] = catalog_apps(dross, kind['catalog'],
                                              (host, remote+'/image') if 'apps.conf' in files else None)
    text = json.dumps(session, indent=2)+'\n'
    on_host(host, f'cat > {shlex.quote(remote)}/session.json', input=text, text=True, check=True)
    serve = f'python3 {shlex.quote(remote)}/vm_session.py serve {shlex.quote(remote)}'
    if is_local(host):
        with open(Path(remote)/'keeper.log', 'ab') as log:
            subprocess.Popen(['python3', Path(remote)/'vm_session.py', 'serve', remote], stdin=subprocess.DEVNULL,
                             stdout=log, stderr=subprocess.STDOUT, start_new_session=True)
    else:
        on_host(host, f'cd {shlex.quote(remote)} && (setsid nohup {serve} > keeper.log 2>&1 < /dev/null &)',
                check=True)
    record = {'out': str(out), 'run': 'vm', 'host': host, 'remote': remote, 'kind': kind_name,
              'source': built['source'], 'seconds': seconds}
    return record


def wait_ready(name, record, out, say):
    host, remote = record['host'], record['remote']
    last = time.monotonic()
    while True:
        ready = host_json(host, f'{remote}/READY.json')
        result = host_json(host, f'{remote}/result.json') or {}
        if ready:
            save(out/'READY.json', ready)
            return ready
        if result.get('phase') in ('stopping', 'finished', 'retained'):
            save(out/'result.json', result)
            raise SystemExit(f'{name}: did not reach readiness: {result.get("error") or result.get("end_error") or result.get("stop_reason")}; '
                             f'see {host}:{remote}')
        if time.monotonic()-last > 60:
            say(f'{name}: {result.get("phase", "starting")}')
            last = time.monotonic()
        time.sleep(3)


def where(name, record):
    """How to reach a running VM: loopback SSH/VNC or a serial socket."""
    host, remote = record['host'], record['remote']
    vm = host_json(host, f'{remote}/vm.json') or {}
    lines = []
    local = is_local(host)
    if vm.get('console'):
        attach = shlex.join(['nc', '-U', vm['console']])
        if not local:
            attach = shlex.join(['ssh', '-t', host, attach])
        lines.append(f'  serial: {attach}    (press Enter for a fresh prompt)')
    if vm.get('hostlink'):
        command = shlex.join(['python3', 'desktop/tools/ship.py', '--host', vm['hostlink']])
        lines.append(f'  ship: {command}' + ('' if local else f'   (on {host})'))
    if vm.get('disk'):
        lines.append(f'  disk: {host}:{vm["disk"]} (persistent)')
    if vm.get('audio'):
        lines.append(f'  audio: {host}:{vm["audio"]} (WAV capture)')
    if vm.get('ssh_port'):
        key = record.get('ssh_key', f'{remote}/ssh-client')
        jump = '' if local else f' -J {host}'
        lines.append(f'  shell: ssh -i {key} -p {vm["ssh_port"]}{jump} -o StrictHostKeyChecking=no '
                     f'-o UserKnownHostsFile=/dev/null root@127.0.0.1')
    if vm.get('vnc_port'):
        port = vm['vnc_port']
        if local:
            lines.append(f'  screen: open vnc://127.0.0.1:{port}   (password {vm["vnc_password"]})')
        else:
            # This end's port 1xxxx: macOS's own Screen Sharing may hold 5900 here.
            lines.append(f'  screen: ssh -N -L {port+10000}:127.0.0.1:{port} {host} &   then open '
                         f'vnc://127.0.0.1:{port+10000}   (password {vm["vnc_password"]})')
    log = 'serial.log' if vm.get('console') else 'serial.log under image/run-*/ or in it'
    lines.append(f'  logs: {host}:{remote} ({log}, runner.log, result.json)')
    return '\n'.join(lines)


def fetch_key(record, out):
    """The build's client key, beside the local session record, for the shell line `where` prints."""
    if is_local(record['host']):
        return f'{record["remote"]}/ssh-client'
    key = out.parent/f'{out.name}.ssh-client'
    result = on_host(record['host'], f'cat {shlex.quote(record["remote"])}/ssh-client', capture_output=True)
    if result.returncode:
        return None
    key.write_bytes(result.stdout)
    key.chmod(0o600)
    return str(key)


def alive(record):
    result = host_json(record['host'], f'{record["remote"]}/result.json')
    if not result or result.get('phase') == 'finished':
        return False
    pid = result.get('keeper_pid')
    check = on_host(record['host'], f'ps -o stat= -p {int(pid)}', capture_output=True, text=True)
    stat = check.stdout.strip()
    return bool(stat) and not stat.startswith('Z')


def ready(record):
    return host_json(record['host'], f'{record["remote"]}/READY.json') is not None


def stop(name, record, say):
    host, remote = record['host'], record['remote']
    before = host_json(host, f'{remote}/result.json') or {}
    on_host(host, f'touch {shlex.quote(remote)}/STOP', check=True)
    end = KINDS[record['kind']]['end']
    method = ('draining the Quadra filesystem before QMP quit' if end == 'q800-drain'
              else 'ending the stateless guest via QMP' if end == 'qmp'
              else "ending the session as a shell's reboot would")
    say(f'{name}: {method}')
    deadline = time.monotonic()+900
    while True:
        result = host_json(host, f'{remote}/result.json') or {}
        if result.get('phase') == 'finished':
            save(Path(record['out'])/'result.json', result)
            return result
        if result.get('phase') == 'retained' and result != before:
            save(Path(record['out'])/'result.json', result)
            raise SystemExit(f'{name}: {result.get("end_error")}; left QEMU running at {host}:{remote}')
        if time.monotonic() > deadline:
            raise SystemExit(f'{name}: the session has not ended after 15 minutes; see {host}:{remote}')
        time.sleep(3)


if __name__ == '__main__':
    if len(sys.argv) == 3 and sys.argv[1] == 'serve':
        serve(sys.argv[2])
    else:
        sys.exit(__doc__)
