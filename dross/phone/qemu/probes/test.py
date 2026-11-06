#!/usr/bin/env python3
"""Runs sdm845-lite probes under HVF, several guests at once, and checks their logs.

Usage: test.py [--runs N] [--parallel N] [--results DIR] PROBE...

A pass shows that the model agrees with this repo's reading of the hardware. It
says nothing about a real phone.
"""
import argparse
import concurrent.futures
import functools
import json
import pathlib
import random
import re
import shutil
import struct
import subprocess
import sys
import tempfile

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))
sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent.parent))
import gen_nomap  # noqa: E402
from harness import (Guest, MINIMAL_DTS, PROBES, QEMU, TARGET, abl_layout, compile_dts,  # noqa: E402
                     make_load_dir)

PHONE_TOOLS = pathlib.Path(__file__).resolve().parents[2]
DROSS_DTB = PHONE_TOOLS / "fixtures" / "sdm845-oneplus-fajita-dross.dtb"
NO_MAP_WINDOWS = """
import sys
sys.path.insert(0, sys.argv[1])
import fdt, no_map
tree = fdt.parse(open(sys.argv[2], "rb").read())
print(" ".join(f"{w.base:#x}-{w.end:#x}" for w in no_map.windows(no_map.trap_regions(tree))))
"""


def run_probe(name, check_guest=None, **guest_args):
    """Runs a probe to SYSTEM_OFF. check_guest can inspect the stopped guest."""
    guest = Guest(name, limit=30, **guest_args)
    try:
        end = guest.wait_off()
        log = guest.ram_log() if end == "off" else ""
        serial = guest.serial_text()
        ok = end == "off" and f"PROBE PASS {name}" in log and "FAIL" not in log
        # The RAM log restarts on a reset. The console keeps every boot.
        if not serial.endswith(log):
            return False, f"console and RAM log differ.\nconsole:\n{serial}\nlog:\n{log}"
        problem = check_guest(guest, log) if ok and check_guest else None
        return ok and not problem, f"end: {end} {problem or ''}\n{log}\nstderr: {guest.stderr_text()}"
    finally:
        guest.close()


def run_smp(_index):
    return run_probe("smp")


def refused(args=(), fields=None, load_text=None, ramdisk=None, dtb=None, image=None, ram="8G",
            cmd_db=None):
    """Returns QEMU's stderr if it refuses to start, or None if it starts."""
    with tempfile.TemporaryDirectory(prefix="sdm845-") as tmp:
        path = pathlib.Path(tmp)
        make_load_dir(path, image or PROBES / "abl.bin", dtb, ramdisk, fields, cmd_db)
        if load_text is not None:
            (path / "load.json").write_text(load_text)
        run = subprocess.run(["timeout", "5", str(QEMU), "-accel", "hvf", "-nodefaults", "-m", ram,
                              "-display", "none", "-M", f"sdm845-lite,load={path}/load.json"]
                             + list(args), capture_output=True, text=True, stdin=subprocess.DEVNULL)
        return run.stderr.strip() if run.returncode not in (0, 124) else None


def tree_problems(guest, want_memory, want_initrd=None, want_bootargs=None, seeds=(512, 8)):
    """Checks the tree the guest received against ABL's edits."""
    root = gen_nomap.load_tree(guest.saved_dtb())
    chosen = gen_nomap.child(root, "chosen")["props"]
    memory = gen_nomap.child(root, "memory")["props"]
    problems = []
    if len(chosen.get("rng-seed", b"")) != seeds[0] or len(chosen.get("kaslr-seed", b"")) != seeds[1]:
        problems.append(f"seed sizes {len(chosen.get('rng-seed', b''))}, {len(chosen.get('kaslr-seed', b''))}")
    if memory["reg"] != want_memory:
        problems.append(f"/memory reg {memory['reg'].hex()}")
    if want_initrd:
        got = (chosen.get("linux,initrd-start"), chosen.get("linux,initrd-end"))
        if got != (struct.pack(">Q", want_initrd[0]), struct.pack(">Q", want_initrd[1])):
            problems.append(f"initrd props {got}")
    elif "linux,initrd-start" in chosen or "linux,initrd-end" in chosen:
        problems.append("initrd props without a ramdisk")
    if chosen.get("bootargs") != want_bootargs:
        problems.append(f"bootargs {chosen.get('bootargs')}")
    return problems


