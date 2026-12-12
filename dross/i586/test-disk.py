#!/usr/bin/env python3
"""Checks the disk image i586/disk.py makes, and boots it in QEMU, through its BIOS and GRUB, to check what the
kernel is given to draw on and that its log is drawn there. Runs on an x86_64 Linux machine with KVM, never under TCG
on the Mac; `--accel tcg` is for checking, on such a machine, that nothing on the way executes an instruction a
Pentium lacks.

  usage: i586/test-disk.py KERNEL BUNDLE OUT [--accel kvm|tcg]

KERNEL and BUNDLE are i586/build.sh's self-test build. OUT gets the images, each boot's serial log and a picture of
its last screen (PNG). The image has a data partition too, and every boot but the last is of that one image as the
IDE disk of a 112 MB Pentium PC, the memory the VAIO shows:

  layout       No boot: the image as other programs read it. sfdisk reads the partition table, dosfstools' fsck.fat
               checks the boot partition, GRUB's own filesystem code (grub-fstest) compares the kernel and the bundle
               there with the files given, and the data partition is the volume given, byte for byte.
  modes-CARD   The menu's third entry, chosen with the keyboard, on QEMU's standard VGA (`std`) and on its ATI RV100
               (`rv100`: `-device ati-vga,model=rv100`, the nearest it has to the VAIO's Mobility Radeon M6): the
               video BIOS's mode list, read from the text screen into OUT/modes-CARD.txt. Which modes the VAIO's own
               BIOS lists only that machine can say.
  std, rv100   The default entry on each card. GRUB sets the first mode of disk.MODES the BIOS listed; the kernel
               must report that mode, pass its self-tests and power off, and the screen must then be that size and
               hold the end of the log, cell for cell.
  no-mode      A standard VGA with too little memory for any 32-bit mode: GRUB falls back to text, and the kernel's
               log is on the text screen.
  text-entry   The menu's second entry: the text screen on a card that has the modes.
  ntldr        The way the VAIO starts Dross beside Windows XP (vaio/xp.py, i586/grub.py), on the RV100: a disk
               like the VAIO's, with one NTFS partition at sector 63 that has g2ldr and g2ldr.mbr in its root and
               /dross/grub.cfg (disk.py's menu), /dross/kernel and /dross/bundle. mkntfs formats it as XP formats
               such a disk (4 KiB clusters, 255 heads and 63 sectors a track), and wimlib fills it without
               mounting it. QEMU can't run NTLDR, so the disk's first sector does NTLDR's part for a boot.ini line
               naming a file: it loads g2ldr.mbr, from sectors 1-16 rather than from C:, whole at 0000:7C00 and
               jumps there. From there on it is the machine's chain: g2ldr.mbr finds g2ldr on the NTFS partition,
               g2ldr's embedded configuration finds /dross/grub.cfg, and the default entry boots as on the disk.
               Not tested: NTLDR and boot.ini, and an NTFS volume that XP made and used (fragmented or compressed
               files, a root directory of many index blocks)."""
import argparse
import json
from pathlib import Path
import re
import shutil
import socket
import struct
import subprocess
import sys
import tempfile
import time
import zlib

sys.path.insert(0, str(Path(__file__).resolve().parent))
import disk  # noqa: E402
import grub  # noqa: E402

CARDS = {'std': ['-vga', 'std'], 'rv100': ['-vga', 'none', '-device', 'ati-vga,model=rv100']}
PASSED = ['selftest: 126 passed, 0 failed', 'init: all checks passed']
# What the self-tests write to the serial port themselves, past the kernel's console (user/selftest/src/main.rs): in
# the serial log, on no screen.
PAST_CONSOLE = [b'selftest: this line went straight to COM1 from user mode\r\n', b'\r\nlog wait returned\r\n']
# The framebuffer console's character cell below 2000 lines (kernel/src/fbcon.rs: the 16-pixel font is 7 wide).
CELL = (7, 16)
# Where a Linux machine keeps sfdisk (util-linux) and fsck.fat (dosfstools).
SBIN = Path('/usr/sbin')
# What GRUB's pager says under a screenful, until a key.
MORE = '--MORE--'

