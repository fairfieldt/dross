#!/usr/bin/env python3
"""Puts Dross on the Sony VAIO PCG-C1MSX beside its Windows XP, over the direct cable, and takes it off again.

The user's rule for this machine: XP and the disk's layout stay as they are, so the master boot record and the
partition table are never written. XP's own loader (NTLDR) gets one more line in C:\\boot.ini, which loads GRUB from
files (C:\\g2ldr.mbr, then C:\\g2ldr), and GRUB loads the kernel and the boot bundle from C:\\dross with
i586/disk.py's menu. XP stays the default, so a machine left alone boots XP; choosing Dross takes the arrow keys.
`setup` makes runs nobody attends possible (`boot`): XP then starts its telnet service at every boot, and GRUB is the
default in XP's boot menu, which starts XP (through a copy of NTLDR with a menu of its own) unless `boot` has asked
it for one run of Dross; that run ends by restarting the machine, or the chipset's watchdog restarts it (grub_cfg).
Every warm restart after XP has run stops in the BIOS at "0211: Keyboard error", so `boot` has XP switch the machine
off and the clock's alarm switch it on again instead: it loads DrossRestart (vaio/xp-restart, built by its build.sh),
a driver that does that at the end of XP's shutdown.
`--data` puts the data disk at C:\\dross\\data.img (filedisk serves it to fsd) on the first install only: it holds the
user's files from then on, and a later install keeps it unless given --replace-data.
`uninstall` puts boot.ini back as it was and removes the files, but keeps the data disk unless `--remove-data`.

`resident`, once, makes Dross the machine's own system on the second partition, D: (partition 5 to Dross): it lays out
D:\\dross with the boot slots (boot.img, a FAT image of boot-slots', made here with the build's boot.bin in its boot
slot) and the data disk (data.img, copied from C:'s, which stays), puts GRUB's loader and menu on C:, and makes GRUB, and
in it Dross from D:, the default; XP stays one choice away in both menus. From then on `cargo xtask install|run|stop
vaio` work with the running Dross over SSH (tools/platform.py), and XP is needed only for this and for kits. The MBR,
the extended partition's tables and the partition types are never written and D: is not formatted: the two files are
plain NTFS files XP makes, and Dross writes only inside them (user/filedisk). It refuses a D: that holds anything but
RECYCLER, System Volume Information and \\dross, and can be run again: what is on D: already stays.

A kit (`boot`, `start`) goes to C:\\dross\\kit.kernel and kit.bundle, which GRUB's one-run entry loads (grubenv's
dross_kernel and dross_bundle name them), never over the desktop `install` put in C:\\dross or the boot slots on D:.

The VAIO is reached through XP's telnet service on the cable (XP at 192.168.77.2, this machine at 192.168.77.1).
Until `setup`, after every XP boot someone at its keyboard starts that service once: `net start TlntSvr`. The login is read from
~/.config/dross/vaio-telnet (two lines: user, password), never from the command line. Files go to the VAIO over HTTP
from this machine, fetched there by a small VBScript; the server listens only while a command runs.

  xp.py status
  xp.py install KERNEL BUNDLE G2LDR G2LDR_MBR [--data DATA_IMG [--replace-data]]
  xp.py uninstall [--remove-data]
  xp.py setup [--default xp|dross]
                              (once, after install: for `boot`; --default: GRUB's default from then on)
  xp.py resident BOOT_BIN G2LDR G2LDR_MBR [--data DATA_IMG]
                              (once: Dross at home on D:, the default at every start; see above)
  xp.py restart [--xp-restart]
                              (leaves XP for GRUB's default: Dross from D: once `resident` has run)
  xp.py from-dross            (the other way: Dross from D:, over SSH, restarts into XP once; tools/platform.py)
  xp.py boot KERNEL BUNDLE [--args WORDS] [--end cycle|reset] [--watchdog-minutes N] [--xp-restart]
                              (one run of a kit with nobody there, from kit.kernel and kit.bundle beside the
                              installed system, which stays; back in XP after)
  xp.py run COMMAND...        (one cmd.exe command line, for looking around)
  xp.py fetch REMOTE LOCAL    (a file from the VAIO, byte for byte)
  xp.py acpi DIRECTORY        (the machine's ACPI tables as XP keeps them, from its registry)
  xp.py probe DIRECTORY       (state a restart could carry into the BIOS, read by DrossProbe; nothing restarts)
"""
import argparse
import hashlib
import http.server
import importlib.util
import os
from pathlib import Path
import re
import secrets
import socket
import subprocess
import sys
import tempfile
import threading
import time

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / 'i586'))

HOST = '192.168.77.2'
# This machine's address on the cable, which the VAIO fetches from.
SELF = '192.168.77.1'
# Not 8080: the other project on this machine serves there.
PORT = 8091
LOGIN = Path.home() / '.config/dross/vaio-telnet'
# Where things go on the VAIO. GRUB's two files must be in the root of C:, where NTLDR finds boot sector files.
DIR = 'C:\\dross'
BOOT_INI = 'C:\\boot.ini'
SAVED_BOOT_INI = DIR + '\\boot.ini.before-dross'
ENTRY = 'C:\\g2ldr.mbr="Dross"'
FILES = {'kernel': DIR + '\\kernel', 'bundle': DIR + '\\bundle', 'grub.cfg': DIR + '\\grub.cfg',
         'g2ldr': 'C:\\g2ldr', 'g2ldr.mbr': 'C:\\g2ldr.mbr', 'data.img': DIR + '\\data.img'}
# Where `boot` puts a kit's kernel and bundle, beside those `install` put there and not over them: a kit run leaves the
# installed system as it was, so the next `cargo xtask run vaio` starts what `install` put there. GRUB's once-entry
# takes the names from the environment block (dross_kernel, dross_bundle), which `start` sets for every run.
KIT = {'kernel': DIR + '\\kit.kernel', 'bundle': DIR + '\\kit.bundle'}
# The most one fetch brings: XMLHTTP holds a whole reply in memory, and the VAIO has 112 MB. A bigger file (the data
# disk) comes in pieces of this size, each appended to it in place.
PIECE = 16 << 20

# Dross at home on D: (`resident`): the boot slots and the data disk, two plain NTFS files XP makes once, which
# filedisk serves from partition 5 (desktop/oscar/platforms/vaio.toml).
D_DIR = 'D:\\dross'
SLOTS_IMG = D_DIR + '\\boot.img'
D_DATA = D_DIR + '\\data.img'
# The boot slots' size: boot.bin, previous.bin, a new image while it is copied in (next.bin) and a failed trial
# (failed.bin), each up to the bundle's 40 MiB budget and the kernel's 6.
SLOTS_MIB = 256
# What D: may hold besides \\dross for `resident` to go on: what XP keeps on every NTFS volume (lower case).
D_ALLOWED = {'recycler', 'system volume information', 'dross'}
# The program that makes and reads the boot slots' FAT here (user/boot-slots), built on demand.
ROOT = Path(__file__).resolve().parents[1]
SLOTS_HOST = ROOT / 'target' / 'debug' / 'boot-slots-host'
# How long GRUB's watchdog gives a trial image from the slots to boot OK before it restarts the machine, so that GRUB
# starts the previous one. The desktop answered SSH about 100 s after XP went down (HARDWARE.md, "The desktop"), and
# boot-update waits up to 150 s after its start for init's booted OK; ali-watchdog stops the count once it has.
TRIAL_WATCHDOG_SECONDS = 300


# GRUB's environment block for runs nobody attends (`boot`): GRUB reads it on every start and writes it in place.
GRUBENV = DIR + '\\grubenv'
# XP's own loader, copied from C:\\ntldr with the name of its menu file changed (XP_INI), and that menu: XP alone,
# no waiting. GRUB starts XP through them, so that NTLDR's default (GRUB, once `setup` has made it that) doesn't
# bring the machine straight back to GRUB.
XPLDR = DIR + '\\xpldr'
XP_INI = 'C:\\boot.xpi'
# Seconds between asking XP to restart (`boot`) and its restart, time to close the telnet session first.
RESTART_DELAY = 10
# DrossRestart (vaio/xp-restart/drossrst.c): at the end of XP's shutdown it sets the clock's alarm 10 s ahead and
# switches the machine off into ACPI S4, and the alarm switches it on again: a cold start. Every warm restart after XP
# had run stopped in the BIOS at "0211: Keyboard error, press <F1> to resume", with nothing on the keyboard, XP's own
# and the chipset watchdog's alike (seven of seven, 2026-12-12); Dross's restarts and power-on never did. A kernel
# service started on demand, by `boot` only, seconds before the restart it asks for; `uninstall` deletes it.
RESTART_DRIVER = DIR + '\\drossrst.sys'
RESTART_SERVICE = 'DrossRestart'
RESTART_DRIVER_BUILT = Path(__file__).resolve().parents[1] / 'target' / 'i586' / 'xp-restart' / 'drossrst.sys'
# DrossProbe (vaio/xp-restart/drossprb.c): reads the state a restart could carry from XP into the BIOS (the clock's
# CMOS bytes, PCI configuration, the USB controllers' registers, the ACPI tables XP's registry lacks) into its service
# key, writing nothing else. `probe` loads it, exports the key and unloads it.
PROBE_DRIVER = DIR + '\\drossprb.sys'
PROBE_SERVICE = 'DrossProbe'
PROBE_DRIVER_BUILT = RESTART_DRIVER_BUILT.with_name('drossprb.sys')