def expect_x0(log, want):
    return None if f"x0 = 0x{want:x}\n" in log else f"wanted x0 0x{want:x}"


RAM_8G = struct.pack(">QQ", 0x80000000, 8 << 30)
# The size of stock's ramdisk, from its boot image.
STOCK_RAMDISK = 0xf2320b


def run_abl(index):
    if index == 0:
        tree_no_chosen = compile_dts("/dts-v1/;\n/ {\n#address-cells=<2>;\n#size-cells=<2>;\n"
                                     "memory@80000000 {\nreg=<0 0x80000000 0 0>;\n};\n};\n")
        for what, kwargs in [
            ("-kernel", dict(args=["-kernel", str(PROBES / "abl.bin")])),
            ("-dtb", dict(args=["-dtb", str(PROBES / "abl.bin")])),
            ("no JSON", dict(load_text="not json")),
            ("the reference's DTB address", dict(fields={"dtb_addr": 0x83200000})),
            ("the reference's ramdisk address",
             dict(ramdisk=b"x", fields={"initrd_addr": 0x83400000})),
            ("a ramdisk address with no ramdisk", dict(fields={"initrd_addr": 0x855ff000})),
            ("entry below RAM", dict(fields={"kernel_entry": 4096})),
            ("entry in no-map memory", dict(fields={"kernel_entry": 0x85700000})),
            ("no kernel field", dict(load_text='{"dtb": "dtb"}')),
            ("no dtb field", dict(load_text='{"kernel": "Image"}')),
            ("an initrd field naming nothing", dict(fields={"initrd": "nonexistent"})),
            ("a tree with no /chosen", dict(dtb=tree_no_chosen)),
            ("a bank past RAM", dict(ram="4G", fields={"ram": [{"base": 0x80000000, "size": 8 << 30}]})),
        ]:
            if not refused(**kwargs):
                return False, f"QEMU accepted a bad boot: {what}"
        # Accepted when the file agrees with ABL, as abl_sim.py's output should.
        agreed = abl_layout(16)
        if refused(ramdisk=bytes(16), fields={"kernel_entry": 0x80080000, "dtb_addr": agreed[1],
                                              "initrd_addr": agreed[0],
                                              "ram": [{"base": 0x80000000, "size": 0x80000000},
                                                      {"base": 0x100000000, "size": 0x180000000}]}):
            return False, "QEMU refused a load file that agrees with ABL"

    # No ramdisk: x0 is 0x853fe000, which isn't 2 MiB aligned.
    def no_ramdisk(guest, log):
        problems = tree_problems(guest, RAM_8G)
        problem = expect_x0(log, 0x853fe000)
        return "; ".join(problems + ([problem] if problem else []))

    result = run_probe("abl", no_ramdisk)
    if not result[0]:
        return result

    # Stock's ramdisk size, a command line, and a bootargs already in the tree, which
    # stays ahead of a NUL as in ABL, where a C string reader misses what follows.
    ramdisk = bytes(random.Random(index).randbytes(STOCK_RAMDISK))
    tree = compile_dts(MINIMAL_DTS.replace("chosen {", 'chosen {\nbootargs = "in-tree";'))

    def with_ramdisk(guest, log):
        start, dtb = abl_layout(STOCK_RAMDISK)
        problems = tree_problems(guest, RAM_8G, (start, start + STOCK_RAMDISK),
                                 b"in-tree\0console=ttyMSM0\0")
        problem = expect_x0(log, 0x844da000)
        if dtb != 0x844da000 or start != 0x846db000:
            problems.append(f"layout {start:x} {dtb:x}")
        saved = guest.path / "ramdisk.bin"
        guest.qmp.cmd("pmemsave", val=start, size=STOCK_RAMDISK, filename=str(saved))
        if saved.read_bytes() != ramdisk:
            problems.append("ramdisk contents differ")
        return "; ".join(problems + ([problem] if problem else []))

    result = run_probe("abl", with_ramdisk, ramdisk=ramdisk, dtb=tree,
                       fields={"cmdline": "console=ttyMSM0"})
    if not result[0]:
        return result

    # A tree abl_sim.py already edited keeps its edits. Nothing else is appended.
    seeds = ("00 " * 16).strip()
    edited = compile_dts(MINIMAL_DTS.replace("chosen {", f'chosen {{\nbootargs = "from-abl-sim";\n'
                                             f'rng-seed = [{seeds}];\nkaslr-seed = [{seeds}];')
                         .replace("reg = <0 0x80000000 0 0>",
                                  "reg = <0 0x80000000 0 0x80000000 1 0 1 0x80000000>"))
    want = struct.pack(">QQQQ", 0x80000000, 0x80000000, 0x100000000, 0x180000000)
    result = run_probe("abl", lambda guest, log: "; ".join(
        tree_problems(guest, want, want_bootargs=b"from-abl-sim\0", seeds=(16, 16))), dtb=edited)
    if not result[0]:
        return result

    # The tree dross boots with, before abl_sim.py edits it.
    return run_probe("abl", lambda guest, log: "; ".join(tree_problems(guest, RAM_8G)),
                     dtb=DROSS_DTB.read_bytes())


