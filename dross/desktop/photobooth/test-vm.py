#!/usr/bin/env python3
"""Photobooth on a whole desktop in a VM under KVM, driven as a user would drive it: keys on the VM's keyboard.

  test-vm.py KIND IMAGE WORK [--camera]

KIND is x86-vm or vaio-vm, IMAGE a `cargo xtask image KIND --out IMAGE` directory, WORK a new directory: the image's copy
(each run boots a fresh one), the serial log, the screen at each step (PNG), the strips read back from the data disk
after the session, and result.json. It runs on the KVM host (voyage), never under TCG.

With --camera the image is built with the test camera, `cargo xtask image KIND --out IMAGE -- --camera-fake`
(camera-fake's moving test pattern serves `camera`, as vaio-vm.toml and x86-vm.toml's [features.camera-fake] say).
Then, in the Terminal the session starts with, a shell line opens Photobooth and measures memory from /proc as it goes,
while the keys: Space takes a strip of four with the default effect; Tab, S (Sepia), Tab, Space (keep each photo) and
Enter take a second; Space then Escape starts and cancels a third. The shell line closes Photobooth, opens it again (it
reads the last strip back from its folder) and closes it; a typed `reboot` ends the session. The data disk must then hold
Strip 1.jpg and Strip 2.jpg (352x1056) and Strip 2's four photos (320x240), the second strip in sepia tones.

Without --camera (the image as `cargo xtask build KIND` makes it): Photobooth must say there is no camera, and Space
must start nothing."""
import argparse
import json
from pathlib import Path
import re
import shutil
import socket
import struct
import subprocess
import sys
import time

DROSS = Path(__file__).resolve().parents[2]
DEBUGFS = shutil.which('debugfs') or '/sbin/debugfs'
RUNNERS = {'vaio-vm': 'i586/run-vm.py', 'x86-vm': 'desktop/tools/run-x86-vm.py'}

SHIFTED = {'!': '1', '@': '2', '#': '3', '$': '4', '%': '5', '^': '6', '&': '7', '*': '8', '(': '9', ')': '0',
           '_': 'minus', '+': 'equal', '{': 'bracket_left', '}': 'bracket_right', '|': 'backslash',
           ':': 'semicolon', '"': 'apostrophe', '<': 'comma', '>': 'dot', '?': 'slash', '~': 'grave_accent'}
PLAIN = {' ': 'spc', '\n': 'ret', '-': 'minus', '=': 'equal', '[': 'bracket_left', ']': 'bracket_right',
         '\\': 'backslash', ';': 'semicolon', "'": 'apostrophe', ',': 'comma', '.': 'dot', '/': 'slash',
         '`': 'grave_accent', '\t': 'tab'}

# The shell's measurements (as the VAIO's memory lanes took them): `m TAG` gives free memory and every process's
# resident set; `q TAG` free memory, Photobooth's and camera-fake's. Each line starts with M or Q, on the console.
MEASURE = ('m(){ while read k v u;do [ "$k" = MemFree: ]&&echo "M $1 free $v";done</proc/meminfo;for p in /proc/[0-9]*;'
           'do n=;while read k v u;do case $k in Name:)n=$v;;VmRSS:)echo "M $1 $n $v";;esac;done<$p/status;done;'
           'echo "M $1 end";}>/dev/console\n'
           'q(){ while read k v u;do [ "$k" = MemFree: ]&&f=$v;done</proc/meminfo;for p in /proc/[0-9]*;do n=;r=;'
           'while read k v u;do case $k in Name:)n=$v;;VmRSS:)r=$v;;esac;done<$p/status;case $n in oscar-photobooth|'
           'camera-fake)echo "Q $1 free $f $n $r";;esac;done;}>/dev/console\n')
# How long a save may take: the VM's IDE disk flushes through the host's page cache, which on a busy shared host can
# take seconds a flush. The shell samples for 150 s, which leaves room for slow saves before it closes Photobooth.
SAVING = 90
WITH_CAMERA = ('m base;: </dev/open/photobooth;read -t 15 x;m open;i=0;while [ $i -lt 150 ];do q $i;read -t 1 x;i=$((i+1));'
               'done;m strip;: </dev/close/photobooth;read -t 8 x;m closed;: </dev/open/photobooth;read -t 12 x;'
               ': </dev/close/photobooth;echo PHOTOBOOTH-DONE>/dev/console\n')
WITHOUT_CAMERA = ('m base;: </dev/open/photobooth;read -t 15 x;m open;read -t 10 x;: </dev/close/photobooth;read -t 8 x;m closed;'
                  'echo PHOTOBOOTH-DONE>/dev/console\n')


