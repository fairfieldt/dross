#!/usr/bin/env python3
"""Run a finite Five RAM boot under gpuq and unmatched-board's normal lock.

The image must print `rv-desktop: build SOURCE` and halt. A desktop that runs until Ctrl-D takes the manifest's
options: `expect`, the UART line to boot to (default the build line); `type`, lines `TEXT=>MARKER` to type at the
serial console after it, each waited for, then Ctrl-D and the halt; `required` and `failures`, UART lines the run
must and must not have (failures default to panics, kernel faults and checks FAILED). A graph image (user/init with
desktop_graph's lines, rv64/build-graph.py) sets `graph`, whose build line is init's `DROSS_SOURCE_SHA=SOURCE`, and
`live`: it doesn't halt, so the run ends at `expect` and the warm reset after it stops the system. `build-line` names
another image's build line before the source (`rv-nvme: build ` for rv64/build.sh rv-nvme's images)."""
import errno
import fcntl
import importlib.util
import json
import os
import plistlib
import select
import shlex
import subprocess
from pathlib import Path
import sys
import termios
import time

HERE = Path(__file__).resolve().parent
RV64 = HERE.parent/'rv64'
sys.path.insert(0, str(RV64))
try:
    import netboot
finally:
    sys.path.remove(str(RV64))


def load_runner():
    spec = importlib.util.spec_from_file_location('five_run_unmatched', RV64/'run-unmatched.py')
    module = importlib.util.module_from_spec(spec)
    sys.path.insert(0, str(RV64))
    try: spec.loader.exec_module(module)
    finally: sys.path.remove(str(RV64))
    return module


class RestoringConsole(netboot.Console):
    def __init__(self, port, log):
        self.log = log
        self.fd = None
        self.open_port(port)

    def open_port(self, port):
        fd = os.open(port, os.O_RDWR | os.O_NOCTTY | os.O_NONBLOCK)
        try:
            fcntl.ioctl(fd, termios.TIOCEXCL)
            self.previous = termios.tcgetattr(fd)
            attrs = termios.tcgetattr(fd)
            attrs[0] = attrs[1] = attrs[3] = 0
            attrs[2] = termios.CS8 | termios.CREAD | termios.CLOCAL
            attrs[4] = attrs[5] = termios.B115200
            attrs[6][termios.VMIN] = attrs[6][termios.VTIME] = 0
            termios.tcsetattr(fd, termios.TCSANOW, attrs)
        except BaseException:
            os.close(fd); raise
        self.fd = fd
        self.pending = b''; self.sent = 0; self.carry = b''

    def close(self):
        if self.fd is None:
            return
        try:
            termios.tcsetattr(self.fd, termios.TCSANOW, self.previous)
            if termios.tcgetattr(self.fd) != self.previous: raise RuntimeError('UART settings not restored')
        finally: os.close(self.fd)


class BoundedImageServer(netboot.ImageServer):
    def close(self):
        self.process.stdin.close(); self.process.stdin = None
        try:
            output, _ = self.process.communicate(timeout=30)
        except subprocess.TimeoutExpired:
            self.process.kill()
            output, _ = self.process.communicate(timeout=5)
            self.log.write(output); self.log.flush()
            raise TimeoutError('owned RAM image server did not exit after EOF')
        self.log.write(output); self.log.flush()


def board_uart(registry):
    """Match OpenOCD's unique Dual RS232-HS device and take only its channel B."""
    def children(nodes):
        for node in nodes:
            yield node
            yield from children(node.get('IORegistryEntryChildren', ()))

    devices = {node['locationID']: node for node in children(registry)
               if node.get('idVendor') == 0x0403 and node.get('idProduct') == 0x6010
               and node.get('USB Product Name') == 'Dual RS232-HS'
               and 'bInterfaceNumber' not in node and 'locationID' in node}
    if len(devices) != 1:
        raise RuntimeError('expected exactly one Five FT2232H debug bridge')
    ports = {serial['IOCalloutDevice'] for iface in children(devices.values())
             if iface.get('bInterfaceNumber') == 1 for serial in children([iface])
             if serial.get('IOCalloutDevice', '').startswith('/dev/cu.usbserial-')}
    if len(ports) != 1:
        raise RuntimeError('expected exactly one Five channel B UART')
    return ports.pop()