# Sector 0 of the ntldr disk: what NTLDR does for a boot.ini line naming a file, from sectors 1-16. It moves itself
# out of the way, reads the 16 sectors to 0000:7C00 with the BIOS's extended read, and jumps there, DL still the
# drive the BIOS booted.
NTLDR = bytes([
    0xfa,                           # 7c00  cli
    0x31, 0xc0,                     #       xor ax, ax
    0x8e, 0xd0,                     #       mov ss, ax
    0xbc, 0x00, 0x7c,               #       mov sp, 0x7c00
    0x8e, 0xd8,                     #       mov ds, ax
    0x8e, 0xc0,                     #       mov es, ax
    0xfb,                           #       sti
    0xfc,                           #       cld
    0xbe, 0x00, 0x7c,               #       mov si, 0x7c00
    0xbf, 0x00, 0x06,               #       mov di, 0x0600
    0xb9, 0x00, 0x01,               #       mov cx, 256
    0xf3, 0xa5,                     #       rep movsw
    0xea, 0x1e, 0x06, 0x00, 0x00,   #       jmp 0000:061e, the next line, moved
    0xbe, 0x30, 0x06,               # 061e  mov si, 0x0630, the packet, moved
    0xb4, 0x42,                     #       mov ah, 0x42
    0xcd, 0x13,                     #       int 0x13
    0x72, 0x05,                     #       jc 062c
    0xea, 0x00, 0x7c, 0x00, 0x00,   #       jmp 0000:7c00
    0xf4,                           # 062c  hlt
    0xeb, 0xfd,                     #       jmp 062c
    0x90,                           #       nop
    0x10, 0x00, 0x10, 0x00,         # 0630  a 16-byte packet: 16 sectors
    0x00, 0x7c, 0x00, 0x00,         #       to 0000:7c00
    1, 0, 0, 0, 0, 0, 0, 0,         #       from sector 1
])
# Where XP puts its one partition, and its type: NTFS.
WINDOWS_FIRST = 63
NTFS = 0x07


class Failure(Exception):
    pass


class Machine:
    """A QEMU with `image` as its disk, its serial port in `log`, and its monitor (QMP) here."""

    def __init__(self, image, log, accel, display):
        self.log = Path(log)
        self.log.write_bytes(b'')
        self.monitor = self.log.with_suffix('.qmp')
        self.monitor.unlink(missing_ok=True)
        # -no-shutdown: the machine stays, stopped, when the guest powers off, so its last screen can be read.
        # snapshot=on: whatever the guest writes, the image stays as it was made.
        self.process = subprocess.Popen(
            ['qemu-system-i386', '-machine', f'pc,accel={accel}', '-cpu', 'pentium', '-m', '112', '-display', 'none',
             '-serial', f'file:{self.log}', '-no-reboot', '-no-shutdown',
             '-qmp', f'unix:{self.monitor},server=on,wait=off',
             '-drive', f'file={image},if=ide,format=raw,snapshot=on'] + display)
        self.channel = socket.socket(socket.AF_UNIX)
        for _ in range(100):
            try:
                self.channel.connect(str(self.monitor))
                break
            except OSError:
                time.sleep(0.05)
        else:
            self.process.kill()
            raise Failure('QEMU did not open its monitor')
        self.received = b''
        self.events = []
        self.message()
        self.command('qmp_capabilities')

    def message(self, seconds=None):
        """The monitor's next message: a reply, or an event. None if nothing comes within `seconds`."""
        self.channel.settimeout(seconds)
        while b'\n' not in self.received:
            try:
                data = self.channel.recv(65536)
            except TimeoutError:
                return None
            if not data:
                raise Failure('QEMU closed its monitor')
            self.received += data
        line, _, self.received = self.received.partition(b'\n')
        return json.loads(line)

    def command(self, name, **arguments):
        self.channel.sendall(json.dumps({'execute': name, 'arguments': arguments}).encode() + b'\n')
        while True:
            message = self.message()
            if 'event' in message:
                self.events.append(message['event'])
            elif 'error' in message:
                raise Failure(f'{name}: {message["error"]["desc"]}')
            else:
                return message['return']

    def powered_off(self, seconds):
        """Waits for the guest to power itself off. False if it hasn't when the time is up."""
        deadline = time.monotonic() + seconds
        while 'SHUTDOWN' not in self.events and (left := deadline - time.monotonic()) > 0:
            if message := self.message(left):
                self.events.append(message.get('event'))
        return 'SHUTDOWN' in self.events

    def keys(self, *names):
        for name in names:
            self.command('send-key', keys=[{'type': 'qcode', 'data': name}])
            time.sleep(0.2)

    def text(self):
        """The 80 by 25 text screen's lines, from video memory: a character and an attribute byte for each cell."""
        dump = self.log.with_suffix('.text')
        self.command('pmemsave', val=0xb8000, size=4000, filename=str(dump))
        cells = dump.read_bytes()
        dump.unlink()
        return [cells[row * 160:row * 160 + 160:2].decode('cp437').rstrip() for row in range(25)]

    def text_with(self, marks, seconds, after=None):
        """The text screen once it differs from `after`, shows one of `marks`, and two reads of it agree."""
        deadline = time.monotonic() + seconds
        last = None
        while True:
            lines = self.text()
            if lines == last and lines != after and any(mark in line for line in lines for mark in marks):
                return lines
            if time.monotonic() > deadline:
                raise Failure(f'the screen never showed any of {marks}:\n' + '\n'.join(lines))
            last = lines
            time.sleep(0.1)

    def picture(self, png):
        """Writes the screen as a PNG and returns its width, height and RGB bytes. QEMU dumps a binary PPM: `P6`,
        the width, the height, 255, then the pixels."""
        ppm = Path(png).with_suffix('.ppm')
        self.command('screendump', filename=str(ppm))
        fields = re.match(rb'P6\s+(\d+)\s+(\d+)\s+255\s', data := ppm.read_bytes())
        width, height = int(fields[1]), int(fields[2])
        pixels = data[fields.end():]
        ppm.unlink()

        def chunk(kind, body):
            return struct.pack('>I', len(body)) + kind + body + struct.pack('>I', zlib.crc32(kind + body))
        rows = b''.join(b'\0' + pixels[y * width * 3:(y + 1) * width * 3] for y in range(height))
        header = struct.pack('>IIBBBBB', width, height, 8, 2, 0, 0, 0)
        Path(png).write_bytes(b'\x89PNG\r\n\x1a\n' + chunk(b'IHDR', header) + chunk(b'IDAT', zlib.compress(rows, 9))
                              + chunk(b'IEND', b''))
        return width, height, pixels

    def end(self):
        try:
            self.command('quit')
        except (Failure, OSError):
            pass
        try:
            self.process.wait(10)
        except subprocess.TimeoutExpired:
            self.process.kill()
        self.monitor.unlink(missing_ok=True)