class Machine:
    def __init__(self, kind, image, work):
        self.kind, self.work = kind, work
        copy = work / 'image'
        copy.mkdir()
        for path in sorted(image.iterdir()):
            if path.is_file():
                subprocess.run(['cp', '--reflink=auto', path, copy / path.name], check=True)
        self.image, self.qmp_path, self.shots = copy, work / 'qmp.sock', 0
        command = [sys.executable, RUNNERS[kind], copy, '--qmp', self.qmp_path]
        command += ['--log', work / 'serial.log', '--hold', '--keep-disk'] if kind == 'vaio-vm' else ['--headless']
        self.runner = subprocess.Popen([str(c) for c in command], cwd=DROSS, stdout=(work / 'runner.log').open('w'),
                                       stderr=subprocess.STDOUT, stdin=subprocess.DEVNULL)
        print(f'{kind}: runner pid {self.runner.pid}', flush=True)
        self.serial = work / 'serial.log' if kind == 'vaio-vm' else None

    def log(self):
        if self.serial is None:
            found = re.search(r'RUN_DIRECTORY=(\S+)', (self.work / 'runner.log').read_text())
            if not found:
                return ''
            self.serial = Path(found[1]) / 'serial.log'
        return self.serial.read_text(errors='replace') if self.serial.exists() else ''

    def wait(self, pattern, seconds, since=0):
        """The first match of `pattern` (a regex) in the log after offset `since`, or a failure after `seconds`."""
        end = time.monotonic() + seconds
        while time.monotonic() < end:
            found = re.compile(pattern).search(self.log(), since)
            if found:
                return found
            if self.runner.poll() is not None:
                raise SystemExit(f'QEMU ended while waiting for {pattern!r}')
            time.sleep(0.25)
        raise SystemExit(f'no {pattern!r} in the log after {seconds} s')

    def qmp(self, command, **arguments):
        with socket.socket(socket.AF_UNIX) as s:
            s.settimeout(30)
            s.connect(str(self.qmp_path))
            reader = s.makefile('rb')
            reader.readline()
            for message in [{'execute': 'qmp_capabilities'}, {'execute': command, 'arguments': arguments}]:
                s.sendall(json.dumps(message).encode() + b'\n')
                while True:
                    reply = json.loads(reader.readline())
                    if 'return' in reply or 'error' in reply:
                        break
            if 'error' in reply:
                raise SystemExit(f'QMP {command}: {reply["error"]}')
            return reply['return']

    def keys(self, *names, pause=0.25):
        """Each of `names` (QEMU key codes, or several joined by +) pressed and released."""
        for name in names:
            self.qmp('send-key', keys=[{'type': 'qcode', 'data': key} for key in name.split('+')], **{'hold-time': 40})
            time.sleep(pause)

    def type(self, text, pause=0.12):
        """Typed at the pace the VAIO's memory lane found safe: faster, keys overlap and the shell gets other text."""
        for c in text:
            if c.isascii() and c.isalnum():
                name = f'shift+{c.lower()}' if c.isupper() else c
            elif c in SHIFTED:
                name = f'shift+{SHIFTED[c]}'
            else:
                name = PLAIN[c]
            self.keys(name, pause=pause)

    def shot(self, name):
        """The screen as WORK/NAME.png."""
        ppm = self.work / f'{name}.ppm'
        self.qmp('screendump', filename=str(ppm))
        for _ in range(40):
            if ppm.exists() and ppm.stat().st_size > 0:
                break
            time.sleep(0.05)
        time.sleep(0.2)
        try:
            from PIL import Image
            Image.open(ppm).save(self.work / f'{name}.png')
            ppm.unlink()
        except ImportError:
            pass
        print(f'  screen: {name}', flush=True)

    def finish(self, seconds=180):
        try:
            self.runner.wait(seconds)
        except subprocess.TimeoutExpired:
            self.qmp('quit')
            self.runner.wait(30)
            raise SystemExit(f'the session did not end within {seconds} s of the reboot')


