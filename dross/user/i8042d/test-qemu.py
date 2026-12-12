#!/usr/bin/env python3
"""Tests i8042d in QEMU's PC, whose 8042 has a PS/2 keyboard and a wheel mouse on it: input goes in through QMP, as a
person's would, and i8042-check logs what reaches the seat, decoded as the window server decodes it.

  test-qemu.py HOST DIR [CASE...]      on a machine without KVM: builds, copies to DIR on HOST, runs there, fetches the logs
  test-qemu.py run DIR STAMP [CASE...] on HOST, in DIR: what the line above runs
  ACCEL=tcg test-qemu.py HOST DIR      QEMU's own Pentium, which faults on any instruction a Pentium lacks

Every case boots the same bundle (i586/build.sh) on a Pentium with 112 MB, as i586/run-qemu.sh does, and fails at the
first thing that doesn't happen as it should. The logs land in target/i586/i8042/: each boot's serial log, named for
the case, KVM or TCG and the time, and the verdicts.

  input    input typed and moved from the moment QEMU starts, while i8042d sets up at boot; then each key of a PC and
           a Japanese keyboard, E0 and E1 sequences and the shifts QEMU wraps Print Screen in among them, and the
           mouse's movement, buttons and wheel, each producing exactly the seat records it should
  restart  keys and a button held across an `initctl restart` (the old run lets go) and across a crash (the window
           server lets go for it); typing and movement going on through a restart and a crash, of which nothing
           arrives garbled and nothing stays held; a stop that leaves the controller quiet, input while stopped that
           never arrives, and a start after it
  absent   no 8042 at all (`-machine i8042=off`): i8042d starts again five times, further apart each time, then waits
           for its stop
"""
import json
import os
import re
import shlex
import socket
import subprocess
import sys
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
DROSS = HERE.parents[1]
OUT = DROSS / 'target/i586/i8042'
BUNDLE = 'i8042'
RELEASE = DROSS / 'target/i586-unknown-none/release'
CONF = '''channel seat
channel ctl
initctl ctl
ioport i8042-data 0x60 1
ioport i8042-command 0x64 1
gsi i8042-keyboard 1 1
gsi i8042-pointer 12 1
ioport com2 0x2f8 8
service i8042d @i8042-data=data @i8042-command=command @i8042-keyboard=keyboard-irq @i8042-pointer=pointer-irq @seat=seat
native-check i8042-check 0 @seat=seat @ctl=initctl @com2=serial
reboot
'''
CASES = ['input', 'restart', 'absent']
WHOLE = 'keyboard, pointing device with a wheel'


def ready(run):
    """i8042d's line for a start of run `run` that found both devices; group 1 is how many bytes it threw away."""
    return f'^i8042d: ready: run {run}, {WHOLE}(?:; ([0-9]+) bytes sent before the devices were set up thrown away)?$'

# What QEMU's exit status is when init reports every check passed (run-qemu.sh).
PASSED = 33
FAILURES = re.compile('panic|FAIL|would refuse|not let go|could not be left quiet')


class Failure(Exception):
    pass