def grub_cfg(halt=False):
    """disk.py's menu, which finds the kernel and bundle at /dross on the partition GRUB booted from, entries for
    going back to XP, Dross from the boot slots on D:, and what makes a run nobody attends possible. HALT gives the
    kernel `end=halt`: a run that passes stops with its log on the screen instead of switching the machine off, for a
    test with someone (or a camera) watching.

    Once `setup` has made GRUB the default in XP's boot menu, every start of the machine comes here. GRUB reads
    C:\\dross\\grubenv: `boot` sets dross_once=1 there (and dross_kernel and dross_bundle, the kit's files) before restarting XP, and
    GRUB puts it back to 0 before it starts that one run of Dross; dross_next=xp then brings the next start to XP,
    whatever ended the run (Dross restarting the machine, the watchdog, the power button). Otherwise the default is
    dross_default's: `xp` once `setup` has run, `dross` once `resident` has (Dross from D:'s slots, when GRUB finds
    them), and C:'s Dross before either, with 3 seconds to choose another.

    The slots (user/boot-slots) are D:\\dross\\boot.img, a FAT image whose images are tar archives of a kernel and a
    bundle (i586/build-graph.py's boot.bin). As boot-slots' markers say: the rollback marker, or no boot.bin, loads
    previous.bin; a trial marker (an environment block naming the trial) loads boot.bin once, with the chipset's
    watchdog armed, and its name kept in grubenv as dross_tried; a start that finds that trial still unconfirmed loads
    previous.bin, and boot-update there puts the slots back. The kernel is told the slot (dross-boot-slot)."""
    import disk
    # Every restart on the machine is a switch-off and the clock's alarm (restart=cycle): a warm one after USB drivers
    # have run stops in the BIOS at "0211: Keyboard error" until F1 (HARDWARE.md, "Restarts").
    menu = disk.GRUB_CFG.replace('multiboot /dross/kernel\n', 'multiboot /dross/kernel restart=cycle\n')
    if halt:
        menu = menu.replace('multiboot /dross/kernel restart=cycle\n', 'multiboot /dross/kernel restart=cycle end=halt\n')
    modes = ','.join(disk.MODES)
    trial = watchdog_value(TRIAL_WATCHDOG_SECONDS)
    return menu + f"""
# The installed kernel and bundle in /dross, unless the environment block names a kit's (KIT), which `start` puts
# beside them.
set dross_kernel=kernel
set dross_bundle=bundle
load_env -f /dross/grubenv dross_once dross_args dross_watchdog dross_default dross_next dross_kernel dross_bundle dross_tried dross_xp_seen

# One run for vaio/xp.py `start`: the kernel restarts the machine when the run ends, passed or failed (end=reset), by
# switching it off for the clock's alarm (restart=cycle), and draws large letters for the camera (font=large);
# dross_args adds to that (`start` gives end=cycle there, which wins).
menuentry 'Dross, once' --id once {{
    multiboot /dross/${{dross_kernel}} end=reset restart=cycle font=large ${{dross_args}}
    module /dross/${{dross_bundle}}
    set gfxpayload={modes}
}}

menuentry 'Windows XP' --id xp {{
    ntldr /dross/xpldr
}}

menuentry 'Windows XP, through its own boot menu' {{
    ntldr /ntldr
}}

# Dross at home on D: (vaio/xp.py `resident`): the image boot-slots' markers choose, from D:\\dross\\boot.img.
set dross_slots=
set dross_resident=
search --no-floppy --file --set=dross_slots /dross/boot.img
if [ -n "${{dross_slots}}" ]; then
    loopback dross_slots (${{dross_slots}})/dross/boot.img
    # Dross asked for XP once (boot-slots' other_once, through tools/platform.py's vaio_to_xp): a request number not
    # yet seen here is this start's, and is spent by saving it.
    if [ -f (dross_slots)/dross/other-once ]; then
        set dross_other=
        load_env -f (dross_slots)/dross/other-once dross_other
        if [ -n "${{dross_other}}" ]; then
            if [ "${{dross_other}}" != "${{dross_xp_seen}}" ]; then
                set dross_xp_seen="${{dross_other}}"
                save_env -f /dross/grubenv dross_xp_seen
                set dross_next=xp
            fi
        fi
    fi
    set dross_slot=boot
    if [ -f (dross_slots)/dross/rollback ]; then
        set dross_slot=previous
    elif [ ! -f (dross_slots)/dross/boot.bin ]; then
        set dross_slot=previous
    elif [ -f (dross_slots)/dross/trial ]; then
        set dross_trial=unnamed
        load_env -f (dross_slots)/dross/trial dross_trial
        if [ "${{dross_tried}}" = "${{dross_trial}}" ]; then
            # This trial has had its start and was never confirmed: the watchdog, or a hand, ended it.
            set dross_slot=previous
        else
            set dross_slot=trial
        fi
    fi
    set dross_image=/dross/boot.bin
    if [ "${{dross_slot}}" = "previous" ]; then
        set dross_image=/dross/previous.bin
    fi
    if [ -f (dross_slots)${{dross_image}} ]; then
        set dross_resident=1
    fi
    menuentry "Dross, the ${{dross_slot}} image from D:" --id dross {{
        loopback dross_image (dross_slots)${{dross_image}}
        if multiboot (dross_image)/kernel restart=cycle dross-boot-slot=${{dross_slot}}; then
            if module (dross_image)/bundle; then
                if [ "${{dross_slot}}" = "trial" ]; then
                    # The trial's one start, once GRUB has it loaded (one it can't load falls back to the previous
                    # image, untried and unarmed): the chipset's watchdog restarts a trial that never boots OK, and
                    # ali-watchdog stops it once boot-update has confirmed it.
                    set dross_tried="${{dross_trial}}"
                    save_env -f /dross/grubenv dross_tried
                    setpci -d 10b9:7101 cc.l={trial}:020000ff
                fi
            fi
        fi
        set gfxpayload={modes}
    }}
    menuentry 'Dross, the previous image from D:' --id dross-previous {{
        # Never a trial: the watchdog stays stopped.
        setpci -d 10b9:7101 cc.l=0:020000ff
        loopback -d dross_image
        loopback dross_image (dross_slots)/dross/previous.bin
        multiboot (dross_image)/kernel restart=cycle dross-boot-slot=previous
        module (dross_image)/bundle
        set gfxpayload={modes}
    }}
fi

if [ "${{dross_once}}" = "1" ]; then
    set dross_once=0
    save_env -f /dross/grubenv dross_once
    # The chipset's watchdog (the ALi M7101 power management unit's register 0xcc, which Linux's alim1535_wdt drives):
    # dross_watchdog's count, unit and reset bit restart the machine if the run outlasts it.
    if [ -n "${{dross_watchdog}}" ]; then
        setpci -d 10b9:7101 cc.l=${{dross_watchdog}}:020000ff
    fi
    set default=once
    set timeout=0
else
    # Stopped on every other way through: a warm restart may leave it counting, and XP knows nothing of it. A trial
    # from D: arms it again as it starts.
    setpci -d 10b9:7101 cc.l=0:020000ff
    if [ "${{dross_next}}" = "xp" ]; then
        # XP once, after a kit, whatever the default: `start` asks for it, so that `back` finds XP.
        set dross_next=
        save_env -f /dross/grubenv dross_next
        set default=xp
    elif [ "${{dross_default}}" = "xp" ]; then
        set default=xp
    elif [ "${{dross_default}}" = "dross" ]; then
        if [ -n "${{dross_resident}}" ]; then
            set default=dross
            set fallback=dross-previous
        else
            # No image on D: to start: XP, rather than a menu that waits for a hand.
            set default=xp
        fi
    fi
fi
"""


def grubenv(**values):
    """GRUB's 1024-byte environment block with VALUES, as grub-editenv writes one."""
    text = '# GRUB Environment Block\n' + ''.join(f'{name}={value}\n' for name, value in values.items())
    if len(text) > 1024 or any('\n' in str(v) or '\\' in str(v) for v in values.values()):
        raise ValueError('too much, or a value GRUB would read differently, for an environment block')
    return (text + '#' * (1024 - len(text))).encode()


def parse_grubenv(data):
    """{name: value} of an environment block, its comments and padding skipped, as GRUB reads it."""
    text = data.decode('latin-1')
    if not text.startswith('# GRUB Environment Block\n'):
        raise ValueError('not a GRUB environment block')
    return dict(line.split('=', 1) for line in text.split('\n')[1:] if '=' in line and not line.startswith('#'))