def read_disk(machine, out):
    """Every file in the Photobooth folder of the user's files (/home on the data volume: desktop_graph.FILES_ROOT),
    copied out with debugfs. The volume is x86-vm's whole data.img, or partition 2 of vaio-vm's disk.img."""
    volume = machine.image / 'data.img'
    if machine.kind == 'vaio-vm':
        disk, volume = machine.image / 'disk.img', machine.work / 'data-volume.ext4'
        with disk.open('rb') as source, volume.open('wb') as target:
            start, sectors = struct.unpack_from('<II', source.read(512), 446 + 16 + 8)
            source.seek(start * 512)
            for _ in range(sectors * 512 >> 20):
                target.write(source.read(1 << 20))
            target.write(source.read(sectors * 512 & ((1 << 20) - 1)))
    listing = subprocess.run([DEBUGFS, '-R', 'ls -p /home/Photobooth', volume], capture_output=True, text=True, check=True)
    names = sorted(fields[5] for fields in (line.split('/') for line in listing.stdout.splitlines())
                   if len(fields) > 6 and fields[5] not in ('', '.', '..'))
    out.mkdir()
    for name in names:
        subprocess.run([DEBUGFS, '-R', f'dump "/home/Photobooth/{name}" "{out / name}"', volume], capture_output=True,
                       check=True)
    if machine.kind == 'vaio-vm':
        volume.unlink()
    return names


