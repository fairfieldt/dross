#!/usr/bin/env python3
"""Run fastboot against the phone under the rules OnePlus's 11.1.2.2 ABL sets. Enchilada RAM boots are recorded in results/oneplus-6/boot-20261111/.

One `fastboot boot` is treated as the whole session. A second `LoadImageAndAuth` is the likely failure point after any attempt
(results/oneplus-6t/firmware/abl-findings.md, section 5), so a failure asks for `reboot bootloader` while USB answers. CmdBoot
stops USB after OKAY and before BootLinux. Verify native execution from a display capture and require an observed return;
the qualified finite Enchilada images retain an independent watchdog reset path.

No fastboot command reads memory or logs, gated or not, so this offers none. Those routes are `qdl ramdump` and EUD.
"""
import argparse
from pathlib import Path
import subprocess
import sys
import time
import abl_sim
import fdt
import mkboot

DENIED = (('oem', 'lock'), ('flashing', 'lock'), ('oem', 'select-display-panel'))
COMMAND_SECONDS = 300
USB_DROP_SECONDS = 10
BOOTLOADER_SECONDS = 60


def fastboot(serial, args):
    """Returns the exit code, or None if it never finished. Only ever called once a device answers, so it can't sit waiting."""
    command = ['fastboot', *(['-s', serial] if serial else []), *args]
    try:
        result = subprocess.run(command, capture_output=True, text=True, timeout=COMMAND_SECONDS)
    except subprocess.TimeoutExpired:
        print(f'{" ".join(command)}: no answer in {COMMAND_SECONDS} s')
        return None
    print((result.stdout + result.stderr).rstrip())
    return result.returncode


def answering(serial):
    """Whether exactly the phone meant is in fastboot. Two phones and no serial counts as no: it can't tell which."""
    try:
        result = subprocess.run(['fastboot', 'devices'], capture_output=True, text=True, timeout=COMMAND_SECONDS)
    except subprocess.TimeoutExpired:
        return False
    found = [line.split()[0] for line in result.stdout.splitlines() if line.split()[1:2] == ['fastboot']]
    return serial in found if serial else len(found) == 1


def _wait(serial, seconds, want):
    for _ in range(seconds):
        if answering(serial) == want:
            return True
        time.sleep(1)
    return answering(serial) == want


def end_session(serial):
    """After a failed boot. Returns a line saying what to do next."""
    if not answering(serial):
        return 'USB has dropped. Inspect the display capture and USB state before another attempt.'
    fastboot(serial, ['reboot', 'bootloader'])
    if _wait(serial, BOOTLOADER_SECONDS, True):
        return 'Back in the bootloader, in a new session.'
    return 'The bootloader did not return. Inspect the display and USB state before another attempt.'


def with_utc(img, epoch):
    """The boot image with the host's UTC, whole seconds, as /chosen dross,boot-epoch: the kernel takes it as the
    loader's (platform/fdt/boot.rs) rather than the bundle's packaging time, and phone-modemd gives it to the modem.
    Only the appended DTB and the header change; the gzip kernel and the bundle are copied as they are."""
    kernel_size, ramdisk_size, page_size, _, _ = abl_sim.check_header(img)
    _, dtb_at = abl_sim.layout(ramdisk_size, page_size)
    blob = bytes(img[page_size:page_size + kernel_size])
    _, dtb_offset = abl_sim.gzip_pkg_check(blob, dtb_at - abl_sim.KERNEL_ADDR)
    tree = fdt.parse(abl_sim.appended_dtb(img, page_size, kernel_size, dtb_offset))
    chosen = tree.find('/chosen')
    if chosen is None:
        raise abl_sim.Rejected('run.py', 'the DTB has no /chosen for the boot UTC', False)
    chosen.set('dross,boot-epoch', epoch.to_bytes(8, 'big'))
    ramdisk_at = page_size + (kernel_size + page_size - 1) // page_size * page_size
    return mkboot.boot_image(blob[:dtb_offset] + tree.pack(), bytes(img[ramdisk_at:ramdisk_at + ramdisk_size]))


def boot(image, serial, utc=True, clock=time.time):
    """Returns the exit status: 0 if ABL took the image, 1 if the session ended some other way, 2 if nothing was sent.
    With `utc`, what is sent is a copy beside the image carrying the host's UTC (`with_utc`), removed afterwards."""
    sent = image
    try:
        if utc:
            epoch = int(clock())
            dated = with_utc(image.read_bytes(), epoch)
            abl_sim.load(dated, 8)
            sent = image.with_name(image.name + '.utc')
            sent.write_bytes(dated)
            print(f'Boot UTC {epoch} written to a copy of the image.')
        else:
            abl_sim.load(image.read_bytes(), 8)
    except abl_sim.Rejected as error:
        # Worth stopping here: past OKAY, this costs a key reset on the phone.
        print(f'Not sent: abl_sim rejects it. {error}')
        return 2
    try:
        return _send(sent, serial)
    finally:
        if sent != image:
            sent.unlink(missing_ok=True)


def _send(image, serial):
    if not answering(serial):
        print('Not sent: no single phone in fastboot.')
        return 2
    if fastboot(serial, ['boot', str(image)]) == 0:
        if _wait(serial, USB_DROP_SECONDS, False):
            print('OKAY, and USB dropped. Verify execution in the display capture and require authorized ADB to return.')
            return 0
        print('OKAY, but USB still answers, which CmdBoot should not allow.')
    print(end_session(serial))
    return 1


def refusal(args):
    """Why run.py won't pass these fastboot arguments on, or None. fastboot's own options go to run.py, so args[0] is the command."""
    if args and args[0].startswith('-'):
        return "fastboot's options aren't passed on. Use run.py's -s for a serial, and name slots in the partition"
    tokens = [token.split(':', 1)[0] for token in ' '.join(args).lower().split()]
    if tuple(tokens[:2]) in DENIED:
        return f'`fastboot {" ".join(tokens[:2])}` is denied on this phone'
    if tokens[:1] == ['boot']:
        return 'use `run.py boot`, which handles the end of the session'
    return None


def main():
    parser = argparse.ArgumentParser(description=__doc__.split('\n', 1)[0])
    parser.add_argument('-s', dest='serial', help='Phone to use, if more than one is attached.')
    commands = parser.add_subparsers(dest='command', required=True)
    booting = commands.add_parser('boot', help="Check an image with abl_sim, then `fastboot boot` it with the host's UTC.")
    booting.add_argument('image', type=Path)
    # For the GPS start-up A/B (phone-modemd injects the boot UTC); to go once that is measured.
    booting.add_argument('--no-utc', action='store_true', help='send the image as built, with its packaging time')
    commands.add_parser('fastboot', help='Any other fastboot command, except the denied ones.').add_argument(
        'args', nargs=argparse.REMAINDER)
    args = parser.parse_args()
    try:
        if args.command == 'boot':
            return boot(args.image, args.serial, utc=not args.no_utc)
        why = refusal(args.args)
        if why:
            print(f'Refused: {why}.')
            return 2
        if not answering(args.serial):
            print('Not sent: no single phone in fastboot.')
            return 2
        return 1 if fastboot(args.serial, args.args) != 0 else 0
    except FileNotFoundError:
        print('fastboot is not installed.')
        return 2


if __name__ == '__main__':
    sys.exit(main())
