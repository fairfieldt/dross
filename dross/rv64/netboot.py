"""Boot the Unmatched over the network, through a U-Boot stored on its microSD.

Stock U-Boot's GEM never sends (results/rv64-linuxprog-20261106/unix-2/uart.log),
so stock U-Boot reads a current U-Boot from raw blocks on the card and starts it
with booti. That one fetches the images from a server run for this boot, on a host
reached through its LAN address but bound to its tailnet address.

Only the Image and bundle go over the network. Fresh per-boot entropy goes over the
UART and stays out of the transcript. rv64/uboot/README.md has the details.
"""
import binascii
import fcntl
import hashlib
import io
import json
import os
from pathlib import Path
import re
import secrets
import select
import shlex
import struct
import subprocess
import sys
import tarfile
import termios
import time

SERVER_HOST = "voyage.tdf.sh"

# Unallocated blocks past partition 4 and before the backup GPT, reserved for this.
CARD_LBA = 62000000
CARD_END = 62200000
BLOCK = 512
# Written by rv64/uboot/install.py; update when installing a new build.
UBOOT_SIZE = 487517
UBOOT_CRC32 = 0x64f9fd8b

UBOOT_LOAD = 0x84000000
# Stock U-Boot's control FDT, moved out of the way of the new U-Boot's relocation.
FIRMWARE_FDT = 0x8a000000
FIRMWARE_FDT_SIZE = 0x20000
BANNER = b"U-Boot 2026.10-dross-netboot"

# 256 MiB took 2.76 s at window 64, 2.99 s at 32, and 4.91 s by HTTP with U-Boot's
# wget (results/rv64-netboot-20261106/probe2.log). 64 is serve.py's limit.
TFTP_WINDOW = 64
FDT_ROOM = 4096
SEED_SIZE = 32

PRIVATE_KEY = re.compile(rb"-----BEGIN [A-Z ]*PRIVATE KEY-----\s*[A-Za-z0-9+/=]{64}")
# SHA-256 of files inside a bundle's tar modules that hold a key but are public:
# CPython's test certificates, usr/lib/python3.14/test/certdata/ from Alpine 3.24's
# python3-tests 3.14.10-r1, pinned in linux/python/packages-riscv64.lock.
PUBLIC_KEY_FILES = frozenset({
    "d72b4453f954f87327a84e5f39b84a49d8ee2685fc6d034bf27b36715ff5bc5e",  # allsans.pem
    "262a107916641c7f211ac5898c0177535cd0bdc5aa872cc6e883842694d8f521",  # badcert.pem
    "0bcc34d2e706085d6ce3b44efecf295e788994b7d3a4ae4979af82eaeebe2d39",  # idnsans.pem
    "caff62434dfabca13cc763636c2f5e1147a9460102701c7615b32f3f186cff0c",  # keycert.passwd.pem
    "7b5b8ea34c11ccb76e0b10e8ab01252d7f835a4f3e7c8bfe93d1c43b0b133fda",  # keycert.pem
    "0da7e8c363e20ce923eb6236fdb07e4e37cacc779f09545427b559185808678d",  # keycert2.pem
    "dda7fedbcecf9643c2ba0a55876c7421d777400a56d372f0b2964ee22cacf3fb",  # keycert3.pem
    "da6920bc4b375c1b3a483751d3e7d80d2d9e9f02d54011bf3fe1026b5ef7f15e",  # keycert4.pem
    "9ea8731b75c64c130b697a1869cacbc4736a39460249e762e1f121a18a0db7c6",  # keycertecc.pem
    "e4dd9c09c27d58e5b42dd444f448d17a6def5dcbb8ea10d206417c72ed2f6a68",  # leaf-missing-aki.keycert.pem
    "e76aeab7c0d2a3fd8d7a0ddb06ba9bfe7efbb8b1d06f8858b5280e45d4addf13",  # nosan.pem
    "b5bee4f11191546d515be96f8f27d07227434e65214e118c5b9c5f5bb0d2d9b0",  # pycakey.pem
    "406e1ed28f83ef98b5d174758e2c5c739438834e72bc282fb87a03356ef3e4a2",  # ssl_key.passwd.pem
    "d22b323888ecf1156674597992341e7f20c2727beb17d4961053d96189538120",  # ssl_key.pem
})


