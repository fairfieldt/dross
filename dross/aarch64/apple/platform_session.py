#!/usr/bin/env python3
"""Hallow for `cargo xtask run|stop|install hallow` (tools/platform.py): a build's desktop, booted and checked.

  start    --build DIR --source SHA --seconds N --out OUT   starts the session's supervisor and returns
  stop     --out OUT                                        asks it to end the session (OUT/STOP)
  install  --build DIR --source SHA --out OUT               puts the build on DROSSBOOT and boots it
  _supervise --out OUT                                      the supervisor (start runs it detached)

DIR holds the build's kernel.Image, desktop.bundle, manifest.json and ssh-client (`cargo xtask build hallow`).

The supervisor takes its own gpuq hallow lease, RAM-boots the desktop through the m1n1 gate (run.py --open-session;
the development cable stays in), reaches it over SSH within the image's 180 s reach reset and keeps the kernel log
streaming into OUT/kmsg.log. The session is READY (OUT/READY.json) when the log shows the build's commit, the
launcher's list and its first app with no failure. It then holds the lease and reaches the machine every two minutes,
well inside the 600 s silence reset, until STOP, the lifetime, a gpuq yield or the session's own end. It ends the
session as a shell would (one `reboot`; an SMC restart through remote-restart.py if that hangs, never a second
`reboot`), then starts the installed image from DROSSBOOT (boot_installed) and releases the lease, so hallow is left on
its installed desktop rather than at m1n1.

Hallow's installed stage 1 is gate v3 (dross-installed-usb-gate-v3): with a USB host on the development cable it
always stays in the proxy, so with pinkerton attached nothing starts unless a controller boots something.
boot_installed does that for DROSSBOOT's image, the way stage 1 would without the cable.

install RAM-boots the build as above and, once it is ready, installs it on DROSSBOOT from there (prepare_update.py's
boot.bin, through boot-update: ship_boot), ends that session and starts the installed image, which must show the same
readiness. It is left running, with no lease held: an installed start has neither the reach nor the silence reset.
"""
import argparse
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import time

HERE = Path(__file__).resolve().parent
DROSS = HERE.parents[1]
REPO = DROSS.parent
TOOLS = DROSS / 'target/apple-m2'   # where run.py, probe.py and standalone.py look (dross/target)
sys.path.insert(0, str(HERE))

PRIMARY = '/dev/cu.usbmodemRP40JV9R5W1'
# The kernel log of a ready desktop: init's build line names the commit; the system disk is mounted, the GPU
# compositor drew, and the launcher lists the catalog's apps and starts the first one (the terminal).
READY_REQUIRED = ['fsd: ext4 ready', 'windowd: first frame on the display', 'launcher: lists ',
                  'launcher: started oscar-term']
FAILURES = ['panicked', 'kernel fault', 'checks FAILED', 'boot failure:', 'user fault', 'no fonts:',
            'power request failed']
# Anything the launcher reports about a program or service going wrong (its errors print as their Debug form), and a
# browser that lost the GPU: an app that didn't start is a failed desktop.
LAUNCHER_PROBLEM = re.compile(r"launcher: .*(could not|couldn't|didn't|failed|[Ee]rror|Err\(|Denied|NotFound|"
                              r"TimedOut|Closed|on the CPU|lost its GPU)")
REACH_SECONDS = 150          # inside the image's 180 s reach reset
HEARTBEAT_SECONDS = 120      # well inside its 600 s silence reset
READY_SECONDS = 240
# A clean end in the log: powerd ends the session, init finishes the disks (hallow-session-end-disks).
END_REQUIRED = ['power: finishing the disks']


def save(path, value):
    partial = path.with_name(path.name + '.partial')
    partial.write_text(json.dumps(value, indent=2) + '\n')
    partial.replace(path)


def log_text(path):
    return path.read_text(errors='replace') if path.exists() else ''


def failures(text):
    found = [m for m in FAILURES if m in text]
    found += sorted({line.split(';', 1)[-1].strip() for line in text.splitlines() if LAUNCHER_PROBLEM.search(line)})
    return found


