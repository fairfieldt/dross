#!/usr/bin/env python3
"""Boots the toolkit check on dross in QEMU, types on the emulated keyboard and checks where the text went."""
import os, shutil, socket, struct, subprocess, sys, tarfile, threading, time, zlib
from pathlib import Path

here = Path(__file__).resolve().parent
desktop = here.parent
dross = desktop.parent
out = desktop / 'target/ui-qemu'
FONTS = ['NotoSans-Regular.ttf', 'NotoSansMono-Regular.ttf', 'NotoSansArabic-Regular.ttf', 'NotoSansHebrew-Regular.ttf',
         'NotoSansDevanagari-Regular.ttf', 'NotoSansThai-Regular.ttf']
# Focus starts on the newest window, the form. Alt-Tab goes on to Trash, then to the chat window.
KEYS = ['tab', 'h', 'i', 'alt-tab', 'alt-tab', 'o', 'k', 'ret']


def run(*args, **kwargs):
    subprocess.run([str(a) for a in args], check=True, **kwargs)


def image(init_conf, destination, extra=(), chat_gui=False):
    run(desktop / 'fonts/fetch.sh')
    if chat_gui:
        environment = {**os.environ, 'CARGO_TARGET_X86_64_UNKNOWN_LINUX_MUSL_LINKER': 'rust-lld',
                       'CARGO_TARGET_X86_64_UNKNOWN_LINUX_MUSL_RUSTFLAGS': '-C link-self-contained=yes'}
        run('cargo', 'build', '--manifest-path', desktop / 'Cargo.toml', '--release', '--target', 'x86_64-unknown-linux-musl',
            '-p', 'oscar-chat', '--features', 'gui', env=environment)
    run('cargo', 'build', '--manifest-path', desktop / 'Cargo.toml', '-p', 'oscar-ui-native', '--features', 'native',
        '--bins', '--release', '--target', 'x86_64-unknown-none', cwd=dross)
    run('cargo', 'build', '--manifest-path', desktop / 'Cargo.toml', '-p', 'oscar-desktop-native', '--features', 'native',
        '--bins', '--release', '--target', 'x86_64-unknown-none', cwd=dross)
    destination.mkdir(parents=True, exist_ok=True)
    rootfs = destination / 'empty.tar'
    with tarfile.open(rootfs, 'w', format=tarfile.USTAR_FORMAT):
        pass
    native = desktop / 'target/x86_64-unknown-none/release'
    modules = [(name, native / name) for name in ['oscar-uicheck', 'oscar-windowd', 'oscar-session', 'trash']]
    if chat_gui:
        modules.append(('oscar-chat-gui', desktop / 'target/x86_64-unknown-linux-musl/release/oscar-chat-gui'))
    modules.append(('NotoSansCJKjp-Regular.otf', desktop / 'target/fonts/NotoSansCJKjp-Regular.otf'))
    modules += [(name, desktop / 'fonts' / name) for name in FONTS]
    modules += list(extra)
    run(sys.executable, dross / 'stage-image.py', '--out', destination, '--init-conf', init_conf, '--rootfs', rootfs,
        '--features', '', *[f'--module={name}={path}' for name, path in modules], cwd=dross, stdout=subprocess.DEVNULL)
    return destination / 'BOOTX64.EFI'


def firmware():
    for directory in ['/opt/homebrew/share/qemu', '/usr/local/share/qemu', '/usr/share/qemu', '/usr/share/OVMF']:
        for code, variables in [('edk2-x86_64-code.fd', 'edk2-i386-vars.fd'), ('OVMF_CODE.fd', 'OVMF_VARS.fd')]:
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
            send(f'sendkey {key}')
            time.sleep(0.8)
        time.sleep(1.5)
        send(f'screendump {out}/typed.ppm')
        time.sleep(1)


def main():
    # With --chat, the real chat program, with no server to reach. Otherwise the toolkit check.
    chat = '--chat' in sys.argv
    conf = here / ('qemu-chat-init.conf' if chat else 'qemu-init.conf')
    loader = image(conf, out, chat_gui=chat)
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
    threading.Thread(target=driver, args=(log, monitor, mark, keys), daemon=True).start()
    with log.open('w') as stream:
        status = subprocess.run(
            ['timeout', os.getenv('TIMEOUT', '400'), 'qemu-system-x86_64', '-machine', 'q35,i8042=off', '-accel', 'tcg,thread=multi',
             '-cpu', 'IvyBridge,+x2apic', '-smp', os.getenv('SMP', '4'), '-m', '2G', '-device', 'intel-iommu,intremap=off',
             '-drive', f'if=pflash,format=raw,readonly=on,file={code}', '-drive', f'if=pflash,format=raw,file={out}/vars.fd',
             '-drive', f'format=raw,file=fat:rw:{esp}', '-device', 'isa-debug-exit,iobase=0xf4,iosize=4',
             '-device', 'qemu-xhci,id=xhci', '-device', 'usb-kbd,bus=xhci.0,usb_version=1', '-device', 'usb-mouse,bus=xhci.0',
             '-monitor', f'unix:{monitor},server,nowait', '-serial', 'stdio', '-display', 'none', '-no-reboot', '-net', 'none'],
            stdout=stream, stderr=subprocess.STDOUT).returncode
    text = log.read_text(errors='replace')
    for line in text.splitlines():
        if 'uicheck' in line or 'oscar-chat' in line or 'panic' in line or 'all checks' in line or 'FAILED' in line:
            print(line[:170])
    for name in ['windows', 'typed']:
        if (out / f'{name}.ppm').exists():
            to_png(out / f'{name}.ppm', out / f'{name}.png')
    if chat:
        wanted = ['init: all checks passed']
        if status != 33 or missing_any(text, wanted) or 'panic' in text:
            raise SystemExit(f'chat failed: QEMU status {status}; see {log}')
        return
    wanted = ['uicheck: ok', 'uicheck: requests [Send("ok")]', 'uicheck: form name Some("hi")', 'init: all checks passed']
    missing = missing_any(text, wanted)
    if status != 33 or missing:
        raise SystemExit(f'toolkit check failed: QEMU status {status}, missing {missing}; see {log}')


if __name__ == '__main__':
    main()