def run_geni(index):
    """Plays the far end of the UART: the probe says READY-x, this answers."""
    guest = Guest("geni", limit=30, socket_console=True)
    rng = random.Random(index)
    block = rng.randbytes(2000)
    try:
        seen = guest.expect(b"READY-HOLD\n")
        guest.console.sendall(b"held")
        seen = guest.expect(b"READY-POLL\n", seen)
        guest.console.sendall(b"abcdefghij")
        seen = guest.expect(b"READY-IRQ\n", seen)
        for start in range(0, len(block), 300):
            guest.console.sendall(block[start:start + 300])
        seen = guest.expect(b"ECHO-START\n", seen)
        while len(seen) < len(block):
            data = guest.console.recv(65536)
            if not data:
                break
            seen += data
        echo, seen = seen[:len(block)], seen[len(block):]
        end = guest.wait_off()
        log = guest.ram_log() if end == "off" else ""
        ok = (end == "off" and "PROBE PASS geni" in log and "FAIL" not in log and echo == block)
        return ok, (f"end: {end}, echo matches: {echo == block} ({len(echo)} of {len(block)})\n"
                    f"{log}\nstderr: {guest.stderr_text()}")
    except OSError as err:
        return False, f"{err}\n{guest.stderr_text()}"
    finally:
        guest.close()


OP = dict(R8=1, R16=2, R32=3, R64=4, W8=5, W16=6, W32=7, W64=8, LDP=9, STP=10, LDPQ=11,
          STPQ=12, EXEC=13, DC_CIVAC=14, RW32=15)
TRAP_EXIT = 77
FB_END = 0x9d400000 + 1080 * 2340 * 4


def nomap_tables():
    """Reads the generated regions and windows back from the QEMU tree."""
    text = (QEMU.parent.parent / "hw/arm/sdm845-lite-nomap.h.inc").read_text()
    regions, rest = text.split("sdm845_nomap_windows")
    windows = rest.split("sdm845_nomap_padding")[0]
    pattern = r'\{ (0x[0-9a-f]+), (0x[0-9a-f]+),\s*((?:"[^"]*"\s*)+)\}'
    parse = lambda part: [(int(a, 16), int(b, 16), "".join(re.findall(r'"([^"]*)"', c)))
                          for a, b, c in re.findall(pattern, part)]
    return parse(regions), parse(windows)


def trap_guest(ops, **guest_args):
    """Runs a list of accesses and returns (exit status or None, stderr, log, tree)."""
    blob = b"".join(struct.pack("<QQ", OP[op], addr) for op, addr in ops) + bytes(16)
    guest = Guest("trap", limit=30, ramdisk=blob, **guest_args)
    try:
        end = guest.wait_off()
        if end == "exited":
            return guest.proc.returncode, guest.stderr_text(), guest.serial_text(), None
        if end == "timeout":
            return "timeout", guest.stderr_text(), guest.serial_text(), None
        return None, guest.stderr_text(), guest.ram_log(), guest.saved_dtb().read_bytes()
    finally:
        guest.close()


def expect_trap(op, addr, name, problems):
    status, stderr, _, _ = trap_guest([(op, addr)])
    text = f"at 0x{addr:x} in {name}"
    if status != TRAP_EXIT or text not in stderr or "no-map access" not in stderr:
        problems.append(f"{op} 0x{addr:x}: status {status}, wanted {TRAP_EXIT} with {text!r}: {stderr!r}")
    return f"{op:8} 0x{addr:x}: exit {status}: {stderr.strip()}"