def update_grubenv(xp, defaults=None, **values):
    """Sets VALUES in C:\\dross\\grubenv, and DEFAULTS where it has none, keeping everything else there: GRUB's own
    dross_tried (the boot slots' last trial started) among them."""
    current = parse_grubenv(get(xp, GRUBENV)) if size(xp, GRUBENV) is not None else {}
    for name, value in (defaults or {}).items():
        current.setdefault(name, str(value))
    current.update({name: str(value) for name, value in values.items()})
    put_bytes(xp, grubenv(**current), GRUBENV)
    return current


def watchdog_value(seconds):
    """Register 0xcc's low byte and reset bit for the ALi watchdog to restart the machine after SECONDS, as Linux's
    alim1535_wdt sets them: the count in bits 0-5, its unit in bits 6-7 (seconds, minutes, five minutes), and bit 25
    to restart. Hex digits for GRUB's setpci."""
    if seconds < 1:
        raise ValueError('the watchdog needs at least a second')
    if seconds < 60:
        bits = seconds | 1 << 6
    elif seconds < 3600:
        bits = seconds // 60 | 1 << 7
    elif seconds < 18000:
        bits = seconds // 300 | 1 << 6 | 1 << 7
    else:
        raise ValueError('the watchdog counts up to 5 hours')
    return f'{1 << 25 | bits:08x}'


def is_entry(line):
    return line.strip().lower().startswith('c:\\g2ldr.mbr=')


def add_entry(text):
    """boot.ini with Dross's line at the end of [operating systems], replacing one already there, and every other
    byte as it was. A menu timeout of 0 (no menu at all) becomes 10 seconds, or Dross could never be chosen."""
    newline = '\r\n' if '\r\n' in text else '\n'
    lines = text.split(newline)
    # A final newline leaves an empty last item, kept so the file still ends with one.
    ending = lines[-1] == ''
    if ending:
        lines.pop()
    lines = [line for line in lines if not is_entry(line)]
    section = None
    last = None
    for i, line in enumerate(lines):
        stripped = line.strip().lower()
        if stripped.startswith('['):
            section = stripped
        elif section == '[boot loader]' and stripped.replace(' ', '') == 'timeout=0':
            lines[i] = 'timeout=10'
        if section == '[operating systems]' and stripped:
            last = i
    if last is None:
        raise ValueError('boot.ini has no [operating systems] section with an entry; not touching it')
    lines.insert(last + 1, ENTRY)
    return newline.join(lines) + (newline if ending else '')


class Telnet:
    """XP's telnet service, as a command line: answers its option negotiation, logs in, and runs one command at a
    time, reading until a marker the command echoes after it."""

    def __init__(self, host, user, password):
        self.socket = socket.create_connection((host, 23), timeout=10)
        self.read_until(b'login:', 20)
        # Window size (NAWS): 200 columns, 24 rows, wide enough that no command line here wraps.
        self.socket.sendall(b'\xff\xfb\x1f\xff\xfa\x1f\x00\xc8\x00\x18\xff\xf0')
        self.socket.sendall(user.encode() + b'\r\n')
        self.read_until(b'password:', 20)
        # A bare carriage return: XP's service takes the rest of a line ending as part of the password.
        self.socket.sendall(password.encode() + b'\r')
        self.read_until(b'>', 30)
        self.count = 0

    def negotiate(self, data):
        """Answers DO and WILL: yes to binary, terminal size and suppress-go-ahead, no to the rest. Returns the
        bytes with the commands taken out."""
        out = bytearray()
        reply = bytearray()
        i = 0
        while i < len(data):
            if data[i] == 0xff and i + 1 < len(data):
                command = data[i + 1]
                if command == 0xfa:
                    end = data.find(b'\xff\xf0', i)
                    i = end + 2 if end >= 0 else len(data)
                    continue
                if command in (0xfb, 0xfc, 0xfd, 0xfe) and i + 2 < len(data):
                    option = data[i + 2]
                    if command == 0xfd:
                        reply += bytes([0xff, 0xfb if option in (0x00, 0x1f) else 0xfc, option])
                    elif command == 0xfb:
                        reply += bytes([0xff, 0xfd if option in (0x00, 0x01, 0x03) else 0xfe, option])
                    i += 3
                    continue
                if command == 0xff:
                    out.append(0xff)
                i += 2
                continue
            out.append(data[i])
            i += 1
        if reply:
            self.socket.sendall(bytes(reply))
        return bytes(out)

    def read_until(self, marker, seconds):
        """Reads until MARKER (bytes, any case, or a compiled pattern) has arrived; returns all that was read."""
        found = marker.search if isinstance(marker, re.Pattern) else lambda seen: marker.lower() in seen.lower()
        seen = b''
        deadline = time.monotonic() + seconds
        while not found(seen):
            if time.monotonic() > deadline:
                raise TimeoutError(f'no {marker!r} from the VAIO in {seconds} s; got {seen[-300:]!r}')
            self.socket.settimeout(max(0.1, deadline - time.monotonic()))
            try:
                data = self.socket.recv(4096)
            except socket.timeout:
                continue
            if not data:
                raise ConnectionError('the VAIO closed the connection')
            seen += self.negotiate(data)
        return seen

    def run(self, command, seconds=60):
        """Runs one cmd.exe command line; returns its output (screen control codes taken out) and whether it
        failed: 0, or 1 for an exit status of 1 or more. `cd .` clears the status first; `if errorlevel` reads it
        when it runs, where %ERRORLEVEL% would be read with the line, before the command. A command that starts
        with `if` or `for` must be in parentheses, or it takes what follows it on the line as its own."""
        self.count += 1
        marker = f'DROSS-{os.getpid()}-{self.count}'
        # In the command line the caret splits the marker, so the line as echoed doesn't match it; echo prints it
        # whole.
        split = marker[:5] + '^' + marker[5:]
        line = f'cd . & {command} & if errorlevel 1 (echo {split} 1) else (echo {split} 0)'
        self.socket.sendall(line.encode('latin-1') + b'\r\n')
        text = self.read_until(re.compile(re.escape(marker.encode()) + rb' [01]\r?\n'), seconds)
        text = re.sub(r'\x1b\[[0-9;?]*[A-Za-z]', '', text.decode('latin-1')).replace('\r', '')
        body, _, status = text.rpartition(marker)
        # The echoed command line comes first; the output is what follows it.
        body = body.split('\n', 1)[1] if '\n' in body else ''
        return body.rstrip('\n'), int(status.split()[0])

    def check(self, command, seconds=60):
        output, status = self.run(command, seconds)
        if status != 0:
            raise RuntimeError(f'on the VAIO, `{command}` failed with {status}:\n{output}')
        return output

    def close(self):
        """Logs out; nothing if the connection is gone already (XP restarting)."""
        try:
            self.socket.sendall(b'exit\r\n')
        except OSError:
            pass
        finally:
            self.socket.close()


class Served:
    """An HTTP server on every address of this machine (the other project found that one bound to the cable's
    address alone stops answering after the cable's interface comes back), serving the named files only, while the
    `with` block runs."""

    def __init__(self, files):
        self.files = files
        # What the VAIO sent with send.vbs, by name.
        self.received = {}

    def __enter__(self):
        files = self.files
        received = self.received

        class Handler(http.server.BaseHTTPRequestHandler):
            def do_POST(self):
                length = int(self.headers.get('Content-Length', 0))
                received[self.path.lstrip('/')] = self.rfile.read(length)
                self.send_response(200)
                self.send_header('Content-Length', '0')
                self.end_headers()

            def do_GET(self):
                piece = files.get(self.path.lstrip('/'))
                if piece is None:
                    self.send_error(404)
                    return
                path, offset, length = piece
                with open(path, 'rb') as file:
                    file.seek(offset)
                    data = file.read(length)
                self.send_response(200)
                self.send_header('Content-Type', 'application/octet-stream')
                self.send_header('Content-Length', str(len(data)))
                self.end_headers()
                self.wfile.write(data)

            def log_message(self, *arguments):
                pass

        self.server = http.server.ThreadingHTTPServer(('0.0.0.0', PORT), Handler)
        threading.Thread(target=self.server.serve_forever, daemon=True).start()
        return self

    def __exit__(self, *arguments):
        self.server.shutdown()
        self.server.server_close()


# Sends PATH's bytes to URL: send.vbs PATH URL. Exit 1 on anything but a 200 reply.
SEND_VBS = [
    'Set a = WScript.Arguments',
    'Set s = CreateObject("ADODB.Stream")',
    's.Type = 1',
    's.Open',
    's.LoadFromFile a(0)',
    'Set x = CreateObject("MSXML2.XMLHTTP")',
    'x.Open "POST", a(1), False',
    'x.Send s.Read',
    'If x.Status ^<^> 200 Then WScript.Quit 1',
]
# Fetches URL to PATH, replacing it: fetch.vbs URL PATH. Exit 1 on anything but a whole 200 reply.
FETCH_VBS = [
    'Set a = WScript.Arguments',
    'Set x = CreateObject("MSXML2.XMLHTTP")',
    'x.Open "GET", a(0), False',
    'x.Send',
    'If x.Status ^<^> 200 Then WScript.Quit 1',
    'Set s = CreateObject("ADODB.Stream")',
    's.Type = 1',
    's.Open',
    's.Write x.ResponseBody',
    's.SaveToFile a(1), 2',
    's.Close',
]


