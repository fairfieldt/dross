#!/usr/bin/env python3
"""Boots the acceptance image on stock QEMU virt under HVF in the shapes a phone gives it: other load addresses, the OnePlus
6T's memory map and CPU numbering, firmware's device tree habits, no PL011. QEMU can show the kernel no longer depends on
virt, not how the phone behaves: nothing here faults on firmware's memory, so the kernel's direct map audit stands in for that.
Needs aarch64/build.sh virtio and dtc. --tcg adds what HVF can't show, a CPU with no PAN, and for the tests that use -kernel a GIC
with two security states as the phone's has: run it on a Linux host, not the Mac.

  usage: aarch64/test-layouts.py [--tcg] [--jobs N] [NAME...]"""
import argparse
from concurrent.futures import ThreadPoolExecutor
import json
import os
from pathlib import Path
import re
import socket
import struct
import subprocess
import sys
import tempfile
import threading
import time

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / 'rv64'))
from pack import pack

WORK = ROOT / 'target/aarch64-layouts'
IMAGE = ROOT / 'target/dross-aarch64.Image'
PROGRAM = ROOT / 'target/aarch64-modules/rv-smoke.elf'
INIT = ROOT / 'target/aarch64-unknown-none/release/init'
QEMU = 'qemu-system-aarch64'
BASE = ['-accel', 'hvf', '-cpu', 'host', '-nographic', '-no-reboot', '-nic', 'none']
MACHINE = 'virt,gic-version=3'
SECONDS = 40
SUCCESS = b'aarch64: shutdown (success)'
PASSED = [b'rv-smoke: PASS', SUCCESS]
RECEIVED = b'wired IRQ authority, ACK and UART RX passed'
NO_MAP = (ROOT / 'aarch64/fajita-reserved.dtsi').read_text()
NO_MAP_AUDIT = b'direct map audit passed: 23 no-map regions'
# RAM as the phone has it, inside a -m 8G virt: below and above the 4 GiB line, with a hole between.
PHONE_RAM = '<0x00 0x80000000 0x00 0x80000000 0x01 0x00 0x01 0x40000000>'
# Where the 11.1.2.2 ABL computes the ramdisk and tree to go: the ramdisk ends here, and the tree is below it.
RAMDISK_END = 0x855ff000
TREE_BELOW_RAMDISK = 0x201000
PHONE_TREE_AT = RAMDISK_END - TREE_BELOW_RAMDISK
FRAMEBUFFER = (0x9d400000, 1080, 2340)


def stub_machine():
    """With no -kernel and secure=on, QEMU starts the CPU at EL3 with the GIC secure: the job of firmware, not of enter()'s stub."""
    return MACHINE.replace('secure=on,', '')


def tree(name, smp, memory):
    """QEMU's own device tree for this machine, as source."""
    dtb = WORK / f'{name}-virt.dtb'
    subprocess.run([QEMU, '-machine', f'{stub_machine()},dumpdtb={dtb}', *BASE, '-smp', str(smp), '-m', memory],
                   capture_output=True)
    return subprocess.run(['dtc', '-q', '-I', 'dtb', '-O', 'dts', str(dtb)], capture_output=True, text=True, check=True).stdout


def compiled(name, source):
    path = WORK / f'{name}.dts'
    path.write_text(source)
    out = path.with_suffix('.dtb')
    subprocess.run(['dtc', '-q', '-I', 'dts', '-O', 'dtb', '-o', str(out), str(path)], check=True)
    return out


def with_memory(source, reg):
    return re.sub(r'(memory@[0-9a-f]+ \{.*?reg = )<[^>]*>', lambda m: m.group(1) + reg, source, count=1, flags=re.S)


def with_no_map(source):
    return source.replace('\tchosen {', NO_MAP + '\n\tchosen {', 1)