def readiness(text, source):
    """(ready, problems) for a kernel log: ready once every required line is there and nothing failed."""
    failed = failures(text)
    if failed:
        return False, ['failed: ' + m for m in failed]
    missing = [m for m in [f'DROSS_SOURCE_SHA={source}', *READY_REQUIRED] if m not in text]
    return not missing, ['missing: ' + m for m in missing]


def ssh_argv(key, host, timeout=6):
    return ['/usr/bin/ssh', '-i', str(key), '-o', 'IdentitiesOnly=yes', '-o', 'BatchMode=yes', '-o', f'ConnectTimeout={timeout}',
            '-o', 'StrictHostKeyChecking=no', '-o', 'UserKnownHostsFile=/dev/null', '-o', 'LogLevel=ERROR', f'root@{host}']


def ssh(key, host, command, timeout=20):
    try:
        return subprocess.run(ssh_argv(key, host) + [command], capture_output=True, text=True, timeout=timeout)
    except subprocess.TimeoutExpired:
        return None


def boot_log(key, host):
    """init's boot log and the kernel ring, as one text; None if hallow doesn't answer."""
    result = ssh(key, host, '{ cat /tmp/boot.log; /usr/bin/kmsg; } 2>/dev/null', timeout=40)
    return result.stdout if result is not None and result.returncode in (0, 1) else None


def reach(key, deadline, names=None):
    """The first name hallow answers SSH on before deadline (a login: the image's reach reset is satisfied)."""
    import hallow_host
    while time.monotonic() < deadline:
        for name in names or hallow_host.names():
            result = ssh(key, name, 'cut -d" " -f1 /proc/uptime', timeout=10)
            if result is not None and result.returncode == 0 and result.stdout.strip():
                return name, float(result.stdout.split()[0])
        time.sleep(3)
    return None, None


class Lease:
    """A gpuq hallow ticket, retained if restoration cannot be confirmed."""

    def __init__(self, label, minutes, out):
        self.out, self.id = out, None
        reply = subprocess.run(['gpuq', '--on', 'hallow', '--json', 'request', label, '--est', str(minutes),
                                '--owner', 'cargo xtask hallow'], capture_output=True, text=True, check=True, timeout=30)
        self.id = int(json.loads(reply.stdout)['ticket']['id'])
        save(out / 'ticket.json', json.loads(reply.stdout))

    def wait(self, interrupted):
        while True:
            result = subprocess.run(['gpuq', '--on', 'hallow', 'wait', str(self.id), '--timeout', '60'],
                                    capture_output=True, text=True, timeout=90)
            if result.returncode == 0:
                return True
            if result.returncode == 3:
                raise RuntimeError(f'gpuq ticket {self.id} ended before its grant')
            if interrupted():
                return False

    def yield_requested(self):
        try:
            reply = subprocess.run(['gpuq', '--on', 'hallow', '--json', 'status', str(self.id)], capture_output=True,
                                   text=True, timeout=30)
            return bool((json.loads(reply.stdout).get('you') or {}).get('yield_requested'))
        except (subprocess.SubprocessError, ValueError):
            return False

    def end(self, granted, result):
        if self.id is None:
            return
        command = (['release', str(self.id), '-r', result[:400]] if granted
                   else ['cancel', str(self.id), '-r', 'cargo xtask hallow stopped before its lease'])
        subprocess.run(['gpuq', '--on', 'hallow', *command], capture_output=True, text=True, timeout=30)


def ram_boot(build, lease, out):
    """Boots the build into RAM through the gate as an open session; returns once m1n1 handed over."""
    command = [sys.executable, str(HERE / 'run.py'), str(build / 'kernel.Image'), '--initrd', str(build / 'desktop.bundle'),
               '--open-session', '--no-camera', '--tools', str(TOOLS), '--ticket', str(lease.id), '--port', PRIMARY,
               '--out', str(out)]
    with (out.parent / f'{out.name}.log').open('w') as log:
        subprocess.run(command, stdout=log, stderr=subprocess.STDOUT, stdin=subprocess.DEVNULL, check=True,
                       timeout=900, cwd=HERE)


CHAIN_TOOLS = DROSS / 'target/apple-m2-chain'