def connect(host):
    try:
        user, password = LOGIN.read_text().splitlines()[:2]
    except (OSError, ValueError):
        sys.exit(f'xp.py: put the VAIO telnet login in {LOGIN} (two lines: user, password; mode 600)')
    try:
        return Telnet(host, user, password)
    except OSError as error:
        sys.exit(f'xp.py: cannot reach XP\'s telnet at {host}: {error}. Is the cable in, XP running, and '
                 f'`net start TlntSvr` run at its keyboard since it booted?')


def size(xp, path):
    # In parentheses: an `if` or `for` takes the rest of the line, `&` and all, as its own.
    output, status = xp.run(f'(for %I in ("{path}") do @echo %~zI)')
    return int(output.split()[-1]) if status == 0 and output.split() and output.split()[-1].isdigit() else None


def scripts(xp):
    """Writes fetch.vbs and send.vbs in C:\\dross. Each line is echoed with the redirection first, so that a line
    ending in a digit doesn't become a handle number."""
    xp.check(f'(if not exist {DIR} mkdir {DIR})')
    for name, lines in (('fetch.vbs', FETCH_VBS), ('send.vbs', SEND_VBS)):
        xp.check(f'(if exist {DIR}\\{name} del {DIR}\\{name})')
        for line in lines:
            xp.check(f'>>{DIR}\\{name} echo {line}')


def pieces(length):
    """(offset, length) of each fetch for a file of LENGTH bytes: one for an empty file."""
    return [(offset, min(PIECE, length - offset)) for offset in range(0, length, PIECE)] or [(0, 0)]


def put(xp, files):
    """Copies {local path: path on the VAIO} there, checking each size. A file over PIECE comes in pieces, each
    fetched beside it as FILE.0, FILE.1, ..., joined with one `copy /y /b FILE.0+FILE.1+... FILE` and deleted. (XP's
    copy given no destination writes the join into the current directory under the first file's name, and leaves
    the first file as it was.)"""
    scripts(xp)
    named = {f'{i}.{k}': (local, *piece) for i, local in enumerate(files)
             for k, piece in enumerate(pieces(Path(local).stat().st_size))}
    with Served(named):
        for i, local in enumerate(files):
            remote = files[local]
            want = Path(local).stat().st_size
            count = len(pieces(want))
            parts = [remote] if count == 1 else [f'{remote}.{k}' for k in range(count)]
            for k, part in enumerate(parts):
                xp.check(f'cscript //nologo {DIR}\\fetch.vbs http://{SELF}:{PORT}/{i}.{k} {part}', 600)
            if count > 1:
                xp.check(f'copy /y /b {"+".join(parts)} {remote}', 1800)
                xp.check(f'del {" ".join(parts)}')
            got = size(xp, remote)
            if got != want:
                raise RuntimeError(f'{remote} on the VAIO has {got} bytes, not {want}')
            print(f'xp.py: {remote}: {want} bytes')


def get(xp, remote):
    """A file's bytes from the VAIO, exactly."""
    scripts(xp)
    with Served({}) as served:
        xp.check(f'cscript //nologo {DIR}\\send.vbs {remote} http://{SELF}:{PORT}/file', 600)
    return served.received['file']


# XMLHTTP cannot post a whole 192/256 MiB image from a machine with 112 MiB RAM.
# Send one numbered chunk at a time. The PC-side receiver writes a private file;
# only a complete transfer is published. See results/vaio-c1msx-takeover-20261212.
FETCH_CHUNK = 2 << 20
SEND_LARGE = """Option Explicit
Dim s,x,n,b
Set s=CreateObject("ADODB.Stream")
s.Type=1
s.Open
s.LoadFromFile WScript.Arguments(0)
n=0
Do Until s.EOS
 b=s.Read(CLng(WScript.Arguments(2)))
 Set x=CreateObject("MSXML2.XMLHTTP")
 x.Open "POST",WScript.Arguments(1) & CStr(n),False
 x.Send b
 If x.Status <> 200 Then WScript.Quit 1
 n=n+1
Loop
s.Close
"""


def fetch_large(xp, remote, destination, size_bytes):
    """Read an offline image from XP. Incomplete reads and existing backups are never replaced."""
    if destination.exists():
        raise FileExistsError(f'backup destination already exists: {destination}')
    # Use only ordinary drive file paths in cmd.exe, never a device or shell expression.
    if not re.fullmatch(r'[A-Za-z]:\\(?:[\w .-]+\\)*[\w .-]+', remote):
        raise ValueError(f'not an ordinary image filename: {remote}')
    token = secrets.token_hex(16)
    script = DIR + '\\read-' + token + '.vbs'
    peer = xp.socket.getpeername()[0]
    with tempfile.NamedTemporaryFile(dir=destination.parent) as pending:
        class Receive(http.server.BaseHTTPRequestHandler):
            def do_POST(self):
                at = pending.tell()
                length = self.headers.get('Content-Length', '')
                count = min(FETCH_CHUNK, size_bytes-at)
                if (count <= 0 or self.client_address[0] != peer or self.path != f'/{token}/{at//FETCH_CHUNK}'
                        or length != str(count)):
                    self.send_error(400)
                    return
                self.connection.settimeout(30)
                data = self.rfile.read(count)
                if len(data) != count:
                    self.send_error(400)
                    return
                pending.write(data)
                self.send_response(200)
                self.send_header('Content-Length', '0')
                self.end_headers()

            def log_message(self, *args):
                pass

        with tempfile.TemporaryDirectory() as td:
            local = Path(td)/'read.vbs'
            local.write_text(SEND_LARGE)
            put(xp, {local: script})
        try:
            with http.server.HTTPServer((SELF, 0), Receive) as server:
                thread = threading.Thread(target=server.serve_forever, daemon=True)
                thread.start()
                try:
                    xp.check(f'cscript //nologo {script} "{remote}" http://{SELF}:{server.server_port}/{token}/ '
                             f'{FETCH_CHUNK}', 1800)
                finally:
                    server.shutdown()
                    thread.join()
            if pending.tell() != size_bytes:
                raise RuntimeError(f'short image from {remote}: {pending.tell()} of {size_bytes} bytes')
            pending.flush()
            os.fsync(pending.fileno())
            os.link(pending.name, destination)
        finally:
            xp.check(f'del {script}')


def boot_ini(xp):
    return get(xp, BOOT_INI).decode('latin-1')


def replace_boot_ini(xp, source):
    """Copies SOURCE (a file on the VAIO) over C:\\boot.ini, whose attributes NTLDR doesn't need but XP sets."""
    xp.check(f'attrib -r -s -h {BOOT_INI}')
    try:
        xp.check(f'copy /y {source} {BOOT_INI}')
    finally:
        xp.check(f'attrib +r +s +h {BOOT_INI}')


def write_boot_ini(xp, text):
    """Replaces C:\\boot.ini with TEXT, staged in C:\\dross first and read back after."""
    with tempfile.TemporaryDirectory() as scratch:
        new = Path(scratch) / 'boot.ini'
        new.write_bytes(text.encode('latin-1'))
        put(xp, {new: DIR + '\\boot.ini.new'})
    replace_boot_ini(xp, DIR + '\\boot.ini.new')
    xp.check(f'del {DIR}\\boot.ini.new')
    if boot_ini(xp) != text:
        raise RuntimeError('C:\\boot.ini does not read back as written; '
                           f'{SAVED_BOOT_INI} has the original')


def install(xp, kernel, bundle, g2ldr, g2ldr_mbr, halt=False, data=None, replace_data=False):
    with tempfile.TemporaryDirectory() as scratch:
        cfg = Path(scratch) / 'grub.cfg'
        cfg.write_text(grub_cfg(halt))
        files = {kernel: FILES['kernel'], bundle: FILES['bundle'], cfg: FILES['grub.cfg'], g2ldr: FILES['g2ldr'],
                 g2ldr_mbr: FILES['g2ldr.mbr']}
        # The data disk holds the user's files once Dross has run: only the first install puts it.
        if data and not replace_data and size(xp, FILES['data.img']) is not None:
            print(f'xp.py: {FILES["data.img"]} is there already, with the user\'s files: kept (--replace-data puts '
                  'this build\'s in its place)')
        elif data:
            files[data] = FILES['data.img']
        put(xp, files)
    current = boot_ini(xp)
    # The first install keeps boot.ini as XP had it, for uninstall: the bytes just read, sent back, because `copy`
    # doesn't see a hidden system file.
    if size(xp, SAVED_BOOT_INI) is None:
        with tempfile.TemporaryDirectory() as scratch:
            saved = Path(scratch) / 'boot.ini'
            saved.write_bytes(current.encode('latin-1'))
            put(xp, {saved: SAVED_BOOT_INI})
    wanted = add_entry(current)
    if wanted != current:
        write_boot_ini(xp, wanted)
    print('xp.py: installed; boot.ini now reads:')
    print(boot_ini(xp))