def tar_files(module):
    """Yield (offset, size) of each regular file in a tar module; nothing if it isn't one."""
    try:
        with tarfile.open(fileobj=io.BytesIO(module), mode="r:") as archive:
            for member in archive:
                if member.isreg():
                    yield member.offset_data, member.size
    except tarfile.TarError:
        return


def bundle_modules(bundle):
    """Yield (offset, size) of each module of a DROSSRV1 bundle."""
    if bundle[:8] == b"DROSSRV1":
        for index in range(struct.unpack_from("<Q", bundle, 8)[0]):
            yield struct.unpack_from("<QQ", bundle, 16 + index * 80 + 64)


def check_public(data, label, allowed=PUBLIC_KEY_FILES):
    """Refuse to serve anything holding a private key: the LAN side is cleartext."""
    if PRIVATE_KEY.search(data) is None:
        return
    remaining = bytearray(data)
    for module_offset, module_size in bundle_modules(data):
        for offset, size in tar_files(data[module_offset:module_offset + module_size]):
            start = module_offset + offset
            if hashlib.sha256(data[start:start + size]).hexdigest() in allowed:
                remaining[start:start + size] = bytes(size)
    if PRIVATE_KEY.search(remaining):
        raise ValueError(f"{label} contains a private key; it must not go over the network")


def marker_received(output, marker):
    # The CRC result's "==> " contains the prompt as a substring. Wait for
    # an actual line-start prompt so a split UART read cannot truncate its CRC.
    if marker == b"=> ":
        return re.search(rb"(?:^|[\r\n])=> ", output) is not None
    return marker in output


class Console:
    """The board's UART, recorded to a transcript except for private exchanges."""

    FAILURES = (b"panic:", b"panic on cpu", b"halted (failure)")
    BOOT_START = b"U-Boot "

    def __init__(self, port, log):
        self.log = log
        self.fd = os.open(port, os.O_RDWR | os.O_NOCTTY | os.O_NONBLOCK)
        try:
            fcntl.ioctl(self.fd, termios.TIOCEXCL)
            attrs = termios.tcgetattr(self.fd)
            attrs[0] = attrs[1] = attrs[3] = 0
            attrs[2] = termios.CS8 | termios.CREAD | termios.CLOCAL
            attrs[4] = attrs[5] = termios.B115200
            attrs[6][termios.VMIN] = attrs[6][termios.VTIME] = 0
            termios.tcsetattr(self.fd, termios.TCSANOW, attrs)
        except BaseException:
            os.close(self.fd)
            raise
        self.pending = b""
        self.sent = 0
        self.carry = b""

    def close(self):
        os.close(self.fd)

    def write(self, data):
        while data:
            if not select.select([], [self.fd], [], 5)[1]:
                raise TimeoutError("UART write")
            try:
                data = data[os.write(self.fd, data):]
            except BlockingIOError:
                pass

    def start_of_boot(self, timeout):
        """Wait for this boot's first output, after the reset, and drop all before it.

        Whatever a previous run or a system still running left in the UART buffer
        must neither fail this run nor satisfy its markers.
        """
        end = time.monotonic() + timeout
        stale = b""
        while time.monotonic() < end:
            if not select.select([self.fd], [], [], .1)[0]:
                continue
            stale += os.read(self.fd, 65536)
            start = stale.find(self.BOOT_START)
            if start >= 0:
                self.carry = stale[start:]
                self.log.write(f"[{start} bytes from before this boot dropped]\n".encode())
                self.log.flush()
                return
            # Enough to find a banner split across two reads.
            stale = stale[-len(self.BOOT_START):]
        raise TimeoutError("no U-Boot banner after the reset")

    def until(self, marker, timeout):
        end = time.monotonic() + timeout
        output = b""
        while time.monotonic() < end:
            if self.carry:
                data, self.carry = self.carry, b""
            else:
                if not select.select([self.fd], [], [], .1)[0]:
                    continue
                data = os.read(self.fd, 65536)
            if not data:
                continue
            self.log.write(data)
            self.log.flush()
            output += data
            self.pending += data
            while b"\n" in self.pending:
                line, _, self.pending = self.pending.partition(b"\n")
                # ROM bytes stay in the transcript; keep the terminal readable.
                if not re.search(rb"rv-gpu: ROM [0-9a-f]{6} ", line):
                    print(line.decode(errors="replace").rstrip("\r"), flush=True)
                if self.sent == 0 and b"rv-smoke: UART RX ready" in line:
                    self.write(b"Z")
                    self.sent = 1
                elif self.sent == 1 and b"rv-smoke: UART RX received" in line:
                    self.write(b"Z")
                    self.sent = 2
            if any(failure in output for failure in self.FAILURES):
                self.drain(2)
                raise RuntimeError("native failure; partial UART transcript retained")
            if marker_received(output, marker):
                return output
        raise TimeoutError(f"waiting for {marker!r}; transcript retained")

    def drain(self, seconds):
        """Keep the rest of a failure's message; it arrives after the words that matched."""
        end = time.monotonic() + seconds
        while time.monotonic() < end:
            if select.select([self.fd], [], [], .1)[0]:
                data = os.read(self.fd, 65536)
                self.log.write(data)
                self.log.flush()
                sys.stdout.write(data.decode(errors="replace"))
                sys.stdout.flush()

    def command(self, text, timeout=30):
        self.write(text.encode("ascii") + b"\r")
        return self.until(b"=> ", timeout)

    def private_command(self, text, timeout=30):
        """Send text and return the reply, without recording or printing either."""
        self.write(text.encode("ascii") + b"\r")
        end = time.monotonic() + timeout
        output = bytearray()
        while time.monotonic() < end:
            if select.select([self.fd], [], [], .1)[0]:
                output += os.read(self.fd, 65536)
                if marker_received(output, b"=> "):
                    self.log.write(b"[private exchange not recorded]\r\n=> ")
                    self.log.flush()
                    return output
        output[:] = bytes(len(output))
        raise TimeoutError("private exchange")


