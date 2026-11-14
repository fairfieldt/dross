#!/usr/bin/env python3
"""Rag on the AArch64 guest: the real window, over a real socket, against tests/fake_qoi.py.

Builds oscar-rag and the desktop's own servers for aarch64-unknown-none, stages a
bundle with `dross/aarch64/guest.py`, boots it with qemu-system-aarch64 under HVF, and
waits for `rag: ready`. The fake qoi runs on this host; the guest reaches it at
10.0.2.2. Screens are dumped through the QEMU monitor and written as PNGs under the
output directory, which is kept: they're what a person looks at afterwards.

    python3 test-qemu.py              # boots, waits for ready, dumps the first screen
    python3 test-qemu.py --keys       # then drives it: a group, a post, Space, J, C
    python3 test-qemu.py --no-build   # with the binaries already built

Nothing here touches Reddit: the fixtures in tests/fixtures are what answers.
"""
from pathlib import Path
import argparse
import collections
import os
import socket
import subprocess
import sys
import tempfile
import time

HERE = Path(__file__).resolve().parent
DESKTOP = HERE.parent
DROSS = DESKTOP.parent
AARCH = DROSS / 'aarch64'
NATIVE = DROSS / 'target/aarch64-unknown-none/release'
DESKTOP_NATIVE = DESKTOP / 'target/aarch64-unknown-none/release'
NETD = DROSS / 'unix/target/aarch64/native/aarch64-unknown-none/release'
FONTS = ['NotoSans-Regular.ttf', 'NotoSansMono-Regular.ttf']
READY = b'rag: ready'
# A guest that hasn't said it started in this long has failed; the log says why.
START_TIMEOUT = 120
# The OnePlus 6T's panel, as `aarch64/phone.py` gives it to the same QEMU machine: the
# physical framebuffer, and the integer scale that makes it a window 360 or 780 wide. A
# phone is what the small layout is for (1.13), and this is how a run gets one without a
# real phone.
# What Rag asks its window for (`window::WIDTH`/`HEIGHT`); `fit` is what stops it asking
# for more than the screen has.
WIDTH, HEIGHT = 960, 680
Phone = collections.namedtuple('Phone', 'width height scale')
PHONES = {'portrait': Phone(1080, 2340, 3), 'landscape': Phone(2340, 1080, 3)}

sys.path.insert(0, str(AARCH))
sys.path.insert(0, str(HERE / 'tests'))
from guest import Guest, VIRTIOD  # noqa: E402  (the module is beside the kernel's own build scripts)
import delay_proxy  # noqa: E402
import fake_qoi  # noqa: E402


def run(command, environment=None, timeout=3600, cwd=DROSS):
    print('+ ' + ' '.join(map(str, command)), flush=True)
    subprocess.run(list(map(str, command)), cwd=cwd, check=True, timeout=timeout,
                   env=dict(os.environ, **(environment or {})))


def build(out):
    """The kernel's own servers, the window server, the network service, and Rag."""
    if not (DROSS / 'target/dross-aarch64.Image').exists():
        run([AARCH / 'build.sh', 'rv-smoke'], timeout=1800)
    run(['cargo', 'build', '--release', '--target', 'aarch64-unknown-none',
         '--config', 'profile.release.debug=0', '-p', 'init', '-p', 'dross-unixd', '-p', 'fsd',
         '--bin', 'init', '--bin', 'unixd', '--bin', 'fsd'])
    run(['cargo', 'build', '--release', '--target', 'aarch64-unknown-none',
         '--config', 'profile.release.debug=0', '-p', 'virtiod', '--features', 'native', '--bin', 'virtiod'])
    run(['cargo', 'build', '--manifest-path', DESKTOP / 'Cargo.toml', '--release',
         '--target', 'aarch64-unknown-none', '-p', 'oscar-desktop-native', '--features', 'native', '--bins'])
    run(['python3', DROSS / 'netstack3/build-netd.py', '--arch', 'aarch64'])
    # Rag as the desktop's own builds are made: the same C compiler and archiver, no std.
    run(['cargo', 'build', '--locked', '--manifest-path', DESKTOP / 'Cargo.toml', '--release',
         '--target', 'aarch64-unknown-none', '-p', 'oscar-rag', '--no-default-features',
         '--features', 'app', '--bin', 'oscar-rag'],
        {'CC_aarch64_unknown_none': DESKTOP / 'tools/cc-native-aarch64',
         'AR_aarch64_unknown_none': DESKTOP / 'tools/ar-native'})
    for path in [NATIVE / name for name in ['init', 'unixd', 'fsd', 'virtiod']] + \
                [DESKTOP_NATIVE / name for name in ['oscar-session', 'oscar-windowd', 'oscar-rag']] + \
                [NETD / 'unix-netd']:
        if not path.exists():
            raise SystemExit(f'{path} was not built')