def judge(path):
    """A saved JPEG's size, and the mean colour of its middle (of the second picture, for a strip)."""
    from PIL import Image
    with Image.open(path) as picture:
        picture.load()
        width, height = picture.size
        x, y = (width // 2, 16 + 252 + 120) if height > width else (width // 2, height // 2)
        box = picture.convert('RGB').crop((x - 40, y - 40, x + 40, y + 40))
        pixels = list(box.getdata())
    mean = tuple(sum(p[i] for p in pixels) // len(pixels) for i in range(3))
    return {'format': 'JPEG', 'size': [width, height], 'middle_rgb': mean}


def memory(log):
    """The shell's measurements (unixd puts each console line in the log as `unixd: console: LINE`): free KiB at each
    M tag, every process's resident KiB, and the Q samples."""
    marks, samples = {}, []
    for tag, name, value in re.findall(r'console: M (\S+) (\S+) (\d+)\r?$', log, re.M):
        marks.setdefault(tag, {})[name] = int(value)
    for index, free, name, rss in re.findall(r'console: Q (\d+) free (\d+) (\S+) (\d+)\r?$', log, re.M):
        samples.append({'at': int(index), 'free': int(free), name: int(rss)})
    return marks, samples


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument('kind', choices=sorted(RUNNERS))
    parser.add_argument('image', type=Path)
    parser.add_argument('work', type=Path)
    parser.add_argument('--camera', action='store_true', help='the image has the test camera (-- --camera-fake)')
    args = parser.parse_args()
    image, work = args.image.resolve(), args.work.resolve()
    built = json.loads((image / 'manifest.json').read_text())
    features = set(built.get('features', []))
    init = (image / 'init.conf').read_text()
    if args.camera != ('camera-fake' in init):
        raise SystemExit(f'{image}: {"no" if args.camera else "a"} test camera in its init.conf, which --camera '
                         f'{"needs" if args.camera else "must not have"}')
    work.mkdir(parents=True)
    result = {'kind': args.kind, 'image': str(image), 'source_sha': built.get('source_sha'), 'camera': args.camera,
              'features': sorted(features), 'checks': {}}
    machine = Machine(args.kind, image, work)
    checks = result['checks']
    try:
        machine.wait(r'launcher: started oscar-term', 300)
        time.sleep(4)
        machine.shot('0-session')
        machine.type(MEASURE)
        time.sleep(1)
        machine.type(WITH_CAMERA if args.camera else WITHOUT_CAMERA)
        machine.shot('0-typed')
        if not args.camera:
            machine.wait(r'photobooth: no camera', 60)
            machine.wait(r'M open end', 60)
            machine.shot('1-no-camera')
            mark = len(machine.log())
            machine.keys('spc', 'ret')
            time.sleep(3)
            checks['no camera: says so'] = True
            checks['no camera: Space and Enter start nothing'] = 'strip started' not in machine.log()[mark:]
            machine.wait(r'PHOTOBOOTH-DONE', 60)
        else:
            stream = machine.wait(r'photobooth: streaming (\d+)x(\d+)', 60)
            result['camera_mode'] = [int(stream[1]), int(stream[2])]
            machine.wait(r'photobooth: first frame shown', 30)
            machine.wait(r'M open end', 60)
            machine.shot('1-ready')
            # A strip with the default effect.
            mark = len(machine.log())
            machine.keys('spc')
            machine.wait(r'photobooth: strip started \(Color\)', 10, mark)
            machine.wait(r'photobooth: countdown 2', 10, mark)
            time.sleep(0.3)
            machine.shot('2-countdown')
            machine.wait(r'photobooth: picture 1 of 4 taken', 10, mark)
            machine.shot('3-flash')
            machine.wait(r'photobooth: picture 2 of 4 taken', 10, mark)
            time.sleep(0.5)
            machine.shot('4-between')
            machine.wait(r'photobooth: saved Strip 1\.jpg', SAVING, mark)
            machine.wait(r'photobooth: read back Strip 1\.jpg', SAVING, mark)
            time.sleep(1)
            machine.shot('5-strip')
            checks['strip 1: countdown 3, 2, 1, then four pictures'] = all(
                re.search(f'photobooth: {line}', machine.log()[mark:]) for line in
                ['countdown 3', 'countdown 2', 'countdown 1', *[f'picture {n} of 4' for n in range(1, 5)]])
            # Sepia, each photo kept too, from the keyboard alone; Enter for the default button.
            mark = len(machine.log())
            machine.keys('tab', 's', 'tab', 'spc', 'ret', pause=0.6)
            try:
                machine.wait(r'photobooth: strip started', 4, mark)
            except SystemExit:
                machine.keys('shift+tab', 'shift+tab', 'spc', pause=0.6)
            started = machine.wait(r'photobooth: strip started \((\w+)\)', 10, mark)
            checks['strip 2: sepia chosen from the keyboard'] = started[1] == 'Sepia'
            machine.wait(r'photobooth: picture 3 of 4 taken', 20, mark)
            machine.shot('6-sepia')
            saved = machine.wait(r'photobooth: saved Strip 2\.jpg[^\n]*', SAVING, mark)
            checks['strip 2: its four pictures kept too'] = 'and its 4 pictures' in saved[0]
            machine.wait(r'photobooth: read back Strip 2\.jpg', SAVING, mark)
            time.sleep(1)
            machine.shot('7-strip-2')
            # Started and stopped.
            mark = len(machine.log())
            machine.keys('spc')
            machine.wait(r'photobooth: countdown 2', 10, mark)
            machine.keys('esc')
            machine.wait(r'photobooth: strip cancelled', 10, mark)
            checks['strip 3: Escape cancels it'] = 'saved Strip 3' not in machine.log()[mark:]
            # The shell closes it and opens it again: the last strip comes back from the folder.
            mark = len(machine.log())
            machine.wait(r'M closed end', 240, mark)
            reopened = machine.wait(r'photobooth: read back Strip 2\.jpg: (\d+) bytes, (\d+)x(\d+)', 30, mark)
            checks['reopened: the last strip read back from the folder'] = (int(reopened[2]), int(reopened[3])) == (352, 1056)
            time.sleep(2)
            machine.shot('8-reopened')
            machine.wait(r'PHOTOBOOTH-DONE', 60, mark)
        time.sleep(2)
        machine.type('reboot\n')
        machine.finish()
    finally:
        if machine.runner.poll() is None:
            try:
                machine.qmp('quit')
            except (OSError, SystemExit):
                pass
            machine.runner.wait(30)
    log = machine.log()
    result['photobooth_log'] = [line.strip() for line in log.splitlines() if 'photobooth' in line or 'camera-fake' in line]
    marks, samples = memory(log)
    result['memory'] = {'marks': marks, 'samples': samples}
    checks['nothing panicked'] = not re.search(r'panicked|user fault|KERNEL PANIC', log)
    if args.camera:
        names = read_disk(machine, work / 'Photobooth')
        result['folder'] = names
        judged = {name: judge(work / 'Photobooth' / name) for name in names}
        result['files'] = judged
        strips = [n for n in names if re.fullmatch(r'Strip \d+\.jpg', n)]
        checks['disk: Strip 1.jpg and Strip 2.jpg, 352x1056'] = strips == ['Strip 1.jpg', 'Strip 2.jpg'] and all(
            judged[n]['size'] == [352, 1056] for n in strips)
        photos = [f'Strip 2 photo {n}.jpg' for n in range(1, 5)]
        checks["disk: Strip 2's four photos, 320x240"] = all(judged.get(n, {}).get('size') == [320, 240] for n in photos)
        r, g, b = judged.get('Strip 2.jpg', {}).get('middle_rgb', (0, 0, 0))
        checks['disk: Strip 2 in sepia tones (red over green over blue)'] = r >= g > b and r - b > 16
    result['passed'] = all(checks.values())
    (work / 'result.json').write_text(json.dumps(result, indent=2) + '\n')
    for name, passed in checks.items():
        print(f'{"pass" if passed else "FAIL"}: {name}')
    print(f'{args.kind} photobooth: {"pass" if result["passed"] else "FAIL"} ({work})')
    sys.exit(0 if result['passed'] else 1)


if __name__ == '__main__':
    main()