def layout(image, partitions, kernel, bundle, data):
    """The image as sfdisk, fsck.fat and GRUB's filesystem code read it."""
    table = json.loads(subprocess.run([SBIN / 'sfdisk', '--json', image], check=True, capture_output=True,
                                      text=True).stdout)['partitiontable']
    read = [(int(entry['type'], 16), entry['start'], entry['size']) for entry in table['partitions']]
    active = [entry.get('bootable', False) for entry in table['partitions']]
    if table['label'] != 'dos' or read != partitions or active != [True, False]:
        raise Failure(f'layout: sfdisk reads the partitions as {read}, active {active}; disk.py wrote {partitions}')
    (_, boot_first, boot_sectors), (_, data_first, _) = partitions
    with image.open('rb') as source, tempfile.NamedTemporaryFile() as volume:
        source.seek(boot_first * disk.SECTOR)
        volume.write(source.read(boot_sectors * disk.SECTOR))
        volume.flush()
        checked = subprocess.run([SBIN / 'fsck.fat', '-n', volume.name], capture_output=True, text=True)
        if checked.returncode:
            raise Failure(f'layout: fsck.fat on the boot partition:\n{checked.stdout}{checked.stderr}')
        source.seek(data_first * disk.SECTOR)
        if source.read() != data.read_bytes():
            raise Failure('layout: the data partition is not the volume given')
    for name, given in (('kernel', kernel), ('bundle', bundle)):
        compared = subprocess.run(['grub-fstest', image, 'cmp', f'(loop0,msdos1)/dross/{name}', given],
                                  capture_output=True, text=True)
        if compared.returncode:
            raise Failure(f'layout: GRUB reads /dross/{name} as other than {given}:\n'
                          f'{compared.stdout}{compared.stderr}')
    print(f'layout: partitions {read}; the boot partition passes fsck.fat and GRUB reads the kernel and the bundle '
          f'from it as given; the data partition is the volume given')


def console(name, log, columns, rows):
    """The rows the kernel's console holds at the end of boot `name`, whose serial log is `log`, on the framebuffer
    (fbcon.rs) and on the text screen (platform/pc/vga.rs) alike: a line that reaches the last column goes on in the
    next row, and at the last row the newest half of the rows moves to the top."""
    for text in PAST_CONSOLE:
        if log.count(text) != 1:
            raise Failure(f'{name}: the serial log has {text!r} {log.count(text)} times, not once')
        log = log.replace(text, b'')
    cells = [[' '] * columns for _ in range(rows)]
    row = column = 0
    for byte in log:
        if byte == ord('\r'):
            continue
        if byte == ord('\n') or column == columns:
            column = 0
            if row + 1 < rows:
                row += 1
            else:
                row = rows // 2
                cells = cells[rows - row:] + [[' '] * columns for _ in range(rows - row)]
        if byte != ord('\n'):
            cells[row][column] = chr(byte) if 0x20 <= byte < 0x7f else '?'
            column += 1
    return [''.join(line).rstrip() for line in cells]


