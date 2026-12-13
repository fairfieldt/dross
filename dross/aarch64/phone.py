#!/usr/bin/env python3
"""Run real Oscar touch sessions at OnePlus 6T or 6 (3x) or Deck (1x) native display geometry."""
import argparse
import hashlib
import json
import os
import re
from pathlib import Path
import platform
import socket
import struct
import subprocess
import sys
import tempfile
import threading
import time
import zlib

ROOT = Path(__file__).resolve().parents[1]
REPO = ROOT.parent
sys.path.insert(0, str(ROOT / 'rv64'))
from pack import pack

NATIVE = ROOT / 'target/aarch64-unknown-none/release'
DESKTOP = ROOT / 'desktop/target/aarch64-unknown-none/release'
# The session's own programs and the apps, linked against one shared toolkit there (desktop/tools/toolkit.py), with
# the toolkit itself, oscar-toolkit.
TOOLKIT = ROOT / 'target/phone/toolkit'
FONTS = ['NotoSans-Regular.ttf', 'NotoSansMono-Regular.ttf', 'NotoSans-Bold.ttf']  # Bold: the browser's chrome
# Portrait panel pixels. A cutout is the camera's WIDTHxHEIGHT at the top edge, centered; corners are the panel's
# corner radius. Both are estimates from the phones' published dimensions until they're measured on the panels.
DEVICES = {'6t': {'size': (1080, 2340), 'scale': 3, 'cutout': (150, 96), 'corner': 100},
           '6': {'size': (1080, 2280), 'scale': 3, 'cutout': (330, 126), 'corner': 100},
           'deck': {'size': (800, 1280), 'scale': 1, 'cutout': None, 'corner': 0}}
# What the launcher offers here, in its order: the native programs of the one program table
# (desktop/tools/ship.py), as every image without a root to ship to carries them. Those that want a disk or a
# network start without one.
sys.path.insert(0, str(ROOT / 'desktop/tools'))
import ship  # noqa: E402
import browser_input  # noqa: E402
APPS, RECIPES, GRANTS, BUILD_ENV = ship.image_apps('phone')
# What cargo builds besides the session's own programs: the listed apps and their helpers, but not the browser,
# which is an input (browser_input.py).
SESSION = ['oscar-session', 'oscar-windowd', 'oscar-launcher', 'oscar-keyboard', 'oscar-settingsd', 'oscar-resourced']
CARGO_APPS = [name for name in RECIPES if name not in SESSION]
# How cargo builds those of the session's programs that aren't the catalog's (RECIPES has the rest).
OWN = {'oscar-session': ['-p', 'oscar-desktop-native', '--features', 'native', '--bin', 'oscar-session'],
       'oscar-windowd': ['-p', 'oscar-desktop-native', '--features', 'native', '--bin', 'oscar-windowd'],
       'oscar-launcher': ['-p', 'oscar-launcher', '--features', 'native', '--bin', 'oscar-launcher'],
       'oscar-keyboard': ['-p', 'oscar-keyboard', '--features', 'native', '--bin', 'oscar-keyboard']}
# What the phone keeps on its disk rather than in its image (the catalog's `disk`): the browser and its supervisor,
# Python, and its Linux root with the Linux programs. Once the machine is up, tools/ship.py --missing puts them there
# over SSH, as a phone's install does after its first boot.
DISK = sorted(ship.app_catalog.platform('phone').disk_programs)
# The check leaves this program out of the boot image and ships it to the running machine's disk instead, the way
# tools/ship.py does over SSH: the launcher must find it there and Home must show it.
SHIPPED = 'oscar-controls'
UNIX = ROOT / 'unix/target/aarch64'
# A disk in memory for this machine, formatted at each boot. A phone's own disk answers the same block protocol.
DISK_UUID = '0f5ca7d1-5c00-4d15-8000-70686f6e6521'


def build():
    subprocess.run([str(ROOT / 'aarch64/build.sh')], cwd=ROOT, check=True)
    subprocess.run(['cargo', 'build', '--release', '--target', 'aarch64-unknown-none', '-p', 'init', '-p', 'virtiod',
                    '--features', 'virtiod/native', '--bins'], cwd=ROOT, check=True)
    # The service broker, and the location service with its scripted receiver: this machine has no modem.
    subprocess.run(['cargo', 'build', '--release', '--target', 'aarch64-unknown-none', '-p', 'dross-serviced'], cwd=ROOT, check=True)
    subprocess.run(['cargo', 'build', '--release', '--target', 'aarch64-unknown-none', '-p', 'ramdiskd', '--features', 'native'],
                   cwd=ROOT, check=True)
    # Bluetooth with fixed nearby devices: this machine has no radio.
    subprocess.run(['cargo', 'build', '--release', '--target', 'aarch64-unknown-none', '-p', 'oscar-bluetooth-control',
                    '--features', 'native', '--bin', 'bluetooth-fake'], cwd=ROOT, check=True)
    # Wi-Fi with fixed networks and the shared owner store (phone-vm.toml): this machine has no radio either.
    subprocess.run(['cargo', 'build', '--release', '--target', 'aarch64-unknown-none', '-p', 'oscar-wifi-control',
                    '--features', 'native', '--bin', 'wifi-fake'], cwd=ROOT, check=True)
    # The Unix server and the filesystem server, as aarch64/build.sh builds them for the desktop.
    subprocess.run(['cargo', 'build', '--release', '--target', 'aarch64-unknown-none', '-p', 'dross-unixd', '-p', 'fsd',
                    '--bin', 'unixd', '--bin', 'fsd'], cwd=ROOT, check=True)
    subprocess.run(['cargo', 'build', '--release', '--target', 'aarch64-unknown-none', '-p', 'modemd',
                    '--features', 'native', '--bin', 'modemd'], cwd=ROOT, check=True)
    # The session's programs and the apps in one cargo invocation, linked against one shared toolkit (TOOLKIT).
    import toolkit
    toolkit.build('aarch64', {**{name: list(RECIPES[name][0]) for name in RECIPES}, **OWN}, TOOLKIT, BUILD_ENV)
    # The check's input program, which init starts: on its own, as a test program.
    subprocess.run(['cargo', 'build', '--manifest-path', str(ROOT / 'desktop/Cargo.toml'), '--release',
                    '--target', 'aarch64-unknown-none', '-p', 'oscar-ui-native', '--features', 'native',
                    '--bin', 'oscar-inputcheck'], cwd=ROOT, check=True)
    # powerd's `power` service with a fixed battery, for the status tray: this machine has none.
    subprocess.run(['cargo', 'build', '--manifest-path', str(ROOT / 'desktop/Cargo.toml'), '--release', '--target',
                    'aarch64-unknown-none', '-p', 'oscar-tray', '--features', 'native', '--bin', 'tray-power-fake'],
                   cwd=ROOT, check=True)

    subprocess.run(['cargo','build','--manifest-path',str(ROOT/'desktop/Cargo.toml'),'-p','oscar-keyboard','--example','layout','--release'],cwd=ROOT,check=True)
    subprocess.run(['cargo','build','--manifest-path',str(ROOT/'desktop/Cargo.toml'),'-p','oscar-desktop','--example','home','--release'],cwd=ROOT,check=True)