def remove_entry(text):
    newline = '\r\n' if '\r\n' in text else '\n'
    return newline.join(line for line in text.split(newline) if not is_entry(line))


def removals(remove_data):
    """The commands that take Dross's files off C: once boot.ini is back. The data disk holds the user's files, so it
    stays (with C:\\dross around it) unless asked for."""
    commands = [f'sc stop {RESTART_SERVICE}', f'sc delete {RESTART_SERVICE}', f'sc stop {PROBE_SERVICE}',
                f'sc delete {PROBE_SERVICE}']
    commands += [f'del /q {remote}' for remote in ('C:\\g2ldr', 'C:\\g2ldr.mbr', XP_INI)]
    if remove_data:
        return commands + [f'rmdir /s /q {DIR}']
    name = FILES['data.img'].rsplit('\\', 1)[1]
    # `for` takes the rest of the line, so it is in parentheses: xp.run adds its status check after it.
    return commands + [f'(for %F in ({DIR}\\*) do @if /i not "%~nxF"=="{name}" del /q /a "%F")', f'rmdir {DIR}']


def uninstall(xp, remove_data=False):
    if size(xp, SAVED_BOOT_INI) is not None:
        replace_boot_ini(xp, SAVED_BOOT_INI)
    else:
        current = boot_ini(xp)
        if remove_entry(current) != current:
            write_boot_ini(xp, remove_entry(current))
    for command in removals(remove_data):
        xp.run(command)
    if not remove_data and size(xp, FILES['data.img']) is not None:
        print(f'xp.py: kept {FILES["data.img"]}, the data disk with the user\'s files (--remove-data removes it)')
    if size(xp, SLOTS_IMG) is not None:
        print(f'xp.py: kept {D_DIR} (Dross\'s boot slots and data disk on D:): XP can delete the folder itself')
    print('xp.py: removed; boot.ini now reads:')
    print(boot_ini(xp))


def patched_ntldr(data):
    """NTLDR's bytes with the name of its menu file changed from boot.ini to boot.xpi where it opens it: the copy GRUB
    starts XP with reads C:\\boot.xpi and so never shows NTLDR's menu, whose default is GRUB once `setup` has run.
    XP SP2's NTLDR (250,032 bytes on the VAIO) has the name as a file twice, side by side, NUL-ended: `\\boot.ini` and
    `boot.ini`; its messages say BOOT.INI in capitals, and stay as they are. Refuses a loader without exactly those
    two names, or with the name in UTF-16."""
    names = [m.start() for m in re.finditer(rb'(?<=\x00)\\?boot\.ini(?=\x00)', data)]
    wide = len(re.findall(rb'(?i)b\x00o\x00o\x00t\x00\.\x00i\x00n\x00i\x00', data))
    if len(names) != 2 or wide:
        raise RuntimeError(f'NTLDR names the file boot.ini {len(names)} times in ASCII and {wide} in UTF-16: not the '
                           'loader this was made for; not patching it')
    out = bytearray(data)
    for at in names:
        at = data.index(b'boot.ini', at)
        out[at + 5:at + 8] = b'xpi'
    return bytes(out), len(names)


def boot_ini_values(text):
    """boot.ini's [boot loader] values and its [operating systems] lines."""
    values, systems, section = {}, [], None
    for line in text.replace('\r\n', '\n').split('\n'):
        stripped = line.strip()
        if stripped.startswith('['):
            section = stripped.lower()
        elif section == '[boot loader]' and '=' in stripped:
            name, value = stripped.split('=', 1)
            values[name.strip().lower()] = value.strip()
        elif section == '[operating systems]' and stripped:
            systems.append(stripped)
    return values, systems


def xp_ini(original):
    """C:\\boot.xpi: the original boot.ini's default Windows entry alone, started at once."""
    values, systems = boot_ini_values(original)
    default = values.get('default', '')
    entry = next((line for line in systems if line.split('=', 1)[0].strip().lower() == default.lower()), None)
    if not default.lower().startswith('multi(') or entry is None:
        raise RuntimeError(f'boot.ini\'s default {default!r} is not a Windows entry this knows; not making boot.xpi')
    return f'[boot loader]\r\ntimeout=0\r\ndefault={default}\r\n[operating systems]\r\n{entry}\r\n'


def grub_default(text):
    """boot.ini with GRUB's line (ENTRY) as the default, 3 seconds to choose another, and the rest as it was."""
    newline = '\r\n' if '\r\n' in text else '\n'
    lines, section = text.split(newline), None
    for i, line in enumerate(lines):
        stripped = line.strip().lower()
        if stripped.startswith('['):
            section = stripped
        elif section == '[boot loader]' and stripped.replace(' ', '').startswith('default='):
            lines[i] = 'default=' + ENTRY.split('=', 1)[0]
        elif section == '[boot loader]' and stripped.replace(' ', '').startswith('timeout='):
            lines[i] = 'timeout=3'
    return newline.join(lines)


def put_bytes(xp, data, remote):
    with tempfile.TemporaryDirectory() as scratch:
        local = Path(scratch) / 'file'
        local.write_bytes(data)
        put(xp, {local: remote})
    if get(xp, remote) != data:
        raise RuntimeError(f'{remote} on the VAIO does not read back as written')


def setup(xp, default=None):
    """What runs nobody attends need, once, after `install`: XP starts its telnet service at every boot; XP's loader
    copy and its own menu (XPLDR, XP_INI) for GRUB to start XP through; grubenv saying what GRUB's default is (DEFAULT;
    without it, what grubenv says already, and XP if nothing); and then GRUB as the default in XP's boot menu, with 3
    seconds to choose XP's own entry there. A machine left alone still ends up in XP, through GRUB, until `resident`
    makes Dross from D: the default. `uninstall` undoes all but the telnet service's start."""
    if size(xp, FILES['g2ldr']) is None or size(xp, FILES['grub.cfg']) is None:
        raise RuntimeError('install first: GRUB is not on C:')
    xp.check('sc config TlntSvr start= auto')
    print('xp.py: XP starts its telnet service at every boot')
    original = get(xp, SAVED_BOOT_INI).decode('latin-1') if size(xp, SAVED_BOOT_INI) is not None else boot_ini(xp)
    loader, count = patched_ntldr(get(xp, 'C:\\ntldr'))
    put_bytes(xp, loader, XPLDR)
    print(f'xp.py: {XPLDR}: NTLDR reading {XP_INI} ({count} names changed)')
    put_bytes(xp, xp_ini(original).encode('latin-1'), XP_INI)
    print(f'xp.py: {XP_INI}: {xp_ini(original).splitlines()[-1]}')
    with tempfile.TemporaryDirectory() as scratch:
        cfg = Path(scratch) / 'grub.cfg'
        cfg.write_text(grub_cfg())
        put(xp, {cfg: FILES['grub.cfg']})
    values = {'dross_once': 0, **({'dross_default': default} if default else {})}
    env = update_grubenv(xp, defaults={'dross_default': 'xp'}, **values)
    print(f'xp.py: {GRUBENV}: GRUB\'s default is {env["dross_default"]}')
    current = boot_ini(xp)
    wanted = grub_default(add_entry(current))
    if wanted != current:
        write_boot_ini(xp, wanted)
    print('xp.py: set up; boot.ini now reads:')
    print(boot_ini(xp))


def runs(data, unit=1 << 20):
    """(offset, length, zero) for DATA in pieces of UNIT bytes, neighbours of one kind joined; zero: all zero bytes."""
    out = []
    for at in range(0, len(data), unit):
        piece = data[at:at + unit]
        zero = not piece.strip(b'\0')
        if out and out[-1][2] == zero:
            out[-1][1] += len(piece)
        else:
            out.append([at, len(piece), zero])
    return [tuple(run) for run in out]


def put_sparse(xp, local, remote):
    """LOCAL to REMOTE, sending only what isn't zeros (the boot slots' image is mostly free space): each run of zeros
    is made there by `fsutil file createnew`, the rest fetched, and the pieces joined by `copy /b`, which writes every
    byte, so the file is one NTFS keeps whole and written to its end, as filedisk wants it."""
    data = Path(local).read_bytes()
    parts, sends = [], {}
    with tempfile.TemporaryDirectory() as scratch:
        for k, (offset, length, zero) in enumerate(runs(data)):
            part = f'{remote}.{k}'
            parts.append(part)
            if zero:
                xp.check(f'(if exist {part} del {part})')
                xp.check(f'fsutil file createnew {part} {length}')
            else:
                piece = Path(scratch) / str(k)
                piece.write_bytes(data[offset:offset + length])
                sends[piece] = part
        put(xp, sends)
    xp.check(f'copy /y /b {"+".join(parts)} {remote}', 1800)
    xp.check(f'del {" ".join(parts)}')
    got = size(xp, remote)
    if got != len(data):
        raise RuntimeError(f'{remote} on the VAIO has {got} bytes, not {len(data)}')
    print(f'xp.py: {remote}: {len(data)} bytes, {sum(n for _, n, zero in runs(data) if not zero)} of them sent')