def run_trap(_index):
    regions, windows = nomap_tables()
    problems = []
    in_tree = [r for r in regions if not r[2].startswith("stock-")]
    if len(in_tree) != 22 or sum(r[1] for r in in_tree) != 344297472:
        problems.append(f"table has {len(in_tree)} regions, {sum(r[1] for r in in_tree)} bytes")
    if len(regions) != 23 or (0x96500000, 0x1800000, "stock-pil-span@96500000") not in regions:
        problems.append(f"{len(regions)} regions, wanted 23 with stock's span")

    # Both ends of every region. The framebuffer's region traps only past the buffer.
    jobs = []
    for base, size, name in regions:
        first = (0x9dda4000 if name.startswith("splash") else base)
        # The span's first byte is also mba's, and a report gives the tree's name.
        if not name.startswith("stock-"):
            jobs.append(("R8", first, name))
        jobs.append(("W8", base + size - 1, name))
    # Every kind of access. Many of these have no syndrome, which HVF can't emulate.
    hyp = regions[0]
    for op in ("R8", "R16", "R32", "R64", "W8", "W16", "W32", "W64", "LDP", "STP",
               "LDPQ", "STPQ", "EXEC", "DC_CIVAC"):
        jobs.append((op, hyp[0] + 0x1000, hyp[2]))
    # Padding: free on the phone, but HVF can't map it apart from its neighbour.
    for addr, beside in [(0x8c417000, "ipa-gsi@8c410000+gpu@8c415000"),
                         (0xf5d02000, "rmtfs-region@f5b00000"),
                         (0xf5d03ffc, "rmtfs-region@f5b00000")]:
        jobs.append(("R32", addr, f"16 KiB padding beside {beside}"))
        jobs.append(("STP", addr & ~15, f"16 KiB padding beside {beside}"))
    # Stock's map moves these up, past where mainline's regions end.
    jobs.append(("W32", 0x97c00000, "stock-pil-span@96500000"))
    jobs.append(("R32", 0x97cffffc, "stock-pil-span@96500000"))
    with concurrent.futures.ThreadPoolExecutor(8) as pool:
        reports = list(pool.map(lambda job: expect_trap(*job, problems), jobs))

    # RAM right beside every window stays RAM, and the framebuffer's region is RAM up
    # to the window.
    ops = [("RW32", 0x9d400000), ("RW32", FB_END - 4), ("RW32", 0x9dda4000 - 4)]
    # Stock reserves these but doesn't mark them no-map, so they must not trap.
    for base, size in [(0x9fff7000, 0x100000), (0xac200000, 0x100000), (0xac700000, 0xb00000)]:
        ops += [("RW32", base), ("RW32", base + size - 4)]
    starts = {w[0] for w in windows}
    ends = {w[0] + w[1] for w in windows}
    for base, size, _ in windows:
        if base not in ends:
            ops.append(("RW32", base - 4))
        if base + size not in starts:
            ops.append(("RW32", base + size))
    status, stderr, log, dtb = trap_guest(ops)
    if status is not None or "PROBE PASS trap" not in log or "FAIL" in log:
        problems.append(f"RAM beside windows: status {status}: {stderr}\n{log}")
    elif dtb:
        # The board lists the padding in the tree's reservations, and nothing else.
        offset = struct.unpack_from(">I", dtb, 16)[0]
        reserved = []
        while struct.unpack_from(">QQ", dtb, offset) != (0, 0):
            reserved.append(struct.unpack_from(">QQ", dtb, offset))
            offset += 16
        if reserved != [(0x8c417000, 0x1000), (0xf5d02000, 0x2000)]:
            problems.append(f"/memreserve/ is {reserved}")

    # ABL has no ramdisk limit of its own, just this budget: image_size plus the rounded
    # ramdisk up to 0x537e000, 83.49 MiB. Past it, the DTB would land on the kernel.
    probe_size = (PROBES / "trap.bin").stat().st_size
    fits = ((0x537e000 - probe_size) & ~0xfff) - 0x1000
    if refused(ramdisk=bytes(fits), image=PROBES / "trap.bin"):
        problems.append(f"a {fits} byte ramdisk should fit")
    error = refused(ramdisk=bytes(0x537e000), image=PROBES / "trap.bin")
    if not error or "Not Enough space" not in error:
        problems.append(f"an 83.49 MiB ramdisk: {error!r}")
    with tempfile.TemporaryDirectory(prefix="sdm845-") as tmp:
        big = pathlib.Path(tmp) / "big"
        with open(big, "wb") as file:
            file.truncate(0x537e000 + 0x1000)
        error = refused(image=big)
        if not error or "DTB header can get corrupted" not in error:
            problems.append(f"an oversized Image: {error!r}")

    # A pair to ordinary MMIO can't be emulated. It gets a name, not an assert.
    status, stderr, _, _ = trap_guest([("LDP", 0xa84000)])
    if status != 1 or "access with no syndrome at IPA 0xa84000 in qcom-geni-uart" not in stderr:
        problems.append(f"LDP to GENI: status {status}: {stderr!r}")

    # The monitor can look without tripping it.
    guest = Guest("trap", limit=30, ramdisk=struct.pack("<QQ", OP["R8"], 0x80080000) + bytes(16))
    try:
        guest.wait_off()
        text = guest.qmp.cmd("human-monitor-command", **{"command-line": "xp /x 0x85700000"})
        if "85700000" not in text or guest.proc.poll() is not None:
            problems.append(f"monitor read of a window: {text!r}")
    finally:
        guest.close()

    return not problems, (f"{len(jobs)} accesses each stopped QEMU with exit {TRAP_EXIT} and the right "
                          f"report, {len(ops)} beside windows worked\n" + "\n".join(problems + reports))