def configuration(width, height, scale, check=False, cutout=None, browser=''):
    """The phone's touch session on virt: the one desktop graph (desktop/tools/desktop_graph.py) with the phone's
    catalog and desktop/oscar/platforms/phone-vm.toml's devices. The check leaves SHIPPED out of the image. `browser`
    is the launcher's words for the browser's assets (browser_input.launcher_words)."""
    import desktop_graph
    fonts = ' '.join(f'@module/{name}=file/{name}' for name in FONTS)
    # Initial launcher hints; windowd configures the actual mobile content bounds.
    values = {'scale': scale, 'cutout': f'%cutout={cutout[0]}x{cutout[1]}' if cutout else '', 'disk_uuid': DISK_UUID,
              'keyboard_width': width // scale, 'keyboard_height': height // scale,
              'max_width': width // scale - 12, 'max_height': height // scale - 28, 'fonts': fonts}
    return desktop_graph.init_conf('phone-vm', catalog='phone', source_sha='0' * 40, fonts=fonts,
                                   resources='@module/resources.pack=pack',
                                   features={'touch', 'browser', *(['check'] if check else [])}, values=values, start='',
                                   launcher_extra=browser,
                                   tailscale=False, without=[SHIPPED] if check else (), packs=True, toolkit=True)


def programs(check):
    """The image's session programs and apps: {module: file}, the launcher's in its pack (desktop_graph.launcher_packs),
    and the shared toolkit. The check leaves SHIPPED out."""
    import desktop_graph
    carried = {name: TOOLKIT / name for name in [*SESSION, *CARGO_APPS] if not (check and name == SHIPPED)}
    carried['oscar-toolkit'] = TOOLKIT / 'oscar-toolkit'
    return desktop_graph.launcher_packs('phone-vm', carried, catalog='phone')


def write(path, data):
    """`data` (bytes, or a file to copy) as `path`, for the bundle."""
    path.write_bytes(data if isinstance(data, (bytes, bytearray)) else Path(data).read_bytes())
    return path


def resources_pack(work):
    """The resource service's pack (desktop_graph.resources_pack), a module, as the phones carry it."""
    import desktop_graph
    path = work / 'resources.pack'
    path.write_bytes(desktop_graph.resources_pack())
    return path


def twin_key(work):
    """Root's key for a twin in `work`, made there: a VM's, not a phone's (those are in ~/.config/dross/oneplus-6{,t}).
    Its public half, which the twin's root authorizes."""
    key = work / 'phone-client'
    if not key.exists():
        subprocess.run(['ssh-keygen', '-q', '-t', 'ed25519', '-N', '', '-C', 'dross-phone-twin', '-f', str(key)], check=True)
    return key.with_suffix('.pub')


def root_archive(work, check, browser):
    """The Unix root: BusyBox and the disk's script from phone/stage_unix.py, as a phone image has them. For the
    check, also the programs to ship and a script that installs them once the machine is up, as tools/ship.py's `put`
    does: written beside its name, synced, then moved into place, as `ship.py PROGRAM` sends it."""
    sys.path.insert(0, str(ROOT / 'phone'))
    import stage_unix
    import tarfile, io
    archive_path = stage_unix.stage(UNIX, work, twin_key(work))
    if check:
        version = ship.protocol_version()
        program = ship.built(SHIPPED, None, DESKTOP)
        folder = f'/oscar/bin/{version}'
        # ship.py's own commands, in its order: what it asks the machine, then `put` with the version before kept.
        path, new = f'{folder}/{SHIPPED}', f'{folder}/.{SHIPPED}.new'
        script = (f'sleep 12\necho "ship: machine $(uname -r) $(uname -m)"\n'
                  f'sha256sum {path} 2>/dev/null || true\n'
                  f'mkdir -p {folder} && cat /ship/{SHIPPED} > {new}\n'
                  f'echo "ship: arrived $(sha256sum {new})"\n'
                  f'sync && {{ ! test -e {path} || ln -f {path} {path}.prev; }} && mv {new} {path} && sync && '
                  f'echo "ship: installed {SHIPPED}"\n')
        files = [(f'ship/{SHIPPED}', program, 0o644)]
        with tarfile.open(archive_path, 'a', format=tarfile.USTAR_FORMAT) as archive:
            for name, content, mode in [*files, ('etc/ship-later.sh', script.encode(), 0o644)]:
                info = tarfile.TarInfo(name)
                info.size, info.mode = len(content), mode
                archive.addfile(info, io.BytesIO(content))
    return archive_path


class Shipping(threading.Thread):
    """tools/ship.py --missing against the running machine, over SSH on its forwarded port, as a phone's install runs it
    after the first boot from flash: once, which puts what the phone keeps on its disk there, then again, which must
    find all of it there already. Their output is ship-missing.log and ship-missing-again.log."""

    def __init__(self, port, key, out, browser):
        super().__init__(daemon=True)
        self.port, self.key, self.out, self.browser = port, Path(key), out, Path(browser)
        self.error, self.logs = None, []

    def ssh(self, command, timeout=60):
        return subprocess.run(['ssh', '-o', 'BatchMode=yes', '-o', 'ConnectTimeout=5', '-o', 'StrictHostKeyChecking=accept-new',
                               '-o', f'UserKnownHostsFile={self.key.with_name(self.key.name + ".known_hosts")}',
                               '-o', 'IdentitiesOnly=yes', '-i', str(self.key), '-p', str(self.port), 'root@127.0.0.1', command],
                              capture_output=True, text=True, timeout=timeout)

    def run(self):
        try:
            deadline = time.monotonic() + 180
            while self.ssh('true').returncode != 0:
                if time.monotonic() > deadline:
                    raise RuntimeError('no SSH on the forwarded port within 180 s')
                time.sleep(3)
            for name in ['ship-missing.log', 'ship-missing-again.log']:
                with (self.out / name).open('w') as log:
                    done = subprocess.run([sys.executable, str(ROOT / 'desktop/tools/ship.py'), '--host', '127.0.0.1',
                                           '--port', str(self.port), '--key', str(self.key), '--missing',
                                           # The check's own browser, not whatever this tree last built.
                                           '--browser', str(self.browser)],
                                          cwd=ROOT, stdout=log, stderr=subprocess.STDOUT, timeout=3600)
                if done.returncode:
                    raise RuntimeError(f'ship.py --missing failed; see {self.out / name}')
                self.logs.append((self.out / name).read_text())
        except Exception as error:  # noqa: BLE001 - reported by the check that joins this thread
            self.error = error

    def finished(self, timeout):
        self.join(timeout)
        if self.is_alive():
            raise RuntimeError(f'ship.py --missing did not finish in {timeout} s; see {self.out}/ship-missing.log')
        if self.error:
            raise self.error
        return self.logs


# QEMU's key names for what the checks type into a terminal (the US layout the keyboard device reports).
KEYS = {' ': 'spc', '/': 'slash', '.': 'dot', '-': 'minus', '_': 'shift-minus', '>': 'shift-dot', '(': 'shift-9',
        ')': 'shift-0', '"': 'shift-apostrophe', ',': 'comma', '=': 'equal', '\n': 'ret'}


def typed(qmp, text):
    for c in text:
        qmp.key(KEYS.get(c, c.lower() if c.isalnum() and not c.isupper() else f'shift-{c.lower()}'))


class Qmp:
    def __init__(self, path):
        self.socket = socket.socket(socket.AF_UNIX)
        self.socket.settimeout(15)
        self.socket.connect(str(path))
        self.stream = self.socket.makefile('rwb')
        json.loads(self.stream.readline())
        self.command('qmp_capabilities')

    def command(self, name, **arguments):
        self.stream.write(json.dumps({'execute': name, 'arguments': arguments}).encode() + b'\n')
        self.stream.flush()
        while True:
            line = self.stream.readline()
            if not line:
                raise RuntimeError('QMP disconnected')
            reply = json.loads(line)
            if 'error' in reply:
                raise RuntimeError(reply['error'])
            if 'return' in reply:
                return reply['return']

    def key(self, combination):
        reply = self.command('human-monitor-command', **{'command-line': f'sendkey {combination}'})
        if reply:
            raise RuntimeError(reply)
        time.sleep(.15)

    def point(self, x, y, width, height, down=None):
        events = [{'type': 'abs', 'data': {'axis': axis, 'value': value}}
                  for axis, value in [('x', round(x * 32767 / (width - 1))), ('y', round(y * 32767 / (height - 1)))]]
        if down is not None:
            events.append({'type': 'btn', 'data': {'button': 'left', 'down': down}})
        self.command('input-send-event', events=events)

    def tap(self, x, y, width, height):
        self.touch(0,'begin',x,y,width,height)
        time.sleep(.08)
        self.touch(0,'end',x,y,width,height)
        time.sleep(.12)

    def touch(self, slot, phase, x, y, width, height):
        events=[{'type':'mtt','data':{'type':phase,'slot':slot,'tracking-id':-1 if phase=='end' else slot+1,'axis':'x','value':0}}]
        if phase=='begin':
            events.append({'type':'mtt','data':{'type':'data','slot':slot,'tracking-id':slot+1,'axis':'x','value':round(x*32767/(width-1))}})
            events.append({'type':'mtt','data':{'type':'data','slot':slot,'tracking-id':slot+1,'axis':'y','value':round(y*32767/(height-1))}})
        self.command('input-send-event',events=events)
        time.sleep(.10)

    def screen(self, directory, name, expected, panel=None):
        ppm = directory / f'{name}.ppm'
        self.command('screendump', filename=str(ppm))
        data = ppm.read_bytes()
        magic, geometry, maximum, pixels = data.split(b'\n', 3)
        width, height = map(int, geometry.split())
        if magic != b'P6' or maximum != b'255' or (width, height) != expected or len(pixels) != width * height * 3:
            raise RuntimeError(f'wrong scanout: {geometry!r}, expected {expected}')
        def png(path, pixels):
            raw = b''.join(b'\0' + pixels[y * width * 3:(y + 1) * width * 3] for y in range(height))
            def chunk(kind, body):
                return struct.pack('>I', len(body)) + kind + body + struct.pack('>I', zlib.crc32(kind + body))
            path.write_bytes(b'\x89PNG\r\n\x1a\n'
                + chunk(b'IHDR', struct.pack('>IIBBBBB', width, height, 8, 2, 0, 0, 0))
                + chunk(b'IDAT', zlib.compress(raw)) + chunk(b'IEND', b''))
        png(directory / f'{name}.png', pixels)
        if panel:
            png(directory / f'{name}-panel.png', panel_shape(pixels, width, height, *panel))
        ppm.unlink()
        return pixels

    def close(self):
        self.stream.close()
        self.socket.close()


def panel_shape(pixels, width, height, cutout, corner):
    """The scanout as the panel shows it: black where its corners and camera cutout are. The guest never sees this."""
    shown = bytearray(pixels)
    def black(x, y):
        shown[(y * width + x) * 3:(y * width + x) * 3 + 3] = b'\0\0\0'
    for y in range(corner):
        for x in range(corner):
            if (corner - x - .5) ** 2 + (corner - y - .5) ** 2 > corner ** 2:
                for px, py in [(x, y), (width - 1 - x, y), (x, height - 1 - y), (width - 1 - x, height - 1 - y)]:
                    black(px, py)
    if cutout:
        w, h = cutout
        left, radius = (width - w) // 2, min(w // 2, h)
        for y in range(h):
            for x in range(w):
                # Square at the edge of the glass, round at the bottom.
                cx = min(max(x + .5, radius), w - radius)
                if y + .5 <= h - radius or (x + .5 - cx) ** 2 + (y + .5 - (h - radius)) ** 2 <= radius ** 2:
                    black(left + x, y)
    return bytes(shown)


def wait_for(child, log, marker, timeout):
    deadline = time.monotonic() + timeout
    while True:
        text = log.read_text(errors='replace') if log.exists() else ''
        if any(failure in text for failure in ['panic:', 'panicked at', 'panic on cpu', 'shutdown (failure)']):
            raise RuntimeError(f'guest failed; see {log}')
        if marker in text:
            return
        if child.poll() is not None or time.monotonic() > deadline:
            raise RuntimeError(f'guest did not reach {marker!r}; see {log}')
        time.sleep(.1)


def check(qmp, out, dimensions, child, scale, cutout, panel, shipping):
    width,height=dimensions
    lw,lh=width//scale,height//scale
    cw,ch=[-(-n//scale) for n in cutout] if cutout else (0,0)
    home=json.loads(subprocess.check_output([str(ROOT/'desktop/target/release/examples/home'),str(lw),str(lh),str(cw),str(ch),str(len(APPS))],text=True))
    def middle(rect):
        x,y,w,h=rect
        return round((x+w/2)*scale),round((y+h/2)*scale)
    layout=json.loads(subprocess.check_output([str(ROOT/'desktop/target/release/examples/layout'),str(lw),str(lh)],text=True))
    top=lh-48-layout['height']
    def center(name):
        key=next(k for k in layout['keys'] if k['name']==name)
        x,y,w,h=key['rect']
        return round((x+w/2)*scale),round((top+y+h/2)*scale)
    def tap_key(name,hold=.08):
        x,y=center(name)
        qmp.touch(0,'begin',x,y,width,height)
        time.sleep(hold)
        qmp.touch(0,'end',x,y,width,height)
    def word(text):
        for c in text:tap_key(c)
    def marker(i):wait_for(child,out/'qemu.log',f'inputcheck: case {i} passed',15)
    wait_for(child,out/'qemu.log','inputcheck: ready',30)
    time.sleep(.5)
    qmp.screen(out,'keyboard',dimensions)
    word('hello');marker(0)
    qmp.key('ctrl-a');tap_key('Bksp');tap_key('e',.5);marker(1)
    qmp.key('ctrl-a');tap_key('Bksp')
    sx,sy=center('Shift');qx,qy=center('q')
    qmp.touch(0,'begin',sx,sy,width,height)
    qmp.touch(1,'begin',qx,qy,width,height)
    qmp.touch(1,'end',qx,qy,width,height)
    qmp.touch(0,'end',sx,sy,width,height)
    marker(2)
    qmp.screen(out,'shift-accent',dimensions)
    # Hold a letter while a second finger transfers focus to a secret field. Its release must be revoked.
    fields=re.findall(r'inputcheck: field 1 (-?\d+) (-?\d+) (\d+) (\d+)',(out/'qemu.log').read_text(errors='replace'))
    if not fields:raise RuntimeError('guest did not publish its test field geometry')
    fx,fy,fw,fh=map(int,fields[-1]);fx=round((3+fx+fw/2)*scale);fy=round(((0 if lh<500 else home['status'])+24+fy+fh/2)*scale)  # a short screen has no status bar while the keyboard is up
    qmp.touch(0,'begin',qx,qy,width,height)
    qmp.touch(1,'begin',fx,fy,width,height)
    qmp.touch(1,'end',fx,fy,width,height)
    time.sleep(.2)
    qmp.touch(0,'end',qx,qy,width,height)
    word('safe');marker(3)
    qmp.screen(out,'secret',dimensions)
    tap_key('Hide');time.sleep(.4)
    hidden=qmp.screen(out,'hidden',dimensions)
    qmp.tap(width-20*scale,height-24*scale,width,height);time.sleep(.4)
    shown=qmp.screen(out,'reopened',dimensions)
    if hidden==shown:raise RuntimeError('keyboard did not reopen')
    # Home and pull-down search use shell-owned space. Existing app documents stay alive.
    qmp.tap(20*scale,height-24*scale,width,height);time.sleep(.3)
    qmp.screen(out,'home',dimensions,panel)
    # The running programs are a tab away, and a row returns to one without starting it again.
    qmp.tap(*middle(home['tabs'][1]),width,height);time.sleep(.3)
    qmp.screen(out,'running',dimensions,panel)
    qmp.tap(*middle(home['tabs'][0]),width,height);time.sleep(.3)
    # A pull down that begins on an icon opens the launcher, and starts nothing.
    px,py=middle(home['cells'][1])
    qmp.touch(0,'begin',px,py,width,height)
    qmp.touch(0,'begin',px,py+60*scale,width,height)
    qmp.touch(0,'end',px,py+60*scale,width,height)
    time.sleep(.5)
    qmp.screen(out,'launcher',dimensions,panel)
    word('no')
    time.sleep(.3)
    qmp.screen(out,'search',dimensions,panel)
    word('tepad')
    time.sleep(.3)
    tap_key('Enter')
    wait_for(child,out/'qemu.log','launcher: started oscar-notepad',15)
    time.sleep(.4)
    word('phone')
    time.sleep(.3)
    qmp.screen(out,'typed',dimensions)
    qmp.tap(20*scale,height-24*scale,width,height);time.sleep(.2)
    qmp.tap(width//2,height-24*scale,width,height);time.sleep(.5)
    word('notepad');tap_key('Enter')
    wait_for(child,out/'qemu.log','launcher: activated oscar-notepad',15)
    log=(out/'qemu.log').read_text(errors='replace')
    if log.count('launcher: started oscar-notepad')!=1:raise RuntimeError('app activation duplicated a running app')
    wait_for(child,out/'qemu.log','inputcheck: case 3 passed',5)
    def open_from_home(program):
        # Home, then the page the program's icon is on, then the icon.
        qmp.tap(20*scale,height-24*scale,width,height);time.sleep(.3)
        page,slot=divmod(APPS.index(program),home['per_page'])
        for _ in range(page):
            qmp.tap(*middle(home['forward']),width,height);time.sleep(.2)
        qmp.tap(*middle(home['cells'][slot]),width,height)
    # What the phone keeps on its disk is there by now, put there by ship.py --missing over SSH: every program once, and
    # the Linux root, linked in; the second run found all of it there.
    first,again=shipping.finished(1800)
    for name in DISK:
        if f'{name} shipped' not in first or f'{name} is there already' not in again:
            raise RuntimeError(f'ship.py --missing did not put {name} on the disk once; see {out}')
    if not re.search(r'Linux root: \d+ of \d+ files shipped',first) or not re.search(r'linux-root: [1-9]\d* links',first):
        raise RuntimeError(f'ship.py --missing did not put the Linux root on the disk and link it in; see {out}')
    if not re.search(r'Linux root: all \d+ files are there already',again) or 'linux-root: 0 links' not in again:
        raise RuntimeError(f'a second ship.py --missing changed the Linux root; see {out}')
    # The program left out of the image is on the disk by now, shipped while the machine ran, and Home has heard.
    wait_for(child,out/'qemu.log',f'ship: installed {SHIPPED}',40)
    log=(out/'qemu.log').read_text(errors='replace')
    machine=re.search(r'ship: machine (\S+) (\S+)',log)
    arrived=re.search(r'ship: arrived ([0-9a-f]{64})',log)
    # What ship.py checks before it sends anything, and that the bytes on the disk are the bytes sent.
    if not machine or 'dross' not in machine[1] or ship.ARCHITECTURES.get(machine[2])!='aarch64':
        raise RuntimeError(f'ship.py would not take this machine: {machine and machine.groups()}')
    if not arrived or arrived[1]!=hashlib.sha256(ship.built(SHIPPED,None,DESKTOP)).hexdigest():
        raise RuntimeError('the shipped program on the disk is not the one sent')
    time.sleep(5)
    qmp.tap(20*scale,height-24*scale,width,height);time.sleep(.3)
    qmp.screen(out,'home-shipped',dimensions,panel)
    # A tap on an icon starts its program; a second tap brings the same one forward.
    for said in ['started','activated']:
        open_from_home('oscar-controls')
        wait_for(child,out/'qemu.log',f'launcher: {said} oscar-controls',15)
    time.sleep(.5)
    qmp.screen(out,'app',dimensions,panel)
    # GPS, against the scripted receiver: Start, the receiver's start-up, then satellites. The button is the
    # first thing in the window, under its title bar.
    # GPS's service is a restarted run by now (init.conf's `initctl restart modemd`): it registered again.
    wait_for(child,out/'qemu.log','service modemd: start 2',15)
    open_from_home('oscar-gps')
    wait_for(child,out/'qemu.log','gps: window open, receiver present',15)
    time.sleep(.5)
    qmp.tap(width//2,(home['status']+24+12+22)*scale,width,height)
    wait_for(child,out/'qemu.log','gps: start',10)
    time.sleep(1.5)
    qmp.screen(out,'gps-starting',dimensions,panel)
    time.sleep(8.5)
    qmp.screen(out,'gps',dimensions,panel)
    log=(out/'qemu.log').read_text(errors='replace')
    # Settings: Wi-Fi's page against the Wi-Fi fake (the networks it hears), then back, and Bluetooth's fake: on, a
    # search that lists its devices in the window, then off. A phone's window opens on the list of pages, Wi-Fi then
    # Bluetooth; a page has Back above it, and Bluetooth's has the two buttons under its name. Where each is, from the
    # top of the window's content: desktop/settings/tests/window.rs, the_phone_check_finds_bluetooth_where_it_taps.
    open_from_home('oscar-settings')
    wait_for(child,out/'qemu.log','settings: window open',15)
    time.sleep(.5)
    qmp.screen(out,'settings',dimensions,panel)
    top=home['status']+24
    qmp.tap(width//2,(top+80)*scale,width,height)
    wait_for(child,out/'qemu.log','settings: wifi page',10)
    time.sleep(1.5)
    qmp.screen(out,'settings-wifi',dimensions,panel)
    qmp.tap(width//4,(top+30)*scale,width,height)
    time.sleep(.5)
    qmp.tap(width//2,(top+124)*scale,width,height)
    wait_for(child,out/'qemu.log','settings: bluetooth page',10)
    time.sleep(.5)
    qmp.screen(out,'settings-bluetooth',dimensions,panel)
    power_y,search_y=[(top+middle)*scale for middle in (154,206)]
    qmp.tap(width//2,search_y,width,height)
    wait_for(child,out/'qemu.log','settings: bluetooth search ended',10)
    time.sleep(.5)
    qmp.screen(out,'settings-found',dimensions,panel)
    qmp.tap(width//2,power_y,width,height)
    wait_for(child,out/'qemu.log','settings: bluetooth off',10)
    time.sleep(1)
    qmp.screen(out,'settings-off',dimensions,panel)
    # The browser and its supervisor, put on the disk once the machine was up (ship.py --missing), open from Home on
    # the CPU (the phone has no GPU for programs) to a blank page.
    open_from_home('oscar-browser-window')
    wait_for(child,out/'qemu.log','launcher: started oscar-browser-window supervised',20)
    wait_for(child,out/'qemu.log','browser: load=Complete',60)
    time.sleep(2)
    qmp.screen(out,'browser',dimensions,panel)
    # The Linux side, from the root on the disk: Terminal runs the root's curl, and its output reaches the user's files.
    open_from_home('oscar-term')
    wait_for(child,out/'qemu.log','launcher: started oscar-term from disk',20)
    time.sleep(3)
    typed(qmp,'curl --version >/disk/home/terminal.txt\n')
    time.sleep(3)
    qmp.screen(out,'terminal',dimensions,panel)
    said=shipping.ssh('cat /disk/home/terminal.txt').stdout
    if not said.startswith('curl '):
        raise RuntimeError(f'Terminal did not run the Linux root\'s curl: {said!r}')
    # Python, which saves through the file service into the user's files.
    open_from_home('oscar-python')
    wait_for(child,out/'qemu.log','launcher: started oscar-python from disk',20)
    time.sleep(3)
    typed(qmp,'import oscar\n')
    time.sleep(1)
    typed(qmp,'oscar.write("python.txt", "from python")\n')
    time.sleep(3)
    qmp.screen(out,'python',dimensions,panel)
    said=shipping.ssh('cat /disk/home/python.txt').stdout
    if said!='from python':
        raise RuntimeError(f'Python did not save into the user\'s files: {said!r}')
    # Doom, with the IWAD the Linux root's apps' data put into the user's Doom folder.
    open_from_home('oscar-doom')
    wait_for(child,out/'qemu.log','Doom: framebuffer',30)
    time.sleep(3)
    qmp.screen(out,'doom',dimensions,panel)
    log=(out/'qemu.log').read_text(errors='replace')
    if 'Fake Keyboard' in log:
        raise RuntimeError('a device found by the search reached the log')
    if 'panicked' in log:
        raise RuntimeError('a program panicked')
    if log.count('launcher: started oscar-controls')!=1 or log.count('launcher: started ')!=8:
        raise RuntimeError('Home started the wrong program, or one twice')
    if re.search(r'launcher: oscar-(term|python|doom) \(pid \d+\) ended',log):
        raise RuntimeError('a program from the disk ended while it was open')


def restart_keeps_the_disk(out, accel):
    """Three boots on one disk that outlasts them (a file behind virtio-blk, where a phone has its own storage), each
    ended by one of the phone's two restarts. The first formats the disk, stores a file where ship.py puts programs
    without a sync and ends with init's `reboot` (usb_console.py --restart: dwc3d says `done`, init reboots); the
    second reads it back, stores another and runs `reboot` as an SSH session does (the Unix server resets). The third
    reads that. Both restarts have the Unix server finish its disks first: after each, the disk must be a filesystem
    that fsd unmounted, with nothing in its journal to replay, and no later boot may format it again."""
    sys.path.insert(0, str(ROOT / 'phone'))
    import stage_unix
    import tarfile, io
    folder = f'/oscar/bin/{ship.protocol_version()}'
    first, second = 'stored before init restarted', 'stored before reboot'
    scripts = {1: f'sh /etc/phone-disk.sh && mkdir -p {folder} && echo "{first}" > {folder}/first && echo "restart: stored"\n',
               2: f'test "$(cat {folder}/first)" = "{first}" && echo "{second}" > {folder}/second && echo "restart: kept, stored" '
                  f'&& reboot\n',
               3: f'test "$(cat {folder}/first)" = "{first}" && test "$(cat {folder}/second)" = "{second}" '
                  f'&& echo "restart: kept"\n'}
    expected = {1: 'restart: stored', 2: 'restart: kept, stored', 3: 'restart: kept'}
    target = ROOT / 'target/phone'
    target.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix='restart-', dir=target) as directory:
        work = Path(directory)
        disk = work / 'disk.img'
        disk.write_bytes(b'')
        os.truncate(disk, 64 << 20)
        archive_path = stage_unix.stage(UNIX, work, twin_key(work))
        with tarfile.open(archive_path, 'a', format=tarfile.USTAR_FORMAT) as archive:
            for boot, content in scripts.items():
                info = tarfile.TarInfo(f'etc/restart-{boot}.sh')
                info.size, info.mode = len(content), 0o644
                archive.addfile(info, io.BytesIO(content.encode()))
        for boot in scripts:
            conf = f'''channel disk
channel fsready
mount root /disk
native virtiod @resource/virtio=resource/virtio @resource/virtio-irq=resource/virtio-irq @resource/dma-physical=resource/dma @disk=disk %base=$virtio-base %count=$virtio-count %irq=$virtio-irq
native fsd @disk=block @root=service @fsready=ready %writable=1 %format=1 %uuid={DISK_UUID} %files-root=/home %programs-root=/oscar %epoch=$boot-epoch
wait fsready 20000
check /bin/busybox 0 sh /etc/restart-{boot}.sh
reboot
'''
            (work / 'init.conf').write_text(conf)
            (out / f'restart-{boot}.conf').write_text(conf)
            bundle = work / f'modules-{boot}'
            pack(bundle, [('init', NATIVE / 'init'), ('virtiod', NATIVE / 'virtiod'), ('unixd', NATIVE / 'unixd'),
                          ('fsd', NATIVE / 'fsd'), ('rootfs.tar', archive_path), ('init.conf', work / 'init.conf')])
            log = out / f'restart-{boot}.log'
            command = ['qemu-system-aarch64', '-machine', 'virt,gic-version=3',
                       '-accel', accel + (',thread=multi' if accel == 'tcg' else ''), '-cpu', 'max' if accel == 'tcg' else 'host',
                       '-smp', '4', '-m', '1G', '-global', 'virtio-mmio.force-legacy=false',
                       '-kernel', str(ROOT / 'target/dross-aarch64.Image'), '-initrd', str(bundle),
                       '-drive', f'if=none,id=disk,format=raw,file={disk}', '-device', 'virtio-blk-device,drive=disk',
                       '-display', 'none', '-serial', f'file:{log}', '-monitor', 'none', '-nic', 'none', '-no-reboot']
            try:
                subprocess.run(command, stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, timeout=120)
            except subprocess.TimeoutExpired:
                raise RuntimeError(f'the machine did not restart; see {log}')
            text = log.read_text(errors='replace')
            # Boot 2 never reaches init's verdict: its script restarts the machine from inside the check.
            if expected[boot] not in text or (boot != 2 and 'all checks passed' not in text):
                raise RuntimeError(f'boot {boot} on the kept disk failed; see {log}')
            if 'vfs: /disk unmounted' not in text:
                raise RuntimeError(f'boot {boot}: the Unix server did not finish the disk before the restart; see {log}')
            if boot > 1 and 'format: new ext4 filesystem' in text:
                raise RuntimeError(f'boot {boot} formatted a disk that had a filesystem; see {log}')
            # ext4's superblock, 1024 bytes in: state 1 is unmounted cleanly, and incompat bit 4 says the journal
            # still needs replaying.
            superblock = disk.read_bytes()[1024:2048]
            state = int.from_bytes(superblock[58:60], 'little')
            needs_recovery = int.from_bytes(superblock[96:100], 'little') & 4
            if superblock[56:58] != b'\x53\xef' or state != 1 or needs_recovery:
                raise RuntimeError(f'after boot {boot} the disk was not left clean: state {state}, needs recovery {needs_recovery}')


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--device',choices=list(DEVICES),default='6t',help='6t and 6 are the OnePlus phones')
    parser.add_argument('--orientation', choices=['portrait', 'landscape'])
    parser.add_argument('--desktop', type=Path, help='run an already-built persistent full 6T desktop directory')
    parser.add_argument('--no-build', action='store_true')
    parser.add_argument('--check', action='store_true', help='headless scanout, pointer, launcher and typing checks; then exit')
    parser.add_argument('--accel', choices=['hvf', 'kvm', 'tcg'],
                        default='hvf' if platform.system() == 'Darwin' else ('kvm' if platform.machine() in ['aarch64', 'arm64'] else 'tcg'))
    parser.add_argument('--out', type=Path, help='directory for screenshots, logs and run metadata (default: results/phone-TIMESTAMP)')
    browser_input.add_arguments(parser, 'aarch64')
    args = parser.parse_args()
    if args.desktop:
        if args.check or args.out or args.device != '6t' or args.accel == 'tcg':
            parser.error('--desktop uses the persistent HVF/KVM runner; layout checks stay separate')
        manifest = json.loads((args.desktop / 'manifest.json').read_text())
        if manifest.get('profile') != '6t':
            parser.error('--desktop requires a full 6T artifact')
        if args.orientation and manifest['geometry']['orientation'] != args.orientation:
            parser.error('orientation does not match the built desktop')
        return subprocess.run([sys.executable, str(ROOT / 'aarch64/run-desktop.py'), str(args.desktop)], check=True).returncode
    browser_input.resolve(parser, args, 'aarch64')
    device=DEVICES[args.device]
    args.orientation=args.orientation or ('landscape' if args.device=='deck' else 'portrait')
    dimensions=device['size']
    if args.orientation=='landscape':dimensions=dimensions[::-1]
    scale=device['scale']
    # On its side the camera is at an end of the status bar's edge, not in it; the shell has no layout for that yet.
    cutout=device['cutout'] if args.orientation=='portrait' else None
    panel=(cutout,device['corner']) if device['corner'] else None
    out = (args.out or REPO / 'results' / f'phone-{time.time_ns()}').resolve()
    if out.exists() and any(out.iterdir()):
        parser.error('--out must be new or empty; existing evidence is never overwritten')
    out.mkdir(parents=True, exist_ok=True)
    if not args.no_build:
        build()
    width, height = dimensions
    # Only regenerable boot files live in target. Unix sockets need a short absolute path on macOS.
    target = ROOT / 'target/phone'
    target.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix='run-', dir=target) as directory, tempfile.TemporaryDirectory(prefix='dross-phone-') as sockets:
        work = Path(directory)
        conf = configuration(width, height,scale,args.check,cutout,browser_input.launcher_words())
        import desktop_graph
        boot_display = desktop_graph.write_boot_display('phone-vm', work)
        (work / 'init.conf').write_text(conf)
        (out / 'init.conf').write_text(conf)
        bundle = work / 'modules'
        if not (UNIX / 'src/busybox-1.37.0/busybox_unstripped').is_file():
            parser.error('the Unix side is not built in this checkout: run python3 dross/unix/build.py --arch aarch64')
        pack(bundle, [('init', NATIVE / 'init'), ('virtiod', NATIVE / 'virtiod'), ('serviced', NATIVE / 'serviced'),
                      ('modemd', NATIVE / 'modemd'), ('unixd', NATIVE / 'unixd'), ('fsd', NATIVE / 'fsd'),
                      ('ramdiskd', NATIVE / 'ramdiskd'), ('bluetooth-fake', NATIVE / 'bluetooth-fake'), ('wifi-fake', NATIVE / 'wifi-fake'),
                      ('tray-power-fake', DESKTOP / 'tray-power-fake'), ('rootfs.tar', root_archive(work, args.check, args.browser)),
                      # The graph's network, which waits for a cable this machine doesn't have.
                      ('unix-netd', UNIX / 'esp/modules/unix-netd'),
                      *[(name, write(work / name, data)) for name, data in programs(args.check).items()],
                      *([('oscar-inputcheck',DESKTOP/'oscar-inputcheck')] if args.check else []),
                      *[(name, ROOT / 'desktop/fonts' / name) for name in FONTS], ('resources.pack', resources_pack(work)),
                      *[(name, path) for name, (path, _) in GRANTS.items()], ('init.conf', work / 'init.conf'),
                      (desktop_graph.BOOT_DISPLAY, boot_display)],
             # The phones boot their bundle deflated (phone/build_enchilada.py), so their emulation does too.
             compress=args.device != 'deck')
        qmp_path = Path(sockets) / 'qmp'
        with socket.socket() as probe:
            probe.bind(('127.0.0.1', 0))
            port = probe.getsockname()[1]
        display = 'none' if args.check else ('cocoa,zoom-to-fit=on' if platform.system() == 'Darwin' else 'gtk,zoom-to-fit=on')
        command = ['qemu-system-aarch64', '-name', f'Oscar {args.device}', '-machine', 'virt,gic-version=3',
                   '-accel', args.accel+(',thread=multi' if args.accel=='tcg' else ''), '-cpu', 'max' if args.accel == 'tcg' else 'host', '-smp', '4', '-m', '3G',
                   '-global', 'virtio-mmio.force-legacy=false', '-kernel', str(ROOT / 'target/dross-aarch64.Image'),
                   '-initrd', str(bundle), '-append', f'dross.display={width}x{height}',
                   '-device', f'virtio-gpu-device,xres={width},yres={height}',
                   '-device', 'virtio-keyboard-device', '-device', 'virtio-tablet-device', '-device', 'virtio-multitouch-device',
                   '-audiodev','none,id=audio0','-display', display, '-serial', f'file:{out}/qemu.log', '-monitor', 'none',
                   '-qmp', f'unix:{qmp_path},server=on,wait=off', '-nic', 'none',
                   # A network as a phone's USB cable gives one, with its SSH on a local port: ship.py --missing reaches
                   # the machine there.
                   '-netdev', f'user,id=net,hostfwd=tcp:127.0.0.1:{port}-:22', '-device', 'virtio-net-device,netdev=net',
                   '-no-reboot']
        metadata = {'device': args.device, 'orientation': args.orientation, 'physical': dimensions,
                    'logical': [width // scale, height // scale], 'scale': scale, 'command': command,
                    'source': subprocess.check_output(['git', 'rev-parse', 'HEAD'], cwd=REPO, text=True).strip(),
                    'diff': subprocess.check_output(['git', 'diff'], cwd=REPO, text=True),
                    'limitations': ['QEMU virt, not Snapdragon hardware', 'orientation selected at boot, not live rotation',
                                    'integer compositor scaling includes glyphs',
                                    'rectangular scanout; *-panel.png draws an estimated cutout and corners over it',
                                    'the battery is a fixed reading (tray-power-fake) and Wi-Fi uses a fake radio',
                                    'Notepad is editable; no filesystem is provided for open/save']}
        source_files = ['aarch64/phone.py', 'kernel/src/platform/aarch64/devices.rs',
                        'kernel/src/platform/aarch64/display.rs', 'desktop/native/src/windowd.rs',
                        'desktop/native/src/bin/oscar-session.rs', 'desktop/launcher/src/bin/oscar-launcher.rs',
                        'desktop/core/src/input.rs','desktop/core/src/server_input.rs','desktop/core/src/server_home.rs','desktop/core/src/status.rs','desktop/core/src/protocol.rs',
                        'desktop/keyboard/src/lib.rs','desktop/keyboard/src/bin/oscar-keyboard.rs',
                        'desktop/ui/src/ui.rs','desktop/ui/src/widgets/text_area_input.rs',
                        'desktop/ui-native/src/bin/oscar-inputcheck.rs','user/virtiod/src/input.rs','user/rt/src/seat.rs']
        metadata['sources'] = {name: (ROOT / name).read_text() for name in source_files}
        metadata['boot_sha256'] = {str(path.relative_to(ROOT) if path.is_relative_to(ROOT) else path): hashlib.sha256(path.read_bytes()).hexdigest()
                                  for path in [ROOT / 'target/dross-aarch64.Image', NATIVE / 'init', NATIVE / 'virtiod',
                                               *[TOOLKIT / name for name in [*SESSION, *CARGO_APPS, 'oscar-toolkit']],
                                               args.browser]}
        (out / 'run.json').write_text(json.dumps(metadata, indent=2) + '\n')
        with (out / 'qemu-stderr.log').open('wb') as errors:
            child = subprocess.Popen(command, stdin=subprocess.DEVNULL, stdout=errors, stderr=subprocess.STDOUT)
            qmp = None
            try:
                wait_for(child, out / 'qemu.log', f'virtiod: display {width}x{height}', 60)
                wait_for(child, out / 'qemu.log', f'windowd: {width // scale}x{height // scale} scale {scale}', 60)
                # In the check, what is shipped once the machine is up isn't there yet.
                wait_for(child, out / 'qemu.log', f'launcher: {len([a for a in APPS if not ((args.check and a == SHIPPED) or a in DISK)])} programs', 60)
                qmp = Qmp(qmp_path)
                shipping = Shipping(port, work / 'phone-client', out, args.browser)
                shipping.start()
                if args.check:
                    check(qmp, out, dimensions, child,scale,cutout,panel,shipping)
                    qmp.close(); qmp = None
                    child.terminate(); child.wait(timeout=10)
                    restart_keeps_the_disk(out, args.accel)
                    (out / 'PASS').write_text('native scanout, virtual UTF-8 typing, multi-touch Shift, focus revocation, secret input, hide/reopen, Home icons/running/search, app activation, a program shipped to the disk, ship.py --missing twice (the browser, Python and the Linux root with its programs), Settings over Bluetooth, the browser from Home, Terminal running the root curl, Python saving a file, Doom with the IWAD from the root data, a restart that leaves the disk clean and keeps it\n')
                    print(f'PASS {args.orientation}: {width}x{height}, scale {scale}; {out}', flush=True)
                else:
                    time.sleep(1)
                    qmp.screen(out, 'desktop', dimensions, panel)
                    print(f'{args.device} {width}x{height}, scale {scale}. Pull down on Home or press Cmd-Space to search. ship.py --missing puts what the phone keeps on its disk there (log: {out}/ship-missing.log). Close QEMU to stop. Evidence: {out}', flush=True)
                    child.wait()
                    if child.returncode != 0:
                        raise RuntimeError(f'QEMU exited {child.returncode}; see {out}')
            finally:
                if qmp:
                    qmp.close()
                if child.poll() is None:
                    child.terminate()
                    try:
                        child.wait(timeout=5)
                    except subprocess.TimeoutExpired:
                        child.kill()
                        child.wait()


if __name__ == '__main__':
    main()