class Backend:
    def __init__(self, out, manifest):
        self.out = out
        self.manifest = manifest
        self.port = self.discover_uart()

    @staticmethod
    def discover_uart():
        registry = subprocess.check_output(['ioreg', '-a', '-r', '-l', '-c', 'IOUSBHostDevice', '-w0'], timeout=10)
        return board_uart(plistlib.loads(registry))

    def attended_start(self, console):
        baseline = json.loads((self.out/'baseline.json').read_text())
        if not all(baseline.get(k) for k in ('warm_reset', 'board_identity_verified', 'stock_uboot_prompt')):
            raise RuntimeError('attended cold start requires verified idle stock firmware')
        termios.tcflush(console.fd, termios.TCIFLUSH)
        with (self.out/'cold-uart-armed.json').open('x') as receipt:
            json.dump({'ticket': os.environ['GPUQ_TICKET'], 'uart': self.port,
                       'armed_unix': time.time()}, receipt)
        print('Waiting for an attended AC cycle and the fresh SPL banner.', flush=True)
        deadline = time.monotonic() + 600
        prefix = b'U-Boot SPL '
        carry = b''
        while time.monotonic() < deadline:
            if console.fd is None:
                try:
                    self.port = self.discover_uart()
                    console.open_port(self.port)
                except (FileNotFoundError, RuntimeError):
                    time.sleep(.1)
                    continue
            if not select.select([console.fd], [], [], .2)[0]:
                continue
            try:
                data = os.read(console.fd, 65536)
            except BlockingIOError:
                continue
            except OSError as error:
                if error.errno not in (errno.ENXIO, errno.EIO, errno.ENODEV):
                    raise
                data = b''
            if not data:
                os.close(console.fd)
                console.fd = None
                carry = b''
                continue
            carry += data
            start = carry.find(prefix)
            if start >= 0:
                console.carry = carry[start:]
                return
            carry = carry[-len(prefix):]
        raise TimeoutError('no fresh SPL banner during attended cold start')

    def run(self, session=None):
        runner = load_runner()
        runner.netboot.Console = RestoringConsole
        old_args = sys.argv
        old_fetch = runner.netboot.fetch if session is not None else None
        old_server = runner.netboot.ImageServer if session is not None else None
        try:
            options = self.manifest.get('options') or {}
            # A standalone acceptance image carries its programs: no bundle.
            bundle = self.out/'artifacts/desktop.bundle'
            sys.argv = [str(RV64/'run-unmatched.py'), str(self.out/'artifacts/kernel.Image'),
                        *(['--initrd', str(bundle)] if bundle.exists() else []), '--port', self.port,
                        '--log', str(self.out/'uart.log'), '--expect', options.get('expect', build_marker(self.manifest)),
                        '--timeout', str(self.manifest['duration_seconds'])]
            for line in options.get('type', []): sys.argv += ['--type', line]
            # A graph image (user/init's desktop) doesn't halt on Ctrl-D: the run ends at `expect`, and the warm
            # reset after it stops the system.
            if options.get('live'): sys.argv += ['--live']
            if session is not None:
                import five_desktop
                sys.argv[sys.argv.index('--expect')+1] = five_desktop.READY_MARKER
                sys.argv[sys.argv.index('--timeout')+1] = str(min(240, self.manifest['duration_seconds']))
                sys.argv += ['--type', 'desktop custody']
                runner.typed_session = lambda console, lines: session(console)
                loaded = {}
                def verified_fetch(console, server, label, address, data):
                    result = old_fetch(console, server, label, address, data)
                    # fetch returns only after the board's SHA-256 matches these bytes.
                    import hashlib
                    loaded[label] = {'address': address, 'bytes': len(data),
                                     'sha256': hashlib.sha256(data).hexdigest()}
                    five_desktop.save(self.out/'loaded-ram.json', loaded)
                    return result
                runner.netboot.fetch = verified_fetch
                runner.netboot.ImageServer = BoundedImageServer
            if options.get('attended-cold'):
                runner.main(attended_start=self.attended_start)
            else:
                runner.main()
        finally:
            if session is not None:
                runner.netboot.fetch = old_fetch
                runner.netboot.ImageServer = old_server
            sys.argv = old_args
    def warm_reset(self, name):
        runner = load_runner()
        # A failed reset may already have produced both logs. Keep that evidence and
        # give the guarded recovery attempt its own files.
        original = name
        attempt = 1
        while any((self.out/(name+suffix)).exists() for suffix in ('-uart.log', '-jtag.log')):
            attempt += 1
            name = f'{original}-{attempt}'
        with (self.out/(name+'-uart.log')).open('xb') as uart, (self.out/(name+'-jtag.log')).open('xb') as debug:
            console = RestoringConsole(self.port, uart)
            try:
                runner.run_jtag(RV64/'unmatched.cfg', debug, 'init; reset run; shutdown', timeout=20)
                console.start_of_boot(30); console.until(b'Hit any key to stop autoboot', 30)
                console.write(b'\r'); console.until(b'=> ', 5)
            finally: console.close()
        text = (self.out/(name+'-uart.log')).read_text(errors='replace')
        if 'SiFive HiFive Unmatched A00' not in text or 'SF105SZ211900033' not in text:
            raise RuntimeError('stock U-Boot identity not verified')
        return {'warm_reset': True, 'board_identity_verified': True, 'stock_uboot_prompt': True}
    def baseline(self): return self.warm_reset('baseline')
    def recover(self): return self.warm_reset('recovery')