# Keys pressed in order and let go in reverse, and the seat's key records they make: usage, state, modifier byte.
KEYS = [
    (['a'], ['04 down 00', '04 up 00']),
    (['shift', 'a'], ['e1 down 02', '04 down 02', '04 up 02', 'e1 up 00']),
    (['ctrl_r'], ['e4 down 10', 'e4 up 00']),
    (['alt_r'], ['e6 down 40', 'e6 up 00']),
    (['meta_l'], ['e3 down 08', 'e3 up 00']),
    (['meta_r'], ['e7 down 80', 'e7 up 00']),
    # QEMU's name for the Menu key, between right Windows and right Ctrl.
    (['compose'], ['65 down 00', '65 up 00']),
    (['up'], ['52 down 00', '52 up 00']),
    (['kp_8'], ['60 down 00', '60 up 00']),
    (['down'], ['51 down 00', '51 up 00']),
    (['left'], ['50 down 00', '50 up 00']),
    (['right'], ['4f down 00', '4f up 00']),
    (['insert'], ['49 down 00', '49 up 00']),
    (['delete'], ['4c down 00', '4c up 00']),
    (['home'], ['4a down 00', '4a up 00']),
    (['end'], ['4d down 00', '4d up 00']),
    (['pgup'], ['4b down 00', '4b up 00']),
    (['pgdn'], ['4e down 00', '4e up 00']),
    (['kp_enter'], ['58 down 00', '58 up 00']),
    (['ret'], ['28 down 00', '28 up 00']),
    (['kp_divide'], ['54 down 00', '54 up 00']),
    (['slash'], ['38 down 00', '38 up 00']),
    (['kp_multiply'], ['55 down 00', '55 up 00']),
    (['print'], ['46 down 00', '46 up 00']),
    (['shift', 'print'], ['e1 down 02', '46 down 02', '46 up 02', 'e1 up 00']),
    (['pause'], ['48 down 00', '48 up 00']),
    (['ctrl', 'pause'], ['e0 down 01', '48 down 01', '48 up 01', 'e0 up 00']),
    (['esc'], ['29 down 00', '29 up 00']),
    (['f1'], ['3a down 00', '3a up 00']),
    (['f10'], ['43 down 00', '43 up 00']),
    (['f11'], ['44 down 00', '44 up 00']),
    (['f12'], ['45 down 00', '45 up 00']),
    (['1'], ['1e down 00', '1e up 00']),
    (['0'], ['27 down 00', '27 up 00']),
    (['z'], ['1d down 00', '1d up 00']),
    (['spc'], ['2c down 00', '2c up 00']),
    (['backspace'], ['2a down 00', '2a up 00']),
    (['tab'], ['2b down 00', '2b up 00']),
    (['caps_lock'], ['39 down 00', '39 up 00']),
    (['num_lock'], ['53 down 00', '53 up 00']),
    (['scroll_lock'], ['47 down 00', '47 up 00']),
    (['less'], ['64 down 00', '64 up 00']),
    # The C1MSX's own keyboard is Japanese: Hankaku/Zenkaku, Muhenkan, Henkan, Katakana/Hiragana, Yen and Ro.
    (['grave_accent'], ['35 down 00', '35 up 00']),
    (['muhenkan'], ['8b down 00', '8b up 00']),
    (['henkan'], ['8a down 00', '8a up 00']),
    (['katakanahiragana'], ['88 down 00', '88 up 00']),
    (['yen'], ['89 down 00', '89 up 00']),
    (['ro'], ['87 down 00', '87 up 00']),
    (['ctrl', 'alt', 'delete'], ['e0 down 01', 'e2 down 05', '4c down 05', '4c up 05', 'e2 up 01', 'e0 up 00']),
]
# What a run's start, a stream of Right and of movement right and down, and the releases around a restart may put on
# the seat: anything else is a byte read out of its place.
STREAMED = re.compile(r'(reset run \d+ released \d+|(released )?(key 4f (down|up) mods 00|keys 00 (4f|00)( 00){5}|motion \d+ \d+ up))')


def seat_lines(text):
    """The seat records i8042-check logged in `text`, without its name."""
    lines = [line[len('i8042-check: '):] for line in text.splitlines() if line.startswith('i8042-check: ')]
    return [line for line in lines if not line.startswith(('order ', 'ready'))]


