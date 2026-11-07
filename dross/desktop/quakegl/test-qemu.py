#!/usr/bin/env python3
"""Starts QuakeSpasm from the launcher and plays it: under RV64 QEMU on voyage, on Mesa's softpipe and a framebuffer in RAM, or with
--board on the Unmatched, on Cedar. `rv64/build-desktop.py --test` builds the image and bundle, with the player's data in the bundle, which
goes only to this machine's and the remote's scratch directory. Input arrives by serial as rv-desktop's `SeatLines` describes, and goes in
by the seat. Writes the log and pictures of scanout to RESULTS. With --board, run it in the board's queue, as it holds the board and resets it."""
import argparse, os, re, struct, subprocess, sys, threading, time, zlib
from pathlib import Path

QEMU = '/storage/work/dross-aarch64/bin/qemu-system-riscv64'
SCRATCH = '/storage/work/rv64-quake'
HOST = 'voyage.tdf.sh'
PORT = '/dev/cu.usbserial-211201'
# USB HID usages.
GRAVE, ENTER, UP = 0x35, 0x28, 0x52


def png(path, width, rows):
    def chunk(kind, data):
        return struct.pack('>I', len(data)) + kind + data + struct.pack('>I', zlib.crc32(kind + data))
    raw = b''.join(b'\0' + bytes(int(row[i], 16) * 17 for i in range(len(row))) for row in rows)
    path.write_bytes(b'\x89PNG\r\n\x1a\n' + chunk(b'IHDR', struct.pack('>IIBBBBB', width, len(rows), 8, 2, 0, 0, 0)) +
                     chunk(b'IDAT', zlib.compress(raw)) + chunk(b'IEND', b''))