def slots_image(boot_bin, directory):
    """D:\\dross\\boot.img as `resident` makes it: a new FAT of SLOTS_MIB (boot-slots-host `format`) with BOOT_BIN in
    its boot slot, no trial. In DIRECTORY."""
    subprocess.run(['cargo', 'build', '--locked', '-q', '-p', 'boot-slots', '--features', 'host', '--bin',
                    'boot-slots-host'], cwd=ROOT, check=True)
    image = Path(directory) / 'boot.img'
    blocks = str(SLOTS_MIB << 8)   # 4096-byte blocks
    for command in (['format'], ['install', str(boot_bin)]):
        subprocess.run([str(SLOTS_HOST), str(image), '0', blocks, *command], check=True, stdout=subprocess.DEVNULL)
    status = subprocess.run([str(SLOTS_HOST), str(image), '0', blocks, 'status'], check=True, capture_output=True,
                            text=True).stdout
    sha256 = hashlib.sha256(Path(boot_bin).read_bytes()).hexdigest()
    if f'boot_sha256: Some("{sha256}")' not in status or 'trial: false' not in status:
        raise RuntimeError(f'the new boot slots do not hold {boot_bin}: {status}')
    return image


def d_drive(xp):
    """Refuses a D: that isn't NTFS or holds anything of the user's: what XP keeps on every volume and \\dross only."""
    info, _ = xp.run('fsutil fsinfo volumeinfo D:\\')
    if not re.search(r'File System Name\s*:\s*NTFS', info):
        raise RuntimeError(f'D: is not an NTFS volume, as the second partition is: {info.strip()[:300]}')
    listing, status = xp.run('dir /a /b D:\\')
    names = [line.strip() for line in listing.splitlines() if line.strip()]
    others = [name for name in names if name.lower() not in D_ALLOWED]
    if status != 0 or others:
        raise RuntimeError(f'D: holds {others or listing.strip()[:200]} besides RECYCLER, System Volume Information and '
                           '\\dross: not touching it. Move those elsewhere first, or say otherwise')
    return names


def resident(xp, boot_bin, g2ldr, g2ldr_mbr, data=None):
    """Dross at home on D:, once (see the module's description): the boot slots and the data disk in D:\\dross, GRUB's
    loader and menu on C:, then `setup` with Dross from D: as GRUB's default. Each file goes in under a new name and is
    renamed only once whole; what is on D: already (the slots, the user's data disk) stays, so it can be run again.
    The data disk is a copy of C:'s, which stays, or DATA when C: has none."""
    names = d_drive(xp)
    print(f'xp.py: D: holds {", ".join(names) or "nothing"}: going on')
    xp.check(f'(if not exist {D_DIR} mkdir {D_DIR})')
    if size(xp, D_DATA) is not None:
        print(f'xp.py: {D_DATA} is there already, with the user\'s files: kept')
    else:
        if size(xp, FILES['data.img']) is not None:
            xp.check(f'copy /y /b {FILES["data.img"]} {D_DATA}.new', 1800)
            want = size(xp, FILES['data.img'])
        elif data is not None:
            put(xp, {data: D_DATA + '.new'})
            want = Path(data).stat().st_size
        else:
            raise RuntimeError(f'no {FILES["data.img"]} to copy to D:: give --data (the build\'s data.img)')
        if size(xp, D_DATA + '.new') != want:
            raise RuntimeError(f'{D_DATA}.new is not {want} bytes')
        xp.check(f'ren {D_DATA}.new data.img')
        print(f'xp.py: {D_DATA}: {want} bytes, the data disk')
    if size(xp, SLOTS_IMG) is not None:
        print(f'xp.py: {SLOTS_IMG} is there already: kept (cargo xtask install vaio puts new images in it)')
    else:
        with tempfile.TemporaryDirectory() as scratch:
            put_sparse(xp, slots_image(boot_bin, scratch), SLOTS_IMG + '.new')
        xp.check(f'ren {SLOTS_IMG}.new boot.img')
    with tempfile.TemporaryDirectory() as scratch:
        cfg = Path(scratch) / 'grub.cfg'
        cfg.write_text(grub_cfg())
        put(xp, {g2ldr: FILES['g2ldr'], g2ldr_mbr: FILES['g2ldr.mbr'], cfg: FILES['grub.cfg']})
    # The original boot.ini, before GRUB's line, for `uninstall`; `install` keeps one too.
    if size(xp, SAVED_BOOT_INI) is None:
        put_bytes(xp, boot_ini(xp).encode('latin-1'), SAVED_BOOT_INI)
    setup(xp, default='dross')
    print('xp.py: Dross from D: is the default at every start; XP is one choice away in both menus')


def restart(xp, restart_driver=RESTART_DRIVER_BUILT):
    """Leaves XP for GRUB's default (Dross from D: once `resident` has run): no one-run entry pending, no XP-once after
    a kit; XP's restart switched off and on by RESTART_DRIVER, as `start` has it (None: XP's own restart)."""
    if restart_driver is not None and not Path(restart_driver).is_file():
        raise RuntimeError(f'{restart_driver} is missing: build it with vaio/xp-restart/build.sh (or --xp-restart)')
    env = update_grubenv(xp, defaults={'dross_default': 'xp'}, dross_once=0, dross_next='')
    if restart_driver is not None:
        load_restart_driver(xp, restart_driver)
    print(f'xp.py: GRUB\'s default is {env["dross_default"]}; restarting XP in {RESTART_DELAY} s')
    xp.check(f'shutdown -r -f -t {RESTART_DELAY}', 30)


def link_up():
    """Whether XP's telnet port answers on the cable."""
    try:
        socket.create_connection((HOST, 23), timeout=3).close()
        return True
    except OSError:
        return False


def adapter_mac(ipconfig, address=HOST):
    """The MAC address, as aa:bb:cc:dd:ee:ff, of the adapter `ipconfig /all` says has ADDRESS (the cable's USB
    Ethernet adapter, which Dross drives as well); None if no adapter has it."""
    for block in re.split(r'\r?\n(?=\S)', ipconfig):
        if re.search(r'IP Address[ .]*: ' + re.escape(address) + r'\b', block):
            found = re.search(r'Physical Address[ .]*: ([0-9A-Fa-f]{2}(?:-[0-9A-Fa-f]{2}){5})', block)
            if found:
                return found.group(1).replace('-', ':').lower()
    return None


def sc(xp, words, allowed=()):
    """One `sc` command; its output. XP's sc.exe ends with status 0 whatever happened, so its failure is read from
    what it prints ("[SC] OpenService FAILED 1060: ..."): an error unless its code is in ALLOWED."""
    output, _ = xp.run(f'sc {words}')
    failed = re.search(r'FAILED (\d+)', output)
    if failed and int(failed.group(1)) not in allowed:
        raise RuntimeError(f'on the VAIO, `sc {words}` failed:\n{output}')
    return output


def load_driver(xp, driver, service, remote, display):
    """Puts DRIVER at REMOTE, as the kernel service SERVICE started on demand (never at boot), and starts it."""
    # A copy still loaded is stopped first (1060: no such service yet; 1062: not started).
    sc(xp, f'stop {service}', allowed=(1060, 1062))
    put(xp, {driver: remote})
    # XP's service manager makes the NT path (\??\C:\...) from the Win32 one itself; given an NT path it adds another.
    if 'FAILED 1060' in sc(xp, f'query {service}', allowed=(1060,)):
        sc(xp, f'create {service} type= kernel start= demand error= ignore binPath= {remote} DisplayName= "{display}"')
    else:
        sc(xp, f'config {service} type= kernel start= demand error= ignore binPath= {remote} DisplayName= "{display}"')
    sc(xp, f'start {service}')
    state = sc(xp, f'query {service}')
    if 'RUNNING' not in state:
        raise RuntimeError(f'{service} did not start:\n{state}')


def load_restart_driver(xp, driver):
    """Loads DRIVER (DrossRestart) from RESTART_DRIVER: XP's next shutdown then ends with the machine switched off and
    on again by the clock's alarm."""
    load_driver(xp, driver, RESTART_SERVICE, RESTART_DRIVER, 'Dross: restart by switching off and on')
    print(f"xp.py: {RESTART_SERVICE} loaded: XP's restart switches the machine off, the clock's alarm on again")


def boot(xp, kernel, bundle, arguments='', watchdog_minutes=10, host=HOST, restart_driver=RESTART_DRIVER_BUILT,
         end='cycle'):
    """One run of KERNEL and BUNDLE with nobody there: `start`, then `back`. Returns whether GRUB took the run (it
    leaves dross_once=0) and the seconds XP was away."""
    started = start(xp, kernel, bundle, arguments, watchdog_minutes, restart_driver, end)
    return back(started, (watchdog_minutes or 30) * 60 + 600, host)