def conf(port, screen=None, mobile=True):
    """The bundle's init: the display and the network, the window server, and Rag.

    An `@SOURCE=GRANT` names where a handle comes from and what the program calls it,
    so `@ragwindow=window` hands Rag the other half of a channel the session hands the
    window server as `client/rag` (1.11). No disk and no Unix root: what Rag keeps is
    not being checked here, and without a `ca` it connects in plain HTTP, which is what
    a qoi on the same LAN is (2.5).

    `screen` is the panel: its size, and the integer scale a phone draws at. `@scale=3`
    puts the compositor's pixels three times across the panel and `@mobile=1` places a
    program's window over the whole screen, which is what a phone does and what makes
    1080x2340 a window 360 wide (1.13). Nothing else about the guest is different.

    The size Rag is handed is what the launcher would hand it: `aarch64/phone.py` tells
    the launcher the usable area is the screen over the scale less the strip the shell
    keeps, and `oscar-launcher`'s `fit` gives a program the smaller of what it asks for
    and that. A program started without a launcher has to be told the same, or it opens a
    window the screen doesn't have.
    """
    scale = f' %scale={screen.scale}' if screen and screen.scale > 1 else ''
    full = ' %mobile=1' if screen and screen.scale > 1 and mobile else ''
    mobile = f'{full}{scale}'
    # 120x80 are the floors `oscar-launcher.fit` and the window server itself hold to.
    given = '' if screen is None else (
        f' %width={min(WIDTH, max(120, screen.width))}'
        f' %height={min(HEIGHT, max(80, screen.height))}')
    return (
        'check-timeout 900000\n'
        'channel seat\nchannel ethernet\nchannel connect\nchannel resolver\nchannel ragwindow\n'
        'channel netready\n'
        + VIRTIOD.format(extra='@seat=seat @ethernet=ethernet @display=display '
                               '%display-phys=$display-phys %width=$display-width '
                               '%height=$display-height %stride=$display-stride')
        + 'native unix-netd @ethernet=ethernet @netready=ready @connect=native/connect '
          '@resolver=native/resolver %dns-server=10.0.2.3\n'
          'wait netready 60000\n'
          'native oscar-session @module/oscar-windowd=module/oscar-windowd @display=display '
          '@seat=input @ragwindow=client/rag %app=none '
          f'%width=$display-width %height=$display-height %stride=$display-stride %format=$display-format{mobile}\n'
          'native oscar-rag @ragwindow=window @connect=network @resolver=resolver '
        + ' '.join(f'@module/{name}=file/{name}' for name in FONTS) + given + ' ' +
        f'%rag=10.0.2.2:{port} %epoch=$boot-epoch\n'
        'sleep 3000000\nreboot\n'
    )


def modules():
    built = [('oscar-session', DESKTOP_NATIVE / 'oscar-session'),
             ('oscar-windowd', DESKTOP_NATIVE / 'oscar-windowd'),
             ('oscar-rag', DESKTOP_NATIVE / 'oscar-rag'),
             ('unix-netd', NETD / 'unix-netd')]
    built += [(name, DESKTOP / 'fonts' / name) for name in FONTS]
    return built


def monitor(path, line, prompts=2):
    """One line to the QEMU monitor, and what it said back. `prompts` is how many
    prompts to wait for: a command that stops the machine answers once and then the
    socket is gone, so waiting for the next one is waiting for nothing."""
    with socket.socket(socket.AF_UNIX) as client:
        client.settimeout(10)
        client.connect(str(path))
        client.sendall(line.encode() + b'\n')
        if not prompts:
            return b''
        reply = b''
        while reply.count(b'(qemu)') < prompts:
            chunk = client.recv(4096)
            if not chunk:
                break
            reply += chunk
        return reply


