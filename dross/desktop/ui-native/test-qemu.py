#!/usr/bin/env python3
"""Boots the toolkit check on dross in QEMU, types on the emulated keyboard and checks where the text went."""
import base64, hashlib, importlib.util, io, json, os, re, shutil, socket, struct, subprocess, sys, tarfile, tempfile, threading, time, zlib
from pathlib import Path
ACCEL = 'kvm' if os.access('/dev/kvm', os.W_OK) else 'tcg,thread=multi'

here = Path(__file__).resolve().parent
desktop = here.parent
dross = desktop.parent
out = Path(os.environ['OSCAR_UI_QEMU_OUT']) if 'OSCAR_UI_QEMU_OUT' in os.environ else desktop / 'target/ui-qemu'
FONTS = ['NotoSans-Regular.ttf', 'NotoSansMono-Regular.ttf', 'NotoSansArabic-Regular.ttf', 'NotoSansHebrew-Regular.ttf',
         'NotoSansDevanagari-Regular.ttf', 'NotoSansThai-Regular.ttf', 'NotoSans-Bold.ttf']
# Where Notepad's frame is, cascaded from the terminal's, on the screen in --apps.
NOTEPAD = (104, 68)
# Focus starts on the newest window, the form. Alt-Tab goes on to Trash, then to the chat window.
KEYS = ['tab', 'h', 'i', 'alt-tab', 'alt-tab', 'o', 'k', 'ret']
# The middle of Trash's Help tile on the screen, for the first window with the pointer moved one for one.
HELP_TILE = (112, 203)


def run(*args, **kwargs):
    subprocess.run([str(a) for a in args], check=True, **kwargs)


def doom_rootfs(destination):
    """The game data the session's Doom loads."""
    rootfs = destination / 'doom.tar'
    with tarfile.open(rootfs, 'w', format=tarfile.USTAR_FORMAT) as tar:
        for name in ['freedoom1.wad', 'COPYING.txt', 'CREDITS.txt', 'CREDITS-MUSIC.txt']:
            tar.add(desktop / 'target/freedoom' / name, arcname=name)
    return rootfs


def build_chat():
    run('cargo', 'build', '--manifest-path', desktop / 'Cargo.toml', '-p', 'oscar-chat', '--no-default-features', '--features', 'gui',
        '--bin', 'oscar-chat-gui', '--release', '--target', 'x86_64-unknown-none', cwd=dross)


def build_trash():
    run('cargo', 'build', '--manifest-path', desktop / 'Cargo.toml', '-p', 'oscar-trash', '--features', 'app',
        '--bins', '--release', '--target', 'x86_64-unknown-none', cwd=dross)


def image(init_conf, destination, extra=(), chat_gui=False, demo=False):
    run(desktop / 'fonts/fetch.sh')
    if chat_gui:
        build_chat()
    build_trash()
    run('cargo', 'build', '--manifest-path', desktop / 'Cargo.toml', '-p', 'oscar-ui-native', '--features', 'native',
        '--bins', '--release', '--target', 'x86_64-unknown-none', cwd=dross)
    run('cargo', 'build', '--manifest-path', desktop / 'Cargo.toml', '-p', 'oscar-desktop-native', '--features', 'native',
        '--bins', '--release', '--target', 'x86_64-unknown-none', cwd=dross)
    destination.mkdir(parents=True, exist_ok=True)
    rootfs = destination / 'empty.tar'
    with tarfile.open(rootfs, 'w', format=tarfile.USTAR_FORMAT):
        pass
    if demo:
        run(desktop / 'doom/build-musl.sh', stdout=subprocess.DEVNULL)
        rootfs = doom_rootfs(destination)
    native = desktop / 'target/x86_64-unknown-none/release'
    programs = ['oscar-uidemo', 'oscar-windowd', 'oscar-session'] if demo else ['oscar-uicheck', 'oscar-windowd', 'oscar-session', 'trash']
    modules = [(name, native / name) for name in programs]
    if demo:
        modules.append(('oscar-doom', desktop / 'target/x86_64-unknown-linux-musl/release/oscar-doom'))
    if chat_gui:
        modules.append(('oscar-chat-gui', native / 'oscar-chat-gui'))
    modules.append(('NotoSansCJKjp-Regular.otf', desktop / 'fonts/cjk/NotoSansCJKjp-Regular.otf'))
    modules += [(name, desktop / 'fonts' / name) for name in FONTS]
    modules += list(extra)
    run(sys.executable, dross / 'stage-image.py', '--out', destination, '--init-conf', init_conf, '--rootfs', rootfs,
        '--features', '', *[f'--module={name}={path}' for name, path in modules], cwd=dross, stdout=subprocess.DEVNULL)
    return destination / 'BOOTX64.EFI'


def firmware():
    for directory in ['/opt/homebrew/share/qemu', '/usr/local/share/qemu', '/usr/share/qemu', '/usr/share/OVMF']:
        for code, variables in [('edk2-x86_64-code.fd', 'edk2-i386-vars.fd'), ('OVMF_CODE.fd', 'OVMF_VARS.fd'),('OVMF_CODE_4M.fd','OVMF_VARS_4M.fd')]:
            if (Path(directory) / code).exists():
                return Path(directory) / code, Path(directory) / variables
    raise SystemExit('OVMF not found')


def missing_any(text, wanted):
    return [w for w in wanted if w not in text]


def to_png(ppm, png):
    data = ppm.read_bytes()
    _, size, _, pixels = data.split(b'\n', 3)
    width, height = map(int, size.split())
    raw = b''.join(b'\0' + pixels[y * width * 3:(y + 1) * width * 3] for y in range(height))
    chunk = lambda kind, body: struct.pack('>I', len(body)) + kind + body + struct.pack('>I', zlib.crc32(kind + body))
    png.write_bytes(b'\x89PNG\r\n\x1a\n' + chunk(b'IHDR', struct.pack('>IIBBBBB', width, height, 8, 2, 0, 0, 0))
                    + chunk(b'IDAT', zlib.compress(raw)) + chunk(b'IEND', b''))


def changed_pixels(before, after, box):
    """How many pixels of this box, left, top, right and bottom, differ between two screen dumps."""
    def read(name):
        data = (out / f'{name}.ppm').read_bytes()
        _, size, _, pixels = data.split(b'\n', 3)
        return int(size.split()[0]), pixels
    (width, a), (_, b) = read(before), read(after)
    left, top, right, bottom = box
    return sum(a[(y * width + x) * 3:(y * width + x) * 3 + 3] != b[(y * width + x) * 3:(y * width + x) * 3 + 3]
               for y in range(top, bottom) for x in range(left, right))


def color_pixels(name, box, color):
    """How many pixels of this box, left, top, right and bottom, have this color in a screen dump."""
    data = (out / f'{name}.ppm').read_bytes()
    _, size, _, pixels = data.split(b'\n', 3)
    width = int(size.split()[0])
    left, top, right, bottom = box
    return sum(pixels[(y * width + x) * 3:(y * width + x) * 3 + 3] == color for y in range(top, bottom) for x in range(left, right))


def check_past_edge(before, shown, after, box):
    """A popup showed in this box, outside its window, and left nothing behind."""
    showing, left = changed_pixels(before, shown, box), changed_pixels(before, after, box)
    print(f'popup past the edge: {showing} pixels changed outside the window, {left} left behind')
    if showing < (box[2] - box[0]) * (box[3] - box[1]) // 4 or left:
        raise SystemExit(f'no popup past the edge of its window, or it stayed: {showing} changed, {left} left, in {box}')


def driver(log, monitor, mark, keys):
    """Types once the windows are up, and photographs the screen before and after."""
    for _ in range(9000):
        time.sleep(0.05)
        if log.exists() and mark in log.read_text(errors='replace'):
            break
    else:
        return
    time.sleep(2)
    with socket.socket(socket.AF_UNIX) as connection:
        connection.connect(str(monitor))
        send = lambda command: connection.sendall(command.encode() + b'\n')
        send(f'screendump {out}/windows.ppm')
        time.sleep(1)
        for key in keys:
            if key.startswith('wheel'):
                send(f'mouse_move 0 0 {key[5:]}')
            elif key.startswith('shot-'):
                send(f'screendump {out}/{key[5:]}.ppm')
            elif key.startswith('move'):
                send(f'mouse_move {key[4:].replace(",", " ")}')
            elif key.startswith('button'):
                send(f'mouse_button {key[6:]}')
            elif key != 'pause':
                send(f'sendkey {key}')
            time.sleep(0.8)
        time.sleep(1.5)
        # What was typed may have ended the machine.
        try:
            send(f'screendump {out}/typed.ppm')
        except BrokenPipeError:
            return
        time.sleep(1)


def desktop_driver(log, monitor, mark, keys):
    """Send independent key transitions: QEMU's HMP sendkey delays chord members."""
    for _ in range(2400):
        time.sleep(.05)
        if log.exists() and mark in log.read_text(errors='replace'):
            break
    else:
        return
    time.sleep(1)
    with socket.socket(socket.AF_UNIX) as sock:
        sock.connect(str(monitor) + '.qmp')
        stream = sock.makefile('rwb', buffering=0)
        json.loads(stream.readline())
        def command(name, arguments=None):
            stream.write(json.dumps({'execute': name, 'arguments': arguments or {}}).encode() + b'\n')
            while True:
                reply = json.loads(stream.readline())
                if 'error' in reply:
                    raise RuntimeError(reply)
                if 'return' in reply:
                    return reply['return']
        command('qmp_capabilities')
        def key(code, down):
            command('input-send-event', {'events': [{'type': 'key', 'data': {'down': down, 'key': {'type': 'qcode', 'data': code}}}]})
            time.sleep(.12)
        def tap(code):
            key(code, True)
            key(code, False)
        def shot(name):
            time.sleep(.3)
            command('screendump', {'filename': str(out / (name + '.ppm'))})
        shot('windows')
        for code in ['tab', 'h', 'i']:
            tap(code)
        key('meta_l', True)
        tap('tab')
        shot('switcher')
        tap('tab')
        key('shift', True)
        tap('tab')
        key('shift', False)
        key('meta_l', False)
        for code in ['o', 'k', 'ret']:
            tap(code)
        command('human-monitor-command', {'command-line': 'mouse_move -3000 -3000'})
        time.sleep(.2)
        command('human-monitor-command', {'command-line': 'mouse_move 400 784'})
        time.sleep(.2)
        for down in [True, False]:
            command('input-send-event', {'events': [{'type': 'btn', 'data': {'down': down, 'button': 'left'}}]})
            time.sleep(.2)
        tap('end')
        tap('j')
        shot('taskbar')
        shot('typed')


def play():
    """The demo in a window on this machine, to use by hand. Ends when its windows are closed."""
    destination = desktop / 'target/ui-play'
    destination.mkdir(parents=True, exist_ok=True)
    conf = destination / 'init.conf'
    conf.write_text((here / 'qemu-demo-init.conf').read_text().replace('%hold-ms=30000', '%hold-ms=1800000')
                    .replace('channel seat', 'check-timeout 1900000\nchannel seat', 1))
    loader = image(conf, destination, demo=True)
    esp = destination / 'esp'
    shutil.rmtree(esp, ignore_errors=True)
    (esp / 'EFI/BOOT').mkdir(parents=True)
    shutil.copy2(loader, esp / 'EFI/BOOT/BOOTX64.EFI')
    code, variables = firmware()
    shutil.copy2(variables, destination / 'vars.fd')
    display = 'cocoa' if sys.platform == 'darwin' else 'gtk'
    subprocess.run(['qemu-system-x86_64', '-machine', 'q35,i8042=off', '-accel', ACCEL, '-cpu', 'IvyBridge,+x2apic',
                    '-smp', os.getenv('SMP', '8'), '-m', '2G', '-device', 'intel-iommu,intremap=off',
                    '-drive', f'if=pflash,format=raw,readonly=on,file={code}',
                    '-drive', f'if=pflash,format=raw,file={destination}/vars.fd', '-drive', f'format=raw,file=fat:rw:{esp}',
                    '-device', 'isa-debug-exit,iobase=0xf4,iosize=4', '-device', 'qemu-xhci,id=xhci',
                    '-device', 'usb-kbd,bus=xhci.0,usb_version=1', '-device', 'usb-mouse,bus=xhci.0',
                    '-serial', f'file:{destination}/qemu.log', '-display', display, '-no-reboot', '-net', 'none'])


def apps():
    """The terminal and Notepad under the CPU window server, with real BusyBox from a validated Unix build."""
    destination = desktop / 'target/ui-apps'
    destination.mkdir(parents=True, exist_ok=True)
    environment = {**os.environ, 'CARGO_TARGET_X86_64_UNKNOWN_LINUX_MUSL_LINKER': 'rust-lld',
                   'CARGO_TARGET_X86_64_UNKNOWN_LINUX_MUSL_RUSTFLAGS': '-C link-self-contained=yes'}
    run('cargo', 'build', '--manifest-path', desktop / 'Cargo.toml', '--release', '--target', 'x86_64-unknown-linux-musl',
        '-p', 'oscar-term', '--features', 'oscar-term/app', env=environment)
    run('cargo', 'build', '--manifest-path', desktop / 'Cargo.toml', '-p', 'oscar-notepad', '--features', 'app',
        '--bins', '--release', '--target', 'x86_64-unknown-none', cwd=dross)
    run('cargo', 'build', '-p', 'fsd', '--release', '--target', 'x86_64-unknown-none', cwd=dross)
    for package in ['oscar-desktop-native', 'oscar-launcher']:
        run('cargo', 'build', '--manifest-path', desktop / 'Cargo.toml', '-p', package, '--features', 'native',
            '--bins', '--release', '--target', 'x86_64-unknown-none', cwd=dross)
    native = desktop / 'target/x86_64-unknown-none/release'
    musl = desktop / 'target/x86_64-unknown-linux-musl/release'
    unix = Path(os.environ['OSCAR_UNIX_MODULES'])
    modules = [(n, native / n) for n in ['oscar-windowd', 'oscar-session']]
    modules.append(('oscar-term', musl / 'oscar-term'))
    modules += [(n, native / n) for n in ['oscar-notepad', 'oscar-launcher']]
    modules.append(('fsd', dross / 'target/x86_64-unknown-none/release/fsd'))
    disk = destination / 'disk.img'
    with tempfile.TemporaryDirectory() as tree:
        (Path(tree) / 'home').mkdir()
        (Path(tree) / 'home/.keep').write_text('')
        run(sys.executable, dross / 'linux/mkroot.py', disk, 32, tree, stdout=subprocess.DEVNULL)
    modules += [(n, desktop / 'fonts' / n) for n in FONTS]
    run(sys.executable, dross / 'stage-image.py', '--out', destination, '--init-conf', here / 'qemu-apps-init.conf', '--rootfs', unix / 'rootfs.tar',
        '--features', 'unix', *[f'--module={name}={path}' for name, path in modules], cwd=dross, stdout=subprocess.DEVNULL)
    esp = destination / 'esp'
    shutil.rmtree(esp, ignore_errors=True)
    (esp / 'EFI/BOOT').mkdir(parents=True)
    shutil.copy2(destination / 'BOOTX64.EFI', esp / 'EFI/BOOT/BOOTX64.EFI')
    code, variables = firmware()
    shutil.copy2(variables, destination / 'vars.fd')
    log = destination / 'qemu.log'
    monitor = destination / 'monitor.sock'
    monitor.unlink(missing_ok=True)
    log.write_text('')
    # The terminal starts by itself. A second tab, then the launcher starts Notepad; write and save a file.
    keys = list('echo') + ['spc'] + list('hello') + ['ret']
    keys += ['ctrl-shift-t', 'pause', 'pause'] + list('uname') + ['spc', 'minus', 'a', 'ret']
    keys += ['meta_l-spc', 'pause', 'n', 'o', 'pause', 'ret', 'pause', 'pause', 'pause', 'pause']
    keys += list('notes') + ['ret'] + list('saved') + ['meta_l-s', 'pause'] + list('a') + ['ret', 'pause', 'pause', 'shot-saved']
    # Losing changes needs an answer, in an alert over the window: Enter there keeps them, and typing goes on where it was.
    keys += list('kept') + ['meta_l-n', 'pause', 'pause', 'shot-unsaved', 'ret', 'pause', 'pause'] + list('x') + ['meta_l-s', 'pause', 'pause', 'shot-kept']
    # Text copied in Notepad goes to the terminal's shell through the window server. The wheel over
    # the terminal then shows its history and comes back.
    keys += list('echo') + ['spc', 'p', 'a', 's', 't', 'e', 'd', 'meta_l-a', 'meta_l-c', 'pause']
    keys += ['alt-tab', 'pause', 'meta_l-v', 'pause', 'ret', 'pause', 'shot-pasted']
    keys += list('seq') + ['spc', '9', '9', 'ret', 'pause', 'shot-history']
    keys += ['wheel1', 'wheel1', 'wheel1', 'pause', 'shot-wheel-back', 'wheel-1', 'wheel-1', 'wheel-1', 'pause', 'shot-wheel']
    # Notepad, made as small as it goes by dragging its bottom edge. The Edit menu goes past that edge, and Select All, its
    # last line, works from out there: all of the text is copied, and pasted after itself.
    keys += ['alt-tab', 'pause', 'move-3000,-3000', f'move{NOTEPAD[0] + 280},{NOTEPAD[1] + 445}', 'button1', 'move0,-300', 'button0', 'pause', 'pause', 'shot-small-notepad']
    keys += ['move-3000,-3000', f'move{NOTEPAD[0] + 60},{NOTEPAD[1] + 36}', 'button1', 'button0', 'pause', 'pause', 'shot-small-menu']
    keys += ['move-3000,-3000', f'move{NOTEPAD[0] + 70},{NOTEPAD[1] + 190}', 'pause', 'button1', 'button0', 'pause', 'pause', 'move800,600', 'pause', 'shot-small-after']
    keys += ['meta_l-c', 'ctrl-end', 'meta_l-v', 'pause', 'meta_l-s', 'pause', 'pause', 'shot-doubled']
    global out
    out = destination
    threading.Thread(target=driver, args=(log, monitor, 'input ready', keys), daemon=True).start()
    with log.open('w') as stream:
        status = subprocess.run(
            ['timeout', os.getenv('TIMEOUT', '200'), 'qemu-system-x86_64', '-machine', 'q35,i8042=off', '-accel', ACCEL,
             '-cpu', 'IvyBridge,+x2apic', '-smp', os.getenv('SMP', '8'), '-m', '2G', '-device', 'intel-iommu,intremap=off',
             '-drive', f'if=pflash,format=raw,readonly=on,file={code}', '-drive', f'if=pflash,format=raw,file={destination}/vars.fd',
             '-drive', f'format=raw,file=fat:rw:{esp}', '-device', 'isa-debug-exit,iobase=0xf4,iosize=4',
             '-device', 'qemu-xhci,id=xhci', '-device', 'usb-kbd,bus=xhci.0,usb_version=1', '-device', 'usb-mouse,bus=xhci.0',
             '-drive', f'if=none,id=stick,format=raw,file={disk}', '-device', 'usb-storage,bus=xhci.0,drive=stick',
             '-monitor', f'unix:{monitor},server,nowait', '-serial', 'stdio', '-display', 'none', '-no-reboot', '-net', 'none'],
            stdout=stream, stderr=subprocess.STDOUT).returncode
    # What Notepad saved, from outside.
    debugfs = '/opt/homebrew/opt/e2fsprogs/sbin/debugfs' if Path('/opt/homebrew/opt/e2fsprogs/sbin/debugfs').exists() else 'debugfs'
    saved = subprocess.run([debugfs, '-R', 'cat /home/a', str(disk)], capture_output=True).stdout
    listing = subprocess.run([debugfs, '-R', 'ls -l /home', str(disk)], capture_output=True, text=True).stdout
    print('saved', repr(saved))
    print(listing)
    for name in ['windows', 'saved', 'unsaved', 'kept', 'typed', 'pasted', 'history', 'wheel-back', 'wheel', 'small-notepad', 'small-menu', 'small-after', 'doubled']:
        if (destination / f'{name}.ppm').exists():
            to_png(destination / f'{name}.ppm', destination / f'{name}.png')
    text = log.read_text(errors='replace')
    for line in text.splitlines():
        if 'launcher:' in line or 'oscar-term:' in line or 'oscar-notepad:' in line or 'panic' in line or 'all checks' in line or 'FAILED' in line:
            print(line[:170])
    print('status', status)
    if b'saved' not in saved or saved.count(b'keptx') != 2:
        raise SystemExit(f'Notepad saved {saved!r}; see {log}')
    check_past_edge('small-notepad', 'small-menu', 'small-after', (NOTEPAD[0] + 60, NOTEPAD[1] + 160, NOTEPAD[0] + 120, NOTEPAD[1] + 200))