def start(xp, kernel, bundle, arguments='', watchdog_minutes=10, restart_driver=RESTART_DRIVER_BUILT, end='cycle'):
    """Starts one run of Dross and returns once XP has gone down for it (time.monotonic() at the restart): puts
    KERNEL and BUNDLE on C: at KIT's names, beside those `install` put there (None for both: the installed one runs),
    with this grub.cfg, sets dross_once=1, which files run (dross_kernel, dross_bundle), dross_next=xp (XP again after
    the run, even on a machine whose default is Dross from D:) and the watchdog (unless 0 minutes) in grubenv, keeping
    the rest, and restarts XP (switched off and on by RESTART_DRIVER; None: XP's own restart). Closes XP."""
    if (kernel is None) != (bundle is None):
        raise ValueError('a kit is a kernel and its bundle: give both, or neither for the installed desktop')
    if restart_driver is not None and not Path(restart_driver).is_file():
        raise RuntimeError(f'{restart_driver} is missing: build it with vaio/xp-restart/build.sh (or --xp-restart)')
    if 'default=' + ENTRY.split('=', 1)[0].lower() not in boot_ini(xp).lower().replace(' ', ''):
        raise RuntimeError('XP\'s boot menu does not default to GRUB: run `setup` first')
    if size(xp, XPLDR) is None or size(xp, XP_INI) is None:
        raise RuntimeError(f'{XPLDR} or {XP_INI} is missing: run `setup` first')
    with tempfile.TemporaryDirectory() as scratch:
        cfg = Path(scratch) / 'grub.cfg'
        cfg.write_text(grub_cfg())
        files = {cfg: FILES['grub.cfg']}
        # GRUB's names for the two in /dross: a kit's, beside the installed ones (never over them, nor on D:), or the
        # installed ones.
        names = {}
        for what, local in (('kernel', kernel), ('bundle', bundle)):
            if local is not None:
                files[local] = KIT[what]
            names[f'dross_{what}'] = (KIT if local is not None else FILES)[what].rsplit('\\', 1)[1]
        put(xp, files)
    # How the run ends: `cycle`, the machine switched off and on again by the clock's alarm (a warm restart after a
    # system has set up the USB devices stops in the BIOS at "0211: Keyboard error" as it does after XP), or `reset`.
    values = {'dross_once': 1, 'dross_next': 'xp', **names, 'dross_args': f'end={end} {arguments}'.strip(),
              'dross_watchdog': watchdog_value(watchdog_minutes * 60) if watchdog_minutes else ''}
    if restart_driver is not None:
        load_restart_driver(xp, restart_driver)
    try:
        values = update_grubenv(xp, defaults={'dross_default': 'xp'}, **values)
        print(f'xp.py: one run set up ({values}); restarting XP in {RESTART_DELAY} s, with the telnet session closed')
        xp.check(f'shutdown -r -f -t {RESTART_DELAY}', 30)
    except BaseException:
        if restart_driver is not None:
            xp.run(f'sc stop {RESTART_SERVICE}')
        raise
    xp.close()
    started = time.monotonic()
    while link_up():
        if time.monotonic() - started > 120:
            raise RuntimeError('XP did not go down within 2 minutes of being restarted')
        time.sleep(2)
    print(f'xp.py: XP down after {time.monotonic() - started:.0f} s')
    return started


def back(started, limit, host=HOST):
    """Waits up to LIMIT seconds after STARTED (`start`'s time) for XP to answer on the cable again and log in.
    Returns whether GRUB took the run (it leaves dross_once=0) and the seconds XP was away."""
    print(f'xp.py: waiting for the run and XP')
    while not link_up():
        if time.monotonic() - started > limit:
            # Seen on the machine: a warm restart after XP stops in the BIOS at "0211: Keyboard error, press <F1>
            # to resume" (nothing on the keyboard); if the clock's alarm doesn't switch it on again it stays off; and
            # the USB Ethernet adapter may need replugging before the cable links.
            raise RuntimeError(f'XP is not back after {limit // 60} minutes: someone has to look at the machine (it '
                               'may be off, waiting for the power button; the BIOS may be waiting for F1 after "0211: '
                               'Keyboard error"; or the USB Ethernet adapter may need replugging)')
        time.sleep(5)
    away = time.monotonic() - started
    # The telnet service answers before XP has finished starting; a login can take a while longer.
    for _ in range(30):
        try:
            again = connect(host)
            break
        except SystemExit:
            time.sleep(10)
    else:
        raise RuntimeError('XP\'s telnet answers but won\'t log in')
    try:
        env = get(again, GRUBENV).decode(errors='replace')
    finally:
        again.close()
    took = 'dross_once=0' in env
    print(f'xp.py: XP back after {away:.0f} s; GRUB {"took" if took else "did NOT take"} the run')
    return took, away


def acpi(xp, directory):
    """XP keeps the firmware's DSDT, FADT (FACP) and RSDT under HKLM\\HARDWARE\\ACPI, each as one binary value. Exports
    that key and writes each table to DIRECTORY/NAME.aml, with the export itself beside them."""
    directory.mkdir(parents=True, exist_ok=True)
    xp.check(f'(if not exist {DIR} mkdir {DIR})')
    # XP's reg has no /y: an export over an existing file would ask.
    xp.check(f'(if exist {DIR}\\acpi.reg del {DIR}\\acpi.reg)')
    xp.check(f'reg export HKLM\\HARDWARE\\ACPI {DIR}\\acpi.reg', 120)
    exported = get(xp, DIR + '\\acpi.reg')
    xp.check(f'del {DIR}\\acpi.reg')
    (directory / 'acpi.reg').write_bytes(exported)
    for name, table in tables(exported.decode('utf-16')):
        (directory / f'{name}.aml').write_bytes(table)
        print(f'xp.py: {directory / name}.aml: {len(table)} bytes, signature {table[:4]!r}')


def tables(export):
    """(name, bytes) for each binary value in a `reg export` of HKLM\\HARDWARE\\ACPI: the key's first level under
    ACPI is the table's signature."""
    key = None
    value = None
    for line in export.replace('\\\r\n  ', '').replace('\\\n  ', '').splitlines():
        if line.startswith('['):
            key = line.strip('[]').split('\\')
        elif '=hex:' in line and key and len(key) > 3:
            value = bytes(int(byte, 16) for byte in line.split('=hex:', 1)[1].split(',') if byte.strip())
            yield key[3], value


def probe(xp, directory, driver=PROBE_DRIVER_BUILT):
    """Loads DrossProbe, exports what it recorded, unloads it, and writes each value to DIRECTORY/NAME.bin and what
    they say to DIRECTORY/summary.txt (also printed). Nothing restarts."""
    if not driver.is_file():
        raise RuntimeError(f'no {driver}: build it with vaio/xp-restart/build.sh')
    directory.mkdir(parents=True, exist_ok=True)
    export = DIR + '\\probe.reg'
    try:
        load_driver(xp, driver, PROBE_SERVICE, PROBE_DRIVER, 'Dross: read-only probe')
        xp.check(f'(if exist {export} del {export})')
        xp.check(f'reg export HKLM\\SYSTEM\\CurrentControlSet\\Services\\{PROBE_SERVICE} {export}', 120)
        exported = get(xp, export)
        xp.check(f'del {export}')
    finally:
        sc(xp, f'stop {PROBE_SERVICE}', allowed=(1060, 1062))
    (directory / 'probe.reg').write_bytes(exported)
    values = probe_values(exported.decode('utf-16'))
    for name, value in values.items():
        (directory / f'{name}.bin').write_bytes(value)
    summary = describe_probe(values)
    (directory / 'summary.txt').write_text(summary)
    print(summary, end='')


def probe_values(export):
    """{name: bytes} for each binary value in a `reg export` of one key."""
    values = {}
    for line in export.replace('\\\r\n  ', '').replace('\\\n  ', '').splitlines():
        found = re.match(r'"([^"]+)"=hex:(.*)', line)
        if found:
            values[found.group(1)] = bytes(int(byte, 16) for byte in found.group(2).split(',') if byte.strip())
    return values


def le(data, offset, size=4):
    return int.from_bytes(data[offset:offset + size], 'little')


# The Simple Boot Flag register's bits (Microsoft's Simple Boot Flag specification 2.1).
BOOT_FLAG_BITS = ((0, 'PNPOS'), (1, 'BOOTING'), (2, 'DIAG'), (3, 'SUPPRESSBOOTDISPLAY'), (7, 'PARITY'))
OHCI_STATES = ('reset', 'resume', 'operational', 'suspend')


