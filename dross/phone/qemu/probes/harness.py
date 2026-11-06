"""Runs one sdm845-lite guest under HVF and returns what it logged."""
import json
import os
import pathlib
import socket
import struct
import subprocess
import tempfile
import time

HERE = pathlib.Path(__file__).resolve().parent
TARGET = HERE.parent.parent.parent / "target"
QEMU = TARGET / "qemu" / "build" / "qemu-system-aarch64"
PROBES = TARGET / "qemu-probes"
LOG_ADDR = 0x80001000
LOG_MAX = 0x10000


class Qmp:
    def __init__(self, path, proc, deadline):
        while True:
            try:
                self.sock = socket.socket(socket.AF_UNIX)
                self.sock.connect(path)
                break
            except OSError:
                if proc.poll() is not None or time.time() > deadline:
                    raise
                time.sleep(0.02)
        self.file = self.sock.makefile("rw")
        json.loads(self.file.readline())
        self.cmd("qmp_capabilities")

    def close(self):
        try:
            self.file.close()
        except OSError:
            pass
        self.sock.close()

    def cmd(self, name, **args):
        self.file.write(json.dumps({"execute": name, "arguments": args}) + "\n")
        self.file.flush()
        while True:
            reply = json.loads(self.file.readline())
            if "return" in reply:
                return reply["return"]
            if "error" in reply:
                raise RuntimeError(f"{name}: {reply['error']}")


def minimal_dtb():
    """An empty FDT: the board loads a DTB without reading it."""
    structure = struct.pack(">5I", 1, 0, 2, 9, 0)[:16]
    off_struct = 40 + 16
    total = off_struct + len(structure)
    header = struct.pack(">10I", 0xd00dfeed, total, off_struct, total, 40, 17, 16, 0,
                         0, len(structure))
    return header + bytes(16) + structure


class Guest:
    """A QEMU bounded by `timeout`, so nothing outlives a dead harness."""

    def __init__(self, probe, args=(), limit=60, initrd=None, load=None, socket_console=False):
        self.dir = tempfile.TemporaryDirectory(prefix="sdm845-")
        self.path = pathlib.Path(self.dir.name)
        (self.path / "dtb").write_bytes(minimal_dtb())
        fields = {"kernel": str(PROBES / f"{probe}.bin"), "kernel_entry": "0x80080000",
                  "dtb": "dtb", "dtb_addr": "0x83200000"}
        if initrd is not None:
            (self.path / "initrd").write_bytes(initrd)
            fields.update(initrd="initrd", initrd_addr="0x83400000")
        fields.update(load or {})
        (self.path / "load.json").write_text(json.dumps(fields))
        self.limit = limit
        self.deadline = time.time() + limit
        self.serial = self.path / "serial.txt"
        self.console = None
        if socket_console:
            # QEMU connects as it starts, so the guest can't print before anyone listens.
            listener = socket.socket(socket.AF_UNIX)
            listener.bind(str(self.path / "con"))
            listener.listen(1)
            chardev = f"socket,id=con,path={self.path}/con"
        else:
            chardev = f"file,id=con,path={self.serial}"
        cmd = ["timeout", str(limit + 5), str(QEMU), "-accel", "hvf",
               "-M", f"sdm845-lite,load={self.path}/load.json",
               "-nodefaults", "-no-shutdown", "-display", "none",
               "-qmp", f"unix:{self.path}/qmp,server=on,wait=off",
               "-chardev", chardev, "-serial", "chardev:con"] + list(args)
        self.stderr = self.path / "stderr.txt"
        self.proc = subprocess.Popen(cmd, stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL,
                                     stderr=open(self.stderr, "w"))
        if socket_console:
            listener.settimeout(limit)
            self.console, _ = listener.accept()
            listener.close()
            self.console.settimeout(limit)
        self.qmp = None
        try:
            self.qmp = Qmp(str(self.path / "qmp"), self.proc, self.deadline)
        except (OSError, ValueError):
            # QEMU stopped during the handshake: a trap test can end this fast.
            pass

    def expect(self, marker, seen=b""):
        """Reads the socket console until marker. Returns what arrived after it."""
        while marker not in seen:
            data = self.console.recv(65536)
            if not data:
                raise OSError(f"console closed waiting for {marker!r}: {seen!r}")
            seen += data
        return seen.split(marker, 1)[1]

    def wait_off(self):
        """Waits for PSCI SYSTEM_OFF, QEMU's exit, or the deadline. Returns which."""
        while time.time() < self.deadline:
            if self.proc.poll() is not None:
                return "exited"
            try:
                if self.qmp.cmd("query-status")["status"] == "shutdown":
                    return "off"
            except (OSError, ValueError, AttributeError):
                if self.qmp:
                    self.proc.wait(timeout=5)
                    return "exited"
                time.sleep(0.02)
                continue
            time.sleep(0.02)
        return "timeout"

    def ram_log(self):
        out = self.path / "log.bin"
        self.qmp.cmd("pmemsave", val=LOG_ADDR, size=LOG_MAX + 8, filename=str(out))
        data = out.read_bytes()
        magic, length = struct.unpack("<II", data[:8])
        if magic != 0x31474f4c:
            return ""
        return data[8:8 + length].decode("latin-1")

    def serial_text(self):
        return self.serial.read_text(errors="replace") if self.serial.exists() else ""

    def stderr_text(self):
        return self.stderr.read_text(errors="replace")

    def close(self):
        if self.proc.poll() is None:
            try:
                self.qmp.cmd("quit")
            except (OSError, ValueError, AttributeError):
                pass
            try:
                self.proc.wait(timeout=5)
            except subprocess.TimeoutExpired:
                self.proc.kill()
                self.proc.wait()
        if self.qmp:
            self.qmp.close()
        self.dir.cleanup()