class Guest:
    """One boot of the bundle in QEMU, with its serial log, QMP and the second serial port that carries orders."""

    def __init__(self, directory, case, accel, stamp, machine=''):
        self.directory = directory
        self.slow = 6 if accel == 'tcg' else 1
        self.log = directory / f'{case}-{accel}-{stamp}.serial.log'
        qmp, orders = directory / f'{case}.qmp', directory / f'{case}.orders'
        for path in (qmp, orders):
            path.unlink(missing_ok=True)
        self.process = subprocess.Popen(
            ['timeout', str(240 * self.slow), 'qemu-system-i386', '-machine', f'pc,accel={accel}{machine}', '-cpu', 'pentium', '-m', '112',
             '-display', 'none', '-serial', f'file:{self.log}', '-chardev', f'socket,id=orders,path={orders},server=on,wait=off',
             '-serial', 'chardev:orders', '-qmp', f'unix:{qmp},server=on,wait=off', '-no-reboot',
             '-device', 'isa-debug-exit,iobase=0xf4,iosize=0x04', '-kernel', f'{BUNDLE}.kernel', '-initrd', f'{BUNDLE}.bundle'],
            cwd=directory)
        self.qmp = self.connect(qmp)
        self.qmp_file = self.qmp.makefile('rwb')
        self.reply()
        self.execute('qmp_capabilities')
        self.orders = self.connect(orders)
        self.mark = 0

    def connect(self, path):
        end = time.monotonic() + 10
        while True:
            try:
                connection = socket.socket(socket.AF_UNIX)
                connection.connect(str(path))
                return connection
            except OSError:
                connection.close()
                if time.monotonic() > end or self.process.poll() is not None:
                    raise Failure(f'QEMU made no socket {path.name}')
                time.sleep(0.05)

    def reply(self):
        line = self.qmp_file.readline()
        if not line:
            raise Failure('QMP closed')
        return json.loads(line)

    def execute(self, command, **arguments):
        self.qmp_file.write(json.dumps({'execute': command, **({'arguments': arguments} if arguments else {})}).encode() + b'\n')
        self.qmp_file.flush()
        while True:
            reply = self.reply()
            if 'return' in reply:
                return reply['return']
            if 'error' in reply:
                raise Failure(f'QMP {command}: {reply["error"]}')

    def events(self, *events):
        self.execute('input-send-event', events=list(events))

    def key(self, name, down):
        self.events({'type': 'key', 'data': {'down': down, 'key': {'type': 'qcode', 'data': name}}})

    def tap(self, keys):
        for name in keys:
            self.key(name, True)
            time.sleep(0.02)
        for name in reversed(keys):
            self.key(name, False)
            time.sleep(0.02)

    def move(self, dx, dy):
        self.events({'type': 'rel', 'data': {'axis': 'x', 'value': dx}}, {'type': 'rel', 'data': {'axis': 'y', 'value': dy}})

    def button(self, name, down):
        self.events({'type': 'btn', 'data': {'down': down, 'button': name}})

    def order(self, letter):
        self.orders.sendall(letter.encode())

    def text(self):
        try:
            text = self.log.read_bytes().decode(errors='replace').replace('\r', '')
        except FileNotFoundError:
            return ''
        return text[:text.rfind('\n') + 1]

    def now(self):
        return len(self.text())

    def find(self, pattern, since=0):
        return re.compile(pattern, re.M).search(self.text(), since)

    def wait(self, pattern, seconds=10, since=None):
        """Waits for a line matching `pattern` after the last one waited for (or after `since`)."""
        end = time.monotonic() + seconds * self.slow
        while True:
            found = self.find(pattern, self.mark if since is None else since)
            if found:
                self.mark = found.end()
                return found
            if self.process.poll() is not None:
                raise Failure(f'QEMU exited with {self.process.returncode} before `{pattern}`')
            if time.monotonic() > end:
                raise Failure(f'no `{pattern}` within {seconds * self.slow} s')
            time.sleep(0.02)

    def seat(self, since):
        return seat_lines(self.text()[since:])

    def settle(self, seconds=0.3):
        time.sleep(seconds * self.slow)

    def finish(self):
        """Ends the check program, and with it the run; QEMU must exit as init passing every check makes it."""
        self.order('q')
        self.wait(r'^init: all checks passed$', 20)
        try:
            status = self.process.wait(30 * self.slow)
        except subprocess.TimeoutExpired:
            raise Failure('QEMU did not exit after init passed')
        if status != PASSED:
            raise Failure(f'QEMU exited with {status}, not {PASSED}')
        bad = [line for line in self.text().splitlines() if FAILURES.search(line)]
        if bad:
            raise Failure(f'the log has `{bad[0]}`')

    def close(self):
        if self.process.poll() is None:
            self.process.terminate()
            self.process.wait()
        self.qmp.close()
        self.orders.close()