def build_marker(manifest):
    """The line saying which build ran: rv-desktop's, or for a graph image (`graph` option) the one init's
    `check /bin/busybox 0 echo DROSS_SOURCE_SHA=...` line prints."""
    options = manifest.get('options') or {}
    if options.get('graph'):
        return 'DROSS_SOURCE_SHA='+manifest['source_commit_claimed']
    # A standalone acceptance image's own build line (`rv-nvme: build `, say).
    return options.get('build-line', 'rv-desktop: build ')+manifest['source_commit_claimed']


DEFAULT_FAILURES = ['panic', 'kernel fault', 'checks FAILED']


def judge(text, manifest):
    """What the UART log lacks or has that fails the run."""
    options = manifest.get('options') or {}
    missing = [m for m in [build_marker(manifest), *options.get('required', [])] if m not in text]
    return ['missing: '+m for m in missing]+[m for m in options.get('failures', DEFAULT_FAILURES) if m in text]


def execute(manifest, out, backend, interrupted=lambda: False):
    if manifest.get('profile') == 'five-desktop':
        import five_desktop
        return five_desktop.execute(manifest, out, backend, interrupted)
    state = {'target': 'five', 'profile': 'five-boot', 'status': 'fail', 'safe_to_release': False,
             'restoration_verified': False, 'source_commit_claimed': manifest['source_commit_claimed'],
             'hardware_verified': False, 'started_unix': time.time()}
    def save(**kwargs):
        state.update(kwargs); tmp = out/'result.tmp'; tmp.write_text(json.dumps(state, indent=2)+'\n'); tmp.replace(out/'result.json')
    save(phase='native-run')
    problem = None; started = False
    try:
        if interrupted(): raise InterruptedError('interrupted before boot')
        started = True
        baseline = backend.baseline()
        (out/'baseline.json').write_text(json.dumps(baseline, indent=2)+'\n')
        if not all(baseline.get(k) for k in ('warm_reset', 'board_identity_verified', 'stock_uboot_prompt')):
            raise RuntimeError('initial board identity not verified')
        if interrupted(): raise InterruptedError('interrupted before boot')
        backend.run()
        uart = out/'uart.log'
        problems = judge(uart.read_text(errors='replace') if uart.exists() else '', manifest)
        save(uart_problems=problems)
        if problems: raise RuntimeError('UART log: '+'; '.join(problems))
        if interrupted(): raise InterruptedError('interrupted during boot')
    except BaseException as error:
        problem = error; save(error=repr(error))
    finally:
        try:
            if not started:
                save(safe_to_release=True, restoration_verified=True)
            else:
                save(phase='powered-warm-reset')
                recovery = backend.recover()
                (out/'recovery.json').write_text(json.dumps(recovery, indent=2)+'\n')
                if not all(recovery.get(k) for k in ('warm_reset', 'board_identity_verified', 'stock_uboot_prompt')):
                    raise RuntimeError('stock U-Boot recovery not verified')
                save(safe_to_release=True, restoration_verified=True)
        except BaseException as error:
            save(recovery_error=repr(error), safe_to_release=False)
        save(phase='finished', status='pass' if problem is None and state['restoration_verified'] else 'fail', finished_unix=time.time())
    return state


def verify_parent_lock():
    pid = os.getppid()
    for _ in range(12):
        raw = subprocess.check_output(['ps', '-ww', '-p', str(pid), '-o', 'ppid=,args='], text=True).strip()
        parent, _, args = raw.partition(' ')
        parts = shlex.split(args)
        if any(Path(part).name == 'five_guard.py' for part in parts): return
        pid = int(parent)
        if pid <= 1: break
    raise RuntimeError('must be inside unmatched-board normal-class lock')


def main():
    if not os.environ.get('GPUQ_TICKET', '').isdigit(): raise RuntimeError('must run inside gpuq')
    verify_parent_lock()
    out = Path(sys.argv[2]); manifest = json.loads(Path(sys.argv[1]).read_text())
    state = execute(manifest, out, Backend(out, manifest), lambda: (out/'STOP').exists() or
                    manifest.get('profile') == 'five-desktop' and (out.parent/'STOP').exists())
    return 0 if state['status'] == 'pass' else 1


if __name__ == '__main__': sys.exit(main())
