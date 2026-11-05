#!/usr/bin/env python3
"""Boots the text corpus check on dross in QEMU from an isolated image. Never touches target/esp."""
import os, shutil, socket, subprocess, sys, tarfile, threading, time
from pathlib import Path
ACCEL = 'kvm' if os.access('/dev/kvm', os.W_OK) else 'tcg,thread=multi'

here = Path(__file__).resolve().parent
desktop = here.parent
dross = desktop.parent
out = desktop / 'target/text-qemu'
FONTS = ['NotoEmoji-Regular.ttf', 'NotoSansSymbols2-Regular.ttf', 'NotoSans-Regular.ttf', 'NotoSansMono-Regular.ttf', 'NotoSansArabic-Regular.ttf', 'NotoSansHebrew-Regular.ttf',
         'NotoSansDevanagari-Regular.ttf', 'NotoSansThai-Regular.ttf']


def run(*args, **kwargs):
    subprocess.run([str(a) for a in args], check=True, **kwargs)


def image(init_conf, destination, extra=()):
    run(desktop / 'fonts/fetch.sh')
    run('cargo', 'build', '--manifest-path', desktop / 'Cargo.toml', '-p', 'oscar-text-native', '--features', 'native',
        '--bins', '--release', '--target', 'x86_64-unknown-none', cwd=dross)
    destination.mkdir(parents=True, exist_ok=True)
    rootfs = destination / 'empty.tar'
    with tarfile.open(rootfs, 'w', format=tarfile.USTAR_FORMAT):
        pass
    modules = [('oscar-textcheck', desktop / 'target/x86_64-unknown-none/release/oscar-textcheck'),
               ('NotoSansCJKjp-Regular.otf', desktop / 'target/fonts/NotoSansCJKjp-Regular.otf')]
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


def input_fixture(log, monitor):
    """init requires usbd's keyboard and mouse report under a hypervisor, as in run-qemu.sh."""
    for _ in range(3000):
        time.sleep(0.1)
        if log.exists() and 'usbd: input ready' in log.read_text(errors='replace'):
            break
    else:
        return
    with socket.socket(socket.AF_UNIX) as connection:
        connection.connect(str(monitor))
        for command in ['sendkey a', 'sendkey b', 'mouse_move 20 10', 'mouse_button 1', 'mouse_button 0']:
            time.sleep(0.3)
            connection.sendall(command.encode() + b'\n')
        time.sleep(0.5)


def main():
    loader = image(here / 'qemu-init.conf', out)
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
    threading.Thread(target=input_fixture, args=(log, monitor), daemon=True).start()
    with log.open('w') as stream:
        status = subprocess.run(
            ['timeout', os.getenv('TIMEOUT', '900'), 'qemu-system-x86_64', '-machine', 'q35,i8042=off', '-accel', ACCEL,
             '-cpu', 'IvyBridge,+x2apic', '-smp', os.getenv('SMP', '4'), '-m', '2G', '-device', 'intel-iommu,intremap=off',
             '-drive', f'if=pflash,format=raw,readonly=on,file={code}', '-drive', f'if=pflash,format=raw,file={out}/vars.fd',
             '-drive', f'format=raw,file=fat:rw:{esp}', '-device', 'isa-debug-exit,iobase=0xf4,iosize=4',
             '-device', 'qemu-xhci,id=xhci', '-device', 'usb-kbd,bus=xhci.0,usb_version=1', '-device', 'usb-mouse,bus=xhci.0',
             '-monitor', f'unix:{monitor},server,nowait', '-serial', 'stdio', '-display', 'none', '-no-reboot', '-net', 'none'],
            stdout=stream, stderr=subprocess.STDOUT).returncode
    text = log.read_text(errors='replace')
    for line in text.splitlines():
        if 'textcheck' in line or 'oscar-textcheck' in line or 'panic' in line:
            print(line)
    if status != 33 or 'textcheck: ok' not in text:
        raise SystemExit(f'text check failed: QEMU status {status}; see {log}')


if __name__ == '__main__':
    main()