class Qemu:
    # What a frame can take here, in seconds to wait after input the engine must see: 640x400, with the compositor on softpipe too.
    pace = 4

    def __init__(self, results, image, bundle, runner=None):
        self.results = results
        self.scratch = f'{SCRATCH}/{results.name}'
        subprocess.run(['ssh', HOST, f'mkdir -p {self.scratch}'], check=True)
        subprocess.run(['rsync', '-a', str(image), f'{HOST}:{self.scratch}/Image'], check=True)
        subprocess.run(['rsync', '-a', str(bundle), f'{HOST}:{self.scratch}/bundle'], check=True)
        command = (f'exec timeout 3000 nice {QEMU} -machine virt -cpu sifive-u54 -smp 4 -m 6G -kernel {self.scratch}/Image '
                   f'-initrd {self.scratch}/bundle -nographic -monitor none -no-reboot -nic none')
        self.log = (results / 'play.log').open('wb')
        self.process = subprocess.Popen(['ssh', '-T', HOST, command], stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
        self.text = ''
        threading.Thread(target=self.reader, daemon=True).start()

    def reader(self):
        for line in self.process.stdout:
            self.log.write(line)
            self.log.flush()
            self.text += line.decode(errors='replace')

    def alive(self):
        return self.process.poll() is None

    def send(self, line):
        self.process.stdin.write(line.encode() + b'\n')
        self.process.stdin.flush()
        time.sleep(0.5)

    def stop(self):
        self.process.terminate()
        subprocess.run(['ssh', HOST, f"pkill -f '{QEMU} .*-kernel {self.scratch}/Image' ; true"])


class Board(Qemu):
    pace = 0.1

    def __init__(self, results, image, bundle, runner):
        sys.path.insert(0, str(Path(__file__).resolve().parents[2] / 'rv64'))
        import netboot
        self.results = results
        if runner.name == 'stall-watch.py':
            subprocess.run([sys.executable, str(runner), str(image), '--initrd', str(bundle), '--port', PORT, '--expect', 'native terminal ready',
                            '--name', 'boot', '--results', str(results), '--seconds', '120'], check=True)
        else:
            subprocess.run([sys.executable, str(runner), str(image), '--initrd', str(bundle), '--port', PORT,
                            '--log', str(results / 'boot.log'), '--expect', 'native terminal ready', '--timeout', '120', '--live'], check=True)
        self.log = (results / 'play.log').open('wb')
        self.console = netboot.Console(PORT, self.log)
        self.text = (results / 'boot.log').read_text(errors='replace')
        self.running = True
        threading.Thread(target=self.reader, daemon=True).start()

    def reader(self):
        while self.running:
            try:
                data = os.read(self.console.fd, 65536)
            except BlockingIOError:
                time.sleep(0.05)
                continue
            self.log.write(data)
            self.log.flush()
            self.text += data.decode(errors='replace')

    def alive(self):
        return self.running

    def send(self, line):
        for byte in line.encode() + b'\r':
            self.console.write(bytes([byte]))
            time.sleep(0.02)
        time.sleep(0.2)

    def stop(self):
        self.running = False


class Checks:
    def __init__(self, play, results):
        self.play = play
        self.results = results
        self.failures = ['panic', 'Quake Error', 'gpud stop failed']

    def sleep(self, seconds):
        time.sleep(seconds * self.play.pace)

    def wait_for(self, wanted, limit, after=0):
        end = time.monotonic() + limit
        while time.monotonic() < end:
            if self.play.text.count(wanted) > after:
                return
            for failure in self.failures:
                if failure in self.play.text:
                    raise SystemExit(f'{failure} in the log; see {self.results}')
            if not self.play.alive():
                break
            time.sleep(0.5)
        raise SystemExit(f'{wanted!r} did not appear; see {self.results}')

    def key(self, usage, hold=0.5):
        self.play.send(f'd {usage:x}')
        self.sleep(hold)
        self.play.send(f'u {usage:x}')

    def command(self, text):
        """A console command, taken by the engine a frame at a time."""
        self.play.send(f't {text}')
        self.sleep(3)
        # Held across frames: the window server keeps only the newest keyboard state, so a press and release together are neither.
        self.key(ENTER, 2)

    def pixels(self, command, label, name):
        count = self.play.text.count(f'{label} ')
        self.play.send(command)
        self.wait_for(f'{label} ', 60, count)
        start = self.play.text.rindex(f'{label} ')
        width, height = map(int, re.match(rf'{label} (\d+) (\d+)', self.play.text[start:]).groups())
        end = time.monotonic() + 120
        while time.monotonic() < end:
            # A whole row only: the last may still be arriving.
            rows = re.findall(rf'row ([0-9a-f]{{{width * 3}}})\r?\n', self.play.text[start:])
            if len(rows) >= height:
                break
            time.sleep(1)
        rows = rows[:height]
        png(self.results / f'{name}.png', width, rows)
        return rows

    def shot(self, name):
        """Scanout: saved as a picture, and returned as its rows."""
        return self.pixels('s', 'shot', name)

    def crop(self, name, x, y, width, height):
        """A part of scanout, every pixel, for text a shot is too coarse to show."""
        return self.pixels(f'c {x} {y} {width} {height}', 'crop', name)

    def console(self):
        self.key(GRAVE, 2)
        self.sleep(15)

    def viewpos(self, name):
        before = self.play.text.count('Viewpos:')
        self.console()
        self.command('viewpos')
        self.wait_for('Viewpos:', 60, before)
        line = [l for l in self.play.text.splitlines() if 'Viewpos:' in l][-1]
        self.console()
        numbers = [float(n) for n in re.findall(r'-?\d+(?:\.\d+)?', line.split('Viewpos:')[1])]
        print(f'{name}: {numbers}', flush=True)
        return numbers


def close_box(width):
    # The window's close box: Server's placement of the window the launcher opens, and 3 pixels of frame each side.
    return (78 + 26 + width + 6 - 13, 42 + 26 + 12)


def different(first, second):
    return sum(a != b for x, y in zip(first, second) for a, b in zip(x, y))


def play(boot, results, renderer, timedemo_seconds, width):
    c = Checks(boot, results)
    c.wait_for('native terminal ready', 600)
    # The launcher: it opens, takes the name, and starts what's named.
    time.sleep(10)
    boot.send('h')
    c.sleep(5)
    boot.send('t quake')
    c.sleep(3)
    boot.send('n')
    c.wait_for('launcher: started oscar-quakegl', 120)
    print('the launcher started Quake', flush=True)
    c.wait_for('GL_VERSION', 300)
    c.wait_for('Quake Initialized', 1200)
    found = re.findall(r'GL_(?:RENDERER|VERSION): [^\r\n]*', boot.text)
    print(found, flush=True)
    if not any(renderer in line for line in found):
        raise SystemExit(f'the renderer is not {renderer}')
    c.wait_for('Using protocol', 1200)
    c.sleep(30)
    demo = c.shot('demo')
    print('demo: scanout saved', flush=True)
    c.console()
    c.command('timedemo demo1')
    if timedemo_seconds:
        # Softpipe under TCG can take seconds a frame. What this ends with is the same message, on fewer frames.
        time.sleep(timedemo_seconds)
        c.console()
        c.command('stopdemo')
    c.wait_for(' fps', 300 if timedemo_seconds else 190)
    print([l for l in boot.text.splitlines() if ' fps' in l][-1], flush=True)
    c.sleep(20)
    c.command('gopher')
    c.wait_for('Unknown command "gopher"', 300)
    print('typed command reached the console', flush=True)
    console = c.shot('console')
    if different(demo, console) < 100:
        raise SystemExit('scanout is the same with the console up as in the demo')
    loaded = boot.text.count('Using protocol')
    c.command('map start')
    c.wait_for('Using protocol', 1200, loaded)
    c.sleep(30)
    drawn = c.shot('map')
    if different(console, drawn) < 100:
        raise SystemExit('scanout did not change for the map')
    print('map: scanout changed', flush=True)
    c.console()
    c.command('bind mouse1 "echo firstbutton"')
    c.command('bind mouse2 "echo secondbutton"')
    c.command('bind mwheelup "echo wheelturned"')
    c.console()
    start = c.viewpos('start')
    c.key(UP, 30)
    c.sleep(10)
    walked = c.viewpos('walked')
    if walked[:3] == start[:3]:
        raise SystemExit('holding a key did not move the player')
    print('holding a key moves the player', flush=True)
    boot.send('p 200 200 0')
    c.sleep(10)
    boot.send('p 300 220 0')
    c.sleep(20)
    looked = c.viewpos('looked')
    if looked[3:] == walked[3:]:
        raise SystemExit('moving the mouse did not turn the player')
    print('moving the mouse turns the player', flush=True)
    boot.send('p 300 220 1')
    c.sleep(5)
    boot.send('p 300 220 0')
    c.wait_for('firstbutton', 120)
    boot.send('r')
    c.wait_for('secondbutton', 120)
    boot.send('w 1')
    c.wait_for('wheelturned', 120)
    print('both mouse buttons and the wheel reach the engine', flush=True)
    played = c.shot('played')
    closed = close_box(width)
    boot.send(f'p {closed[0]} {closed[1]} 0')
    c.sleep(5)
    boot.send(f'p {closed[0]} {closed[1]} 1')
    c.sleep(2)
    boot.send(f'p {closed[0]} {closed[1]} 0')
    c.sleep(30)
    if different(played, c.shot('closed')) < 100:
        raise SystemExit('closing the window left scanout as it was')
    print('closing the window takes it away', flush=True)
    # Ctrl-D: Quake, the desktop and on the board gpud stop, and everything they held comes back.
    boot.send('\x04')
    c.wait_for('compositor, terminal and surface reclamation PASS', 60)
    print('PASS', flush=True)


def apps(boot, results):
    """Each thing the launcher lists starts and shows a window, and CPython answers in a terminal."""
    c = Checks(boot, results)
    c.wait_for('native terminal ready', 600)
    time.sleep(10)
    def launch(command, program):
        count = boot.text.count(f'launcher: started {program}')
        boot.send('h')
        c.sleep(5)
        boot.send(f't {command}')
        c.sleep(3)
        boot.send('n')
        c.wait_for(f'launcher: started {program}', 120, count)
        c.sleep(10)
    launch('terminal', 'oscar-term')
    c.sleep(5)
    c.command('python3 -c "print(6*7, 3**4)" > /dev/console')
    c.wait_for('42 81', 300)
    print('python3 answered in a terminal', flush=True)
    before = c.shot('terminal')
    for command, program in [('notepad', 'oscar-notepad'), ('scrawl', 'oscar-scrawl'), ('oscar chat', 'oscar-chat-gui'), ('webb3', 'oscar-webb3'),
                             ('python', 'oscar-python'), ('controls', 'oscar-controls'), ('six', 'oscar-six'), ('doom', 'oscar-doom')]:
        launch(command, program)
        # Doom's window takes a while to show its first frame.
        if program == 'oscar-doom':
            c.sleep(30)
        after = c.shot(program)
        if different(before, after) < 100:
            raise SystemExit(f'{program} changed nothing on scanout')
        before = after
        print(f'{program} started and drew', flush=True)
    print('PASS', flush=True)


def chat(boot, results):
    """Sends a message from the launcher's chat, and keeps a picture of what comes back."""
    c = Checks(boot, results)
    c.wait_for('native terminal ready', 600)
    time.sleep(10)
    boot.send('h')
    c.sleep(5)
    boot.send('t oscar chat')
    c.sleep(3)
    boot.send('n')
    c.wait_for('launcher: started oscar-chat-gui', 120)
    c.sleep(20)
    c.shot('chat-open')
    c.command('hello from the board')
    # A connection that's dropped takes its whole 30 s timeout to fail, and a reply can take as long to start.
    time.sleep(40)
    c.shot('chat-answer')
    print('PASS: pictures saved, for a person to read', flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('results', type=Path)
    parser.add_argument('--board', action='store_true')
    parser.add_argument('--apps', action='store_true', help="the launcher's other programs, not Quake's checks")
    parser.add_argument('--chat', action='store_true', help='send a message from chat')
    parser.add_argument('--image', type=Path, default='target/dross-rv64-rv-desktop.Image')
    parser.add_argument('--bundle', type=Path)
    parser.add_argument('--runner', type=Path, default=Path(__file__).resolve().parents[2] / 'rv64/run-unmatched.py')
    args = parser.parse_args()
    args.results.mkdir(parents=True, exist_ok=True)
    bundle = args.bundle or Path('target/rv64-gl') / ('desktop-board-test-bundle' if args.board else 'desktop-test-bundle')
    boot = (Board if args.board else Qemu)(args.results, args.image, bundle, args.runner)
    try:
        if args.apps:
            apps(boot, args.results)
            return
        if args.chat:
            chat(boot, args.results)
            return
        play(boot, args.results, 'AMD CEDAR' if args.board else 'softpipe', 0 if args.board else 300, 640)
    finally:
        boot.stop()


if __name__ == '__main__':
    main()