def run_e2e(index):
    """The boot image tools through to this board: mkboot.py, then abl_sim.py, then QEMU."""
    with tempfile.TemporaryDirectory(prefix="sdm845-") as tmp:
        path = pathlib.Path(tmp)
        fixture = PHONE_TOOLS / "fixtures" / "sdm845-oneplus-fajita-dross.dtb"
        for name, extra in (("none", []), ("bundle", ["--ramdisk", str(path / "bundle")])):
            if extra:
                (path / "init").write_bytes(random.Random(index).randbytes(0x20000))
                subprocess.run([sys.executable, "-I", str(PHONE_TOOLS.parent / "rv64/pack.py"),
                                str(path / "bundle"), f"init={path}/init"],
                               check=True, capture_output=True)
            image = path / f"{name}.img"
            loaded = path / f"{name}-loaded"
            for cmd in ([str(PHONE_TOOLS / "mkboot.py"), str(image), "--kernel",
                         str(PROBES / "abl.bin"), "--dtb", str(fixture)] + extra,
                        [str(PHONE_TOOLS / "abl_sim.py"), str(image), str(loaded), "--ram-gib", "8"]):
                # Their directory, not -I: abl_sim.py imports its neighbour.
                run = subprocess.run([sys.executable] + cmd, capture_output=True, text=True,
                                     cwd=PHONE_TOOLS)
                if run.returncode:
                    return False, f"{cmd[0]}: {run.stderr}"
            load = json.loads((loaded / "load.json").read_text())
            run = subprocess.run(["timeout", "30", str(QEMU), "-accel", "hvf", "-nodefaults", "-display",
                                  "none", "-serial", "stdio", "-M",
                                  f"sdm845-lite,load={loaded}/load.json"],
                                 capture_output=True, text=True, stdin=subprocess.DEVNULL)
            if (run.returncode or "PROBE PASS abl" not in run.stdout or "FAIL" in run.stdout or
                    f"x0 = 0x{load['dtb_addr']:x}\n" not in run.stdout):
                return False, f"{name}: {load}\nstatus {run.returncode}\n{run.stdout}\n{run.stderr}"
            if extra and load["dtb_addr"] == 0x853fe000:
                return False, f"a ramdisk left the DTB where it goes without one: {load}"
    return True, f"mkboot.py, abl_sim.py and this board agree, with and without a ramdisk: {load}"


def expect_forbidden(op, addr, name, problems):
    status, stderr, _, _ = trap_guest([(op, addr)])
    text = f"at 0x{addr:x} in {name}"
    if status != TRAP_EXIT or text not in stderr or "forbidden register" not in stderr:
        problems.append(f"{op} 0x{addr:x}: status {status}, wanted {text!r}: {stderr!r}")
    return f"{op:8} 0x{addr:x}: exit {status}: {stderr.strip()}"