def boot_installed(lease, out, key):
    """Boots DROSSBOOT's installed image with the development cable in: claims the gate, then RAM-chainloads the
    chainloading m1n1 with stage 1's own spec and no gate (prepare_install.py's stage1.bin without the marker), which
    loads dross/boot.bin from DROSSBOOT as an untethered start would, rollback and trial included. Hallow's installed
    stage 1 is still gate v3, which keeps the proxy whenever a USB host is there, so this is how the installed image
    starts with pinkerton attached. Returns the name it answers SSH on."""
    from hallow_gate import ensure_proxy
    from prepare_install import BOOT_UUID
    manifest = json.loads((CHAIN_TOOLS / 'host-tools.json').read_text())
    if not manifest.get('chainloading'):
        raise RuntimeError(f'{CHAIN_TOOLS} is not a chainloading m1n1 build')
    spec = f'chainload={BOOT_UUID.lower()};dross/boot.bin;dross/rollback;dross/previous.bin;dross/trial\n'
    chain = out / 'installed-chain.bin'
    chain.write_bytes((CHAIN_TOOLS / 'vendor/m1n1/build/m1n1.bin').read_bytes() + spec.encode() + bytes(64))
    tools = json.loads((TOOLS / 'host-tools.json').read_text())
    ensure_proxy(TOOLS / 'vendor/m1n1/proxyclient', primary=PRIMARY, key=key)
    env = dict(os.environ, M1N1DEVICE=PRIMARY, LLDDIR=tools['proxy_linker_dir'])
    with (out / 'installed-chain.log').open('w') as log:
        loaded = subprocess.run(['gpuq', '--on', 'hallow', 'run', str(lease.id), '--', str(TOOLS / 'venv/bin/python'),
                                 '-u', str(TOOLS / 'vendor/m1n1/proxyclient/tools/chainload.py'), '-r', str(chain)],
                                env=env, stdout=log, stderr=subprocess.STDOUT, timeout=120)
    # chainload.py waits for the new m1n1 to come back as a proxy, and this one boots dross instead: its "Reconnection
    # timed out" is the handover. Anything else is a failed load.
    if loaded.returncode and 'Reconnection timed out' not in log_text(out / 'installed-chain.log'):
        raise RuntimeError(f'chainloading stage 1 failed; see {out / "installed-chain.log"}')
    # The installed image has no reach reset; SSH answers from about 20 s, the tailnet later.
    host, _ = reach(key, time.monotonic() + 240)
    if host is None:
        raise RuntimeError('the installed image did not answer SSH within 240 s')
    return host


class Follow:
    """The kernel log streamed into a file, each record once and in order (as kmsg-follow.py does, with this
    session's key and no known_hosts: every hallow image serves the same test host key), restarted if its
    connection drops. The loop on the machine ends with the connection."""
    RECORD = re.compile(rb'^(\d+),(\d+),(\d+),[^;]*;')

    def __init__(self, key, host, path):
        self.key, self.host, self.path, self.child, self.last = key, host, path, None, -1
        import threading
        self.threading = threading

    def poll(self):
        if self.child is None or self.child.poll() is not None:
            argv = ssh_argv(self.key, self.host, 8)
            argv[1:1] = ['-o', 'ServerAliveInterval=5', '-o', 'ServerAliveCountMax=3']
            self.child = subprocess.Popen(argv + ['while /usr/bin/kmsg; do sleep 2; done'], stdout=subprocess.PIPE,
                                          stderr=subprocess.DEVNULL, stdin=subprocess.DEVNULL)
            self.threading.Thread(target=self.copy, args=(self.child,), daemon=True).start()

    def copy(self, child):
        with self.path.open('ab') as out:
            for line in child.stdout:
                m = self.RECORD.match(line)
                if not m:
                    continue
                seq = int(m.group(2))
                # The numbering restarts only at boot; a much lower number is a new boot.
                if seq > self.last or self.last - seq > 100000:
                    out.write(line)
                    out.flush()
                    self.last = seq

    def close(self):
        if self.child is not None and self.child.poll() is None:
            self.child.terminate()
            try:
                self.child.wait(10)
            except subprocess.TimeoutExpired:
                self.child.kill()