def expect_keys(guest, keys, wanted):
    """Taps `keys` and checks that the seat's key records are exactly `wanted`, and nothing is left held."""
    start = guest.now()
    guest.tap(keys)
    usage, state, modifiers = wanted[-1].split()
    guest.wait(f'^i8042-check: key {usage} {state} mods {modifiers}$', since=start)
    guest.settle(0.1)
    lines = guest.seat(start)
    got = [line[4:].replace(' mods', '') for line in lines if line.startswith('key ')]
    if got != wanted:
        raise Failure(f'{"+".join(keys)}: the seat had {got}, not {wanted}')
    states = [line for line in lines if line.startswith('keys ')]
    if not states or states[-1] != 'keys 00 00 00 00 00 00 00':
        raise Failure(f'{"+".join(keys)}: the keyboard state ends {states[-1:]}')


def expect_pointer(guest, act, wanted, label):
    """Does `act` and checks that the seat's pointer records are exactly `wanted`."""
    start = guest.now()
    act()
    if wanted:
        guest.wait(f'^i8042-check: {re.escape(wanted[-1])}$', since=start)
    guest.settle(0.2)
    got = [line for line in guest.seat(start) if line.startswith(('motion', 'wheel', 'secondary'))]
    if got != wanted:
        raise Failure(f'{label}: the seat had {got}, not {wanted}')


def stream(guest, until, orders=()):
    """Types Right and moves the pointer right and down, one event every 5 ms, giving each of `orders` (an event's
    number and an order) on the way, until a line matching `until` and a moment more; then checks that all that reached the seat in the meantime is what
    could have, that typing reached it after `until`, and that nothing is left held. How many bytes the start threw
    away (`until`'s group 1), how many records reached the seat and how many events were sent."""
    start = guest.now()
    sent, found, end = 0, None, time.monotonic() + 30 * guest.slow
    while found is None or time.monotonic() < found + 0.4 * guest.slow:
        if sent % 3 == 2:
            guest.move(1, 1)
        else:
            guest.key('right', sent % 3 == 0)
        sent += 1
        for at, order in orders:
            if sent == at:
                guest.order(order)
        time.sleep(0.005)
        if found is None and guest.find(until, start):
            found = time.monotonic()
        if time.monotonic() > end:
            raise Failure(f'no `{until}` within {30 * guest.slow} s of typing')
    guest.key('right', False)
    guest.settle(0.5)
    matched = guest.find(until, start)
    guest.mark = max(guest.mark, matched.end())
    lines = guest.seat(start)
    wrong = [line for line in lines if not STREAMED.fullmatch(line)]
    if wrong:
        raise Failure(f'while typing through `{until}`: the seat had {wrong[:6]} among {len(lines)} records')
    after = guest.seat(matched.end())
    if not any(line == 'key 4f down mods 00' for line in after) or not any(line.startswith('motion') for line in after):
        raise Failure(f'no typing or movement reached the seat after `{until}`: {after[:6]}')
    states = [line for line in lines if line.startswith(('keys ', 'released keys '))]
    if states[-1:] != ['keys 00 00 00 00 00 00 00']:
        raise Failure(f'after typing through `{until}` the keyboard state ends {states[-1:]}')
    return int(matched[1] or 0), len(lines), sent