def run_stubs(_index):
    problems = []
    result = run_probe("stubs")
    if not result[0]:
        return result

    # What resets the phone on a read stops the machine here, and the page next door doesn't.
    jobs = [("R32", 0x147000, "protected GCC clocks gcc_lpass_*"),
            ("R32", 0x147008, "protected GCC clocks gcc_lpass_*"),
            ("R32", 0x14b000, "protected GCC clocks gcc_qspi_*"),
            ("W32", 0x14b008, "protected GCC clocks gcc_qspi_*"),
            ("R32", 0x3500000, "reserved TLMM GPIOs 0-3"),
            ("R32", 0x3503ffc, "reserved TLMM GPIOs 0-3"),
            ("R32", 0x3951000, "reserved TLMM GPIOs 81-84"),
            ("W32", 0x3954ffc, "reserved TLMM GPIOs 81-84")]
    reports = [expect_forbidden(*job, problems) for job in jobs]
    status, stderr, log, _ = trap_guest([("R32", addr) for addr in
                                         (0x146ffc, 0x148000, 0x14affc, 0x14c000,
                                          0x34ffffc, 0x3504000, 0x3950ffc, 0x3955000)])
    if status is not None or "PROBE PASS trap" not in log or "FAIL" in log:
        problems.append(f"registers beside forbidden pages: status {status}: {stderr}\n{log}")

    # cmd-db traps unless a table is supplied. Then it reads like memory, pairs included.
    status, stderr, _, _ = trap_guest([("R32", 0x85fe0000)])
    if status != TRAP_EXIT or "aop-cmd-db-mem" not in stderr:
        problems.append(f"cmd-db with no table: status {status}: {stderr!r}")
    status, stderr, log, _ = trap_guest([("LDP", 0x85fe0000), ("RW32", 0x85ffffc0)], cmd_db=b"\xdb" * 64)
    if status is not None or "PROBE PASS trap" not in log or "FAIL" in log:
        problems.append(f"cmd-db with a table: status {status}: {stderr}\n{log}")
    # The regions on either side still trap.
    status, stderr, _, _ = trap_guest([("R32", 0x85fdfffc)], cmd_db=b"\xdb" * 64)
    if status != TRAP_EXIT or "aop-mem" not in stderr:
        problems.append(f"aop-mem beside a supplied cmd-db: status {status}: {stderr!r}")
    if refused(cmd_db=bytes(0x20001)) is None:
        problems.append("a cmd-db larger than its region was accepted")

    # The catch-all reads as zero and logs, for register space and past the end of RAM.
    guest_log = pathlib.Path(tempfile.mkdtemp(prefix="sdm845-")) / "unimp.log"
    status, stderr, log, _ = trap_guest([("R32", 0x1d84000), ("W32", 0x88e2000), ("R32", 0x300000000)],
                                        args=["-d", "unimp", "-D", str(guest_log)])
    text = guest_log.read_text() if guest_log.exists() else ""
    for want in ("sdm845-soc: unimplemented device read  (size 4, offset 0x001d84000",
                 "sdm845-soc: unimplemented device write (size 4, offset 0x0088e2000",
                 "sdm845-soc: unimplemented device read  (size 4, offset 0x300000000"):
        if want not in text:
            problems.append(f"catch-all log lacks {want!r}: {text!r}")
    if status is not None:
        problems.append(f"catch-all: status {status}: {stderr}")
    shutil.rmtree(guest_log.parent)
    return not problems, (f"{result[1]}\n{len(jobs)} forbidden accesses stopped QEMU with exit "
                          f"{TRAP_EXIT}\n" + "\n".join(problems + reports))


def check_frame(path, seed):
    """Compares every pixel of a PPM screendump. Returns a problem or None."""
    data = pathlib.Path(path).read_bytes()
    width, height = 1080, 2340
    header = f"P6\n{width} {height}\n255\n".encode()
    if not data.startswith(header):
        return f"bad header {data[:20]!r}"
    pixels = data[len(header):]
    if len(pixels) != width * height * 3:
        return f"{len(pixels)} bytes of pixels"
    reds = bytes(((x >> 2) + seed) & 0xff for x in range(width))
    for y in range(height):
        row = pixels[y * width * 3:(y + 1) * width * 3]
        green = (y >> 2) & 0xff
        if row[0::3] != reds or row[1::3] != bytes([green]) * width:
            return f"row {y} differs"
        if row[2::3] != bytes(((x ^ y) + seed) & 0xff for x in range(width)):
            return f"row {y} blue differs"
    return None