def wait_ready(key, host, source, out, follow, interrupted):
    """Polls the boot log until the desktop is ready; returns the log, or raises with what was missing."""
    deadline, problems = time.monotonic() + READY_SECONDS, ['no answer']
    while time.monotonic() < deadline:
        follow.poll()
        text = boot_log(key, host)
        if text is not None:
            (out / 'boot-log.txt').write_text(text)
            ready, problems = readiness(text + log_text(out / 'kmsg.log'), source)
            if ready:
                return text
            if any(p.startswith('failed: ') for p in problems):
                break
        if interrupted():
            raise InterruptedError('stopped before the desktop was ready')
        time.sleep(5)
    raise RuntimeError('desktop not ready: ' + '; '.join(problems))


def end_session(key, host, log):
    """One `reboot`, as a shell would; remote-restart.py's SMC restart only if it hangs (hallow_gate.restart_dross).
    Returns once the gate's ports are back, with what the log shows of the end."""
    import hallow_gate
    started = hallow_gate.restart_dross('root@' + host, key=key)
    # The end shows as the gate's ports (USB comes back before stage 1 decides) or the machine no longer answering.
    deadline, seen_gate = time.monotonic() + 240, False
    while time.monotonic() < deadline and not seen_gate:
        seen_gate = hallow_gate.proxy_up()
        time.sleep(0.5)
    time.sleep(3)
    text = log_text(log)
    return {'restart_requested': bool(started), 'gate_seen': seen_gate,
            'end_problems': ['missing: ' + m for m in END_REQUIRED if m not in text]}


def restore_installed(lease, out, key, host=None):
    """Leave the previous installed desktop reachable after a failed RAM boot/install."""
    if host:
        end_session(key, host, out / 'kmsg.log')
    host = boot_installed(lease, out, key)
    follow = Follow(key, host, out / 'recovery-kmsg.log')
    try:
        # The previous image may have a different source than the failed candidate.
        deadline = time.monotonic() + READY_SECONDS
        while time.monotonic() < deadline:
            follow.poll()
            text = boot_log(key, host)
            if text is not None:
                (out / 'recovery-boot-log.txt').write_text(text)
                sources = re.findall(r'DROSS_SOURCE_SHA=([0-9a-f]{40})', text)
                if sources and readiness(text, sources[-1])[0]:
                    return {'restored_installed_host': host, 'restored_source': sources[-1],
                            'safe_to_release': True}
                if failures(text):
                    raise RuntimeError('restored desktop failed: ' + '; '.join(failures(text)))
            time.sleep(5)
        raise RuntimeError('restored desktop did not become ready')
    finally:
        follow.close()