def describe_probe(values):
    lines = []
    cmos = values.get('Cmos', b'')
    ports = values.get('Ports', b'')
    if len(ports) >= 23:
        lines.append(f'keyboard controller status 0x{ports[0]:02x}; PM1 status 0x{le(ports, 1, 2):04x} enable '
                     f'0x{le(ports, 3, 2):04x} control 0x{le(ports, 5, 2):04x}; GPE0 status {ports[7:15].hex(" ")} '
                     f'enable {ports[15:23].hex(" ")}')
    tables = values.get('Tables', b'')
    at = 0
    while at + 8 <= len(tables):
        signature = tables[at:at + 4].decode('ascii', 'replace')
        length = le(tables, at + 4)
        kept = min(length, 64)
        line = f'ACPI table {signature}: {length} bytes, OEM {tables[at + 10:at + 16]!r} {tables[at + 16:at + 24]!r}'
        if signature == 'BOOT' and length >= 37:
            index = tables[at + 36]
            line += f'; the boot flag is CMOS byte 0x{index:02x}'
            if index < len(cmos):
                flag = cmos[index]
                bits = [name for bit, name in BOOT_FLAG_BITS if flag >> bit & 1]
                line += f', which reads 0x{flag:02x} ({" ".join(bits) or "no bits set"})'
        lines.append(line)
        at += kept
    bda = values.get('Bda', b'')
    if len(bda) == 256:
        lines.append(f'BIOS data area: warm-boot flag (0x472) 0x{le(bda, 0x72, 2):04x}, keyboard flags (0x417) '
                     f'0x{bda[0x17]:02x} 0x{bda[0x18]:02x}, keyboard mode (0x496) 0x{bda[0x96]:02x}, keyboard LEDs '
                     f'(0x497) 0x{bda[0x97]:02x}, extended data area at 0x{le(bda, 0x0e, 2) << 4:x}')
        lines += [f'  {0x400 + row:03x}: {bda[row:row + 16].hex(" ")}' for row in range(0, 256, 16)]
    if cmos:
        lines.append(f'CMOS ({len(cmos)} bytes):')
        lines += [f'  {row:02x}: {cmos[row:row + 16].hex(" ")}' for row in range(0, len(cmos), 16)]
    ohci = values.get('Ohci', b'')
    for at in range(0, len(ohci) - 4 * 29 + 1, 4 * 29):
        slot = le(ohci, at)
        regs = [le(ohci, at + 4 + 4 * i) for i in range(28)]
        control = regs[1]
        routing = 'SMI' if control & 0x100 else 'the OS'
        lines.append(f'OHCI 00:{slot & 31:02x}.{slot >> 5 & 7}: revision 0x{regs[0]:x}, control 0x{control:x} '
                     f'({OHCI_STATES[control >> 6 & 3]}, interrupt routing to {routing}), '
                     f'command status 0x{regs[2]:x}, interrupt status 0x{regs[3]:x} enable 0x{regs[4]:x}, '
                     f'HCCA 0x{regs[6]:x}, frame interval 0x{regs[13]:x}, root hub A 0x{regs[18]:x} '
                     f'status 0x{regs[20]:x}, ports {" ".join(f"0x{v:x}" for v in regs[21:24])}, '
                     f'legacy 0x100-0x10c {" ".join(f"0x{v:x}" for v in regs[24:28])}')
    pci = values.get('Pci', b'')
    for at in range(0, len(pci) - 264 + 1, 264):
        bus, slot = le(pci, at), le(pci, at + 4)
        config = pci[at + 8:at + 264]
        lines.append(f'PCI {bus:02x}:{slot & 31:02x}.{slot >> 5 & 7} {le(config, 0, 2):04x}:{le(config, 2, 2):04x} '
                     f'command 0x{le(config, 4, 2):04x} status 0x{le(config, 6, 2):04x}')
    return ''.join(line + '\n' for line in lines)


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument('--host', default=HOST)
    commands = parser.add_subparsers(dest='command', required=True)
    commands.add_parser('status')
    i = commands.add_parser('install')
    for name in ('kernel', 'bundle', 'g2ldr', 'g2ldr_mbr'):
        i.add_argument(name, type=Path)
    i.add_argument('--end-halt', action='store_true', help='a run that passes halts with its log on the screen')
    i.add_argument('--data', type=Path, help='the data disk, for C:\\dross\\data.img if it is not there yet')
    i.add_argument('--replace-data', action='store_true', help="put --data in place of the one there, the user's files and all")
    u = commands.add_parser('uninstall')
    u.add_argument('--remove-data', action='store_true', help='remove C:\\dross\\data.img too, and the files on it')
    r = commands.add_parser('run')
    r.add_argument('words', nargs='+')
    f = commands.add_parser('fetch')
    f.add_argument('remote')
    f.add_argument('local', type=Path)
    a = commands.add_parser('acpi')
    a.add_argument('directory', type=Path)
    su = commands.add_parser('setup')
    su.add_argument('--default', choices=('xp', 'dross'), help="GRUB's default from now on: xp (Dross only when "
                    "asked, as before `resident`), or dross (Dross from D:'s slots)")
    rs = commands.add_parser('resident')
    rs.add_argument('boot_bin', type=Path, help="the build's boot.bin, for the boot slots' first image")
    rs.add_argument('g2ldr', type=Path)
    rs.add_argument('g2ldr_mbr', type=Path)
    rs.add_argument('--data', type=Path, help="the build's data.img, only if C: has no data disk to copy")
    commands.add_parser('from-dross')
    rr = commands.add_parser('restart')
    rr.add_argument('--xp-restart', action='store_true', help='XP restarts the machine itself (the BIOS then stops '
                    'at "0211: Keyboard error" until F1 is pressed)')
    rr.add_argument('--restart-driver', type=Path, default=RESTART_DRIVER_BUILT, help='the DrossRestart driver to load')
    pr = commands.add_parser('probe')
    pr.add_argument('directory', type=Path)
    pr.add_argument('--driver', type=Path, default=PROBE_DRIVER_BUILT, help='the DrossProbe driver to load')
    b = commands.add_parser('boot')
    b.add_argument('kernel', type=Path)
    b.add_argument('bundle', type=Path)
    b.add_argument('--args', default='', help='more of the kernel\'s command line (end=reset font=large are given)')
    b.add_argument('--end', choices=('cycle', 'reset'), default='cycle', help='how the run ends: the machine switched '
                   'off and on again by the clock\'s alarm (cycle), or restarted (reset; after USB drivers have run '
                   'the BIOS stops at "0211: Keyboard error" until F1)')
    b.add_argument('--watchdog-minutes', type=int, default=10, help='restart the machine after this long whatever '
                   'happens (the chipset\'s watchdog; 0: not armed)')
    b.add_argument('--xp-restart', action='store_true', help='XP restarts the machine itself, not by switching it '
                   'off and on (its restarts stop in the BIOS at "0211: Keyboard error" until F1 is pressed)')
    b.add_argument('--restart-driver', type=Path, default=RESTART_DRIVER_BUILT, help='the DrossRestart driver to load')
    args = parser.parse_args()
    if args.command == 'from-dross':
        # Dross answers here, not XP: tools/platform.py has its keys.
        spec = importlib.util.spec_from_file_location('platform_tool', ROOT / 'tools/platform.py')
        platform = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(platform)
        platform.vaio_to_xp('vaio')
        return
    xp = connect(args.host)
    try:
        if args.command == 'status':
            print(xp.check('ver'))
            print(boot_ini(xp))
            output, _ = xp.run(f'dir C:\\g2ldr* {DIR}')
            print(output)
            output, _ = xp.run(f'dir {D_DIR}')
            print(output)
            if size(xp, GRUBENV) is not None:
                print(f'grubenv: {parse_grubenv(get(xp, GRUBENV))}')
        elif args.command == 'install':
            install(xp, args.kernel, args.bundle, args.g2ldr, args.g2ldr_mbr, args.end_halt, args.data, args.replace_data)
        elif args.command == 'uninstall':
            uninstall(xp, args.remove_data)
        elif args.command == 'fetch':
            length = size(xp, args.remote)
            if length is not None and length > PIECE:
                fetch_large(xp, args.remote, args.local, length)
            else:
                args.local.write_bytes(get(xp, args.remote))
            print(f'xp.py: {args.local}: {args.local.stat().st_size} bytes')
        elif args.command == 'acpi':
            acpi(xp, args.directory)
        elif args.command == 'setup':
            setup(xp, default=args.default)
        elif args.command == 'resident':
            resident(xp, args.boot_bin, args.g2ldr, args.g2ldr_mbr, args.data)
        elif args.command == 'restart':
            restart(xp, None if args.xp_restart else args.restart_driver)
        elif args.command == 'probe':
            probe(xp, args.directory, args.driver)
        elif args.command == 'boot':
            took, _ = boot(xp, args.kernel, args.bundle, args.args, args.watchdog_minutes, args.host,
                           None if args.xp_restart else args.restart_driver, args.end)
            sys.exit(0 if took else 1)
        elif args.command == 'run':
            output, status = xp.run(' '.join(args.words), 600)
            print(output)
            sys.exit(status)
    finally:
        xp.close()


if __name__ == '__main__':
    main()