def screen(path, out, name):
    """A screen dump as a PNG, and its width and height."""
    dump = out / f'{name}.ppm'
    dump.unlink(missing_ok=True)
    monitor(path, f'screendump {dump}')
    deadline = time.monotonic() + 10
    while not dump.exists() or dump.stat().st_size < 1000:
        if time.monotonic() > deadline:
            raise RuntimeError(f'no screen dump for {name}')
        time.sleep(.05)
    time.sleep(.2)
    png = out / f'{name}.png'
    png.unlink(missing_ok=True)
    # The guest's pixels as they are; sips only repacks them.
    run(['sips', '-s', 'format', 'png', str(dump), '--out', str(png)], timeout=60, cwd=out)
    data = dump.read_bytes()
    magic, width, height, maximum, _ = data.split(maxsplit=4)
    if magic != b'P6' or maximum != b'255':
        raise RuntimeError(f'screen dump header {magic} {maximum}')
    print(f'screen: {png} ({int(width)}x{int(height)})', flush=True)
    return int(width), int(height)


def typed(text):
    """QEMU's key names for what a US keyboard types as `text`."""
    names = {' ': 'spc', '-': 'minus', '/': 'slash', '.': 'dot', ';': 'semicolon', '\n': 'ret'}
    for character in text:
        if character.isupper():
            yield 'shift-' + character.lower()
        else:
            yield names.get(character, character)


def keys(path, out):
    """Opens a group, opens a post, reads on, moves to a comment and closes it (1.4-1.6)."""
    for step, text in [('group', 'r'), ('post', 'return'), ('space', 'spc'),
                       ('next', 'n'), ('jump', 'j'), ('collapse', 'c')]:
        for name in typed(text):
            monitor(path, f'sendkey {name}')
        time.sleep(2)
        screen(path, out, step)


