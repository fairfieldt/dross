#!/usr/bin/env python3
"""Run a finite Five RAM boot under gpuq and unmatched-board's normal lock."""
import fcntl
import importlib.util
import json
import os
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
        self.fd = os.open(port, os.O_RDWR | os.O_NOCTTY | os.O_NONBLOCK)
        try:
            fcntl.ioctl(self.fd, termios.TIOCEXCL)
            self.previous = termios.tcgetattr(self.fd)
            attrs = termios.tcgetattr(self.fd)
            attrs[0] = attrs[1] = attrs[3] = 0
            attrs[2] = termios.CS8 | termios.CREAD | termios.CLOCAL
            attrs[4] = attrs[5] = termios.B115200
            attrs[6][termios.VMIN] = attrs[6][termios.VTIME] = 0
            termios.tcsetattr(self.fd, termios.TCSANOW, attrs)
        except BaseException:
            os.close(self.fd); raise
        self.pending = b''; self.sent = 0; self.carry = b''

    def close(self):
        try:
            termios.tcsetattr(self.fd, termios.TCSANOW, self.previous)
            if termios.tcgetattr(self.fd) != self.previous: raise RuntimeError('UART settings not restored')
        finally: os.close(self.fd)


class Backend:
    def __init__(self, out, manifest): self.out = out; self.manifest = manifest
    def run(self):
        runner = load_runner()
        runner.netboot.Console = RestoringConsole
        old_args = sys.argv
        try:
            sys.argv = [str(RV64/'run-unmatched.py'), str(self.out/'artifacts/kernel.Image'),
                        '--initrd', str(self.out/'artifacts/desktop.bundle'), '--port', '/dev/cu.usbserial-211201',
                        '--log', str(self.out/'uart.log'), '--expect', 'rv-desktop: build '+self.manifest['source_commit_claimed'],
                        '--timeout', str(self.manifest['duration_seconds'])]
            runner.main()
        finally: sys.argv = old_args
    def warm_reset(self, name):
        runner = load_runner()
        with (self.out/(name+'-uart.log')).open('xb') as uart, (self.out/(name+'-jtag.log')).open('xb') as debug:
            console = RestoringConsole('/dev/cu.usbserial-211201', uart)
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


def execute(manifest, out, backend, interrupted=lambda: False):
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
        if any(Path(part).name == 'unmatched-board' for part in parts) and 'run' in parts and '--class' in parts:
            at = parts.index('--class')
            if parts[at+1:at+2] == ['normal']: return
        pid = int(parent)
        if pid <= 1: break
    raise RuntimeError('must be inside unmatched-board normal-class lock')


def main():
    if not os.environ.get('GPUQ_TICKET', '').isdigit(): raise RuntimeError('must run inside gpuq')
    verify_parent_lock()
    out = Path(sys.argv[2]); manifest = json.loads(Path(sys.argv[1]).read_text())
    state = execute(manifest, out, Backend(out, manifest), lambda: (out/'STOP').exists())
    return 0 if state['status'] == 'pass' else 1


if __name__ == '__main__': sys.exit(main())