def power(lock=False):
    """The power key's dialog (oscar_launcher::PowerDialog in a system window), with powerd: the key opens it, a second
    press keeps it, arrows move, Escape cancels and nothing ends; the key again and Enter shuts down through powerd.
    `lock`: the session as a phone's (`%power-key=lock`): a short press locks the screen black, a key shows how to
    unlock and Enter unlocks; holding the key opens the dialog, and Enter shuts down."""
    destination = desktop / ('target/ui-power-lock' if lock else 'target/ui-power')
    destination.mkdir(parents=True, exist_ok=True)
    run('cargo', 'build', '-p', 'powerd', '--release', '--target', 'x86_64-unknown-none', cwd=dross)
    run('cargo', 'build', '-p', 'usbd', '--release', '--target', 'x86_64-unknown-none', cwd=dross)
    for package in ['oscar-desktop-native', 'oscar-launcher']:
        run('cargo', 'build', '--manifest-path', desktop / 'Cargo.toml', '-p', package, '--features', 'native',
            '--bins', '--release', '--target', 'x86_64-unknown-none', cwd=dross)
    native = desktop / 'target/x86_64-unknown-none/release'
    modules = [(n, native / n) for n in ['oscar-windowd', 'oscar-session', 'oscar-launcher']]
    modules += [(n, dross / 'target/x86_64-unknown-none/release' / n) for n in ['powerd', 'usbd']]
    modules += [(n, desktop / 'fonts' / n) for n in ['NotoSans-Regular.ttf', 'NotoSansMono-Regular.ttf']]
    rootfs = destination / 'empty.tar'
    with tarfile.open(rootfs, 'w', format=tarfile.USTAR_FORMAT):
        pass
    conf = (here / 'qemu-power-init.conf').read_text()
    if lock:
        conf = conf.replace(' %app=none ', ' %app=none %power-key=lock ')
    (destination / 'init.conf').write_text(conf)
    run(sys.executable, dross / 'stage-image.py', '--out', destination, '--init-conf', destination / 'init.conf', '--rootfs', rootfs,
        '--features', '', '--native-only', *[f'--module={name}={path}' for name, path in modules], cwd=dross, stdout=subprocess.DEVNULL)
    if lock:
        # HMP's sendkey holds a key for its last argument's milliseconds.
        keys = ['pause', 'shot-desktop', 'power', 'pause', 'shot-locked', 'a', 'pause', 'shot-lock-face', 'ret', 'pause',
                'shot-unlocked', 'power 1500', 'pause', 'pause', 'shot-held', 'ret']
        names = ['desktop', 'locked', 'lock-face', 'unlocked', 'held']
    else:
        keys = ['pause', 'shot-desktop', 'power', 'pause', 'pause', 'shot-dialog', 'power', 'pause', 'shot-second-press',
                'right', 'pause', 'shot-restart-focused', 'esc', 'pause', 'pause', 'pause', 'pause', 'pause', 'shot-cancelled',
                'power', 'pause', 'pause', 'shot-dialog-again', 'ret']
        names = ['desktop', 'dialog', 'second-press', 'restart-focused', 'cancelled', 'dialog-again']
    log, status = boot_and_type(destination, None, keys, ready='input ready')
    for name in names:
        if (destination / f'{name}.ppm').exists():
            to_png(destination / f'{name}.ppm', destination / f'{name}.png')
    text = log.read_text(errors='replace')
    for line in text.splitlines():
        if 'launcher:' in line or 'powerd:' in line or 'panic' in line or 'power:' in line:
            print(line[:170])
    print('status', status)
    wanted = ['launcher: power dialog shown', 'launcher: power dialog kept open', 'launcher: power dialog: Cancel', 'powerd: the power dialog is cancelled',
              'launcher: power dialog: ShutDown', 'powerd: PowerOff requested']
    if lock:
        wanted = ['launcher: power dialog shown', 'launcher: power dialog: ShutDown', 'powerd: PowerOff requested']
    at, missing = 0, []
    for marker in wanted:
        found = text.find(marker, at)
        if found < 0:
            missing.append(marker)
        else:
            at = found
    if not lock and text.count('launcher: power dialog shown') != 2:
        missing.append('the dialog shown twice: once, kept for the second press, then again after Cancel')
    if lock:
        def lit(name):
            data = (destination / f'{name}.ppm').read_bytes()
            pixels = data.split(b'\n', 3)[3]
            return sum(1 for i in range(0, len(pixels), 3) if pixels[i:i + 3] != b'\0\0\0')
        counts = {name: lit(name) for name in names}
        print('lit pixels', counts)
        if counts['locked'] or not counts['lock-face'] or counts['unlocked'] < counts['desktop'] // 2 or text.count('launcher: power dialog shown') != 1:
            missing.append(f'black when locked, its words after a key, the desktop after Enter, and one dialog on the hold: {counts}')
    if missing or 'panic' in text:
        raise SystemExit(f'power dialog failed: QEMU status {status}, missing {missing}; see {log} and {destination}')
    print('power: ok')


def boot_and_type(destination, disk, keys, ready='input ready'):
    """Runs the staged image with this disk, types the keys once the log says `ready`, and returns the log and QEMU's status."""
    esp = destination / 'esp'
    shutil.rmtree(esp, ignore_errors=True)
    (esp / 'EFI/BOOT').mkdir(parents=True)
    shutil.copy2(destination / 'BOOTX64.EFI', esp / 'EFI/BOOT/BOOTX64.EFI')
    code, variables = firmware()
    shutil.copy2(variables, destination / 'vars.fd')
    log = destination / 'qemu.log'
    monitor = destination / 'monitor.sock'
    monitor.unlink(missing_ok=True)
    log.write_text('')
    global out
    out = destination
    threading.Thread(target=driver, args=(log, monitor, ready, keys), daemon=True).start()
    with log.open('w') as stream:
        status = subprocess.run(
            ['timeout', os.getenv('TIMEOUT', '260'), 'qemu-system-x86_64', '-machine', 'q35,i8042=off', '-accel', ACCEL,
             '-cpu', 'IvyBridge,+x2apic', '-smp', os.getenv('SMP', '8'), '-m', '2G', '-device', 'intel-iommu,intremap=off',
             '-drive', f'if=pflash,format=raw,readonly=on,file={code}', '-drive', f'if=pflash,format=raw,file={destination}/vars.fd',
             '-drive', f'format=raw,file=fat:rw:{esp}', '-device', 'isa-debug-exit,iobase=0xf4,iosize=4',
             '-device', 'qemu-xhci,id=xhci', '-device', 'usb-kbd,bus=xhci.0,usb_version=1', '-device', 'usb-mouse,bus=xhci.0',
             *(['-drive', f'if=none,id=stick,format=raw,file={disk}', '-device', 'usb-storage,bus=xhci.0,drive=stick'] if disk else []),
             '-monitor', f'unix:{monitor},server,nowait', '-serial', 'stdio', '-display', 'none', '-no-reboot', '-net', 'none'],
            stdout=stream, stderr=subprocess.STDOUT).returncode
    return log, status


def trash():
    """Trash under the CPU window server, on its own: its commands, a file it was given, its controls from the keyboard
    and the mouse, and its history. Typing exit ends it, which only the shell can do, and that ends the check."""
    destination = desktop / 'target/ui-trash'
    destination.mkdir(parents=True, exist_ok=True)
    notes = destination / 'notes.txt'
    notes.write_text('hello from a file\n')
    image(here / 'qemu-trash-init.conf', destination, extra=[('notes.txt', notes)])
    keys = ['pause', 'shot-prompt'] + typed_keys('cat notes.txt\nls\n') + ['pause', 'shot-commands']
    # From the keyboard: to the controls, to Files, and back to the terminal by using it.
    keys += ['ctrl-tab', 'pause', 'shot-controls', 'tab', 'ret', 'pause', 'shot-files']
    # On to Clear, and the same again.
    keys += ['ctrl-tab'] + ['tab'] * 3 + ['ret', 'pause', 'shot-cleared']
    # With the mouse: the Help tile, from the screen's corner, then the history in half pages.
    keys += ['move-2000,-2000', 'pause', f'move{HELP_TILE[0]},{HELP_TILE[1]}', 'pause', 'button1', 'button0', 'pause', 'shot-help']
    keys += typed_keys('help\n') * 8 + ['pause', 'shot-end', 'pgup', 'pause', 'shot-older', 'pgdn', 'pause', 'shot-newer']
    keys += typed_keys('exit\n')
    # The check starts after the self-test, so the keyboard is ready long before the window.
    log, status = boot_and_type(destination, None, keys, ready='display: taken')
    shots = {}
    for name in ['windows', 'prompt', 'commands', 'controls', 'files', 'cleared', 'help', 'end', 'older', 'newer', 'typed']:
        if (destination / f'{name}.ppm').exists():
            to_png(destination / f'{name}.ppm', destination / f'{name}.png')
            shots[name] = (destination / f'{name}.ppm').read_bytes()
    text = log.read_text(errors='replace')
    for line in text.splitlines():
        if 'trash' in line or 'panic' in line or 'all checks' in line or 'FAILED' in line:
            print(line[:170])
    print('status', status)
    if status != 33 or 'init: all checks passed' not in text or 'panic' in text:
        raise SystemExit(f'trash failed: QEMU status {status}; see {log}')
    different = [('prompt', 'commands'), ('commands', 'controls'), ('controls', 'files'), ('files', 'cleared'), ('cleared', 'help'), ('end', 'older')]
    wrong = [pair for pair in different if shots[pair[0]] == shots[pair[1]]]
    if wrong or shots['end'] != shots['newer']:
        raise SystemExit(f'trash failed: nothing changed between {wrong}, or the history did not come back; see {destination}')
    print('trash: ok')


def controls():
    """The window with every control in a language that reads each way, used from the keyboard: each kind of control, its
    menus past the edge of the window, alerts, a form and the file window, each page, and the menu that ends it."""
    native = desktop / 'target/x86_64-unknown-none/release'
    for locale, forward in [('en', 'right'), ('ar-XB', 'left')]:
        destination = desktop / f'target/ui-controls/{locale}'
        destination.mkdir(parents=True, exist_ok=True)
        conf = destination / 'init.conf'
        conf.write_text((here / 'qemu-controls-init.conf').read_text().replace('LOCALE', locale))
        image(conf, destination, extra=[('oscar-controls', native / 'oscar-controls')])
        keys = ['pause', 'shot-choices'] + typed_keys('hi') + ['tab'] + typed_keys('x') + ['tab', 'up']
        # A select's list, with the first line. Then the slider, as the window reads, the checkboxes and the radio buttons.
        keys += ['tab', 'down', 'pause', 'shot-select', 'down', 'ret', 'pause', 'tab', forward, forward, 'tab', 'spc', 'tab', 'spc', 'tab', 'down', 'pause', 'shot-marked']
        # An alert, and a question that Enter says no to, on its buttons. A form takes what's typed in it.
        keys += ['tab', 'ret', 'pause', 'pause', 'shot-alert', 'ret', 'pause', 'tab', 'ret', 'pause', 'pause', 'shot-question', 'ret', 'pause']
        keys += ['tab', 'ret', 'pause', 'pause'] + typed_keys('fd') + ['pause', 'shot-form', 'ret', 'pause']
        # Menus, a line with a mark in one, and another menu to the side of it.
        keys += ['alt-v', 'pause', 'shot-menu', 'w', 'pause', 'alt-v', 'z', 'pause', 'pause', 'shot-submenu', 'l', 'pause']
        keys += ['alt-f', 'o', 'pause', 'pause', 'shot-files'] + typed_keys('report.txt\n') + ['pause', 'pause']
        # The other pages, with something done on each.
        keys += ['ctrl-pgdn', 'pause', 'shot-text'] + typed_keys('n') + ['ctrl-pgdn', 'pause', 'shot-lists', 'down', 'pause']
        keys += ['ctrl-pgdn', 'pause', 'shot-paper'] + typed_keys('q') + ['pause', 'ctrl-pgdn', 'pause', 'shot-pictures', 'alt-f', 'q']
        log, status = boot_and_type(destination, None, keys, ready='controls: open')
        shots = {}
        names = ['windows', 'choices', 'select', 'marked', 'alert', 'question', 'form', 'menu', 'submenu', 'files', 'text', 'lists', 'paper', 'pictures']
        for name in names:
            if (destination / f'{name}.ppm').exists():
                to_png(destination / f'{name}.ppm', destination / f'{name}.png')
                shots[name] = (destination / f'{name}.ppm').read_bytes()
        text = log.read_text(errors='replace')
        for line in text.splitlines():
            if 'controls:' in line or 'panic' in line or 'all checks' in line or 'FAILED' in line:
                print(line[:170])
        print('status', status)
        if status != 33 or 'init: all checks passed' not in text or 'controls: closed' not in text or 'panic' in text:
            raise SystemExit(f'controls failed in {locale}: QEMU status {status}; see {log}')
        # In a pseudo-locale, what it said reads backwards and these only hold the values.
        wanted = ['File name: hi', 'Copies: 2', 'Size: Small', 'Volume: 32', 'Read only: on', 'Size: Large', "Can't Save", 'report.txt', 'fd', 'Command 10', 'Command 14', 'Opened report.txt', 'Used Text', 'Used Pictures']
        missing = missing_any(text, wanted) if locale == 'en' else [value for value in ['hi', '32', 'fd', 'report.txt'] if value not in text]
        if missing:
            raise SystemExit(f'controls in {locale} never said {missing}; see {log}')
        same = [pair for pair in zip(names[1:], names[2:]) if shots.get(pair[0]) == shots.get(pair[1])]
        if same or len(shots) != len(names):
            raise SystemExit(f'controls in {locale}: nothing changed between {same}, or a picture is missing; see {destination}')
    print('controls: ok')


def disk_desktop():
    """A desktop with nothing but the core in the boot image. init reads the rest from the root: the session, the window server,
    the launcher, fonts and the word list. The launcher's list comes from the disk too, and has a program it wasn't built with."""
    destination = desktop / 'target/ui-disk'
    destination.mkdir(parents=True, exist_ok=True)
    run('cargo', 'build', '--manifest-path', desktop / 'Cargo.toml', '-p', 'oscar-scrawl', '--features', 'app',
        '--bins', '--release', '--target', 'x86_64-unknown-none', cwd=dross)
    run('cargo', 'build', '--manifest-path', desktop / 'Cargo.toml', '-p', 'oscar-notepad', '--features', 'app',
        '--bins', '--release', '--target', 'x86_64-unknown-none', cwd=dross)
    run('cargo', 'build', '-p', 'fsd', '--release', '--target', 'x86_64-unknown-none', cwd=dross)
    for package in ['oscar-desktop-native', 'oscar-launcher']:
        run('cargo', 'build', '--manifest-path', desktop / 'Cargo.toml', '-p', package, '--features', 'native',
            '--bins', '--release', '--target', 'x86_64-unknown-none', cwd=dross)
    native = desktop / 'target/x86_64-unknown-none/release'
    version = re.search(r'pub const VERSION: u16 = (\d+);', (desktop / 'core/src/protocol.rs').read_text())[1]
    fonts = ['NotoSans-Regular.ttf', 'NotoSansMono-Regular.ttf', 'texgyretermes-regular.otf']
    grants = ' '.join(f'@/oscar/fonts/{n}=file/{n}' for n in fonts)
    bin = f'/oscar/bin/{version}'
    conf = (f"""native {bin}/oscar-session @{bin}/oscar-windowd=module/oscar-windowd @display=display @seat=input @launch=launcher
 %app=none %width=$display-width %height=$display-height %stride=$display-stride %format=$display-format %offset=0
native {bin}/oscar-launcher @launch=windowd @services=services {grants} @/oscar/data/en-words.txt=file/en-words.txt %start=scrawl
""").replace('\n %app', ' %app')
    apps = 'scrawl oscar-scrawl native 800x600 files Scrawl\nzebra oscar-notepad native 560x420 files Zebra Notes\n'
    sysroot = Path(subprocess.check_output(['rustc', '--print', 'sysroot'], text=True).strip())
    objcopy = next(sysroot.glob('lib/rustlib/*/bin/llvm-objcopy'))
    disk = destination / 'disk.img'
    with tempfile.TemporaryDirectory() as tree:
        root = Path(tree)
        for folder in ['home', f'oscar/bin/{version}', 'oscar/fonts', 'oscar/data']:
            (root / folder).mkdir(parents=True)
        for name in ['oscar-session', 'oscar-windowd', 'oscar-launcher', 'oscar-scrawl', 'oscar-notepad']:
            run(objcopy, '--strip-all', native / name, root / f'oscar/bin/{version}' / name)
        for name in fonts:
            shutil.copy2(desktop / 'fonts' / name, root / 'oscar/fonts' / name)
        shutil.copy2(desktop / 'scrawl/data/en-words.txt', root / 'oscar/data/en-words.txt')
        (root / 'oscar/desktop.conf').write_text(conf)
        (root / 'oscar/apps.conf').write_text(apps)
        run(sys.executable, dross / 'linux/mkroot.py', disk, 96, tree, stdout=subprocess.DEVNULL)
    rootfs = destination / 'empty.tar'
    with tarfile.open(rootfs, 'w', format=tarfile.USTAR_FORMAT):
        pass
    run(sys.executable, dross / 'stage-image.py', '--out', destination, '--init-conf', here / 'qemu-disk-init.conf', '--rootfs', rootfs,
        '--features', 'unix', f'--module=fsd={dross}/target/x86_64-unknown-none/release/fsd', cwd=dross, stdout=subprocess.DEVNULL)
    # The word list is whole pages on the disk, and the spelling window's first suggestion needs it read right.
    keys = ['pause', 't', 'e', 'h', 'pause', 'alt-t', 'pause', 's', 'pause', 'pause', 'shot-spelling', 'ret', 'pause', 'pause', 'esc', 'pause', 'pause']
    keys += ['meta_l-s', 'pause', 'pause'] + list('letter') + ['ret', 'pause', 'pause', 'shot-saved']
    # A program only the list on the disk knows.
    keys += ['meta_l-spc', 'pause', 'pause', 'z', 'e', 'pause', 'shot-launcher', 'ret', 'pause', 'pause', 'pause', 'shot-zebra']
    log, status = boot_and_type(destination, disk, keys, ready='started oscar-scrawl')
    debugfs = '/opt/homebrew/opt/e2fsprogs/sbin/debugfs' if Path('/opt/homebrew/opt/e2fsprogs/sbin/debugfs').exists() else 'debugfs'
    saved = subprocess.run([debugfs, '-R', 'cat /home/letter.md', str(disk)], capture_output=True).stdout
    print('saved', repr(saved))
    for name in ['windows', 'spelling', 'saved', 'launcher', 'zebra', 'typed']:
        if (destination / f'{name}.ppm').exists():
            to_png(destination / f'{name}.ppm', destination / f'{name}.png')
    text = log.read_text(errors='replace')
    for line in text.splitlines():
        if 'launcher:' in line or 'init.conf' in line or 'panic' in line or 'FAILED' in line or 'no file' in line:
            print(line[:170])
    print('status', status)
    for wanted in ['root is on disk', 'launcher: 2 programs', 'launcher: started oscar-scrawl from disk', 'launcher: started oscar-notepad from disk']:
        if wanted not in text:
            raise SystemExit(f'disk desktop: no {wanted!r}; see {log}')
    if b'the' not in saved:
        raise SystemExit(f'disk desktop saved {saved!r}; see {log}')
    print('disk desktop: ok')