def tail(log, lines):
    text = log.read_text(errors='replace').splitlines()
    return '\n'.join(text[-lines:])


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        '--size',
        metavar='WIDTHxHEIGHT',
        help='the panel at this size, unscaled: what a window of a given size does (1.13)',
    )
    parser.add_argument(
        '--nomobile',
        action='store_true',
        help='with --phone, keep windowed placement: separates the scale from going full screen',
    )
    parser.add_argument(
        '--phone',
        choices=sorted(PHONES),
        help='the 6T panel at 3x, which is what a small window is for (1.13)',
    )
    parser.add_argument('--out', type=Path, default=DESKTOP / 'target/rag-qemu')
    parser.add_argument('--no-build', action='store_true')
    parser.add_argument('--keys', action='store_true', help='drive it after the first screen')
    parser.add_argument('--anon', action='store_true', help='answer /api/me with no account')
    parser.add_argument(
        '--delay',
        type=float,
        metavar='MS',
        help='put this much delay on every turn of the link, through tests/delay_proxy.py',
    )
    parser.add_argument(
        '--close',
        action='store_true',
        help='have the server hang up after every answer, as qoi does today',
    )
    args = parser.parse_args()
    out = args.out.resolve()
    out.mkdir(parents=True, exist_ok=True)
    # What a previous run drew is not what this one will; screens are left only by the
    # run that made them.
    for old in [*out.glob('*.ppm'), *out.glob('*.png')]:
        old.unlink()

    if not args.no_build:
        build(out)

    log = out / 'requests.log'
    log.unlink(missing_ok=True)
    server, _ = fake_qoi.start(0, args.anon, log, args.close)
    port = server.server_address[1]
    print(f'fake qoi on 127.0.0.1:{port}', flush=True)
    # A link that costs something, when the run is about what a link costs. Everything
    # else about the run is the same: the guest's own stack, the same client, the same
    # answers.
    link = None
    if args.delay:
        link = delay_proxy.Proxy(('127.0.0.1', port), args.delay).start()
        port = link.port
        print(f'{args.delay}ms per turn in front of it on {link.address}', flush=True)

    # Short, because macOS's Unix socket paths are limited to 104 bytes.
    socket_path = Path(tempfile.gettempdir()) / f'dross-rag-{os.getpid()}.sock'
    socket_path.unlink(missing_ok=True)
    # A phone is a different framebuffer and a different scale, said the way
    # `aarch64/desktop_profile.py` says them to the same machine: the kernel is told the
    # size, the GPU is told the same size, and the session is told to scale it.
    if args.size:
        width, height = (int(at) for at in args.size.lower().split('x'))
        print(f'a panel {width}x{height}, no scaling', flush=True)
        given_size = Phone(width, height, 1)
        screen_devices = ['-device', f'virtio-gpu-device,xres={width},yres={height}']
        boot = ['-append', f'dross.display={width}x{height}']
    elif args.phone:
        phone = PHONES[args.phone]
        width, height, scale = phone.width, phone.height, phone.scale
        print(f'a {args.phone} 6T: {width}x{height} at {scale}x, so a window {width // scale}'
              f' wide', flush=True)
        # -12 and -28 are the strip `aarch64/phone.py` keeps for the shell.
        given_size = Phone(phone.width // phone.scale - 12, phone.height // phone.scale - 28,
                           phone.scale)
        screen_devices = ['-device', f'virtio-gpu-device,xres={phone.width},yres={phone.height}']
        boot = ['-append', f'dross.display={phone.width}x{phone.height}']
    else:
        given_size = None
        screen_devices = ['-device', 'virtio-gpu-device']
        boot = []
    guest = Guest(out, conf(port, given_size, not args.nomobile), modules=modules(),
                  monitor=f'unix:{socket_path},server,nowait',
                  rootfs=False,
                  arguments=['-netdev', 'user,id=net', '-device', 'virtio-net-device,netdev=net',
                             *screen_devices, '-device', 'virtio-keyboard-device',
                             '-device', 'virtio-mouse-device', '-device', 'virtio-tablet-device', *boot])
    code = 1
    try:
        try:
            guest.wait_for(READY, START_TIMEOUT)
        except RuntimeError as failure:
            print(f'FAILED: {failure}', flush=True)
            print(tail(guest.log, 30), flush=True)
            screen(socket_path, out, 'failed')
            raise
        print(f'ok {READY.decode()} in the guest log', flush=True)
        # What it asked for on its own before anyone touched it (1.4).
        deadline = time.monotonic() + 30
        while not any(line.startswith('GET /api/r/') for line in server.requests):
            guest.check()
            if time.monotonic() > deadline:
                raise RuntimeError(f'asked for nothing: {server.requests}')
            time.sleep(.2)
        print('the guest asked:', flush=True)
        for line in server.requests:
            print(f'  {line}', flush=True)
        # Wait for the answer to have been read and drawn: a screen taken while the list
        # still says "Loading…" says nothing about the rows it would have shown (1.5).
        drawn = time.monotonic() + 30
        while b'listing 200' not in guest.log.read_bytes():
            guest.check()
            if time.monotonic() > drawn:
                raise RuntimeError('the listing was never read; see the guest log')
            time.sleep(.2)
        time.sleep(1)
        screen(socket_path, out, 'ready')
        if args.keys:
            keys(socket_path, out)
        monitor(socket_path, 'quit', prompts=0)
        guest.child.wait(timeout=10)
        code = 0
        print('the last 30 lines of the guest log:', flush=True)
        print(tail(guest.log, 30), flush=True)
    finally:
        guest.close()
        socket_path.unlink(missing_ok=True)
        server.shutdown()
        server.server_close()
        if link is not None:
            # The number a client that keeps connections is supposed to keep small.
            print(f'the link carried {link.connections} connections', flush=True)
            link.stop()
        # Nothing is left behind that a run can't make again.
        for image in out.glob('*.img'):
            image.unlink()
    text = guest.log.read_text(errors='replace')
    for bad in ['panicked at', 'panic on cpu', 'rag: no ']:
        if bad in text:
            raise SystemExit(f'the guest said {bad!r}; see {guest.log}')
    print(f'PASS: {out}', flush=True)
    return code


if __name__ == '__main__':
    sys.exit(main())