class ImageServer:
    """rv64/uboot/serve.py on SERVER_HOST, holding this run's files until closed."""

    def __init__(self, files, log):
        source = Path(__file__).with_name("uboot").joinpath("serve.py").read_text()
        self.log = log
        self.names = {label: secrets.token_hex(12) for label in files}
        started = time.monotonic()
        probe = ("tailscale ip -4 | head -1; "
                 "ip -4 route get $(ip -4 route show default | cut -d' ' -f3)")
        addresses = subprocess.run(["ssh", "-T", SERVER_HOST, probe], capture_output=True,
                                   text=True, check=True, timeout=30).stdout
        self.host = addresses.split()[0]
        self.gateway = re.search(r"\bsrc (\S+)", addresses)[1]
        self.process = subprocess.Popen(
            ["ssh", "-T", SERVER_HOST, "python3 -u -c " + shlex.quote(source) + " --bind " + self.host],
            stdin=subprocess.PIPE, stdout=subprocess.PIPE)
        sizes = {self.names[label]: len(data) for label, data in files.items()}
        self.process.stdin.write(json.dumps({"files": sizes}).encode() + b"\n")
        for data in files.values():
            self.process.stdin.write(data)
        self.process.stdin.flush()
        line = self.process.stdout.readline()
        if not line:
            raise RuntimeError(f"image server on {SERVER_HOST} did not start")
        self.ports = json.loads(line)
        self.log.write(f"pushed {sum(sizes.values())} bytes in {time.monotonic() - started:.3f} s\n".encode())
        self.log.write(line)
        self.log.flush()

    def close(self):
        # Closing stdin ends the SSH session, and with it the server.
        self.process.stdin.close()
        self.log.write(self.process.stdout.read())
        self.log.flush()
        self.process.wait(30)


def uboot_blocks():
    return (UBOOT_SIZE + BLOCK - 1) // BLOCK


def chain_commands():
    return ["cp.b ${fdtcontroladdr} " + f"0x{FIRMWARE_FDT:x} 0x{FIRMWARE_FDT_SIZE:x}",
            "setenv fdt_high ffffffffffffffff"]