def scrawl():
    """Scrawl under the CPU window server: types a letter, formats it, uses the menus and saves it, with one line of a menu
    past the bottom of the window."""
    destination = desktop / 'target/ui-scrawl'
    destination.mkdir(parents=True, exist_ok=True)
    run('cargo', 'build', '--manifest-path', desktop / 'Cargo.toml', '-p', 'oscar-scrawl', '--features', 'app',
        '--bins', '--release', '--target', 'x86_64-unknown-none', cwd=dross)
    run('cargo', 'build', '-p', 'fsd', '--release', '--target', 'x86_64-unknown-none', cwd=dross)
    for package in ['oscar-desktop-native', 'oscar-launcher']:
        run('cargo', 'build', '--manifest-path', desktop / 'Cargo.toml', '-p', package, '--features', 'native',
            '--bins', '--release', '--target', 'x86_64-unknown-none', cwd=dross)
    native = desktop / 'target/x86_64-unknown-none/release'
    modules = [(n, native / n) for n in ['oscar-windowd', 'oscar-session', 'oscar-scrawl', 'oscar-launcher']]
    modules.append(('fsd', dross / 'target/x86_64-unknown-none/release/fsd'))
    modules.append(('en-words.txt', desktop / 'scrawl/data/en-words.txt'))
    disk = destination / 'disk.img'
    with tempfile.TemporaryDirectory() as tree:
        (Path(tree) / 'home').mkdir()
        (Path(tree) / 'home/.keep').write_text('')
        run(sys.executable, dross / 'linux/mkroot.py', disk, 32, tree, stdout=subprocess.DEVNULL)
    fonts = ['NotoSans-Regular.ttf', 'NotoSansMono-Regular.ttf']
    for family in ['texgyretermes', 'texgyreheros']:
        fonts += [f'{family}-{face}.otf' for face in ['regular', 'bold', 'italic', 'bolditalic']]
    fonts += [f'IBMPlexMono-{face}.ttf' for face in ['Regular', 'Bold', 'Italic', 'BoldItalic']]
    modules += [(n, desktop / 'fonts' / n) for n in fonts]
    rootfs = destination / 'empty.tar'
    with tarfile.open(rootfs, 'w', format=tarfile.USTAR_FORMAT):
        pass
    conf = destination / 'init.conf'
    grants = ' '.join(f'@module/{n}=file/{n}' for n in fonts + ['en-words.txt'])
    conf.write_text((here / 'qemu-scrawl-init.conf').read_text().replace('FILES', grants))
    run(sys.executable, dross / 'stage-image.py', '--out', destination, '--init-conf', conf, '--rootfs', rootfs,
        '--features', '', *[f'--module={name}={path}' for name, path in modules], cwd=dross, stdout=subprocess.DEVNULL)
    typed = lambda text: [{' ': 'spc', '.': 'dot', ',': 'comma'}.get(c, c) for c in text]
    keys = ['pause'] + typed('i recieve') + ['spc', 'meta_l-b'] + typed('bold') + ['meta_l-b'] + typed(' words.') + ['ret', 'pause']
    keys += typed('second line') + ['pause', 'shot-typed-page']
    # A menu by its access letter, then an item the same way: Format, Italic, on the whole document.
    keys += ['meta_l-a', 'alt-o', 'pause', 'shot-menu', 'i', 'pause', 'ctrl-end']
    keys += ['meta_l-m', 'pause', 'pause', 'shot-markdown', 'meta_l-m', 'pause']
    # The next misspelling, by keyboard, with its first suggestion.
    keys += ['ctrl-home', 'meta_l-semicolon', 'pause', 'shot-spelling', 'ret', 'pause']
    # The mouse's other button on the page.
    keys += ['move60,20', 'button2', 'button0', 'pause', 'shot-context', 'esc', 'pause']
    # The Tools menu's windows. The spelling window takes its first suggestion for the word typed here.
    keys += ['ctrl-end', 'ret'] + typed('teh') + ['pause', 'alt-t', 'pause', 'shot-tools', 'w', 'pause', 'pause', 'shot-word-count', 'esc', 'pause']
    keys += ['alt-t', 'pause', 's', 'pause', 'pause', 'shot-spelling-window', 'ret', 'pause', 'pause', 'esc', 'pause', 'pause']
    # A context menu low on the page goes past the window's bottom edge, and Paste, out there, doubles the text.
    keys += ['meta_l-a', 'meta_l-c', 'ctrl-end', 'move-3000,-3000', 'move400,630', 'pause', 'shot-before-past', 'button2', 'button0', 'pause', 'shot-past']
    keys += ['move0,62', 'pause', 'button1', 'button0', 'pause', 'pause', 'move-3000,-3000', 'move700,420', 'pause', 'shot-after-past']
    keys += ['meta_l-s', 'pause', 'pause', 'shot-save-as'] + list('letter') + ['ret', 'pause', 'pause', 'shot-saved']
    # The saved file is in the list, on top of the page, and opens by name.
    keys += ['meta_l-o', 'pause', 'pause', 'shot-open'] + list('letter') + ['dot', 'm', 'd', 'ret', 'pause', 'pause', 'shot-reopened']
    # Saving over another file asks, in an alert over the file window. Enter there cancels, and going to Replace replaces.
    keys += typed('zz') + ['meta_l-shift-s', 'pause', 'pause'] + list('other') + ['ret', 'pause', 'pause', 'shot-saved-other']
    keys += typed('y') + ['meta_l-shift-s', 'pause', 'pause'] + list('letter') + ['ret', 'pause', 'pause', 'shot-replace']
    keys += ['ret', 'pause', 'pause', 'shot-not-replaced', 'ret', 'pause', 'pause', 'tab', 'ret', 'pause', 'pause', 'shot-replaced']
    # While an alert asks about unsaved changes, a press on the page only brings it forward and typing goes to it. After it, the caret's where it was.
    keys += typed('q') + ['meta_l-n', 'pause', 'pause', 'shot-unsaved', 'button1', 'button0', 'pause', 'shot-press-refused', 'w', 'pause', 'esc', 'pause', 'pause', 'shot-kept']
    keys += typed('e') + ['meta_l-s', 'pause', 'pause']
    # Word count stays above the page when the page is pressed, and the page takes typing.
    keys += ['alt-t', 'pause', 'w', 'pause', 'pause', 'button1', 'button0', 'pause', 'shot-count-above'] + typed('r') + ['pause', 'shot-count-follows', 'alt-tab', 'pause', 'esc', 'pause']
    keys += ['meta_l-s', 'pause', 'pause', 'shot-end']
    log, status = boot_and_type(destination, disk, keys)
    debugfs = '/opt/homebrew/opt/e2fsprogs/sbin/debugfs' if Path('/opt/homebrew/opt/e2fsprogs/sbin/debugfs').exists() else 'debugfs'
    saved = subprocess.run([debugfs, '-R', 'cat /home/letter.md', str(disk)], capture_output=True).stdout
    other = subprocess.run([debugfs, '-R', 'cat /home/other.md', str(disk)], capture_output=True).stdout
    print('saved', repr(saved))
    print('other', repr(other))
    for name in ['windows', 'typed-page', 'menu', 'markdown', 'spelling', 'context', 'tools', 'word-count', 'spelling-window', 'before-past', 'past', 'after-past', 'save-as', 'saved', 'open', 'reopened', 'saved-other', 'replace', 'not-replaced', 'replaced', 'unsaved', 'press-refused', 'kept', 'count-above', 'count-follows', 'end', 'typed']:
        if (destination / f'{name}.ppm').exists():
            to_png(destination / f'{name}.ppm', destination / f'{name}.png')
    text = log.read_text(errors='replace')
    for line in text.splitlines():
        if 'launcher:' in line or 'oscar-scrawl' in line or 'panic' in line or 'FAILED' in line:
            print(line[:170])
    print('status', status)
    if b'receive' not in saved or b'*' not in saved or b'the' not in saved or saved.count(b'second line') != 2:
        raise SystemExit(f'Scrawl saved {saved!r}; see {log}')
    # The window's frame ends at 42 + 24 + 600 + 3.
    check_past_edge('before-past', 'past', 'after-past', (410, 672, 460, 700))
    # Typing went on where it was through each question: the press and the letter at the alert went nowhere. The press with
    # only word count open reached the page, whose last line it put the caret on.
    if b'zzyqe' not in saved or b'ther' not in saved or b'zz' not in other or b'zzy' in other:
        raise SystemExit(f'Scrawl saved {saved!r} and {other!r}; see {log}')


class NetworkedMachine:
    """A staged image running in QEMU with an e1000 on its user network, and what a test does to it."""

    def __init__(self, destination, devices=('-netdev', 'user,id=net0', '-device', 'e1000,netdev=net0'), memory='2G'):
        self.destination = destination
        esp = destination / 'esp'
        shutil.rmtree(esp, ignore_errors=True)
        (esp / 'EFI/BOOT').mkdir(parents=True)
        shutil.copy2(destination / 'BOOTX64.EFI', esp / 'EFI/BOOT/BOOTX64.EFI')
        code, variables = firmware()
        shutil.copy2(variables, destination / 'vars.fd')
        self.log = destination / 'qemu.log'
        self.monitor = destination / 'monitor.sock'
        self.monitor.unlink(missing_ok=True)
        self.end = time.monotonic() + int(os.getenv('TIMEOUT', '400'))
        with self.log.open('w') as stream:
            self.qemu = subprocess.Popen(
                ['qemu-system-x86_64', '-machine', 'q35,i8042=off', '-accel', ACCEL,
                 '-cpu', 'IvyBridge,+x2apic', '-smp', os.getenv('SMP', '4'), '-m', memory, '-device', 'intel-iommu,intremap=off',
                 '-drive', f'if=pflash,format=raw,readonly=on,file={code}', '-drive', f'if=pflash,format=raw,file={destination}/vars.fd',
                 '-drive', f'format=raw,file=fat:rw:{esp}', '-device', 'isa-debug-exit,iobase=0xf4,iosize=4',
                 '-device', 'qemu-xhci,id=xhci', '-device', 'usb-kbd,bus=xhci.0,usb_version=1', '-device', 'usb-mouse,bus=xhci.0',
                 *devices,
                 '-monitor', f'unix:{self.monitor},server,nowait', '-serial', 'stdio', '-display', 'none', '-no-reboot'],
                stdout=stream, stderr=subprocess.STDOUT)

    def until(self, what, ready):
        while not ready():
            if self.qemu.poll() is not None:
                raise SystemExit(f'failed: QEMU ended with {self.qemu.returncode} waiting for {what}; see {self.log}')
            if time.monotonic() > self.end:
                self.qemu.kill()
                raise SystemExit(f'failed: timed out waiting for {what}; see {self.log}')
            time.sleep(0.2)

    def press(self, connection, *keys):
        for key in keys:
            connection.sendall(f'sendkey {key}\n'.encode())
            time.sleep(0.5)

    def shot(self, connection, name):
        connection.sendall(f'screendump {self.destination}/{name}.ppm\n'.encode())
        time.sleep(1.5)
        to_png(self.destination / f'{name}.ppm', self.destination / f'{name}.png')


def certificates(destination, name):
    """An authority, a certificate from it for `name`, and another authority: (authority, certificate, key, other)."""
    def authority(stem):
        run('openssl', 'req', '-x509', '-newkey', 'ec', '-pkeyopt', 'ec_paramgen_curve:prime256v1', '-nodes', '-days', '30',
            '-subj', f'/CN={stem}', '-keyout', destination / f'{stem}.key', '-out', destination / f'{stem}.pem',
            stderr=subprocess.DEVNULL)
        return destination / f'{stem}.pem'
    trusted, other = authority('test-authority'), authority('other-authority')
    key, request, certificate = destination / 'server.key', destination / 'server.csr', destination / 'server.pem'
    run('openssl', 'req', '-newkey', 'ec', '-pkeyopt', 'ec_paramgen_curve:prime256v1', '-nodes', '-subj', f'/CN={name}',
        '-keyout', key, '-out', request, stderr=subprocess.DEVNULL)
    extensions = destination / 'server.ext'
    extensions.write_text(f'subjectAltName=DNS:{name}\n')
    run('openssl', 'x509', '-req', '-in', request, '-CA', trusted, '-CAkey', destination / 'test-authority.key',
        '-CAcreateserial', '-days', '30', '-extfile', extensions, '-out', certificate, stderr=subprocess.DEVNULL)
    return trusted, certificate, key, other


def webb3(tls=None, switch=False):
    """Native webb3 under the CPU window server, against a fake server on this machine that it finds by name, through
    the e1000 and Netstack3. It has its network and key by grant. Lists its tasks, opens one with its pictures and
    sends it a message, which the task answers as it writes it, and then asks something. With `tls` 'good' it does so
    over TLS; with 'other', the server's certificate is from an authority it doesn't trust, so nothing may be sent. With
    `switch`, a key typed into Settings > Servers takes the window to a second server instead."""
    sys.path.insert(0, str(here))
    import fake_webb3
    destination = desktop / 'target/ui-webb3'
    destination.mkdir(parents=True, exist_ok=True)
    run('cargo', 'build', '--manifest-path', desktop / 'Cargo.toml', '-p', 'oscar-webb3', '--no-default-features', '--features', 'app',
        '--bin', 'oscar-webb3', '--release', '--target', 'x86_64-unknown-none', cwd=dross)
    for package in ['oscar-desktop-native', 'oscar-launcher']:
        run('cargo', 'build', '--manifest-path', desktop / 'Cargo.toml', '-p', package, '--features', 'native',
            '--bins', '--release', '--target', 'x86_64-unknown-none', cwd=dross)
    native = desktop / 'target/x86_64-unknown-none/release'
    unix = Path(os.environ['OSCAR_UNIX_MODULES'])
    modules = [(n, native / n) for n in ['oscar-windowd', 'oscar-session', 'oscar-launcher', 'oscar-webb3']]
    modules += [(n, unix / n) for n in ['unix-nic', 'unix-netd']]
    modules += [(n, desktop / 'fonts' / n) for n in ['NotoSans-Regular.ttf', 'NotoSansMono-Regular.ttf']]
    seed = destination / 'entropy.seed'
    seed.write_bytes(os.urandom(32))
    modules.append(('entropy.seed', seed))
    device_key = destination / 'webb3-key'
    device_key.write_text(fake_webb3.KEY)
    modules.append(('webb3-key', device_key))
    grant = ''
    served = {}
    if tls:
        trusted, certificate, private, other = certificates(destination, fake_webb3.NAME)
        modules.append(('webb3-ca', trusted if tls == 'good' else other))
        # With TLS, the task opens by its number; without, from the keyboard.
        grant = '@module/webb3-ca=grant/oscar-webb3/ca %epoch=$boot-epoch' + ('' if switch else ' %open=1')
        served = {'certificate': certificate, 'key': private}
    rootfs = destination / 'empty.tar'
    with tarfile.open(rootfs, 'w', format=tarfile.USTAR_FORMAT):
        pass
    server = fake_webb3.Server(**served)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    conf = destination / 'init.conf'
    conf.write_text((here / 'qemu-webb3-init.conf').read_text().replace('TLS', grant)
                    .replace('DNSPORT', str(server.dns.port)).replace('PORT', str(server.port)))
    run(sys.executable, dross / 'stage-image.py', '--out', destination, '--init-conf', conf, '--rootfs', rootfs,
        '--features', 'unix', *[f'--module={name}={path}' for name, path in modules], cwd=dross, stdout=subprocess.DEVNULL)
    machine = NetworkedMachine(destination)
    until, shot, press = machine.until, machine.shot, machine.press
    log, monitor = machine.log, machine.monitor

    if tls == 'other':
        until('a refused handshake', lambda: server.refused >= 2)
        with socket.socket(socket.AF_UNIX) as connection:
            connection.connect(str(monitor))
            shot(connection, 'refused')
            connection.sendall(b'quit\n')
        machine.qemu.wait(timeout=30)
        if server.requests:
            raise SystemExit(f'webb3 failed: sent {server.requests} to a server it should not trust; see {log}')
        print('webb3: refused an untrusted server, and sent it nothing')
        return

    until('the lists', lambda: all(server.seen('GET', path) for path in
                                   ['/api/sessions?', '/api/inbox', '/api/permissions', '/api/machines', '/api/events?list=1']))
    until('the keyboard', lambda: 'input ready' in log.read_text(errors='replace'))
    time.sleep(3)
    with socket.socket(socket.AF_UNIX) as connection:
        connection.connect(str(monitor))
        shot(connection, 'lists')
        if switch:
            other = fake_webb3.Server(**served)
            threading.Thread(target=other.serve_forever, daemon=True).start()
            typed = {':': 'shift-semicolon', '/': 'slash', '.': 'dot', '-': 'minus'}
            # Past the sidebar's bar, the search field and its sections to Settings, whose one row Up chooses, and which opens on
            # Machines. Past the list's bar to the list, and up one row to Servers. Then to the address, the key and the button.
            press(connection, 'tab', 'tab', 'tab', 'tab', 'up')
            time.sleep(1)
            press(connection, 'tab', 'tab', 'up')
            time.sleep(1)
            shot(connection, 'servers')
            press(connection, 'tab')
            press(connection, *[typed.get(c, c) for c in f'https://{fake_webb3.NAME}:{other.port}'])
            press(connection, 'tab')
            press(connection, *[typed.get(c, c) for c in fake_webb3.KEY])
            press(connection, 'tab')
            shot(connection, 'typed')
            press(connection, 'ret')
            until('the second server', lambda: all(other.seen('GET', path) for path in
                                                   ['/api/sessions?', '/api/machines', '/api/events?list=1']))
            time.sleep(3)
            shot(connection, 'switched')
            connection.sendall(b'quit\n')
            machine.qemu.wait(timeout=30)
            server.done.set()
            other.done.set()
            server.shutdown()
            other.shutdown()
            panicked = any('webb3' in line and 'panic' in line for line in log.read_text(errors='replace').splitlines())
            if not all(r[3] for r in other.requests) or panicked:
                raise SystemExit(f'webb3 failed: an unauthorized request to the second server, or a panic; see {log}')
            print('webb3: switched to a second server with a typed key')
            return
        # J goes to the first task in the list, and Enter from there to its message box.
        if not tls:
            press(connection, 'j', 'ret')
        until('the task', lambda: server.seen('GET', f'/api/sessions/{fake_webb3.TASK}/items'))
        until('the task\'s stream', lambda: server.seen('GET', '/api/events?sessions='))
        until('the pictures', lambda: server.seen('GET', f'/api/blobs/{fake_webb3.BLOB}')
              and server.seen('GET', f'/api/blobs/{fake_webb3.JPEG_BLOB}'))
        time.sleep(3)
        shot(connection, 'task')
        press(connection, *'hi')
        press(connection, 'ret')
        until('the message', lambda: server.seen('POST', f'/api/sessions/{fake_webb3.TASK}/commands'))
        shot(connection, 'sent')
        # What it writes shows as it's written: the screen changes between pictures, with the reply not yet in.
        until('the reply to begin', server.writing.is_set)
        time.sleep(2)
        shot(connection, 'writing')
        time.sleep(1)
        shot(connection, 'writing-more')
        until('the reply', server.written.is_set)
        # The reply counts as seen only when it's on screen, and it's the client that says so.
        until('the reply to be seen', lambda: server.seen('POST', f'/api/sessions/{fake_webb3.TASK}/reviewed'))
        shot(connection, 'answered')
        # A question shows in the conversation, once the list has heard of it.
        server.ask()
        until('the question', lambda: len(server.seen('GET', '/api/inbox')) > 1)
        time.sleep(2)
        shot(connection, 'asked')
        # The window's keys, from the message box. Search finds a message, and the keyboard goes on to what it found.
        press(connection, 'ctrl-k', *'fuses')
        until('the search', lambda: server.seen('GET', '/api/search?q=fuses'))
        time.sleep(1)
        shot(connection, 'found')
        press(connection, 'ret', 'down')
        until('a result opened', lambda: server.seen('GET', f'/api/sessions/{fake_webb3.TASK}/items?tail=60&item=i1'))
        time.sleep(1)
        shot(connection, 'found-open')
        press(connection, 'alt-left')
        time.sleep(1)
        shot(connection, 'back')
        # F5 asks for the lists again.
        lists = len(server.seen('GET', '/api/sessions?'))
        press(connection, 'f5')
        until('a refresh', lambda: len(server.seen('GET', '/api/sessions?')) > lists)
        # In the Inbox the question is on screen, and the server hears that, a second later. The Menu key finds its row's menu.
        press(connection, 'ctrl-1')
        until('the question to be reported', lambda: any('inbox:q1' in json.loads(r[2])['items'] for r in server.seen('PUT', '/api/presence')))
        press(connection, 'ret', 'compose')
        time.sleep(1)
        shot(connection, 'row-menu')
        press(connection, 'esc')
        # Closed elsewhere while it's open, the page stays, and asks how it ended.
        server.inbox = []
        server.say('inbox', {'id': fake_webb3.QUESTION['id'], 'sessionId': fake_webb3.TASK}, lists=True)
        until('it to ask how the question ended', lambda: server.seen('GET', f"/api/inbox/{fake_webb3.QUESTION['id']}"))
        time.sleep(1)
        shot(connection, 'closed-here')
        # Files, turned away as nginx does on the LAN. It says so, and Try again asks again, which is let through.
        server.turning_away = '/api/files'
        press(connection, 'ctrl-4')
        until('Files to be turned away', lambda: server.seen('GET', '/api/files'))
        time.sleep(1)
        shot(connection, 'files-refused')
        server.turning_away = None
        press(connection, 'down', 'ret')
        until('Try again to ask again', lambda: len(server.seen('GET', '/api/files')) > 1)
        time.sleep(1)
        shot(connection, 'files-again')
        # And closing says so.
        press(connection, 'ctrl-q')
        until('the window to say it has closed', lambda: any(json.loads(r[2])['state'] == 'closing' for r in server.seen('PUT', '/api/presence')))
        connection.sendall(b'quit\n')
    machine.qemu.wait(timeout=30)
    server.done.set()
    server.shutdown()
    reports = [json.loads(r[2]) for r in server.seen('PUT', '/api/presence')]
    if len({report['conn'] for report in reports}) != 1 or reports[0]['state'] != 'foreground':
        raise SystemExit(f'webb3 failed: reported {reports}; see {log}')
    sent = json.loads(server.seen('POST', f'/api/sessions/{fake_webb3.TASK}/commands')[0][2])
    # The selftest's budget check ends a child with a panic on purpose.
    panicked = any('webb3' in line and 'panic' in line for line in log.read_text(errors='replace').splitlines())
    if sent['payload']['content'][0]['text'] != 'hi' or not all(r[3] for r in server.requests) or panicked:
        raise SystemExit(f'webb3 failed: sent {sent}, or an unauthorized request, or a panic; see {log}')
    reviewed = json.loads(server.seen('POST', f'/api/sessions/{fake_webb3.TASK}/reviewed')[0][2])
    pictures = [(destination / f'{name}.ppm').read_bytes() for name in ['sent', 'writing', 'writing-more', 'answered', 'asked', 'closed-here', 'files-refused', 'files-again']]
    if reviewed['itemId'] != server.session['finalItemId'] or len(set(pictures)) != len(pictures):
        raise SystemExit(f'webb3 failed: reviewed {reviewed}, or the screen stayed the same between pictures; see {destination}')
    print('webb3: ok')


