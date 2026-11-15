#!/usr/bin/env python3
"""Boots Oscar with the launcher and oscar-quake in QEMU, drawing with Mesa's lavapipe on the CPU: QEMU has no GPU that
RADV can drive. With REMOTE=HOST:DIRECTORY it builds here and boots there, under KVM. Data is a made-up pak that gets as
far as the console, or with QUAKE_DATA=DIRECTORY the player's own id1/ in there, playing its demo and then loading the
map named start. That image then holds the player's data: it stays in target/. Nothing here touches a real ESP."""
import atexit, hashlib, io, os, re, shutil, socket, struct, subprocess, sys, tarfile, time, urllib.request
from pathlib import Path

here = Path(__file__).resolve().parent
desktop = here.parent
dross = desktop.parent
out = desktop / 'target/quake-qemu'
ACCEL = 'kvm' if os.access('/dev/kvm', os.W_OK) else 'tcg,thread=multi'
LAVAPIPE = ('https://dl-cdn.alpinelinux.org/alpine/v3.24/main/x86_64/mesa-vulkan-swrast-26.1.6-r0.apk',
            '53503ce34df9b6865937a758683d1b0baa64f58f962db6487585d8393969d1c0')
FONTS = ['NotoSans-Regular.ttf', 'NotoSansMono-Regular.ttf']
# The first window opens here on QEMU's 1280x800 screen: see Server's placement.
WINDOW = (78, 42)
CONTENT = (WINDOW[0] + 3, WINDOW[1] + 24, 960, 600)
CLOSE = (WINDOW[0] + 966 - 13, WINDOW[1] + 12)
POINTER_START = (640, 400)
CONF = '''channel seat
channel launch
native usbd @seat=seat %width=$display-width %height=$display-height
native oscar-session @module/oscar-windowd=module/oscar-windowd @display=display @seat=input @launch=launcher %app=none %width=$display-width %height=$display-height %stride=$display-stride %format=$display-format
native oscar-launcher @launch=windowd @module/oscar-quake=module/oscar-quake @module/NotoSans-Regular.ttf=file/NotoSans-Regular.ttf @module/NotoSansMono-Regular.ttf=file/NotoSansMono-Regular.ttf %start=quake %quake=@DATA@ %LD_LIBRARY_PATH=/usr/lib:/lib %VK_DRIVER_FILES=/usr/share/vulkan/icd.d/lvp_icd.x86_64.json
sleep 3600000
reboot
'''


def run(*args, **kwargs):
    subprocess.run([str(a) for a in args], check=True, **kwargs)


def pack(files):
    """A Quake pak of these files."""
    directory_offset = 12
    body = bytearray()
    entries = bytearray()
    start = directory_offset + len(files) * 64
    for name, data in files.items():
        entries += name.encode().ljust(56, b'\0') + struct.pack('<ii', start + len(body), len(data))
        body += data
    return b'PACK' + struct.pack('<ii', directory_offset, len(entries)) + bytes(entries) + bytes(body)