def supervise(out):
    prepared = json.loads((out / 'prepared.json').read_text())
    build, source, key = Path(prepared['build']), prepared['source'], out / 'ssh-client'
    state = {'phase': 'waiting for the lease', 'status': 'running', 'source': source, 'pid': os.getpid(),
             'started_unix': time.time(), 'safe_to_release': False}

    def update(**values):
        state.update(values)
        save(out / 'result.json', state)

    interrupted = lambda: (out / 'STOP').exists()
    update()
    minutes = prepared['seconds'] // 60 + 20
    lease, granted, follow, host = None, False, None, None
    try:
        lease = Lease(f'cargo xtask run hallow: {source[:12]}, held until stop', minutes, out)
        update(ticket=lease.id)
        granted = lease.wait(interrupted)
        if not granted:
            update(phase='finished', status='stopped', stop_reason='stopped before the lease')
            return
        deadline = time.monotonic() + prepared['seconds']
        update(phase='booting', booted=True)
        ram_boot(build, lease, out / 'boot')
        host, uptime = reach(key, time.monotonic() + REACH_SECONDS)
        if host is None:
            raise RuntimeError(f'hallow did not answer SSH within {REACH_SECONDS} s of the handover')
        update(phase='starting', host=host, reached_at_uptime=uptime)
        follow = Follow(key, host, out / 'kmsg.log')
        wait_ready(key, host, source, out, follow, interrupted)
        update(phase='ready', ready_unix=time.time())
        save(out / 'READY.json', dict(state))
        last = time.monotonic()
        while True:
            if interrupted():
                update(stop_reason='stop')
                break
            if time.monotonic() >= deadline:
                update(stop_reason='lifetime')
                break
            # After READY the session is the user's: a later app failure is recorded, not a reason to end it.
            failed = failures(log_text(out / 'kmsg.log'))
            if failed != state.get('failures_after_ready', []):
                update(failures_after_ready=failed)
            if time.monotonic() - last >= HEARTBEAT_SECONDS:
                last = time.monotonic()
                if lease.yield_requested():
                    update(stop_reason='gpuq yield requested')
                    break
                answered = ssh(key, host, 'cut -d" " -f1 /proc/uptime', timeout=15)
                if answered is None or answered.returncode != 0:
                    # Ended on the machine (the launcher's Restart or Shut Down, the power button) or lost.
                    if hallow_gate_up():
                        update(stop_reason='ended on the machine')
                        host = None
                        break
                update(heartbeat_unix=time.time())
            follow.poll()
            time.sleep(3)
        update(phase='stopping')
        if host:
            update(**end_session(key, host, out / 'kmsg.log'))
            host = None
        update(phase='starting the installed image')
        update(**restore_installed(lease, out, key))
        if state.get('end_problems'):
            update(phase='finished', status='fail', error='; '.join(state['end_problems']))
        else:
            update(phase='finished', status='pass')
    except BaseException as error:
        update(error=repr(error))
        if host and granted:
            try:
                update(phase='restoring the installed image', **restore_installed(lease, out, key, host))
            except BaseException as end_error:
                update(end_error=repr(end_error))
        elif state.get('booted') and granted:
            # Booted but never reached: its reach reset returns it to the gate after 180 s. Hold the lease until then.
            import hallow_gate
            ends = time.monotonic() + 300
            while time.monotonic() < ends and not hallow_gate.proxy_up():
                time.sleep(2)
            update(gate_after_failed_boot=hallow_gate.proxy_up())
            try:
                update(phase='restoring the installed image', **restore_installed(lease, out, key))
            except BaseException as end_error:
                update(end_error=repr(end_error))
        update(phase='finished', status='fail')
    finally:
        if follow:
            follow.close()
        if not granted:
            update(safe_to_release=True)
        if lease and (not granted or state.get('safe_to_release')):
            lease.end(granted, f'cargo xtask run hallow {source[:12]}: {state.get("status")}'
                               f' ({state.get("stop_reason") or state.get("error") or ""}); hallow left on its installed image')
        elif lease:
            update(lease_held=True)
            print(f'Hallow restoration is unconfirmed; gpuq ticket {lease.id} remains held. See {out}.', flush=True)
        update(finished_unix=time.time())


def hallow_gate_up():
    import hallow_gate
    return hallow_gate.proxy_up()


def build_files(directory, out=None):
    """The build's files on this machine. DIRECTORY is HOST:PATH (platform.py's record): used where it is when it is
    here and no out is given, else copied to out (prepare_update.py takes its desktop only from under target/)."""
    host, _, path = directory.rpartition(':')
    names = ('kernel.Image', 'desktop.bundle', 'manifest.json', 'ssh-client')
    if out is None and all(Path(path, name).exists() for name in names):
        return Path(path)
    out = out or Path(DROSS / 'target/hallow-build' / Path(path).name)
    out.mkdir(parents=True, exist_ok=True)
    for name in names:
        if Path(path, name).exists():
            shutil.copy2(Path(path, name), out / name)
        else:
            subprocess.run(['scp', '-q', f'{host}:{path}/{name}', str(out / name)], check=True)
    (out / 'ssh-client').chmod(0o600)
    return out


def start(args):
    out = args.out.resolve()
    if 'target' in out.parts:
        raise SystemExit('the session directory must be outside target/')
    out.mkdir(parents=True)
    build = build_files(args.build)
    shutil.copy2(build / 'ssh-client', out / 'ssh-client')
    (out / 'ssh-client').chmod(0o600)
    save(out / 'prepared.json', {'build': str(build), 'source': args.source, 'seconds': args.seconds})
    command = [sys.executable, str(Path(__file__).resolve()), '_supervise', '--out', str(out)]
    if sys.platform == 'darwin':
        command = ['caffeinate', '-is', *command]
    with (out / 'supervisor.log').open('xb') as log:
        child = subprocess.Popen(command, stdin=subprocess.DEVNULL, stdout=log, stderr=subprocess.STDOUT,
                                 start_new_session=True, cwd=HERE)
    save(out / 'launch.json', {'pid': child.pid, 'command': command})