def webb3_disk():
    """webb3 with both files and the network through the broker, as a line of the list on the disk says. A draft typed into
    a task reaches the disk, and after a reboot it's back in the task's message box, from where it's sent. A file on the disk
    is then chosen in the file window and goes up with a message."""
    sys.path.insert(0, str(here))
    import fake_webb3
    destination = desktop / 'target/ui-webb3-disk'
    destination.mkdir(parents=True, exist_ok=True)
    run('cargo', 'build', '--manifest-path', desktop / 'Cargo.toml', '-p', 'oscar-webb3', '--no-default-features', '--features', 'app',
        '--bin', 'oscar-webb3', '--release', '--target', 'x86_64-unknown-none', cwd=dross)
    for package in ['oscar-desktop-native', 'oscar-launcher']:
        run('cargo', 'build', '--manifest-path', desktop / 'Cargo.toml', '-p', package, '--features', 'native',
            '--bins', '--release', '--target', 'x86_64-unknown-none', cwd=dross)
    run('cargo', 'build', '-p', 'fsd', '--release', '--target', 'x86_64-unknown-none', cwd=dross)
    native = desktop / 'target/x86_64-unknown-none/release'
    unix = Path(os.environ['OSCAR_UNIX_MODULES'])
    modules = [(n, native / n) for n in ['oscar-windowd', 'oscar-session', 'oscar-launcher', 'oscar-webb3']]
    modules += [(n, unix / n) for n in ['unix-nic', 'unix-netd']]
    modules.append(('fsd', dross / 'target/x86_64-unknown-none/release/fsd'))
    modules += [(n, desktop / 'fonts' / n) for n in ['NotoSans-Regular.ttf', 'NotoSansMono-Regular.ttf']]
    seed = destination / 'entropy.seed'
    seed.write_bytes(os.urandom(32))
    modules.append(('entropy.seed', seed))
    device_key = destination / 'webb3-key'
    device_key.write_text(fake_webb3.KEY)
    modules.append(('webb3-key', device_key))
    rootfs = destination / 'empty.tar'
    with tarfile.open(rootfs, 'w', format=tarfile.USTAR_FORMAT):
        pass
    disk = destination / 'disk.img'
    version = re.search(r'pub const VERSION: u16 = (\d+);', (desktop / 'core/src/protocol.rs').read_text())[1]
    with tempfile.TemporaryDirectory() as tree:
        (Path(tree) / 'home').mkdir()
        (Path(tree) / 'home/note.txt').write_text('from the disk')
        (Path(tree) / 'oscar/bin' / version).mkdir(parents=True)
        (Path(tree) / 'oscar/apps.conf').write_text('webb3 oscar-webb3 native 800x640 files,network webb3\n')
        run(sys.executable, dross / 'linux/mkroot.py', disk, 32, tree, stdout=subprocess.DEVNULL)
    server = fake_webb3.Server()
    threading.Thread(target=server.serve_forever, daemon=True).start()
    conf = destination / 'init.conf'
    conf.write_text((here / 'qemu-webb3-disk-init.conf').read_text().replace('PORT', str(server.port)))
    run(sys.executable, dross / 'stage-image.py', '--out', destination, '--init-conf', conf, '--rootfs', rootfs,
        '--features', 'unix', *[f'--module={name}={path}' for name, path in modules], cwd=dross, stdout=subprocess.DEVNULL)
    devices = ['-netdev', 'user,id=net0', '-device', 'e1000,netdev=net0',
               '-drive', f'if=none,id=stick,format=raw,file={disk}', '-device', 'usb-storage,bus=xhci.0,drive=stick']
    folder = f'/home/.webb3/10.0.2.2-{server.port}'
    sbin = Path('/opt/homebrew/opt/e2fsprogs/sbin' if Path('/opt/homebrew/opt/e2fsprogs/sbin').is_dir() else '/usr/sbin')
    on_disk = lambda *command: subprocess.run([sbin / 'debugfs', '-R', ' '.join(command), disk], capture_output=True, text=True).stdout

    def boot_to_task(name):
        machine = NetworkedMachine(destination, devices)
        # The program's own word for it, as the server has seen the lists of any boot before this one.
        machine.until('the lists', lambda: all(server.seen('GET', path) for path in ['/api/sessions?', '/api/machines', '/api/events?list=1']) and
                      'webb3: 1 tasks' in machine.log.read_text(errors='replace'))
        machine.until('the keyboard', lambda: 'input ready' in machine.log.read_text(errors='replace'))
        time.sleep(3)
        connection = socket.socket(socket.AF_UNIX)
        connection.connect(str(machine.monitor))
        opened = len(server.seen('GET', f'/api/sessions/{fake_webb3.TASK}/items'))
        # J goes to the first task in the list, and Enter from there to its message box.
        machine.press(connection, 'j', 'ret')
        machine.until('the task', lambda: len(server.seen('GET', f'/api/sessions/{fake_webb3.TASK}/items')) > opened)
        time.sleep(2)
        machine.shot(connection, name)
        return machine, connection

    def end(machine, connection):
        connection.sendall(b'quit\n')
        connection.close()
        machine.qemu.wait(timeout=30)
        shutil.copy2(machine.log, destination / f'qemu-{time.monotonic_ns()}.log')

    machine, connection = boot_to_task('typed')
    machine.press(connection, *'hi')
    # Past the moment it waits to save, and the disk's own commit.
    time.sleep(7)
    machine.shot(connection, 'draft')
    end(machine, connection)
    subprocess.run([sbin / 'e2fsck', '-fy', disk], capture_output=True)
    drafts = json.loads(on_disk('cat', f'{folder}/drafts.json') or 'null')
    if not drafts or drafts['drafts'][fake_webb3.TASK]['text'] != 'hi':
        raise SystemExit(f'webb3-disk failed: the draft on the disk is {drafts}; see {machine.log}')
    # A name with no inode is what a rename left behind in the directory: nothing's there.
    if any('.saving' in line and line.split()[0] != '0' for line in on_disk('ls -l', folder).splitlines()):
        raise SystemExit(f'webb3-disk failed: left a file half-saved; see {machine.log}')

    machine, connection = boot_to_task('restored')
    machine.press(connection, 'ret')
    machine.until('the message', lambda: server.seen('POST', f'/api/sessions/{fake_webb3.TASK}/commands'))
    time.sleep(7)
    machine.shot(connection, 'sent')
    # From the message box to Attach, then a file's name in its window, then on to Send.
    machine.press(connection, 'tab', 'ret')
    time.sleep(3)
    machine.shot(connection, 'file-window')
    machine.press(connection, *'note', 'dot', *'txt', 'ret')
    time.sleep(3)
    machine.shot(connection, 'attached')
    machine.press(connection, 'tab', 'ret')
    machine.until('the file', lambda: server.seen('POST', '/api/blobs'))
    machine.until('the message with it', lambda: len(server.seen('POST', f'/api/sessions/{fake_webb3.TASK}/commands')) > 1)
    time.sleep(7)
    machine.shot(connection, 'sent-file')
    end(machine, connection)
    server.done.set()
    server.shutdown()
    subprocess.run([sbin / 'e2fsck', '-fy', disk], capture_output=True)
    sends = server.seen('POST', f'/api/sessions/{fake_webb3.TASK}/commands')
    sent = json.loads(sends[0][2])
    if sent['payload']['content'][0]['text'] != 'hi':
        raise SystemExit(f'webb3-disk failed: sent {sent}; see {machine.log}')
    uploaded = json.loads(server.seen('POST', '/api/blobs')[0][2])
    if uploaded != {'mediaType': 'text/plain', 'data': base64.b64encode(b'from the disk').decode()}:
        raise SystemExit(f'webb3-disk failed: uploaded {uploaded}; see {machine.log}')
    sent = json.loads(sends[1][2])
    if sent['payload']['content'] != [{'type': 'file', 'blob': 'feed', 'mediaType': 'text/plain', 'name': 'note.txt'}]:
        raise SystemExit(f'webb3-disk failed: sent {sent}; see {machine.log}')
    left = json.loads(on_disk('cat', f'{folder}/drafts.json') or 'null')
    if left != {'drafts': {}}:
        raise SystemExit(f'webb3-disk failed: once sent, the draft on the disk is {left}; see {machine.log}')
    parts = json.loads(on_disk('cat', f'{folder}/draft-parts.json') or 'null')
    if parts != {}:
        raise SystemExit(f'webb3-disk failed: once sent, what the draft had on the disk is {parts}; see {machine.log}')
    print('webb3-disk: ok')