def case_input(guest, say):
    thrown, records, sent = stream(guest, ready(1))
    say(f'typed and moved from power-on through the first start: {sent} events, {records} seat records, none out of place; '
        f'the start threw away {thrown} bytes')
    guest.wait(r'^i8042-check: ready$', since=0)
    for keys, wanted in KEYS:
        expect_keys(guest, keys, wanted)
    say(f'{len(KEYS)} keys and chords each made exactly their records')
    # Alt with Print Screen is SysRq, a code of its own; QEMU also lets Alt go and presses it again around it, as a
    # keyboard does. Only the key is checked.
    start = guest.now()
    guest.tap(['alt', 'print'])
    guest.wait('^i8042-check: key 46 up mods 04$', since=start)
    guest.settle(0.2)
    lines = guest.seat(start)
    keys = [line for line in lines if line.startswith('key ')]
    states = [line for line in lines if line.startswith('keys ')]
    if 'key 46 down mods 04' not in keys or any(not line.startswith(('key 46 ', 'key e2 ')) for line in keys) or \
            states[-1:] != ['keys 00 00 00 00 00 00 00']:
        raise Failure(f'Alt+Print Screen made {keys}, ending {states[-1:]}')
    expect_pointer(guest, lambda: guest.move(5, 3), ['motion 5 3 up'], 'right and down')
    expect_pointer(guest, lambda: guest.move(-7, -2), ['motion -7 -2 up'], 'left and up')
    expect_pointer(guest, lambda: guest.button('left', True), ['motion 0 0 down'], 'primary pressed')
    expect_pointer(guest, lambda: guest.move(2, 2), ['motion 2 2 down'], 'dragged')
    expect_pointer(guest, lambda: guest.button('left', False), ['motion 0 0 up'], 'primary let go')
    expect_pointer(guest, lambda: (guest.button('right', True), guest.button('right', False)), ['secondary'], 'secondary')
    expect_pointer(guest, lambda: (guest.button('middle', True), guest.button('middle', False), guest.move(1, 0)), ['motion 1 0 up'], 'middle')
    expect_pointer(guest, lambda: (guest.button('wheel-up', True), guest.button('wheel-up', False)), ['wheel 1'], 'wheel away')
    expect_pointer(guest, lambda: (guest.button('wheel-down', True), guest.button('wheel-down', False)), ['wheel -1'], 'wheel towards')
    # Further than one packet carries: the rest follows in more.
    start = guest.now()
    guest.move(300, -200)
    guest.settle(0.5)
    moved = [line.split() for line in guest.seat(start)]
    if any(len(line) != 4 or line[0] != 'motion' or line[3] != 'up' for line in moved) or \
            (sum(int(line[1]) for line in moved), sum(int(line[2]) for line in moved)) != (300, -200):
        raise Failure(f'a long movement made {moved}')
    say(f'movement, both buttons, the middle button, the wheel both ways and a long movement in {len(moved)} packets')


def held(guest, keys, button):
    start = guest.now()
    for name in keys:
        guest.key(name, True)
        time.sleep(0.02)
    guest.button(button, True)
    guest.wait('^i8042-check: motion 0 0 down$', since=start)


def let_go(guest, keys, button, label):
    """Lets go of what `held` pressed, which the new run never saw pressed: nothing reaches the seat."""
    start = guest.now()
    for name in reversed(keys):
        guest.key(name, False)
        time.sleep(0.02)
    guest.button(button, False)
    guest.settle(0.3)
    stray = [line for line in guest.seat(start) if not line.startswith('keys 00 00')]
    if stray:
        raise Failure(f'{label}: letting go after the new run started made {stray}')