def install(args):
    sys.path.insert(0, str(DROSS / 'desktop/tools'))
    from ship_boot import ship_boot
    out = args.out.resolve()
    out.mkdir(parents=True)
    build = build_files(args.build, DROSS / 'target/hallow-install' / out.name)
    key = build / 'ssh-client'
    manifest = json.loads((TOOLS / 'host-tools.json').read_text())
    package = out / 'package'
    subprocess.run([sys.executable, str(HERE / 'prepare_update.py'), '--tools', str(TOOLS), '--desktop', str(build),
                    '--out', str(package), '--dtb-sha256', manifest['dtb_sha256']], check=True)
    state = {'source': args.source, 'package': str(package), 'safe_to_release': False}
    lease = Lease(f'cargo xtask install hallow: {args.source[:12]} onto DROSSBOOT', 40, out)
    granted, host = False, None
    try:
        granted = lease.wait(lambda: False)
        state['ticket'] = lease.id
        # The build itself installs it: RAM-booted and ready first, so a build that doesn't come up is never installed.
        print('hallow: booting the build into RAM to check it and install it from there', flush=True)
        ram_boot(build, lease, out / 'boot')
        host, _ = reach(key, time.monotonic() + REACH_SECONDS)
        if host is None:
            raise RuntimeError(f'the RAM-booted build did not answer SSH within {REACH_SECONDS} s')
        follow = Follow(key, host, out / 'ram-kmsg.log')
        try:
            wait_ready(key, host, args.source, out, follow, lambda: False)
            print(f'hallow: the build is up ({host}); installing it on DROSSBOOT', flush=True)
            state['boot_update'] = ship_boot('root@' + host, 'hallow', package / 'boot.bin', key=key,
                                             log=lambda text: print('hallow: ' + text, flush=True), restart_after=False)
            state.update(end_session(key, host, out / 'ram-kmsg.log'))
            host = None
            if state.get('end_problems'):
                raise RuntimeError('; '.join(state['end_problems']))
        finally:
            follow.close()
        print('hallow: starting the installed image from DROSSBOOT', flush=True)
        host = boot_installed(lease, out, key)
        follow = Follow(key, host, out / 'kmsg.log')
        try:
            wait_ready(key, host, args.source, out, follow, lambda: False)
        finally:
            follow.close()
        state.update(status='pass', host=host, safe_to_release=True)
        print(f'hallow: installed {args.source[:12]} on DROSSBOOT; it is running ({host}) and stays up', flush=True)
    except BaseException as error:
        state.update(status='fail', error=repr(error))
        if granted:
            try:
                state.update(restore_installed(lease, out, key, host))
            except BaseException as recovery_error:
                state.update(recovery_error=repr(recovery_error), safe_to_release=False, lease_held=True)
                print(f'Hallow restoration is unconfirmed; gpuq ticket {lease.id} remains held. See {out}.', flush=True)
        raise
    finally:
        save(out / 'result.json', state)
        if not granted or state.get('safe_to_release'):
            lease.end(granted, f'cargo xtask install hallow {args.source[:12]}: {state.get("status")} '
                               f'{state.get("error") or ""}')


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    commands = parser.add_subparsers(dest='command', required=True)
    p = commands.add_parser('start')
    p.add_argument('--build', required=True)
    p.add_argument('--source', required=True)
    p.add_argument('--seconds', type=int, default=43200)
    p.add_argument('--out', type=Path, required=True)
    p = commands.add_parser('install')
    p.add_argument('--build', required=True)
    p.add_argument('--source', required=True)
    p.add_argument('--out', type=Path, required=True)
    for name in ('stop', '_supervise'):
        commands.add_parser(name).add_argument('--out', type=Path, required=True)
    args = parser.parse_args(argv)
    if args.command == 'start':
        start(args)
    elif args.command == 'stop':
        (args.out / 'STOP').touch()
    elif args.command == '_supervise':
        supervise(args.out.resolve())
    elif args.command == 'install':
        install(args)
    return 0


if __name__ == '__main__':
    sys.exit(main())
