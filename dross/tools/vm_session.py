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
import string
import subprocess
import sys
import time

HERE = Path(__file__).resolve()

# What each kind of machine runs: its runner (relative to dross/), the build's files it needs (relative to the build
# directory; they land in RUN/image), its catalog platform, how a session is ended, and how long a boot may take.
# `log`: the runner writes the serial log to RUN/serial.log and boots RUN/image's own disk (--log, --hold, --keep-disk);
# other runners make a run directory of their own (RUN_DIRECTORY in their output).
KINDS = {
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


def readiness(text, source, catalog_apps=None):
    """(ready, problems) for a serial log: ready once the build's commit, the launcher's list (exactly the catalog's
    apps, when given) and the terminal's start are there and nothing failed."""
    found = problems(text)
    missing = [m for m in ['launcher: lists ', *READY] if m not in text]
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


def serve(run):
    """The keeper: boots RUN/image, waits for readiness, holds the session and ends it normally."""
    run = Path(run).resolve()
    config = load(run/'session.json')
    kind = KINDS[config['kind']]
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
    vnc_port = free_port(5900)
    password = ''.join(secrets.choice(string.ascii_letters+string.digits) for _ in range(8))  # VNC's limit
    image = run/'image'
    runner = Path(config['runner'])
    command = [sys.executable, runner, image, '--vnc', f'127.0.0.1:{vnc_port-5900}', '--qmp', qmp_socket]
    ssh_port = None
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
    with (run/'runner.log').open('ab') as log:
        child = subprocess.Popen([str(c) for c in command], stdin=subprocess.DEVNULL, stdout=log,
                                 stderr=subprocess.STDOUT, start_new_session=True, cwd=runner.parent)
    bound_by = time.monotonic()+60
    while child.poll() is None and not qmp_socket.exists() and time.monotonic() < bound_by:
        time.sleep(0.5)
    time.sleep(1)
    ports.close()
    vm = {'runner_pid': child.pid, 'command': [str(c) for c in command], 'vnc_port': vnc_port, 'vnc_password': password,
          'ssh_port': ssh_port, 'qmp': str(qmp_socket)}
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
                qmp(qmp_socket, 'set_password', protocol='vnc', password=password)
                password_set = True
            except OSError:
                pass
        text = serial()
        if state['phase'] == 'booting':
            done, found = readiness(text, config['source'], config.get('catalog_apps'))
            if done:
                # A moment for the terminal's own start-up lines (its fonts) to reach the log.
                time.sleep(5)
                text = serial()
                done, found = readiness(text, config['source'], config.get('catalog_apps'))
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
                lines = [line.strip() for line in text.splitlines() if 'launcher: ' in line or 'DROSS_SOURCE_SHA' in line]
                update(phase='ready', ready_unix=time.time())
                save(run/'READY.json', {'source': config['source'], 'kind': config['kind'], 'ready_unix': time.time(),
                                        'boot_seconds': round(time.time()-state['started_unix'], 1),
                                        'launcher_lines': lines[:40], 'vnc_port': vnc_port, 'ssh_port': ssh_port})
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
            found = problems(text)
            if found != state.get('problems', []):
                update(problems=found)
            if END_REQUESTED.search(text):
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
    # The normal end: a shell's reboot, as a user would; QEMU exits at the reset (-no-reboot).
    end_wait = 600 if config['kind'] == 'five-vm' else 180
    if child.poll() is None and not END_REQUESTED.search(serial()):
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
    clean = bool(END_REQUESTED.search(text)) and END_DONE in text
    # The copies of the build (and a runner's own, such as x86's ESP) go; logs and records stay.
    for path in sorted(image.rglob('*')) if image.exists() else []:
        if path.is_file() and path.suffix not in KEEP_SUFFIXES:
            path.unlink()
    status = 'pass' if clean and not state.get('error') and state['phase'] != 'booting' else 'fail'
    update(phase='finished', status=status, clean_end=clean, runner_exit=child.returncode, finished_unix=time.time())


def request_end(run, kind, vm, config):
    """Sends a shell's `reboot`: over SSH with the build's client key, or typed into the terminal."""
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
        if not manifest or hashlib.sha256(text).hexdigest() != manifest.get('modules', {}).get('apps.conf', {}).get('sha256'):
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
    if is_local(host):
        runner = str(dross/kind['runner'])
        shutil.copy2(HERE, Path(remote)/'vm_session.py')
    else:
        runner = f'{remote}/{Path(kind["runner"]).name}'
        subprocess.run(['scp', '-q', '-o', 'BatchMode=yes', HERE, dross/kind['runner'], f'{host}:{remote}/'],
                       check=True)
    session = {'kind': kind_name, 'source': built['source'], 'seconds': seconds, 'runner': runner,
               'catalog_apps': catalog_apps(dross, kind['catalog'], (host, remote+'/image') if 'apps.conf' in files else None)}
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
        if result.get('phase') in ('stopping', 'finished'):
            save(out/'result.json', result)
            raise SystemExit(f'{name}: did not reach the desktop: {result.get("error") or result.get("stop_reason")}; '
                             f'see {host}:{remote}')
        if time.monotonic()-last > 60:
            say(f'{name}: {result.get("phase", "starting")}')
            last = time.monotonic()
        time.sleep(3)


def where(name, record):
    """How to reach a running VM: SSH and VNC, both on the host's 127.0.0.1."""
    host, remote = record['host'], record['remote']
    vm = host_json(host, f'{remote}/vm.json') or {}
    lines = []
    local = is_local(host)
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
    lines.append(f'  logs: {host}:{remote} (serial.log under image/run-*/ or in it, runner.log, result.json)')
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
    on_host(host, f'touch {shlex.quote(remote)}/STOP', check=True)
    say(f'{name}: ending the session as a shell\'s reboot would')
    deadline = time.monotonic()+900
    while True:
        result = host_json(host, f'{remote}/result.json') or {}
        if result.get('phase') == 'finished':
            save(Path(record['out'])/'result.json', result)
            return result
        if time.monotonic() > deadline:
            raise SystemExit(f'{name}: the session has not ended after 15 minutes; see {host}:{remote}')
        time.sleep(3)


if __name__ == '__main__':
    if len(sys.argv) == 3 and sys.argv[1] == 'serve':
        serve(sys.argv[2])
    else:
        sys.exit(__doc__)