def chain_to_stored_uboot(console):
    """From the stock prompt, start the U-Boot on the card and reach its prompt."""
    if not UBOOT_SIZE:
        raise RuntimeError("no network U-Boot recorded; see rv64/uboot/README.md")
    console.command("mmc dev 0")
    read = console.command(f"mmc read 0x{UBOOT_LOAD:x} {CARD_LBA:x} {uboot_blocks():x}", 60)
    if b"read: OK" not in read:
        raise RuntimeError("could not read the network U-Boot from the card")
    result = console.command(f"crc32 0x{UBOOT_LOAD:x} {UBOOT_SIZE:x}")
    crc = re.search(rb"==>\s*([0-9a-fA-F]{8})", result)
    if crc is None or int(crc[1], 16) != UBOOT_CRC32:
        raise RuntimeError("the card's network U-Boot is not the expected build; see rv64/uboot/README.md")
    for text in chain_commands():
        console.command(text)
    console.write(f"booti 0x{UBOOT_LOAD:x} - 0x{FIRMWARE_FDT:x}\r".encode())
    if BANNER not in console.until(b"=> ", 30):
        raise RuntimeError("the network U-Boot did not start")


def join_network(console, server):
    console.command("setenv autoload no")
    console.command("setenv netretry no")
    for _ in range(3):
        if b"DHCP client bound" in console.command("dhcp", 60):
            break
    else:
        raise RuntimeError("no DHCP lease")
    # DHCP has just set these to the router's values.
    console.command(f"setenv gatewayip {server.gateway}")
    console.command(f"setenv serverip {server.host}")
    console.command(f"setenv tftpdstp {server.ports['tftp']}")
    console.command(f"setenv tftpwindowsize {TFTP_WINDOW}")


def fetch(console, server, label, address, data):
    """Fetch one file to RAM and verify it on the board. Returns transfer seconds."""
    name = server.names[label]
    started = time.monotonic()
    for _ in range(2):
        # About 10 MiB/s is well below every measured rate.
        reply = console.command(f"tftpboot 0x{address:x} {server.host}:{name}", 60 + len(data) // (10 << 20))
        got = re.search(rb"Bytes transferred = ([0-9]+)", reply)
        if got is not None and int(got[1]) == len(data):
            break
    else:
        raise RuntimeError(f"{label}: TFTP failed")
    seconds = time.monotonic() - started
    # sha256 takes 0.62 s per 16 MiB on this board.
    result = console.command(f"hash sha256 0x{address:x} {len(data):x}", 30 + len(data) // (10 << 20))
    digest = hashlib.sha256(data).hexdigest()
    found = re.search(rb"==>\s*([0-9a-f]{64})", result)
    if found is None or found[1].decode() != digest:
        raise RuntimeError(f"{label}: SHA-256 mismatch; not booting")
    print(f"{label} fetched in {seconds:.2f} s, verified; SHA256 {digest}", flush=True)
    return seconds


def seed_command(seed):
    return "fdt set /chosen rng-seed [" + " ".join(f"{byte:02x}" for byte in seed) + "]"


def readback_matches(reply, seed):
    # fdt print shows a 32-byte property as big-endian cells.
    words = re.findall(rb"0x([0-9a-f]{8})", bytes(reply))
    return b"".join(binascii.unhexlify(word) for word in words) == bytes(seed)


def install_seed(console, dtb):
    """Add fresh entropy to the RAM DTB over the UART, with no copy in the transcript."""
    console.command(f"fdt addr 0x{dtb:x}")
    console.command(f"fdt resize {FDT_ROOM}")
    seed = bytearray(os.urandom(SEED_SIZE))
    reply = None
    try:
        console.private_command(seed_command(seed))
        reply = console.private_command("fdt print /chosen rng-seed")
        if not readback_matches(reply, seed):
            raise RuntimeError("entropy read back wrong; not booting")
    finally:
        seed[:] = bytes(len(seed))
        if reply is not None:
            reply[:] = bytes(len(reply))
    # The fdt command's static buffer and U-Boot's line buffer keep the last value:
    # overwrite both. results/rv64-netboot-20261106/ has the memory search showing this.
    console.command(seed_command(bytes(SEED_SIZE)).replace("rng-seed", "scrub"))
    console.command("fdt rm /chosen scrub")
    console.command("echo " + "0" * len(seed_command(seed)))
