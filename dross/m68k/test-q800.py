#!/usr/bin/env python3
"""Boot an xtask q800 image on real QEMU, interact, and test isolation."""
import argparse
import json
import os
from pathlib import Path
import select
import shlex
import struct
import subprocess
import sys
import tempfile
import time

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / 'tools'))
from vm_session import Q800_PROMPT, Q800_UNAME, q800_boot_command, serial_readiness, serial_problems


class Guest:
    def __init__(self, image, initrd):
        self.command = q800_boot_command(image, 'stdio', initrd)
        self.transcript = b''
        self.offset = 0

    def __enter__(self):
        print('+', shlex.join(map(str, self.command)), flush=True)
        self.process = subprocess.Popen(self.command, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                                        stderr=subprocess.STDOUT)
        return self

    def __exit__(self, *_):
        if self.process.poll() is None:
            self.process.terminate()
            try:
                self.process.wait(3)
            except subprocess.TimeoutExpired:
                self.process.kill()
                self.process.wait()
        self.process.stdin.close()
        self.process.stdout.close()
        print(self.text)

    @property
    def text(self):
        return self.transcript.decode(errors='replace').replace('\r\n', '\n')

    def expect(self, output):
        deadline = time.monotonic() + 8
        while True:
            text = self.text
            found = text.find(output, self.offset)
            if found != -1:
                self.offset = found + len(output)
                return
            if len(self.transcript) > 128 * 1024:
                raise RuntimeError('unexpectedly large console output')
            wait = max(0, deadline - time.monotonic())
            if not wait or not select.select([self.process.stdout], [], [], wait)[0]:
                raise RuntimeError(f'timed out waiting for {output!r}')
            data = os.read(self.process.stdout.fileno(), 4096)
            if not data:
                raise RuntimeError(f'QEMU exited while waiting for {output!r}')
            self.transcript += data

    def send(self, data):
        self.process.stdin.write(data)
        self.process.stdin.flush()

    def type_command(self, command):
        # Handshake with the shell's echo; the SCC has one receive byte.
        for char in command:
            self.send(char.encode())
            self.expect(char)
        self.send(b'\n')
        self.expect('\n')


def replace_entry(elf, instruction):
    """Patch the first instruction in a disposable copy, not the shipped task."""
    entry, phoff = struct.unpack_from('>II', elf, 24)
    phentsize, phnum = struct.unpack_from('>HH', elf, 42)
    for i in range(phnum):
        tag, off, va, _, filesz = struct.unpack_from('>IIIII', elf, phoff + i * phentsize)
        if tag == 1 and va <= entry and entry + len(instruction) <= va + filesz:
            at = off + entry - va
            return elf[:at] + instruction + elf[at + len(instruction):]
    raise ValueError('no file-backed entry point')


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('image', type=Path, help='q800 xtask image directory')
    image = parser.parse_args().image.resolve()
    manifest = json.loads((image / 'image.json').read_text())
    if manifest['profile'] == 'q800-shared':
        with Guest(image, image / 'boot.bundle') as guest:
            guest.expect('Dross/m68k: shared kernel on QEMU Quadra 800 (68040)\n')
            guest.expect(f'DROSS_SOURCE_SHA={manifest["source"]}\n')
            guest.expect('boot ok: 68040 shared scheduler starting init\n')
            # Init's log and the service share a UART; they can interleave.
            guest.expect(Q800_PROMPT)
            if 'init: all checks passed\n' not in guest.text:
                guest.expect('init: all checks passed\n')
            guest.type_command('uname')
            guest.expect(Q800_UNAME)
            ready, problems = serial_readiness(guest.text, manifest['source'])
            if not ready:
                raise RuntimeError(f'serial readiness failed: {problems}')
            guest.type_command('echo shared-q800')
            guest.expect('shared-q800\n' + Q800_PROMPT)
            guest.type_command('sleep')
            guest.expect('timer woke a sleeping native task\n' + Q800_PROMPT)
            guest.type_command('check')
            guest.expect('native 64-bit atomics passed\n' + Q800_PROMPT)
            guest.type_command('restart')
            guest.expect('leaving console service; init will restart it\n')
            # Init's log and the service share a UART; they can interleave.
            guest.expect(Q800_PROMPT)
            if 'init: service q800-console: start 2\n' not in guest.text:
                guest.expect('init: service q800-console: start 2\n')
            guest.type_command('echo after-restart')
            guest.expect('after-restart\n' + Q800_PROMPT)
            guest.type_command('sleep')
            guest.expect('timer woke a sleeping native task\n' + Q800_PROMPT)
            if problems := serial_problems(guest.text):
                raise RuntimeError(f'shared kernel/service fault: {problems}')
        print('q800 shared smoke: PASS (Dross kernel, init, interactive native task, timer wake, atomics, service restart)')
        return
    if manifest['profile'] != 'q800-serial':
        parser.error('expected a q800 image')
    initrd = image / 'init.elf'

    with Guest(image, initrd) as guest:
        guest.expect('Dross/m68k: QEMU Quadra 800 (68040)\n')
        guest.expect(f'DROSS_SOURCE_SHA={manifest["source"]}\n')
        guest.expect('Dross/m68k: MMU on; entering user mode at 0x10000000\n')
        guest.expect('q800-init: serial shell ready (type help)\n' + Q800_PROMPT)
        guest.send(b'uname\n')
        guest.expect("uname\nDross m68k 68040 QEMU Quadra 800\n" + Q800_PROMPT)
        guest.send(b'check\r\n')
        guest.expect('copyin rejected kernel, SCC and stack-guard addresses; unknown syscall rejected\n' + Q800_PROMPT)
        # Include a delete and CRLF, then require the result on its own line
        # (matching typed/echoed input alone is not enough).
        guest.send(b'echo q800-smokx\x7fe\r\n')
        guest.expect('\nq800-smoke\n' + Q800_PROMPT)
        guest.send(b'not-a-command\n')
        guest.expect('unknown command: not-a-command\n' + Q800_PROMPT)

    elf = initrd.read_bytes()
    with tempfile.TemporaryDirectory(prefix='dross-q800-test-') as tmp:
        for name, code, vector in [
            ('privileged-sr', '46fc2700', 8),          # MOVE.W #$2700,SR
            ('direct-kernel-read', '103900010000', 2),  # MOVE.B ($10000).L,D0
            ('direct-scc-read', '10395000c022', 2),     # MOVE.B ($5000c022).L,D0
            ('stack-guard-read', '103910ffbfff', 2),    # MOVE.B ($10ffbfff).L,D0
            ('write-user-text', '423910000000', 2),     # CLR.B ($10000000).L
        ]:
            fixture = Path(tmp) / f'{name}.elf'
            fixture.write_bytes(replace_entry(elf, bytes.fromhex(code)))
            with Guest(image, fixture) as guest:
                guest.expect(f'Dross/m68k: user fault vector=0x{vector:08x} pc=0x10000000\n')
        fixture = Path(tmp) / 'bad.elf'
        fixture.write_bytes(b'not an ELF')
        with Guest(image, fixture) as guest:
            guest.expect('Dross/m68k: KERNEL PANIC: invalid boot-task ELF\n')
    print('q800 smoke: PASS (serial interaction, user privilege, MMU protection, ELF rejection)')


if __name__ == '__main__':
    main()