def case_restart(guest, say):
    guest.wait(ready(1), 20)
    guest.wait(r'^i8042-check: ready$', since=0)
    expect_keys(guest, ['b'], ['05 down 00', '05 up 00'])

    held(guest, ['ctrl', 'a'], 'left')
    start = guest.now()
    guest.order('r')
    quiet = guest.wait(r'^i8042d: controller left quiet: configuration (0x[0-9a-f]+)$', since=start)
    guest.wait(r'^i8042d: stopped: run 1$')
    guest.wait(ready(2))
    guest.wait(r'^i8042-check: order r: init answered 0$', since=start)
    lines = guest.seat(start)
    for line in ['key 04 up mods 00', 'key e0 up mods 00', 'motion 0 0 up', 'reset run 2 released 0']:
        if line not in lines:
            raise Failure(f'restart with keys held: no `{line}` in {lines}')
    let_go(guest, ['ctrl', 'a'], 'left', 'restart')
    expect_keys(guest, ['c'], ['06 down 00', '06 up 00'])
    say(f'a restart with Ctrl, A and the primary button held: the old run let go of all three and left the controller at {quiet[1]}; '
        'their releases afterwards made nothing; typing works')

    held(guest, ['ctrl_r', 'd'], 'left')
    start = guest.now()
    guest.order('k')
    reset = guest.wait(r'^i8042-check: reset run 3 released (\d+)$', 20, since=start)
    released = guest.seat(reset.start())[1:1 + int(reset[1])]
    wanted = ['released motion 0 0 up', 'released key e4 up mods 00', 'released key 07 up mods 00', 'released keys 00 00 00 00 00 00 00']
    if released != wanted:
        raise Failure(f'crash with keys held: the window server let go of {released}, not {wanted}')
    guest.wait(ready(3), 20)
    let_go(guest, ['ctrl_r', 'd'], 'left', 'crash')
    expect_keys(guest, ['e'], ['08 down 00', '08 up 00'])
    say('a crash with right Ctrl, D and the primary button held: the window server let go of all three for the dead run; '
        'their releases afterwards made nothing; typing works')

    thrown, records, sent = stream(guest, ready(4), [(20, 'r')])
    expect_keys(guest, ['f'], ['09 down 00', '09 up 00'])
    say(f'typing and moving through a restart: {sent} events, {records} records, none out of place, nothing left held; '
        f"the new run's start threw away {thrown} bytes")
    thrown, records, sent = stream(guest, ready(5), [(20, 'k')])
    expect_keys(guest, ['g'], ['0a down 00', '0a up 00'])
    say(f'typing and moving through a crash: {sent} events, {records} records, none out of place, nothing left held; '
        f"the new run's start threw away {thrown} bytes")
    # Stopped, the controller holds both devices off, and they keep what they have to say: the next start finds a
    # keyboard and a mouse with their buffers full, some of it half a key's codes or half a packet, and more coming.
    thrown, records, sent = stream(guest, ready(6), [(20, 's'), (120, 'g')])
    expect_keys(guest, ['h'], ['0b down 00', '0b up 00'])
    if not thrown:
        raise Failure('the start after typing while stopped threw nothing away: no input was waiting for it')
    say(f'typing and moving through a stop, half a second stopped, and a start: {sent} events, {records} records, none out of '
        f'place, nothing left held; the start threw away {thrown} bytes that had waited for it')

    start = guest.now()
    guest.order('s')
    quiet = guest.wait(r'^i8042d: controller left quiet: configuration 0x([0-9a-f]+)$', since=start)
    guest.wait(r'^i8042d: stopped: run 6$')
    guest.wait(r'^i8042-check: order s: init answered 0$', since=start)
    configuration = int(quiet[1], 16)
    if configuration & 0x03 or configuration & 0x30 != 0x30:
        raise Failure(f'stopped with configuration {configuration:#04x}: an interrupt or a port still on')
    start = guest.now()
    guest.tap(['x'])
    guest.move(3, 3)
    guest.settle(0.5)
    if guest.seat(start):
        raise Failure(f'input while stopped reached the seat: {guest.seat(start)}')
    guest.order('g')
    guest.wait(ready(7), 20, since=start)
    guest.wait(r'^i8042-check: order g: init answered 0$', since=start)
    expect_keys(guest, ['y'], ['1c down 00', '1c up 00'])
    expect_pointer(guest, lambda: guest.move(4, 4), ['motion 4 4 up'], 'after the stop')
    if any(line.startswith('key 1b') for line in guest.seat(start)):
        raise Failure('X, typed while stopped, arrived after the start')
    say(f'a stop left configuration {configuration:#04x} (both interrupts off, both ports off); input while stopped never arrived; '
        'a start after it serves keys and movement')