def with_abl_seeds(source):
    """The 11.1.2.2 ABL writes 512 bytes of rng-seed, and 8 of kaslr-seed."""
    cells = ' '.join(f'{word:#x}' for word in struct.unpack('>128I', os.urandom(512)))
    source = re.sub(r'\t*rng-seed = [^;]*;\n', '', source)
    return source.replace('\tchosen {', f'\tchosen {{\n\t\trng-seed = <{cells}>;', 1)


def enter(name, image_at, dtb, dtb_at, stub_at, image=IMAGE, extra=()):
    """-device loader sets the PC but no registers, so a stub stands in for firmware's handover."""
    stub = WORK / f'{name}-stub.bin'
    # ldr x0, =dtb; ldr x1, =image; br x1
    stub.write_bytes(struct.pack('<IIIIQQ', 0x58000080, 0x580000a1, 0xd61f0020, 0xd503201f, dtb_at, image_at))
    arguments = []
    for path, address in [(image, image_at), (dtb, dtb_at), (stub, stub_at), *extra]:
        arguments += ['-device', f'loader,file={path},addr={address:#x},force-raw=on']
    return arguments + ['-device', f'loader,addr={stub_at:#x},cpu-num=0']


def boot(name, arguments, seconds=None, machine=None, wait_for_exit=True, monitor=False):
    """Runs one guest to its end, typing what the acceptance program asks for. Its output, and the QEMU if it's kept."""
    seconds = seconds or SECONDS
    machine = machine or (MACHINE if '-kernel' in arguments else stub_machine())
    command = [QEMU, '-machine', machine, *BASE, *arguments]
    # macOS Unix socket names are limited to 104 bytes; a worktree's build path can already exceed that.
    socket_dir = tempfile.TemporaryDirectory(prefix='dross-a64-') if monitor else None
    socket_path = Path(socket_dir.name) / 'qmp.sock' if socket_dir else WORK / f'{name}.sock'
    if monitor:
        socket_path.unlink(missing_ok=True)
        command += ['-monitor', 'none', '-qmp', f'unix:{socket_path},server,nowait', '-no-shutdown']
    child = subprocess.Popen(command, stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
    output = bytearray()
    def read():
        while chunk := child.stdout.read1(65536):
            output.extend(chunk)
    reader = threading.Thread(target=read, daemon=True)
    reader.start()
    deadline = time.monotonic() + seconds
    sent = 0
    while child.poll() is None and time.monotonic() < deadline:
        time.sleep(.05)
        asked = output.count(b'UART RX ready') + output.count(b'UART RX received')
        if sent < min(asked, 2):
            child.stdin.write(b'Z')
            child.stdin.flush()
            sent += 1
    if monitor:
        return child, socket_path, output, socket_dir
    timed_out = child.poll() is None
    if timed_out:
        child.kill()
    child.wait()
    reader.join(timeout=2)
    (WORK / f'{name}.log').write_bytes(output)
    if wait_for_exit and timed_out:
        raise AssertionError(f'{name}: no end in {seconds} s; see {WORK / name}.log')
    return bytes(output)


def require(name, output, markers):
    missing = [marker.decode() for marker in markers if marker not in output]
    if missing or b'panic' in output:
        raise AssertionError(f'{name}: missing {missing}, panic {b"panic" in output}; see {WORK / name}.log')


def stock(name):
    require(name, boot(name, ['-kernel', str(IMAGE), '-smp', '4', '-m', '512M']), [*PASSED, RECEIVED])
    return 'stock -kernel'


def text_offset(name, offset):
    patched = bytearray(IMAGE.read_bytes())
    struct.pack_into('<Q', patched, 8, offset)
    path = WORK / f'{name}-Image'
    path.write_bytes(patched)
    output = boot(name, ['-kernel', str(path), '-smp', '4', '-m', '512M'])
    require(name, output, [*PASSED, RECEIVED, b'image at %#x' % (0x40000000 + offset)])
    return f'loaded at RAM + {offset:#x}'


def phone_layout(name):
    """The phone's entry address, its RAM and all of its no-map regions, as ABL would hand them over."""
    dtb = compiled(name, with_abl_seeds(with_no_map(with_memory(tree(name, 4, '8G'), PHONE_RAM))))
    arguments = ['-smp', '4', '-m', '8G'] + enter(name, 0x80080000, dtb, PHONE_TREE_AT, 0x80000000)
    output = boot(name, arguments)
    require(name, output, [*PASSED, RECEIVED, b'image at 0x80080000', NO_MAP_AUDIT])
    return re.search(rb'direct map audit passed: (.*)', output).group(1).decode().strip()


def phone_ramdisk(name):
    """A ramdisk moves the tree down, as ABL lays them out. The tree isn't left 2 MiB aligned."""
    bundle = WORK / f'{name}.modules'
    conf = WORK / f'{name}.conf'
    conf.write_text('reboot\n')
    pack(bundle, [('init', INIT), ('init.conf', conf)], include_entropy=False)
    ramdisk_at = RAMDISK_END - (bundle.stat().st_size + 0xfff & ~0xfff)
    tree_at = ramdisk_at - TREE_BELOW_RAMDISK
    source = with_abl_seeds(with_no_map(with_memory(tree(name, 4, '8G'), PHONE_RAM)))
    source = source.replace('\tchosen {', f'\tchosen {{\n\t\tlinux,initrd-start = <0x00 {ramdisk_at:#x}>;\n'
                            f'\t\tlinux,initrd-end = <0x00 {ramdisk_at + bundle.stat().st_size:#x}>;', 1)
    arguments = enter(name, 0x80080000, compiled(name, source), tree_at, 0x80000000, extra=[(bundle, ramdisk_at)])
    require(name, boot(name, ['-smp', '4', '-m', '8G'] + arguments), [b'init: all checks passed', SUCCESS, NO_MAP_AUDIT])
    return f'ramdisk at {ramdisk_at:#x}, tree at {tree_at:#x}'


def split_memory_nodes(name):
    """Firmware may describe RAM with several nodes, and leave some empty."""
    source = with_no_map(with_memory(tree(name, 4, '8G'), '<0x00 0x80000000 0x00 0x80000000>'))
    extra = ('\tmemory@100000000 {\n\t\tdevice_type = "memory";\n\t\treg = <0x01 0x00 0x01 0x40000000>;\n\t};\n'
             '\tmemory@0 {\n\t\tdevice_type = "memory";\n\t\treg = <0x00 0x00 0x00 0x00>;\n\t};\n')
    dtb = compiled(name, source.replace('\tchosen {', extra + '\tchosen {', 1))
    output = boot(name, ['-smp', '4', '-m', '8G'] + enter(name, 0x80080000, dtb, PHONE_TREE_AT, 0x80000000))
    require(name, output, [*PASSED, NO_MAP_AUDIT])
    usable = re.search(rb'memory: \d+ regions, (\d+) MiB usable', output)
    if int(usable.group(1)) < 6000:
        raise AssertionError(f'{name}: the second node was lost: {usable.group(0)}')
    return f'{usable.group(1).decode()} MiB usable from two nodes'


def disabled_memory(name):
    """A memory node with status disabled isn't RAM: QEMU's secure RAM is one, and writing to it faults."""
    extra = ('\tmemory@e000000 {\n\t\tdevice_type = "memory";\n\t\treg = <0x00 0xe000000 0x00 0x1000000>;\n'
             '\t\tstatus = "disabled";\n\t};\n')
    dtb = compiled(name, tree(name, 4, '512M').replace('\tchosen {', extra + '\tchosen {', 1))
    output = boot(name, ['-smp', '4', '-m', '512M'] + enter(name, 0x40200000, dtb, 0x48000000, 0x40100000))
    require(name, output, [*PASSED, RECEIVED])
    usable = re.search(rb'memory: \d+ regions, (\d+) MiB usable', output)
    if int(usable.group(1)) > 512:
        raise AssertionError(f'{name}: it counted the disabled node: {usable.group(0)}')
    return f'{usable.group(1).decode()} MiB usable'


def early_fault(name):
    """A fault before the kernel's vectors are up must say so and end, not loop where nobody can see it."""
    node = ('framebuffer@f00000000000 {\n\t\t\tcompatible = "simple-framebuffer";\n\t\t\treg = <0xf000 0x00 0x00 0x100000>;\n'
            '\t\t\twidth = <0x100>;\n\t\t\theight = <0x100>;\n\t\t\tstride = <0x400>;\n\t\t\tformat = "a8r8g8b8";\n\t\t};\n')
    source = tree(name, 4, '512M').replace('\tchosen {', '\tchosen {\n\t\t#address-cells = <2>;\n\t\t#size-cells = <2>;\n\t\tranges;', 1)
    dtb = compiled(name, re.sub(r'(\tchosen \{.*?)(\n\t\};)', lambda m: m.group(1) + '\n\t\t' + node.rstrip() + m.group(2), source, count=1, flags=re.S))
    output = boot(name, ['-smp', '4', '-m', '512M'] + enter(name, 0x40200000, dtb, 0x48000000, 0x40100000))
    if b'fault during early boot' not in output or b'aarch64: shutdown (failure)' not in output:
        raise AssertionError(f'{name}: no report of the fault; see {WORK / name}.log')
    return re.search(rb'fault during early boot: (.*)', output).group(1).decode().strip()


def phone_cpus(name):
    """Aff1 as the core number and Aff0 zero. HVF allows 64 vCPUs here, so only 0x000 to 0x300 of the phone's eight exist."""
    keep = {0x100 * index for index in range(8)}
    kept = []
    def strip(match):
        reg = int(re.search(r'reg = <(0x[0-9a-f]+)>', match.group(0)).group(1), 16)
        if reg in keep:
            kept.append(reg)
            return match.group(0)
        return ''
    source = re.sub(r'\n\t\tcpu@[0-9]+ \{.*?\n\t\t\};', strip, tree(name, 64, '1G'), flags=re.S)
    source = re.sub(r'\n\t\tcpu-map \{.*?\n\t\t\};', '', source, flags=re.S)
    dtb = compiled(name, source)
    output = boot(name, ['-smp', '64', '-m', '1G'] + enter(name, 0x40200000, dtb, 0x48000000, 0x40100000), 90)
    require(name, output, [*PASSED, b'aarch64: %d CPUs' % len(kept), b'threads and cross-core wakeups passed'])
    return f'{len(kept)} CPUs at {[hex(reg) for reg in sorted(kept)]}'


def qemu_dtb(name):
    """QEMU edits a -dtb, leaving NOP tokens."""
    dtb = WORK / f'{name}.dtb'
    subprocess.run([QEMU, '-machine', f'{MACHINE},dumpdtb={dtb}', *BASE, '-smp', '4', '-m', '512M'], capture_output=True)
    output = boot(name, ['-kernel', str(IMAGE), '-dtb', str(dtb), '-smp', '4', '-m', '512M'])
    require(name, output, [*PASSED, RECEIVED])
    return 'QEMU -dtb'


def console_options(name):
    source = re.sub(r'stdout-path = "[^"]*";', 'stdout-path = "serial0:115200n8";', tree(name, 4, '1G'))
    if 'serial0' not in source.split('aliases {')[1].split('}')[0]:
        source = source.replace('\tchosen {', '\taliases {\n\t\tserial0 = "/pl011@9000000";\n\t};\n\n\tchosen {', 1)
    dtb = compiled(name, source)
    output = boot(name, ['-smp', '4', '-m', '1G'] + enter(name, 0x40200000, dtb, 0x48000000, 0x40100000))
    require(name, output, [*PASSED, RECEIVED])
    return 'console named by an alias with options'


def framebuffer_console(name, pixel_format='a8r8g8b8'):
    """No UART it can use, as on a phone with its case closed: the only output is the framebuffer, found as the phone's tree
    gives it, through memory-region. Reads it back once done."""
    base, width, height = FRAMEBUFFER
    node = (f'framebuffer@{base:x} {{\n\t\t\tcompatible = "simple-framebuffer";\n\t\t\tmemory-region = <0x7777>;\n'
            f'\t\t\twidth = <{width}>;\n\t\t\theight = <{height}>;\n\t\t\tstride = <{width * 4}>;\n\t\t\tformat = "{pixel_format}";\n\t\t}};\n')
    source = re.sub(r'stdout-path = "[^"]*";', 'stdout-path = "serial0:115200n8";', tree(name, 4, '4G'))
    source = source.replace('compatible = "arm,pl011", "arm,primecell";', 'compatible = "qcom,geni-debug-uart";')
    source = re.sub(r'(\tchosen \{.*?)(\n\t\};)', lambda m: m.group(1) + '\n\n\t\t' + node.rstrip() + m.group(2), source, count=1, flags=re.S)
    dtb = compiled(name, with_no_map(source).replace('splash@9d400000 {', 'splash@9d400000 {\n\t\t\tphandle = <0x7777>;', 1))
    arguments = ['-smp', '4', '-m', '4G'] + enter(name, 0x40200000, dtb, 0x48000000, 0x40100000)
    child, socket_path, output, socket_dir = boot(name, arguments, seconds=SECONDS // 5, monitor=True)
    dump = WORK / f'{name}.raw'
    dump.unlink(missing_ok=True)
    try:
        with socket.socket(socket.AF_UNIX) as client:
            client.settimeout(10)
            client.connect(str(socket_path))
            stream = client.makefile('rwb')
            stream.readline()
            def execute(command, **arguments):
                stream.write(json.dumps({'execute': command, 'arguments': arguments}).encode() + b'\n')
                stream.flush()
                while not {'return', 'error'} & json.loads(stream.readline()).keys():
                    pass
            execute('qmp_capabilities')
            execute('pmemsave', val=base, size=width * height * 4, filename=str(dump))
            execute('quit')
    finally:
        if child.poll() is None:
            child.kill()
        child.wait(timeout=10)
        socket_dir.cleanup()
    (WORK / f'{name}.log').write_bytes(output)
    if output:
        raise AssertionError(f'{name}: it wrote to a UART it was told not to touch: {bytes(output[:80])}')
    pixels = dump.read_bytes()
    lit = sum(1 for at in range(0, len(pixels), 4) if pixels[at:at + 3] != b'\0\0\0')
    if lit < 5000:
        raise AssertionError(f'{name}: only {lit} pixels lit; see {dump}')
    if pixel_format == 'x2r10g10b10':
        for (pixel,) in struct.iter_unpack('<I', pixels):
            red, green, blue = pixel >> 20 & 1023, pixel >> 10 & 1023, pixel & 1023
            if pixel >> 30 or not red == green == blue:
                raise AssertionError(f'{name}: grey console pixel {pixel:#x} has incorrect 10-bit components')
    return f'{lit} pixels of text, nothing on the UART'


def el2_entry(name):
    """Firmware entering at EL2, with PSCI over smc as on the phone. HVF needs a CPU with nested virtualization for this."""
    output = boot(name, ['-kernel', str(IMAGE), '-smp', '4', '-m', '512M'], machine=f'{MACHINE},virtualization=on')
    require(name, output, [*PASSED, RECEIVED, b'aarch64: 4 CPUs'])
    return 'entered at EL2; 4 CPUs up over smc'


def el2_without_gic_sysregs(name):
    """A CPU without the GIC system interface must reach diagnostics rather than fault at EL2 before vectors exist."""
    output = boot(name, ['-kernel', str(IMAGE), '-smp', '1', '-m', '512M'], seconds=15,
                  machine='virt,gic-version=2,virtualization=on')
    expected = [b'aarch64: ', b'boot, image at ', b'GICv3', b'aarch64: shutdown (failure)']
    missing = [marker.decode() for marker in expected if marker not in output]
    if missing or b'fault during early boot' in output:
        raise AssertionError(f'{name}: missing {missing} or an early exception; see {WORK / name}.log')
    return 'EL2 entry reached the unsupported-controller diagnostic without accessing absent GIC system registers'


def refused_cpu(name):
    """A CPU firmware won't start must not stop the others."""
    source = tree(name, 4, '1G').replace('cpu@3 {', 'cpu@7700 {').replace('reg = <0x03>;', 'reg = <0x7700>;', 1)
    dtb = compiled(name, source)
    output = boot(name, ['-smp', '4', '-m', '1G'] + enter(name, 0x40200000, dtb, 0x48000000, 0x40100000))
    require(name, output, [*PASSED, b'refused to start', b'aarch64: 3 CPUs'])
    return 'went on with 3 of 4'


def no_entropy(name, remove='rng-seed|kaslr-seed'):
    """With no seed from anywhere the kernel must stop, not carry on with a guess."""
    source = re.sub(rf'\t*({remove}) = [^;]*;\n', '', tree(name, 4, '1G'))
    bundle = WORK / f'{name}.modules'
    pack(bundle, [('init', PROGRAM)], include_entropy=False)
    source = source.replace('\tchosen {', f'\tchosen {{\n\t\tlinux,initrd-start = <0x00 0x50000000>;\n\t\tlinux,initrd-end = <0x00 {0x50000000 + bundle.stat().st_size:#x}>;', 1)
    dtb = compiled(name, source)
    arguments = ['-smp', '4', '-m', '1G'] + enter(name, 0x40200000, dtb, 0x48000000, 0x40100000, extra=[(bundle, 0x50000000)])
    output = boot(name, arguments)
    if b'secure entropy seed unavailable' not in output or b'aarch64: shutdown (failure)' not in output:
        raise AssertionError(f'{name}: it did not stop for lack of entropy; see {WORK / name}.log')
    return 'stopped, and said why'


TESTS = {
    'stock': stock,
    'offset-80000': lambda name: text_offset(name, 0x80000),
    'offset-400000': lambda name: text_offset(name, 0x400000),
    'offset-41000': lambda name: text_offset(name, 0x41000),
    'phone-layout': phone_layout,
    'phone-ramdisk': phone_ramdisk,
    'memory-nodes': split_memory_nodes,
    'disabled-memory': disabled_memory,
    'early-fault': early_fault,
    'phone-cpus': phone_cpus,
    'qemu-dtb': qemu_dtb,
    'console-options': console_options,
    'framebuffer': framebuffer_console,
    'framebuffer-10bit': lambda name: framebuffer_console(name, 'x2r10g10b10'),
    'el2': el2_entry,
    'refused-cpu': refused_cpu,
    'no-entropy': no_entropy,
    # What an ABL before 11.1.2.2 gives: 64 bits is too few to seed from.
    'kaslr-seed-only': lambda name: no_entropy(name, 'rng-seed'),
}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--jobs', type=int, default=4)
    parser.add_argument('--tcg', action='store_true')
    parser.add_argument('names', nargs='*')
    args = parser.parse_args()
    if args.tcg:
        global BASE, MACHINE, SECONDS
        BASE = ['-accel', 'tcg', '-cpu', 'cortex-a72', *BASE[4:]]
        MACHINE = 'virt,secure=on,gic-version=3'
        SECONDS = 300
        TESTS['el2-no-gic'] = el2_without_gic_sysregs
    # phone-cpus takes 64 vCPUs, which TCG can't run in time.
    args.names = args.names or [name for name in TESTS if not (args.tcg and name == 'phone-cpus')]
    WORK.mkdir(parents=True, exist_ok=True)
    def run(name):
        try:
            return name, True, TESTS[name](name)
        except (AssertionError, subprocess.SubprocessError, OSError) as error:
            return name, False, str(error)
    failed = 0
    with ThreadPoolExecutor(args.jobs) as pool:
        for name, passed, detail in pool.map(run, args.names):
            print(f'{"ok  " if passed else "FAIL"} {name}: {detail}', flush=True)
            failed += not passed
    if failed:
        sys.exit(f'{failed} of {len(args.names)} failed')
    print(f'PASS: {len(args.names)} layouts')


if __name__ == '__main__':
    main()