def run_scanout(index, results=None):
    guest = Guest("scanout", limit=60, socket_console=True)
    try:
        seen = guest.expect(b"PAINTED-1\n")
        shot = guest.path / "1.ppm"
        guest.qmp.cmd("screendump", filename=str(shot))
        problem = check_frame(shot, 0)
        if results is not None and index == 0:
            guest.qmp.cmd("screendump", filename=str(results / "scanout.png"), format="png")
        guest.console.sendall(b"g")
        seen = guest.expect(b"PAINTED-2\n", seen)
        shot = guest.path / "2.ppm"
        guest.qmp.cmd("screendump", filename=str(shot))
        problem = problem or check_frame(shot, 0x40)
        guest.console.sendall(b"g")
        # Autorefresh off: the guest painted a new frame, and the display must hold the old.
        seen = guest.expect(b"PAINTED-3\n", seen)
        guest.qmp.cmd("screendump", filename=str(shot))
        problem = problem or check_frame(shot, 0x40)
        guest.console.sendall(b"g")
        # Autorefresh on again: the display follows memory.
        seen = guest.expect(b"PAINTED-4\n", seen)
        guest.qmp.cmd("screendump", filename=str(shot))
        problem = problem or check_frame(shot, 0x80)
        guest.console.sendall(b"g")
        end = guest.wait_off()
        log = guest.ram_log() if end == "off" else ""
        ok = end == "off" and "PROBE PASS scanout" in log and "FAIL" not in log and not problem
        return ok, f"end: {end}, frames: {problem or 'all pixels match'}\n{log}\nstderr: {guest.stderr_text()}"
    except (OSError, RuntimeError) as err:
        return False, f"{err}\n{guest.stderr_text()}"
    finally:
        guest.close()


PROBE_RUNNERS = {"smp": run_smp, "abl": run_abl, "geni": run_geni, "scanout": run_scanout,
                 "trap": run_trap, "stubs": run_stubs, "e2e": run_e2e}


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("probes", nargs="+", choices=sorted(PROBE_RUNNERS))
    parser.add_argument("--runs", type=int, default=1)
    parser.add_argument("--parallel", type=int, default=1)
    parser.add_argument("--results", type=pathlib.Path, default=TARGET / "qemu-probes" / "results")
    args = parser.parse_args()
    args.results.mkdir(parents=True, exist_ok=True)
    # The table in the patches must be what the generator makes from the committed tree, and
    # must agree with phone/no_map.py, a separate reading of it.
    generator = PHONE_TOOLS / "qemu" / "gen_nomap.py"
    fresh = subprocess.run([sys.executable, "-I", str(generator), str(DROSS_DTB)],
                           capture_output=True, text=True, check=True).stdout
    if fresh != (QEMU.parent.parent / "hw/arm/sdm845-lite-nomap.h.inc").read_text():
        print("the no-map table in the QEMU tree differs from gen_nomap.py's output")
        return 1
    theirs = subprocess.run([sys.executable, "-c", NO_MAP_WINDOWS, str(PHONE_TOOLS), str(DROSS_DTB)],
                            capture_output=True, text=True, check=True).stdout.split()
    ours = [f"{base:#x}-{base + size:#x}" for base, size, _ in nomap_tables()[1]]
    if theirs != ours:
        print(f"phone/no_map.py disagrees about the windows:\n{theirs}\n{ours}")
        return 1
    print(f"no-map table matches {DROSS_DTB.name} and phone/no_map.py: {len(ours)} windows")

    failed = 0
    for name in args.probes:
        with concurrent.futures.ThreadPoolExecutor(args.parallel) as pool:
            runner = PROBE_RUNNERS[name]
            if name == "scanout":
                runner = functools.partial(run_scanout, results=args.results)
            results = list(pool.map(runner, range(args.runs)))
        passes = sum(ok for ok, _ in results)
        bad = next((text for ok, text in results if not ok), None)
        (args.results / f"probe-{name}.log").write_text(
            "sdm845-lite under HVF: emulator evidence only, never run on a phone.\n"
            f"{passes}/{args.runs} runs passed, {args.parallel} at once. "
            f"{'First failure' if bad else 'Last run'}:\n{bad or results[-1][1]}")
        if bad:
            failed += 1
            print(bad)
        print(f"{name}: {passes}/{args.runs} passed, {args.parallel} at once")
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())
