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
        # Reads only: a buffered writer's flush would raise at finalization if QEMU had stopped.
        self.file = self.sock.makefile("r")
        json.loads(self.file.readline())
        self.cmd("qmp_capabilities")

    def close(self):
        try:
            self.file.close()
        except OSError:
            pass
        self.sock.close()

    def cmd(self, name, **args):
        self.sock.sendall((json.dumps({"execute": name, "arguments": args}) + "\n").encode())
        while True:
            reply = json.loads(self.file.readline())
            if "return" in reply:
                return reply["return"]
            if "error" in reply:
                raise RuntimeError(f"{name}: {reply['error']}")


MINIMAL_DTS = """/dts-v1/;
/ {
    #address-cells = <2>;
    #size-cells = <2>;
    chosen {
    };
    memory@80000000 {
        device_type = "memory";
        reg = <0 0x80000000 0 0>;
    };
};
"""


def compile_dts(text):
    return subprocess.run(["dtc", "-q", "-I", "dts", "-O", "dtb"], input=text.encode(),
                          capture_output=True, check=True).stdout


def abl_layout(ramdisk_size=0):
    """Where OnePlus's ABL puts the ramdisk and DTB, in abl-findings.md section 1."""
    ramdisk = 0x85600000 - (((ramdisk_size + 0xfff) & ~0xfff) + 0x1000)
    return ramdisk, ramdisk - (0x200000 + 0x1000)


def make_load_dir(path, image, dtb=None, ramdisk=None, fields=None, cmd_db=None):
    """Lays out a directory as abl_sim.py writes one, with the fields it writes."""
    os.symlink(image, path / "Image")
    (path / "dtb").write_bytes(dtb if dtb is not None else compile_dts(MINIMAL_DTS))
    load = {"kernel": "Image", "dtb": "dtb"}
    if ramdisk is not None:
        (path / "ramdisk").write_bytes(ramdisk)
        load["initrd"] = "ramdisk"
    if cmd_db is not None:
        (path / "cmd-db").write_bytes(cmd_db)
        load["cmd_db"] = "cmd-db"
    load.update(fields or {})
    (path / "load.json").write_text(json.dumps(load))


class Guest:
    """A QEMU bounded by `timeout`, so nothing outlives a dead harness."""

    def __init__(self, probe=None, args=(), limit=60, ramdisk=None, dtb=None, fields=None,
                 socket_console=False, cmd_db=None, image=None, load_file=None):
        self.dir = tempfile.TemporaryDirectory(prefix="sdm845-")
        self.path = pathlib.Path(self.dir.name)
        if load_file is None:
            make_load_dir(self.path, image or PROBES / f"{probe}.bin", dtb, ramdisk, fields, cmd_db)
            load_file = self.path / "load.json"
        self.ramdisk_addr, self.dtb_addr = abl_layout(len(ramdisk) if ramdisk else 0)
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
        # Past the limit there's still reading the stopped guest to do, slowly under load.
        cmd = ["timeout", str(limit + 30), str(QEMU), "-accel", "hvf",
               "-M", f"sdm845-lite,load={load_file}",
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

    def saved_dtb(self):
        """Saves the tree the guest received, and returns the file."""
        out = self.path / "received.dtb"
        self.qmp.cmd("pmemsave", val=self.dtb_addr, size=0x201000, filename=str(out))
        return out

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