def made_up_data():
    """Enough of a pak to reach the console, all of it made here: a gray ramp, an identity colormap, a font of blocks and
    a small gray square for every menu picture the engine names."""
    palette = b''.join(bytes((i, i, i)) for i in range(256))
    colormap = bytearray(bytes(range(256)) * 64 + b'\0')
    colormap[8192:8196] = struct.pack('<i', 32)
    font = bytearray(128 * 128)
    for code in range(256):
        for bit in range(7):
            # Each character is its own code as bars, so that different text looks different.
            if code & (1 << bit):
                for y in range(1, 7):
                    font[(code // 16 * 8 + y) * 128 + code % 16 * 8 + bit] = 200
    lump = bytes(font)
    wad = b'WAD2' + struct.pack('<ii', 1, 12 + len(lump)) + lump
    wad += struct.pack('<iiibbbb', 12, len(lump), len(lump), 68, 0, 0, 0) + b'conchars'.ljust(16, b'\0')
    # The engine takes a pak it doesn't know only if it finds this file.
    files = {'gfx.wad': wad, 'gfx/palette.lmp': palette, 'gfx/colormap.lmp': bytes(colormap),
             'gfx/pop.lmp': b'\0' * 256, 'quake.rc': b'stuffcmds\n'}
    picture = struct.pack('<ii', 8, 8) + bytes([128]) * 64
    for source in (here / 'vendor/vkQuake/Quake').glob('*.c'):
        for name in re.findall(r'"(gfx/[a-z0-9_]+\.lmp)"', source.read_text(errors='replace')):
            files.setdefault(name, picture)
    return pack(files)


def lavapipe():
    archive = out / 'mesa-vulkan-swrast.apk'
    if not archive.exists():
        with urllib.request.urlopen(LAVAPIPE[0]) as response:
            archive.write_bytes(response.read())
    data = archive.read_bytes()
    if hashlib.sha256(data).hexdigest() != LAVAPIPE[1]:
        raise SystemExit('lavapipe package checksum mismatch')
    return data


def rootfs(path, data):
    mesa = dross / 'target/deck-mesa/rootfs'
    with tarfile.open(path, 'w', format=tarfile.USTAR_FORMAT) as tar:
        for name in ['lib', 'usr']:
            tar.add(mesa / name, arcname=name)
        with tarfile.open(fileobj=io.BytesIO(lavapipe()), mode='r:gz', ignore_zeros=True) as apk:
            for member in apk:
                if member.isfile() and member.name.startswith('usr/'):
                    tar.addfile(member, apk.extractfile(member))
        if data:
            tar.add(data, arcname='root/quake')
        else:
            pak = made_up_data()
            info = tarfile.TarInfo('root/quake/id1/pak0.pak')
            info.size = len(pak)
            tar.addfile(info, io.BytesIO(pak))
        passwd = b'root:x:0:0:root:/root:/bin/sh\n'
        info = tarfile.TarInfo('etc/passwd')
        info.size = len(passwd)
        tar.addfile(info, io.BytesIO(passwd))
        for name in ['tmp', 'root/empty']:
            info = tarfile.TarInfo(name)
            info.type = tarfile.DIRTYPE
            info.mode = 0o755
            tar.addfile(info)


def build():
    out.mkdir(parents=True, exist_ok=True)
    run(here / 'build-musl.sh')
    for package in ['oscar-desktop-native', 'oscar-launcher']:
        run('cargo', 'build', '--manifest-path', desktop / 'Cargo.toml', '-p', package, '--features', 'native',
            '--bins', '--release', '--target', 'x86_64-unknown-none', cwd=dross)
    native = desktop / 'target/x86_64-unknown-none/release'
    modules = [(n, native / n) for n in ['oscar-windowd', 'oscar-session', 'oscar-launcher']]
    modules.append(('oscar-quake', desktop / 'target/quake-musl/bin/oscar-quake'))
    modules += [(n, desktop / 'fonts' / n) for n in FONTS]
    data = os.environ.get('QUAKE_DATA')
    sys.path.insert(0, str(desktop / 'tools'))
    from local_inputs import refuse_external
    refuse_external(data, 'QUAKE_DATA')
    if data:
        (out / 'real-data').touch()
    else:
        (out / 'real-data').unlink(missing_ok=True)
    root = out / 'rootfs.tar'
    rootfs(root, data)
    for name, directory in [('game', '/root/quake'), ('missing', '/root/empty')]:
        destination = out / name
        destination.mkdir(exist_ok=True)
        conf = destination / 'init.conf'
        conf.write_text(CONF.replace('@DATA@', directory))
        run(sys.executable, dross / 'stage-image.py', '--out', destination, '--init-conf', conf, '--rootfs', root,
            '--features', 'unix', *[f'--module={n}={p}' for n, p in modules], cwd=dross, stdout=subprocess.DEVNULL)
        esp = destination / 'esp/EFI/BOOT'
        esp.mkdir(parents=True, exist_ok=True)
        shutil.copy2(destination / 'BOOTX64.EFI', esp / 'BOOTX64.EFI')
        # Not needed to boot, and as big as the image.
        (destination / 'bundle').unlink()
        (destination / 'BOOTX64.EFI').unlink()


def firmware():
    for directory in ['/usr/share/OVMF', '/usr/share/qemu', '/usr/local/share/qemu', '/opt/homebrew/share/qemu']:
        for code, variables in [('OVMF_CODE_4M.fd', 'OVMF_VARS_4M.fd'), ('OVMF_CODE.fd', 'OVMF_VARS.fd'),
                                ('edk2-x86_64-code.fd', 'edk2-i386-vars.fd')]:
            if (Path(directory) / code).exists():
                return Path(directory) / code, Path(directory) / variables
    raise SystemExit('OVMF not found')


def read_ppm(path):
    data = path.read_bytes()
    _, size, _, pixels = data.split(b'\n', 3)
    width, height = map(int, size.split())
    return width, height, pixels


def region(image, rect):
    """The pixels of a rectangle, as bytes."""
    width, _, pixels = image
    x, y, w, h = rect
    return b''.join(pixels[(y + row) * width * 3 + x * 3:(y + row) * width * 3 + (x + w) * 3] for row in range(h))


class Boot:
    def __init__(self, name):
        self.directory = out / name
        self.log = self.directory / 'qemu.log'
        self.monitor = self.directory / 'monitor.sock'
        self.connection = None
        self.process = None
        self.pointer = POINTER_START

    def start(self):
        code, variables = firmware()
        shutil.copy2(variables, self.directory / 'vars.fd')
        self.monitor.unlink(missing_ok=True)
        stream = self.log.open('w')
        self.process = subprocess.Popen(
            ['qemu-system-x86_64', '-machine', 'q35,i8042=off', '-accel', ACCEL, '-cpu', 'IvyBridge,+x2apic', '-smp', os.getenv('SMP', '8'),
             '-m', os.getenv('MEM', '64G'), '-device', 'intel-iommu,intremap=off', '-drive', f'if=pflash,format=raw,readonly=on,file={code}',
             '-drive', f'if=pflash,format=raw,file={self.directory}/vars.fd', '-drive', f'format=raw,file=fat:rw:{self.directory}/esp',
             '-device', 'isa-debug-exit,iobase=0xf4,iosize=4', '-device', 'qemu-xhci,id=xhci',
             '-device', 'usb-kbd,bus=xhci.0,usb_version=1', '-device', 'usb-mouse,bus=xhci.0',
             '-monitor', f'unix:{self.monitor},server,nowait', '-serial', 'stdio', '-display', 'none', '-no-reboot', '-net', 'none'],
            stdout=stream, stderr=subprocess.STDOUT)
        # A failed check leaves nothing running, with all the memory this takes.
        atexit.register(self.process.kill)

    def text(self):
        return self.log.read_text(errors='replace')

    def wait_for(self, wanted, limit):
        end = time.monotonic() + limit
        while time.monotonic() < end:
            if wanted in self.text():
                return
            if self.process.poll() is not None:
                break
            time.sleep(0.1)
        raise SystemExit(f'{wanted!r} did not appear; see {self.log}')

    def send(self, command):
        if self.connection is None:
            self.connection = socket.socket(socket.AF_UNIX)
            self.connection.connect(str(self.monitor))
        self.connection.sendall(command.encode() + b'\n')

    def shot(self, name):
        path = self.directory / f'{name}.ppm'
        path.unlink(missing_ok=True)
        self.send(f'screendump {path}')
        for _ in range(100):
            time.sleep(0.1)
            if path.exists() and path.stat().st_size > 1000:
                time.sleep(0.2)
                return read_ppm(path)
        raise SystemExit(f'no screen dump {path}')

    def keys(self, *keys):
        for key in keys:
            self.send(f'sendkey {key}')
            time.sleep(0.3)

    def move_to(self, x, y):
        self.send(f'mouse_move {x - self.pointer[0]} {y - self.pointer[1]}')
        self.pointer = (x, y)
        time.sleep(0.5)

    def click(self):
        self.send('mouse_button 1')
        time.sleep(0.3)
        self.send('mouse_button 0')
        time.sleep(0.5)

    def stop(self):
        self.send('quit')
        self.process.wait(30)

    def failures(self):
        """Panics, except the kernel selftest's, which run beside this and say nothing of it: those are only shown."""
        panics = [line for line in self.text().splitlines() if 'panic' in line.lower()]
        for line in panics:
            if 'selftest:' in line:
                print('note:', line)
        return [line for line in panics if 'selftest:' not in line]


def distinct(pixels):
    return len({pixels[i:i + 3] for i in range(0, len(pixels), 3)})


def wait_until(check, limit, what, log):
    end = time.monotonic() + limit
    while time.monotonic() < end:
        if check():
            return
        time.sleep(1)
    raise SystemExit(f'{what}; see {log}')


def closes(boot, before):
    """Clicks the close box, and sees the window go and the desktop stay."""
    boot.move_to(*CLOSE)
    boot.click()
    def gone():
        return region(boot.shot('closed'), CONTENT) != before and distinct(region(boot.shot('closed'), CONTENT)) <= 8
    wait_until(gone, 30, 'closing the window did not remove it', boot.log)


def missing():
    boot = Boot('missing')
    boot.start()
    boot.wait_for('launcher: started oscar-quake', 120)
    boot.wait_for('Quake data not found. Copy pak0.pak to /root/empty/id1.', 60)
    time.sleep(2)
    shown = region(boot.shot('message'), CONTENT)
    colors = distinct(shown)
    print('missing data: window has', colors, 'colors')
    if colors < 2:
        raise SystemExit('the message is not on the window')
    closes(boot, shown)
    print('missing data: window closes')
    if boot.failures():
        raise SystemExit(f'panic: {boot.failures()}')
    boot.stop()


# Lavapipe under the Linux layer can take seconds a frame. The console opens on the frame after its key, and what's typed before
# that frame is lost.
CONSOLE_OPENS = 8


def viewpos(boot, name):
    """Where the player is and looks: the console's answer in the log, as numbers."""
    boot.keys('grave_accent')
    time.sleep(CONSOLE_OPENS)
    before = boot.text().count('Viewpos:')
    for attempt in range(3):
        boot.keys(*'viewpos', 'ret')
        end = time.monotonic() + 20
        while boot.text().count('Viewpos:') <= before and time.monotonic() < end:
            time.sleep(0.5)
        if boot.text().count('Viewpos:') > before:
            break
    else:
        raise SystemExit(f'viewpos did not answer; see {boot.log}')
    line = [l for l in boot.text().splitlines() if 'Viewpos:' in l][-1]
    numbers = [float(n) for n in re.findall(r'-?\d+(?:\.\d+)?', line.split('Viewpos:')[1])]
    print(f'{name}: {line.split("Viewpos:")[1].strip()}')
    boot.keys('grave_accent')
    time.sleep(CONSOLE_OPENS)
    return numbers


def in_a_map(boot):
    """Real data: load a map, walk with the keyboard, look with the mouse, and press what's bound to the mouse's buttons."""
    loaded = boot.text().count('Using protocol')
    boot.keys(*'map', 'spc', *'start', 'ret')
    wait_until(lambda: boot.text().count('Using protocol') > loaded, 180, 'the map did not load', boot.log)
    time.sleep(20)
    first = boot.shot('map')
    if distinct(region(first, CONTENT)) < 64:
        raise SystemExit(f'the map has only {distinct(region(first, CONTENT))} colors; see {boot.log}')
    print('map: drawn with', distinct(region(first, CONTENT)), 'colors')
    boot.keys('grave_accent')
    time.sleep(CONSOLE_OPENS)
    boot.keys(*'bind', 'spc', *'mouse1', 'spc', *'echo', 'spc', *'firstbutton', 'ret')
    boot.keys(*'bind', 'spc', *'mouse2', 'spc', *'echo', 'spc', *'secondbutton', 'ret')
    boot.keys(*'bind', 'spc', *'mwheelup', 'spc', *'echo', 'spc', *'wheelturned', 'ret')
    boot.keys('grave_accent')
    time.sleep(CONSOLE_OPENS)
    start = viewpos(boot, 'start')
    # Lavapipe under the Linux layer can draw less than a frame a second, so these try more than once. Motion the engine
    # hasn't read when the console opens is dropped.
    walked = start
    for attempt in range(3):
        boot.send('sendkey up 2000')
        time.sleep(5)
        walked = viewpos(boot, 'walked')
        if walked[:3] != start[:3]:
            break
    if walked[:3] == start[:3]:
        raise SystemExit('holding a key did not move the player')
    print('map: holding a key moves the player')
    looked = walked
    for attempt in range(3):
        boot.move_to(CONTENT[0] + 100 + attempt * 300, CONTENT[1] + 300)
        time.sleep(8)
        looked = viewpos(boot, 'looked')
        if looked[3:] != walked[3:]:
            break
    if looked[3:] == walked[3:]:
        raise SystemExit('moving the mouse did not turn the player')
    print('map: moving the mouse turns the player')
    boot.click()
    boot.wait_for('firstbutton', 30)
    boot.send('mouse_button 4')
    time.sleep(0.3)
    boot.send('mouse_button 0')
    boot.wait_for('secondbutton', 30)
    boot.send('mouse_move 0 0 -1')
    boot.wait_for('wheelturned', 30)
    print('map: both mouse buttons and the wheel reach the engine')
    boot.shot('played')
    boot.keys('grave_accent')
    time.sleep(1)


def game():
    boot = Boot('game')
    boot.start()
    boot.wait_for('launcher: started oscar-quake', 120)
    boot.wait_for('Quake Initialized', 300)
    real = (out / 'real-data').exists()
    if real:
        # The player's data starts with its demo, and the console opens over it.
        boot.wait_for('Using protocol', 300)
        wait_until(lambda: distinct(region(boot.shot('demo'), CONTENT)) > 1000, 240, 'the demo was not drawn', boot.log)
        print('game: demo drawn with', distinct(region(boot.shot('demo'), CONTENT)), 'colors')
        boot.keys('grave_accent')
        time.sleep(CONSOLE_OPENS)
    # The console comes up with nothing else to do. The picture is the engine's only when the frame got through the
    # swapchain's copy into the window's Memory and the window server took it.
    def drawn():
        return distinct(region(boot.shot('console'), CONTENT)) > 8
    wait_until(drawn, 120, 'nothing drawn in the window', boot.log)
    if 'Using FIFO present mode' not in boot.text():
        raise SystemExit(f'the swapchain was not made; see {boot.log}')
    print('game: console drawn with', distinct(region(boot.shot('console'), CONTENT)), 'colors')
    # Typing reaches the console: the engine answers in the log, which is also its console's text.
    boot.keys(*'gopher', 'ret')
    boot.wait_for('Unknown command "gopher"', 30)
    print('game: typed command reached the console')
    if real:
        in_a_map(boot)
    closes(boot, region(boot.shot('typed'), CONTENT))
    print('game: window closes')
    if boot.failures():
        raise SystemExit(f'panic: {boot.failures()}')
    boot.stop()


def remote(target):
    host, there = target.split(':', 1)
    run('ssh', host, f'mkdir -p {there}/desktop/quake {there}/desktop/target/quake-qemu/game/esp {there}/desktop/target/quake-qemu/missing/esp')
    for name in ['game', 'missing']:
        run('lan-copy', f'{out}/{name}/esp/', f'{host}:{there}/desktop/target/quake-qemu/{name}/esp/')
    run('scp', '-q', __file__, f'{host}:{there}/desktop/quake/test-qemu.py')
    marker = f'{there}/desktop/target/quake-qemu/real-data'
    mark = f'touch {marker}' if os.environ.get('QUAKE_DATA') else f'rm -f {marker}'
    status = subprocess.run(['ssh', host, f'{mark}; cd {there}/desktop/quake && python3 test-qemu.py --boot']).returncode
    run('rsync', '-a', '--include=*/', '--include=*.ppm', '--include=qemu.log', '--exclude=*',
        f'{host}:{there}/desktop/target/quake-qemu/', f'{out}/')
    if status:
        raise SystemExit(status)


def main():
    if '--boot' in sys.argv:
        missing()
        game()
        print('all quake checks passed')
        return
    build()
    target = os.environ.get('REMOTE')
    if target:
        remote(target)
    else:
        missing()
        game()
        print('all quake checks passed')


if __name__ == '__main__':
    main()