def case_absent(guest, say):
    guest.wait(r'^i8042-check: ready$', 20, since=0)
    for ms in [1000, 2000, 4000, 8000, 16000]:
        guest.wait(f'^i8042d: no keyboard controller at ports 0x60 and 0x64; started again in {ms} ms$', 10 + ms // 1000)
    found = guest.wait(r'^i8042d: no keyboard controller at ports 0x60 and 0x64; not started again until i8042d is restarted$', 25)
    guest.settle(2)
    if guest.find('^i8042d: ', found.end()):
        raise Failure('i8042d went on after it gave up')
    start = guest.now()
    guest.order('s')
    guest.wait(r'^i8042d: stopped: run 1$', since=start)
    guest.wait(r'^i8042-check: order s: init answered 0$', since=start)
    say('no 8042: six starts 1, 2, 4, 8 and 16 s apart, then nothing until its stop, which it took')


RUN = {'input': (case_input, ''), 'restart': (case_restart, ''), 'absent': (case_absent, ',i8042=off')}


def run_cases(directory, stamp, cases):
    accel = os.environ.get('ACCEL', 'kvm')
    if accel == 'kvm' and not os.access('/dev/kvm', os.W_OK):
        raise SystemExit('test-qemu.py: no /dev/kvm here')
    failed = []
    for case in cases:
        test, machine = RUN[case]
        guest = Guest(directory, case, accel, stamp, machine)
        said = []
        try:
            test(guest, lambda line: said.append(line) or print(f'{case}: {line}', flush=True))
            guest.finish()
            print(f'{case}: passed ({accel}); {guest.log.name}', flush=True)
        except Failure as failure:
            print(f'{case}: FAILED ({accel}): {failure}; {guest.log.name}', flush=True)
            failed.append(case)
        finally:
            guest.close()
    return failed


def build():
    OUT.mkdir(parents=True, exist_ok=True)
    conf = OUT / f'{BUNDLE}.conf'
    conf.write_text(CONF)
    with open(OUT / f'{BUNDLE}.build.log', 'w') as log:
        subprocess.run(['i586/build.sh', 'bundle', BUNDLE, conf, 'i8042d', 'i8042d=i8042-check'], cwd=DROSS, check=True, stdout=log, stderr=log)
    subprocess.run([sys.executable, 'i586/check-instructions.py', *(RELEASE / name for name in ['i8042d', 'i8042-check', 'init', 'serviced'])],
                   cwd=DROSS, check=True, stdout=subprocess.DEVNULL)


def remote(host, directory, cases):
    build()
    stamp = time.strftime('%Y%m%d-%H%M%S')
    accel = os.environ.get('ACCEL', 'kvm')
    ssh = ['ssh', '-o', 'BatchMode=yes', host]
    subprocess.run([*ssh, f'mkdir -p {shlex.quote(directory)}'], check=True)
    built = [DROSS / f'target/i586/{BUNDLE}.kernel', DROSS / f'target/i586/{BUNDLE}.bundle', Path(__file__)]
    subprocess.run(['scp', '-q', *built, f'{host}:{directory}/'], check=True)
    command = f'cd {shlex.quote(directory)} && ACCEL={shlex.quote(accel)} python3 -I {Path(__file__).name} run . {stamp} {" ".join(cases)}'
    result = subprocess.run([*ssh, command], stdout=subprocess.PIPE, text=True)
    print(result.stdout, end='')
    verdicts = OUT / f'{stamp}-{accel}.verdict.log'
    verdicts.write_text(result.stdout)
    subprocess.run(['scp', '-q', f'{host}:{directory}/*-{accel}-{stamp}.serial.log', OUT], check=True)
    print(f'logs: {OUT.relative_to(DROSS)}/*{stamp}*')
    return result.returncode


def main():
    if len(sys.argv) >= 3 and sys.argv[1] == 'run':
        cases = sys.argv[4:] or CASES
        if any(case not in CASES for case in cases):
            raise SystemExit(f'cases: {" ".join(CASES)}')
        failed = run_cases(Path(sys.argv[2]).resolve(), sys.argv[3], cases)
        raise SystemExit(f'failed: {" ".join(failed)}' if failed else 0)
    if len(sys.argv) < 3 or any(case not in CASES for case in sys.argv[3:]):
        raise SystemExit(__doc__)
    raise SystemExit(remote(sys.argv[1], sys.argv[2], sys.argv[3:] or CASES))


if __name__ == '__main__':
    main()
