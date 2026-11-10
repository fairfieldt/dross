#!/usr/bin/env python3
"""Bounded offline native client exercise using the toolkit's headless QEMU workflow."""
import argparse
import importlib.util
import shutil
import socket
import subprocess
import tarfile
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
DESKTOP = HERE.parent
DROSS = DESKTOP.parent


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--out', type=Path, default=DESKTOP / 'target/lichess-qemu')
    args = parser.parse_args()
    out = args.out.resolve()
    out.mkdir(parents=True, exist_ok=True)
    run = lambda command: subprocess.run(list(map(str, command)), cwd=DROSS, check=True, timeout=180)
    run(['cargo', 'build', '--manifest-path', DESKTOP / 'Cargo.toml', '--release', '--target', 'x86_64-unknown-none',
         '-p', 'oscar-lichess', '-p', 'oscar-desktop-native', '-p', 'oscar-launcher', '--no-default-features',
         '--features', 'oscar-lichess/app,oscar-desktop-native/native,oscar-launcher/native', '--bins'])
    conf = out / 'init.conf'
    conf.write_text('''check-timeout 90000
channel seat
channel board
native usbd @seat=seat %width=$display-width %height=$display-height
native oscar-session @module/oscar-windowd=module/oscar-windowd @display=display @seat=input @board=client/lichess %app=none %width=$display-width %height=$display-height %stride=$display-stride %format=$display-format
native oscar-lichess @board=window @module/NotoSans-Regular.ttf=file/NotoSans-Regular.ttf @module/texgyretermes-regular.otf=file/texgyretermes-regular.otf %width=720 %height=680
sleep 90000
reboot
''')
    root = out / 'empty.tar'
    with tarfile.open(root, 'w'):
        pass
    native = DESKTOP / 'target/x86_64-unknown-none/release'
    modules = [(n, native / n) for n in ['oscar-windowd', 'oscar-session', 'oscar-lichess']]
    modules += [(n, DESKTOP / 'fonts' / n) for n in ['NotoSans-Regular.ttf', 'texgyretermes-regular.otf']]
    run(['python3', DROSS / 'stage-image.py', '--out', out, '--init-conf', conf, '--rootfs', root,
         '--native-only', '--omit-module', 'selftest', '--features', '', *[f'--module={n}={p}' for n, p in modules]])
    spec = importlib.util.spec_from_file_location('toolkit_qemu', DESKTOP / 'ui-native/test-qemu.py')
    toolkit = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(toolkit)
    code, variables = toolkit.firmware()
    shutil.copy2(variables, out / 'vars.fd')
    esp = out / 'esp/EFI/BOOT'
    esp.mkdir(parents=True, exist_ok=True)
    shutil.copy2(out / 'BOOTX64.EFI', esp / 'BOOTX64.EFI')
    # Short path avoids macOS's Unix socket path limit.
    monitor = Path('/tmp') / f'dross-lichess-{__import__("os").getpid()}.sock'
    log = out / 'qemu.log'
    with log.open('w') as stream:
        qemu = subprocess.Popen(['qemu-system-x86_64', '-machine', 'q35,i8042=off', '-accel', toolkit.ACCEL,
            '-cpu', 'IvyBridge,+x2apic', '-smp', '2', '-m', '1G', '-device', 'intel-iommu,intremap=off',
            '-drive', f'if=pflash,format=raw,readonly=on,file={code}',
            '-drive', f'if=pflash,format=raw,file={out}/vars.fd',
            '-drive', f'format=raw,file=fat:rw:{out}/esp', '-device', 'isa-debug-exit,iobase=0xf4,iosize=4',
            '-device', 'qemu-xhci,id=xhci', '-device', 'usb-kbd,bus=xhci.0,usb_version=1',
            '-device', 'usb-mouse,bus=xhci.0', '-monitor', f'unix:{monitor},server,nowait',
            '-serial', 'stdio', '-display', 'none', '-no-reboot', '-net', 'none'], stdout=stream, stderr=subprocess.STDOUT)
        try:
            until = time.monotonic() + 90
            while 'lichess: ready' not in log.read_text(errors='replace'):
                if qemu.poll() is not None or time.monotonic() > until:
                    raise RuntimeError(f'Client did not start; see {log}')
                time.sleep(.2)
            time.sleep(2)
            with socket.socket(socket.AF_UNIX) as sock:
                sock.connect(str(monitor))
                def send(command):
                    sock.sendall((command + '\n').encode())
                    time.sleep(.8)
                send(f'screendump {out}/board.ppm')
                def pixels(path):
                    _, size, _, data = path.read_bytes().split(b'\n', 3)
                    return int(size.split()[0]), data
                width, before = pixels(out / 'board.ppm')
                colors = [bytes.fromhex('e8ddc5'), bytes.fromhex('809477')]
                cells = [i // 3 for i in range(0, len(before), 3) if before[i:i+3] in colors]
                assert len(cells) > 100000, 'Chess board did not render'
                left, top = min(i % width for i in cells), min(i // width for i in cells)
                size = (max(i % width for i in cells) - left + 1) // 8
                # Click e2, then move its pawn to e4 with the keyboard.
                send('mouse_move -3000 -3000')
                send(f'mouse_move {left + size * 4 + size // 2} {top + size * 6 + size // 2}')
                send('mouse_button 1')
                send('mouse_button 0')
                send('sendkey up')
                send('sendkey up')
                send('sendkey ret')
                send(f'screendump {out}/keyboard.ppm')
                _, after = pixels(out / 'keyboard.ppm')
                # Compare inside e2 and e4, excluding focus/selection outlines and pointer.
                changes = []
                for row in [6, 4]:
                    changes.append(sum(before[(y*width+x)*3:(y*width+x)*3+3] != after[(y*width+x)*3:(y*width+x)*3+3]
                        for y in range(top + row*size + 8, top + (row+1)*size - 8)
                        for x in range(left + 4*size + 8, left + 5*size - 8)))
                assert min(changes) > 80, f'Pawn did not move from e2 to e4: {changes}'
                # Close through the window decoration, as in the toolkit UI workflow.
                send('mouse_move -3000 -3000')
                send('mouse_move 790 54')
                send('mouse_button 1')
                send('mouse_button 0')
                close_until = time.monotonic() + 5
                while 'lichess: closed' not in log.read_text(errors='replace') and time.monotonic() < close_until:
                    time.sleep(.2)
                assert 'lichess: closed' in log.read_text(errors='replace'), 'Client did not close'
                send('quit')
            qemu.wait(timeout=5)
        finally:
            if qemu.poll() is None:
                qemu.terminate()
                qemu.wait(timeout=5)
            monitor.unlink(missing_ok=True)
    text = log.read_text(errors='replace')
    assert 'PANIC' not in text and 'panicked' not in text and 'FAILED' not in text, text[-2000:]
    print('PASS: native board rendered, pawn moved e2-e4 with pointer/keyboard, client closed; network disabled')


if __name__ == '__main__':
    main()