def webb3_files(tls=False):
    """Saving shared files to a real disk, through everything real: a file larger than the guest's memory goes to the disk
    whole, with its hash right, while the rest of the client answers. Then a disk that fills up, a connection that's cut, a
    refusal, a hash that's wrong and a cancel each say so and leave nothing behind. Also shows a text file and a picture.
    With `tls`, it all goes over TLS, as it does to a real server."""
    sys.path.insert(0, str(here))
    import fake_webb3
    destination = desktop / ('target/ui-webb3-files-tls' if tls else 'target/ui-webb3-files')
    destination.mkdir(parents=True, exist_ok=True)
    run('cargo', 'build', '--manifest-path', desktop / 'Cargo.toml', '-p', 'oscar-webb3', '--no-default-features', '--features', 'app',
        '--bin', 'oscar-webb3', '--release', '--target', 'x86_64-unknown-none', cwd=dross)
    for package in ['oscar-desktop-native', 'oscar-launcher']:
        run('cargo', 'build', '--manifest-path', desktop / 'Cargo.toml', '-p', package, '--features', 'native',
            '--bins', '--release', '--target', 'x86_64-unknown-none', cwd=dross)
    run('cargo', 'build', '-p', 'fsd', '--release', '--target', 'x86_64-unknown-none', cwd=dross)
    native = desktop / 'target/x86_64-unknown-none/release'
    unix = Path(os.environ['OSCAR_UNIX_MODULES'])
    modules = [(n, native / n) for n in ['oscar-windowd', 'oscar-session', 'oscar-launcher', 'oscar-webb3']]
    modules += [(n, unix / n) for n in ['unix-nic', 'unix-netd']]
    modules.append(('fsd', dross / 'target/x86_64-unknown-none/release/fsd'))
    modules += [(n, desktop / 'fonts' / n) for n in ['NotoSans-Regular.ttf', 'NotoSansMono-Regular.ttf']]
    seed = destination / 'entropy.seed'
    seed.write_bytes(os.urandom(32))
    modules.append(('entropy.seed', seed))
    device_key = destination / 'webb3-key'
    device_key.write_text(fake_webb3.KEY)
    modules.append(('webb3-key', device_key))
    rootfs = destination / 'empty.tar'
    with tarfile.open(rootfs, 'w', format=tarfile.USTAR_FORMAT):
        pass
    # Past the guest's 2 GiB, so that a file held in memory couldn't work.
    large = int(os.getenv('WEBB3_FILE_MIB', '2200')) << 20
    disk_mib = (large >> 20) + 300
    disk = destination / 'disk.img'
    version = re.search(r'pub const VERSION: u16 = (\d+);', (desktop / 'core/src/protocol.rs').read_text())[1]
    with tempfile.TemporaryDirectory() as tree:
        (Path(tree) / 'home').mkdir()
        (Path(tree) / 'oscar/bin' / version).mkdir(parents=True)
        (Path(tree) / 'oscar/apps.conf').write_text('webb3 oscar-webb3 native 800x640 files,network webb3\n')
        run(sys.executable, dross / 'linux/mkroot.py', disk, disk_mib, tree, stdout=subprocess.DEVNULL)
    served = {}
    if tls:
        trusted, certificate, private, _ = certificates(destination, fake_webb3.NAME)
        modules.append(('webb3-ca', trusted))
        served = {'certificate': certificate, 'key': private}
    server = fake_webb3.Server(**served)
    # The list is newest first, and J goes down it.
    wrong = fake_webb3.PATTERN[:4096]
    server.files = [
        fake_webb3.shared('text', 'fuses.txt', len(fake_webb3.TEXT), kind='text', media='text/plain', note='The readings'),
        fake_webb3.shared('notes', 'fuses.md', len(fake_webb3.MARKDOWN), kind='text', media='text/markdown'),
        fake_webb3.shared('picture', 'panel.png', len(fake_webb3.PICTURE), kind='image', media='image/png'),
        fake_webb3.shared('large', 'large.bin', large, fake_webb3.pattern_hash(large)),
        fake_webb3.shared('huge', 'huge.bin', 512 << 20),
        fake_webb3.shared('full', 'full.bin', (disk_mib + 100) << 20),
        fake_webb3.shared('cut', 'cut.bin', 64 << 20),
        fake_webb3.shared('refused', 'refused.bin', 4096),
        fake_webb3.shared('wrong', 'wrong.bin', len(wrong), 'ab' * 32),
    ]
    server.file_behavior = {'text': fake_webb3.TEXT, 'notes': fake_webb3.MARKDOWN, 'picture': fake_webb3.PICTURE, 'cut': 'cut', 'refused': 'refuse', 'wrong': wrong, 'huge': 'slow'}
    threading.Thread(target=server.serve_forever, daemon=True).start()
    conf = destination / 'init.conf'
    where = f'%webb3=10.0.2.2:{server.port}'
    if tls:
        where = f'@module/webb3-ca=grant/oscar-webb3/ca %webb3={fake_webb3.NAME}:{server.port} %webb3-at=10.0.2.2:{server.port}'
    conf.write_text((here / 'qemu-webb3-disk-init.conf').read_text().replace('%webb3=10.0.2.2:PORT', where))
    run(sys.executable, dross / 'stage-image.py', '--out', destination, '--init-conf', conf, '--rootfs', rootfs,
        '--features', 'unix', *[f'--module={name}={path}' for name, path in modules], cwd=dross, stdout=subprocess.DEVNULL)
    devices = ['-netdev', 'user,id=net0', '-device', 'e1000,netdev=net0',
               '-drive', f'if=none,id=stick,format=raw,file={disk}', '-device', 'usb-storage,bus=xhci.0,drive=stick']
    sbin = Path('/opt/homebrew/opt/e2fsprogs/sbin' if Path('/opt/homebrew/opt/e2fsprogs/sbin').is_dir() else '/usr/sbin')
    on_disk = lambda *command: subprocess.run([sbin / 'debugfs', '-R', ' '.join(command), disk], capture_output=True, text=True).stdout
    machine = NetworkedMachine(destination, devices)
    machine.end = time.monotonic() + int(os.getenv('TIMEOUT', '900'))
    logged = lambda words: words in machine.log.read_text(errors='replace')
    machine.until('the lists', lambda: logged('webb3: 1 tasks'))
    machine.until('the keyboard', lambda: logged('input ready'))
    time.sleep(3)
    connection = socket.socket(socket.AF_UNIX)
    connection.connect(str(machine.monitor))

    def next_file(wanted):
        # J goes down the list, and opens each file.
        machine.press(connection, 'j')
        machine.until(f'{wanted}\'s details', lambda: server.seen('GET', f'/api/files/{wanted}'))
        time.sleep(1)

    def download():
        # Download is second on the row's menu, and Enter takes the name it suggests.
        machine.press(connection, 'shift-f10', 'down', 'ret')
        time.sleep(2)
        machine.press(connection, 'ret')

    machine.press(connection, 'ctrl-4')
    machine.until('the files', lambda: server.seen('GET', '/api/files'))
    time.sleep(1)
    machine.shot(connection, 'list')
    next_file('text')
    machine.until('its text', lambda: server.seen('GET', '/api/files/text/content'))
    time.sleep(1)
    machine.shot(connection, 'text')
    download()
    machine.until('it to be saved', lambda: logged('webb3: saved file 1'))
    # Saving it again asks, and Enter on the question is No, so that it takes Tab to say Yes.
    newer = fake_webb3.TEXT.replace(b'fine', b'good')
    server.file_behavior['text'] = newer
    download()
    time.sleep(2)
    machine.shot(connection, 'replacing')
    machine.press(connection, 'tab', 'ret')
    machine.until('it to be replaced', lambda: logged('webb3: saved file 2'))
    next_file('notes')
    machine.until('its text', lambda: server.seen('GET', '/api/files/notes/content'))
    time.sleep(1)
    machine.shot(connection, 'markdown')
    next_file('picture')
    machine.until('the picture', lambda: server.seen('GET', '/api/files/picture/content'))
    time.sleep(1)
    machine.shot(connection, 'picture')

    next_file('large')
    machine.shot(connection, 'large')
    download()
    machine.until('the download', lambda: server.seen('GET', '/api/files/large/content'))
    started = time.monotonic()
    machine.until('it to get going', lambda: server.sent.get('large', 0) > large // 8)
    machine.shot(connection, 'saving')
    # The rest of the client goes on: an event brings a request, while the file is coming as fast as it can.
    answers = []
    for _ in range(5):
        asked = time.monotonic()
        with server.lock:
            count = sum(1 for request in server.requests if request[1] == '/api/files')
        server.say('file', {}, lists=True)
        while sum(1 for request in server.requests if request[1] == '/api/files') == count:
            if time.monotonic() - asked > 30:
                raise SystemExit(f'webb3-files failed: an event brought no request during a download; see {machine.log}')
            time.sleep(0.002)
        answers.append(time.monotonic() - asked)
        time.sleep(1)
    print(f'webb3-files: during the download an event brought a request in {[round(a, 3) for a in answers]} s')
    during = server.sent.get('large', 0)
    machine.until('it to be saved', lambda: logged('webb3: saved file 3'))
    elapsed = time.monotonic() - started
    print(f'webb3-files: {large >> 20} MiB saved in {elapsed:.1f} s, {(large >> 20) / elapsed:.1f} MiB/s')
    if during >= large:
        print('webb3-files: note: the file had all been sent before the last event')
    machine.shot(connection, 'saved')
    if max(answers) > 2:
        raise SystemExit(f'webb3-files failed: the client took {answers} s to answer during a download; see {machine.log}')

    # Once the line for that has gone by itself.
    time.sleep(7)
    next_file('huge')
    download()
    machine.until('it to get going', lambda: server.sent.get('huge', 0) > 8 << 20)
    machine.shot(connection, 'canceling')
    # From the list past Previous, Next, Copy link, Download and the task's link to the line's Cancel.
    machine.press(connection, 'tab', 'tab', 'tab', 'tab', 'tab', 'tab', 'ret')
    machine.until('it to stop', lambda: 'huge' in server.closed_early)
    time.sleep(2)
    machine.shot(connection, 'canceled')

    expected = [('full', 5, 'NoSpace'), ('cut', 6, 'Network'), ('refused', 7, 'Refused'), ('wrong', 8, 'Mismatch')]
    for wanted, id, problem in expected:
        next_file(wanted)
        download()
        machine.until(f'{wanted} to fail', lambda: logged(f"webb3: didn't save file {id}: {problem}"))
        time.sleep(1)
        machine.shot(connection, wanted)
    time.sleep(6)
    connection.sendall(b'quit\n')
    connection.close()
    machine.qemu.wait(timeout=30)
    server.done.set()
    server.shutdown()
    subprocess.run([sbin / 'e2fsck', '-fy', disk], capture_output=True)
    text = machine.log.read_text(errors='replace')
    if any('webb3' in line and 'panic' in line for line in text.splitlines()):
        raise SystemExit(f'webb3-files failed: a panic; see {machine.log}')
    if 'large.bin' not in on_disk('ls -l', '/home'):
        raise SystemExit(f'webb3-files failed: large.bin isn\'t there: {on_disk("ls -l", "/home")}')
    if on_disk('cat', '/home/fuses.txt').encode() != newer:
        raise SystemExit(f'webb3-files failed: fuses.txt holds {on_disk("cat", "/home/fuses.txt")}; see {machine.log}')
    saved = destination / 'large.saved'
    on_disk('dump', '/home/large.bin', str(saved))
    digest = hashlib.sha256()
    with saved.open('rb') as stream:
        while piece := stream.read(1 << 20):
            digest.update(piece)
    saved_size = saved.stat().st_size
    saved.unlink()
    if saved_size != large or digest.hexdigest() != server.files[3]['sha256']:
        raise SystemExit(f'webb3-files failed: {saved_size} bytes on the disk with hash {digest.hexdigest()}; see {machine.log}')
    # A name with no inode is what a rename left behind in the directory: nothing's there.
    listing = on_disk('ls -l', '/home').splitlines()
    left = [line for line in listing if line.split() and line.split()[0] != '0' and any(name in line for name in ['.partial', 'huge', 'full', 'cut', 'refused', 'wrong'])]
    if left:
        raise SystemExit(f'webb3-files failed: left {left} on the disk; see {machine.log}')
    print('webb3-files: ok')


def webb3_net(tls=False, proxy=False):
    """webb3's network thread against a server that fails each way it can: `oscar-webb3-netcheck`, with no window. What
    the program can't see, this checks at the server's end."""
    sys.path.insert(0, str(here))
    import fake_webb3
    destination = desktop / 'target/ui-webb3-net'
    destination.mkdir(parents=True, exist_ok=True)
    run('cargo', 'build', '--manifest-path', desktop / 'Cargo.toml', '-p', 'oscar-webb3', '--no-default-features', '--features', 'app',
        '--bin', 'oscar-webb3-netcheck', '--release', '--target', 'x86_64-unknown-none', cwd=dross)
    native = desktop / 'target/x86_64-unknown-none/release'
    unix = Path(os.environ['OSCAR_UNIX_MODULES'])
    modules = [('oscar-webb3-netcheck', native / 'oscar-webb3-netcheck')]
    modules += [(n, unix / n) for n in ['unix-nic', 'unix-netd']]
    seed = destination / 'entropy.seed'
    seed.write_bytes(os.urandom(32))
    modules.append(('entropy.seed', seed))
    grant = ''
    served = {}
    if tls:
        trusted, certificate, private, _ = certificates(destination, fake_webb3.NAME)
        modules.append(('webb3-ca', trusted))
        grant = '@module/webb3-ca=ca %epoch=$boot-epoch'
        served = {'certificate': certificate, 'key': private}
    rootfs = destination / 'empty.tar'
    with tarfile.open(rootfs, 'w', format=tarfile.USTAR_FORMAT):
        pass
    server = fake_webb3.FaultServer(**served)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    socks = ''
    if proxy:
        relay = fake_webb3.Socks5Proxy()
        threading.Thread(target=relay.serve_forever, daemon=True).start()
        socks = f'%proxy=10.0.2.2:{relay.port}'
    # On loopback, as the server is: QEMU's user network connects from this machine for the guest's 10.0.2.2.
    with socket.socket() as closed:
        closed.bind(('127.0.0.1', 0))
        closed_port = closed.getsockname()[1]
    silent = socket.socket()
    silent.bind(('127.0.0.1', 0))
    silent.listen(16)
    conf = destination / 'init.conf'
    conf.write_text((here / 'qemu-webb3-net-init.conf').read_text().replace('TLS', grant).replace('SOCKS', socks).replace('DNSPORT', str(server.dns.port))
                    .replace('PORT', str(server.port)).replace('CLOSED', str(closed_port)).replace('SILENT', str(silent.getsockname()[1])))
    run(sys.executable, dross / 'stage-image.py', '--out', destination, '--init-conf', conf, '--rootfs', rootfs,
        '--features', 'unix', *[f'--module={name}={path}' for name, path in modules], cwd=dross, stdout=subprocess.DEVNULL)
    machine = NetworkedMachine(destination)
    log = machine.log
    text = lambda: log.read_text(errors='replace')
    machine.until('it to let everything go', lambda: 'netcheck: dropping' in text())
    dropping = time.monotonic()
    machine.until('it to finish', lambda: 'netcheck: done' in text())
    finished = time.monotonic()
    machine.qemu.kill()
    machine.qemu.wait(timeout=30)
    report = text()
    for line in report.splitlines():
        if 'netcheck:' in line:
            print(line[line.index('netcheck:'):])
    wrong = []
    if 'netcheck: done, 0 failed' not in report or any('webb3' in line and 'panic' in line for line in report.splitlines()):
        wrong.append('the program reported a failure')
    alphabet = bytes(range(ord('a'), ord('z') + 1))
    if not server.big or json.loads(server.big)['payload']['content'][0]['text'].encode() != (alphabet * (161320))[:4 << 20]:
        wrong.append('the big request did not arrive whole')
    # One stream at a time, and an old one goes when the next opens, well before its next keep-alive would show it.
    times = server.times
    leaving_closed, next_opened = times.get(('sessions=leaving', 'closed')), times.get(('sessions=next', 'opened'))
    if not leaving_closed or not next_opened or abs(leaving_closed - next_opened) > 3:
        wrong.append(f'the stream of a task it left stayed open: {times}')
    flood_closed, after_opened = times.get(('sessions=flood', 'closed')), times.get(('sessions=after', 'opened'))
    if not flood_closed or not after_opened or abs(flood_closed - after_opened) > 3:
        wrong.append(f'closing with data unread left its sender going: {times}')
    for name in ['/api/blobs/hold', 'hold', 'sessions=hold']:
        closed_at = times.get((name, 'closed'))
        if not closed_at or closed_at < dropping - 1 or closed_at > finished - 1:
            wrong.append(f'{name} was not closed when it should be: {closed_at} after dropping at {dropping}, finishing at {finished}')
    if server.seen('GET', '/api/machines/queued/'):
        wrong.append('it asked for what was only queued')
    if proxy and relay.connections == 0:
        wrong.append('nothing went through the proxy')
    if wrong:
        raise SystemExit(f'webb3-net failed: {wrong}; see {log}')
    print('webb3-net: ok')


def chat_network():
    """The native chat window against a fake server it finds by name, through the e1000 and Netstack3. Its only
    network authority is connect and resolver capabilities; this image has no Linux socket service."""
    sys.path.insert(0, str(here))
    import fake_trashcan
    destination = desktop / 'target/ui-chatnet'
    destination.mkdir(parents=True, exist_ok=True)
    build_chat()
    run('cargo', 'build', '--manifest-path', desktop / 'Cargo.toml', '-p', 'oscar-desktop-native', '--features', 'native',
        '--bins', '--release', '--target', 'x86_64-unknown-none', cwd=dross)
    native = desktop / 'target/x86_64-unknown-none/release'
    unix = Path(os.environ['OSCAR_UNIX_MODULES'])
    modules = [(n, native / n) for n in ['oscar-windowd', 'oscar-session', 'oscar-chat-gui']]
    modules += [(n, unix / n) for n in ['unix-nic', 'unix-netd']]
    modules.append(('NotoSans-Regular.ttf', desktop / 'fonts/NotoSans-Regular.ttf'))
    seed = destination / 'entropy.seed'
    seed.write_bytes(os.urandom(32))
    modules.append(('entropy.seed', seed))
    rootfs = destination / 'empty.tar'
    with tarfile.open(rootfs, 'w', format=tarfile.USTAR_FORMAT):
        pass
    server = fake_trashcan.Server()
    threading.Thread(target=server.serve_forever, daemon=True).start()
    conf = destination / 'init.conf'
    conf.write_text((here / 'qemu-chat-network-init.conf').read_text()
                    .replace('DNSPORT', str(server.dns.port)).replace('PORT', str(server.port)))
    run(sys.executable, dross / 'stage-image.py', '--out', destination, '--init-conf', conf, '--rootfs', rootfs,
        '--features', 'unix', *[f'--module={name}={path}' for name, path in modules], cwd=dross, stdout=subprocess.DEVNULL)
    machine = NetworkedMachine(destination)
    machine.until('the keyboard', lambda: 'input ready' in machine.log.read_text(errors='replace'))
    time.sleep(3)
    with socket.socket(socket.AF_UNIX) as connection:
        connection.connect(str(machine.monitor))
        machine.shot(connection, 'open')
        machine.press(connection, *'hi')
        machine.press(connection, 'ret')
        machine.until('the name lookup', lambda: (fake_trashcan.NAME, 1) in server.dns.names)
        machine.until('the model list', lambda: server.seen('GET', '/v1/models'))
        machine.until('the message', lambda: server.seen('POST', '/v1/responses'))
        time.sleep(3)
        machine.shot(connection, 'replied')
        connection.sendall(b'quit\n')
    machine.qemu.wait(timeout=30)
    server.shutdown()
    sent = json.loads(server.seen('POST', '/v1/responses')[0][2])
    panicked = any('chat' in line and 'panic' in line for line in machine.log.read_text(errors='replace').splitlines())
    # A value in JSON through this target's soft float.
    if sent['input'][-1]['content'] != 'hi' or sent['model'] != 'test-model' or sent['temperature'] != 0.7 or panicked:
        raise SystemExit(f'chat failed: sent {sent}, or a panic; see {machine.log}')
    print('chat: ok')


def typed_keys(text):
    """QEMU's key names for typing `text`."""
    names = {' ': 'spc', '.': 'dot', ',': 'comma', '=': 'equal', '-': 'minus', '/': 'slash', "'": 'apostrophe', ';': 'semicolon', '\n': 'ret'}
    shifted = {'(': '9', ')': '0', '*': '8', '"': 'apostrophe', '+': 'equal', '_': 'minus', ':': 'semicolon', '!': '1', '>': 'dot', '<': 'comma',
               '$': '4', '&': '7', '?': 'slash'}
    keys = []
    for c in text:
        if c in shifted:
            keys.append('shift-' + {'apostrophe': 'apostrophe'}.get(shifted[c], shifted[c]))
        elif c.isupper():
            keys.append('shift-' + c.lower())
        else:
            keys.append(names.get(c, c))
    return keys


def services():
    """A desktop on the service broker. Python writes a file and ends with Ctrl-D, leaving the desktop; Python's second
    start reads it, through a connection of its own (before this, a program's second start had none); Notepad opens,
    from its shipped copy on the disk; a chat window reaches the server. The launcher brings a running program's window
    forward rather than start it again, so the second Python starts after the first has ended."""
    sys.path.insert(0, str(here))
    import fake_trashcan
    destination = desktop / 'target/ui-services'
    destination.mkdir(parents=True, exist_ok=True)
    build_chat()
    run(sys.executable, dross / 'user/python/build.py', stdout=subprocess.DEVNULL)
    build_trash()
    run('cargo', 'build', '--manifest-path', desktop / 'Cargo.toml', '-p', 'oscar-notepad', '--features', 'app',
        '--bins', '--release', '--target', 'x86_64-unknown-none', cwd=dross)
    # The resource service gives the programs their fonts, as on a real desktop.
    for package in ['oscar-desktop-native', 'oscar-launcher', 'oscar-resources']:
        run('cargo', 'build', '--manifest-path', desktop / 'Cargo.toml', '-p', package, '--features', 'native',
            '--bins', '--release', '--target', 'x86_64-unknown-none', cwd=dross)
    run('cargo', 'build', '-p', 'fsd', '--release', '--target', 'x86_64-unknown-none', cwd=dross)
    native = desktop / 'target/x86_64-unknown-none/release'
    unix = Path(os.environ['OSCAR_UNIX_MODULES'])
    modules = [(n, native / n) for n in ['oscar-windowd', 'oscar-session', 'oscar-terminal', 'oscar-launcher', 'oscar-notepad', 'oscar-chat-gui',
                                         'oscar-resourced']]
    modules += [(n, unix / n) for n in ['unix-nic', 'unix-netd']]
    modules.append(('fsd', dross / 'target/x86_64-unknown-none/release/fsd'))
    modules.append(('oscar-python', dross / 'target/micropython/cargo/x86_64-unknown-none/release/oscar-python'))
    modules += [(n, desktop / 'fonts' / n) for n in ['NotoSans-Regular.ttf', 'NotoSansMono-Regular.ttf']]
    seed = destination / 'entropy.seed'
    seed.write_bytes(os.urandom(32))
    modules.append(('entropy.seed', seed))
    rootfs = destination / 'empty.tar'
    with tarfile.open(rootfs, 'w', format=tarfile.USTAR_FORMAT):
        pass
    disk = destination / 'disk.img'
    version = re.search(r'pub const VERSION: u16 = (\d+);', (desktop / 'core/src/protocol.rs').read_text())[1]
    with tempfile.TemporaryDirectory() as tree:
        (Path(tree) / 'home').mkdir()
        shipped = Path(tree) / 'oscar/bin' / version
        shipped.mkdir(parents=True)
        # Stripped, as ship.py and disk_desktop ship it: with its debug information it is about 29 MB, which the 32 MiB
        # disk can't hold.
        sysroot = Path(subprocess.check_output(['rustc', '--print', 'sysroot'], text=True).strip())
        objcopy = next(sysroot.glob('lib/rustlib/*/bin/llvm-objcopy'))
        run(objcopy, '--strip-all', native / 'oscar-notepad', shipped / 'oscar-notepad')
        # Made for another window server: it mustn't be run.
        other = Path(tree) / 'oscar/bin' / str(int(version) + 1)
        other.mkdir()
        (other / 'oscar-python').write_bytes(b'not this one')
        run(sys.executable, dross / 'linux/mkroot.py', disk, 32, tree, stdout=subprocess.DEVNULL)
    server = fake_trashcan.Server()
    threading.Thread(target=server.serve_forever, daemon=True).start()
    conf = destination / 'init.conf'
    conf.write_text((here / 'qemu-services-init.conf').read_text().replace('PORT', str(server.port)))
    run(sys.executable, dross / 'stage-image.py', '--out', destination, '--init-conf', conf, '--rootfs', rootfs,
        '--features', 'unix', *[f'--module={name}={path}' for name, path in modules], cwd=dross, stdout=subprocess.DEVNULL)
    machine = NetworkedMachine(destination, ['-netdev', 'user,id=net0', '-device', 'e1000,netdev=net0',
                                             '-drive', f'if=none,id=stick,format=raw,file={disk}', '-device', 'usb-storage,bus=xhci.0,drive=stick'])
    log = lambda: machine.log.read_text(errors='replace')
    started = lambda name: log().count(f'launcher: started {name}')
    machine.until('the first Python', lambda: started('oscar-python') == 1 or "didn't start" in log())
    if "didn't start" in log():
        raise SystemExit(f'services failed: the first Python did not start; see {machine.log}')
    time.sleep(4)
    with socket.socket(socket.AF_UNIX) as connection:
        connection.connect(str(machine.monitor))
        def open_program(typed, name, count):
            activated = log().count(f'launcher: activated {name}')
            machine.press(connection, 'meta_l-spc')
            time.sleep(1)
            machine.press(connection, *typed, 'ret')
            machine.until(f'{name} {count}', lambda: started(name) == count or log().count(f'launcher: activated {name}') > activated)
            if started(name) != count:
                raise SystemExit(f'services failed: {name} was still running, and came forward; see {machine.log}')
            time.sleep(3)
        for line in ['import oscar\n', 'oscar.write("one.txt", "from the first")\n']:
            machine.press(connection, *typed_keys(line))
            time.sleep(1)
        machine.press(connection, 'ctrl-d')
        time.sleep(4)
        open_program('py', 'oscar-python', 2)
        for line in ['import oscar\n', 'oscar.write("two.txt", oscar.read("one.txt") + b" and the second")\n']:
            machine.press(connection, *typed_keys(line))
            time.sleep(1)
        time.sleep(1)
        machine.shot(connection, 'python')
        machine.press(connection, 'ctrl-d')
        time.sleep(3)
        open_program('no', 'oscar-notepad', 1)
        if 'launcher: started oscar-notepad from disk' not in log():
            raise SystemExit(f'services failed: Notepad did not come from the disk; see {machine.log}')
        if 'launcher: started oscar-python from disk' in log():
            raise SystemExit(f'services failed: a program for another window server ran; see {machine.log}')
        open_program('osc', 'oscar-chat-gui', 1)
        machine.press(connection, *'hi')
        machine.press(connection, 'ret')
        machine.until('the message', lambda: len(server.seen('POST', '/v1/responses')) == 1)
        time.sleep(1)
        machine.shot(connection, 'desktop')
        connection.sendall(b'quit\n')
    machine.qemu.wait(timeout=30)
    server.shutdown()
    sbin = Path('/opt/homebrew/opt/e2fsprogs/sbin' if Path('/opt/homebrew/opt/e2fsprogs/sbin').is_dir() else '/usr/sbin')
    debugfs = str(sbin / 'debugfs') if sbin.exists() else 'debugfs'
    # Quit doesn't unmount: the commit timer has had its 5 s since the write, and the journal has it.
    e2fsck = str(sbin / 'e2fsck') if sbin.exists() else 'e2fsck'
    subprocess.run([e2fsck, '-fy', str(disk)], capture_output=True)
    wrote = subprocess.run([debugfs, '-R', 'cat /home/two.txt', str(disk)], capture_output=True).stdout
    if wrote != b'from the first and the second':
        raise SystemExit(f'services failed: two.txt holds {wrote!r}; see {machine.log}')
    print('services: ok')


def differing_pixels(first, second):
    """How many pixels differ between two screendumps."""
    read = lambda path: path.read_bytes().split(b'\n', 3)[3]
    a, b = read(first), read(second)
    return sum(a[i:i + 3] != b[i:i + 3] for i in range(0, min(len(a), len(b)), 3))


def selfhost():
    """Builds Notepad in the desktop's terminal, on dross, with its title changed there. What it built goes on the launcher's
    list and opens from the disk, takes typing and saves a file. Nothing in the boot image or on the disk at boot holds it.
    Needs what linux/selfhost/run-test.sh needs."""
    if ACCEL != 'kvm':
        raise SystemExit('selfhost needs KVM: the build takes half an hour with it')
    destination = desktop / 'target/ui-selfhost'
    destination.mkdir(parents=True, exist_ok=True)
    environment = {**os.environ, 'CARGO_TARGET_X86_64_UNKNOWN_LINUX_MUSL_LINKER': 'rust-lld',
                   'CARGO_TARGET_X86_64_UNKNOWN_LINUX_MUSL_RUSTFLAGS': '-C link-self-contained=yes'}
    run('cargo', 'build', '--manifest-path', desktop / 'Cargo.toml', '--release', '--target', 'x86_64-unknown-linux-musl',
        '-p', 'oscar-term', '--features', 'oscar-term/app', env=environment)
    run('cargo', 'build', '-p', 'fsd', '--release', '--target', 'x86_64-unknown-none', cwd=dross)
    for package in ['oscar-desktop-native', 'oscar-launcher']:
        run('cargo', 'build', '--manifest-path', desktop / 'Cargo.toml', '-p', package, '--features', 'native',
            '--bins', '--release', '--target', 'x86_64-unknown-none', cwd=dross)
    native = desktop / 'target/x86_64-unknown-none/release'
    version = re.search(r'pub const VERSION: u16 = (\d+);', (desktop / 'core/src/protocol.rs').read_text())[1]
    bin = f'/oscar/bin/{version}'
    grants = ' '.join(f'@/oscar/fonts/{n}=file/{n}' for n in FONTS)
    conf = (f"""native {bin}/oscar-session @{bin}/oscar-windowd=module/oscar-windowd @display=display @seat=input @launch=launcher
 %app=none %width=$display-width %height=$display-height %stride=$display-stride %format=$display-format %offset=0
native {bin}/oscar-launcher @launch=windowd @services=services {grants} %start=terminal
""").replace('\n %app', ' %app')
    selfhosted = dross / 'target/selfhost'
    disk = destination / 'disk.img'
    with tempfile.TemporaryDirectory() as tree:
        root = Path(tree)
        for folder in ['home', 'work/tmp', f'oscar/bin/{version}', 'oscar/fonts']:
            (root / folder).mkdir(parents=True)
        for name in ['oscar-session', 'oscar-windowd', 'oscar-launcher']:
            shutil.copy2(native / name, root / f'oscar/bin/{version}' / name)
        shutil.copy2(desktop / 'target/x86_64-unknown-linux-musl/release/oscar-term', root / f'oscar/bin/{version}/oscar-term')
        for name in FONTS:
            shutil.copy2(desktop / 'fonts' / name, root / 'oscar/fonts' / name)
        (root / 'oscar/desktop.conf').write_text(conf)
        (root / 'oscar/apps.conf').write_text('terminal oscar-term linux 760x500 - Terminal\n')
        shutil.copytree(dross / 'linux/selfhost/work', root / 'work', dirs_exist_ok=True)
        run(sys.executable, dross / 'linux/mkroot.py', disk, os.getenv('ROOT_MIB', '12288'), dross / 'target/linux/rootfs.tar',
            selfhosted / 'rust.tar', selfhosted / 'alpine-cc.tar', selfhosted / 'source', tree, stdout=subprocess.DEVNULL)
    rootfs = destination / 'empty.tar'
    with tarfile.open(rootfs, 'w', format=tarfile.USTAR_FORMAT):
        pass
    os.environ.setdefault('TIMEOUT', '7200')
    # The machine has to outlast the build.
    init_conf = destination / 'init.conf'
    init_conf.write_text((here / 'qemu-disk-init.conf').read_text().replace('sleep 160000', f"sleep {int(os.environ['TIMEOUT']) * 1000}"))
    run(sys.executable, dross / 'stage-image.py', '--out', destination, '--init-conf', init_conf, '--rootfs', rootfs,
        '--features', 'unix', f'--module=fsd={dross}/target/x86_64-unknown-none/release/fsd', cwd=dross, stdout=subprocess.DEVNULL)
    machine = NetworkedMachine(destination, ['-net', 'none', '-drive', f'if=none,id=stick,format=raw,file={disk}',
                                             '-device', 'usb-storage,bus=xhci.0,drive=stick'], memory=os.getenv('MEM', '16G'))
    log = lambda: machine.log.read_text(errors='replace')
    try:
        machine.until('the terminal', lambda: 'launcher: started oscar-term from disk' in log() or "didn't start" in log())
        if "didn't start" in log():
            raise SystemExit(f'selfhost failed: the terminal did not start; see {machine.log}')
        time.sleep(4)
        with socket.socket(socket.AF_UNIX) as connection:
            connection.connect(str(machine.monitor))
            def type_in(text):
                for key in typed_keys(text):
                    connection.sendall(f'sendkey {key}\n'.encode())
                    time.sleep(0.15)
            def command(name, text):
                """Runs a command in the terminal, which tells the log how it ended."""
                start = time.monotonic()
                type_in(f'{text}; echo STEP-{name} $? > /dev/console\n')
                ended = lambda: re.search(rf'STEP-{name} (\d+)', log())
                machine.until(name, ended)
                status = ended()[1]
                print(f'{name}: exit {status} in {time.monotonic() - start:.0f} s', flush=True)
                machine.shot(connection, name)
                if status != '0':
                    raise SystemExit(f'selfhost failed: {name} exited {status}; see {destination}/{name}.png')
            machine.shot(connection, 'desktop')
            command('rustc', 'cd /work; rustc hello.rs -o hello && ./hello')
            command('cargo', 'cd /work/nodeps; cargo build --offline && target/debug/nodeps')
            command('edit', 'cd /src/dross/desktop; sed -i s/Notepad/Homemade/ notepad/locale/en.mf2')
            command('build', 'cargo build --offline --release -p oscar-notepad --features app --target x86_64-unknown-none')
            command('install', f'cp target/x86_64-unknown-none/release/oscar-notepad {bin}/homemade && '
                               'echo homemade homemade native 560x420 files Homemade >> /oscar/apps.conf')
            machine.press(connection, 'meta_l-spc')
            time.sleep(2)
            type_in('homemade')
            time.sleep(1)
            machine.shot(connection, 'launcher')
            machine.press(connection, 'ret')
            machine.until('the program', lambda: 'launcher: started homemade from disk' in log() or "didn't start" in log())
            time.sleep(3)
            machine.shot(connection, 'window')
            type_in('typed on dross')
            time.sleep(1)
            machine.shot(connection, 'typed')
            machine.press(connection, 'meta_l-s')
            time.sleep(1)
            type_in('made')
            machine.press(connection, 'ret')
            time.sleep(3)
            machine.shot(connection, 'saved')
            connection.sendall(b'quit\n')
        machine.qemu.wait(timeout=30)
    finally:
        machine.qemu.kill()
    if 'launcher: started homemade from disk' not in log():
        raise SystemExit(f'selfhost failed: what was built did not start; see {machine.log}')
    opened = differing_pixels(destination / 'launcher.ppm', destination / 'window.ppm')
    typed = differing_pixels(destination / 'window.ppm', destination / 'typed.ppm')
    print(f'pixels: {opened} changed as the window opened, {typed} with typing')
    # 560x420 is 235200 pixels, and the launcher's window it replaces takes some.
    if opened < 100000 or typed < 100:
        raise SystemExit(f'selfhost failed: no window on the screen; see {destination}/window.png and typed.png')
    sbin = Path('/opt/homebrew/opt/e2fsprogs/sbin' if Path('/opt/homebrew/opt/e2fsprogs/sbin').is_dir() else '/usr/sbin')
    # Quit doesn't unmount: the journal has it.
    subprocess.run([sbin / 'e2fsck', '-fy', disk], capture_output=True)
    saved = subprocess.run([sbin / 'debugfs', '-R', 'cat /home/made', disk], capture_output=True).stdout
    if saved != b'typed on dross':
        raise SystemExit(f'selfhost failed: the program saved {saved!r}; see {destination}/saved.png')
    print('selfhost: ok')


def python():
    """Native MicroPython. Runs a script over the whole language and library, then one that fails and one that exits
    with a code, by what init sees. Then a prompt in the terminal, typed at, with what it writes read from outside."""
    destination = desktop / 'target/ui-python'
    destination.mkdir(parents=True, exist_ok=True)
    run(sys.executable, dross / 'user/python/build.py', stdout=subprocess.DEVNULL)
    build_trash()
    run('cargo', 'build', '--manifest-path', desktop / 'Cargo.toml', '-p', 'oscar-desktop-native', '--features', 'native',
        '--bins', '--release', '--target', 'x86_64-unknown-none', cwd=dross)
    run('cargo', 'build', '-p', 'fsd', '--release', '--target', 'x86_64-unknown-none', cwd=dross)
    native = desktop / 'target/x86_64-unknown-none/release'
    modules = [(n, native / n) for n in ['oscar-windowd', 'oscar-session', 'oscar-terminal']]
    modules.append(('fsd', dross / 'target/x86_64-unknown-none/release/fsd'))
    modules.append(('oscar-python', dross / 'target/micropython/cargo/x86_64-unknown-none/release/oscar-python'))
    modules.append(('NotoSans-Regular.ttf', desktop / 'fonts/NotoSans-Regular.ttf'))
    modules.append(('NotoSansMono-Regular.ttf', desktop / 'fonts/NotoSansMono-Regular.ttf'))
    rootfs = destination / 'empty.tar'
    with tarfile.open(rootfs, 'w', format=tarfile.USTAR_FORMAT):
        pass
    disk = destination / 'disk.img'
    sbin = Path('/opt/homebrew/opt/e2fsprogs/sbin' if Path('/opt/homebrew/opt/e2fsprogs/sbin').is_dir() else '/usr/sbin')
    debugfs = str(sbin / 'debugfs') if sbin.exists() else 'debugfs'
    with tempfile.TemporaryDirectory() as tree:
        tree = Path(tree)
        (tree / 'home').mkdir()
        (tree / 'secret.txt').write_text('secret')
        shutil.copy(dross / 'user/python/check.py', tree / 'home/check.py')
        shutil.copy(dross / 'user/python/helper.py', tree / 'home/helper.py')
        (tree / 'home/fails.py').write_text('raise ValueError("on purpose")')
        (tree / 'home/exits.py').write_text('import sys\nsys.exit(7)')
        run(sys.executable, dross / 'linux/mkroot.py', disk, 32, tree, stdout=subprocess.DEVNULL)
    subprocess.run([debugfs, '-w', '-R', 'symlink /home/link /secret.txt', str(disk)], capture_output=True, check=True)
    subprocess.run([debugfs, '-w', '-R', 'symlink /home/up /', str(disk)], capture_output=True, check=True)

    def boot(conf_text):
        conf = destination / 'init.conf'
        conf.write_text(conf_text)
        run(sys.executable, dross / 'stage-image.py', '--out', destination, '--init-conf', conf, '--rootfs', rootfs,
            '--features', 'unix', *[f'--module={name}={path}' for name, path in modules], cwd=dross, stdout=subprocess.DEVNULL)
        return NetworkedMachine(destination, ['-drive', f'if=none,id=stick,format=raw,file={disk}', '-device', 'usb-storage,bus=xhci.0,drive=stick'])

    head = '''channel disk
channel files
native usbd @disk=block
native fsd @disk=block @files=files %writable=1 %files-root=/home
'''
    for name, script, code in [('check', 'check.py', 0), ('failing', 'fails.py', 1), ('exiting', 'exits.py', 7)]:
        machine = boot(head + f'native-check oscar-python {code} {script} @files=files\nreboot\n')
        machine.until(f'the {name} script', lambda: 'all checks passed' in machine.log.read_text(errors='replace') or 'checks FAILED' in machine.log.read_text(errors='replace'))
        text = machine.log.read_text(errors='replace')
        shutil.copy(machine.log, destination / f'{name}.log')
        machine.qemu.wait(timeout=60)
        if 'init: all checks passed' not in text:
            for line in text.splitlines():
                if 'oscar-python' in line:
                    print(line[:170])
            raise SystemExit(f'the {name} script failed; see {destination}/{name}.log')
        if name == 'check' and 'python check: ok' not in text:
            raise SystemExit(f'no result from the check script; see {destination}/{name}.log')
        print(f'{name} script: exit {code}, as it should be')
    subprocess.run([debugfs, '-w', '-R', 'rm /home/result.txt', str(disk)], capture_output=True)

    machine = boot((here / 'qemu-python-init.conf').read_text())
    machine.until('the keyboard', lambda: 'input ready' in machine.log.read_text(errors='replace'))
    time.sleep(4)
    with socket.socket(socket.AF_UNIX) as connection:
        connection.connect(str(machine.monitor))
        machine.shot(connection, 'prompt')
        for line in ['2**100\n', 'import oscar\n', 'oscar.write("typed.txt", "typed " + str(6*7))\n', 'oscar.read("../secret.txt")\n', 'print(sum(range(101)))\n']:
            machine.press(connection, *typed_keys(line))
            time.sleep(1)
        time.sleep(2)
        machine.shot(connection, 'typed')
        connection.sendall(b'quit\n')
    machine.qemu.wait(timeout=30)
    wrote = subprocess.run([debugfs, '-R', 'cat /home/typed.txt', str(disk)], capture_output=True).stdout
    secret = subprocess.run([debugfs, '-R', 'cat /secret.txt', str(disk)], capture_output=True).stdout
    panicked = [line for line in machine.log.read_text(errors='replace').splitlines() if 'oscar-python' in line and ('panic' in line or 'fault' in line)]
    if wrote != b'typed 42' or secret != b'secret' or panicked:
        raise SystemExit(f'python failed: wrote {wrote!r}, secret {secret!r}, {panicked}; see {machine.log}')
    print('python: ok')


def six():
    """Six on a disk: opens files with Vim's keys, edits, saves and reopens, then the disk from outside. A script stays a script,
    a file with CRLF line endings keeps them, and one with no last line ending stays that way."""
    destination = desktop / 'target/ui-six'
    destination.mkdir(parents=True, exist_ok=True)
    run('cargo', 'build', '--manifest-path', desktop / 'Cargo.toml', '-p', 'oscar-six', '--features', 'app',
        '--bins', '--release', '--target', 'x86_64-unknown-none', cwd=dross)
    run('cargo', 'build', '-p', 'fsd', '--release', '--target', 'x86_64-unknown-none', cwd=dross)
    for package in ['oscar-desktop-native', 'oscar-launcher']:
        run('cargo', 'build', '--manifest-path', desktop / 'Cargo.toml', '-p', package, '--features', 'native',
            '--bins', '--release', '--target', 'x86_64-unknown-none', cwd=dross)
    native = desktop / 'target/x86_64-unknown-none/release'
    modules = [(n, native / n) for n in ['oscar-windowd', 'oscar-session', 'oscar-six', 'oscar-launcher']]
    modules.append(('fsd', dross / 'target/x86_64-unknown-none/release/fsd'))
    modules += [(n, desktop / 'fonts' / n) for n in FONTS]
    rootfs = destination / 'empty.tar'
    with tarfile.open(rootfs, 'w', format=tarfile.USTAR_FORMAT):
        pass
    disk = destination / 'disk.img'
    with tempfile.TemporaryDirectory() as tree:
        tree = Path(tree)
        (tree / 'home').mkdir()
        script = tree / 'home/run.sh'
        script.write_bytes(b'#!/bin/sh\necho one\necho two\n')
        script.chmod(0o755)
        (tree / 'home/dos.txt').write_bytes(b'first\r\nsecond\r\nthird')
        (tree / 'home/main.rs').write_bytes(b'// A comment.\nfn main() {\n    let x = "text";\n    println!("{x}");\n}\n')
        run(sys.executable, dross / 'linux/mkroot.py', disk, 32, tree, stdout=subprocess.DEVNULL)
    run(sys.executable, dross / 'stage-image.py', '--out', destination, '--init-conf', here / 'qemu-six-init.conf', '--rootfs', rootfs,
        '--features', 'unix', *[f'--module={name}={path}' for name, path in modules], cwd=dross, stdout=subprocess.DEVNULL)
    keys = ['pause', 'pause'] + typed_keys(':e main.rs\n') + ['pause', 'pause', 'shot-rust']
    # A second tab holds the script. `G` and `o` add a line, Visual mode copies a word over another, and it's saved and read again.
    keys += typed_keys(':tabnew run.sh\n') + ['pause', 'pause']
    keys += typed_keys('Goecho three') + ['esc', 'pause', 'shot-insert']
    keys += typed_keys('ggjwvey') + typed_keys('jwviw') + ['p', 'pause', 'shot-visual']
    keys += typed_keys(':w\n') + ['pause', 'pause'] + typed_keys(':e!\n') + ['pause', 'pause', 'shot-reopened']
    keys += typed_keys('Gyyp') + ['ctrl-a'] + typed_keys(':w\n') + ['pause', 'pause']
    # With a CRLF file, the same keys, and `gt` to go back through the tabs.
    keys += typed_keys('gt') + ['pause'] + typed_keys(':e dos.txt\n') + ['pause', 'pause']
    keys += typed_keys('jA!') + ['esc'] + typed_keys(':w\n') + ['pause', 'pause', 'shot-dos']
    # A file that isn't there yet, saved with Super-S.
    keys += typed_keys(':tabnew new.txt\n') + ['pause', 'pause'] + typed_keys('ihello') + ['esc', 'meta_l-s', 'pause', 'pause', 'shot-saved']
    log, status = boot_and_type(destination, disk, keys, ready='started oscar-six')
    for name in ['windows', 'rust', 'insert', 'visual', 'reopened', 'dos', 'saved', 'typed']:
        if (destination / f'{name}.ppm').exists():
            to_png(destination / f'{name}.ppm', destination / f'{name}.png')
    text = log.read_text(errors='replace')
    for line in text.splitlines():
        if 'launcher:' in line or 'oscar-six' in line or 'panic' in line:
            print(line[:170])
    debugfs = '/opt/homebrew/opt/e2fsprogs/sbin/debugfs' if Path('/opt/homebrew/opt/e2fsprogs/sbin/debugfs').exists() else 'debugfs'
    cat = lambda name: subprocess.run([debugfs, '-R', f'cat /home/{name}', str(disk)], capture_output=True).stdout
    mode = lambda name: re.search(r'Mode:\s+(\d+)', subprocess.run([debugfs, '-R', f'stat /home/{name}', str(disk)], capture_output=True, text=True).stdout)
    print('run.sh', repr(cat('run.sh')), mode('run.sh') and mode('run.sh')[1])
    print('dos.txt', repr(cat('dos.txt')))
    print('new.txt', repr(cat('new.txt')), mode('new.txt') and mode('new.txt')[1])
    wanted_script = b'#!/bin/sh\necho one\necho two\none three\none three\n'
    if cat('run.sh') != wanted_script:
        raise SystemExit(f'the script holds {cat("run.sh")!r}, not {wanted_script!r}; see {log}')
    if not mode('run.sh') or mode('run.sh')[1] != '0755':
        raise SystemExit(f'the script is mode {mode("run.sh")}; see {log}')
    if cat('dos.txt') != b'first\r\nsecond!\r\nthird':
        raise SystemExit(f'dos.txt holds {cat("dos.txt")!r}; see {log}')
    if cat('new.txt') != b'hello\n' or not mode('new.txt') or mode('new.txt')[1] != '0644':
        raise SystemExit(f'new.txt holds {cat("new.txt")!r}, mode {mode("new.txt")}; see {log}')
    if 'panic' in text:
        raise SystemExit(f'a panic; see {log}')
    print('six: ok')


def six_linux():
    """Six's helper on dross: a command in the terminal under the code and a place in its output, then Git and a language server,
    both small scripts in a Unix environment that say what the real ones would. Edits made by going where they point go to the disk."""
    destination = desktop / 'target/ui-six-linux'
    destination.mkdir(parents=True, exist_ok=True)
    environment = {**os.environ, 'CARGO_TARGET_X86_64_UNKNOWN_LINUX_MUSL_LINKER': 'rust-lld',
                   'CARGO_TARGET_X86_64_UNKNOWN_LINUX_MUSL_RUSTFLAGS': '-C link-self-contained=yes'}
    run('cargo', 'build', '--manifest-path', desktop / 'Cargo.toml', '--release', '--target', 'x86_64-unknown-linux-musl',
        '-p', 'six-run', '--features', 'app', env=environment)
    run('cargo', 'build', '--manifest-path', desktop / 'Cargo.toml', '-p', 'oscar-six', '--features', 'app',
        '--bins', '--release', '--target', 'x86_64-unknown-none', cwd=dross)
    run('cargo', 'build', '-p', 'fsd', '--release', '--target', 'x86_64-unknown-none', cwd=dross)
    for package in ['oscar-desktop-native', 'oscar-launcher']:
        run('cargo', 'build', '--manifest-path', desktop / 'Cargo.toml', '-p', package, '--features', 'native',
            '--bins', '--release', '--target', 'x86_64-unknown-none', cwd=dross)
    native = desktop / 'target/x86_64-unknown-none/release'
    musl = desktop / 'target/x86_64-unknown-linux-musl/release'
    unix = Path(os.environ['OSCAR_UNIX_MODULES'])
    modules = [(n, native / n) for n in ['oscar-windowd', 'oscar-session', 'oscar-six', 'oscar-launcher']]
    modules.append(('six-run', musl / 'six-run'))
    modules.append(('fsd', dross / 'target/x86_64-unknown-none/release/fsd'))
    modules += [(n, desktop / 'fonts' / n) for n in ['NotoSans-Regular.ttf', 'NotoSansMono-Regular.ttf']]
    # The Unix environment, with two programs of ours in it.
    rootfs = destination / 'rootfs.tar'
    shutil.copy(unix / 'rootfs.tar', rootfs)
    git = '#!/bin/sh\nprintf " M two.txt\\n?? three.txt\\n"\n'
    # Answers `initialize`, says what's wrong with main.rs, then waits for the pipe to close.
    body_ready = '{"jsonrpc":"2.0","id":1,"result":{}}'
    body_problem = ('{"jsonrpc":"2.0","method":"textDocument/publishDiagnostics","params":{"uri":"file:///home/main.rs","diagnostics":'
                    '[{"range":{"start":{"line":2,"character":4},"end":{"line":2,"character":5}},"severity":1,"message":"this is wrong"}]}}')
    language = ('#!/bin/sh\n'
                f"printf 'Content-Length: {len(body_ready)}\\r\\n\\r\\n%s' '{body_ready}'\n"
                f"printf 'Content-Length: {len(body_problem)}\\r\\n\\r\\n%s' '{body_problem}'\n"
                'cat > /dev/null\n')
    with tarfile.open(rootfs, 'a', format=tarfile.USTAR_FORMAT) as tar:
        for name, text in [('usr/local/bin/git', git), ('usr/local/bin/rust-analyzer', language)]:
            info = tarfile.TarInfo(name)
            info.size = len(text)
            info.mode = 0o755
            tar.addfile(info, io.BytesIO(text.encode()))
    disk = destination / 'disk.img'
    with tempfile.TemporaryDirectory() as tree:
        tree = Path(tree)
        (tree / 'home').mkdir()
        (tree / 'home/main.rs').write_bytes(b'fn main() {\n    let x = 1;\n    bad line;\n}\n')
        (tree / 'home/two.txt').write_bytes(b'two\n')
        (tree / 'home/three.txt').write_bytes(b'three\n')
        run(sys.executable, dross / 'linux/mkroot.py', disk, 32, tree, stdout=subprocess.DEVNULL)
    run(sys.executable, dross / 'stage-image.py', '--out', destination, '--init-conf', here / 'qemu-six-linux-init.conf', '--rootfs', rootfs,
        '--features', 'unix', *[f'--module={name}={path}' for name, path in modules], cwd=dross, stdout=subprocess.DEVNULL)
    keys = ['pause', 'pause'] + typed_keys(':set rundir=/\n') + typed_keys(':e main.rs\n') + ['pause', 'pause']
    # Runs in the terminal, and the place it prints is where `:cn` goes: column 13 of line 2 stands for a build's error.
    keys += typed_keys(":!echo 'error: oh'; echo '--> main.rs:2:13'\n") + ['pause', 'pause', 'pause', 'pause', 'shot-output']
    keys += typed_keys(':cn\n') + ['pause', 'pause'] + typed_keys('r2') + typed_keys(':w\n') + ['pause', 'pause', 'shot-placed']
    # A Git status names what changed, and Enter on one opens it.
    keys += typed_keys(':Git\n') + ['pause', 'pause', 'pause', 'pause', 'shot-git', 'ret', 'pause', 'pause', 'shot-git-open'] + typed_keys('Atwo') + ['esc'] + typed_keys(':w\n') + ['pause', 'pause']
    # With the language server on, what it says shows at the line and in its list.
    keys += typed_keys(':tabnew main.rs\n') + ['pause', 'pause'] + typed_keys(':set lsp\n') + typed_keys('ggx') + ['pause', 'pause', 'pause', 'pause', 'pause', 'shot-marked']
    keys += typed_keys(':Problems\n') + ['pause', 'pause', 'shot-problems', 'ret', 'pause', 'pause'] + typed_keys('x') + typed_keys(':w\n') + ['pause', 'pause', 'shot-end']
    log, status = boot_and_type(destination, disk, keys, ready='started oscar-six')
    for name in ['windows', 'output', 'placed', 'git', 'git-open', 'marked', 'problems', 'end', 'typed']:
        if (destination / f'{name}.ppm').exists():
            to_png(destination / f'{name}.ppm', destination / f'{name}.png')
    text = log.read_text(errors='replace')
    for line in text.splitlines():
        if 'launcher:' in line or 'oscar-six' in line or 'six-run' in line or 'panic' in line:
            print(line[:170])
    debugfs = '/opt/homebrew/opt/e2fsprogs/sbin/debugfs' if Path('/opt/homebrew/opt/e2fsprogs/sbin/debugfs').exists() else 'debugfs'
    cat = lambda name: subprocess.run([debugfs, '-R', f'cat /home/{name}', str(disk)], capture_output=True).stdout
    print('main.rs', repr(cat('main.rs')))
    print('two.txt', repr(cat('two.txt')))
    wanted = b'n main() {\n    let x = 2;\n    ad line;\n}\n'
    if cat('main.rs') != wanted:
        raise SystemExit(f'main.rs holds {cat("main.rs")!r}, not {wanted!r}; see {log}')
    if cat('two.txt') != b'twotwo\n':
        raise SystemExit(f'two.txt holds {cat("two.txt")!r}; see {log}')
    if 'panic' in text:
        raise SystemExit(f'a panic; see {log}')
    print('six and its helper: ok')


def six_source():
    """What Six is given through the broker: the directory code is in, what it gets where that isn't there, and what it gets from a boot
    image from before there was one. It's the edit on the disk that says which."""
    destination = desktop / 'target/ui-six-source'
    destination.mkdir(parents=True, exist_ok=True)
    run('cargo', 'build', '--manifest-path', desktop / 'Cargo.toml', '-p', 'oscar-six', '--features', 'app',
        '--bins', '--release', '--target', 'x86_64-unknown-none', cwd=dross)
    run('cargo', 'build', '-p', 'fsd', '--release', '--target', 'x86_64-unknown-none', cwd=dross)
    for package in ['oscar-desktop-native', 'oscar-launcher']:
        run('cargo', 'build', '--manifest-path', desktop / 'Cargo.toml', '-p', package, '--features', 'native',
            '--bins', '--release', '--target', 'x86_64-unknown-none', cwd=dross)
    native = desktop / 'target/x86_64-unknown-none/release'
    modules = [(n, native / n) for n in ['oscar-windowd', 'oscar-session', 'oscar-six', 'oscar-launcher']]
    modules.append(('fsd', dross / 'target/x86_64-unknown-none/release/fsd'))
    modules += [(n, desktop / 'fonts' / n) for n in FONTS]
    rootfs = destination / 'empty.tar'
    with tarfile.open(rootfs, 'w', format=tarfile.USTAR_FORMAT):
        pass
    debugfs = '/opt/homebrew/opt/e2fsprogs/sbin/debugfs' if Path('/opt/homebrew/opt/e2fsprogs/sbin/debugfs').exists() else 'debugfs'
    template = (here / 'qemu-six-source-init.conf').read_text()
    both = ' %source-root=/src'
    rule = 'source:files,'
    for name, conf, wanted in [
        ('given', template, 'src'),
        ('missing', template.replace(both, ' %source-root=/nothing'), 'home'),
        ('older', template.replace(both, '').replace(rule, ''), 'home'),
    ]:
        place = destination / name
        place.mkdir(exist_ok=True)
        disk = place / 'disk.img'
        with tempfile.TemporaryDirectory() as tree:
            tree = Path(tree)
            for folder in ['home', 'src']:
                (tree / folder).mkdir()
                (tree / folder / 'a.txt').write_bytes(b'one\n')
            run(sys.executable, dross / 'linux/mkroot.py', disk, 32, tree, stdout=subprocess.DEVNULL)
        init = place / 'init.conf'
        init.write_text(conf)
        run(sys.executable, dross / 'stage-image.py', '--out', place, '--init-conf', init, '--rootfs', rootfs,
            '--features', 'unix', *[f'--module={module}={path}' for module, path in modules], cwd=dross, stdout=subprocess.DEVNULL)
        keys = ['pause', 'pause'] + typed_keys(':e a.txt\n') + ['pause', 'pause'] + typed_keys('Atwo') + ['esc'] + typed_keys(':w\n') + ['pause', 'pause', 'shot-saved']
        log, status = boot_and_type(place, disk, keys, ready='started oscar-six')
        text = log.read_text(errors='replace')
        cat = lambda path: subprocess.run([debugfs, '-R', f'cat /{path}/a.txt', str(disk)], capture_output=True).stdout
        other = 'home' if wanted == 'src' else 'src'
        print(name, repr(cat(wanted)), repr(cat(other)))
        if cat(wanted) != b'onetwo\n' or cat(other) != b'one\n':
            raise SystemExit(f'{name}: {wanted}/a.txt holds {cat(wanted)!r} and {other}/a.txt {cat(other)!r}; see {log}')
        if 'panic' in text:
            raise SystemExit(f'{name}: a panic; see {log}')
    print('what six reaches: ok')


# Alpine packages only Git needs here, with the libraries they bring.
ONLY_GIT = ['git', 'libcurl', 'pcre2', 'libexpat', 'nghttp2-libs', 'c-ares', 'libidn2', 'libpsl', 'libunistring', 'brotli-libs', 'libssl3', 'libcrypto3',
            'ca-certificates-bundle']


def without_git(selfhosted, to):
    """alpine-cc.tar with nothing that came only for Git, as a machine that was given a compiler and no more has it."""
    gone = set()
    for apk in selfhosted.glob('*.apk'):
        if apk.name.rsplit('-', 2)[0] in ONLY_GIT:
            with tarfile.open(apk, 'r:gz', ignore_zeros=True) as packed:
                gone |= {member.name for member in packed if not member.isdir() and not member.name.startswith('.')}
    with tarfile.open(selfhosted / 'alpine-cc.tar') as source, tarfile.open(to, 'w', format=tarfile.PAX_FORMAT) as out:
        for member in source:
            if member.name not in gone:
                out.addfile(member, source.extractfile(member) if member.isfile() else None)
    if not gone:
        raise SystemExit('nothing to take out of alpine-cc.tar')


def deck_builder():
    """deck/build-desktop.py, for what it says a Deck's root and disk hold."""
    sys.path.insert(0, str(dross / 'deck'))
    spec = importlib.util.spec_from_file_location('deck_desktop', dross / 'deck/build-desktop.py')
    builder = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(builder)
    return builder


def deck_root(builder, selfhosted, to):
    """A root in memory like a Deck's: Mesa's files, BusyBox and links to the tools on the disk, without what only its GPU needs."""
    run(sys.executable, dross / 'deck/fetch-mesa.py')
    mesa = dross / 'target/deck-mesa/rootfs'
    busybox = dross / 'unix/target/src/busybox-1.37.0'
    names = []
    for name in builder.TOOL_TARS:
        with tarfile.open(selfhosted / name) as tools:
            names += tools.getnames()
    with tarfile.open(to, 'w', format=tarfile.USTAR_FORMAT) as tar:
        def data(name, content):
            info = tarfile.TarInfo(name)
            info.size = len(content)
            tar.addfile(info, io.BytesIO(content))
        for name in ['lib', 'usr']:
            tar.add(mesa / name, arcname=name)
        tar.add(busybox / 'busybox', arcname='bin/busybox')
        data('root/.profile', b'')
        data('etc/passwd', b'root:x:0:0:root:/root:/bin/sh\n')
        data('etc/group', b'root:x:0:\n')
        for name in (busybox / 'busybox.links').read_text().splitlines():
            info = tarfile.TarInfo(name.lstrip('/'))
            info.type, info.linkname, info.mode = tarfile.SYMTYPE, '/bin/busybox', 0o777
            tar.addfile(info)
        links = builder.tool_links(names, set(tar.getnames()))
        print(f'root: {len(links)} links to the disk', flush=True)
        for name, target in links.items():
            info = tarfile.TarInfo(name)
            info.type, info.linkname, info.mode = tarfile.SYMTYPE, target, 0o777
            tar.addfile(info)
        data('etc/ld-musl-x86_64.path', builder.tool_library_path())


def deck_stick(builder, selfhosted, to):
    """What deck/README.md says to unpack: the tool tars under tools/."""
    with tarfile.open(to, 'w', format=tarfile.PAX_FORMAT) as out:
        for name in builder.TOOL_TARS:
            with tarfile.open(selfhosted / name) as tar:
                for member in tar:
                    member.name = 'tools/' + member.name.removeprefix('./')
                    # A long name is in here too, and would win over the new one.
                    member.pax_headers = {}
                    if member.islnk():
                        member.linkname = 'tools/' + member.linkname.removeprefix('./')
                    out.addfile(member, tar.extractfile(member) if member.isfile() else None)


def six_real(shipping=False, deck=False):
    """Six with what it's for, on a root on disk: real Git, Cargo and rust-analyzer, all Linux programs, on a small project. Needs what
    linux/selfhost/run-test.sh needs. With `shipping`, the root has Rust and a compiler but no Git or rust-analyzer until tools/ship.py
    --tools has sent them over SSH, the same way twice, and the second time sends nothing. With `deck`, the root is in memory as a Deck's is, and
    the project and tools are on a disk at /data as deck/README.md says, with the CPU window server, as QEMU has no Deck's GPU."""
    if ACCEL != 'kvm':
        raise SystemExit('this needs KVM')
    destination = desktop / ('target/ui-six-deck' if deck else 'target/ui-six-real')
    destination.mkdir(parents=True, exist_ok=True)
    environment = {**os.environ, 'CARGO_TARGET_X86_64_UNKNOWN_LINUX_MUSL_LINKER': 'rust-lld',
                   'CARGO_TARGET_X86_64_UNKNOWN_LINUX_MUSL_RUSTFLAGS': '-C link-self-contained=yes'}
    run('cargo', 'build', '--manifest-path', desktop / 'Cargo.toml', '--release', '--target', 'x86_64-unknown-linux-musl',
        '-p', 'six-run', '--features', 'app', env=environment)
    run('cargo', 'build', '--manifest-path', desktop / 'Cargo.toml', '-p', 'oscar-six', '--features', 'app',
        '--bins', '--release', '--target', 'x86_64-unknown-none', cwd=dross)
    run('cargo', 'build', '-p', 'fsd', '--release', '--target', 'x86_64-unknown-none', cwd=dross)
    for package in ['oscar-desktop-native', 'oscar-launcher']:
        run('cargo', 'build', '--manifest-path', desktop / 'Cargo.toml', '-p', package, '--features', 'native',
            '--bins', '--release', '--target', 'x86_64-unknown-none', cwd=dross)
    native = desktop / 'target/x86_64-unknown-none/release'
    musl = desktop / 'target/x86_64-unknown-linux-musl/release'
    modules = [(n, native / n) for n in ['oscar-windowd', 'oscar-session', 'oscar-six', 'oscar-launcher']]
    modules.append(('six-run', musl / 'six-run'))
    modules.append(('fsd', dross / 'target/x86_64-unknown-none/release/fsd'))
    modules += [(n, desktop / 'fonts' / n) for n in ['NotoSans-Regular.ttf', 'NotoSansMono-Regular.ttf']]
    unix = Path(os.environ['OSCAR_UNIX_MODULES'])
    selfhosted = dross / 'target/selfhost'
    disk = destination / 'disk.img'
    sources = [unix / 'rootfs.tar', selfhosted / 'rust.tar', selfhosted / 'alpine-cc.tar', selfhosted / 'rust-analyzer.tar']
    conf = here / 'qemu-six-real-init.conf'
    network = ['-net', 'none']
    if shipping:
        without_git(selfhosted, destination / 'no-git.tar')
        sources = [unix / 'rootfs.tar', selfhosted / 'rust.tar', destination / 'no-git.tar']
        conf = here / 'qemu-six-ship-init.conf'
        modules += [(n, unix / n) for n in ['unix-nic', 'unix-netd']]
        key = destination / 'key'
        key.unlink(missing_ok=True)
        run('ssh-keygen', '-q', '-t', 'ed25519', '-N', '', '-f', key)
        with socket.socket() as probe:
            probe.bind(('127.0.0.1', 0))
            port = probe.getsockname()[1]
        network = ['-netdev', f'user,id=net0,hostfwd=tcp:127.0.0.1:{port}-:22', '-device', 'e1000,netdev=net0']
    if deck:
        builder = deck_builder()
        deck_stick(builder, selfhosted, destination / 'tools.tar')
        sources = [destination / 'tools.tar']
        conf = here / 'qemu-six-deck-init.conf'
    source = b'fn main() {\n    let x = ;\n    println!("{x}");\n}\n'
    with tempfile.TemporaryDirectory() as tree:
        tree = Path(tree)
        project = tree / 'src/hello'
        (project / 'src').mkdir(parents=True)
        (tree / 'tmp').mkdir()
        if shipping:
            (tree / 'root/.ssh').mkdir(parents=True)
            (tree / 'root/.ssh/authorized_keys').write_bytes((destination / 'key.pub').read_bytes())
            (tree / 'etc').mkdir()
            (tree / 'etc/six-ssh.sh').write_text('mkdir -p /etc/dropbear\ndropbearkey -t ed25519 -f /etc/dropbear/hostkey\nexec dropbear -F -s -r /etc/dropbear/hostkey -p 22\n')
        (project / 'Cargo.toml').write_text('[package]\nname = "hello"\nversion = "0.1.0"\nedition = "2024"\n')
        (project / 'src/main.rs').write_text('fn main() {}\n')
        (project / 'notes.txt').write_text('notes\n')
        for words in (['init', '-q', '.'], ['add', '.'], ['-c', 'user.name=six', '-c', 'user.email=six@example.com', 'commit', '-qm', 'first']):
            run('git', *words, cwd=project)
        (project / 'src/main.rs').write_bytes(source)
        (project / 'src/other.rs').write_text('fn broken( {\n')
        (project / 'new.txt').write_text('new\n')
        if deck:
            (tree / 'src/.config/six').mkdir(parents=True)
            (tree / 'src/.config/six/config.toml').write_text('rundir = "/data/src/hello"\n')
        run(sys.executable, dross / 'linux/mkroot.py', disk, os.getenv('ROOT_MIB', '8192'), *sources, tree, stdout=subprocess.DEVNULL)
    rootfs = destination / 'empty.tar'
    if deck:
        deck_root(builder, selfhosted, rootfs)
    else:
        with tarfile.open(rootfs, 'w', format=tarfile.USTAR_FORMAT):
            pass
    run(sys.executable, dross / 'stage-image.py', '--out', destination, '--init-conf', conf, '--rootfs', rootfs,
        '--features', 'unix', *[f'--module={name}={path}' for name, path in modules], cwd=dross, stdout=subprocess.DEVNULL)
    machine = NetworkedMachine(destination, [*network, '-drive', f'if=none,id=stick,format=raw,file={disk}',
                                             '-device', 'usb-storage,bus=xhci.0,drive=stick'], memory=os.getenv('MEM', '8G'))
    log = lambda: machine.log.read_text(errors='replace')
    def ship_tools():
        """Over SSH as tools/ship.py --tools does, twice. The machine's own says what it has before and after."""
        sys.path.insert(0, str(desktop / 'tools'))
        import ship
        ship.ssh_options = ['-F', '/dev/null', '-o', 'IdentitiesOnly=yes', '-o', 'IdentityAgent=none', '-i', str(key), '-p', str(port),
                            '-o', f'UserKnownHostsFile={destination}/known-hosts', '-o', 'ConnectTimeout=20']
        def up():
            return subprocess.run(ship.ssh_command('127.0.0.1', 'true'), capture_output=True).returncode == 0
        machine.until('SSH', up)
        have = lambda: subprocess.run(ship.ssh_command('127.0.0.1', 'export PATH=/usr/local/bin:/usr/bin:/bin; for tool in cargo gcc git rust-analyzer; do command -v $tool || echo no $tool; done; test -d /usr/libexec/git-core && echo git-core'),
                                      capture_output=True, text=True).stdout.split('\n')
        before = have()
        print('before', before, flush=True)
        if 'no git' not in before or 'no rust-analyzer' not in before or 'no cargo' in before or 'no gcc' in before:
            raise SystemExit('the root should start with Rust and a compiler, and without Git or rust-analyzer')
        started = time.monotonic()
        sent = ship.ship_tools('127.0.0.1')
        print(f'first run: {sent} paths in {time.monotonic() - started:.0f} s', flush=True)
        after = have()
        print('after', after, flush=True)
        versions = subprocess.run(ship.ssh_command('127.0.0.1', 'export PATH=/usr/local/bin:/usr/bin:/bin; git --version && rust-analyzer --version && git -C /src/hello status --short && wc -l /oscar/tools-added.txt'),
                                  capture_output=True, text=True)
        print(versions.stdout, versions.stderr, flush=True)
        if not sent or 'no git' in after or 'no rust-analyzer' in after or 'git-core' not in after or versions.returncode:
            raise SystemExit(f'the tools did not arrive whole; see {destination}')
        if ship.ship_tools('127.0.0.1') != 0:
            raise SystemExit('a second run sent something')
        print('second run sent nothing', flush=True)
    def marks(name):
        """How many red pixels are in the gutter's left edge, where a line with a problem has its bar."""
        head = (destination / f'{name}.ppm').read_bytes().split(b'\n', 3)
        width, _ = map(int, head[1].split())
        pixels = head[3]
        return sum(1 for y in range(90, 460) for x in range(81, 84)
                   if pixels[(y * width + x) * 3] > 140 and pixels[(y * width + x) * 3 + 1] < 90 and pixels[(y * width + x) * 3 + 2] < 90)
    try:
        machine.until('Six', lambda: 'started oscar-six' in log() or "didn't start" in log())
        if shipping:
            ship_tools()
        time.sleep(4)
        with socket.socket(socket.AF_UNIX) as connection:
            connection.connect(str(machine.monitor))
            def type_in(text):
                for key in typed_keys(text):
                    connection.sendall(f'sendkey {key}\n'.encode())
                    time.sleep(0.15)
            def until_marks(name, wanted):
                """Looks at the screen until the gutter has marks or hasn't, and says how long that took: it's up to the language server."""
                start = time.monotonic()
                def looks():
                    machine.shot(connection, name)
                    return bool(marks(name)) == wanted
                machine.until(name, looks)
                print(f'{name}: after {time.monotonic() - start:.0f} s', flush=True)
            # On a Deck's layout it's %source-path and the configuration file that say these.
            type_in(':e hello/src/main.rs\n' if deck else ':set rootdir=/src\n:set rundir=/src/hello\n:e hello/src/main.rs\n')
            time.sleep(3)
            machine.shot(connection, 'opened')
            if marks('opened'):
                raise SystemExit(f'marks before any language server; see {destination}')
            # Git's list, and Enter on its first row.
            type_in(':Git\n')
            time.sleep(15)
            machine.shot(connection, 'git')
            machine.press(connection, 'ret')
            time.sleep(2)
            machine.shot(connection, 'git-open')
            # A real build fails, and a place in what it says is where `:cn` goes.
            type_in(':!cargo build\n')
            time.sleep(45)
            machine.shot(connection, 'build')
            type_in(':cn\n')
            time.sleep(2)
            machine.shot(connection, 'placed')
            # The language server takes the same mistake from the file itself, and goes on hearing what's typed.
            type_in(':cclose\n:set lsp\nOa')
            machine.press(connection, 'esc')
            until_marks('marked', True)
            type_in(':Problems\n')
            time.sleep(2)
            machine.shot(connection, 'problems')
            machine.press(connection, 'esc')
            time.sleep(1)
            # Taking the mistakes away clears the marks, and then it builds and runs.
            type_in('ddf;i1')
            machine.press(connection, 'esc')
            type_in(':w\n')
            until_marks('fixed', False)
            type_in(':!cargo run\n')
            time.sleep(45)
            machine.shot(connection, 'ran')
            # A mistake only rustc can see, using what's moved: on a save, rust-analyzer runs `cargo check`, and what it says marks the line.
            type_in(':cclose\nOlet s = String::new(); drop(s); drop(s);')
            machine.press(connection, 'esc')
            # Clear first, as it's only half typed that its own parsing minds, so that a mark after this is from the check.
            time.sleep(5)
            until_marks('unchecked', False)
            type_in(':w\n')
            until_marks('checked', True)
            type_in('dd:w\n')
            until_marks('clear', False)
            # Far more than a pipe holds, with the mistake at its very end: all of it has to reach the server, in order. Not saved.
            # In comments, to be about the pipe rather than how rust-analyzer takes that many items.
            type_in('Go// A line of about this length, many times.')
            machine.press(connection, 'esc')
            type_in('yy4000pGoconst B: u8 = ;')
            machine.press(connection, 'esc')
            machine.shot(connection, 'big')
            until_marks('big-marked', True)
            # A file that's in no crate: says what rust-analyzer does with one, and nothing depends on it.
            type_in(':e! hello/src/main.rs\n:e hello/src/other.rs\n')
            time.sleep(30)
            machine.shot(connection, 'other')
            print('a file in no crate: marks', marks('other'), flush=True)
            connection.sendall(b'quit\n')
        machine.qemu.wait(timeout=30)
    finally:
        machine.qemu.kill()
    text = log()
    for line in text.splitlines():
        if 'launcher:' in line or 'oscar-six' in line or 'six-run' in line or 'panic' in line:
            print(line[:170])
    debugfs = '/opt/homebrew/opt/e2fsprogs/sbin/debugfs' if Path('/opt/homebrew/opt/e2fsprogs/sbin/debugfs').exists() else 'debugfs'
    main_rs = subprocess.run([debugfs, '-R', 'cat /src/hello/src/main.rs', str(disk)], capture_output=True).stdout
    built = subprocess.run([debugfs, '-R', 'stat /src/hello/target/debug/hello', str(disk)], capture_output=True, text=True).stdout
    print('main.rs', repr(main_rs))
    print('built', 'Inode' in built)
    wanted = b'fn main() {\n    let x = 1;\n    println!("{x}");\n}\n'
    if main_rs != wanted or 'Inode' not in built:
        raise SystemExit(f'main.rs holds {main_rs!r}, or nothing was built; see {destination}')
    if 'panic' in text:
        raise SystemExit(f'a panic; see {machine.log}')
    print('six with real programs, on the layout of a Deck: ok' if deck else 'six with real programs, sent by ship.py: ok' if shipping else 'six with real programs: ok')


def six_cost():
    """What a key costs in Six, in its native build: oscar-six-cost prints it. Compare with the host's `six_cost` example."""
    destination = desktop / 'target/ui-six-cost'
    destination.mkdir(parents=True, exist_ok=True)
    run('cargo', 'build', '--manifest-path', desktop / 'Cargo.toml', '-p', 'oscar-six', '--features', 'app',
        '--bins', '--release', '--target', 'x86_64-unknown-none', cwd=dross)
    native = desktop / 'target/x86_64-unknown-none/release'
    rootfs = destination / 'empty.tar'
    with tarfile.open(rootfs, 'w', format=tarfile.USTAR_FORMAT):
        pass
    fonts = ['NotoSans-Regular.ttf', 'NotoSansMono-Regular.ttf']
    conf = destination / 'init.conf'
    conf.write_text('native-check oscar-six-cost 0 ' + ' '.join(f'@module/{n}=file/{n}' for n in fonts) + '\nreboot\n')
    modules = [('oscar-six-cost', native / 'oscar-six-cost')] + [(n, desktop / 'fonts' / n) for n in fonts]
    run(sys.executable, dross / 'stage-image.py', '--out', destination, '--init-conf', conf, '--rootfs', rootfs,
        '--features', '', *[f'--module={name}={path}' for name, path in modules], cwd=dross, stdout=subprocess.DEVNULL)
    log, status = boot_and_type(destination, None, [], ready='never')
    text = log.read_text(errors='replace')
    for line in text.splitlines():
        if 'oscar-six-cost' in line or 'all checks' in line or 'panic' in line:
            print(line[:170])
    if 'oscar-six-cost exited with Ok(0)' not in text:
        raise SystemExit(f'failed: QEMU status {status}; see {log}')


def keyboard():
    """Typing through the USB seat on each layout, into the form's name field: Arabic with lam and alef from one key and a
    shortcut by where its Latin letter is, US dead keys with right Alt, the test composer, and a held key repeating."""
    base = (here / 'qemu-init.conf').read_text()
    out.mkdir(parents=True, exist_ok=True)
    arabic = ['tab', 's', 'b', 'meta_l-a', 'meta_l-c', 'end', 'meta_l-v', 'meta_l-shift-spc', 's']
    dead = ['tab', 'apostrophe', 'e', 'apostrophe', 'b', 'shift-apostrophe', 'a', 'alt_r-o']
    composed = ['tab', 'k', 'a', 'n', 'a', 'shot-composing', 'spc', 'h', 'o', 'esc', 'n', 'o', 'ret']
    cases = [
        ('ar,us', arabic, lambda name: name == 'سلاسلاs'),
        ('us-intl', dead, lambda name: name == "é'bäó"),
        ('test-composer', composed, lambda name: name == 'かなの'),
        ('us', ['tab', 'a 1000'], lambda name: name.startswith('aaaaa') and set(name) == {'a'}),
    ]
    failures = []
    for layout, keys, wanted in cases:
        destination = desktop / f'target/ui-keyboard-{layout.replace(",", "-")}'
        destination.mkdir(parents=True, exist_ok=True)
        conf = destination / 'init.conf'
        conf.write_text(base.replace('native oscar-session ', f'native oscar-session %layout={layout} '))
        loader = image(conf, destination)
        esp = destination / 'esp'
        shutil.rmtree(esp, ignore_errors=True)
        (esp / 'EFI/BOOT').mkdir(parents=True)
        shutil.copy2(loader, esp / 'EFI/BOOT/BOOTX64.EFI')
        code, variables = firmware()
        shutil.copy2(variables, destination / 'vars.fd')
        log = destination / 'qemu.log'
        monitor = destination / 'monitor.sock'
        monitor.unlink(missing_ok=True)
        log.write_text('')
        threading.Thread(target=driver, args=(log, monitor, 'uicheck: windows open', keys), daemon=True).start()
        with log.open('w') as stream:
            status = subprocess.run(
                ['timeout', os.getenv('TIMEOUT', '200'), 'qemu-system-x86_64', '-machine', 'q35,i8042=off', '-accel', ACCEL,
                 '-cpu', 'IvyBridge,+x2apic', '-smp', os.getenv('SMP', '4'), '-m', '2G', '-device', 'intel-iommu,intremap=off',
                 '-drive', f'if=pflash,format=raw,readonly=on,file={code}', '-drive', f'if=pflash,format=raw,file={destination}/vars.fd',
                 '-drive', f'format=raw,file=fat:rw:{esp}', '-device', 'isa-debug-exit,iobase=0xf4,iosize=4',
                 '-device', 'qemu-xhci,id=xhci', '-device', 'usb-kbd,bus=xhci.0,usb_version=1', '-device', 'usb-mouse,bus=xhci.0',
                 '-monitor', f'unix:{monitor},server,nowait', '-serial', 'stdio', '-display', 'none', '-no-reboot', '-net', 'none'],
                stdout=stream, stderr=subprocess.STDOUT).returncode
        text = log.read_bytes().decode(errors='replace')
        found = re.search(r'uicheck: form name Some\("(.*)"\)', text)
        name = found.group(1) if found else None
        print(f'keyboard {layout}: name {name!r}, QEMU status {status}')
        if status != 33 or 'panic' in text or name is None or not wanted(name):
            failures.append(layout)
    for name in ['composing', 'typed']:
        path = out / f'{name}.ppm'
        if path.exists():
            to_png(path, out / f'{name}.png')
    if failures:
        raise SystemExit(f'keyboard failed on {failures}; see {desktop}/target/ui-keyboard-*/qemu.log')
    print('keyboard: ok')


def catalog(image_dir, platform):
    """An x86 desktop image's own launcher, list and programs (`cargo xtask image deck|indite` output), under the CPU
    window server: the launcher must list exactly the catalog's apps for the platform (desktop/APPS.md). Its resource
    service runs as the graph runs it, and Scrawl starts with its fonts and word list from there."""
    sys.path.insert(0, str(desktop / 'tools'))
    import app_catalog
    destination = desktop / f'target/catalog-qemu-{platform}'
    shutil.rmtree(destination, ignore_errors=True)
    (destination / 'from-image').mkdir(parents=True)
    run(desktop / 'fonts/fetch.sh')
    run('cargo', 'build', '--manifest-path', desktop / 'Cargo.toml', '-p', 'oscar-desktop-native', '--features', 'native',
        '--bins', '--release', '--target', 'x86_64-unknown-none', cwd=dross)
    import desktop_graph
    entries = app_catalog.image_entries(image_dir)
    if 'launcher-programs.pack' in entries:
        # The launcher's programs come in its pack (desktop_graph.launcher_packs), as app_catalog.check reads them.
        import desktop_graph
        entries = {**desktop_graph.unpack(entries['launcher-programs.pack']), **entries}
    # The launcher's programs come in its pack (desktop_graph.launcher_packs); this launcher gets them one by one.
    if desktop_graph.PROGRAMS_PACK in entries:
        entries = {**desktop_graph.unpack(entries[desktop_graph.PROGRAMS_PACK]), **entries}
    shipped = app_catalog.platform(platform, {'browser'} if 'oscar-browser-window' in entries else ())
    modules = [(n, desktop / 'target/x86_64-unknown-none/release' / n) for n in ['oscar-windowd', 'oscar-session']]
    for name in sorted(shipped.programs | {'oscar-launcher', 'apps.conf'}):
        (destination / 'from-image' / name).write_bytes(entries[name])
        modules.append((name, destination / 'from-image' / name))
    modules += [(name, desktop / 'fonts' / name) for name in FONTS]
    (destination / 'resources.pack').write_bytes(desktop_graph.resources_pack())
    modules.append(('resources.pack', destination / 'resources.pack'))
    grants = ' '.join(f'@module/{n}=module/{n}' for n in sorted(shipped.programs))
    fonts = ' '.join(f'@module/{n}=file/{n}' for n in FONTS)
    # The browser opens from the launcher's search and loads its blank page on the CPU: QEMU gives programs no GPU,
    # and no network here. Its assets as the image's launcher checks them (the image's own CA bundle).
    browser = 'oscar-browser-window' in shipped.programs
    browser_words = ''
    if browser:
        import browser_input
        browser_words = browser_input.launcher_words() + ' %gpu-software=1'
    conf = destination / 'init.conf'
    # The resource service as desktop_graph runs it, and a broker for the launcher's view of it.
    conf.write_text('channel launch\nchannel seat\nchannel services\nchannel resourcesadmin\n'
                    'broker @services=view/desktop %rules/desktop=desktop/resources:resources @resourcesadmin=admin/resources\n'
                    f'service oscar-resourced @resourcesadmin=admin @module/resources.pack=pack {fonts}\n'
                    'native usbd @seat=seat %width=$display-width %height=$display-height\n'
                    'native oscar-session @module/oscar-windowd=module/oscar-windowd @display=display @seat=input @launch=launcher '
                    '%app=none %width=$display-width %height=$display-height %stride=$display-stride %format=$display-format\n'
                    f'native oscar-launcher @launch=windowd @services=services @module/apps.conf=apps {grants} {fonts} {browser_words} %start=scrawl\n'
                    'sleep 60000\nreboot\n')
    rootfs = destination / 'empty.tar'
    with tarfile.open(rootfs, 'w', format=tarfile.USTAR_FORMAT):
        pass
    run(sys.executable, dross / 'stage-image.py', '--out', destination, '--init-conf', conf, '--rootfs', rootfs,
        '--features', '', *[f'--module={name}={path}' for name, path in modules], cwd=dross, stdout=subprocess.DEVNULL)
    os.environ.setdefault('TIMEOUT', '90')
    keys = ['meta_l-spc', 'pause', 'pause', 'shot-launcher']
    if browser:
        os.environ['TIMEOUT'] = str(max(int(os.environ['TIMEOUT']), 150))
        keys += typed_keys('browser\n') + ['pause'] * 30 + ['shot-browser']
    log, status = boot_and_type(destination, None, keys, ready='launcher: lists')
    if (destination / 'launcher.ppm').exists():
        to_png(destination / 'launcher.ppm', destination / 'launcher.png')
    text = log.read_text(errors='replace')
    for line in text.splitlines():
        if 'launcher:' in line or 'resourced:' in line or 'panic' in line:
            print(line[:200])
    problems = app_catalog.check_log(platform, text, {'browser'} if 'oscar-browser-window' in entries else ())
    # Scrawl got its fonts and its word list from the resource service, and the launcher passed it none.
    for wanted in ['resourced: serving', 'resourced: shares fonts/', 'resourced: shares words/en.txt']:
        if wanted not in text:
            problems.append(f'the log lacks `{wanted}`')
    if 'no fonts' in text:
        problems.append('a program had no fonts')
    if browser:
        if (destination / 'browser.ppm').exists():
            to_png(destination / 'browser.ppm', destination / 'browser.png')
        if 'launcher: started oscar-browser-window supervised' not in text or 'browser: load=Complete' not in text:
            problems.append('the browser did not open its page from the launcher')
        if 'panicked' in text:
            problems.append('a program panicked')
    print('status', status, 'screenshot', destination / 'launcher.png')
    if problems:
        raise SystemExit('; '.join(problems))
    print(f'catalog: the {platform} image\'s launcher listed the catalog\'s apps under {ACCEL}')


def main():
    if '--catalog' in sys.argv:
        at = sys.argv.index('--catalog')
        return catalog(Path(sys.argv[at + 1]), sys.argv[at + 2])
    if '--keyboard' in sys.argv:
        return keyboard()
    if '--six' in sys.argv:
        return six()
    if '--six-source' in sys.argv:
        return six_source()
    if '--six-real' in sys.argv:
        return six_real()
    if '--six-ship' in sys.argv:
        return six_real(shipping=True)
    if '--six-deck' in sys.argv:
        return six_real(deck=True)
    if '--six-cost' in sys.argv:
        return six_cost()
    if '--six-linux' in sys.argv:
        return six_linux()
    if '--trash' in sys.argv:
        return trash()
    if '--python' in sys.argv:
        return python()
    if '--disk-desktop' in sys.argv:
        return disk_desktop()
    if '--selfhost' in sys.argv:
        return selfhost()
    if '--services' in sys.argv:
        return services()
    if '--chat-network' in sys.argv:
        return chat_network()
    if '--play' in sys.argv:
        return play()
    if '--apps' in sys.argv:
        return apps()
    if '--power-lock' in sys.argv:
        return power(lock=True)
    if '--power' in sys.argv:
        return power()
    if '--scrawl' in sys.argv:
        return scrawl()
    if '--webb3-files' in sys.argv:
        return webb3_files()
    if '--webb3-files-tls' in sys.argv:
        return webb3_files(tls=True)
    if '--controls' in sys.argv:
        return controls()
    if '--webb3' in sys.argv:
        return webb3()
    if '--webb3-tls' in sys.argv:
        return webb3('good')
    if '--webb3-untrusted' in sys.argv:
        return webb3('other')
    if '--webb3-servers' in sys.argv:
        return webb3('good', switch=True)
    if '--webb3-disk' in sys.argv:
        return webb3_disk()
    if '--webb3-net' in sys.argv:
        return webb3_net()
    if '--webb3-net-tls' in sys.argv:
        return webb3_net(tls=True)
    if '--webb3-net-proxy' in sys.argv:
        return webb3_net(tls=True, proxy=True)
    # With --chat, the real chat program, with no server to reach. With --demo, the demo beside
    # Doom, with a short hold. Otherwise the toolkit check.
    chat = '--chat' in sys.argv
    demo = '--demo' in sys.argv
    conf = here / ('qemu-chat-init.conf' if chat else 'qemu-demo-init.conf' if demo else 'qemu-init.conf')
    loader = image(conf, out, chat_gui=chat, demo=demo)
    esp = out / 'esp'
    shutil.rmtree(esp, ignore_errors=True)
    (esp / 'EFI/BOOT').mkdir(parents=True)
    shutil.copy2(loader, esp / 'EFI/BOOT/BOOTX64.EFI')
    code, variables = firmware()
    shutil.copy2(variables, out / 'vars.fd')
    log = out / 'qemu.log'
    monitor = out / 'monitor.sock'
    monitor.unlink(missing_ok=True)
    log.write_text('')
    mark, keys = ('input ready', ['t', 'y', 'p', 'e', 'd']) if chat else ('uicheck: windows open', KEYS)
    if demo:
        mark, keys = 'demo: windows open', ['h', 'i', 'alt-tab', 'alt-tab', 'o', 'k', 'ret']
    desktop_shell = '--desktop-shell' in sys.argv
    threading.Thread(target=desktop_driver if desktop_shell else driver, args=(log, monitor, mark, keys), daemon=True).start()
    with log.open('w') as stream:
        status = subprocess.run(
            ['timeout', os.getenv('TIMEOUT', '400'), 'qemu-system-x86_64', '-machine', 'q35,i8042=off', '-accel', ACCEL,
             '-cpu', 'IvyBridge,+x2apic', '-smp', os.getenv('SMP', '4'), '-m', '2G', '-device', 'intel-iommu,intremap=off',
             '-drive', f'if=pflash,format=raw,readonly=on,file={code}', '-drive', f'if=pflash,format=raw,file={out}/vars.fd',
             '-drive', f'format=raw,file=fat:rw:{esp}', '-device', 'isa-debug-exit,iobase=0xf4,iosize=4',
             '-device', 'qemu-xhci,id=xhci', '-device', 'usb-kbd,bus=xhci.0,usb_version=1', '-device', 'usb-mouse,bus=xhci.0',
             '-monitor', f'unix:{monitor},server,nowait', *(['-qmp', f'unix:{monitor}.qmp,server=on,wait=off'] if desktop_shell else []),
             '-serial', 'stdio', '-display', 'none', '-no-reboot', '-net', 'none'],
            stdout=stream, stderr=subprocess.STDOUT).returncode
    text = log.read_text(errors='replace')
    for line in text.splitlines():
        if 'uicheck' in line or 'demo:' in line or 'oscar-chat' in line or 'panic' in line or 'all checks' in line or 'FAILED' in line:
            print(line[:170])
    for name in ['windows', 'typed', 'switcher', 'taskbar']:
        if (out / f'{name}.ppm').exists():
            to_png(out / f'{name}.ppm', out / f'{name}.png')
    if demo:
        if status != 33 or 'demo: ended Ok' not in text or 'panic' in text:
            raise SystemExit(f'demo failed: QEMU status {status}; see {log}')
        return
    if chat:
        wanted = ['init: all checks passed']
        if status != 33 or missing_any(text, wanted) or 'panic' in text:
            raise SystemExit(f'chat failed: QEMU status {status}; see {log}')
        return
    wanted = ['uicheck: ok', 'uicheck: requests [Send("ok")]', 'uicheck: form name Some("hi")', 'init: all checks passed']
    if desktop_shell:
        wanted[2] = 'uicheck: form name Some("hij")'
        if color_pixels('switcher', (536, 352, 744, 448), bytes.fromhex('f3c54d')) < 1000:
            raise SystemExit('Meta-Tab overlay did not appear while Meta was held')
    missing = missing_any(text, wanted)
    if status != 33 or missing:
        raise SystemExit(f'toolkit check failed: QEMU status {status}, missing {missing}; see {log}')
    # The form is in Arabic, on top: its yellow title tab is at the right of its title bar, and none is on the left.
    tab = bytes.fromhex('f3c54d')
    bar = 94 + 3, 94 + 21
    right, left = color_pixels('windows', (528, bar[0], 612, bar[1]), tab), color_pixels('windows', (150, bar[0], 500, bar[1]), tab)
    if right < 300 or left:
        raise SystemExit(f'the form title bar is not mirrored: {right} tab pixels on the right, {left} on the left; see {out}/windows.png')


if __name__ == '__main__':
    main()