def boot(image, out, name, accel, display, entry=0):
    """Boots menu entry `entry` to the end of the self-tests. Returns the serial log, the last text screen and the
    last picture."""
    machine = Machine(image, out / f'{name}.serial.log', accel, display)
    try:
        if entry:
            machine.text_with(['Dross, text console'], 60)
            machine.keys(*['down'] * entry, 'ret')
        off = machine.powered_off(600 if accel == 'tcg' else 90)
        text, picture = machine.text(), machine.picture(out / f'{name}.png')
    finally:
        machine.end()
    log = machine.log.read_bytes()
    if not off:
        raise Failure(f'{name}: the guest did not power off; see {machine.log} and {name}.png')
    for line in PASSED:
        if line.encode() not in log.splitlines():
            raise Failure(f'{name}: no {line!r} in {machine.log}')
    return log, text, picture


def framebuffer(image, out, name, accel, display, mode):
    """The default entry must give the kernel `mode` (width, height) as a 32-bit framebuffer with its log on it."""
    log, _, (width, height, pixels) = boot(image, out, name, accel, display)
    reported = [line.decode() for line in log.splitlines() if line.startswith(b'display: ')]
    if not reported or not reported[0].startswith(f'display: {mode[0]}x{mode[1]} (stride'):
        raise Failure(f'{name}: the kernel reports {reported or "no display"}, not {mode[0]}x{mode[1]}')
    if (width, height) != mode:
        raise Failure(f'{name}: the screen is {width}x{height}')
    # Every cell that should hold a character has ink, and no other pixel is lit.
    expected = console(name, log, width // CELL[0], height // CELL[1])
    inked = set()
    for at in range(0, len(pixels), 3):
        if pixels[at]:
            y, x = divmod(at // 3, width)
            inked.add((y // CELL[1], x // CELL[0]))
    written = {(row, column) for row, line in enumerate(expected) for column, character in enumerate(line)
               if character != ' '}
    if inked != written:
        raise Failure(f'{name}: {len(inked ^ written)} character cells of {name}.png differ from the log\'s rows')
    print(f'{name}: {reported[0]}; self-tests passed; {name}.png has the log\'s last {sum(map(bool, expected))} rows '
          f'in {len(written)} cells')


def text_console(image, out, name, accel, display, entry=0):
    """The kernel must come up with no framebuffer and its log on the text screen."""
    log, text, (width, height, _) = boot(image, out, name, accel, display, entry)
    if b'\ndisplay: ' in log:
        raise Failure(f'{name}: the kernel was given a framebuffer')
    if text != console(name, log, 80, 25):
        raise Failure(f'{name}: the text screen is not the log\'s last rows:\n' + '\n'.join(text))
    print(f'{name}: no framebuffer; self-tests passed; the text screen ({name}.png, {width}x{height}) has the log\'s '
          f'last {sum(map(bool, text))} rows')


def modes(image, out, card, accel):
    """The third menu entry's list, read a screenful at a time: GRUB's pager stops under each until a key. Returns
    the 32-bit modes."""
    machine = Machine(image, out / f'modes-{card}.serial.log', accel, CARDS[card])
    try:
        machine.text_with(['Video modes this BIOS offers'], 60)
        machine.keys('down', 'down', 'ret')
        listed, screen = [], None
        while screen is None or not any(disk.LIST_END in line for line in screen):
            if screen:
                machine.keys('spc')
            screen = machine.text_with([MORE, disk.LIST_END], 120, screen)
            # A screenful repeats nothing of the one before, except the last, which scrolls up over it.
            fresh = [line for line in screen if line and MORE not in line and disk.LIST_END not in line]
            overlap = next((n for n in range(min(len(fresh), len(listed)), 0, -1) if listed[-n:] == fresh[:n]), 0)
            listed += fresh[overlap:]
    finally:
        machine.end()
    (out / f'modes-{card}.txt').write_text('\n'.join(listed) + '\n')
    offered = sorted({(int(width), int(height))
                      for width, height in re.findall(r'(\d+) x +(\d+) x 32 ', '\n'.join(listed))})
    if not offered:
        raise Failure(f'modes-{card}: no 32-bit mode in modes-{card}.txt')
    print(f'modes-{card}: 32-bit modes: ' + ' '.join(f'{width}x{height}' for width, height in offered))
    return offered


def windows(image, kernel, bundle):
    """The ntldr disk (see the description above)."""
    with tempfile.TemporaryDirectory() as scratch:
        scratch = Path(scratch)
        loader, mbr = grub.g2ldr(grub.directory(scratch / 'grub'), disk.MODULES)
        files = {'g2ldr': loader, 'g2ldr.mbr': mbr, 'dross/grub.cfg': disk.GRUB_CFG.encode(),
                 'dross/kernel': Path(kernel).read_bytes(), 'dross/bundle': Path(bundle).read_bytes()}
        for path, content in files.items():
            (scratch / 'c' / path).parent.mkdir(parents=True, exist_ok=True)
            (scratch / 'c' / path).write_bytes(content)
        volume = scratch / 'c.img'
        with volume.open('wb') as made:
            made.truncate(max(64 * disk.MIB, -(-(sum(map(len, files.values())) + 32 * disk.MIB) // disk.MIB) * disk.MIB))
        for command in ([SBIN / 'mkntfs', '-F', '-Q', '-q', '-s', '512', '-c', '4096', '-p', str(WINDOWS_FIRST),
                         '-H', '255', '-S', '63', '-L', 'WINXP', volume],
                        ['wimcapture', scratch / 'c', scratch / 'c.wim', '--no-acls', '--compress=none'],
                        ['wimapply', scratch / 'c.wim', volume]):
            made = subprocess.run(command, capture_output=True, text=True)
            if made.returncode:
                raise Failure(f'ntldr: {Path(command[0]).name}:\n{made.stdout}{made.stderr}')
        sectors = volume.stat().st_size // disk.SECTOR
        first = bytearray(disk.SECTOR)
        first[:len(NTLDR)] = NTLDR
        first[0x1be:0x1fe] = disk.partition_table([(NTFS, WINDOWS_FIRST, sectors)])
        first[510:] = b'\x55\xaa'
        with Path(image).open('wb') as out, volume.open('rb') as source:
            out.write(first + mbr)
            out.seek(WINDOWS_FIRST * disk.SECTOR)
            shutil.copyfileobj(source, out, disk.MIB)
    return files


def main():
    parser = argparse.ArgumentParser(description='Checks the i586 disk image and boots it in QEMU.')
    parser.add_argument('kernel')
    parser.add_argument('bundle')
    parser.add_argument('out')
    parser.add_argument('--accel', choices=['kvm', 'tcg'], default='kvm')
    arguments = parser.parse_args()
    out = Path(arguments.out)
    out.mkdir(parents=True, exist_ok=True)
    image, data = out / 'disk.img', out / 'data.img'
    # In place of an ext4 volume: the image tool copies whatever volume it is given.
    data.write_bytes(bytes(range(256)) * (2 * disk.MIB // 256))
    partitions = disk.build(image, arguments.kernel, arguments.bundle, data)
    asked = [tuple(map(int, mode.split('x')[:2])) for mode in disk.MODES]
    try:
        layout(image, partitions, arguments.kernel, arguments.bundle, data)
        chosen = {}
        for card, display in CARDS.items():
            offered = modes(image, out, card, arguments.accel)
            chosen[card] = next((mode for mode in asked if mode in offered), None)
            if chosen[card] is None:
                raise Failure(f'{card}: its BIOS has none of {disk.MODES}')
            framebuffer(image, out, card, arguments.accel, display, chosen[card])
        text_console(image, out, 'no-mode', arguments.accel, ['-vga', 'none', '-device', 'VGA,vgamem_mb=1'])
        text_console(image, out, 'text-entry', arguments.accel, CARDS['std'], entry=1)
        files = windows(out / 'ntldr.img', arguments.kernel, arguments.bundle)
        print(f'ntldr: g2ldr {len(files["g2ldr"])} bytes and g2ldr.mbr on an NTFS partition at sector '
              f'{WINDOWS_FIRST}, with /dross/grub.cfg, /dross/kernel and /dross/bundle')
        framebuffer(out / 'ntldr.img', out, 'ntldr', arguments.accel, CARDS['rv100'], chosen['rv100'])
    except Failure as failure:
        raise SystemExit(f'test-disk.py: {failure}')
    print('test-disk.py: passed')


if __name__ == '__main__':
    main()
